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
            cx.simulate_window_resize(window.into(), size(px(1200.), px(900.)));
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
                    assert_eq!(
                        visual.debug_bounds("REMOTE_STATUS_CARD").is_some(),
                        signed_in
                    );
                    assert_eq!(
                        visual.debug_bounds("REMOTE_RELAY_SIGNED_OUT").is_some(),
                        !signed_in && !waiting
                    );
                    for selector in ["REMOTE_INVITE_DISCORD", "REMOTE_INVITE_WECHAT_README"] {
                        assert_eq!(
                            visual.debug_bounds(selector).is_some(),
                            !signed_in && !waiting
                        );
                    }
                    assert!(visual.debug_bounds("REMOTE_TAILSCALE_DISABLED").is_none());
                    assert_eq!(visual.debug_bounds("REMOTE_DEVICES").is_some(), signed_in);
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
                for selector in [
                    "REMOTE_SIGN_IN",
                    "REMOTE_INVITE_DISCORD",
                    "REMOTE_INVITE_WECHAT_README",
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
                cx.simulate_window_resize(window.into(), size(px(1200.), px(900.)));
            }
        });
    }
}
#[derive(Default)]
struct RemoteRequests {
    calls: std::sync::Mutex<Vec<&'static str>>,
    status: std::sync::Mutex<RemoteStatus>,
    trust: std::sync::Mutex<RemoteTrust>,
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
        let mut status = self.status.lock().unwrap();
        let mut calls = self.calls.lock().unwrap();
        Ok(match request {
            Request::remote_status {} => Response::remote_status(Ok(status.clone())),
            Request::remote_trust {} => {
                calls.push("trust");
                Response::remote_trust(Ok(self.trust.lock().unwrap().clone()))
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
                let link = runner_core::remote::PairingLink {
                    fingerprint: fingerprint.clone(),
                    secret: runner_core::remote::Secret(secret),
                    name: status.host_name.clone(),
                    lan: None,
                    tailscale: None,
                    port: runner_core::remote::DEFAULT_DIRECT_PORT,
                    relay_host_id: Some("42".into()),
                    origin: runner_core::remote::DEFAULT_ORIGIN.into(),
                }
                .encode()
                .unwrap();
                let routes = vec![runner_core::remote::RouteKind::Relay];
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
                assert!(visual.debug_bounds("REMOTE_THIS_COMPUTER_ROW").is_some());
                let copy = visual.debug_bounds("REMOTE_FINGERPRINT_COPY").unwrap();
                visual.simulate_click(copy.center(), Default::default());
                cx.run_until_parked();
                assert_eq!(
                    cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                    Some("630d cd29 66c4 3366 9112")
                );

                let pair_btn = visual.debug_bounds("REMOTE_PAIR_DEVICE").unwrap();
                visual.simulate_click(pair_btn.center(), Default::default());
                cx.run_until_parked();
                window
                    .read_with(&cx, |root, _| {
                        assert_eq!(
                            root.settings_page.remote.pair_device.is_some(),
                            can_pair,
                            "{locale:?}"
                        );
                    })
                    .unwrap();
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
                root.settings_page.pane = SettingsPane::Remote;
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
        let sign_in = visual.debug_bounds("REMOTE_SIGN_IN").unwrap();
        visual.simulate_click(sign_in.center(), Default::default());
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
            cx.simulate_window_resize(window.into(), size(px(1440.), px(1160.)));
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
                                })
                                .collect(),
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
                    assert!(table.top() > pairing.top());
                    assert!(table.bottom() < px(1160.));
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

    // Reopen, then verify a paired toast drops the secret and marks Paired.
    window
        .update(&mut cx, |root, window, cx| {
            root.remote_open_pair_device(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |root, _, cx| {
            root.show_remote_pairing_toast("MacBook Air paired", cx);
        })
        .unwrap();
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
                cx.simulate_window_resize(window.into(), size(px(1440.), px(1160.)));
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
