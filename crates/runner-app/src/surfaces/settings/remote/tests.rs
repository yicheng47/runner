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
                    assert!(visual.debug_bounds("REMOTE_DEVICES_EMPTY").is_some());
                    assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());
                    assert_eq!(
                        visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").is_some(),
                        !signed_in && !waiting
                    );
                    let relay = visual
                        .debug_bounds("REMOTE_ROUTE_RELAY")
                        .or_else(|| visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT"))
                        .unwrap();
                    let lan = visual.debug_bounds("REMOTE_ROUTE_LAN").unwrap();
                    let ts = visual.debug_bounds("REMOTE_ROUTE_TAILSCALE").unwrap();
                    let lan_header = visual.debug_bounds("REMOTE_LAN_HEADER").unwrap();
                    let ts_header = visual.debug_bounds("REMOTE_TAILSCALE_HEADER").unwrap();
                    let relay_header = visual.debug_bounds("REMOTE_RELAY_HEADER").unwrap();
                    let lan_icon = visual.debug_bounds("REMOTE_LAN_ICON").unwrap();
                    let ts_icon = visual.debug_bounds("REMOTE_TAILSCALE_ICON").unwrap();
                    let relay_icon = visual.debug_bounds("REMOTE_RELAY_ICON").unwrap();
                    let lan_toggle = visual.debug_bounds("REMOTE_LAN_TOGGLE").unwrap();
                    let ts_toggle = visual.debug_bounds("REMOTE_TAILSCALE_TOGGLE").unwrap();
                    let title = visual.debug_bounds("REMOTE_RELAY_TITLE").unwrap();
                    let beta = visual.debug_bounds("REMOTE_RELAY_TILE_BETA").unwrap();
                    let action = visual
                        .debug_bounds(if signed_in {
                            "REMOTE_RELAY_TOGGLE"
                        } else {
                            "REMOTE_SIGN_IN"
                        })
                        .unwrap();
                    let status_bounds = visual
                        .debug_bounds(if paused {
                            "REMOTE_RELAY_PAUSED"
                        } else if signed_in || waiting {
                            "REMOTE_RELAY_STATUS"
                        } else {
                            "REMOTE_RELAY_SIGNED_OUT_STATUS"
                        })
                        .unwrap();
                    assert!((relay.size.width - px(228.)).abs() <= px(1.), "{relay:?}");
                    assert_eq!(relay.size.height, lan.size.height);
                    assert_eq!(ts.size.height, lan.size.height);
                    assert_eq!(lan_header.size.height, ts_header.size.height);
                    assert_eq!(relay_header.size.height, lan_header.size.height);
                    assert_eq!(lan_icon.center().y, ts_icon.center().y);
                    assert_eq!(relay_icon.center().y, lan_icon.center().y);
                    assert_eq!(lan_toggle.center().y, lan_icon.center().y);
                    assert_eq!(ts_toggle.center().y, ts_icon.center().y);
                    assert_eq!(action.center().y, relay_icon.center().y);
                    assert!(
                        ((lan_icon.left() - lan.left()) - (ts_icon.left() - ts.left())).abs()
                            <= px(0.5)
                    );
                    assert!(
                        ((lan_icon.left() - lan.left()) - (relay_icon.left() - relay.left())).abs()
                            <= px(0.5)
                    );
                    assert!(
                        ((lan.right() - lan_toggle.right()) - (ts.right() - ts_toggle.right()))
                            .abs()
                            <= px(0.5)
                    );
                    assert!(
                        ((lan.right() - lan_toggle.right()) - (relay.right() - action.right()))
                            .abs()
                            <= px(0.5)
                    );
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
                    assert!(relay.contains(&status_bounds.center()));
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
                for selector in [
                    "REMOTE_SIGN_IN",
                    "REMOTE_ACCOUNT_LINK",
                    "REMOTE_RELAY_SIGNED_OUT_STATUS",
                ] {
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
                let lan_header = visual.debug_bounds("REMOTE_LAN_HEADER").unwrap();
                let ts_header = visual.debug_bounds("REMOTE_TAILSCALE_HEADER").unwrap();
                let relay_header = visual.debug_bounds("REMOTE_RELAY_HEADER").unwrap();
                assert_eq!(lan_header.size.height, ts_header.size.height);
                assert_eq!(relay_header.size.height, lan_header.size.height);
                assert_eq!(
                    visual.debug_bounds("REMOTE_RELAY_ICON").unwrap().center().y,
                    visual.debug_bounds("REMOTE_SIGN_IN").unwrap().center().y
                );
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
type SaveEndpointRequest = (String, RouteKind, String, u16, Option<u64>);
type TestEndpointRequest = (String, RouteKind, String, u16, Option<u64>);
type CancelEndpointTestRequest = (String, RouteKind, u64);
type RetryRouteRequest = (String, RouteKind);
type ImportRoutesRequest = (
    String,
    String,
    Option<runner_core::remote::DirectEndpoint>,
    Option<runner_core::remote::DirectEndpoint>,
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
    save_endpoint_requests: std::sync::Mutex<Vec<SaveEndpointRequest>>,
    test_endpoint_requests: std::sync::Mutex<Vec<TestEndpointRequest>>,
    cancel_endpoint_test_requests: std::sync::Mutex<Vec<CancelEndpointTestRequest>>,
    retry_route_requests: std::sync::Mutex<Vec<RetryRouteRequest>>,
    import_routes_requests: std::sync::Mutex<Vec<ImportRoutesRequest>>,
    pair_links: std::sync::Mutex<Vec<String>>,
    revoked_devices: std::sync::Mutex<Vec<String>>,
    device_matches: std::sync::Mutex<runner_core::remote::RemoteDeviceMatches>,
    revoke_error: std::sync::Mutex<Option<String>>,
    revoke_installation_blocked: std::sync::atomic::AtomicBool,
    fail_trust: std::sync::atomic::AtomicBool,
    fail_status: std::sync::atomic::AtomicBool,
    fail_computers: std::sync::atomic::AtomicBool,
    fail_device_matches: std::sync::atomic::AtomicBool,
    fail_reset: std::sync::atomic::AtomicBool,
    next_reset_fingerprint: std::sync::Mutex<Option<String>>,
    next_test_result: std::sync::Mutex<Option<runner_core::remote::DirectEndpointTestResult>>,
    test_results_by_address: std::sync::Mutex<
        std::collections::HashMap<String, runner_core::remote::DirectEndpointTestResult>,
    >,
    switch_active_route_on_endpoint_save: std::sync::atomic::AtomicBool,
    next_retry_result: std::sync::Mutex<Option<runner_core::remote::DirectEndpointTestResult>>,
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
        if let Request::remote_device_matches {} = request {
            self.calls.lock().unwrap().push("device matches");
            if self
                .fail_device_matches
                .load(std::sync::atomic::Ordering::Acquire)
            {
                return Ok(Response::remote_device_matches(Err(
                    runner_core::protocol::ClientError::msg("device matches unavailable"),
                )));
            }
            return Ok(Response::remote_device_matches(Ok(self
                .device_matches
                .lock()
                .unwrap()
                .clone())));
        }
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
                computer,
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
            return Ok(Response::remote_test_computer_endpoint(Ok(result)));
        }
        if let Request::remote_save_computer_endpoint {
            computer,
            route,
            address,
            port,
            attempt_id,
        } = request
        {
            self.calls.lock().unwrap().push("save computer endpoint");
            self.save_endpoint_requests.lock().unwrap().push((
                computer.clone(),
                route,
                address.clone(),
                port,
                attempt_id,
            ));
            self.test_endpoint_requests.lock().unwrap().push((
                computer.clone(),
                route,
                address.clone(),
                port,
                attempt_id,
            ));
            let probe = self
                .test_results_by_address
                .lock()
                .unwrap()
                .get(&address)
                .cloned()
                .or_else(|| self.next_test_result.lock().unwrap().clone())
                .unwrap_or(runner_core::remote::DirectEndpointTestResult::Reachable { rtt_ms: 2 });
            let response = match probe {
                runner_core::remote::DirectEndpointTestResult::Reachable { rtt_ms } => {
                    let mut list = self.computers.lock().unwrap();
                    let updated = list
                        .iter_mut()
                        .find(|c| c.id == computer)
                        .map(|c| {
                            let next_ep = runner_core::remote::DirectEndpoint {
                                address: address.clone(),
                                port,
                            };
                            match route {
                                RouteKind::Lan => {
                                    c.lan_endpoint = Some(next_ep);
                                    c.lan_diagnostic = None;
                                }
                                RouteKind::Tailscale => {
                                    c.tailscale_endpoint = Some(next_ep);
                                    c.tailscale_diagnostic = None;
                                }
                                RouteKind::Relay => {}
                            }
                            if self
                                .switch_active_route_on_endpoint_save
                                .load(std::sync::atomic::Ordering::Relaxed)
                            {
                                c.active_route = Some(route);
                            }
                            c.clone()
                        })
                        .unwrap_or_default();
                    runner_core::remote::DirectEndpointSaveResult::Saved {
                        rtt_ms,
                        computer: Box::new(updated),
                    }
                }
                runner_core::remote::DirectEndpointTestResult::Failed { kind, message } => {
                    runner_core::remote::DirectEndpointSaveResult::Failed { kind, message }
                }
            };
            return Ok(Response::remote_save_computer_endpoint(Ok(response)));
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
        if let Request::remote_retry_computer_route { computer, route } = request {
            self.calls.lock().unwrap().push("retry computer route");
            self.retry_route_requests
                .lock()
                .unwrap()
                .push((computer.clone(), route));
            let result =
                self.next_retry_result.lock().unwrap().clone().unwrap_or(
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
            return Ok(Response::remote_retry_computer_route(Ok(result)));
        }
        let mut status = self.status.lock().unwrap();
        let mut calls = self.calls.lock().unwrap();
        Ok(match request {
            Request::remote_status {} => {
                if self.fail_status.load(std::sync::atomic::Ordering::Acquire) {
                    Response::remote_status(Err(runner_core::protocol::ClientError::msg(
                        "status refresh unavailable",
                    )))
                } else {
                    Response::remote_status(Ok(status.clone()))
                }
            }
            Request::remote_trust {} => {
                calls.push("trust");
                if self.fail_trust.load(std::sync::atomic::Ordering::Acquire) {
                    Response::remote_trust(Err(runner_core::protocol::ClientError::msg(
                        "trust refresh unavailable",
                    )))
                } else {
                    Response::remote_trust(Ok(self.trust.lock().unwrap().clone()))
                }
            }
            Request::remote_device_matches {} => unreachable!("handled before locking status"),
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
                let relay_host_id = if account::signed_in(&status)
                    && !matches!(status.state, RemoteState::Paused)
                {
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
                if self.fail_reset.load(std::sync::atomic::Ordering::Acquire) {
                    return Ok(Response::remote_reset_identity(Err(
                        runner_core::protocol::ClientError::msg("reset save failed"),
                    )));
                }
                *status = RemoteStatus::default();
                self.computers.lock().unwrap().clear();
                let mut trust = self.trust.lock().unwrap();
                trust.devices.clear();
                trust.pin_set = false;
                trust.pin_locked = false;
                if let Some(fp) = self.next_reset_fingerprint.lock().unwrap().take() {
                    trust.fingerprint = Some(fp);
                }
                Response::remote_reset_identity(Ok(trust.clone()))
            }
            Request::remote_computers {} => {
                if self
                    .fail_computers
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    Response::remote_computers(Err(runner_core::protocol::ClientError::msg(
                        "Remote access reset did not finish; retry reset to clear old credentials.",
                    )))
                } else {
                    Response::remote_computers(Ok(self.computers.lock().unwrap().clone()))
                }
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
                        if policy.turned_off {
                            c.active_route = None;
                            c.active_rtt_ms = None;
                        }
                        c.route_pinned = !policy.is_default();
                        c.route_override = (!policy.is_default()).then_some(policy);
                        c.clone()
                    })
                    .unwrap_or_default();
                Response::remote_set_computer_routes(Ok(updated))
            }
            Request::remote_revoke_device { fingerprint } => {
                calls.push("revoke device");
                if let Some(err) = self.revoke_error.lock().unwrap().clone() {
                    return Ok(Response::remote_revoke_device(Err(
                        runner_core::protocol::ClientError::msg(err),
                    )));
                }
                self.revoked_devices
                    .lock()
                    .unwrap()
                    .push(fingerprint.clone());
                let mut trust = self.trust.lock().unwrap();
                trust.devices.retain(|d| d.fingerprint != fingerprint);
                self.device_matches
                    .lock()
                    .unwrap()
                    .matches
                    .retain(|m| m.device_fingerprint != fingerprint);
                Response::remote_revoke_device(Ok(trust.clone()))
            }
            Request::remote_revoke_device_with_coverage { fingerprint } => {
                calls.push("revoke device");
                if let Some(err) = self.revoke_error.lock().unwrap().clone() {
                    return Ok(Response::remote_revoke_device_with_coverage(Err(
                        runner_core::protocol::ClientError::msg(err),
                    )));
                }
                self.revoked_devices
                    .lock()
                    .unwrap()
                    .push(fingerprint.clone());
                let mut trust = self.trust.lock().unwrap();
                trust.devices.retain(|d| d.fingerprint != fingerprint);
                self.device_matches
                    .lock()
                    .unwrap()
                    .matches
                    .retain(|m| m.device_fingerprint != fingerprint);
                Response::remote_revoke_device_with_coverage(Ok(
                    runner_core::remote::RemoteRevokeResult {
                        trust: trust.clone(),
                        installation_blocked: self
                            .revoke_installation_blocked
                            .load(std::sync::atomic::Ordering::Acquire),
                        tailscale_node_blocked: false,
                    },
                ))
            }
            Request::remote_pair_link { link } => {
                calls.push("pair link");
                self.pair_links.lock().unwrap().push(link.0.clone());
                let parsed = runner_core::remote::PairingLink::parse(&link.0)
                    .map_err(|err| runner_core::protocol::ClientError::msg(err.to_string()))?;
                let paired = runner_core::remote::Computer {
                    id: parsed.fingerprint.clone(),
                    fingerprint: parsed.fingerprint.clone(),
                    name: parsed.name.unwrap_or_else(|| "Paired Host".into()),
                    paired: true,
                    online: true,
                    lan_endpoint: parsed
                        .lan
                        .map(|address| runner_core::remote::DirectEndpoint {
                            address,
                            port: parsed.port,
                        }),
                    tailscale_endpoint: parsed.tailscale.map(|address| {
                        runner_core::remote::DirectEndpoint {
                            address,
                            port: parsed.port,
                        }
                    }),
                    relay_host_id: parsed.relay_host_id,
                    ..Default::default()
                };
                self.computers.lock().unwrap().push(paired.clone());
                Response::remote_pair_link(Ok(paired))
            }
            Request::remote_import_computer_routes {
                computer,
                fingerprint,
                lan,
                tailscale,
            } => {
                calls.push("import computer routes");
                self.import_routes_requests.lock().unwrap().push((
                    computer.clone(),
                    fingerprint.clone(),
                    lan.clone(),
                    tailscale.clone(),
                ));
                let mut list = self.computers.lock().unwrap();
                let target = list.iter_mut().find(|c| c.id == computer).ok_or_else(|| {
                    runner_core::protocol::ClientError::msg("Computer not found.")
                })?;
                if target.fingerprint != fingerprint {
                    return Err(runner_core::protocol::ClientError::msg(
                        "Pairing link belongs to a different computer.",
                    ));
                }
                if let Some(lan) = lan {
                    target.lan_endpoint = Some(lan);
                    target.lan_diagnostic = None;
                }
                if let Some(ts) = tailscale {
                    target.tailscale_endpoint = Some(ts);
                    target.tailscale_diagnostic = None;
                }
                Response::remote_import_computer_routes(Ok(target.clone()))
            }
            _ => {
                return Err(runner_core::protocol::ClientError::msg(
                    "unused fixture request",
                ))
            }
        })
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        struct PendingEvents;
        impl runner_core::protocol::EventSubscription for PendingEvents {
            fn recv(
                &mut self,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<
                                runner_core::protocol::ClientEvent,
                                runner_core::protocol::EventError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(std::future::pending())
            }
        }
        Box::new(PendingEvents)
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
                assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());
                assert!(visual.debug_bounds("REMOTE_LAN_ADDRESS").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").is_some());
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

                // Both LAN and Relay active: global priority bar stays absent; per-computer routes govern order.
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
                assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());
                assert!(requests.priority_requests.lock().unwrap().is_empty());
            }
        });
    }
}

#[test]
fn computer_route_page_switches_port_validation_and_test_and_save() {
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
            relay_configured: true,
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
        assert!(visual.debug_bounds("REMOTE_COMPUTER_CHEVRON").is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_MENU_TRIGGER")
            .is_none());

        // Clicking a paired row opens the per-computer settings page in the same window.
        let row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
        visual.simulate_click(row.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());
        assert!(
            window
                .read_with(&cx, |root, _| {
                    let p = root.remote_client.ui.computer_page.as_ref().unwrap();
                    p.policy.use_default && p.policy.is_default()
                })
                .unwrap(),
            "paired row opens computer route page with use_default=true"
        );
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_LAN")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_TAILSCALE")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_RELAY")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTES_RESET")
            .is_none());

        // Toggling Relay off preserves use_default=true.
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
        assert!(last_policy.1.use_default);
        assert!(!last_policy.1.turned_off);

        // Turning off the last configured route (LAN) succeeds and sets turned_off=true.
        let lan_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_LAN_TOGGLE")
            .unwrap();
        visual.simulate_click(lan_toggle.center(), Default::default());
        cx.run_until_parked();
        let last_policy = requests
            .route_policy_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        assert!(last_policy.1.turned_off);
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PATH_OFF").is_some());

        // Re-enabling LAN clears turned_off while keeping Relay off.
        let lan_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_LAN_TOGGLE")
            .unwrap();
        visual.simulate_click(lan_toggle.center(), Default::default());
        cx.run_until_parked();
        let last_policy = requests
            .route_policy_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        assert!(!last_policy.1.turned_off);
        assert_eq!(last_policy.1.disabled, vec![RouteKind::Relay]);

        // Expand LAN inline: verify unchanged shows Test connection, edits show Cancel + Test & Save,
        // port boundaries 1..=65535 + blank port rejection, hostname acceptance, and no Auto-learn/Save anyway.
        let lan_body = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_LAN")
            .unwrap();
        visual.simulate_click(lan_body.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_INLINE_ROUTE_EDITOR").is_some());
        assert!(visual
            .debug_bounds("REMOTE_INLINE_TEST_CONNECTION")
            .is_some());
        assert!(visual.debug_bounds("REMOTE_INLINE_AUTO_LEARN").is_none());

        let expected_port_err = crate::ui::field::FieldValidation::error(crate::i18n::message(
            "remote.endpoint_port_invalid",
        ));
        window
            .update(&mut cx, |root, _, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("mac-studio.local", cx));
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").is_some());
        assert!(visual.debug_bounds("REMOTE_INLINE_CANCEL").is_some());
        for (port_text, valid) in [
            ("", false),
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
                        .computer_page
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
                        .computer_page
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
                    .computer_page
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
        let last_save = requests
            .save_endpoint_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        assert_eq!(
            (last_save.0, last_save.1, last_save.2, last_save.3),
            (
                studio.id.clone(),
                RouteKind::Lan,
                "192.168.1.99".into(),
                41921,
            )
        );
        assert!(last_save.4.is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_REACHABLE").is_some());
        // After save, unchanged saved fields flip back to Test connection.
        assert!(visual
            .debug_bounds("REMOTE_INLINE_TEST_CONNECTION")
            .is_some());

        // Blank address cannot be saved.
        let save_count_before = requests.save_endpoint_requests.lock().unwrap().len();
        window
            .update(&mut cx, |root, window, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("   ", cx));
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            requests.save_endpoint_requests.lock().unwrap().len(),
            save_count_before
        );

        // Back link returns to the overview.
        let back = visual.debug_bounds("REMOTE_COMPUTER_PAGE_BACK").unwrap();
        visual.simulate_click(back.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_none());
        assert!(visual.debug_bounds("REMOTE_DEVICES").is_some());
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
            let status = visual.debug_bounds("REMOTE_RELAY_STATUS").unwrap();
            let beta = visual.debug_bounds("REMOTE_RELAY_TILE_BETA").unwrap();
            assert!((px(20.)..=px(22.)).contains(&chip.size.height), "{chip:?}");
            assert!(beta.bottom() < link.top());
            assert!(link.bottom() < chip.top());
            assert!(status.right() < chip.left() && chip.right() < relay.right());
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
            assert!(visual.debug_bounds("REMOTE_TAILSCALE_TOGGLE").is_some());
            assert!(visual.debug_bounds("REMOTE_TAILSCALE_IPV4").is_some());
            let pill = visual.debug_bounds("REMOTE_TAILSCALE_LISTENING").unwrap();
            let ip_tile = visual.debug_bounds("REMOTE_TAILSCALE_IPV4").unwrap();
            assert!(pill.right() < ip_tile.left(), "{pill:?} {ip_tile:?}");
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
            assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());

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

            // 4. All 3 routes active -> global priority bar stays removed; order is per-computer.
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
            assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());

            // 5. Computer route page edits a Tailscale MagicDNS hostname inline via Test & Save.
            let status_for_page = requests.status.lock().unwrap().clone();
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client.open_computer_route_page(
                        &studio,
                        &status_for_page,
                        None,
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.run_until_parked();
            let ts_body = visual
                .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_TAILSCALE")
                .unwrap();
            visual.simulate_click(ts_body.center(), Default::default());
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    let editor = root
                        .remote_client
                        .ui
                        .computer_page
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
            let last_save = requests
                .save_endpoint_requests
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap();
            assert_eq!(
                (last_save.0, last_save.1, last_save.2, last_save.3),
                (
                    studio.id.clone(),
                    RouteKind::Tailscale,
                    "workstation.tail1a2b.ts.net".into(),
                    41925,
                )
            );
            assert!(last_save.4.is_some());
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
                assert!(visual.debug_bounds("REMOTE_INCOMING_HINT").is_none());
                assert!(visual.debug_bounds("REMOTE_ROUTES_CARD").is_some());
                assert!(visual.debug_bounds("REMOTE_DEVICES").is_some());
                assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());
                assert!(visual.debug_bounds("REMOTE_LAN_FIREWALL_HINT").is_none());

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

        // Paired computer row shows a trailing chevron instead of a pencil menu.
        assert!(visual.debug_bounds("REMOTE_COMPUTER_CHEVRON").is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_MENU_TRIGGER")
            .is_none());

        // State 2: LAN timed out -> Relay fallback shows clickable amber warning badge that opens LAN expanded inline.
        let manual_failed = runner_core::remote::Computer {
            id: "2222 3333 4444 5555 6666".into(),
            fingerprint: "2222 3333 4444 5555 6666".into(),
            relay_host_id: Some("43".into()),
            relay_configured: true,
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
            assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());
            assert!(visual.debug_bounds("REMOTE_INLINE_ROUTE_EDITOR").is_some());
            assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_some());
            assert!(visual.debug_bounds("REMOTE_ROUTE_RETRY_LAN").is_some());
            let back = visual.debug_bounds("REMOTE_COMPUTER_PAGE_BACK").unwrap();
            visual.simulate_click(back.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_none());
        }

        // State 3: Quiet off-LAN fallback -> no amber row badge, clicking route pill opens page where expanding LAN shows diagnostic.
        let auto_off_lan = runner_core::remote::Computer {
            id: "3333 4444 5555 6666 7777".into(),
            fingerprint: "3333 4444 5555 6666 7777".into(),
            relay_host_id: Some("44".into()),
            relay_configured: true,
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
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_WARNING")
            .is_none());
        let pill = visual.debug_bounds("REMOTE_COMPUTER_ROUTE_PILL").unwrap();
        visual.simulate_click(pill.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());
        let lan_body = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_LAN")
            .unwrap();
        visual.simulate_click(lan_body.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_some());
        let back = visual.debug_bounds("REMOTE_COMPUTER_PAGE_BACK").unwrap();
        visual.simulate_click(back.center(), Default::default());
        cx.run_until_parked();

        // State 4: Relay-only paired host -> shows [+ LAN / TS] pill opening computer page ready to add.
        let relay_only = runner_core::remote::Computer {
            id: "4444 5555 6666 7777 8888".into(),
            fingerprint: "4444 5555 6666 7777 8888".into(),
            relay_host_id: Some("45".into()),
            relay_configured: true,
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
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());
        assert!(visual.debug_bounds("REMOTE_ROUTE_ADD_LAN").is_some());
        assert!(visual.debug_bounds("REMOTE_ROUTE_ADD_TAILSCALE").is_some());
    }
}

#[test]
fn computer_route_page_probe_states_cancel_mismatch_and_retry_now() {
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
            relay_configured: true,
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

        // Open computer route page via [+ LAN / TS] and click + Add on LAN.
        let add_pill = visual.debug_bounds("REMOTE_COMPUTER_ADD_DIRECT").unwrap();
        visual.simulate_click(add_pill.center(), Default::default());
        cx.run_until_parked();
        let add_lan = visual.debug_bounds("REMOTE_ROUTE_ADD_LAN").unwrap();
        visual.simulate_click(add_lan.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTE_ADD_LAN").is_none());

        // 1. Testing… + Cancel sends cancel RPC and discards stale in-flight probe without saving.
        *requests.next_test_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 2 });
        window
            .update(&mut cx, |root, window, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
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
        assert_eq!(
            requests.cancel_endpoint_test_requests.lock().unwrap().len(),
            1,
            "cancelling an in-flight probe must send remote_cancel_computer_endpoint_test"
        );
        assert!(
            window
                .read_with(&cx, |root, _| {
                    root.remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .unwrap()
                        .editor
                        .as_ref()
                        .unwrap()
                        .saved_endpoint
                        .is_none()
                })
                .unwrap(),
            "cancelling an in-flight probe must not save a draft"
        );

        // 2. TimedOut -> shows amber callout + Retry, NO Save anyway button, nothing saved.
        *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
            kind: DirectProbeFailureKind::TimedOut,
            message: "Direct connection timed out.".into(),
        });
        let test_btn = visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").unwrap();
        visual.simulate_click(test_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_RETRY").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_SAVE_ANYWAY").is_none());

        // 3. ConnectionRefused -> Retry -> Verified & Saved.
        *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
            kind: DirectProbeFailureKind::ConnectionRefused,
            message: "Connection refused.".into(),
        });
        let retry_btn = visual.debug_bounds("REMOTE_PROBE_RETRY").unwrap();
        visual.simulate_click(retry_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_SAVE_ANYWAY").is_none());
        *requests.next_test_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 3 });
        let retry_btn = visual.debug_bounds("REMOTE_PROBE_RETRY").unwrap();
        visual.simulate_click(retry_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_REACHABLE").is_some());
        assert!(visual
            .debug_bounds("REMOTE_INLINE_TEST_CONNECTION")
            .is_some());

        // 4. HostMismatch -> danger callout ("A different computer answered"), NO Save anyway button.
        window
            .update(&mut cx, |root, _, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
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
        cx.run_until_parked();
        *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
            kind: DirectProbeFailureKind::HostMismatch,
            message: "Host key mismatch.".into(),
        });
        let test_btn = visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").unwrap();
        visual.simulate_click(test_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_MISMATCH").is_some());
        assert!(
            visual.debug_bounds("REMOTE_PROBE_SAVE_ANYWAY").is_none(),
            "HostMismatch must not offer Save anyway"
        );
        // Cancel reverts draft back to saved 192.168.1.42 without saving .99.
        let cancel_btn = visual.debug_bounds("REMOTE_INLINE_CANCEL").unwrap();
        visual.simulate_click(cancel_btn.center(), Default::default());
        cx.run_until_parked();
        assert!(visual
            .debug_bounds("REMOTE_INLINE_TEST_CONNECTION")
            .is_some());

        // 5. Live remote/route-diagnostic event updates open expanded LAN route and Retry now clears it.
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
        assert!(visual.debug_bounds("REMOTE_ROUTE_DIAGNOSTIC_LAN").is_some());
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
    }
}

#[test]
fn reopen_inline_editor_cancel_retry_lock_and_truthful_reachable_copy() {
    use crate::surfaces::remote_client::route_controls::InlineProbeState;
    use runner_core::remote::{
        DirectEndpoint, DirectEndpointTestResult, DirectProbeFailureKind, DirectRouteDiagnostic,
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
            relay_configured: true,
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

        // 1. Start test A (Reachable for .42), collapse editor, reopen same route, start test B (TimedOut for .99).
        //    Monotonic attempt/editor IDs cancel A on daemon, discard A's late result, and display B's TimedOut.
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
                    .open_inline_route_editor(RouteKind::Lan, true, window, cx);
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.42", cx));
                root.remote_client.submit_inline_route_test(window, cx);

                // Collapse while A is in flight, reopen same route, start B.
                root.remote_client.collapse_expanded_route(Some(window), cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, true, window, cx);
                let editor_b = root
                    .remote_client
                    .ui
                    .computer_page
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
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_some());
        assert!(visual.debug_bounds("REMOTE_PROBE_REACHABLE").is_none());

        // 2. Reverse race: late Failed from cancelled test C must NOT affect a freshly reopened Idle editor.
        requests.test_results_by_address.lock().unwrap().insert(
            "192.168.1.43".into(),
            DirectEndpointTestResult::Failed {
                kind: DirectProbeFailureKind::TimedOut,
                message: "Timed out.".into(),
            },
        );
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client.collapse_expanded_route(Some(window), cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, true, window, cx);
                let editor_c = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor_c
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.43", cx));
                root.remote_client.submit_inline_route_test(window, cx);
                root.remote_client.collapse_expanded_route(Some(window), cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, true, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_PROBE_FAILED").is_none());

        // 3. Truthful Verified state: when Relay stays ranked #1 and active_route remains Relay after save,
        //    upgraded_from stays None; when active_route switches to LAN, upgraded_from records Relay.
        requests
            .switch_active_route_on_endpoint_save
            .store(false, std::sync::atomic::Ordering::Relaxed);
        window
            .update(&mut cx, |root, window, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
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
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                assert!(
                    matches!(
                        editor.probe,
                        InlineProbeState::Verified {
                            rtt_ms: 2,
                            saved: true,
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
        requests.test_results_by_address.lock().unwrap().insert(
            "192.168.1.44".into(),
            DirectEndpointTestResult::Reachable { rtt_ms: 2 },
        );
        window
            .update(&mut cx, |root, window, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, cx| f.set_text("192.168.1.44", cx));
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, _| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                assert!(
                    matches!(
                        editor.probe,
                        InlineProbeState::Verified {
                            rtt_ms: 2,
                            saved: true,
                            previous_route: Some(RouteKind::Relay),
                            upgraded_from: Some(RouteKind::Relay),
                        }
                    ),
                    "observed Relay -> LAN switch must set upgraded_from: {:?}",
                    editor.probe
                );
            })
            .unwrap();

        // 4. Switch clicks supersede an in-flight Retry now immediately and invalidate its late result.
        let mut with_diag = office.clone();
        with_diag.lan_endpoint = Some(DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        });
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
        *requests.next_retry_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 4 });
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client.open_computer_route_page(
                    &with_diag,
                    &status,
                    Some(RouteKind::Lan),
                    window,
                    cx,
                );
            })
            .unwrap();
        let mut visual_retry = VisualTestContext::from_window(window.into(), &cx);
        visual_retry.run_until_parked();
        let lan_toggle = visual_retry
            .debug_bounds("REMOTE_COMPUTER_ROUTE_LAN_TOGGLE")
            .unwrap();
        // Start Retry now (queued in flight, not yet resolved), then immediately click the LAN
        // switch while retrying_route == Some(Lan).
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client
                    .retry_computer_route(RouteKind::Lan, window, cx);
                assert_eq!(
                    root.remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .unwrap()
                        .retrying_route,
                    Some(RouteKind::Lan)
                );
            })
            .unwrap();
        visual_retry.simulate_click(lan_toggle.center(), Default::default());
        cx.run_until_parked();
        assert!(
            requests
                .retry_route_requests
                .lock()
                .unwrap()
                .iter()
                .any(|(id, route)| id == &with_diag.id && *route == RouteKind::Lan),
            "Retry now must have been dispatched before the switch superseded it"
        );
        let saved_policy = requests
            .route_policy_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("switch click during Retry now must persist immediately");
        assert!(saved_policy.1.disabled.contains(&RouteKind::Lan));
        window
            .read_with(&cx, |root, _| {
                let page = root.remote_client.ui.computer_page.as_ref().unwrap();
                assert_eq!(page.retrying_route, None);
                assert_eq!(
                    page.retry_reachable, None,
                    "late superseded retry result must not populate retry_reachable"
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
                    .open_computer_route_page(&office, &status, None, window, cx);
                root.remote_client
                    .open_inline_route_editor(RouteKind::Lan, true, window, cx);
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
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
                    assert_eq!(pair[0].size.height, pair[1].size.height);
                    assert!(pair[0].size.height <= px(112.));
                }
                for selector in [
                    "REMOTE_LAN_TOGGLE",
                    "REMOTE_TAILSCALE_TOGGLE",
                    "REMOTE_RELAY_TOGGLE",
                ] {
                    assert!(visual.debug_bounds(selector).is_some(), "{selector}");
                }
                assert!(visual.debug_bounds("REMOTE_PIN_SETUP_ROW").is_none());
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
                click(&mut visual, "REMOTE_LAN_TOGGLE");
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
                assert!(visual.debug_bounds("REMOTE_PRIORITY_BAR").is_none());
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
                    click(&mut visual, "REMOTE_LAN_TOGGLE");
                    assert_eq!(
                        requests.lan_requests.lock().unwrap().as_slice(),
                        &[(true, None), (false, None)],
                        "the dismissing click must not reach the LAN switch"
                    );
                    assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_none());
                    assert!(visual.debug_bounds("REMOTE_RELAY_POPOVER_BETA").is_none());
                }
                click(&mut visual, "REMOTE_RELAY_TOGGLE");
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"pause"));
                assert!(visual.debug_bounds("REMOTE_RELAY_PAUSED").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_STATUS").is_none());
                assert!(visual.debug_bounds("REMOTE_RELAY_TILE_BETA").is_some());
                assert!(visual.debug_bounds("REMOTE_ACCOUNT_LINK").is_some());
                assert!(visual.debug_bounds("REMOTE_PIN_SET").is_some());
                click(&mut visual, "REMOTE_RELAY_TOGGLE");
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"resume"));
                assert!(visual.debug_bounds("REMOTE_RELAY_STATUS").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_PAUSED").is_none());
                click(&mut visual, "REMOTE_RELAY_STATUS");
                click(&mut visual, "REMOTE_LISTENER_DISABLE");
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"pause"));
                click(&mut visual, "REMOTE_RELAY_TOGGLE");
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"resume"));
                click(&mut visual, "REMOTE_TAILSCALE_TOGGLE");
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

#[test]
fn computer_route_settings_page_drag_reorder_turned_off_relay_test_and_link_import() {
    use crate::surfaces::remote_client::route_controls::RelayProbeState;
    use runner_core::remote::{
        DirectEndpoint, DirectEndpointTestResult, DirectProbeFailureKind, PairingLink, Secret,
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
        let studio = runner_core::remote::Computer {
            id: "1111 2222 3333 4444 5555".into(),
            fingerprint: "1111 2222 3333 4444 5555".into(),
            relay_host_id: Some("42".into()),
            relay_configured: true,
            name: "Mac Studio".into(),
            online: true,
            paired: true,
            paired_at: Some("2026-12-12T10:00:00Z".into()),
            info: runner_core::remote::HostInfo {
                hostname: "Mac-Studio".into(),
                platform: "macos".into(),
                arch: "arm64".into(),
                os_version: "15.0".into(),
                runner_version: "0.22.0".into(),
            },
            available_routes: vec![RouteKind::Relay],
            active_route: Some(RouteKind::Relay),
            active_rtt_ms: Some(37),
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
            host_name: Some("MacBook Pro".into()),
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            direct_port: 42100,
            route_priority: RouteKind::default_priority(),
            ..Default::default()
        };
        *requests.status.lock().unwrap() = status.clone();
        let incoming_device_fp = "aaaa bbbb cccc dddd eeee".to_owned();
        let initial_trust = RemoteTrust {
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            devices: vec![runner_core::remote::PairedDevice {
                fingerprint: incoming_device_fp.clone(),
                name: "Mac Studio".into(),
                public_key: String::new(),
                paired_at: chrono::Utc::now(),
                last_seen_at: chrono::Utc::now(),
                connected: false,
                kind: runner_core::remote::DeviceKind::Computer,
                connected_route: None,
            }],
            ..Default::default()
        };
        *requests.trust.lock().unwrap() = initial_trust.clone();
        *requests.device_matches.lock().unwrap() = runner_core::remote::RemoteDeviceMatches {
            revision: 1,
            matches: vec![runner_core::remote::RemoteDeviceMatch {
                computer_id: studio.id.clone(),
                device_fingerprint: incoming_device_fp.clone(),
            }],
        };
        let window = switch_window(&mut cx, &store, temp.path(), "computer-route-page-full");
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(requests.clone());
            store.remote_status = Some(status.clone());
            store.remote_trust = Some(initial_trust.clone());
            store.remote_device_matches =
                std::collections::HashMap::from([(studio.id.clone(), incoming_device_fp.clone())]);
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

        // Open computer page from overview row; verify both narrow (<560px) and wide widths render cleanly.
        let row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
        visual.simulate_click(row.center(), Default::default());
        cx.run_until_parked();
        for width in [680., 1180.] {
            visual.simulate_resize(size(px(width), px(960.)));
            visual.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());
            assert!(visual.debug_bounds("REMOTE_COMPUTER_PATH_CARD").is_some());
            assert!(visual.debug_bounds("REMOTE_COMPUTER_PASTE_LINK").is_some());
            assert!(visual
                .debug_bounds("REMOTE_COMPUTER_PAIRING_CARD")
                .is_some());
            assert!(visual
                .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
                .is_some());
            assert!(visual.debug_bounds("REMOTE_COMPUTER_FORGET").is_some());
        }

        // 0. Finding 8: Adding a new direct route prefills 41920 (NOT this computer's incoming port 42100),
        //    and collapsing removes page.editor completely.
        let add_lan = visual.debug_bounds("REMOTE_ROUTE_ADD_LAN").unwrap();
        visual.simulate_click(add_lan.center(), Default::default());
        cx.run_until_parked();
        window
            .read_with(&cx, |root, cx| {
                let page = root.remote_client.ui.computer_page.as_ref().unwrap();
                let editor = page.editor.as_ref().unwrap();
                assert_eq!(
                    editor.port_field.read(cx).text(),
                    "41920",
                    "new direct route must prefill 41920, not local incoming port 42100"
                );
            })
            .unwrap();
        let lan_body = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_LAN")
            .unwrap();
        visual.simulate_click(lan_body.center(), Default::default());
        cx.run_until_parked();
        window
            .read_with(&cx, |root, _| {
                let page = root.remote_client.ui.computer_page.as_ref().unwrap();
                assert!(page.expanded_route.is_none());
                assert!(
                    page.editor.is_none(),
                    "collapsing a route must drop the hidden InlineRouteEditor"
                );
            })
            .unwrap();

        // 1. Paste pairing link: malformed and different-computer links are rejected before writing;
        //    once parsed, the raw URI and secret are cleared immediately and hidden from the review modal;
        //    matching link with 2 new addresses imports atomically in one save without sending the secret.
        let paste_card = visual.debug_bounds("REMOTE_COMPUTER_PASTE_LINK").unwrap();
        visual.simulate_click(paste_card.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_DIALOG").is_some());
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_FIELD").is_some());

        // Malformed link rejected.
        window
            .update(&mut cx, |root, window, cx| {
                let dialog = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .link_dialog
                    .as_ref()
                    .unwrap();
                dialog
                    .field
                    .update(cx, |f, fcx| f.set_text("not-a-link", fcx));
                root.remote_client.submit_import_link(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_ERROR").is_some());
        assert!(requests.import_routes_requests.lock().unwrap().is_empty());

        // Different computer fingerprint rejected before writing, and raw secret is cleared & hidden.
        let wrong_secret = "pair-secret-wrong-000001";
        let wrong_link = PairingLink {
            fingerprint: "9999 8888 7777 6666 5555".into(),
            secret: Secret(wrong_secret.into()),
            name: Some("Other Mac".into()),
            lan: Some("192.168.1.77".into()),
            tailscale: None,
            port: 41920,
            relay_host_id: Some("99".into()),
            origin: runner_core::remote::DEFAULT_ORIGIN.into(),
        }
        .encode()
        .unwrap();
        window
            .update(&mut cx, |root, window, cx| {
                let dialog = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .link_dialog
                    .as_ref()
                    .unwrap();
                dialog
                    .field
                    .update(cx, |f, fcx| f.set_text(wrong_link.0.clone(), fcx));
                root.remote_client.submit_import_link(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_MISMATCH").is_some());
        assert!(
            visual.debug_bounds("REMOTE_IMPORT_LINK_FIELD").is_none(),
            "parsed link review must hide the raw input field so k= is never shown"
        );
        window
            .read_with(&cx, |root, cx| {
                let dialog = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .link_dialog
                    .as_ref()
                    .unwrap();
                assert!(dialog.field.read(cx).text().is_empty());
            })
            .unwrap();
        assert!(requests.import_routes_requests.lock().unwrap().is_empty());

        // Click "Paste a different link" to clear the mismatch review and paste the matching link.
        let paste_another = visual
            .debug_bounds("REMOTE_IMPORT_LINK_PASTE_ANOTHER")
            .unwrap();
        visual.simulate_click(paste_another.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_FIELD").is_some());

        // Matching link with both LAN and Tailscale -> preview full fingerprint & both routes,
        // secret cleared from input and hidden, submit imports atomically without secret over IPC.
        let match_secret = "pair-secret-match-000001";
        let matching_link = PairingLink {
            fingerprint: studio.fingerprint.clone(),
            secret: Secret(match_secret.into()),
            name: Some("Mac Studio".into()),
            lan: Some("192.168.1.42".into()),
            tailscale: Some("mac-studio.tail1a2b.ts.net".into()),
            port: 41920,
            relay_host_id: Some("42".into()),
            origin: runner_core::remote::DEFAULT_ORIGIN.into(),
        }
        .encode()
        .unwrap();
        window
            .update(&mut cx, |root, window, cx| {
                let dialog = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .link_dialog
                    .as_ref()
                    .unwrap();
                dialog
                    .field
                    .update(cx, |f, fcx| f.set_text(matching_link.0.clone(), fcx));
                // Calling submit before the observer prepares the review must NOT bypass preview.
                root.remote_client.submit_import_link(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(
            requests.import_routes_requests.lock().unwrap().is_empty(),
            "pasting a link must prepare the review preview with 0 RPCs before confirmation"
        );
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_PREVIEW").is_some());
        assert!(visual
            .debug_bounds("REMOTE_IMPORT_LINK_FINGERPRINT")
            .is_some());
        assert!(
            visual.debug_bounds("REMOTE_IMPORT_LINK_FIELD").is_none(),
            "matching link review must show only fingerprint and endpoints, not raw link"
        );
        window
            .update(&mut cx, |root, window, cx| {
                let dialog = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .link_dialog
                    .as_ref()
                    .unwrap();
                assert!(dialog.field.read(cx).text().is_empty());
                assert!(
                    dialog.focus.is_focused(window),
                    "parsing must transfer focus off the removed input onto the review dialog"
                );
                let debug_parsed = format!("{:?}", dialog.parsed);
                assert!(!debug_parsed.contains(match_secret));
                assert!(!debug_parsed.contains("runner://"));
            })
            .unwrap();
        // Confirming from the review dispatches exactly 1 RPC, and Escape/scrim cannot dismiss while saving.
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client.submit_import_link(window, cx);
                assert!(
                    root.remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .unwrap()
                        .link_dialog
                        .as_ref()
                        .unwrap()
                        .saving
                );
                // Guard: close_import_link_dialog while saving must be ignored so the response is not lost.
                root.remote_client
                    .close_import_link_dialog(Some(window), cx);
                assert!(
                    root.remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .unwrap()
                        .link_dialog
                        .is_some(),
                    "scrim/Escape must not dismiss import dialog while saving"
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_DIALOG").is_none());
        assert_eq!(
            requests.import_routes_requests.lock().unwrap().as_slice(),
            &[(
                studio.id.clone(),
                studio.fingerprint.clone(),
                Some(DirectEndpoint {
                    address: "192.168.1.42".into(),
                    port: 41920,
                }),
                Some(DirectEndpoint {
                    address: "mac-studio.tail1a2b.ts.net".into(),
                    port: 41920,
                }),
            )]
        );
        // Both direct routes now show switches instead of + Add.
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_LAN_TOGGLE")
            .is_some());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_TAILSCALE_TOGGLE")
            .is_some());

        // Reopening with the same unchanged link leaves submit no-op (no extra import RPC).
        let paste_card = visual.debug_bounds("REMOTE_COMPUTER_PASTE_LINK").unwrap();
        visual.simulate_click(paste_card.center(), Default::default());
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, cx| {
                let dialog = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .link_dialog
                    .as_ref()
                    .unwrap();
                dialog
                    .field
                    .update(cx, |f, fcx| f.set_text(matching_link.0.clone(), fcx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client.submit_import_link(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(requests.import_routes_requests.lock().unwrap().len(), 1);
        let cancel = visual.debug_bounds("REMOTE_IMPORT_LINK_CANCEL").unwrap();
        visual.simulate_click(cancel.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_DIALOG").is_none());

        // 2. Expand Runner relay and run Test relay (reachable + failed+Retry).
        let relay_body = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_RELAY")
            .unwrap();
        visual.simulate_click(relay_body.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_RELAY_EXPANDED").is_some());
        *requests.next_test_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 29 });
        let test_relay = visual.debug_bounds("REMOTE_RELAY_TEST_BUTTON").unwrap();
        visual.simulate_click(test_relay.center(), Default::default());
        cx.run_until_parked();
        assert!(visual
            .debug_bounds("REMOTE_RELAY_PROBE_REACHABLE")
            .is_some());
        window
            .read_with(&cx, |root, _| {
                assert_eq!(
                    root.remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .unwrap()
                        .relay_probe,
                    RelayProbeState::Reachable { rtt_ms: 29 }
                );
            })
            .unwrap();
        *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
            kind: DirectProbeFailureKind::Unreachable,
            message: "Relay unreachable".into(),
        });
        let test_relay = visual.debug_bounds("REMOTE_RELAY_TEST_BUTTON").unwrap();
        visual.simulate_click(test_relay.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_RELAY_PROBE_FAILED").is_some());
        assert!(visual.debug_bounds("REMOTE_RELAY_PROBE_RETRY").is_some());

        // 3. Single-row expansion, grip-only drag reorder with expanded editor staying attached to LAN,
        //    cancelled drag changing nothing, and Reset to default keeping switches intact.
        let lan_body = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_LAN")
            .unwrap();
        visual.simulate_click(lan_body.center(), Default::default());
        cx.run_until_parked();
        // Expanding LAN collapsed Relay (only one row open at a time).
        assert!(visual.debug_bounds("REMOTE_RELAY_EXPANDED").is_none());
        assert!(visual.debug_bounds("REMOTE_INLINE_ROUTE_EDITOR").is_some());
        // Type an unsaved draft into LAN before dragging LAN below Tailscale.
        window
            .update(&mut cx, |root, _, cx| {
                let editor = root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .editor
                    .as_ref()
                    .unwrap();
                editor
                    .address_field
                    .update(cx, |f, fcx| f.set_text("192.168.1.99", fcx));
            })
            .unwrap();
        cx.run_until_parked();

        // Dragging on the row body (not the grip) must NOT initiate a drag.
        let body_drag_start = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_TAILSCALE")
            .unwrap();
        let body_drag_end = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_ROW_RELAY")
            .unwrap();
        visual.simulate_mouse_down(
            body_drag_start.center(),
            gpui::MouseButton::Left,
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(
                body_drag_start.center().x,
                body_drag_start.center().y + px(12.),
            ),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(
            body_drag_end.center(),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        window
            .read_with(&cx, |root, cx| {
                assert!(!cx.has_active_drag(), "row body must not start a drag");
                assert!(root
                    .remote_client
                    .ui
                    .computer_page
                    .as_ref()
                    .unwrap()
                    .dragged
                    .is_none());
            })
            .unwrap();
        visual.simulate_mouse_up(
            body_drag_end.center(),
            gpui::MouseButton::Left,
            Default::default(),
        );
        visual.run_until_parked();

        // Adjacent no-op drag: dropping first LAN on the TOP half of second Tailscale shows no
        // insertion line, saves nothing, and preserves use_default = true.
        let policy_count_before = requests.route_policy_requests.lock().unwrap().len();
        let lan_grip = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_GRIP_LAN")
            .unwrap();
        let ts_row = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_ROW_TAILSCALE")
            .unwrap();
        let noop_pt = gpui::point(ts_row.center().x, ts_row.top() + px(4.));
        visual.simulate_mouse_down(
            lan_grip.center(),
            gpui::MouseButton::Left,
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(lan_grip.center().x, lan_grip.center().y + px(10.)),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(noop_pt, Some(gpui::MouseButton::Left), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTE_DROP_BEFORE").is_none());
        assert!(visual.debug_bounds("REMOTE_ROUTE_DROP_AFTER").is_none());
        visual.simulate_mouse_up(noop_pt, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert_eq!(
            requests.route_policy_requests.lock().unwrap().len(),
            policy_count_before,
            "adjacent no-op drag must not save a custom order or drop default inheritance"
        );
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTES_RESET")
            .is_none());

        // Cancelled drag outside the routes card must NOT change policy or drop the draft.
        let policy_count_before = requests.route_policy_requests.lock().unwrap().len();
        let lan_grip = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_GRIP_LAN")
            .unwrap();
        let ts_row = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_ROW_TAILSCALE")
            .unwrap();
        let routes_card = visual.debug_bounds("REMOTE_COMPUTER_ROUTES_CARD").unwrap();
        let outside = gpui::point(routes_card.center().x, routes_card.bottom() + px(90.));
        visual.simulate_mouse_down(
            lan_grip.center(),
            gpui::MouseButton::Left,
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(lan_grip.center().x, lan_grip.center().y + px(10.)),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(ts_row.center().x, ts_row.bottom() - px(4.)),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTE_DROP_AFTER").is_some());
        // Mid-drag: Priority header keeps committed order (LAN before Tailscale) until drop (qDFLS).
        let chip_lan_mid = visual
            .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_LAN")
            .unwrap();
        let chip_ts_mid = visual
            .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_TAILSCALE")
            .unwrap();
        assert!(
            chip_lan_mid.left() < chip_ts_mid.left(),
            "priority header must renumber on drop, not mid-drag"
        );
        visual.simulate_mouse_move(outside, Some(gpui::MouseButton::Left), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_ROUTE_DROP_AFTER").is_none());
        visual.simulate_mouse_up(outside, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert_eq!(
            requests.route_policy_requests.lock().unwrap().len(),
            policy_count_before,
            "cancelled drag must not save order"
        );

        // Actual drag of LAN grip onto bottom half of Tailscale row reorders to [Tailscale, Lan, Relay]
        // while keeping LAN expanded with its unsaved draft attached.
        let lan_grip = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_GRIP_LAN")
            .unwrap();
        let ts_row = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_ROW_TAILSCALE")
            .unwrap();
        let drop_pt = gpui::point(ts_row.center().x, ts_row.bottom() - px(4.));
        visual.simulate_mouse_down(
            lan_grip.center(),
            gpui::MouseButton::Left,
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(
            gpui::point(lan_grip.center().x, lan_grip.center().y + px(10.)),
            Some(gpui::MouseButton::Left),
            Default::default(),
        );
        visual.run_until_parked();
        visual.simulate_mouse_move(drop_pt, Some(gpui::MouseButton::Left), Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_up(drop_pt, gpui::MouseButton::Left, Default::default());
        visual.run_until_parked();
        let reordered = requests
            .route_policy_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        assert!(!reordered.1.use_default);
        assert_eq!(
            reordered.1.order,
            vec![RouteKind::Tailscale, RouteKind::Lan, RouteKind::Relay]
        );
        window
            .read_with(&cx, |root, cx| {
                let page = root.remote_client.ui.computer_page.as_ref().unwrap();
                assert_eq!(page.expanded_route, Some(RouteKind::Lan));
                assert_eq!(
                    page.editor.as_ref().unwrap().address_field.read(cx).text(),
                    "192.168.1.99"
                );
            })
            .unwrap();
        // Priority header chips now put Tailscale before LAN visually.
        let chip_ts = visual
            .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_TAILSCALE")
            .unwrap();
        let chip_lan = visual
            .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_LAN")
            .unwrap();
        assert!(chip_ts.left() < chip_lan.left());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTES_RESET")
            .is_some());

        // Turn Relay switch off, then click Reset to default: clears ONLY use_default and keeps Relay off.
        let relay_toggle = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_RELAY_TOGGLE")
            .unwrap();
        visual.simulate_click(relay_toggle.center(), Default::default());
        cx.run_until_parked();
        let reset_btn = visual.debug_bounds("REMOTE_COMPUTER_ROUTES_RESET").unwrap();
        visual.simulate_click(reset_btn.center(), Default::default());
        cx.run_until_parked();
        let after_reset = requests
            .route_policy_requests
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap();
        assert!(after_reset.1.use_default);
        assert!(after_reset.1.order.is_empty());
        assert_eq!(after_reset.1.disabled, vec![RouteKind::Relay]);
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_ROUTES_RESET")
            .is_none());

        // 4. Turn off remaining switches (LAN + Tailscale) -> Turned off on page AND overview,
        //    and saved endpoints stay intact.
        for toggle_sel in [
            "REMOTE_COMPUTER_ROUTE_LAN_TOGGLE",
            "REMOTE_COMPUTER_ROUTE_TAILSCALE_TOGGLE",
        ] {
            let toggle = visual.debug_bounds(toggle_sel).unwrap();
            visual.simulate_click(toggle.center(), Default::default());
            cx.run_until_parked();
        }
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PATH_OFF").is_some());
        let saved = requests.computers.lock().unwrap()[0].clone();
        assert_eq!(
            saved.lan_endpoint,
            Some(DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            })
        );
        assert_eq!(
            saved.tailscale_endpoint,
            Some(DirectEndpoint {
                address: "mac-studio.tail1a2b.ts.net".into(),
                port: 41920,
            })
        );

        // Return to overview: Turned off peer shows no RTT pill or route pill, and topology shows no active edge.
        let back = visual.debug_bounds("REMOTE_COMPUTER_PAGE_BACK").unwrap();
        visual.simulate_click(back.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_none());
        assert!(visual.debug_bounds("REMOTE_COMPUTER_ROUTE_PILL").is_none());
        assert!(visual.debug_bounds("REMOTE_TOPOLOGY_RTT").is_none());

        // Opening the Turned off computer as a remote workspace directs the user to route settings.
        let turned_off_computer = requests.computers.lock().unwrap()[0].clone();
        window
            .update(&mut cx, |root, window, cx| {
                root.route = crate::AppRoute::Chat;
                root.visit_computer(turned_off_computer, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let open_routes = visual.debug_bounds("REMOTE_RECONNECT_ACTION").unwrap();
        visual.simulate_click(open_routes.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PATH_OFF").is_some());

        // Finding 4: Revoke incoming access on a real two-way pairing revokes the matched
        // incoming device key (distinct from the outgoing host fingerprint).
        let revoke_btn = visual
            .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
            .unwrap();
        visual.simulate_click(revoke_btn.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            requests.revoked_devices.lock().unwrap().as_slice(),
            &[incoming_device_fp],
            "Revoke incoming access must pass the matched incoming device key, not host fingerprint"
        );
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
            .is_none());
    }
}

#[test]
fn review_regressions_ambiguous_incoming_active_incoming_turned_off_and_import_clears_stale_probe()
{
    use runner_core::remote::{
        Computer, ComputerRoutePolicy, DirectEndpoint, DirectEndpointTestResult, PairingLink,
        RouteKind, Secret,
    };
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let requests = Arc::new(RemoteRequests::default());
    let studio = Computer {
        id: "2f4b 9d01 38ac 1232 931f".into(),
        fingerprint: "2f4b 9d01 38ac 1232 931f".into(),
        relay_host_id: Some("42".into()),
        relay_configured: true,
        name: "Mac Studio".into(),
        online: true,
        paired: true,
        lan_endpoint: Some(DirectEndpoint {
            address: "192.168.1.42".into(),
            port: 41920,
        }),
        route_override: Some(ComputerRoutePolicy {
            use_default: false,
            order: vec![RouteKind::Relay, RouteKind::Tailscale, RouteKind::Lan],
            disabled: vec![RouteKind::Lan, RouteKind::Relay],
            turned_off: true,
        }),
        ..Default::default()
    };
    let duplicate_name_studio = Computer {
        id: "1111 2222 3333 4444 5555".into(),
        fingerprint: "1111 2222 3333 4444 5555".into(),
        name: "Mac Studio".into(),
        online: false,
        paired: true,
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
        host_name: Some("MacBook Pro".into()),
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        route_priority: RouteKind::default_priority(),
        ..Default::default()
    };
    let active_incoming_trust = RemoteTrust {
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        devices: vec![runner_core::remote::PairedDevice {
            fingerprint: "dddd cccc bbbb aaaa 0001".into(),
            name: "Mac Studio".into(),
            public_key: String::new(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: true,
            kind: runner_core::remote::DeviceKind::Computer,
            connected_route: Some(RouteKind::Lan),
        }],
        ..Default::default()
    };
    *requests.status.lock().unwrap() = status.clone();
    *requests.trust.lock().unwrap() = active_incoming_trust.clone();
    let window = switch_window(&mut cx, &store, temp.path(), "review-regressions");
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.client = DaemonClient::new(requests.clone());
        store.remote_status = Some(status.clone());
        store.remote_trust = Some(active_incoming_trust.clone());
        store.remote_device_matches = std::collections::HashMap::from([(
            studio.id.clone(),
            "dddd cccc bbbb aaaa 0001".to_owned(),
        )]);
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

    // 1. Turned-off two-way peer with an ACTIVE incoming LAN connection:
    //    PeerLink keeps the incoming line & connected count, sets access=Incoming,
    //    and marks turned_off=true so overview and topology show Turned off instead of Connected.
    let (rows, peers_link) = store.read_with(&cx, |store, cx| {
        let clients = store.remote_clients.read(cx);
        let rows = crate::surfaces::remote_client::model::computer_rows(
            &clients.computers,
            &active_incoming_trust,
            &store.remote_device_matches,
        );
        let links: Vec<_> = rows
            .iter()
            .map(|row| {
                crate::surfaces::remote_client::PeerLink::resolve_for_test(
                    row,
                    &status.route_priority,
                    clients,
                )
            })
            .collect();
        (rows.len(), links)
    });
    assert_eq!(rows, 1);
    let link = peers_link[0];
    assert!(link.turned_off);
    assert!(
        link.connected(),
        "active incoming connection remains counted"
    );
    assert_eq!(
        link.access,
        crate::surfaces::remote_client::model::Access::Incoming
    );
    assert_eq!(link.outgoing, None);
    assert_eq!(link.graph_rtt(), None);

    // 2. Duplicate computer names: unrelated same-name computer must NOT expose Revoke incoming
    //    access; only a verified match exposes it, and clearing an ambiguous/unverified match hides it.
    store.update(&mut cx, |store, cx| {
        store.remote_clients.update(cx, |clients, cx| {
            clients.computers = vec![studio.clone(), duplicate_name_studio.clone()];
            cx.notify();
        });
    });
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_computer_route_page(
                &duplicate_name_studio,
                &status,
                None,
                window,
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        visual
            .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
            .is_none(),
        "unrelated same-name computer must not expose Revoke incoming access"
    );
    store.update(&mut cx, |store, cx| {
        store.clear_remote_device_matches(false);
        cx.notify();
    });
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client
                .open_computer_route_page(&studio, &status, None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        visual
            .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
            .is_none(),
        "unverified/ambiguous match must not expose Revoke incoming access"
    );

    // 3. Importing a changed endpoint clears stale Verified probe state on an open editor
    //    and replaces the fields with the new address.
    let mut active_studio = studio.clone();
    active_studio.route_override = Some(ComputerRoutePolicy {
        use_default: false,
        order: vec![RouteKind::Relay, RouteKind::Tailscale, RouteKind::Lan],
        disabled: vec![],
        turned_off: false,
    });
    *requests.computers.lock().unwrap() = vec![active_studio.clone()];
    store.update(&mut cx, |store, cx| {
        store.remote_clients.update(cx, |clients, cx| {
            clients.computers = vec![active_studio.clone()];
            cx.notify();
        });
    });
    *requests.next_test_result.lock().unwrap() =
        Some(DirectEndpointTestResult::Reachable { rtt_ms: 3 });
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_computer_route_page(
                &active_studio,
                &status,
                Some(RouteKind::Lan),
                window,
                cx,
            );
            root.remote_client.submit_inline_route_test(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            assert!(matches!(
                editor.probe,
                crate::surfaces::remote_client::route_controls::InlineProbeState::Verified {
                    rtt_ms: 3,
                    ..
                }
            ));
        })
        .unwrap();

    let updated_link = PairingLink {
        fingerprint: active_studio.fingerprint.clone(),
        secret: Secret("pair-secret-fresh-000001".into()),
        name: Some("Mac Studio".into()),
        lan: Some("192.168.1.88".into()),
        tailscale: None,
        port: 41920,
        relay_host_id: Some("42".into()),
        origin: runner_core::remote::DEFAULT_ORIGIN.into(),
    }
    .encode()
    .unwrap();
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_import_link_dialog(window, cx);
            let dialog = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .link_dialog
                .as_ref()
                .unwrap();
            dialog
                .field
                .update(cx, |f, fcx| f.set_text(updated_link.0.clone(), fcx));
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        requests.import_routes_requests.lock().unwrap().is_empty(),
        "previewing the link must not submit before review confirmation"
    );
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.submit_import_link(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(requests.import_routes_requests.lock().unwrap().len(), 1);
    window
        .read_with(&cx, |root, cx| {
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            assert_eq!(editor.address_field.read(cx).text(), "192.168.1.88");
            assert_eq!(
                editor.probe,
                crate::surfaces::remote_client::route_controls::InlineProbeState::Idle,
                "replacing an endpoint via link import must clear stale probe feedback"
            );
            assert!(!editor.address_field.read(cx).is_disabled());
            assert!(!editor.port_field.read(cx).is_disabled());
        })
        .unwrap();

    // 3b. Import completing while an inline Test & Save is Testing with an unsaved draft
    //     re-enables BOTH fields immediately and discards the late test completion.
    let second_link = PairingLink {
        fingerprint: active_studio.fingerprint.clone(),
        secret: Secret("pair-secret-second-00001".into()),
        name: Some("Mac Studio".into()),
        lan: Some("192.168.1.95".into()),
        tailscale: None,
        port: 41920,
        relay_host_id: Some("42".into()),
        origin: runner_core::remote::DEFAULT_ORIGIN.into(),
    }
    .encode()
    .unwrap();
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_import_link_dialog(window, cx);
            let dialog = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .link_dialog
                .as_ref()
                .unwrap();
            dialog
                .field
                .update(cx, |f, fcx| f.set_text(second_link.0.clone(), fcx));
        })
        .unwrap();
    cx.run_until_parked();
    *requests.next_test_result.lock().unwrap() = Some(DirectEndpointTestResult::Failed {
        kind: runner_core::remote::DirectProbeFailureKind::TimedOut,
        message: "Timed out".into(),
    });
    window
        .update(&mut cx, |root, window, cx| {
            // Queue the confirmed import FIRST so it completes while the inline editor is actively
            // Testing (with both fields disabled), and the inline test completes SECOND (late).
            root.remote_client.submit_import_link(window, cx);
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            editor
                .address_field
                .update(cx, |f, fcx| f.set_text("192.168.1.94", fcx));
            root.remote_client.submit_inline_route_test(window, cx);
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            assert!(editor.address_field.read(cx).is_disabled());
            assert!(editor.port_field.read(cx).is_disabled());
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(&cx, |root, cx| {
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            assert_eq!(
                editor.probe,
                crate::surfaces::remote_client::route_controls::InlineProbeState::Idle,
                "import completing during Testing must clear probe state and discard late result"
            );
            assert!(
                !editor.address_field.read(cx).is_disabled(),
                "address field must be re-enabled after import completes during Testing"
            );
            assert!(
                !editor.port_field.read(cx).is_disabled(),
                "port field must be re-enabled after import completes during Testing"
            );
            assert_eq!(editor.address_field.read(cx).text(), "192.168.1.94");
            assert_eq!(
                editor.saved_endpoint.as_ref().map(|e| e.address.as_str()),
                Some("192.168.1.95")
            );
        })
        .unwrap();

    // 3c. Turning off Relay while Test relay is in flight cancels that attempt ID and invalidates
    //     the UI probe immediately so the late Reachable result cannot display after switching off.
    *requests.next_test_result.lock().unwrap() =
        Some(DirectEndpointTestResult::Reachable { rtt_ms: 17 });
    let relay_attempt_id = window
        .update(&mut cx, |root, window, cx| {
            root.remote_client
                .expand_route_row(RouteKind::Relay, false, window, cx);
            root.remote_client.submit_relay_test(cx);
            let page = root.remote_client.ui.computer_page.as_ref().unwrap();
            assert_eq!(
                page.relay_probe,
                crate::surfaces::remote_client::route_controls::RelayProbeState::Testing
            );
            let attempt_id = page.relay_probe_attempt_id;
            assert_ne!(attempt_id, 0);
            root.remote_client.save_computer_routes_policy(
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Tailscale, RouteKind::Lan],
                    disabled: vec![RouteKind::Relay],
                    turned_off: false,
                },
                cx,
            );
            let page = root.remote_client.ui.computer_page.as_ref().unwrap();
            assert_eq!(
                page.relay_probe,
                crate::surfaces::remote_client::route_controls::RelayProbeState::Idle
            );
            assert_eq!(page.relay_probe_attempt_id, 0);
            attempt_id
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        requests
            .cancel_endpoint_test_requests
            .lock()
            .unwrap()
            .contains(&(active_studio.id.clone(), RouteKind::Relay, relay_attempt_id)),
        "switching off Relay during Test relay must send attempt-specific cancellation"
    );
    window
        .read_with(&cx, |root, _| {
            let page = root.remote_client.ui.computer_page.as_ref().unwrap();
            assert_eq!(
                page.relay_probe,
                crate::surfaces::remote_client::route_controls::RelayProbeState::Idle,
                "late Relay Reachable result must be ignored after Relay was switched off"
            );
        })
        .unwrap();

    // 3d. Unconfigured direct route Test & Save:
    //     - Reordering while already Turned off preserves the attempt ID so Back cancels it cleanly.
    //     - First transitioning from on -> Turned off sends attempt-specific cancellation immediately.
    let mut relay_only_off = active_studio.clone();
    relay_only_off.lan_endpoint = None;
    relay_only_off.tailscale_endpoint = None;
    relay_only_off.route_override = Some(ComputerRoutePolicy {
        use_default: true,
        order: vec![],
        disabled: vec![RouteKind::Relay],
        turned_off: true,
    });
    *requests.computers.lock().unwrap() = vec![relay_only_off.clone()];
    store.update(&mut cx, |store, cx| {
        store.remote_clients.update(cx, |clients, cx| {
            clients.computers = vec![relay_only_off.clone()];
            cx.notify();
        });
    });
    let off_add_attempt_id = window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_computer_route_page(
                &relay_only_off,
                &status,
                Some(RouteKind::Lan),
                window,
                cx,
            );
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            editor
                .address_field
                .update(cx, |f, fcx| f.set_text("192.168.1.60", fcx));
            root.remote_client.submit_inline_route_test(window, cx);
            let attempt_id = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap()
                .probe_attempt_id;
            assert_ne!(attempt_id, 0);
            // Reorder while already Turned off must NOT drop or cancel the unconfigured LAN attempt.
            root.remote_client.save_computer_routes_policy(
                ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                    disabled: vec![RouteKind::Relay],
                    turned_off: true,
                },
                cx,
            );
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            assert_eq!(
                editor.probe_attempt_id, attempt_id,
                "order-only save while already turned off must preserve unconfigured probe attempt ID"
            );
            assert!(matches!(
                editor.probe,
                crate::surfaces::remote_client::route_controls::InlineProbeState::Testing { .. }
            ));
            // Navigating Back now cancels that exact preserved attempt ID.
            root.remote_client
                .close_computer_route_page(Some(window), cx);
            attempt_id
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        requests
            .cancel_endpoint_test_requests
            .lock()
            .unwrap()
            .contains(&(
                relay_only_off.id.clone(),
                RouteKind::Lan,
                off_add_attempt_id
            )),
        "Back after reorder-while-off must cancel the preserved unconfigured LAN attempt ID"
    );

    let mut relay_only_on = relay_only_off.clone();
    relay_only_on.route_override = None;
    *requests.computers.lock().unwrap() = vec![relay_only_on.clone()];
    store.update(&mut cx, |store, cx| {
        store.remote_clients.update(cx, |clients, cx| {
            clients.computers = vec![relay_only_on.clone()];
            cx.notify();
        });
    });
    let shutoff_add_attempt_id = window
        .update(&mut cx, |root, window, cx| {
            root.remote_client.open_computer_route_page(
                &relay_only_on,
                &status,
                Some(RouteKind::Lan),
                window,
                cx,
            );
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            editor
                .address_field
                .update(cx, |f, fcx| f.set_text("192.168.1.61", fcx));
            root.remote_client.submit_inline_route_test(window, cx);
            let attempt_id = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap()
                .probe_attempt_id;
            assert_ne!(attempt_id, 0);
            // Switching off the last Relay route (actual transition on -> turned_off) must send
            // attempt-specific cancellation for the unconfigured LAN probe before clearing its ID.
            root.remote_client.save_computer_routes_policy(
                ComputerRoutePolicy {
                    use_default: true,
                    order: vec![],
                    disabled: vec![RouteKind::Relay],
                    turned_off: true,
                },
                cx,
            );
            let editor = root
                .remote_client
                .ui
                .computer_page
                .as_ref()
                .unwrap()
                .editor
                .as_ref()
                .unwrap();
            assert_eq!(editor.probe_attempt_id, 0);
            assert_eq!(
                editor.probe,
                crate::surfaces::remote_client::route_controls::InlineProbeState::Idle
            );
            assert!(!editor.address_field.read(cx).is_disabled());
            assert!(!editor.port_field.read(cx).is_disabled());
            attempt_id
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        requests
            .cancel_endpoint_test_requests
            .lock()
            .unwrap()
            .contains(&(
                relay_only_on.id.clone(),
                RouteKind::Lan,
                shutoff_add_attempt_id
            )),
        "transitioning to Turned off during unconfigured LAN Add must cancel that attempt ID"
    );

    // 4. Finding 5 (app side): receiving remote/connection connected on an offline direct-only
    //    peer marks computer.online=true so live state updates and attention follows can attach.
    let direct_only = Computer {
        id: "aaaa 1111 2222 3333 4444".into(),
        fingerprint: "aaaa 1111 2222 3333 4444".into(),
        name: "Direct Mac".into(),
        online: false,
        paired: true,
        lan_endpoint: Some(DirectEndpoint {
            address: "192.168.1.50".into(),
            port: 41920,
        }),
        ..Default::default()
    };
    store.update(&mut cx, |store, cx| {
        store.remote_clients.update(cx, |clients, cx| {
            clients.computers = vec![direct_only.clone()];
            clients.apply_event(runner_core::protocol::ClientEvent {
                name: "remote/connection".into(),
                payload: serde_json::json!({
                    "computer": direct_only.id,
                    "state": "connected",
                    "route": "lan",
                }),
            });
            cx.notify();
        });
    });
    store.read_with(&cx, |store, cx| {
        let clients = store.remote_clients.read(cx);
        let row = clients
            .computers
            .iter()
            .find(|c| c.id == direct_only.id)
            .unwrap();
        assert!(row.online);
        assert_eq!(row.active_route, Some(RouteKind::Lan));
    });

    // 5. Finding 8: import footer reflects Relay-first and disabled-LAN truthfully.
    let relay_first_note =
        crate::surfaces::remote_client::route_controls::import_footer_note_for_test(
            &active_studio,
            &RouteKind::default_priority(),
            Some(DirectEndpoint {
                address: "192.168.1.90".into(),
                port: 41920,
            }),
            None,
        );
    assert!(
        relay_first_note.contains("Runner relay") && !relay_first_note.contains("Local network"),
        "Relay-first policy must not promise Local network first: {relay_first_note}"
    );
    let mut lan_disabled_studio = active_studio.clone();
    lan_disabled_studio.route_override = Some(ComputerRoutePolicy {
        use_default: true,
        order: vec![],
        disabled: vec![RouteKind::Lan],
        turned_off: false,
    });
    let lan_disabled_note =
        crate::surfaces::remote_client::route_controls::import_footer_note_for_test(
            &lan_disabled_studio,
            &RouteKind::default_priority(),
            Some(DirectEndpoint {
                address: "192.168.1.90".into(),
                port: 41920,
            }),
            None,
        );
    assert!(
        !lan_disabled_note.contains("Local network"),
        "disabled-LAN import must use neutral copy, not promise LAN first: {lan_disabled_note}"
    );
}

#[test]
fn computer_route_page_breadcrumb_navigates_by_click_and_keyboard_and_truncates_long_names() {
    use runner_core::remote::{DirectEndpoint, DirectEndpointTestResult};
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
            host_name: Some("MacBook Pro".into()),
            lan: LanListenerStatus::Listening {
                interface: "en0".into(),
                ipv4: "192.168.1.10".into(),
                port: 41920,
            },
            direct_port: 41920,
            route_priority: RouteKind::default_priority(),
            ..Default::default()
        };
        let studio = runner_core::remote::Computer {
            id: "1111 2222 3333 4444 5555".into(),
            fingerprint: "1111 2222 3333 4444 5555".into(),
            relay_host_id: Some("42".into()),
            relay_configured: true,
            name: "Mac Studio".into(),
            online: true,
            paired: true,
            available_routes: vec![RouteKind::Lan, RouteKind::Relay],
            active_route: Some(RouteKind::Lan),
            active_rtt_ms: Some(4),
            lan_endpoint: Some(DirectEndpoint {
                address: "192.168.1.42".into(),
                port: 41920,
            }),
            ..Default::default()
        };
        *requests.status.lock().unwrap() = status.clone();
        *requests.computers.lock().unwrap() = vec![studio.clone()];
        let window = switch_window(&mut cx, &store, temp.path(), "computer-breadcrumb");
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.client = DaemonClient::new(requests.clone());
            store.remote_status = Some(status.clone());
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

        // Open the computer's page from the list row.
        let row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
        visual.simulate_click(row.center(), Default::default());
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());

        // Breadcrumb shows the computer name, and REMOTE_COMPUTER_PAGE_BACK covers only the clickable parent.
        let crumb = visual
            .debug_bounds("REMOTE_COMPUTER_PAGE_BREADCRUMB")
            .unwrap();
        let back = visual.debug_bounds("REMOTE_COMPUTER_PAGE_BACK").unwrap();
        let name = visual
            .debug_bounds("REMOTE_COMPUTER_PAGE_BREADCRUMB_NAME:Mac Studio")
            .unwrap();
        assert!(
            back.right() < name.left() && back.size.width < crumb.size.width,
            "back selector {back:?} must cover only the clickable parent, not {crumb:?}"
        );

        // Renaming the computer while its page is open updates the breadcrumb live.
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers[0].name = "Mac Studio Desk".into();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_PAGE_BREADCRUMB_NAME:Mac Studio")
            .is_none());
        assert!(visual
            .debug_bounds("REMOTE_COMPUTER_PAGE_BREADCRUMB_NAME:Mac Studio Desk")
            .is_some());

        // Clicking Remote access cancels an in-flight probe, closes the page, and focuses Settings.
        let lan_body = visual
            .debug_bounds("REMOTE_COMPUTER_ROUTE_BODY_LAN")
            .unwrap();
        visual.simulate_click(lan_body.center(), Default::default());
        cx.run_until_parked();
        *requests.next_test_result.lock().unwrap() =
            Some(DirectEndpointTestResult::Reachable { rtt_ms: 3 });
        window
            .update(&mut cx, |root, window, cx| {
                root.remote_client.submit_inline_route_test(window, cx);
            })
            .unwrap();
        cx.update(|cx| cx.refresh_windows());
        assert!(visual.debug_bounds("REMOTE_PROBE_TESTING").is_some());
        let back = visual.debug_bounds("REMOTE_COMPUTER_PAGE_BACK").unwrap();
        visual.update(|window, cx| {
            let pos = back.center();
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    position: pos,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    position: pos,
                    modifiers: Default::default(),
                    click_count: 1,
                }),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_none());
        assert!(visual.debug_bounds("REMOTE_DEVICES").is_some());
        assert_eq!(
            requests.cancel_endpoint_test_requests.lock().unwrap().len(),
            1,
            "returning via the breadcrumb must cancel an in-flight route test"
        );
        window
            .update(&mut cx, |root, window, cx| {
                assert!(
                    root.settings_page_contains_focused(window, cx),
                    "returning by click must focus the settings page"
                );
            })
            .unwrap();

        // Tab reaches the breadcrumb and both Enter and Space return to the overview with focus on Settings.
        for activation_key in ["enter", "space"] {
            let row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
            visual.simulate_click(row.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_some());

            visual.simulate_keystrokes("tab");
            visual.run_until_parked();
            visual.simulate_keystrokes(activation_key);
            visual.run_until_parked();

            assert!(
                visual.debug_bounds("REMOTE_COMPUTER_PAGE").is_none(),
                "Tab + {activation_key} should close the computer page"
            );
            assert!(visual.debug_bounds("REMOTE_DEVICES").is_some());
            window
                .update(&mut cx, |root, window, cx| {
                    assert!(
                        root.settings_page_contains_focused(window, cx),
                        "Tab + {activation_key} must focus the settings page"
                    );
                })
                .unwrap();
            let overview_focus = window
                .update(&mut cx, |_, window, cx| window.focused(cx))
                .unwrap();
            visual.simulate_keystrokes("tab");
            visual.run_until_parked();
            assert_ne!(
                window
                    .update(&mut cx, |_, window, cx| window.focused(cx))
                    .unwrap(),
                overview_focus,
                "plain Tab on the Remote access overview should move focus onto its controls"
            );
            window
                .update(&mut cx, |root, window, cx| {
                    assert!(
                        root.settings_page_contains_focused(window, cx),
                        "Tab on the Remote access overview must keep focus inside Settings"
                    );
                })
                .unwrap();
        }

        // A long name stays on one line at a narrow width and never pushes the page wider.
        let row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
        visual.simulate_click(row.center(), Default::default());
        cx.run_until_parked();
        cx.simulate_window_resize(window.into(), size(px(640.), px(720.)));
        cx.run_until_parked();
        let short_page = visual.debug_bounds("REMOTE_COMPUTER_PAGE").unwrap();
        let short_crumb = visual
            .debug_bounds("REMOTE_COMPUTER_PAGE_BREADCRUMB")
            .unwrap();

        const LONG_NAME: &str = "Very Long Studio Computer Name Very Long Studio Computer Name Very Long Studio Computer Name Very Long Studio Computer Name";
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers[0].name = LONG_NAME.into();
                cx.notify();
            });
        });
        cx.run_until_parked();
        let long_page = visual.debug_bounds("REMOTE_COMPUTER_PAGE").unwrap();
        let long_crumb = visual
            .debug_bounds("REMOTE_COMPUTER_PAGE_BREADCRUMB")
            .unwrap();
        let long_back = visual.debug_bounds("REMOTE_COMPUTER_PAGE_BACK").unwrap();
        let long_crumb_name = visual
            .debug_bounds(concat!(
                "REMOTE_COMPUTER_PAGE_BREADCRUMB_NAME:",
                "Very Long Studio Computer Name Very Long Studio Computer Name Very Long Studio Computer Name Very Long Studio Computer Name"
            ))
            .unwrap();
        assert!(
            (long_crumb.size.height - short_crumb.size.height).abs() <= px(1.),
            "long name wrapped breadcrumb: {long_crumb:?} vs {short_crumb:?}"
        );
        assert!(
            (long_crumb_name.size.height - short_crumb.size.height).abs() <= px(1.),
            "long name wrapped current crumb: {long_crumb_name:?} vs {short_crumb:?}"
        );
        assert!(
            long_crumb.right() <= long_page.right() + px(1.),
            "breadcrumb {long_crumb:?} overflowed page {long_page:?}"
        );
        assert!(
            (long_page.size.width - short_page.size.width).abs() <= px(1.),
            "long name widened page: {long_page:?} vs {short_page:?}"
        );
        assert!(
            long_crumb_name.size.width > px(80.)
                && long_crumb_name.right() <= long_page.right() + px(1.),
            "current crumb {long_crumb_name:?} should fill available width without overflowing {long_page:?}"
        );
        assert!(long_back.right() < long_crumb_name.left());
    }
}

#[test]
fn pairing_guidance_distinguishes_all_off_busy_degraded_and_outbound_maps_across_locales_and_widths(
) {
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
                let window = switch_window(&mut cx, &store, temp.path(), "pair-guidance");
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

                let signed_out_all_off = RemoteStatus {
                    state: RemoteState::Off,
                    lan: LanListenerStatus::Off,
                    tailscale: TailscaleListenerStatus::Off,
                    direct_port: 41920,
                    host_name: Some("MacBook Pro".into()),
                    fingerprint: Some("2f4b 1111 2222 3333 931f".into()),
                    ..Default::default()
                };

                if locale == Locale::English {
                    assert_eq!(
                        crate::i18n::text("remote.pair_requires_route"),
                        "Turn on a route below to pair."
                    );
                    assert_eq!(
                        crate::i18n::text("remote.pair_slot_off"),
                        "QR code or one-time link"
                    );
                    assert_eq!(
                        crate::i18n::text("remote.lan_off_short"),
                        "Devices on the same Wi-Fi or Ethernet"
                    );
                    assert_eq!(
                        crate::i18n::text("remote.ts_off_short"),
                        "Devices on the same Tailscale network"
                    );
                    assert_eq!(
                        tr("remote.port_in_use", &[("port", "42345")]),
                        "Port 42345 in use"
                    );
                } else {
                    assert_eq!(
                        tr("remote.port_in_use", &[("port", "42345")]),
                        "端口 42345 已被占用"
                    );
                }

                // 1. Empty map + all routes off (x13NRG): hint visible right-aligned under Pair a device,
                //    empty slot has no second setup instruction, works in both narrow and wide widths.
                *requests.status.lock().unwrap() = signed_out_all_off.clone();
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(signed_out_all_off.clone());
                    store.remote_trust = Some(RemoteTrust {
                        fingerprint: signed_out_all_off.fingerprint.clone(),
                        ..Default::default()
                    });
                    cx.notify();
                });
                for (width, height) in [(640., 760.), (1032., 900.), (1200., 900.)] {
                    cx.simulate_window_resize(window.into(), size(px(width), px(height)));
                    cx.run_until_parked();
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    let card = visual.debug_bounds("REMOTE_STATUS_CARD").unwrap();
                    let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                    let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                    let hint = visual
                        .debug_bounds("REMOTE_PAIR_GUIDANCE")
                        .unwrap_or_else(|| {
                            panic!("missing all-off hint at {width} in {locale:?} {variant:?}")
                        });
                    assert!(
                        hint.top() >= pair_btn.bottom() && hint.top() >= add_btn.bottom(),
                        "hint must sit below map actions: {hint:?} vs {pair_btn:?} / {add_btn:?}"
                    );
                    assert!(
                        (hint.right() - add_btn.right()).abs() <= px(1.),
                        "hint must right-align with map actions: {hint:?} vs {add_btn:?}"
                    );
                    assert!(
                        hint.left() >= card.left()
                            && hint.right() <= card.right()
                            && hint.bottom() <= card.bottom(),
                        "hint must stay inside card at {width}: {hint:?} vs {card:?}"
                    );
                    assert!(
                        visual.debug_bounds("REMOTE_FINGERPRINT_COPY").is_none(),
                        "hosting fingerprint copy must stay hidden when client-only (all routes off, no enrollment, window or incoming devices)"
                    );
                    assert!(visual.debug_bounds("REMOTE_FINGERPRINT_CHIP").is_none());
                    if width >= 1032. {
                        assert!(visual
                            .debug_bounds("REMOTE_TOPOLOGY_PAIR_SLOT_SUBTITLE")
                            .is_some());
                    }
                    visual.simulate_click(pair_btn.center(), Default::default());
                    cx.run_until_parked();
                    assert!(
                        visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none(),
                        "disabled Pair a device must not open dialog"
                    );
                }

                // 2. Populated map with outbound-only connection + all incoming routes off (I1FKV):
                //    hint remains visible alongside peer node, host card, and fingerprint copy.
                let outbound_peer = runner_core::remote::Computer {
                    id: "aaaa bbbb cccc dddd eeee".into(),
                    fingerprint: "aaaa bbbb cccc dddd eeee".into(),
                    name: "JasonPC".into(),
                    online: true,
                    paired: true,
                    available_routes: vec![RouteKind::Lan],
                    active_route: Some(RouteKind::Lan),
                    active_rtt_ms: Some(3),
                    lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                        address: "192.168.1.99".into(),
                        port: 41920,
                    }),
                    ..Default::default()
                };
                store.update(&mut cx, |store, cx| {
                    store.remote_clients.update(cx, |clients, cx| {
                        clients.computers = vec![outbound_peer.clone()];
                        cx.notify();
                    });
                    cx.notify();
                });
                cx.simulate_window_resize(window.into(), size(px(1032.), px(900.)));
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                assert!(visual.debug_bounds("REMOTE_TOPOLOGY_PEER").is_some());
                assert!(visual.debug_bounds("REMOTE_TOPOLOGY_HOST").is_some());
                assert!(
                    visual.debug_bounds("REMOTE_FINGERPRINT_COPY").is_none(),
                    "outbound-only peer must not reveal unused hosting fingerprint"
                );
                let hint = visual.debug_bounds("REMOTE_PAIR_GUIDANCE").unwrap();
                let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                assert!(hint.top() >= pair_btn.bottom() && hint.top() >= add_btn.bottom());
                assert!((hint.right() - add_btn.right()).abs() <= px(1.));

                // 3. Relay paused (direct routes off) shows hint; Relay available (Connecting,
                //    Connected, Reconnecting) hides hint and enables pairing.
                for (state, expect_hint, expect_pair) in [
                    (RemoteState::Paused, true, false),
                    (RemoteState::Connecting { attempt: 0 }, false, true),
                    (
                        RemoteState::Connected {
                            since: chrono::Utc::now(),
                        },
                        false,
                        true,
                    ),
                    (
                        RemoteState::Reconnecting {
                            attempt: 1,
                            next_retry_at: chrono::Utc::now() + chrono::Duration::seconds(10),
                        },
                        false,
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
                        ..signed_out_all_off.clone()
                    };
                    *requests.status.lock().unwrap() = status.clone();
                    store.update(&mut cx, |store, cx| {
                        store.remote_status = Some(status);
                        cx.notify();
                    });
                    cx.run_until_parked();
                    assert_eq!(
                        visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_some(),
                        expect_hint,
                        "relay hint mismatch in {locale:?} {variant:?}"
                    );
                    assert!(
                        visual.debug_bounds("REMOTE_FINGERPRINT_COPY").is_some(),
                        "enrolled host must show hosting fingerprint copy"
                    );
                    let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                    visual.simulate_click(pair_btn.center(), Default::default());
                    cx.run_until_parked();
                    assert_eq!(
                        visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_some(),
                        expect_pair
                    );
                    if expect_pair {
                        window
                            .update(&mut cx, |root, _, cx| {
                                root.dismiss_remote_dialog(cx);
                                cx.notify();
                            })
                            .unwrap();
                        cx.run_until_parked();
                    }
                }

                // 4. Busy-only with an active route (LAN listening or Relay connected) disables
                //    Pair a device without showing the all-off hint.
                let lan_listening = RemoteStatus {
                    lan: LanListenerStatus::Listening {
                        interface: "en0".into(),
                        ipv4: "192.168.1.42".into(),
                        port: 41920,
                    },
                    ..signed_out_all_off.clone()
                };
                *requests.status.lock().unwrap() = lan_listening.clone();
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(lan_listening);
                    cx.notify();
                });
                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.remote.busy = true;
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(
                    visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_none(),
                    "busy alone must never show the all-off hint"
                );
                let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                visual.simulate_click(pair_btn.center(), Default::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());
                window
                    .update(&mut cx, |root, _, cx| {
                        root.settings_page.remote.busy = false;
                        cx.notify();
                    })
                    .unwrap();

                // 5. Enabled direct listeners that are waiting, unavailable or blocked stay
                //    ineligible for pairing, keep their switch on, explain the problem in their
                //    tile, and NEVER show the all-off hint.
                for (lan, tailscale, status_selector, toggle_selector) in [
                    (
                        LanListenerStatus::NoNetwork,
                        TailscaleListenerStatus::Off,
                        "REMOTE_LAN_NO_NETWORK",
                        "REMOTE_LAN_TOGGLE",
                    ),
                    (
                        LanListenerStatus::PortConflict {
                            port: 42345,
                            error: "address in use".into(),
                        },
                        TailscaleListenerStatus::Off,
                        "REMOTE_LAN_PORT_CONFLICT",
                        "REMOTE_LAN_TOGGLE",
                    ),
                    (
                        LanListenerStatus::Error {
                            message: "bind failed".into(),
                        },
                        TailscaleListenerStatus::Off,
                        "REMOTE_LAN_ERROR",
                        "REMOTE_LAN_TOGGLE",
                    ),
                    (
                        LanListenerStatus::Off,
                        TailscaleListenerStatus::NotInstalled,
                        "REMOTE_TAILSCALE_NOT_INSTALLED",
                        "REMOTE_TAILSCALE_TOGGLE",
                    ),
                    (
                        LanListenerStatus::Off,
                        TailscaleListenerStatus::Disconnected,
                        "REMOTE_TAILSCALE_DISCONNECTED",
                        "REMOTE_TAILSCALE_TOGGLE",
                    ),
                    (
                        LanListenerStatus::Off,
                        TailscaleListenerStatus::PortConflict {
                            port: 42345,
                            error: "address in use".into(),
                        },
                        "REMOTE_TAILSCALE_PORT_CONFLICT",
                        "REMOTE_TAILSCALE_TOGGLE",
                    ),
                    (
                        LanListenerStatus::Off,
                        TailscaleListenerStatus::Error {
                            message: "bind failed".into(),
                        },
                        "REMOTE_TAILSCALE_ERROR",
                        "REMOTE_TAILSCALE_TOGGLE",
                    ),
                ] {
                    let degraded = RemoteStatus {
                        lan,
                        tailscale,
                        direct_port: 42345,
                        ..signed_out_all_off.clone()
                    };
                    *requests.status.lock().unwrap() = degraded.clone();
                    store.update(&mut cx, |store, cx| {
                        store.remote_status = Some(degraded);
                        cx.notify();
                    });
                    cx.run_until_parked();
                    assert!(
                        visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_none(),
                        "enabled degraded listener {status_selector} must not show all-off hint"
                    );
                    let status_bounds = visual.debug_bounds(status_selector).unwrap();
                    let tile_selector = if toggle_selector == "REMOTE_LAN_TOGGLE" {
                        "REMOTE_ROUTE_LAN"
                    } else {
                        "REMOTE_ROUTE_TAILSCALE"
                    };
                    let tile_bounds = visual.debug_bounds(tile_selector).unwrap();
                    assert!(
                        status_bounds.left() >= tile_bounds.left()
                            && status_bounds.right() <= tile_bounds.right(),
                        "{status_selector} must stay inside {tile_selector}: {status_bounds:?} vs {tile_bounds:?}"
                    );
                    if status_selector == "REMOTE_LAN_PORT_CONFLICT" {
                        let change = visual.debug_bounds("REMOTE_LAN_CHANGE_PORT").unwrap();
                        assert!(status_bounds.right() < change.left());
                        assert!(change.right() <= tile_bounds.right());
                    } else if status_selector == "REMOTE_TAILSCALE_PORT_CONFLICT" {
                        let change = visual.debug_bounds("REMOTE_TAILSCALE_CHANGE_PORT").unwrap();
                        assert!(status_bounds.right() < change.left());
                        assert!(change.right() <= tile_bounds.right());
                    }
                    let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                    visual.simulate_click(pair_btn.center(), Default::default());
                    cx.run_until_parked();
                    assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());

                    // Switching the degraded listener off turns it off and restores the all-off hint.
                    let toggle = visual.debug_bounds(toggle_selector).unwrap();
                    visual.simulate_click(toggle.center(), Default::default());
                    cx.run_until_parked();
                    assert!(
                        visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_some(),
                        "switching off {status_selector} must restore the all-off hint"
                    );
                }
            }
        });
    }
}

#[test]
fn incoming_route_switches_transition_first_and_last_route_via_mouse_and_keyboard() {
    use gpui::{KeyUpEvent, Keystroke};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());
            let initial = RemoteStatus {
                state: RemoteState::Off,
                lan: LanListenerStatus::Off,
                tailscale: TailscaleListenerStatus::Off,
                direct_port: 41920,
                host_name: Some("Mac Studio".into()),
                fingerprint: Some("2f4b 1111 2222 3333 931f".into()),
                ..Default::default()
            };
            *requests.status.lock().unwrap() = initial.clone();
            let window = switch_window(&mut cx, &store, temp.path(), "route-switches");
            cx.simulate_window_resize(window.into(), size(px(1120.), px(900.)));
            cx.run_until_parked();
            store.update(&mut cx, |store, cx| {
                store.client = DaemonClient::new(requests.clone());
                store.remote_status = Some(initial);
                store.remote_trust = Some(RemoteTrust {
                    fingerprint: Some("2f4b 1111 2222 3333 931f".into()),
                    ..Default::default()
                });
                cx.notify();
            });
            window
                .update(&mut cx, |root, window, cx| {
                    root.route = crate::AppRoute::Settings;
                    root.settings_page.pane = SettingsPane::Remote;
                    root.focus_settings_page(window, cx);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);

            // Start signed out with all routes off: hint shown, Pair a device disabled.
            assert!(visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_some());
            assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());

            // 1. Enable LAN via switch (first route): hint disappears, Pair a device enables,
            //    and NO pairing dialog opens automatically (zuHEt).
            let lan_toggle = visual.debug_bounds("REMOTE_LAN_TOGGLE").unwrap();
            visual.simulate_click(lan_toggle.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                requests.lan_requests.lock().unwrap().as_slice(),
                &[(true, None)]
            );
            assert!(
                requests.tailscale_requests.lock().unwrap().is_empty(),
                "LAN switch must not touch Tailscale"
            );
            assert!(visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_none());
            assert!(
                visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none(),
                "turning on a route must not auto-open the pairing dialog"
            );

            // Listening trigger and address+port sit inside the LAN tile without overlapping;
            // clicking address copies the address directly and Listening opens the details popover.
            let lan_tile = visual.debug_bounds("REMOTE_ROUTE_LAN").unwrap();
            let lan_listening = visual.debug_bounds("REMOTE_LAN_LISTENING").unwrap();
            let lan_addr = visual.debug_bounds("REMOTE_LAN_ADDRESS").unwrap();
            assert!(lan_listening.right() < lan_addr.left());
            assert!(lan_addr.right() <= lan_tile.right());
            visual.simulate_click(lan_addr.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("192.168.1.42")
            );
            visual.simulate_click(lan_listening.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_some());
            assert!(visual.debug_bounds("REMOTE_LAN_COPY").is_some());
            assert!(visual.debug_bounds("REMOTE_LISTENER_PORT").is_some());
            visual.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_LISTENER_POPOVER").is_none());

            // Explicit Pair a device click opens the 5-minute QR & link dialog, then Escape closes it.
            let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
            visual.simulate_click(pair_btn.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_some());
            assert!(visual.debug_bounds("REMOTE_PAIR_QR_CANVAS").is_some());
            visual.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());

            // 2. Enable Tailscale independently, then disable LAN while Tailscale stays listening:
            //    hint stays hidden because Tailscale is still listening.
            let ts_toggle = visual.debug_bounds("REMOTE_TAILSCALE_TOGGLE").unwrap();
            visual.simulate_click(ts_toggle.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                requests.tailscale_requests.lock().unwrap().as_slice(),
                &[(true, None)]
            );
            assert_eq!(requests.lan_requests.lock().unwrap().len(), 1);
            let lan_toggle = visual.debug_bounds("REMOTE_LAN_TOGGLE").unwrap();
            visual.simulate_click(lan_toggle.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                requests.lan_requests.lock().unwrap().as_slice(),
                &[(true, None), (false, None)]
            );
            assert!(
                visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_none(),
                "hint stays hidden while Tailscale is still listening"
            );

            // Disable Tailscale (last route): hint returns, Pair a device is disabled again,
            // and hosting fingerprint chip hides because all routes are off with no enrollment or incoming pairings.
            let ts_toggle = visual.debug_bounds("REMOTE_TAILSCALE_TOGGLE").unwrap();
            visual.simulate_click(ts_toggle.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                requests.tailscale_requests.lock().unwrap().as_slice(),
                &[(true, None), (false, None)]
            );
            assert!(visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_some());
            assert!(visual.debug_bounds("REMOTE_FINGERPRINT_CHIP").is_none());
            let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
            visual.simulate_click(pair_btn.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());

            // 3. Keyboard navigation & activation (Tab + Space/Enter) toggles LAN and Tailscale
            //    independently in both directions.
            let press_key = |visual: &mut VisualTestContext, key: &'static str| {
                visual.simulate_keystrokes(key);
                visual.simulate_event(KeyUpEvent {
                    keystroke: Keystroke::parse(key).unwrap(),
                });
                visual.run_until_parked();
            };
            // Focus a visible focus stop right before the route switches by seeding a paired
            // device (so hosting Fingerprint copy is shown), then tabbing through disabled
            // Pair a device -> Add a computer -> LAN switch.
            let mut status_with_device_trust = RemoteTrust {
                fingerprint: Some("2f4b 1111 2222 3333 931f".into()),
                devices: vec![runner_core::remote::PairedDevice {
                    fingerprint: "9999 8888 7777 6666 5555".into(),
                    name: "Paired Phone".into(),
                    public_key: "pub".into(),
                    paired_at: chrono::Utc::now(),
                    last_seen_at: chrono::Utc::now(),
                    connected: false,
                    connected_route: None,
                    kind: runner_core::remote::DeviceKind::Phone,
                }],
                ..Default::default()
            };
            *requests.trust.lock().unwrap() = status_with_device_trust.clone();
            store.update(&mut cx, |store, cx| {
                store.remote_trust = Some(status_with_device_trust.clone());
                cx.notify();
            });
            cx.run_until_parked();
            assert!(
                visual.debug_bounds("REMOTE_FINGERPRINT_CHIP").is_some(),
                "having an incoming paired device must show hosting fingerprint chip"
            );
            window
                .update(&mut cx, |root, window, cx| {
                    use gpui::Focusable as _;
                    root.settings_page
                        .remote
                        .fingerprint_copy
                        .read(cx)
                        .focus_handle(cx)
                        .focus(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            // Tab from Fingerprint copy in AllOffline mode skips disabled Show pairing link,
            // lands on enabled + Add computer, and the next Tab moves to the LAN switch.
            visual.simulate_keystrokes("tab");
            visual.run_until_parked();
            visual.simulate_keystrokes("tab");
            visual.run_until_parked();
            press_key(&mut visual, "space");
            assert_eq!(
                requests.lan_requests.lock().unwrap().as_slice(),
                &[(true, None), (false, None), (true, None)],
                "Tab + Space must turn LAN on"
            );
            status_with_device_trust.devices.clear();
            *requests.trust.lock().unwrap() = status_with_device_trust.clone();
            store.update(&mut cx, |store, cx| {
                store.remote_trust = Some(status_with_device_trust);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(
                requests.tailscale_requests.lock().unwrap().len(),
                2,
                "LAN keyboard toggle must not touch Tailscale"
            );
            assert!(visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_none());

            // Toggle the same focused LAN switch back off with Enter.
            press_key(&mut visual, "enter");
            assert_eq!(
                requests.lan_requests.lock().unwrap().as_slice(),
                &[(true, None), (false, None), (true, None), (false, None)],
                "Enter on focused LAN switch must turn LAN off"
            );
            assert!(visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_some());

            // Next Tab moves directly from the LAN switch to the Tailscale switch.
            visual.simulate_keystrokes("tab");
            visual.run_until_parked();
            press_key(&mut visual, "enter");
            assert_eq!(
                requests.tailscale_requests.lock().unwrap().as_slice(),
                &[(true, None), (false, None), (true, None)],
                "Tab + Enter must turn Tailscale on"
            );
            assert_eq!(
                requests.lan_requests.lock().unwrap().len(),
                4,
                "Tailscale keyboard toggle must not touch LAN"
            );
            assert!(visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_none());

            press_key(&mut visual, "space");
            assert_eq!(
                requests.tailscale_requests.lock().unwrap().as_slice(),
                &[(true, None), (false, None), (true, None), (false, None)],
                "Space on focused Tailscale switch must turn Tailscale off"
            );
            assert!(visual.debug_bounds("REMOTE_PAIR_GUIDANCE").is_some());

            // 4. Clicking the Relay Sign in button starts enrollment.
            let sign_in = visual.debug_bounds("REMOTE_SIGN_IN").unwrap();
            visual.simulate_click(sign_in.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(requests.calls.lock().unwrap().last(), Some(&"sign in"));
        });
    }
}

#[test]
fn verified_matches_three_row_revoke_flow_both_handlers_and_failed_save_feedback() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let requests = std::sync::Arc::new(RemoteRequests::default());
    requests
        .revoke_installation_blocked
        .store(true, std::sync::atomic::Ordering::Release);

    let studio = runner_core::remote::Computer {
        id: "aaaa bbbb cccc dddd 0001".into(),
        fingerprint: "aaaa bbbb cccc dddd 0001".into(),
        name: "Mac Studio".into(),
        online: true,
        paired: true,
        available_routes: vec![RouteKind::Lan],
        lan_endpoint: Some(runner_core::remote::DirectEndpoint {
            address: "192.168.1.50".into(),
            port: 41920,
        }),
        ..Default::default()
    };
    let k1_fp = "1111 2222 3333 4444 0001".to_owned();
    let k2_fp = "1111 2222 3333 4444 0002".to_owned();
    let dev_k1 = runner_core::remote::PairedDevice {
        fingerprint: k1_fp.clone(),
        name: "Mac Studio (old)".into(),
        public_key: "pub-k1".into(),
        paired_at: chrono::Utc::now(),
        last_seen_at: chrono::Utc::now(),
        connected: false,
        connected_route: None,
        kind: runner_core::remote::DeviceKind::Computer,
    };
    let dev_k2 = runner_core::remote::PairedDevice {
        fingerprint: k2_fp.clone(),
        name: "Mac Studio (new)".into(),
        public_key: "pub-k2".into(),
        paired_at: chrono::Utc::now(),
        last_seen_at: chrono::Utc::now(),
        connected: true,
        connected_route: Some(RouteKind::Lan),
        kind: runner_core::remote::DeviceKind::Computer,
    };
    let status = RemoteStatus {
        lan: runner_core::remote::LanListenerStatus::Listening {
            interface: "en0".into(),
            ipv4: "192.168.1.10".into(),
            port: 41920,
        },
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        route_priority: RouteKind::default_priority(),
        ..Default::default()
    };
    let trust_two = RemoteTrust {
        fingerprint: Some("630d cd29 66c4 3366 9112".into()),
        devices: vec![dev_k1.clone(), dev_k2.clone()],
        ..Default::default()
    };
    *requests.status.lock().unwrap() = status.clone();
    *requests.trust.lock().unwrap() = trust_two.clone();
    *requests.computers.lock().unwrap() = vec![studio.clone()];
    // Two incoming keys for the same installation => omitted from device_matches => 3 rows!
    *requests.device_matches.lock().unwrap() = runner_core::remote::RemoteDeviceMatches {
        revision: 1,
        matches: Vec::new(),
    };

    let window = switch_window(&mut cx, &store, temp.path(), "three-row-revoke");
    cx.run_until_parked();
    store.update(&mut cx, |store, cx| {
        store.client = DaemonClient::new(requests.clone());
        store.remote_status = Some(status.clone());
        store.remote_trust = Some(trust_two.clone());
        store.remote_device_matches.clear();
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

    // Step 1: With outgoing pin + 2 matching incoming keys -> expect 3 rows (Outgoing, Incoming K1, Incoming K2).
    let row_accesses = store.read_with(&cx, |store, cx| {
        let clients = store.remote_clients.read(cx);
        let trust = store.remote_trust.as_ref().unwrap();
        crate::surfaces::remote_client::model::computer_rows(
            &clients.computers,
            trust,
            &store.remote_device_matches,
        )
        .into_iter()
        .map(|row| row.access)
        .collect::<Vec<_>>()
    });
    assert_eq!(
        row_accesses,
        vec![
            crate::surfaces::remote_client::model::Access::Outgoing,
            crate::surfaces::remote_client::model::Access::Incoming,
            crate::surfaces::remote_client::model::Access::Incoming,
        ],
        "outgoing pin + two incoming keys for the same installation must render three separate rows"
    );

    // Step 2: Revoke K1 via menu action when disk save fails -> surfaces actionable restart warning toast
    // instead of generic client.action_failed, refreshes trust & keeps K1 visible for retry!
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    let restart_warning = "Could not save revocation (disk busy). Access is restricted while Runner stays running, but a full daemon restart can lose this unsaved restriction. Retry revoking this device.";
    *requests.revoke_error.lock().unwrap() = Some(restart_warning.into());
    // Incoming row 1 (K1) is the first REMOTE_DEVICE_ROW; click its POPOVER_TRIGGER then Revoke.
    let device_row = visual.debug_bounds("REMOTE_DEVICE_ROW").unwrap();
    let trigger = visual.debug_bounds("POPOVER_TRIGGER").unwrap();
    // Click the trigger that sits inside the first REMOTE_DEVICE_ROW's vertical band (or use
    // POPOVER_TRIGGER directly on a single-device check after scrolling / inspecting triggers).
    let _ = (device_row, trigger);
    // Open K1's menu cleanly by clicking the menu trigger on the first incoming device row.
    // Find K1's menu via its PopoverMenu trigger inside REMOTE_DEVICE_ROW's right edge.
    let click_menu_trigger_in =
        |visual: &mut VisualTestContext, row_bounds: gpui::Bounds<gpui::Pixels>| {
            // Trigger icon sits near the right side, vertically centered in the row.
            let pt = gpui::point(
                row_bounds.right() - px(24.),
                row_bounds.top() + row_bounds.size.height / 2.,
            );
            visual.simulate_click(pt, gpui::Modifiers::default());
            visual.run_until_parked();
        };
    click_menu_trigger_in(&mut visual, device_row);
    let revoke_item = visual
        .debug_bounds("POPOVER_LABEL_1")
        .expect("incoming device menu must show Revoke incoming item");
    visual.simulate_click(revoke_item.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let toast = root
                .toasts
                .active()
                .expect("failed menu revoke must show actionable error toast");
            assert_eq!(toast.tone, crate::toast::ToastTone::Error);
            assert!(
                toast.message.contains("full daemon restart")
                    && toast.message.contains("Retry revoking"),
                "toast must surface daemon restart warning instead of generic action_failed, got: {}",
                toast.message
            );
        })
        .unwrap();
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_trust.as_ref().unwrap().devices.len()),
        2,
        "failed revoke must keep both rows visible for retry"
    );

    // Step 3: Retry revoking the selected incoming row (K1, the last REMOTE_DEVICE_ROW because
    // sorting puts Connected K2 ahead of Offline K1) when save succeeds -> K1 removed, match
    // refreshes to K2 -> Both ways!
    *requests.revoke_error.lock().unwrap() = None;
    *requests.device_matches.lock().unwrap() = runner_core::remote::RemoteDeviceMatches {
        revision: 2,
        matches: vec![runner_core::remote::RemoteDeviceMatch {
            computer_id: studio.id.clone(),
            device_fingerprint: k2_fp.clone(),
        }],
    };
    let device_row = visual.debug_bounds("REMOTE_DEVICE_ROW").unwrap();
    click_menu_trigger_in(&mut visual, device_row);
    let revoke_item = visual.debug_bounds("POPOVER_LABEL_1").unwrap();
    visual.simulate_click(revoke_item.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        requests.revoked_devices.lock().unwrap().as_slice(),
        std::slice::from_ref(&k1_fp),
        "menu revoke must revoke only the single selected incoming key K1"
    );
    let after_first = store.read_with(&cx, |store, cx| {
        let clients = store.remote_clients.read(cx);
        let trust = store.remote_trust.as_ref().unwrap();
        crate::surfaces::remote_client::model::computer_rows(
            &clients.computers,
            trust,
            &store.remote_device_matches,
        )
        .into_iter()
        .map(|row| row.access)
        .collect::<Vec<_>>()
    });
    assert_eq!(
        after_first,
        vec![crate::surfaces::remote_client::model::Access::Both],
        "revoking K1 must leave K2 as a unique 1:1 match showing Both ways"
    );

    // Step 4: Open computer detail page for Studio; test failed-save & timeout feedback in
    // `revoke_computer_incoming`, then succeed revoking K2 -> yields Outgoing (Can open)!
    let comp_row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
    visual.simulate_click(comp_row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(
        visual
            .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
            .is_some(),
        "Both ways computer detail page must show Revoke incoming"
    );

    // 4a. Failed save in detail handler surfaces daemon error and refreshes trust & matches!
    *requests.revoke_error.lock().unwrap() = Some(restart_warning.into());
    let detail_revoke = visual
        .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
        .unwrap();
    visual.simulate_click(detail_revoke.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let toast = root.toasts.active().unwrap();
            assert_eq!(toast.tone, crate::toast::ToastTone::Error);
            assert!(
                toast.message.contains("full daemon restart")
                    && toast.message.contains("Retry revoking"),
                "detail revoke must surface daemon restart warning, got: {}",
                toast.message
            );
        })
        .unwrap();
    // Match was refreshed back from daemon so K2 can be retried!
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&studio.id).cloned()),
        Some(k2_fp.clone())
    );

    // 4b. Timeout in detail handler reports unknown outcome and refreshes trust!
    *requests.revoke_error.lock().unwrap() =
        Some("request remote_revoke_device_with_coverage timed out after 45000 ms".into());
    let detail_revoke = visual
        .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
        .unwrap();
    visual.simulate_click(detail_revoke.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    window
        .read_with(&cx, |root, _| {
            let toast = root.toasts.active().unwrap();
            assert_eq!(toast.tone, crate::toast::ToastTone::Error);
            assert!(
                toast.message.contains("timed out") && toast.message.contains("unknown"),
                "timeout toast must explain unknown outcome, got: {}",
                toast.message
            );
        })
        .unwrap();

    // 4c. Target recheck rejects stale fingerprint without calling daemon revoke!
    let revokes_before_stale = requests.revoked_devices.lock().unwrap().len();
    window
        .update(&mut cx, |root, _, cx| {
            root.remote_client
                .revoke_computer_incoming("stale-fp-not-matched".into(), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        requests.revoked_devices.lock().unwrap().len(),
        revokes_before_stale,
        "stale revoke target must be rejected before dispatch"
    );

    // 4d. Retry detail revoke cleanly -> K2 revoked, row becomes Outgoing (Can open)!
    *requests.revoke_error.lock().unwrap() = None;
    let detail_revoke = visual
        .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
        .unwrap();
    visual.simulate_click(detail_revoke.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        requests.revoked_devices.lock().unwrap().as_slice(),
        &[k1_fp, k2_fp],
        "detail revoke must revoke only the single selected incoming key K2"
    );
    assert!(
        visual
            .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
            .is_none(),
        "revoking the last incoming key must remove Revoke incoming from detail page"
    );
    let after_last = store.read_with(&cx, |store, cx| {
        let clients = store.remote_clients.read(cx);
        let trust = store.remote_trust.as_ref().unwrap();
        crate::surfaces::remote_client::model::computer_rows(
            &clients.computers,
            trust,
            &store.remote_device_matches,
        )
        .into_iter()
        .map(|row| row.access)
        .collect::<Vec<_>>()
    });
    assert_eq!(
        after_last,
        vec![crate::surfaces::remote_client::model::Access::Outgoing],
        "revoking the last incoming key must leave Outgoing (Can open)"
    );
}

#[test]
fn revoke_handlers_guard_delayed_callbacks_show_unverified_coverage_toast_and_truthful_timeout_refresh(
) {
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // 1. Unverified-key coverage feedback (installation_blocked == false) & timeout with failed
    //    trust refresh in BOTH menu and detail handlers, across English and Chinese!
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());
            requests
                .revoke_installation_blocked
                .store(false, std::sync::atomic::Ordering::Release);

            let studio_id = "aaaa bbbb cccc dddd 0001".to_owned();
            let k_menu = "1111 2222 3333 4444 0001".to_owned();
            let k_detail = "1111 2222 3333 4444 0002".to_owned();
            let status = RemoteStatus {
                state: RemoteState::Off,
                lan: LanListenerStatus::Listening {
                    interface: "en0".into(),
                    ipv4: "192.168.1.42".into(),
                    port: 41920,
                },
                host_name: Some("Mac Studio".into()),
                fingerprint: Some("2f4b 1111 2222 3333 931f".into()),
                ..Default::default()
            };
            let trust = RemoteTrust {
                fingerprint: status.fingerprint.clone(),
                devices: vec![
                    runner_core::remote::PairedDevice {
                        fingerprint: k_menu.clone(),
                        name: "Old Unverified Client".into(),
                        public_key: "pub-old-menu".into(),
                        paired_at: chrono::Utc::now(),
                        last_seen_at: chrono::Utc::now(),
                        connected: false,
                        connected_route: None,
                        kind: runner_core::remote::DeviceKind::Computer,
                    },
                    runner_core::remote::PairedDevice {
                        fingerprint: k_detail.clone(),
                        name: "Matched Peer".into(),
                        public_key: "pub-detail".into(),
                        paired_at: chrono::Utc::now(),
                        last_seen_at: chrono::Utc::now(),
                        connected: false,
                        connected_route: None,
                        kind: runner_core::remote::DeviceKind::Computer,
                    },
                ],
                ..Default::default()
            };
            let studio = runner_core::remote::Computer {
                id: studio_id.clone(),
                fingerprint: studio_id.clone(),
                name: "Matched Peer".into(),
                paired: true,
                online: true,
                lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                    address: "192.168.1.99".into(),
                    port: 41920,
                }),
                available_routes: vec![RouteKind::Lan],
                ..Default::default()
            };
            *requests.status.lock().unwrap() = status.clone();
            *requests.trust.lock().unwrap() = trust.clone();
            *requests.computers.lock().unwrap() = vec![studio.clone()];
            *requests.device_matches.lock().unwrap() = runner_core::remote::RemoteDeviceMatches {
                revision: 1,
                matches: vec![runner_core::remote::RemoteDeviceMatch {
                    computer_id: studio_id.clone(),
                    device_fingerprint: k_detail.clone(),
                }],
            };

            let window = switch_window(&mut cx, &store, temp.path(), "coverage-and-timeout");
            cx.simulate_window_resize(window.into(), size(px(1440.), px(1100.)));
            cx.run_until_parked();
            store.update(&mut cx, |store, cx| {
                store.client = DaemonClient::new(requests.clone());
                store.remote_status = Some(status.clone());
                store.remote_trust = Some(trust.clone());
                store
                    .remote_device_matches
                    .insert(studio_id.clone(), k_detail.clone());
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
            let click_menu_trigger_in =
                |visual: &mut VisualTestContext, row_bounds: gpui::Bounds<gpui::Pixels>| {
                    let pt = gpui::point(
                        row_bounds.right() - px(24.),
                        row_bounds.top() + row_bounds.size.height / 2.,
                    );
                    visual.simulate_click(pt, gpui::Modifiers::default());
                    visual.run_until_parked();
                };

            // 1a. Menu handler: timeout + FAILED trust refresh must NOT claim list refreshed!
            *requests.revoke_error.lock().unwrap() =
                Some("request remote_revoke_device_with_coverage timed out after 45000 ms".into());
            requests
                .fail_trust
                .store(true, std::sync::atomic::Ordering::Release);
            let device_row = visual.debug_bounds("REMOTE_DEVICE_ROW").unwrap();
            click_menu_trigger_in(&mut visual, device_row);
            let revoke_item = visual.debug_bounds("POPOVER_LABEL_1").unwrap();
            visual.simulate_click(revoke_item.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    let toast = root.toasts.active().unwrap();
                    assert_eq!(toast.tone, crate::toast::ToastTone::Error);
                    assert_eq!(
                        toast.message,
                        crate::i18n::text("remote.revoke_timeout_refresh_failed")
                    );
                })
                .unwrap();

            // 1b. Menu handler: revoke succeeds with installation_blocked == false -> localized
            //     Info toast with no raw identifiers or #1867 automatic-admission text!
            requests
                .fail_trust
                .store(false, std::sync::atomic::Ordering::Release);
            *requests.revoke_error.lock().unwrap() = None;
            let device_row = visual.debug_bounds("REMOTE_DEVICE_ROW").unwrap();
            click_menu_trigger_in(&mut visual, device_row);
            let revoke_item = visual.debug_bounds("POPOVER_LABEL_1").unwrap();
            visual.simulate_click(revoke_item.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    let toast = root
                        .toasts
                        .active()
                        .expect("unverified-key revoke must surface local Info toast");
                    assert_eq!(toast.tone, crate::toast::ToastTone::Info);
                    assert_eq!(
                        toast.message,
                        crate::i18n::text("remote.revoke_key_only_notice")
                    );
                    assert!(!toast.message.contains(&k_menu));
                    assert!(!toast.message.contains("pub-old-menu"));
                    assert!(!toast.message.to_ascii_lowercase().contains("magicdns"));
                })
                .unwrap();

            // 1c. Detail handler: timeout + FAILED trust refresh -> truthful refresh-failed toast!
            let comp_row = visual.debug_bounds("REMOTE_COMPUTER_ROW").unwrap();
            visual.simulate_click(comp_row.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            *requests.revoke_error.lock().unwrap() =
                Some("request remote_revoke_device_with_coverage timed out after 45000 ms".into());
            requests
                .fail_trust
                .store(true, std::sync::atomic::Ordering::Release);
            let detail_revoke = visual
                .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
                .unwrap();
            visual.simulate_click(detail_revoke.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    let toast = root.toasts.active().unwrap();
                    assert_eq!(toast.tone, crate::toast::ToastTone::Error);
                    assert_eq!(
                        toast.message,
                        crate::i18n::text("remote.revoke_timeout_refresh_failed")
                    );
                })
                .unwrap();

            // 1d. Detail handler: revoke succeeds with installation_blocked == false -> Info toast!
            requests
                .fail_trust
                .store(false, std::sync::atomic::Ordering::Release);
            *requests.revoke_error.lock().unwrap() = None;
            let detail_revoke = visual
                .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
                .unwrap();
            visual.simulate_click(detail_revoke.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            window
                .read_with(&cx, |root, _| {
                    let toast = root.toasts.active().unwrap();
                    assert_eq!(toast.tone, crate::toast::ToastTone::Info);
                    assert_eq!(
                        toast.message,
                        crate::i18n::text("remote.revoke_key_only_notice")
                    );
                    assert!(!toast.message.contains(&k_detail));
                })
                .unwrap();
        });
    }

    // 2. Delayed Revoke A callback after Revoke B & after Reset cannot restore stale trust or
    //    wipe newer matches on failed map fetch, AND failed Settings reset recovers matches!
    with_locale(Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let requests = std::sync::Arc::new(RemoteRequests::default());
        requests
            .revoke_installation_blocked
            .store(true, std::sync::atomic::Ordering::Release);

        let comp_b = "cccc dddd eeee ffff 0002".to_owned();
        let fp_a = "1111 2222 3333 4444 000a".to_owned();
        let fp_b = "1111 2222 3333 4444 000b".to_owned();
        let status = RemoteStatus {
            state: RemoteState::Off,
            lan: LanListenerStatus::Listening {
                interface: "en0".into(),
                ipv4: "192.168.1.42".into(),
                port: 41920,
            },
            host_name: Some("Mac Studio".into()),
            fingerprint: Some("2f4b 1111 2222 3333 931f".into()),
            ..Default::default()
        };
        let trust_both = RemoteTrust {
            fingerprint: status.fingerprint.clone(),
            devices: vec![
                runner_core::remote::PairedDevice {
                    fingerprint: fp_a.clone(),
                    name: "Device A".into(),
                    public_key: "pub-a".into(),
                    paired_at: chrono::Utc::now(),
                    last_seen_at: chrono::Utc::now(),
                    connected: false,
                    connected_route: None,
                    kind: runner_core::remote::DeviceKind::Computer,
                },
                runner_core::remote::PairedDevice {
                    fingerprint: fp_b.clone(),
                    name: "Device B".into(),
                    public_key: "pub-b".into(),
                    paired_at: chrono::Utc::now(),
                    last_seen_at: chrono::Utc::now(),
                    connected: false,
                    connected_route: None,
                    kind: runner_core::remote::DeviceKind::Computer,
                },
            ],
            ..Default::default()
        };
        *requests.status.lock().unwrap() = status.clone();
        *requests.trust.lock().unwrap() = trust_both.clone();
        *requests.device_matches.lock().unwrap() = runner_core::remote::RemoteDeviceMatches {
            revision: 1,
            matches: vec![runner_core::remote::RemoteDeviceMatch {
                computer_id: comp_b.clone(),
                device_fingerprint: fp_b.clone(),
            }],
        };

        let store_weak = store.downgrade();
        let requests_client = DaemonClient::new(requests.clone());
        store.update(&mut cx, |store, cx| {
            store.client = requests_client.clone();
            store.remote_clients = cx.new(|cx| {
                crate::surfaces::remote_client::model::ClientState::new(
                    requests_client.clone(),
                    store_weak,
                    cx,
                )
            });
            cx.notify();
        });
        let window = switch_window(&mut cx, &store, temp.path(), "delayed-revoke-and-reset");
        cx.run_until_parked();
        store.update(&mut cx, |store, cx| {
            store.remote_status = Some(status.clone());
            store.remote_trust = Some(trust_both.clone());
            store
                .remote_device_matches
                .insert(comp_b.clone(), fp_b.clone());
            cx.notify();
        });

        // Stage Revoke A's foreground callback right after its RPC + failed device_matches return!
        let (gate_a, handle_a) = crate::test_support::StagedReplyGate::pair();
        store.update(&mut cx, |store, _| {
            store.revoke_reply_gate = Some(gate_a);
        });
        requests
            .fail_device_matches
            .store(true, std::sync::atomic::Ordering::Release);

        let started_a = window
            .update(&mut cx, |root, _, cx| {
                crate::surfaces::remote_client::spawn_revoke_incoming_device(
                    root.app_store.clone(),
                    root.core(cx).clone(),
                    None,
                    fp_a.clone(),
                    None,
                    cx,
                )
            })
            .unwrap();
        assert!(started_a);
        cx.run_until_parked();
        assert!(
            handle_a.is_entered(),
            "Revoke A must reach staged foreground callback gate"
        );

        // While Revoke A is parked (carrying trust snapshot that STILL contains Device B!),
        // Revoke B runs and succeeds, removing Device B too!
        requests
            .fail_device_matches
            .store(false, std::sync::atomic::Ordering::Release);
        *requests.device_matches.lock().unwrap() = runner_core::remote::RemoteDeviceMatches {
            revision: 2,
            matches: Vec::new(),
        };
        let started_b = window
            .update(&mut cx, |root, _, cx| {
                crate::surfaces::remote_client::spawn_revoke_incoming_device(
                    root.app_store.clone(),
                    root.core(cx).clone(),
                    Some(&comp_b),
                    fp_b.clone(),
                    None,
                    cx,
                )
            })
            .unwrap();
        assert!(started_b);
        cx.run_until_parked();
        assert!(
            store.read_with(&cx, |s, _| s
                .remote_trust
                .as_ref()
                .unwrap()
                .devices
                .is_empty()),
            "Revoke B must leave zero devices"
        );

        // Release delayed Revoke A (holding old trust WITH Device B + failed matches!) ->
        // must NOT restore Device B!
        let ack_a = handle_a.release();
        cx.run_until_parked();
        assert!(ack_a.is_applied());
        assert!(
            store.read_with(&cx, |s, _| s
                .remote_trust
                .as_ref()
                .unwrap()
                .devices
                .is_empty()),
            "delayed Revoke A callback must NEVER restore Device B after Revoke B completed"
        );

        // Also verify delayed failed-matches callback after a newer valid match / Forget / Reset
        // cannot wipe the newer match or restore pre-reset devices!
        let fp_survive = "7777 8888 9999 0000 1111".to_owned();
        let comp_survive = "bbbb cccc dddd eeee 0003".to_owned();
        let trust_pair = RemoteTrust {
            fingerprint: status.fingerprint.clone(),
            devices: vec![
                runner_core::remote::PairedDevice {
                    fingerprint: fp_a.clone(),
                    name: "Device A2".into(),
                    public_key: "pub-a2".into(),
                    paired_at: chrono::Utc::now(),
                    last_seen_at: chrono::Utc::now(),
                    connected: false,
                    connected_route: None,
                    kind: runner_core::remote::DeviceKind::Computer,
                },
                runner_core::remote::PairedDevice {
                    fingerprint: fp_survive.clone(),
                    name: "Surviving".into(),
                    public_key: "pub-survive".into(),
                    paired_at: chrono::Utc::now(),
                    last_seen_at: chrono::Utc::now(),
                    connected: false,
                    connected_route: None,
                    kind: runner_core::remote::DeviceKind::Computer,
                },
            ],
            ..Default::default()
        };
        *requests.trust.lock().unwrap() = trust_pair.clone();
        let (gate_fail, handle_fail) = crate::test_support::StagedReplyGate::pair();
        store.update(&mut cx, |store, _| {
            store.remote_trust = Some(trust_pair);
            store.revoke_reply_gate = Some(gate_fail);
        });
        requests
            .fail_device_matches
            .store(true, std::sync::atomic::Ordering::Release);
        assert!(window
            .update(&mut cx, |root, _, cx| {
                crate::surfaces::remote_client::spawn_revoke_incoming_device(
                    root.app_store.clone(),
                    root.core(cx).clone(),
                    None,
                    fp_a.clone(),
                    None,
                    cx,
                )
            })
            .unwrap());
        cx.run_until_parked();
        assert!(handle_fail.is_entered());
        // A newer verified match arrives while delayed revoke callback is parked!
        store.update(&mut cx, |store, _| {
            let tok = store.begin_remote_matches_fetch();
            store.apply_remote_device_matches(
                tok.connection_epoch,
                tok.clear_seq,
                runner_core::remote::RemoteDeviceMatches {
                    revision: 10,
                    matches: vec![runner_core::remote::RemoteDeviceMatch {
                        computer_id: comp_survive.clone(),
                        device_fingerprint: fp_survive.clone(),
                    }],
                },
            );
        });
        let ack_fail = handle_fail.release();
        cx.run_until_parked();
        assert!(ack_fail.is_applied());
        assert_eq!(
            store.read_with(&cx, |s, _| s
                .remote_device_matches
                .get(&comp_survive)
                .cloned()),
            Some(fp_survive),
            "delayed failed-matches revoke callback must not wipe newer verified matches"
        );
        requests
            .fail_device_matches
            .store(false, std::sync::atomic::Ordering::Release);

        // 3C: Settings failed reset_identity rollback recovers optimistically cleared matches!
        let fp_keep = "5555 6666 7777 8888 9999".to_owned();
        let comp_keep = "eeee ffff 0000 1111 2222".to_owned();
        let trust_keep = RemoteTrust {
            fingerprint: status.fingerprint.clone(),
            devices: vec![runner_core::remote::PairedDevice {
                fingerprint: fp_keep.clone(),
                name: "Surviving Peer".into(),
                public_key: "pub-keep".into(),
                paired_at: chrono::Utc::now(),
                last_seen_at: chrono::Utc::now(),
                connected: false,
                connected_route: None,
                kind: runner_core::remote::DeviceKind::Computer,
            }],
            ..Default::default()
        };
        *requests.trust.lock().unwrap() = trust_keep.clone();
        *requests.computers.lock().unwrap() = vec![runner_core::remote::Computer {
            id: comp_keep.clone(),
            fingerprint: comp_keep.clone(),
            name: "Surviving Peer".into(),
            paired: true,
            online: true,
            ..Default::default()
        }];
        *requests.device_matches.lock().unwrap() = runner_core::remote::RemoteDeviceMatches {
            revision: 3,
            matches: vec![runner_core::remote::RemoteDeviceMatch {
                computer_id: comp_keep.clone(),
                device_fingerprint: fp_keep.clone(),
            }],
        };
        requests
            .fail_reset
            .store(true, std::sync::atomic::Ordering::Release);
        store.update(&mut cx, |store, cx| {
            store.remote_trust = Some(trust_keep);
            store
                .remote_device_matches
                .insert(comp_keep.clone(), fp_keep.clone());
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.settings_page.remote.confirm = true;
                root.settings_page.remote.reset_identity = true;
                root.confirm_remote_action(cx);
            })
            .unwrap();
        // Immediately cleared optimistically while reset is in flight.
        assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));
        cx.run_until_parked();
        // Reset failed -> guarded refresh restored the surviving verified match!
        assert_eq!(
            store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_keep).cloned()),
            Some(fp_keep),
            "failed Settings reset must recover optimistically cleared verified matches"
        );

        // 3D: Successful Settings Reset immediately clears outgoing paired rows and closes any
        // open paired-computer detail page WITHOUT manual Refresh!
        requests
            .fail_reset
            .store(false, std::sync::atomic::Ordering::Release);
        let paired_peer = runner_core::remote::Computer {
            id: comp_keep.clone(),
            fingerprint: comp_keep.clone(),
            name: "LAN Peer".into(),
            paired: true,
            online: true,
            lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                address: "192.168.1.50".into(),
                port: 41920,
            }),
            ..Default::default()
        };
        *requests.computers.lock().unwrap() = vec![paired_peer.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![paired_peer.clone()];
                clients.computers_loaded = true;
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, window, cx| {
                let current_status = root
                    .app_store
                    .read(cx)
                    .remote_status
                    .clone()
                    .unwrap_or_default();
                root.remote_client.open_computer_route_page(
                    &paired_peer,
                    &current_status,
                    None,
                    window,
                    cx,
                );
                assert!(
                    root.remote_client.ui.computer_page.is_some(),
                    "precondition: paired detail page is open before reset"
                );
                root.settings_page.remote.confirm = true;
                root.settings_page.remote.reset_identity = true;
                root.confirm_remote_action(cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.is_empty()),
            "successful Settings reset must immediately clear outgoing paired rows without manual Refresh"
        );
        assert!(
            store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()),
            "successful Settings reset must keep verified matches empty"
        );
        window
            .read_with(&cx, |root, _| {
                assert!(
                    root.remote_client.ui.computer_page.is_none(),
                    "successful Settings reset must close any open paired-computer detail page"
                );
            })
            .unwrap();

        // Stale pre-reset `Update::Computers` reply must NEVER restore cleared rows!
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, _| {
                let applied = clients.apply_computers_for_test(0, Ok(vec![paired_peer.clone()]));
                assert!(!applied);
                assert!(
                    clients.computers.is_empty(),
                    "stale pre-reset computers reply must not restore cleared rows"
                );
            });
        });

        // 3E: External CLI reset on a client-only profile (`None -> Some` via
        // `remote/identity_reset`) clears outgoing rows and closes an open detail page, while
        // ordinary first-use identity creation (`None -> Some` via `remote/trust` only) retains
        // the paired row, open detail page, and healthy workspace!
        *requests.computers.lock().unwrap() = vec![paired_peer.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_trust = Some(RemoteTrust {
                fingerprint: None,
                ..Default::default()
            });
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![paired_peer.clone()];
                clients.computers_loaded = true;
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, window, cx| {
                let current_status = root
                    .app_store
                    .read(cx)
                    .remote_status
                    .clone()
                    .unwrap_or_default();
                root.visit_computer(paired_peer.clone(), window, cx);
                root.remote_client.open_computer_route_page(
                    &paired_peer,
                    &current_status,
                    None,
                    window,
                    cx,
                );
                assert!(root.remote_client.ui.computer_page.is_some());
                assert!(
                    root.remote_client.is_active(),
                    "precondition: remote workspace is active before first-use identity creation"
                );
            })
            .unwrap();
        let first_use_trust = RemoteTrust {
            fingerprint: Some("aaaa bbbb cccc dddd eeee".into()),
            ..Default::default()
        };
        store.read_with(&cx, |s, _| {
            s.test_core.events.emit("remote/trust", &first_use_trust);
        });
        cx.run_until_parked();
        assert_eq!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.len()),
            1,
            "normal first-use None -> Some trust update must NOT clear outgoing pairings"
        );
        window
            .read_with(&cx, |root, _| {
                assert!(
                    root.remote_client.ui.computer_page.is_some(),
                    "normal first-use None -> Some trust update must keep detail page open"
                );
                assert!(
                    root.remote_client.is_active(),
                    "normal first-use None -> Some trust update must retain an active remote workspace"
                );
            })
            .unwrap();

        // Now reset that client-only profile from `None` fingerprint via `remote/identity_reset`:
        *requests.computers.lock().unwrap() = vec![];
        store.update(&mut cx, |store, cx| {
            store.remote_trust = Some(RemoteTrust {
                fingerprint: None,
                ..Default::default()
            });
            cx.notify();
        });
        let client_only_reset_trust = RemoteTrust {
            fingerprint: Some("1111 2222 3333 4444 5555".into()),
            ..Default::default()
        };
        store.read_with(&cx, |s, _| {
            s.test_core.events.emit(
                runner_core::remote::REMOTE_IDENTITY_RESET_EVENT,
                &client_only_reset_trust,
            );
        });
        cx.run_until_parked();
        assert!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.is_empty()),
            "external CLI reset on a client-only profile (None -> Some) must clear outgoing rows"
        );
        window
            .read_with(&cx, |root, _| {
                assert!(
                    root.remote_client.ui.computer_page.is_none(),
                    "external CLI reset must close any open detail page"
                );
                assert!(
                    !root.remote_client.is_active(),
                    "external CLI reset must return an active remote workspace to this computer"
                );
            })
            .unwrap();

        // 3F: Successful Settings Reset followed by a FAILED `remote_status()` read must NOT
        // report a failed reset and MUST still clear outgoing rows and close detail page!
        *requests.computers.lock().unwrap() = vec![paired_peer.clone()];
        *requests.next_reset_fingerprint.lock().unwrap() = Some("2222 3333 4444 5555 6666".into());
        requests
            .fail_status
            .store(true, std::sync::atomic::Ordering::Release);
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![paired_peer.clone()];
                clients.computers_loaded = true;
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, window, cx| {
                let current_status = root
                    .app_store
                    .read(cx)
                    .remote_status
                    .clone()
                    .unwrap_or_default();
                root.remote_client.open_computer_route_page(
                    &paired_peer,
                    &current_status,
                    None,
                    window,
                    cx,
                );
                root.settings_page.remote.confirm = true;
                root.settings_page.remote.reset_identity = true;
                root.confirm_remote_action(cx);
            })
            .unwrap();
        cx.run_until_parked();
        requests
            .fail_status
            .store(false, std::sync::atomic::Ordering::Release);
        assert!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.is_empty()),
            "successful reset followed by failed status read must still clear outgoing rows"
        );
        window
            .read_with(&cx, |root, _| {
                assert!(
                    root.settings_page.remote.error.is_none(),
                    "successful reset followed by failed status read must not report reset failure"
                );
                assert!(root.remote_client.ui.computer_page.is_none());
            })
            .unwrap();

        // 3G: Event-before-reply race: when `remote/identity_reset` already cleared clients and a
        // new computer was paired afterward, a delayed `confirm_remote_action` RPC reply must NOT
        // clear the new pairing or bump `reset_epoch` a second time!
        let new_peer_id = "9999 8888 7777 6666 5555".to_owned();
        let new_peer = runner_core::remote::Computer {
            id: new_peer_id.clone(),
            fingerprint: new_peer_id.clone(),
            name: "Fresh Post-Reset Peer".into(),
            paired: true,
            online: true,
            lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                address: "192.168.1.99".into(),
                port: 41920,
            }),
            ..Default::default()
        };
        let fp_event_first = "3333 4444 5555 6666 7777".to_owned();
        *requests.computers.lock().unwrap() = vec![paired_peer.clone()];
        *requests.next_reset_fingerprint.lock().unwrap() = Some(fp_event_first.clone());
        let (reset_gate, reset_handle) = crate::test_support::StagedReplyGate::pair();
        store.update(&mut cx, |store, cx| {
            store.reset_reply_gate = Some(reset_gate);
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![paired_peer.clone()];
                clients.computers_loaded = true;
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.settings_page.remote.confirm = true;
                root.settings_page.remote.reset_identity = true;
                root.confirm_remote_action(cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(reset_handle.is_entered());
        // Live event arrives BEFORE the staged RPC reply and processes the reset once!
        store.read_with(&cx, |s, _| {
            s.test_core.events.emit(
                runner_core::remote::REMOTE_IDENTITY_RESET_EVENT,
                &RemoteTrust {
                    fingerprint: Some(fp_event_first.clone()),
                    ..Default::default()
                },
            );
        });
        cx.run_until_parked();
        assert!(store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.is_empty()));
        let epoch_after_event =
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).reset_epoch());
        // Simulate a fresh pairing added after the live reset completed!
        *requests.computers.lock().unwrap() = vec![new_peer.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![new_peer.clone()];
                cx.notify();
            });
        });
        let reset_ack = reset_handle.release();
        cx.run_until_parked();
        assert!(reset_ack.is_applied());
        assert_eq!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).reset_epoch()),
            epoch_after_event,
            "delayed Settings reset reply must not re-run reset cleanup after live event"
        );
        assert_eq!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.len()),
            1,
            "delayed Settings reset reply must not wipe a new pairing created after the live reset"
        );

        // 3H: Delayed pre-reset route-policy save returning AFTER reset must NOT reinsert the
        // deleted paired row, while ordinary page close without reset still updates ClientState!
        let (route_gate, route_handle) = crate::test_support::StagedReplyGate::pair();
        *requests.computers.lock().unwrap() = vec![new_peer.clone()];
        store.update(&mut cx, |store, cx| {
            store.route_policy_reply_gate = Some(route_gate);
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![new_peer.clone()];
                clients.computers_loaded = true;
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, window, cx| {
                let current_status = root
                    .app_store
                    .read(cx)
                    .remote_status
                    .clone()
                    .unwrap_or_default();
                root.remote_client.open_computer_route_page(
                    &new_peer,
                    &current_status,
                    None,
                    window,
                    cx,
                );
                root.remote_client.save_computer_routes_policy(
                    runner_core::remote::ComputerRoutePolicy {
                        turned_off: true,
                        ..Default::default()
                    },
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert!(route_handle.is_entered());
        // Now trigger reset while the route-policy save callback is still in flight!
        *requests.computers.lock().unwrap() = vec![];
        store.read_with(&cx, |s, _| {
            s.test_core.events.emit(
                runner_core::remote::REMOTE_IDENTITY_RESET_EVENT,
                &RemoteTrust {
                    fingerprint: Some("4444 5555 6666 7777 8888".into()),
                    ..Default::default()
                },
            );
        });
        cx.run_until_parked();
        assert!(store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.is_empty()));
        // Release the delayed pre-reset route-policy reply: must NOT reinsert `new_peer`!
        let route_ack = route_handle.release();
        cx.run_until_parked();
        assert!(route_ack.is_applied());
        assert!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.is_empty()),
            "delayed pre-reset route save must not reinsert a deleted paired row after reset"
        );

        // Ordinary page-close without reset still preserves the route update in ClientState!
        let (route_gate_ok, route_handle_ok) = crate::test_support::StagedReplyGate::pair();
        *requests.computers.lock().unwrap() = vec![new_peer.clone()];
        store.update(&mut cx, |store, cx| {
            store.route_policy_reply_gate = Some(route_gate_ok);
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![new_peer.clone()];
                clients.computers_loaded = true;
                cx.notify();
            });
            cx.notify();
        });
        window
            .update(&mut cx, |root, window, cx| {
                let current_status = root
                    .app_store
                    .read(cx)
                    .remote_status
                    .clone()
                    .unwrap_or_default();
                root.remote_client.open_computer_route_page(
                    &new_peer,
                    &current_status,
                    None,
                    window,
                    cx,
                );
                root.remote_client.save_computer_routes_policy(
                    runner_core::remote::ComputerRoutePolicy {
                        turned_off: true,
                        ..Default::default()
                    },
                    cx,
                );
                root.remote_client
                    .close_computer_route_page(Some(window), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(route_handle_ok.is_entered());
        let route_ok_ack = route_handle_ok.release();
        cx.run_until_parked();
        assert!(route_ok_ack.is_applied());
        assert!(
            store.read_with(&cx, |s, cx| s
                .remote_clients
                .read(cx)
                .computers
                .iter()
                .find(|c| c.id == new_peer_id)
                .is_some_and(|c| c.is_turned_off())),
            "ordinary page close without reset must still apply completed route update"
        );

        // 3I: Pending reset cleanup publishes `remote/trust` with the replacement fingerprint and
        // empty devices while `remote_computers` still fails (`directory_error == true`). That
        // non-completion trust event must NOT consume completion deduplication: when the retry
        // succeeds with the SAME replacement fingerprint, `remote/identity_reset` clears
        // `directory_error` and stale rows without manual Refresh, and a subsequent duplicate
        // `remote/identity_reset` with that same fingerprint leaves a newly paired computer alone!
        let fp_pending_retry = "5555 6666 7777 8888 0000".to_owned();
        requests
            .fail_computers
            .store(true, std::sync::atomic::Ordering::Release);
        let reset_seq_before_pending = store.read_with(&cx, |s, _| s.remote_reset_seq());
        store.read_with(&cx, |s, _| {
            s.test_core.events.emit(
                "remote/trust",
                &RemoteTrust {
                    fingerprint: Some(fp_pending_retry.clone()),
                    ..Default::default()
                },
            );
        });
        window
            .update(&mut cx, |root, _, cx| {
                root.remote_client.refresh_computers(cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            store.read_with(&cx, |s, _| s.remote_reset_seq()),
            reset_seq_before_pending,
            "changed remote/trust while reset is pending must not mark reset completion applied"
        );
        assert!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).directory_error),
            "precondition: directory_error is active while reset cleanup is still pending"
        );
        // Retry succeeds reusing the EXACT same `fp_pending_retry` and empty directory!
        requests
            .fail_computers
            .store(false, std::sync::atomic::Ordering::Release);
        *requests.computers.lock().unwrap() = vec![];
        store.read_with(&cx, |s, _| {
            s.test_core.events.emit(
                runner_core::remote::REMOTE_IDENTITY_RESET_EVENT,
                &RemoteTrust {
                    fingerprint: Some(fp_pending_retry.clone()),
                    ..Default::default()
                },
            );
        });
        cx.run_until_parked();
        assert_eq!(
            store.read_with(&cx, |s, _| s.remote_reset_seq()),
            reset_seq_before_pending + 1,
            "same-fingerprint retry completion must process reset cleanup"
        );
        assert!(
            store.read_with(&cx, |s, cx| !s.remote_clients.read(cx).directory_error),
            "completed retry must clear directory_error without manual Refresh"
        );
        assert!(store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.is_empty()));

        // A subsequent duplicate completion for the SAME fingerprint must leave a new pairing alone!
        *requests.computers.lock().unwrap() = vec![new_peer.clone()];
        store.update(&mut cx, |store, cx| {
            store.remote_clients.update(cx, |clients, cx| {
                clients.computers = vec![new_peer.clone()];
                cx.notify();
            });
        });
        store.read_with(&cx, |s, _| {
            s.test_core.events.emit(
                runner_core::remote::REMOTE_IDENTITY_RESET_EVENT,
                &RemoteTrust {
                    fingerprint: Some(fp_pending_retry),
                    ..Default::default()
                },
            );
        });
        cx.run_until_parked();
        assert_eq!(
            store.read_with(&cx, |s, cx| s.remote_clients.read(cx).computers.len()),
            1,
            "duplicate reset completion with the same fingerprint must leave a new pairing intact"
        );
    });
}

#[test]
fn add_computer_signed_out_relay_shortcut_invite_link_and_sign_in_flow() {
    const BETA_INVITE_URL: &str = "https://runnersh.dev/beta/";
    use runner_core::remote::{Computer, PairingLink, Secret};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let lan_link = PairingLink {
        fingerprint: "1111 2222 3333 4444 5555".into(),
        secret: Secret("0123456789abcdef0123456789abcdef".into()),
        name: Some("Lab Mac".into()),
        lan: Some("192.168.1.42".into()),
        tailscale: None,
        port: runner_core::remote::DEFAULT_DIRECT_PORT,
        relay_host_id: None,
        origin: runner_core::remote::DEFAULT_ORIGIN.into(),
    }
    .encode()
    .unwrap()
    .0
    .clone();
    let second_lan_link = PairingLink {
        fingerprint: "6666 7777 8888 9999 0000".into(),
        secret: Secret("fedcba9876543210fedcba9876543210".into()),
        name: Some("Desk Mac".into()),
        lan: Some("192.168.1.43".into()),
        tailscale: None,
        port: runner_core::remote::DEFAULT_DIRECT_PORT,
        relay_host_id: None,
        origin: runner_core::remote::DEFAULT_ORIGIN.into(),
    }
    .encode()
    .unwrap()
    .0
    .clone();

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
                let window = switch_window(&mut cx, &store, temp.path(), "add-computer-1942");
                cx.simulate_window_resize(window.into(), size(px(1120.), px(900.)));
                cx.run_until_parked();
                let signed_out = RemoteStatus {
                    state: RemoteState::Off,
                    fingerprint: Some("aaaa bbbb cccc dddd eeee".into()),
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = signed_out.clone();
                store.update(&mut cx, |store, cx| {
                    store.client = DaemonClient::new(requests.clone());
                    store.remote_status = Some(signed_out.clone());
                    store.remote_trust = Some(RemoteTrust::default());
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

                // 1. Open Add computer while signed out: link field first and focused, 8px label
                //    gap, 6px above/below the group, and Use Runner relay + invite link below it.
                let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                visual.simulate_click(add_btn.center(), Default::default());
                cx.run_until_parked();

                let dialog = visual.debug_bounds("COMPUTER_PAIR_DIALOG").unwrap();
                let group = visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").unwrap();
                let label = visual.debug_bounds("COMPUTER_PAIR_LINK_LABEL").unwrap();
                let field_bounds = visual.debug_bounds("COMPUTER_PAIR_LINK_FIELD").unwrap();
                let shortcut = visual.debug_bounds("COMPUTER_PAIR_RELAY_SHORTCUT").unwrap();
                let sign_in_btn = visual.debug_bounds("COMPUTER_PAIR_RELAY_SIGN_IN").unwrap();
                let invite = visual.debug_bounds("COMPUTER_PAIR_BETA_INVITE").unwrap();

                assert_eq!(label.top() - group.top(), px(6.));
                assert_eq!(field_bounds.top() - label.bottom(), px(8.));
                assert_eq!(group.bottom() - field_bounds.bottom(), px(6.));
                assert!(group.bottom() < shortcut.top());
                assert!(dialog.contains(&sign_in_btn.center()));
                assert!(dialog.contains(&invite.center()));
                assert!(invite.top() > label.bottom());

                window
                    .update(&mut cx, |root, window, cx| {
                        let field = root
                            .remote_client
                            .ui
                            .pair
                            .as_ref()
                            .unwrap()
                            .link_field()
                            .unwrap()
                            .clone();
                        assert!(field.read(cx).focus_handle().is_focused(window));
                        field.update(cx, |f, cx| f.set_text(&lan_link, cx));
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PAIR_PREVIEW").is_some());

                // 2. Clicking the invite link opens only https://runnersh.dev/beta/, preserves the
                //    dialog and draft pairing link, does not submit, and leaves sign-in idle.
                let invite = visual.debug_bounds("COMPUTER_PAIR_BETA_INVITE").unwrap();
                visual.simulate_click(invite.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(cx.opened_url().as_deref(), Some(BETA_INVITE_URL));
                assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_some());
                assert!(requests.pair_links.lock().unwrap().is_empty());
                assert!(!requests.calls.lock().unwrap().contains(&"sign in"));
                window
                    .read_with(&cx, |root, cx| {
                        assert!(!root.remote_settings_busy());
                        let field = root
                            .remote_client
                            .ui
                            .pair
                            .as_ref()
                            .unwrap()
                            .link_field()
                            .unwrap();
                        assert_eq!(field.read(cx).text(), lan_link);
                    })
                    .unwrap();

                // 2b. At Runner's minimum supported 640×400 height with a pasted direct link
                //     (preview + Relay shortcut + footnote), the dialog stays bounded within the
                //     viewport, the body scrolls, spacing stays 6px/8px/6px, and both footer
                //     buttons remain visible and clickable.
                visual.simulate_resize(size(px(640.), px(400.)));
                visual.run_until_parked();
                let short_dialog = visual.debug_bounds("COMPUTER_PAIR_DIALOG").unwrap();
                let short_body = visual.debug_bounds("COMPUTER_PAIR_LINK_BODY").unwrap();
                let short_group = visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").unwrap();
                let short_label = visual.debug_bounds("COMPUTER_PAIR_LINK_LABEL").unwrap();
                let short_field = visual.debug_bounds("COMPUTER_PAIR_LINK_FIELD").unwrap();
                let short_cancel = visual.debug_bounds("COMPUTER_PAIR_CANCEL").unwrap();
                let short_primary = visual.debug_bounds("COMPUTER_PAIR_PRIMARY").unwrap();
                assert!(
                    short_dialog.top() >= px(0.) && short_dialog.bottom() <= px(400.),
                    "short window dialog must fit within 400px viewport: {short_dialog:?}"
                );
                assert!(short_body.bottom() < short_primary.top());
                assert!(
                    short_cancel.top() >= short_dialog.top()
                        && short_cancel.bottom() <= px(400.)
                        && short_dialog.contains(&short_cancel.center()),
                    "Cancel must stay reachable at 640x400: {short_cancel:?}"
                );
                assert!(
                    short_primary.top() >= short_dialog.top()
                        && short_primary.bottom() <= px(400.)
                        && short_dialog.contains(&short_primary.center()),
                    "Connect & pair must stay reachable at 640x400: {short_primary:?}"
                );
                assert_eq!(short_label.top() - short_group.top(), px(6.));
                assert_eq!(short_field.top() - short_label.bottom(), px(8.));
                assert_eq!(short_group.bottom() - short_field.bottom(), px(6.));
                assert!(visual.debug_bounds("COMPUTER_PAIR_PREVIEW").is_some());
                window
                    .read_with(&cx, |root, _| {
                        let max_y = root.remote_client.ui.pair.as_ref().unwrap().scroll_max_y();
                        assert!(
                            max_y > px(0.),
                            "short 640x400 pasted-link body must overflow into its scroll region: {max_y:?}"
                        );
                    })
                    .unwrap();

                // 3. Direct link pairing still succeeds independently while signed out (even from
                //    the bounded 640×400 dialog!).
                visual.simulate_click(short_primary.center(), Default::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_none());
                assert_eq!(
                    requests.pair_links.lock().unwrap().as_slice(),
                    std::slice::from_ref(&lan_link)
                );
                assert!(!requests.calls.lock().unwrap().contains(&"sign in"));
                visual.simulate_resize(size(px(1120.), px(900.)));
                visual.run_until_parked();

                // 4. Reopen Add computer with a draft link, click Sign in: closes modal without
                //    submitting the draft link and starts existing Relay sign-in.
                let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                visual.simulate_click(add_btn.center(), Default::default());
                cx.run_until_parked();
                window
                    .update(&mut cx, |root, _, cx| {
                        let field = root
                            .remote_client
                            .ui
                            .pair
                            .as_ref()
                            .unwrap()
                            .link_field()
                            .unwrap()
                            .clone();
                        field.update(cx, |f, cx| f.set_text(&second_lan_link, cx));
                    })
                    .unwrap();
                cx.run_until_parked();
                let sign_in_btn = visual.debug_bounds("COMPUTER_PAIR_RELAY_SIGN_IN").unwrap();
                visual.simulate_click(sign_in_btn.center(), Default::default());
                cx.run_until_parked();

                assert!(visual.debug_bounds("COMPUTER_PAIR_DIALOG").is_none());
                assert_eq!(
                    requests.pair_links.lock().unwrap().len(),
                    1,
                    "Sign in must not submit a draft pairing link"
                );
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"sign in"));
                assert_eq!(
                    cx.opened_url().as_deref(),
                    Some("https://runner.example/add?code=BCDF-GHJK")
                );
                assert!(visual.debug_bounds("ACCOUNT_APPROVAL_REMINDER").is_some());

                // 5. While enrolling, reopening Add computer does not show the signed-out shortcut;
                //    cancelling enrollment returns to signed out and restores Use Runner relay.
                window
                    .update(&mut cx, |root, window, cx| {
                        root.remote_client.settings_add_computer(window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(visual
                    .debug_bounds("COMPUTER_PAIR_RELAY_SHORTCUT")
                    .is_none());
                visual.simulate_keystrokes("escape");
                cx.run_until_parked();

                window
                    .update(&mut cx, |root, _, cx| {
                        root.remote_request(false, |c| c.remote_enroll_cancel(), cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"cancel"));
                assert!(visual.debug_bounds("ACCOUNT_APPROVAL_REMINDER").is_none());
                let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                visual.simulate_click(add_btn.center(), Default::default());
                cx.run_until_parked();
                let sign_in_btn = visual.debug_bounds("COMPUTER_PAIR_RELAY_SIGN_IN").unwrap();
                visual.simulate_click(sign_in_btn.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"sign in"));

                // 6. Completing sign-in started from Add computer does NOT auto-open Set PIN on
                //    this computer and never pairs a host by itself.
                let connected = RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    account: Some(runner_core::remote::RemoteAccount {
                        username: "alex".into(),
                        display_name: "Alex".into(),
                    }),
                    host_id: Some("host-self".into()),
                    host_name: Some("This Mac".into()),
                    fingerprint: Some("aaaa bbbb cccc dddd eeee".into()),
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = connected.clone();
                store.read_with(&cx, |s, _| {
                    s.test_core.events.emit("remote/status", &connected);
                });
                cx.run_until_parked();
                assert!(
                    visual.debug_bounds("REMOTE_PIN_DIALOG").is_none(),
                    "sign-in from Add computer must stay distinct from setting a PIN on this computer"
                );
                assert_eq!(requests.pair_links.lock().unwrap().len(), 1);

                // 7. Reopening Add computer while signed in hides the Relay shortcut and keeps the
                //    8px label gap and 6px vertical group padding.
                let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                visual.simulate_click(add_btn.center(), Default::default());
                cx.run_until_parked();
                assert!(visual
                    .debug_bounds("COMPUTER_PAIR_RELAY_SHORTCUT")
                    .is_none());
                assert!(visual.debug_bounds("COMPUTER_PAIR_RELAY_SIGN_IN").is_none());
                assert!(visual.debug_bounds("COMPUTER_PAIR_BETA_INVITE").is_none());
                let group = visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").unwrap();
                let label = visual.debug_bounds("COMPUTER_PAIR_LINK_LABEL").unwrap();
                let field_bounds = visual.debug_bounds("COMPUTER_PAIR_LINK_FIELD").unwrap();
                assert_eq!(label.top() - group.top(), px(6.));
                assert_eq!(field_bounds.top() - label.bottom(), px(8.));
                assert_eq!(group.bottom() - field_bounds.bottom(), px(6.));
                visual.simulate_keystrokes("escape");
                cx.run_until_parked();

                // 8. Targeted link re-pairing while signed out does not show the Relay shortcut.
                *requests.status.lock().unwrap() = signed_out.clone();
                store.update(&mut cx, |store, cx| {
                    store.remote_status = Some(signed_out.clone());
                    cx.notify();
                });
                let target = Computer {
                    id: "1111 2222 3333 4444 5555".into(),
                    fingerprint: "1111 2222 3333 4444 5555".into(),
                    name: "Lab Mac".into(),
                    paired: false,
                    online: true,
                    lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                        address: "192.168.1.42".into(),
                        port: runner_core::remote::DEFAULT_DIRECT_PORT,
                    }),
                    ..Default::default()
                };
                store.update(&mut cx, |store, cx| {
                    store.remote_clients.update(cx, |clients, cx| {
                        clients.computers = vec![target.clone()];
                        cx.notify();
                    });
                });
                window
                    .update(&mut cx, |root, window, cx| {
                        root.remote_client
                            .open_offline_computer(target, false, window, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());
                assert!(visual
                    .debug_bounds("COMPUTER_PAIR_RELAY_SHORTCUT")
                    .is_none());
                assert!(visual.debug_bounds("COMPUTER_PAIR_BETA_INVITE").is_none());
            }
        });
    }
}

#[test]
fn route_cards_align_icons_switches_and_relay_pause_resume_keeps_direct_route_active() {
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
                let window = switch_window(&mut cx, &store, temp.path(), "route-alignment-1942");
                cx.simulate_window_resize(window.into(), size(px(1120.), px(900.)));
                cx.run_until_parked();
                let active_all = RemoteStatus {
                    state: RemoteState::Connected {
                        since: chrono::Utc::now(),
                    },
                    account: Some(runner_core::remote::RemoteAccount {
                        username: "alex".into(),
                        display_name: "Alex".into(),
                    }),
                    lan: LanListenerStatus::Listening {
                        interface: "en0".into(),
                        ipv4: "192.168.1.42".into(),
                        port: runner_core::remote::DEFAULT_DIRECT_PORT,
                    },
                    tailscale: TailscaleListenerStatus::Listening {
                        interface: "utun4".into(),
                        magic_dns: Some("desk.tail1a2b.ts.net".into()),
                        ipv4: "100.84.21.9".into(),
                        port: runner_core::remote::DEFAULT_DIRECT_PORT,
                    },
                    direct_port: runner_core::remote::DEFAULT_DIRECT_PORT,
                    host_id: Some("host-1".into()),
                    host_name: Some("Desk Mac".into()),
                    fingerprint: Some("630d cd29 66c4 3366 9112".into()),
                    ..Default::default()
                };
                *requests.status.lock().unwrap() = active_all.clone();
                requests.trust.lock().unwrap().pin_set = true;
                store.update(&mut cx, |store, cx| {
                    store.client = DaemonClient::new(requests.clone());
                    store.remote_status = Some(active_all.clone());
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

                for width in [1120., 640.] {
                    cx.simulate_window_resize(window.into(), size(px(width), px(900.)));
                    cx.run_until_parked();
                    let mut visual = VisualTestContext::from_window(window.into(), &cx);
                    let cards = [
                        (
                            "REMOTE_ROUTE_LAN",
                            "REMOTE_LAN_HEADER",
                            "REMOTE_LAN_ICON",
                            "REMOTE_LAN_TOGGLE",
                        ),
                        (
                            "REMOTE_ROUTE_TAILSCALE",
                            "REMOTE_TAILSCALE_HEADER",
                            "REMOTE_TAILSCALE_ICON",
                            "REMOTE_TAILSCALE_TOGGLE",
                        ),
                        (
                            "REMOTE_ROUTE_RELAY",
                            "REMOTE_RELAY_HEADER",
                            "REMOTE_RELAY_ICON",
                            "REMOTE_RELAY_TOGGLE",
                        ),
                    ]
                    .map(|(card, header, icon, toggle)| {
                        (
                            visual.debug_bounds(card).unwrap(),
                            visual.debug_bounds(header).unwrap(),
                            visual.debug_bounds(icon).unwrap(),
                            visual.debug_bounds(toggle).unwrap(),
                        )
                    });
                    for (card, header, icon, toggle) in &cards {
                        assert_eq!(header.size.height, cards[0].1.size.height, "width={width}");
                        assert_eq!(icon.center().y, toggle.center().y, "width={width}");
                        assert!(
                            ((icon.left() - card.left()) - (cards[0].2.left() - cards[0].0.left()))
                                .abs()
                                <= px(0.5),
                            "width={width}"
                        );
                        assert!(
                            ((card.right() - toggle.right())
                                - (cards[0].0.right() - cards[0].3.right()))
                            .abs()
                                <= px(0.5),
                            "width={width}"
                        );
                    }
                    if width >= 1032. {
                        assert_eq!(cards[0].2.center().y, cards[1].2.center().y);
                        assert_eq!(cards[1].2.center().y, cards[2].2.center().y);
                        assert_eq!(cards[0].3.center().y, cards[1].3.center().y);
                        assert_eq!(cards[1].3.center().y, cards[2].3.center().y);
                    }
                }

                // Pause and resume Relay with direct routes active; LAN and Tailscale stay on,
                // and account, PIN, and Private beta stay available while paused.
                cx.simulate_window_resize(window.into(), size(px(1120.), px(900.)));
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let relay_toggle = visual.debug_bounds("REMOTE_RELAY_TOGGLE").unwrap();
                visual.simulate_click(relay_toggle.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"pause"));
                assert!(requests.lan_requests.lock().unwrap().is_empty());
                assert!(requests.tailscale_requests.lock().unwrap().is_empty());
                assert!(visual.debug_bounds("REMOTE_LAN_LISTENING").is_some());
                assert!(visual.debug_bounds("REMOTE_TAILSCALE_LISTENING").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_PAUSED").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_TILE_BETA").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_USERNAME").is_some());
                assert!(visual.debug_bounds("REMOTE_PIN_CHANGE").is_some());

                let relay_toggle = visual.debug_bounds("REMOTE_RELAY_TOGGLE").unwrap();
                visual.simulate_click(relay_toggle.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(requests.calls.lock().unwrap().last(), Some(&"resume"));
                assert!(visual.debug_bounds("REMOTE_RELAY_STATUS").is_some());
                assert!(visual.debug_bounds("REMOTE_RELAY_PAUSED").is_none());
                assert!(visual.debug_bounds("REMOTE_LAN_LISTENING").is_some());
                assert!(visual.debug_bounds("REMOTE_TAILSCALE_LISTENING").is_some());
            }
        });
    }
}

#[test]
fn map_header_actions_fit_with_long_name_and_add_computer_stays_available_when_hosting_off() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());
            let long_name = "Very-Long-Engineering-Workstation-MacBook-Pro-2027-Primary";
            let status_off = RemoteStatus {
                state: RemoteState::Off,
                lan: LanListenerStatus::Off,
                tailscale: TailscaleListenerStatus::Off,
                direct_port: 41920,
                host_name: Some(long_name.into()),
                fingerprint: Some("2d43 1111 2222 3333 9405".into()),
                ..Default::default()
            };
            *requests.status.lock().unwrap() = status_off.clone();
            let window = switch_window(&mut cx, &store, temp.path(), "map-header-1744");
            cx.run_until_parked();
            store.update(&mut cx, |store, cx| {
                store.client = DaemonClient::new(requests.clone());
                store.remote_status = Some(status_off.clone());
                store.remote_trust = Some(RemoteTrust {
                    fingerprint: status_off.fingerprint.clone(),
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
            cx.run_until_parked();

            // 1. With all incoming routes off, Show pairing link is disabled while + Add computer
            //    in the map header stays enabled and opens the link dialog.
            for (width, height) in [(640., 760.), (840., 800.), (1120., 900.)] {
                cx.simulate_window_resize(window.into(), size(px(width), px(height)));
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let card = visual.debug_bounds("REMOTE_STATUS_CARD").unwrap();
                let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                let devices = visual.debug_bounds("REMOTE_DEVICES").unwrap();
                assert!(
                    card.contains(&pair_btn.center()) && card.contains(&add_btn.center()),
                    "both pairing actions must live in map header at {width} in {locale:?}"
                );
                assert!(
                    add_btn.bottom() < devices.top(),
                    "+ Add computer must not live in device list header"
                );
                assert!(
                    pair_btn.right() <= add_btn.left() || pair_btn.bottom() <= add_btn.top(),
                    "map actions must not overlap at {width} in {locale:?}: {pair_btn:?} vs {add_btn:?}"
                );
                assert!(
                    pair_btn.left() >= card.left()
                        && add_btn.right() <= card.right()
                        && add_btn.bottom() <= card.bottom(),
                    "map actions must stay inside card at {width} in {locale:?}"
                );
                // Show pairing link is disabled when hosting is off.
                visual.simulate_click(pair_btn.center(), Default::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("REMOTE_PAIR_DEVICE_DIALOG").is_none());
                // + Add computer stays available and opens the link entry dialog.
                visual.simulate_click(add_btn.center(), Default::default());
                cx.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_some());
                visual.simulate_keystrokes("escape");
                cx.run_until_parked();
                assert!(visual.debug_bounds("COMPUTER_PAIR_LINK_INPUT").is_none());
            }

            // 2. With LAN listening (hosting fingerprint visible on the left), long host name
            //    truncates cleanly and fingerprint sits left of both map actions without crowding.
            let status_lan = RemoteStatus {
                lan: LanListenerStatus::Listening {
                    interface: "en0".into(),
                    ipv4: "192.168.1.42".into(),
                    port: 41920,
                },
                ..status_off
            };
            *requests.status.lock().unwrap() = status_lan.clone();
            store.update(&mut cx, |store, cx| {
                store.remote_status = Some(status_lan);
                cx.notify();
            });
            for (width, height) in [(640., 760.), (920., 840.), (1160., 900.)] {
                cx.simulate_window_resize(window.into(), size(px(width), px(height)));
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let card = visual.debug_bounds("REMOTE_STATUS_CARD").unwrap();
                let chip = visual.debug_bounds("REMOTE_FINGERPRINT_CHIP").unwrap();
                let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                let add_btn = visual.debug_bounds("REMOTE_ADD_COMPUTER").unwrap();
                assert!(card.contains(&chip.center()));
                assert!(
                    chip.right() <= pair_btn.left() || chip.bottom() <= pair_btn.top(),
                    "fingerprint chip must sit left of (or above on wrap) actions at {width} in {locale:?}: {chip:?} vs {pair_btn:?}"
                );
                assert!(
                    pair_btn.right() <= add_btn.left() || pair_btn.bottom() <= add_btn.top(),
                    "map actions must not overlap at {width} in {locale:?}: {pair_btn:?} vs {add_btn:?}"
                );
                if width >= 840. {
                    assert!(
                        pair_btn.right() <= add_btn.left(),
                        "map actions must sit side-by-side at {width} in {locale:?}: {pair_btn:?} vs {add_btn:?}"
                    );
                }
                if width >= 1160. {
                    assert!(
                        chip.right() <= pair_btn.left(),
                        "fingerprint chip and both actions must stay on one header line at {width} in {locale:?}: {chip:?} vs {pair_btn:?}"
                    );
                }
                assert!(add_btn.right() <= card.right());
            }
        });
    }
}

#[test]
fn device_list_sorting_duplicate_pairing_times_same_minute_revoke_and_stale_menu_dismissal() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());
            requests
                .revoke_installation_blocked
                .store(true, std::sync::atomic::Ordering::Release);

            let t_base = chrono::DateTime::parse_from_rfc3339("2026-12-12T09:18:10Z")
                .unwrap()
                .with_timezone(&chrono::Utc);
            let same_last_seen = t_base + chrono::Duration::hours(2);

            let fp_old = "28be 91fa 0c58 d37b 60a1".to_owned();
            let fp_new = "9134 7c2f 4d3e 295e 15fc".to_owned();
            let fp_phone = "aaaa 1111 2222 3333 4444".to_owned();
            let comp_thinkpad = runner_core::remote::Computer {
                id: "cccc 1111 2222 3333 4444".into(),
                fingerprint: "cccc 1111 2222 3333 4444".into(),
                name: "ThinkPad".into(),
                online: true,
                paired: true,
                active_route: Some(RouteKind::Tailscale),
                active_rtt_ms: Some(60),
                lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                    address: "192.168.1.77".into(),
                    port: 41920,
                }),
                lan_diagnostic: Some(runner_core::remote::DirectRouteDiagnostic {
                    kind: runner_core::remote::DirectProbeFailureKind::TimedOut,
                    endpoint: runner_core::remote::DirectEndpoint {
                        address: "192.168.1.77".into(),
                        port: 41920,
                    },
                    failed_at: "2026-12-12T10:00:00Z".into(),
                    manual_or_explicit: true,
                }),
                tailscale_endpoint: Some(runner_core::remote::DirectEndpoint {
                    address: "100.88.14.2".into(),
                    port: 41920,
                }),
                available_routes: vec![RouteKind::Lan, RouteKind::Tailscale],
                ..Default::default()
            };
            let comp_office = runner_core::remote::Computer {
                id: "bbbb 1111 2222 3333 4444".into(),
                fingerprint: "bbbb 1111 2222 3333 4444".into(),
                name: "office-ubuntu".into(),
                online: true,
                paired: true,
                relay_host_id: Some("10".into()),
                available_routes: vec![RouteKind::Relay],
                ..Default::default()
            };
            let trust = RemoteTrust {
                fingerprint: Some("2d43 1111 2222 3333 9405".into()),
                devices: vec![
                    // Intentionally insert older key first to verify newest-first sorting.
                    runner_core::remote::PairedDevice {
                        fingerprint: fp_old.clone(),
                        name: "MacBook Pro".into(),
                        public_key: "pub-old".into(),
                        paired_at: t_base, // 09:18:10 (same display minute as fp_new!)
                        last_seen_at: same_last_seen,
                        connected: false,
                        connected_route: None,
                        kind: runner_core::remote::DeviceKind::Computer,
                    },
                    runner_core::remote::PairedDevice {
                        fingerprint: fp_new.clone(),
                        name: "MacBook Pro".into(),
                        public_key: "pub-new".into(),
                        paired_at: t_base + chrono::Duration::seconds(35), // 09:18:45 (same minute!)
                        last_seen_at: same_last_seen,
                        connected: false,
                        connected_route: None,
                        kind: runner_core::remote::DeviceKind::Computer,
                    },
                    runner_core::remote::PairedDevice {
                        fingerprint: fp_phone.clone(),
                        name: "iPhone".into(),
                        public_key: "pub-phone".into(),
                        paired_at: t_base - chrono::Duration::days(1),
                        last_seen_at: same_last_seen,
                        connected: true,
                        connected_route: Some(RouteKind::Relay),
                        kind: runner_core::remote::DeviceKind::Phone,
                    },
                ],
                ..Default::default()
            };
            let status = RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                account: Some(runner_core::remote::RemoteAccount {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                }),
                host_id: Some("1".into()),
                host_name: Some("Mac-Studio".into()),
                fingerprint: trust.fingerprint.clone(),
                lan: LanListenerStatus::Listening {
                    interface: "en0".into(),
                    ipv4: "192.168.1.42".into(),
                    port: 41920,
                },
                ..Default::default()
            };
            *requests.status.lock().unwrap() = status.clone();
            *requests.trust.lock().unwrap() = trust.clone();
            *requests.computers.lock().unwrap() = vec![comp_thinkpad.clone(), comp_office.clone()];

            let window = switch_window(&mut cx, &store, temp.path(), "list-1744");
            cx.simulate_window_resize(window.into(), size(px(1160.), px(960.)));
            cx.run_until_parked();
            store.update(&mut cx, |store, cx| {
                store.client = DaemonClient::new(requests.clone());
                store.remote_status = Some(status.clone());
                store.remote_trust = Some(trust.clone());
                store.remote_clients.update(cx, |clients, cx| {
                    clients.computers = vec![comp_thinkpad.clone(), comp_office.clone()];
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

            // 1. Verify settings_peers sorting: Connected (iPhone, ThinkPad) -> Online (office-ubuntu)
            //    -> Offline (MacBook Pro newest first, then older).
            let sorted_keys: Vec<(String, String)> = store.read_with(&cx, |store, cx| {
                let clients = store.remote_clients.read(cx);
                let trust = store.remote_trust.as_ref().unwrap();
                crate::surfaces::remote_client::settings_peers(
                    &clients.computers,
                    trust,
                    &store.remote_device_matches,
                    clients,
                    &gpui::ScrollHandle::new(),
                )
                .into_iter()
                .map(|p| (p.name().to_owned(), p.key().to_owned()))
                .collect()
            });
            assert_eq!(
                sorted_keys,
                vec![
                    ("iPhone".into(), fp_phone.clone()),
                    ("ThinkPad".into(), comp_thinkpad.id.clone()),
                    ("office-ubuntu".into(), comp_office.id.clone()),
                    ("MacBook Pro".into(), fp_new.clone()),
                    ("MacBook Pro".into(), fp_old.clone()),
                ],
                "peers must sort Connected -> Online -> Offline, A-Z case-insensitive, newest paired_at first"
            );

            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            // Active route pill holds latency inline (Tailscale · 60 ms).
            let pill = visual
                .debug_bounds("REMOTE_COMPUTER_ROUTE_PILL:cccc 1111 2222 3333 4444")
                .unwrap();
            let rtt = visual.debug_bounds("REMOTE_COMPUTER_ROUTE_RTT").unwrap();
            assert!(
                pill.contains(&rtt.center()),
                "latency must render inside active route pill: {rtt:?} vs {pill:?}"
            );
            // Duplicate rows show inline paired time.
            assert!(visual.debug_bounds("REMOTE_DEVICE_PAIRED_TIME").is_some());
            // Chevron and menu trigger align centered in the same 26 px trailing column.
            let chevron = visual.debug_bounds("REMOTE_COMPUTER_CHEVRON").unwrap();
            let trigger = visual.debug_bounds("POPOVER_TRIGGER").unwrap();
            assert!(
                (chevron.center().x - trigger.center().x).abs() <= px(1.),
                "chevron and menu trigger must share the same 26 px column: {chevron:?} vs {trigger:?}"
            );

            // 1b. Narrow window (640px -> ~308px settings content) in both locales:
            //     names stay visible (even on warning + active pill row), duplicate paired times
            //     keep full HH:MM untruncated inside the single-line row, and actions stay reachable.
            cx.simulate_window_resize(window.into(), size(px(640.), px(960.)));
            cx.run_until_parked();
            let devices_box = visual.debug_bounds("REMOTE_DEVICES").unwrap();
            let thinkpad_name = visual
                .debug_bounds("REMOTE_ROW_NAME:cccc 1111 2222 3333 4444")
                .unwrap();
            assert!(
                thinkpad_name.size.width >= px(40.) && thinkpad_name.right() <= devices_box.right(),
                "computer name must remain visible at 640px even with warning + active pill ({locale:?}): {thinkpad_name:?} in {devices_box:?}"
            );
            for (name_sel, time_sel) in [
                (
                    "REMOTE_ROW_NAME:9134 7c2f 4d3e 295e 15fc",
                    "REMOTE_ROW_PAIRED_TIME:9134 7c2f 4d3e 295e 15fc",
                ),
                (
                    "REMOTE_ROW_NAME:28be 91fa 0c58 d37b 60a1",
                    "REMOTE_ROW_PAIRED_TIME:28be 91fa 0c58 d37b 60a1",
                ),
            ] {
                let name_b = visual.debug_bounds(name_sel).unwrap();
                let time_b = visual.debug_bounds(time_sel).unwrap();
                assert!(
                    name_b.size.width >= px(40.),
                    "duplicate row name must remain readable at 640px ({locale:?}): {name_b:?}"
                );
                assert!(
                    time_b.size.width >= px(85.)
                        && time_b.left() >= name_b.right()
                        && time_b.right() <= devices_box.right() - px(26.),
                    "duplicate paired time must keep full HH:MM inside row ahead of 26px action ({locale:?}): time={time_b:?} name={name_b:?} box={devices_box:?}"
                );
                assert!(
                    time_b.size.height <= px(24.),
                    "duplicate row must stay on one line ({locale:?}): {time_b:?}"
                );
            }
            let narrow_trigger = visual.debug_bounds("POPOVER_TRIGGER").unwrap();
            assert!(
                narrow_trigger.right() <= devices_box.right(),
                "trailing menu trigger must stay reachable inside 640px row ({locale:?}): {narrow_trigger:?} vs {devices_box:?}"
            );
            cx.simulate_window_resize(window.into(), size(px(1160.), px(960.)));
            cx.run_until_parked();

            // 2. Verify every settings device menu uses more-horizontal.svg (...) and shows
            //    localized "Incoming fingerprint" with the exact full key.
            let (menu_old, menu_new) = window
                .read_with(&cx, |root, cx| {
                    let menus = root.remote_client.cached_computer_menus();
                    let find = |fp: &str| {
                        menus
                            .iter()
                            .find(|(k, _)| k.contains("settings") && k.contains(fp))
                            .map(|(_, m)| m.clone())
                            .unwrap()
                    };
                    let old_m = find(&fp_old);
                    let new_m = find(&fp_new);
                    assert_eq!(old_m.read(cx).trigger_icon_name(), "more-horizontal.svg");
                    assert_eq!(new_m.read(cx).trigger_icon_name(), "more-horizontal.svg");
                    assert_eq!(
                        old_m.read(cx).header_entries(),
                        vec![(
                            crate::i18n::text("remote.incoming_fingerprint").to_owned(),
                            Some(fp_old.clone())
                        )]
                    );
                    assert_eq!(
                        new_m.read(cx).header_entries(),
                        vec![(
                            crate::i18n::text("remote.incoming_fingerprint").to_owned(),
                            Some(fp_new.clone())
                        )]
                    );
                    (old_m, new_m)
                })
                .unwrap();

            // 3. Open fp_new's menu; a verified match arriving BEFORE its paired computer snapshot
            //    must still dismiss the incoming-only menu immediately (same predicate as dispatch).
            window
                .update(&mut cx, |_, window, cx| {
                    menu_new.update(cx, |m, cx| m.toggle_open(window, cx));
                })
                .unwrap();
            cx.run_until_parked();
            assert!(menu_new.read_with(&cx, |m, _| m.is_open()));
            assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_some());

            store.update(&mut cx, |store, cx| {
                let tok = store.begin_remote_matches_fetch();
                store.apply_remote_device_matches(
                    tok.connection_epoch,
                    tok.clear_seq,
                    runner_core::remote::RemoteDeviceMatches {
                        revision: 4,
                        matches: vec![runner_core::remote::RemoteDeviceMatch {
                            computer_id: "9999 8888 7777 6666 5555".into(),
                            device_fingerprint: fp_new.clone(),
                        }],
                    },
                );
                cx.notify();
            });
            cx.run_until_parked();
            assert!(
                !menu_new.read_with(&cx, |m, _| m.is_open()),
                "match arriving ahead of paired computer list must dismiss open incoming-only menu"
            );
            assert!(visual.debug_bounds("POPOVER_MENU_PANEL").is_none());
            // A stale incoming-only revoke (computer_id = None) for now-matched fp_new is rejected!
            let started_stale = window
                .update(&mut cx, |root, _, cx| {
                    crate::surfaces::remote_client::spawn_revoke_incoming_device(
                        root.app_store.clone(),
                        root.core(cx).clone(),
                        None,
                        fp_new.clone(),
                        None,
                        cx,
                    )
                })
                .unwrap();
            assert!(
                !started_stale,
                "incoming-only revoke must reject a key that became matched to a computer"
            );

            // Bind office-ubuntu -> fp_new so step 5 also exercises the Both ways computer switcher.
            store.update(&mut cx, |store, cx| {
                let tok = store.begin_remote_matches_fetch();
                store.apply_remote_device_matches(
                    tok.connection_epoch,
                    tok.clear_seq,
                    runner_core::remote::RemoteDeviceMatches {
                        revision: 5,
                        matches: vec![runner_core::remote::RemoteDeviceMatch {
                            computer_id: comp_office.id.clone(),
                            device_fingerprint: fp_new.clone(),
                        }],
                    },
                );
                cx.notify();
            });
            cx.run_until_parked();

            // 4. Open fp_old's menu and revoke it: sends ONLY fp_old even though fp_old and fp_new
            //    displayed the same minute.
            window
                .update(&mut cx, |_, window, cx| {
                    menu_old.update(cx, |m, cx| m.toggle_open(window, cx));
                })
                .unwrap();
            cx.run_until_parked();
            let revoke_item = visual.debug_bounds("POPOVER_LABEL_1").unwrap();
            visual.simulate_click(revoke_item.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(
                requests.revoked_devices.lock().unwrap().as_slice(),
                std::slice::from_ref(&fp_old)
            );

            // 5. Computer switcher: Both ways row (office-ubuntu matched to fp_new) shows
            //    "Incoming fingerprint" + full fp_new, and a match change dismisses the open switcher menu!
            window
                .update(&mut cx, |root, window, cx| {
                    root.route = crate::AppRoute::Chat;
                    root.remote_client.ui.picker_open = true;
                    root.remote_client.ui.anchor = Some(gpui::Bounds::new(
                        gpui::point(px(20.), px(600.)),
                        size(px(32.), px(32.)),
                    ));
                    root.remote_client.ui.picker_focus.focus(window, cx);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            let picker_menu = window
                .read_with(&cx, |root, cx| {
                    let menus = root.remote_client.cached_computer_menus();
                    let m = menus
                        .iter()
                        .find(|(k, _)| k.contains("picker") && k.contains(&comp_office.id))
                        .map(|(_, m)| m.clone())
                        .expect("picker menu for Both ways computer");
                    assert_eq!(
                        m.read(cx).header_entries(),
                        vec![(
                            crate::i18n::text("remote.incoming_fingerprint").to_owned(),
                            Some(fp_new.clone())
                        )]
                    );
                    assert!(m.read(cx).has_label(crate::i18n::text("remote.revoke")));
                    assert!(m.read(cx).has_label(crate::i18n::text("client.forget")));
                    m
                })
                .unwrap();
            window
                .update(&mut cx, |_, window, cx| {
                    picker_menu.update(cx, |m, cx| m.toggle_open(window, cx));
                })
                .unwrap();
            cx.run_until_parked();
            assert!(picker_menu.read_with(&cx, |m, _| m.is_open()));
            // Match disappears -> switcher menu dismissed immediately!
            store.update(&mut cx, |store, cx| {
                store.clear_remote_device_match_for_computer(&comp_office.id);
                cx.notify();
            });
            cx.run_until_parked();
            assert!(
                !picker_menu.read_with(&cx, |m, _| m.is_open()),
                "match change must dismiss open computer switcher menu"
            );
        });
    }
}

#[test]
fn route_order_override_tailscale_magicdns_footer_import_and_both_ways_fingerprints_fit_narrow() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
            let requests = std::sync::Arc::new(RemoteRequests::default());

            let comp_default = runner_core::remote::Computer {
                id: "2f4b 9d01 38ac 1232 931f".into(),
                fingerprint: "2f4b 9d01 38ac 1232 931f".into(),
                name: "MacBook Pro".into(),
                online: true,
                paired: true,
                paired_at: Some("2026-12-15T10:00:00Z".into()),
                relay_host_id: Some("11".into()),
                relay_configured: true,
                lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                    address: "192.168.1.53".into(),
                    port: 41920,
                }),
                available_routes: vec![RouteKind::Lan, RouteKind::Relay],
                active_route: Some(RouteKind::Lan),
                active_rtt_ms: Some(4),
                ..Default::default()
            };
            let comp_custom = runner_core::remote::Computer {
                id: "aaaa bbbb cccc dddd 0002".into(),
                fingerprint: "aaaa bbbb cccc dddd 0002".into(),
                name: "Custom Order Box".into(),
                online: true,
                paired: true,
                paired_at: Some("2026-12-14T10:00:00Z".into()),
                relay_host_id: Some("12".into()),
                relay_configured: true,
                lan_endpoint: Some(runner_core::remote::DirectEndpoint {
                    address: "192.168.1.54".into(),
                    port: 41920,
                }),
                tailscale_endpoint: Some(runner_core::remote::DirectEndpoint {
                    address: "100.88.14.9".into(),
                    port: 41920,
                }),
                route_override: Some(runner_core::remote::ComputerRoutePolicy {
                    use_default: false,
                    order: vec![RouteKind::Relay, RouteKind::Lan, RouteKind::Tailscale],
                    disabled: vec![RouteKind::Tailscale],
                    turned_off: false,
                }),
                available_routes: vec![RouteKind::Lan, RouteKind::Tailscale, RouteKind::Relay],
                ..Default::default()
            };
            let incoming_fp = "9134 7c2f 4d3e 295e 15fc".to_owned();
            let incoming_fp_k2 = "7777 8888 9999 aaaa bbbb".to_owned();
            let trust = RemoteTrust {
                fingerprint: Some("2d43 1111 2222 3333 9405".into()),
                devices: vec![
                    runner_core::remote::PairedDevice {
                        fingerprint: incoming_fp.clone(),
                        name: "MacBook Pro".into(),
                        public_key: "pub-mbp".into(),
                        paired_at: chrono::Utc::now(),
                        last_seen_at: chrono::Utc::now(),
                        connected: true,
                        connected_route: Some(RouteKind::Lan),
                        kind: runner_core::remote::DeviceKind::Computer,
                    },
                    runner_core::remote::PairedDevice {
                        fingerprint: incoming_fp_k2.clone(),
                        name: "MacBook Pro".into(),
                        public_key: "pub-mbp-2".into(),
                        paired_at: chrono::Utc::now() + chrono::Duration::seconds(10),
                        last_seen_at: chrono::Utc::now(),
                        connected: false,
                        connected_route: None,
                        kind: runner_core::remote::DeviceKind::Computer,
                    },
                ],
                ..Default::default()
            };
            // Deliberately seed a stale Relay-first global route_priority in RemoteStatus!
            let status = RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                account: Some(runner_core::remote::RemoteAccount {
                    username: "jason".into(),
                    display_name: "Jason".into(),
                }),
                host_id: Some("1".into()),
                host_name: Some("Mac-Studio".into()),
                fingerprint: trust.fingerprint.clone(),
                route_priority: vec![RouteKind::Relay, RouteKind::Tailscale, RouteKind::Lan],
                ..Default::default()
            };
            *requests.status.lock().unwrap() = status.clone();
            *requests.trust.lock().unwrap() = trust.clone();
            *requests.computers.lock().unwrap() = vec![comp_default.clone(), comp_custom.clone()];

            let window = switch_window(&mut cx, &store, temp.path(), "details-1744");
            cx.run_until_parked();
            store.update(&mut cx, |store, cx| {
                store.client = DaemonClient::new(requests.clone());
                store.remote_status = Some(status.clone());
                store.remote_trust = Some(trust.clone());
                store
                    .remote_device_matches
                    .insert(comp_default.id.clone(), incoming_fp.clone());
                store.remote_clients.update(cx, |clients, cx| {
                    clients.computers = vec![comp_default.clone(), comp_custom.clone()];
                    cx.notify();
                });
                cx.notify();
            });
            window
                .update(&mut cx, |root, window, cx| {
                    root.route = crate::AppRoute::Settings;
                    root.settings_page.pane = SettingsPane::Remote;
                    root.remote_client.open_computer_route_page(
                        &comp_default,
                        &status,
                        None,
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.run_until_parked();

            // 1. Default computer ignores Relay-first status.route_priority -> displays LAN -> Tailscale -> Relay!
            for width in [640., 1180.] {
                cx.simulate_window_resize(window.into(), size(px(width), px(960.)));
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let page = visual.debug_bounds("REMOTE_COMPUTER_PAGE").unwrap();
                let lan_chip = visual
                    .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_LAN")
                    .unwrap();
                let ts_chip = visual
                    .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_TAILSCALE")
                    .unwrap();
                let relay_chip = visual
                    .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_RELAY")
                    .unwrap();
                let precedes = |a: gpui::Bounds<gpui::Pixels>, b: gpui::Bounds<gpui::Pixels>| {
                    a.bottom() <= b.top() || (a.top() < b.bottom() && a.left() < b.left())
                };
                assert!(
                    precedes(lan_chip, ts_chip) && precedes(ts_chip, relay_chip),
                    "default computer must display LAN -> Tailscale -> Relay even with Relay-first global status ({locale:?}, width={width}): {lan_chip:?} / {ts_chip:?} / {relay_chip:?}"
                );
                if width >= 1180. {
                    assert!(lan_chip.left() < ts_chip.left() && ts_chip.left() < relay_chip.left());
                }
                assert!(visual
                    .debug_bounds("REMOTE_COMPUTER_ROUTES_RESET")
                    .is_none());

                // Tailscale unconfigured subtitle + Routes footer import link fit inside page.
                assert!(visual
                    .debug_bounds("REMOTE_ROUTE_TAILSCALE_ADD_SUBTITLE")
                    .is_some());
                let footer = visual
                    .debug_bounds("REMOTE_COMPUTER_ROUTES_FOOTER")
                    .unwrap();
                let import_action = visual.debug_bounds("REMOTE_COMPUTER_PASTE_LINK").unwrap();
                assert!(
                    footer.contains(&import_action.center()),
                    "Import addresses from link must live inside Routes footer ({locale:?}, width={width})"
                );
                assert!(
                    import_action.left() >= page.left() && import_action.right() <= page.right(),
                    "Routes footer import action must fit at narrow width ({locale:?}, width={width})"
                );

                // Pairing card shows Computer fingerprint + Incoming fingerprint fitting inside card,
                // with every 4-char hex group rendered cleanly without ellipsizing.
                let pairing_card = visual.debug_bounds("REMOTE_COMPUTER_PAIRING_CARD").unwrap();
                for sel in [
                    "REMOTE_COMPUTER_FINGERPRINT_LABEL",
                    "REMOTE_COMPUTER_FINGERPRINT",
                    "REMOTE_COMPUTER_FINGERPRINT_COPY",
                    "REMOTE_COMPUTER_INCOMING_FINGERPRINT_LABEL",
                    "REMOTE_COMPUTER_INCOMING_FINGERPRINT",
                    "REMOTE_COMPUTER_REVOKE_INCOMING",
                ] {
                    let b = visual
                        .debug_bounds(sel)
                        .unwrap_or_else(|| panic!("missing {sel} in {locale:?} at {width}"));
                    assert!(
                        b.left() >= pairing_card.left() && b.right() <= pairing_card.right(),
                        "{sel} overflows Pairing card in {locale:?} at {width}: {b:?} vs {pairing_card:?}"
                    );
                }
                for group_sel in [
                    "REMOTE_COMPUTER_FINGERPRINT_GROUP_0",
                    "REMOTE_COMPUTER_FINGERPRINT_GROUP_1",
                    "REMOTE_COMPUTER_FINGERPRINT_GROUP_2",
                    "REMOTE_COMPUTER_FINGERPRINT_GROUP_3",
                    "REMOTE_COMPUTER_FINGERPRINT_GROUP_4",
                    "REMOTE_COMPUTER_INCOMING_FINGERPRINT_GROUP_0",
                    "REMOTE_COMPUTER_INCOMING_FINGERPRINT_GROUP_1",
                    "REMOTE_COMPUTER_INCOMING_FINGERPRINT_GROUP_2",
                    "REMOTE_COMPUTER_INCOMING_FINGERPRINT_GROUP_3",
                    "REMOTE_COMPUTER_INCOMING_FINGERPRINT_GROUP_4",
                ] {
                    let g = visual
                        .debug_bounds(group_sel)
                        .unwrap_or_else(|| panic!("missing {group_sel} in {locale:?} at {width}"));
                    assert!(
                        g.size.width > px(10.)
                            && g.left() >= pairing_card.left()
                            && g.right() <= pairing_card.right(),
                        "{group_sel} must stay unclipped inside Pairing card ({locale:?}, width={width}): {g:?} vs {pairing_card:?}"
                    );
                }
            }

            // 1b. Even narrower than a single fingerprint line (~440px window): incoming key wraps
            //     cleanly between hex groups rather than ellipsizing.
            {
                cx.simulate_window_resize(window.into(), size(px(440.), px(960.)));
                cx.run_until_parked();
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let pairing_card = visual.debug_bounds("REMOTE_COMPUTER_PAIRING_CARD").unwrap();
                let g0 = visual
                    .debug_bounds("REMOTE_COMPUTER_INCOMING_FINGERPRINT_GROUP_0")
                    .unwrap();
                let g4 = visual
                    .debug_bounds("REMOTE_COMPUTER_INCOMING_FINGERPRINT_GROUP_4")
                    .unwrap();
                assert!(
                    g4.top() >= g0.bottom() - px(1.),
                    "incoming fingerprint must wrap between groups at ultra-narrow width ({locale:?}): g0={g0:?} g4={g4:?}"
                );
                assert!(
                    g4.right() <= pairing_card.right(),
                    "wrapped incoming fingerprint group must stay inside card ({locale:?}): {g4:?} vs {pairing_card:?}"
                );
                cx.simulate_window_resize(window.into(), size(px(1180.), px(960.)));
                cx.run_until_parked();
            }

            // 1c. GPUI mouse-down -> match refresh K1->K2 + rerender -> mouse-up at same spot
            //     must NOT inherit the press and must send ZERO revoke requests; a fresh click
            //     afterwards revokes K2.
            {
                let mut visual = VisualTestContext::from_window(window.into(), &cx);
                let revoke_center = visual
                    .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
                    .unwrap()
                    .center();
                visual.simulate_mouse_down(
                    revoke_center,
                    gpui::MouseButton::Left,
                    gpui::Modifiers::default(),
                );
                store.update(&mut cx, |store, cx| {
                    store
                        .remote_device_matches
                        .insert(comp_default.id.clone(), incoming_fp_k2.clone());
                    cx.notify();
                });
                cx.run_until_parked();
                visual.simulate_mouse_up(
                    revoke_center,
                    gpui::MouseButton::Left,
                    gpui::Modifiers::default(),
                );
                cx.run_until_parked();
                assert!(
                    requests.revoked_devices.lock().unwrap().is_empty(),
                    "mouse-up after match refresh K1->K2 must NOT revoke replacement key K2 ({locale:?})"
                );

                // Fresh click now explicitly targets K2.
                let fresh_center = visual
                    .debug_bounds("REMOTE_COMPUTER_REVOKE_INCOMING")
                    .unwrap()
                    .center();
                visual.simulate_click(fresh_center, gpui::Modifiers::default());
                cx.run_until_parked();
                assert_eq!(
                    requests.revoked_devices.lock().unwrap().as_slice(),
                    std::slice::from_ref(&incoming_fp_k2),
                    "fresh click on updated Both ways Revoke must send K2 ({locale:?})"
                );
            }

            // 2. Tailscale -> Add opens inline MagicDNS editor and submits Test & Save;
            //    footer Import addresses from link opens review dialog and Cancel leaves pairing untouched.
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            let add_ts = visual.debug_bounds("REMOTE_ROUTE_ADD_TAILSCALE").unwrap();
            visual.simulate_click(add_ts.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_INLINE_ROUTE_EDITOR").is_some());
            assert!(visual.debug_bounds("REMOTE_INLINE_ADDRESS_FIELD").is_some());
            assert!(visual.debug_bounds("REMOTE_INLINE_PORT_FIELD").is_some());
            assert!(visual.debug_bounds("REMOTE_INLINE_TEST_SAVE").is_some());
            window
                .update(&mut cx, |root, window, cx| {
                    let editor = root
                        .remote_client
                        .ui
                        .computer_page
                        .as_ref()
                        .unwrap()
                        .editor
                        .as_ref()
                        .unwrap();
                    editor
                        .address_field
                        .update(cx, |f, fcx| f.reset("macbook-pro.tail1a2b.ts.net", fcx));
                    root.remote_client.submit_inline_route_test(window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let saved = requests
                .save_endpoint_requests
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap();
            assert_eq!(
                (saved.0, saved.1, saved.2, saved.3),
                (
                    comp_default.id.clone(),
                    RouteKind::Tailscale,
                    "macbook-pro.tail1a2b.ts.net".into(),
                    41920
                )
            );

            let import_btn = visual.debug_bounds("REMOTE_COMPUTER_PASTE_LINK").unwrap();
            visual.simulate_click(import_btn.center(), Default::default());
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_DIALOG").is_some());
            visual.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(visual.debug_bounds("REMOTE_IMPORT_LINK_DIALOG").is_none());
            assert!(requests.import_routes_requests.lock().unwrap().is_empty());

            // 3. Custom-ordered computer preserves Relay -> LAN -> Tailscale and disabled Tailscale;
            //    Reset to default resets ONLY that computer's order while keeping Tailscale off.
            window
                .update(&mut cx, |root, window, cx| {
                    root.remote_client.open_computer_route_page(
                        &comp_custom,
                        &status,
                        None,
                        window,
                        cx,
                    );
                })
                .unwrap();
            cx.run_until_parked();
            let relay_chip = visual
                .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_RELAY")
                .unwrap();
            let lan_chip = visual
                .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_LAN")
                .unwrap();
            let ts_chip = visual
                .debug_bounds("REMOTE_COMPUTER_PRIORITY_CHIP_TAILSCALE")
                .unwrap();
            assert!(relay_chip.left() < lan_chip.left() && lan_chip.left() < ts_chip.left());
            let reset_btn = visual.debug_bounds("REMOTE_COMPUTER_ROUTES_RESET").unwrap();
            visual.simulate_click(reset_btn.center(), Default::default());
            cx.run_until_parked();
            let (reset_cid, reset_policy) = requests
                .route_policy_requests
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap();
            assert_eq!(reset_cid, comp_custom.id);
            assert!(reset_policy.use_default);
            assert!(reset_policy.order.is_empty());
            assert_eq!(reset_policy.disabled, vec![RouteKind::Tailscale]);
        });
    }
}
