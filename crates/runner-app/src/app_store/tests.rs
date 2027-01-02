use super::*;

#[test]
fn delivery_changes_bypass_title_coalescing() {
    use runner_core::protocol::terminal::{DeliveryHold, DeliveryReason};
    let label = |title: &str, action: Option<&str>| TerminalLabel {
        mirror_id: 1,
        title: title.into(),
        cwd: None,
        control: Default::default(),
        delivery: action.map(|action| DeliveryHold {
            count: 1,
            reason: DeliveryReason::InferredDraft {
                action: action.into(),
            },
        }),
    };
    let clear = label("chat", None);
    let held = label("chat", Some("first"));
    assert!(!clear.same_structure(&held));
    assert!(held.same_structure(&label("renamed", Some("first"))));
    assert!(!held.same_structure(&label("renamed", Some("replacement"))));
    assert!(!held.same_structure(&label("renamed", None)));
}

#[test]
fn remote_status_shows_signed_in_surfaces_and_wakes_every_window() {
    use runner_core::remote::{RemoteState, RemoteStatus, StopReason};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = super::test_lifecycle_store(&mut cx, temp.path());
    cx.run_until_parked();
    store.update(&mut cx, |store, _| {
        for state in [
            RemoteState::Connecting { attempt: 0 },
            RemoteState::Connected {
                since: chrono::Utc::now(),
            },
            RemoteState::Reconnecting {
                attempt: 1,
                next_retry_at: chrono::Utc::now(),
            },
            RemoteState::Paused,
            RemoteState::Stopped {
                reason: StopReason::Removed,
            },
            RemoteState::Off,
        ] {
            let previous = store.remote_signed_in();
            let revision = store.revisions.shell_settings;
            let status = RemoteStatus {
                state,
                host_id: Some("old-host".into()),
                account: Some(Default::default()),
                ..Default::default()
            };
            let signed_in = crate::surfaces::settings::remote::account::signed_in(&status);
            store.apply_remote_update(super::RemoteUpdate::Status(Box::new(status)), false);
            assert_eq!(store.remote_signed_in(), signed_in);
            assert_eq!(
                store.revisions.shell_settings,
                revision + u64::from(previous != signed_in)
            );
        }
    });
}

#[test]
fn restored_pin_lock_is_silent_on_startup_and_reconnect_but_later_locks_notify() {
    use runner_core::remote::RemoteTrust;
    let mut cx = gpui::TestAppContext::single();
    let temp = tempfile::tempdir().unwrap();
    let store = super::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        let unlocked = RemoteTrust {
            fingerprint: Some("630d cd29 66c4 3366 9112".into()),
            pin_set: true,
            ..Default::default()
        };
        let locked = RemoteTrust {
            pin_locked: true,
            ..unlocked.clone()
        };
        let baseline = store.revisions.remote_notice;
        for cycle in 0..2 {
            // Startup/reconnect reads the fast default while restore is held,
            // then receives the restored state through the event stream.
            store.apply_remote_update(super::RemoteUpdate::Trust(RemoteTrust::default()), false);
            store.apply_remote_update(super::RemoteUpdate::Trust(locked.clone()), true);
            assert!(store.remote_trust.as_ref().unwrap().pin_locked);
            assert_eq!(store.revisions.remote_notice, baseline + cycle);
            store.apply_remote_update(super::RemoteUpdate::Trust(locked.clone()), true);
            assert_eq!(store.revisions.remote_notice, baseline + cycle);
            store.apply_remote_update(super::RemoteUpdate::Trust(unlocked.clone()), true);
            store.apply_remote_update(super::RemoteUpdate::Trust(locked.clone()), true);
            assert_eq!(store.revisions.remote_notice, baseline + cycle + 1);
            assert!(matches!(
                store.remote_warning,
                Some(super::RemoteWarning::PinLocked)
            ));
        }
        // A fully restored snapshot at reconnect is silent as well.
        store.apply_remote_update(super::RemoteUpdate::Trust(unlocked), false);
        assert_eq!(store.revisions.remote_notice, baseline + 2);
        store.apply_remote_update(super::RemoteUpdate::Trust(locked), true);
        assert_eq!(store.revisions.remote_notice, baseline + 3);
    });
}

#[test]
fn working_count_excludes_busy_shells_and_uses_effective_mission_runtime() {
    use gpui::TestAppContext;
    use runner_core::protocol::status::{Activity, Lifecycle};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        assert!(store.error.is_none(), "{:?}", store.error);
        assert_eq!(store.working_agent_count(), 2);
        store
            .session_statuses
            .get_mut("direct-agent")
            .unwrap()
            .observation
            .activity = Activity::Idle;
        assert_eq!(store.working_agent_count(), 1);
        store
            .session_statuses
            .get_mut("mission-agent")
            .unwrap()
            .lifecycle = Lifecycle::Stopped;
        assert_eq!(store.working_agent_count(), 0);
    });
}

fn event(name: &'static str) -> AppEvent {
    AppEvent {
        name: name.to_owned(),
        payload: serde_json::Value::Null,
    }
}

#[test]
fn question_events_refresh_mission_attention() {
    for kind in [
        "ask",
        "respond",
        "dismiss_question",
        "reopen_question",
        "withdraw_question",
    ] {
        let mut update = event("event/appended");
        update.payload = serde_json::json!({"event":{"type":kind}});
        assert!(matches!(
            StoreRefreshKind::for_event(&update),
            Some(StoreRefreshKind::Missions)
        ));
    }
}

#[test]
fn daemon_notice_survives_refresh_errors_and_clears_on_reconnect() {
    use gpui::{AppContext as _, TestAppContext};
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;
    let root = tempfile::tempdir().unwrap();
    let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&root.path().join("runner.db")).unwrap()),
        root.path().into(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    let events = core.events.clone();
    let mut cx = TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core,
            None,
            None,
            root.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    let before = store.read_with(&cx, |store, _| store.revisions.error);
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"restart_limit":true}),
    );
    cx.run_until_parked();
    store.update(&mut cx, |store, _| {
        store.record_error("connection closed".into())
    });
    store.read_with(&cx, |store, _| {
        assert!(store.error.is_none());
        assert_eq!(
            store.daemon_notice,
            Some(runner_app::lifecycle::DaemonNotice::Repeated)
        );
        assert!(store.revisions.error > before);
    });
    events.emit("daemon/reconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert!(store.error.is_none() && store.daemon_notice.is_none());
    });
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"restart_limit":true,"in_use":true}),
    );
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(store.daemon_disconnected);
        assert_eq!(
            store.daemon_notice,
            Some(runner_app::lifecycle::DaemonNotice::InUse)
        );
    });
    events.emit("daemon/reconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert!(store.error.is_none() && store.daemon_notice.is_none());
    });
    store.update(&mut cx, |store, _| {
        store.live_session_count = 6;
        store.stopped_session_count = 6;
    });
    events.emit("daemon/disconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(store.daemon_disconnected && store.error.is_none());
    });
    events.emit("daemon/reconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert_eq!(
            store
                .error
                .as_ref()
                .map(|error| error.resolve().to_string())
                .as_deref(),
            Some("Background service restarted · 6 sessions stopped")
        );
    });
}

#[test]
fn same_daemon_reconnect_suppresses_stopped_session_toast_and_transport_limit_clears() {
    use gpui::{AppContext as _, TestAppContext};
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;
    let root = tempfile::tempdir().unwrap();
    let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&root.path().join("runner.db")).unwrap()),
        root.path().into(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    let events = core.events.clone();
    let mut cx = TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core,
            None,
            None,
            root.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    store.update(&mut cx, |store, _| {
        store.live_session_count = 4;
        store.stopped_session_count = 4;
    });

    // Live-daemon reconnect (`same_daemon: true`) clears disconnect with zero toast.
    events.emit("daemon/disconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(store.daemon_disconnected);
        assert_eq!(
            store.daemon_notice,
            Some(runner_app::lifecycle::DaemonNotice::Stopped)
        );
    });
    events.emit(
        "daemon/reconnected",
        &serde_json::json!({"same_daemon": true}),
    );
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert!(store.daemon_notice.is_none());
        assert!(store.error.is_none());
    });

    // Real crash reconnect (`same_daemon: false`) still sets the stopped-session error toast.
    store.update(&mut cx, |store, _| {
        store.live_session_count = 4;
        store.stopped_session_count = 4;
    });
    events.emit("daemon/disconnected", &serde_json::Value::Null);
    cx.run_until_parked();
    events.emit(
        "daemon/reconnected",
        &serde_json::json!({"same_daemon": false}),
    );
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert_eq!(
            store
                .error
                .as_ref()
                .map(|error| error.resolve().to_string())
                .as_deref(),
            Some("Background service restarted · 4 sessions stopped")
        );
    });

    // Repeated same-daemon drops (`transport_limit: true`) map to TransportLost and clear cleanly.
    events.emit(
        "daemon/disconnected",
        &serde_json::json!({"transport_limit": true}),
    );
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(store.daemon_disconnected);
        assert_eq!(
            store.daemon_notice,
            Some(runner_app::lifecycle::DaemonNotice::TransportLost)
        );
        assert!(store.error.is_none());
    });
    events.emit(
        "daemon/reconnected",
        &serde_json::json!({"same_daemon": true}),
    );
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.daemon_disconnected);
        assert!(store.daemon_notice.is_none());
        assert!(store.error.is_none());
    });
}

#[test]
fn refresh_kinds_preserve_each_data_dependency() {
    for name in ["usage/updated", "claude_accounts/changed"] {
        let refresh = StoreRefreshKind::for_event(&event(name)).unwrap();
        assert_eq!(refresh, StoreRefreshKind::Usage);
        assert_eq!(refresh.merge(StoreRefreshKind::Activity), refresh);
        assert_eq!(StoreRefreshKind::Activity.merge(refresh), refresh);
    }
    assert_eq!(
        StoreRefreshKind::for_event(&event("window_focus_map")),
        Some(StoreRefreshKind::Windows)
    );
    assert_eq!(
        StoreRefreshKind::for_event(&event("session/status")),
        Some(StoreRefreshKind::Activity)
    );
    assert_eq!(
        StoreRefreshKind::for_event(&event("chat/layout-changed")),
        Some(StoreRefreshKind::Nodes)
    );
    assert_eq!(
        StoreRefreshKind::for_event(&event("mission/changed")),
        Some(StoreRefreshKind::All)
    );
    assert_eq!(
        StoreRefreshKind::for_event(&event("session/fork-started")),
        Some(StoreRefreshKind::All)
    );
    assert_eq!(
        StoreRefreshKind::for_event(&event("onboarding/changed")),
        Some(StoreRefreshKind::Onboarding)
    );
    assert_eq!(
        StoreRefreshKind::for_event(&event("telemetry/changed")),
        Some(StoreRefreshKind::Telemetry)
    );
    assert_eq!(StoreRefreshKind::for_event(&event("unrelated")), None);
}

#[gpui::test]
fn app_store_defers_telemetry_status_off_startup_and_preserves_event_batches(
    cx: &mut gpui::TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let store = crate::app_store::test_lifecycle_store(cx, temp.path());
    assert!(store.read_with(cx, |store, _| store.telemetry.is_none()));

    // Ordinary StoreRefreshKind::All (e.g., role/activity) must complete without scanning telemetry.
    let before_full = store.read_with(cx, |store, _| store.revisions.full_refresh);
    store.update(cx, |store, cx| store.refresh(StoreRefreshKind::All, cx));
    for _ in 0..200 {
        cx.run_until_parked();
        if store.read_with(cx, |store, _| {
            store.revisions.full_refresh > before_full && !store.refresh_in_flight
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(store.read_with(cx, |store, _| store.revisions.full_refresh > before_full));
    assert!(store.read_with(cx, |store, _| store.telemetry.is_none()));

    // Daemon event batch merging `telemetry/changed` with another refresh (`chat/layout-changed` -> All)
    // must still preserve the telemetry dirty bit and load the updated status.
    let core = store.read_with(cx, |store, _| store.test_core.clone());
    let initial = core.telemetry.status(&core).unwrap();
    let initial_id = initial.install_id.clone().expect("initial install id");
    store.update(cx, |store, cx| store.set_telemetry_status(initial, cx));

    let rotated = core.telemetry.reset_id(&core).unwrap();
    let rotated_id = rotated.install_id.expect("rotated install id");
    assert_ne!(rotated_id, initial_id);
    // Emit a non-telemetry event in the same burst so the foreground event loop merges
    // Telemetry + Nodes into All.
    core.events.emit("chat/layout-changed", &());
    for _ in 0..200 {
        cx.run_until_parked();
        if store.read_with(cx, |store, _| {
            store
                .telemetry
                .as_ref()
                .and_then(|s| s.install_id.as_deref())
                == Some(rotated_id.as_str())
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        store.read_with(cx, |store, _| store
            .telemetry
            .as_ref()
            .and_then(|s| s.install_id.clone())),
        Some(rotated_id)
    );
}

#[test]
fn coalesced_refreshes_cannot_drop_a_data_domain() {
    assert_eq!(
        StoreRefreshKind::Activity.merge(StoreRefreshKind::Missions),
        StoreRefreshKind::All
    );
    assert_eq!(
        StoreRefreshKind::Nodes.merge(StoreRefreshKind::Nodes),
        StoreRefreshKind::Nodes
    );
}

#[test]
fn entity_refresh_events_match_role_and_crew_dependencies() {
    assert_eq!(
        EntityRefreshKind::for_event(&event("role/activity")),
        EntityRefreshKind::Roles
    );
    for name in ["role/changed", "crew/changed", "slot/changed"] {
        assert_eq!(
            EntityRefreshKind::for_event(&event(name)),
            EntityRefreshKind::All
        );
    }
    assert_eq!(
        EntityRefreshKind::for_event(&event("session/status")),
        EntityRefreshKind::None
    );
}

#[test]
fn entity_refresh_merge_covers_every_pair() {
    use EntityRefreshKind::{All, None, Roles};

    for (left, right, expected) in [
        (None, None, None),
        (None, Roles, Roles),
        (None, All, All),
        (Roles, None, Roles),
        (Roles, Roles, Roles),
        (Roles, All, All),
        (All, None, All),
        (All, Roles, All),
        (All, All, All),
    ] {
        assert_eq!(left.merge(right), expected, "{left:?} + {right:?}");
    }
}

#[test]
fn attachment_guards_preserve_structure_ownership_and_recovery() {
    let before = StoreRevisions::default();
    let sidebar_only = StoreRevisions {
        activity: 1,
        worktrees: 1,
        terminal_wake: 1,
        settings: 1,
        ..before
    };
    assert!(!sidebar_only.reactions_since(before).notify_shell());
    assert!(!sidebar_only.attachment_inputs_changed(before));
    for changed in [
        StoreRevisions {
            terminal_structure: 1,
            ..sidebar_only
        },
        StoreRevisions {
            window_ownership: 1,
            ..sidebar_only
        },
        StoreRevisions {
            sessions: 1,
            ..sidebar_only
        },
        StoreRevisions {
            tab_rows: 1,
            ..sidebar_only
        },
        StoreRevisions {
            full_refresh: 1,
            ..sidebar_only
        },
        StoreRevisions {
            error: 1,
            ..sidebar_only
        },
        StoreRevisions {
            restart: 1,
            ..sidebar_only
        },
    ] {
        assert!(changed.attachment_inputs_changed(before));
    }
    let usage = StoreRevisions {
        usage: 1,
        ..sidebar_only
    };
    assert!(usage.reactions_since(before).notify_shell());
    assert!(!usage.attachment_inputs_changed(before));
}

#[test]
fn revision_reactions_match_root_side_effects() {
    let before = StoreRevisions::default();
    let mut after_settings = before;
    after_settings.settings = 1;
    assert_eq!(
        after_settings.reactions_since(before),
        StoreReactions {
            notify: true,
            ..Default::default()
        }
    );

    let mut after_terminal_settings = before;
    after_terminal_settings.settings = 1;
    after_terminal_settings.terminal_settings = 1;
    assert_eq!(
        after_terminal_settings.reactions_since(before),
        StoreReactions {
            apply_terminal_settings: true,
            notify: true,
            notify_without_settings: true,
            ..Default::default()
        }
    );

    let mut after_tabs = before;
    after_tabs.nodes = 1;
    after_tabs.tab_rows = 1;
    assert_eq!(
        after_tabs.reactions_since(before),
        StoreReactions {
            reload_tabs: true,
            notify: true,
            notify_without_settings: true,
            ..Default::default()
        }
    );

    let mut after_full_refresh = before;
    after_full_refresh.sessions = 1;
    after_full_refresh.full_refresh = 1;
    assert_eq!(
        after_full_refresh.reactions_since(before),
        StoreReactions {
            prune_window_state: true,
            notify: true,
            notify_without_settings: true,
            ..Default::default()
        }
    );

    let mut after_mission_settings = before;
    after_mission_settings.settings = 1;
    after_mission_settings.mission_settings = 1;
    let reactions = after_mission_settings.reactions_since(before);
    assert!(reactions.mission_settings);
    assert!(!reactions.notify_without_settings);
    assert!(!reactions.notify_shell());

    after_mission_settings.shell_settings = 1;
    assert!(after_mission_settings
        .reactions_since(before)
        .notify_shell());

    after_mission_settings.sessions = 1;
    assert!(after_mission_settings
        .reactions_since(before)
        .notify_shell());
}

#[test]
fn role_data_and_surface_reload_revisions_are_independent() {
    let before = StoreRevisions::default();
    let mut after_data = before;
    after_data.roles = 1;
    assert!(!after_data.reactions_since(before).reload_role_surfaces);

    let mut after_event = before;
    after_event.role_surfaces = 1;
    assert!(after_event.reactions_since(before).reload_role_surfaces);
}

#[test]
fn terminal_settings_snapshot_tracks_the_resolved_mode_and_both_picks() {
    use crate::theme::ThemeVariant;
    let settings = AppSettings::default();
    assert_ne!(
        TerminalSettingsSnapshot::for_variant(&settings, ThemeVariant::Carbon),
        TerminalSettingsSnapshot::for_variant(&settings, ThemeVariant::RunnerLight)
    );
    assert_eq!(
        TerminalSettingsSnapshot::for_variant(&settings, ThemeVariant::RunnerLight),
        TerminalSettingsSnapshot::for_variant(&settings, ThemeVariant::CatppuccinLatte)
    );
    assert_eq!(
        TerminalSettingsSnapshot::for_variant(&settings, ThemeVariant::Carbon),
        TerminalSettingsSnapshot::for_variant(&settings, ThemeVariant::CatppuccinMocha)
    );

    let mut light_pick = settings.clone();
    light_pick.light_app_theme = LightTheme::GruvboxLight;
    let mut dark_pick = settings.clone();
    dark_pick.dark_app_theme = DarkTheme::CatppuccinMocha;
    for variant in [ThemeVariant::Carbon, ThemeVariant::RunnerLight] {
        assert_ne!(
            TerminalSettingsSnapshot::for_variant(&settings, variant),
            TerminalSettingsSnapshot::for_variant(&light_pick, variant),
            "{variant:?}"
        );
        assert_ne!(
            TerminalSettingsSnapshot::for_variant(&settings, variant),
            TerminalSettingsSnapshot::for_variant(&dark_pick, variant),
            "{variant:?}"
        );
    }
}

#[test]
fn font_family_names_invalidate_terminal_and_shell_settings() {
    let mut settings = AppSettings {
        terminal_font_family: TerminalFontFamily::new("SF Mono"),
        ..AppSettings::default()
    };
    let terminal = TerminalSettingsSnapshot::from(&settings);
    let shell = ShellSettingsSnapshot::from(&settings);
    settings.terminal_font_family = TerminalFontFamily::new("Fira Code");
    assert_ne!(terminal, TerminalSettingsSnapshot::from(&settings));
    assert_ne!(shell, ShellSettingsSnapshot::from(&settings));

    let terminal = TerminalSettingsSnapshot::from(&settings);
    let shell = ShellSettingsSnapshot::from(&settings);
    settings.terminal_fallback_font_families = vec!["Songti SC".to_owned()];
    assert_ne!(terminal, TerminalSettingsSnapshot::from(&settings));
    assert_ne!(shell, ShellSettingsSnapshot::from(&settings));

    let terminal = TerminalSettingsSnapshot::from(&settings);
    let shell = ShellSettingsSnapshot::from(&settings);
    settings.terminal_fallback_font_families = vec!["Songti SC".to_owned(), "Kaiti SC".to_owned()];
    assert_ne!(terminal, TerminalSettingsSnapshot::from(&settings));
    assert_ne!(shell, ShellSettingsSnapshot::from(&settings));

    // Reordering the same entries must invalidate both terminal and shell snapshots.
    let terminal = TerminalSettingsSnapshot::from(&settings);
    let shell = ShellSettingsSnapshot::from(&settings);
    settings.terminal_fallback_font_families = vec!["Kaiti SC".to_owned(), "Songti SC".to_owned()];
    assert_ne!(terminal, TerminalSettingsSnapshot::from(&settings));
    assert_ne!(shell, ShellSettingsSnapshot::from(&settings));

    let terminal = TerminalSettingsSnapshot::from(&settings);
    let shell = ShellSettingsSnapshot::from(&settings);
    settings.terminal_fallback_font_families.clear();
    assert_ne!(terminal, TerminalSettingsSnapshot::from(&settings));
    assert_ne!(shell, ShellSettingsSnapshot::from(&settings));
}

#[test]
fn terminal_settings_snapshot_ignores_unrelated_preferences() {
    let before = AppSettings {
        dark_app_theme: DarkTheme::CatppuccinMocha,
        ..AppSettings::default()
    };
    let mut after = before.clone();
    after.sidebar_width += 1.;
    assert_eq!(
        TerminalSettingsSnapshot::from(&before),
        TerminalSettingsSnapshot::from(&after)
    );

    after.terminal_font_size += 1;
    assert_ne!(
        TerminalSettingsSnapshot::from(&before),
        TerminalSettingsSnapshot::from(&after)
    );
}

#[test]
fn mission_settings_snapshot_tracks_only_workspace_preferences() {
    let before = AppSettings::default();
    let mut after = before.clone();
    after.sidebar_width += 1.;
    assert_eq!(
        MissionSettingsSnapshot::from(&before),
        MissionSettingsSnapshot::from(&after)
    );

    after.mission_rail_width += 1.;
    assert_ne!(
        MissionSettingsSnapshot::from(&before),
        MissionSettingsSnapshot::from(&after)
    );
}

#[test]
fn shell_settings_snapshot_ignores_mission_preferences() {
    let before = AppSettings {
        dark_app_theme: DarkTheme::CatppuccinMocha,
        ..AppSettings::default()
    };
    let mut after = before.clone();
    after.mission_rail_width += 1.;
    after
        .last_mission_terminal_ids
        .insert("mission".into(), "session".into());
    assert_eq!(
        ShellSettingsSnapshot::from(&before),
        ShellSettingsSnapshot::from(&after)
    );

    after
        .sidebar
        .select(crate::app_settings::SidebarSelection::View(
            crate::app_settings::PresetKind::Active,
        ));
    assert_ne!(
        ShellSettingsSnapshot::from(&before),
        ShellSettingsSnapshot::from(&after)
    );
    after
        .sidebar
        .select(crate::app_settings::SidebarSelection::View(
            crate::app_settings::PresetKind::Projects,
        ));
    after.sidebar_width += 1.;
    assert_ne!(
        ShellSettingsSnapshot::from(&before),
        ShellSettingsSnapshot::from(&after)
    );
}

struct GuardedTransport {
    inner: runner_daemon::daemon::InProcessTransport,
    forbid_foreground: Arc<std::sync::atomic::AtomicBool>,
    calls: Arc<std::sync::Mutex<Vec<String>>>,
}

impl runner_core::protocol::Transport for GuardedTransport {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> std::result::Result<runner_core::protocol::Response, runner_core::protocol::ClientError>
    {
        let debug_name = format!("{request:?}");
        let name = debug_name
            .split([' ', '{', '('])
            .next()
            .unwrap_or("unknown")
            .to_owned();
        assert!(
            !self
                .forbid_foreground
                .load(std::sync::atomic::Ordering::Acquire),
            "Transport::call({name}) invoked synchronously on GPUI foreground turn"
        );
        self.calls.lock().unwrap().push(name);
        self.inner.call(request)
    }

    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.inner.subscribe()
    }

    fn attach(
        &self,
        session_id: &str,
    ) -> std::result::Result<
        runner_core::protocol::terminal::TerminalAttachment,
        runner_core::protocol::ClientError,
    > {
        self.inner.attach(session_id)
    }
}

#[test]
fn steady_state_store_refresh_offloads_client_calls_and_coalesces_latest_state_1377() {
    use gpui::TestAppContext;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.run_until_parked();

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    store.update(&mut cx, |store, _| {
        store.client = DaemonClient::new(Arc::new(GuardedTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            forbid_foreground: Arc::clone(&forbid_foreground),
            calls: Arc::clone(&calls),
        }));
    });

    let tab_id = {
        let conn = core.db.get().unwrap();
        conn.execute_batch(
                "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
                 VALUES ('role-1377', 'agent', 'Agent', 'codex', 'codex', '2026-11-18T00:00:00Z', '2026-11-18T00:00:00Z');
                 INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('crew-1377', 'Crew', '2026-11-18T00:00:00Z', '2026-11-18T00:00:00Z');
                 INSERT INTO missions (id, crew_id, title, status, started_at)
                 VALUES ('mission-1377', 'crew-1377', 'Async Mission', 'running', '2026-11-18T00:00:00Z');
                 INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at)
                 VALUES ('slot-1377', 'crew-1377', 'role-1377', 'agent', 0, 1, '2026-11-18T00:00:00Z');
                 INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
                 VALUES ('mission-slot-1377', 'role-1377', 'mission-1377', 'slot-1377', 'running', 'codex', 'codex');
                 INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('direct-1377', 'stopped', 'codex', 'codex');",
            )
            .unwrap();
        let layout = crate::pane_layout::PaneLayout::single(Some("direct-1377"), &[]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Tab 1377",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap()
        .id
    };

    forbid_foreground.store(true, Ordering::Release);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Windows, cx);
        assert!(store.refresh_in_flight);
        assert!(store.pending_refresh.is_none());
        // Concurrent refreshes while Windows is in flight coalesce into a single follow-up All.
        store.refresh(StoreRefreshKind::Activity, cx);
        store.refresh(StoreRefreshKind::Nodes, cx);
        store.refresh(StoreRefreshKind::Missions, cx);
        assert_eq!(
            store.pending_refresh,
            Some((StoreRefreshKind::All, EntityRefreshKind::None))
        );
    });
    forbid_foreground.store(false, Ordering::Release);
    assert!(
        calls.lock().unwrap().is_empty(),
        "steady-state AppStore::refresh must make zero foreground RPCs"
    );

    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.refresh_in_flight);
        assert!(store.pending_refresh.is_none());
        assert!(store
            .missions
            .iter()
            .any(|m| m.mission.id == "mission-1377"));
        assert!(store.mission_agent_ids.contains("mission-slot-1377"));
        assert!(store.nodes.iter().any(|n| n.id == tab_id));
        assert!(store.sessions.iter().any(|s| s.session_id == "direct-1377"));
    });

    // A foreground replace_node after an in-flight Nodes refresh starts must not be clobbered.
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Nodes, cx);
        let mut renamed = store.nodes.iter().find(|n| n.id == tab_id).unwrap().clone();
        renamed.name = Some("Newer Foreground Name".into());
        store.replace_node(renamed, cx);
    });
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        let node = store.nodes.iter().find(|n| n.id == tab_id).unwrap();
        assert_eq!(node.name.as_deref(), Some("Newer Foreground Name"));
    });
}

#[test]
fn window_activation_subjects_and_viewed_marks_run_off_foreground_and_release_pool_1377() {
    use gpui::{TestAppContext, VisualTestContext};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    let (app_weak, db_weak) = {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let app_weak = Rc::downgrade(&cx.app);
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        let db_weak = Arc::downgrade(&core.db);

        let (tab_a, tab_b) = {
            let conn = core.db.get().unwrap();
            conn.execute_batch(
                "INSERT INTO crews (id, name, created_at, updated_at)
                     VALUES ('crew-w', 'Crew', '2026-11-18T00:00:00Z', '2026-11-18T00:00:00Z');
                     INSERT INTO missions (id, crew_id, title, status, started_at)
                     VALUES ('mission-w', 'crew-w', 'Mission W', 'running', '2026-11-18T00:00:00Z');
                     INSERT INTO sessions (id, status, agent_runtime, agent_command)
                     VALUES ('chat-a', 'stopped', 'codex', 'codex'),
                            ('chat-b', 'stopped', 'codex', 'codex');
                     INSERT INTO sessions (id, mission_id, status, agent_runtime, agent_command)
                     VALUES ('slot-1', 'mission-w', 'stopped', 'codex', 'codex'),
                            ('slot-2', 'mission-w', 'stopped', 'codex', 'codex');",
            )
            .unwrap();
            let layout_a = crate::pane_layout::PaneLayout::single(Some("chat-a"), &[]);
            let layout_b = crate::pane_layout::PaneLayout::single(Some("chat-b"), &[]);
            let row_a = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "A",
                0,
                &layout_a.serialize().unwrap(),
            )
            .unwrap();
            let row_b = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "B",
                1,
                &layout_b.serialize().unwrap(),
            )
            .unwrap();
            runner_daemon::repo::session_attention::record_completion(&conn, "chat-a", false, 100)
                .unwrap();
            runner_daemon::repo::session_attention::record_completion(&conn, "chat-b", false, 200)
                .unwrap();
            runner_daemon::repo::session_attention::record_completion(&conn, "slot-1", false, 300)
                .unwrap();
            runner_daemon::repo::session_attention::record_completion(&conn, "slot-2", false, 400)
                .unwrap();
            runner_daemon::repo::node::record_completion(
                &conn,
                &row_a.id,
                false,
                chrono::Utc::now(),
            )
            .unwrap();
            runner_daemon::repo::node::record_completion(
                &conn,
                &row_b.id,
                false,
                chrono::Utc::now(),
            )
            .unwrap();
            (row_a.id, row_b.id)
        };

        store.update(&mut cx, |store, cx| {
            store.refresh(StoreRefreshKind::All, cx);
        });
        cx.run_until_parked();

        cx.update(|cx| {
            cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
            crate::notifications::install(cx);
            cx.set_global(crate::GlobalAppStore(store.clone()));
            cx.set_global(crate::WindowLayoutCheckpoint::default());
            #[cfg(target_os = "macos")]
            let updater = cx.new(|cx| crate::Updater::new(false, cx));
            #[cfg(any(windows, target_os = "linux"))]
            let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
            cx.set_global(crate::GlobalUpdater(updater));
        });

        core.windows.register("win-1377");
        let host = cx.add_window(|window, cx| {
            let mut root = crate::surfaces::root::NativeRoot::new(
                "win-1377".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate(&tab_a));
            root.route = crate::AppRoute::Chat;
            root
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();

        let forbid_foreground = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::new()));
        store.update(&mut visual, |store, _| {
            store.client = DaemonClient::new(Arc::new(GuardedTransport {
                inner: runner_daemon::daemon::InProcessTransport(core.clone()),
                forbid_foreground: Arc::clone(&forbid_foreground),
                calls: Arc::clone(&calls),
            }));
        });

        // Rapid focus + tab-switch burst executes zero RPCs on the foreground UI turn,
        // coalescing onto the final active tab (`tab_b` / `chat-b`).
        forbid_foreground.store(true, Ordering::Release);
        host.update(&mut visual, |root, window, cx| {
            root.report_current_subjects(cx);
            root.sync_window_activation(window, cx);
            assert!(root.tabs.activate(&tab_b));
            root.report_current_subjects(cx);
            root.mark_active_tab_viewed(window, cx);
        })
        .unwrap();
        forbid_foreground.store(false, Ordering::Release);
        assert!(
            calls.lock().unwrap().is_empty(),
            "window activation and tab-viewed updates must make zero foreground RPCs"
        );

        visual.run_until_parked();
        assert!(!runner_daemon::repo::session_attention::any_unread(
            &core.db.get().unwrap(),
            &["chat-b".into()],
        )
        .unwrap());
        store.read_with(&visual, |store, _| {
            let node_b = store.nodes.iter().find(|n| n.id == tab_b).unwrap();
            assert!(node_b.last_viewed_at.is_some());
        });

        // Mission workspace mark_active_session_viewed also offloads and coalesces slot switches.
        let mission_row = runner_daemon::ops::mission::mission_get(&core, "mission-w").unwrap();
        calls.lock().unwrap().clear();
        forbid_foreground.store(true, Ordering::Release);
        host.update(&mut visual, |root, window, cx| {
            root.route = crate::AppRoute::Mission("mission-w".into());
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace.set_test_active_mission_session(mission_row.clone(), "slot-1");
                workspace.mark_active_session_viewed(window, cx);
                workspace.set_test_active_mission_session(mission_row, "slot-2");
                workspace.mark_active_session_viewed(window, cx);
            });
        })
        .unwrap();
        forbid_foreground.store(false, Ordering::Release);
        assert!(
            calls.lock().unwrap().is_empty(),
            "mark_active_session_viewed must make zero foreground RPCs"
        );

        visual.run_until_parked();
        assert!(!runner_daemon::repo::session_attention::any_unread(
            &core.db.get().unwrap(),
            &["slot-2".into()],
        )
        .unwrap());

        // Queue fresh async store + window tasks and tear down immediately without parking:
        // entity-owned Task handles must cancel cleanly with zero leaked AppCore/DbPool refs.
        host.update(&mut visual, |root, window, cx| {
            root.app_store.update(cx, |store, store_cx| {
                store.refresh(StoreRefreshKind::All, store_cx)
            });
            root.sync_window_activation(window, cx);
        })
        .unwrap();
        drop(core);
        (app_weak, db_weak)
    };
    assert_eq!(app_weak.strong_count(), 0);
    assert_eq!(db_weak.strong_count(), 0);
}

type RequestHook = (
    Box<dyn Fn(&runner_core::protocol::Request) -> bool>,
    Box<dyn FnOnce()>,
);

std::thread_local! {
    static BEFORE_CALL_HOOKS: std::cell::RefCell<Vec<RequestHook>> = const { std::cell::RefCell::new(Vec::new()) };
    static AFTER_CALL_HOOKS: std::cell::RefCell<Vec<RequestHook>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn push_before_call_hook(
    pred: impl Fn(&runner_core::protocol::Request) -> bool + 'static,
    hook: impl FnOnce() + 'static,
) {
    BEFORE_CALL_HOOKS.with(|hooks| {
        hooks.borrow_mut().push((Box::new(pred), Box::new(hook)));
    });
}

fn push_after_call_hook(
    pred: impl Fn(&runner_core::protocol::Request) -> bool + 'static,
    hook: impl FnOnce() + 'static,
) {
    AFTER_CALL_HOOKS.with(|hooks| {
        hooks.borrow_mut().push((Box::new(pred), Box::new(hook)));
    });
}

fn run_matching_hook(
    slot: &'static std::thread::LocalKey<std::cell::RefCell<Vec<RequestHook>>>,
    request: &runner_core::protocol::Request,
) {
    let matched = slot.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        hooks
            .iter()
            .position(|(pred, _)| pred(request))
            .map(|idx| hooks.remove(idx).1)
    });
    if let Some(hook) = matched {
        hook();
    }
}

struct HookGuard;
impl Drop for HookGuard {
    fn drop(&mut self) {
        BEFORE_CALL_HOOKS.with(|hooks| hooks.borrow_mut().clear());
        AFTER_CALL_HOOKS.with(|hooks| hooks.borrow_mut().clear());
    }
}

struct HookedTransport {
    inner: runner_daemon::daemon::InProcessTransport,
    forbid_foreground: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<runner_core::protocol::Request>>>,
}

impl runner_core::protocol::Transport for HookedTransport {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> std::result::Result<runner_core::protocol::Response, runner_core::protocol::ClientError>
    {
        assert!(
            !self.forbid_foreground.load(Ordering::Acquire),
            "Transport::call({request:?}) invoked synchronously on GPUI foreground turn"
        );
        let serialized = serde_json::to_value(&request).unwrap();
        let for_log: runner_core::protocol::Request =
            serde_json::from_value(serialized.clone()).unwrap();
        let for_after: runner_core::protocol::Request = serde_json::from_value(serialized).unwrap();
        self.calls.lock().unwrap().push(for_log);
        run_matching_hook(&BEFORE_CALL_HOOKS, &request);
        let response = self.inner.call(request);
        run_matching_hook(&AFTER_CALL_HOOKS, &for_after);
        response
    }

    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.inner.subscribe()
    }

    fn attach(
        &self,
        session_id: &str,
    ) -> std::result::Result<
        runner_core::protocol::terminal::TerminalAttachment,
        runner_core::protocol::ClientError,
    > {
        self.inner.attach(session_id)
    }
}

#[test]
fn window_queue_route_change_invalidates_pending_and_inflight_viewed_tab_1377() {
    use gpui::{TestAppContext, VisualTestContext};
    use runner_core::protocol::{window::Subject, Request};

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let (tab_a, tab_b) = {
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('crew-r', 'Crew', '2026-11-18T00:00:00Z', '2026-11-18T00:00:00Z');
                 INSERT INTO missions (id, crew_id, title, status, started_at)
                 VALUES ('mission-r', 'crew-r', 'Mission R', 'running', '2026-11-18T00:00:00Z');
                 INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-ra', 'stopped', 'codex', 'codex'),
                        ('chat-rb', 'stopped', 'codex', 'codex');",
        )
        .unwrap();
        let layout_a = crate::pane_layout::PaneLayout::single(Some("chat-ra"), &[]);
        let layout_b = crate::pane_layout::PaneLayout::single(Some("chat-rb"), &[]);
        let a = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "RA",
            0,
            &layout_a.serialize().unwrap(),
        )
        .unwrap()
        .id;
        let b = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "RB",
            1,
            &layout_b.serialize().unwrap(),
        )
        .unwrap()
        .id;
        (a, b)
    };

    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx)
    });
    cx.run_until_parked();
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    core.windows.register("win-route");
    let host = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-route".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_a));
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    store.update(&mut visual, |store, _| {
        store.client = DaemonClient::new(Arc::new(HookedTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            forbid_foreground: Arc::clone(&forbid_foreground),
            calls: Arc::clone(&calls),
        }));
    });

    // 1. While batch 0 is blocked in report_subjects, enqueue viewed mark for tab_b and then
    // switch route to Mission: pending viewed_tab must be cleared so node_mark_viewed never
    // clobbers the mission route's subjects.
    {
        let mut hook_visual = visual.clone();
        let tab_b_clone = tab_b.clone();
        push_before_call_hook(
            |req| matches!(req, Request::report_subjects { label, .. } if label == "win-route"),
            move || {
                host.update(&mut hook_visual, |root, window, cx| {
                    assert!(root.tabs.activate(&tab_b_clone));
                    root.mark_active_tab_viewed(window, cx);
                    root.set_route(crate::AppRoute::Mission("mission-r".into()), cx);
                })
                .unwrap();
            },
        );
    }
    host.update(&mut visual, |root, _, cx| root.report_current_subjects(cx))
        .unwrap();
    visual.run_until_parked();

    let snap = core
        .windows
        .snapshot()
        .into_iter()
        .find(|entry| entry.label == "win-route")
        .unwrap();
    assert_eq!(snap.subjects, vec![Subject::Mission("mission-r".into())]);
    assert!(core.windows.focused_direct_sessions("win-route").is_empty());
    assert!(
        !calls
            .lock()
            .unwrap()
            .iter()
            .any(|req| matches!(req, Request::node_mark_viewed { id, .. } if id == &tab_b)),
        "stale pending viewed_tab must be cleared when route leaves Chat"
    );

    // 2. When node_mark_viewed itself is already executing in flight and the window switches
    // to Settings, a follow-up report_subjects restores empty subjects and viewed_session_id=None.
    let mut hook_visual = visual.clone();
    host.update(&mut visual, |root, window, cx| {
            root.set_route(crate::AppRoute::Chat, cx);
            assert!(root.tabs.activate(&tab_b));
            push_before_call_hook(
                move |req| matches!(req, Request::node_mark_viewed { window_label, .. } if window_label == "win-route"),
                move || {
                    host.update(&mut hook_visual, |root, _, cx| {
                        root.set_route(crate::AppRoute::Settings, cx);
                    })
                    .unwrap();
                },
            );
            root.mark_active_tab_viewed(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    let snap = core
        .windows
        .snapshot()
        .into_iter()
        .find(|entry| entry.label == "win-route")
        .unwrap();
    assert!(snap.subjects.is_empty());
    assert!(core.windows.focused_direct_sessions("win-route").is_empty());
}

#[test]
fn two_window_activation_preserves_causal_focus_order_and_snapshot_monotonicity_1377() {
    use gpui::TestAppContext;
    use runner_core::protocol::Request;

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let tab_shared = {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-shared', 'stopped', 'codex', 'codex')",
            [],
        )
        .unwrap();
        let layout = crate::pane_layout::PaneLayout::single(Some("chat-shared"), &[]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Shared",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap()
        .id
    };

    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx)
    });
    cx.run_until_parked();
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    core.windows.register("win-a");
    core.windows.register("win-b");
    let win_a = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-a".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_shared));
        root.route = crate::AppRoute::Chat;
        root
    });
    let win_b = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-b".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_shared));
        root.route = crate::AppRoute::Chat;
        root
    });
    cx.run_until_parked();

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    store.update(&mut cx, |store, _| {
        store.client = DaemonClient::new(Arc::new(HookedTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            forbid_foreground: Arc::clone(&forbid_foreground),
            calls: Arc::clone(&calls),
        }));
    });

    // Activate win-a first; while win-a's batch is in-flight at report_subjects (before
    // mark_focused / node_mark_viewed), start an independent StoreRefreshKind::Windows fetch
    // AND activate win-b on the foreground thread.
    {
        let mut hook_cx = cx.clone();
        let store_for_hook = store.clone();
        push_before_call_hook(
            |req| matches!(req, Request::report_subjects { label, .. } if label == "win-a"),
            move || {
                store_for_hook.update(&mut hook_cx, |store, store_cx| {
                    store.refresh(StoreRefreshKind::Windows, store_cx);
                });
                win_b
                    .update(&mut hook_cx, |root, window, cx| {
                        window.activate_window();
                        root.sync_window_activation(window, cx);
                    })
                    .unwrap();
            },
        );
    }
    win_a
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.sync_window_activation(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    let shared_subject = runner_core::protocol::window::Subject::DirectChat("chat-shared".into());
    // OS activation preserves causal focus order without stealing explicit ownership.
    let assert_focus_order = |entries: &[runner_core::protocol::window::WindowEntry],
                              label: &str| {
        let a = entries.iter().find(|entry| entry.label == "win-a").unwrap();
        let b = entries.iter().find(|entry| entry.label == "win-b").unwrap();
        assert!(!a.focused, "{label}: win-a should be blurred");
        assert!(
            b.focused,
            "{label}: win-b activated second and must be focused"
        );
        assert!(
            b.focused_at >= a.focused_at,
            "{label}: win-b focused_at must not precede win-a"
        );
        assert_eq!(
            runner_core::protocol::window::is_secondary_for(entries, "win-b", &shared_subject)
                .primary_label
                .as_deref(),
            Some("win-a"),
            "{label}: OS focus must not steal ownership from win-a"
        );
    };
    assert_focus_order(&core.windows.snapshot(), "runnerd");
    store.read_with(&cx, |store, _| {
        assert_focus_order(&store.window_entries, "store");
    });
    win_a
        .read_with(&cx, |root, _| {
            assert!(
                !root.chat_secondaries.contains_key("chat-shared"),
                "win-a keeps primary ownership after win-b OS focus"
            );
        })
        .unwrap();
    win_b
        .read_with(&cx, |root, _| {
            assert_eq!(
                root.chat_secondaries.get("chat-shared").map(String::as_str),
                Some("win-a"),
                "win-b stays secondary until it explicitly takes control"
            );
        })
        .unwrap();

    // Explicit ownership transfer from win-b racing with a stale StoreRefreshKind::Windows
    // must transfer primary ownership to win-b monotonically.
    {
        let mut hook_cx = cx.clone();
        let store_for_hook = store.clone();
        push_before_call_hook(
            |req| matches!(req, Request::window_take_control { label, .. } if label == "win-b"),
            move || {
                store_for_hook.update(&mut hook_cx, |store, store_cx| {
                    store.refresh(StoreRefreshKind::Windows, store_cx);
                });
            },
        );
    }
    win_b
        .update(&mut cx, |root, _, cx| {
            root.take_local_window_control(vec![shared_subject.clone()], cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        runner_core::protocol::window::is_secondary_for(
            &core.windows.snapshot(),
            "win-a",
            &shared_subject,
        )
        .primary_label
        .as_deref(),
        Some("win-b"),
        "win-b explicit take_control must hold primary ownership in runnerd"
    );
    store.read_with(&cx, |store, _| {
        assert_eq!(
            runner_core::protocol::window::is_secondary_for(
                &store.window_entries,
                "win-a",
                &shared_subject,
            )
            .primary_label
            .as_deref(),
            Some("win-b"),
            "stale StoreRefreshKind::Windows snapshot must not overwrite newer WindowCoordinator snapshot"
        );
    });
    win_b
        .read_with(&cx, |root, _| {
            assert!(
                !root.chat_secondaries.contains_key("chat-shared"),
                "win-b must be primary after taking control"
            );
        })
        .unwrap();
    win_a
        .read_with(&cx, |root, _| {
            assert_eq!(
                root.chat_secondaries.get("chat-shared").map(String::as_str),
                Some("win-b"),
                "older win-a must yield to win-b as secondary after explicit handoff"
            );
        })
        .unwrap();
}

#[test]
fn pending_window_take_control_resists_older_snapshot_and_blocks_stale_writer_1563() {
    use gpui::TestAppContext;
    use runner_core::protocol::Request;

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let tab_shared = {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-held-claim', 'running', 'codex', 'codex')",
            [],
        )
        .unwrap();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("chat-held-claim", (80, 24), &core.db, &events)
            .unwrap();
        let layout = crate::pane_layout::PaneLayout::single(Some("chat-held-claim"), &[]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Held Claim Test",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap()
        .id
    };
    store.update(&mut cx, |store, cx| {
        store.nodes = runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap();
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let make_win = |cx: &mut TestAppContext, label: &str| {
        let store = store.clone();
        let logs = temp.path().join("logs");
        let tab_shared = tab_shared.clone();
        let label = label.to_owned();
        cx.add_window(move |window, cx| {
            let mut root = crate::NativeRoot::new(label, logs, None, None, store, window, cx);
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate(&tab_shared));
            root.route = crate::AppRoute::Chat;
            root
        })
    };
    let win_a = make_win(&mut cx, "win-a");
    let win_b = make_win(&mut cx, "win-b");
    cx.run_until_parked();

    let shared_subject =
        runner_core::protocol::window::Subject::DirectChat("chat-held-claim".into());
    core.windows.register("win-a");
    core.windows
        .set_subjects("win-a", vec![shared_subject.clone()]);
    core.windows.register("win-b");
    core.windows
        .set_subjects("win-b", vec![shared_subject.clone()]);
    let initial = core.windows.snapshot();
    store.update(&mut cx, |store, cx| {
        store.set_window_entries(initial, cx);
    });
    win_a
        .update(&mut cx, |root, window, cx| {
            root.sync_subject_ownership(window, cx);
        })
        .unwrap();
    win_b
        .update(&mut cx, |root, window, cx| {
            root.sync_subject_ownership(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    // Hold Batch #1 (an older pre-claim report_subjects batch) AND Batch #2 (the window_take_control
    // batch) with staged gates so Batch #1 finishes while Batch #2 is still held!
    let (gate_pre, release_pre) = crate::test_support::StagedReplyGate::pair();
    let (gate_claim, release_claim) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut cx, |store, _| {
        store.window_coordinator.batch_gates.push_back(gate_pre);
        store.window_coordinator.batch_gates.push_back(gate_claim);
    });

    // Trigger pre-claim Batch #1 (win-a reporting subjects).
    win_a
        .update(&mut cx, |root, _, cx| {
            root.report_current_subjects(cx);
        })
        .unwrap();
    // While Batch #1 is in-flight, win-b explicitly takes control (optimistic flip + Batch #2 queued).
    win_b
        .update(&mut cx, |root, _, cx| {
            root.take_local_window_control(vec![shared_subject.clone()], cx);
        })
        .unwrap();

    // Release ONLY pre-claim Batch #1 while Batch #2 (window_take_control) stays held,
    // AND also run an independent StoreRefreshKind::Windows refresh!
    release_pre.release();
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Windows, cx);
    });
    cx.run_until_parked();

    // Pre-claim Batch #1 and StoreRefreshKind::Windows must NOT roll back ownership to win-a!
    store.read_with(&cx, |store, _| {
        assert_eq!(
            runner_core::protocol::window::is_secondary_for(
                &store.window_entries,
                "win-a",
                &shared_subject,
            )
            .primary_label
            .as_deref(),
            Some("win-b"),
            "older pre-claim snapshot must not roll back pending window_take_control"
        );
    });
    win_a
        .read_with(&cx, |root, cx| {
            assert!(
                root.chat_secondary_state("chat-held-claim", cx).secondary,
                "former owner win-a must stay secondary while claim RPC is in flight"
            );
            assert!(
                !root.session_is_interactive("chat-held-claim", cx),
                "former owner win-a must not send stale input/resize while claim RPC is in flight"
            );
        })
        .unwrap();
    win_b
        .read_with(&cx, |root, cx| {
            assert!(
                !root.chat_secondary_state("chat-held-claim", cx).secondary,
                "claiming win-b must stay primary while claim RPC is in flight"
            );
        })
        .unwrap();

    // Now release the claim batch and verify authoritative runnerd state matches win-b.
    release_claim.release();
    cx.run_until_parked();
    assert_eq!(
        runner_core::protocol::window::is_secondary_for(
            &core.windows.snapshot(),
            "win-a",
            &shared_subject,
        )
        .primary_label
        .as_deref(),
        Some("win-b"),
        "runnerd must reflect win-b ownership after claim batch completes"
    );
    let _ = Request::window_snapshot {};
}

#[test]
fn local_tab_with_drawer_preserves_whole_tab_ownership_across_focus_blur_and_handoff_1563() {
    use gpui::TestAppContext;
    use runner_core::protocol::window::{is_secondary_for, Subject};

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let tab_shared = {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-leaf-1563', 'running', 'codex', 'codex')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-drawer-1563', 'running', 'shell', 'zsh')",
            [],
        )
        .unwrap();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("chat-leaf-1563", (80, 24), &core.db, &events)
            .unwrap();
        core.sessions
            .prepare_unlisted_terminal("chat-drawer-1563", (80, 12), &core.db, &events)
            .unwrap();
        let layout = crate::pane_layout::PaneLayout::single(Some("chat-leaf-1563"), &[]);
        let mut raw_layout: serde_json::Value =
            serde_json::from_str(&layout.serialize().unwrap()).unwrap();
        raw_layout["drawer"] = serde_json::json!({
            "open": true,
            "height": 240.0,
            "shells": ["chat-drawer-1563"],
            "active": 0
        });
        runner_daemon::repo::node::create_tab(&conn, None, "Drawer Tab", 0, &raw_layout.to_string())
            .unwrap()
            .id
    };
    store.update(&mut cx, |store, cx| {
        store.nodes = runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap();
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let make_win = |cx: &mut TestAppContext, label: &str| {
        let store = store.clone();
        let logs = temp.path().join("logs");
        let tab_shared = tab_shared.clone();
        let label = label.to_owned();
        cx.add_window(move |window, cx| {
            let mut root = crate::NativeRoot::new(label, logs, None, None, store, window, cx);
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate(&tab_shared));
            root.route = crate::AppRoute::Chat;
            root.report_current_subjects(cx);
            root
        })
    };
    let win_1 = make_win(&mut cx, "win-1");
    cx.run_until_parked();
    let win_2 = make_win(&mut cx, "win-2");
    cx.run_until_parked();

    let leaf_subject = Subject::DirectChat("chat-leaf-1563".into());
    let drawer_subject = Subject::DirectChat("chat-drawer-1563".into());
    let assert_whole_tab_owner = |cx: &mut TestAppContext, expected_owner: &str| {
        let snap = core.windows.snapshot();
        store.update(cx, |store, cx| {
            store.set_window_entries(snap.clone(), cx);
        });
        cx.run_until_parked();
        for subject in [&leaf_subject, &drawer_subject] {
            let other = if expected_owner == "win-1" {
                "win-2"
            } else {
                "win-1"
            };
            assert!(
                !is_secondary_for(&snap, expected_owner, subject).secondary,
                "{expected_owner} must own {subject:?}; snapshot={snap:?}"
            );
            let sec = is_secondary_for(&snap, other, subject);
            assert!(
                sec.secondary && sec.primary_label.as_deref() == Some(expected_owner),
                "{other} must see {expected_owner} as owner for {subject:?}; snapshot={snap:?}"
            );
        }
        let owner_is_w1 = expected_owner == "win-1";
        win_1
            .read_with(cx, |root, _| {
                assert_eq!(
                    root.tab_any_secondary(root.tabs.active().unwrap())
                        .is_some(),
                    !owner_is_w1
                );
            })
            .unwrap();
        win_2
            .read_with(cx, |root, _| {
                assert_eq!(
                    root.tab_any_secondary(root.tabs.active().unwrap())
                        .is_some(),
                    owner_is_w1
                );
            })
            .unwrap();
    };

    assert_whole_tab_owner(&mut cx, "win-1");

    // 1. Focusing W1 runs sync_window_activation + mark_active_tab_viewed (node_mark_viewed):
    //    must keep BOTH leaf and drawer subjects owned by W1, never splitting ownership to W2,
    //    while only marking the focused leaf session viewed!
    win_1
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.sync_window_activation(window, cx);
            root.mark_active_tab_viewed(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_whole_tab_owner(&mut cx, "win-1");
    let snap = core.windows.snapshot();
    let w1_entry = snap.iter().find(|e| e.label == "win-1").unwrap();
    assert_eq!(
        w1_entry.viewed_session_id.as_deref(),
        Some("chat-leaf-1563"),
        "only the focused leaf session should be marked read"
    );

    // 2. Focusing W2 (blur W1, activate W2) must not steal OR split ownership.
    win_2
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.sync_window_activation(window, cx);
            root.mark_active_tab_viewed(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_whole_tab_owner(&mut cx, "win-1");

    // 3. Re-focusing W1 again keeps the whole tab intact on W1.
    win_1
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.sync_window_activation(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_whole_tab_owner(&mut cx, "win-1");

    // 4. Explicit handoff from W2 transfers BOTH leaf and drawer atomically to W2,
    //    and subsequent focus/blur keeps W2 as whole-tab owner.
    win_2
        .update(&mut cx, |root, window, cx| {
            root.take_control_active_tab(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_whole_tab_owner(&mut cx, "win-2");

    win_1
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.sync_window_activation(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_whole_tab_owner(&mut cx, "win-2");
}

#[test]
fn matched_frame_local_take_control_emits_zero_transient_resize_and_mismatched_pushes_once() {
    use gpui::{px, size, TestAppContext, VisualTestContext};
    use runner_core::protocol::terminal::{GraphicsAck, TerminalAttachment, TerminalLifecycle};
    use runner_core::protocol::{
        ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
    };
    use runner_daemon::{db, session, shell_path};
    use std::sync::{Mutex, RwLock};

    struct ResizeRecorder {
        inner: runner_daemon::daemon::InProcessTransport,
        resizes: Mutex<Vec<(String, u16, u16)>>,
    }
    impl Transport for ResizeRecorder {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            self.inner.call(request)
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            self.inner.subscribe()
        }
        fn attach(&self, session_id: &str) -> Result<TerminalAttachment, ClientError> {
            self.inner.attach(session_id)
        }
        fn attach_with_graphics(
            &self,
            session_id: &str,
            claim_graphics: bool,
            replaces_subscriber: u64,
        ) -> Result<TerminalAttachment, ClientError> {
            self.inner
                .attach_with_graphics(session_id, claim_graphics, replaces_subscriber)
        }
        fn input(&self, session_id: &str, bytes: &[u8]) -> Result<(), ClientError> {
            self.inner.input(session_id, bytes)
        }
        fn resize(
            &self,
            session_id: &str,
            subscriber_id: u64,
            cols: u16,
            rows: u16,
            cell_width: u16,
            cell_height: u16,
        ) {
            self.resizes
                .lock()
                .unwrap()
                .push((session_id.to_owned(), cols, rows));
            self.inner.resize(
                session_id,
                subscriber_id,
                cols,
                rows,
                cell_width,
                cell_height,
            );
        }
        fn graphics_ack(&self, session_id: &str, ack: GraphicsAck) {
            self.inner.graphics_ack(session_id, ack);
        }
        fn observe_terminals(&self, observer: std::sync::Weak<dyn TerminalLifecycle>) {
            self.inner.observe_terminals(observer);
        }
    }

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap()),
        temp.path().into(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    let recorder = Arc::new(ResizeRecorder {
        inner: runner_daemon::daemon::InProcessTransport(core.clone()),
        resizes: Mutex::new(Vec::new()),
    });
    let client = DaemonClient::new(recorder.clone());

    let mut cx = TestAppContext::single();
    cx.background_executor.allow_parking();
    let prepared = AppStore::prepare_initial(client.clone(), &core.app_data_dir);
    let store = cx.new(|cx| {
        AppStore::from_prepared(
            core.clone(),
            client.clone(),
            prepared,
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_global(crate::app_store::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        cx.set_global(runner_app::lifecycle::QuitState::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
    });

    let tab_id = {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-transient-resize', 'running', 'shell', 'zsh')",
            [],
        )
        .unwrap();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("chat-transient-resize", (80, 24), &core.db, &events)
            .unwrap();
        let layout = crate::pane_layout::PaneLayout::single(Some("chat-transient-resize"), &[]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Matched Tab",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap()
        .id
    };
    store.update(&mut cx, |store, cx| {
        store.bridge.attach("chat-transient-resize").unwrap();
        store.nodes = runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap();
        store.refresh_sessions(cx);
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let make_win = |cx: &mut TestAppContext, label: &str| {
        let store = store.clone();
        let logs = temp.path().join("logs");
        let tab_id = tab_id.clone();
        let label = label.to_owned();
        cx.add_window(move |window, cx| {
            let mut root = crate::NativeRoot::new(label, logs, None, None, store, window, cx);
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate(&tab_id));
            root.route = crate::AppRoute::Chat;
            root.report_current_subjects(cx);
            root.ensure_active_tab_attached(window, cx).unwrap();
            root
        })
    };
    let win_1 = make_win(&mut cx, "win-1");
    let mut vis_1 = VisualTestContext::from_window(win_1.into(), &cx);
    vis_1.simulate_resize(size(px(1100.), px(720.)));
    vis_1.run_until_parked();

    let win_2 = make_win(&mut cx, "win-2");
    let mut vis_2 = VisualTestContext::from_window(win_2.into(), &cx);
    vis_2.simulate_resize(size(px(1100.), px(720.)));
    let snap = core.windows.snapshot();
    store.update(&mut vis_2, |store, cx| {
        store.set_window_entries(snap, cx);
    });
    vis_1.run_until_parked();
    vis_2.run_until_parked();

    let mirror = win_1
        .read_with(&vis_1, |root, _| {
            root.attached["chat-transient-resize"].terminal.clone()
        })
        .unwrap();
    let w1_size = win_1
        .read_with(&vis_1, |root, cx| {
            root.attached["chat-transient-resize"]
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap()
        })
        .unwrap();
    let w2_pre_size = win_2
        .read_with(&vis_2, |root, cx| {
            root.attached["chat-transient-resize"]
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap()
        })
        .unwrap();
    assert!(
        w2_pre_size.rows < w1_size.rows,
        "secondary ControlBar must shrink pre-takeover measured rows ({} vs {})",
        w2_pre_size.rows,
        w1_size.rows
    );

    // Wait for the real TerminalMirror actor to apply W1's initial grid and cell_size
    // (GPUI `run_until_parked` does not synchronize the mirror actor thread).
    fn wait_until(mut pred: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        pred()
    }
    let expected_initial_cell = (w1_size.cell_width, w1_size.cell_height);
    assert!(
        wait_until(|| {
            vis_1.run_until_parked();
            vis_2.run_until_parked();
            let cell = mirror.cell_size();
            mirror.size() == (w1_size.cols, w1_size.rows)
                && (cell.width, cell.height) == expected_initial_cell
        }),
        "mirror did not settle to initial W1 grid ({}x{} {:?}), got ({:?} {:?})",
        w1_size.cols,
        w1_size.rows,
        expected_initial_cell,
        mirror.size(),
        mirror.cell_size()
    );

    let subject =
        runner_core::protocol::window::Subject::DirectChat("chat-transient-resize".into());
    // 1. Matched-frame Take control: W2 has the same frame as W1, so once ControlBar disappears
    //    W2's post-ControlBar prepaint matches W1's settled grid & cell_size -> ZERO resizes!
    recorder.resizes.lock().unwrap().clear();
    win_2
        .update(&mut vis_2, |root, window, cx| {
            root.take_control_active_tab(window, cx);
        })
        .unwrap();
    let snap = core.windows.snapshot();
    store.update(&mut vis_2, |store, cx| {
        store.set_window_entries(snap, cx);
    });
    assert!(
        wait_until(|| {
            vis_2.refresh().unwrap();
            vis_2.run_until_parked();
            vis_1.run_until_parked();
            let w2_size = win_2
                .read_with(&vis_2, |root, cx| {
                    root.attached["chat-transient-resize"]
                        .terminal_interaction
                        .read(cx)
                        .pane_size
                })
                .unwrap();
            let (w2_owner, w1_secondary) = store.read_with(&vis_2, |store, _| {
                (
                    !runner_core::protocol::window::is_secondary_for(
                        &store.window_entries,
                        "win-2",
                        &subject,
                    )
                    .secondary,
                    runner_core::protocol::window::is_secondary_for(
                        &store.window_entries,
                        "win-1",
                        &subject,
                    )
                    .secondary,
                )
            });
            w2_owner && w1_secondary && w2_size == Some(w1_size)
        }),
        "W2 did not claim ownership and settle to matched post-ControlBar grid"
    );
    assert_eq!(mirror.size(), (w1_size.cols, w1_size.rows));
    assert_eq!(
        (mirror.cell_size().width, mirror.cell_size().height),
        expected_initial_cell
    );
    assert!(
        recorder.resizes.lock().unwrap().is_empty(),
        "matched-frame Take control must emit zero transient ControlBar-shrunk resizes, got {:?}",
        recorder.resizes.lock().unwrap()
    );

    // 2. Mismatched-frame Take control: shrink W1 vertically while passive, then Take control on W1.
    //    Must emit exactly ONE direct resize to W1's post-ControlBar size (no transient dip).
    vis_1.simulate_resize(size(px(1100.), px(560.)));
    vis_1.run_until_parked();
    let w1_shrunk_with_bar = win_1
        .read_with(&vis_1, |root, cx| {
            root.attached["chat-transient-resize"]
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap()
        })
        .unwrap();
    recorder.resizes.lock().unwrap().clear();
    win_1
        .update(&mut vis_1, |root, window, cx| {
            root.take_control_active_tab(window, cx);
        })
        .unwrap();
    let snap = core.windows.snapshot();
    store.update(&mut vis_1, |store, cx| {
        store.set_window_entries(snap, cx);
    });
    let mut w1_post_take = w1_shrunk_with_bar;
    assert!(
        wait_until(|| {
            vis_1.refresh().unwrap();
            vis_1.run_until_parked();
            vis_2.run_until_parked();
            let (w1_owner, w2_secondary) = store.read_with(&vis_1, |store, _| {
                (
                    !runner_core::protocol::window::is_secondary_for(
                        &store.window_entries,
                        "win-1",
                        &subject,
                    )
                    .secondary,
                    runner_core::protocol::window::is_secondary_for(
                        &store.window_entries,
                        "win-2",
                        &subject,
                    )
                    .secondary,
                )
            });
            if let Some(measured) = win_1
                .read_with(&vis_1, |root, cx| {
                    root.attached["chat-transient-resize"]
                        .terminal_interaction
                        .read(cx)
                        .pane_size
                })
                .unwrap()
            {
                w1_post_take = measured;
                let cell = mirror.cell_size();
                w1_owner
                    && w2_secondary
                    && measured.rows > w1_shrunk_with_bar.rows
                    && mirror.size() == (measured.cols, measured.rows)
                    && (cell.width, cell.height) == (measured.cell_width, measured.cell_height)
            } else {
                false
            }
        }),
        "W1 did not claim ownership and apply final post-ControlBar grid (mirror={:?}, measured={:?})",
        mirror.size(),
        w1_post_take
    );
    assert!(w1_post_take.rows > w1_shrunk_with_bar.rows);
    assert_eq!(
        recorder.resizes.lock().unwrap().as_slice(),
        &[(
            "chat-transient-resize".to_owned(),
            w1_post_take.cols,
            w1_post_take.rows,
        )],
        "mismatched-frame Take control must emit exactly one direct post-ControlBar resize"
    );
}

#[test]
fn closing_window_mid_inflight_rpc_keeps_closed_label_absent_and_transfers_ownership_1377() {
    use gpui::TestAppContext;
    use runner_core::protocol::Request;

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let tab_shared = {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-close-1377', 'running', 'codex', 'codex')",
            [],
        )
        .unwrap();
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("chat-close-1377", (80, 24), &core.db, &events)
            .unwrap();
        let layout = crate::pane_layout::PaneLayout::single(Some("chat-close-1377"), &[]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Close Test",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap()
        .id
    };

    store.update(&mut cx, |store, cx| {
        store
            .bridge
            .attach("chat-close-1377")
            .unwrap()
            .test_stop_frames();
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    core.windows.register("win-survivor");
    core.windows.register("win-closing");
    let survivor = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-survivor".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_shared));
        root.route = crate::AppRoute::Chat;
        window.activate_window();
        root.sync_window_activation(window, cx);
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    let closing = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-closing".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_shared));
        root.route = crate::AppRoute::Chat;
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    cx.run_until_parked();

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    store.update(&mut cx, |store, _| {
        store.client = DaemonClient::new(Arc::new(HookedTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            forbid_foreground: Arc::clone(&forbid_foreground),
            calls: Arc::clone(&calls),
        }));
    });

    // Activate win-closing, and while its report_subjects call is mid-execution on the
    // background worker, close win-closing on the foreground thread (with forbid_foreground=true!).
    {
        let mut hook_cx = cx.clone();
        let forbid_fg = Arc::clone(&forbid_foreground);
        push_before_call_hook(
            |req| matches!(req, Request::report_subjects { label, .. } if label == "win-closing"),
            move || {
                forbid_fg.store(true, Ordering::Release);
                closing
                    .update(&mut hook_cx, |root, window, cx| {
                        root.prepare_window_close(window, cx);
                        window.remove_window();
                    })
                    .unwrap();
                forbid_fg.store(false, Ordering::Release);
            },
        );
    }
    closing
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.sync_window_activation(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert!(
        !core
            .windows
            .snapshot()
            .iter()
            .any(|entry| entry.label == "win-closing"),
        "closed window must remain unregistered after its in-flight RPC batch finishes"
    );
    assert!(
        !calls.lock().unwrap().iter().any(|req| matches!(
            req,
            Request::mark_focused { label } | Request::node_mark_viewed { window_label: label, .. }
                if label == "win-closing"
        )),
        "cancelled batch must not issue mark_focused or node_mark_viewed after close"
    );
    survivor
        .read_with(&cx, |root, _| {
            assert!(
                !root.chat_secondaries.contains_key("chat-close-1377"),
                "surviving window must hold primary ownership"
            );
            assert!(
                root.attached.contains_key("chat-close-1377"),
                "surviving window must re-attach terminal after closed peer unregisters"
            );
        })
        .unwrap();

    // 2. Delay old batch's window_snapshot completion (which captured win-delayed-snap as
    // primary), close win-delayed-snap before that snapshot applies, and inspect BEFORE the
    // follow-up unregister batch executes: win-delayed-snap must stay absent from AppStore
    // and survivor must stay primary & attached throughout.
    core.windows.register("win-delayed-snap");
    let delayed = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-delayed-snap".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_shared));
        root.route = crate::AppRoute::Chat;
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    cx.run_until_parked();

    let checked_before_unregister = Arc::new(AtomicBool::new(false));
    {
        let mut hook_cx = cx.clone();
        let store_for_hook = store.clone();
        let forbid_fg = Arc::clone(&forbid_foreground);
        let checked = Arc::clone(&checked_before_unregister);
        push_after_call_hook(
            |req| matches!(req, Request::window_snapshot {}),
            move || {
                forbid_fg.store(true, Ordering::Release);
                delayed
                    .update(&mut hook_cx, |root, window, cx| {
                        root.prepare_window_close(window, cx);
                        window.remove_window();
                    })
                    .unwrap();
                forbid_fg.store(false, Ordering::Release);

                let check_cx = hook_cx.clone();
                push_before_call_hook(
                    |req| {
                        matches!(
                            req,
                            Request::unregister { label } if label == "win-delayed-snap"
                        )
                    },
                    move || {
                        store_for_hook.read_with(&check_cx, |store, _| {
                                assert!(
                                    !store
                                        .window_entries
                                        .iter()
                                        .any(|entry| entry.label == "win-delayed-snap"),
                                    "delayed snapshot from before close must not reintroduce closed label while unregister is pending"
                                );
                            });
                        survivor
                                .read_with(&check_cx, |root, _| {
                                    assert!(
                                        !root.chat_secondaries.contains_key("chat-close-1377"),
                                        "survivor must remain primary while unregister batch is held"
                                    );
                                    assert!(
                                        root.attached.contains_key("chat-close-1377"),
                                        "survivor must keep terminal attached while unregister batch is held"
                                    );
                                })
                                .unwrap();
                        checked.store(true, Ordering::Release);
                    },
                );
            },
        );
    }
    delayed
        .update(&mut cx, |root, window, cx| {
            window.activate_window();
            root.sync_window_activation(window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert!(checked_before_unregister.load(Ordering::Acquire));
    assert!(!core
        .windows
        .snapshot()
        .iter()
        .any(|entry| entry.label == "win-delayed-snap"));
    core.sessions.forget_session_state("chat-close-1377");
}

#[cfg(unix)]
#[test]
fn runtime_refresh_serializes_skill_and_command_reconciliation_with_user_toggles_1377() {
    use gpui::TestAppContext;
    use runner_core::protocol::{agent_skill, Request};
    use runner_daemon::{db, session, shell_path};
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::RwLock;

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let app_data = temp.path().join("app-data");
    let local_bin = home.join(".local/bin");
    let system_bin = temp.path().join("system-bin");
    std::fs::create_dir_all(&local_bin).unwrap();
    std::fs::create_dir_all(&system_bin).unwrap();

    let fake_codex = local_bin.join("codex");
    std::fs::write(&fake_codex, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

    let sidecar = agent_skill::sidecar_path(&app_data);
    std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
    std::fs::write(&sidecar, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o755)).unwrap();

    let login_env = shell_path::LoginShellEnv {
        path: Some(local_bin.display().to_string()),
        ..Default::default()
    };
    let env = Arc::new(RwLock::new(login_env.clone()));
    let mut disc = shell_path::DiscoveryState::startup(None, None);
    disc.checking = false;
    disc.result = Some(shell_path::DiscoveryResult {
        shell: None,
        outcome: runner_core::protocol::DiscoveryOutcome::Ok,
        duration_ms: 0,
        env: login_env,
    });
    let discovery = Arc::new(RwLock::new(disc));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&app_data.join("runner.db")).unwrap()),
        app_data.clone(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );

    let mut cx = TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core.clone(),
            Some(home.clone()),
            Some(CommandInstallSupport::isolated(system_bin)),
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        cx.set_global(GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        cx.set_global(runner_app::lifecycle::QuitState::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(target_os = "linux")]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
        crate::notifications::install(cx);
    });
    let win = cx.add_window(|window, cx| {
        crate::surfaces::root::NativeRoot::new(
            "win-runtime-1377".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.run_until_parked();

    let skill_dir = home
        .join(".agents/skills")
        .join(agent_skill::skill_name(cfg!(debug_assertions)));
    let cmd_link = local_bin.join(if cfg!(debug_assertions) {
        "runner-dev"
    } else {
        "runner"
    });
    assert!(skill_dir.join("SKILL.md").exists());
    assert!(cmd_link.exists());

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    store.update(&mut cx, |store, _| {
        store.client = DaemonClient::new(Arc::new(HookedTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            forbid_foreground: Arc::clone(&forbid_foreground),
            calls: Arc::clone(&calls),
        }));
    });

    // 1. Start Runtimes refresh with runner_skill_enabled=true; while runtime_catalog is in
    // flight, user disables the skill. Refresh must NOT reinstall the removed skill files.
    {
        let mut hook_cx = cx.clone();
        let forbid_fg = Arc::clone(&forbid_foreground);
        push_after_call_hook(
            |req| matches!(req, Request::runtime_catalog {}),
            move || {
                forbid_fg.store(true, Ordering::Release);
                win.update(&mut hook_cx, |root, _, cx| {
                    root.set_runner_skill_enabled(false, cx);
                })
                .unwrap();
                forbid_fg.store(false, Ordering::Release);
            },
        );
    }
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Runtimes, cx);
    });
    cx.run_until_parked();

    assert!(
        !skill_dir.exists(),
        "stale Runtimes refresh must not reinstall skill after user disabled it"
    );
    store.read_with(&cx, |store, _| {
        assert!(!store.settings.runner_skill_enabled);
    });

    // 2. Reset initialized_command_install=false so Runtimes refresh attempts default install;
    // while discovery_snapshot is in flight, user explicitly clicks Uninstall. Default install
    // must be suppressed and the command symlink must end absent on disk.
    store.update(&mut cx, |store, _| {
        store.settings.initialized_command_install = false;
        store
            .command_install_initialized
            .store(false, Ordering::Release);
    });
    assert!(cmd_link.exists());
    {
        let mut hook_cx = cx.clone();
        let forbid_fg = Arc::clone(&forbid_foreground);
        push_after_call_hook(
            |req| matches!(req, Request::discovery_snapshot {}),
            move || {
                forbid_fg.store(true, Ordering::Release);
                win.update(&mut hook_cx, |root, _, cx| {
                    root.uninstall_runner_command(cx);
                })
                .unwrap();
                forbid_fg.store(false, Ordering::Release);
            },
        );
    }
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Runtimes, cx);
    });
    cx.run_until_parked();

    assert!(
        !cmd_link.exists(),
        "explicit command uninstall must win over concurrent Runtimes default install"
    );
    store.read_with(&cx, |store, _| {
        assert!(store.settings.initialized_command_install);
        assert_ne!(
            store
                .runner_command_status()
                .map(|status| status.state.clone()),
            Some(runner_core::command_install::RunnerCommandState::Installed)
        );
    });

    // 3. Toggling enabled_agents / disabled_agents through update_settings while background
    // reconcile locks are held must return immediately on the foreground thread with zero
    // synchronous RPCs or lock waits, then reconcile in the background once locks release.
    let (skill_lock, cmd_lock) = store.read_with(&cx, |store, _| {
        (
            Arc::clone(&store.skill_reconcile_lock),
            Arc::clone(&store.command_reconcile_lock),
        )
    });
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _skill_guard = skill_lock.lock().unwrap();
        let _cmd_guard = cmd_lock.lock().unwrap();
        locked_tx.send(()).unwrap();
        release_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    });
    locked_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();

    calls.lock().unwrap().clear();
    forbid_foreground.store(true, Ordering::Release);
    store.update(&mut cx, |store, cx| {
        assert!(store.update_settings(
            |settings| {
                settings.disabled_agents.insert("codex".into());
                settings.runner_skill_enabled = true;
                settings.initialized_command_install = false;
                true
            },
            true,
            cx,
        ));
        assert!(store.update_settings(
            |settings| {
                settings.disabled_agents.remove("codex");
                settings.enabled_agents.insert("codex".into());
                true
            },
            true,
            cx,
        ));
    });
    forbid_foreground.store(false, Ordering::Release);
    assert!(
        calls.lock().unwrap().is_empty(),
        "update_settings agent toggles must not issue foreground RPCs"
    );

    release_tx.send(()).unwrap();
    holder.join().unwrap();
    cx.run_until_parked();

    assert!(
        skill_dir.join("SKILL.md").exists(),
        "background Runtimes refresh from update_settings must reconcile skill defaults"
    );
    assert!(
        cmd_link.exists(),
        "background Runtimes refresh from update_settings must reconcile command default"
    );
}

#[test]
fn delayed_node_viewed_preserves_concurrent_layout_and_unrelated_node_refresh_1377() {
    use gpui::{TestAppContext, VisualTestContext};
    use runner_core::protocol::Request;

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let (tab_a, tab_b) = {
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('chat-na1', 'stopped', 'codex', 'codex'),
                        ('chat-na2', 'stopped', 'codex', 'codex'),
                        ('chat-nb', 'stopped', 'codex', 'codex'),
                        ('chat-nc', 'stopped', 'codex', 'codex');",
        )
        .unwrap();
        let layout_a = crate::pane_layout::PaneLayout::single(Some("chat-na1"), &[]);
        let layout_b = crate::pane_layout::PaneLayout::single(Some("chat-nb"), &[]);
        let a = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Tab A",
            0,
            &layout_a.serialize().unwrap(),
        )
        .unwrap()
        .id;
        let b = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Tab B",
            1,
            &layout_b.serialize().unwrap(),
        )
        .unwrap()
        .id;
        runner_daemon::repo::node::record_completion(&conn, &a, false, chrono::Utc::now()).unwrap();
        (a, b)
    };

    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx)
    });
    cx.run_until_parked();
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    core.windows.register("win-nodes");
    let host = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-nodes".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_a));
        root.route = crate::AppRoute::Chat;
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    store.update(&mut visual, |store, _| {
        store.client = DaemonClient::new(Arc::new(HookedTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            forbid_foreground: Arc::clone(&forbid_foreground),
            calls: Arc::clone(&calls),
        }));
    });

    // Case 1: Start Nodes refresh, and while node_list is in flight (after reading DB with
    // Tab C + renamed Tab B + split Tab A, before applying on foreground), apply a viewed
    // mark on Tab A. Neither Tab C/Tab B updates nor Tab A's newer viewed timestamp may be lost,
    // with NO extra daemon event emitted.
    let mut split_a = crate::pane_layout::PaneLayout::single(Some("chat-na1"), &[]);
    let second_pane = split_a
        .split("p1", crate::pane_layout::SplitOrientation::Row)
        .unwrap();
    split_a.assign_session(&second_pane, "chat-na2").unwrap();
    let split_a_json = split_a.serialize().unwrap();
    let tab_c = {
        let conn = core.db.get().unwrap();
        runner_daemon::repo::node::set_layout(&conn, &tab_a, &split_a_json).unwrap();
        runner_daemon::repo::node::rename(&conn, &tab_b, "Tab B Updated").unwrap();
        let layout_c = crate::pane_layout::PaneLayout::single(Some("chat-nc"), &[]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Tab C",
            2,
            &layout_c.serialize().unwrap(),
        )
        .unwrap()
        .id
    };

    let newer_viewed = "2099-01-01T00:00:00Z".to_owned();
    {
        let mut hook_visual = visual.clone();
        let store_for_hook = store.clone();
        let tab_a_for_hook = tab_a.clone();
        let viewed_for_hook = newer_viewed.clone();
        push_after_call_hook(
            |req| matches!(req, Request::node_list {}),
            move || {
                store_for_hook.update(&mut hook_visual, |store, store_cx| {
                    store.apply_node_viewed(&tab_a_for_hook, Some(viewed_for_hook), store_cx);
                });
            },
        );
    }
    store.update(&mut visual, |store, cx| {
        store.refresh(StoreRefreshKind::Nodes, cx);
    });
    visual.run_until_parked();

    store.read_with(&visual, |store, _| {
        let row_a = store.nodes.iter().find(|n| n.id == tab_a).unwrap();
        assert_eq!(row_a.layout.as_deref(), Some(split_a_json.as_str()));
        assert_eq!(row_a.last_viewed_at.as_deref(), Some(newer_viewed.as_str()));
        let row_b = store.nodes.iter().find(|n| n.id == tab_b).unwrap();
        assert_eq!(row_b.name.as_deref(), Some("Tab B Updated"));
        assert!(
            store.nodes.iter().any(|n| n.id == tab_c),
            "unrelated Tab C creation must survive concurrent viewed update without extra event"
        );
    });

    // Case 2: Delayed node_mark_viewed RPC returning an older NodeRow (with single-pane layout)
    // after store already holds a newer layout must NOT overwrite the newer layout in store.nodes.
    let newer_layout_json = {
        let mut layout = split_a.clone();
        let third = layout
            .split(&second_pane, crate::pane_layout::SplitOrientation::Column)
            .unwrap();
        layout.assign_session(&third, "chat-nc").unwrap();
        layout.serialize().unwrap()
    };
    {
        let mut hook_visual = visual.clone();
        let store_for_hook = store.clone();
        let core_for_hook = core.clone();
        let tab_a_for_hook = tab_a.clone();
        let layout_for_hook = newer_layout_json.clone();
        push_after_call_hook(
            move |req| matches!(req, Request::node_mark_viewed { id, .. } if id == &tab_a_for_hook),
            move || {
                let conn = core_for_hook.db.get().unwrap();
                runner_daemon::repo::node::set_layout(&conn, &tab_a, &layout_for_hook).unwrap();
                let fresh_rows = runner_daemon::repo::node::list(&conn).unwrap();
                store_for_hook.update(&mut hook_visual, |store, store_cx| {
                    store.replace_nodes(fresh_rows, store_cx);
                });
            },
        );
    }
    host.update(&mut visual, |root, window, cx| {
        root.mark_active_tab_viewed(window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    store.read_with(&visual, |store, _| {
        let row_a = store
            .nodes
            .iter()
            .find(|n| n.name.as_deref() == Some("Tab A"))
            .unwrap();
        assert_eq!(
            row_a.layout.as_deref(),
            Some(newer_layout_json.as_str()),
            "stale NodeRow returned by delayed node_mark_viewed must not overwrite newer layout"
        );
    });
}

#[test]
fn shell_exit_cleans_up_standalone_fallback_and_split_without_not_found_banner_1377() {
    use gpui::TestAppContext;
    use runner_core::pane_layout::{PaneLayout, SplitOrientation};

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
        Arc::new(core.session_events());
    let (fallback_tab_id, standalone_tab_id) = {
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('fallback-chat', 'running', 'codex', 'codex'),
                        ('split-shell', 'running', 'shell', '/bin/sh'),
                        ('standalone-shell', 'running', 'shell', '/bin/sh');",
        )
        .unwrap();
        drop(conn);
        for id in ["fallback-chat", "split-shell", "standalone-shell"] {
            core.sessions
                .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                .unwrap();
        }

        let mut fallback = PaneLayout::single(Some("fallback-chat"), &["fallback-chat".into()]);
        fallback.id = "01ARZ3NDEKTSV4RRFFQ69G5FB1".into();
        let split_pane = fallback.split("p1", SplitOrientation::Row).unwrap();
        fallback.assign_session(&split_pane, "split-shell").unwrap();
        let fallback_row =
            runner_daemon::ops::node::node_tab_upsert(&core, fallback.upsert_input().unwrap())
                .unwrap();

        let mut standalone = PaneLayout::single(Some("standalone-shell"), &[]);
        standalone.id = "01ARZ3NDEKTSV4RRFFQ69G5FB2".into();
        let standalone_row =
            runner_daemon::ops::node::node_tab_upsert(&core, standalone.upsert_input().unwrap())
                .unwrap();
        (fallback_row.id, standalone_row.id)
    };

    store.update(&mut cx, |store, cx| {
        store.refresh_sessions_inner();
        store.refresh_nodes(cx).unwrap();
        for id in ["fallback-chat", "split-shell", "standalone-shell"] {
            store.bridge.attach(id).unwrap().test_stop_frames();
        }
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    let win = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-shell-exit-1377".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&standalone_tab_id));
        root.route = crate::AppRoute::Chat;
        root.ensure_active_tab_attached(window, cx).unwrap();
        root
    });
    cx.run_until_parked();

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    store.update(&mut cx, |store, _| {
        store.client = DaemonClient::new(Arc::new(HookedTransport {
            inner: runner_daemon::daemon::InProcessTransport(core.clone()),
            forbid_foreground: Arc::clone(&forbid_foreground),
            calls: Arc::clone(&calls),
        }));
    });

    // 1. Standalone shell exits with a fallback split tab: no "direct chat not found" banner,
    // zero foreground RPCs on session/exit, and both panes of the fallback tab attach immediately.
    {
        let conn = core.db.get().unwrap();
        conn.execute("DELETE FROM sessions WHERE id = 'standalone-shell'", [])
            .unwrap();
        conn.execute("DELETE FROM nodes WHERE id = ?1", [&standalone_tab_id])
            .unwrap();
    }
    forbid_foreground.store(true, Ordering::Release);
    win.update(&mut cx, |root, window, cx| {
        root.handle_chat_lifecycle_event(
            runner_core::protocol::ClientEvent {
                name: "session/exit".into(),
                payload: serde_json::json!({ "session_id": "standalone-shell", "exit_code": 0 }),
            },
            window,
            cx,
        );
        // Even if sync_subject_ownership runs before async Nodes refresh applies, no error fires.
        root.sync_subject_ownership(window, cx);
        assert!(root.toasts.active().is_none(), "{:?}", root.toasts.active());
    })
    .unwrap();
    forbid_foreground.store(false, Ordering::Release);
    cx.run_until_parked();

    win.read_with(&cx, |root, _| {
        assert!(root.toasts.active().is_none(), "{:?}", root.toasts.active());
        assert_eq!(root.tabs.active_tab_id(), Some(fallback_tab_id.as_str()));
        assert!(
            root.attached.contains_key("fallback-chat")
                && root.attached.contains_key("split-shell"),
            "fallback tab panes must attach immediately when standalone shell tab exits"
        );
    })
    .unwrap();

    // 2. Split-pane shell exits: sibling chat pane stays attached and chat_error stays None.
    {
        let mut single_chat = PaneLayout::single(Some("fallback-chat"), &["fallback-chat".into()]);
        single_chat.id = fallback_tab_id.clone();
        runner_daemon::ops::node::node_tab_upsert(&core, single_chat.upsert_input().unwrap())
            .unwrap();
        let conn = core.db.get().unwrap();
        conn.execute("DELETE FROM sessions WHERE id = 'split-shell'", [])
            .unwrap();
    }
    forbid_foreground.store(true, Ordering::Release);
    win.update(&mut cx, |root, window, cx| {
        root.handle_chat_lifecycle_event(
            runner_core::protocol::ClientEvent {
                name: "session/exit".into(),
                payload: serde_json::json!({ "session_id": "split-shell", "exit_code": 0 }),
            },
            window,
            cx,
        );
        root.sync_subject_ownership(window, cx);
        assert!(root.toasts.active().is_none(), "{:?}", root.toasts.active());
    })
    .unwrap();
    forbid_foreground.store(false, Ordering::Release);
    cx.run_until_parked();

    win.read_with(&cx, |root, _| {
        assert!(root.toasts.active().is_none(), "{:?}", root.toasts.active());
        assert!(!root.attached.contains_key("split-shell"));
        assert!(root.attached.contains_key("fallback-chat"));
    })
    .unwrap();

    // 3. Standalone shell exits as the only remaining tab -> clean Launcher transition, no error.
    let last_shell_tab = {
        let conn = core.db.get().unwrap();
        conn.execute("DELETE FROM sessions WHERE id = 'fallback-chat'", [])
            .unwrap();
        conn.execute("DELETE FROM nodes WHERE id = ?1", [&fallback_tab_id])
            .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
                 VALUES ('last-shell', 'running', 'shell', '/bin/sh')",
            [],
        )
        .unwrap();
        drop(conn);
        core.sessions
            .prepare_unlisted_terminal("last-shell", (80, 24), &core.db, &events)
            .unwrap();
        let mut layout = PaneLayout::single(Some("last-shell"), &[]);
        layout.id = "01ARZ3NDEKTSV4RRFFQ69G5FB3".into();
        runner_daemon::ops::node::node_tab_upsert(&core, layout.upsert_input().unwrap())
            .unwrap()
            .id
    };
    store.update(&mut cx, |store, _| {
        store
            .bridge
            .attach("last-shell")
            .unwrap()
            .test_stop_frames();
    });
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    win.update(&mut cx, |root, window, cx| {
        assert!(root.tabs.activate(&last_shell_tab));
        root.route = crate::AppRoute::Chat;
        root.ensure_active_tab_attached(window, cx).unwrap();
    })
    .unwrap();
    cx.run_until_parked();

    {
        let conn = core.db.get().unwrap();
        conn.execute("DELETE FROM sessions WHERE id = 'last-shell'", [])
            .unwrap();
        conn.execute("DELETE FROM nodes WHERE id = ?1", [&last_shell_tab])
            .unwrap();
    }
    win.update(&mut cx, |root, window, cx| {
        root.handle_chat_lifecycle_event(
            runner_core::protocol::ClientEvent {
                name: "session/exit".into(),
                payload: serde_json::json!({ "session_id": "last-shell", "exit_code": 0 }),
            },
            window,
            cx,
        );
        root.sync_subject_ownership(window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    win.read_with(&cx, |root, _| {
        assert!(root.toasts.active().is_none(), "{:?}", root.toasts.active());
        assert!(root.tabs.active().is_none());
        assert!(crate::surfaces::panes::start_surface_visible(
            root.tabs.active()
        ));
        assert!(root.attached.is_empty());
    })
    .unwrap();

    for id in [
        "fallback-chat",
        "split-shell",
        "standalone-shell",
        "last-shell",
    ] {
        core.sessions.forget_session_state(id);
    }
}

#[test]
fn startup_bootstrap_prepares_off_thread_without_losing_routes_or_onboarding_1510() {
    use gpui::TestAppContext;
    use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;
    use runner_core::protocol::agent_skill;
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;

    let _hooks = HookGuard;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let app_data = temp.path().join("app-data");
    let local_bin = home.join(".local/bin");
    let system_bin = temp.path().join("system-bin");
    std::fs::create_dir_all(&local_bin).unwrap();
    std::fs::create_dir_all(&system_bin).unwrap();

    let fake_codex = local_bin.join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&fake_codex, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let sidecar = agent_skill::sidecar_path(&app_data);
    std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
    std::fs::write(&sidecar, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let login_env = shell_path::LoginShellEnv {
        path: Some(local_bin.display().to_string()),
        ..Default::default()
    };
    let env = Arc::new(RwLock::new(login_env.clone()));
    let mut disc = shell_path::DiscoveryState::startup(None, None);
    disc.checking = false;
    disc.result = Some(shell_path::DiscoveryResult {
        shell: None,
        outcome: runner_core::protocol::DiscoveryOutcome::Ok,
        duration_ms: 0,
        env: login_env,
    });
    let discovery = Arc::new(RwLock::new(disc));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&app_data.join("runner.db")).unwrap()),
        app_data.clone(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );

    // Seed completed onboarding + a saved chat tab so route restoration and onboarding
    // state can be verified immediately on the very first main-thread frame.
    db::mark_onboarding_completed(&core.db).unwrap();
    let tab_id = {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions(id, status, agent_runtime, agent_command, title)
             VALUES ('chat-restore-1510', 'stopped', 'codex', 'codex', 'Restored Chat')",
            [],
        )
        .unwrap();
        drop(conn);
        let mut layout = crate::PaneLayout::single(Some("chat-restore-1510"), &[]);
        layout.id = "01ARZ3NDEKTSV4RRFFQ69G5FC0".into();
        runner_daemon::ops::node::node_tab_upsert(&core, layout.upsert_input().unwrap())
            .unwrap()
            .id
    };

    let forbid_foreground = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let client = DaemonClient::new(Arc::new(HookedTransport {
        inner: runner_daemon::daemon::InProcessTransport(core.clone()),
        forbid_foreground: Arc::clone(&forbid_foreground),
        calls: Arc::clone(&calls),
    }));

    // 1. Pre-load initial snapshot on a real background OS thread (mirroring startup.rs).
    let bg_client = client.clone();
    let bg_app_data = app_data.clone();
    let prepared = std::thread::spawn(move || AppStore::prepare_initial(bg_client, &bg_app_data))
        .join()
        .expect("prepare_initial background worker");

    #[cfg(unix)]
    let command_support = Some(CommandInstallSupport::isolated(system_bin));
    #[cfg(not(unix))]
    let command_support = {
        let _ = system_bin;
        None
    };

    let mut cx = TestAppContext::single();
    let settings_path = temp.path().join("settings.json");
    let native_paths = runner_core::daemon_process::NativePaths {
        home_dir: Some(home.clone()),
        app_data_dir: app_data.clone(),
        log_dir: temp.path().join("logs"),
    };

    // 1b. Pre-bootstrap globals MUST install cleanly BEFORE GlobalAppStore exists
    //     (regression test for startup panic when notifications/clipboard ran too early).
    cx.update(|cx| {
        crate::startup::install_pre_bootstrap_globals(native_paths.clone(), cx);
        assert!(cx.try_global::<GlobalAppStore>().is_none());
    });

    // 2. Constructing AppStore::from_prepared on GPUI's main thread must execute ZERO
    //    foreground daemon RPCs and ZERO UI-thread filesystem syscalls.
    forbid_foreground.store(true, Ordering::Release);
    let store = assert_no_fs_syscalls(|| {
        cx.new(|cx| {
            AppStore::from_prepared(
                core.clone(),
                client.clone(),
                prepared,
                Some(home.clone()),
                command_support,
                settings_path.clone(),
                AppSettings::default(),
                None,
                cx,
            )
        })
    });
    forbid_foreground.store(false, Ordering::Release);

    // Immediately after from_prepared (before background startup runtime init drains):
    // - onboarding and saved tab/session state are already populated (no empty/onboarding flash)
    // - MCP removal, skill defaults, and command default have NOT run synchronously on main thread.
    store.read_with(&cx, |store, _| {
        assert!(store.onboarding_completed());
        assert!(store.nodes.iter().any(|node| node.id == tab_id));
        assert!(store
            .sessions
            .iter()
            .any(|session| session.session_id == "chat-restore-1510"));
        assert!(!store.settings.mcp_registrations_removed);
        assert!(!store.runner_skill_status().detected);
        assert!(!store.settings.initialized_command_install);
    });

    // 3. Post-store globals (GlobalAppStore, notifications, OSC 52 clipboard, updater,
    //    keybindings, menus) install via the shared production helper, and restoring
    //    `chats/chat-restore-1510` lands directly on Chat with onboarding completed.
    cx.update(|cx| {
        crate::startup::install_post_store_globals(store.clone(), &app_data, false, cx);
    });
    let win = cx.add_window(|window, cx| {
        crate::surfaces::root::NativeRoot::new(
            "win-startup-1510".into(),
            temp.path().join("logs"),
            Some("chats/chat-restore-1510".into()),
            None,
            store.clone(),
            window,
            cx,
        )
    });
    win.read_with(&cx, |root, _| {
        assert_eq!(root.route, crate::AppRoute::Chat);
        assert_eq!(
            root.tabs
                .active()
                .and_then(crate::PaneLayout::focused_session_id),
            Some("chat-restore-1510")
        );
    })
    .unwrap();

    // 4. Draining startup runtime reconciliation completes MCP removal, skill defaults,
    //    and command default WITHOUT synchronous `save_settings` writes on GPUI's foreground
    //    executor, then persists `settings.json` on the background writer thread.
    assert_no_fs_syscalls(|| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let done = store.read_with(&cx, |store, _| {
                store.settings.mcp_registrations_removed
                    && store.runner_skill_status().detected
                    && (!cfg!(unix) || store.settings.initialized_command_install)
                    && store.settings_save_idle()
            });
            if done {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for startup runtime init and async settings save"
            );
            std::thread::yield_now();
        }
    });
    let persisted = AppSettings::load(&settings_path).unwrap();
    assert!(persisted.mcp_registrations_removed);
    #[cfg(unix)]
    assert!(persisted.initialized_command_install);
    let skill_file = home
        .join(".agents/skills")
        .join(agent_skill::skill_name(cfg!(debug_assertions)))
        .join("SKILL.md");
    assert!(skill_file.exists());
    #[cfg(unix)]
    {
        let cmd_link = local_bin.join(if cfg!(debug_assertions) {
            "runner-dev"
        } else {
            "runner"
        });
        assert!(cmd_link.exists());
    }
}

#[test]
fn async_settings_save_preserves_ordering_with_user_edits_and_quit_flush_1510() {
    use gpui::TestAppContext;
    use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = test_lifecycle_store(&mut cx, temp.path());
    let settings_path = store.read_with(&cx, |store, _| store.settings_path.clone());
    let after_write_gate = store.read_with(&cx, |store, _| {
        Arc::clone(&store.settings_save_after_write_gate)
    });
    let pre_lock_gate = store.read_with(&cx, |store, _| {
        Arc::clone(&store.settings_save_pre_lock_gate)
    });

    // 1. Gated interleaving: worker A writes A (`app_zoom = 1.0`) and pauses before
    //    releasing the writer lock; UI schedules B (`app_zoom = 1.3`) whose worker is
    //    held before acquiring the lock so B cannot win the lock race. Release A, then
    //    call `flush_pending_settings_save()` (simulating a windowless macOS quit).
    //    Flush MUST detect `written_seq (A) < requested (B)` and persist B durably.
    let (a_wrote_tx, a_wrote_rx) = std::sync::mpsc::channel();
    let (a_release_tx, a_release_rx) = std::sync::mpsc::channel();
    *after_write_gate.lock().unwrap() = Some((a_wrote_tx, a_release_rx));
    store.update(&mut cx, |store, cx| {
        assert_no_fs_syscalls(|| {
            store.settings.mcp_registrations_removed = true;
            store.settings.app_zoom = 1.0;
            store.schedule_settings_save(cx);
        });
    });
    a_wrote_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("worker A should finish writing A and pause before releasing lock");

    let (b_entered_tx, b_entered_rx) = std::sync::mpsc::channel();
    let (b_release_tx, b_release_rx) = std::sync::mpsc::channel();
    *pre_lock_gate.lock().unwrap() = Some((b_entered_tx, b_release_rx));
    store.update(&mut cx, |store, cx| {
        assert_no_fs_syscalls(|| {
            store.settings.initialized_command_install = true;
            store.settings.app_zoom = 1.3;
            store.schedule_settings_save(cx);
        });
    });
    b_entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("worker B should pause before acquiring writer lock");

    // Let A finish and release the writer lock while B remains blocked pre-lock.
    let _ = a_release_tx.send(());
    let state = store.read_with(&cx, |store, _| Arc::clone(&store.settings_save_state));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Ok(guard) = state.try_lock()
            && *guard == 1
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "worker A did not release lock"
        );
        std::thread::yield_now();
    }
    assert_eq!(AppSettings::load(&settings_path).unwrap().app_zoom, 1.0);

    // Windowless quit flush MUST persist B even though A completed after B was scheduled
    // and B has not obtained the writer lock.
    store.read_with(&cx, |store, _| {
        assert!(!store.settings_save_idle());
        store.flush_pending_settings_save();
        assert!(store.settings_save_idle());
    });
    let flushed = AppSettings::load(&settings_path).unwrap();
    assert!(flushed.mcp_registrations_removed);
    assert!(flushed.initialized_command_install);
    assert_eq!(flushed.app_zoom, 1.3);

    // Releasing B afterward must NOT overwrite or regress state.
    let _ = b_release_tx.send(());
    cx.run_until_parked();
    let after_b = AppSettings::load(&settings_path).unwrap();
    assert_eq!(after_b.app_zoom, 1.3);

    // 2. A newer synchronous user edit (`save_settings`) supersedes a queued async save.
    let (old_entered_tx, old_entered_rx) = std::sync::mpsc::channel();
    let (old_release_tx, old_release_rx) = std::sync::mpsc::channel();
    *pre_lock_gate.lock().unwrap() = Some((old_entered_tx, old_release_rx));
    store.update(&mut cx, |store, cx| {
        assert_no_fs_syscalls(|| {
            store.settings.app_zoom = 1.1;
            store.schedule_settings_save(cx);
        });
    });
    old_entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("old async save paused before lock");
    store.update(&mut cx, |store, _| {
        store.settings.app_zoom = 1.5;
        store.save_settings();
    });
    let _ = old_release_tx.send(());
    cx.run_until_parked();
    let final_loaded = AppSettings::load(&settings_path).unwrap();
    assert_eq!(final_loaded.app_zoom, 1.5);
}

#[test]
fn wake_task_notifies_on_new_mirror_with_empty_labels_and_respawn_1626() {
    use gpui::TestAppContext;
    use runner_core::protocol::ClientEvent;
    use std::time::{Duration, Instant};

    let root = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.background_executor.allow_parking();
    let store = crate::app_store::test_lifecycle_store(&mut cx, root.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let session_events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
        Arc::new(core.session_events());
    core.sessions
        .prepare_unlisted_terminal("direct-agent", (80, 24), &core.db, &session_events)
        .unwrap();
    cx.run_until_parked();

    let wake_rev_before = store.read_with(&cx, |store, _| {
        assert!(store.bridge.session("direct-agent").is_none());
        store.revisions.terminal_wake
    });

    // Trigger background attach for a newly spawned mirror with empty title, no cwd,
    // and default desktop control. Even though all visible labels are empty/default,
    // `mirror_id` inclusion must flip `labels_changed` and bump `revisions.terminal_wake`.
    store.read_with(&cx, |store, _| {
        store.bridge.handle_event(&ClientEvent {
            name: "session/spawned".into(),
            payload: serde_json::json!({"session_id": "direct-agent"}),
        });
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let first_mirror = loop {
        if let Some(mirror) = store.read_with(&cx, |store, _| store.bridge.session("direct-agent"))
        {
            break mirror;
        }
        assert!(
            Instant::now() < deadline,
            "background attach for direct-agent timed out"
        );
        std::thread::yield_now();
    };
    assert!(first_mirror.title().is_empty());
    assert!(first_mirror.live_cwd().is_none());
    assert!(first_mirror.control().desktop());

    let deadline = Instant::now() + Duration::from_secs(5);
    while store.read_with(&cx, |store, _| {
        store.revisions.terminal_wake == wake_rev_before
    }) {
        assert!(
            Instant::now() < deadline,
            "wake_task must bump terminal_wake when a new empty-label mirror attaches"
        );
        cx.background_executor
            .advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        std::thread::yield_now();
    }
    let wake_rev_after_first = store.read_with(&cx, |store, _| store.revisions.terminal_wake);
    assert!(wake_rev_after_first > wake_rev_before);

    // Respawn on the same session ID (still empty title/cwd/default control) gets a new
    // `mirror_id` and must bump `revisions.terminal_wake` again so panes rebind.
    let first_id = first_mirror.mirror_id();
    store.read_with(&cx, |store, _| {
        store.bridge.handle_event(&ClientEvent {
            name: "session/spawned".into(),
            payload: serde_json::json!({"session_id": "direct-agent"}),
        });
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = store.read_with(&cx, |store, _| {
            store
                .bridge
                .session("direct-agent")
                .is_some_and(|m| m.mirror_id() != first_id)
        });
        if ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background respawn attach for direct-agent timed out"
        );
        std::thread::yield_now();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while store.read_with(&cx, |store, _| {
        store.revisions.terminal_wake == wake_rev_after_first
    }) {
        assert!(
            Instant::now() < deadline,
            "wake_task must bump terminal_wake when a respawned mirror replaces mirror_id"
        );
        cx.background_executor
            .advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        std::thread::yield_now();
    }
}

#[test]
fn activate_tab_coalesces_window_reporting_for_active_inactive_and_error_paths() {
    use gpui::TestAppContext;
    use runner_core::protocol::window::Subject;

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let (tab_a, tab_b, tab_broken) = {
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command)
             VALUES ('chat-a', 'stopped', 'codex', 'codex'),
                    ('chat-b', 'stopped', 'codex', 'codex');",
        )
        .unwrap();
        let tab_a = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Tab A",
            0,
            &crate::pane_layout::PaneLayout::single(Some("chat-a"), &[])
                .serialize()
                .unwrap(),
        )
        .unwrap()
        .id;
        let tab_b = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Tab B",
            1,
            &crate::pane_layout::PaneLayout::single(Some("chat-b"), &[])
                .serialize()
                .unwrap(),
        )
        .unwrap()
        .id;
        let tab_broken = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Broken Tab",
            2,
            &crate::pane_layout::PaneLayout::single(Some("missing-session"), &[])
                .serialize()
                .unwrap(),
        )
        .unwrap()
        .id;
        (tab_a, tab_b, tab_broken)
    };

    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx)
    });
    cx.run_until_parked();
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });

    core.windows.register("win-switch");
    let win = cx.add_window(|window, cx| {
        let mut root = crate::surfaces::root::NativeRoot::new(
            "win-switch".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&tab_a));
        root.route = crate::AppRoute::Chat;
        root
    });
    cx.run_until_parked();

    // 1. Inactive window tab switch enqueues a single WindowCoordinator batch (no second queued batch).
    let (gate_inactive, release_inactive) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut cx, |store, _| {
        store
            .window_coordinator
            .batch_gates
            .push_back(gate_inactive);
    });
    win.update(&mut cx, |root, window, cx| {
        assert!(!window.is_window_active());
        root.activate_tab(&tab_b, window, cx);
    })
    .unwrap();
    store.read_with(&cx, |store, _| {
        assert!(
            store.window_coordinator.in_flight,
            "inactive activate_tab must start a WindowCoordinator batch"
        );
        assert!(
            !store.window_coordinator.has_pending_work(),
            "inactive activate_tab must coalesce subject and blur reporting into one batch"
        );
    });
    release_inactive.release();
    cx.run_until_parked();
    let snap_inactive = core
        .windows
        .snapshot()
        .into_iter()
        .find(|entry| entry.label == "win-switch")
        .unwrap();
    assert_eq!(
        snap_inactive.subjects,
        vec![Subject::DirectChat("chat-b".into())]
    );
    assert!(!snap_inactive.focused);

    // 2. Active window tab switch also enqueues a single WindowCoordinator batch and preserves
    // viewed/focus bookkeeping.
    win.update(&mut cx, |_, window, _| {
        window.activate_window();
    })
    .unwrap();
    cx.run_until_parked();
    let (gate_active, release_active) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut cx, |store, _| {
        store.window_coordinator.batch_gates.push_back(gate_active);
    });
    win.update(&mut cx, |root, window, cx| {
        assert!(window.is_window_active());
        root.activate_tab(&tab_a, window, cx);
    })
    .unwrap();
    store.read_with(&cx, |store, _| {
        assert!(
            store.window_coordinator.in_flight,
            "active activate_tab must start a WindowCoordinator batch"
        );
        assert!(
            !store.window_coordinator.has_pending_work(),
            "active activate_tab must coalesce subject, focus, and tab-viewed reporting into one batch"
        );
        assert_eq!(
            store.settings.chat_view_history_for(None).first().map(String::as_str),
            Some("chat-a"),
            "active activate_tab must still record chat view history"
        );
    });
    release_active.release();
    cx.run_until_parked();
    let snap_active = core
        .windows
        .snapshot()
        .into_iter()
        .find(|entry| entry.label == "win-switch")
        .unwrap();
    assert_eq!(
        snap_active.subjects,
        vec![Subject::DirectChat("chat-a".into())]
    );
    assert!(snap_active.focused);
    store.read_with(&cx, |store, _| {
        let node_a = store.nodes.iter().find(|n| n.id == tab_a).unwrap();
        assert!(
            node_a.last_viewed_at.is_some(),
            "active activate_tab must persist node_mark_viewed"
        );
    });

    // 3. Attachment error still reports subjects and surfaces the error toast.
    let (gate_err, release_err) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut cx, |store, _| {
        store.window_coordinator.batch_gates.push_back(gate_err);
    });
    win.update(&mut cx, |root, window, cx| {
        root.activate_tab(&tab_broken, window, cx);
        assert!(
            root.toasts.active().is_some(),
            "attachment failure must still display an error toast"
        );
    })
    .unwrap();
    store.read_with(&cx, |store, _| {
        assert!(
            store.window_coordinator.in_flight,
            "attachment error must still report current subjects"
        );
        assert!(!store.window_coordinator.has_pending_work());
    });
    release_err.release();
    cx.run_until_parked();
    let snap_err = core
        .windows
        .snapshot()
        .into_iter()
        .find(|entry| entry.label == "win-switch")
        .unwrap();
    assert_eq!(
        snap_err.subjects,
        vec![Subject::DirectChat("missing-session".into())]
    );
}

#[test]
fn discarded_stale_windows_refresh_skips_activity_wake_and_advances_queue() {
    use gpui::TestAppContext;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.run_until_parked();

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_sub = Arc::clone(&wakes);
    let _observer = cx.update(|cx| {
        cx.observe(&store, move |_, _| {
            wakes_sub.fetch_add(1, Ordering::SeqCst);
        })
    });

    // 1. Positive: when WindowCoordinator is idle and epoch matches, StoreRefreshKind::Windows
    // applies the snapshot, bumps revisions.activity, and wakes observers.
    let activity_before = store.read_with(&cx, |s, _| s.revisions.activity);
    wakes.store(0, Ordering::SeqCst);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Windows, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        store.read_with(&cx, |s, _| s.revisions.activity),
        activity_before + 1
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    // 2a. Negative (coordinator in-flight): a StoreRefreshKind::Windows response discarded while
    // WindowCoordinator is active must not bump revisions.activity or fire a wake, and must clear
    // refresh_in_flight.
    let (gate, release) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut cx, |store, cx| {
        store.window_coordinator.batch_gates.push_back(gate);
        store.enqueue_window_focus_event("win-gated", false, cx);
        assert!(store.window_coordinator.in_flight);
    });
    let activity_gated = store.read_with(&cx, |s, _| s.revisions.activity);
    wakes.store(0, Ordering::SeqCst);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Windows, cx);
    });
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(
            store.window_coordinator.in_flight,
            "gated coordinator batch should still be held"
        );
        assert!(
            !store.refresh_in_flight && store.pending_refresh.is_none(),
            "discarded Windows refresh must still clear refresh_in_flight"
        );
        assert_eq!(
            store.revisions.activity, activity_gated,
            "discarded Windows refresh must not bump revisions.activity"
        );
    });
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        0,
        "discarded Windows refresh must emit zero wakes"
    );

    // 2b. Negative (coordinator in-flight with queued follow-up refresh): a discarded Windows
    // refresh must still advance pending_refresh so queued refreshes complete without a Windows wake.
    let missions_gated = store.read_with(&cx, |s, _| s.revisions.missions);
    wakes.store(0, Ordering::SeqCst);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Windows, cx);
        store.refresh(StoreRefreshKind::Missions, cx);
    });
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(
            store.window_coordinator.in_flight,
            "gated coordinator batch should still be held"
        );
        assert!(
            !store.refresh_in_flight && store.pending_refresh.is_none(),
            "discarded Windows refresh must still clear refresh_in_flight and advance pending queue"
        );
        assert_eq!(
            store.revisions.activity, activity_gated,
            "discarded Windows refresh must not bump revisions.activity"
        );
        assert_eq!(
            store.revisions.missions,
            missions_gated + 1,
            "queued Missions refresh behind discarded Windows refresh must still complete"
        );
    });
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "only the queued Missions refresh should notify observers, not the discarded Windows refresh"
    );

    release.release();
    cx.run_until_parked();
    store.read_with(&cx, |store, _| {
        assert!(!store.window_coordinator.in_flight);
        assert!(store.revisions.activity > activity_gated);
    });

    // 3. Negative (epoch moved while Windows fetch is in flight): set_window_entries advances
    // window_entries_epoch before the Windows fetch finishes, so the stale Windows fetch discards
    // without an extra activity bump or wake.
    let activity_before_epoch = store.read_with(&cx, |s, _| s.revisions.activity);
    wakes.store(0, Ordering::SeqCst);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::Windows, cx);
        store.set_window_entries(Vec::new(), cx);
    });
    cx.run_until_parked();
    assert_eq!(
        store.read_with(&cx, |s, _| s.revisions.activity),
        activity_before_epoch + 1,
        "only set_window_entries should bump revisions.activity, not the stale Windows refresh"
    );
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "stale Windows refresh after epoch advance must not emit a second wake"
    );
}

#[test]
fn remote_device_matches_handles_private_invalidation_stale_replies_lag_disconnect_and_prune() {
    use runner_core::{
        protocol::{
            ClientError, ClientEvent, EventError, EventSubscription, Request, Response, Transport,
        },
        remote::{
            Computer, PairedDevice, RemoteDeviceMatch, RemoteDeviceMatches, RemoteStatus,
            RemoteTrust,
        },
    };
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    };

    #[derive(Clone)]
    enum TestEvent {
        Event(ClientEvent),
        Lagged(u64),
    }

    struct RemoteMatchFixture {
        matches: Mutex<RemoteDeviceMatches>,
        fail_matches: AtomicBool,
        match_calls: AtomicUsize,
        computer_calls: AtomicUsize,
        computers: Mutex<Vec<Computer>>,
        trust: Mutex<RemoteTrust>,
        tx: tokio::sync::broadcast::Sender<TestEvent>,
    }
    struct Sub(tokio::sync::broadcast::Receiver<TestEvent>);
    impl EventSubscription for Sub {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
        > {
            Box::pin(async move {
                match self.0.recv().await {
                    Ok(TestEvent::Event(event)) => Ok(event),
                    Ok(TestEvent::Lagged(skipped)) => Err(EventError::Lagged(skipped)),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        Err(EventError::Lagged(skipped))
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        Err(EventError::Closed)
                    }
                }
            })
        }
    }
    impl Transport for RemoteMatchFixture {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            Ok(match request {
                Request::session_list { .. } => Response::session_list(Ok(Vec::new())),
                Request::remote_status {} => Response::remote_status(Ok(RemoteStatus::default())),
                Request::remote_trust {} => {
                    Response::remote_trust(Ok(self.trust.lock().unwrap().clone()))
                }
                Request::remote_device_matches {} => {
                    self.match_calls.fetch_add(1, Ordering::SeqCst);
                    if self.fail_matches.load(Ordering::Acquire) {
                        Response::remote_device_matches(Err(ClientError::msg("store unavailable")))
                    } else {
                        Response::remote_device_matches(Ok(self.matches.lock().unwrap().clone()))
                    }
                }
                Request::remote_computers {} => {
                    self.computer_calls.fetch_add(1, Ordering::SeqCst);
                    Response::remote_computers(Ok(self.computers.lock().unwrap().clone()))
                }
                _ => return Err(ClientError::msg("unused in remote match test")),
            })
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(Sub(self.tx.subscribe()))
        }
    }

    let (tx, _) = tokio::sync::broadcast::channel(32);
    let dev_fp = "1111 2222 3333 4444 5555".to_owned();
    let comp_id = "aaaa bbbb cccc dddd eeee".to_owned();
    let initial_trust = RemoteTrust {
        fingerprint: Some("9999 8888 7777 6666 5555".into()),
        devices: vec![PairedDevice {
            fingerprint: dev_fp.clone(),
            name: "MacBook Pro".into(),
            public_key: "pub".into(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: false,
            connected_route: None,
            kind: runner_core::remote::DeviceKind::Computer,
        }],
        ..Default::default()
    };
    let fixture = Arc::new(RemoteMatchFixture {
        matches: Mutex::new(RemoteDeviceMatches {
            revision: 3,
            matches: vec![RemoteDeviceMatch {
                computer_id: comp_id.clone(),
                device_fingerprint: dev_fp.clone(),
            }],
        }),
        fail_matches: AtomicBool::new(false),
        match_calls: AtomicUsize::new(0),
        computer_calls: AtomicUsize::new(0),
        computers: Mutex::new(vec![Computer {
            id: comp_id.clone(),
            fingerprint: comp_id.clone(),
            paired: true,
            ..Default::default()
        }]),
        trust: Mutex::new(initial_trust.clone()),
        tx: tx.clone(),
    });

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        store.remote_trust = Some(initial_trust.clone());
    });

    // 1. Stale revision, stale connection epoch, notified revision, and pre-clear equal-revision
    //    replies are all discarded.
    let tok_1 = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    store.update(&mut cx, |store, _| {
        store.apply_remote_device_matches(
            tok_1.connection_epoch,
            tok_1.clear_seq,
            RemoteDeviceMatches {
                revision: 5,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: dev_fp.clone(),
                }],
            },
        );
    });
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp.clone())
    );
    // Earlier revision (4 < 5) must NOT overwrite revision 5.
    store.update(&mut cx, |store, _| {
        store.apply_remote_device_matches(
            tok_1.connection_epoch,
            tok_1.clear_seq,
            RemoteDeviceMatches {
                revision: 4,
                matches: Vec::new(),
            },
        );
    });
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp.clone())
    );
    // Targeted clear (Forget/Revoke) must reject pre-clear equal-revision replies!
    store.update(&mut cx, |store, _| {
        store.clear_remote_device_match_for_computer(&comp_id);
        store.apply_remote_device_matches(
            tok_1.connection_epoch,
            tok_1.clear_seq,
            RemoteDeviceMatches {
                revision: 5,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: dev_fp.clone(),
                }],
            },
        );
    });
    assert!(
        store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()),
        "pre-clear equal-revision reply must not restore match after Forget/targeted clear"
    );
    // Guarded refresh after newer live trust / Forget must discard stale trust, stale matches,
    // AND stale failed-fetch clears!
    let tok_stale = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    let dev_fp_new = "7777 8888 9999 0000 1111".to_owned();
    let newer_trust = RemoteTrust {
        fingerprint: initial_trust.fingerprint.clone(),
        devices: vec![PairedDevice {
            fingerprint: dev_fp_new.clone(),
            name: "Newer Device".into(),
            public_key: "pub-new".into(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: false,
            connected_route: None,
            kind: runner_core::remote::DeviceKind::Computer,
        }],
        ..Default::default()
    };
    store.update(&mut cx, |store, _| {
        store.apply_remote_trust(newer_trust.clone(), true);
        let tok_now = store.begin_remote_matches_fetch();
        store.apply_remote_device_matches(
            tok_now.connection_epoch,
            tok_now.clear_seq,
            RemoteDeviceMatches {
                revision: 6,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: dev_fp_new.clone(),
                }],
            },
        );
        // Delayed stale callback with old trust (missing Newer Device, still having old dev_fp)
        // AND failed matches (None) must NOT restore old trust or wipe newer matches!
        store.apply_guarded_remote_refresh(tok_stale, Some(initial_trust.clone()), None);
    });
    assert_eq!(
        store.read_with(&cx, |s, _| s
            .remote_trust
            .as_ref()
            .unwrap()
            .devices
            .iter()
            .map(|d| d.fingerprint.clone())
            .collect::<Vec<_>>()),
        vec![dev_fp_new.clone()],
        "delayed callback must not overwrite newer trust"
    );
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp_new),
        "delayed failed-fetch callback must not clear newer matches"
    );

    // Advancing epoch (disconnect/reset) clears matches and discards replies from old epoch!
    store.update(&mut cx, |store, _| {
        store.apply_remote_trust(initial_trust.clone(), false);
        store.clear_remote_device_matches(true);
        store.apply_remote_device_matches(
            tok_1.connection_epoch,
            tok_1.clear_seq,
            RemoteDeviceMatches {
                revision: 99,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: dev_fp.clone(),
                }],
            },
        );
    });
    assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));
    // New epoch accepts fresh revision starting at 1.
    let tok_2 = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    store.update(&mut cx, |store, _| {
        store.apply_remote_device_matches(
            tok_2.connection_epoch,
            tok_2.clear_seq,
            RemoteDeviceMatches {
                revision: 1,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: dev_fp.clone(),
                }],
            },
        );
    });
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp.clone())
    );

    // 2. Routine refresh pruning: unpaired computer or removed device prunes match; host fp change clears all!
    store.update(&mut cx, |store, _| {
        store.prune_remote_device_matches_for_computers(&[Computer {
            id: comp_id.clone(),
            fingerprint: comp_id.clone(),
            paired: false,
            ..Default::default()
        }]);
    });
    assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));

    // Restore match and verify Trust update with changed host fingerprint clears all.
    let tok_3 = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    store.update(&mut cx, |store, _| {
        store.apply_remote_device_matches(
            tok_3.connection_epoch,
            tok_3.clear_seq,
            RemoteDeviceMatches {
                revision: 2,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: dev_fp.clone(),
                }],
            },
        );
        let mut reset_trust = initial_trust.clone();
        reset_trust.fingerprint = Some("0000 1111 2222 3333 4444".into());
        store.apply_remote_trust(reset_trust, true);
    });
    assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));

    // 3. Live remote event subscription on private invalidation (unchanged public RemoteTrust),
    //    notified revision floor, daemon/disconnected, daemon/reconnected, EventError::Lagged,
    //    and failed refresh!
    let core = store.read_with(&cx, |s, _| s.test_core.clone());
    let client = DaemonClient::new(fixture.clone());
    let prepared = AppStore::prepare_initial(client.clone(), temp.path());
    let live_store = cx.new(|cx| {
        AppStore::from_prepared(
            core,
            client,
            prepared,
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    cx.run_until_parked();
    assert_eq!(
        live_store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp.clone())
    );
    assert_eq!(
        fixture.computer_calls.load(Ordering::SeqCst),
        0,
        "refreshing verified matches must never contact Relay / remote_computers"
    );

    // Private invalidation with STRICTLY unchanged public RemoteTrust refreshes matches
    // (no remote/trust event emitted!) AND enforces notified revision floor!
    let dev_fp2 = "2222 3333 4444 5555 6666".to_owned();
    {
        let mut trust = fixture.trust.lock().unwrap();
        trust.devices.push(PairedDevice {
            fingerprint: dev_fp2.clone(),
            name: "Second".into(),
            public_key: "pub2".into(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: false,
            connected_route: None,
            kind: runner_core::remote::DeviceKind::Computer,
        });
        let updated_trust = trust.clone();
        drop(trust);
        live_store.update(&mut cx, |s, _| {
            s.remote_trust = Some(updated_trust);
        });
        // Fixture still returns stale revision 4 when event notifies revision 7 -> must be ignored!
        *fixture.matches.lock().unwrap() = RemoteDeviceMatches {
            revision: 4,
            matches: vec![RemoteDeviceMatch {
                computer_id: comp_id.clone(),
                device_fingerprint: dev_fp2.clone(),
            }],
        };
    }
    let _ = tx.send(TestEvent::Event(ClientEvent {
        name: runner_core::remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT.into(),
        payload: serde_json::json!({ "revision": 7 }),
    }));
    cx.run_until_parked();
    assert_eq!(
        live_store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp.clone()),
        "reply below notified revision (4 < 7) must be discarded"
    );
    // Now fixture serves revision 7 -> accepted!
    fixture.matches.lock().unwrap().revision = 7;
    let _ = tx.send(TestEvent::Event(ClientEvent {
        name: runner_core::remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT.into(),
        payload: serde_json::json!({ "revision": 7 }),
    }));
    cx.run_until_parked();
    assert_eq!(
        live_store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp2.clone())
    );
    assert_eq!(
        fixture.computer_calls.load(Ordering::SeqCst),
        0,
        "private match invalidation must not call remote_computers / Relay"
    );

    // Pre-lag equal-revision token captured before EventError::Lagged must be discarded after lag!
    let pre_lag_tok = live_store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    fixture.fail_matches.store(true, Ordering::Release);
    let _ = tx.send(TestEvent::Lagged(3));
    cx.run_until_parked();
    assert!(live_store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));
    live_store.update(&mut cx, |s, _| {
        s.apply_remote_device_matches(
            pre_lag_tok.connection_epoch,
            pre_lag_tok.clear_seq,
            RemoteDeviceMatches {
                revision: 7,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: dev_fp2.clone(),
                }],
            },
        );
    });
    assert!(
        live_store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()),
        "pre-lag equal-revision reply must not restore matches cleared by EventError::Lagged"
    );
    fixture.fail_matches.store(false, Ordering::Release);

    // daemon/disconnected clears all matches immediately without extra fetches.
    let calls_before_disconnect = fixture.match_calls.load(Ordering::SeqCst);
    let _ = tx.send(TestEvent::Event(ClientEvent {
        name: "daemon/disconnected".into(),
        payload: serde_json::Value::Null,
    }));
    cx.run_until_parked();
    assert!(live_store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));
    assert_eq!(
        fixture.match_calls.load(Ordering::SeqCst),
        calls_before_disconnect,
        "daemon/disconnected must clear matches without issuing remote_device_matches"
    );

    // daemon/reconnected refreshes matches cleanly even with a lower revision (new daemon epoch!).
    fixture.matches.lock().unwrap().revision = 1;
    let _ = tx.send(TestEvent::Event(ClientEvent {
        name: "daemon/reconnected".into(),
        payload: serde_json::json!({ "same_daemon": false }),
    }));
    cx.run_until_parked();
    assert_eq!(
        live_store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(dev_fp2)
    );
    assert_eq!(
        fixture.match_calls.load(Ordering::SeqCst),
        calls_before_disconnect + 1
    );
}

#[test]
fn remote_device_generations_and_shared_atomics_reject_delayed_results_across_revoke_clear_disconnect_and_reconnect_1954(
) {
    use runner_core::{
        protocol::{
            ClientError, ClientEvent, EventError, EventSubscription, Request, Response, Transport,
        },
        remote::{PairedDevice, RemoteDeviceMatch, RemoteDeviceMatches, RemoteStatus, RemoteTrust},
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    struct LiveRemoteMatchTransport {
        matches: Mutex<RemoteDeviceMatches>,
        trust: Mutex<RemoteTrust>,
        status: Mutex<RemoteStatus>,
        match_calls: AtomicUsize,
        tx: tokio::sync::broadcast::Sender<ClientEvent>,
    }

    struct EventSub(tokio::sync::broadcast::Receiver<ClientEvent>);
    impl EventSubscription for EventSub {
        fn recv(
            &mut self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
        > {
            Box::pin(async move {
                match self.0.recv().await {
                    Ok(event) => Ok(event),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        Err(EventError::Lagged(skipped))
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        Err(EventError::Closed)
                    }
                }
            })
        }
    }

    impl Transport for LiveRemoteMatchTransport {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            match request {
                Request::session_list { .. } => Ok(Response::session_list(Ok(Vec::new()))),
                Request::remote_status {} => Ok(Response::remote_status(Ok(self
                    .status
                    .lock()
                    .unwrap()
                    .clone()))),
                Request::remote_trust {} => Ok(Response::remote_trust(Ok(self
                    .trust
                    .lock()
                    .unwrap()
                    .clone()))),
                Request::remote_device_matches {} => {
                    self.match_calls.fetch_add(1, Ordering::AcqRel);
                    Ok(Response::remote_device_matches(Ok(self
                        .matches
                        .lock()
                        .unwrap()
                        .clone())))
                }
                _ => Err(ClientError::msg("unused in remote_device_generations test")),
            }
        }

        fn subscribe(&self) -> Box<dyn EventSubscription> {
            Box::new(EventSub(self.tx.subscribe()))
        }
    }

    let make_device = |fp: &str, name: &str| PairedDevice {
        fingerprint: fp.to_owned(),
        name: name.to_owned(),
        public_key: format!("pub-{name}"),
        paired_at: chrono::Utc::now(),
        last_seen_at: chrono::Utc::now(),
        connected: false,
        connected_route: None,
        kind: runner_core::remote::DeviceKind::Computer,
    };

    let (tx, _) = tokio::sync::broadcast::channel(32);
    let host_fp = "9999 8888 7777 6666 5555".to_owned();
    let comp_id = "comp-alpha".to_owned();
    let fp_a = "1111 2222 3333 4444 5555".to_owned();
    let fp_b = "2222 3333 4444 5555 6666".to_owned();
    let fp_c = "3333 4444 5555 6666 7777".to_owned();
    let trust_ab = RemoteTrust {
        fingerprint: Some(host_fp.clone()),
        devices: vec![make_device(&fp_a, "Alpha"), make_device(&fp_b, "Beta")],
        ..Default::default()
    };
    let trust_b_only = RemoteTrust {
        fingerprint: Some(host_fp.clone()),
        devices: vec![make_device(&fp_b, "Beta")],
        ..Default::default()
    };
    let trust_c_only = RemoteTrust {
        fingerprint: Some(host_fp),
        devices: vec![make_device(&fp_c, "Gamma")],
        ..Default::default()
    };

    let transport = Arc::new(LiveRemoteMatchTransport {
        matches: Mutex::new(RemoteDeviceMatches {
            revision: 3,
            matches: vec![RemoteDeviceMatch {
                computer_id: comp_id.clone(),
                device_fingerprint: fp_a.clone(),
            }],
        }),
        trust: Mutex::new(trust_ab.clone()),
        status: Mutex::new(RemoteStatus::default()),
        match_calls: AtomicUsize::new(0),
        tx: tx.clone(),
    });

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let base_store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = base_store.read_with(&cx, |s, _| s.test_core.clone());
    let client = DaemonClient::new(transport.clone());
    let prepared = AppStore::prepare_initial(client.clone(), temp.path());
    let store = cx.new(|cx| {
        AppStore::from_prepared(
            core,
            client,
            prepared,
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    cx.run_until_parked();
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(fp_a.clone())
    );

    // 1. Revoke/clear path: capture pre-revoke token, then foreground revokes `fp_a`
    //    (bumping shared `clear_seq` and `trust_generation`). A delayed pre-revoke reply
    //    must be discarded, while a subsequent background `REMOTE_DEVICE_MATCHES_CHANGED_EVENT`
    //    must read the updated shared `clear_seq` and apply cleanly.
    let pre_revoke_tok = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    store.update(&mut cx, |s, _| {
        s.clear_remote_device_match_for_device(&fp_a);
        s.apply_remote_trust(trust_b_only.clone(), false);
    });
    let post_revoke_tok = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    assert_eq!(
        post_revoke_tok.clear_seq,
        pre_revoke_tok.clear_seq + 1,
        "device revoke clear must advance shared clear_seq"
    );
    assert_eq!(
        post_revoke_tok.trust_generation,
        pre_revoke_tok.trust_generation + 1,
        "trust update must advance trust_generation"
    );
    assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));

    // Delayed pre-revoke guarded refresh (carrying old trust WITH `fp_a` + higher revision match)
    // must restore neither trust nor device matches.
    store.update(&mut cx, |s, _| {
        s.apply_guarded_remote_refresh(
            pre_revoke_tok,
            Some(trust_ab.clone()),
            Some(RemoteDeviceMatches {
                revision: 9,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_a.clone(),
                }],
            }),
        );
    });
    assert_eq!(
        store.read_with(&cx, |s, _| s
            .remote_trust
            .as_ref()
            .unwrap()
            .devices
            .iter()
            .map(|d| d.fingerprint.clone())
            .collect::<Vec<_>>()),
        vec![fp_b.clone()],
        "delayed pre-revoke guarded refresh must not restore revoked device in trust"
    );
    assert!(
        store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()),
        "delayed pre-revoke guarded refresh must not restore revoked device match"
    );

    // Background event task sees the foreground-incremented shared `clear_seq` and also enforces
    // the shared `min_revision` floor (10) against lower foreground/delayed replies.
    *transport.trust.lock().unwrap() = trust_b_only.clone();
    *transport.matches.lock().unwrap() = RemoteDeviceMatches {
        revision: 10,
        matches: vec![RemoteDeviceMatch {
            computer_id: comp_id.clone(),
            device_fingerprint: fp_b.clone(),
        }],
    };
    let _ = tx.send(ClientEvent {
        name: runner_core::remote::REMOTE_DEVICE_MATCHES_CHANGED_EVENT.into(),
        payload: serde_json::json!({ "revision": 10 }),
    });
    cx.run_until_parked();
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(fp_b.clone()),
        "background task must observe updated shared clear_seq and publish revision 10"
    );

    // After an explicit non-epoch clear, a delayed reply from before the clear (even at rev 10)
    // and a lower-revision reply below shared `min_revision` (9 < 10) are both rejected.
    let pre_clear_tok = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    store.update(&mut cx, |s, _| {
        s.clear_remote_device_matches(false);
    });
    let post_clear_tok = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    assert_eq!(post_clear_tok.clear_seq, pre_clear_tok.clear_seq + 1);
    assert_eq!(
        post_clear_tok.connection_epoch,
        pre_clear_tok.connection_epoch
    );
    store.update(&mut cx, |s, _| {
        s.apply_remote_device_matches(
            pre_clear_tok.connection_epoch,
            pre_clear_tok.clear_seq,
            RemoteDeviceMatches {
                revision: 10,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_b.clone(),
                }],
            },
        );
        s.apply_remote_device_matches(
            post_clear_tok.connection_epoch,
            post_clear_tok.clear_seq,
            RemoteDeviceMatches {
                revision: 9,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_b.clone(),
                }],
            },
        );
    });
    assert!(
        store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()),
        "both pre-clear token and reply below shared min_revision floor must be discarded"
    );

    // Restore current-epoch match at rev 10, then capture a pre-disconnect token.
    store.update(&mut cx, |s, _| {
        s.apply_remote_device_matches(
            post_clear_tok.connection_epoch,
            post_clear_tok.clear_seq,
            RemoteDeviceMatches {
                revision: 10,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_b.clone(),
                }],
            },
        );
    });
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(fp_b.clone())
    );
    let pre_disconnect_tok = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());

    // 2. Emit `daemon/disconnected` -> background task advances shared `connection_epoch` and
    //    `clear_seq`, resets `min_revision` to 0, and clears foreground matches.
    let _ = tx.send(ClientEvent {
        name: "daemon/disconnected".into(),
        payload: serde_json::Value::Null,
    });
    cx.run_until_parked();
    let post_disconnect_tok = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    assert_eq!(
        post_disconnect_tok.connection_epoch,
        pre_disconnect_tok.connection_epoch + 1,
        "daemon/disconnected must advance shared connection_epoch"
    );
    assert_eq!(
        post_disconnect_tok.clear_seq,
        pre_disconnect_tok.clear_seq + 1,
        "daemon/disconnected must advance shared clear_seq"
    );
    assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));

    // Delayed pre-disconnect result (higher revision 50 + stale trust) must be rejected after disconnect.
    store.update(&mut cx, |s, _| {
        s.apply_guarded_remote_refresh(
            pre_disconnect_tok,
            Some(trust_ab.clone()),
            Some(RemoteDeviceMatches {
                revision: 50,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_a.clone(),
                }],
            }),
        );
    });
    assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));
    assert_eq!(
        store.read_with(&cx, |s, _| s
            .remote_trust
            .as_ref()
            .unwrap()
            .devices
            .iter()
            .map(|d| d.fingerprint.clone())
            .collect::<Vec<_>>()),
        vec![fp_b]
    );

    // 3. Emit `daemon/reconnected` with fresh lower revision 1 -> accepted because shared
    //    `min_revision` reset to 0 on epoch advance.
    *transport.trust.lock().unwrap() = trust_c_only;
    *transport.matches.lock().unwrap() = RemoteDeviceMatches {
        revision: 1,
        matches: vec![RemoteDeviceMatch {
            computer_id: comp_id.clone(),
            device_fingerprint: fp_c.clone(),
        }],
    };
    let _ = tx.send(ClientEvent {
        name: "daemon/reconnected".into(),
        payload: serde_json::json!({ "same_daemon": false }),
    });
    cx.run_until_parked();
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(fp_c.clone()),
        "new epoch after reconnect must accept fresh revision 1 below previous epoch's floor 10"
    );

    // Delayed pre-disconnect result arriving AFTER reconnect must still be discarded.
    store.update(&mut cx, |s, _| {
        s.apply_guarded_remote_refresh(
            pre_disconnect_tok,
            Some(trust_ab),
            Some(RemoteDeviceMatches {
                revision: 50,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_a,
                }],
            }),
        );
    });
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(fp_c.clone()),
        "pre-disconnect match reply must remain rejected after reconnect"
    );
    assert_eq!(
        store.read_with(&cx, |s, _| s
            .remote_trust
            .as_ref()
            .unwrap()
            .devices
            .iter()
            .map(|d| d.fingerprint.clone())
            .collect::<Vec<_>>()),
        vec![fp_c]
    );
}

#[test]
fn remote_device_transitions_deduplicate_resets_and_stay_separate_from_persisted_settings_1954() {
    use runner_core::remote::{
        PairedDevice, RemoteDeviceMatch, RemoteDeviceMatches, RemoteState, RemoteStatus,
        RemoteTrust,
    };

    let temp = tempfile::tempdir().unwrap();
    let settings_path = temp.path().join("settings.json");
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());

    let comp_id = "comp-sep".to_owned();
    let fp_initial = "1111 1111 1111 1111 1111".to_owned();
    let fp_post_reset = "2222 2222 2222 2222 2222".to_owned();
    let trust_initial = RemoteTrust {
        fingerprint: Some("aaaa 0000 0000 0000 0001".into()),
        devices: vec![PairedDevice {
            fingerprint: fp_initial.clone(),
            name: "Init".into(),
            public_key: "pub-init".into(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: false,
            connected_route: None,
            kind: runner_core::remote::DeviceKind::Computer,
        }],
        ..Default::default()
    };
    let trust_reset = RemoteTrust {
        fingerprint: Some("bbbb 0000 0000 0000 0002".into()),
        devices: vec![PairedDevice {
            fingerprint: fp_post_reset.clone(),
            name: "PostReset".into(),
            public_key: "pub-post".into(),
            paired_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            connected: false,
            connected_route: None,
            kind: runner_core::remote::DeviceKind::Computer,
        }],
        ..Default::default()
    };

    let initial_settings = store.read_with(&cx, |s, _| s.settings.clone());
    let initial_settings_rev = store.read_with(&cx, |s, _| s.revisions.settings);
    let status_gen_0 = store.read_with(&cx, |s, _| s.remote_status_generation());
    let reset_seq_0 = store.read_with(&cx, |s, _| s.remote_reset_seq());

    // Status and trust transitions advance their generations and warnings without touching settings.
    store.update(&mut cx, |s, _| {
        s.apply_remote_status(
            RemoteStatus {
                state: RemoteState::Enrolling {
                    user_code: "1234".into(),
                    verification_uri: "https://example.invalid".into(),
                    verification_uri_complete: "https://example.invalid/?code=1234".into(),
                    expires_at: chrono::Utc::now(),
                },
                ..Default::default()
            },
            true,
        );
        s.apply_remote_status(
            RemoteStatus {
                state: RemoteState::Connected {
                    since: chrono::Utc::now(),
                },
                ..Default::default()
            },
            true,
        );
        s.apply_remote_trust(trust_initial.clone(), false);
        let tok = s.begin_remote_matches_fetch();
        s.apply_remote_device_matches(
            tok.connection_epoch,
            tok.clear_seq,
            RemoteDeviceMatches {
                revision: 2,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_initial.clone(),
                }],
            },
        );
    });
    store.read_with(&cx, |s, _| {
        assert_eq!(s.remote_status_generation(), status_gen_0 + 2);
        assert!(s.revisions.remote_enrollment > 0);
        assert_eq!(s.remote_device_matches.get(&comp_id), Some(&fp_initial));
        assert_eq!(s.settings, initial_settings);
        assert_eq!(s.revisions.settings, initial_settings_rev);
    });
    assert!(
        !settings_path.exists(),
        "remote status/trust/match transitions must not persist settings.json"
    );

    // Identity reset applies once, clears matches & advances epoch, and deduplicates a repeat
    // notification carrying the same replacement fingerprint without clearing newer matches.
    let first_applied = store.update(&mut cx, |s, cx| {
        s.apply_remote_identity_reset(trust_reset.clone(), cx)
    });
    assert!(first_applied);
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_reset_seq()),
        reset_seq_0 + 1
    );
    assert!(store.read_with(&cx, |s, _| s.remote_device_matches.is_empty()));

    store.update(&mut cx, |s, _| {
        let tok = s.begin_remote_matches_fetch();
        s.apply_remote_device_matches(
            tok.connection_epoch,
            tok.clear_seq,
            RemoteDeviceMatches {
                revision: 1,
                matches: vec![RemoteDeviceMatch {
                    computer_id: comp_id.clone(),
                    device_fingerprint: fp_post_reset.clone(),
                }],
            },
        );
    });
    let duplicate_applied = store.update(&mut cx, |s, cx| {
        s.apply_remote_identity_reset(trust_reset, cx)
    });
    assert!(!duplicate_applied);
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_reset_seq()),
        reset_seq_0 + 1
    );
    assert_eq!(
        store.read_with(&cx, |s, _| s.remote_device_matches.get(&comp_id).cloned()),
        Some(fp_post_reset.clone()),
        "duplicate identity reset with same fingerprint must preserve newer matches"
    );
    assert!(
        !settings_path.exists(),
        "identity reset must stay separate from persisted settings"
    );

    // Persisted settings mutations must not reset or alter remote-device generations/atomics/state.
    let tok_before_settings = store.read_with(&cx, |s, _| s.begin_remote_matches_fetch());
    let status_gen_before_settings = store.read_with(&cx, |s, _| s.remote_status_generation());
    let reset_seq_before_settings = store.read_with(&cx, |s, _| s.remote_reset_seq());
    store.update(&mut cx, |s, cx| {
        assert!(s.update_settings(
            |settings| {
                settings.terminal_font_size = settings.terminal_font_size.saturating_add(1);
                true
            },
            true,
            cx,
        ));
    });
    assert!(settings_path.exists());
    store.read_with(&cx, |s, _| {
        assert_eq!(s.begin_remote_matches_fetch(), tok_before_settings);
        assert_eq!(s.remote_status_generation(), status_gen_before_settings);
        assert_eq!(s.remote_reset_seq(), reset_seq_before_settings);
        assert_eq!(s.remote_device_matches.get(&comp_id), Some(&fp_post_reset));
    });
}
