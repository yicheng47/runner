use std::sync::Arc;

use chrono::Utc;
use gpui::prelude::*;
use gpui::px;
use runner_app::ui::SessionControlKind;
use runner_daemon::model::{Event, EventKind, MissionStatus, SessionStatus};

use super::*;
use crate::surfaces::*;
use crate::*;

struct SuspendedMissionClient {
    base: runner_daemon::daemon::InProcessTransport,
    replay: std::sync::Mutex<Vec<Event>>,
    viewed: std::sync::Mutex<Vec<String>>,
}

impl runner_core::protocol::Transport for SuspendedMissionClient {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError> {
        use runner_core::protocol::{Request, Response};
        match request {
            Request::mission_attach { mission_id } => Ok(Response::mission_attach(
                runner_daemon::ops::mission::mission_get(&self.base.0, &mission_id)
                    .map_err(|error| runner_core::protocol::ClientError::msg(error.to_string())),
            )),
            Request::mission_events_replay { .. } => Ok(Response::mission_events_replay(Ok(self
                .replay
                .lock()
                .unwrap()
                .clone()))),
            Request::remote_follow { .. } => Ok(Response::remote_follow(Ok(()))),
            Request::mark_direct_sessions_viewed { session_ids } => {
                self.viewed.lock().unwrap().extend(session_ids.clone());
                self.base
                    .call(Request::mark_direct_sessions_viewed { session_ids })
            }
            Request::remote_overview { .. } => Ok(Response::remote_overview(Ok(
                runner_core::remote::RemoteOverview(
                    serde_json::from_value(
                        serde_json::json!({"projects":[],"tabs":[],"missions":[],"sessions":{}}),
                    )
                    .unwrap(),
                ),
            ))),
            request => self.base.call(request),
        }
    }

    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.base.subscribe()
    }
}

fn suspended_mission_test() -> (
    tempfile::TempDir,
    gpui::TestAppContext,
    gpui::WindowHandle<NativeRoot>,
    Arc<SuspendedMissionClient>,
) {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let fake = Arc::new(SuspendedMissionClient {
        base: runner_daemon::daemon::InProcessTransport(core.clone()),
        replay: Default::default(),
        viewed: Default::default(),
    });
    let client = runner_core::protocol::DaemonClient::new(fake.clone());
    let clients =
        cx.new(|cx| remote_client::model::ClientState::new(client.clone(), store.downgrade(), cx));
    store.update(&mut cx, |store, _| {
        store.client = client;
        store.remote_clients = clients;
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        for id in ["mission-agent", "mission-shell"] {
            core.sessions
                .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                .unwrap();
            store.bridge.attach(id).unwrap();
        }
    });
    cx.update(|cx| {
        cx.set_global(GlobalNativePaths(NativePaths::new(
            temp.path().into(),
            temp.path().join("logs"),
        )));
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "main".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    cx.simulate_window_resize(host.into(), size(px(1440.), px(900.)));
    cx.run_until_parked();
    store.update(&mut cx, |store, _| {
        store.remote_status = Some(runner_core::remote::RemoteStatus {
            state: runner_core::remote::RemoteState::Paused,
            ..Default::default()
        });
    });
    (temp, cx, host, fake)
}

fn other_computer() -> runner_core::remote::Computer {
    runner_core::remote::Computer {
        id: "host".into(),
        name: "Other computer".into(),
        paired: true,
        online: true,
        ..Default::default()
    }
}

fn local_mission_event(id: &str) -> Event {
    Event {
        id: id.into(),
        ts: Utc::now(),
        crew_id: Some("test-crew".into()),
        mission_id: "test-mission".into(),
        kind: EventKind::Message,
        from: "human".into(),
        to: Default::default(),
        signal_type: None,
        payload: serde_json::json!({"text": id}),
    }
}

#[test]
fn local_mission_resumes_terminals_selection_and_missed_state_after_a_remote_visit() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, host, fake) = suspended_mission_test();
    host.update(&mut cx, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    let layout = host
        .update(&mut cx, |root, window, cx| {
            let layout = root.mission_workspace.update(cx, |workspace, cx| {
                assert!(!workspace.loading);
                assert!(workspace.attached.contains_key("mission-agent"));
                workspace.active_tab = MissionTab::Session("mission-agent".into());
                workspace.open_tabs.retain(|id| id != "mission-shell");
                workspace.layout.drawer.set_height(333.);
                workspace.composer.draft = "Keep this draft".into();
                assert!(workspace.mission_terminal_interactive("mission-agent", cx));
                workspace.layout.serialize().unwrap()
            });
            root.visit_computer(other_computer(), window, cx);
            assert!(!root.mission_workspace.read(cx).active);
            assert!(root.mission_workspace.read(cx).attached.is_empty());
            layout
        })
        .unwrap();
    cx.run_until_parked();
    let missed = local_mission_event("missed-while-remote");
    fake.replay.lock().unwrap().push(missed.clone());
    fake.base.0.events.emit(
        "event/appended",
        &serde_json::json!({"mission_id":"test-mission", "event": missed}),
    );
    fake.base
        .0
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE missions SET title = 'Changed while remote' WHERE id = 'test-mission'",
            [],
        )
        .unwrap();
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert!(root
            .mission_workspace
            .read(cx)
            .feed_projection
            .events
            .is_empty())
    })
    .unwrap();
    host.update(&mut cx, |root, window, cx| {
        root.return_to_this_computer(window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        let workspace = root.mission_workspace.read(cx);
        assert!(workspace.active);
        assert!(workspace.attached.contains_key("mission-agent"));
        assert!(!workspace.attached.contains_key("mission-shell"));
        assert!(workspace.mission_terminal_interactive("mission-agent", cx));
        assert_eq!(
            workspace.active_tab,
            MissionTab::Session("mission-agent".into())
        );
        assert_eq!(workspace.layout.serialize().unwrap(), layout);
        assert_eq!(workspace.composer.draft, "Keep this draft");
        assert_eq!(
            workspace.mission.as_ref().unwrap().title,
            "Changed while remote"
        );
        assert!(workspace
            .feed_projection
            .events
            .iter()
            .any(|event| event.id == "missed-while-remote"));
    })
    .unwrap();
    fake.base.0.events.emit(
        "event/appended",
        &serde_json::json!({"mission_id":"test-mission", "event": local_mission_event("after-return")}),
    );
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert!(root
            .mission_workspace
            .read(cx)
            .feed_projection
            .events
            .iter()
            .any(|event| event.id == "after-return"))
    })
    .unwrap();
}

#[cfg(unix)]
#[test]
fn same_mission_notification_opens_local_window_and_leaves_remote_host_connected() {
    fn wait_app(
        cx: &mut gpui::TestAppContext,
        label: &str,
        mut pred: impl FnMut(&mut gpui::TestAppContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if pred(cx) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {label}"
            );
            std::thread::yield_now();
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, host, fake) = suspended_mission_test();
    host.update(&mut cx, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx)
    })
    .unwrap();
    wait_app(&mut cx, "initial local mission load", |cx| {
        host.read_with(cx, |root, cx| {
            let workspace = root.mission_workspace.read(cx);
            !workspace.loading
                && workspace.mission.is_some()
                && workspace.attached.contains_key("mission-agent")
        })
        .unwrap()
    });
    host.update(&mut cx, |root, window, cx| {
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.active_tab = MissionTab::Session("mission-shell".into());
        });
        root.visit_computer(other_computer(), window, cx)
    })
    .unwrap();
    wait_app(&mut cx, "local mission suspended while remote", |cx| {
        host.read_with(cx, |root, cx| {
            let workspace = root.mission_workspace.read(cx);
            root.remote_client.is_active() && !workspace.active && workspace.attached.is_empty()
        })
        .unwrap()
    });
    fake.viewed.lock().unwrap().clear();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: "mission-agent".into(),
        action_id: None,
    });
    wait_app(
        &mut cx,
        "new local window attached mission-agent and marked it viewed",
        |cx| {
            let local = cx.update(|cx| {
                cx.windows()
                    .into_iter()
                    .filter_map(|handle| handle.downcast::<NativeRoot>())
                    .find(|handle| handle.window_id() != host.window_id())
            });
            local.is_some_and(|local| {
                local
                    .read_with(cx, |root, cx| {
                        let workspace = root.mission_workspace.read(cx);
                        root.remote_client.is_local()
                            && root.route == AppRoute::Mission("test-mission".into())
                            && workspace.active
                            && !workspace.loading
                            && workspace.active_tab == MissionTab::Session("mission-agent".into())
                            && workspace.attached.contains_key("mission-agent")
                            && workspace.mission_terminal_interactive("mission-agent", cx)
                    })
                    .unwrap()
            }) && fake
                .viewed
                .lock()
                .unwrap()
                .iter()
                .any(|id| id == "mission-agent")
        },
    );
    host.read_with(&cx, |root, cx| {
        assert!(root.remote_client.is_active());
        assert!(!root.mission_workspace.read(cx).active);
    })
    .unwrap();
    let local_window = cx.update(|cx| {
        let windows = cx
            .windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<NativeRoot>())
            .collect::<Vec<_>>();
        assert_eq!(windows.len(), 2);
        windows
            .into_iter()
            .find(|handle| handle.window_id() != host.window_id())
            .unwrap()
    });
    assert_ne!(
        local_window
            .read_with(&cx, |root, _| root.window_label.clone())
            .unwrap(),
        host.read_with(&cx, |root, _| root.window_label.clone())
            .unwrap()
    );
    assert!(!fake
        .viewed
        .lock()
        .unwrap()
        .iter()
        .any(|id| id == "mission-shell"));
}

#[test]
fn local_mission_load_finishes_while_remote_and_attaches_only_on_return() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, host, fake) = suspended_mission_test();
    host.update(&mut cx, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx);
        assert!(root.mission_workspace.read(cx).loading);
        root.visit_computer(other_computer(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert!(root.remote_client.is_active());
        let workspace = root.mission_workspace.read(cx);
        assert!(!workspace.active);
        assert!(!workspace.loading);
        assert!(workspace.mission.is_some());
        assert!(workspace.attached.is_empty());
    })
    .unwrap();
    fake.replay
        .lock()
        .unwrap()
        .push(local_mission_event("after-load"));
    host.update(&mut cx, |root, window, cx| {
        root.return_to_this_computer(window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        let workspace = root.mission_workspace.read(cx);
        assert!(workspace.active);
        assert!(!workspace.loading);
        assert!(workspace.attached.contains_key("mission-agent"));
        assert!(workspace.mission_terminal_interactive("mission-agent", cx));
        assert!(workspace
            .feed_projection
            .events
            .iter()
            .any(|event| event.id == "after-load"));
    })
    .unwrap();
}

struct MissionComposerInputTest {
    workspace: Entity<MissionWorkspace>,
    show_feed: bool,
    width: f32,
}

impl gpui::Render for MissionComposerInputTest {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(16. * self.workspace.read(cx).settings(cx).app_zoom));
        let feed = self.show_feed.then(|| {
            self.workspace
                .update(cx, |workspace, cx| workspace.render_mission_feed(cx))
        });
        div()
            .w(px(self.width))
            .h(px(700.))
            .flex()
            .flex_col()
            .children(feed)
            .child(self.workspace.update(cx, |workspace, cx| {
                workspace.render_mission_composer(window, cx)
            }))
            .children(
                self.workspace
                    .update(cx, |workspace, cx| workspace.render_attachment_viewer(cx)),
            )
    }
}

fn mission_workspace_test() -> (
    tempfile::TempDir,
    gpui::TestAppContext,
    gpui::WindowHandle<MissionComposerInputTest>,
    Entity<MissionWorkspace>,
) {
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;
    let temp = tempfile::tempdir().unwrap();
    let env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap()),
        temp.path().to_owned(),
        session::SessionManager::new(
            env.clone(),
            discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        env,
        discovery,
    );
    let mut cx = gpui::TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core,
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    let host = cx.add_window(|window, cx| {
        window.set_rem_size(px(16.));
        let workspace = cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "composer-test".into(),
                gpui::WeakEntity::new_invalid(),
                store,
                window,
                cx,
            );
            workspace.roster = vec![runner_core::protocol::model::SlotWithRole {
                slot: runner_core::protocol::model::Slot {
                    id: "slot".into(),
                    crew_id: "crew".into(),
                    role_id: "role".into(),
                    slot_handle: "reviewer".into(),
                    position: 0,
                    lead: false,
                    runtime_override: None,
                    model_override: None,
                    effort_override: None,
                    codex_speed_override: None,
                    added_at: Utc::now(),
                },
                role: runner_core::protocol::model::Role {
                    id: "role".into(),
                    handle: "reviewer".into(),
                    display_name: "Reviewer".into(),
                    runtime: "codex".into(),
                    command: "codex".into(),
                    args: Vec::new(),
                    working_dir: None,
                    system_prompt: None,
                    env: Default::default(),
                    model: None,
                    effort: None,
                    codex_speed: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                },
            }];
            workspace
                .composer_input
                .read(cx)
                .focus_handle()
                .focus(window, cx);
            workspace
        });
        MissionComposerInputTest {
            workspace,
            show_feed: false,
            width: 600.,
        }
    });
    let workspace = host
        .read_with(&cx, |host, _| host.workspace.clone())
        .unwrap();
    (temp, cx, host, workspace)
}

#[test]
fn composer_tracks_keyboard_and_mouse_caret_moves_and_completes_without_resetting_input() {
    use gpui::{EntityInputHandler, MouseButton, VisualTestContext};
    let (_temp, cx, host, workspace) = mission_workspace_test();
    let input = workspace.read_with(&cx, |workspace, _| workspace.composer_input.clone());
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_input("please check @rev");
    let query = |visual: &VisualTestContext| {
        workspace.read_with(visual, |workspace, _| {
            crate::surfaces::mission_workspace::composer_model::mention_query(&workspace.composer)
                .map(str::to_owned)
        })
    };
    assert_eq!(query(&visual).as_deref(), Some("rev"));
    visual.simulate_keystrokes("left");
    assert_eq!(query(&visual), None);
    visual.simulate_keystrokes("right");
    assert_eq!(query(&visual).as_deref(), Some("rev"));
    visual.simulate_keystrokes("tab");
    input.read_with(&visual, |input, _| {
        assert_eq!(input.text(), "please check @reviewer ");
        assert_eq!(input.caret_offset(), input.text().len());
    });
    assert!(workspace.read_with(&visual, |workspace, _| workspace
        .composer
        .targets
        .is_empty()));
    visual.simulate_keystrokes(if cfg!(any(windows, target_os = "linux")) {
        "ctrl-z"
    } else {
        "cmd-z"
    });
    assert_eq!(
        input.read_with(&visual, |input, _| input.text().to_owned()),
        "please check @rev"
    );
    assert_eq!(query(&visual).as_deref(), Some("rev"));

    let start = visual.update(|window, cx| {
        input.update(cx, |input, cx| {
            input
                .bounds_for_range(0..0, gpui::Bounds::default(), window, cx)
                .unwrap()
                .origin
        })
    });
    visual.simulate_mouse_down(
        start + gpui::point(px(0.), px(4.)),
        MouseButton::Left,
        gpui::Modifiers::none(),
    );
    visual.simulate_mouse_up(
        start + gpui::point(px(0.), px(4.)),
        MouseButton::Left,
        gpui::Modifiers::none(),
    );
    assert_eq!(
        workspace.read_with(&visual, |workspace, _| workspace.composer.caret),
        0
    );
    assert_eq!(query(&visual), None);
    let roster = workspace.update(&mut visual, |workspace, cx| {
        let roster = std::mem::take(&mut workspace.roster);
        workspace.composer = Default::default();
        workspace
            .composer_input
            .update(cx, |input, cx| input.reset("", cx));
        cx.notify();
        roster
    });
    cx.run_until_parked();
    visual.simulate_input("cannot send without a role");
    assert_eq!(
        input.read_with(&visual, |input, _| input.text().to_owned()),
        ""
    );
    workspace.update(&mut visual, |workspace, cx| {
        workspace.roster = roster;
        cx.notify();
    });
    cx.run_until_parked();
    visual.simulate_input("worker joined");
    assert_eq!(
        input.read_with(&visual, |input, _| input.text().to_owned()),
        "worker joined"
    );
}

fn signal(signal_type: &str, payload: serde_json::Value) -> Event {
    Event {
        id: signal_type.into(),
        ts: Utc::now(),
        crew_id: Some("crew".into()),
        mission_id: "mission".into(),
        kind: EventKind::Signal,
        from: match signal_type {
            "ask" => "reviewer",
            "respond" => "human",
            _ => "system",
        }
        .into(),
        to: Default::default(),
        signal_type: Some(runner_daemon::model::SignalType::new(signal_type)),
        payload,
    }
}

#[test]
fn session_status_projection_ignores_legacy_runner_status_rows() {
    let from = |handle: &str, event: Event| Event {
        from: handle.into(),
        ..event
    };
    let events = vec![
        from(
            "coder",
            signal("runner_status", serde_json::json!({ "state": "busy" })),
        ),
        from(
            "reviewer",
            signal("runner_status", serde_json::json!({ "state": "idle" })),
        ),
        from(
            "coder",
            signal("session_status", serde_json::json!({ "state": "idle" })),
        ),
        from(
            "reviewer",
            signal("ask_lead", serde_json::json!({ "state": "busy" })),
        ),
    ];

    let (statuses, observations) = feed_projection::project_session_statuses(&events);

    assert_eq!(
        statuses.get("coder"),
        Some(&runner_daemon::session::manager::SessionActivityState::Idle)
    );
    assert!(!statuses.contains_key("reviewer"));
    assert!(observations.is_empty());
}

#[test]
fn sidebar_and_mission_fills_follow_carbon_and_runner_light() {
    use crate::theme_snapshot::{assert_fill, ThemeGuard};
    use gpui::{TestAppContext, VisualTestContext};

    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;

    let _theme = ThemeGuard::new();
    theme::set_active_variant(theme::ThemeVariant::Carbon);
    let temp = tempfile::tempdir().unwrap();
    let pool = Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap());
    pool.get()
            .unwrap()
            .execute_batch(
                "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('crew', 'Crew', '2026-09-06T00:00:00Z', '2026-09-06T00:00:00Z');
                 INSERT INTO missions (id, crew_id, title, status, started_at)
                 VALUES ('mission', 'crew', 'Original mission', 'running', '2026-09-06T00:00:00Z');",
            )
            .unwrap();
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        pool.clone(),
        temp.path().to_owned(),
        session::SessionManager::new(
            runtime_shell_env.clone(),
            runtime_discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        runtime_shell_env,
        runtime_discovery,
    );

    let mut cx = TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core.clone(),
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings {
                app_theme: theme::ThemeIntent::Dark,
                dark_app_theme: theme::DarkTheme::CatppuccinMocha,
                ..AppSettings::default()
            },
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_global(crate::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
    });
    let bridge = cx.update(|cx| store.read(cx).bridge.clone());
    for id in ["direct", "slot"] {
        let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
            .unwrap();
        let terminal = bridge.attach(id).unwrap();
        terminal.test_feed(1, b"ready");
    }
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "theme-snapshot".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "mission").unwrap());
            workspace.composer.draft = "Ready to review".into();
            workspace
                .composer_input
                .update(cx, |input, cx| input.reset("Ready to review", cx));
        });
        root
    });
    assert_eq!(
        theme::active_variant(),
        theme::ThemeVariant::CatppuccinMocha
    );
    assert_eq!(
        bridge.session("direct").unwrap().palette(),
        runner_terminal::palette::CATPPUCCIN_MOCHA
    );
    assert_eq!(
        bridge.session("slot").unwrap().palette(),
        runner_terminal::palette::CATPPUCCIN_MOCHA
    );
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    for (intent, variant) in [
        (theme::ThemeIntent::Dark, theme::ThemeVariant::Carbon),
        (theme::ThemeIntent::Light, theme::ThemeVariant::RunnerLight),
    ] {
        store.update(&mut cx, |store, cx| {
            store.update_settings(
                |settings| {
                    settings.app_theme = intent;
                    settings.dark_app_theme = theme::DarkTheme::Runner;
                    true
                },
                false,
                cx,
            );
        });
        cx.run_until_parked();
        visual.refresh().unwrap();
        cx.run_until_parked();
        let colors = theme::colors_for(variant);
        assert_eq!(theme::active_variant(), variant);
        assert_fill(&mut visual, "APP_SIDEBAR", colors.sidebar);
        assert_fill(&mut visual, "MISSION_PANEL", None);
        assert_fill(&mut visual, "MISSION_HEADER_ROW", None);
        #[cfg(target_os = "macos")]
        {
            let header = visual.debug_bounds("MISSION_HEADER_ROW").unwrap();
            crate::platform_ui::take_titlebar_actions();
            visual.simulate_mouse_down(
                header.center(),
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
            assert_eq!(
                crate::platform_ui::take_titlebar_actions(),
                [crate::platform_ui::TitlebarAction::Move]
            );
            visual.simulate_mouse_move(
                header.center() + gpui::point(px(4.), px(0.)),
                Some(gpui::MouseButton::Left),
                gpui::Modifiers::default(),
            );
            assert!(crate::platform_ui::take_titlebar_actions().is_empty());
            visual.simulate_mouse_up(
                header.center(),
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
            visual.run_until_parked();
        }

        assert_fill(&mut visual, "MISSION_RAIL_HEADER", None);
        assert_fill(&mut visual, "MISSION_TABS", None);
        assert_fill(&mut visual, "MISSION_ACCENT", colors.accent);
        let palette = app_settings::terminal_palette(&AppSettings::default(), variant);
        assert_eq!(bridge.session("direct").unwrap().palette(), palette);
        assert_eq!(bridge.session("slot").unwrap().palette(), palette);
    }

    let archived_slot = SessionRow {
        live_title: None,
        session: runner_daemon::model::Session {
            id: "archived-slot".into(),
            mission_id: Some("mission".into()),
            role_id: "role".into(),
            slot_id: None,
            cwd: None,
            status: SessionStatus::Stopped,
            pid: None,
            started_at: None,
            stopped_at: None,
        },
        handle: "archived".into(),
        runtime: "codex".into(),
        agent_model: None,
        agent_effort: None,
        role_handle: String::new(),
        lead: false,
        agent_session_key: None,
        execution_target: Default::default(),
        unsupported_launch_definition_version: None,
    };
    {
        let conn = core.db.get().unwrap();
        conn.execute("INSERT INTO sessions(id, status, agent_runtime, archived_at) VALUES ('archived-slot', 'stopped', 'codex', '2026-09-14T00:00:00Z')", []).unwrap();
        runner_daemon::repo::session_attention::record_completion(&conn, "archived-slot", false, 1)
            .unwrap();
    }
    host.update(&mut cx, |root, window, cx| {
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.sessions = vec![archived_slot.clone()];
            workspace.active_tab = MissionTab::Session("archived-slot".into());
            workspace.mission.as_mut().unwrap().archived_at = Some(Utc::now());
            workspace.feed_projection.session_observations.insert(
                "archived".into(),
                runner_daemon::session::status::AgentStatus {
                    lifecycle: runner_daemon::session::status::Lifecycle::Stopped,
                    unread_since: Some(1),
                    ..Default::default()
                },
            );
        });
        window.activate_window();
    })
    .unwrap();
    cx.run_until_parked();
    let mut attention_events = core.events.subscribe();
    for _ in 0..3 {
        host.update(&mut cx, |root, window, cx| {
            assert!(window.is_window_active());
            root.mission_workspace.update(cx, |workspace, cx| {
                drop(workspace.render_mission_terminal_pane(
                    crate::surfaces::front_page::model::MissionMemberDisplay::from(&archived_slot),
                    window,
                    cx,
                ));
                workspace.mark_active_session_viewed(window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
    }
    assert!(runner_daemon::repo::session_attention::any_unread(
        &core.db.get().unwrap(),
        &["archived-slot".into()]
    )
    .unwrap());
    while let Ok(event) = attention_events.try_recv() {
        assert_ne!(event.name, "chat/tab-attention-changed");
    }
    core.db
        .get()
        .unwrap()
        .execute(
            "UPDATE sessions SET archived_at = NULL WHERE id = 'archived-slot'",
            [],
        )
        .unwrap();
    host.update(&mut cx, |root, window, cx| {
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.mission.as_mut().unwrap().archived_at = None;
        });
        root.sync_window_activation(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!runner_daemon::repo::session_attention::any_unread(
        &core.db.get().unwrap(),
        &["archived-slot".into()]
    )
    .unwrap());
}

#[test]
fn permissions_section_reads_the_recorded_mission_start_mode() {
    let goal = signal("mission_goal", serde_json::json!({ "text": "Ship it" }));
    for (recorded, shown) in [
        ("bypass", "bypass"),
        ("auto", "auto"),
        ("role-default", "role default"),
        ("runner-default", "role default"),
    ] {
        let start = signal(
            "mission_start",
            serde_json::json!({ "title": "t", "cwd": null, "permission_mode": recorded }),
        );
        assert_eq!(
            mission_permission_mode_label(&[start, goal.clone()]),
            Some(shown.to_owned()),
            "{recorded}"
        );
    }

    // Pre-feature missions recorded no key: no section.
    let legacy = signal(
        "mission_start",
        serde_json::json!({ "title": "t", "cwd": null }),
    );
    assert_eq!(mission_permission_mode_label(&[legacy, goal.clone()]), None);
    assert_eq!(mission_permission_mode_label(&[goal]), None);
    assert_eq!(mission_permission_mode_label(&[]), None);
}

#[test]
fn slot_overlay_precedence_matches_the_shipped_workspace() {
    assert_eq!(
        resolve_slot_overlay(
            true,
            Some(MissionTransitionKind::Resuming),
            SessionStatus::Stopped,
        ),
        SlotOverlayState::Archiving
    );
    assert_eq!(
        resolve_slot_overlay(
            false,
            Some(MissionTransitionKind::Resuming),
            SessionStatus::Stopped,
        ),
        SlotOverlayState::Resuming
    );
    assert_eq!(
        resolve_slot_overlay(
            false,
            Some(MissionTransitionKind::Starting),
            SessionStatus::Stopped,
        ),
        SlotOverlayState::Starting
    );
    assert_eq!(
        resolve_slot_overlay(false, None, SessionStatus::Crashed),
        SlotOverlayState::Stopped
    );
    assert_eq!(
        resolve_slot_overlay(false, None, SessionStatus::Running),
        SlotOverlayState::None
    );
}

#[test]
fn session_spawn_does_not_replace_an_existing_resume_transition() {
    assert_eq!(
        transition_to_begin_on_spawn(None),
        Some(MissionTransitionKind::Starting)
    );
    assert_eq!(
        transition_to_begin_on_spawn(Some(MissionTransitionKind::Resuming)),
        None
    );
    assert_eq!(
        transition_to_begin_on_spawn(Some(MissionTransitionKind::Starting)),
        None
    );
}

#[test]
fn concurrent_resume_errors_match_the_backend_contract() {
    assert!(is_concurrent_resume_error(
        "session abc is already being resumed"
    ));
    assert!(is_concurrent_resume_error(
        "session abc is already running — attach instead"
    ));
    assert!(!is_concurrent_resume_error("session abc failed to spawn"));
}

#[test]
fn measured_mission_slot_size_wins_over_cache_and_layout_estimate() {
    let cached = CachedTerminalSize {
        measured: (100, 30),
        layout_estimate: (80, 24),
    };
    assert_eq!(
        preferred_terminal_size(Some((120, 40)), Some(cached), (80, 24)),
        (120, 40)
    );
    assert_eq!(
        preferred_terminal_size(None, Some(cached), (80, 24)),
        (100, 30)
    );
    assert_eq!(
        preferred_terminal_size(None, Some(cached), (90, 28)),
        (90, 28)
    );
    assert_eq!(preferred_terminal_size(None, None, (80, 24)), (80, 24));
}

#[test]
fn mission_drawer_is_only_available_on_primary_active_rows() {
    assert!(mission_drawer_available(false, false));
    assert!(!mission_drawer_available(true, false));
    assert!(!mission_drawer_available(false, true));
    assert!(!mission_drawer_available(true, true));
}

#[test]
fn only_the_visible_active_drawer_shell_takes_focus_after_lifecycle_changes() {
    let mut layout = MissionLayout::default();
    layout.drawer.add("one".into());
    layout.drawer.add("two".into());

    assert!(!drawer_session_should_take_focus(&layout, "one"));
    assert!(drawer_session_should_take_focus(&layout, "two"));

    layout.drawer.set_open(false);
    assert!(!drawer_session_should_take_focus(&layout, "two"));
}

#[test]
fn mission_tab_shortcuts_cycle_feed_and_open_slots() {
    let tabs = vec![
        MissionTab::Feed,
        MissionTab::Session("coder".into()),
        MissionTab::Session("reviewer".into()),
    ];
    assert_eq!(
        mission_tab_in_direction(&tabs, &MissionTab::Feed, 1),
        Some(MissionTab::Session("coder".into()))
    );
    assert_eq!(
        mission_tab_in_direction(&tabs, &MissionTab::Feed, -1),
        Some(MissionTab::Session("reviewer".into()))
    );
    assert_eq!(
        mission_tab_in_direction(&tabs, &MissionTab::Session("reviewer".into()), 1),
        Some(MissionTab::Feed)
    );
    assert_eq!(
        mission_tab_in_direction(&tabs, &MissionTab::Session("closed".into()), -1),
        Some(MissionTab::Feed)
    );
}

#[test]
fn selecting_feed_forgets_the_remembered_session_so_reopening_restores_feed() {
    use gpui::{TestAppContext, WeakEntity};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                settings
                    .last_mission_terminal_ids
                    .insert("mission".into(), "coder".into());
                settings
                    .last_mission_terminal_ids
                    .insert("other".into(), "reviewer".into());
                true
            },
            false,
            cx,
        );
    });
    let host = cx.add_window(|_, _| gpui::Empty);
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let visual = &mut visual;
    let workspace = visual.update(|window, cx| {
        cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "feed-memory".into(),
                WeakEntity::new_invalid(),
                store.clone(),
                window,
                cx,
            );
            workspace.mission_id = Some("mission".into());
            workspace.secondary = true;
            workspace
        })
    });
    let remembered = |visual: &mut gpui::VisualTestContext| {
        workspace.read_with(visual, |workspace, cx| {
            workspace.settings(cx).last_mission_terminal_ids.clone()
        })
    };

    workspace.update_in(visual, |workspace, window, cx| {
        workspace.select_mission_feed(window, cx)
    });
    assert_eq!(
        remembered(visual).get("mission").map(String::as_str),
        Some("coder"),
        "a secondary window's feed does not change the primary's memory"
    );

    workspace.update_in(visual, |workspace, window, cx| {
        workspace.secondary = false;
        workspace.select_mission_feed(window, cx)
    });
    assert_eq!(
        remembered(visual),
        [("other".to_owned(), "reviewer".to_owned())].into()
    );
}
#[test]
fn slot_rail_actions_match_status() {
    assert_eq!(
        slot_controls(SessionStatus::Running),
        [SessionControlKind::Stop, SessionControlKind::Restart]
    );
    for status in [SessionStatus::Stopped, SessionStatus::Crashed] {
        assert_eq!(
            slot_controls(status),
            [SessionControlKind::Resume, SessionControlKind::Restart]
        );
    }
}

#[test]
fn sidebar_archiving_shows_the_pill_instead_of_paused_actions() {
    use gpui::{TestAppContext, VisualTestContext};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "archive-progress".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            for session in &mut workspace.sessions {
                session.session.status = SessionStatus::Stopped;
            }
        });
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));

    for tab in [
        MissionTab::Feed,
        MissionTab::Session("mission-agent".into()),
    ] {
        host.update(&mut visual, |root, _, cx| {
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace.active_tab = tab.clone();
                cx.notify();
            });
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_some());
        assert!(visual.debug_bounds("SESSION_ARCHIVING").is_none());

        host.update(&mut visual, |root, _, cx| {
            root.set_sidebar_mission_archiving("other-mission".into(), true, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_some());

        host.update(&mut visual, |root, _, cx| {
            root.set_sidebar_mission_archiving("test-mission".into(), true, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_none());
        assert!(visual.debug_bounds("SESSION_ARCHIVING").is_some());

        host.update(&mut visual, |root, _, cx| {
            root.set_sidebar_mission_archiving("test-mission".into(), false, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_some());
        assert!(visual.debug_bounds("SESSION_ARCHIVING").is_none());
    }
    host.update(&mut visual, |root, window, cx| {
        root.set_sidebar_mission_archiving("test-mission".into(), true, cx);
        root.set_route(AppRoute::RoleDetail("role".into()), cx);
        root.open_mission("test-mission".into(), window, cx);
        assert!(root.mission_workspace.read(cx).archiving);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_none());
    assert!(visual.debug_bounds("SESSION_ARCHIVING").is_some());
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn cached_mission_header_tabs_and_feed_span_the_content_column() {
    use gpui::{TestAppContext, VisualTestContext};
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;

    let temp = tempfile::tempdir().unwrap();
    let pool = Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap());
    pool.get()
        .unwrap()
        .execute_batch(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', '2026-10-09T00:00:00Z', '2026-10-09T00:00:00Z');
             INSERT INTO missions (id, crew_id, title, status, started_at)
             VALUES ('mission', 'crew', '#839 sidebar footer', 'running', '2026-10-09T00:00:00Z');",
        )
        .unwrap();
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        pool,
        temp.path().to_owned(),
        session::SessionManager::new(
            runtime_shell_env.clone(),
            runtime_discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        runtime_shell_env,
        runtime_discovery,
    );
    let mut cx = TestAppContext::single();
    let store = cx.new(|cx| {
        AppStore::new(
            core.clone(),
            None,
            None,
            temp.path().join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    cx.update(|cx| {
        cx.set_global(crate::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "mission-header-layout".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("mission".into());
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.active = true;
            workspace.mission_id = Some("mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "mission").unwrap());
        });
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    for width in [1200., 1600.] {
        visual.simulate_resize(size(px(width), px(900.)));
        cx.run_until_parked();
        let column = visual.debug_bounds("MISSION_CONTENT_COLUMN").unwrap();
        for selector in ["MISSION_HEADER_ROW", "MISSION_TABS", "MISSION_FEED"] {
            let bounds = visual
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing {selector}"));
            assert_eq!(
                (bounds.left(), bounds.size.width),
                (column.left(), column.size.width),
                "{selector} at a {width}px window"
            );
        }
    }

    assert!(visual.debug_bounds("MISSION_NO_EVENTS").is_some());
    assert!(visual.debug_bounds("MISSION_NO_ROLES").is_some());
    assert!(visual.debug_bounds("MISSION_RAIL_NO_ROLES").is_some());
    assert!(visual.debug_bounds("MISSION_RAIL_ADD_ROLE").is_some());
    assert!(visual.debug_bounds("SESSION_ENDED_CARD").is_none());

    let handles = [
        "coder",
        "reviewer-with-a-long-handle",
        "qa-with-a-long-handle",
    ];
    host.update(&mut visual, |root, _, cx| {
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.sessions = handles
                .iter()
                .map(|handle| SessionRow {
                    session: runner_core::protocol::model::Session {
                        id: format!("slot-{handle}"),
                        mission_id: Some("mission".into()),
                        role_id: "role".into(),
                        slot_id: None,
                        cwd: None,
                        status: SessionStatus::Running,
                        pid: None,
                        started_at: None,
                        stopped_at: None,
                    },
                    handle: (*handle).into(),
                    role_handle: String::new(),
                    lead: false,
                    runtime: "codex".into(),
                    agent_model: None,
                    agent_effort: None,
                    live_title: None,
                    agent_session_key: None,
                    execution_target: Default::default(),
                    unsupported_launch_definition_version: None,
                })
                .collect();
            workspace.roster = vec![runner_core::protocol::model::SlotWithRole {
                slot: runner_core::protocol::model::Slot {
                    id: "slot-coder".into(),
                    crew_id: "crew".into(),
                    role_id: "role".into(),
                    slot_handle: "coder".into(),
                    position: 0,
                    lead: false,
                    runtime_override: None,
                    model_override: None,
                    effort_override: None,
                    codex_speed_override: None,
                    added_at: Utc::now(),
                },
                role: runner_core::protocol::model::Role {
                    id: "role".into(),
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: "codex".into(),
                    command: "codex".into(),
                    args: Vec::new(),
                    working_dir: None,
                    system_prompt: None,
                    env: Default::default(),
                    model: None,
                    effort: None,
                    codex_speed: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                },
            }];
            workspace.mission.as_mut().unwrap().goal_override = Some("Ship it".into());
            workspace
                .feed_projection
                .replace_events(vec![signal("mission_start", serde_json::json!({}))]);
            workspace.rebuild_event_projection();
            workspace.open_tabs = handles
                .iter()
                .map(|handle| format!("slot-{handle}"))
                .collect();
            cx.notify();
        });
    })
    .unwrap();
    visual.simulate_resize(size(px(1100.), px(900.)));
    cx.run_until_parked();
    let strip = visual.debug_bounds("MISSION_TABS").unwrap();
    for selector in [
        "MISSION_TAB slot-coder",
        "MISSION_TAB slot-reviewer-with-a-long-handle",
        "MISSION_TAB slot-qa-with-a-long-handle",
    ] {
        let tab = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        assert!(
            tab.left() >= strip.left() && tab.right() <= strip.right(),
            "{selector} {tab:?} escapes the tab strip {strip:?}"
        );
    }
    assert!(visual
        .debug_bounds("MISSION_CARD_LEAD slot-coder")
        .is_none());
    assert!(visual
        .debug_bounds("MISSION_MESSAGE_TARGET coder")
        .is_none());
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.sessions[0].lead = true;
            workspace.roster[0].slot.lead = true;
            workspace.request_remove_role("slot-coder", window, cx);
            assert_eq!(workspace.remove_confirm.as_deref(), Some("slot-coder"));
            workspace.remove_confirm = None;
            cx.notify();
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(visual
        .debug_bounds("MISSION_CARD_LEAD slot-coder")
        .is_none());
    assert!(visual
        .debug_bounds("MISSION_MESSAGE_TARGET coder")
        .is_none());
    host.read_with(&cx, |root, cx| {
        let workspace = root.mission_workspace.read(cx);
        assert_eq!(
            workspace.composer_input.read(cx).placeholder(),
            "Message everyone — @handle to address one"
        );
    })
    .unwrap();
}

struct MissionRailLayoutTest {
    workspace: Entity<MissionWorkspace>,
    width: Option<f32>,
}

#[cfg(unix)]
#[test]
fn mission_rail_scrolls_long_roster_and_goal_above_corner_padding() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let mission = store.read_with(&cx, |store, _| {
        runner_daemon::ops::mission::mission_get(&store.test_core, "test-mission").unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "rail-scroll".into(),
                WeakEntity::new_invalid(),
                store,
                window,
                cx,
            );
            workspace.mission = Some(mission);
            workspace.mission.as_mut().unwrap().goal_override =
                Some("A long goal that must remain reachable in a short window.\n".repeat(40));
            workspace.sessions = (0..20)
                .map(|index| SessionRow {
                    session: runner_core::protocol::model::Session {
                        id: format!("slot-{index}"),
                        mission_id: Some("test-mission".into()),
                        role_id: "test-shell-role".into(),
                        slot_id: None,
                        cwd: None,
                        status: SessionStatus::Stopped,
                        pid: None,
                        started_at: None,
                        stopped_at: None,
                    },
                    handle: format!("worker-{index}"),
                    role_handle: String::new(),
                    lead: index == 0,
                    runtime: "shell".into(),
                    agent_model: None,
                    agent_effort: None,
                    live_title: None,
                    agent_session_key: None,
                    execution_target: Default::default(),
                    unsupported_launch_definition_version: None,
                })
                .collect();
            workspace
        });
        MissionRailLayoutTest {
            workspace,
            width: None,
        }
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(960.), px(300.)));
    visual.run_until_parked();
    let (view, viewport_selector, final_selector) = (
        PanelViewId::Sessions,
        "MISSION_ROLES_SCROLL",
        "MISSION_CARD slot-19",
    );
    host.update(&mut visual, |host, _, cx| {
        host.workspace
            .update(cx, |workspace, _| workspace.rail_surfaces.select(view));
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    let rail = visual.debug_bounds("MISSION_RAIL").unwrap();
    let viewport = visual.debug_bounds(viewport_selector).unwrap();
    let hairline = visual.update(|window, _| runner_app::ui::work_card::island_hairline(window));
    assert_eq!(viewport.bottom(), rail.bottom() - px(8.) - hairline);
    let last = visual.debug_bounds(final_selector).unwrap();
    assert!(
        last.bottom() > viewport.bottom(),
        "{view:?}: {last:?} {viewport:?}"
    );
    visual.simulate_event(ScrollEvent {
        position: viewport.center(),
        delta: ScrollDelta::Lines(point(0., -1000.)),
        ..Default::default()
    });
    visual.run_until_parked();
    let last = visual.debug_bounds(final_selector).unwrap();
    assert!(
        last.top() >= viewport.top() && last.bottom() <= viewport.bottom(),
        "{view:?}: {last:?} {viewport:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_rail_widened_by_an_open_file_lays_the_roster_two_per_row() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let mission = store.read_with(&cx, |store, _| {
        runner_daemon::ops::mission::mission_get(&store.test_core, "test-mission").unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "rail-two-up".into(),
                WeakEntity::new_invalid(),
                store,
                window,
                cx,
            );
            workspace.mission = Some(mission);
            workspace.sessions = (0..3)
                .map(|index| SessionRow {
                    session: runner_core::protocol::model::Session {
                        id: format!("slot-{index}"),
                        mission_id: Some("test-mission".into()),
                        role_id: "test-shell-role".into(),
                        slot_id: None,
                        cwd: None,
                        status: SessionStatus::Stopped,
                        pid: None,
                        started_at: None,
                        stopped_at: None,
                    },
                    handle: format!("worker-{index}"),
                    role_handle: String::new(),
                    lead: index == 0,
                    runtime: "shell".into(),
                    agent_model: None,
                    agent_effort: None,
                    live_title: None,
                    agent_session_key: None,
                    execution_target: Default::default(),
                    unsupported_launch_definition_version: None,
                })
                .collect();
            workspace
        });
        MissionRailLayoutTest {
            workspace,
            width: None,
        }
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(2400.), px(900.)));
    for zoom in [1., 1.1, 1.2, 1.3] {
        for width in [560., 607.3, 640., 680., 733.7] {
            host.update(&mut visual, |host, window, cx| {
                window.set_rem_size(px(16. * zoom));
                host.width = Some(width);
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            let [first, second, third] = [0, 1, 2].map(|index| {
                visual
                    .debug_bounds(format!("MISSION_CARD slot-{index}").leak())
                    .unwrap()
            });
            let rail = visual.debug_bounds("MISSION_RAIL").unwrap();
            let at = format!("zoom {zoom}, width {width}: {first:?} {second:?} {third:?}");
            assert_eq!(first.top(), second.top(), "{at}");
            assert!(second.left() > first.right(), "{at}");
            assert!(second.right() <= rail.right(), "{at}");
            assert!(third.top() > first.bottom(), "{at}");
            assert_eq!(third.left(), first.left(), "{at}");
            assert_eq!(third.size.width, first.size.width, "{at}");
        }
    }
}

fn rail_header_window(
    cx: &mut gpui::TestAppContext,
    temp: &tempfile::TempDir,
) -> (
    Entity<crate::app_store::AppStore>,
    gpui::WindowHandle<MissionRailLayoutTest>,
) {
    let store = crate::app_store::test_lifecycle_store(cx, temp.path());
    store.update(cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE missions SET cwd = '/tmp/panel-mission' WHERE id = 'test-mission'",
                [],
            )
            .unwrap();
    });
    let mission = store.read_with(cx, |store, _| {
        runner_daemon::ops::mission::mission_get(&store.test_core, "test-mission").unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "rail-header".into(),
                WeakEntity::new_invalid(),
                store.clone(),
                window,
                cx,
            );
            workspace.mission = Some(mission);
            workspace
        });
        MissionRailLayoutTest {
            workspace,
            width: None,
        }
    });
    (store, host)
}

#[test]
fn local_missions_keep_separate_rail_surfaces_and_collapse_choices() {
    use crate::surfaces::side_panel::{self, PanelSelection, PanelSurface};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let (store, host) = rail_header_window(&mut cx, &temp);
    let workspace = host
        .read_with(&cx, |host, _| host.workspace.clone())
        .unwrap();
    workspace.update(&mut cx, |workspace, cx| {
        workspace.prepare_mission("first".into());
        workspace.rail_surfaces.select(PanelViewId::Files);
        workspace.set_rail_open(true, cx);

        workspace.prepare_mission("second".into());
        assert_eq!(workspace.rail_surfaces.selection, PanelSelection::default());
        assert!(
            workspace.rail_is_open(cx),
            "a new wide mission defaults open independently"
        );
        workspace.rail_surfaces.select(PanelViewId::Changes);
        workspace.set_rail_open(false, cx);

        workspace.prepare_mission("first".into());
        assert!(workspace.rail_is_open(cx));
        assert_eq!(
            side_panel::shown(
                PanelSurface::Mission,
                workspace.settings(cx),
                &workspace.rail_surfaces.selection
            ),
            Some(PanelViewId::Files)
        );

        workspace.prepare_mission("second".into());
        assert!(!workspace.rail_is_open(cx));
        assert_eq!(
            side_panel::shown(
                PanelSurface::Mission,
                workspace.settings(cx),
                &workspace.rail_surfaces.selection
            ),
            Some(PanelViewId::Changes)
        );

        // Collapsing "second" never mutates future missions (#1403 per-tab isolation).
        workspace.prepare_mission("new".into());
        assert!(workspace.rail_is_open(cx));
        assert_eq!(workspace.rail_surfaces.selection, PanelSelection::default());
        workspace.prepare_mission("second".into());
        workspace.rail_surfaces.select(PanelViewId::Files);
    });
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                settings.files_view = false;
                true
            },
            false,
            cx,
        );
    });
    cx.run_until_parked();
    workspace.update(&mut cx, |workspace, cx| {
        assert_eq!(
            side_panel::shown(
                PanelSurface::Mission,
                workspace.settings(cx),
                &workspace.rail_surfaces.selection
            ),
            Some(PanelViewId::Sessions)
        );
        workspace.prepare_mission("first".into());
        assert_eq!(
            side_panel::shown(
                PanelSurface::Mission,
                workspace.settings(cx),
                &workspace.rail_surfaces.selection
            ),
            Some(PanelViewId::Sessions)
        );
        assert!(
            workspace.rail_is_open(cx),
            "Settings preserves each mission's collapse choice"
        );
    });
}

#[test]
fn mission_rail_toggles_remain_per_mission_without_mutating_settings() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let (store, host) = rail_header_window(&mut cx, &temp);
    let workspace = host
        .read_with(&cx, |host, _| host.workspace.clone())
        .unwrap();
    workspace.update(&mut cx, |workspace, cx| {
        let initial_rev = store.read(cx).revisions.settings;
        workspace.prepare_mission("open".into());
        workspace.set_rail_open(true, cx);
        workspace.prepare_mission("collapsed".into());
        workspace.set_rail_open(false, cx);
        assert_eq!(
            store.read(cx).revisions.settings,
            initial_rev,
            "toggling one mission's rail never mutates global settings"
        );

        workspace.prepare_mission("open".into());
        assert!(workspace.rail_is_open(cx));
        workspace.set_rail_open(false, cx);
        assert!(!workspace.rail_is_open(cx));

        workspace.prepare_mission("fresh".into());
        assert!(
            workspace.rail_is_open(cx),
            "collapsing earlier missions leaves a new mission open"
        );
        workspace.prepare_mission("collapsed".into());
        assert!(!workspace.rail_is_open(cx));
        workspace.set_rail_open(true, cx);
        assert!(workspace.rail_is_open(cx));
    });
}

#[test]
fn mission_terminal_estimates_follow_the_shown_missions_rail() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let (_store, host) = rail_header_window(&mut cx, &temp);
    host.update(&mut cx, |host, window, cx| {
        host.workspace.update(cx, |workspace, cx| {
            workspace.prepare_mission("collapsed".into());
            workspace.set_rail_open(false, cx);
            let collapsed = workspace.estimated_mission_terminal_size(window, cx);
            let collapsed_drawer = workspace.estimated_mission_drawer_terminal_size(window, cx);
            workspace.prepare_mission("open".into());
            workspace.set_rail_open(true, cx);
            let open = workspace.estimated_mission_terminal_size(window, cx);
            let open_drawer = workspace.estimated_mission_drawer_terminal_size(window, cx);
            assert!(open.0 < collapsed.0);
            assert!(open_drawer.0 < collapsed_drawer.0);

            workspace.prepare_mission("collapsed".into());
            assert_eq!(
                workspace.estimated_mission_terminal_size(window, cx),
                collapsed
            );
            assert_eq!(
                workspace.estimated_mission_drawer_terminal_size(window, cx),
                collapsed_drawer
            );
            workspace.set_rail_open(false, cx);
            workspace.prepare_mission("open".into());
            assert_eq!(workspace.estimated_mission_terminal_size(window, cx), open);
            assert_eq!(
                workspace.estimated_mission_drawer_terminal_size(window, cx),
                open_drawer
            );
        });
    })
    .unwrap();
}

#[test]
fn mission_panel_activity_bar_keeps_sessions_first_and_switches_files_and_changes() {
    use crate::surfaces::side_panel::{PanelContext, PanelSubject};
    use crate::theme_snapshot::{assert_fill_color, ThemeGuard};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    let mut cx = TestAppContext::single();
    let (store, host) = rail_header_window(&mut cx, &temp);
    store.update(&mut cx, |store, _| {
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE missions SET files_root = ?1 WHERE id = 'test-mission'",
                [repo.to_string_lossy().as_ref()],
            )
            .unwrap();
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(960.), px(600.)));
    visual.run_until_parked();
    let click = |visual: &mut VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), Modifiers::default());
        visual.run_until_parked();
    };
    // Sessions first and active by default; Files and Changes icons beside it; no `+` or Info.
    let rail = visual.debug_bounds("MISSION_RAIL").unwrap();
    assert!(visual
        .debug_bounds("PANEL_ACTIVITY Sessions active")
        .is_some());
    let sessions = visual.debug_bounds("PANEL_ACTIVITY Sessions").unwrap();
    let files = visual.debug_bounds("PANEL_ACTIVITY Files").unwrap();
    let changes = visual.debug_bounds("PANEL_ACTIVITY Changes").unwrap();
    assert!(
        sessions.left() - rail.left() <= px(16.),
        "{sessions:?} {rail:?}"
    );
    assert_eq!(sessions.size, gpui::size(px(24.), px(24.)));
    assert!(sessions.right() < files.left());
    assert!(files.right() < changes.left());
    assert!(visual.debug_bounds("PANEL_ACTIVITY_BAR Sessions").is_some());
    assert!(visual.debug_bounds("PANEL_ADD_SURFACE").is_none());
    assert!(visual.debug_bounds("PANEL_TAB Info").is_none());
    assert!(visual.debug_bounds("MISSION_ROLES_SCROLL").is_some());
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        visual.refresh().unwrap();
        visual.run_until_parked();
        assert_fill_color(
            &mut visual,
            "PANEL_ACTIVITY Sessions",
            Some(theme::raised()),
        );
        assert_fill_color(&mut visual, "PANEL_ACTIVITY Files", None);
    }

    // One click switches to Files; one click switches to Changes; one click returns to Sessions.
    click(&mut visual, "PANEL_ACTIVITY Files");
    let context = PanelContext {
        subject: PanelSubject::Mission("test-mission".into()),
        surface: crate::surfaces::side_panel::PanelSurface::Mission,
        cwd: Some("/tmp/panel-mission".into()),
        project: None,
        remote: false,
        following: None,
        peer_root: None,
    };
    assert!(visual
        .debug_bounds(format!("FILES_VIEW {context:?}").leak())
        .is_some());
    assert!(visual.debug_bounds("MISSION_ROLES_SCROLL").is_none());
    assert!(visual.debug_bounds("PANEL_ACTIVITY_BAR Files").is_some());
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        visual.refresh().unwrap();
        visual.run_until_parked();
        assert_fill_color(&mut visual, "PANEL_ACTIVITY Sessions", None);
        assert_fill_color(&mut visual, "PANEL_ACTIVITY Files", Some(theme::raised()));
    }

    click(&mut visual, "PANEL_ACTIVITY Changes");
    assert!(visual
        .debug_bounds(format!("CHANGES_VIEW {context:?}").leak())
        .is_some());
    assert!(visual.debug_bounds("PANEL_ACTIVITY_BAR Changes").is_some());

    click(&mut visual, "PANEL_ACTIVITY Sessions");
    assert!(visual.debug_bounds("MISSION_ROLES_SCROLL").is_some());

    // Settings → Side panel turning Files and Changes off leaves Sessions alone.
    click(&mut visual, "PANEL_ACTIVITY Files");
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.files_view = false;
                settings.changes_view = false;
                true
            },
            false,
            cx,
        );
    });
    visual.refresh().unwrap();
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("PANEL_ACTIVITY Sessions active")
        .is_some());
    assert!(visual.debug_bounds("PANEL_ACTIVITY Files").is_none());
    assert!(visual.debug_bounds("PANEL_ACTIVITY Changes").is_none());
    assert!(visual.debug_bounds("MISSION_ROLES_SCROLL").is_some());

    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.files_view = true;
                settings.changes_view = true;
                true
            },
            false,
            cx,
        );
    });
    visual.refresh().unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("PANEL_ACTIVITY Files").is_some());
    assert!(visual.debug_bounds("PANEL_ACTIVITY Changes").is_some());
}

#[test]
fn mission_panel_activity_bar_fits_in_a_narrow_rail_in_both_locales() {
    use crate::i18n::{testing::with_locale, Locale};
    use crate::surfaces::side_panel::PanelViewId;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (_store, host) = rail_header_window(&mut cx, &temp);
            let mut visual = VisualTestContext::from_window(host.into(), &cx);
            visual.simulate_resize(size(px(960.), px(600.)));
            host.update(&mut visual, |host, _, cx| {
                host.workspace.update(cx, |workspace, _| {
                    workspace.rail_surfaces.select(PanelViewId::Files);
                });
                cx.notify();
            })
            .unwrap();
            for width in [crate::app_settings::MISSION_RAIL_DEFAULT, 200.] {
                host.update(&mut visual, |host, _, cx| {
                    host.width = Some(width);
                    cx.notify();
                })
                .unwrap();
                visual.run_until_parked();
                let rail = visual.debug_bounds("MISSION_RAIL").unwrap();
                let sessions = visual.debug_bounds("PANEL_ACTIVITY Sessions").unwrap();
                let files = visual.debug_bounds("PANEL_ACTIVITY Files active").unwrap();
                let changes = visual.debug_bounds("PANEL_ACTIVITY Changes").unwrap();
                let collapse = visual.debug_bounds("PANEL_COLLAPSE").unwrap();
                assert!(sessions.left() >= rail.left(), "{locale:?} {width}");
                assert!(sessions.right() < files.left(), "{locale:?} {width}");
                assert!(files.right() < changes.left(), "{locale:?} {width}");
                assert!(changes.right() <= collapse.left(), "{locale:?} {width}");
                assert!(
                    collapse.right() <= rail.right(),
                    "{locale:?} {width}: {collapse:?} {rail:?}"
                );
                visual.simulate_click(sessions.center(), Modifiers::default());
                visual.run_until_parked();
                assert!(visual.debug_bounds("MISSION_ROLES_SCROLL").is_some());
                let files = visual.debug_bounds("PANEL_ACTIVITY Files").unwrap();
                visual.simulate_click(files.center(), Modifiers::default());
                visual.run_until_parked();
                assert!(visual.debug_bounds("PANEL_ACTIVITY Files active").is_some());
            }
        });
    }
}

impl gpui::Render for MissionRailLayoutTest {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rail = self.workspace.update(cx, |workspace, cx| {
            let layout = match self.width {
                Some(width) => crate::surfaces::side_panel::PanelLayout {
                    width,
                    widened: None,
                    presentation: crate::surfaces::side_panel::PanelPresentation::Docked,
                    reserved_docked_width: 0.,
                },
                None => workspace.rail_layout(cx),
            };
            workspace.render_mission_rail(layout, layout.width, 1., true, window, cx)
        });
        let handle_text = |selector: &'static str, text: &'static str| {
            div()
                .debug_selector(|| selector.into())
                .flex_none()
                .font_family(theme::UI_MONOSPACE_FONT)
                .text_size(theme::text_body())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(text)
        };
        div().size_full().flex().child(rail).child(
            div()
                .flex()
                .flex_col()
                .items_start()
                .child(handle_text(
                    "RAIL_FULL_HANDLE",
                    "@abcdefghijklmnopqrstuvwxyz012345",
                ))
                .child(handle_text("RAIL_VISIBLE_PREFIX", "@a…"))
                .child(handle_text("RAIL_SHORT_HANDLE", "@qa"))
                .child(handle_text("RAIL_SHORT_LEAD_HANDLE", "@dev"))
                .child(handle_text("RAIL_SHORTEST_LEAD_HANDLE", "@a"))
                .child(
                    div()
                        .debug_selector(|| "RAIL_KEY_PREFIX".into())
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_caption())
                        .line_height(gpui::rems(14. / 16.))
                        .child("01…"),
                )
                .child(
                    div()
                        .debug_selector(|| "RAIL_TWO_LINE_KEY".into())
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_caption())
                        .line_height(gpui::rems(14. / 16.))
                        .child("01a119c9\n-4714-70"),
                )
                .child(
                    div()
                        .debug_selector(|| "RAIL_FULL_RUNTIME".into())
                        .flex_none()
                        .text_size(theme::text_meta())
                        .line_height(gpui::rems(14. / 16.))
                        .child("Codex · a-very-long-model-name-that-must-truncate · Extra high"),
                )
                .child(
                    div()
                        .debug_selector(|| "RAIL_TWO_LINE_MISSION_ID".into())
                        .font_family(theme::UI_MONOSPACE_FONT)
                        .text_size(theme::text_meta())
                        .child("01M4CWJGAR56H\nCBK0RNRQS8DV0"),
                ),
        )
    }
}

#[test]
fn mission_rail_long_values_truncate_without_overlapping_fixed_controls() {
    use gpui::{TestAppContext, VisualTestContext};
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;

    let session_key = "01a119c9-4714-7091-8b75-81cec4ff360c";
    for width in [
        app_settings::MISSION_RAIL_MIN,
        208.,
        220.,
        224.,
        225.,
        239.,
        240.,
        app_settings::MISSION_RAIL_DEFAULT,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let pool = Arc::new(db::open_fixture_pool(&temp.path().join("runner.db")).unwrap());
        pool.get()
            .unwrap()
            .execute_batch(
                "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', '2026-10-08T00:00:00Z', '2026-10-08T00:00:00Z');
             INSERT INTO missions (id, crew_id, title, status, started_at)
             VALUES ('mission', 'crew', 'Rail test', 'running', '2026-10-08T00:00:00Z');",
            )
            .unwrap();
        let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
        let runtime_discovery =
            Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
        let core = crate::test_support::core(
            pool,
            temp.path().to_owned(),
            session::SessionManager::new(
                runtime_shell_env.clone(),
                runtime_discovery.clone(),
                Arc::new(session::pty_runtime::PtyRuntime::new()),
            ),
            runtime_shell_env,
            runtime_discovery,
        );
        let mut cx = TestAppContext::single();
        let store = cx.new(|cx| {
            AppStore::new(
                core.clone(),
                None,
                None,
                temp.path().join("settings.json"),
                AppSettings {
                    mission_rail_width: width,
                    ..AppSettings::default()
                },
                None,
                cx,
            )
        });
        let host = cx.add_window(|window, cx| {
            window.set_rem_size(px(16.));
            let workspace = cx.new(|cx| {
                let mut workspace = MissionWorkspace::new(
                    "rail-test".into(),
                    WeakEntity::new_invalid(),
                    store,
                    window,
                    cx,
                );
                workspace.mission =
                    Some(runner_daemon::ops::mission::mission_get(&core, "mission").unwrap());
                workspace.sessions = [
                    ("lead", "abcdefghijklmnopqrstuvwxyz012345", true),
                    ("worker", "abcdefghijklmnopqrstuvwxyz012346", false),
                    ("short", "qa", false),
                ]
                .into_iter()
                .map(|(id, handle, lead)| SessionRow {
                    session: runner_core::protocol::model::Session {
                        id: id.into(),
                        mission_id: Some("mission".into()),
                        role_id: "role".into(),
                        slot_id: None,
                        cwd: None,
                        status: SessionStatus::Running,
                        pid: None,
                        started_at: None,
                        stopped_at: None,
                    },
                    handle: handle.into(),
                    role_handle: "role".into(),
                    lead,
                    runtime: "codex".into(),
                    agent_model: (id != "short")
                        .then(|| "a-very-long-model-name-that-must-truncate".into()),
                    agent_effort: (id != "short").then(|| "xhigh".into()),
                    live_title: None,
                    agent_session_key: (id != "short").then(|| session_key.into()),
                    execution_target: Default::default(),
                    unsupported_launch_definition_version: None,
                })
                .collect();
                workspace.sync_mission_copy_entities(cx);
                assert_eq!(
                    workspace.session_title_tooltip(
                        &crate::surfaces::front_page::model::MissionMemberDisplay::from(
                            &workspace.sessions[0]
                        ),
                        cx
                    ),
                    "@abcdefghijklmnopqrstuvwxyz012345"
                );
                workspace
            });
            MissionRailLayoutTest {
                workspace,
                width: None,
            }
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(960.), px(600.)));
        cx.run_until_parked();
        let full = visual.debug_bounds("RAIL_FULL_HANDLE").unwrap();
        let prefix = visual.debug_bounds("RAIL_VISIBLE_PREFIX").unwrap();
        let full_runtime = visual.debug_bounds("RAIL_FULL_RUNTIME").unwrap();
        for (
            card_selector,
            handle_selector,
            status_selector,
            controls_selector,
            runtime_selector,
            runtime_mark_selector,
            runtime_text_selector,
            key_selector,
        ) in [
            (
                "MISSION_CARD lead",
                "MISSION_CARD_HANDLE lead",
                "MISSION_CARD_STATUS lead",
                "MISSION_CARD_CONTROLS lead",
                "MISSION_CARD_RUNTIME lead",
                "MISSION_CARD_RUNTIME_MARK lead",
                "MISSION_CARD_RUNTIME_TEXT lead",
                "MISSION_CARD_KEY lead",
            ),
            (
                "MISSION_CARD worker",
                "MISSION_CARD_HANDLE worker",
                "MISSION_CARD_STATUS worker",
                "MISSION_CARD_CONTROLS worker",
                "MISSION_CARD_RUNTIME worker",
                "MISSION_CARD_RUNTIME_MARK worker",
                "MISSION_CARD_RUNTIME_TEXT worker",
                "MISSION_CARD_KEY worker",
            ),
        ] {
            let card = visual.debug_bounds(card_selector).unwrap();
            let handle = visual.debug_bounds(handle_selector).unwrap();
            let status = visual.debug_bounds(status_selector).unwrap();
            let controls = visual.debug_bounds(controls_selector).unwrap();
            let runtime = visual.debug_bounds(runtime_selector).unwrap();
            let runtime_mark = visual.debug_bounds(runtime_mark_selector).unwrap();
            let runtime_text = visual.debug_bounds(runtime_text_selector).unwrap();
            let key = visual.debug_bounds(key_selector).unwrap();
            assert!(
                handle.size.width >= prefix.size.width,
                "handle cannot retain its first character at rail width {width}: {handle:?}, prefix {prefix:?}"
            );
            assert!(
                handle.size.width < full.size.width,
                "handle did not truncate at rail width {width}: {handle:?}"
            );
            assert!(
                handle.right() <= controls.left(),
                "handle overlaps controls at rail width {width}"
            );
            assert!(
                status.top() >= handle.bottom(),
                "status should sit below handle at rail width {width}: handle {handle:?}, status {status:?}"
            );
            assert!(
                status.right() <= controls.left(),
                "status overlaps controls at rail width {width}: status {status:?}, controls {controls:?}"
            );
            assert!(
                controls.right() <= card.right(),
                "controls overflow at rail width {width}"
            );
            assert_eq!(
                controls.size.width,
                px(80.),
                "controls shrank at rail width {width}"
            );
            assert!(
                runtime.top() >= status.bottom(),
                "runtime line should sit below header status at rail width {width}: status {status:?}, runtime {runtime:?}"
            );
            assert!(
                runtime.bottom() <= key.top(),
                "runtime line should sit above session_key at rail width {width}: runtime {runtime:?}, key {key:?}"
            );
            assert!(
                runtime.right() <= card.right(),
                "runtime line overflows card at rail width {width}: runtime {runtime:?}, card {card:?}"
            );
            assert_eq!(
                runtime_mark.size,
                size(px(12.), px(12.)),
                "runtime mark should stay 12px at rail width {width}: {runtime_mark:?}"
            );
            assert!(
                runtime_text.size.width < full_runtime.size.width,
                "long runtime line did not truncate at rail width {width}: {runtime_text:?}"
            );
            assert_eq!(
                runtime_text.size.height, full_runtime.size.height,
                "runtime line wrapped to multiple lines at rail width {width}: {runtime_text:?}"
            );
            assert!(
                runtime_text.right() <= card.right(),
                "runtime text overflows card at rail width {width}: {runtime_text:?}, card {card:?}"
            );
            if handle_selector == "MISSION_CARD_HANDLE lead" {
                let avatar = visual.debug_bounds("MISSION_CARD_AVATAR lead").unwrap();
                assert!(
                    avatar.left() >= card.left(),
                    "avatar overflows at rail width {width}"
                );
                assert_eq!(
                    avatar.size.width,
                    px(25.),
                    "avatar shrank at rail width {width}"
                );
                assert!(
                    status.left() >= avatar.right(),
                    "status should sit beside avatar at rail width {width}: avatar {avatar:?}, status {status:?}"
                );
            }
        }
        assert_eq!(
            visual
                .debug_bounds("MISSION_CARD_HANDLE short")
                .unwrap()
                .size
                .width,
            visual.debug_bounds("RAIL_SHORT_HANDLE").unwrap().size.width,
            "short handle changed at rail width {width}"
        );
        for (key_selector, label_selector, copy_selector, card_selector) in [
            (
                "MISSION_CARD_KEY lead",
                "MISSION_CARD_KEY_LABEL lead",
                "MISSION_CARD_KEY_COPY lead",
                "MISSION_CARD lead",
            ),
            (
                "MISSION_CARD_KEY worker",
                "MISSION_CARD_KEY_LABEL worker",
                "MISSION_CARD_KEY_COPY worker",
                "MISSION_CARD worker",
            ),
        ] {
            let key = visual.debug_bounds(key_selector).unwrap();
            assert_eq!(
                key.size.height,
                visual
                    .debug_bounds("RAIL_TWO_LINE_KEY")
                    .unwrap()
                    .size
                    .height,
                "key must use two lines at rail width {width}: {key:?}"
            );
            assert!(
                key.size.width >= visual.debug_bounds("RAIL_KEY_PREFIX").unwrap().size.width,
                "key collapsed to ellipsis only at rail width {width}: {key:?}"
            );
            let label = visual.debug_bounds(label_selector).unwrap();
            let copy = visual.debug_bounds(copy_selector).unwrap();
            let card = visual.debug_bounds(card_selector).unwrap();
            assert_eq!(label.size.width, px(72.));
            assert_eq!(copy.size, size(px(20.), px(20.)));
            assert!(key.right() <= copy.left());
            assert!(copy.right() <= card.right());
            visual.simulate_click(copy.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(session_key.into()),
                "copy lost the full key at rail width {width}"
            );
        }
        assert_eq!(
            visual
                .debug_bounds("MISSION_CARD_KEY short")
                .unwrap()
                .size
                .height,
            px(14.),
            "NULL gained a line at rail width {width}"
        );
        assert_eq!(
            visual
                .debug_bounds("MISSION_CARD short")
                .unwrap()
                .size
                .height,
            px(108.),
            "single-line NULL key card should match the spec's 108 px height at rail width {width}"
        );
        for status in [MissionStatus::Running, MissionStatus::Completed] {
            let (short_handle, reference) = if status == MissionStatus::Running && width < 239. {
                ("a", "RAIL_SHORTEST_LEAD_HANDLE")
            } else {
                ("dev", "RAIL_SHORT_LEAD_HANDLE")
            };
            host.update(&mut visual, |host, _, cx| {
                host.workspace.update(cx, |workspace, _| {
                    workspace.sessions[0].handle = short_handle.into();
                    workspace.mission.as_mut().unwrap().status = status;
                });
                cx.notify();
            })
            .unwrap();
            cx.run_until_parked();
            let handle = visual.debug_bounds("MISSION_CARD_HANDLE lead").unwrap();
            let avatar = visual.debug_bounds("MISSION_CARD_AVATAR lead").unwrap();
            assert!(visual.debug_bounds("MISSION_CARD_LEAD lead").is_none());
            assert_eq!(
                handle.size.width,
                visual.debug_bounds(reference).unwrap().size.width,
                "short lead handle changed at rail width {width}, status {status:?}"
            );
            let expected_gap = if status == MissionStatus::Running && width < 208. {
                2.
            } else {
                8.
            };
            assert_eq!(
                handle.left() - avatar.right(),
                px(expected_gap),
                "short lead avatar gap changed at rail width {width}, status {status:?}"
            );
            assert_eq!(
                visual.debug_bounds("MISSION_CARD_CONTROLS lead").is_some(),
                status == MissionStatus::Running
            );
        }
    }
}

#[test]
fn focused_mission_session_actions_match_the_active_tab_and_status() {
    let session = MissionTab::Session("coder".into());
    assert_eq!(
        focused_slot_action_target(
            &session,
            Some(SessionStatus::Running),
            SessionControlKind::Stop,
        ),
        Some("coder")
    );
    assert_eq!(
        focused_slot_action_target(
            &session,
            Some(SessionStatus::Stopped),
            SessionControlKind::Resume,
        ),
        Some("coder")
    );
    assert_eq!(
        focused_slot_action_target(
            &session,
            Some(SessionStatus::Crashed),
            SessionControlKind::Resume,
        ),
        Some("coder")
    );
    assert_eq!(
        focused_slot_action_target(
            &session,
            Some(SessionStatus::Running),
            SessionControlKind::Resume,
        ),
        None
    );
    assert_eq!(
        focused_slot_action_target(
            &session,
            Some(SessionStatus::Stopped),
            SessionControlKind::Stop,
        ),
        None
    );
    assert_eq!(
        focused_slot_action_target(
            &MissionTab::Feed,
            Some(SessionStatus::Running),
            SessionControlKind::Stop,
        ),
        None
    );
}

#[test]
#[cfg(target_os = "macos")]
fn slot_control_titles_follow_effective_bindings() {
    let mut overrides = keymap::KeymapOverrides::new();
    assert_eq!(
        slot_control_title(SessionControlKind::Stop, &overrides),
        "Stop · ⇧⌘X"
    );
    assert_eq!(
        slot_control_title(SessionControlKind::Resume, &overrides),
        "Resume · ⇧⌘R"
    );

    overrides.insert(
        "stop-session".into(),
        keymap::entry("resume-session").unwrap().default.clone(),
    );
    overrides.insert("resume-session".into(), None);
    assert_eq!(
        slot_control_title(SessionControlKind::Stop, &overrides),
        "Stop · ⇧⌘R"
    );
    assert_eq!(
        slot_control_title(SessionControlKind::Resume, &overrides),
        "Resume"
    );
}

#[test]
fn restart_confirmation_names_other_members() {
    assert_eq!(
        restart_confirm_body("worker"),
        "Its conversation so far is discarded. @worker starts over with a fresh cold-start launch of its role brief, crew rules, and mission goal, and the other members get a note that it starts over."
    );
}

#[test]
fn restarting_preserves_its_transition_and_starting_overlay() {
    assert_eq!(
        transition_to_begin_on_spawn(Some(MissionTransitionKind::Restarting)),
        None
    );
    for status in [SessionStatus::Stopped, SessionStatus::Running] {
        assert_eq!(
            resolve_slot_overlay(false, Some(MissionTransitionKind::Restarting), status),
            SlotOverlayState::Starting
        );
    }
}

#[test]
fn concurrent_restart_errors_match_the_backend_contract() {
    assert!(is_concurrent_resume_error(
        "session_restart: session abc is already being resumed"
    ));
    assert!(!is_concurrent_resume_error(
        "session_restart: mission router is not mounted"
    ));
}

#[test]
fn stop_all_confirm_names_the_slot_count_and_preserves_recovery_copy() {
    assert_eq!(stop_all_title(3), "Stop all 3 running slots?");
    assert_eq!(stop_all_title(2), "Stop all 2 running slots?");
    assert_eq!(stop_all_title(1), "Stop the running slot?");
    assert_eq!(crate::i18n::text(STOP_ALL_BODY), "Every slot's PTY is killed and whatever turn it is on is cut off. The mission stays open; each slot can be resumed with its conversation, or restarted with its brief.");
}

#[test]
fn signal_rows_show_router_and_runner_as_system_without_changing_the_event() {
    for (from, kind, seed, name) in [
        ("router", "mission_warning", "system", "system"),
        ("runner", "mission_warning", "system", "system"),
        ("worker", "mission_warning", "worker", "@worker"),
        ("human", "slot_restarted", "human", "you"),
        ("human", "ask_lead", "human", "@human"),
    ] {
        let mut event = signal(kind, serde_json::json!({"message":"queued"}));
        event.from = from.into();
        let (author_seed, author_name) = mission_signal_author(&event);
        assert_eq!(author_seed, seed);
        assert_eq!(author_name, name);
        assert_eq!(event.from, from);
    }
}

#[test]
fn slot_restarted_feed_row_uses_payload_handle_and_describes_fresh_brief() {
    let event = signal(
        "slot_restarted",
        serde_json::json!({"handle": "worker", "session_id": "sid", "prior_agent_session_key": "old"}),
    );
    assert_eq!(
        slot_restart_signal_summary(&event).as_deref(),
        Some("signal · slot_restarted → @worker · fresh conversation, brief reloaded")
    );
    assert!(slot_restart_signal_summary(&signal("mission_goal", serde_json::json!({}))).is_none());
}
#[test]
fn stopped_slot_copy_agrees_with_live_sibling_count() {
    use crate::surfaces::front_page::model::SlotResumability;
    assert!(
        stopped_slot_description("worker", 1, SlotResumability::Saved)
            .starts_with("@worker's PTY is closed; 1 other slot is still running.")
    );
    assert!(
        stopped_slot_description("worker", 1, SlotResumability::Saved)
            .contains("Resume continues its conversation where it left off.")
    );
    assert!(
        stopped_slot_description("worker", 2, SlotResumability::Saved)
            .starts_with("@worker's PTY is closed; 2 other slots are still running.")
    );

    let fresh_one = stopped_slot_description("worker", 1, SlotResumability::Fresh);
    assert!(fresh_one.starts_with("@worker's PTY is closed; 1 other slot is still running."));
    assert!(
        fresh_one.contains("no saved conversation")
            && fresh_one.contains("fresh agent process")
            && !fresh_one.contains("continues its conversation"),
        "{fresh_one}"
    );
    let fresh_two = stopped_slot_description("worker", 2, SlotResumability::Fresh);
    assert!(fresh_two.starts_with("@worker's PTY is closed; 2 other slots are still running."));

    let unknown_one = stopped_slot_description("worker", 1, SlotResumability::Unknown);
    assert!(unknown_one.starts_with("@worker's PTY is closed; 1 other slot is still running."));
    assert!(
        unknown_one.contains("saved conversation if available")
            && unknown_one.contains("starting fresh")
            && !unknown_one.contains("no saved conversation"),
        "{unknown_one}"
    );
}

#[test]
fn mission_paused_and_stopped_slot_copy_honestly_reflect_resume_support_and_localization() {
    use crate::i18n::{testing::with_locale, Locale};
    use crate::surfaces::front_page::model::{
        MissionMemberDisplay, MissionMemberSession, SlotResumability,
    };
    use runner_core::protocol::runtime::RuntimeCatalogEntry;

    let member = |handle: &str, runtime: &str, key: Option<&str>| MissionMemberDisplay {
        session: MissionMemberSession {
            id: format!("s-{handle}"),
            status: SessionStatus::Stopped,
            cwd: None,
            execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
        },
        handle: handle.into(),
        runtime: runtime.into(),
        agent_model: None,
        agent_effort: None,
        live_title: None,
        agent_session_key: key.map(str::to_owned),
        resumability: if key.is_some() {
            SlotResumability::Saved
        } else {
            SlotResumability::Fresh
        },
        unsupported_launch_definition_version: None,
    };

    let mut non_resumable_catalog =
        RuntimeCatalogEntry::for_runtime(runner_core::runtime::Runtime::Cursor).unwrap();
    non_resumable_catalog.capabilities.supports_resume = false;
    let catalog = vec![non_resumable_catalog];

    let saved_codex = member("coder", "codex", Some("key-1"));
    let unsaved_codex = member("reviewer", "codex", None);
    let unsupported_runtime = member("qa", "cursor", Some("key-ignored"));

    assert_eq!(
        slot_resumability(&saved_codex, &catalog),
        SlotResumability::Saved
    );
    assert_eq!(
        slot_resumability(&unsaved_codex, &catalog),
        SlotResumability::Fresh
    );
    assert_eq!(
        slot_resumability(&unsupported_runtime, &catalog),
        SlotResumability::Fresh
    );

    // Unsupported future launch-definition version stays Unavailable even when a saved key is present (#988 SF-19).
    let future_row = SessionRow {
        session: runner_core::protocol::model::Session {
            id: "s-future".into(),
            mission_id: Some("m".into()),
            role_id: "r".into(),
            slot_id: None,
            cwd: None,
            status: SessionStatus::Stopped,
            pid: None,
            started_at: None,
            stopped_at: None,
        },
        live_title: None,
        handle: "future".into(),
        role_handle: "coder".into(),
        runtime: "codex".into(),
        agent_model: None,
        agent_effort: None,
        lead: false,
        agent_session_key: Some("saved-key-99".into()),
        execution_target: Default::default(),
        unsupported_launch_definition_version: Some(99),
    };
    let future_member = MissionMemberDisplay::from(&future_row);
    assert_eq!(
        future_member.unsupported_launch_definition_version,
        Some(99)
    );
    assert_eq!(future_member.resumability, SlotResumability::Unavailable);
    assert_eq!(
        slot_resumability(&future_member, &catalog),
        SlotResumability::Unavailable
    );
    let unavailable_slot = stopped_slot_description("future", 1, SlotResumability::Unavailable);
    assert!(
        unavailable_slot.contains("newer launch format")
            && !unavailable_slot.contains("continues its conversation"),
        "{unavailable_slot}"
    );
    let all_unavailable =
        mission_paused_description(std::slice::from_ref(&future_member), &catalog);
    assert!(
        all_unavailable.contains("newer launch format"),
        "{all_unavailable}"
    );
    assert!(
        resumable_stopped_session_ids(std::slice::from_ref(&future_member)).is_empty(),
        "all-unsupported mission must not offer header Resume All"
    );
    let mut running_codex = saved_codex.clone();
    running_codex.session.status = SessionStatus::Running;
    assert!(
        resumable_stopped_session_ids(&[running_codex, future_member.clone()]).is_empty(),
        "mission whose only stopped slot is unsupported must not offer header Resume All"
    );
    let mixed_unavailable =
        mission_paused_description(&[saved_codex.clone(), future_member.clone()], &catalog);
    assert!(
        mixed_unavailable.contains("Some slots use a newer launch format"),
        "{mixed_unavailable}"
    );
    assert_eq!(
        resumable_stopped_session_ids(&[saved_codex.clone(), future_member]),
        vec![saved_codex.session.id.clone()],
        "mixed mission Resume All must target only supported stopped slots"
    );

    // Remote Companion members: carry known resumability when the host sends it,
    // render neutral copy when an older host omits `resumable`, and still treat
    // catalog-level `!supports_resume` as Fresh.
    let remote_members = |slots: &[(&str, &str, Option<bool>)]| {
        let mut sessions = std::collections::BTreeMap::new();
        let mut members = Vec::new();
        for &(handle, runtime, resumable) in slots {
            let sid = format!("remote-{handle}");
            members.push(runner_core::companion::Member {
                handle: handle.into(),
                session: sid.clone(),
                lead: false,
            });
            sessions.insert(
                sid,
                runner_core::companion::Session {
                    kind: runner_core::companion::SessionKind::Agent,
                    title: format!("Slot {handle}"),
                    runtime: Some(runtime.into()),
                    role_handle: None,
                    model: None,
                    effort: None,
                    cwd: None,
                    status: runner_core::companion::SessionStatus {
                        status: runner_core::companion::Status::Stopped,
                        reason: None,
                        unread: false,
                        startup_error: None,
                        codex_workspace_error: None,
                        error_acknowledged: false,
                        interrupted_since: None,
                    },
                    checkout: None,
                    resumable,
                    title_pinned: None,
                    default_title: None,
                    execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
                },
            );
        }
        let mission = runner_core::companion::Mission {
            id: "m-remote".into(),
            project: None,
            title: "Remote mission".into(),
            crew: "Trio".into(),
            state: runner_core::companion::MissionState::Running,
            cwd: None,
            checkout: None,
            pinned: false,
            linked_chat: None,
            phase: None,
            removed_handles: Vec::new(),
            members,
            asks: Vec::new(),
            shells: Vec::new(),
        };
        let overview = runner_core::companion::Overview {
            projects: Vec::new(),
            tabs: Vec::new(),
            missions: Vec::new(),
            sessions,
            sidebar: None,
            terminal_palette: None,
        };
        remote::members_from_overview(&mission, &overview)
    };

    let remote_saved = remote_members(&[("coder", "codex", Some(true))]);
    let remote_unknown = remote_members(&[("coder", "codex", None)]);
    let remote_non_resumable_unknown = remote_members(&[("qa", "cursor", None)]);
    let remote_fresh = remote_members(&[("coder", "codex", Some(false))]);
    assert_eq!(
        slot_resumability(&remote_saved[0], &catalog),
        SlotResumability::Saved
    );
    assert_eq!(
        slot_resumability(&remote_unknown[0], &catalog),
        SlotResumability::Unknown
    );
    assert_eq!(
        slot_resumability(&remote_non_resumable_unknown[0], &catalog),
        SlotResumability::Fresh
    );
    assert_eq!(
        slot_resumability(&remote_fresh[0], &catalog),
        SlotResumability::Fresh
    );

    with_locale(Locale::English, || {
        let all_resumable =
            mission_paused_description(std::slice::from_ref(&saved_codex), &catalog);
        assert!(
            all_resumable.contains("pick up the conversation"),
            "{all_resumable}"
        );

        let remote_saved_copy = mission_paused_description(&remote_saved, &catalog);
        assert!(
            remote_saved_copy.contains("pick up the conversation"),
            "{remote_saved_copy}"
        );

        let remote_unknown_copy = mission_paused_description(&remote_unknown, &catalog);
        assert!(
            remote_unknown_copy.contains("continuing saved conversations where available")
                && !remote_unknown_copy.contains("no saved conversations"),
            "{remote_unknown_copy}"
        );

        let none_resumable = mission_paused_description(
            &[unsaved_codex.clone(), unsupported_runtime.clone()],
            &catalog,
        );
        assert!(
            none_resumable.contains("no saved conversations")
                && none_resumable.contains("fresh agent processes")
                && none_resumable.contains("event log is preserved"),
            "{none_resumable}"
        );

        let mixed = mission_paused_description(
            &[saved_codex.clone(), unsupported_runtime.clone()],
            &catalog,
        );
        assert!(
            mixed.contains("continues slots with saved conversations")
                && mixed.contains("fresh agent processes")
                && mixed.contains("event log is preserved"),
            "{mixed}"
        );

        let direct_fresh =
            crate::surfaces::chat_lifecycle::ended_subtitle(SessionStatus::Stopped, false, None);
        assert!(
            direct_fresh.contains("fresh agent process")
                && direct_fresh.contains("no saved conversation"),
            "{direct_fresh}"
        );
    });

    with_locale(Locale::SimplifiedChinese, || {
        let slot_fresh = stopped_slot_description("worker", 1, SlotResumability::Fresh);
        assert!(
            slot_fresh.contains("没有已保存的对话") && slot_fresh.contains("全新的智能体进程"),
            "{slot_fresh}"
        );

        let slot_unknown = stopped_slot_description("worker", 1, SlotResumability::Unknown);
        assert!(
            slot_unknown.contains("若有已保存对话则继续")
                && !slot_unknown.contains("没有已保存的对话"),
            "{slot_unknown}"
        );

        let remote_unknown_copy = mission_paused_description(&remote_unknown, &catalog);
        assert!(
            remote_unknown_copy.contains("若有已保存对话则继续")
                && !remote_unknown_copy.contains("没有已保存的对话"),
            "{remote_unknown_copy}"
        );

        let none_resumable = mission_paused_description(
            &[unsaved_codex.clone(), unsupported_runtime.clone()],
            &catalog,
        );
        assert!(
            none_resumable.contains("没有已保存的对话")
                && none_resumable.contains("全新的智能体进程")
                && none_resumable.contains("事件日志会保留"),
            "{none_resumable}"
        );

        let mixed = mission_paused_description(
            &[saved_codex.clone(), unsupported_runtime.clone()],
            &catalog,
        );
        assert!(
            mixed.contains("已有对话的槽位")
                && mixed.contains("全新的智能体进程")
                && mixed.contains("事件日志会保留"),
            "{mixed}"
        );
    });
}

#[test]
fn completed_and_archived_missions_offer_no_slot_actions() {
    assert!(mission_slot_actions_available(
        Some(MissionStatus::Running),
        false,
        false
    ));
    for status in [
        None,
        Some(MissionStatus::Completed),
        Some(MissionStatus::Aborted),
    ] {
        assert!(!mission_slot_actions_available(status, false, false));
    }
    assert!(!mission_slot_actions_available(
        Some(MissionStatus::Running),
        true,
        false
    ));
    assert!(!mission_slot_actions_available(
        Some(MissionStatus::Running),
        false,
        true
    ));
}

#[test]
fn roster_changes_are_dividers_with_person_attribution() {
    for (kind, verb, action) in [
        ("role_joined", "joined", "added"),
        ("role_removed", "left", "removed"),
    ] {
        let event = signal(kind, serde_json::json!({"handle":"worker-2"}));
        let blocks = crate::surfaces::mission_workspace::feed_model::group_feed_blocks(
            std::slice::from_ref(&event),
            [],
            None,
            None,
        );
        assert!(matches!(blocks.as_slice(), [FeedBlock::Divider(_)]));
        assert!(mission_divider_label(&event)
            .starts_with(&format!("@worker-2 {verb} · {action} by you · ")));
    }
}

#[test]
fn an_interruption_is_a_feed_warning_that_names_the_member() {
    let mut event = signal(
        "session_interrupted",
        serde_json::json!({"at": "2026-11-05T07:50:17Z"}),
    );
    event.from = "coder".into();
    let blocks = crate::surfaces::mission_workspace::feed_model::group_feed_blocks(
        std::slice::from_ref(&event),
        [],
        None,
        None,
    );
    assert!(matches!(blocks.as_slice(), [FeedBlock::Signal(_)]));
    assert_eq!(
        mission_signal_body(&event),
        "Runner restarted while @coder was mid-turn. That turn was lost; message @coder to continue."
    );
}

#[cfg(unix)]
#[test]
fn notification_clicks_select_slot_and_feed_and_visible_slots_stay_silent() {
    use gpui::{SystemNotificationResponse, TestAppContext, VisualTestContext};
    use runner_core::protocol::status::{AgentStatus, HumanInteraction, Lifecycle, WaitReason};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.notifications.missions = crate::app_settings::MissionNotifications {
            question: true,
            input: true,
            idle: true,
            failed: true,
        };
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "main".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.loading = false;
            workspace.active_tab = MissionTab::Feed;
        });
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let change = |cx: &mut TestAppContext, id: &str| {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.session_statuses.insert(
                    "mission-agent".into(),
                    AgentStatus {
                        lifecycle: Lifecycle::Running,
                        observation: runner_core::protocol::status::AgentObservation {
                            interactions: vec![HumanInteraction {
                                id: id.into(),
                                reason: WaitReason::Approval,
                                owners: Vec::new(),
                                since: 1,
                            }],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                );
                store.revisions.activity += 1;
                cx.notify();
            })
        })
    };
    visual.deactivate_window();
    cx.run_until_parked();
    change(&mut cx, "first");
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "mission-agent".into(),
        action_id: None,
    });
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert_eq!(root.route, AppRoute::Mission("test-mission".into()));
        assert_eq!(
            root.mission_workspace.read(cx).active_tab,
            MissionTab::Session("mission-agent".into())
        );
    })
    .unwrap();
    assert!(cx.delivered_system_notifications().is_empty());
    let count = cx.shown_system_notifications().len();
    change(&mut cx, "second");
    assert_eq!(cx.shown_system_notifications().len(), count);
    visual.deactivate_window();
    cx.run_until_parked();
    let events = core.events.clone();
    let ask = crate::notifications::logged_question(&core, "agent");
    let tag = format!("question:{}", ask.id);
    events.emit(
        "event/appended",
        &serde_json::json!({"mission_id":"test-mission", "event":ask, "next_offset":1}),
    );
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: tag.into(),
        action_id: None,
    });
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert_eq!(root.mission_workspace.read(cx).active_tab, MissionTab::Feed);
    })
    .unwrap();
    assert!(cx.delivered_system_notifications().is_empty());
    host.update(&mut visual, |root, _, cx| {
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.active_tab = MissionTab::Session("mission-agent".into());
        });
        store.update(cx, |store, _| {
            store
                .settings
                .last_mission_terminal_ids
                .insert("test-mission".into(), "mission-agent".into());
        });
    })
    .unwrap();
    visual.deactivate_window();
    cx.run_until_parked();
    for activity in [
        runner_core::protocol::mission::MissionActivityState::Busy,
        runner_core::protocol::mission::MissionActivityState::Idle,
    ] {
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.missions[0].activity = Some(activity);
                store.revisions.missions += 1;
                cx.notify();
            })
        });
    }
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(
        cx.delivered_system_notifications()[0].tag.as_ref(),
        "mission:test-mission:idle"
    );
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "mission:test-mission:idle".into(),
        action_id: None,
    });
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert_eq!(root.mission_workspace.read(cx).active_tab, MissionTab::Feed);
        assert!(!store
            .read(cx)
            .settings
            .last_mission_terminal_ids
            .contains_key("test-mission"));
    })
    .unwrap();
    assert!(cx.delivered_system_notifications().is_empty());
    host.update(&mut visual, |root, _, cx| {
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.active_tab = MissionTab::Session("mission-agent".into());
        });
    })
    .unwrap();
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "mission:test-mission:idle".into(),
        action_id: None,
    });
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert_eq!(root.mission_workspace.read(cx).active_tab, MissionTab::Feed);
    })
    .unwrap();
}

#[cfg(unix)]
#[test]
fn asynchronous_slot_removal_withdraws_a_question_when_it_reveals_the_feed() {
    use gpui::{TestAppContext, VisualTestContext};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.settings.notifications.missions = crate::app_settings::MissionNotifications {
            question: true,
            input: true,
            idle: true,
            failed: true,
        };
    });
    cx.update(|cx| {
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "main".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, _| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.loading = false;
            workspace.active_tab = MissionTab::Session("mission-agent".into());
        });
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();
    visual.deactivate_window();
    cx.run_until_parked();
    let ask = crate::notifications::logged_question(&core, "agent");
    let tag = format!("question:{}", ask.id);
    core.events.emit(
        "event/appended",
        &serde_json::json!({"mission_id":"test-mission", "event":ask, "next_offset":1}),
    );
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    visual.update(|window, _| window.activate_window());
    cx.run_until_parked();
    core.db
        .get()
        .unwrap()
        .execute(
            "UPDATE sessions SET archived_at = '2026-10-13T00:00:00Z' WHERE id = 'mission-agent'",
            [],
        )
        .unwrap();
    cx.update(|cx| {
        store.update(cx, |store, cx| {
            store.session_statuses.remove("mission-agent");
            for mission in &mut store.missions {
                mission
                    .session_statuses
                    .retain(|(id, _)| id != "mission-agent");
            }
            store.revisions.activity += 1;
            cx.notify();
        })
    });
    host.read_with(&cx, |root, cx| {
        assert_eq!(
            root.mission_workspace.read(cx).active_tab,
            MissionTab::Session("mission-agent".into())
        )
    })
    .unwrap();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.refresh_open_mission(window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    host.read_with(&cx, |root, cx| {
        assert_eq!(root.mission_workspace.read(cx).active_tab, MissionTab::Feed)
    })
    .unwrap();
    assert!(cx.delivered_system_notifications().is_empty());
    assert!(cx
        .dismissed_system_notifications()
        .iter()
        .any(|dismissed| dismissed.as_ref() == tag));
}

#[cfg(debug_assertions)]
#[test]
fn saved_action_failure_translates_its_wrapper_and_keeps_backend_details_literal() {
    use crate::i18n::{self, Locale};
    i18n::testing::with_locale(Locale::English, || {
        let failure = action_failure(
            i18n::message("action.resume_mission"),
            "backend_error: literal {action} 中文",
        );
        assert_eq!(
            failure.resolve(),
            "Couldn't resume the mission: literal {action} 中文"
        );
        i18n::set_active_locale(Locale::SimplifiedChinese);
        assert_eq!(failure.resolve(), "无法恢复任务：literal {action} 中文");
        i18n::set_active_locale(Locale::English);
        assert_eq!(
            failure.resolve(),
            "Couldn't resume the mission: literal {action} 中文"
        );
    });
}

fn long_feed_events() -> Vec<Event> {
    (0..2000).map(|index| Event {
        id: format!("{index:026}"),
        ts: chrono::DateTime::from_timestamp(1_700_000_000 + index, 0).unwrap(),
        crew_id: Some("crew".into()),
        mission_id: "mission".into(),
        kind: EventKind::Message,
        from: if index % 2 == 0 { "coder" } else { "reviewer" }.into(),
        to: Default::default(),
        signal_type: None,
        payload: serde_json::json!({"text": "A **message** with `inline code`.\n\n- First item\n- Second item\n\n```rust\nlet value = 42;\n```"}),
    }).collect()
}

#[derive(Default)]
struct LocalEventOracle(std::collections::BTreeMap<String, Event>);

impl LocalEventOracle {
    fn record_append(&mut self, event: Event) -> bool {
        if self.0.contains_key(&event.id) {
            return false;
        }
        self.0.insert(event.id.clone(), event);
        true
    }

    fn record_merge(&mut self, incoming: &[Event], prefer_incoming: bool) {
        let mut seen_incoming = HashSet::new();
        for event in incoming {
            if !seen_incoming.insert(event.id.clone()) {
                continue;
            }
            if prefer_incoming {
                self.0.insert(event.id.clone(), event.clone());
            } else {
                self.0
                    .entry(event.id.clone())
                    .or_insert_with(|| event.clone());
            }
        }
    }

    fn events(&self) -> Vec<Event> {
        self.0.values().cloned().collect()
    }
}

pub(super) fn assert_feed_projection(workspace: &MissionWorkspace, expected_events: &[Event]) {
    let remote_generic = workspace
        .presentation
        .remote_for_test()
        .map(|remote| &remote.generic_signals);
    let remote_asks = workspace
        .remote_summary()
        .map(|mission| mission.asks.as_slice())
        .unwrap_or(&[]);
    let image_mode = workspace.feed_image_mode();
    let fresh = feed_projection::FeedProjection::fresh_batch(
        expected_events,
        workspace.roster.iter().map(|m| m.slot.slot_handle.clone()),
        remote_generic,
        remote_asks,
        workspace.goal().as_deref(),
        |item| FeedMarkdown::new_with_images(&message_text(item), image_mode).row_count(),
    );

    let actual_ids: Vec<&str> = workspace
        .feed_projection
        .events
        .iter()
        .map(|event| event.id.as_str())
        .collect();
    let expected_ids: Vec<&str> = expected_events
        .iter()
        .map(|event| event.id.as_str())
        .collect();
    assert_eq!(
        actual_ids, expected_ids,
        "real event IDs in order must match independent expected sequence"
    );
    for (actual, expected) in workspace
        .feed_projection
        .events
        .iter()
        .zip(expected_events.iter())
    {
        assert_eq!(actual.kind, expected.kind, "event {} kind", expected.id);
        assert_eq!(actual.from, expected.from, "event {} from", expected.id);
        assert_eq!(
            actual.signal_type, expected.signal_type,
            "event {} signal_type",
            expected.id
        );
        assert_eq!(
            actual.payload, expected.payload,
            "event {} payload",
            expected.id
        );
    }
    assert_eq!(
        workspace.feed_projection.event_ids.len(),
        workspace.feed_projection.events.len(),
        "real event IDs must have no duplicates"
    );
    assert_eq!(
        workspace.feed_projection.event_ids, fresh.event_ids,
        "real event_ids set must match fresh batch"
    );
    assert_eq!(
        workspace.feed_projection.goal_ids, fresh.goal_ids,
        "synthetic goal_ids set must match fresh batch"
    );
    if let Some(remote) = workspace.presentation.remote_for_test() {
        let host_ids: Vec<&str> = remote
            .feed_ids_for_test()
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(actual_ids, host_ids, "remote feed must preserve host order");
    } else {
        assert!(
            workspace
                .feed_projection
                .events
                .windows(2)
                .all(|pair| pair[0].id < pair[1].id),
            "local real event IDs must be strictly sorted"
        );
    }

    assert_eq!(
        format!("{:?}", workspace.feed_projection.feed_blocks),
        format!("{:?}", fresh.feed_blocks),
        "feed_blocks must match fresh batch"
    );

    let actual_row_keys: Vec<_> = (0..workspace.feed_projection.feed_rows.len())
        .map(|index| workspace.feed_row_key(index))
        .collect();
    let fresh_row_keys: Vec<_> = (0..fresh.feed_rows.len())
        .map(|index| fresh.row_key(index))
        .collect();
    assert_eq!(
        actual_row_keys, fresh_row_keys,
        "feed row keys must match fresh batch"
    );
    assert_eq!(
        workspace.feed_projection.feed_block_starts, fresh.feed_block_starts,
        "feed_block_starts must match fresh batch"
    );
    assert_eq!(
        workspace.feed_list.item_count(),
        workspace.feed_item_count(),
        "feed_list item_count must match feed_item_count"
    );

    assert_eq!(
        workspace.feed_projection.session_statuses, fresh.session_statuses,
        "session activity statuses must match fresh batch"
    );
    assert_eq!(
        workspace.feed_projection.session_observations, fresh.session_observations,
        "session observations must match fresh batch"
    );
    assert_eq!(
        workspace.feed_projection.askers_by_question, fresh.askers_by_question,
        "askers_by_question must match fresh batch"
    );
    assert_eq!(
        workspace.feed_projection.resolved_asks, fresh.resolved_asks,
        "resolved_asks outcomes must match fresh batch"
    );
}

#[test]
fn feed_appends_match_full_projection_and_deduplicate_sorted_insertion() {
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    let mut events = long_feed_events();
    events.truncate(20);
    events[1].from = "coder".into();
    events[2].from = "coder".into();
    events[2].ts = events[1].ts + chrono::Duration::minutes(5);
    events[3].from = "coder".into();
    events[3].ts = events[2].ts + chrono::Duration::seconds(301);
    events[4] = Event {
        id: events[4].id.clone(),
        ..signal("mission_start", serde_json::json!({}))
    };
    events[5] = Event {
        id: events[5].id.clone(),
        ..signal(
            "ask",
            serde_json::json!({"prompt":"Continue?", "choices":["yes","no"]}),
        )
    };
    events[6] = Event {
        id: events[6].id.clone(),
        ..signal("session_status", serde_json::json!({}))
    };
    events[7] = Event {
        id: events[7].id.clone(),
        from: "human".into(),
        ..signal("human_said", serde_json::json!({"text":"hello"}))
    };
    events[8].payload["source_event"] = events[7].id.clone().into();
    events[9] = Event {
        id: events[9].id.clone(),
        from: "human".into(),
        ..signal(
            "respond",
            serde_json::json!({"question_id":events[5].id, "choice":"yes"}),
        )
    };
    events[10].payload["question_id"] = events[5].id.clone().into();
    events[11] = Event {
        id: events[11].id.clone(),
        ..signal("inbox_read", serde_json::json!({}))
    };
    events[12] = Event {
        id: events[12].id.clone(),
        ..signal("ask_human", serde_json::json!({}))
    };
    events[13] = Event {
        id: events[13].id.clone(),
        ..signal("mission_goal", serde_json::json!({"text":"goal"}))
    };
    events[14].to = Some("qa".into()).into();
    events[17].from = "coder".into();
    events[17].to = Some("qa".into()).into();
    events[15] = Event {
        id: events[15].id.clone(),
        ..signal("mission_stopped", serde_json::json!({}))
    };
    workspace.update(&mut cx, |this, _| {
        let mut oracle = LocalEventOracle::default();
        for event in &events {
            assert_eq!(
                this.append_event(event.clone()),
                oracle.record_append(event.clone())
            );
            assert_feed_projection(this, &oracle.events());
        }
        assert!(!this.append_event(events[5].clone()));
        assert!(!oracle.record_append(events[5].clone()));
        assert_feed_projection(this, &oracle.events());
        let mut earlier = events[0].clone();
        earlier.id = "-earlier".into();
        assert!(this.append_event(earlier.clone()));
        assert!(oracle.record_append(earlier));
        assert_feed_projection(this, &oracle.events());
        let mut middle = events[2].clone();
        middle.id.push('a');
        assert!(this.append_event(middle.clone()));
        assert!(oracle.record_append(middle));
        assert_feed_projection(this, &oracle.events());
    });
    host.update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn long_feed_builds_visible_blocks_caches_markdown_and_preserves_scroll_and_selection() {
    use crate::ui::markdown::{Block, Position, HIGHLIGHT_COUNT, PARSE_COUNT};
    use gpui::{ListOffset, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    HIGHLIGHT_COUNT.set(0);
    let initial_events = long_feed_events();
    workspace.update(&mut cx, |this, _| {
        this.feed_projection.replace_events(initial_events.clone());
        this.rebuild_event_projection();
    });
    assert_eq!(
        HIGHLIGHT_COUNT.get(),
        0,
        "initial projection of 2,000 short code blocks must do zero tree-sitter work"
    );
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let initial_highlights = HIGHLIGHT_COUNT.get();
    assert!(
        initial_highlights > 0 && initial_highlights < 50,
        "first draw highlights only visible code blocks, got {initial_highlights}"
    );
    workspace.read_with(&visual, |this, _| {
        assert_feed_projection(this, &initial_events);
        assert!(this.feed_list.is_following_tail());
        assert!(this
            .feed_list
            .bounds_for_item(this.feed_projection.feed_rows.len() - 1)
            .is_some());
        assert!(this.feed_block_builds.get() > 0);
        assert!(this.feed_block_builds.get() < 100);
        let feed_md = this.feed_markdown.borrow();
        let last_md = &feed_md[&this.feed_projection.events[1999].id];
        let Block::Code(last_code) = last_md.page().blocks.last().unwrap() else {
            panic!("last message code block");
        };
        assert!(
            last_code.highlights().is_some(),
            "visible bottom message code block is highlighted"
        );
        let first_md = &feed_md[&this.feed_projection.events[0].id];
        let Block::Code(first_code) = first_md.page().blocks.last().unwrap() else {
            panic!("first message code block");
        };
        assert!(
            first_code.highlights().is_none(),
            "off-screen first message stays unhighlighted until scrolled into view"
        );
    });
    PARSE_COUNT.set(0);
    HIGHLIGHT_COUNT.set(0);
    workspace.update(&mut visual, |this, cx| {
        this.feed_block_builds.set(0);
        cx.notify();
    });
    visual.run_until_parked();
    assert_eq!(PARSE_COUNT.get(), 0);
    assert_eq!(HIGHLIGHT_COUNT.get(), 0);
    visual.simulate_input("typing in a long feed");
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        // Each 5-row message spans two 4-row feed chunks, so ~6 visible chunks
        // build per frame across typing renders instead of the 4,000 total rows.
        let builds = this.feed_block_builds.get();
        assert!(builds < 200, "feed_block_builds={builds}");
        assert_eq!(this.composer.draft, "typing in a long feed");
    });
    assert_eq!(PARSE_COUNT.get(), 0);
    assert_eq!(HIGHLIGHT_COUNT.get(), 0);
    workspace.update(&mut visual, |this, cx| {
        let mut event = this.feed_projection.events.last().unwrap().clone();
        event.id = "2000".into();
        this.append_event(event);
        cx.notify();
    });
    visual.run_until_parked();
    assert!(PARSE_COUNT.get() <= 1);
    HIGHLIGHT_COUNT.set(0);
    workspace.update(&mut visual, |this, cx| {
        assert!(this.feed_list.is_following_tail());
        this.feed_list.scroll_by(px(-40.));
        assert!(this.feed_is_near_bottom());
        let mut event = this.feed_projection.events.last().unwrap().clone();
        event.id = "20001".into();
        this.append_event(event);
        assert!(this.feed_list.is_following_tail());
        this.feed_list.scroll_to(ListOffset {
            item_ix: 1900,
            offset_in_item: px(30.),
        });
        this.feed_selection = Some(FeedSelection {
            event_id: this.feed_projection.events[1900].id.clone(),
            anchor: Position { row: 0, offset: 0 },
            head: Position { row: 0, offset: 3 },
        });
        cx.notify();
    });
    visual.run_until_parked();
    let scrolled_highlights = HIGHLIGHT_COUNT.get();
    assert!(
        scrolled_highlights > 0 && scrolled_highlights < 50,
        "scrolling highlights only newly visible code blocks, got {scrolled_highlights}"
    );
    let top = workspace.read_with(&visual, |this, _| this.feed_list.logical_scroll_top());
    workspace.update(&mut visual, |this, cx| {
        assert!(!this.feed_is_near_bottom());
        let mut event = this.feed_projection.events.last().unwrap().clone();
        event.id = "2001".into();
        this.append_event(event);
        assert!(this.feed_has_new_messages);
        assert_eq!(this.feed_list.logical_scroll_top().item_ix, top.item_ix);
        assert_eq!(
            this.feed_list.logical_scroll_top().offset_in_item,
            top.offset_in_item
        );
        cx.notify();
    });
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!(this.feed_has_new_messages);
        assert_eq!(this.feed_list.logical_scroll_top().item_ix, top.item_ix);
        assert_eq!(
            this.feed_list.logical_scroll_top().offset_in_item,
            top.offset_in_item
        );
    });
    assert!(visual.debug_bounds("mission-feed-new-messages").is_some());
    let pill = visual.debug_bounds("mission-feed-new-messages").unwrap();
    visual.simulate_click(pill.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        assert!(!this.feed_has_new_messages);
        assert!(this.feed_selection.is_some());
        this.feed_list.scroll_to(top);
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        let mut event = this.feed_projection.events.last().unwrap().clone();
        event.id = "20015".into();
        this.append_event(event);
        assert!(this.feed_has_new_messages);
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset {
            item_ix: this.feed_projection.feed_rows.len() - 1,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    visual.run_until_parked();
    let viewport = workspace.read_with(&visual, |this, _| this.feed_list.viewport_bounds());
    for _ in 0..8 {
        visual.simulate_event(gpui::ScrollEvent {
            position: viewport.center(),
            delta: gpui::ScrollDelta::Lines(point(0., -100000.)),
            ..Default::default()
        });
        visual.run_until_parked();
    }
    workspace.update(&mut visual, |this, cx| {
        assert!(!this.feed_has_new_messages);
        assert!(this.feed_list.is_following_tail());
        this.feed_list.scroll_to(top);
        assert_eq!(
            this.feed_selection.as_ref().unwrap().event_id,
            this.feed_projection.events[1900].id
        );
        let mut event = this.feed_projection.events.last().unwrap().clone();
        event.id = "2002".into();
        event.from = "human".into();
        this.append_event(event);
        assert!(this.feed_list.is_following_tail());
        assert!(!this.feed_has_new_messages);
        cx.notify();
    });
    visual.run_until_parked();
    host.update(&mut visual, |_, window, cx| {
        let focus = workspace.read(cx).root_focus.clone();
        focus.focus(window, cx);
    })
    .unwrap();
    visual.dispatch_action(Copy);
    assert_eq!(
        visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("A m")
    );
    workspace.update(&mut visual, |this, cx| {
        let selected = this.feed_selection.as_ref().unwrap().event_id.clone();
        this.feed_projection
            .events
            .retain(|event| event.id != selected);
        this.rebuild_event_projection();
        assert!(this.feed_selection.is_none());
        assert!(!this.feed_markdown.borrow().is_empty());
        this.prepare_mission("another-mission".into());
        assert!(this.feed_markdown.borrow().is_empty());
        assert!(this.feed_projection.event_ids.is_empty());
        assert!(this.feed_selection.is_none());
        assert!(this.feed_list.is_following_tail());
        assert_eq!(this.feed_list.item_count(), 1);
        cx.notify();
    });
    visual.run_until_parked();
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_remeasures_growing_groups_ask_cards_and_text_settings() {
    use gpui::{ListOffset, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        let mut question = signal(
            "ask",
            serde_json::json!({"prompt":"Continue?", "choices":["yes","no"]}),
        );
        question.id = "0000".into();
        this.append_event(question);
        let mut message = long_feed_events().remove(0);
        message.id = "0001".into();
        message.payload["text"] = "A tall group.\n\n".repeat(100).into();
        this.append_event(message);
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        assert!(this.feed_list.bounds_for_item(0).is_some());
        assert!(this.feed_list.bounds_for_item(1).is_some());
        this.feed_list.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(25.),
        });
        let mut message = this.feed_projection.events.last().unwrap().clone();
        message.id = "0002".into();
        // Appending to a group leaves its existing presentation rows measured and anchored.
        message.payload["text"] = "More text.\n\n".repeat(100).into();
        this.feed_list.pause_following_tail();
        let top = this.feed_list.logical_scroll_top();
        this.append_event(message);
        assert!(this.feed_list.bounds_for_item(1).is_some());
        assert_eq!(
            this.feed_list.logical_scroll_top().offset_in_item,
            top.offset_in_item
        );
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    let ask_height = workspace.read_with(&visual, |this, _| {
        this.feed_list.bounds_for_item(0).unwrap().size.height
    });
    workspace.update(&mut visual, |this, cx| {
        let mut answer = signal(
            "respond",
            serde_json::json!({"question_id":"0000", "choice":"yes"}),
        );
        answer.id = "0003".into();
        this.append_event(answer);
        this.feed_list.scroll_to(ListOffset::default());
        assert!(this.feed_list.bounds_for_item(0).is_none());
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        assert!(this.feed_list.bounds_for_item(0).unwrap().size.height < ask_height);
        assert!(matches!(this.feed_projection.resolved_asks.get("0000"),Some(runner_core::model::QuestionOutcome::Answered{choice,..}) if choice=="yes"));
        this.pending_ask_choices.insert("0000".into(), "yes".into());
        this.invalidate_feed_ask("0000");
        assert!(this.feed_list.bounds_for_item(0).is_none());
        cx.notify();
    });
    visual.run_until_parked();
    let before_zoom = workspace.read_with(&visual, |this, _| {
        this.feed_list.bounds_for_item(0).unwrap().size.height
    });
    workspace.update(&mut visual, |this, cx| {
        this.update_app_settings(cx, false, |settings| {
            settings.app_zoom = 1.5;
            true
        });
    });
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!(this.feed_list.bounds_for_item(0).unwrap().size.height > before_zoom);
    });
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn tab_from_feed_and_shift_tab_from_composer_reach_question_actions() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, host, fake) = suspended_mission_test();
    let mut ask = signal("ask", serde_json::json!({"prompt": "Continue?"}));
    ask.mission_id = "test-mission".into();
    ask.from = "agent".into();
    fake.replay.lock().unwrap().push(ask);
    let workspace = host
        .update(&mut cx, |root, window, cx| {
            root.open_mission("test-mission".into(), window, cx);
            root.mission_workspace.clone()
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(930.), px(800.)));
    visual.simulate_accessibility_activation();
    visual.run_until_parked();
    let (feed, composer, dismiss) = workspace.read_with(&visual, |ws, cx| {
        assert_eq!(ws.active_tab, MissionTab::Feed);
        (
            ws.root_focus.clone(),
            ws.composer_input.read(cx).focus_handle(),
            ws.question_focus.borrow()["ask"].clone(),
        )
    });
    visual.update(|window, cx| composer.focus(window, cx));
    let bounds = visual.debug_bounds("MISSION_FEED").unwrap();
    visual.simulate_click(
        bounds.origin + gpui::point(px(12.), px(12.)),
        gpui::Modifiers::default(),
    );
    visual.update(|window, _| assert!(feed.is_focused(window)));
    for (key, expected) in [
        ("tab", &dismiss),
        ("tab", &composer),
        ("shift-tab", &dismiss),
    ] {
        visual.simulate_keystrokes(key);
        visual.run_until_parked();
        visual.update(|window, _| assert!(expected.is_focused(window), "{key}"));
    }
    let tree: serde_json::Value = serde_json::from_str(
        &visual
            .update(|window, _| window.debug_a11y_tree_json())
            .unwrap(),
    )
    .unwrap();
    let aria = &tree["nodes"][tree["gpui_focus"].as_str().unwrap()]["aria"];
    assert_eq!(aria["role"], "Button");
    assert_eq!(aria["label"], crate::i18n::text("mission.question_dismiss"));
    assert_eq!(
        aria["description"],
        crate::i18n::text("mission.question_dismiss_hint")
    );
    assert!(aria["on_action"]
        .as_array()
        .unwrap()
        .iter()
        .any(|action| action == "Click"));
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn replacement_header_navigates_by_keyboard_to_an_answered_question_in_read_only_feed() {
    use serde_json::json;
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        let mut events = long_feed_events();
        events.truncate(50);
        let original = signal("ask", json!({"prompt":"Original?"}));
        let mut replacement = signal(
            "ask",
            json!({
                "prompt":"Replacement?", "replaces":original.id, "reason":"changed"
            }),
        );
        replacement.id = "new".into();
        events.insert(0, original);
        events.insert(26, replacement);
        events.insert(
            27,
            signal("respond", json!({"question_id":"new","choice":"yes"})),
        );
        this.secondary = true;
        this.feed_projection.replace_events(events);
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        host.width = 360.;
        cx.notify();
    })
    .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    for key in ["enter", "space"] {
        workspace.update(&mut visual, |this, cx| {
            this.feed_list.scroll_to(gpui::ListOffset::default());
            cx.notify();
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            let focus = workspace.read(cx).question_focus.borrow()["ask"].clone();
            focus.focus(window, cx);
        });
        visual.simulate_keystrokes(key);
        visual.run_until_parked();
        workspace.read_with(&visual, |this, _| {
            assert_eq!(
                this.feed_list.logical_scroll_top().item_ix,
                this.feed_projection.feed_block_starts[26]
            );
        });
    }
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn empty_feed_panel_fills_remaining_space_and_shrinks_for_new_content() {
    use gpui::VisualTestContext;
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        this.roster.clear();
        this.mission = Some(runner_core::protocol::model::Mission {
            id: "mission".into(),
            crew_id: Some("crew".into()),
            title: "empty".into(),
            project_id: None,
            goal_override: None,
            cwd: None,
            pinned_at: None,
            status: MissionStatus::Running,
            started_at: Utc::now(),
            stopped_at: None,
            archived_at: None,
            linked_chat: None,
        });
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let before = visual.debug_bounds("MISSION_NO_ROLES").unwrap();
    let viewport = workspace.read_with(&visual, |this, _| this.feed_list.viewport_bounds());
    assert_eq!(before.bottom(), viewport.bottom() - px(24.));
    assert!(before.size.height > px(220.));
    workspace.update(&mut visual, |this, cx| {
        this.append_event(long_feed_events().remove(0));
        cx.notify();
    });
    visual.run_until_parked();
    let after = visual.debug_bounds("MISSION_NO_ROLES").unwrap();
    assert!(after.size.height < before.size.height);
    assert_eq!(after.bottom(), viewport.bottom() - px(24.));
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_wheel_reaches_unmeasured_history_and_preserves_horizontal_padding() {
    use gpui::VisualTestContext;
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        this.feed_projection.replace_events(long_feed_events());
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let (initial_top, viewport) = workspace.read_with(&visual, |this, _| {
        (
            this.feed_list.logical_scroll_top().item_ix,
            this.feed_list.viewport_bounds(),
        )
    });
    assert_eq!(viewport.left(), px(24.));
    assert_eq!(viewport.right(), px(576.));
    let group = visual
        .debug_bounds("MISSION_MESSAGE_GROUP 00000000000000000000001999")
        .unwrap();
    assert_eq!(group.left(), viewport.left());
    assert_eq!(group.size.width, viewport.size.width);
    for _ in 0..60 {
        visual.simulate_event(gpui::ScrollEvent {
            position: viewport.center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(100.))),
            ..Default::default()
        });
        visual.run_until_parked();
    }
    workspace.read_with(&visual, |this, _| {
        let top = this.feed_list.logical_scroll_top().item_ix;
        assert!(
            top + 10 < initial_top,
            "wheel scrolling stuck at {top} after starting at {initial_top}"
        );
        let (event_id, _) = this.feed_row_key(top).unwrap();
        assert!(this.feed_markdown.borrow().contains_key(event_id));
    });
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_near_bottom_boundary_includes_vertical_padding_and_zoom() {
    use gpui::VisualTestContext;
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        this.feed_projection.replace_events(long_feed_events());
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    for (index, zoom) in [1., 1.5].into_iter().enumerate() {
        workspace.update(&mut visual, |this, cx| {
            this.update_app_settings(cx, false, |settings| {
                settings.app_zoom = zoom;
                true
            });
            this.scroll_feed_to_bottom();
            cx.notify();
        });
        visual.run_until_parked();
        workspace.update(&mut visual, |this, cx| {
            this.feed_list.scroll_by(px(-100.));
            assert!(
                !this.feed_is_near_bottom(),
                "100px from bottom at zoom {zoom}"
            );
            let top = this.feed_list.logical_scroll_top();
            let mut event = this.feed_projection.events.last().unwrap().clone();
            event.id = format!("{:026}", 2000 + index * 2);
            this.append_event(event);
            assert!(this.feed_has_new_messages);
            assert!(!this.feed_list.is_following_tail());
            assert_eq!(this.feed_list.logical_scroll_top().item_ix, top.item_ix);
            assert_eq!(
                this.feed_list.logical_scroll_top().offset_in_item,
                top.offset_in_item
            );
            cx.notify();
        });
        visual.run_until_parked();
        workspace.update(&mut visual, |this, cx| {
            assert!(this.feed_has_new_messages);
            this.scroll_feed_to_bottom();
            cx.notify();
        });
        visual.run_until_parked();
        workspace.update(&mut visual, |this, cx| {
            this.feed_list.scroll_by(px(-40.));
            assert!(
                this.feed_is_near_bottom(),
                "40px from bottom at zoom {zoom}"
            );
            let mut event = this.feed_projection.events.last().unwrap().clone();
            event.id = format!("{:026}", 2001 + index * 2);
            this.append_event(event);
            assert!(!this.feed_has_new_messages);
            assert!(this.feed_list.is_following_tail());
            cx.notify();
        });
        visual.run_until_parked();
    }
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn long_feed_same_author_group_builds_only_visible_messages() {
    use crate::ui::markdown::{PARSE_COUNT, RENDER_COUNT};
    use gpui::{ListOffset, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        this.feed_projection.replace_events(
            long_feed_events()
                .into_iter()
                .map(|mut event| {
                    event.from = "coder".into();
                    event
                })
                .collect(),
        );
        this.rebuild_event_projection();
        assert_eq!(this.feed_projection.feed_blocks.len(), 1);
        assert_eq!(this.feed_projection.feed_rows.len(), 4000);
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    PARSE_COUNT.set(0);
    RENDER_COUNT.set(0);
    workspace.update(&mut visual, |this, cx| {
        this.feed_block_builds.set(0);
        cx.notify();
    });
    visual.run_until_parked();
    visual.simulate_input("x");
    visual.run_until_parked();
    assert_eq!(PARSE_COUNT.get(), 0);
    assert!(
        RENDER_COUNT.get() < 100,
        "built {} markdown blocks",
        RENDER_COUNT.get()
    );
    workspace.update(&mut visual, |this, cx| {
        assert!(this.feed_block_builds.get() < 100);
        this.feed_list.scroll_to(ListOffset {
            item_ix: 1000,
            offset_in_item: px(15.),
        });
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        let top = this.feed_list.logical_scroll_top();
        let mut event = this.feed_projection.events.last().unwrap().clone();
        event.id = format!("{:026}", 2000);
        this.append_event(event);
        assert_eq!(this.feed_projection.feed_blocks.len(), 1);
        assert_eq!(this.feed_projection.feed_rows.len(), 4002);
        assert_eq!(this.feed_list.logical_scroll_top().item_ix, top.item_ix);
        assert_eq!(
            this.feed_list.logical_scroll_top().offset_in_item,
            top.offset_in_item
        );
        assert!(this.feed_has_new_messages);
        cx.notify();
    });
    visual.run_until_parked();
    assert_eq!(PARSE_COUNT.get(), 1);
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn long_feed_single_post_builds_visible_sections_and_keeps_selection_offsets() {
    use crate::ui::markdown::{Position, PARSE_COUNT, RENDER_COUNT};
    use gpui::{ListOffset, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        let mut event = long_feed_events().remove(0);
        event.payload["text"] = (0..2000)
            .map(|i| format!("Paragraph {i}.\n\n"))
            .collect::<String>()
            .into();
        this.feed_projection.replace_events(vec![event]);
        this.rebuild_event_projection();
        assert_eq!(this.feed_projection.feed_blocks.len(), 1);
        assert_eq!(this.feed_projection.feed_rows.len(), 500);
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    PARSE_COUNT.set(0);
    RENDER_COUNT.set(0);
    visual.simulate_input("x");
    visual.run_until_parked();
    assert_eq!(PARSE_COUNT.get(), 0);
    assert!(
        RENDER_COUNT.get() < 100,
        "built {} markdown blocks",
        RENDER_COUNT.get()
    );
    workspace.update(&mut visual, |this, cx| {
        this.feed_selection = Some(FeedSelection {
            event_id: this.feed_projection.events[0].id.clone(),
            anchor: Position {
                row: 1996,
                offset: 0,
            },
            head: Position {
                row: 1997,
                offset: 15,
            },
        });
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset {
            item_ix: 499,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    visual.run_until_parked();
    host.update(&mut visual, |_, window, cx| {
        let focus = workspace.read(cx).root_focus.clone();
        focus.focus(window, cx);
    })
    .unwrap();
    visual.dispatch_action(Copy);
    assert_eq!(
        visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Paragraph 1996.\nParagraph 1997.")
    );
    workspace.update(&mut visual, |this, _| {
        this.feed_list.pause_following_tail();
        let top = this.feed_list.logical_scroll_top();
        this.rebuild_event_projection();
        assert_eq!(this.feed_list.logical_scroll_top().item_ix, top.item_ix);
        assert!(this.feed_selection.is_some());
    });
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_message_and_section_continuations_align_at_non_default_zoom() {
    use gpui::{ListOffset, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, cx| {
        this.update_app_settings(cx, false, |settings| {
            settings.app_zoom = 1.5;
            true
        });
        let mut events = long_feed_events();
        events.truncate(2);
        events[0].payload["text"] = "First message.".into();
        events[1].from = events[0].from.clone();
        events[1].payload["text"] = "Continuation paragraph.\n\n".repeat(20).into();
        this.feed_projection.replace_events(events);
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    let header = visual
        .debug_bounds("MISSION_MESSAGE_BODY 00000000000000000000000000 0")
        .unwrap();
    for selector in [
        "MISSION_MESSAGE_BODY 00000000000000000000000001 0",
        "MISSION_MESSAGE_BODY 00000000000000000000000001 1",
    ] {
        let continuation = visual.debug_bounds(selector).unwrap();
        assert_eq!(continuation.left(), header.left());
        assert_eq!(continuation.size.width, header.size.width);
    }
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn long_feed_multiline_paragraph_and_table_build_only_visible_lines_and_cells() {
    use crate::ui::markdown::{Position, LINE_COUNT, PARSE_COUNT};
    use gpui::{ListOffset, VisualTestContext};
    for table in [false, true] {
        let (_temp, mut cx, host, workspace) = mission_workspace_test();
        workspace.update(&mut cx, |this, _| {
            let mut event = long_feed_events().remove(0);
            event.payload["text"] = if table {
                format!(
                    "| Left | Right |\n| --- | --- |\n{}",
                    (0..2000)
                        .map(|i| format!("| L{i} | R{i} |\n"))
                        .collect::<String>()
                )
            } else {
                (0..2000)
                    .map(|i| format!("Line {i}.\n"))
                    .collect::<String>()
            }
            .into();
            this.feed_projection.replace_events(vec![event]);
            this.rebuild_event_projection();
            assert_eq!(this.feed_projection.feed_blocks.len(), 1);
            assert!(this.feed_projection.feed_rows.len() >= 500);
        });
        host.update(&mut cx, |host, _, cx| {
            host.show_feed = true;
            cx.notify();
        })
        .unwrap();
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.run_until_parked();
        PARSE_COUNT.set(0);
        LINE_COUNT.set(0);
        visual.simulate_input("x");
        visual.run_until_parked();
        assert_eq!(PARSE_COUNT.get(), 0);
        assert!(
            LINE_COUNT.get() > 0 && LINE_COUNT.get() < 200,
            "table={table}: built {} lines/cells",
            LINE_COUNT.get()
        );
        workspace.update(&mut visual, |this, cx| {
            this.feed_selection = Some(FeedSelection {
                event_id: this.feed_projection.events[0].id.clone(),
                anchor: if table {
                    Position {
                        row: 2000,
                        offset: 0,
                    }
                } else {
                    Position {
                        row: 1998,
                        offset: 0,
                    }
                },
                head: if table {
                    Position {
                        row: 2000,
                        offset: 11,
                    }
                } else {
                    Position {
                        row: 1999,
                        offset: 10,
                    }
                },
            });
            this.feed_list.scroll_to(ListOffset::default());
            cx.notify();
        });
        visual.run_until_parked();
        workspace.update(&mut visual, |this, cx| {
            this.scroll_feed_to_bottom();
            cx.notify();
        });
        visual.run_until_parked();
        host.update(&mut visual, |_, window, cx| {
            let focus = workspace.read(cx).root_focus.clone();
            focus.focus(window, cx);
        })
        .unwrap();
        PARSE_COUNT.set(0);
        visual.dispatch_action(Copy);
        assert_eq!(PARSE_COUNT.get(), 0, "copy reads cached FeedMarkdown");
        assert_eq!(
            visual
                .read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(if table {
                "L1999\tR1999"
            } else {
                "Line 1998.\nLine 1999."
            })
        );
        if table {
            host.update(&mut visual, |host, _, cx| {
                host.width = 300.;
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            let viewport = workspace.read_with(&visual, |this, _| this.feed_list.viewport_bounds());
            let last = visual
                .debug_bounds("COMPACT_MD_TABLE_ROW 00000000000000000000000000 2000")
                .unwrap();
            assert!(
                last.right() <= viewport.right(),
                "narrow table stays inside viewport instead of overflowing: {last:?} vs {viewport:?}"
            );
        }
        let ask_row = workspace.update(&mut visual, |this, cx| {
            let row = this.feed_projection.feed_rows.len();
            let mut question = signal(
                "ask",
                serde_json::json!({"prompt":"Continue?", "choices":["yes","no"]}),
            );
            question.id = "split-post-question".into();
            this.append_event(question);
            cx.notify();
            row
        });
        visual.run_until_parked();
        workspace.update(&mut visual, |this, cx| {
            assert!(this.feed_list.bounds_for_item(ask_row).is_some());
            this.pending_ask_choices
                .insert("split-post-question".into(), "yes".into());
            this.invalidate_feed_ask("split-post-question");
            assert!(this.feed_list.bounds_for_item(ask_row).is_none());
            cx.notify();
        });
        visual.run_until_parked();
        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn long_feed_code_block_builds_only_visible_lines() {
    use crate::ui::markdown::{Position, LINE_COUNT, PARSE_COUNT, RENDER_COUNT};
    use gpui::{ListOffset, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        let mut event = long_feed_events().remove(0);
        event.payload["text"] = format!(
            "```rust\n{}```\n",
            (0..2000)
                .map(|i| format!("let line_{i} = {i};\n"))
                .collect::<String>()
        )
        .into();
        this.feed_projection.replace_events(vec![event]);
        this.rebuild_event_projection();
        assert_eq!(this.feed_projection.feed_blocks.len(), 1);
        assert_eq!(this.feed_projection.feed_rows.len(), 501);
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    PARSE_COUNT.set(0);
    RENDER_COUNT.set(0);
    LINE_COUNT.set(0);
    visual.simulate_input("x");
    visual.run_until_parked();
    assert_eq!(PARSE_COUNT.get(), 0);
    assert!(
        RENDER_COUNT.get() > 0 && RENDER_COUNT.get() < 100,
        "built {} code rows",
        RENDER_COUNT.get()
    );
    assert!(
        LINE_COUNT.get() > 0 && LINE_COUNT.get() < 200,
        "built {} code lines",
        LINE_COUNT.get()
    );
    workspace.update(&mut visual, |this, cx| {
        this.feed_selection = Some(FeedSelection {
            event_id: this.feed_projection.events[0].id.clone(),
            anchor: Position {
                row: 1999,
                offset: 0,
            },
            head: Position {
                row: 2000,
                offset: 19,
            },
        });
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        this.scroll_feed_to_bottom();
        cx.notify();
    });
    visual.run_until_parked();
    host.update(&mut visual, |_, window, cx| {
        let focus = workspace.read(cx).root_focus.clone();
        focus.focus(window, cx);
    })
    .unwrap();
    PARSE_COUNT.set(0);
    visual.dispatch_action(Copy);
    assert_eq!(PARSE_COUNT.get(), 0);
    assert_eq!(
        visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("let line_1998 = 1998;\nlet line_1999 = 199")
    );
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_selection_across_paragraph_table_code_scroll_escape_and_link_drag() {
    use crate::ui::markdown::{Position, PARSE_COUNT};
    use gpui::{ListOffset, Modifiers, MouseButton, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    let long_code = "z".repeat(540);
    workspace.update(&mut cx, |this, _| {
        let mut events: Vec<Event> = (0..40)
            .map(|index| Event {
                id: format!("{index:026}"),
                ts: chrono::DateTime::from_timestamp(1_700_000_000 + index, 0).unwrap(),
                crew_id: Some("crew".into()),
                mission_id: "mission".into(),
                kind: EventKind::Message,
                from: if index % 2 == 0 { "coder" } else { "reviewer" }.into(),
                to: Default::default(),
                signal_type: None,
                payload: serde_json::json!({"text": format!("Filler message {index}")}),
            })
            .collect();
        events.push(Event {
            id: format!("{:026}", 40),
            ts: chrono::DateTime::from_timestamp(1_700_000_040, 0).unwrap(),
            crew_id: Some("crew".into()),
            mission_id: "mission".into(),
            kind: EventKind::Message,
            from: "coder".into(),
            to: Default::default(),
            signal_type: None,
            payload: serde_json::json!({
                "text": format!(
                    "Check [the docs](https://example.com) and [local](file:///etc/hosts)\n\n| ColA | ColB |\n| --- | --- |\n| one | two |\n\n```\n{long_code}\nend\n```\n"
                )
            }),
        });
        let mut question = signal(
            "ask",
            serde_json::json!({
                "prompt": "Approve **plan**?\nSecond line",
                "choices": ["yes", "no"]
            }),
        );
        question.id = format!("{:026}", 41);
        events.push(question);
        this.feed_projection.replace_events(events);
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();

    let message_id = format!("{:026}", 40);
    let question_id = format!("{:026}", 41);

    // Select across paragraph (row 0), table header & row (rows 1..=2), code header (row 3), and code lines (rows 4..=6).
    workspace.update(&mut visual, |this, cx| {
        this.feed_selection = Some(FeedSelection {
            event_id: message_id.clone(),
            anchor: Position { row: 0, offset: 0 },
            head: Position { row: 6, offset: 3 },
        });
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        this.scroll_feed_to_bottom();
        cx.notify();
    });
    visual.run_until_parked();
    host.update(&mut visual, |_, window, cx| {
        let focus = workspace.read(cx).root_focus.clone();
        focus.focus(window, cx);
    })
    .unwrap();
    PARSE_COUNT.set(0);
    visual.dispatch_action(Copy);
    assert_eq!(PARSE_COUNT.get(), 0, "copy must not re-parse");
    assert_eq!(
        visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(format!("Check the docs and local\nColA\tColB\none\ttwo\n{long_code}\nend").as_str())
    );

    // Escape clears the selection.
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!(this.feed_selection.is_none());
    });

    // Question card prompt renders and copies from the cache without re-parsing.
    workspace.update(&mut visual, |this, cx| {
        this.feed_selection = Some(FeedSelection {
            event_id: question_id.clone(),
            anchor: Position { row: 0, offset: 0 },
            head: Position { row: 1, offset: 6 },
        });
        cx.notify();
    });
    visual.run_until_parked();
    PARSE_COUNT.set(0);
    visual.dispatch_action(Copy);
    assert_eq!(PARSE_COUNT.get(), 0);
    assert_eq!(
        visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Approve plan?\nSecond")
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // Drag ending on a link opens nothing; a plain click opens https: only.
    let link_row = visual
        .debug_bounds("COMPACT_MD_TEXT 00000000000000000000000040 0")
        .unwrap();
    let start = point(link_row.left() + px(2.), link_row.center().y);
    let on_link = point(link_row.left() + px(65.), link_row.center().y);
    visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(on_link, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(on_link, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert_eq!(visual.cx.opened_url(), None);

    // Drag across paragraph -> table row -> code line and copy from cache.
    let table_row = visual
        .debug_bounds("COMPACT_MD_TABLE_ROW 00000000000000000000000040 2")
        .unwrap();
    let code_row = visual
        .debug_bounds("COMPACT_MD_TEXT 00000000000000000000000040 6")
        .unwrap();
    let drag_end = point(code_row.left() + px(30.), code_row.center().y);
    visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(
        table_row.center(),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_move(drag_end, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(drag_end, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    PARSE_COUNT.set(0);
    visual.dispatch_action(Copy);
    assert_eq!(PARSE_COUNT.get(), 0);
    let dragged_copy = visual
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("dragged selection copied");
    assert!(
        dragged_copy.contains("ColA\tColB\none\ttwo\n") && dragged_copy.contains(&long_code),
        "unexpected dragged copy: {dragged_copy:?}"
    );
    assert_eq!(visual.cx.opened_url(), None);

    // Dragging starting and ending inside the https: link opens nothing;
    // clicking the file: link opens nothing; clicking the https: link opens it.
    let link_start = point(link_row.left() + px(48.), link_row.center().y);
    let link_end = point(link_row.left() + px(82.), link_row.center().y);
    visual.simulate_mouse_down(link_start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(link_end, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(link_end, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert_eq!(visual.cx.opened_url(), None);

    visual.simulate_click(
        point(link_row.left() + px(140.), link_row.center().y),
        Modifiers::default(),
    );
    visual.run_until_parked();
    assert_eq!(visual.cx.opened_url(), None);

    visual.simulate_click(
        point(link_row.left() + px(60.), link_row.center().y),
        Modifiers::default(),
    );
    visual.run_until_parked();
    assert_eq!(
        visual.cx.opened_url().as_deref(),
        Some("https://example.com")
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_scrollbar_hides_for_fitting_content_and_resets_with_the_mission() {
    use gpui::VisualTestContext;
    let (_temp, cx, host, workspace) = mission_workspace_test();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    host.update(&mut visual, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_FEED_SCROLLBAR").is_none());
    workspace.update(&mut visual, |this, cx| {
        this.append_event(long_feed_events().remove(0));
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_FEED_SCROLLBAR").is_none());
    workspace.update(&mut visual, |this, cx| {
        this.feed_projection.replace_events(long_feed_events());
        this.rebuild_event_projection();
        cx.notify();
    });
    visual.run_until_parked();
    let gutter = visual.debug_bounds("MISSION_FEED_SCROLLBAR").unwrap();
    assert_eq!(gutter.size.width, px(10.));
    assert_eq!(gutter.right(), px(600.));
    workspace.update(&mut visual, |this, cx| {
        this.prepare_mission("short-mission".into());
        this.feed_projection
            .replace_events(long_feed_events().into_iter().take(1).collect());
        this.rebuild_event_projection();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_FEED_SCROLLBAR").is_none());
    workspace.read_with(&visual, |this, _| {
        let metrics = this.feed_scrollbar_metrics.get();
        assert!(metrics.content < metrics.viewport);
        assert_eq!(metrics.position, 0.);
    });
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_scrollbar_reaches_blocks_appended_while_reading_history() {
    use gpui::{Modifiers, MouseButton, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        this.feed_projection
            .replace_events(long_feed_events().into_iter().take(50).collect());
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let gutter = visual.debug_bounds("MISSION_FEED_SCROLLBAR").unwrap();
    let track_top = point(gutter.center().x, gutter.top() + px(2.));
    visual.simulate_click(track_top, Modifiers::default());
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        let top = this.feed_list.logical_scroll_top();
        assert_eq!(top.item_ix, 0);
        let old_height = this.feed_list.max_offset_for_scrollbar().y;
        let mut joined = this.feed_projection.events.last().unwrap().clone();
        joined.id.push('a');
        this.append_event(joined);
        assert_eq!(this.feed_list.max_offset_for_scrollbar().y, old_height);
        for event in long_feed_events().into_iter().skip(50).take(1000) {
            this.append_event(event);
        }
        assert_eq!(this.feed_projection.feed_blocks.len(), 1050);
        assert!(this.feed_needs_height_hints.get());
        assert!(this.feed_has_new_messages);
        assert_eq!(this.feed_list.logical_scroll_top().item_ix, top.item_ix);
        assert_eq!(
            this.feed_list.logical_scroll_top().offset_in_item,
            top.offset_in_item
        );
        this.feed_block_builds.set(0);
        cx.notify();
    });
    visual.run_until_parked();
    let late = point(gutter.center().x, gutter.top() + gutter.size.height * 0.9);
    visual.simulate_click(late, Modifiers::default());
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!(!this.feed_needs_height_hints.get());
        assert!(this.feed_list.logical_scroll_top().item_ix > 800);
        assert!(this.feed_scrollbar_metrics.get().content > 90_000.);
        assert!(this.feed_block_builds.get() < 100);
    });
    visual.simulate_click(track_top, Modifiers::default());
    visual.run_until_parked();
    let grab = point(gutter.center().x, gutter.top() + px(10.));
    visual.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(late, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_move(
        late + point(px(0.), px(2.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!(this.feed_list.is_scrollbar_dragging());
        assert!(this.feed_list.logical_scroll_top().item_ix > 800);
        assert!(this.feed_has_new_messages);
    });
    visual.simulate_mouse_up(late, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn feed_scrollbar_track_drag_and_wheel_reach_unmeasured_history() {
    use gpui::{Modifiers, MouseButton, VisualTestContext};
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        this.feed_projection.replace_events(long_feed_events());
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let gutter = visual.debug_bounds("MISSION_FEED_SCROLLBAR").unwrap();
    workspace.read_with(&visual, |this, _| {
        let metrics = this.feed_scrollbar_metrics.get();
        assert!(metrics.content > 100_000.);
        assert!((metrics.position - (metrics.content - metrics.viewport)).abs() < 1.);
        assert!(this.feed_block_builds.get() < 100);
    });
    host.update(&mut visual, |host, _, cx| {
        host.width = 800.;
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert_eq!(this.feed_list.viewport_bounds().size.width, px(752.));
        assert!(this.feed_scrollbar_metrics.get().content > 100_000.);
    });
    host.update(&mut visual, |host, _, cx| {
        host.width = 600.;
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    visual.simulate_click(gutter.center(), Modifiers::default());
    visual.run_until_parked();
    let top = workspace.read_with(&visual, |this, _| {
        let top = this.feed_list.logical_scroll_top();
        let mid_low = this.feed_projection.feed_rows.len() * 4 / 10;
        let mid_high = this.feed_projection.feed_rows.len() * 6 / 10;
        assert!(
            (mid_low..mid_high).contains(&top.item_ix),
            "track click reached {:?}",
            top
        );
        assert!(!this.feed_list.is_following_tail());
        assert!(!this.feed_list.is_scrollbar_dragging());
        top
    });
    visual.simulate_event(gpui::ScrollEvent {
        position: gutter.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(100.))),
        ..Default::default()
    });
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        let next = this.feed_list.logical_scroll_top();
        assert!(
            next.item_ix < top.item_ix
                || (next.item_ix == top.item_ix && next.offset_in_item < top.offset_in_item)
        );
    });
    let track_top = point(gutter.center().x, gutter.top() + px(2.));
    visual.simulate_click(track_top, Modifiers::default());
    visual.run_until_parked();
    workspace.update(&mut visual, |this, _| {
        assert_eq!(this.feed_list.logical_scroll_top().item_ix, 0);
        this.feed_selection = Some(FeedSelection {
            event_id: this.feed_projection.events[0].id.clone(),
            anchor: crate::ui::markdown::Position { row: 0, offset: 0 },
            head: crate::ui::markdown::Position { row: 0, offset: 3 },
        });
    });
    let grab = point(gutter.center().x, gutter.top() + px(10.));
    visual.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    let content = workspace.read_with(&visual, |this, _| {
        assert!(this.feed_list.is_scrollbar_dragging());
        this.measure_feed_scrollbar().content
    });
    visual.simulate_mouse_move(
        gutter.center(),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_move(
        gutter.center() + point(px(0.), px(10.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!((this.measure_feed_scrollbar().content - content).abs() < 1.);
        assert!(this.feed_list.logical_scroll_top().item_ix > 100);
        // Each 5-row message spans two 4-row chunks plus one coalesced
        // background highlight repaint per newly visited region across the
        // initial draw, two resizes, track clicks, wheel and drag (~215 vs
        // 4,000 total rows).
        let builds = this.feed_block_builds.get();
        assert!(builds < 300, "feed_block_builds={builds}");
    });
    let bottom = point(gutter.center().x, gutter.bottom() - px(10.));
    visual.simulate_mouse_move(bottom, Some(MouseButton::Left), Modifiers::default());
    visual.run_until_parked();
    visual.simulate_mouse_up(
        bottom - point(px(30.), px(0.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!(!this.feed_list.is_scrollbar_dragging());
        assert!(this.feed_list.is_following_tail());
        assert!(this.feed_selection.is_some());
    });
    visual.simulate_click(track_top, Modifiers::default());
    visual.run_until_parked();
    let top = workspace.read_with(&visual, |this, _| this.feed_list.logical_scroll_top());
    workspace.update(&mut visual, |this, cx| {
        let mut event = this.feed_projection.events.last().unwrap().clone();
        event.id = format!("{:026}", 2000);
        this.append_event(event);
        assert!(this.feed_has_new_messages);
        assert_eq!(this.feed_list.logical_scroll_top().item_ix, top.item_ix);
        assert_eq!(
            this.feed_list.logical_scroll_top().offset_in_item,
            top.offset_in_item
        );
        cx.notify();
    });
    visual.run_until_parked();
    visual.simulate_click(bottom + point(px(0.), px(8.)), Modifiers::default());
    visual.run_until_parked();
    workspace.read_with(&visual, |this, _| {
        assert!(this.feed_list.is_following_tail());
        assert!(!this.feed_has_new_messages);
    });
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn remote_control_covers_the_mission_below_tabs_then_returns_to_pane_cards() {
    use crate::terminal::control::tests::{attached, change, mirror_named, remote};
    use gpui::Focusable;
    use runner_core::protocol::terminal::TerminalController;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let (left_host, left, left_tx, left_ack) = mirror_named("mission-agent", remote());
    let (right_host, right, right_tx, right_ack) = mirror_named("mission-shell", remote());
    let (drawer_host, drawer, drawer_tx, drawer_ack) = mirror_named("busy-shell", remote());
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "mission-control-test".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.warning = Some("Visible warning above the member tabs".into());
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.open_tabs = vec!["mission-agent".into(), "mission-shell".into()];
            workspace
                .attached
                .insert("mission-agent".into(), attached(left, cx, 101, 30));
            workspace
                .attached
                .insert("mission-shell".into(), attached(right, cx, 72, 45));
            workspace.layout.drawer.add("busy-shell".into());
            workspace.layout.drawer.set_open(true);
            workspace
                .attached
                .insert("busy-shell".into(), attached(drawer, cx, 80, 20));
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    // Feed is active while the drawer is open: Mission Feed stays unlocked and the shared
    // ControlBar sits inside the open drawer instead of covering Feed.
    let header = visual.debug_bounds("MISSION_HEADER").unwrap();
    let notice = visual.debug_bounds("WORKSPACE_BANNER").unwrap();
    let tabs = visual.debug_bounds("MISSION_TABS").unwrap();
    let drawer = visual.debug_bounds("MISSION_DRAWER_ISLAND").unwrap();
    assert!(notice.top() >= header.bottom());
    assert!(tabs.top() >= notice.bottom());
    assert!(left_host.sizes.lock().unwrap().is_empty());
    assert!(right_host.sizes.lock().unwrap().is_empty());
    assert!(drawer_host.sizes.lock().unwrap().is_empty());
    let inner_radius =
        visual.update(|window, _| runner_app::ui::work_card::island_inner_corner_radius(window));
    assert_eq!(
        crate::theme_snapshot::recorded_bottom_corners("MISSION_DRAWER_TERMINAL_BODY"),
        Some((Some(inner_radius.into()), Some(inner_radius.into())))
    );
    assert_eq!(
        crate::theme_snapshot::recorded_bottom_corners("MISSION_DRAWER_TERMINAL_SURFACE"),
        Some((Some(inner_radius.into()), Some(inner_radius.into())))
    );
    let drawer_bar = visual
        .debug_bounds("CONTROL_BAR")
        .expect("drawer shows shared ControlBar while Feed is active");
    assert!(drawer_bar.top() >= drawer.top());
    assert!(drawer_bar.bottom() <= drawer.bottom());
    assert!((f32::from(drawer_bar.size.height) - 34.).abs() <= 1.);

    // Switching to a member tab moves the single shared ControlBar directly below MISSION_TABS
    // (never duplicated in the drawer).
    window
        .update(&mut visual, |root, _, cx| {
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace.active_tab = MissionTab::Session("mission-agent".into());
                cx.notify();
            });
        })
        .unwrap();
    visual.run_until_parked();
    let member_bar = visual
        .debug_bounds("CONTROL_BAR")
        .expect("member tab shows shared ControlBar below MISSION_TABS");
    assert!(member_bar.top() >= tabs.bottom() - px(1.));
    assert!(member_bar.bottom() <= drawer.top() + px(1.));

    // Opening the header action menu with Enter does not trigger terminal take-back.
    window
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace
                    .action_menu
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
            });
        })
        .unwrap();
    visual.simulate_keystrokes("enter");
    visual.simulate_keystrokes("down");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    window
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace.update(cx, |workspace, cx| {
                assert!(workspace.rename_modal.is_some());
                workspace.rename_modal = None;
                workspace.root_focus.focus(window, cx);
                cx.notify();
            });
        })
        .unwrap();
    for host in [&left_host, &right_host, &drawer_host] {
        assert!(!host.calls.lock().unwrap().iter().any(|request| matches!(
            request,
            runner_core::protocol::Request::terminal_take_back { .. }
        )));
    }
    for zoom in [1., 1.3] {
        visual.simulate_resize(gpui::size(px(1600.), px(800.)));
        window
            .update(&mut visual, |root, window, cx| {
                root.set_zoom(zoom, window, cx);
                root.mission_workspace.update(cx, |workspace, cx| {
                    workspace.layout.drawer.set_height(320.);
                    cx.notify();
                });
            })
            .unwrap();
        visual.run_until_parked();
        let column = visual.debug_bounds("MISSION_COLUMN").unwrap();
        let tabs = visual.debug_bounds("MISSION_TABS").unwrap();
        let bar = visual.debug_bounds("CONTROL_BAR").unwrap();
        let action = visual.debug_bounds("CONTROL_BAR_TAKE_ACTION").unwrap();
        assert!(
            bar.top() >= tabs.bottom() - px(1.),
            "bar obscures tabs at zoom {zoom}"
        );
        assert!(column.contains(&bar.origin));
        assert!(column.contains(&bar.bottom_right()));
        assert!(bar.contains(&action.origin));
        assert!(bar.contains(&action.bottom_right()));
        let hosts = [&left_host, &right_host, &drawer_host];
        let before = hosts.map(|host| {
            host.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|request| {
                    matches!(
                        request,
                        runner_core::protocol::Request::terminal_take_back { .. }
                    )
                })
                .count()
        });
        visual.simulate_click(action.center(), gpui::Modifiers::default());
        for (host, before) in hosts.into_iter().zip(before) {
            assert_eq!(
                host.calls
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|request| matches!(
                        request,
                        runner_core::protocol::Request::terminal_take_back { .. }
                    ))
                    .count(),
                before + 1
            );
        }
    }
    visual.simulate_resize(gpui::size(px(1600.), px(1000.)));
    window
        .update(&mut visual, |root, window, cx| {
            root.set_zoom(1., window, cx);
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace.layout.drawer.set_height(280.);
                cx.notify();
            });
        })
        .unwrap();
    visual.run_until_parked();
    // All sessions transition to RemoteLeft (Controller::None): ControlBar stays visible while
    // unfocused and pressing Enter in the drawer calls race-safe reclaim_if_free across the group.
    change(&left_tx, &left_ack, 1, TerminalController::None);
    change(&right_tx, &right_ack, 1, TerminalController::None);
    change(&drawer_tx, &drawer_ack, 1, TerminalController::None);
    window
        .update(&mut cx, |root, _, cx| {
            root.mission_workspace.update(cx, |_, cx| cx.notify())
        })
        .unwrap();
    cx.run_until_parked();
    assert!(visual.debug_bounds("CONTROL_BAR").is_some());
    window
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace.drawer_focus.focus(window, cx);
            });
        })
        .unwrap();
    visual.simulate_keystrokes("enter");
    for host in [&left_host, &right_host, &drawer_host] {
        assert!(host.calls.lock().unwrap().iter().any(|request| matches!(
            request,
            runner_core::protocol::Request::terminal_reclaim_if_free { .. }
        )));
    }
    change(&left_tx, &left_ack, 2, TerminalController::Desktop);
    window
        .update(&mut cx, |root, _, cx| {
            root.mission_workspace.update(cx, |workspace, cx| {
                workspace.active_tab = MissionTab::Session("mission-shell".into());
                cx.notify();
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(visual.debug_bounds("CONTROL_BAR").is_some());
    change(&right_tx, &right_ack, 2, TerminalController::Desktop);
    change(&drawer_tx, &drawer_ack, 2, TerminalController::Desktop);
    store.update(&mut cx, |store, cx| {
        store
            .terminal_updates
            .update(cx, |_, cx| cx.emit("mission-shell".to_string()))
    });
    window
        .update(&mut cx, |root, _, cx| {
            root.mission_workspace.update(cx, |_, cx| cx.notify())
        })
        .unwrap();
    cx.run_until_parked();
    assert!(visual.debug_bounds("CONTROL_BAR").is_none());
    assert!(!right_host.sizes.lock().unwrap().is_empty());
}

#[test]
fn primary_feed_posts_deliver_under_remote_control_while_secondary_stays_blocked_1563() {
    use crate::terminal::control::tests::{attached, mirror_named, remote};
    use runner_core::protocol::terminal::TerminalController;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let (_left_host, left, _left_tx, _) = mirror_named("mission-agent", remote());
    let (_right_host, right, _right_tx, _) = mirror_named("mission-shell", remote());

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "feed-remote-post".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.open_tabs = vec!["mission-agent".into(), "mission-shell".into()];
            workspace
                .attached
                .insert("mission-agent".into(), attached(left.clone(), cx, 100, 30));
            workspace
                .attached
                .insert("mission-shell".into(), attached(right.clone(), cx, 100, 30));
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.refresh().unwrap();

    let count_posts = || {
        runner_daemon::ops::mission::mission_events_replay(&core, "test-mission")
            .unwrap()
            .into_iter()
            .filter(|ev| ev.kind == runner_core::EventKind::Message)
            .count()
    };
    let before = count_posts();

    // 1. Primary window posts a broadcast message on Feed while all members are remote-controlled:
    //    delivers into the mission feed without stealing or changing PTY controller!
    window
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.post_mission_composer(
                    crate::surfaces::mission_workspace::composer_model::ComposerPost {
                        text: "hello team under remote control".into(),
                        to: runner_core::Recipients::new(Vec::new()),
                    },
                    window,
                    cx,
                );
            });
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        count_posts(),
        before + 1,
        "primary window Feed broadcast must deliver while members are remote-controlled"
    );
    assert_eq!(left.control().controller, remote());
    assert_eq!(right.control().controller, remote());

    // 2. Primary window directed post to a remote-controlled member also delivers without changing PTY control.
    let target_handle = window
        .read_with(&visual, |root, cx| {
            root.mission_workspace.read(cx).mission_composer_roster()[0]
                .handle
                .clone()
        })
        .unwrap();
    window
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.post_mission_composer(
                    crate::surfaces::mission_workspace::composer_model::ComposerPost {
                        text: "directed note".into(),
                        to: runner_core::Recipients::new(vec![target_handle]),
                    },
                    window,
                    cx,
                );
            });
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        count_posts(),
        before + 2,
        "directed Feed post must deliver while recipient member is remote-controlled"
    );
    assert_ne!(left.control().controller, TerminalController::Desktop);

    // 3. Local secondary window must still be blocked from posting.
    let subject = runner_core::protocol::window::Subject::Mission("test-mission".into());
    core.windows.register("other-owner");
    core.windows
        .set_subjects("other-owner", vec![subject.clone()]);
    core.windows.register("feed-remote-post");
    core.windows.set_subjects("feed-remote-post", vec![subject]);
    let snap = core.windows.snapshot();
    store.update(&mut visual, |store, cx| {
        store.set_window_entries(snap, cx);
    });
    window
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.post_mission_composer(
                    crate::surfaces::mission_workspace::composer_model::ComposerPost {
                        text: "blocked secondary post".into(),
                        to: runner_core::Recipients::new(Vec::new()),
                    },
                    window,
                    cx,
                );
            });
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        count_posts(),
        before + 2,
        "local secondary window must remain blocked from posting in Feed"
    );
}

#[test]
fn local_mission_take_control_refits_hidden_member_and_drawer_with_distinct_grids_1563() {
    use crate::terminal::control::tests::{attached, mirror_named};
    use runner_core::protocol::terminal::TerminalController;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    // All three terminals start Desktop-controlled (purely local window-to-window transfer)
    // at an old window's grid (52x36).
    let (active_host, active_term, active_tx, active_ack) =
        mirror_named("mission-agent", TerminalController::Desktop);
    let (hidden_host, hidden_term, hidden_tx, hidden_ack) =
        mirror_named("mission-shell", TerminalController::Desktop);
    let (drawer_host, drawer_term, drawer_tx, drawer_ack) =
        mirror_named("busy-shell", TerminalController::Desktop);
    for (tx, ack) in [
        (&active_tx, &active_ack),
        (&hidden_tx, &hidden_ack),
        (&drawer_tx, &drawer_ack),
    ] {
        tx.send(runner_core::protocol::terminal::TerminalFrame::Resized {
            seq: 1,
            cols: 52,
            rows: 36,
            cell_width: 0,
            cell_height: 0,
            controller: TerminalController::Desktop,
        })
        .unwrap();
        ack.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    }

    let subject = runner_core::protocol::window::Subject::Mission("test-mission".into());
    core.windows.register("win-old-owner");
    core.windows
        .set_subjects("win-old-owner", vec![subject.clone()]);
    core.windows.register("win-claimer");
    core.windows.set_subjects("win-claimer", vec![subject]);
    let snap = core.windows.snapshot();
    store.update(&mut cx, |store, cx| {
        store
            .bridge
            .test_insert_session("mission-shell".into(), hidden_term.clone());
        store
            .bridge
            .test_insert_session("busy-shell".into(), drawer_term.clone());
        store.set_window_entries(snap, cx);
    });

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "win-claimer".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.secondary = true;
            workspace.primary_label = Some("win-old-owner".into());
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.open_tabs = vec!["mission-agent".into(), "mission-shell".into()];
            workspace.active_tab = MissionTab::Session("mission-agent".into());
            workspace
                .attached
                .insert("mission-agent".into(), attached(active_term, cx, 118, 38));
            workspace
                .attached
                .insert("mission-shell".into(), attached(hidden_term, cx, 118, 38));
            workspace.layout.drawer.add("busy-shell".into());
            workspace.layout.drawer.set_open(false);
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(900.)));
    visual.refresh().unwrap();
    visual.run_until_parked();

    // Close the running member tab ("mission-shell") so it is removed from BOTH open_tabs and
    // ws.attached (matching real closed-tab state while the mirror remains in store.bridge).
    // Leave drawer shell ("busy-shell") unattached in ws.attached too.
    let ws = window
        .read_with(&visual, |root, _| root.mission_workspace.clone())
        .unwrap();
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.close_mission_session_tab("mission-shell", window, cx)
        });
    });
    visual.refresh().unwrap();
    visual.run_until_parked();
    ws.read_with(&visual, |ws, _| {
        assert!(!ws.open_tabs.contains(&"mission-shell".to_string()));
        assert!(!ws.attached.contains_key("mission-shell"));
    });
    // Also remove the hidden drawer shell from ws.attached to verify bridge fallback for drawers too.
    ws.update(&mut visual, |ws, _| {
        ws.attached.remove("busy-shell");
    });
    active_host.sizes.lock().unwrap().clear();
    hidden_host.sizes.lock().unwrap().clear();
    drawer_host.sizes.lock().unwrap().clear();

    let (expected_member, expected_drawer) = window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            let member = ws.attached["mission-agent"]
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap();
            (
                (member.cols, member.rows),
                ws.estimated_mission_drawer_terminal_size(window, cx),
            )
        })
        .unwrap();
    assert_ne!(
        expected_member.1, expected_drawer.1,
        "member slot height and drawer height must be distinct"
    );

    // Purely local window-to-window Take control must immediately refit active member,
    // hidden unmounted member (to member slot size, NOT 52x36 or drawer size), and hidden
    // drawer shell (to drawer size, NOT member slot size)!
    let ws = window
        .read_with(&visual, |root, _| root.mission_workspace.clone())
        .unwrap();
    visual.update(|window, cx| {
        ws.update(cx, |ws, cx| ws.take_control_mission(window, cx));
    });
    visual.run_until_parked();

    let post_take_member = window
        .read_with(&visual, |root, cx| {
            let member = root.mission_workspace.read(cx).attached["mission-agent"]
                .terminal_interaction
                .read(cx)
                .pane_size
                .unwrap();
            (member.cols, member.rows)
        })
        .unwrap();
    assert_eq!(
        active_host.sizes.lock().unwrap().as_slice(),
        &[post_take_member],
        "visible active member must push only its post-ControlBar grid size without a transient shrunk resize"
    );
    assert_eq!(
        hidden_host.sizes.lock().unwrap().last().copied(),
        Some(expected_member),
        "hidden local member must refit to current member slot grid, not previous owner 52x36"
    );
    assert_eq!(
        drawer_host.sizes.lock().unwrap().last().copied(),
        Some((expected_drawer.0.max(20), expected_drawer.1.max(8))),
        "hidden drawer shell must refit to drawer grid, not member slot grid"
    );
}

struct MissionEntryTrace {
    base: Arc<crate::surfaces::remote_client::tests::Fake>,
    calls: std::sync::Mutex<Vec<serde_json::Value>>,
    armed: std::sync::atomic::AtomicBool,
}

impl runner_core::protocol::Transport for MissionEntryTrace {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> runner_core::protocol::ClientResult<runner_core::protocol::Response> {
        use std::sync::atomic::Ordering;
        let value = serde_json::to_value(&request).unwrap();
        self.calls.lock().unwrap().push(value.clone());
        let local = [
            "mission_stop_impl",
            "session_list",
            "mission_archive_impl",
            "mission_rename_impl",
            "session_kill",
        ]
        .iter()
        .any(|method| value.get(method).is_some());
        let remote = value["remote_request"]["request"]["type"]
            .as_str()
            .is_some_and(|method| {
                matches!(
                    method,
                    "stopMission" | "resumeMission" | "archive" | "rename" | "stop"
                )
            });
        if self.armed.load(Ordering::SeqCst) && (local || remote) {
            return Err(runner_core::protocol::ClientError::msg(
                "mission entry failure",
            ));
        }
        self.base.call(request)
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.base.subscribe()
    }
    fn attach_remote(
        &self,
        config: runner_core::remote::RemoteTerminal,
    ) -> runner_core::protocol::ClientResult<runner_core::protocol::terminal::TerminalAttachment>
    {
        self.base.attach_remote(config)
    }
}

#[test]
fn mission_lifecycle_entry_points_dispatch_once_for_both_targets() {
    use crate::surfaces::remote_client::{tests as remote_test, RemoteItem};
    use runner_core::protocol::DaemonClient;
    use std::sync::atomic::{AtomicBool, Ordering};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for remote in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
        remote_test::enable_missions(&fake);
        fake.set_overview(serde_json::from_value(serde_json::json!({"projects":[],"tabs":[],"missions":[{"id":"remote-mission","project":null,"title":"Host mission","crew":"Duo","state":"running","pinned":false,"members":[{"handle":"coder","session":"member","lead":false}],"asks":[],"shells":[]}],"sessions":{"member":{"kind":"missionSlot","title":"Member","runtime":"codex","status":"stopped","unread":false}}})).unwrap());
        let trace = Arc::new(MissionEntryTrace {
            base: fake,
            calls: Default::default(),
            armed: AtomicBool::new(false),
        });
        store.update(&mut cx, |store, _| {
            store.client = DaemonClient::new(trace.clone());
            if !remote {
                crate::app_store::seed_mixed_working_sessions(store);
            }
        });
        let window = remote_test::add_window(&mut cx, &store, temp.path(), "mission-entry-points");
        if remote {
            window
                .update(&mut cx, |root, window, cx| {
                    remote_test::choose_host(root, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, _, cx| {
                    root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
                })
                .unwrap();
        }
        cx.run_until_parked();
        let workspace = window
            .read_with(&cx, |root, _| {
                if remote {
                    root.remote_client
                        .workspace()
                        .unwrap()
                        .mission_workspace
                        .clone()
                } else {
                    root.mission_workspace.clone()
                }
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
        for (command, local_method, remote_method) in [
            ("stop", "mission_stop_impl", "stopMission"),
            ("resume", "session_list", "resumeMission"),
            ("archive", "mission_archive_impl", "archive"),
            ("rename", "mission_rename_impl", "rename"),
            ("slot", "session_kill", "stop"),
        ] {
            workspace.update(&mut cx, |workspace, cx| {
                if !remote {
                    let core = &workspace.app_store.read(cx).test_core;
                    workspace.mission = Some(
                        runner_daemon::ops::mission::mission_get(core, "test-mission").unwrap(),
                    );
                    workspace.sessions =
                        runner_daemon::ops::session::session_list(core, "test-mission").unwrap();
                    for row in &mut workspace.sessions {
                        row.session.status = SessionStatus::Stopped;
                    }
                    workspace.mission_id = Some("test-mission".into());
                    workspace.active = true;
                }
                workspace.stopping = false;
                workspace.resuming = false;
                workspace.archiving = false;
                workspace.slot_actions.clear();
                workspace.transitions.clear();
                if command == "rename" {
                    let input =
                        cx.new(|cx| TextField::new(cx.focus_handle(), "New title", "", false));
                    workspace.rename_modal = Some(MissionRenameModal {
                        mission_id: workspace.mission_id.clone().unwrap(),
                        original: "Old title".into(),
                        input,
                        close_focus: cx.focus_handle(),
                        cancel_focus: cx.focus_handle(),
                        submit_focus: cx.focus_handle(),
                        submitting: false,
                        error: None,
                    });
                }
            });
            window
                .update(&mut cx, |root, _, cx| {
                    root.dismiss_toast(cx);
                })
                .unwrap();
            trace.calls.lock().unwrap().clear();
            trace.armed.store(true, Ordering::SeqCst);
            visual.update(|window, cx| {
                workspace.update(cx, |workspace, cx| match command {
                    "stop" => workspace.stop_open_mission(window, cx),
                    "resume" => workspace.resume_open_mission(window, cx),
                    "archive" => workspace.archive_open_mission(window, cx),
                    "rename" => workspace.submit_mission_rename(window, cx),
                    _ => workspace.act_on_slot(
                        if remote { "member" } else { "mission-agent" },
                        SessionControlKind::Stop,
                        window,
                        cx,
                    ),
                })
            });
            cx.run_until_parked();
            trace.armed.store(false, Ordering::SeqCst);
            let calls = trace.calls.lock().unwrap();
            let count = calls
                .iter()
                .filter(|value| {
                    if remote {
                        value["remote_request"]["request"]["type"] == remote_method
                    } else {
                        value.get(local_method).is_some()
                    }
                })
                .count();
            assert_eq!(count, 1, "{remote}/{command}: {calls:?}");
            let error = if command == "rename" {
                workspace.read_with(&cx, |workspace, _| {
                    workspace
                        .rename_modal
                        .as_ref()
                        .and_then(|modal| modal.error.clone())
                })
            } else {
                window
                    .read_with(&cx, |root, _| {
                        root.toasts
                            .active()
                            .filter(|toast| toast.tone == crate::toast::ToastTone::Error)
                            .map(|toast| toast.message.clone())
                    })
                    .unwrap()
            };
            assert!(
                error
                    .as_deref()
                    .is_some_and(|error| error.contains("mission entry failure")),
                "{remote}/{command}: {error:?}"
            );
        }
    }
}

#[test]
fn leaving_the_mission_closes_find_in_its_slot_and_follows_late_output() {
    use crate::terminal::control::tests::attached;
    use crate::terminal::find::tests::{count, injecting_mirror, needle_output, open_with_query};
    use std::sync::atomic::Ordering;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let (slot, armed) = injecting_mirror();
    slot.test_feed(1, &needle_output());
    let slot_terminal = slot.clone();
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "find-mission-leave".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.open_tabs = vec!["mission-shell".into()];
            workspace
                .attached
                .insert("mission-shell".into(), attached(slot_terminal, cx, 80, 24));
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let find = window
        .update(&mut cx, |root, window, cx| {
            let find = root.mission_workspace.read(cx).attached["mission-shell"]
                .terminal_find
                .clone();
            open_with_query(&find, "needle", window, cx);
            find
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(count(&mut visual, &find).as_deref(), Some("1 of 1"));
    assert!(slot.scroll_state().display_offset > 0);
    let mark = slot.scroll_mark();
    let weak = find.downgrade();
    drop(find);
    armed.store(true, Ordering::SeqCst);
    window
        .update(&mut cx, |root, _, cx| {
            root.set_route(AppRoute::RoleDetail("role".into()), cx)
        })
        .unwrap();
    visual.run_until_parked();
    window
        .read_with(&cx, |root, cx| {
            assert!(root.mission_workspace.read(cx).attached.is_empty());
        })
        .unwrap();
    assert!(weak.upgrade().is_none());
    assert_eq!(mark.moved_since(slot.scroll_mark()), Some(3));
    assert_eq!(slot.scroll_state().display_offset, 0);
    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn leaving_a_slot_tab_closes_find_in_its_terminal() {
    use crate::terminal::control::tests::attached;
    use crate::terminal::find::tests::{count, injecting_mirror, needle_output, open_with_query};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let (slot, _) = injecting_mirror();
    slot.test_feed(1, &needle_output());
    let (other, _) = injecting_mirror();
    let (slot_terminal, other_terminal) = (slot.clone(), other.clone());
    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "find-slot-switch".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.open_tabs = vec!["mission-shell".into(), "mission-agent".into()];
            workspace.active_tab = MissionTab::Session("mission-shell".into());
            workspace
                .attached
                .insert("mission-shell".into(), attached(slot_terminal, cx, 80, 24));
            workspace
                .attached
                .insert("mission-agent".into(), attached(other_terminal, cx, 80, 24));
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();
    let (workspace, find) = window
        .read_with(&cx, |root, cx| {
            let workspace = root.mission_workspace.clone();
            let find = workspace.read(cx).attached["mission-shell"]
                .terminal_find
                .clone();
            (workspace, find)
        })
        .unwrap();

    for leave_to_feed in [false, true] {
        workspace.update_in(&mut visual, |workspace, window, cx| {
            workspace.select_mission_session("mission-shell", window, cx);
            open_with_query(&find, "needle", window, cx);
        });
        visual.run_until_parked();
        assert_eq!(count(&mut visual, &find).as_deref(), Some("1 of 1"));
        assert!(slot.scroll_state().display_offset > 0);

        workspace.update_in(&mut visual, |workspace, window, cx| {
            if leave_to_feed {
                workspace.select_mission_feed(window, cx);
            } else {
                workspace.select_mission_session("mission-agent", window, cx);
            }
        });
        visual.run_until_parked();
        workspace.read_with(&visual, |workspace, _| {
            assert!(workspace.attached.contains_key("mission-shell"));
        });
        assert_eq!(count(&mut visual, &find), None);
        assert_eq!(slot.scroll_state().display_offset, 0);
    }
    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn osc52_visibility_follows_the_mission_terminals_a_window_draws() {
    use gpui::{TestAppContext, WeakEntity};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let mission = store.read_with(&cx, |store, _| {
        runner_daemon::ops::mission::mission_get(&store.test_core, "test-mission").unwrap()
    });
    let host = cx.add_window(|_, _| gpui::Empty);
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let visual = &mut visual;
    let workspace = visual.update(|window, cx| {
        cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "osc52".into(),
                WeakEntity::new_invalid(),
                store.clone(),
                window,
                cx,
            );
            workspace.active = true;
            workspace.loading = false;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission = Some(mission);
            workspace.sessions = vec![SessionRow {
                session: runner_core::protocol::model::Session {
                    id: "member".into(),
                    mission_id: Some("test-mission".into()),
                    role_id: "test-shell-role".into(),
                    slot_id: None,
                    cwd: None,
                    status: SessionStatus::Running,
                    pid: None,
                    started_at: None,
                    stopped_at: None,
                },
                handle: "coder".into(),
                role_handle: String::new(),
                lead: true,
                runtime: "shell".into(),
                agent_model: None,
                agent_effort: None,
                live_title: None,
                agent_session_key: None,
                execution_target: Default::default(),
                unsupported_launch_definition_version: None,
            }];
            workspace.active_tab = MissionTab::Session("member".into());
            workspace.layout.drawer.add("shell".into());
            workspace.layout.drawer.set_open(true);
            workspace
        })
    });
    let mut shown = |change: &dyn Fn(&mut MissionWorkspace), mission: &str| {
        workspace.update(visual, |workspace, _| change(workspace));
        workspace.read_with(visual, |workspace, cx| {
            workspace.shown_terminals(mission, cx)
        })
    };

    assert_eq!(shown(&|_| {}, "test-mission"), ["member", "shell"]);
    assert!(shown(&|_| {}, "other-mission").is_empty());
    assert!(
        shown(&|workspace| workspace.secondary = true, "test-mission").is_empty(),
        "a secondary window draws the feed and no drawer, whatever tab it remembers"
    );
    assert_eq!(
        shown(
            &|workspace| {
                workspace.secondary = false;
                workspace.active_tab = MissionTab::Session("departed".into());
            },
            "test-mission"
        ),
        ["shell"],
        "a missing member falls back to the feed"
    );
    assert!(shown(
        &|workspace| {
            workspace.active_tab = MissionTab::Feed;
            workspace.layout.drawer.set_open(false);
        },
        "test-mission"
    )
    .is_empty());
    assert_eq!(
        shown(
            &|workspace| {
                workspace.active_tab = MissionTab::Session("member".into());
                workspace.layout.drawer.set_open(true);
            },
            "test-mission"
        ),
        ["member", "shell"]
    );
    assert!(shown(&|workspace| workspace.loading = true, "test-mission").is_empty());
    assert!(shown(
        &|workspace| {
            workspace.loading = false;
            workspace.active = false;
        },
        "test-mission"
    )
    .is_empty());
}

#[test]
fn a_file_link_in_a_mission_terminal_opens_the_rails_preview() {
    use crate::file_links::{FileLinkTarget, LAUNCHED};
    use crate::surfaces::side_panel::PanelSubject;
    use gpui::{TestAppContext, VisualTestContext};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("worktree");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.rs"), "one\ntwo\nthree\n").unwrap();
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "x\n").unwrap();
    let outside_tab =
        runner_core::app_paths::normalize_checkout_path(&outside.canonicalize().unwrap())
            .to_string_lossy()
            .into_owned();
    let outside_pdf = temp.path().join("spec.pdf");
    std::fs::write(&outside_pdf, "%PDF-1.4\n").unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE missions SET files_root = ?1 WHERE id = 'test-mission'",
                [root.to_string_lossy()],
            )
            .unwrap();
    });
    let mission = store.read_with(&cx, |store, _| {
        runner_daemon::ops::mission::mission_get(&store.test_core, "test-mission").unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "link-preview".into(),
                WeakEntity::new_invalid(),
                store.clone(),
                window,
                cx,
            );
            workspace.mission = Some(mission);
            workspace
        });
        MissionRailLayoutTest {
            workspace,
            width: None,
        }
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let workspace = host
        .read_with(&visual, |host, _| host.workspace.clone())
        .unwrap();
    workspace.update(&mut visual, |workspace, cx| {
        workspace.set_rail_open(false, cx)
    });
    assert!(!workspace.read_with(&visual, |workspace, cx| workspace.rail_is_open(cx)));
    let wait = |visual: &mut VisualTestContext, ready: &dyn Fn(&mut VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };
    let click = |visual: &mut VisualTestContext, path: std::path::PathBuf| {
        LAUNCHED.with(|launched| launched.borrow_mut().clear());
        let route = workspace.update(visual, |workspace, cx| workspace.file_link_route(cx));
        let target = FileLinkTarget {
            path,
            line: Some(2),
            column: None,
        };
        visual.update(|_, cx| route.open(target, cx));
        visual.run_until_parked();
    };
    let launched = || LAUNCHED.with(|launched| launched.borrow().len());

    // The member terminals and the drawer's shell share the rail's route.
    // A known binary launches externally without opening the rail.
    click(&mut visual, outside_pdf.clone());
    wait(&mut visual, &|_| launched() == 1);
    assert!(!workspace.read_with(&visual, |workspace, cx| workspace.rail_is_open(cx)));

    // A local text file outside the root opens the rail on Files as an outside tab.
    let subject = PanelSubject::Mission("test-mission".into());
    click(&mut visual, outside.clone());
    wait(&mut visual, &|visual| {
        workspace.read_with(visual, |workspace, cx| {
            workspace
                .rail_files
                .view(&subject)
                .and_then(|view| view.read(cx).active_tab(cx))
                == Some(outside_tab.clone())
        })
    });
    assert_eq!(launched(), 0);
    assert!(workspace.read_with(&visual, |workspace, cx| workspace.rail_is_open(cx)));

    workspace.update(&mut visual, |workspace, cx| {
        workspace.set_rail_open(false, cx)
    });
    click(&mut visual, root.join("lib.rs"));
    wait(&mut visual, &|visual| {
        workspace.read_with(visual, |workspace, cx| {
            workspace
                .rail_files
                .view(&subject)
                .and_then(|view| view.read(cx).active_tab(cx))
                == Some("lib.rs".into())
        })
    });
    assert_eq!(launched(), 0);
    assert!(workspace.read_with(&visual, |workspace, cx| workspace.rail_is_open(cx)));
    assert_eq!(
        workspace.read_with(&visual, |workspace, _| workspace.rail_surfaces.selection),
        crate::surfaces::side_panel::PanelSelection::new(PanelViewId::Files),
        "opening a file link selects Files"
    );

    // #1421: Opening a file widens the panel once; switching the right rail to
    // Sessions keeps the unified viewer open and widened (0 px width jump).
    let widened = |visual: &mut gpui::VisualTestContext| {
        workspace.read_with(visual, |workspace, cx| {
            workspace.rail_layout(cx).widened.is_some()
        })
    };
    let layout_width = |visual: &mut gpui::VisualTestContext| {
        workspace.read_with(visual, |workspace, cx| workspace.rail_layout(cx).width)
    };
    assert!(widened(&mut visual));
    let opened_width = layout_width(&mut visual);
    workspace.update(&mut visual, |workspace, _| {
        workspace.rail_surfaces.select(PanelViewId::Sessions)
    });
    assert!(
        widened(&mut visual),
        "Sessions keeps unified viewer open and widened"
    );
    assert_eq!(
        layout_width(&mut visual),
        opened_width,
        "switching Files -> Sessions must produce 0 px width jump"
    );
    workspace.update(&mut visual, |workspace, _| {
        workspace.rail_surfaces.select(PanelViewId::Files);
    });
    assert!(
        widened(&mut visual),
        "returning to Files keeps unified viewer widened"
    );
    assert_eq!(layout_width(&mut visual), opened_width);
    workspace.update(&mut visual, |workspace, _| {
        workspace.rail_surfaces.reset(Default::default());
    });
    assert!(
        widened(&mut visual),
        "reset to Sessions keeps open viewer widened"
    );
    assert!(workspace.read_with(&visual, |workspace, cx| {
        workspace
            .rail_files
            .view(&subject)
            .and_then(|view| view.read(cx).active_tab(cx))
            == Some("lib.rs".into())
    }));
    workspace.update(&mut visual, |workspace, _| {
        workspace.rail_surfaces.select(PanelViewId::Files)
    });
    assert!(widened(&mut visual), "Files reopened, with its file");

    // ⇧⌘O opens the collapsed rail on Files, with its finder.
    workspace.update(&mut visual, |workspace, cx| {
        workspace.set_rail_open(false, cx)
    });
    assert!(!workspace.read_with(&visual, |workspace, cx| workspace.rail_is_open(cx)));
    visual.run_until_parked();
    workspace.update_in(&mut visual, |workspace, window, cx| {
        workspace.search_files(window, cx)
    });
    wait(&mut visual, &|visual| {
        visual.debug_bounds("FILES_FINDER_ITEM 0").is_some()
    });
    assert!(workspace.read_with(&visual, |workspace, cx| workspace.rail_is_open(cx)));
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // Files off: the editor fallback runs.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.files_view = false;
                true
            },
            false,
            cx,
        )
    });
    click(&mut visual, root.join("lib.rs"));
    assert_eq!(launched(), 1);
}

#[test]
fn remote_mission_refusals_keep_resume_and_restart_distinct_through_update() {
    use crate::surfaces::remote_client::{tests as remote_test, RemoteItem};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for action in ["resume", "restart", "resumeMission"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = gpui::TestAppContext::single();
        let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
        remote_test::enable_missions(&fake);
        fake.set_features(&[
            "catalog",
            "feed",
            "follow",
            "unfollow",
            "answer",
            "post",
            "resume",
            "restart",
            "resumeMission",
            "runtimeTaskStart",
            "runtimeTask",
        ]);
        fake.set_overview(serde_json::from_value(serde_json::json!({"projects":[],"tabs":[],"missions":[{"id":"remote-mission","project":null,"title":"Host mission","crew":"Duo","state":"running","pinned":false,"members":[{"handle":"coder","session":"member","lead":false}],"asks":[],"shells":[]}],"sessions":{"member":{"kind":"missionSlot","title":"Member","runtime":"codex","status":"stopped","unread":false}}})).unwrap());
        fake.queue_result(action, Err(remote_test::update_gate_error()));
        fake.queue_result("runtimeTaskStart", Ok(remote_test::completed_update()));
        let window = remote_test::add_window(&mut cx, &store, temp.path(), action);
        window
            .update(&mut cx, |root, window, cx| {
                remote_test::choose_host(root, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, _, cx| {
                root.select_remote_item(RemoteItem::Mission("remote-mission".into()), cx)
            })
            .unwrap();
        cx.run_until_parked();
        let workspace = window
            .read_with(&cx, |root, _| {
                root.remote_client
                    .workspace()
                    .unwrap()
                    .mission_workspace
                    .clone()
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
        visual.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                if action == "resumeMission" {
                    workspace.resume_open_mission(window, cx);
                } else {
                    workspace.act_on_slot(
                        "member",
                        if action == "restart" {
                            SessionControlKind::Restart
                        } else {
                            SessionControlKind::Resume
                        },
                        window,
                        cx,
                    );
                }
            })
        });
        visual.run_until_parked();
        window
            .read_with(&visual, |root, cx| {
                let host = root.front_page_client(cx).target;
                let gate = root
                    .agent_tasks
                    .gates
                    .get(&(host, "member".into()))
                    .expect("validated remote refusal reaches recovery");
                assert_eq!(
                    gate.action == crate::surfaces::agent_recovery::RecoveryAction::Restart,
                    action == "restart"
                );
            })
            .unwrap();
        // Select the slot so its recovery card is shown.
        visual.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.select_mission_session("member", window, cx)
            })
        });
        visual.run_until_parked();
        let button = visual
            .debug_bounds("AGENT_RECOVERY_UPDATE:member")
            .expect("mission recovery action");
        visual.simulate_click(button.center(), Default::default());
        visual.run_until_parked();
        assert_eq!(fake.request_count("runtimeTaskStart"), 1);
        if action == "restart" {
            assert_eq!(fake.request_count("restart"), 2);
            assert_eq!(fake.request_count("resume"), 0);
        } else {
            assert_eq!(
                fake.request_count("resume"),
                if action == "resume" { 2 } else { 1 }
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn maximized_mission_rail_hides_center_toggles_on_shortcut_and_restores_when_selecting_session() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, host, _fake) = suspended_mission_test();
    host.update(&mut cx, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx)
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();

    // Compact 300 px Sessions hides Maximize until widened or maximized via ⇧⌘↩.
    assert!(visual.debug_bounds("SIDE_PANEL_MAXIMIZE").is_none());
    host.update(&mut visual, |root, window, cx| {
        let focus = root.mission_workspace.read(cx).rail_focus.clone();
        focus.focus(window, cx);
    })
    .unwrap();
    visual.dispatch_action(crate::ToggleMaximizePane);
    visual.run_until_parked();

    host.read_with(&visual, |root, cx| {
        let ws = root.mission_workspace.read(cx);
        assert!(ws.rail_maximized);
        assert!(ws.shown_terminals("test-mission", cx).is_empty());
    })
    .unwrap();
    assert!(
        visual.debug_bounds("SIDE_PANEL_MAXIMIZE active").is_some(),
        "Restore chat button stays active while rail is maximized"
    );

    // Clicking a session card in maximized Sessions exits rail maximize, reveals center,
    // selects that session tab, and focuses its visible terminal.
    let card = visual
        .debug_bounds("MISSION_CARD mission-agent")
        .expect("session card in maximized Sessions");
    visual.simulate_click(card.center(), Default::default());
    visual.run_until_parked();

    host.update(&mut visual, |root, window, cx| {
        let ws = root.mission_workspace.read(cx);
        assert!(!ws.rail_maximized);
        assert_eq!(ws.active_tab, MissionTab::Session("mission-agent".into()));
        assert_eq!(ws.shown_terminals("test-mission", cx), ["mission-agent"]);
        let terminal_focus = &ws
            .attached
            .get("mission-agent")
            .expect("attached mission-agent")
            .terminal_focus;
        assert!(terminal_focus.is_focused(window));
    })
    .unwrap();

    // Focusing the mission rail and dispatching ToggleMaximizePane (⇧⌘↩) maximizes again,
    // and pressing Enter on a session card also restores the center and focuses its terminal.
    host.update(&mut visual, |root, window, cx| {
        let focus = root.mission_workspace.read(cx).rail_focus.clone();
        focus.focus(window, cx);
    })
    .unwrap();
    visual.dispatch_action(crate::ToggleMaximizePane);
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert!(root.mission_workspace.read(cx).rail_maximized);
    })
    .unwrap();

    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            ws.select_mission_session("mission-shell", window, cx);
        });
        let ws = root.mission_workspace.read(cx);
        assert!(!ws.rail_maximized);
        assert_eq!(ws.active_tab, MissionTab::Session("mission-shell".into()));
        assert!(ws
            .attached
            .get("mission-shell")
            .expect("attached mission-shell")
            .terminal_focus
            .is_focused(window));
    })
    .unwrap();

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[cfg(unix)]
#[test]
fn mission_rail_progressively_widens_on_file_or_diff_and_shrinks_back_to_300px() {
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "core.autocrlf", "false"][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "pub fn mission() {}\n").unwrap();
    std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "init",
        ][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    // Modify lib.rs so Changes has an uncommitted diff to open.
    std::fs::write(
        repo.join("lib.rs"),
        "pub fn mission() { println!(\"ok\"); }\n",
    )
    .unwrap();
    let canonical = repo.canonicalize().unwrap();
    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let rail_width = |visual: &mut gpui::VisualTestContext| -> f32 {
        f32::from(visual.debug_bounds("MISSION_RAIL").unwrap().size.width)
    };
    let click = |visual: &mut gpui::VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    // The rail's square fills stay inside its 1 px border and clear of its bottom curves (#1440):
    // list columns keep the 8 px outer bottom padding while diff/code views sit flush to the bottom
    // rim and reserve their own internal 8 px / 16 px bottom clearance (#1801). A column at the
    // right edge meets the border without a gap.
    let assert_inside_card = |visual: &mut gpui::VisualTestContext,
                              column: &'static str,
                              at_right_edge: bool,
                              flush_bottom: bool| {
        let rail = visual.debug_bounds("MISSION_RAIL").unwrap();
        let bounds = visual.debug_bounds(column).unwrap();
        assert!(
            bounds.right() <= rail.right() - px(0.5),
            "{column} {bounds:?} crosses the rail's right border {rail:?}"
        );
        let bottom_inset = if flush_bottom { px(0.5) } else { px(8.5) };
        assert!(
            bounds.bottom() <= rail.bottom() - bottom_inset,
            "{column} {bounds:?} crosses the rail's bottom inset {rail:?}"
        );
        if flush_bottom {
            assert!(
                bounds.bottom() >= rail.bottom() - px(1.5),
                "{column} {bounds:?} leaves a dead band above the rail bottom {rail:?}"
            );
        }
        assert!(
            !at_right_edge || bounds.right() >= rail.right() - px(1.01),
            "{column} {bounds:?} leaves a gap before the rail's right border {rail:?}"
        );
    };

    // Fresh mission rail starts compact at 300 px on Sessions (single-column session cards).
    assert!((rail_width(&mut visual) - 300.).abs() <= 1.);
    // Mission activity bar is 34 px tall, and a fresh mission opened on Sessions probes the git
    // checkout directly so PANEL_CHANGES_DIRTY_DOT appears without ever opening Files/Changes.
    let rail_header = visual.debug_bounds("MISSION_RAIL_HEADER").unwrap();
    assert!(
        (f32::from(rail_header.size.height) - 34.).abs() <= 1.,
        "mission activity bar height must be 34 px: {rail_header:?}"
    );
    wait(&mut visual, "fresh mission dirty dot on Sessions", &|v| {
        v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some()
    });
    let card_agent = visual.debug_bounds("MISSION_CARD mission-agent").unwrap();
    let card_shell = visual.debug_bounds("MISSION_CARD mission-shell").unwrap();
    assert!(card_agent.top() < card_shell.top());

    // Clicking Changes stays compact at 300 px (list-only) until a changed file is clicked,
    // which widens smoothly once to the unified 700 px (460 viewer + 240 right rail).
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Changes list loaded", &|v| {
        v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    assert!((rail_width(&mut visual) - 300.).abs() <= 1.);
    click(&mut visual, "CHANGES_ROW lib.rs");
    wait(&mut visual, "Changes diff widens rail to 700 px", &|v| {
        v.debug_bounds("FILE_TAB_CLOSE lib.rs").is_some()
            && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
            && (rail_width(v) - 700.).abs() <= 1.
    });
    assert_inside_card(&mut visual, "CHANGES_LIST_COLUMN", true, false);
    assert_inside_card(&mut visual, "CHANGES_DIFF_CODE", false, true);
    // Switching right rail to Sessions and Files while the diff is open produces 0 px jump!
    click(&mut visual, "PANEL_ACTIVITY Sessions");
    assert!(
        (rail_width(&mut visual) - 700.).abs() <= 1.,
        "switching Changes -> Sessions with viewer open must keep 700 px width"
    );
    assert!(visual.debug_bounds("CHANGES_DIFF_CODE").is_some());
    // Sessions cards stay cleanly single-column in the 240 px rail beside the viewer.
    let card_agent_beside = visual.debug_bounds("MISSION_CARD mission-agent").unwrap();
    let card_shell_beside = visual.debug_bounds("MISSION_CARD mission-shell").unwrap();
    assert!(card_agent_beside.top() < card_shell_beside.top());

    click(&mut visual, "PANEL_ACTIVITY Files");
    wait(&mut visual, "Files tree loaded beside open diff", &|v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    assert!(
        (rail_width(&mut visual) - 700.).abs() <= 1.,
        "switching Sessions -> Files with viewer open must keep 700 px width"
    );
    click(&mut visual, "FILE_TAB_CLOSE lib.rs");
    wait(
        &mut visual,
        "Closing last tab shrinks back to 300 px",
        &|v| {
            v.debug_bounds("FILE_TAB_CLOSE lib.rs").is_none() && (rail_width(v) - 300.).abs() <= 1.
        },
    );

    // Opening lib.rs from Files widens smoothly to 700 px (460 + 240);
    // hiding rail narrows to 460 px; dragging the rail gutter saves unified file_viewer_width;
    // closing the last file tab shrinks back to 300 px.
    click(&mut visual, "FILES_ROW lib.rs");
    wait(
        &mut visual,
        "lib.rs opens and widens rail to 700 px",
        &|v| v.debug_bounds("FILE_CODE").is_some() && (rail_width(v) - 700.).abs() <= 1.,
    );
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait(&mut visual, "hiding rail narrows rail to 460 px", &|v| {
        (rail_width(v) - 460.).abs() <= 1.
    });
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait(&mut visual, "showing tree widens rail to 700 px", &|v| {
        (rail_width(v) - 700.).abs() <= 0.5
            && host
                .read_with(v, |r, cx| {
                    r.mission_workspace
                        .read(cx)
                        .rail_width_anim
                        .started_at
                        .is_none()
                })
                .unwrap()
    });
    for scale in [2., 1.5] {
        visual.simulate_scale_factor_change(scale);
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert_inside_card(&mut visual, "FILES_TREE_COLUMN", true, false);
        assert_inside_card(&mut visual, "FILE_CODE", false, true);
    }
    visual.simulate_scale_factor_change(2.);
    visual.run_until_parked();

    let start = visual.debug_bounds("MISSION_RAIL_GUTTER").unwrap().center();
    visual.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
    for _ in 0..3 {
        visual.simulate_mouse_move(
            start + gpui::point(px(-40.), px(0.)),
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::default(),
        );
        visual.run_until_parked();
    }
    visual.simulate_mouse_up(
        start + gpui::point(px(-40.), px(0.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    assert!((rail_width(&mut visual) - 740.).abs() <= 1.);

    // Narrowing the window preserves MAIN_MIN_WIDTH = 420 px for the mission column.
    visual.simulate_resize(gpui::size(px(1260.), px(900.)));
    wait(
        &mut visual,
        "mission column preserves MAIN_MIN_WIDTH",
        &|v| {
            v.debug_bounds("MISSION_COLUMN")
                .is_some_and(|c| f32::from(c.size.width) >= 419.5)
        },
    );
    assert!(rail_width(&mut visual) > 528.);

    // Closing the last file tab shrinks smoothly back to 300 px.
    click(&mut visual, "FILE_TAB_CLOSE lib.rs");
    wait(&mut visual, "closing file shrinks rail to 300 px", &|v| {
        (rail_width(v) - 300.).abs() <= 1.
    });

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_unified_viewer_keeps_aligned_header_promotes_preview_from_files_and_maintains_single_watch(
) {
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-unified-1421");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "core.autocrlf", "false"][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "pub fn mission() {}\n").unwrap();
    std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "init",
        ][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(
        repo.join("lib.rs"),
        "pub fn mission() { println!(\"changed\"); }\n",
    )
    .unwrap();
    let canonical = if cfg!(windows) {
        repo.clone()
    } else {
        repo.canonicalize().unwrap()
    };
    let store = host
        .read_with(&cx, |root, _| root.app_store.clone())
        .unwrap();
    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let rail_width = |visual: &mut gpui::VisualTestContext| -> f32 {
        f32::from(visual.debug_bounds("MISSION_RAIL").unwrap().size.width)
    };
    let click = |visual: &mut gpui::VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    let watch_count = |visual: &mut gpui::VisualTestContext| -> usize {
        store.read_with(visual, |s, _| s.test_core.files.watched_roots().len())
    };
    let subject = crate::surfaces::side_panel::PanelSubject::Mission("test-mission".into());
    let files_watching = |visual: &mut gpui::VisualTestContext| -> bool {
        host.read_with(visual, |r, cx| {
            r.mission_workspace
                .read(cx)
                .rail_files
                .view(&subject)
                .is_some_and(|v| v.read(cx).watched().is_some())
        })
        .unwrap()
    };
    let changes_watching = |visual: &mut gpui::VisualTestContext| -> bool {
        host.read_with(visual, |r, cx| {
            r.mission_workspace
                .read(cx)
                .rail_files
                .changes_view(&subject)
                .is_some_and(|v| v.read(cx).watched().is_some())
        })
        .unwrap()
    };
    let viewer_watching = |visual: &mut gpui::VisualTestContext| -> bool {
        host.read_with(visual, |r, cx| {
            r.mission_workspace
                .read(cx)
                .rail_files
                .viewer(&subject)
                .is_some_and(|v| v.read(cx).watched().is_some())
        })
        .unwrap()
    };
    let watcher_owners = |visual: &mut gpui::VisualTestContext| -> (bool, bool, bool) {
        (
            files_watching(visual),
            changes_watching(visual),
            viewer_watching(visual),
        )
    };
    #[cfg(unix)]
    let dirty_active = |visual: &mut gpui::VisualTestContext| -> bool {
        host.read_with(visual, |r, cx| {
            r.mission_workspace
                .read(cx)
                .rail_files
                .dirty_tracker_active(cx)
        })
        .unwrap()
    };
    let rail_focused = |visual: &mut gpui::VisualTestContext| -> bool {
        host.update(visual, |r, window, cx| {
            r.mission_workspace.read(cx).rail_focus.is_focused(window)
        })
        .unwrap()
    };

    // 1. Sessions rail starts at 300 px with DirtyTracker exclusively owning the single watch.
    wait(
        &mut visual,
        "initial dirty dot and single watch on Sessions",
        &|v| {
            v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some()
                && watch_count(v) == 1
                && watcher_owners(v) == (false, false, false)
        },
    );
    #[cfg(unix)]
    assert!(dirty_active(&mut visual));

    // 2. Opening a diff from Changes widens to 700 px with aligned 40 px viewer + rail headers
    // and ChangesView exclusively owning the single watch.
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Changes list loaded with single watch", &|v| {
        v.debug_bounds("CHANGES_ROW lib.rs").is_some()
            && watch_count(v) == 1
            && watcher_owners(v) == (false, true, false)
    });
    #[cfg(unix)]
    assert!(!dirty_active(&mut visual));
    click(&mut visual, "CHANGES_ROW lib.rs");
    wait(&mut visual, "lib.rs preview diff opens at 700 px", &|v| {
        v.debug_bounds("CHANGES_DIFF_CODE").is_some()
            && v.debug_bounds("FILE_TAB_PREVIEW lib.rs").is_some()
            && (rail_width(v) - 700.).abs() <= 1.
            && watch_count(v) == 1
            && watcher_owners(v) == (false, true, false)
    });
    let viewer_hdr = visual.debug_bounds("FILE_TAB_STRIP").unwrap();
    let rail_hdr = visual.debug_bounds("MISSION_RAIL_HEADER").unwrap();
    assert!(
        (f32::from(viewer_hdr.size.height) - 34.).abs() <= 1.
            && (f32::from(rail_hdr.size.height) - 34.).abs() <= 1.
            && (f32::from(viewer_hdr.origin.y) - f32::from(rail_hdr.origin.y)).abs() <= 0.5,
        "viewer header and rail activity bar must form one aligned 34 px row: {viewer_hdr:?} vs {rail_hdr:?}"
    );

    // 3. Switching to Sessions keeps 700 px (0 px jump), hands the single watch exclusively to
    // UnifiedViewer, keeps DirtyTracker inactive, and routes Escape from the focused viewer back
    // to the Sessions rail focus handle.
    click(&mut visual, "PANEL_ACTIVITY Sessions");
    wait(
        &mut visual,
        "UnifiedViewer owns single watch on Sessions",
        &|v| watcher_owners(v) == (false, false, true) && watch_count(v) == 1,
    );
    assert!((rail_width(&mut visual) - 700.).abs() <= 1.);
    assert!(visual.debug_bounds("CHANGES_DIFF_CODE").is_some());
    #[cfg(unix)]
    assert!(
        !dirty_active(&mut visual),
        "DirtyTracker must stay inactive while UnifiedViewer owns the watch"
    );
    host.update(&mut visual, |r, window, cx| {
        let viewer = r
            .mission_workspace
            .read(cx)
            .rail_files
            .viewer(&subject)
            .unwrap();
        viewer.update(cx, |v, cx| v.focus_active(window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    assert!(
        !rail_focused(&mut visual),
        "viewer must hold focus before Escape"
    );
    visual.simulate_keystrokes("escape");
    wait(
        &mut visual,
        "Escape from viewer focuses Sessions rail",
        &|v| rail_focused(v),
    );

    // 4. Switching to Files keeps 700 px (0 px jump), hands watch exclusively to FilesView, and
    // opening the same file from Files promotes the Changes italic preview tab to pinned Code mode.
    click(&mut visual, "PANEL_ACTIVITY Files");
    wait(
        &mut visual,
        "Files rail owns single watch beside open diff",
        &|v| {
            watcher_owners(v) == (true, false, false)
                && watch_count(v) == 1
                && v.debug_bounds("FILES_ROW lib.rs").is_some()
        },
    );
    #[cfg(unix)]
    assert!(!dirty_active(&mut visual));
    assert!((rail_width(&mut visual) - 700.).abs() <= 1.);
    click(&mut visual, "FILES_ROW lib.rs");
    wait(
        &mut visual,
        "Files open promotes preview tab to pinned Code mode",
        &|v| {
            v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILE_TAB_PINNED lib.rs").is_some()
                && v.debug_bounds("FILE_TAB_PREVIEW lib.rs").is_none()
        },
    );

    // 5. Hiding rail narrows to 460 px, keeps PANEL_COLLAPSE reachable, and UnifiedViewer
    // exclusively owns the single watch without duplicates.
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait(
        &mut visual,
        "hidden rail transfers single watch to viewer",
        &|v| {
            (rail_width(v) - 460.).abs() <= 1.
                && v.debug_bounds("PANEL_COLLAPSE").is_some()
                && watcher_owners(v) == (false, false, true)
                && watch_count(v) == 1
        },
    );
    #[cfg(unix)]
    assert!(!dirty_active(&mut visual));

    // 6. Restoring rail, switching to Sessions, closing last tab shrinks to 300 px and
    // hands the single watch back to DirtyTracker; collapsing releases all watches (0).
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait(&mut visual, "rail restored at 700 px", &|v| {
        (rail_width(v) - 700.).abs() <= 1.
            && v.debug_bounds("PANEL_ACTIVITY Sessions").is_some()
            && watcher_owners(v) == (true, false, false)
            && watch_count(v) == 1
    });
    click(&mut visual, "PANEL_ACTIVITY Sessions");
    click(&mut visual, "FILE_TAB_CLOSE lib.rs");
    wait(
        &mut visual,
        "closing last tab shrinks to 300 px and keeps dirty dot",
        &|v| {
            (rail_width(v) - 300.).abs() <= 1.
                && v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some()
                && watcher_owners(v) == (false, false, false)
                && watch_count(v) == 1
        },
    );
    #[cfg(unix)]
    assert!(dirty_active(&mut visual));
    click(&mut visual, "PANEL_COLLAPSE");
    wait(
        &mut visual,
        "collapsing rail releases every daemon watch",
        &|v| watch_count(v) == 0 && watcher_owners(v) == (false, false, false),
    );
    #[cfg(unix)]
    assert!(!dirty_active(&mut visual));

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_sessions_rail_refreshes_pinned_branch_diff_when_comparison_ref_moves() {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-branch-ref-move");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("lib.rs"), "pub fn base() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "init"]);
    // Local comparison branch `cmp-base` starts at `main`, while feature branch `feat/live`
    // has 2 commits ahead modifying `lib.rs` and adding `extra.rs`.
    run_git(&["branch", "cmp-base", "main"]);
    run_git(&["checkout", "-q", "-b", "feat/live"]);
    std::fs::write(repo.join("lib.rs"), "pub fn updated() -> i32 { 42 }\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "feat: update lib"]);
    std::fs::write(repo.join("extra.rs"), "pub fn extra() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "feat: add extra"]);

    let canonical = if cfg!(windows) {
        repo.clone()
    } else {
        repo.canonicalize().unwrap()
    };
    let store = host
        .read_with(&cx, |root, _| root.app_store.clone())
        .unwrap();
    let events = store.read_with(&cx, |s, _| s.test_core.events.clone());
    let mut sent = events.subscribe();

    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let click = |visual: &mut gpui::VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    let subject = crate::surfaces::side_panel::PanelSubject::Mission("test-mission".into());
    let viewer_watching = |visual: &mut gpui::VisualTestContext| -> bool {
        host.read_with(visual, |r, cx| {
            r.mission_workspace
                .read(cx)
                .rail_files
                .viewer(&subject)
                .is_some_and(|v| v.read(cx).watched().is_some())
        })
        .unwrap()
    };

    // 1. Open Changes, choose `cmp-base` as Base, open & pin `lib.rs` on All changes.
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Changes ready with main base", &|v| {
        v.debug_bounds("CHANGES_BASE_CHIP Auto · main").is_some()
            && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    click(&mut visual, "CHANGES_BASE_CHIP Auto · main");
    wait(&mut visual, "base picker lists cmp-base", &|v| {
        v.debug_bounds("CHANGES_BASE_PICKER_ITEM 1 cmp-base")
            .is_some()
    });
    click(&mut visual, "CHANGES_BASE_PICKER_ITEM 1 cmp-base");
    wait(&mut visual, "cmp-base active with lib.rs listed", &|v| {
        v.debug_bounds("CHANGES_BASE_CHIP cmp-base").is_some()
            && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    click(&mut visual, "CHANGES_ROW lib.rs");
    wait(&mut visual, "lib.rs diff opened", &|v| {
        v.debug_bounds("CHANGES_DIFF_CODE").is_some() && v.debug_bounds("VIEWER_PIN_TAB").is_some()
    });
    click(&mut visual, "VIEWER_PIN_TAB");
    wait(&mut visual, "lib.rs pinned", &|v| {
        v.debug_bounds("FILE_TAB_PINNED lib.rs").is_some()
    });

    // 2. Switch to Sessions so Changes is hidden and UnifiedViewer owns the watch, then prove
    // real OS watcher delivery via an independent sentinel before moving the Git ref.
    click(&mut visual, "PANEL_ACTIVITY Sessions");
    wait(&mut visual, "UnifiedViewer owns watch on Sessions", &|v| {
        viewer_watching(v) && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
    });
    while matches!(
        sent.try_recv(),
        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ) {}
    let sentinel = canonical.join(".watch-ready");
    let mut probe = 0u32;
    let mut last_probe = std::time::Instant::now() - std::time::Duration::from_secs(2);
    let mut saw_changed = false;
    let mut saw_status = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && !(saw_changed && saw_status) {
        if last_probe.elapsed() >= std::time::Duration::from_secs(1) {
            probe += 1;
            std::fs::write(&sentinel, format!("ready-{probe}\n")).unwrap();
            last_probe = std::time::Instant::now();
        }
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|c| {
                        runner_core::app_paths::same_checkout_path(&c.root, &canonical)
                            && (c.paths.iter().any(|p| p == ".watch-ready")
                                || (c.paths.is_empty() && c.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|u| {
                        runner_core::app_paths::same_checkout_path(&u.root, &canonical)
                            && u.status.entries.iter().any(|e| e.path == ".watch-ready")
                    }) {
                        saw_status = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !(saw_changed && saw_status) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(
        saw_changed && saw_status,
        "timed out waiting for viewer watch readiness on Sessions"
    );
    std::fs::remove_file(&sentinel).unwrap();
    wait(&mut visual, "sentinel cleaned and dirty dot clear", &|v| {
        v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none()
            && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
    });

    // 3. Move ONLY `cmp-base` to HEAD while staying on Sessions: pinned All changes diff must
    // settle to `FILE_DIFF_NO_CHANGES` without switching rails.
    run_git(&["branch", "-f", "cmp-base", "HEAD"]);
    wait(
        &mut visual,
        "moving cmp-base to HEAD settles pinned Branch diff to NoChanges on Sessions",
        &|v| {
            v.debug_bounds("FILE_DIFF_NO_CHANGES").is_some()
                && v.debug_bounds("CHANGES_DIFF_CODE").is_none()
                && v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
        },
    );

    // 4. Move `cmp-base` back to `main` while STILL on Sessions: settled NoChanges tab must
    // reload its diff automatically without switching rails.
    run_git(&["branch", "-f", "cmp-base", "main"]);
    wait(
        &mut visual,
        "moving cmp-base back to main reloads settled NoChanges Branch diff on Sessions",
        &|v| {
            v.debug_bounds("CHANGES_DIFF_CODE").is_some()
                && v.debug_bounds("FILE_DIFF_NO_CHANGES").is_none()
                && v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_sessions_rail_commit_viewed_does_not_amber_uncommitted_and_clear_clears_amber() {
    use runner_core::protocol::changes::ChangesTarget;
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-commit-vs-wt-viewed");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| -> String {
        let out = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("lib.rs"), "pub fn base() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "init"]);
    run_git(&["checkout", "-q", "-b", "feat/viewed"]);
    std::fs::write(repo.join("lib.rs"), "pub fn commit_v() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "feat: commit edit"]);
    let commit_short = run_git(&["rev-parse", "--short=7", "HEAD"]);
    // Also leave an uncommitted working-tree edit on the same file.
    std::fs::write(repo.join("lib.rs"), "pub fn wt_v1() {}\n").unwrap();

    let canonical = if cfg!(windows) {
        repo.clone()
    } else {
        repo.canonicalize().unwrap()
    };
    let store = host
        .read_with(&cx, |root, _| root.app_store.clone())
        .unwrap();
    let events = store.read_with(&cx, |s, _| s.test_core.events.clone());
    let mut sent = events.subscribe();

    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let click = |visual: &mut gpui::VisualTestContext, selector: &str| {
        let sel: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        let bounds = visual
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    let subject = crate::surfaces::side_panel::PanelSubject::Mission("test-mission".into());
    let viewer = |visual: &mut gpui::VisualTestContext| {
        host.read_with(visual, |r, cx| {
            r.mission_workspace.read(cx).rail_files.viewer(&subject)
        })
        .unwrap()
    };

    // 1. Open and pin BOTH Uncommitted `lib.rs` (tab 0) and historical Commit `lib.rs` (tab 1).
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Uncommitted lib.rs listed", &|v| {
        v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    click(&mut visual, "CHANGES_ROW lib.rs");
    wait(&mut visual, "Uncommitted lib.rs diff loaded", &|v| {
        v.debug_bounds("CHANGES_DIFF_CODE").is_some() && v.debug_bounds("VIEWER_PIN_TAB").is_some()
    });
    click(&mut visual, "VIEWER_PIN_TAB");
    let v1_blobs = viewer(&mut visual)
        .unwrap()
        .read_with(&visual, |v, _| {
            v.loaded_diff_meta()
                .map(|(_, _, _, o, n)| (o.map(str::to_owned), n.map(str::to_owned)))
        })
        .unwrap();

    let commit_sel: &'static str =
        Box::leak(format!("CHANGES_COMMIT {commit_short}").into_boxed_str());
    wait(&mut visual, "commit row listed", &|v| {
        v.debug_bounds(commit_sel).is_some()
    });
    click(&mut visual, commit_sel);
    wait(&mut visual, "commit lib.rs listed", &|v| {
        v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    click(&mut visual, "CHANGES_ROW lib.rs");
    wait(&mut visual, "commit lib.rs preview diff opened", &|v| {
        v.debug_bounds("CHANGES_DIFF_CODE").is_some() && v.debug_bounds("VIEWER_PIN_TAB").is_some()
    });
    click(&mut visual, "VIEWER_PIN_TAB");
    wait(&mut visual, "both tabs pinned", &|v| {
        viewer(v)
            .unwrap()
            .read_with(v, |viewer, _| viewer.open_tabs().len() == 2)
    });

    // 2. Switch to Sessions (Changes hidden) and mark the historical commit tab viewed.
    click(&mut visual, "PANEL_ACTIVITY Sessions");
    wait(&mut visual, "Sessions active with viewer watch", &|v| {
        viewer(v)
            .unwrap()
            .read_with(v, |viewer, _| viewer.watched().is_some())
            && v.debug_bounds("CHANGES_HEADER_VIEWED").is_some()
    });
    click(&mut visual, "CHANGES_HEADER_VIEWED");
    wait(&mut visual, "commit tab marked viewed", &|v| {
        viewer(v).unwrap().read_with(v, |viewer, _| {
            viewer.active_diff_viewed() == Some((true, false))
        })
    });

    // Switch to tab 0 (Uncommitted `lib.rs`): historical commit mark must NEVER turn it amber!
    let v_ent = viewer(&mut visual).unwrap();
    v_ent.update(&mut visual, |v, cx| v.activate_tab(0, cx));
    visual.run_until_parked();
    wait(
        &mut visual,
        "Uncommitted diff stays unviewed and NOT amber after commit-only viewed mark",
        &|v| {
            v.debug_bounds("CHANGES_DIFF_CODE").is_some()
                && v_ent.read_with(v, |viewer, _| {
                    viewer.loaded_diff_meta().is_some_and(|(t, ..)| {
                        *t == crate::surfaces::changes::model::SelectedTarget::Uncommitted
                    }) && viewer.active_diff_viewed() == Some((false, false))
                })
        },
    );

    // 3. Prove watcher readiness on Sessions, mark Uncommitted v1 viewed, edit to v2 (becomes
    // amber `(false, true)`), then clear v1's tracked mark in daemon: amber must clear to
    // `(false, false)` while staying on Sessions.
    while matches!(
        sent.try_recv(),
        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ) {}
    let sentinel = canonical.join(".watch-ready");
    let mut probe = 0u32;
    let mut last_probe = std::time::Instant::now() - std::time::Duration::from_secs(2);
    let mut saw_changed = false;
    let mut saw_status = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && !(saw_changed && saw_status) {
        if last_probe.elapsed() >= std::time::Duration::from_secs(1) {
            probe += 1;
            std::fs::write(&sentinel, format!("ready-{probe}\n")).unwrap();
            last_probe = std::time::Instant::now();
        }
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|c| {
                        runner_core::app_paths::same_checkout_path(&c.root, &canonical)
                            && (c.paths.iter().any(|p| p == ".watch-ready")
                                || (c.paths.is_empty() && c.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|u| {
                        runner_core::app_paths::same_checkout_path(&u.root, &canonical)
                            && u.status.entries.iter().any(|e| e.path == ".watch-ready")
                    }) {
                        saw_status = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !(saw_changed && saw_status) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(saw_changed && saw_status, "sentinel watch readiness");
    std::fs::remove_file(&sentinel).unwrap();

    // Mark v1 viewed, wait for daemon write, then edit to v2.
    while matches!(
        sent.try_recv(),
        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ) {}
    click(&mut visual, "CHANGES_HEADER_VIEWED");
    let mut saw_viewed = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !(saw_viewed
        && v_ent.read_with(&visual, |viewer, _| {
            viewer.active_diff_viewed() == Some((true, false))
        }))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for v1 viewed persisted"
        );
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        while let Ok(ev) = sent.try_recv() {
            if ev.name == runner_core::protocol::changes::CHANGES_VIEWED_EVENT {
                saw_viewed = true;
            }
        }
        std::thread::yield_now();
    }

    std::fs::write(repo.join("lib.rs"), "pub fn wt_v2() {}\n").unwrap();
    wait(
        &mut visual,
        "v2 diff loads with amber changed_since_viewed",
        &|v| {
            v_ent.read_with(v, |viewer, _| {
                viewer
                    .loaded_diff_meta()
                    .and_then(|(_, _, _, _, new_blob)| new_blob)
                    .is_some_and(|blob| Some(blob) != v1_blobs.1.as_deref())
                    && viewer.active_diff_viewed() == Some((false, true))
            })
        },
    );

    // Mark v2 viewed (`(true, false)`), then uncheck v2 while staying on Sessions: daemon still
    // holds v1's tracked mark, so unchecked v2 must return to amber `(false, true)`.
    click(&mut visual, "CHANGES_HEADER_VIEWED");
    wait(&mut visual, "v2 marked viewed", &|v| {
        v.debug_bounds("CHANGES_HEADER_VIEWED checked").is_some()
            && v_ent.read_with(v, |viewer, _| {
                viewer.active_diff_viewed() == Some((true, false))
            })
    });
    click(&mut visual, "CHANGES_HEADER_VIEWED checked");
    wait(
        &mut visual,
        "unchecking v2 restores amber (false, true) because v1 is still tracked",
        &|v| {
            v_ent.read_with(v, |viewer, _| {
                viewer.active_diff_viewed() == Some((false, true))
            })
        },
    );

    // Clear the tracked v1 mark on daemon while staying on Sessions: amber on v2 must clear!
    store.read_with(&visual, |s, _| {
        s.client
            .changes_set_viewed(
                &canonical,
                &ChangesTarget::Uncommitted,
                "lib.rs",
                v1_blobs.0.as_deref(),
                v1_blobs.1.as_deref(),
                false,
            )
            .unwrap();
    });
    wait(
        &mut visual,
        "clearing tracked v1 mark clears amber on v2 while staying on Sessions",
        &|v| {
            v_ent.read_with(v, |viewer, _| {
                viewer.active_diff_viewed() == Some((false, false))
            })
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_sessions_rail_updates_pinned_branch_scope_and_base_on_branch_checkout() {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-branch-checkout-scope");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("lib.rs"), "pub fn main_base() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "init"]);

    // `branch-a` has 3 commits ahead of `main`; `base-b` sits at commit 1 (modifying `lib.rs` to
    // v1), and `branch-b` points at the EXACT SAME HEAD as `branch-a` (commit 3, `lib.rs` at v2).
    run_git(&["checkout", "-q", "-b", "branch-a"]);
    std::fs::write(repo.join("lib.rs"), "pub fn base_b_v1() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "feat: v1"]);
    run_git(&["branch", "base-b", "HEAD"]);
    std::fs::write(repo.join("lib.rs"), "pub fn tip_v2() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "feat: v2"]);
    std::fs::write(repo.join("extra.rs"), "pub fn extra() {}\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "feat: extra"]);
    run_git(&["branch", "branch-b", "HEAD"]);

    let canonical = if cfg!(windows) {
        repo.clone()
    } else {
        repo.canonicalize().unwrap()
    };
    let store = host
        .read_with(&cx, |root, _| root.app_store.clone())
        .unwrap();
    let events = store.read_with(&cx, |s, _| s.test_core.events.clone());
    let mut sent = events.subscribe();

    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            // Save a distinct comparison base (`refs/heads/base-b`) for `branch-b`.
            store.update_settings(
                |settings| {
                    settings.set_changes_base(
                        &canonical,
                        Some("branch-b"),
                        Some("refs/heads/base-b"),
                    )
                },
                false,
                cx,
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let click = |visual: &mut gpui::VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    let subject = crate::surfaces::side_panel::PanelSubject::Mission("test-mission".into());
    let viewer = |visual: &mut gpui::VisualTestContext| {
        host.read_with(visual, |r, cx| {
            r.mission_workspace.read(cx).rail_files.viewer(&subject)
        })
        .unwrap()
    };

    // 1. Open and pin `lib.rs` on `All changes` while on `branch-a` (Auto -> `main`).
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Changes ready on branch-a", &|v| {
        v.debug_bounds("CHANGES_BASE_CHIP Auto · main").is_some()
            && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    click(&mut visual, "CHANGES_ROW lib.rs");
    wait(&mut visual, "lib.rs diff opened on branch-a", &|v| {
        v.debug_bounds("CHANGES_DIFF_CODE").is_some() && v.debug_bounds("VIEWER_PIN_TAB").is_some()
    });
    click(&mut visual, "VIEWER_PIN_TAB");
    let v_ent = viewer(&mut visual).unwrap();
    let main_old_blob = v_ent
        .read_with(&visual, |v, _| {
            v.loaded_diff_meta()
                .and_then(|(_, _, _, old_blob, _)| old_blob.map(str::to_owned))
        })
        .expect("main old blob");
    let scope_a = v_ent
        .read_with(&visual, |v, _| v.active_diff_scope_label())
        .unwrap();
    assert!(
        scope_a.contains("branch-a") && scope_a.contains("main"),
        "expected branch-a vs main scope pill, got {scope_a:?}"
    );

    // 2. Switch to Sessions (Changes hidden) and prove real watcher readiness via sentinel.
    click(&mut visual, "PANEL_ACTIVITY Sessions");
    wait(&mut visual, "UnifiedViewer owns watch on Sessions", &|v| {
        v_ent.read_with(v, |viewer, _| viewer.watched().is_some())
            && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
    });
    while matches!(
        sent.try_recv(),
        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ) {}
    let sentinel = canonical.join(".watch-ready");
    let mut probe = 0u32;
    let mut last_probe = std::time::Instant::now() - std::time::Duration::from_secs(2);
    let mut saw_changed = false;
    let mut saw_status = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && !(saw_changed && saw_status) {
        if last_probe.elapsed() >= std::time::Duration::from_secs(1) {
            probe += 1;
            std::fs::write(&sentinel, format!("ready-{probe}\n")).unwrap();
            last_probe = std::time::Instant::now();
        }
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|c| {
                        runner_core::app_paths::same_checkout_path(&c.root, &canonical)
                            && (c.paths.iter().any(|p| p == ".watch-ready")
                                || (c.paths.is_empty() && c.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|u| {
                        runner_core::app_paths::same_checkout_path(&u.root, &canonical)
                            && u.status.entries.iter().any(|e| e.path == ".watch-ready")
                    }) {
                        saw_status = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !(saw_changed && saw_status) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(saw_changed && saw_status, "sentinel watch readiness");
    std::fs::remove_file(&sentinel).unwrap();
    wait(&mut visual, "sentinel cleaned", &|v| {
        v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none()
    });

    // 3. Check out `branch-b` at the exact same HEAD while staying on Sessions: both the scope
    // pill AND the displayed diff comparison must switch from `(branch-a, main)` to
    // `(branch-b, refs/heads/base-b)` without reopening Changes!
    run_git(&["checkout", "-q", "branch-b"]);
    wait(
        &mut visual,
        "checking out branch-b at same HEAD updates scope pill and reloads against base-b on Sessions",
        &|v| {
            v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
                && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
                && v_ent.read_with(v, |viewer, _| {
                    let scope_ok = viewer
                        .active_diff_scope_label()
                        .is_some_and(|s| s.contains("branch-b") && s.contains("base-b"));
                    let diff_ok = viewer.loaded_diff_meta().is_some_and(|(_, base, _, old, _)| {
                        base == Some("refs/heads/base-b")
                            && old.is_some()
                            && old != Some(main_old_blob.as_str())
                    });
                    scope_ok && diff_ok
                })
        },
    );

    // 4. Detach HEAD while STILL on Sessions: scope pill must drop `branch-b` and must NOT fall
    // back to the original checkout branch name `branch-a`.
    run_git(&["checkout", "-q", "--detach", "HEAD"]);
    wait(
        &mut visual,
        "detached HEAD drops stale branch name from scope pill on Sessions",
        &|v| {
            v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
                && v_ent.read_with(v, |viewer, _| {
                    viewer
                        .active_diff_scope_label()
                        .is_some_and(|s| !s.contains("branch-a") && !s.contains("branch-b"))
                })
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_sessions_clean_preview_clears_tab_badge_and_preserves_open_tab_and_width_on_changes_switch(
) {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-clean-preview-switch");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["config", "core.autocrlf", "false"]);
    let original = "line_1 = \"original 1\"\nline_2 = \"original 2\"\n";
    std::fs::write(repo.join("alpha.py"), original).unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "init"]);
    std::fs::write(
        repo.join("alpha.py"),
        "line_1 = \"edited 1\"\nline_2 = \"original 2\"\n",
    )
    .unwrap();

    let canonical = if cfg!(windows) {
        repo.clone()
    } else {
        repo.canonicalize().unwrap()
    };
    let store = host
        .read_with(&cx, |root, _| root.app_store.clone())
        .unwrap();
    let events = store.read_with(&cx, |s, _| s.test_core.events.clone());
    let mut sent = events.subscribe();

    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let click = |visual: &mut gpui::VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    let panel_width = |visual: &mut gpui::VisualTestContext| {
        visual
            .debug_bounds("MISSION_RAIL")
            .map(|b| f32::from(b.size.width))
    };
    let subject = crate::surfaces::side_panel::PanelSubject::Mission("test-mission".into());
    let viewer = |visual: &mut gpui::VisualTestContext| {
        host.read_with(visual, |r, cx| {
            r.mission_workspace.read(cx).rail_files.viewer(&subject)
        })
        .unwrap()
    };
    let changes_entity = |visual: &mut gpui::VisualTestContext| {
        host.read_with(visual, |r, cx| {
            r.mission_workspace
                .read(cx)
                .rail_files
                .changes_view(&subject)
        })
        .unwrap()
    };

    // 1. In mission Changes, open uncommitted `alpha.py` as the italic preview tab.
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(&mut visual, "Changes lists alpha.py", &|v| {
        v.debug_bounds("CHANGES_ROW alpha.py").is_some()
    });
    click(&mut visual, "CHANGES_ROW alpha.py");
    wait(
        &mut visual,
        "alpha.py preview diff opened at 700 px",
        &|v| {
            v.debug_bounds("FILE_TAB_PREVIEW alpha.py").is_some()
                && v.debug_bounds("FILE_TAB_LETTER alpha.py M").is_some()
                && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
                && panel_width(v).is_some_and(|w| (w - 700.).abs() < 0.25)
        },
    );
    let widened_w = panel_width(&mut visual).unwrap();
    let v_ent = viewer(&mut visual).unwrap();
    let c_ent = changes_entity(&mut visual).unwrap();

    // 2. Switch to Sessions and prove live watcher readiness.
    click(&mut visual, "PANEL_ACTIVITY Sessions");
    wait(
        &mut visual,
        "Sessions rail active with viewer watching",
        &|v| {
            v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
                && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
                && v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some()
                && v_ent.read_with(v, |viewer, _| viewer.watched().is_some())
                && panel_width(v).is_some_and(|w| (w - widened_w).abs() < 0.5)
        },
    );
    while matches!(
        sent.try_recv(),
        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ) {}
    let sentinel = canonical.join(".watch-ready");
    let mut probe = 0u32;
    let mut last_probe = std::time::Instant::now() - std::time::Duration::from_secs(2);
    let mut saw_changed = false;
    let mut saw_status = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && !(saw_changed && saw_status) {
        if last_probe.elapsed() >= std::time::Duration::from_secs(1) {
            probe += 1;
            std::fs::write(&sentinel, format!("ready-{probe}\n")).unwrap();
            last_probe = std::time::Instant::now();
        }
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|c| {
                        runner_core::app_paths::same_checkout_path(&c.root, &canonical)
                            && (c.paths.iter().any(|p| p == ".watch-ready")
                                || (c.paths.is_empty() && c.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|u| {
                        runner_core::app_paths::same_checkout_path(&u.root, &canonical)
                            && u.status.entries.iter().any(|e| e.path == ".watch-ready")
                    }) {
                        saw_status = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !(saw_changed && saw_status) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(saw_changed && saw_status, "sentinel watch readiness");
    std::fs::remove_file(&sentinel).unwrap();

    // 3. Restore `alpha.py` to clean on disk while on Sessions: viewer falls back to Code,
    // dirty dot clears, stale M badge disappears, and width stays 700 px.
    std::fs::write(repo.join("alpha.py"), original).unwrap();
    wait(
        &mut visual,
        "alpha.py falls back to clean Code with no M badge and no dirty dot",
        &|v| {
            v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILE_TAB alpha.py").is_some()
                && v.debug_bounds("FILE_TAB_LETTER alpha.py M").is_none()
                && v.debug_bounds("VIEWER_MODE_DIFF").is_none()
                && v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none()
                && panel_width(v).is_some_and(|w| (w - widened_w).abs() < 0.5)
        },
    );

    // 4. Switch right rail back to Changes while `alpha.py` is visibly open:
    // Changes refreshes to 0 uncommitted files, yet `alpha.py` stays open at 700 px (0 px jump).
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(
        &mut visual,
        "Changes settles empty while preserving open alpha.py and 700 px width",
        &|v| {
            v.debug_bounds("PANEL_ACTIVITY Changes active").is_some()
                && c_ent.read_with(v, |c, _| c.fresh_dirty_changes() == Some(false))
                && v.debug_bounds("CHANGES_ROW alpha.py").is_none()
                && v.debug_bounds("FILE_TAB alpha.py").is_some()
                && v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILE_TAB_LETTER alpha.py M").is_none()
                && panel_width(v).is_some_and(|w| (w - widened_w).abs() < 0.5)
        },
    );

    // 5. Re-dirty `alpha.py`, open it as preview on Changes, then restore it to clean while
    // staying directly on Changes: emptying Uncommitted must also transition the sole active
    // preview cleanly to Code at 700 px instead of collapsing the panel without a close action.
    click(&mut visual, "FILE_TAB_CLOSE alpha.py");
    wait(&mut visual, "explicit close shrinks back to 300 px", &|v| {
        v.debug_bounds("FILE_TAB alpha.py").is_none()
            && panel_width(v).is_some_and(|w| (w - 300.).abs() < 2.)
    });
    std::fs::write(
        repo.join("alpha.py"),
        "line_1 = \"edited again\"\nline_2 = \"original 2\"\n",
    )
    .unwrap();
    wait(&mut visual, "Changes lists alpha.py again", &|v| {
        v.debug_bounds("CHANGES_ROW alpha.py").is_some()
    });
    click(&mut visual, "CHANGES_ROW alpha.py");
    wait(&mut visual, "alpha.py preview reopened on Changes", &|v| {
        v.debug_bounds("FILE_TAB_PREVIEW alpha.py").is_some()
            && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
            && panel_width(v).is_some_and(|w| (w - widened_w).abs() < 2.)
    });
    std::fs::write(repo.join("alpha.py"), original).unwrap();
    wait(
        &mut visual,
        "sole preview transitions to clean Code on Changes without collapsing panel",
        &|v| {
            v.debug_bounds("CHANGES_ROW alpha.py").is_none()
                && v.debug_bounds("FILE_TAB alpha.py").is_some()
                && v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILE_TAB_LETTER alpha.py M").is_none()
                && v.debug_bounds("VIEWER_MODE_DIFF").is_none()
                && panel_width(v).is_some_and(|w| (w - widened_w).abs() < 0.5)
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn held_live_changes_snapshot_released_after_switching_to_sessions_does_not_replace_preview() {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-held-snapshot-hidden-changes");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.rs"), "pub fn a() { 0 }\n").unwrap();
    std::fs::write(repo.join("b.rs"), "pub fn b() { 0 }\n").unwrap();
    std::fs::write(repo.join("c.rs"), "pub fn c() { 0 }\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "init"]);

    // `topic` has 3 commits ahead of `alt-base` (starting at `main`):
    // commit 1 changes `a.rs`, commit 2 changes `b.rs`, commit 3 changes `c.rs`.
    // Moving `alt-base` forward to commit 1 leaves `b.rs` and `c.rs` in `All changes`
    // while removing `a.rs`.
    run_git(&["branch", "alt-base", "main"]);
    run_git(&["checkout", "-q", "-b", "topic"]);
    std::fs::write(repo.join("a.rs"), "pub fn a() { 1 }\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "change a"]);
    std::fs::write(repo.join("b.rs"), "pub fn b() { 1 }\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "change b"]);
    std::fs::write(repo.join("c.rs"), "pub fn c() { 1 }\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "change c"]);

    let canonical = if cfg!(windows) {
        repo.clone()
    } else {
        repo.canonicalize().unwrap()
    };
    let store = host
        .read_with(&cx, |root, _| root.app_store.clone())
        .unwrap();
    let events = store.read_with(&cx, |s, _| s.test_core.events.clone());
    let mut sent = events.subscribe();

    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.update_settings(
                |settings| {
                    settings.set_changes_base(
                        &canonical,
                        Some("topic"),
                        Some("refs/heads/alt-base"),
                    )
                },
                false,
                cx,
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let click = |visual: &mut gpui::VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.run_until_parked();
    };
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    let subject = crate::surfaces::side_panel::PanelSubject::Mission("test-mission".into());
    let viewer = |visual: &mut gpui::VisualTestContext| {
        host.read_with(visual, |r, cx| {
            r.mission_workspace.read(cx).rail_files.viewer(&subject)
        })
        .unwrap()
    };
    let changes_entity = |visual: &mut gpui::VisualTestContext| {
        host.read_with(visual, |r, cx| {
            r.mission_workspace
                .read(cx)
                .rail_files
                .changes_view(&subject)
        })
        .unwrap()
    };

    // 1. Open Changes (`All changes` vs `alt-base`) and preview `a.rs` while `b.rs` is also changed.
    click(&mut visual, "PANEL_ACTIVITY Changes");
    wait(
        &mut visual,
        "Changes lists a.rs and b.rs under All changes",
        &|v| {
            v.debug_bounds("CHANGES_BASE_CHIP alt-base").is_some()
                && v.debug_bounds("CHANGES_ROW a.rs").is_some()
                && v.debug_bounds("CHANGES_ROW b.rs").is_some()
        },
    );
    click(&mut visual, "CHANGES_ROW a.rs");
    wait(&mut visual, "a.rs preview diff loaded", &|v| {
        v.debug_bounds("FILE_TAB_PREVIEW a.rs").is_some()
            && v.debug_bounds("CHANGES_DIFF_CODE").is_some()
    });
    let v_ent = viewer(&mut visual).unwrap();
    let c_ent = changes_entity(&mut visual).unwrap();

    // 2. Prove live OS watcher readiness while Changes is active.
    while matches!(
        sent.try_recv(),
        Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ) {}
    let sentinel = canonical.join(".watch-ready");
    let mut probe = 0u32;
    let mut last_probe = std::time::Instant::now() - std::time::Duration::from_secs(2);
    let mut saw_changed = false;
    let mut saw_status = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline && !(saw_changed && saw_status) {
        if last_probe.elapsed() >= std::time::Duration::from_secs(1) {
            probe += 1;
            std::fs::write(&sentinel, format!("ready-{probe}\n")).unwrap();
            last_probe = std::time::Instant::now();
        }
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|c| {
                        runner_core::app_paths::same_checkout_path(&c.root, &canonical)
                            && (c.paths.iter().any(|p| p == ".watch-ready")
                                || (c.paths.is_empty() && c.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|u| {
                        runner_core::app_paths::same_checkout_path(&u.root, &canonical)
                            && u.status.entries.iter().any(|e| e.path == ".watch-ready")
                    }) {
                        saw_status = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !(saw_changed && saw_status) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(saw_changed && saw_status, "sentinel watch readiness");
    std::fs::remove_file(&sentinel).unwrap();
    wait(&mut visual, "sentinel cleared from Changes", &|v| {
        v.debug_bounds("CHANGES_ROW .watch-ready").is_none()
            && v.debug_bounds("CHANGES_ROW a.rs").is_some()
            && v.debug_bounds("CHANGES_ROW b.rs").is_some()
    });

    // 3. Hold live Changes snapshots, move `alt-base` to commit 1 (so only `b.rs`/`c.rs` remain
    // under `All changes`), wait for the live snapshot (`allow_preview_replace = true`) to be
    // captured in flight, switch to Sessions, and then release the held Changes snapshot.
    c_ent.update(&mut visual, |c, _| c.set_hold_snapshots(true));
    run_git(&["branch", "-f", "alt-base", "HEAD~2"]);
    wait(
        &mut visual,
        "live Changes snapshot captured in flight",
        &|v| c_ent.read_with(v, |c, _| c.held_snapshots_len() > 0),
    );

    click(&mut visual, "PANEL_ACTIVITY Sessions");
    wait(&mut visual, "Sessions rail active", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
    });

    c_ent.update(&mut visual, |c, _| {
        c.set_hold_snapshots(false);
        assert!(c.release_held_snapshots() > 0);
    });
    // Drive the released ChangesView snapshot completion task to completion before asserting.
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    // Wait for Sessions's own viewer refresh to settle `a.rs` to NoChanges; the released stale
    // Changes snapshot must NOT replace `a.rs` with `b.rs`.
    wait(
        &mut visual,
        "a.rs stays open as NoChanges on Sessions after releasing stale Changes snapshot",
        &|v| {
            v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
                && v.debug_bounds("FILE_DIFF_NO_CHANGES").is_some()
                && v_ent.read_with(v, |viewer, _| {
                    viewer.open_tabs() == vec!["a.rs".to_string()]
                        && viewer.active_tab().as_deref() == Some("a.rs")
                })
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[cfg(unix)]
#[test]
fn sessions_dirty_dot_watches_main_checkout_clean_dirty_clean_and_releases_watch() {
    use runner_core::protocol::files::{
        FilesChanged, FilesStatusChanged, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
    };
    use std::process::Command;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-main-watch");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "core.autocrlf", "false"][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "pub fn clean() {}\n").unwrap();
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "init",
        ][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    let canonical = if cfg!(windows) {
        repo.clone()
    } else {
        repo.canonicalize().unwrap()
    };
    let store = host
        .read_with(&cx, |root, _| root.app_store.clone())
        .unwrap();
    let events = store.read_with(&cx, |store, _| store.test_core.events.clone());
    let mut sent = events.subscribe();

    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [canonical.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.run_until_parked();

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };
    let watched_roots = |visual: &gpui::VisualTestContext| {
        store.read_with(visual, |store, _| store.test_core.files.watched_roots())
    };

    // 1. Mission opens on Sessions on a clean main checkout: DirtyTracker acquires a daemon watch
    // and delivers its startup status event (subscribed before open_mission).
    wait(
        &mut visual,
        "Sessions tracker watches main checkout",
        &|v| {
            watched_roots(v)
                .iter()
                .any(|p| runner_core::app_paths::same_checkout_path(p, &canonical))
        },
    );
    let mut saw_startup = false;
    let watcher_deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < watcher_deadline && !saw_startup {
        visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                        |update| {
                            runner_core::app_paths::same_checkout_path(&update.root, &canonical)
                        },
                    ) {
                        saw_startup = true;
                        break;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !saw_startup {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(
        saw_startup,
        "timed out waiting for startup FILES_STATUS_EVENT on main checkout"
    );
    assert!(
        visual.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none(),
        "clean main checkout must not show dirty dot"
    );

    // Prove OS watcher delivery is live via an independent sentinel before touching `lib.rs`.
    let sentinel = repo.join(".watch-ready");
    std::fs::write(&sentinel, "ready\n").unwrap();
    let mut saw_changed = false;
    let mut saw_status = false;
    let sentinel_deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < sentinel_deadline && !(saw_changed && saw_status) {
        visual.run_until_parked();
        loop {
            match sent.try_recv() {
                Ok(event) if event.name == FILES_CHANGED_EVENT => {
                    if serde_json::from_value::<FilesChanged>(event.payload).is_ok_and(|changed| {
                        runner_core::app_paths::same_checkout_path(&changed.root, &canonical)
                            && (changed.paths.iter().any(|p| p == ".watch-ready")
                                || (changed.paths.is_empty() && changed.folders == [""]))
                    }) {
                        saw_changed = true;
                    }
                }
                Ok(event) if event.name == FILES_STATUS_EVENT => {
                    if serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(
                        |update| {
                            runner_core::app_paths::same_checkout_path(&update.root, &canonical)
                                && update
                                    .status
                                    .entries
                                    .iter()
                                    .any(|e| e.path == ".watch-ready")
                        },
                    ) {
                        saw_status = true;
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        if !(saw_changed && saw_status) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(
        saw_changed && saw_status,
        "timed out waiting for sentinel readiness (saw_changed={saw_changed}, saw_status={saw_status})"
    );
    wait(&mut visual, "sentinel dirties Sessions dot", &|v| {
        v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some()
    });
    std::fs::remove_file(&sentinel).unwrap();
    wait(
        &mut visual,
        "sentinel removed and main checkout returns clean",
        &|v| v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none(),
    );

    // 2. Clean -> dirty -> clean with a single target write while staying on Sessions.
    std::fs::write(repo.join("lib.rs"), "pub fn dirty() {}\n").unwrap();
    wait(
        &mut visual,
        "Sessions dirty dot appears after single write to lib.rs",
        &|v| v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_some(),
    );

    assert!(Command::new("git")
        .current_dir(&repo)
        .args(["checkout", "--", "lib.rs"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .status()
        .unwrap()
        .success());
    wait(
        &mut visual,
        "Sessions dirty dot clears after cleaning main checkout",
        &|v| v.debug_bounds("PANEL_CHANGES_DIRTY_DOT").is_none(),
    );

    // 3. Switching to Files transfers watch ownership and deactivates DirtyTracker (releasing its
    // watch and FilesHub subscription); switching back to Sessions re-activates it.
    let tracker_active = |visual: &gpui::VisualTestContext| {
        host.read_with(visual, |root, cx| {
            root.mission_workspace
                .read(cx)
                .rail_files
                .dirty_tracker_active(cx)
        })
        .unwrap()
    };
    assert!(tracker_active(&visual));
    let files_btn = visual
        .debug_bounds("PANEL_ACTIVITY Files")
        .expect("Files activity button");
    visual.simulate_click(files_btn.center(), gpui::Modifiers::default());
    wait(
        &mut visual,
        "Files takes over watch and deactivates DirtyTracker",
        &|v| v.debug_bounds("FILES_ROW lib.rs").is_some() && !tracker_active(v),
    );
    let sessions_btn = visual
        .debug_bounds("PANEL_ACTIVITY Sessions")
        .expect("Sessions activity button");
    visual.simulate_click(sessions_btn.center(), gpui::Modifiers::default());
    wait(
        &mut visual,
        "returning to Sessions re-activates DirtyTracker watch",
        &|v| {
            tracker_active(v)
                && watched_roots(v)
                    .iter()
                    .any(|p| runner_core::app_paths::same_checkout_path(p, &canonical))
        },
    );

    // 4. Disabling Changes in settings releases the DirtyTracker watch cleanly.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.changes_view = false;
                true
            },
            false,
            cx,
        );
    });
    wait(
        &mut visual,
        "disabling Changes releases Sessions dirty watch",
        &|v| !tracker_active(v) && watched_roots(v).is_empty(),
    );

    // 5. Re-enabling Changes re-acquires the watch; collapsing the rail releases it.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.changes_view = true;
                true
            },
            false,
            cx,
        );
    });
    wait(&mut visual, "re-enabling Changes re-acquires watch", &|v| {
        tracker_active(v)
            && watched_roots(v)
                .iter()
                .any(|p| runner_core::app_paths::same_checkout_path(p, &canonical))
    });
    host.update(&mut visual, |root, _, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            ws.set_rail_open(false, cx);
            cx.notify();
        });
    })
    .unwrap();
    wait(
        &mut visual,
        "collapsing rail releases Sessions watch",
        &|v| !tracker_active(v) && watched_roots(v).is_empty(),
    );

    // 6. Re-opening rail re-acquires the watch; navigating away from the mission hides workspace
    // and releases the watch.
    host.update(&mut visual, |root, _, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            ws.set_rail_open(true, cx);
            cx.notify();
        });
    })
    .unwrap();
    wait(&mut visual, "re-opening rail re-acquires watch", &|v| {
        tracker_active(v)
            && watched_roots(v)
                .iter()
                .any(|p| runner_core::app_paths::same_checkout_path(p, &canonical))
    });
    host.update(&mut visual, |root, _, cx| {
        root.set_route(crate::AppRoute::RoleDetail("role".into()), cx);
        cx.notify();
    })
    .unwrap();
    wait(
        &mut visual,
        "navigating away from mission releases Sessions watch",
        &|v| !tracker_active(v) && watched_roots(v).is_empty(),
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_rail_info_shows_branch_row_only_for_linked_worktree() {
    use std::process::Command;

    let (temp, mut cx, host, _fake) = suspended_mission_test();
    let repo = temp.path().join("mission-info-repo");
    let wt = repo.join(".worktrees").join("feat-rail");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "core.autocrlf", "false"][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "pub fn m() {}\n").unwrap();
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "init",
        ][..],
        &[
            "worktree",
            "add",
            "-b",
            "feat/rail",
            wt.to_str().unwrap(),
            "main",
        ][..],
    ] {
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    let repo_canon = repo.canonicalize().unwrap();
    let wt_canon = wt.canonicalize().unwrap();

    host.update(&mut cx, |root, window, cx| {
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                    [repo_canon.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();

    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));

    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready(visual) {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            std::thread::yield_now();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        }
    };

    wait(&mut visual, "test-mission loaded", &|v| {
        host.read_with(v, |root, cx| {
            root.mission_workspace
                .read(cx)
                .mission_view()
                .is_some_and(|m| m.id == "test-mission")
        })
        .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.root_focus.focus(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleSessionInfo);
    wait(&mut visual, "main mission checkout resolved", &|v| {
        host.read_with(v, |root, cx| {
            root.app_store
                .read(cx)
                .worktree_checkout_for(repo_canon.to_string_lossy().as_ref(), None)
                .is_some()
        })
        .unwrap()
            && v.debug_bounds("MISSION_META_ID").is_some()
    });
    assert!(visual.debug_bounds("MISSION_META_BRANCH").is_none());

    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.toggle_mission_info_popover(window, cx);
        });
        root.app_store.update(cx, |store, cx| {
            store
                .test_core
                .db
                .get()
                .unwrap()
                .execute(
                    "INSERT INTO missions (id, crew_id, title, status, cwd, files_root, started_at)
                     VALUES ('wt-mission', (SELECT crew_id FROM missions WHERE id = 'test-mission'), 'WT Mission', 'completed', ?1, ?1, '2026-11-17T00:00:00Z')",
                    [wt_canon.to_string_lossy().as_ref()],
                )
                .unwrap();
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        root.open_mission("wt-mission".into(), window, cx);
    })
    .unwrap();
    wait(&mut visual, "wt-mission loaded", &|v| {
        host.read_with(v, |root, cx| {
            root.mission_workspace
                .read(cx)
                .mission_view()
                .is_some_and(|m| m.id == "wt-mission")
        })
        .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.toggle_mission_info_popover(window, cx);
            cx.notify();
        });
    })
    .unwrap();
    wait(&mut visual, "linked worktree mission branch row", &|v| {
        v.debug_bounds("MISSION_META_BRANCH").is_some()
            && v.debug_bounds("INFO_WORKTREE_MARKER Worktree · from main")
                .is_some()
    });

    wait(&mut visual, "mission checkout settled", &|v| {
        host.read_with(v, |root, cx| root.app_store.read(cx).refresh_idle())
            .unwrap()
    });
    host.update(&mut visual, |root, _, cx| {
        root.app_store.update(cx, |store, cx| {
            use runner_core::app_paths::same_checkout_path;
            use runner_core::protocol::worktree::WorktreeCheckout;
            let mut replaced = false;
            for checkout in store.worktree_checkouts.values_mut() {
                if let WorktreeCheckout::Git { top, .. } = checkout
                    && same_checkout_path(top, &wt_canon)
                {
                    *checkout = WorktreeCheckout::Plain { missing: false };
                    replaced = true;
                }
            }
            assert!(replaced, "no cached Git checkout for {wt_canon:?}");
            store.revisions.worktrees += 1;
            cx.notify();
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_META_ID").is_some());
    assert!(visual.debug_bounds("MISSION_META_BRANCH").is_none());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

fn seed_local_mission_drawer_shells(
    host: gpui::WindowHandle<NativeRoot>,
    cx: &mut gpui::TestAppContext,
    core: &runner_daemon::AppCore,
    shells: &[&str],
    open: bool,
) -> String {
    let mut layout = MissionLayout::default();
    for &id in shells {
        layout.drawer.add(id.to_owned());
    }
    layout.drawer.set_open(open);
    let node_id = {
        let conn = core.db.get().unwrap();
        for &id in shells {
            conn.execute(
                "INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
                 VALUES (?1, 'test-shell-role', NULL, NULL, 'running', 'shell', '/bin/sh')",
                [id],
            )
            .unwrap();
        }
        let node =
            runner_daemon::repo::node::ensure_mission_node(&conn, "test-mission", None).unwrap();
        runner_daemon::repo::node::set_layout(&conn, &node.id, &layout.serialize().unwrap())
            .unwrap();
        node.id
    };
    let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
        Arc::new(core.session_events());
    host.update(cx, |root, _, cx| {
        root.app_store.update(cx, |store, store_cx| {
            for &id in shells {
                core.sessions
                    .prepare_unlisted_terminal(id, (80, 24), &core.db, &events)
                    .unwrap();
                store.bridge.attach(id).unwrap();
            }
            store.refresh_sessions(store_cx);
            store.refresh_nodes(store_cx).unwrap();
        });
    })
    .unwrap();
    node_id
}

fn wait_local_mission(
    visual: &mut gpui::VisualTestContext,
    what: &str,
    mut ready: impl FnMut(&mut gpui::VisualTestContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        visual.run_until_parked();
        if ready(visual) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::yield_now();
    }
}

#[test]
fn local_mission_drawer_cmd_w_closes_shells_persists_layout_and_restores_focus() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for on_session_tab in [false, true] {
        let (_temp, mut cx, host, fake) = suspended_mission_test();
        let core = fake.base.0.clone();
        let node_id = seed_local_mission_drawer_shells(
            host,
            &mut cx,
            &core,
            &["drawer-1", "drawer-2", "drawer-3"],
            true,
        );

        host.update(&mut cx, |root, window, cx| {
            root.open_mission("test-mission".into(), window, cx);
        })
        .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(gpui::size(px(1600.), px(900.)));
        visual.update(|window, _| window.activate_window());

        wait_local_mission(&mut visual, "mission and drawer shells loaded", |v| {
            host.read_with(v, |root, cx| {
                let ws = root.mission_workspace.read(cx);
                !ws.loading
                    && ws.layout.drawer.open()
                    && ws.layout.drawer.shells() == ["drawer-1", "drawer-2", "drawer-3"]
                    && ws.attached.contains_key("drawer-1")
                    && ws.attached.contains_key("drawer-2")
                    && ws.attached.contains_key("drawer-3")
                    && ws.attached.contains_key("mission-agent")
            })
            .unwrap()
                && v.debug_bounds("MISSION_TERMINAL_DRAWER").is_some()
        });

        // Focus non-final middle shell drawer-2 so closing it must select predecessor drawer-1.
        let (focus_shell_1, focus_shell_2, focus_shell_3, focus_member, focus_root) = host
            .update(&mut visual, |root, window, cx| {
                root.mission_workspace.update(cx, |ws, cx| {
                    if on_session_tab {
                        ws.select_mission_session("mission-agent", window, cx);
                    } else {
                        ws.select_mission_feed(window, cx);
                    }
                    ws.activate_terminal_drawer_shell("drawer-2", window, cx);
                    (
                        ws.attached["drawer-1"].terminal_focus.clone(),
                        ws.attached["drawer-2"].terminal_focus.clone(),
                        ws.attached["drawer-3"].terminal_focus.clone(),
                        ws.attached["mission-agent"].terminal_focus.clone(),
                        ws.root_focus.clone(),
                    )
                })
            })
            .unwrap();
        wait_local_mission(&mut visual, "drawer-2 focused", |v| {
            host.update(v, |root, window, cx| {
                let ws = root.mission_workspace.read(cx);
                focus_shell_2.is_focused(window)
                    && ws.drawer_focused(window, cx)
                    && ws.drawer_was_focused
            })
            .unwrap()
        });

        // First Cmd+W closes non-final active drawer-2 -> selects predecessor drawer-1.
        host.update(&mut visual, crate::surfaces::windowing::close_tab)
            .unwrap();
        wait_local_mission(
            &mut visual,
            "drawer-2 closed and focus moved to drawer-1",
            |v| {
                let state_ok = host
                    .read_with(v, |root, cx| {
                        let ws = root.mission_workspace.read(cx);
                        ws.layout.drawer.open()
                            && ws.layout.drawer.shells() == ["drawer-1", "drawer-3"]
                            && ws.layout.drawer.active_shell() == Some("drawer-1")
                            && !ws.attached.contains_key("drawer-2")
                            && ws.drawer_was_focused
                    })
                    .unwrap();
                let focus_ok = v.update(|window, _| focus_shell_1.is_focused(window));
                let db_ok = {
                    let conn = core.db.get().unwrap();
                    let row = runner_daemon::repo::node::get(&conn, &node_id)
                        .unwrap()
                        .unwrap();
                    let persisted = MissionLayout::from_node_row(&row).unwrap();
                    let gone = runner_daemon::repo::session::get_row(&conn, "drawer-2")
                        .unwrap()
                        .is_none();
                    gone && persisted.drawer.open()
                        && persisted.drawer.shells() == ["drawer-1", "drawer-3"]
                        && persisted.drawer.active_shell() == Some("drawer-1")
                };
                state_ok && focus_ok && db_ok
            },
        );

        // Second Cmd+W closes index-0 drawer-1 -> moves focus to remaining drawer-3.
        host.update(&mut visual, crate::surfaces::windowing::close_tab)
            .unwrap();
        wait_local_mission(
            &mut visual,
            "drawer-1 closed and focus moved to drawer-3",
            |v| {
                let state_ok = host
                    .read_with(v, |root, cx| {
                        let ws = root.mission_workspace.read(cx);
                        ws.layout.drawer.open()
                            && ws.layout.drawer.shells() == ["drawer-3"]
                            && ws.layout.drawer.active_shell() == Some("drawer-3")
                            && !ws.attached.contains_key("drawer-1")
                            && ws.drawer_was_focused
                    })
                    .unwrap();
                let focus_ok = v.update(|window, _| focus_shell_3.is_focused(window));
                let db_ok = {
                    let conn = core.db.get().unwrap();
                    let row = runner_daemon::repo::node::get(&conn, &node_id)
                        .unwrap()
                        .unwrap();
                    let persisted = MissionLayout::from_node_row(&row).unwrap();
                    let gone = runner_daemon::repo::session::get_row(&conn, "drawer-1")
                        .unwrap()
                        .is_none();
                    gone && persisted.drawer.open()
                        && persisted.drawer.shells() == ["drawer-3"]
                        && persisted.drawer.active_shell() == Some("drawer-3")
                };
                state_ok && focus_ok && db_ok
            },
        );

        // Third Cmd+W closes last drawer-3, hides drawer, clears drawer_was_focused, and
        // returns focus to the active mission surface.
        host.update(&mut visual, crate::surfaces::windowing::close_tab)
            .unwrap();
        wait_local_mission(
            &mut visual,
            "last drawer shell closed, drawer hidden, focus restored to mission",
            |v| {
                let state_ok = host
                    .read_with(v, |root, cx| {
                        let ws = root.mission_workspace.read(cx);
                        !ws.layout.drawer.open()
                            && ws.layout.drawer.shells().is_empty()
                            && !ws.attached.contains_key("drawer-3")
                            && !ws.drawer_was_focused
                    })
                    .unwrap();
                let focus_ok = v.update(|window, _| {
                    if on_session_tab {
                        focus_member.is_focused(window)
                    } else {
                        focus_root.is_focused(window)
                    }
                });
                let db_ok = {
                    let conn = core.db.get().unwrap();
                    let row = runner_daemon::repo::node::get(&conn, &node_id)
                        .unwrap()
                        .unwrap();
                    let persisted = MissionLayout::from_node_row(&row).unwrap();
                    let gone = runner_daemon::repo::session::get_row(&conn, "drawer-3")
                        .unwrap()
                        .is_none();
                    gone && !persisted.drawer.open() && persisted.drawer.shells().is_empty()
                };
                state_ok && focus_ok && db_ok
            },
        );

        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn local_mission_drawer_cmd_w_respects_intervening_focus_change_and_concurrent_layout_edits() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, host, fake) = suspended_mission_test();
    let core = fake.base.0.clone();
    let node_id =
        seed_local_mission_drawer_shells(host, &mut cx, &core, &["drawer-1", "drawer-2"], true);

    host.update(&mut cx, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));
    visual.update(|window, _| window.activate_window());

    wait_local_mission(&mut visual, "mission loaded for gated close test", |v| {
        host.read_with(v, |root, cx| {
            let ws = root.mission_workspace.read(cx);
            !ws.loading
                && ws.layout.drawer.open()
                && ws.layout.drawer.shells() == ["drawer-1", "drawer-2"]
                && ws.attached.contains_key("drawer-1")
                && ws.attached.contains_key("drawer-2")
        })
        .unwrap()
            && v.debug_bounds("MISSION_TERMINAL_DRAWER").is_some()
    });

    let (focus_shell_1, focus_shell_2, focus_composer) = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.select_mission_feed(window, cx);
                ws.activate_terminal_drawer_shell("drawer-2", window, cx);
                (
                    ws.attached["drawer-1"].terminal_focus.clone(),
                    ws.attached["drawer-2"].terminal_focus.clone(),
                    ws.composer_input.read(cx).focus_handle(),
                )
            })
        })
        .unwrap();
    wait_local_mission(&mut visual, "drawer-2 focused before gated close", |v| {
        v.update(|window, _| focus_shell_2.is_focused(window))
    });

    // Gate applying drawer-2's close reply, move focus to Feed composer, and simulate a
    // concurrent shell addition in SQLite before releasing the UI callback.
    let (gate, handle) = crate::test_support::StagedReplyGate::pair();
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace
            .update(cx, |ws, _| ws.drawer_close_gates.push_back(gate));
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_local_mission(&mut visual, "drawer-2 close reply entered gate", |_| {
        handle.is_entered()
    });

    visual.update(|window, cx| focus_composer.focus(window, cx));
    wait_local_mission(&mut visual, "composer focused while close in flight", |v| {
        v.update(|window, _| focus_composer.is_focused(window))
    });

    {
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
             VALUES ('drawer-concurrent', 'test-shell-role', NULL, NULL, 'running', 'shell', '/bin/sh')",
            [],
        )
        .unwrap();
        let row = runner_daemon::repo::node::get(&conn, &node_id)
            .unwrap()
            .unwrap();
        let mut layout = MissionLayout::from_node_row(&row).unwrap();
        layout.drawer.add("drawer-concurrent".into());
        runner_daemon::repo::node::set_layout(&conn, &node_id, &layout.serialize().unwrap())
            .unwrap();
    }

    let applied = handle.release();
    wait_local_mission(
        &mut visual,
        "drawer-2 closed while preserving concurrent shell and composer focus",
        |v| {
            let ui_ok = host
                .read_with(v, |root, cx| {
                    let ws = root.mission_workspace.read(cx);
                    ws.layout.drawer.open()
                        && ws.layout.drawer.shells() == ["drawer-1", "drawer-concurrent"]
                        && !ws.closing_drawer_shells.contains("drawer-2")
                })
                .unwrap();
            let db_ok = {
                let conn = core.db.get().unwrap();
                let row = runner_daemon::repo::node::get(&conn, &node_id)
                    .unwrap()
                    .unwrap();
                let persisted = MissionLayout::from_node_row(&row).unwrap();
                persisted.drawer.shells() == ["drawer-1", "drawer-concurrent"]
            };
            applied.is_applied() && ui_ok && db_ok
        },
    );
    assert!(visual.update(|window, _| focus_composer.is_focused(window)));
    assert!(!visual.update(|window, _| focus_shell_1.is_focused(window)));

    // Clean up drawer-concurrent, then verify last-shell close also preserves intervening
    // composer focus while clearing drawer_was_focused.
    runner_daemon::ops::session::session_close(&core, "drawer-concurrent").unwrap();
    wait_local_mission(&mut visual, "only drawer-1 remains", |v| {
        host.read_with(v, |root, cx| {
            root.mission_workspace.read(cx).layout.drawer.shells() == ["drawer-1"]
        })
        .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            ws.activate_terminal_drawer_shell("drawer-1", window, cx);
        });
    })
    .unwrap();
    wait_local_mission(
        &mut visual,
        "drawer-1 focused before last gated close",
        |v| {
            host.update(v, |root, window, cx| {
                let ws = root.mission_workspace.read(cx);
                focus_shell_1.is_focused(window) && ws.drawer_was_focused
            })
            .unwrap()
        },
    );

    let (gate, handle) = crate::test_support::StagedReplyGate::pair();
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace
            .update(cx, |ws, _| ws.drawer_close_gates.push_back(gate));
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_local_mission(&mut visual, "drawer-1 close reply entered gate", |_| {
        handle.is_entered()
    });
    visual.update(|window, cx| focus_composer.focus(window, cx));
    wait_local_mission(
        &mut visual,
        "composer focused before last close reply",
        |v| v.update(|window, _| focus_composer.is_focused(window)),
    );
    let applied = handle.release();
    wait_local_mission(
        &mut visual,
        "last shell closed keeping composer focus and clearing drawer_was_focused",
        |v| {
            applied.is_applied()
                && host
                    .read_with(v, |root, cx| {
                        let ws = root.mission_workspace.read(cx);
                        !ws.layout.drawer.open()
                            && ws.layout.drawer.shells().is_empty()
                            && !ws.drawer_was_focused
                            && !ws.closing_drawer_shells.contains("drawer-1")
                    })
                    .unwrap()
        },
    );
    assert!(visual.update(|window, _| focus_composer.is_focused(window)));

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_mission_drawer_empty_focused_cmd_w_hides_and_non_drawer_actions_stay_intact() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // 1. Open and focused drawer with active_shell() == None falls back safely to hiding.
    {
        let (_temp, mut cx, host, fake) = suspended_mission_test();
        let core = fake.base.0.clone();
        let node_id = seed_local_mission_drawer_shells(host, &mut cx, &core, &[], true);
        host.update(&mut cx, |root, window, cx| {
            root.open_mission("test-mission".into(), window, cx);
        })
        .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(gpui::size(px(1600.), px(900.)));
        visual.update(|window, _| window.activate_window());

        wait_local_mission(&mut visual, "mission with empty open drawer loaded", |v| {
            host.read_with(v, |root, cx| {
                let ws = root.mission_workspace.read(cx);
                !ws.loading && ws.layout.drawer.open() && ws.layout.drawer.active_shell().is_none()
            })
            .unwrap()
                && v.debug_bounds("MISSION_TERMINAL_DRAWER").is_some()
        });

        let focus_root = host
            .update(&mut visual, |root, window, cx| {
                root.mission_workspace.update(cx, |ws, cx| {
                    ws.select_mission_feed(window, cx);
                    ws.drawer_focus.focus(window, cx);
                    ws.root_focus.clone()
                })
            })
            .unwrap();
        wait_local_mission(&mut visual, "empty drawer focused", |v| {
            host.update(v, |root, window, cx| {
                let ws = root.mission_workspace.read(cx);
                ws.drawer_focused(window, cx) && ws.drawer_was_focused
            })
            .unwrap()
        });

        host.update(&mut visual, crate::surfaces::windowing::close_tab)
            .unwrap();
        wait_local_mission(&mut visual, "empty drawer hidden on Cmd+W", |v| {
            let state_ok = host
                .read_with(v, |root, cx| {
                    let ws = root.mission_workspace.read(cx);
                    !ws.layout.drawer.open() && !ws.drawer_was_focused
                })
                .unwrap();
            let focus_ok = v.update(|window, _| focus_root.is_focused(window));
            let db_ok = {
                let conn = core.db.get().unwrap();
                let row = runner_daemon::repo::node::get(&conn, &node_id)
                    .unwrap()
                    .unwrap();
                !MissionLayout::from_node_row(&row).unwrap().drawer.open()
            };
            state_ok && focus_ok && db_ok
        });

        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }

    // 2. Non-drawer Cmd+W, drawer hide button, and toggle leave shells intact.
    {
        let (_temp, mut cx, host, fake) = suspended_mission_test();
        let core = fake.base.0.clone();
        seed_local_mission_drawer_shells(host, &mut cx, &core, &["drawer-1", "drawer-2"], true);
        host.update(&mut cx, |root, window, cx| {
            root.open_mission("test-mission".into(), window, cx);
        })
        .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(gpui::size(px(1600.), px(900.)));

        wait_local_mission(&mut visual, "mission with two drawer shells loaded", |v| {
            host.read_with(v, |root, cx| {
                let ws = root.mission_workspace.read(cx);
                !ws.loading
                    && ws.layout.drawer.open()
                    && ws.layout.drawer.shells() == ["drawer-1", "drawer-2"]
                    && ws.attached.contains_key("mission-agent")
            })
            .unwrap()
        });

        // Focus outside drawer (Feed and Session tab): Cmd+W leaves drawer open and shells alive.
        for on_session_tab in [false, true] {
            host.update(&mut visual, |root, window, cx| {
                root.mission_workspace.update(cx, |ws, cx| {
                    if on_session_tab {
                        ws.select_mission_session("mission-agent", window, cx);
                    } else {
                        ws.select_mission_feed(window, cx);
                    }
                });
            })
            .unwrap();
            visual.run_until_parked();
            host.update(&mut visual, crate::surfaces::windowing::close_tab)
                .unwrap();
            visual.run_until_parked();
            host.read_with(&visual, |root, cx| {
                let ws = root.mission_workspace.read(cx);
                assert!(ws.layout.drawer.open());
                assert_eq!(ws.layout.drawer.shells(), ["drawer-1", "drawer-2"]);
            })
            .unwrap();
        }

        // Hide button and Opt+F12 toggle hide without closing shells, and reopen with both intact.
        host.update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .update(cx, |ws, cx| ws.hide_terminal_drawer(window, cx));
        })
        .unwrap();
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            let ws = root.mission_workspace.read(cx);
            assert!(!ws.layout.drawer.open());
            assert_eq!(ws.layout.drawer.shells(), ["drawer-1", "drawer-2"]);
            assert!(!ws.drawer_was_focused);
        })
        .unwrap();
        visual.dispatch_action(crate::ToggleTerminalDrawer);
        visual.run_until_parked();
        host.read_with(&visual, |root, cx| {
            let ws = root.mission_workspace.read(cx);
            assert!(ws.layout.drawer.open());
            assert_eq!(ws.layout.drawer.shells(), ["drawer-1", "drawer-2"]);
        })
        .unwrap();
        let conn = core.db.get().unwrap();
        assert!(runner_daemon::repo::session::get_row(&conn, "drawer-1")
            .unwrap()
            .is_some());
        assert!(runner_daemon::repo::session::get_row(&conn, "drawer-2")
            .unwrap()
            .is_some());

        host.update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[test]
fn mission_drawer_strip_tracks_live_shell_titles_and_keeps_manual_renames_pinned() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (_temp, mut cx, host, fake) = suspended_mission_test();
    cx.background_executor.allow_parking();
    let core = fake.base.0.clone();
    seed_local_mission_drawer_shells(host, &mut cx, &core, &["drawer-1", "drawer-2"], true);
    {
        let conn = core.db.get().unwrap();
        runner_daemon::repo::session::set_title(&conn, "drawer-2", Some("Build logs")).unwrap();
    }
    host.update(&mut cx, |root, window, cx| {
        root.refresh_sessions(cx);
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1600.), px(900.)));

    wait_local_mission(&mut visual, "mission drawer shells ready", |v| {
        host.read_with(v, |root, cx| {
            let ws = root.mission_workspace.read(cx);
            !ws.loading
                && ws.layout.drawer.open()
                && ws.layout.drawer.shells() == ["drawer-1", "drawer-2"]
                && root.app_store.read(cx).bridge.session("drawer-1").is_some()
        })
        .unwrap()
    });

    // Attach drawer-2's mirror too and feed initial prompt output so both shells are
    // registered in `AppStore::terminal_labels` before measuring title-only redraw isolation.
    let (mirror1, mirror2) = host
        .read_with(&visual, |root, cx| {
            let bridge = &root.app_store.read(cx).bridge;
            (
                bridge.attach("drawer-1").unwrap(),
                bridge.attach("drawer-2").unwrap(),
            )
        })
        .unwrap();
    let model1 = core.sessions.terminal_model("drawer-1").unwrap();
    let model2 = core.sessions.terminal_model("drawer-2").unwrap();
    model1.feed_output(1, b"ready");
    model1.flush_events();
    model2.feed_output(1, b"ready");
    model2.flush_events();
    mirror1.test_feed(1, b"ready");
    mirror2.test_feed(1, b"ready");
    wait_local_mission(
        &mut visual,
        "drawer shells registered in AppStore terminal_labels",
        |v| {
            v.executor()
                .advance_clock(std::time::Duration::from_millis(20));
            v.run_until_parked();
            host.read_with(v, |root, cx| {
                let store = root.app_store.read(cx);
                store.terminal_title_revisions.contains_key("drawer-1")
                    && store.terminal_title_revisions.contains_key("drawer-2")
            })
            .unwrap()
        },
    );

    // Idle defaults: drawer-1 falls back to shell binary; drawer-2 uses its manual rename.
    host.read_with(&visual, |root, cx| {
        let ws = root.mission_workspace.read(cx);
        assert_eq!(ws.drawer_shell_label("drawer-2", cx), "Build logs");
        assert_ne!(ws.drawer_shell_label("drawer-1", cx), "");
    })
    .unwrap();
    let default_label = host
        .read_with(&visual, |root, cx| {
            root.mission_workspace
                .read(cx)
                .drawer_shell_label("drawer-1", cx)
        })
        .unwrap();

    // Seed RenderCounts and a MissionWorkspace observer so we can prove title-only drawer wakes
    // invalidate only `mission-drawer-strip` without notifying `MissionWorkspace` or `mission-rail`.
    let counts = crate::render_counts::RenderCounts::default();
    visual.update(|_, cx| cx.set_global(counts.clone()));
    let ws_notifies = Arc::new(AtomicUsize::new(0));
    let ws_entity = host
        .read_with(&visual, |root, _| root.mission_workspace.clone())
        .unwrap();
    let _ws_obs = visual.update(|_, cx| {
        let notifies = ws_notifies.clone();
        cx.observe(&ws_entity, move |_, _| {
            notifies.fetch_add(1, Ordering::SeqCst);
        })
    });
    host.update(&mut visual, |root, _, cx| {
        root.mission_workspace.update(cx, |_, cx| cx.notify());
        cx.notify();
    })
    .unwrap();
    for _ in 0..4 {
        visual.run_until_parked();
        visual
            .executor()
            .advance_clock(std::time::Duration::from_millis(40));
        visual.run_until_parked();
    }
    {
        let seeded = counts.0.borrow();
        assert!(
            seeded.get("mission-drawer-strip").copied().unwrap_or(0) > 0,
            "mission-drawer-strip counter must be seeded: {seeded:?}"
        );
        assert!(
            seeded.get("mission-header").copied().unwrap_or(0) > 0,
            "mission-header counter must be seeded: {seeded:?}"
        );
        assert!(
            seeded.get("mission-rail").copied().unwrap_or(0) > 0,
            "mission-rail counter must be seeded: {seeded:?}"
        );
        assert!(
            seeded.get("mission-workspace").copied().unwrap_or(0) > 0,
            "mission-workspace counter must be seeded: {seeded:?}"
        );
    }

    // Live raw OSC 2 updates drawer-1 (keeping spinner glyph verbatim) through the real async
    // `terminal/metadata-changed` -> `TerminalBridge` -> `AppStore` pipeline, redrawing only
    // `mission-drawer-strip` with 0 `MissionWorkspace` notifications and 0 `mission-header`/`mission-rail` renders.
    counts.0.borrow_mut().clear();
    ws_notifies.store(0, Ordering::SeqCst);
    let rev1_before = host
        .read_with(&visual, |root, cx| {
            root.app_store
                .read(cx)
                .terminal_title_revisions
                .get("drawer-1")
                .copied()
                .unwrap_or(0)
        })
        .unwrap();
    model1.feed_output(2, b"\x1b]2;\xe2\xa0\x8b Fix OSC 133 | runner\x1b\\");
    model1.flush_events();
    wait_local_mission(
        &mut visual,
        "drawer-1 async title revision advances and mission-drawer-strip redraws",
        |v| {
            v.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            v.run_until_parked();
            let ready = host
                .read_with(v, |root, cx| {
                    let rev = root
                        .app_store
                        .read(cx)
                        .terminal_title_revisions
                        .get("drawer-1")
                        .copied()
                        .unwrap_or(0);
                    rev > rev1_before
                        && root
                            .mission_workspace
                            .read(cx)
                            .drawer_shell_label("drawer-1", cx)
                            == "⠋ Fix OSC 133 | runner"
                })
                .unwrap();
            ready
                && counts
                    .0
                    .borrow()
                    .get("mission-drawer-strip")
                    .copied()
                    .unwrap_or(0)
                    > 0
        },
    );
    assert_eq!(
        ws_notifies.load(Ordering::SeqCst),
        0,
        "drawer title update must not notify MissionWorkspace"
    );
    {
        let rendered = counts.0.borrow();
        assert_eq!(
            rendered.get("mission-header").copied().unwrap_or(0),
            0,
            "drawer title update must not redraw mission-header: {rendered:?}"
        );
        assert_eq!(
            rendered.get("mission-rail").copied().unwrap_or(0),
            0,
            "drawer title update must not redraw mission-rail: {rendered:?}"
        );
    }

    // Pinned manual rename on drawer-2 stays pinned over live OSC 2 and never notifies workspace.
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(150));
    visual.run_until_parked();
    counts.0.borrow_mut().clear();
    ws_notifies.store(0, Ordering::SeqCst);
    let rev2_before = host
        .read_with(&visual, |root, cx| {
            root.app_store
                .read(cx)
                .terminal_title_revisions
                .get("drawer-2")
                .copied()
                .unwrap_or(0)
        })
        .unwrap();
    model2.feed_output(2, b"\x1b]2;newsboat\x1b\\");
    model2.flush_events();
    wait_local_mission(
        &mut visual,
        "pinned drawer-2 async title revision advances",
        |v| {
            v.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            v.run_until_parked();
            let ready = host
                .read_with(v, |root, cx| {
                    let rev = root
                        .app_store
                        .read(cx)
                        .terminal_title_revisions
                        .get("drawer-2")
                        .copied()
                        .unwrap_or(0);
                    rev > rev2_before
                        && mirror2.title() == "newsboat"
                        && root
                            .mission_workspace
                            .read(cx)
                            .drawer_shell_label("drawer-2", cx)
                            == "Build logs"
                })
                .unwrap();
            ready
                && counts
                    .0
                    .borrow()
                    .get("mission-drawer-strip")
                    .copied()
                    .unwrap_or(0)
                    > 0
        },
    );
    assert_eq!(
        ws_notifies.load(Ordering::SeqCst),
        0,
        "drawer-2 title update must not notify MissionWorkspace"
    );
    assert_eq!(
        counts
            .0
            .borrow()
            .get("mission-header")
            .copied()
            .unwrap_or(0),
        0,
        "drawer-2 title update must not redraw mission-header"
    );
    assert_eq!(
        counts.0.borrow().get("mission-rail").copied().unwrap_or(0),
        0,
        "drawer-2 title update must not redraw mission-rail"
    );

    host.read_with(&visual, |root, cx| {
        let ws = root.mission_workspace.read(cx);
        assert_eq!(
            ws.drawer_shell_label("drawer-1", cx),
            "⠋ Fix OSC 133 | runner"
        );
        assert_eq!(ws.drawer_shell_label("drawer-2", cx), "Build logs");
    })
    .unwrap();

    // Empty OSC 2 clears drawer-1 back to its shell default without notifying the workspace.
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(150));
    visual.run_until_parked();
    counts.0.borrow_mut().clear();
    ws_notifies.store(0, Ordering::SeqCst);
    let rev1_before_clear = host
        .read_with(&visual, |root, cx| {
            root.app_store
                .read(cx)
                .terminal_title_revisions
                .get("drawer-1")
                .copied()
                .unwrap_or(0)
        })
        .unwrap();
    model1.feed_output(3, b"\x1b]2;\x1b\\");
    model1.flush_events();
    wait_local_mission(
        &mut visual,
        "mission-drawer-strip redraws on empty OSC 2 clear",
        |v| {
            v.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            v.run_until_parked();
            let ready = host
                .read_with(v, |root, cx| {
                    let rev = root
                        .app_store
                        .read(cx)
                        .terminal_title_revisions
                        .get("drawer-1")
                        .copied()
                        .unwrap_or(0);
                    rev > rev1_before_clear
                        && root
                            .mission_workspace
                            .read(cx)
                            .drawer_shell_label("drawer-1", cx)
                            == default_label
                })
                .unwrap();
            ready
                && counts
                    .0
                    .borrow()
                    .get("mission-drawer-strip")
                    .copied()
                    .unwrap_or(0)
                    > 0
        },
    );
    assert_eq!(ws_notifies.load(Ordering::SeqCst), 0);
    assert_eq!(
        counts
            .0
            .borrow()
            .get("mission-header")
            .copied()
            .unwrap_or(0),
        0,
        "drawer clear must not redraw mission-header"
    );
    assert_eq!(
        counts.0.borrow().get("mission-rail").copied().unwrap_or(0),
        0,
        "drawer clear must not redraw mission-rail"
    );
    host.read_with(&visual, |root, cx| {
        let ws = root.mission_workspace.read(cx);
        assert_eq!(ws.drawer_shell_label("drawer-1", cx), default_label);
    })
    .unwrap();

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_card_runtime_line_formats_values_and_omits_unknown_and_shell() {
    let member = |runtime: &str, model: Option<&str>, effort: Option<&str>| {
        crate::surfaces::front_page::model::MissionMemberDisplay {
            session: crate::surfaces::front_page::model::MissionMemberSession {
                id: "s".into(),
                status: SessionStatus::Running,
                cwd: None,
                execution_target: Default::default(),
            },
            handle: "coder".into(),
            runtime: runtime.into(),
            agent_model: model.map(str::to_owned),
            agent_effort: effort.map(str::to_owned),
            live_title: None,
            agent_session_key: None,
            resumability: crate::surfaces::front_page::model::SlotResumability::Unknown,
            unsupported_launch_definition_version: None,
        }
    };
    assert_eq!(
        rail::session_runtime_line(&member("codex", Some("gpt-6-astra"), Some("xhigh"))).as_deref(),
        Some("Codex · gpt-6-astra · Extra high")
    );
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        assert_eq!(
            rail::session_runtime_line(&member("codex", Some("gpt-6-astra"), Some("xhigh")))
                .as_deref(),
            Some("Codex · gpt-6-astra · 极高")
        );
    });
    assert_eq!(
        rail::session_runtime_line(&member("claude-code", Some("opus"), Some("high"))).as_deref(),
        Some("Claude Code · opus · High")
    );
    assert_eq!(
        rail::session_runtime_line(&member("pi", Some("deepseek-chat"), None)).as_deref(),
        Some("pi · deepseek-chat")
    );
    assert_eq!(
        rail::session_runtime_line(&member("codex", None, None)).as_deref(),
        Some("Codex")
    );
    assert_eq!(
        rail::session_runtime_line(&member("codex", None, Some("high"))).as_deref(),
        Some("Codex · High")
    );
    assert_eq!(
        rail::session_runtime_line(&member("codex", Some("  "), Some("default"))).as_deref(),
        Some("Codex")
    );
    assert_eq!(
        rail::session_runtime_line(&member("claude-code", Some("default"), Some("high")))
            .as_deref(),
        Some("Claude Code · High")
    );
    assert_eq!(
        rail::session_runtime_line(&member("codex", Some("gpt-6-astra"), Some("DEFAULT")))
            .as_deref(),
        Some("Codex · gpt-6-astra")
    );
    assert_eq!(
        rail::session_runtime_line(&member("codex", Some("gpt-6-astra"), Some(""))).as_deref(),
        Some("Codex · gpt-6-astra")
    );
    assert_eq!(
        rail::session_runtime_line(&member("future-agent", Some("v1"), Some("high"))).as_deref(),
        Some("future-agent · v1 · High")
    );
    assert_eq!(
        rail::session_runtime_line(&member("shell", Some("ignored"), Some("high"))),
        None
    );
    assert_eq!(rail::session_runtime_line(&member("", None, None)), None);
}

#[cfg(unix)]
#[test]
fn mission_rail_cards_show_runtime_line_omit_shell_and_fit_two_up() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{TestAppContext, VisualTestContext};
    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let mission = store.read_with(&cx, |store, _| {
        runner_daemon::ops::mission::mission_get(&store.test_core, "test-mission").unwrap()
    });
    let host = cx.add_window(|window, cx| {
        window.set_rem_size(px(16.));
        let workspace = cx.new(|cx| {
            let mut workspace = MissionWorkspace::new(
                "rail-runtime".into(),
                WeakEntity::new_invalid(),
                store,
                window,
                cx,
            );
            workspace.mission = Some(mission);
            let wrapped_key = "01a119c9-4714-7091-8b75-81cec4ff360c";
            workspace.sessions = [
                (
                    "coder",
                    "claude-code",
                    Some("opus"),
                    Some("high"),
                    Some("01kzmr6z"),
                ),
                ("qa", "pi", Some("deepseek-chat"), None, None),
                ("bare", "codex", None, None, None),
                ("shell", "shell", None, None, None),
                (
                    "reviewer",
                    "codex",
                    Some("a-very-long-model-name-that-must-truncate"),
                    Some("xhigh"),
                    Some(wrapped_key),
                ),
            ]
            .into_iter()
            .map(|(id, runtime, model, effort, key)| SessionRow {
                session: runner_core::protocol::model::Session {
                    id: id.into(),
                    mission_id: Some("test-mission".into()),
                    role_id: "test-shell-role".into(),
                    slot_id: None,
                    cwd: None,
                    status: SessionStatus::Running,
                    pid: None,
                    started_at: None,
                    stopped_at: None,
                },
                handle: id.into(),
                role_handle: id.into(),
                lead: false,
                runtime: runtime.into(),
                agent_model: model.map(str::to_owned),
                agent_effort: effort.map(str::to_owned),
                live_title: None,
                agent_session_key: key.map(str::to_owned),
                execution_target: Default::default(),
                unsupported_launch_definition_version: None,
            })
            .collect();
            workspace.sync_mission_copy_entities(cx);
            workspace
        });
        MissionRailLayoutTest {
            workspace,
            width: None,
        }
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(2400.), px(900.)));
    for width in [app_settings::MISSION_RAIL_DEFAULT, 560., 680.] {
        host.update(&mut visual, |host, _, cx| {
            host.width = Some(width);
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        let full_runtime = visual.debug_bounds("RAIL_FULL_RUNTIME").unwrap();
        for id in ["coder", "qa", "bare", "reviewer"] {
            let card = visual
                .debug_bounds(format!("MISSION_CARD {id}").leak())
                .unwrap();
            let avatar = visual
                .debug_bounds(format!("MISSION_CARD_AVATAR {id}").leak())
                .unwrap();
            let handle = visual
                .debug_bounds(format!("MISSION_CARD_HANDLE {id}").leak())
                .unwrap();
            let status = visual
                .debug_bounds(format!("MISSION_CARD_STATUS {id}").leak())
                .unwrap();
            let runtime = visual
                .debug_bounds(format!("MISSION_CARD_RUNTIME {id}").leak())
                .unwrap();
            let mark = visual
                .debug_bounds(format!("MISSION_CARD_RUNTIME_MARK {id}").leak())
                .unwrap();
            let text = visual
                .debug_bounds(format!("MISSION_CARD_RUNTIME_TEXT {id}").leak())
                .unwrap();
            let key = visual
                .debug_bounds(format!("MISSION_CARD_KEY {id}").leak())
                .unwrap();
            assert!(status.left() >= avatar.right(), "{id} at {width}");
            assert!(status.top() >= handle.bottom(), "{id} at {width}");
            assert!(runtime.top() >= status.bottom(), "{id} at {width}");
            assert!(runtime.bottom() <= key.top(), "{id} at {width}");
            assert!(runtime.right() <= card.right(), "{id} at {width}");
            assert_eq!(mark.size, size(px(12.), px(12.)), "{id} at {width}");
            assert_eq!(
                text.size.height, full_runtime.size.height,
                "{id} at {width}"
            );
            assert!(text.right() <= card.right(), "{id} at {width}");
            if id == "reviewer" {
                assert!(
                    card.size.height > px(108.),
                    "wrapped session_key card should grow beyond 108 px: {id} at {width}: {card:?}"
                );
            } else {
                assert_eq!(
                    card.size.height,
                    px(108.),
                    "single-line key card (populated or NULL) should match the spec's 108 px height: {id} at {width}: {card:?}"
                );
            }
        }
        for (id, expected_key) in [
            ("coder", "01kzmr6z"),
            ("reviewer", "01a119c9-4714-7091-8b75-81cec4ff360c"),
        ] {
            let card = visual
                .debug_bounds(format!("MISSION_CARD {id}").leak())
                .unwrap();
            let key = visual
                .debug_bounds(format!("MISSION_CARD_KEY {id}").leak())
                .unwrap();
            let copy = visual
                .debug_bounds(format!("MISSION_CARD_KEY_COPY {id}").leak())
                .unwrap();
            assert_eq!(copy.size, size(px(20.), px(20.)), "{id} at {width}");
            assert!(key.right() <= copy.left(), "{id} at {width}");
            assert!(copy.right() <= card.right(), "{id} at {width}");
            visual.simulate_click(copy.center(), gpui::Modifiers::default());
            visual.run_until_parked();
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(expected_key.into()),
                "copy hit target failed for {id} at {width}"
            );
        }
        let reviewer_text = visual
            .debug_bounds("MISSION_CARD_RUNTIME_TEXT reviewer")
            .unwrap();
        assert!(
            reviewer_text.size.width < full_runtime.size.width,
            "reviewer long runtime line should truncate at {width}: {reviewer_text:?}"
        );
        assert!(visual.debug_bounds("MISSION_CARD shell").is_some());
        assert!(visual.debug_bounds("MISSION_CARD_STATUS shell").is_none());
        assert!(visual.debug_bounds("MISSION_CARD_RUNTIME shell").is_none());
        assert!(visual
            .debug_bounds("MISSION_CARD_RUNTIME_MARK shell")
            .is_none());
    }
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_right_sidebar_shortcuts_toggle_focus_return_and_pin() {
    use crate::surfaces::side_panel::PanelViewId;
    use gpui::{TestAppContext, VisualTestContext};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store);
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE missions SET cwd = ?1, files_root = ?1 WHERE id = 'test-mission'",
                [repo.to_string_lossy().as_ref()],
            )
            .unwrap();
    });
    let mission = store.read_with(&cx, |store, _| {
        runner_daemon::ops::mission::mission_get(&store.test_core, "test-mission").unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let mut workspace = MissionWorkspace::new(
            "rail-shortcuts".into(),
            WeakEntity::new_invalid(),
            store.clone(),
            window,
            cx,
        );
        workspace.active = true;
        workspace.loading = false;
        workspace.mission_id = Some("test-mission".into());
        workspace.mission = Some(mission);
        workspace
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(720.)));
    visual.run_until_parked();
    wait(&mut visual, "mission rail git root resolves", &|v| {
        v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
            && v.debug_bounds("PANEL_ACTIVITY Changes pending").is_none()
            && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_none()
    });

    // Focus the mission composer on Feed, then collapse/reopen with toggle_right_sidebar.
    host.update(&mut visual, |workspace, window, cx| {
        let composer = workspace.composer_input.read(cx).focus_handle();
        composer.focus(window, cx);
        assert!(workspace.rail_is_open(cx));
        workspace.toggle_right_sidebar(RemoteMissionFocusHandles::default(), window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |workspace, window, cx| {
        assert!(!workspace.rail_is_open(cx));
        assert!(workspace
            .composer_input
            .read(cx)
            .focus_handle()
            .is_focused(window));
    })
    .unwrap();

    // ShowSessions opens the collapsed rail on Sessions with focus; pressing again returns focus to composer keeping rail open.
    host.update(&mut visual, |workspace, window, cx| {
        workspace.show_right_sidebar_view(
            PanelViewId::Sessions,
            RemoteMissionFocusHandles::default(),
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |workspace, window, cx| {
        assert!(workspace.rail_is_open(cx));
        assert!(workspace.rail_contains_focus(window, cx));
        assert_eq!(
            workspace.rail_surfaces.selection.selected(),
            Some(PanelViewId::Sessions)
        );
    })
    .unwrap();
    host.update(&mut visual, |workspace, window, cx| {
        workspace.show_right_sidebar_view(
            PanelViewId::Sessions,
            RemoteMissionFocusHandles::default(),
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |workspace, window, cx| {
        assert!(workspace.rail_is_open(cx));
        assert!(workspace
            .composer_input
            .read(cx)
            .focus_handle()
            .is_focused(window));
    })
    .unwrap();

    // Switching Files -> Changes -> second press returns focus to composer.
    host.update(&mut visual, |workspace, window, cx| {
        workspace.show_right_sidebar_view(
            PanelViewId::Files,
            RemoteMissionFocusHandles::default(),
            window,
            cx,
        );
        workspace.show_right_sidebar_view(
            PanelViewId::Changes,
            RemoteMissionFocusHandles::default(),
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |workspace, window, cx| {
        assert!(workspace.rail_contains_focus(window, cx));
        assert_eq!(
            workspace.rail_surfaces.selection.selected(),
            Some(PanelViewId::Changes)
        );
    })
    .unwrap();
    host.update(&mut visual, |workspace, window, cx| {
        workspace.show_right_sidebar_view(
            PanelViewId::Changes,
            RemoteMissionFocusHandles::default(),
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |workspace, window, cx| {
        assert!(workspace.rail_is_open(cx));
        assert!(workspace
            .composer_input
            .read(cx)
            .focus_handle()
            .is_focused(window));
    })
    .unwrap();

    // All four (files_view, changes_view) combinations keep Mission Sessions and
    // per-tab rail controls accessible, including when both Files and Changes are off.
    for (files_view, changes_view) in [(true, true), (true, false), (false, true), (false, false)] {
        store.update(&mut visual, |store, cx| {
            store.update_settings(
                |settings| {
                    settings.files_view = files_view;
                    settings.changes_view = changes_view;
                    true
                },
                false,
                cx,
            );
        });
        visual.run_until_parked();
        host.update(&mut visual, |workspace, window, cx| {
            let avail = workspace.rail_availability(cx);
            assert!(
                avail.toggle && avail.show_sessions,
                "Mission rail toggle and Sessions stay accessible for ({files_view}, {changes_view})"
            );
            assert_eq!(avail.show_files, files_view);
            assert_eq!(avail.search_files, files_view);
            if !changes_view {
                assert!(!avail.show_changes);
            }
            workspace.set_rail_open(false, cx);
            workspace.show_right_sidebar_view(
                PanelViewId::Sessions,
                RemoteMissionFocusHandles::default(),
                window,
                cx,
            );
            assert!(
                workspace.rail_is_open(cx),
                "Show Sessions opens rail even for ({files_view}, {changes_view})"
            );
        })
        .unwrap();
    }

    // Pin toggle pins and unpins the mission.
    assert_eq!(
        host.read_with(&visual, |workspace, cx| workspace.pin_state(cx))
            .unwrap(),
        Some(false)
    );
    host.update(&mut visual, |workspace, window, cx| {
        workspace.toggle_mission_pin_action(window, cx);
    })
    .unwrap();
    wait(&mut visual, "mission becomes pinned", &|v| {
        host.read_with(v, |workspace, cx| workspace.pin_state(cx))
            .unwrap()
            == Some(true)
    });
    host.update(&mut visual, |workspace, window, cx| {
        workspace.toggle_mission_pin_action(window, cx);
    })
    .unwrap();
    wait(&mut visual, "mission becomes unpinned", &|v| {
        host.read_with(v, |workspace, cx| workspace.pin_state(cx))
            .unwrap()
            == Some(false)
    });

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_mission_cold_show_changes_updates_open_palette_without_reborrow_and_respects_cancellation()
{
    use crate::surfaces::side_panel::{PanelSubject, PanelViewId};
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("mission-repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }

    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let client = store.read_with(&cx, |store, _| store.client.clone());
    client
        .files_set_root(&FilesSubject::Mission("test-mission".into()), Some(&repo))
        .unwrap();
    cx.run_until_parked();

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "mission-cold-palette".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.rail_open = Some(false);
            let composer = workspace.composer_input.read(cx).focus_handle();
            composer.focus(window, cx);
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));

    // 1. Cold ShowChanges in local mission -> open Command Palette before response returns ->
    //    releasing response updates the open palette without re-borrowing MissionWorkspace.
    let gate_handle = window
        .update(&mut visual, |root, _, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.rail_files.release(cx);
                ws.rail_files.stage_changes_probe_gate()
            })
        })
        .unwrap();

    visual.dispatch_action(crate::ShowChanges);
    wait(&mut visual, "cold mission ShowChanges enters gate", &|_| {
        gate_handle.is_entered()
    });

    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_root(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let palette = root.command_palette.read(cx);
            palette.is_open()
                && palette.input_focused_for_test(window, cx)
                && !palette.contains_item("show-changes")
        })
        .unwrap());

    let applied = gate_handle.release();
    wait(
        &mut visual,
        "delayed mission probe updates open palette cleanly",
        &|v| {
            applied.is_applied()
                && window
                    .read_with(v, |root, cx| {
                        root.command_palette.read(cx).contains_item("show-changes")
                    })
                    .unwrap()
        },
    );
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let palette = root.command_palette.read(cx);
            palette.is_open()
                && palette.input_focused_for_test(window, cx)
                && !root.mission_workspace.read(cx).rail_is_open(cx)
        })
        .unwrap());

    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // 2. Pending cold ShowChanges in a mission is superseded by a later ShowSessions.
    let gate_handle2 = window
        .update(&mut visual, |root, _, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                ws.rail_files.release(cx);
                ws.rail_files.stage_changes_probe_gate()
            })
        })
        .unwrap();

    visual.dispatch_action(crate::ShowChanges);
    wait(
        &mut visual,
        "second cold mission ShowChanges enters gate",
        &|_| gate_handle2.is_entered(),
    );

    visual.dispatch_action(crate::ShowSessions);
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            ws.rail_is_open(cx)
                && ws.rail_contains_focus(window, cx)
                && ws.rail_surfaces.selection.selected() == Some(PanelViewId::Sessions)
        })
        .unwrap());

    let applied2 = gate_handle2.release();
    wait(
        &mut visual,
        "superseded ShowChanges response finishes",
        &|_| applied2.is_applied(),
    );
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            ws.rail_is_open(cx)
                && ws.rail_contains_focus(window, cx)
                && ws.rail_surfaces.selection.selected() == Some(PanelViewId::Sessions)
        })
        .unwrap());

    let _ = PanelSubject::Mission("test-mission".into());
    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn warm_sessions_rail_collapsed_tracks_root_changes_between_git_and_non_git() {
    use crate::surfaces::files::{self, FilesEvent};
    use crate::surfaces::side_panel::{PanelSubject, PanelViewId};
    use runner_core::protocol::files::FilesSubject;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let wait = |visual: &mut gpui::VisualTestContext,
                what: &str,
                pred: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pred(visual) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            visual.run_until_parked();
        }
    };

    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("mission-git");
    let non_git = temp.path().join("mission-plain");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&non_git).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "Test"],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo.join("lib.rs"), "fn main() {}\n").unwrap();
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"]] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }

    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let client = store.read_with(&cx, |store, _| store.client.clone());
    let subject = PanelSubject::Mission("test-mission".into());
    client
        .files_set_root(&FilesSubject::Mission("test-mission".into()), Some(&repo))
        .unwrap();
    cx.run_until_parked();

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "mission-warm-collapse-root-change".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.rail_open = Some(true);
            let composer = workspace.composer_input.read(cx).focus_handle();
            composer.focus(window, cx);
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();

    // 1. Wide mission starts on Sessions without a Files bundle and learns is_git=true via DirtyTracker.
    wait(
        &mut visual,
        "warm Sessions rail learns git root via DirtyTracker",
        &|v| {
            v.debug_bounds("PANEL_ACTIVITY Sessions active").is_some()
                && v.debug_bounds("PANEL_ACTIVITY Changes pending").is_none()
                && v.debug_bounds("PANEL_ACTIVITY Changes disabled").is_none()
                && window
                    .read_with(v, |root, cx| {
                        let ws = root.mission_workspace.read(cx);
                        let context = ws.rail_context(ws.mission_view().unwrap());
                        ws.rail_files.view(&subject).is_none()
                            && ws.rail_files.changes_git_for(&context, cx) == Some(true)
                    })
                    .unwrap()
        },
    );

    // 2. Collapse the rail: drive headless animation frames until the collapse transition finishes
    //    so active watch/status sub is dropped (`!dirty_tracker_active`), still with no Files bundle.
    visual.dispatch_action(crate::ToggleRightSidebar);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        window
            .update(&mut visual, |root, _, cx| {
                root.mission_workspace.update(cx, |_, cx| cx.notify());
            })
            .unwrap();
        visual.run_until_parked();
        let state = window
            .read_with(&visual, |root, cx| {
                let ws = root.mission_workspace.read(cx);
                (
                    ws.rail_is_open(cx),
                    ws.rail_files.dirty_tracker_active(cx),
                    ws.rail_files.view(&subject).is_none(),
                )
            })
            .unwrap();
        if !state.0 && !state.1 && state.2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for mission rail collapse: state={state:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // 3. Another window changes the mission's Files folder from git -> non-git while collapsed.
    client
        .files_set_root(
            &FilesSubject::Mission("test-mission".into()),
            Some(&non_git),
        )
        .unwrap();
    visual.update(|_, cx| {
        let origin = store.entity_id();
        files::hub(&client, cx).update(cx, |_, cx| {
            cx.emit(FilesEvent::RootChanged {
                target: files::FilesTarget::Local,
                subject: subject.clone(),
                origin,
            });
        });
    });
    wait(
        &mut visual,
        "collapsed mission invalidates old is_git and learns non-git",
        &|v| {
            window
                .read_with(v, |root, cx| {
                    let ws = root.mission_workspace.read(cx);
                    let context = ws.rail_context(ws.mission_view().unwrap());
                    ws.rail_files.changes_git_for(&context, cx) == Some(false)
                })
                .unwrap()
        },
    );
    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(window
        .read_with(&visual, |root, cx| {
            !root.mission_workspace.read(cx).rail_is_open(cx)
        })
        .unwrap());
    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_root(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(window
        .read_with(&visual, |root, cx| {
            !root.command_palette.read(cx).contains_item("show-changes")
        })
        .unwrap());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // 4. Another window changes the mission's Files folder back from non-git -> git while collapsed.
    client
        .files_set_root(&FilesSubject::Mission("test-mission".into()), Some(&repo))
        .unwrap();
    visual.update(|_, cx| {
        let origin = store.entity_id();
        files::hub(&client, cx).update(cx, |_, cx| {
            cx.emit(FilesEvent::RootChanged {
                target: files::FilesTarget::Local,
                subject: subject.clone(),
                origin,
            });
        });
    });
    wait(
        &mut visual,
        "collapsed mission learns git root again",
        &|v| {
            window
                .read_with(v, |root, cx| {
                    let ws = root.mission_workspace.read(cx);
                    let context = ws.rail_context(ws.mission_view().unwrap());
                    ws.rail_files.changes_git_for(&context, cx) == Some(true)
                })
                .unwrap()
        },
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_root(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert!(window
        .read_with(&visual, |root, cx| {
            root.command_palette.read(cx).contains_item("show-changes")
        })
        .unwrap());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            ws.rail_is_open(cx)
                && ws.rail_surfaces.selection.selected() == Some(PanelViewId::Changes)
                && ws
                    .rail_files
                    .view_contains_focus(&subject, PanelViewId::Changes, window, cx)
        })
        .unwrap());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn async_bridge_attach_transitions_chat_and_mission_panes_from_attaching_1626() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use runner_core::protocol::terminal::{TerminalAttachment, TerminalLifecycle};
    use runner_core::protocol::{
        ClientError, ClientEvent, DaemonClient, EventSubscription, Request, Response, Transport,
    };
    use runner_daemon::{db, session, shell_path};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Mutex, RwLock};
    use std::time::{Duration, Instant};

    type AttachGate = (Sender<()>, Receiver<()>);
    struct GatedAttachInProcess {
        inner: runner_daemon::daemon::InProcessTransport,
        gates: Mutex<HashMap<String, AttachGate>>,
        resume_on_launch_calls: AtomicUsize,
    }
    impl GatedAttachInProcess {
        fn arm_gate(&self, id: &str) -> (Receiver<()>, Sender<()>) {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            self.gates
                .lock()
                .unwrap()
                .insert(id.to_owned(), (entered_tx, release_rx));
            (entered_rx, release_tx)
        }
    }
    impl Transport for GatedAttachInProcess {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            if matches!(request, Request::session_take_resume_on_launch { .. }) {
                self.resume_on_launch_calls.fetch_add(1, Ordering::SeqCst);
            }
            self.inner.call(request)
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            self.inner.subscribe()
        }
        fn attach(&self, id: &str) -> Result<TerminalAttachment, ClientError> {
            let gate = self.gates.lock().unwrap().remove(id);
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv();
            }
            self.inner.attach(id)
        }
        fn attach_with_graphics(
            &self,
            id: &str,
            claim: bool,
            replaces: u64,
        ) -> Result<TerminalAttachment, ClientError> {
            let gate = self.gates.lock().unwrap().remove(id);
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv();
            }
            self.inner.attach_with_graphics(id, claim, replaces)
        }
        fn input(&self, id: &str, bytes: &[u8]) -> Result<(), ClientError> {
            self.inner.input(id, bytes)
        }
        fn resize(
            &self,
            id: &str,
            origin: u64,
            cols: u16,
            rows: u16,
            cell_width: u16,
            cell_height: u16,
        ) {
            self.inner
                .resize(id, origin, cols, rows, cell_width, cell_height);
        }
        fn graphics_ack(&self, id: &str, ack: runner_core::protocol::terminal::GraphicsAck) {
            self.inner.graphics_ack(id, ack);
        }
        fn observe_terminals(&self, observer: std::sync::Weak<dyn TerminalLifecycle>) {
            self.inner.observe_terminals(observer);
        }
    }

    let _theme = ThemeGuard::new();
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
    let transport = Arc::new(GatedAttachInProcess {
        inner: runner_daemon::daemon::InProcessTransport(core.clone()),
        gates: Mutex::default(),
        resume_on_launch_calls: AtomicUsize::new(0),
    });
    let client = DaemonClient::new(transport.clone());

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
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, role_id, mission_id, slot_id, status, agent_runtime, agent_command)
             VALUES ('ended-chat-drawer', 'test-shell-role', NULL, NULL, 'stopped', 'shell', 'shell'),
                    ('ended-mission-drawer', 'test-shell-role', NULL, NULL, 'stopped', 'shell', 'shell');",
        )
        .unwrap();
        store.refresh_sessions(cx);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "",
            0,
            &runner_app::pane_layout::PaneLayout::single(
                Some("direct-agent"),
                &["direct-agent".into()],
            )
            .serialize()
            .unwrap(),
        )
        .unwrap();
        let nodes = runner_daemon::repo::node::list(&conn).unwrap();
        store.replace_nodes(nodes, cx);
    });
    let session_events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
        Arc::new(core.session_events());
    for id in ["direct-agent", "mission-agent"] {
        core.sessions
            .prepare_unlisted_terminal(id, (80, 24), &core.db, &session_events)
            .unwrap();
    }
    cx.update(|cx| {
        cx.set_global(crate::app_store::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        cx.set_global(runner_app::lifecycle::QuitState::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
        cx.set_global(GlobalNativePaths(NativePaths::new(
            temp.path().into(),
            temp.path().join("logs"),
        )));
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "async-attach-1626".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1440.), px(900.)));
    visual.run_until_parked();

    // Part A: Direct chat pane in NativeRoot starts unattached while `TerminalBridge`'s
    // background `session/spawned` attach is gated, then attaches automatically once released.
    let (chat_entered, chat_release) = transport.arm_gate("direct-agent");
    store.read_with(&visual, |store, _| {
        store.bridge.handle_event(&ClientEvent {
            name: "session/spawned".into(),
            payload: serde_json::json!({"session_id": "direct-agent"}),
        });
    });
    chat_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("direct-agent background attach must enter gate");

    host.update(&mut visual, |root, window, cx| {
        if let Some(layout) = root.tabs.active_mut() {
            layout.add_drawer_shell("ended-chat-drawer".into());
            layout.set_drawer_open(true);
        }
        assert!(root.open_chat_session("direct-agent", window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    assert!(
        host.read_with(&visual, |root, _| !root
            .attached
            .contains_key("direct-agent"))
            .unwrap(),
        "direct chat pane must remain in attaching state while bridge attach is gated"
    );

    assert!(
        transport.resume_on_launch_calls.swap(0, Ordering::SeqCst) > 0,
        "initial open_chat_session with open ended drawer must preserve drawer launch claim"
    );

    chat_release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while host
        .read_with(&visual, |root, _| {
            !root.attached.contains_key("direct-agent")
        })
        .unwrap()
    {
        assert!(
            Instant::now() < deadline,
            "NativeRoot pane failed to transition out of attaching once bridge finished"
        );
        visual
            .background_executor
            .advance_clock(Duration::from_millis(10));
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(
        transport.resume_on_launch_calls.load(Ordering::SeqCst),
        0,
        "background-ready pane wake in NativeRoot must not issue session_take_resume_on_launch RPCs"
    );

    // Part B: Mission workspace slot starts unattached while `TerminalBridge`'s background
    // `session/spawned` attach is gated, then attaches automatically once released.
    let (slot_entered, slot_release) = transport.arm_gate("mission-agent");
    store.read_with(&visual, |store, _| {
        store.bridge.handle_event(&ClientEvent {
            name: "session/spawned".into(),
            payload: serde_json::json!({"session_id": "mission-agent"}),
        });
    });
    slot_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("mission-agent background attach must enter gate");

    host.update(&mut visual, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while host
        .read_with(&visual, |root, cx| {
            root.mission_workspace.read(cx).mission.is_none()
        })
        .unwrap()
    {
        assert!(
            Instant::now() < deadline,
            "mission workspace failed to load"
        );
        visual.run_until_parked();
        std::thread::yield_now();
    }
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            if !ws.open_tabs.iter().any(|id| id == "mission-agent") {
                ws.open_tabs.push("mission-agent".into());
            }
            ws.layout.drawer.add("ended-mission-drawer".into());
            ws.layout.drawer.set_open(true);
            let _ = ws.ensure_mission_terminals_attached(window, cx);
            cx.notify();
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert!(
        transport.resume_on_launch_calls.swap(0, Ordering::SeqCst) > 0,
        "explicit ensure_mission_terminals_attached with open ended drawer must preserve drawer launch claim"
    );
    assert!(
        host.read_with(&visual, |root, cx| {
            !root
                .mission_workspace
                .read(cx)
                .attached
                .contains_key("mission-agent")
        })
        .unwrap(),
        "mission slot pane must remain unattached while bridge attach is gated"
    );

    let counts = crate::render_counts::RenderCounts::default();
    cx.update(|cx| cx.set_global(counts.clone()));
    let start = Instant::now();
    store.update(&mut cx, |store, cx| {
        store.set_test_session_status("unrelated", Default::default(), cx);
    });
    counts.report("gated_mission_status", start);
    counts.assert_budget("gated_mission_status", "wake:mission-store", 1, 1);
    counts.assert_zero("gated_mission_status", "scan:mission");
    counts.assert_zero("gated_mission_status", "visit:mission");
    counts.clear();
    store.update(&mut cx, |store, cx| {
        store.set_test_session_status(
            "mission-agent",
            runner_core::protocol::AgentStatus {
                lifecycle: runner_core::protocol::Lifecycle::Running,
                unread_since: Some(123),
                ..Default::default()
            },
            cx,
        );
    });
    counts.assert_no_attachment_scans("slot_unread");
    host.read_with(&cx, |root, cx| {
        let workspace = root.mission_workspace.read(cx);
        assert_eq!(
            workspace.rendered_slot_statuses.borrow()["mission-agent"]
                .as_ref()
                .unwrap()
                .unread_since,
            Some(123)
        );
    })
    .unwrap();
    counts.clear();
    slot_release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while host
        .read_with(&visual, |root, cx| {
            !root
                .mission_workspace
                .read(cx)
                .attached
                .contains_key("mission-agent")
        })
        .unwrap()
    {
        assert!(
            Instant::now() < deadline,
            "MissionWorkspace pane failed to transition out of attaching once bridge finished"
        );
        visual
            .background_executor
            .advance_clock(Duration::from_millis(10));
        visual.run_until_parked();
        std::thread::yield_now();
    }
    assert_eq!(
        transport.resume_on_launch_calls.load(Ordering::SeqCst),
        0,
        "background-ready pane wake in MissionWorkspace must not issue session_take_resume_on_launch RPCs"
    );

    assert!(counts.get("scan:mission") > 0);
    assert!(counts.get("visit:mission") >= 3);
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_open_and_grid_hint_never_block_main_thread_1626() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use runner_core::protocol::terminal::{TerminalAttachment, TerminalLifecycle};
    use runner_core::protocol::window::Subject;
    use runner_core::protocol::{
        ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
    };
    use runner_daemon::{db, session, shell_path};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex, RwLock};

    struct RecordingMissionTransport {
        inner: runner_daemon::daemon::InProcessTransport,
        forbid_foreground_rpcs: AtomicBool,
        fail_next_grid_hint: AtomicBool,
        window_set_mission_calls: AtomicUsize,
        grid_hints: Mutex<Vec<(u16, u16)>>,
    }
    impl Transport for RecordingMissionTransport {
        fn call(&self, request: Request) -> Result<Response, ClientError> {
            let forbidden = self.forbid_foreground_rpcs.load(Ordering::Acquire);
            match request {
                Request::window_set_mission { .. } => {
                    assert!(
                        !forbidden,
                        "window_set_mission must never run synchronously on the foreground turn"
                    );
                    self.window_set_mission_calls.fetch_add(1, Ordering::SeqCst);
                    self.inner.call(request)
                }
                Request::report_subjects { .. }
                | Request::mark_focused { .. }
                | Request::mark_blurred { .. } => {
                    assert!(
                        !forbidden,
                        "window coordination RPC must never run synchronously on the foreground turn"
                    );
                    self.inner.call(request)
                }
                Request::mission_grid_hint_set { cols, rows } => {
                    assert!(
                        !forbidden,
                        "mission_grid_hint_set must never run synchronously on the foreground turn"
                    );
                    self.grid_hints.lock().unwrap().push((cols, rows));
                    if self.fail_next_grid_hint.swap(false, Ordering::AcqRel) {
                        return Err(ClientError::msg("transient mission_grid_hint_set error"));
                    }
                    self.inner.call(request)
                }
                other => self.inner.call(other),
            }
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            self.inner.subscribe()
        }
        fn attach(&self, id: &str) -> Result<TerminalAttachment, ClientError> {
            self.inner.attach(id)
        }
        fn attach_with_graphics(
            &self,
            id: &str,
            claim: bool,
            replaces: u64,
        ) -> Result<TerminalAttachment, ClientError> {
            self.inner.attach_with_graphics(id, claim, replaces)
        }
        fn observe_terminals(&self, observer: std::sync::Weak<dyn TerminalLifecycle>) {
            self.inner.observe_terminals(observer);
        }
    }

    let _theme = ThemeGuard::new();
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
    let transport = Arc::new(RecordingMissionTransport {
        inner: runner_daemon::daemon::InProcessTransport(core.clone()),
        forbid_foreground_rpcs: AtomicBool::new(false),
        fail_next_grid_hint: AtomicBool::new(false),
        window_set_mission_calls: AtomicUsize::new(0),
        grid_hints: Mutex::default(),
    });
    let client = DaemonClient::new(transport.clone());

    let mut cx = TestAppContext::single();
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
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store
            .test_core
            .db
            .get()
            .unwrap()
            .execute(
                "INSERT INTO missions (id, crew_id, title, status, started_at)
                 VALUES ('second-mission', 'test-crew', 'Second', 'running', '2026-10-06T00:00:00Z')",
                [],
            )
            .unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::Missions, cx);
    });
    cx.run_until_parked();
    cx.update(|cx| {
        cx.set_global(crate::app_store::GlobalAppStore(store.clone()));
        cx.set_global(crate::WindowLayoutCheckpoint::default());
        cx.set_global(runner_app::lifecycle::QuitState::default());
        #[cfg(target_os = "macos")]
        let updater = cx.new(|cx| crate::Updater::new(false, cx));
        #[cfg(any(windows, target_os = "linux"))]
        let updater = cx.new(|cx| crate::Updater::new(false, temp.path().join("updates"), cx));
        cx.set_global(crate::GlobalUpdater(updater));
        cx.set_global(GlobalNativePaths(NativePaths::new(
            temp.path().into(),
            temp.path().join("logs"),
        )));
        cx.set_app_identity("com.wycstudios.runner-dev", "Runner");
        crate::notifications::install(cx);
    });
    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "mission-bg-rpc-1626".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(1440.), px(900.)));
    host.update(&mut visual, |root, window, cx| {
        window.activate_window();
        root.sync_window_activation(window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // 1. `open_mission` routes subjects + focus through `AppStore`'s ordered `WindowCoordinator`
    //    (zero foreground RPCs, zero uncoordinated `window_set_mission`). Gating an actual
    //    pending batch while navigating to another mission and blurring the window must converge
    //    the daemon's final subjects and focus to the newer state.
    let (batch_gate, batch_handle) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut visual, |store, _| {
        store.window_coordinator.batch_gates.push_back(batch_gate);
    });
    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    host.update(&mut visual, |root, window, cx| {
        assert!(window.is_window_active());
        root.open_mission("stale-mission".into(), window, cx);
    })
    .unwrap();
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);

    visual.run_until_parked();
    assert!(
        batch_handle.is_entered(),
        "first open_mission WindowCoordinator batch must enter gate before writing to daemon"
    );
    let snapshot_before = core.windows.snapshot();
    assert!(
        !snapshot_before.iter().any(|entry| {
            entry.label == "mission-bg-rpc-1626"
                && entry
                    .subjects
                    .contains(&Subject::Mission("stale-mission".into()))
        }),
        "stale-mission subject must remain parked behind WindowCoordinator gate"
    );

    // While `stale-mission`'s active WindowCoordinator batch is still parked in flight:
    //   (a) navigate to `test-mission`, and
    //   (b) blur `host`.
    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    host.update(&mut visual, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    visual.deactivate_window();
    host.update(&mut visual, |root, window, cx| {
        assert!(
            !window.is_window_active(),
            "deactivate_window must blur host"
        );
        root.sync_window_activation(window, cx);
    })
    .unwrap();
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);

    let batch_applied = batch_handle.release();
    visual.run_until_parked();
    assert!(batch_applied.is_applied());
    assert_eq!(
        transport.window_set_mission_calls.load(Ordering::SeqCst),
        0,
        "open_mission must route through WindowCoordinator rather than uncoordinated window_set_mission"
    );
    let final_entry = core
        .windows
        .snapshot()
        .into_iter()
        .find(|entry| entry.label == "mission-bg-rpc-1626")
        .expect("host window entry registered in daemon");
    assert_eq!(
        final_entry.subjects,
        vec![Subject::Mission("test-mission".into())],
        "daemon subjects must converge to test-mission after release"
    );
    assert!(
        !final_entry.focused,
        "daemon focus must reflect blur rather than open_mission's earlier active snapshot"
    );
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            root.mission_workspace
                .read(cx)
                .mission
                .as_ref()
                .map(|m| m.id.clone())
        })
        .unwrap()
        .as_deref(),
        Some("test-mission")
    );

    // Also verify navigating away from a mission to Chat while a mission batch is parked
    // leaves the daemon on Chat (not the stale mission).
    host.update(&mut visual, |root, window, cx| {
        window.activate_window();
        root.sync_window_activation(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let (nav_gate, nav_handle) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut visual, |store, _| {
        store.window_coordinator.batch_gates.push_back(nav_gate);
    });
    host.update(&mut visual, |root, window, cx| {
        root.open_mission("stale-mission".into(), window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(nav_handle.is_entered());
    host.update(&mut visual, |root, _, cx| {
        root.set_route(AppRoute::Chat, cx);
    })
    .unwrap();
    let nav_applied = nav_handle.release();
    visual.run_until_parked();
    assert!(nav_applied.is_applied());
    let chat_entry = core
        .windows
        .snapshot()
        .into_iter()
        .find(|entry| entry.label == "mission-bg-rpc-1626")
        .expect("host window entry after chat navigation");
    assert!(
        !chat_entry
            .subjects
            .contains(&Subject::Mission("stale-mission".into())),
        "stale mission batch must not overwrite subsequent Chat navigation"
    );

    // 2. `AppStore` owns a single persistent serialized `GridHintCoordinator`:
    //    - Zero foreground RPCs.
    //    - Switching missions while a write is parked in flight does NOT drop the barrier or let
    //      the earlier write overwrite the new mission's size.
    //    - Inactive/secondary workspaces do not poison deduplication; resuming sends the size.
    host.update(&mut visual, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    visual.simulate_resize(gpui::size(px(1000.), px(680.)));
    let size_first = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    let (hint_gate, hint_handle) = crate::test_support::StagedReplyGate::pair();
    transport.grid_hints.lock().unwrap().clear();
    store.update(&mut visual, |store, _| {
        store.grid_hint.confirmed = None;
        store.grid_hint.gates.push_back(hint_gate);
    });
    host.update(&mut visual, |root, _, cx| {
        root.mission_workspace.update(cx, |ws, _| {
            ws.last_grid_hint = None;
        });
    })
    .unwrap();
    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            ws.sync_mission_grid_hint(window, cx);
        });
    })
    .unwrap();
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);
    assert!(transport.grid_hints.lock().unwrap().is_empty());

    visual.run_until_parked();
    assert!(
        hint_handle.is_entered(),
        "first mission_grid_hint_set must park on AppStore GridHintCoordinator gate"
    );
    assert!(transport.grid_hints.lock().unwrap().is_empty());

    // Switch missions AND resize while the first write is still parked in flight.
    visual.simulate_resize(gpui::size(px(1600.), px(960.)));
    let size_second = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    assert_ne!(size_first, size_second);
    transport
        .forbid_foreground_rpcs
        .store(true, Ordering::Release);
    host.update(&mut visual, |root, window, cx| {
        root.open_mission("stale-mission".into(), window, cx);
        root.mission_workspace.update(cx, |ws, cx| {
            ws.sync_mission_grid_hint(window, cx);
        });
    })
    .unwrap();
    transport
        .forbid_foreground_rpcs
        .store(false, Ordering::Release);
    visual.run_until_parked();
    assert!(
        transport.grid_hints.lock().unwrap().is_empty(),
        "second mission's grid hint must wait behind the in-flight write"
    );

    let hint_applied = hint_handle.release();
    visual.run_until_parked();
    assert!(hint_applied.is_applied());
    let recorded_hints = transport.grid_hints.lock().unwrap().clone();
    assert_eq!(
        recorded_hints,
        vec![size_first, size_second],
        "AppStore GridHintCoordinator must serialize earlier then newer size across mission switch"
    );
    assert_eq!(
        *core.mission_grid_hint.lock().unwrap(),
        Some(size_second),
        "daemon's final global grid hint must match the newer mission's size"
    );
    store.read_with(&visual, |store, _| {
        assert!(!store.grid_hint.in_flight);
        assert!(store.grid_hint.task.is_none());
        assert_eq!(store.grid_hint.confirmed, Some(size_second));
    });

    // Secondary workspace skips publishing without poisoning `confirmed`; once it becomes
    // primary again at that size, `sync_mission_grid_hint` publishes it.
    visual.simulate_resize(gpui::size(px(1200.), px(760.)));
    let size_resumed = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    assert_ne!(size_resumed, size_second);
    transport.grid_hints.lock().unwrap().clear();
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            ws.secondary = true;
            ws.sync_mission_grid_hint(window, cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert!(
        transport.grid_hints.lock().unwrap().is_empty(),
        "secondary workspace must not send a grid hint"
    );
    store.read_with(&visual, |store, _| {
        assert_eq!(
            store.grid_hint.confirmed,
            Some(size_second),
            "skipped secondary update must not poison confirmed grid hint"
        );
    });
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            ws.secondary = false;
            ws.sync_mission_grid_hint(window, cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        *transport.grid_hints.lock().unwrap(),
        vec![size_resumed],
        "resuming as primary at the previously skipped size must publish it"
    );
    assert_eq!(*core.mission_grid_hint.lock().unwrap(), Some(size_resumed));

    // 3. Two differently sized mission windows (both primary for distinct missions) must NOT
    //    ping-pong on repeated store notifications, a real resize in one window must not be
    //    overwritten by an unchanged background window, and a failed publish must retry on
    //    the failing workspace without waking the unchanged sibling window.
    let second_window = cx.add_window(|window, cx| {
        NativeRoot::new(
            "mission-second-window-1626".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual_b = VisualTestContext::from_window(second_window.into(), &cx);
    visual_b.simulate_resize(gpui::size(px(1560.), px(940.)));
    host.update(&mut visual, |root, window, cx| {
        root.open_mission("test-mission".into(), window, cx);
    })
    .unwrap();
    second_window
        .update(&mut visual_b, |root, window, cx| {
            root.open_mission("second-mission".into(), window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    visual_b.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace.update(cx, |ws, cx| {
            assert!(!ws.secondary);
            ws.sync_mission_grid_hint(window, cx);
        });
    })
    .unwrap();
    second_window
        .update(&mut visual_b, |root, window, cx| {
            root.mission_workspace.update(cx, |ws, cx| {
                assert!(!ws.secondary);
                ws.sync_mission_grid_hint(window, cx);
            });
        })
        .unwrap();
    visual.run_until_parked();
    visual_b.run_until_parked();
    let size_win_a = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    let size_win_b = second_window
        .update(&mut visual_b, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    assert_ne!(size_win_a, size_win_b);
    assert_eq!(*core.mission_grid_hint.lock().unwrap(), Some(size_win_b));

    // Repeated store notifications and unchanged sync callbacks on both windows emit zero RPCs.
    transport.grid_hints.lock().unwrap().clear();
    for _ in 0..3 {
        store.update(&mut visual, |store, cx| {
            store.revisions.activity = store.revisions.activity.wrapping_add(1);
            cx.notify();
        });
        host.update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
        })
        .unwrap();
        second_window
            .update(&mut visual_b, |root, window, cx| {
                root.mission_workspace
                    .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
            })
            .unwrap();
        visual.run_until_parked();
        visual_b.run_until_parked();
    }
    assert!(
        transport.grid_hints.lock().unwrap().is_empty(),
        "unchanged differently sized mission windows must not ping-pong grid hints"
    );
    assert_eq!(*core.mission_grid_hint.lock().unwrap(), Some(size_win_b));

    // A genuine resize in Window A publishes A2; subsequent unchanged callbacks from Window B
    // must NOT overwrite A2 with B's older size.
    visual.simulate_resize(gpui::size(px(1100.), px(700.)));
    let size_win_a2 = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    assert_ne!(size_win_a2, size_win_a);
    assert_ne!(size_win_a2, size_win_b);
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace
            .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    second_window
        .update(&mut visual_b, |root, window, cx| {
            root.mission_workspace
                .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
        })
        .unwrap();
    visual_b.run_until_parked();
    assert_eq!(*transport.grid_hints.lock().unwrap(), vec![size_win_a2]);
    assert_eq!(*core.mission_grid_hint.lock().unwrap(), Some(size_win_a2));

    // A transient publish failure on Window A retries on Window A's next unchanged callback
    // while unchanged Window B stays silent.
    transport.grid_hints.lock().unwrap().clear();
    transport.fail_next_grid_hint.store(true, Ordering::Release);
    visual.simulate_resize(gpui::size(px(1260.), px(800.)));
    let size_win_a3 = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    assert_ne!(size_win_a3, size_win_a2);
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace
            .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(*transport.grid_hints.lock().unwrap(), vec![size_win_a3]);
    assert_eq!(*core.mission_grid_hint.lock().unwrap(), Some(size_win_a2));

    // Unchanged Window B still does not overwrite; Window A retries and confirms `size_win_a3`.
    second_window
        .update(&mut visual_b, |root, window, cx| {
            root.mission_workspace
                .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
        })
        .unwrap();
    visual_b.run_until_parked();
    assert_eq!(*transport.grid_hints.lock().unwrap(), vec![size_win_a3]);

    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace
            .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        *transport.grid_hints.lock().unwrap(),
        vec![size_win_a3, size_win_a3]
    );
    assert_eq!(*core.mission_grid_hint.lock().unwrap(), Some(size_win_a3));

    // When Window A fails and Window B then genuinely resizes (while Window B's write is
    // still parked in flight), Window A's obsolete retry eligibility must retire immediately
    // so an unchanged callback from Window A cannot queue behind Window B and overwrite B.
    transport.grid_hints.lock().unwrap().clear();
    transport.fail_next_grid_hint.store(true, Ordering::Release);
    visual.simulate_resize(gpui::size(px(1180.), px(740.)));
    let size_win_a4 = host
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    assert_ne!(size_win_a4, size_win_a3);
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace
            .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(*transport.grid_hints.lock().unwrap(), vec![size_win_a4]);
    assert_eq!(*core.mission_grid_hint.lock().unwrap(), Some(size_win_a3));

    let (win_b_gate, win_b_handle) = crate::test_support::StagedReplyGate::pair();
    store.update(&mut visual_b, |store, _| {
        store.grid_hint.gates.push_back(win_b_gate);
    });
    visual_b.simulate_resize(gpui::size(px(1640.), px(980.)));
    let size_win_b2 = second_window
        .update(&mut visual_b, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .current_mission_terminal_size(window, cx)
        })
        .unwrap();
    assert_ne!(size_win_b2, size_win_b);
    assert_ne!(size_win_b2, size_win_a4);
    second_window
        .update(&mut visual_b, |root, window, cx| {
            root.mission_workspace
                .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
        })
        .unwrap();
    visual_b.run_until_parked();
    assert!(
        win_b_handle.is_entered(),
        "Window B's newer resize write must park behind its staged gate"
    );

    // Unchanged callback from Window A while Window B's newer write is parked must NOT
    // re-queue Window A's obsolete failed size behind Window B.
    host.update(&mut visual, |root, window, cx| {
        root.mission_workspace
            .update(cx, |ws, cx| ws.sync_mission_grid_hint(window, cx));
    })
    .unwrap();
    visual.run_until_parked();

    let win_b_applied = win_b_handle.release();
    visual.run_until_parked();
    visual_b.run_until_parked();
    assert!(win_b_applied.is_applied());
    assert_eq!(
        *transport.grid_hints.lock().unwrap(),
        vec![size_win_a4, size_win_b2],
        "obsolete failed Window A must not queue behind Window B's newer resize"
    );
    assert_eq!(
        *core.mission_grid_hint.lock().unwrap(),
        Some(size_win_b2),
        "daemon must retain Window B's newer size"
    );

    // 4. Remote MissionWorkspace retry/enqueue must never publish a remote mission ID into
    //    the local daemon's window registry.
    let snapshot_state = |entries: Vec<runner_core::protocol::WindowEntry>| {
        entries
            .into_iter()
            .map(|e| (e.label, e.subjects, e.focused))
            .collect::<Vec<_>>()
    };
    let snapshot_before_remote_retry = snapshot_state(core.windows.snapshot());
    host.update(&mut visual, |_, window, cx| {
        let access = crate::surfaces::front_page::RemoteAccess::new(
            crate::surfaces::front_page::FrontPageTarget::Remote {
                computer: "host-remote".into(),
                fingerprint: "fp-remote".into(),
                generation: 1,
            },
        );
        let remote_client = crate::surfaces::front_page::FrontPageClient::remote(
            store.read(cx).client.clone(),
            access,
        );
        let shell = cx.weak_entity();
        let remote_ws = cx.new(|ws_cx| {
            MissionWorkspace::new_remote(
                "mission-bg-rpc-1626".into(),
                shell,
                store.clone(),
                remote_client,
                window,
                ws_cx,
            )
        });
        remote_ws.update(cx, |ws, ws_cx| {
            ws.enqueue_mission_window_state("remote-mission-99", window, ws_cx);
            ws.open_mission("remote-mission-99".into(), window, ws_cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        snapshot_state(core.windows.snapshot()),
        snapshot_before_remote_retry,
        "remote mission retry must leave the local daemon window registry unchanged"
    );

    second_window
        .update(&mut visual_b, |_, window, _| window.remove_window())
        .unwrap();
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_attachment_drafts_survive_switches_and_only_the_sent_draft_clears() {
    let (_temp, mut cx, _host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |workspace, _| {
        workspace.prepare_mission("m1".into());
        workspace.composer = ComposerState {
            draft: "first".into(),
            targets: vec!["qa".into()],
            posting: true,
            ..Default::default()
        };
        workspace.prepare_mission("m2".into());
        assert!(workspace.composer.draft.is_empty());
        workspace.composer.draft = "second".into();
        workspace.prepare_mission("m1".into());
        assert_eq!(workspace.composer.draft, "first");
        assert!(workspace.composer.posting);
        assert_eq!(workspace.composer.targets, ["qa"]);
        workspace.composer = ComposerState::default();
        workspace.prepare_mission("m2".into());
        assert_eq!(workspace.composer.draft, "second");
        workspace.prepare_mission("m1".into());
        assert_eq!(workspace.composer, ComposerState::default());
    });
}

fn attachment_mission() -> Mission {
    Mission {
        id: "unregistered".into(),
        crew_id: None,
        project_id: None,
        title: "Test".into(),
        status: MissionStatus::Running,
        goal_override: None,
        cwd: None,
        started_at: Utc::now(),
        stopped_at: None,
        pinned_at: None,
        archived_at: None,
        linked_chat: None,
    }
}

#[test]
fn mission_attachment_paste_shortcut_prefers_files_then_pixels_then_text() {
    use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};

    let (temp, cx, host, workspace) = mission_workspace_test();
    cx.update(|cx| {
        crate::keymap::install_bindings(cx, &Default::default(), Default::default(), false)
    });
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    workspace.update(&mut visual, |workspace, _| {
        workspace.mission_id = Some("unregistered".into());
        workspace.mission = Some(attachment_mission());
    });
    let paste = crate::keymap::platform_default("cmd-v");
    let file = temp.path().join("1 test image.png");
    let png = runner_core::attachments::test_png();
    std::fs::write(&file, &png).unwrap();
    let image = Image::from_bytes(ImageFormat::Png, png);
    let mut clipboard = ClipboardItem::new_string("1 test image.png".into());
    clipboard.entries.push(ClipboardEntry::Image(image.clone()));
    clipboard
        .entries
        .push(ClipboardEntry::ExternalPaths(ExternalPaths(
            [file.clone()].into_iter().collect(),
        )));
    visual.write_to_clipboard(clipboard);
    visual.simulate_keystrokes(&paste);
    visual.run_until_parked();
    workspace.read_with(&visual, |w, cx| {
        assert_eq!(w.composer_input.read(cx).text(), "");
        assert_eq!(w.composer.items.len(), 1);
        assert_eq!(w.composer.items[0].source.path, file);
    });

    visual.write_to_clipboard(ClipboardItem::new_image(&image));
    visual.simulate_keystrokes(&paste);
    visual.run_until_parked();
    let path = file.to_string_lossy().into_owned();
    visual.write_to_clipboard(ClipboardItem::new_string(path.clone()));
    visual.simulate_keystrokes(&paste);
    visual.run_until_parked();
    workspace.read_with(&visual, |w, cx| {
        assert_eq!(w.composer_input.read(cx).text(), path);
        assert_eq!(w.composer.items.len(), 2);
        assert!(w.composer.items[1].source.require_image);
    });
}

#[test]
fn mission_attachment_paste_keeps_selection_and_failed_send_keeps_the_draft() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let (temp, cx, host, workspace) = mission_workspace_test();
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    workspace.update(&mut visual, |workspace, _| {
        workspace.mission_id = Some("unregistered".into());
        workspace.mission = Some(attachment_mission());
        workspace.composer.targets.push("reviewer".into());
    });
    let file = temp
        .path()
        .join("window state from the long running mission.log");
    std::fs::write(&file, "ok").unwrap();
    visual.simulate_input("abc");
    visual.simulate_keystrokes("shift-left");
    visual.write_to_clipboard(
        gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            [file.clone()].into_iter().collect(),
        ))
        .into(),
    );
    visual.dispatch_action(Paste);
    visual.run_until_parked();
    crate::theme_snapshot::assert_text(&mut visual, "MISSION_FILE_LINK", theme::faint());
    let link = visual.debug_bounds("MISSION_FILE_LINK").unwrap();
    let name = visual.debug_bounds("MISSION_FILE_NAME").unwrap();
    assert_eq!(link.left(), name.left());
    assert_eq!(link.size, gpui::size(px(12.), px(12.)));
    let suffix = visual.debug_bounds("MISSION_FILE_SUFFIX").unwrap();
    let button = visual.debug_bounds("MISSION_FILE_REMOVE").unwrap();
    assert_eq!(button.size, gpui::size(px(20.), px(20.)));
    assert!(suffix.size.width > px(0.) && suffix.right() <= button.left());
    workspace.read_with(&visual, |w, _| {
        assert_eq!(w.composer.items.len(), 1);
        assert_eq!(w.composer.draft, "abc");
        assert_eq!(w.composer.items[0].source.path, file);
        assert_eq!(w.composer.targets, ["reviewer"]);
    });
    visual.write_to_clipboard(gpui::ClipboardItem::new_string("X".into()));
    visual.dispatch_action(Paste);
    visual.run_until_parked();
    let before = workspace.read_with(&visual, |w, _| w.composer.clone());
    assert_eq!(before.draft, "abX");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    workspace.read_with(&visual, |w, _| assert_eq!(w.composer, before));
    visual.simulate_keystrokes("tab");
    visual.update(|window, cx| {
        assert!(workspace.read(cx).remove_attachment_focus[0].is_focused(window));
    });
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let w = workspace.read(cx);
        assert!(w.composer.items.is_empty());
        assert_eq!(w.composer.draft, "abX");
        assert_eq!(w.composer.targets, ["reviewer"]);
        assert!(w.composer_input.read(cx).focus_handle().is_focused(window));
    });
}

#[test]
fn mission_attachment_tab_reaches_wrapped_items_and_preserves_mention_completion() {
    let (temp, cx, host, workspace) = mission_workspace_test();
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    workspace.update(&mut visual, |w, _| {
        w.mission_id = Some("unregistered".into());
        w.mission = Some(attachment_mission());
    });
    let files = (0..8).map(|i| {
        let path = temp.path().join(format!("file-{i}.log"));
        std::fs::write(&path, "test").unwrap();
        path
    });
    visual.write_to_clipboard(
        gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(files.collect())).into(),
    );
    visual.dispatch_action(Paste);
    visual.run_until_parked();
    visual.simulate_input("@rev");
    visual.simulate_keystrokes("tab");
    visual.update(|window, cx| {
        let w = workspace.read(cx);
        assert_eq!(w.composer.targets, ["reviewer"]);
        assert!(w.composer_input.read(cx).focus_handle().is_focused(window));
    });
    visual.simulate_keystrokes("shift-tab");
    visual.update(|window, cx| {
        let w = workspace.read(cx);
        assert!(w.remove_attachment_focus[7].is_focused(window));
        assert!(w.attachment_tray_scroll.offset().y < px(0.));
    });
    visual.simulate_keystrokes("tab tab tab");
    visual.update(|window, cx| {
        let w = workspace.read(cx);
        assert!(w.remove_attachment_focus[1].is_focused(window));
        assert_eq!(w.attachment_tray_scroll.offset().y, px(0.));
    });
    visual.simulate_keystrokes("space");
    visual.update(|window, cx| {
        let w = workspace.read(cx);
        assert_eq!(w.composer.items.len(), 7);
        assert_eq!(w.composer.items[1].source.name, "file-2.log");
        assert_eq!(w.composer.targets, ["reviewer"]);
        assert!(w.composer_input.read(cx).focus_handle().is_focused(window));
    });
}

#[test]
fn mission_attachment_viewer_reaches_hidden_images_and_returns_to_the_strip() {
    use runner_core::attachments::{append, test_png, AttachmentSource};
    let (temp, mut cx, host, workspace) = mission_workspace_test();
    let mission = attachment_mission();
    let dir = runner_core::event_log::mission_dir(temp.path(), None, &mission.id);
    let log = runner_core::EventLog::open(&dir).unwrap();
    let png = temp.path().join("shot.png");
    let file = temp.path().join("note.txt");
    std::fs::write(&png, test_png()).unwrap();
    std::fs::write(&file, "note").unwrap();
    let mut sources = vec![AttachmentSource::new(file, false); 5];
    sources[0] = AttachmentSource::new(png.clone(), true);
    sources[4] = AttachmentSource::new(png, true);
    let post = append(
        &log,
        runner_core::EventDraft::message(None, &mission.id, "qa", None, ""),
        &sources,
    )
    .unwrap();
    workspace.update(&mut cx, |workspace, _| {
        workspace.mission_id = Some(mission.id.clone());
        workspace.mission = Some(mission);
        workspace.feed_projection.replace_events(vec![post]);
        workspace.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 4").is_none());
    let first = visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0").unwrap();
    let composer = workspace.read_with(&visual, |w, cx| {
        w.composer_input.read(cx).focus_handle().clone()
    });
    assert!(visual.update(|window, _| composer.is_focused(window)));
    visual.simulate_click(first.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    for (viewer, frame, boundary) in [
        (
            "MISSION_ATTACHMENT_VIEWER 0",
            "MISSION_IMAGE_FRAME 0",
            "left",
        ),
        (
            "MISSION_ATTACHMENT_VIEWER 1",
            "MISSION_IMAGE_FRAME 1",
            "right",
        ),
    ] {
        if boundary == "right" {
            visual.simulate_keystrokes("right");
            visual.run_until_parked();
        }
        assert!(visual.debug_bounds(viewer).is_some());
        let zoom = visual.debug_bounds("IMAGE_ZOOM_IN").unwrap();
        visual.simulate_click(zoom.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("IMAGE_ZOOM_FIT 125%").is_some());
        visual.simulate_keystrokes(boundary);
        visual.run_until_parked();
        assert!(visual.debug_bounds("IMAGE_ZOOM_FIT 125%").is_some());
        let current = visual.debug_bounds(frame).unwrap();
        visual.simulate_click(current.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("IMAGE_ZOOM_FIT 125%").is_some());
    }
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_eq!(
        visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 0"),
        Some(first)
    );
    assert!(visual.update(|window, _| composer.is_focused(window)));
    let more = visual.debug_bounds("MISSION_ATTACHMENT_MORE").unwrap();
    visual.simulate_click(more.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_MORE").is_none());
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_IMAGE 4").is_some());
}

#[test]
fn goal_code_wrap_remeasures_the_feed_row() {
    use gpui::{Modifiers, VisualTestContext};

    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        let mut mission = attachment_mission();
        mission.goal_override = Some(format!("```sh\necho {}\n```", "word ".repeat(60)));
        this.mission = Some(mission);
        this.append_event(signal("mission_start", serde_json::json!({})));
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();
    let height = |cx: &VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            this.feed_list.bounds_for_item(1).unwrap().size.height
        })
    };
    let wrapped = height(&visual);
    let line = visual
        .debug_bounds("COMPACT_MD_TEXT mission_start:goal 1")
        .unwrap();
    visual.simulate_mouse_move(line.center(), None, Modifiers::default());
    visual.run_until_parked();
    let wrap = visual
        .debug_bounds("COMPACT_MD_CODE_WRAP mission_start:goal 0")
        .unwrap();
    visual.simulate_click(wrap.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(height(&visual) < wrapped);
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_goal_uses_mission_text_and_keeps_only_current_markdown() {
    use crate::ui::markdown::Position;
    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    workspace.update(&mut cx, |this, _| {
        let mut mission = attachment_mission();
        mission.goal_override = Some("  ".into());
        this.mission = Some(mission);
        assert_eq!(this.goal().as_deref(), Some(""));
        this.append_event(signal(
            "mission_goal",
            serde_json::json!({"text":"obsolete"}),
        ));
        assert!(matches!(
            this.feed_projection.feed_blocks.as_slice(),
            [FeedBlock::Signal(_)]
        ));
        this.mission.as_mut().unwrap().goal_override = Some("  goal  ".into());
        this.append_event(signal("mission_start", serde_json::json!({})));
        assert_eq!(this.goal().as_deref(), Some("  goal  "));
        let key = "mission_start:goal";
        assert!(matches!(
            &this.feed_projection.feed_blocks[2],
            FeedBlock::Goal { id, text, .. } if id == key && text == "  goal  "
        ));
        let md = this.cached_feed_markdown(key, "  goal  ");
        this.feed_selection = Some(FeedSelection {
            event_id: key.into(),
            anchor: Position { row: 0, offset: 0 },
            head: Position { row: 0, offset: 3 },
        });
        this.rebuild_event_projection();
        assert_eq!(this.feed_selection.as_ref().unwrap().event_id, key);
        assert!(Rc::ptr_eq(&md, &this.feed_markdown.borrow()[key]));
        this.mission.as_mut().unwrap().goal_override = Some("new".into());
        this.rebuild_event_projection();
        assert!(!this.feed_markdown.borrow().contains_key(key));
        this.mission.as_mut().unwrap().goal_override = None;
        this.rebuild_event_projection();
        assert!(this.feed_selection.is_none());
        assert!(matches!(
            this.feed_projection.feed_blocks.as_slice(),
            [FeedBlock::Signal(_), FeedBlock::Divider(_)]
        ));
    });
    host.update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn mission_terminal_and_drawer_ctrl_insert_copy_scrollback_selection_without_scrolling_on_windows()
{
    use crate::terminal::control::tests::{attached, mirror_named};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{ClipboardItem, TestAppContext, VisualTestContext};
    use runner_core::protocol::terminal::TerminalController;
    use runner_terminal::{Column, GridPoint as Point, Line, SelectionKind as SelectionType, Side};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        crate::app_store::seed_mixed_working_sessions(store)
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let (slot_host, slot_term, _slot_tx, _slot_ack) =
        mirror_named("mission-agent", TerminalController::Desktop);
    let (drawer_host, drawer_term, _drawer_tx, _drawer_ack) =
        mirror_named("busy-shell", TerminalController::Desktop);
    let mut lines = String::new();
    for i in 1..=120 {
        lines.push_str(&format!("mission-{i:03}\r\n"));
    }
    slot_term.test_feed(1, lines.as_bytes());
    drawer_term.test_feed(1, lines.as_bytes());

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "mission-ctrl-insert".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.open_tabs = vec!["mission-agent".into()];
            workspace.active_tab = MissionTab::Session("mission-agent".into());
            workspace.attached.insert(
                "mission-agent".into(),
                attached(slot_term.clone(), cx, 80, 24),
            );
            workspace.attached.insert(
                "busy-shell".into(),
                attached(drawer_term.clone(), cx, 80, 24),
            );
            workspace.layout.drawer.add("busy-shell".into());
            workspace.layout.drawer.set_open(true);
        });
        root
    });
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(gpui::size(px(1200.), px(800.)));
    visual.run_until_parked();

    for (label, session_id, host_mirror, mirror) in [
        ("slot", "mission-agent", &slot_host, &slot_term),
        ("drawer", "busy-shell", &drawer_host, &drawer_term),
    ] {
        window
            .update(&mut visual, |root, window, cx| {
                root.mission_workspace.update(cx, |workspace, cx| {
                    workspace.attached[session_id]
                        .terminal_focus
                        .focus(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        mirror.scroll_local(10);
        let offset = mirror.scroll_state().display_offset;
        assert!(offset >= 10, "{label}: expected scrollback offset");
        let scroll_line = Line(-(offset as i32));
        mirror.start_selection(
            SelectionType::Simple,
            Point::new(scroll_line, Column(0)),
            Side::Left,
        );
        mirror.update_selection(Point::new(scroll_line, Column(10)), Side::Right);
        let expected = mirror.selection_text().unwrap();
        assert!(
            expected.starts_with("mission-"),
            "{label}: unexpected selection {expected:?}"
        );

        host_mirror.inputs.lock().unwrap().clear();
        visual.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("before".into())));
        visual.simulate_keystrokes("ctrl-insert");
        visual.run_until_parked();

        if cfg!(windows) {
            assert_eq!(
                visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
                Some(expected.clone()),
                "{label}"
            );
            assert_eq!(mirror.scroll_state().display_offset, offset, "{label}");
            assert_eq!(
                mirror.selection_text().as_deref(),
                Some(expected.as_str()),
                "{label}"
            );
            assert!(host_mirror.inputs.lock().unwrap().is_empty(), "{label}");

            mirror.clear_selection();
            visual.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("keep".into())));
            visual.simulate_keystrokes("ctrl-insert");
            visual.run_until_parked();
            assert_eq!(
                visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
                Some("keep".into()),
                "{label}"
            );
            assert_eq!(
                *host_mirror.inputs.lock().unwrap(),
                vec![b"\x1b[2;5~".to_vec()],
                "{label}"
            );
            assert_eq!(mirror.scroll_state().display_offset, 0, "{label}");
        } else {
            assert_eq!(
                visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
                Some("before".into()),
                "{label}"
            );
            assert_eq!(
                *host_mirror.inputs.lock().unwrap(),
                vec![b"\x1b[2;5~".to_vec()],
                "{label}"
            );
            assert_eq!(mirror.selection_text(), None, "{label}");
            assert_eq!(mirror.scroll_state().display_offset, 0, "{label}");
        }
    }

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_mission_feed_lazily_loads_workspace_images_opens_lightbox_and_blocks_remote_auto_fetch() {
    use crate::ui::markdown::{ImageFailureReason, MarkdownImageEntry, RemoteImageCache};
    use gpui::{Modifiers, VisualTestContext};

    let (temp, mut cx, host, workspace) = mission_workspace_test();
    let cwd = temp.path().join("workspace");
    std::fs::create_dir_all(cwd.join("assets")).unwrap();
    // Tall 600x1200 PNG to verify the 320px height cap and aspect-ratio preservation.
    let tall_img = image::RgbaImage::from_pixel(600, 1200, image::Rgba([0x22, 0xc5, 0x5e, 0xff]));
    let mut tall_png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(tall_img)
        .write_to(&mut tall_png, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(cwd.join("assets/tall.png"), tall_png.into_inner()).unwrap();
    let svg_badge = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20"><rect width="80" height="20" fill="#3b82f6"/><text x="6" y="14" font-size="11" fill="#fff">ok</text></svg>"##;
    std::fs::write(cwd.join("assets/badge.svg"), svg_badge).unwrap();
    std::fs::write(cwd.join("assets/ask-badge.svg"), svg_badge).unwrap();
    // File outside cwd to verify escaping `../secret.png` never loads.
    std::fs::write(
        temp.path().join("secret.png"),
        runner_core::attachments::test_png(),
    )
    .unwrap();

    let mut mission = attachment_mission();
    mission.cwd = Some(cwd.to_string_lossy().into_owned());

    // 1. Bulk 2,000-message feed projection must perform ZERO disk reads.
    let mut bulk_events: Vec<Event> = (0..1_999)
        .map(|i| Event {
            id: format!("bulk-{i:04}"),
            ts: Utc::now(),
            crew_id: None,
            mission_id: mission.id.clone(),
            kind: EventKind::Message,
            from: "coder".into(),
            to: Default::default(),
            signal_type: None,
            payload: serde_json::json!({ "text": format!("Message {i}\n\n![Tall](assets/tall.png)") }),
        })
        .collect();
    // Visible ask card + final message exercise both Question card and Feed message rendering
    // inside MissionComposerInputTest's 700px height viewport.
    bulk_events.push(signal(
        "ask",
        serde_json::json!({
            "question_id": "q-img",
            "prompt": "Check this badge:\n\n![AskBadge](assets/ask-badge.svg) ![AskRemote](https://cdn.example/r.png)",
            "choices": ["Looks good", "Fix it"]
        }),
    ));
    bulk_events.push(Event {
        id: "msg-visible".into(),
        ts: Utc::now(),
        crew_id: None,
        mission_id: mission.id.clone(),
        kind: EventKind::Message,
        from: "coder".into(),
        to: Default::default(),
        signal_type: None,
        payload: serde_json::json!({
            "text": concat!(
                "![Tall](assets/tall.png)\n\n",
                "[![Badge](assets/badge.svg)](https://example.com/badge) ",
                "![Missing](assets/missing.png) ",
                "![Escape](../secret.png) ",
                "![Remote](https://img.shields.io/badge/ci-passing-green)\n",
            )
        }),
    });

    workspace.update(&mut cx, |this, _| {
        this.mission_id = Some(mission.id.clone());
        this.mission = Some(mission);
        this.feed_projection.replace_events(bulk_events);
        this.rebuild_event_projection();
    });

    // Zero disk reads during bulk projection of 2,000 messages.
    workspace.read_with(&cx, |this, _| {
        assert_eq!(
            this.feed_local_images.borrow().read_count,
            0,
            "bulk feed projection must perform zero files_read disk I/O"
        );
    });

    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(720.), px(900.)));
    // Deterministic state-based pump on TestAppContext::single() (zero fixed sleeps).
    for _ in 0..16 {
        visual.run_until_parked();
        let settled = workspace.read_with(&visual, |this, _| {
            let cache = this.feed_local_images.borrow();
            cache.in_flight_is_empty()
                && matches!(
                    cache.entry_state("assets/tall.png"),
                    Some(MarkdownImageEntry::Ready(_))
                )
                && matches!(
                    cache.entry_state("assets/badge.svg"),
                    Some(MarkdownImageEntry::Ready(_))
                )
                && matches!(
                    cache.entry_state("assets/ask-badge.svg"),
                    Some(MarkdownImageEntry::Ready(_))
                )
                && matches!(
                    cache.entry_state("assets/missing.png"),
                    Some(MarkdownImageEntry::Failed(ImageFailureReason::Missing))
                )
        });
        if settled {
            break;
        }
    }
    visual.run_until_parked();

    // Every visible local image settled to its exact expected Ready/Missing state (deduplicated reads only).
    workspace.read_with(&visual, |this, _| {
        let cache = this.feed_local_images.borrow();
        assert!(cache.in_flight_is_empty());
        assert!(matches!(
            cache.entry_state("assets/tall.png"),
            Some(MarkdownImageEntry::Ready(_))
        ));
        assert!(matches!(
            cache.entry_state("assets/badge.svg"),
            Some(MarkdownImageEntry::Ready(_))
        ));
        assert!(matches!(
            cache.entry_state("assets/ask-badge.svg"),
            Some(MarkdownImageEntry::Ready(_))
        ));
        assert!(matches!(
            cache.entry_state("assets/missing.png"),
            Some(MarkdownImageEntry::Failed(ImageFailureReason::Missing))
        ));
        assert_eq!(
            cache.read_count, 4,
            "expected deduplicated lazy reads for the 4 visible unique local paths only"
        );
    });
    assert!(
        visual
            .debug_bounds("COMPACT_MD_LOCAL_IMAGE assets/ask-badge.svg")
            .is_some(),
        "Question card local workspace image must render inline"
    );

    // Remote HTTPS URLs in Feed must trigger ZERO network fetches.
    assert_eq!(
        visual.read(|cx| cx
            .try_global::<RemoteImageCache>()
            .map_or(0, |cache| cache.fetch_attempts())),
        0,
        "Mission Feed must never auto-fetch remote HTTPS images"
    );

    // Tall 600x1200 image is capped to 320px height and preserves 1:2 aspect ratio (~160x320).
    let tall_bounds = visual
        .debug_bounds("COMPACT_MD_LOCAL_IMAGE assets/tall.png")
        .expect("rendered tall image");
    assert!(
        f32::from(tall_bounds.size.height) <= 322.5,
        "Feed image height must cap at 320px (+border), got {:?}",
        tall_bounds.size
    );
    assert!(
        (f32::from(tall_bounds.size.width) - 160.).abs() < 4.0,
        "600x1200 image capped at 320px height should be ~160px wide, got {:?}",
        tall_bounds.size
    );

    // Missing, escaping, and remote URLs render fallback/kFV8z chips.
    assert!(visual.debug_bounds("COMPACT_MD_IMAGE_CHIP").is_some());

    // Drag across linked local image does not open URL; click opens allowed web URL (not lightbox).
    let linked = visual
        .debug_bounds("COMPACT_MD_IMAGE_LINK https://example.com/badge")
        .expect("linked badge");
    visual.simulate_mouse_down(
        linked.center(),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    visual.simulate_mouse_move(
        linked.center() + gpui::point(px(14.), px(0.)),
        Some(gpui::MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(
        linked.center() + gpui::point(px(14.), px(0.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    visual.run_until_parked();
    assert_eq!(visual.cx.opened_url(), None);
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_VIEWER 0").is_none());

    visual.simulate_click(linked.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual.cx.opened_url().as_deref(),
        Some("https://example.com/badge")
    );
    assert!(
        visual.debug_bounds("MISSION_ATTACHMENT_VIEWER 0").is_none(),
        "linked image opens its URL, not the lightbox"
    );

    // Dragging across the unlinked local image must not open the lightbox (ClickGuard).
    let tall_bounds = visual
        .debug_bounds("COMPACT_MD_LOCAL_IMAGE assets/tall.png")
        .unwrap();
    visual.simulate_mouse_down(
        tall_bounds.center(),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    visual.simulate_mouse_move(
        tall_bounds.center() + gpui::point(px(16.), px(0.)),
        Some(gpui::MouseButton::Left),
        Modifiers::default(),
    );
    visual.simulate_mouse_up(
        tall_bounds.center() + gpui::point(px(16.), px(0.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("MISSION_ATTACHMENT_VIEWER 0").is_none(),
        "dragging across an unlinked Feed image must not open the lightbox"
    );

    // Clicking the unlinked local workspace image opens the #987 lightbox.
    visual.simulate_click(tall_bounds.center(), Modifiers::default());
    for _ in 0..16 {
        visual.run_until_parked();
        let ready = workspace.read_with(&visual, |w, _| {
            w.feed_attachments.viewer_canvas_for_test().is_some()
        });
        if ready && visual.debug_bounds("IMAGE_ZOOM_IN").is_some() {
            break;
        }
    }
    assert!(visual.debug_bounds("MISSION_ATTACHMENT_VIEWER 0").is_some());
    assert!(visual.debug_bounds("IMAGE_ZOOM_IN").is_some());

    // Fit / 100% zoom controls and Escape-to-close work just like attachment previews.
    assert!(
        visual.debug_bounds("IMAGE_ZOOM_FIT 100%").is_none(),
        "tall 600x1200 image opens fitted below 100%"
    );
    let canvas = workspace.read_with(&visual, |w, _| {
        w.feed_attachments.viewer_canvas_for_test().unwrap()
    });
    assert_eq!(
        canvas.read_with(&visual, |c, _| c.image_dimensions()),
        (600, 1200)
    );
    canvas.update(&mut visual, |c, cx| c.actual_size(cx));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("IMAGE_ZOOM_FIT 100%").is_some(),
        "100% button zooms workspace image to actual size"
    );
    canvas.update(&mut visual, |c, cx| c.reset_fit(cx));
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("IMAGE_ZOOM_FIT 100%").is_none(),
        "Fit button returns tall workspace image to fitted scale"
    );

    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("MISSION_ATTACHMENT_VIEWER 0").is_none(),
        "Escape closes the workspace image lightbox"
    );
}

#[test]
fn local_mission_feed_image_cache_settles_under_tight_budget_and_oversize_entries() {
    use crate::ui::markdown::{ImageFailureReason, MarkdownImageEntry};
    use gpui::{Modifiers, VisualTestContext};

    let (temp, mut cx, host, workspace) = mission_workspace_test();
    let cwd = temp.path().join("workspace");
    std::fs::create_dir_all(cwd.join("assets")).unwrap();

    // Two 2560x1800 PNGs (~18.4 MiB each raw, ~36.8 MiB raw together > 32 MiB cache cap).
    // Inline Feed decoding selects the <=1280 mip (~4.6 MiB each, ~9.2 MiB total), while
    // the lightbox keeps full 2560x1800 resolution.
    let write_solid_png = |name: &str, width: u32, height: u32, rgba: [u8; 4]| {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(cwd.join("assets").join(name), buf.into_inner()).unwrap();
    };
    write_solid_png("screen-a.png", 2560, 1800, [0x25, 0x63, 0xeb, 0xff]);
    write_solid_png("screen-b.png", 2560, 1800, [0x16, 0xa3, 0x4a, 0xff]);

    let mut mission = attachment_mission();
    mission.cwd = Some(cwd.to_string_lossy().into_owned());
    let two_large = vec![Event {
        id: "msg-two-large".into(),
        ts: Utc::now(),
        crew_id: None,
        mission_id: mission.id.clone(),
        kind: EventKind::Message,
        from: "coder".into(),
        to: Default::default(),
        signal_type: None,
        payload: serde_json::json!({
            "text": "![A](assets/screen-a.png) ![B](assets/screen-b.png)\n"
        }),
    }];

    workspace.update(&mut cx, |this, _| {
        this.mission_id = Some(mission.id.clone());
        this.mission = Some(mission.clone());
        this.feed_projection.replace_events(two_large.clone());
        this.rebuild_event_projection();
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(gpui::size(px(720.), px(900.)));
    visual.run_until_parked();

    // 1. Default 32 MiB budget holds BOTH 2560x1800 images via bounded inline mips (~9.2 MiB total).
    workspace.read_with(&visual, |this, _| {
        let cache = this.feed_local_images.borrow();
        assert!(cache.in_flight_is_empty());
        assert_eq!(cache.read_count, 2);
        assert_eq!(cache.entry_count(), 2);
        assert!(
            cache.total_pixel_bytes() <= 12 * 1024 * 1024,
            "inline Feed mips should stay far below 32 MiB, got {}",
            cache.total_pixel_bytes()
        );
    });
    for _ in 0..5 {
        workspace.update(&mut visual, |_, cx| cx.notify());
        visual.run_until_parked();
    }
    workspace.read_with(&visual, |this, _| {
        assert_eq!(this.feed_local_images.borrow().read_count, 2);
    });

    // Clicking a bounded inline preview still opens the #987 lightbox at full 2560x1800 resolution.
    let screen_a = visual
        .debug_bounds("COMPACT_MD_LOCAL_IMAGE assets/screen-a.png")
        .expect("screen-a rendered inline");
    visual.simulate_click(screen_a.center(), Modifiers::default());
    visual.run_until_parked();
    let canvas = workspace.read_with(&visual, |w, _| {
        w.feed_attachments.viewer_canvas_for_test().unwrap()
    });
    assert_eq!(
        canvas.read_with(&visual, |c, _| c.image_dimensions()),
        (2560, 1800),
        "lightbox must keep full 2560x1800 image resolution"
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // 2. Under a tight budget where only one image fits, eviction settles cleanly with zero thrash loop.
    workspace.update(&mut visual, |this, cx| {
        let mut cache = this.feed_local_images.borrow_mut();
        cache.clear_deferring_drops();
        cache.read_count = 0;
        cache.set_budget(1, 6 * 1024 * 1024);
        drop(cache);
        this.flush_feed_image_texture_drops(cx);
        cx.notify();
    });
    for _ in 0..10 {
        workspace.update(&mut visual, |_, cx| cx.notify());
        visual.run_until_parked();
    }
    workspace.read_with(&visual, |this, _| {
        let cache = this.feed_local_images.borrow();
        assert!(cache.in_flight_is_empty());
        assert_eq!(
            cache.read_count, 2,
            "eviction on an idle Feed must settle with bounded reads instead of looping"
        );
        assert_eq!(cache.entry_count(), 1);
        assert!(cache.total_pixel_bytes() <= 6 * 1024 * 1024);
        assert!(cache.is_evicted("assets/screen-a.png") || cache.is_evicted("assets/screen-b.png"));
    });
    assert!(visual.debug_bounds("COMPACT_MD_IMAGE").is_some());
    assert!(
        visual.debug_bounds("COMPACT_MD_IMAGE_CHIP").is_some(),
        "evicted Feed image settles to a stable fallback chip"
    );

    // 3. A alone -> B alone -> A alone under the 1-image budget recovers cleanly, prunes
    //    evicted/path_docs retention, keeps lightbox full-res, and never loops on idle redraws.
    let single_msg = |id: &str, text: &str| {
        vec![Event {
            id: id.into(),
            ts: Utc::now(),
            crew_id: None,
            mission_id: mission.id.clone(),
            kind: EventKind::Message,
            from: "coder".into(),
            to: Default::default(),
            signal_type: None,
            payload: serde_json::json!({ "text": text }),
        }]
    };
    workspace.update(&mut visual, |this, cx| {
        let mut cache = this.feed_local_images.borrow_mut();
        cache.clear_deferring_drops();
        cache.read_count = 0;
        cache.set_budget(1, 6 * 1024 * 1024);
        drop(cache);
        this.flush_feed_image_texture_drops(cx);
        this.feed_projection
            .replace_events(single_msg("msg-a-1", "![A](assets/screen-a.png)\n"));
        this.rebuild_event_projection();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("COMPACT_MD_LOCAL_IMAGE assets/screen-a.png")
        .is_some());
    workspace.read_with(&visual, |this, _| {
        assert_eq!(this.feed_local_images.borrow().read_count, 1);
    });

    // Switch to B alone -> evicts A, and A is pruned from evicted_paths & path_docs once not drawn.
    workspace.update(&mut visual, |this, cx| {
        this.feed_projection
            .replace_events(single_msg("msg-b-1", "![B](assets/screen-b.png)\n"));
        this.rebuild_event_projection();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("COMPACT_MD_LOCAL_IMAGE assets/screen-b.png")
        .is_some());
    workspace.read_with(&visual, |this, _| {
        let cache = this.feed_local_images.borrow();
        assert_eq!(cache.read_count, 2);
        assert!(!cache.is_evicted("assets/screen-a.png"));
        assert!(
            cache.path_docs_len() <= 1,
            "path_docs should prune off-screen evicted paths, got {}",
            cache.path_docs_len()
        );
    });

    // Return to A alone -> recovers inline image + full-res lightbox, with zero idle loop.
    workspace.update(&mut visual, |this, cx| {
        this.feed_projection
            .replace_events(single_msg("msg-a-2", "![A](assets/screen-a.png)\n"));
        this.rebuild_event_projection();
        cx.notify();
    });
    visual.run_until_parked();
    let recovered_a = visual
        .debug_bounds("COMPACT_MD_LOCAL_IMAGE assets/screen-a.png")
        .expect("previously evicted Feed image must recover when revisited alone");
    for _ in 0..5 {
        workspace.update(&mut visual, |_, cx| cx.notify());
        visual.run_until_parked();
    }
    workspace.read_with(&visual, |this, _| {
        assert_eq!(
            this.feed_local_images.borrow().read_count,
            3,
            "revisited Feed image must stay stable with zero idle refetch loop"
        );
    });
    visual.simulate_click(recovered_a.center(), Modifiers::default());
    visual.run_until_parked();
    let canvas = workspace.read_with(&visual, |w, _| {
        w.feed_attachments.viewer_canvas_for_test().unwrap()
    });
    assert_eq!(
        canvas.read_with(&visual, |c, _| c.image_dimensions()),
        (2560, 1800)
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // 4. Single oversize entry exceeding max_pixel_bytes stays strictly within budget with zero loop.
    workspace.update(&mut visual, |this, cx| {
        let mut cache = this.feed_local_images.borrow_mut();
        cache.clear_deferring_drops();
        cache.read_count = 0;
        cache.set_budget(4, 1024);
        drop(cache);
        this.flush_feed_image_texture_drops(cx);
        this.feed_projection
            .replace_events(single_msg("msg-oversize", "![A](assets/screen-a.png)\n"));
        this.rebuild_event_projection();
        cx.notify();
    });
    for _ in 0..6 {
        workspace.update(&mut visual, |_, cx| cx.notify());
        visual.run_until_parked();
    }
    workspace.read_with(&visual, |this, _| {
        let cache = this.feed_local_images.borrow();
        assert!(cache.in_flight_is_empty());
        assert_eq!(cache.read_count, 1);
        assert_eq!(cache.total_pixel_bytes(), 0);
        assert!(matches!(
            cache.entry_state("assets/screen-a.png"),
            Some(MarkdownImageEntry::Failed(ImageFailureReason::TooLarge))
        ));
    });
    assert!(visual.debug_bounds("COMPACT_MD_IMAGE").is_none());
    assert!(visual.debug_bounds("COMPACT_MD_IMAGE_CHIP").is_some());
}

#[test]
fn mission_toggle_right_sidebar_keystroke_follows_defaults_custom_rebinds_and_unbound() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = gpui::TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    cx.run_until_parked();

    let default_toggle_key = crate::keymap::binding_strings(
        crate::keymap::entry("toggle-right-sidebar")
            .unwrap()
            .default
            .as_ref()
            .unwrap(),
    )[0]
    .clone();
    let custom_combo = crate::keymap::KeyCombo {
        meta: false,
        ctrl: false,
        alt: true,
        shift: true,
        code: "KeyR".into(),
        label: None,
        shift_optional: false,
    };
    let custom_key = crate::keymap::binding_strings(&custom_combo)[0].clone();
    let custom_label = crate::keymap::format_combo(&custom_combo);
    let custom_overrides =
        crate::keymap::KeymapOverrides::from([("toggle-right-sidebar".into(), Some(custom_combo))]);
    let unbound = crate::keymap::KeymapOverrides::from([("toggle-right-sidebar".into(), None)]);

    let window = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "mission-toggle-right-sidebar-keystrokes".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.route = AppRoute::Mission("test-mission".into());
        root.mission_workspace.update(cx, |workspace, cx| {
            workspace.active = true;
            workspace.mission_id = Some("test-mission".into());
            workspace.mission =
                Some(runner_daemon::ops::mission::mission_get(&core, "test-mission").unwrap());
            workspace.roster =
                runner_daemon::ops::mission::mission_roster(&core, "test-mission").unwrap();
            workspace.sessions =
                runner_daemon::ops::session::session_list(&core, "test-mission").unwrap();
            workspace.rail_open = Some(false);
            workspace
                .composer_input
                .read(cx)
                .focus_handle()
                .focus(window, cx);
        });
        root
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(800.)));
    visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &Default::default(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    visual.run_until_parked();

    // 1. Default keystroke opens/focuses the mission right sidebar and collapses back to composer.
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            ws.rail_is_open(cx) && ws.rail_contains_focus(window, cx)
        })
        .unwrap());
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            !ws.rail_is_open(cx) && ws.composer_input.read(cx).focus_handle().is_focused(window)
        })
        .unwrap());

    // 1b. Focusing the left Roles filter and cycling away via ⌘. (restoring root_focus) keeps
    //     Toggle right sidebar working without extending Mission-only ShowSessions onto root_focus.
    let switch_view_key = crate::keymap::binding_strings(
        crate::keymap::entry("switch-sidebar-view")
            .unwrap()
            .default
            .as_ref()
            .unwrap(),
    )[0]
    .clone();
    let show_sessions_key = crate::keymap::binding_strings(
        crate::keymap::entry("show-sessions")
            .unwrap()
            .default
            .as_ref()
            .unwrap(),
    )[0]
    .clone();
    window
        .update(&mut visual, |root, window, cx| {
            root.switch_to_sidebar_team_view(
                crate::app_settings::SidebarSelection::Roles,
                window,
                cx,
            );
        })
        .unwrap();
    visual.run_until_parked();
    let filter_bounds = visual
        .debug_bounds("SIDEBAR_TEAM_FILTER")
        .expect("Roles sidebar filter on mission route");
    visual.simulate_click(filter_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(
        window
            .read_with(&visual, |root, cx| {
                root.mission_workspace.read(cx).rail_is_open(cx)
            })
            .unwrap(),
        "Toggle right sidebar must work from left Roles filter on mission route"
    );
    // Cycle away from focused Roles filter with ⌘. -> app_shell/switcher.rs restores root_focus.
    visual.simulate_click(filter_bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();
    visual.simulate_keystrokes(&switch_view_key);
    visual.run_until_parked();
    assert!(
        window
            .update(&mut visual, |root, window, _| root
                .root_focus
                .is_focused(window))
            .unwrap(),
        "cycling away from focused Roles filter on mission route must restore root_focus"
    );
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(
        window
            .read_with(&visual, |root, cx| {
                !root.mission_workspace.read(cx).rail_is_open(cx)
            })
            .unwrap(),
        "Toggle right sidebar must work from root_focus after ⌘. on mission route"
    );
    // Mission-only ShowSessions must NOT fire from root_focus outside MissionWorkspace.
    visual.simulate_keystrokes(&show_sessions_key);
    visual.run_until_parked();
    assert!(
        window
            .read_with(&visual, |root, cx| {
                !root.mission_workspace.read(cx).rail_is_open(cx)
            })
            .unwrap(),
        "ShowSessions must stay Mission-scoped and not fire from root_focus"
    );
    window
        .update(&mut visual, |root, window, cx| {
            root.mission_workspace
                .read(cx)
                .composer_input
                .read(cx)
                .focus_handle()
                .focus(window, cx);
        })
        .unwrap();
    visual.run_until_parked();

    // 2. Custom rebind toggles the mission right sidebar and updates the palette shortcut hint.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.keymap_overrides = custom_overrides.clone();
                true
            },
            false,
            cx,
        );
    });
    visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &custom_overrides,
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    visual.run_until_parked();
    visual.simulate_keystrokes(&default_toggle_key);
    visual.run_until_parked();
    assert!(window
        .read_with(&visual, |root, cx| {
            !root.mission_workspace.read(cx).rail_is_open(cx)
        })
        .unwrap());

    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            ws.rail_is_open(cx) && ws.rail_contains_focus(window, cx)
        })
        .unwrap());
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(window
        .update(&mut visual, |root, window, cx| {
            let ws = root.mission_workspace.read(cx);
            !ws.rail_is_open(cx) && ws.composer_input.read(cx).focus_handle().is_focused(window)
        })
        .unwrap());

    window
        .update(&mut visual, |root, window, cx| {
            root.show_command_palette_root(window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        window
            .read_with(&visual, |root, cx| {
                let palette = root.command_palette.read(cx);
                (
                    palette.item_label_for_test("toggle-right-sidebar"),
                    palette.item_shortcut_for_test("toggle-right-sidebar"),
                )
            })
            .unwrap(),
        (
            Some(
                crate::keymap::entry("toggle-right-sidebar")
                    .unwrap()
                    .title()
                    .into()
            ),
            Some(custom_label),
        )
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // 3. Unbound toggle-right-sidebar fires nothing.
    visual.update(|_, cx| {
        crate::keymap::install_bindings(
            cx,
            &unbound,
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        );
    });
    visual.simulate_keystrokes(&default_toggle_key);
    visual.simulate_keystrokes(&custom_key);
    visual.run_until_parked();
    assert!(window
        .read_with(&visual, |root, cx| {
            !root.mission_workspace.read(cx).rail_is_open(cx)
        })
        .unwrap());

    window
        .update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_feed_incremental_duplicates_malformed_status_goal_ids_and_roster_changes() {
    use runner_core::protocol::session::SessionActivityState;
    use runner_core::protocol::status::{
        Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
    };

    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    let base_ts = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    let make =
        |id: &str, secs: i64, from: &str, kind: EventKind, sig: Option<&str>, payload| Event {
            id: id.into(),
            ts: base_ts + chrono::Duration::seconds(secs),
            crew_id: Some("crew".into()),
            mission_id: "mission".into(),
            kind,
            from: from.into(),
            to: Default::default(),
            signal_type: sig.map(runner_daemon::model::SignalType::new),
            payload,
        };
    let obs = |activity: Activity, unread_since: Option<i64>| AgentStatus {
        lifecycle: Lifecycle::Running,
        unread_since,
        observation: AgentObservation {
            activity,
            source: ObservationSource::Hook,
            ..Default::default()
        },
        ..Default::default()
    };

    workspace.update(&mut cx, |this, _| {
        let mut oracle = LocalEventOracle::default();
        let mut mission = attachment_mission();
        mission.goal_override = Some("Ship incremental projections".into());
        this.mission = Some(mission);

        // 1. mission_start triggers full rebuild and adds a synthetic goal ID separate from log IDs.
        let start = make(
            "0001",
            1,
            "system",
            EventKind::Signal,
            Some("mission_start"),
            serde_json::json!({}),
        );
        assert!(this.append_event(start.clone()));
        assert!(oracle.record_append(start));
        assert_feed_projection(this, &oracle.events());
        assert!(this.feed_projection.contains_event_id("0001"));
        assert!(!this.feed_projection.contains_event_id("0001:goal"));
        assert!(this.feed_projection.contains_rendered_id("0001:goal"));

        // A real log event whose ID matches the synthetic goal ID is accepted, not treated as duplicate.
        let goal_id_msg = make(
            "0001:goal",
            2,
            "coder",
            EventKind::Message,
            None,
            serde_json::json!({ "text": "Message with synthetic-looking ID" }),
        );
        assert!(this.append_event(goal_id_msg.clone()));
        assert!(oracle.record_append(goal_id_msg.clone()));
        assert_feed_projection(this, &oracle.events());
        assert!(this.feed_projection.contains_event_id("0001:goal"));

        // 2. Tail messages, inbox_read receipts, answer-copy messages, and stop/reopen dividers fast-path.
        let m2 = make(
            "0002",
            3,
            "coder",
            EventKind::Message,
            None,
            serde_json::json!({ "text": "Grouped follow-up" }),
        );
        let receipt = make(
            "0003",
            4,
            "coder",
            EventKind::Signal,
            Some("inbox_read"),
            serde_json::json!({}),
        );
        let hidden_copy = make(
            "0004",
            5,
            "human",
            EventKind::Message,
            None,
            serde_json::json!({ "text": "yes", "question_id": "q-hidden" }),
        );
        let stopped = make(
            "0005",
            6,
            "system",
            EventKind::Signal,
            Some("mission_stopped"),
            serde_json::json!({}),
        );
        let reopened = make(
            "0006",
            7,
            "system",
            EventKind::Signal,
            Some("mission_reopened"),
            serde_json::json!({}),
        );
        for ev in [m2.clone(), receipt, hidden_copy, stopped, reopened] {
            feed_projection::reset_projection_work_counts();
            assert!(this.append_event(ev.clone()));
            let counts = feed_projection::projection_work_counts();
            assert_eq!(counts.full_rebuilds, 0);
            assert_eq!(counts.status_history_events_scanned, 0);
            assert_eq!(counts.ask_history_blocks_scanned, 0);
            assert!(oracle.record_append(ev));
            assert_feed_projection(this, &oracle.events());
        }
        assert!(matches!(
            &this.feed_projection.feed_blocks[this.feed_projection.feed_blocks.len() - 2..],
            [FeedBlock::Divider(a), FeedBlock::Divider(b)]
                if a.signal_kind() == Some(SignalKind::MissionStopped)
                    && b.signal_kind() == Some(SignalKind::MissionReopened)
        ));

        // 3. Tail session_status updates only its sender, parsing activity & observation independently.
        let obs_coder_1 = obs(Activity::Working, Some(10));
        let obs_coder_2 = obs(Activity::Idle, Some(20));
        let obs_rev = obs(Activity::Working, None);
        let status_steps = [
            (
                make(
                    "0007",
                    8,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "busy", "status": obs_coder_1 }),
                ),
                Some(SessionActivityState::Busy),
                Some(obs_coder_1.clone()),
            ),
            (
                make(
                    "0008",
                    9,
                    "reviewer",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "idle", "status": obs_rev }),
                ),
                Some(SessionActivityState::Busy),
                Some(obs_coder_1.clone()),
            ),
            // Malformed status retains prior valid observation (obs_coder_1) while updating activity to Idle.
            (
                make(
                    "0009",
                    10,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "idle", "status": 12345 }),
                ),
                Some(SessionActivityState::Idle),
                Some(obs_coder_1.clone()),
            ),
            // Malformed activity retains prior valid activity (Idle) while updating observation to obs_coder_2.
            (
                make(
                    "0010",
                    11,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "invalid-state", "status": obs_coder_2 }),
                ),
                Some(SessionActivityState::Idle),
                Some(obs_coder_2.clone()),
            ),
            // Missing both retains both prior valid values.
            (
                make(
                    "0011",
                    12,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({}),
                ),
                Some(SessionActivityState::Idle),
                Some(obs_coder_2.clone()),
            ),
        ];
        for (ev, expected_coder_state, expected_coder_obs) in status_steps {
            feed_projection::reset_projection_work_counts();
            assert!(this.append_event(ev.clone()));
            let counts = feed_projection::projection_work_counts();
            assert_eq!(counts.full_rebuilds, 0);
            assert_eq!(counts.status_history_events_scanned, 0);
            assert_eq!(counts.ask_history_blocks_scanned, 0);
            assert_eq!(counts.status_incremental_events, 1);
            assert_eq!(
                this.feed_projection.session_statuses.get("coder"),
                expected_coder_state.as_ref()
            );
            assert_eq!(
                this.feed_projection.session_observations.get("coder"),
                expected_coder_obs.as_ref()
            );
            assert!(oracle.record_append(ev));
            assert_feed_projection(this, &oracle.events());
        }
        assert_eq!(
            this.feed_projection.session_statuses.get("reviewer"),
            Some(&SessionActivityState::Idle)
        );
        assert_eq!(
            this.feed_projection.session_observations.get("reviewer"),
            Some(&obs_rev)
        );

        // 4. Duplicate local log IDs are ignored BEFORE any mutation (including feed_has_new_messages
        // and session status/observation).
        this.feed_list.pause_following_tail();
        this.feed_has_new_messages = false;
        let dup_status = make(
            "0010",
            99,
            "coder",
            EventKind::Signal,
            Some("session_status"),
            serde_json::json!({ "state": "busy", "status": obs_coder_1 }),
        );
        feed_projection::reset_projection_work_counts();
        assert!(!this.append_event(dup_status.clone()));
        assert!(!this.append_event(m2.clone()));
        let dup_counts = feed_projection::projection_work_counts();
        assert_eq!(dup_counts.full_rebuilds, 0);
        assert_eq!(dup_counts.status_history_events_scanned, 0);
        assert_eq!(dup_counts.ask_history_blocks_scanned, 0);
        assert_eq!(dup_counts.status_incremental_events, 0);
        assert!(!oracle.record_append(dup_status));
        assert!(!oracle.record_append(m2));
        assert!(!this.feed_has_new_messages);
        assert_eq!(
            this.feed_projection.session_statuses.get("coder"),
            Some(&SessionActivityState::Idle)
        );
        assert_eq!(
            this.feed_projection.session_observations.get("coder"),
            Some(&obs_coder_2)
        );
        assert_feed_projection(this, &oracle.events());

        // 5. Roster changes (role_joined / role_removed) and question lifecycle (ask, withdraw, replace)
        // trigger full rebuilds.
        let joined = make(
            "0012",
            13,
            "human",
            EventKind::Signal,
            Some("role_joined"),
            serde_json::json!({ "handle": "worker" }),
        );
        let worker_ask = make(
            "0013",
            14,
            "worker",
            EventKind::Signal,
            Some("ask"),
            serde_json::json!({ "prompt": "Allow worker?", "choices": ["yes", "no"] }),
        );
        let replaced_ask = make(
            "0013a",
            14,
            "worker",
            EventKind::Signal,
            Some("ask"),
            serde_json::json!({
                "prompt": "Updated question?",
                "choices": ["yes", "no"],
                "replaces": "0013",
                "reason": "refined"
            }),
        );
        let withdrawn = make(
            "0013b",
            15,
            "worker",
            EventKind::Signal,
            Some("withdraw_question"),
            serde_json::json!({ "question_id": "0013a", "reason": "no longer needed" }),
        );
        let removed = make(
            "0014",
            15,
            "human",
            EventKind::Signal,
            Some("role_removed"),
            serde_json::json!({ "handle": "worker" }),
        );
        let late_ask = make(
            "0015",
            16,
            "worker",
            EventKind::Signal,
            Some("ask"),
            serde_json::json!({ "prompt": "After removal" }),
        );
        for ev in [joined, worker_ask, replaced_ask, withdrawn, removed, late_ask] {
            feed_projection::reset_projection_work_counts();
            assert!(this.append_event(ev.clone()));
            assert_eq!(feed_projection::projection_work_counts().full_rebuilds, 1);
            assert!(oracle.record_append(ev));
            assert_feed_projection(this, &oracle.events());
        }
        assert_eq!(
            this.feed_projection
                .askers_by_question
                .get("0013")
                .map(String::as_str),
            Some("worker")
        );
        assert!(matches!(
            this.feed_projection.resolved_asks.get("0013"),
            Some(runner_core::model::QuestionOutcome::Replaced { replacement, .. }) if replacement == "0013a"
        ));
        assert!(matches!(
            this.feed_projection.resolved_asks.get("0013a"),
            Some(runner_core::model::QuestionOutcome::Withdrawn { reason }) if reason == "no longer needed"
        ));
        assert!(!this
            .feed_projection
            .askers_by_question
            .contains_key("0015"));

        // 6. Earlier/out-of-order insertion and resync replay merge trigger full rebuild and preserve
        // all previously accepted events in sorted order.
        feed_projection::reset_projection_work_counts();
        let earlier_status = make(
            "0006a",
            7,
            "coder",
            EventKind::Signal,
            Some("session_status"),
            serde_json::json!({ "state": "busy", "status": obs_coder_1 }),
        );
        assert!(this.append_event(earlier_status.clone()));
        assert_eq!(feed_projection::projection_work_counts().full_rebuilds, 1);
        assert!(oracle.record_append(earlier_status));
        // Newer 0009/0010 still win over earlier 0006a after full rebuild.
        assert_eq!(
            this.feed_projection.session_statuses.get("coder"),
            Some(&SessionActivityState::Idle)
        );
        assert_eq!(
            this.feed_projection.session_observations.get("coder"),
            Some(&obs_coder_2)
        );
        assert_feed_projection(this, &oracle.events());

        // Resync replay (prefer_incoming = false) keeps existing events, deduplicates overlap,
        // and merges missed history in sorted order.
        feed_projection::reset_projection_work_counts();
        let replayed_missed = make(
            "0000",
            0,
            "reviewer",
            EventKind::Message,
            None,
            serde_json::json!({ "text": "Missed earliest message" }),
        );
        let resync_page = vec![goal_id_msg, replayed_missed];
        this.feed_projection
            .merge_local_events(resync_page.clone(), false);
        this.rebuild_event_projection();
        assert_eq!(feed_projection::projection_work_counts().full_rebuilds, 1);
        oracle.record_merge(&resync_page, false);
        assert_feed_projection(this, &oracle.events());

        // 7. Initial load replay (prefer_incoming = true) retains live events that arrived
        // before the initial replay finished and deduplicates overlapping IDs in sorted order.
        this.prepare_mission("mission-initial-load".into());
        let mut load_oracle = LocalEventOracle::default();
        let live_overlap = make(
            "0002",
            2,
            "coder",
            EventKind::Message,
            None,
            serde_json::json!({ "text": "Live copy of 0002" }),
        );
        let live_tail = make(
            "0003",
            3,
            "coder",
            EventKind::Message,
            None,
            serde_json::json!({ "text": "Live event arrived during load" }),
        );
        assert!(this.append_event(live_overlap.clone()));
        assert!(load_oracle.record_append(live_overlap));
        assert!(this.append_event(live_tail.clone()));
        assert!(load_oracle.record_append(live_tail));
        assert_feed_projection(this, &load_oracle.events());

        let loaded_page = vec![
            make(
                "0001",
                1,
                "system",
                EventKind::Signal,
                Some("mission_start"),
                serde_json::json!({}),
            ),
            make(
                "0002",
                2,
                "coder",
                EventKind::Message,
                None,
                serde_json::json!({ "text": "Loaded copy of 0002" }),
            ),
        ];
        feed_projection::reset_projection_work_counts();
        this.feed_projection
            .merge_local_events(loaded_page.clone(), true);
        this.rebuild_event_projection();
        assert_eq!(feed_projection::projection_work_counts().full_rebuilds, 1);
        load_oracle.record_merge(&loaded_page, true);
        assert_feed_projection(this, &load_oracle.events());
    });
    host.update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_question_dismiss_and_reopen_remeasures_card_and_preserves_anchor_draft_and_other_choices()
{
    use crate::ui::markdown::Position;
    use gpui::{ListOffset, VisualTestContext};
    use runner_core::model::QuestionOutcome;

    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    let mut oracle = LocalEventOracle::default();
    workspace.update(&mut cx, |this, cx| {
        let mut q1 = signal(
            "ask",
            serde_json::json!({
                "prompt": "Dismiss and reopen me?",
                "choices": ["Approve", "Reject", "Defer"]
            }),
        );
        q1.id = "0000".into();
        let mut q2 = signal(
            "ask",
            serde_json::json!({
                "prompt": "Keep my pending choice",
                "choices": ["yes", "no"]
            }),
        );
        q2.id = "0001".into();
        assert!(this.append_event(q1.clone()));
        assert!(oracle.record_append(q1));
        assert!(this.append_event(q2.clone()));
        assert!(oracle.record_append(q2));
        for idx in 2..40 {
            let mut msg = long_feed_events().remove(idx % 2);
            msg.id = format!("{idx:04}");
            msg.payload["text"] = format!("History message {idx}.\n\nBody paragraph.").into();
            assert!(this.append_event(msg.clone()));
            assert!(oracle.record_append(msg));
        }
        assert_feed_projection(this, &oracle.events());

        // Preserve unrelated composer draft, pending choice on q2, and choice on q1.
        this.composer_input
            .update(cx, |input, cx| input.reset("Keep unrelated draft", cx));
        this.pending_ask_choices
            .insert("0000".into(), "Approve".into());
        this.pending_ask_choices.insert("0001".into(), "no".into());
    });
    host.update(&mut cx, |host, _, cx| {
        host.show_feed = true;
        cx.notify();
    })
    .unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.run_until_parked();

    // Measure pending height of q1 at row 0.
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    let pending_height = workspace.read_with(&visual, |this, _| {
        this.feed_list.bounds_for_item(0).unwrap().size.height
    });

    // Scroll away into history and hold a selection on an earlier message.
    let anchor_row = 12usize;
    let selected_id = workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset {
            item_ix: anchor_row,
            offset_in_item: px(18.),
        });
        let (event_id, _) = this.feed_row_key(anchor_row).unwrap();
        let event_id = event_id.to_owned();
        this.feed_selection = Some(FeedSelection {
            event_id: event_id.clone(),
            anchor: Position { row: 0, offset: 0 },
            head: Position { row: 0, offset: 7 },
        });
        cx.notify();
        event_id
    });
    visual.run_until_parked();
    let anchor_top = workspace.read_with(&visual, |this, _| this.feed_list.logical_scroll_top());
    let anchor_key = workspace.read_with(&visual, |this, _| {
        this.feed_row_key(anchor_top.item_ix)
            .map(|(id, part)| (id.to_owned(), part))
    });

    // 1. Dismiss q1 while scrolled away: clears q1's pending choice, preserves q2's choice,
    // composer draft, feed selection, and scroll anchor.
    workspace.update(&mut visual, |this, cx| {
        let mut dismiss = signal(
            "dismiss_question",
            serde_json::json!({ "question_id": "0000" }),
        );
        dismiss.from = "human".into();
        dismiss.id = "0100".into();
        assert!(this.append_event(dismiss.clone()));
        assert!(oracle.record_append(dismiss));
        assert_feed_projection(this, &oracle.events());
        assert_eq!(
            this.feed_projection.resolved_asks.get("0000"),
            Some(&QuestionOutcome::Dismissed)
        );
        assert!(!this.pending_ask_choices.contains_key("0000"));
        assert_eq!(
            this.pending_ask_choices.get("0001").map(String::as_str),
            Some("no")
        );
        assert_eq!(this.composer_input.read(cx).text(), "Keep unrelated draft");
        assert_eq!(
            this.feed_selection.as_ref().map(|s| s.event_id.as_str()),
            Some(selected_id.as_str())
        );
        let top = this.feed_list.logical_scroll_top();
        assert_eq!(
            this.feed_row_key(top.item_ix)
                .map(|(id, part)| (id.to_owned(), part)),
            anchor_key
        );
        assert_eq!(top.offset_in_item, anchor_top.offset_in_item);
        cx.notify();
    });
    visual.run_until_parked();

    // Scroll to q1 and verify its dismissed height shrank.
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    let dismissed_height = workspace.read_with(&visual, |this, _| {
        this.feed_list.bounds_for_item(0).unwrap().size.height
    });
    assert!(
        dismissed_height < pending_height,
        "dismissed card ({dismissed_height:?}) should be shorter than pending card ({pending_height:?})"
    );

    // Return to history anchor, then reopen q1.
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(anchor_top);
        cx.notify();
    });
    visual.run_until_parked();
    workspace.update(&mut visual, |this, cx| {
        let mut reopen = signal(
            "reopen_question",
            serde_json::json!({ "question_id": "0000" }),
        );
        reopen.from = "human".into();
        reopen.id = "0101".into();
        assert!(this.append_event(reopen.clone()));
        assert!(oracle.record_append(reopen));
        assert_feed_projection(this, &oracle.events());
        assert!(!this.feed_projection.resolved_asks.contains_key("0000"));
        assert_eq!(
            this.pending_ask_choices.get("0001").map(String::as_str),
            Some("no")
        );
        assert_eq!(this.composer_input.read(cx).text(), "Keep unrelated draft");
        assert_eq!(
            this.feed_selection.as_ref().map(|s| s.event_id.as_str()),
            Some(selected_id.as_str())
        );
        let top = this.feed_list.logical_scroll_top();
        assert_eq!(
            this.feed_row_key(top.item_ix)
                .map(|(id, part)| (id.to_owned(), part)),
            anchor_key
        );
        assert_eq!(top.offset_in_item, anchor_top.offset_in_item);
        cx.notify();
    });
    visual.run_until_parked();

    // Scroll back to q1 and verify reopening remeasured the card back to its pending height.
    workspace.update(&mut visual, |this, cx| {
        this.feed_list.scroll_to(ListOffset::default());
        cx.notify();
    });
    visual.run_until_parked();
    let reopened_height = workspace.read_with(&visual, |this, _| {
        this.feed_list.bounds_for_item(0).unwrap().size.height
    });
    assert!(
        reopened_height > dismissed_height,
        "reopened card ({reopened_height:?}) must remeasure taller than dismissed ({dismissed_height:?})"
    );
    assert_eq!(reopened_height, pending_height);

    // 3. Answering the reopened q1 resolves it and still preserves q2's choice.
    workspace.update(&mut visual, |this, cx| {
        let mut answer = signal(
            "respond",
            serde_json::json!({ "question_id": "0000", "choice": "Approve" }),
        );
        answer.from = "human".into();
        answer.id = "0102".into();
        assert!(this.append_event(answer.clone()));
        assert!(oracle.record_append(answer));
        assert_feed_projection(this, &oracle.events());
        assert!(matches!(
            this.feed_projection.resolved_asks.get("0000"),
            Some(QuestionOutcome::Answered { choice, .. }) if choice == "Approve"
        ));
        assert_eq!(
            this.pending_ask_choices.get("0001").map(String::as_str),
            Some("no")
        );
        cx.notify();
    });
    visual.run_until_parked();
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn switching_missions_sharing_a_handle_clears_activity_and_observations_before_and_after_replay() {
    use runner_core::protocol::session::SessionActivityState;
    use runner_core::protocol::status::{
        Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
    };

    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    let make_slot = |id: &str, mission_id: &str, handle: &str| SessionRow {
        live_title: None,
        session: runner_daemon::model::Session {
            id: id.into(),
            mission_id: Some(mission_id.into()),
            role_id: "role".into(),
            slot_id: None,
            cwd: None,
            status: SessionStatus::Running,
            pid: None,
            started_at: None,
            stopped_at: None,
        },
        handle: handle.into(),
        runtime: "codex".into(),
        agent_model: None,
        agent_effort: None,
        role_handle: handle.into(),
        lead: false,
        agent_session_key: None,
        execution_target: Default::default(),
        unsupported_launch_definition_version: None,
    };
    let obs_a = AgentStatus {
        lifecycle: Lifecycle::Running,
        unread_since: Some(42),
        observation: AgentObservation {
            activity: Activity::Working,
            source: ObservationSource::Hook,
            ..Default::default()
        },
        ..Default::default()
    };
    let obs_b = AgentStatus {
        lifecycle: Lifecycle::Running,
        unread_since: None,
        observation: AgentObservation {
            activity: Activity::Idle,
            source: ObservationSource::Hook,
            ..Default::default()
        },
        ..Default::default()
    };

    workspace.update(&mut cx, |this, cx| {
        // Mission A populates both activity and observation for shared handle "coder".
        let mut oracle_a = LocalEventOracle::default();
        this.prepare_mission("mission-a".into());
        this.sessions = vec![make_slot("slot-a", "mission-a", "coder")];
        let mut status_a = signal(
            "session_status",
            serde_json::json!({ "state": "busy", "status": obs_a }),
        );
        status_a.id = "0001".into();
        status_a.mission_id = "mission-a".into();
        status_a.from = "coder".into();
        assert!(this.append_event(status_a.clone()));
        assert!(oracle_a.record_append(status_a));
        assert_feed_projection(this, &oracle_a.events());
        assert_eq!(this.slot_agent_status("slot-a", cx), obs_a);

        // Switch to Mission B sharing handle "coder": both activity and observations clear immediately.
        let mut oracle_b = LocalEventOracle::default();
        this.prepare_mission("mission-b".into());
        assert!(this.feed_projection.session_statuses.is_empty());
        assert!(this.feed_projection.session_observations.is_empty());

        // Even if a tail message arrives for Mission B before replay completes (fast path),
        // neither activity nor observation from Mission A can leak into Mission B.
        this.sessions = vec![make_slot("slot-b", "mission-b", "coder")];
        let mut msg_b = long_feed_events().remove(0);
        msg_b.id = "0010".into();
        msg_b.mission_id = "mission-b".into();
        msg_b.from = "coder".into();
        assert!(this.append_event(msg_b.clone()));
        assert!(oracle_b.record_append(msg_b));
        assert_feed_projection(this, &oracle_b.events());
        assert!(this.feed_projection.session_statuses.is_empty());
        assert!(this.feed_projection.session_observations.is_empty());

        // Without an app-store snapshot, slot_agent_status must NOT see Mission A's observation.
        let before_replay = this.slot_agent_status("slot-b", cx);
        assert_eq!(before_replay.observation.activity, Activity::Unavailable);
        assert_eq!(
            before_replay.observation.source,
            ObservationSource::Unavailable
        );
        assert_eq!(before_replay.unread_since, None);

        // With an app-store snapshot for slot-b, slot_agent_status reflects slot-b's snapshot.
        let live_snapshot = AgentStatus {
            lifecycle: Lifecycle::Running,
            unread_since: Some(99),
            observation: AgentObservation {
                activity: Activity::Ready,
                source: ObservationSource::Hook,
                ..Default::default()
            },
            ..Default::default()
        };
        this.app_store.update(cx, |store, _| {
            store
                .session_statuses
                .insert("slot-b".into(), live_snapshot.clone());
        });
        assert_eq!(this.slot_agent_status("slot-b", cx), live_snapshot);
        this.app_store.update(cx, |store, _| {
            store.session_statuses.remove("slot-b");
        });

        // After Mission B's replay finishes with its own status, live event 0010 is retained
        // alongside replayed 0005 and only Mission B's status applies.
        let mut status_b = signal(
            "session_status",
            serde_json::json!({ "state": "idle", "status": obs_b }),
        );
        status_b.id = "0005".into();
        status_b.mission_id = "mission-b".into();
        status_b.from = "coder".into();
        let replay_b = vec![status_b];
        this.feed_projection
            .merge_local_events(replay_b.clone(), true);
        this.rebuild_event_projection();
        oracle_b.record_merge(&replay_b, true);
        assert_feed_projection(this, &oracle_b.events());
        assert_eq!(
            this.feed_projection.session_statuses.get("coder"),
            Some(&SessionActivityState::Idle)
        );
        assert_eq!(this.slot_agent_status("slot-b", cx), obs_b);
    });
    host.update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn local_tail_appends_scan_zero_historical_status_events_and_ask_blocks_at_100_1000_10000() {
    use runner_core::protocol::status::{
        Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
    };

    let (_temp, mut cx, host, workspace) = mission_workspace_test();
    let base_ts = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    let make =
        |id: String, secs: i64, from: &str, kind: EventKind, sig: Option<&str>, payload| Event {
            id,
            ts: base_ts + chrono::Duration::seconds(secs),
            crew_id: Some("crew".into()),
            mission_id: "mission".into(),
            kind,
            from: from.into(),
            to: Default::default(),
            signal_type: sig.map(runner_daemon::model::SignalType::new),
            payload,
        };
    let obs = |activity: Activity| AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity,
            source: ObservationSource::Hook,
            ..Default::default()
        },
        ..Default::default()
    };

    for base_len in [100usize, 1_000, 10_000] {
        let mut seed = Vec::with_capacity(base_len);
        for i in 0..base_len {
            let id = format!("{i:010}");
            let from = if i % 2 == 0 { "coder" } else { "reviewer" };
            let event = match i % 6 {
                0 => make(
                    id,
                    i as i64,
                    from,
                    EventKind::Message,
                    None,
                    serde_json::json!({ "text": format!("message {i}") }),
                ),
                1 => make(
                    id,
                    i as i64,
                    from,
                    EventKind::Signal,
                    Some("inbox_read"),
                    serde_json::json!({}),
                ),
                2 => make(
                    id,
                    i as i64,
                    from,
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({
                        "state": if i % 2 == 0 { "busy" } else { "idle" },
                        "status": obs(Activity::Working),
                    }),
                ),
                3 => make(
                    id,
                    i as i64,
                    "reviewer",
                    EventKind::Signal,
                    Some("ask"),
                    serde_json::json!({ "prompt": format!("Question {i}?"), "choices": ["yes", "no"] }),
                ),
                4 => make(
                    id,
                    i as i64,
                    "human",
                    EventKind::Signal,
                    Some("respond"),
                    serde_json::json!({ "question_id": format!("{:010}", i - 1), "choice": "yes" }),
                ),
                _ => make(
                    id,
                    i as i64,
                    from,
                    EventKind::Message,
                    None,
                    serde_json::json!({ "text": format!("follow-up {i}") }),
                ),
            };
            seed.push(event);
        }

        let tail_cases = [
            (
                "message",
                make(
                    format!("{base_len:010}"),
                    base_len as i64,
                    "coder",
                    EventKind::Message,
                    None,
                    serde_json::json!({ "text": "one additional tail message" }),
                ),
                0usize,
            ),
            (
                "receipt",
                make(
                    format!("{base_len:010}"),
                    base_len as i64,
                    "coder",
                    EventKind::Signal,
                    Some("inbox_read"),
                    serde_json::json!({}),
                ),
                0usize,
            ),
            (
                "status",
                make(
                    format!("{base_len:010}"),
                    base_len as i64,
                    "coder",
                    EventKind::Signal,
                    Some("session_status"),
                    serde_json::json!({ "state": "idle", "status": obs(Activity::Idle) }),
                ),
                1usize,
            ),
        ];

        for (label, tail_event, expected_incremental_status) in tail_cases {
            let mut expected = seed.clone();
            expected.push(tail_event.clone());
            workspace.update(&mut cx, |this, _| {
                this.feed_projection.reset();
                this.feed_markdown.borrow_mut().clear();
                this.feed_projection.replace_events(seed.clone());
                this.rebuild_event_projection();

                feed_projection::reset_projection_work_counts();
                assert!(this.append_event(tail_event));
                let tail_counts = feed_projection::projection_work_counts();
                assert_eq!(
                    tail_counts.status_history_events_scanned, 0,
                    "N={base_len} tail {label} must examine 0 historical status events"
                );
                assert_eq!(
                    tail_counts.ask_history_blocks_scanned, 0,
                    "N={base_len} tail {label} must examine 0 historical ask blocks"
                );
                assert_eq!(
                    tail_counts.status_incremental_events, expected_incremental_status,
                    "N={base_len} tail {label} incremental status count mismatch"
                );
                assert_eq!(tail_counts.full_rebuilds, 0);
                assert_feed_projection(this, &expected);

                // Batch control on the same N+1 events must scan all events and blocks.
                feed_projection::reset_projection_work_counts();
                this.rebuild_event_projection();
                let batch_counts = feed_projection::projection_work_counts();
                assert_eq!(
                    batch_counts.status_history_events_scanned,
                    base_len + 1,
                    "N={base_len} batch control ({label}) must scan all N+1 events"
                );
                assert!(
                    batch_counts.ask_history_blocks_scanned > 0,
                    "N={base_len} batch control ({label}) must scan nonzero blocks"
                );
                assert_eq!(
                    batch_counts.ask_history_blocks_scanned,
                    this.feed_projection.feed_blocks.len()
                );
                assert_eq!(batch_counts.full_rebuilds, 1);

                eprintln!(
                    "[#1951 work counts] N={base_len} kind={label}: tail(status_history_events={}, ask_history_blocks={}, status_incremental={}) vs batch_control(status_history_events={}, ask_history_blocks={})",
                    tail_counts.status_history_events_scanned,
                    tail_counts.ask_history_blocks_scanned,
                    tail_counts.status_incremental_events,
                    batch_counts.status_history_events_scanned,
                    batch_counts.ask_history_blocks_scanned,
                );
            });
        }
    }

    host.update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
}
