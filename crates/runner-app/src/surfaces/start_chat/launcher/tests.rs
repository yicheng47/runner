use super::*;
use crate::surfaces::start_chat::tests::{modal_harness, project_fixture, ModalHarness};
use runner_core::protocol::model::Runtime;

fn agent() -> RuntimeChoice {
    RuntimeChoice {
        installed_version: None,
        available_version: None,
        min_version: None,
        below_minimum: false,
        name: Runtime::Codex,
        display_name: "Codex".into(),
        command: Some("codex".into()),
        available: true,
        enabled: true,
        default_model: Some("illustrative-default".into()),
        default_effort: Some("high".into()),
        models: Vec::new(),
        efforts: Vec::new(),
        speed: true,
        effort_needs_launch_model: false,
        wsl_distro: None,
    }
}
fn role() -> RoleChoice {
    RoleChoice {
        id: "role".into(),
        handle: "coder".into(),
        display_name: "Bounded role".into(),
        runtime: "codex".into(),
        model: Some("model".into()),
        effort: Some("low".into()),
        codex_speed: None,
        working_dir: Some("/role-directory".into()),
    }
}

struct UpdateFixture {
    inner: runner_daemon::daemon::InProcessTransport,
    starts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl runner_core::protocol::Transport for UpdateFixture {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> runner_core::protocol::ClientResult<runner_core::protocol::Response> {
        if matches!(
            request,
            runner_core::protocol::Request::runtime_task_start { .. }
        ) {
            self.starts
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(runner_core::protocol::Response::runtime_task_start(Err(
                runner_core::protocol::ClientError::msg("scratch updater is offline"),
            )));
        }
        if let runner_core::protocol::Request::session_start_runtime_with_speed { cwd, .. } =
            &request
        {
            let conn = self.inner.0.db.get().unwrap();
            let count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sessions WHERE id LIKE 'updated-chat%'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let id = if count == 0 {
                "updated-chat".to_owned()
            } else {
                format!("updated-chat-{count}")
            };
            conn.execute("INSERT INTO sessions(id, status, agent_runtime, agent_command) VALUES (?1, 'stopped', 'codex', 'codex')", [&id]).unwrap();
            return Ok(
                runner_core::protocol::Response::session_start_runtime_with_speed(Ok(
                    runner_core::protocol::session::StartDirectSessionOutput {
                        session: runner_core::protocol::session::SpawnedSession {
                            id,
                            mission_id: None,
                            role_id: None,
                            handle: "codex".into(),
                            pid: None,
                        },
                        project_id: None,
                        cwd: cwd.clone(),
                    },
                )),
            );
        }
        self.inner.call(request)
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.inner.subscribe()
    }
}

#[test]
fn required_updates_mark_only_agents_and_defer_agent_and_role_launch_intents() {
    for key in [
        EntryKey::Agent("codex".into()),
        EntryKey::Role("role".into()),
    ] {
        let mut catalog = RuntimeCatalogEntry::for_runtime(Runtime::Codex).unwrap();
        catalog.available = true;
        let mut harness = modal_harness(1200., 900., Vec::new(), vec![catalog], ChatMode::Runtime);
        let starts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut page = None;
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.app_store.update(cx, |store, _| {
                store.client =
                    runner_core::protocol::DaemonClient::new(std::sync::Arc::new(UpdateFixture {
                        inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                        starts: starts.clone(),
                    }));
            });
            root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |view, cx| {
                let mut runtime = agent();
                runtime.installed_version = Some("0.147.0".into());
                runtime.min_version = Some("0.149.0".into());
                runtime.available_version = Some("0.167.0".into());
                runtime.below_minimum = true;
                view.runtimes = vec![runtime];
                view.roles = vec![role()];
                cx.notify();
            });
            page = Some(launcher);
        });
        assert!(harness.bounds("LAUNCHER_UPDATE_NEEDED:Codex").is_some());
        assert!(harness
            .bounds("LAUNCHER_UPDATE_NEEDED:Bounded role")
            .is_none());
        assert!(harness.bounds("LAUNCHER_VERSION_NOTICE").is_some());
        let launcher = page.unwrap();
        harness.act(|root, window, cx| {
                launcher.update(cx, |view, _| view.pending = Some(Choice::Chat(key.clone())));
                root.launch_from_launcher(
                    launcher.clone(),
                    LaunchRequest {
                        key: Some(key.clone()),
                        pane: None,
                        scope: ProjectScope::Root,
                        cwd: None,
                        worktree: None,
                        initial_prompt: None,
                    },
                    false,
                    window,
                    cx,
                );
                let target = root.front_page_client(cx).target;
                assert!(!root.launchers.start_pending(&target, root.front_page_layout(), cx));
                assert!(launcher.read(cx).pane.is_none());
                assert!(root.agent_update.is_none());
                let retry = launcher.read(cx).update_retry.as_ref().unwrap();
                assert_eq!(retry.runtime, Runtime::Codex);
                assert!(retry.requested);
                assert!(matches!(&retry.action, UpdateAction::Chat(LaunchRequest { key: Some(saved), .. }) if saved == &key));
                assert_eq!(retry.gate.as_ref().unwrap().min_version, "0.149.0");
                assert!(root.core(cx).session_list_recent_direct().unwrap().is_empty());
            });
        harness.wait(
            |h| {
                h.read_root(|root, cx| {
                    let view = launcher.read(cx);
                    let Some(pane) = &view.pane else { return false };
                    matches!(view.update_retry.as_ref().map(|retry| &retry.action),
                    Some(UpdateAction::Chat(request)) if request.pane.as_ref() == Some(pane))
                        && root.tabs.tabs().iter().any(|tab| tab.id == pane.tab_id)
                        && starts.load(std::sync::atomic::Ordering::Relaxed) == 1
                })
            },
            "version-gated launcher bound to its reserved pane",
        );
        assert_eq!(starts.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}

#[test]
fn non_updatable_gated_launch_offers_open_settings_and_never_starts_target_update() {
    let mut catalog = RuntimeCatalogEntry::for_runtime(Runtime::OpenCode).unwrap();
    catalog.available = false;
    catalog.below_minimum = true;
    catalog.installed_version = Some("1.19.5".into());
    let mut harness = modal_harness(1200., 900., Vec::new(), vec![catalog], ChatMode::Runtime);
    let starts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, _| {
            store.client =
                runner_core::protocol::DaemonClient::new(std::sync::Arc::new(UpdateFixture {
                    inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                    starts: starts.clone(),
                }));
        });
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| {
            let mut runtime = agent();
            runtime.name = Runtime::OpenCode;
            runtime.display_name = "OpenCode v2".into();
            runtime.available = false;
            runtime.installed_version = Some("1.19.5".into());
            runtime.min_version = Some("2.0.0".into());
            runtime.below_minimum = true;
            let mut opencode_role = role();
            opencode_role.runtime = "opencode".into();
            view.runtimes = vec![runtime];
            view.roles = vec![opencode_role];
            cx.notify();
        });
        page = Some(launcher);
    });
    assert!(harness.bounds("LAUNCHER_VERSION_NOTICE").is_none());
    let launcher = page.unwrap();
    harness.act(|root, window, cx| {
        let key = EntryKey::Role("role".into());
        launcher.update(cx, |view, _| view.pending = Some(Choice::Chat(key.clone())));
        root.launch_from_launcher(
            launcher.clone(),
            LaunchRequest {
                key: Some(key),
                pane: None,
                scope: ProjectScope::Root,
                cwd: None,
                worktree: None,
                initial_prompt: None,
            },
            false,
            window,
            cx,
        );
        let retry = launcher.read(cx).update_retry.as_ref().unwrap();
        assert_eq!(retry.runtime, Runtime::OpenCode);
        assert!(!retry.requested);
    });
    assert_eq!(starts.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert!(harness.bounds("LAUNCHER_UPDATE_ACTION").is_none());
    let open_settings = harness
        .bounds("LAUNCHER_OPEN_SETTINGS")
        .expect("expected Open Settings on launcher gate");
    harness
        .visual
        .simulate_click(open_settings.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    assert_eq!(starts.load(std::sync::atomic::Ordering::Relaxed), 0);
    harness.read_root(|root, _| {
        assert_eq!(root.route, crate::AppRoute::Settings);
        assert_eq!(
            root.settings_page.pane,
            crate::surfaces::settings::page::SettingsPane::Agents
        );
    });
}

#[test]
fn antigravity_grok_and_opencode_v2_below_minimum_show_update_needed_and_start_update_on_launch() {
    for (runtime, display_name, installed, min_version) in [
        (Runtime::Antigravity, "Antigravity CLI", "1.5.27", "1.5.28"),
        (Runtime::Grok, "Grok", "1.0.88", "1.0.89"),
        (Runtime::OpenCode, "OpenCode v2", "2.0.29", "2.1.0"),
    ] {
        let mut catalog = RuntimeCatalogEntry::for_runtime(runtime).unwrap();
        catalog.available = true;
        catalog.below_minimum = true;
        catalog.installed_version = Some(installed.into());
        let mut harness = modal_harness(1200., 900., Vec::new(), vec![catalog], ChatMode::Runtime);
        let starts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut page = None;
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.app_store.update(cx, |store, _| {
                store.client =
                    runner_core::protocol::DaemonClient::new(std::sync::Arc::new(UpdateFixture {
                        inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                        starts: starts.clone(),
                    }));
            });
            root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |view, cx| {
                let mut choice = agent();
                choice.name = runtime;
                choice.display_name = display_name.into();
                choice.command = Some(runtime.key().into());
                choice.available = true;
                choice.installed_version = Some(installed.into());
                choice.min_version = Some(min_version.into());
                choice.below_minimum = true;
                view.runtimes = vec![choice];
                view.roles = Vec::new();
                cx.notify();
            });
            page = Some(launcher);
        });
        assert!(
            harness
                .bounds(&format!("LAUNCHER_UPDATE_NEEDED:{display_name}"))
                .is_some(),
            "{runtime:?} {installed} must show Update needed in launcher"
        );
        assert!(
            harness.bounds("LAUNCHER_VERSION_NOTICE").is_some(),
            "{runtime:?} {installed} must show version notice"
        );
        let launcher = page.unwrap();
        let key = EntryKey::Agent(runtime.key().into());
        harness.act(|root, window, cx| {
            launcher.update(cx, |view, _| view.pending = Some(Choice::Chat(key.clone())));
            root.launch_from_launcher(
                launcher.clone(),
                LaunchRequest {
                    key: Some(key.clone()),
                    pane: None,
                    scope: ProjectScope::Root,
                    cwd: None,
                    worktree: None,
                    initial_prompt: None,
                },
                false,
                window,
                cx,
            );
            let retry = launcher.read(cx).update_retry.as_ref().unwrap();
            assert_eq!(retry.runtime, runtime);
            assert!(retry.requested);
            assert_eq!(retry.gate.as_ref().unwrap().installed_version, installed);
            assert_eq!(retry.gate.as_ref().unwrap().min_version, min_version);
        });
        assert_eq!(
            starts.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "{runtime:?} {installed} launch must start its runtime update task"
        );
    }
}

#[test]
fn a_gated_pane_launches_after_success_without_replacing_new_work_or_focus() {
    use runner_core::protocol::{RuntimeUpdateState, RuntimeUpdateTask};
    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut waiting = String::new();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, _| {
            store.client =
                runner_core::protocol::DaemonClient::new(std::sync::Arc::new(UpdateFixture {
                    inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                    starts: Default::default(),
                }));
        });
        let target = root.front_page_client(cx).target;
        root.launchers.reset_page(&target, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, _| {
            let mut runtime = agent();
            runtime.below_minimum = true;
            view.runtimes = vec![runtime];
            view.pending = Some(Choice::Chat(EntryKey::Agent("codex".into())));
        });
        root.launch_from_launcher(
            launcher.clone(),
            LaunchRequest {
                key: Some(EntryKey::Agent("codex".into())),
                pane: None,
                scope: ProjectScope::Root,
                cwd: None,
                worktree: None,
                initial_prompt: None,
            },
            false,
            window,
            cx,
        );
        let view = launcher.read(cx);
        assert!(view.pane.is_none());
        let UpdateAction::Chat(request) = &view.update_retry.as_ref().unwrap().action else {
            panic!("expected a chat reservation");
        };
        waiting = request.pane.as_ref().unwrap().tab_id.clone();
        let target = root.front_page_client(cx).target;
        assert!(!root
            .launchers
            .start_pending(&target, root.front_page_layout(), cx));
        root.open_new_tab_modal(&NewTab, window, cx);
        assert!(root
            .launchers
            .page(&target)
            .is_some_and(|page| page != &launcher));
        assert!(launcher.read(cx).update_retry.is_some());
    });
    let mut focus = None;
    harness.act(|root, window, cx| {
        focus = window.focused(cx);
        assert!(root.launcher_page_visible());
        root.apply_agent_tasks(
            vec![RuntimeUpdateTask {
                install_command: None,
                id: "successful-update".into(),
                runtime: Runtime::Codex,
                kind: runner_core::protocol::RuntimeTaskKind::Update,
                state: RuntimeUpdateState::Succeeded,
                from_version: Some("0.147.0".into()),
                to_version: Some("0.167.0".into()),
                installed_version: Some("0.167.0".into()),
                step: "Done".into(),
                message: None,
                exit_code: Some(0),
                running_sessions: 0,
            }],
            window,
            cx,
        );
    });
    harness.wait(
        |h| {
            h.read_root(|root, _| {
                root.tabs
                    .tabs()
                    .iter()
                    .any(|tab| tab.id == waiting && tab.contains_session("updated-chat"))
            })
        },
        "reserved chat launched in its own tab",
    );
    harness.act(|root, window, cx| {
        assert!(root.launcher_page_visible());
        assert_eq!(window.focused(cx), focus);
        let tab = root
            .tabs
            .tabs()
            .iter()
            .find(|tab| tab.id == waiting)
            .unwrap();
        assert!(tab.contains_session("updated-chat"));
        assert!(root.agent_update.is_none());
    });
}

#[test]
fn shared_update_queues_both_panes_behind_the_tabs_active_start() {
    use runner_core::protocol::{RuntimeUpdateState, RuntimeUpdateTask};
    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut waiting_tab = String::new();
    let mut guard = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, _| {
            store.client =
                runner_core::protocol::DaemonClient::new(std::sync::Arc::new(UpdateFixture {
                    inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                    starts: Default::default(),
                }))
        });
        let target = root.front_page_client(cx).target;
        root.launchers.reset_page(&target, cx);
        root.test_open_empty_tab(window, cx);
        let mut layout = root.tabs.active().unwrap().clone();
        layout.split("p1", SplitOrientation::Row).unwrap();
        root.front_page_client(cx)
            .launcher_layout(&layout, None)
            .unwrap();
        root.reload_tabs(cx).unwrap();
        root.tabs.activate(&layout.id);
        waiting_tab = layout.id.clone();
        for leaf in layout.root.leaves() {
            let pane = PaneKey::new(&layout.id, &leaf.id);
            let launcher = root.render_launcher(Some(pane.clone()), false, window, cx);
            launcher.update(cx, |view, _| {
                let mut runtime = agent();
                runtime.below_minimum = true;
                view.runtimes = vec![runtime];
            });
            root.launch_from_launcher(
                launcher,
                LaunchRequest {
                    key: Some(EntryKey::Agent("codex".into())),
                    pane: Some(pane),
                    scope: ProjectScope::Root,
                    cwd: None,
                    worktree: None,
                    initial_prompt: None,
                },
                false,
                window,
                cx,
            );
        }
        guard = TabStart::begin(
            root.app_store.read(cx).launcher_tabs_pending.clone(),
            format!("local:{}", layout.id),
            layout,
        );
        root.apply_agent_tasks(
            vec![RuntimeUpdateTask {
                install_command: None,
                id: "one-update".into(),
                runtime: Runtime::Codex,
                kind: runner_core::protocol::RuntimeTaskKind::Update,
                state: RuntimeUpdateState::Succeeded,
                from_version: None,
                to_version: None,
                installed_version: Some("0.167.0".into()),
                step: "Done".into(),
                message: None,
                exit_code: Some(0),
                running_sessions: 0,
            }],
            window,
            cx,
        );
        assert!(root
            .core(cx)
            .session_list_recent_direct()
            .unwrap()
            .is_empty());
        assert_eq!(
            root.launchers
                .values()
                .filter(|view| view
                    .read(cx)
                    .update_retry
                    .as_ref()
                    .is_some_and(|retry| retry.ready))
                .count(),
            2
        );
    });
    drop(guard);
    harness.act(|root, window, cx| root.drain_ready_launches(window, cx));
    harness.act(|root, _, cx| {
        let tab = root
            .tabs
            .tabs()
            .iter()
            .find(|tab| tab.id == waiting_tab)
            .unwrap();
        assert_eq!(tab.session_ids().len(), 2);
        assert!(tab.contains_session("updated-chat"));
        assert!(tab.contains_session("updated-chat-1"));
        assert_eq!(root.core(cx).session_list_recent_direct().unwrap().len(), 2);
    });
}

struct DeferredOrigin {
    base: std::sync::Arc<crate::surfaces::remote_client::tests::Fake>,
    core: runner_daemon::AppCore,
    calls: std::sync::atomic::AtomicUsize,
}
impl runner_core::protocol::Transport for DeferredOrigin {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> runner_core::protocol::ClientResult<runner_core::protocol::Response> {
        use runner_core::protocol::{Request, Response};
        use std::sync::atomic::Ordering;
        if matches!(request, Request::runtime_task_start { .. }) {
            let mut task: runner_core::protocol::RuntimeUpdateTask =
                serde_json::from_value(crate::surfaces::remote_client::tests::completed_update())
                    .unwrap();
            task.state = runner_core::protocol::RuntimeUpdateState::Running;
            self.base.emit(
                "runtime/task-changed",
                serde_json::to_value(vec![task.clone()]).unwrap(),
            );
            return Ok(Response::runtime_task_start(Ok(task)));
        }
        if matches!(
            request,
            Request::session_fork { .. } | Request::mission_start_impl_with_size { .. }
        ) {
            let attempt = self.calls.fetch_add(1, Ordering::Relaxed);
            if attempt == 0 {
                let error = crate::surfaces::remote_client::tests::update_gate_error();
                return Ok(match request {
                    Request::session_fork { .. } => Response::session_fork(Err(error)),
                    _ => Response::mission_start_impl_with_size(Err(error)),
                });
            }
            if matches!(request, Request::session_fork { .. }) {
                let conn = self.core.db.get().unwrap();
                conn.execute("INSERT INTO sessions(id, status, agent_runtime, agent_command) VALUES ('forked-origin', 'stopped', 'codex', 'codex')", []).unwrap();
                let layout = PaneLayout::single(Some("forked-origin"), &["forked-origin".into()]);
                runner_daemon::repo::node::create_tab(
                    &conn,
                    None,
                    "Fork result",
                    1,
                    &layout.serialize().unwrap(),
                )
                .unwrap();
                return Ok(Response::session_fork(Ok(
                    runner_core::protocol::session::SpawnedSession {
                        id: "forked-origin".into(),
                        mission_id: None,
                        role_id: None,
                        handle: "codex".into(),
                        pid: None,
                    },
                )));
            }
        }
        self.base.call(request)
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.base.subscribe()
    }
}

#[test]
fn deferred_mission_and_fork_keep_the_saved_host_and_later_work_focused() {
    use crate::surfaces::remote_client::tests as remote_test;
    use std::sync::atomic::Ordering;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for kind in ["mission", "fork"] {
        for switch_host in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = gpui::TestAppContext::single();
            let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
            remote_test::enable_front_page(&fake);
            let core = store.read_with(&cx, |store, _| store.test_core.clone());
            let _ = runner_daemon::ops::onboarding::complete(&core);
            store.update(&mut cx, |store, cx| {
                store.refresh(crate::app_store::StoreRefreshKind::Onboarding, cx);
            });
            let trace = std::sync::Arc::new(DeferredOrigin {
                base: fake.clone(),
                core: core.clone(),
                calls: Default::default(),
            });
            store.update(&mut cx, |store, _| {
                store.client = runner_core::protocol::DaemonClient::new(trace.clone())
            });
            let window = remote_test::add_window(&mut cx, &store, temp.path(), kind);
            window.update(&mut cx, |root, window, cx| {
                    if kind == "mission" {
                        root.open_launcher_page(ProjectScope::Root, Step::Goal(None), false, window, cx);
                        let launcher = root.render_launcher(None, true, window, cx);
                        launcher.update(cx, |view, cx| view.start_mission(window, cx));
                    } else {
                        core.db.get().unwrap().execute("INSERT INTO sessions(id, status, agent_runtime, agent_command, agent_session_key) VALUES ('origin', 'stopped', 'codex', 'codex', 'key')", []).unwrap();
                        let mut layout = PaneLayout::single(Some("origin"), &["origin".into()]);
                        layout.id = runner_core::event_log::UlidGen::new().next().unwrap();
                        root.front_page_client(cx).launcher_layout(&layout, None).unwrap();
                        root.refresh_sessions(cx);
                        root.reload_tabs(cx).unwrap();
                        root.tabs.activate_session("origin");
                        root.set_route(AppRoute::Chat, cx);
                        root.fork_chat("origin", window, cx);
                        root.confirm_fork_chat(window, cx);
                    }
                }).unwrap();
            cx.run_until_parked();
            assert_eq!(
                trace.calls.load(Ordering::Relaxed),
                1,
                "{kind}: original request reaches the local gate"
            );
            let mut visual = gpui::VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();
            let update = visual
                .debug_bounds("LAUNCHER_UPDATE_ACTION")
                .expect("refused origin has recovery action");
            visual.simulate_click(update.center(), Default::default());
            visual.run_until_parked();
            window
                .update(&mut visual, |root, window, cx| {
                    if switch_host {
                        remote_test::choose_host(root, window, cx);
                    } else {
                        root.open_new_tab_modal(&NewTab, window, cx);
                    }
                })
                .unwrap();
            visual.run_until_parked();
            if !switch_host {
                let (visible, waiting, old_query, old_goal) = window
                    .read_with(&visual, |root, cx| {
                        let target = root.front_page_client(cx).target;
                        let visible = root.launchers.page(&target).unwrap().clone();
                        let waiting = root
                            .launchers
                            .iter()
                            .find(|(key, _)| key.starts_with("update-wait:"))
                            .unwrap()
                            .1
                            .clone();
                        let old_query = waiting.read(cx).query.read(cx).text().to_owned();
                        let old_goal = waiting.read(cx).goal.read(cx).text().to_owned();
                        (visible, waiting, old_query, old_goal)
                    })
                    .unwrap();
                window
                    .update(&mut visual, |root, window, cx| {
                        root.open_this_computer_settings(Some("agents"), window, cx)
                    })
                    .unwrap();
                visual.run_until_parked();
                window
                    .update(&mut visual, |root, window, cx| {
                        root.leave_settings(window, cx)
                    })
                    .unwrap();
                visual.run_until_parked();
                window
                    .update(&mut visual, |root, window, cx| {
                        let target = root.front_page_client(cx).target;
                        assert_eq!(root.launchers.page(&target), Some(&visible));
                        assert!(visible
                            .read(cx)
                            .query
                            .read(cx)
                            .focus_handle()
                            .is_focused(window));
                    })
                    .unwrap();
                visual.simulate_keystrokes("v i s i b l e");
                visual.run_until_parked();
                window
                    .read_with(&visual, |_, cx| {
                        assert_eq!(visible.read(cx).query.read(cx).text(), "visible");
                        assert_eq!(waiting.read(cx).query.read(cx).text(), old_query);
                        assert_eq!(waiting.read(cx).goal.read(cx).text(), old_goal);
                    })
                    .unwrap();
            }
            let mut before = None;
            window
                .update(&mut visual, |root, window, cx| {
                    before = Some((
                        root.front_page_client(cx).target,
                        root.route.clone(),
                        window.focused(cx),
                    ));
                    let task = serde_json::from_value(remote_test::completed_update()).unwrap();
                    root.apply_agent_tasks(vec![task], window, cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(
                trace.calls.load(Ordering::Relaxed),
                2,
                "{kind} retried exactly once"
            );
            assert_eq!(
                fake.request_count(if kind == "mission" {
                    "startMission"
                } else {
                    "fork"
                }),
                0,
                "a local request must never be sent to the selected host"
            );
            window
                .read_with(&visual, |root, cx| {
                    let (target, route, _) = before.as_ref().unwrap();
                    assert_eq!(&root.front_page_client(cx).target, target);
                    assert_eq!(&root.route, route);
                })
                .unwrap();
            window
                .update(&mut visual, |_, window, cx| {
                    assert_eq!(window.focused(cx), before.as_ref().unwrap().2)
                })
                .unwrap();
            if kind == "mission" {
                assert_eq!(
                    runner_daemon::ops::mission::mission_list(&core, None)
                        .unwrap()
                        .len(),
                    1
                );
            } else {
                assert!(runner_daemon::repo::session::get_row(
                    &core.db.get().unwrap(),
                    "forked-origin"
                )
                .unwrap()
                .is_some());
            }
        }
    }
}

#[test]
fn optional_updates_only_tag_the_agent_row_and_keep_the_launcher_available() {
    for (runtime, display_name, command, installed, available) in [
        (Runtime::Codex, "Codex", "codex", "0.166.0", "0.167.0"),
        (
            Runtime::Antigravity,
            "Antigravity CLI",
            "agy",
            "1.5.28",
            "1.6.1",
        ),
    ] {
        let mut catalog = RuntimeCatalogEntry::for_runtime(runtime).unwrap();
        catalog.available = true;
        let mut harness = modal_harness(1200., 900., Vec::new(), vec![catalog], ChatMode::Runtime);
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |view, cx| {
                let mut choice = agent();
                choice.name = runtime;
                choice.display_name = display_name.into();
                choice.command = Some(command.into());
                choice.installed_version = Some(installed.into());
                choice.available_version = Some(available.into());
                let mut agent_role = role();
                agent_role.runtime = runtime.key().into();
                view.runtimes = vec![choice];
                view.roles = vec![agent_role];
                assert!(view.update_retry.is_none());
                let (rows, _) = view.rows(cx);
                assert!(rows
                    .iter()
                    .filter(|row| matches!(row.choice, Choice::Chat(_)))
                    .all(|row| !row.unavailable));
                cx.notify();
            });
        });
        assert!(harness
            .bounds(&format!("LAUNCHER_OPTIONAL_UPDATE:{runtime}"))
            .is_some());
        assert!(harness
            .bounds("LAUNCHER_UPDATE_NEEDED:Bounded role")
            .is_none());
        assert!(harness.bounds("LAUNCHER_VERSION_NOTICE").is_none());
        harness.read_root(|root, _| assert!(root.agent_update.is_none()));
    }
}

#[test]
fn requests_have_no_form_overrides_and_directory_change_wins_over_role_directory() {
    for key in [
        EntryKey::Agent("codex".into()),
        EntryKey::Role("role".into()),
    ] {
        let request = launcher_input(
            &key,
            Some("project".into()),
            Some("/shown".into()),
            None,
            (90, 30),
            None,
        );
        assert_eq!(request.project.as_deref(), Some("project"));
        assert_eq!(request.cwd.as_deref(), Some("/shown"));
        assert!(request.model.is_none() && request.effort.is_none() && request.speed.is_none());
        assert_eq!(request.runtime.is_some(), matches!(key, EntryKey::Agent(_)));
        assert_eq!(request.role.is_some(), matches!(key, EntryKey::Role(_)));
    }
    let mut role = role();
    assert_eq!(
        launcher_directory(Some(&role), Some("/shown".into()), false).as_deref(),
        Some("/role-directory")
    );
    assert_eq!(
        launcher_directory(Some(&role), Some("/changed".into()), true).as_deref(),
        Some("/changed")
    );
    role.working_dir = None;
    assert_eq!(
        launcher_directory(Some(&role), Some("/shown".into()), false).as_deref(),
        Some("/shown")
    );
}

#[test]
fn recency_identity_ignores_connection_generation_but_separates_computers() {
    let remote = |computer: &str, generation| FrontPageTarget::Remote {
        computer: computer.into(),
        fingerprint: computer.into(),
        generation,
    };
    assert_eq!(computer_key(&remote("a", 1)), "remote:a");
    assert_eq!(computer_key(&remote("a", 1)), computer_key(&remote("a", 2)));
    assert_ne!(computer_key(&remote("a", 1)), computer_key(&remote("b", 1)));
    assert_ne!(
        computer_key(&FrontPageTarget::Local),
        computer_key(&remote("a", 1))
    );
}

fn row_scope(harness: &ModalHarness) -> Option<ProjectScope> {
    harness.read_root(|root, cx| root.front_page_sidebar().read(cx).launcher_row_scope(cx))
}

fn assert_row_under(harness: &mut ModalHarness, project: &str) {
    assert_eq!(
        row_scope(harness),
        Some(ProjectScope::Project(project.to_owned()))
    );
    let row = harness
        .bounds("SIDEBAR_LAUNCHER_TAB")
        .expect("launcher row");
    let header = harness
        .bounds(&format!("SIDEBAR_PROJECT:{project}"))
        .expect("project header");
    assert!(row.origin.y > header.origin.y);
    assert!(row.origin.y < header.origin.y + px(48.));
}

fn assert_row_in_recents(harness: &mut ModalHarness) {
    assert_eq!(row_scope(harness), Some(ProjectScope::Root));
    let row = harness
        .bounds("SIDEBAR_LAUNCHER_TAB")
        .expect("launcher row");
    let header = harness
        .bounds("SIDEBAR_SECTION:RECENTS")
        .expect("Recents header");
    assert!(row.origin.y > header.origin.y);
}

/// The project the page's picker shows, and whether it is locked there.
fn page_picker(harness: &mut ModalHarness) -> (ProjectScope, bool) {
    let mut picker = None;
    harness.act(|root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        let launcher = launcher.read(cx);
        let select = launcher.project.select();
        let select = select.read(cx);
        assert_eq!(
            select.value(),
            launcher.scope().project_id().unwrap_or_default()
        );
        picker = Some((launcher.scope(), select.is_disabled()));
    });
    picker.unwrap()
}

fn page_directory(harness: &mut ModalHarness) -> String {
    let mut directory = String::new();
    harness.act(|root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        directory = launcher.read(cx).cwd.read(cx).text().to_owned();
    });
    directory
}

fn open_tab_in(harness: &mut ModalHarness, project: Option<&str>) -> String {
    let project = project.map(str::to_owned);
    let mut tab = String::new();
    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        let mut layout = PaneLayout::single(None, &[]);
        layout.id = runner_core::event_log::UlidGen::new().next().unwrap();
        root.front_page_client(cx)
            .launcher_layout(&layout, project.clone())
            .unwrap();
        root.reload_tabs(cx).unwrap();
        root.tabs.activate(&layout.id);
        root.set_route(AppRoute::Chat, cx);
        root.sync_active_project_from_active_tab(cx);
        assert_eq!(root.active_project_id(cx), project);
        tab = layout.id;
    });
    tab
}

fn open_plus(harness: &mut ModalHarness, scope: ProjectScope) {
    harness.act(move |root, window, cx| {
        root.front_page_sidebar().update(cx, |sidebar, cx| {
            sidebar.open_launcher_in(scope, window, cx);
        });
    });
}

/// Saved chats or terminals, each in a tab of its own, the last one viewed.
fn saved_tabs(harness: &mut ModalHarness, sessions: &[(&str, &str)]) -> Vec<String> {
    let mut tabs = Vec::new();
    harness.act(|root, _, cx| {
            root.start_chat_modal = None;
            let core = root.app_store.read(cx).test_core.clone();
            let conn = core.db.get().unwrap();
            for (position, (session, runtime)) in sessions.iter().enumerate() {
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command) VALUES (?1, 'stopped', ?2, ?2)",
                    [session, runtime],
                )
                .unwrap();
                let layout = PaneLayout::single(Some(session), &[(*session).into()]);
                tabs.push(
                    runner_daemon::repo::node::create_tab(
                        &conn,
                        None,
                        session,
                        position as i64,
                        &layout.serialize().unwrap(),
                    )
                    .unwrap()
                    .id,
                );
            }
            drop(conn);
            root.app_store.update(cx, |store, cx| {
                store.refresh_sessions(cx);
                store.refresh_nodes(cx).unwrap();
            });
            root.reload_tabs(cx).unwrap();
            root.tabs.activate(tabs.last().unwrap());
            root.set_route(AppRoute::Chat, cx);
        });
    tabs
}

/// Another window with `session` on screen.
fn open_in_second_window(harness: &mut ModalHarness, session: &str) {
    let session = session.to_owned();
    harness.act(move |root, _, cx| {
        let core = root.core(cx);
        core.window_register("second").unwrap();
        core.report_subjects(
            "second",
            vec![runner_core::protocol::window::Subject::DirectChat(session)],
            None,
        )
        .unwrap();
    });
}

fn assert_landed_on(harness: &mut ModalHarness, tab: &str, session: &str) {
    let (tab, session) = (tab.to_owned(), session.to_owned());
    harness.act(move |root, window, _| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(root.tabs.active_tab_id(), Some(tab.as_str()));
        assert!(!root.launcher_page_visible());
        assert!(root.chat_focus.is_focused(window));
        assert_eq!(
            root.navigation.runtime_navigation_history.last(),
            Some(&RuntimeLocation::Chat(session))
        );
    });
}

#[test]
fn new_chat_entries_show_a_page_without_saving_a_tab() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_new_tab_modal(&NewTab, window, cx);
        root.open_new_tab_modal(&NewTab, window, cx);
        assert_eq!(root.route, AppRoute::Launcher);
        assert!(root.tabs.tabs().is_empty());
        assert!(root
            .core(cx)
            .node_list()
            .unwrap()
            .iter()
            .all(|node| node.node_type != runner_core::protocol::node::NodeType::Tab));
        root.open_sidebar_chat_modal(ProjectScope::Project(projects[0].id.clone()), window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        assert_eq!(
            launcher.read(cx).scope(),
            ProjectScope::Project(projects[0].id.clone())
        );
        assert_eq!(
            launcher.read(cx).cwd.read(cx).text(),
            projects[0].cwd.as_deref().unwrap()
        );
        assert!(root.tabs.tabs().is_empty());
    });
}

fn update_settings(
    harness: &mut ModalHarness,
    update: impl FnOnce(&mut AppSettings) -> bool + 'static,
) {
    harness.act(move |root, _, cx| {
        root.app_store
            .update(cx, |store, cx| store.update_settings(update, false, cx));
    });
}

#[test]
fn launcher_page_row_stays_where_the_page_opened_and_plus_reveals_it() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let (alpha, beta) = (projects[0].id.clone(), projects[1].id.clone());
    let (alpha_path, beta_path) = (
        projects[0].cwd.clone().unwrap(),
        projects[1].cwd.clone().unwrap(),
    );
    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        let nodes = root.core(cx).node_list().unwrap();
        root.app_store.update(cx, |store, cx| {
            store.nodes = nodes;
            cx.notify();
        });
    });
    let collapsed = beta.clone();
    update_settings(&mut harness, move |settings| {
        settings.sidebar_collapsed_projects.insert(collapsed)
    });

    // Opening the page under a collapsed project leaves it collapsed, so
    // there is no row and New tab keeps the selection.
    let scope = ProjectScope::Project(beta.clone());
    harness.act(move |root, window, cx| root.open_sidebar_chat_modal(scope, window, cx));
    assert_eq!(row_scope(&harness), None);
    assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_none());

    // + on a collapsed project expands it, so the row is visible.
    open_plus(&mut harness, ProjectScope::Project(beta.clone()));
    assert_row_under(&mut harness, &beta);

    // + on another project moves the row while the page already shows.
    open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
    assert_row_under(&mut harness, &alpha);

    // Neither the locked picker nor a folder in another project moves it.
    let (chosen, folder) = (beta.clone(), beta_path.clone());
    harness.act(move |root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            launcher.choose_project(&chosen, cx);
            launcher.project.picked(&folder, cx);
        });
    });
    assert_row_under(&mut harness, &alpha);
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(alpha.clone()), true)
    );

    // ⌘N puts it in Recents, where the free picker and folder don't move it.
    harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
    assert_row_in_recents(&mut harness);
    let chosen = beta.clone();
    harness.act(move |root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            let picker = launcher.project.select();
            picker.update(cx, |select, cx| select.set_value(chosen.clone(), cx));
            launcher.choose_project(&chosen, cx);
        });
    });
    assert_row_in_recents(&mut harness);
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(beta.clone()), false)
    );
    harness.act(move |root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| launcher.project.picked(&alpha_path, cx));
    });
    assert_row_in_recents(&mut harness);
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(alpha.clone()), false)
    );

    // + on Recents is the same, from a page locked to a project too.
    open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
    open_plus(&mut harness, ProjectScope::Root);
    assert_row_in_recents(&mut harness);
    assert_eq!(page_picker(&mut harness), (ProjectScope::Root, false));

    // With nowhere to draw it, the header New tab button keeps the selection.
    update_settings(&mut harness, |settings| {
        settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ))
    });
    assert_eq!(row_scope(&harness), None);
    assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_none());
    assert_eq!(
        crate::theme_snapshot::recorded_border("SIDEBAR_NEW_TAB_BORDER"),
        Some(theme::chrome_selected_border())
    );
    update_settings(&mut harness, |settings| {
        settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Projects,
            ))
    });

    // Leaving the page removes it.
    harness.act(|root, window, cx| root.open_role_detail("role".into(), window, cx));
    assert_eq!(row_scope(&harness), None);
    assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_none());
}

#[test]
fn new_tab_entries_use_the_recent_tabs_project_and_mission_entries_keep_the_active_one() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let alpha = projects[0].id.clone();
    for entry in [
        "shortcut",
        "sidebar row",
        "recents plus",
        "shortcut on a locked page",
    ] {
        open_tab_in(&mut harness, Some(&alpha));
        let default_directory =
            harness.read_root(|root, cx| local_default_directory(root.settings(cx)).unwrap());
        match entry {
            "shortcut" => {
                harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
            }
            "sidebar row" => {
                let button = harness.bounds("SIDEBAR_NEW_TAB").unwrap();
                harness
                    .visual
                    .simulate_click(button.center(), gpui::Modifiers::default());
                harness.visual.run_until_parked();
            }
            "recents plus" => open_plus(&mut harness, ProjectScope::Root),
            _ => {
                open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
                assert_row_under(&mut harness, &alpha);
                assert_eq!(
                    page_picker(&mut harness),
                    (ProjectScope::Project(alpha.clone()), true)
                );
                assert_eq!(
                    page_directory(&mut harness),
                    projects[0].cwd.as_deref().unwrap()
                );
                harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
            }
        }
        harness.read_root(|root, _| assert_eq!(root.route, AppRoute::Launcher, "{entry}"));
        assert_row_in_recents(&mut harness);
        let project = (entry != "recents plus").then(|| alpha.clone());
        assert_eq!(
            page_picker(&mut harness),
            (ProjectScope::or_root(project.clone()), false),
            "{entry}"
        );
        assert_eq!(
            page_directory(&mut harness),
            if project.is_some() {
                projects[0].cwd.clone().unwrap()
            } else {
                default_directory
            },
            "{entry}"
        );
        harness.read_root(|root, cx| assert_eq!(root.active_project_id(cx), None));
    }

    // ⇧⌘M keeps the project the tab is in, still editable, with the row in
    // Recents.
    open_tab_in(&mut harness, Some(&alpha));
    harness.act(|root, window, cx| root.new_mission_action(&NewMission, window, cx));
    harness.read_root(|root, _| assert_eq!(root.route, AppRoute::Launcher));
    assert_row_in_recents(&mut harness);
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(alpha.clone()), false)
    );

    // So do it and a crew start from a page a project's + locked, keeping
    // the page's folder and where it closes back to.
    for crew in [None, Some("crew")] {
        let tab = open_tab_in(&mut harness, Some(&alpha));
        open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
        assert_row_under(&mut harness, &alpha);
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().to_string_lossy().into_owned();
        let changed = folder.clone();
        harness.act(move |root, window, cx| {
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |launcher, cx| {
                launcher.project.picked(&changed, cx);
                launcher
                    .cwd
                    .update(cx, |cwd, cx| cwd.reset(changed.clone(), cx));
            });
        });
        let scope = ProjectScope::Project(alpha.clone());
        harness.act(move |root, window, cx| {
            root.open_mission_launcher(crew.map(str::to_owned), scope, window, cx);
        });
        assert_row_in_recents(&mut harness);
        assert_eq!(
            page_picker(&mut harness),
            (ProjectScope::Project(alpha.clone()), false)
        );
        assert_eq!(page_directory(&mut harness), folder);
        harness.act(close_tab);
        harness.read_root(|root, _| {
            assert_eq!(root.route, AppRoute::Chat);
            assert_eq!(root.tabs.active_tab_id(), Some(tab.as_str()));
        });
    }

    // The page's own Mission row is not an entry: the lock stays.
    open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
    harness.act(|root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            launcher.start(Choice::Mission, false, window, cx);
        });
    });
    assert_row_under(&mut harness, &alpha);
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(alpha), true)
    );
}

#[test]
fn new_tab_uses_the_opening_tab_instead_of_the_pickers_project_and_falls_back_if_gone() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let alpha = projects[0].id.clone();
    let beta = projects[1].id.clone();
    let fallback = open_tab_in(&mut harness, Some(&beta));
    let opening = open_tab_in(&mut harness, Some(&alpha));
    harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
    let chosen = beta.clone();
    harness.act(move |root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| launcher.choose_project(&chosen, cx));
        root.open_new_tab_modal(&NewTab, window, cx);
    });
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(alpha), false)
    );
    assert_eq!(
        page_directory(&mut harness),
        projects[0].cwd.as_deref().unwrap()
    );
    harness.act(move |root, window, cx| {
        root.front_page_client(cx)
            .archive(runner_core::companion::ActionTarget {
                kind: runner_core::companion::ActionKind::Tab,
                id: opening,
            })
            .unwrap();
        root.reload_tabs(cx).unwrap();
        assert_eq!(root.recently_viewed_tab_id(cx), Some(fallback));
        root.open_new_tab_modal(&NewTab, window, cx);
    });
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(beta), false)
    );
    assert_eq!(
        page_directory(&mut harness),
        projects[1].cwd.as_deref().unwrap()
    );

    open_tab_in(&mut harness, None);
    harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
    assert_eq!(page_picker(&mut harness), (ProjectScope::Root, false));
    assert_row_in_recents(&mut harness);
}

#[test]
fn a_preselected_project_keeps_sidebar_selection_in_recents_when_the_row_is_hidden() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let alpha = project_fixture(&mut harness)[0].id.clone();
    for active_only in [false, true] {
        open_tab_in(&mut harness, Some(&alpha));
        let collapsed = alpha.clone();
        update_settings(&mut harness, move |settings| {
            settings.sidebar_chats_open = active_only;
            settings
                .sidebar
                .select(crate::app_settings::SidebarSelection::View(
                    if active_only {
                        crate::app_settings::PresetKind::Active
                    } else {
                        crate::app_settings::PresetKind::Projects
                    },
                ));
            settings.sidebar_collapsed_projects.insert(collapsed);
            true
        });
        harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
        assert_eq!(
            page_picker(&mut harness),
            (ProjectScope::Project(alpha.clone()), false)
        );
        assert_eq!(row_scope(&harness), None);
        assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_none());
        harness.read_root(|root, cx| {
            assert_eq!(root.active_project_id(cx), None);
            assert!(root
                .settings(cx)
                .sidebar_collapsed_projects
                .contains(&alpha));
        });
    }
}

#[test]
fn closing_the_project_picker_returns_focus_to_search_and_arrows_move_launcher_rows() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    project_fixture(&mut harness);
    open_tab_in(&mut harness, None);
    harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
    for close in ["mouse", "keyboard", "escape"] {
        let picker = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
        harness
            .visual
            .simulate_click(picker.center(), Default::default());
        harness.visual.run_until_parked();
        match close {
            "mouse" => {
                let option = harness.bounds("STYLED_SELECT_OPTION_1").unwrap();
                harness
                    .visual
                    .simulate_click(option.center(), Default::default());
            }
            "keyboard" => harness.visual.simulate_keystrokes("home down enter"),
            _ => harness.visual.simulate_keystrokes("escape"),
        }
        harness.visual.run_until_parked();
        let mut selected = 0;
        harness.act(|root, window, cx| {
            let launcher = root.render_launcher(None, true, window, cx);
            assert!(
                launcher
                    .read(cx)
                    .query
                    .read(cx)
                    .focus_handle()
                    .is_focused(window),
                "{close}"
            );
            selected = launcher.read(cx).selected;
        });
        harness.visual.simulate_keystrokes("down");
        harness.visual.run_until_parked();
        harness.act(|root, window, cx| {
            let launcher = root.render_launcher(None, true, window, cx);
            assert_ne!(launcher.read(cx).selected, selected, "{close}");
        });
    }
}

#[test]
fn page_close_row_close_and_close_tab_return_to_where_the_launcher_page_opened() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);

    // The window's empty state has nothing behind it: no ×, and ⌘W keeps it.
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_new_tab_modal(&NewTab, window, cx);
    });
    assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_some());
    assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB_CLOSE").is_none());
    assert!(harness.bounds("LAUNCHER_PAGE_CLOSE").is_none());
    harness.act(close_tab);
    assert!(harness.read_root(|root, _| root.launcher_page_visible()));

    let mut previous = String::new();
    harness.act(|root, window, cx| {
        root.test_open_empty_tab(window, cx);
        previous = root.tabs.active_tab_id().unwrap().to_owned();
        root.open_new_tab_modal(&NewTab, window, cx);
    });

    // The page's × sits in its top-right corner, and the row's does the same.
    for selector in ["LAUNCHER_PAGE_CLOSE", "SIDEBAR_LAUNCHER_TAB_CLOSE"] {
        let close = harness.bounds(selector).expect("close button");
        if selector == "LAUNCHER_PAGE_CLOSE" {
            let page = harness.bounds("LAUNCHER_PAGE").expect("launcher page");
            assert!(close.right() <= page.right());
            assert!(page.right() - close.right() < px(16.));
            assert!(close.top() - page.top() < px(16.));
        }
        harness
            .visual
            .simulate_click(close.center(), gpui::Modifiers::default());
        harness.visual.run_until_parked();
        harness.read_root(|root, _| {
            assert_eq!(root.route, AppRoute::Chat);
            assert_eq!(root.tabs.active_tab_id(), Some(previous.as_str()));
        });
        assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_none());
        assert!(harness.bounds("LAUNCHER_PAGE_CLOSE").is_none());
        harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
    }
    harness.act(close_tab);

    harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
    harness.act(close_tab);
    harness.read_root(|root, _| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(root.tabs.active_tab_id(), Some(previous.as_str()));
        assert_eq!(root.tabs.tabs().len(), 1);
    });

    // ⌘W from the goal step closes the page too, and returns to a page.
    harness.act(|root, window, cx| {
        root.open_crew_editor("crew".into(), window, cx);
        root.open_launcher_page(ProjectScope::Root, Step::Goal(None), false, window, cx);
    });
    harness.act(close_tab);
    harness.read_root(|root, _| assert_eq!(root.route, AppRoute::CrewEditor("crew".into())));
}

#[test]
fn closing_the_active_tab_lands_on_the_last_viewed_tab_with_no_launcher_between() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let tabs = saved_tabs(
        &mut harness,
        &[("first-chat", "codex"), ("viewed-chat", "codex")],
    );
    let close_active_empty_tab = |harness: &mut ModalHarness| {
        harness.act(|root, window, cx| {
            root.test_open_empty_tab(window, cx);
            root.navigation.tab_landed_at = None;
        });
        harness.act(close_tab);
        harness.read_root(|root, _| assert_eq!(root.tabs.tabs().len(), 2));
    };

    close_active_empty_tab(&mut harness);
    assert_landed_on(&mut harness, &tabs[1], "viewed-chat");
    assert!(harness.bounds("LAUNCHER_PAGE").is_none());
    assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_none());

    // The tab in another window is passed over, though this window is the
    // more recently focused and would keep the chat.
    open_in_second_window(&mut harness, "viewed-chat");
    close_active_empty_tab(&mut harness);
    assert_landed_on(&mut harness, &tabs[0], "first-chat");

    // With every tab open elsewhere, the last viewed wins.
    harness.act(|root, window, cx| {
        root.tabs.activate(&tabs[1]);
        root.ensure_active_tab_attached(window, cx).unwrap();
        root.settle_active_tab(window, cx);
        root.core(cx).window_register("third").unwrap();
        root.core(cx)
            .report_subjects(
                "third",
                vec![runner_core::protocol::window::Subject::DirectChat(
                    "first-chat".into(),
                )],
                None,
            )
            .unwrap();
    });
    close_active_empty_tab(&mut harness);
    assert_landed_on(&mut harness, &tabs[1], "viewed-chat");
    harness.act(|root, _, cx| {
        for window in ["second", "third"] {
            root.core(cx)
                .report_subjects(window, Vec::new(), None)
                .unwrap();
        }
    });

    // With no tab in the navigation history, it lands on the first tab.
    harness.act(|root, window, cx| {
        root.test_open_empty_tab(window, cx);
        root.navigation.tab_landed_at = None;
        root.navigation.runtime_navigation_history.clear();
        root.navigation.runtime_navigation_index = None;
    });
    harness.act(close_tab);
    assert_landed_on(&mut harness, &tabs[0], "first-chat");
}

#[test]
fn archiving_a_mission_on_screen_lands_on_the_last_viewed_tab() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let tabs = saved_tabs(
        &mut harness,
        &[("first-chat", "codex"), ("viewed-chat", "codex")],
    );
    harness.act(|root, window, cx| {
        root.set_route(AppRoute::Mission("mission".into()), cx);
        root.tabs.activate(&tabs[0]);
        root.leave_archived_mission("mission", Some(false), true, window, cx);
    });
    assert_landed_on(&mut harness, &tabs[1], "viewed-chat");
    harness.read_root(|root, _| assert!(root.tab_close_guarded()));
}

#[test]
fn with_no_tab_left_the_launcher_is_recents_with_no_project_and_nothing_to_close() {
    for path in ["empty tab", "mission", "esc"] {
        let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        let projects = project_fixture(&mut harness);
        let alpha = projects[0].id.clone();
        let tab = open_tab_in(&mut harness, Some(&alpha));
        // The page launcher is cached between visits, locked to the project.
        open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
        assert_row_under(&mut harness, &alpha);
        match path {
            "empty tab" => {
                let tab = tab.clone();
                harness.act(move |root, window, cx| {
                    root.tabs.activate(&tab);
                    root.set_route(AppRoute::Chat, cx);
                    root.ensure_active_tab_attached(window, cx).unwrap();
                });
                harness.act(close_tab);
            }
            "mission" => {
                let tab = tab.clone();
                harness.act(move |root, window, cx| {
                    root.set_route(AppRoute::Mission("mission".into()), cx);
                    root.front_page_client(cx)
                        .archive(runner_core::companion::ActionTarget {
                            kind: runner_core::companion::ActionKind::Tab,
                            id: tab,
                        })
                        .unwrap();
                    root.reload_tabs(cx).unwrap();
                    root.leave_archived_mission("mission", Some(false), true, window, cx);
                });
            }
            _ => {
                let tab = tab.clone();
                harness.act(move |root, _, cx| {
                    root.front_page_client(cx)
                        .archive(runner_core::companion::ActionTarget {
                            kind: runner_core::companion::ActionKind::Tab,
                            id: tab,
                        })
                        .unwrap();
                    root.reload_tabs(cx).unwrap();
                    assert_eq!(root.route, AppRoute::Launcher);
                });
                harness.visual.simulate_keystrokes("escape");
                harness.visual.run_until_parked();
            }
        }
        harness.read_root(|root, _| {
            assert_eq!(root.route, AppRoute::Chat, "{path}");
            assert!(root.tabs.tabs().is_empty(), "{path}");
            assert!(root.launcher_is_empty_state(), "{path}");
        });
        // The automatic empty state keeps Recents empty ("No chats yet.") instead of
        // drawing a synthetic launcher row, while keeping the launcher page in Recents.
        assert_eq!(row_scope(&harness), None, "{path}");
        assert!(harness.bounds("SIDEBAR_LAUNCHER_TAB").is_none(), "{path}");
        assert_eq!(
            page_picker(&mut harness),
            (ProjectScope::Root, false),
            "{path}"
        );
        assert_ne!(
            page_directory(&mut harness),
            projects[0].cwd.as_deref().unwrap(),
            "{path}"
        );
        assert!(harness.bounds("LAUNCHER_PAGE_CLOSE").is_none(), "{path}");
        assert!(
            harness.bounds("SIDEBAR_LAUNCHER_TAB_CLOSE").is_none(),
            "{path}"
        );
    }
}

#[test]
fn closing_the_last_tab_while_the_page_shows_leaves_the_page_alone() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let alpha = projects[0].id.clone();
    let tab = open_tab_in(&mut harness, Some(&alpha));
    open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
    harness.act(|root, _, cx| {
        root.front_page_client(cx)
            .archive(runner_core::companion::ActionTarget {
                kind: runner_core::companion::ActionKind::Tab,
                id: tab,
            })
            .unwrap();
        root.reload_tabs(cx).unwrap();
        assert_eq!(root.route, AppRoute::Launcher);
    });
    assert_row_under(&mut harness, &alpha);
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(alpha), true)
    );
}

#[test]
fn a_locked_page_files_under_its_project_retargets_and_falls_back_when_it_is_deleted() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let (alpha, beta) = (projects[0].id.clone(), projects[1].id.clone());
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().to_string_lossy().into_owned();
    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        let nodes = root.core(cx).node_list().unwrap();
        root.app_store.update(cx, |store, cx| {
            store.nodes = nodes;
            cx.notify();
        });
    });

    // A folder outside the project stays filed under it, and the menu is off.
    open_plus(&mut harness, ProjectScope::Project(alpha.clone()));
    let folder = outside.clone();
    harness.act(move |root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            launcher.project.picked(&folder, cx);
            launcher
                .cwd
                .update(cx, |cwd, cx| cwd.reset(folder.clone(), cx));
            launcher.changed_directory = true;
        });
    });
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(alpha.clone()), true)
    );
    assert_eq!(page_directory(&mut harness), outside);
    let trigger = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
    harness
        .visual
        .simulate_click(trigger.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_none());

    // + on another project takes the row, the lock and the folder with it.
    open_plus(&mut harness, ProjectScope::Project(beta.clone()));
    assert_row_under(&mut harness, &beta);
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(beta.clone()), true)
    );
    assert_eq!(
        page_directory(&mut harness),
        projects[1].cwd.as_deref().unwrap()
    );

    // A deleted project gives the page back.
    let deleted = beta.clone();
    harness.act(move |root, _, cx| {
        root.app_store.update(cx, |store, cx| {
            store.projects.retain(|project| project.id != deleted);
            cx.notify();
        });
    });
    harness.act(|_, _, _| {});
    assert_row_in_recents(&mut harness);
    assert_eq!(page_picker(&mut harness), (ProjectScope::Root, false));
    assert_ne!(
        page_directory(&mut harness),
        projects[1].cwd.as_deref().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn a_second_close_right_after_a_landing_leaves_the_terminal_it_landed_on() {
    use std::time::{Duration, Instant};

    fn close_until_gone(harness: &mut ModalHarness, session: &'static str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut gone = false;
            harness.act(|root, _, cx| {
                root.reload_tabs(cx).unwrap();
                gone = root.session_entry(session, cx).is_none()
                    && !root.chat_lifecycle.stopping_sessions.contains(session);
            });
            if gone {
                return;
            }
            assert!(Instant::now() < deadline, "{session} did not close");
        }
    }

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let tabs = saved_tabs(
        &mut harness,
        &[
            ("kept-shell", "shell"),
            ("landing-shell", "shell"),
            ("closing-shell", "shell"),
        ],
    );
    // The history runs kept, landing, closing.
    harness.act(|root, window, cx| {
        for tab in [&tabs[0], &tabs[1], &tabs[2]] {
            root.tabs.activate(tab);
            root.ensure_active_tab_attached(window, cx).unwrap();
            root.settle_active_tab(window, cx);
        }
    });

    harness.act(close_tab);
    close_until_gone(&mut harness, "closing-shell");
    assert_landed_on(&mut harness, &tabs[1], "landing-shell");

    // ⌘W and the pane's × do nothing inside the guard.
    harness.act(close_tab);
    let close = harness.bounds("PANE_CLOSE:p1").expect("pane close");
    harness
        .visual
        .simulate_click(close.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    harness.act(|root, _, cx| {
        root.reload_tabs(cx).unwrap();
        assert!(root.chat_lifecycle.stopping_sessions.is_empty());
        assert!(root.session_entry("landing-shell", cx).is_some());
        assert_eq!(root.tabs.active_tab_id(), Some(tabs[1].as_str()));
    });

    // A later press closes it, and lands again.
    harness.act(|root, _, _| {
        root.navigation.tab_landed_at = Some(Instant::now() - TAB_LANDING_CLOSE_GUARD);
    });
    harness.act(close_tab);
    close_until_gone(&mut harness, "landing-shell");
    assert_landed_on(&mut harness, &tabs[0], "kept-shell");
    harness.read_root(|root, _| assert!(root.tab_close_guarded()));
}

#[test]
fn role_plus_unlocks_the_project_picker_and_keeps_its_destination() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let project = ProjectScope::Project(projects[0].id.clone());
    harness.act(|root, _, _| root.start_chat_modal = None);
    open_plus(&mut harness, project.clone());
    assert_eq!(page_picker(&mut harness), (project.clone(), true));
    let folder = page_directory(&mut harness);
    harness.act(|root, window, cx| {
        root.open_role_chat_launcher(Some(RolePreselect::Id("role".into())), window, cx);
    });
    assert_eq!(page_picker(&mut harness), (project, false));
    assert_eq!(page_directory(&mut harness), folder);
    harness.act(|root, window, cx| {
        let page = root.render_launcher(None, true, window, cx);
        page.update(cx, |launcher, cx| {
            launcher
                .project
                .picked(projects[1].cwd.as_deref().unwrap(), cx);
            assert_eq!(launcher.step.role_key(), Some("role"));
        });
    });
    assert_eq!(
        page_picker(&mut harness),
        (ProjectScope::Project(projects[1].id.clone()), false)
    );
}

#[test]
fn sidebar_plus_keeps_reused_page_project_picker_and_start_scope_in_sync() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_new_tab_modal(&NewTab, window, cx);
    });
    for (step, project) in [
        (Step::Start, Some(projects[0].id.clone())),
        (Step::Crews, Some(projects[1].id.clone())),
        (Step::Goal(None), None),
    ] {
        harness.act(|root, window, cx| {
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |launcher, cx| launcher.open_step(step, window, cx));
            root.open_sidebar_chat_modal(ProjectScope::or_root(project.clone()), window, cx);
        });
        harness.act(|root, window, cx| {
            let launcher = root.render_launcher(None, true, window, cx);
            let launcher = launcher.read(cx);
            assert_eq!(launcher.step, Step::Start);
            assert_eq!(launcher.scope(), ProjectScope::or_root(project.clone()));
            assert_eq!(
                launcher.project.select().read(cx).value(),
                project.as_deref().unwrap_or_default()
            );
            assert_eq!(
                launcher.project.select().read(cx).is_disabled(),
                project.is_some()
            );
            let target = root.front_page_client(cx).target;
            assert_eq!(root.launchers.page_project(&target, cx), project);
            if let Some(project) = &project {
                assert_eq!(
                    launcher.cwd.read(cx).text(),
                    projects
                        .iter()
                        .find(|entry| &entry.id == project)
                        .unwrap()
                        .cwd
                        .as_deref()
                        .unwrap()
                );
            }
            assert!(root.tabs.tabs().is_empty());
        });
    }
}

#[test]
fn cached_launchers_follow_split_and_collapse_while_preserving_explicit_change() {
    for changed in [false, true] {
        let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        let mut first_view = None;
        let mut split_view = None;
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.set_route(AppRoute::Chat, cx);
            root.test_open_empty_tab(window, cx);
            let original = root.tabs.active().unwrap().clone();
            let key = PaneKey::new(&original.id, &original.focused_pane_id);
            let first = root.render_launcher(Some(key.clone()), true, window, cx);
            first.update(cx, |launcher, cx| {
                launcher
                    .query
                    .update(cx, |field, cx| field.reset("find", cx));
                if changed {
                    launcher
                        .cwd
                        .update(cx, |field, cx| field.reset("/chosen", cx));
                    launcher.changed_directory = true;
                }
            });
            root.split_pane(&key.pane_id, SplitOrientation::Row, window, cx);
            first_view = Some((key, first));
        });
        harness.act(|root, window, cx| {
            let (key, first) = first_view.take().unwrap();
            let sibling = root.tabs.active().unwrap().focused_pane_id.clone();
            let split = root.render_launcher(Some(key.clone()), false, window, cx);
            assert_ne!(first, split);
            let split_state = split.read(cx);
            assert!(!split_state.default_page);
            assert!(split_state.project.select().read(cx).is_disabled());
            assert_eq!(split_state.query.read(cx).text(), "find");
            if changed {
                assert_eq!(split_state.cwd.read(cx).text(), "/chosen");
            }
            root.close_pane(&sibling, window, cx);
            split_view = Some((key, split));
        });
        harness.act(|root, window, cx| {
            let (key, split) = split_view.take().unwrap();
            let single = root.render_launcher(Some(key), true, window, cx);
            assert_ne!(split, single);
            let single = single.read(cx);
            assert!(single.default_page);
            assert!(!single.project.select().read(cx).is_disabled());
            assert_eq!(single.query.read(cx).text(), "find");
            assert_eq!(single.changed_directory, changed);
            if changed {
                assert_eq!(single.cwd.read(cx).text(), "/chosen");
            }
        });
    }
}

struct HeldLocalStart {
    base: runner_daemon::daemon::InProcessTransport,
    calls: std::sync::atomic::AtomicUsize,
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}
impl runner_core::protocol::Transport for HeldLocalStart {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError> {
        if matches!(
            &request,
            runner_core::protocol::Request::session_start_runtime_with_speed { .. }
        ) {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            return Ok(
                runner_core::protocol::Response::session_start_runtime_with_speed(Err(
                    runner_core::protocol::ClientError::msg("bounded start failure"),
                )),
            );
        }
        self.base.call(request)
    }
    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.base.subscribe()
    }
}

#[test]
fn delayed_local_start_blocks_other_panes_and_releases_its_reservation_on_failure() {
    for split in [false, true] {
        use std::sync::{atomic::Ordering, mpsc, Arc, Mutex};
        let mut harness = modal_harness(1800., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        let (entered, started) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let (attempted, attempts) = mpsc::channel();
        let observer = std::thread::spawn(move || {
            let started = started.recv_timeout(std::time::Duration::from_secs(5));
            let attempted = attempts.recv_timeout(std::time::Duration::from_secs(5));
            let _ = release.send(());
            (started, attempted)
        });
        let mut trace = None;
        let mut tab = String::new();
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.set_route(AppRoute::Chat, cx);
            let core = root.app_store.read(cx).test_core.clone();
            let transport = Arc::new(HeldLocalStart {
                base: runner_daemon::daemon::InProcessTransport(core),
                calls: Default::default(),
                entered,
                release: Mutex::new(blocked),
            });
            root.app_store.update(cx, |store, _| {
                store.client = runner_core::protocol::DaemonClient::new(transport.clone())
            });
            trace = Some(transport);
            root.test_open_empty_tab(window, cx);
            let first = root.front_page_layout().unwrap().focused_pane_id.clone();
            if split {
                root.split_pane(&first, SplitOrientation::Row, window, cx);
            }
        });
        harness.act(|root, window, cx| {
            let first = "p1".to_owned();
            let original = root.front_page_layout().unwrap().clone();
            tab = original.id.clone();
            let second = original.focused_pane_id.clone();
            for pane in [&first, &second] {
                let view = root.render_launcher(Some(PaneKey::new(&tab, pane)), false, window, cx);
                view.update(cx, |launcher, _| launcher.runtimes = vec![agent()]);
            }
            root.focus_pane(&first, cx);
            root.test_start_launcher(window, cx);
            assert!(root.launcher_tab_pending(&tab, cx));
            root.focus_pane(&second, cx);
            root.test_start_launcher(window, cx);
            crate::surfaces::windowing::close_tab(root, window, cx);
            root.close_pane(&second, window, cx);
            root.split_pane(&second, SplitOrientation::Row, window, cx);
            assert_eq!(root.front_page_layout().unwrap().root, original.root);
            attempted.send(()).unwrap();
        });
        let (started, attempted) = observer.join().unwrap();
        started.unwrap();
        attempted.unwrap();
        assert_eq!(trace.unwrap().calls.load(Ordering::SeqCst), 1);
        harness.act(|root, _, cx| assert!(!root.launcher_tab_pending(&tab, cx)));
    }
}

#[test]
fn daemon_role_changes_refresh_the_catalog_in_an_existing_launcher() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut view = None;
    let mut role_id = String::new();
    harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.set_route(AppRoute::Chat, cx);
            view = Some(root.render_launcher(None, true, window, cx));
            role_id = root.core(cx).role_create(serde_json::from_value(serde_json::json!({
                "handle": "qa-launcher", "display_name": "QA launcher", "runtime": "codex", "command": "codex", "working_dir": "/created"
            })).unwrap()).unwrap().id;
        });
    harness.act(|root, window, cx| {
        let cached = root.render_launcher(None, true, window, cx);
        assert_eq!(cached, *view.as_ref().unwrap());
        let role = cached
            .read(cx)
            .roles
            .iter()
            .find(|role| role.id == role_id)
            .expect("created role reaches the launcher through its daemon event");
        assert_eq!(role.working_dir.as_deref(), Some("/created"));
        root.core(cx)
            .role_update(
                &role_id,
                serde_json::from_value(
                    serde_json::json!({"display_name":"Edited launcher", "working_dir":"/edited"}),
                )
                .unwrap(),
            )
            .unwrap();
    });
    harness.act(|root, window, cx| {
        let cached = root.render_launcher(None, true, window, cx);
        let role = cached
            .read(cx)
            .roles
            .iter()
            .find(|role| role.id == role_id)
            .unwrap();
        assert_eq!(role.display_name, "Edited launcher");
        assert_eq!(role.working_dir.as_deref(), Some("/edited"));
        root.core(cx).role_delete(&role_id).unwrap();
    });
    harness.act(|root, window, cx| {
        let cached = root.render_launcher(None, true, window, cx);
        assert!(!cached.read(cx).roles.iter().any(|role| role.id == role_id));
    });
}

#[test]
fn cli_project_create_and_rename_update_an_open_launcher_picker() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let directory = tempfile::tempdir().unwrap();
    let mut view = None;
    let mut project_id = String::new();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::Chat, cx);
        view = Some(root.render_launcher(None, true, window, cx));
        project_id = root
            .core(cx)
            .project_create_checked(
                "CLI project".into(),
                Some(directory.path().to_string_lossy().into_owned()),
            )
            .unwrap()
            .id;
    });
    harness.act(|root, window, cx| {
        let cached = root.render_launcher(None, true, window, cx);
        assert_eq!(cached, *view.as_ref().unwrap());
        cached.update(cx, |launcher, cx| {
            launcher.project.choose(&project_id, "");
            let picker = launcher.project.select();
            picker.update(cx, |select, cx| select.set_value(project_id.clone(), cx));
            assert_eq!(picker.read(cx).selected().unwrap().label, "CLI project");
        });
        root.core(cx)
            .project_rename(project_id.clone(), "Renamed CLI project".into())
            .unwrap();
    });
    harness.act(|root, window, cx| {
        let cached = root.render_launcher(None, true, window, cx);
        assert_eq!(cached, *view.as_ref().unwrap());
        let picker = cached.read(cx).project.select();
        assert_eq!(
            picker.read(cx).selected().unwrap().label,
            "Renamed CLI project"
        );
    });
}

#[test]
fn cached_launcher_reconciles_role_and_project_edits_without_losing_search_or_change() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        let original = root.render_launcher(None, true, window, cx);
        original.update(cx, |launcher, cx| {
            launcher
                .query
                .update(cx, |field, cx| field.reset("coder", cx));
            launcher
                .cwd
                .update(cx, |field, cx| field.reset("/changed", cx));
            launcher.changed_directory = true;
            launcher.project.choose(&projects[0].id, "/changed");
        });
        let role = crate::surfaces::start_chat::tests::test_role("coder", "codex");
        root.app_store
            .update(cx, |store, cx| store.replace_roles(vec![role.clone()], cx));
        let reused = root.render_launcher(None, true, window, cx);
        assert_eq!(original, reused);
        assert_eq!(reused.read(cx).roles.len(), 1);
        root.app_store.update(cx, |store, _| {
            store.roles[0].working_dir = Some("/edited-role".into());
            store.projects[0].name = "Renamed project".into();
            store.revisions.roles += 1;
            store.revisions.projects += 1;
        });
        root.render_launcher(None, true, window, cx);
        let cached = reused.read(cx);
        assert_eq!(cached.roles[0].working_dir.as_deref(), Some("/edited-role"));
        assert_eq!(cached.query.read(cx).text(), "coder");
        assert_eq!(cached.cwd.read(cx).text(), "/changed");
        assert!(cached.changed_directory);
        assert_eq!(cached.project.chosen().unwrap().name, "Renamed project");
        reused.update(cx, |launcher, _| {
            launcher.project.choose(&projects[0].id, "/changed");
        });
        root.app_store.update(cx, |store, _| {
            store.roles.clear();
            store.projects.clear();
            store.revisions.roles += 1;
            store.revisions.projects += 1;
        });
        root.render_launcher(None, true, window, cx);
        assert!(reused.read(cx).roles.is_empty());
        assert!(reused.read(cx).project.chosen().is_none());
    });
}

#[test]
fn recency_is_cached_across_redraws_and_reloads_after_a_recorded_use() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut view = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::Chat, cx);
        root.app_store.update(cx, |store, cx| {
            store.replace_roles(
                vec![crate::surfaces::start_chat::tests::test_role(
                    "coder", "codex",
                )],
                cx,
            )
        });
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, _| {
            launcher.runtimes = vec![agent()];
            launcher.default_runtime = "codex".into();
        });
        let directory = launcher.read(cx).app_data_dir.clone();
        let mut disk = RecentStore::default();
        disk.record(
            "local",
            EntryKey::Role("role-coder".into()),
            chrono::Utc::now().timestamp(),
        );
        disk.save(&directory).unwrap();
        for _ in 0..3 {
            root.render_launcher(None, true, window, cx);
            assert_eq!(
                launcher.read(cx).rows(cx).0[0].choice,
                Choice::Chat(EntryKey::Agent("codex".into()))
            );
        }
        launcher.update(cx, |launcher, cx| launcher.reload_recents(cx));
        assert_eq!(
            launcher.read(cx).rows(cx).0[0].choice,
            Choice::Chat(EntryKey::Role("role-coder".into()))
        );
        record_launcher_use(
            &directory,
            &FrontPageTarget::Local,
            EntryKey::Agent("codex".into()),
        );
        root.render_launcher(None, true, window, cx);
        assert_eq!(
            launcher.read(cx).rows(cx).0[0].choice,
            Choice::Chat(EntryKey::Agent("codex".into()))
        );
        view = Some(launcher);
    });
    assert!(harness.visual.debug_bounds("LAUNCHER_BADGE:0").is_some());
    let mut terminal_index_before = None;
    harness.act(|_, _, cx| {
        terminal_index_before = view
            .as_ref()
            .unwrap()
            .read(cx)
            .rows(cx)
            .0
            .iter()
            .position(|row| row.choice == Choice::Terminal);
    });
    let terminal_index_before = terminal_index_before.expect("Terminal tile present before search");
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_TILE_TERMINAL")
        .is_some());
    let terminal_hint_before = harness
        .visual
        .debug_bounds(Box::leak(
            format!("LAUNCHER_BADGE:{terminal_index_before}").into_boxed_str(),
        ))
        .is_some();
    if cfg!(target_os = "macos") {
        assert!(
            terminal_hint_before,
            "Terminal should show its shortcut hint at normal 440 pt card width on macOS"
        );
    }
    harness.act(|_, _, cx| {
        view.as_ref().unwrap().update(cx, |launcher, cx| {
            launcher
                .query
                .update(cx, |field, cx| field.reset("Role coder", cx))
        })
    });
    assert!(harness.visual.debug_bounds("LAUNCHER_BADGE:0").is_none());
    assert!(
        harness
            .visual
            .debug_bounds("LAUNCHER_TILE_TERMINAL")
            .is_some(),
        "Terminal tile persists while searching"
    );
    assert_eq!(
        harness.visual.debug_bounds("LAUNCHER_BADGE:1").is_some(),
        terminal_hint_before,
        "Terminal preserves its shortcut hint visibility while searching"
    );
}

#[test]
fn recency_under_one_hour_reads_just_now() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for seconds in [0, 60, 3599] {
        assert_eq!(
            last_use(Some(chrono::Utc::now().timestamp() - seconds)),
            crate::i18n::text("launcher.just_now")
        );
    }
}

#[test]
fn no_tab_terminal_click_and_shortcut_persist_a_nonempty_tab_id() {
    for shortcut in [false, true] {
        let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.set_route(AppRoute::Chat, cx);
            let view = root.render_launcher(None, true, window, cx);
            if shortcut {
                root.new_terminal_action(&NewTerminal, window, cx);
            } else {
                view.update(cx, |launcher, cx| {
                    launcher.start(Choice::Terminal, false, window, cx)
                });
            }
        });
        harness.act(|root, _, cx| {
            let layout = root.tabs.active().expect("terminal has its own tab");
            assert!(!layout.id.is_empty());
            let session = layout
                .focused_session_id()
                .expect("terminal is assigned")
                .to_owned();
            assert_eq!(root.tabs.tabs().len(), 1);
            root.core(cx).session_close(&session).unwrap();
        });
    }
}

#[test]
fn cmd_t_starts_new_tab_at_home_and_split_launcher_at_tab_cwd() {
    let tmp = tempfile::Builder::new()
        .prefix("cmd-t-terminal-home-")
        .tempdir()
        .unwrap();
    let project_dir = tmp.path().join("project");
    let sibling_dir = project_dir.join("nested");
    let default_dir = tmp.path().join("default-dir");
    std::fs::create_dir_all(&sibling_dir).unwrap();
    std::fs::create_dir_all(&default_dir).unwrap();
    let project_str = project_dir.to_string_lossy().into_owned();
    let sibling_str = sibling_dir.to_string_lossy().into_owned();
    let default_str = default_dir.to_string_lossy().into_owned();
    let expected_home = runner_core::app_paths::home_dir()
        .expect("tests require a home directory")
        .to_string_lossy()
        .into_owned();

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut project_id = String::new();
    let mut initial_session_id = String::new();
    let mut project_tab_id = String::new();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        project_id = root
            .core(cx)
            .project_create_checked("Repo".into(), Some(project_str.clone()))
            .unwrap()
            .id;
        root.app_store.update(cx, |store, _| {
            store.settings.default_working_dir = default_str.clone();
        });
        root.new_terminal_tab_in(
            ProjectScope::Project(project_id.clone()),
            Some(sibling_str.clone()),
            window,
            cx,
        );
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                if root.active_project_id(cx).as_deref() != Some(project_id.as_str()) {
                    return false;
                }
                let Some(layout) = root.tabs.active() else {
                    return false;
                };
                let Some(session_id) = layout.focused_session_id() else {
                    return false;
                };
                project_tab_id = layout.id.clone();
                initial_session_id = session_id.to_owned();
                root.session_entry(session_id, cx)
                    .and_then(|entry| entry.cwd.as_deref())
                    == Some(sibling_str.as_str())
            })
        },
        "initial project terminal tab ready",
    );

    // Pressing Cmd+T from a live project tab opens a new terminal tab in Recents at $HOME,
    // ignoring both the active project folder and Settings -> Default working directory.
    harness.act(|root, window, cx| {
        root.new_terminal_action(&NewTerminal, window, cx);
    });
    let mut home_session_id = String::new();
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let Some(layout) = root.tabs.active() else {
                    return false;
                };
                if layout.id == project_tab_id {
                    return false;
                }
                let Some(session_id) = layout.focused_session_id() else {
                    return false;
                };
                let Some(entry) = root.session_entry(session_id, cx) else {
                    return false;
                };
                home_session_id = session_id.to_owned();
                root.active_project_id(cx).is_none()
                    && entry.project_id.is_none()
                    && entry.cwd.as_deref() == Some(expected_home.as_str())
            })
        },
        "Cmd+T new terminal tab lands in Recents at HOME",
    );

    // Switching back to the project tab, adding an empty split pane with its launcher open,
    // and pressing Cmd+T starts the shell in that split pane at the tab's sibling cwd.
    let mut split_pane_id = String::new();
    harness.act(|root, window, cx| {
        root.activate_tab(&project_tab_id, window, cx);
        let mut draft = root.tabs.active().unwrap().clone();
        let first = draft.focused_pane_id.clone();
        split_pane_id = draft.split(&first, SplitOrientation::Row).unwrap();
        *root.tabs.active_mut().unwrap() = draft.clone();
        root.front_page_client(cx)
            .save_local_layout(&draft)
            .unwrap();
        root.reload_tabs(cx).unwrap();
        let layout = root.front_page_layout().unwrap();
        assert_eq!(layout.focused_pane_id, split_pane_id);
        assert!(layout.focused_session_id().is_none());
        let pane = PaneKey::new(&layout.id, &split_pane_id);
        let launcher = root.render_launcher(Some(pane), false, window, cx);
        assert_eq!(launcher.read(cx).cwd.read(cx).text(), sibling_str);
        root.new_terminal_action(&NewTerminal, window, cx);
    });
    let mut split_session_id = String::new();
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let Some(layout) = root.tabs.active() else {
                    return false;
                };
                if layout.id != project_tab_id {
                    return false;
                }
                let Some(session_id) = layout
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.id == split_pane_id)
                    .and_then(|leaf| leaf.session_id.as_deref())
                else {
                    return false;
                };
                let Some(entry) = root.session_entry(session_id, cx) else {
                    return false;
                };
                split_session_id = session_id.to_owned();
                entry.project_id.as_deref() == Some(project_id.as_str())
                    && entry.cwd.as_deref() == Some(sibling_str.as_str())
            })
        },
        "Cmd+T in split-pane launcher uses the tab cwd and project",
    );

    harness.act(|root, _, cx| {
        for id in [&home_session_id, &split_session_id, &initial_session_id] {
            if !id.is_empty() {
                let _ = root.core(cx).session_close(id);
            }
        }
    });
}

#[test]
fn search_digits_escape_and_arrows_use_the_real_text_field_without_starting_unavailable_roles() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut launcher = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::Chat, cx);
        root.test_open_empty_tab(window, cx);
        let first = root.tabs.active().unwrap().focused_pane_id.clone();
        root.split_pane(&first, SplitOrientation::Row, window, cx);
    });
    harness.act(|root, window, cx| {
        let layout = root.front_page_layout().unwrap();
        let pane = PaneKey::new(&layout.id, &layout.focused_pane_id);
        let view = root.render_launcher(Some(pane), false, window, cx);
        view.update(cx, |launcher, cx| {
            launcher.roles = vec![role()];
            launcher.runtimes.clear();
            launcher
                .query
                .update(cx, |query, cx| query.reset("Bounded", cx));
            launcher.focus(window, cx);
        });
        launcher = Some(view);
    });
    harness.visual.simulate_keystrokes("2");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        assert_eq!(
            launcher.as_ref().unwrap().read(cx).query.read(cx).text(),
            "Bounded2"
        )
    });
    harness.visual.simulate_keystrokes("escape down up enter");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let launcher = launcher.as_ref().unwrap().read(cx);
        assert_eq!(launcher.query.read(cx).text(), "");
        assert!(launcher.pending.is_none());
        assert_eq!(launcher.selected, 0);
    });
}

#[test]
fn launcher_takes_focus_back_from_the_window_and_tab_so_arrows_move_the_selection() {
    for tab in [false, true] {
        let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        let mut launcher = None;
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.set_route(AppRoute::Chat, cx);
            if tab {
                root.open_new_tab_modal(&NewTab, window, cx);
            }
            let pane = root
                .front_page_layout()
                .map(|layout| PaneKey::new(&layout.id, &layout.focused_pane_id));
            let view = root.render_launcher(pane, true, window, cx);
            view.update(cx, |launcher, _| {
                launcher.runtimes = vec![agent()];
                launcher.roles = vec![role()];
            });
            if tab {
                root.chat_focus.focus(window, cx);
            } else {
                root.root_focus.focus(window, cx);
            }
            launcher = Some(view);
        });
        harness.visual.run_until_parked();
        for (keys, expected) in [("down", 1), ("down", 2), ("up up", 0), ("up", usize::MAX)] {
            harness.visual.simulate_keystrokes(keys);
            harness.visual.run_until_parked();
            harness.act(|_, _, cx| {
                let launcher = launcher.as_ref().unwrap().read(cx);
                assert_eq!(
                    launcher.selected,
                    expected.min(launcher.rows(cx).0.len() - 1),
                    "after {keys} with the {} focused",
                    if tab { "tab" } else { "window" }
                )
            });
        }
    }
}

#[test]
fn clicking_the_sidebar_search_keeps_launcher_keys_after_the_palette_closes() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut launcher = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::Chat, cx);
        root.open_new_tab_modal(&NewTab, window, cx);
        let view = root.render_launcher(None, true, window, cx);
        view.update(cx, |launcher, cx| {
            launcher.runtimes = vec![agent()];
            launcher.roles = vec![role()];
            launcher.focus(window, cx);
        });
        launcher = Some(view);
    });
    harness.visual.run_until_parked();
    let search = harness.visual.debug_bounds("SIDEBAR_SEARCH").unwrap();
    harness
        .visual
        .simulate_click(search.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let launcher = launcher.as_ref().unwrap().read(cx);
        assert!(launcher.query.read(cx).focus_handle().is_focused(window));
        assert_eq!(launcher.selected, 1);
    });
}

#[test]
fn command_palette_opens_from_the_launcher_search_and_returns_to_it() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut launcher = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::Chat, cx);
        root.open_new_tab_modal(&NewTab, window, cx);
        let view = root.render_launcher(None, true, window, cx);
        view.update(cx, |launcher, cx| launcher.focus(window, cx));
        launcher = Some(view);
    });
    harness.visual.run_until_parked();
    for (keys, focused) in [
        (keymap::platform_default("cmd-k"), false),
        ("escape".to_owned(), true),
    ] {
        harness.visual.simulate_keystrokes(&keys);
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            let launcher = launcher.as_ref().unwrap().read(cx);
            assert_eq!(
                launcher.query.read(cx).focus_handle().is_focused(window),
                focused,
                "after {keys}"
            );
        });
    }
}

#[test]
fn clicking_search_after_a_directory_picker_keeps_launcher_keys_active() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let chosen = tempfile::tempdir().unwrap();
    let mut launcher = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::Chat, cx);
        let view = root.render_launcher(None, true, window, cx);
        view.update(cx, |launcher, cx| {
            launcher.roles = vec![role()];
            launcher.runtimes.clear();
            launcher.change_directory(window, cx);
        });
        launcher = Some(view);
    });
    assert!(harness.visual.did_prompt_for_paths());
    harness
        .visual
        .simulate_path_prompt_response(|_| Some(vec![chosen.path().to_owned()]));
    harness.visual.run_until_parked();
    let bounds = harness.visual.debug_bounds("LAUNCHER_SEARCH").unwrap();
    for position in [
        gpui::point(bounds.center().x, bounds.top() + px(2.)),
        bounds.center(),
    ] {
        harness
            .visual
            .simulate_click(position, gpui::Modifiers::default());
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            assert!(
                launcher
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .query
                    .read(cx)
                    .focus_handle()
                    .is_focused(window),
                "the entire search field focuses its input"
            )
        });
        harness.visual.simulate_keystrokes("1");
        harness.visual.run_until_parked();
        harness.act(|_, _, cx| {
            assert_eq!(
                launcher.as_ref().unwrap().read(cx).query.read(cx).text(),
                ""
            )
        });
        harness.visual.simulate_keystrokes("q 1");
        harness.visual.run_until_parked();
        harness.act(|_, _, cx| {
            assert_eq!(
                launcher.as_ref().unwrap().read(cx).query.read(cx).text(),
                "q1"
            );
            launcher.as_ref().unwrap().update(cx, |launcher, cx| {
                launcher.query.update(cx, |query, cx| query.reset("", cx))
            });
        });
    }
}

#[test]
fn project_trigger_is_inline_with_one_location_icon_and_keeps_its_menu() {
    let mut harness = modal_harness(1800., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    let long_project = tempfile::tempdir().unwrap();
    let long_path = long_project
        .path()
        .join("project-with-a-long-folder-name-for-preserving-the-project-picker-menu-width");
    std::fs::create_dir_all(&long_path).unwrap();
    let mut launcher = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.set_route(AppRoute::Chat, cx);
        root.side_panel.visibility = SidebarVisibilityTransition::new(false);
        root.core(cx)
            .project_create_checked(
                "Zeta destination with a long project name and directory preview".into(),
                Some(long_path.to_string_lossy().into_owned()),
            )
            .unwrap();
        root.open_launcher_page(
            ProjectScope::Project(projects[0].id.clone()),
            Step::Start,
            false,
            window,
            cx,
        );
        launcher = Some(root.render_launcher(None, true, window, cx));
    });
    for zoom in [1., 1.3] {
        harness.act(|root, window, cx| root.set_zoom(zoom, window, cx));
        let line = harness.visual.debug_bounds("LAUNCHER_LOCATION").unwrap();
        let trigger = harness
            .visual
            .debug_bounds("STYLED_SELECT_launcher-project")
            .unwrap();
        let icon = harness
            .visual
            .debug_bounds("LAUNCHER_LOCATION_FOLDER")
            .unwrap();
        assert!((line.size.height - px(22. * zoom)).abs() < px(0.1));
        assert!((trigger.size.height - px(22. * zoom)).abs() < px(0.1));
        assert!((trigger.center().y - line.center().y).abs() < px(0.1));
        assert!(
            (icon.size.height - px(16. * zoom)).abs() <= px(1.),
            "zoom {zoom}: {icon:?}"
        );
        assert!(
            harness
                .visual
                .debug_bounds("STYLED_SELECT_TRIGGER_LEADING")
                .is_none(),
            "the location line owns the single folder icon"
        );
    }
    let trigger = harness
        .visual
        .debug_bounds("STYLED_SELECT_launcher-project")
        .unwrap();
    harness
        .visual
        .simulate_click(trigger.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    let menu = harness.visual.debug_bounds("STYLED_SELECT_MENU").unwrap();
    let trigger = harness
        .visual
        .debug_bounds("STYLED_SELECT_launcher-project")
        .unwrap();
    assert!(
        (menu.left() - trigger.left()).abs() <= px(1.),
        "the existing menu stays left-anchored: trigger={trigger:?}, menu={menu:?}"
    );
    assert!(
        menu.size.width > px(240. * 1.3 + 1.),
        "long metadata retains content-based width: {menu:?}"
    );
    assert!(menu.size.width <= px(480. * 1.3 + 1.));
    harness.visual.simulate_keystrokes("down enter");
    harness.visual.run_until_parked();
    harness.act(|root, window, cx| {
        assert_eq!(
            launcher.as_ref().unwrap().read(cx).scope(),
            ProjectScope::Project(projects[1].id.clone())
        );
        root.test_open_empty_tab(window, cx);
        let pane = root.front_page_layout().unwrap().focused_pane_id.clone();
        root.split_pane(&pane, SplitOrientation::Row, window, cx);
    });
    assert!(harness
        .visual
        .debug_bounds("STYLED_SELECT_launcher-project")
        .is_none());
    assert!(harness
        .visual
        .debug_bounds("STYLED_SELECT_TRIGGER_LEADING")
        .is_none());
    assert!(harness.visual.debug_bounds("LAUNCHER_LOCATION").is_none());
    assert!(
        harness.visual.debug_bounds("LAUNCHER_SEARCH").is_some(),
        "a split pane shows its search field with no project or folder control"
    );
}

#[test]
fn a_short_split_measures_its_launcher_and_scrolls_ranked_rows_to_fit() {
    let mut harness = modal_harness(1200., 440., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut launcher = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, cx| {
            store.replace_roles(
                (1..=4)
                    .map(|n| {
                        crate::surfaces::start_chat::tests::test_role(&format!("{n:02}"), "codex")
                    })
                    .collect(),
                cx,
            );
        });
        root.set_route(AppRoute::Chat, cx);
        root.test_open_empty_tab(window, cx);
        let first = root.front_page_layout().unwrap().focused_pane_id.clone();
        root.split_pane(&first, SplitOrientation::Column, window, cx);
    });
    harness.act(|root, window, cx| {
        root.finish_pane_transition(cx);
        let layout = root.front_page_layout().unwrap().clone();
        let pane = PaneKey::new(&layout.id, &layout.focused_pane_id);
        let view = root.render_launcher(Some(pane), false, window, cx);
        view.update(cx, |launcher, _| {
            launcher.runtimes = vec![agent()];
        });
        launcher = Some(view);
    });
    harness.visual.run_until_parked();
    let mut visible_ranked = 0;
    harness.act(|_, _, cx| {
        let launcher = launcher.as_ref().unwrap().read(cx);
        let height = launcher.height.expect("the launcher measures its pane");
        let (rows, _, fit_ranked) = launcher.rows_layout(cx);
        let ranked = rows
            .iter()
            .filter(|row| matches!(row.choice, Choice::Chat(_)))
            .count();
        assert!(height < 225., "the split is short: {height}");
        assert_eq!(ranked, 5, "short split keeps every ranked row");
        assert!(
            (1..4).contains(&fit_ranked),
            "{fit_ranked} visible rows in {height}"
        );
        assert_eq!(
            (fit_ranked, (rows.len() - ranked).min(1)),
            model::fit_rows(height, 5, 1)
        );
        assert_eq!(
            rows.len() - ranked,
            2,
            "split footer holds Terminal and Files"
        );
        visible_ranked = fit_ranked;
    });
    let scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .expect("short split renders a scroll area for ranked rows");
    assert!(
        (scroll.size.height - px(visible_ranked as f32 * model::COMPACT_ROW)).abs() < px(1.5),
        "scroll area height {scroll:?} should fit {visible_ranked} rows"
    );
    harness.act(|_, window, cx| {
        launcher
            .as_ref()
            .unwrap()
            .update(cx, |launcher, cx| launcher.focus(window, cx));
    });
    for index in 1..5 {
        harness.visual.simulate_keystrokes("down");
        harness.visual.run_until_parked();
        let scroll = harness
            .visual
            .debug_bounds("LAUNCHER_RANKED_SCROLL")
            .unwrap();
        let row = harness
            .visual
            .debug_bounds(Box::leak(format!("LAUNCHER_ROW:{index}").into_boxed_str()))
            .unwrap();
        assert!(
            row.top() >= scroll.top() - px(0.5) && row.bottom() <= scroll.bottom() + px(0.5),
            "row {index} ({row:?}) must stay inside short split scroll area ({scroll:?})"
        );
    }
    harness.act(|root, _, cx| {
        let layout = root.tabs.active_mut().unwrap();
        let focused = layout.focused_pane_id.clone();
        let runner_core::pane_layout::PaneNode::Split(split) = &layout.root else {
            panic!("a split tab");
        };
        let sizes = if split.a.leaves()[0].id == focused {
            [15., 85.]
        } else {
            [85., 15.]
        };
        let id = split.id.clone();
        assert!(layout.set_split_sizes(&id, sizes));
        cx.notify();
    });
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let launcher = launcher.as_ref().unwrap().read(cx);
        let height = launcher.height.unwrap();
        assert!(
            model::search_is_tight(height),
            "the divider at its 15% limit: {height}"
        );
        assert!(launcher.rows(cx).0.is_empty());
    });
    harness.act(|root, _, cx| {
        let layout = root.tabs.active_mut().unwrap();
        let runner_core::pane_layout::PaneNode::Split(split) = &layout.root else {
            panic!("a split tab");
        };
        let id = split.id.clone();
        assert!(layout.set_split_sizes(&id, [50., 50.]));
        cx.notify();
    });
    harness
        .visual
        .simulate_resize(gpui::size(px(1200.), px(240.)));
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let launcher = launcher.as_ref().unwrap().read(cx);
        let height = launcher.height.unwrap();
        assert!(height < 95., "a window shrunk after the split: {height}");
        assert!(
            launcher.rows(cx).0.is_empty(),
            "below one row only the search field is left in {height}"
        );
    });

    // A tall split pane keeps every ranked row and caps its scroll viewport at six rows.
    harness
        .visual
        .simulate_resize(gpui::size(px(1200.), px(900.)));
    harness.act(|root, _, cx| {
        root.app_store.update(cx, |store, cx| {
            store.replace_roles(
                (1..=9)
                    .map(|n| {
                        crate::surfaces::start_chat::tests::test_role(&format!("{n:02}"), "codex")
                    })
                    .collect(),
                cx,
            );
        });
        launcher.as_ref().unwrap().update(cx, |launcher, cx| {
            launcher.runtimes = vec![agent()];
            cx.notify();
        });
    });
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let launcher = launcher.as_ref().unwrap().read(cx);
        let (rows, _, fit_ranked) = launcher.rows_layout(cx);
        let ranked = rows
            .iter()
            .filter(|row| matches!(row.choice, Choice::Chat(_)))
            .count();
        assert_eq!(ranked, 10);
        assert_eq!(fit_ranked, model::MAX_VISIBLE_ROWS);
        assert_eq!(rows.len() - ranked, 2);
    });
    let tall_scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .unwrap();
    assert!(
        (tall_scroll.size.height - px(6. * model::COMPACT_ROW)).abs() < px(1.5),
        "tall split scroll area should cap at six rows: {tall_scroll:?}"
    );
}

#[test]
fn capability_hiding_keeps_pinned_rows_out_of_ranking() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        let view = root.render_launcher(None, true, window, cx);
        let access = crate::surfaces::front_page::RemoteAccess::new(FrontPageTarget::Remote {
            computer: "host".into(),
            fingerprint: "fp".into(),
            generation: 1,
        });
        let remote = FrontPageClient::remote(root.core(cx).clone(), access.clone());
        view.update(cx, |launcher, cx| {
            launcher.client = remote;
            launcher.runtimes = vec![agent()];
            launcher.roles = (0..6)
                .map(|index| {
                    let mut role = role();
                    role.id = index.to_string();
                    role.display_name = format!("Role {index}");
                    role
                })
                .collect();
            access.set_features(vec![
                "catalog".into(),
                "startChat".into(),
                "layout".into(),
                "startShell".into(),
                "startMission".into(),
            ]);
            launcher
                .query
                .update(cx, |query, cx| query.reset("Role", cx));
            let (rows, total) = launcher.rows(cx);
            assert_eq!(total, 7);
            assert_eq!(rows.len(), 8);
            assert_eq!(rows[6].choice, Choice::Terminal);
            assert_eq!(rows[7].choice, Choice::Mission);
            access.set_features(vec!["catalog".into(), "startChat".into()]);
            assert!(launcher.rows(cx).0.is_empty());
            access.set_features(vec!["layout".into(), "startShell".into()]);
            let rows = launcher.rows(cx).0;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].choice, Choice::Terminal);
        });
    });
}

struct PromptLaunchFixture {
    inner: runner_daemon::daemon::InProcessTransport,
    prompts: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
    mode: std::sync::Arc<std::sync::Mutex<PromptFixtureMode>>,
}

#[derive(Clone, Copy)]
enum PromptFixtureMode {
    ErrorThenSucceed { failed_once: bool },
    GateThenSucceed { gated_once: bool },
    Succeed,
}

impl runner_core::protocol::Transport for PromptLaunchFixture {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> runner_core::protocol::ClientResult<runner_core::protocol::Response> {
        if matches!(
            request,
            runner_core::protocol::Request::runtime_task_start { .. }
        ) {
            return Ok(runner_core::protocol::Response::runtime_task_start(Err(
                runner_core::protocol::ClientError::msg("scratch updater is offline"),
            )));
        }
        if let runner_core::protocol::Request::session_start_chat { args } = &request {
            let mut mode = self.mode.lock().unwrap();
            match &mut *mode {
                PromptFixtureMode::ErrorThenSucceed { failed_once } if !*failed_once => {
                    *failed_once = true;
                    return Ok(runner_core::protocol::Response::session_start_chat(Err(
                        runner_core::protocol::ClientError::msg("missing folder"),
                    )));
                }
                PromptFixtureMode::GateThenSucceed { gated_once } if !*gated_once => {
                    *gated_once = true;
                    return Ok(runner_core::protocol::Response::session_start_chat(Err(
                        runner_core::protocol::ClientError {
                            message: "update required".into(),
                            version_gate: Some(runner_core::protocol::RuntimeVersionGate {
                                runtime: Runtime::Codex,
                                installed_version: "0.147.0".into(),
                                min_version: "0.149.0".into(),
                            }),
                            worktree_error: None,
                            upload_error: None,
                            remote_dispatch: None,
                            wsl_settings_hint: false,
                        },
                    )));
                }
                _ => {}
            }
            self.prompts
                .lock()
                .unwrap()
                .push(args.initial_prompt.clone());
            let conn = self.inner.0.db.get().unwrap();
            let count: i64 = conn
                .query_row("SELECT count(*) FROM sessions", [], |row| row.get(0))
                .unwrap();
            let id = format!("prompt-chat-{count}");
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command) VALUES (?1, 'stopped', 'codex', 'codex')",
                [&id],
            )
            .unwrap();
            return Ok(runner_core::protocol::Response::session_start_chat(Ok(
                runner_core::protocol::session::StartDirectSessionOutput {
                    session: runner_core::protocol::session::SpawnedSession {
                        id,
                        mission_id: None,
                        role_id: None,
                        handle: "codex".into(),
                        pid: None,
                    },
                    project_id: args.project_id.clone(),
                    cwd: args.cwd.clone(),
                },
            )));
        }
        self.inner.call(request)
    }

    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.inner.subscribe()
    }
}

#[test]
fn failed_and_version_gated_starts_preserve_sample_prompt_until_spawn_succeeds() {
    use runner_core::protocol::{RuntimeTaskKind, RuntimeUpdateState, RuntimeUpdateTask};

    // 1. A non-gate start failure preserves the user-edited sample prompt so retry sends it once.
    {
        let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
        let prompts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut page = None;
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.app_store.update(cx, |store, _| {
                store.client = runner_core::protocol::DaemonClient::new(std::sync::Arc::new(
                    PromptLaunchFixture {
                        inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                        prompts: prompts.clone(),
                        mode: std::sync::Arc::new(std::sync::Mutex::new(
                            PromptFixtureMode::ErrorThenSucceed { failed_once: false },
                        )),
                    },
                ));
            });
            root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |view, cx| {
                view.runtimes = vec![agent()];
                view.set_cwd_for_test("/tmp/demo-app", cx);
                view.enable_sample_prompt(window, cx);
                view.set_sample_prompt_for_test("Keep this edited prompt", cx);
            });
            page = Some(launcher.clone());
            root.launch_from_launcher(
                launcher,
                LaunchRequest {
                    key: Some(EntryKey::Agent("codex".into())),
                    pane: None,
                    scope: ProjectScope::Root,
                    cwd: Some("/tmp/demo-app".into()),
                    worktree: None,
                    initial_prompt: None,
                },
                false,
                window,
                cx,
            );
        });
        let launcher = page.unwrap();
        harness.act(|_root, _window, cx| {
            assert!(launcher.read(cx).error.is_some());
            assert!(prompts.lock().unwrap().is_empty());
            assert_eq!(
                launcher.read(cx).sample_prompt_text_for_test(cx).as_deref(),
                Some("Keep this edited prompt")
            );
        });
        harness.act(|root, window, cx| {
            root.launch_from_launcher(
                launcher.clone(),
                LaunchRequest {
                    key: Some(EntryKey::Agent("codex".into())),
                    pane: None,
                    scope: ProjectScope::Root,
                    cwd: Some("/tmp/demo-app".into()),
                    worktree: None,
                    initial_prompt: None,
                },
                false,
                window,
                cx,
            );
        });
        harness.act(|_root, _window, cx| {
            assert_eq!(
                *prompts.lock().unwrap(),
                vec![Some("Keep this edited prompt".to_owned())]
            );
            assert_eq!(launcher.read(cx).sample_prompt_text_for_test(cx), None);
        });
    }

    // 2. Both early UI version-gating and backend version_gate retain the edited sample prompt
    // across UpdateRetry and deliver it once after the update succeeds.
    for (below_minimum, initial_mode, edited_prompt) in [
        (
            true,
            PromptFixtureMode::Succeed,
            "Delivered after UI update gate",
        ),
        (
            false,
            PromptFixtureMode::GateThenSucceed { gated_once: false },
            "Delivered after daemon version gate",
        ),
    ] {
        let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
        let prompts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut page = None;
        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.app_store.update(cx, |store, _| {
                store.client = runner_core::protocol::DaemonClient::new(std::sync::Arc::new(
                    PromptLaunchFixture {
                        inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                        prompts: prompts.clone(),
                        mode: std::sync::Arc::new(std::sync::Mutex::new(initial_mode)),
                    },
                ));
            });
            root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |view, cx| {
                let mut runtime = agent();
                runtime.below_minimum = below_minimum;
                if below_minimum {
                    runtime.installed_version = Some("0.147.0".into());
                    runtime.min_version = Some("0.149.0".into());
                }
                view.runtimes = vec![runtime];
                view.set_cwd_for_test("/tmp/demo-app", cx);
                view.enable_sample_prompt(window, cx);
                view.set_sample_prompt_for_test(edited_prompt, cx);
            });
            page = Some(launcher.clone());
            root.launch_from_launcher(
                launcher,
                LaunchRequest {
                    key: Some(EntryKey::Agent("codex".into())),
                    pane: None,
                    scope: ProjectScope::Root,
                    cwd: Some("/tmp/demo-app".into()),
                    worktree: None,
                    initial_prompt: None,
                },
                false,
                window,
                cx,
            );
        });
        let launcher = page.unwrap();
        if !below_minimum {
            let bounds = harness
                .bounds("LAUNCHER_UPDATE_ACTION")
                .expect("backend version gate renders Update action");
            harness
                .visual
                .simulate_click(bounds.center(), gpui::Modifiers::default());
            harness.visual.run_until_parked();
        }
        harness.act(|root, window, cx| {
            let retry = launcher.read(cx).update_retry.as_ref().unwrap();
            assert!(retry.requested);
            assert!(matches!(
                &retry.action,
                UpdateAction::Chat(LaunchRequest {
                    initial_prompt: Some(saved),
                    ..
                }) if saved == edited_prompt
            ));
            assert_eq!(
                launcher.read(cx).sample_prompt_text_for_test(cx).as_deref(),
                Some(edited_prompt)
            );
            assert!(prompts.lock().unwrap().is_empty());
            root.apply_agent_tasks(
                vec![RuntimeUpdateTask {
                    install_command: None,
                    id: "prompt-gate-update".into(),
                    runtime: Runtime::Codex,
                    kind: RuntimeTaskKind::Update,
                    state: RuntimeUpdateState::Succeeded,
                    from_version: Some("0.147.0".into()),
                    to_version: Some("0.167.0".into()),
                    installed_version: Some("0.167.0".into()),
                    step: "Done".into(),
                    message: None,
                    exit_code: Some(0),
                    running_sessions: 0,
                }],
                window,
                cx,
            );
        });
        harness.act(|_root, _window, cx| {
            assert_eq!(
                *prompts.lock().unwrap(),
                vec![Some(edited_prompt.to_owned())]
            );
            assert_eq!(launcher.read(cx).sample_prompt_text_for_test(cx), None);
        });
    }
}

pub(super) fn init_launcher_git_repo(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "core.autocrlf", "false"]);
    std::fs::create_dir_all(dir.join("apps/web")).unwrap();
    std::fs::write(dir.join("apps/web/index.ts"), "export const x = 1;\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);
}

#[test]
fn launcher_checkout_control_visibility_folder_coupling_and_subfolder_switch() {
    let tmp = tempfile::Builder::new()
        .prefix("1213-m2-launcher-checkout-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    let plain = tmp.path().join("plain");
    let wt_existing = tmp.path().join("wt-existing");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&plain).unwrap();
    init_launcher_git_repo(&repo);
    let add = std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "feat/existing",
            wt_existing.to_str().unwrap(),
            "main",
        ])
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(add.status.success());

    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut page = None;
    let plain_str = plain.to_string_lossy().into_owned();
    let repo_sub_str = repo.join("apps/web").to_string_lossy().into_owned();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&plain_str, cx));
        page = Some(launcher);
    });
    let launcher = page.unwrap();
    // Plain folder: no Checkout control.
    assert!(harness.bounds("LAUNCHER_CHECKOUT").is_none());

    // Git repo subfolder: Checkout control appears once `runnerd` answers.
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&repo_sub_str, cx));
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_some()
        },
        "launcher checkout control for git repo",
    );

    // Clicking Checkout opens menu listing checkouts + New worktree….
    let btn = harness.bounds("LAUNCHER_CHECKOUT").unwrap();
    harness
        .visual
        .simulate_click(btn.center(), gpui::Modifiers::default());
    harness.wait(
        |h| {
            h.bounds("LAUNCHER_CHECKOUT_PICKER").is_some()
                && h.bounds("LAUNCHER_CHECKOUT_NEW_WORKTREE").is_some()
                && h.bounds("LAUNCHER_CHECKOUT_PICKER_ITEM 1 feat/existing")
                    .is_some()
        },
        "checkout picker items",
    );

    // Selecting `feat/existing` rewrites `cwd` preserving `apps/web`.
    let existing_item = harness
        .bounds("LAUNCHER_CHECKOUT_PICKER_ITEM 1 feat/existing")
        .unwrap();
    harness
        .visual
        .simulate_click(existing_item.center(), gpui::Modifiers::default());
    harness.wait(
        |h| {
            let expected =
                runner_core::app_paths::normalize_checkout_path(&wt_existing.join("apps/web"));
            h.read_root(|_, cx| {
                let cwd = launcher.read(cx).cwd.read(cx).text().to_owned();
                runner_core::app_paths::normalize_checkout_path(std::path::Path::new(&cwd))
                    == expected
            })
        },
        "cwd rewritten to selected checkout subfolder",
    );

    // Switching back to plain folder hides Checkout control.
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&plain_str, cx));
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| !launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_none()
        },
        "checkout control hidden for plain folder",
    );
}

#[test]
fn launcher_new_worktree_form_validation_hint_states_and_launch_requests() {
    use runner_core::protocol::worktree::{WorktreeNameCheck, WorktreeSpec};
    use runner_core::protocol::{ClientError, ClientResult, Request, Response, SpawnedSession};
    use std::sync::{Arc, Mutex};

    const WORKTREE_ERROR: &str = "git worktree add failed in test";

    struct CaptureStartTransport {
        inner: runner_daemon::daemon::InProcessTransport,
        chat_worktrees: Arc<Mutex<Vec<Option<WorktreeSpec>>>>,
        shell_worktrees: Arc<Mutex<Vec<Option<WorktreeSpec>>>>,
        mission_worktrees: Arc<Mutex<Vec<Option<WorktreeSpec>>>>,
    }
    impl runner_core::protocol::Transport for CaptureStartTransport {
        fn call(&self, request: Request) -> ClientResult<Response> {
            match &request {
                Request::runtime_catalog {} => {
                    let mut runtime = RuntimeCatalogEntry::for_runtime(Runtime::Codex).unwrap();
                    runtime.available = true;
                    return Ok(Response::runtime_catalog(Ok(vec![runtime])));
                }
                Request::session_start_chat { args } => {
                    self.chat_worktrees
                        .lock()
                        .unwrap()
                        .push(args.worktree.clone());
                    return Ok(Response::session_start_chat(Err(ClientError::msg(
                        WORKTREE_ERROR,
                    ))));
                }
                Request::session_start_shell_in { worktree, .. } => {
                    self.shell_worktrees.lock().unwrap().push(worktree.clone());
                    return Ok(Response::session_start_shell_in(Ok(SpawnedSession {
                        id: "sh1".into(),
                        mission_id: None,
                        role_id: None,
                        handle: "sh1".into(),
                        pid: None,
                    })));
                }
                Request::mission_start_impl_with_size { input, .. } => {
                    self.mission_worktrees
                        .lock()
                        .unwrap()
                        .push(input.worktree.clone());
                    return Ok(Response::mission_start_impl_with_size(Err(
                        ClientError::msg("mission worktree add failed in test"),
                    )));
                }
                _ => {}
            }
            self.inner.call(request)
        }

        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            self.inner.subscribe()
        }
    }

    let tmp = tempfile::Builder::new()
        .prefix("1213-m2-launcher-newwt-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    let wt_checked = tmp.path().join("wt-checked");
    std::fs::create_dir_all(&repo).unwrap();
    init_launcher_git_repo(&repo);
    for args in [
        vec!["branch", "feat/existing", "main"],
        vec![
            "worktree",
            "add",
            "-b",
            "feat/checked-out",
            wt_checked.to_str().unwrap(),
            "main",
        ],
    ] {
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success());
    }

    let chat_worktrees = Arc::new(Mutex::new(Vec::new()));
    let shell_worktrees = Arc::new(Mutex::new(Vec::new()));
    let mission_worktrees = Arc::new(Mutex::new(Vec::new()));
    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut page = None;
    let repo_str = repo.to_string_lossy().into_owned();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, _| {
            store.client =
                runner_core::protocol::DaemonClient::new(Arc::new(CaptureStartTransport {
                    inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                    chat_worktrees: chat_worktrees.clone(),
                    shell_worktrees: shell_worktrees.clone(),
                    mission_worktrees: mission_worktrees.clone(),
                }));
        });
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&repo_str, cx));
        page = Some(launcher);
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| h.bounds("LAUNCHER_CHECKOUT").is_some(),
        "checkout button visible",
    );

    let btn = harness.bounds("LAUNCHER_CHECKOUT").unwrap();
    harness
        .visual
        .simulate_click(btn.center(), gpui::Modifiers::default());
    harness.wait(
        |h| h.bounds("LAUNCHER_CHECKOUT_NEW_WORKTREE").is_some(),
        "New worktree menu item visible",
    );
    let new_wt_btn = harness.bounds("LAUNCHER_CHECKOUT_NEW_WORKTREE").unwrap();
    harness
        .visual
        .simulate_click(new_wt_btn.center(), gpui::Modifiers::default());
    harness.wait(
        |h| {
            h.bounds("LAUNCHER_NEW_WORKTREE").is_some()
                && h.read_root(|_, cx| {
                    launcher
                        .read(cx)
                        .new_worktree_base_label_for_test()
                        .is_some()
                })
        },
        "New worktree form and base default resolved",
    );

    // Empty branch field: start list blocked, Enter does nothing.
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    assert!(chat_worktrees.lock().unwrap().is_empty());

    // Live check -> NewBranch
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_new_worktree_branch_for_test("feat/new-one", cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).new_worktree_check_state(),
                    Some(WorktreeNameCheck::NewBranch { .. })
                )
            })
        },
        "NewBranch check state",
    );

    // Live check -> ExistingBranch
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_new_worktree_branch_for_test("feat/existing", cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).new_worktree_check_state(),
                    Some(WorktreeNameCheck::ExistingBranch { .. })
                )
            })
        },
        "ExistingBranch check state",
    );

    // Live check -> AlreadyCheckedOut
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_new_worktree_branch_for_test("feat/checked-out", cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).new_worktree_check_state(),
                    Some(WorktreeNameCheck::AlreadyCheckedOut { .. })
                )
            })
        },
        "AlreadyCheckedOut check state",
    );

    // Live check -> Invalid blocks start
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_new_worktree_branch_for_test("bad branch name..", cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).new_worktree_check_state(),
                    Some(WorktreeNameCheck::Invalid { .. })
                )
            })
        },
        "Invalid check state",
    );
    let row0 = harness.bounds("LAUNCHER_ROW:0").unwrap();
    harness
        .visual
        .simulate_click(row0.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    assert!(chat_worktrees.lock().unwrap().is_empty());

    // Valid new branch -> click start row passes WorktreeSpec and failed create stays open with error.
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_new_worktree_branch_for_test("feat/deliver-1", cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).new_worktree_check_state(),
                    Some(WorktreeNameCheck::NewBranch { .. })
                )
            })
        },
        "valid NewBranch check before launch",
    );
    let row0 = harness.bounds("LAUNCHER_ROW:0").unwrap();
    harness
        .visual
        .simulate_click(row0.center(), gpui::Modifiers::default());
    harness.wait(
        |h| {
            !chat_worktrees.lock().unwrap().is_empty()
                && h.read_root(|_, cx| launcher.read(cx).error.as_deref() == Some(WORKTREE_ERROR))
                && h.bounds("LAUNCHER_NEW_WORKTREE").is_some()
        },
        "chat launch attempted with worktree and failure shown on launcher",
    );
    assert_eq!(
        chat_worktrees.lock().unwrap().as_slice(),
        &[Some(WorktreeSpec {
            branch: "feat/deliver-1".into(),
            base: Some("main".into()),
        })]
    );

    // Changing directory discards New worktree form.
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&repo_str, cx));
    });
    harness.wait(
        |h| h.read_root(|_, cx| !launcher.read(cx).new_worktree_is_open()),
        "changing directory leaves New worktree mode",
    );
}

#[test]
fn new_worktree_cross_form_generation_drops_stale_check_and_tracks_default_base() {
    use runner_core::protocol::worktree::{WorktreeNameCheck, WorktreeSpec};
    use runner_core::protocol::{ClientResult, Request, Response};

    struct StaleInvalidOnCommand {
        inner: runner_daemon::daemon::InProcessTransport,
        force_invalid: Arc<std::sync::atomic::AtomicBool>,
    }
    impl runner_core::protocol::Transport for StaleInvalidOnCommand {
        fn call(&self, request: Request) -> ClientResult<Response> {
            if let Request::worktree_check { ref branch, .. } = request
                && branch == "feat/delayed"
                && self
                    .force_invalid
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(Response::worktree_check(Ok(WorktreeNameCheck::Invalid {
                    reason: "stale check result".into(),
                })));
            }
            self.inner.call(request)
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            self.inner.subscribe()
        }
    }

    let temp = tempfile::Builder::new()
        .prefix("1213-m2-r4-r5-")
        .tempdir()
        .unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "init\n").unwrap();
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "init"]);
    run_git(&repo, &["branch", "release"]);
    let repo_str = repo.to_string_lossy().into_owned();
    let force_invalid = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        let core = root.app_store.read(cx).test_core.clone();
        root.app_store.update(cx, |store, _| {
            store.client =
                runner_core::protocol::DaemonClient::new(Arc::new(StaleInvalidOnCommand {
                    inner: runner_daemon::daemon::InProcessTransport(core),
                    force_invalid: force_invalid.clone(),
                }));
        });
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&repo_str, cx));
        page = Some(launcher);
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| h.read_root(|_, cx| launcher.read(cx).has_checkout()),
        "repo checkout loaded",
    );

    // 1. R4: open form 1, wait for real worktree_default_base ("main"), then suspend form 1's
    // Invalid worktree_check reply right before applying.
    let mut check_gate_1 = None;
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| view.enter_new_worktree(window, cx));
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                launcher.read(cx).new_worktree_default_base_for_test() == Some("main")
            })
        },
        "form 1 worktree_default_base completed on main",
    );
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            check_gate_1 = Some(view.stage_worktree_check_gate_for_test());
            force_invalid.store(true, std::sync::atomic::Ordering::SeqCst);
            view.set_new_worktree_branch_for_test("feat/delayed", cx);
        });
    });
    let check_gate_1 = check_gate_1.unwrap();
    harness.wait(
        |_| check_gate_1.is_entered(),
        "form 1 worktree_check entered apply gate",
    );

    // Exit form 1 while its Invalid reply is still parked.
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| view.exit_new_worktree(window, cx));
    });

    // 2. R5: open form 2 on "main", switch the repo's default to "release" while the SAME form 2
    // stays open, then type "feat/delayed" -> default_base and worktree_spec both update to "release".
    let mut default_gate_2 = None;
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            default_gate_2 = Some(view.stage_default_base_gate_for_test());
            view.enter_new_worktree(window, cx);
        });
    });
    let default_gate_2 = default_gate_2.unwrap();
    harness.wait(
        |_| default_gate_2.is_entered(),
        "form 2 default_base entered gate",
    );
    let default_applied_2 = default_gate_2.release();
    harness.wait(
        |_| default_applied_2.is_applied(),
        "form 2 default_base applied main",
    );
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                launcher.read(cx).new_worktree_default_base_for_test() == Some("main")
            })
        },
        "form 2 initial default_base recorded main",
    );

    // Change repo default while the SAME form 2 stays open.
    run_git(&repo, &["switch", "-q", "release"]);
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_new_worktree_branch_for_test("feat/delayed", cx)
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                let view = launcher.read(cx);
                view.new_worktree_default_base_for_test() == Some("release")
                    && matches!(
                        view.new_worktree_check_state(),
                        Some(WorktreeNameCheck::NewBranch { base, .. }) if base == "release"
                    )
            })
        },
        "same form picked up switched default base release",
    );

    // 3. Release form 1's delayed Invalid callback and wait until it completes against ChatLauncher.
    let applied_1 = check_gate_1.release();
    harness.wait(
        |_| applied_1.is_applied(),
        "stale form 1 callback completed and dropped",
    );
    harness.act(|_, _, cx| {
        let view = launcher.read(cx);
        assert!(view.new_worktree_allows_start());
        assert_eq!(view.new_worktree_default_base_for_test(), Some("release"));
        assert_eq!(
            view.new_worktree_base_label_for_test().as_deref(),
            Some("release")
        );
        assert_eq!(
            view.new_worktree_check_state().map(
                |c| matches!(c, WorktreeNameCheck::NewBranch { base, .. } if base == "release")
            ),
            Some(true)
        );
        assert_eq!(
            view.worktree_spec(),
            Some(WorktreeSpec {
                branch: "feat/delayed".into(),
                base: Some("release".into()),
            })
        );
    });
}

#[test]
fn launcher_pickers_drop_stale_replies_across_picker_and_repo_switches() {
    let temp = tempfile::Builder::new()
        .prefix("1213-m2-r9-")
        .tempdir()
        .unwrap();
    let run_git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let setup_repo = |name: &str, branch: &str, extra_branch: &str| {
        let dir = temp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        run_git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README.md"), format!("{name}\n")).unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-q", "-m", "init"]);
        run_git(&dir, &["branch", extra_branch]);
        let wt = dir.join(".worktrees").join(branch.replace('/', "-"));
        run_git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                wt.to_str().unwrap(),
                "main",
            ],
        );
        dir.to_string_lossy().into_owned()
    };

    let repo_a = setup_repo("repo-a", "feat/wt-a", "branch-a");
    let repo_b = setup_repo("repo-b", "feat/wt-b", "branch-b");

    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&repo_a, cx));
        page = Some(launcher);
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| h.read_root(|_, cx| launcher.read(cx).has_checkout()),
        "repo-a checkout loaded",
    );

    // 1. Checkout picker: suspend repo-a's files_worktrees reply, switch to repo-b and open Checkout,
    // wait for feat/wt-b, then release repo-a's callback and confirm feat/wt-a does not clobber repo-b.
    let mut gate_ckpt_a = None;
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            gate_ckpt_a = Some(view.stage_checkout_picker_gate_for_test());
            view.toggle_checkout_picker(window, cx);
        });
    });
    let gate_ckpt_a = gate_ckpt_a.unwrap();
    harness.wait(
        |_| gate_ckpt_a.is_entered(),
        "repo-a checkout picker entered apply gate",
    );

    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            view.toggle_checkout_picker(window, cx);
            view.set_cwd_for_test(&repo_b, cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).checkout,
                    Some(WorktreeCheckout::Git { ref top, .. })
                        if runner_core::app_paths::same_checkout_path(
                            top,
                            std::path::Path::new(&repo_b),
                        )
                )
            })
        },
        "switched to repo-b checkout",
    );
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| view.toggle_checkout_picker(window, cx));
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                launcher
                    .read(cx)
                    .checkout_picker_labels_for_test()
                    .is_some_and(|items| items.iter().any(|b| b == "feat/wt-b"))
            })
        },
        "repo-b checkout picker loaded feat/wt-b",
    );

    let applied_ckpt_a = gate_ckpt_a.release();
    harness.wait(
        |_| applied_ckpt_a.is_applied(),
        "stale repo-a checkout picker callback completed and dropped",
    );
    harness.act(|_, _, cx| {
        let items = launcher.read(cx).checkout_picker_labels_for_test().unwrap();
        assert!(
            items.iter().any(|b| b == "feat/wt-b"),
            "missing feat/wt-b: {items:?}"
        );
        assert!(
            !items.iter().any(|b| b == "feat/wt-a"),
            "stale repo-a worktree clobbered repo-b picker: {items:?}"
        );
    });

    // 2. Base picker: suspend repo-b's changes_branches reply, exit & switch to repo-a, reopen New worktree
    // and Base picker on repo-a, then release repo-b's callback and confirm branch-b does not clobber repo-a.
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            view.toggle_checkout_picker(window, cx);
            view.enter_new_worktree(window, cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                launcher
                    .read(cx)
                    .new_worktree_default_base_for_test()
                    .is_some()
            })
        },
        "repo-b new worktree default base ready",
    );
    let mut gate_base_b = None;
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            gate_base_b = Some(view.stage_base_picker_gate_for_test());
            view.toggle_base_picker_for_test(window, cx);
        });
    });
    let gate_base_b = gate_base_b.unwrap();
    harness.wait(
        |_| gate_base_b.is_entered(),
        "repo-b base picker entered apply gate",
    );

    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            view.exit_new_worktree(window, cx);
            view.set_cwd_for_test(&repo_a, cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).checkout,
                    Some(WorktreeCheckout::Git { ref top, .. })
                        if runner_core::app_paths::same_checkout_path(
                            top,
                            std::path::Path::new(&repo_a),
                        )
                )
            })
        },
        "switched back to repo-a checkout",
    );
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| view.enter_new_worktree(window, cx));
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                launcher
                    .read(cx)
                    .new_worktree_default_base_for_test()
                    .is_some()
            })
        },
        "repo-a new worktree default base ready",
    );
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| view.toggle_base_picker_for_test(window, cx));
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                launcher
                    .read(cx)
                    .base_picker_labels_for_test()
                    .is_some_and(|items| items.iter().any(|l| l == "branch-a"))
            })
        },
        "repo-a base picker loaded branch-a",
    );

    let applied_base_b = gate_base_b.release();
    harness.wait(
        |_| applied_base_b.is_applied(),
        "stale repo-b base picker callback completed and dropped",
    );
    harness.act(|_, _, cx| {
        let items = launcher.read(cx).base_picker_labels_for_test().unwrap();
        assert!(
            items.iter().any(|l| l == "branch-a"),
            "missing branch-a: {items:?}"
        );
        assert!(
            !items.iter().any(|l| l == "branch-b"),
            "stale repo-b branch clobbered repo-a base picker: {items:?}"
        );
    });
}

#[test]
fn choosing_no_project_returns_to_the_default_directory() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let projects = project_fixture(&mut harness);
    open_tab_in(&mut harness, Some(&projects[0].id));
    harness.act(|root, window, cx| root.open_new_tab_modal(&NewTab, window, cx));
    assert_eq!(
        page_directory(&mut harness),
        projects[0].cwd.as_deref().unwrap()
    );
    let default_directory =
        harness.read_root(|root, cx| local_default_directory(root.settings(cx)).unwrap());
    assert_ne!(default_directory, projects[0].cwd.as_deref().unwrap());
    harness.act(|root, window, cx| {
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            let picker = launcher.project.select();
            picker.update(cx, |select, cx| select.set_value(String::new(), cx));
            launcher.choose_project("", cx);
        });
    });
    assert_eq!(page_picker(&mut harness), (ProjectScope::Root, false));
    assert_eq!(page_directory(&mut harness), default_directory);
}

#[test]
fn choosing_a_project_clears_a_new_worktree_draft_when_the_folder_stays() {
    use runner_core::protocol::worktree::WorktreeNameCheck;

    let tmp = tempfile::Builder::new()
        .prefix("launcher-repick-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_launcher_git_repo(&repo);
    let repo_str = repo.to_string_lossy().into_owned();
    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut project_id = String::new();
    harness.act(|root, _, cx| {
        project_id = root
            .core(cx)
            .project_create_checked("Repo".into(), Some(repo_str.clone()))
            .unwrap()
            .id;
        root.app_store.update(cx, |store, _| {
            store.settings.default_working_dir = repo_str.clone();
        });
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                root.app_store
                    .read(cx)
                    .projects
                    .iter()
                    .any(|project| project.id == project_id)
            })
        },
        "project listed",
    );
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_launcher_page(
            ProjectScope::Project(project_id.clone()),
            Step::Start,
            false,
            window,
            cx,
        );
        page = Some(root.render_launcher(None, true, window, cx));
    });
    let launcher = page.unwrap();

    // Re-picking the project, then No project whose default is the same
    // folder: neither moves the folder, and both drop the draft.
    for pick in [project_id.clone(), String::new()] {
        harness.wait(
            |h| {
                h.read_root(|_, cx| {
                    let view = launcher.read(cx);
                    view.has_checkout() && view.cwd.read(cx).text() == repo_str
                })
            },
            "launcher at the repository's main checkout",
        );
        harness.act(|_, window, cx| {
            launcher.update(cx, |view, cx| view.enter_new_worktree(window, cx));
        });
        harness.wait(
            |h| {
                h.read_root(|_, cx| {
                    launcher
                        .read(cx)
                        .new_worktree_base_label_for_test()
                        .is_some()
                })
            },
            "New worktree form with its default base",
        );
        harness.act(|_, _, cx| {
            launcher.update(cx, |view, cx| {
                view.set_new_worktree_branch_for_test("feat/draft", cx);
            });
        });
        harness.wait(
            |h| {
                h.read_root(|_, cx| {
                    matches!(
                        launcher.read(cx).new_worktree_check_state(),
                        Some(WorktreeNameCheck::NewBranch { .. })
                    )
                })
            },
            "draft branch checked",
        );
        harness.act(|_, _, cx| launcher.update(cx, |view, cx| view.choose_project(&pick, cx)));
        harness.wait(
            |h| {
                h.read_root(|_, cx| {
                    let view = launcher.read(cx);
                    !view.new_worktree_is_open()
                        && view.worktree_spec().is_none()
                        && view.has_checkout()
                        && view.cwd.read(cx).text() == repo_str
                })
            },
            "the pick leaves New worktree mode in the same folder",
        );
    }
}

#[test]
fn choosing_no_project_stays_no_project_when_the_default_is_a_linked_worktree() {
    use runner_core::protocol::files::WorktreeKind;
    use runner_core::protocol::worktree::WorktreeCheckout;

    let tmp = tempfile::Builder::new()
        .prefix("launcher-no-project-wt-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    let outside = tmp.path().join("outside-wt");
    std::fs::create_dir_all(&repo).unwrap();
    init_launcher_git_repo(&repo);
    let out = std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/outside",
            outside.to_str().unwrap(),
            "main",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let repo_str = repo.to_string_lossy().into_owned();
    let outside_str = outside.to_string_lossy().into_owned();
    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut project_id = String::new();
    harness.act(|root, _, cx| {
        project_id = root
            .core(cx)
            .project_create_checked("Repo".into(), Some(repo_str.clone()))
            .unwrap()
            .id;
        root.app_store.update(cx, |store, _| {
            store.settings.default_working_dir = outside_str.clone();
        });
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                root.app_store
                    .read(cx)
                    .projects
                    .iter()
                    .any(|project| project.id == project_id)
            })
        },
        "project listed",
    );
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_launcher_page(
            ProjectScope::Project(project_id.clone()),
            Step::Start,
            false,
            window,
            cx,
        );
        page = Some(root.render_launcher(None, true, window, cx));
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                let view = launcher.read(cx);
                matches!(
                    view.checkout,
                    Some(WorktreeCheckout::Git {
                        kind: WorktreeKind::Main,
                        ..
                    })
                ) && view.cwd.read(cx).text() == repo_str
            })
        },
        "launcher at the project's main checkout",
    );

    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            let picker = view.project.select();
            picker.update(cx, |select, cx| select.set_value(String::new(), cx));
            view.choose_project("", cx);
        });
    });
    // The linked worktree's checkout arrives with its main checkout, the
    // project's folder; No project must survive it.
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                let view = launcher.read(cx);
                matches!(
                    view.checkout,
                    Some(WorktreeCheckout::Git {
                        kind: WorktreeKind::Linked,
                        ..
                    })
                ) && view.project.scope() == ProjectScope::Root
                    && view.project.select().read(cx).value().is_empty()
                    && view.cwd.read(cx).text() == outside_str
            })
        },
        "No project kept after the linked worktree's checkout is applied",
    );
}

struct RecordChatStart {
    inner: runner_daemon::daemon::InProcessTransport,
    started: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
}

impl runner_core::protocol::Transport for RecordChatStart {
    fn call(
        &self,
        request: runner_core::protocol::Request,
    ) -> runner_core::protocol::ClientResult<runner_core::protocol::Response> {
        if let runner_core::protocol::Request::session_start_direct_with_speed { role_id, .. } =
            &request
        {
            self.started.lock().unwrap().push(Some(role_id.clone()));
            return Ok(
                runner_core::protocol::Response::session_start_direct_with_speed(Err(
                    runner_core::protocol::ClientError::msg("recorded start"),
                )),
            );
        }
        if let runner_core::protocol::Request::session_start_chat { args } = &request {
            self.started.lock().unwrap().push(args.role_id.clone());
            return Ok(runner_core::protocol::Response::session_start_chat(Err(
                runner_core::protocol::ClientError::msg("recorded start"),
            )));
        }
        self.inner.call(request)
    }

    fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
        self.inner.subscribe()
    }
}

#[test]
fn start_step_scrolls_past_six_keeps_pinned_rows_and_handles_digits_fades_and_wheel() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let started = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut view = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, cx| {
            store.client =
                runner_core::protocol::DaemonClient::new(std::sync::Arc::new(RecordChatStart {
                    inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
                    started: started.clone(),
                }));
            store.replace_roles(
                (1..=9)
                    .map(|n| {
                        crate::surfaces::start_chat::tests::test_role(&format!("{n:02}"), "codex")
                    })
                    .collect(),
                cx,
            );
        });
        let target = root.front_page_client(cx).target;
        root.launchers.reset_page(&target, cx);
        root.set_route(AppRoute::Chat, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            launcher.runtimes = vec![agent()];
            launcher.default_runtime = "codex".into();
            launcher.crews = (1..=3)
                .map(|n| CrewEntry {
                    id: format!("crew-{n:02}"),
                    name: format!("Role crew {n:02}"),
                    handles: vec!["coder".into()],
                    roles: 1,
                    slots: None,
                })
                .collect();
            cx.notify();
        });
        view = Some(launcher);
    });
    harness.visual.run_until_parked();
    let launcher = view.unwrap();

    harness.act(|_, _, cx| {
        let rows = launcher.read(cx).rows(cx).0;
        assert_eq!(
            rows.len(),
            13,
            "10 ranked rows + Terminal + Files + Mission"
        );
        assert_eq!(rows[10].choice, Choice::Terminal);
        assert_eq!(rows[11].choice, Choice::Files);
        assert_eq!(rows[12].choice, Choice::Mission);
    });

    let scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .expect("more than six ranked rows render in a scroll container");
    assert!(
        (scroll.size.height - px(6. * model::COMPACT_ROW)).abs() < px(1.5),
        "scroll area should be six rows tall: {scroll:?}"
    );
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_none());
    let bottom_fade = harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .expect("bottom fade shows while rows are hidden below");
    let scrollbar = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLLBAR")
        .expect("overflowing list mounts the app scrollbar");
    assert!(harness.visual.debug_bounds("SCROLLBAR_THUMB").is_none());
    harness
        .visual
        .simulate_mouse_move(scroll.center(), None, Default::default());
    harness.visual.run_until_parked();
    let thumb = harness
        .visual
        .debug_bounds("SCROLLBAR_THUMB")
        .expect("hovering the list reveals the app scrollbar thumb");
    assert!(
        thumb.left() >= scrollbar.left() - px(0.5) && thumb.right() <= scrollbar.right() + px(0.5),
        "scrollbar thumb {thumb:?} must sit inside launcher scrollbar gutter {scrollbar:?}"
    );

    // Badges 1-9 on the first nine ranked rows, none on the tenth, shortcuts on pinned rows.
    for index in 0..9 {
        assert!(
            harness
                .visual
                .debug_bounds(Box::leak(
                    format!("LAUNCHER_BADGE:{index}").into_boxed_str()
                ))
                .is_some(),
            "row {index} should have a number badge"
        );
    }
    assert!(
        harness.visual.debug_bounds("LAUNCHER_BADGE:9").is_none(),
        "tenth ranked row must have no badge"
    );
    let terminal_hint_before = harness.visual.debug_bounds("LAUNCHER_BADGE:10").is_some();
    if cfg!(target_os = "macos") {
        assert!(terminal_hint_before);
        assert!(harness.visual.debug_bounds("LAUNCHER_BADGE:11").is_some());
        assert!(harness.visual.debug_bounds("LAUNCHER_BADGE:12").is_some());
    } else {
        // Non-macOS modifiers (e.g. Ctrl+Shift+M) may exceed one third of the
        // 440 px card and intentionally drop across all three tiles before labels clip.
        let shown = [10, 11, 12].map(|index| {
            harness
                .visual
                .debug_bounds(Box::leak(
                    format!("LAUNCHER_BADGE:{index}").into_boxed_str(),
                ))
                .is_some()
        });
        assert!(
            shown.iter().all(|&v| v == shown[0]),
            "footer shortcut hints must show or drop together across all tiles: {shown:?}"
        );
    }

    let terminal_before = harness.visual.debug_bounds("LAUNCHER_ROW:10").unwrap();
    let files_before = harness.visual.debug_bounds("LAUNCHER_ROW:11").unwrap();
    let mission_before = harness.visual.debug_bounds("LAUNCHER_ROW:12").unwrap();
    assert!(terminal_before.top() > scroll.bottom());
    assert!((files_before.top() - terminal_before.top()).abs() <= px(1.));
    assert!(files_before.left() > terminal_before.right());
    assert!((mission_before.top() - terminal_before.top()).abs() <= px(1.));
    assert!(mission_before.left() > files_before.right());

    // Clicking a row covered by the bottom fade still activates the row (fade is paint-only).
    let row5 = harness.visual.debug_bounds("LAUNCHER_ROW:5").unwrap();
    let fade_click_y =
        (row5.top().max(bottom_fade.top()) + row5.bottom().min(bottom_fade.bottom())) / 2.;
    assert!(row5.bottom() > bottom_fade.top());
    harness.visual.simulate_click(
        gpui::point(row5.center().x, fade_click_y),
        Default::default(),
    );
    harness.wait(
        |h| {
            started.lock().unwrap().as_slice() == [Some("role-05".to_owned())]
                && h.read_root(|_, cx| launcher.read(cx).pending.is_none())
        },
        "bottom fade click starts role-05 and clears pending",
    );
    started.lock().unwrap().clear();

    // Digits 5-9 start ranked rows 5-9 while search is empty; 0 types into search.
    harness.act(|_, window, cx| {
        launcher.update(cx, |launcher, cx| launcher.focus(window, cx));
    });
    for (offset, digit) in (5..=9).enumerate() {
        let expected_len = offset + 1;
        harness.visual.simulate_keystrokes(&digit.to_string());
        harness.wait(
            |h| {
                started.lock().unwrap().len() == expected_len
                    && h.read_root(|_, cx| launcher.read(cx).pending.is_none())
            },
            "digit shortcut records start and clears pending",
        );
    }
    assert_eq!(
        started.lock().unwrap().as_slice(),
        &[
            Some("role-04".to_owned()),
            Some("role-05".to_owned()),
            Some("role-06".to_owned()),
            Some("role-07".to_owned()),
            Some("role-08".to_owned()),
        ]
    );
    started.lock().unwrap().clear();
    harness.visual.simulate_keystrokes("0");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        assert_eq!(launcher.read(cx).query.read(cx).text(), "0");
    });
    harness.visual.simulate_keystrokes("backspace");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        assert_eq!(launcher.read(cx).query.read(cx).text(), "");
    });

    // Wheel scrolling moves the list and shows both fades in the middle without changing selection or moving pinned rows.
    let scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .unwrap();
    let terminal_before_wheel = harness.visual.debug_bounds("LAUNCHER_ROW:10").unwrap();
    let mission_before_wheel = harness.visual.debug_bounds("LAUNCHER_ROW:11").unwrap();
    harness.visual.simulate_event(gpui::ScrollEvent {
        position: scroll.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-60.))),
        ..Default::default()
    });
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let view = launcher.read(cx);
        assert!(view.list_scroll.offset().y < px(0.));
        assert_eq!(view.selected, 0, "wheel scroll must not change selection");
    });
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_some());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .is_some());
    assert_eq!(
        harness.visual.debug_bounds("LAUNCHER_ROW:10"),
        Some(terminal_before_wheel)
    );
    assert_eq!(
        harness.visual.debug_bounds("LAUNCHER_ROW:11"),
        Some(mission_before_wheel)
    );

    // Reset to top, then walk every ranked row with down, through pinned rows, and wrap.
    harness.act(|_, window, cx| {
        launcher.update(cx, |launcher, cx| {
            launcher.selected = 0;
            launcher.list_scroll.set_offset(gpui::point(px(0.), px(0.)));
            launcher.focus(window, cx);
            cx.notify();
        });
    });
    harness.visual.run_until_parked();
    for index in 1..10 {
        harness.visual.simulate_keystrokes("down");
        harness.visual.run_until_parked();
        let scroll = harness
            .visual
            .debug_bounds("LAUNCHER_RANKED_SCROLL")
            .unwrap();
        let row = harness
            .visual
            .debug_bounds(Box::leak(format!("LAUNCHER_ROW:{index}").into_boxed_str()))
            .unwrap();
        assert!(
            row.top() >= scroll.top() - px(0.5) && row.bottom() <= scroll.bottom() + px(0.5),
            "row {index} ({row:?}) must stay fully visible in {scroll:?}"
        );
    }
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_some());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .is_none());

    // Down from last ranked row reaches Files, then Terminal, then Mission, then wraps to row 0 at the top.
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, 10));
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, 11));
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, 12));
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, 0));
    let row0 = harness.visual.debug_bounds("LAUNCHER_ROW:0").unwrap();
    let scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .unwrap();
    assert!(row0.top() >= scroll.top() - px(0.5) && row0.bottom() <= scroll.bottom() + px(0.5));
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_none());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .is_some());

    // Up from row 0 wraps to Mission, then Terminal, then Files, then scrolls the last ranked row into view.
    harness.visual.simulate_keystrokes("up up up up");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, 9));
    let row9 = harness.visual.debug_bounds("LAUNCHER_ROW:9").unwrap();
    let scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .unwrap();
    assert!(row9.top() >= scroll.top() - px(0.5) && row9.bottom() <= scroll.bottom() + px(0.5));
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_some());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .is_none());

    // Searching across roles and crews scrolls as one list, hides ranked badges, and types digits.
    harness.visual.simulate_input("Role");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let rows = launcher.read(cx).rows(cx).0;
        let ranked = rows.iter().filter(|row| !row.pinned).count();
        assert_eq!(ranked, 12, "9 roles + 3 matching crews scroll as one list");
    });
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .is_some());
    assert!(harness.visual.debug_bounds("LAUNCHER_BADGE:0").is_none());
    assert!(
        harness
            .visual
            .debug_bounds("LAUNCHER_TILE_TERMINAL")
            .is_some(),
        "Terminal tile persists while searching"
    );
    assert_eq!(
        harness.visual.debug_bounds("LAUNCHER_BADGE:12").is_some(),
        terminal_hint_before,
        "Terminal preserves its shortcut hint visibility while searching"
    );
    harness.visual.simulate_keystrokes("7");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        assert_eq!(launcher.read(cx).query.read(cx).text(), "Role7");
    });
    assert!(started.lock().unwrap().is_empty());

    // Six or fewer ranked rows render no scroll container, no scrollbar, and no fades.
    harness.act(|root, _, cx| {
        root.app_store.update(cx, |store, cx| {
            store.replace_roles(
                (1..=5)
                    .map(|n| {
                        crate::surfaces::start_chat::tests::test_role(&format!("{n:02}"), "codex")
                    })
                    .collect(),
                cx,
            );
        });
        launcher.update(cx, |launcher, cx| {
            launcher.query.update(cx, |field, cx| field.reset("", cx));
            cx.notify();
        });
    });
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let rows = launcher.read(cx).rows(cx).0;
        assert_eq!(rows.iter().filter(|row| !row.pinned).count(), 6);
    });
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .is_none());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLLBAR")
        .is_none());
    assert!(harness.visual.debug_bounds("SCROLLBAR_THUMB").is_none());
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_none());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .is_none());
}

#[test]
fn constrained_default_page_arrow_navigation_reveals_ranked_pinned_and_wrapped_rows() {
    let mut harness = modal_harness(1200., 400., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut view = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, cx| {
            store.replace_roles(
                (1..=9)
                    .map(|n| {
                        crate::surfaces::start_chat::tests::test_role(&format!("{n:02}"), "codex")
                    })
                    .collect(),
                cx,
            );
        });
        root.set_route(AppRoute::Chat, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            launcher.runtimes = vec![agent()];
            launcher.default_runtime = "codex".into();
            launcher.enable_sample_prompt(window, cx);
            launcher.focus(window, cx);
        });
        view = Some(launcher);
    });
    harness.visual.run_until_parked();
    let launcher = view.unwrap();

    let column = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
    let mission_initial = harness.visual.debug_bounds("LAUNCHER_ROW:12").unwrap();
    assert!(
        mission_initial.bottom() > column.bottom(),
        "400 px default page with sample prompt must clip footer below outer viewport (mission={mission_initial:?}, column={column:?})"
    );
    harness.act(|_, _, cx| {
        assert!(
            launcher.read(cx).column_scroll.max_offset().y >= px(1.),
            "outer launcher column must overflow vertically"
        );
    });

    let assert_visible = |harness: &mut ModalHarness, index: usize, ranked: bool| {
        let column = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
        let row = harness
            .visual
            .debug_bounds(Box::leak(format!("LAUNCHER_ROW:{index}").into_boxed_str()))
            .unwrap();
        assert!(
            row.top() >= column.top() - px(0.5) && row.bottom() <= column.bottom() + px(0.5),
            "row {index} ({row:?}) must be visible in outer column ({column:?})"
        );
        if ranked {
            let scroll = harness
                .visual
                .debug_bounds("LAUNCHER_RANKED_SCROLL")
                .unwrap();
            assert!(
                row.top() >= scroll.top() - px(0.5) && row.bottom() <= scroll.bottom() + px(0.5),
                "ranked row {index} ({row:?}) must be visible in inner scroll ({scroll:?})"
            );
        }
    };

    // Walk every ranked row and into all three footer tiles; every selected row must be visible in the outer viewport.
    for index in 1..13 {
        harness.visual.simulate_keystrokes("down");
        harness.visual.run_until_parked();
        harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, index));
        assert_visible(&mut harness, index, index < 10);
    }
    let scrolled_column_offset =
        harness.read_root(|_, cx| launcher.read(cx).column_scroll.offset().y);
    assert!(
        scrolled_column_offset < px(0.),
        "outer column must scroll down to reveal pinned rows"
    );

    // Wheel-scrolling the outer column moves it independently without changing selection or snapping back.
    let column = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
    let wheel_pos = gpui::point(column.center().x, column.top() + px(8.));
    harness.visual.simulate_event(gpui::ScrollEvent {
        position: wheel_pos,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(40.))),
        ..Default::default()
    });
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let view = launcher.read(cx);
        assert_eq!(
            view.selected, 12,
            "outer wheel scroll must not change selection"
        );
        assert!(
            view.column_scroll.offset().y > scrolled_column_offset,
            "outer wheel scroll must move column independently"
        );
    });

    // Shrink the window so row 0 is clipped above the outer viewport while Mission is at the bottom,
    // then wrap down from Mission -> row 0 and confirm the outer viewport scrolls back up to reveal row 0.
    harness
        .visual
        .simulate_resize(gpui::size(px(1200.), px(260.)));
    harness.act(|_, window, cx| {
        launcher.update(cx, |launcher, cx| {
            let max_y = launcher.column_scroll.max_offset().y;
            launcher
                .column_scroll
                .set_offset(gpui::point(px(0.), -max_y));
            launcher.focus(window, cx);
            cx.notify();
        });
    });
    harness.visual.run_until_parked();
    let column_short = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
    let scroll_short = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .unwrap();
    assert!(
        scroll_short.top() < column_short.top(),
        "top of ranked list must be clipped above the short outer viewport before wrap"
    );
    harness.visual.simulate_keystrokes("down");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, 0));
    assert_visible(&mut harness, 0, true);

    // Restore 400 px height and top scroll offset, then wrap up from row 0 -> Mission -> Terminal -> last ranked row.
    harness
        .visual
        .simulate_resize(gpui::size(px(1200.), px(400.)));
    harness.act(|_, window, cx| {
        launcher.update(cx, |launcher, cx| {
            launcher
                .column_scroll
                .set_offset(gpui::point(px(0.), px(0.)));
            launcher.focus(window, cx);
            cx.notify();
        });
    });
    harness.visual.run_until_parked();
    for (index, ranked) in [(12, false), (11, false), (10, false), (9, true)] {
        harness.visual.simulate_keystrokes("up");
        harness.visual.run_until_parked();
        harness.act(|_, _, cx| assert_eq!(launcher.read(cx).selected, index));
        assert_visible(&mut harness, index, ranked);
    }
}

#[test]
fn selection_reset_supersedes_queued_scroll_to_item_before_draw() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut view = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, cx| {
            store.replace_roles(
                (1..=10)
                    .map(|n| {
                        crate::surfaces::start_chat::tests::test_role(&format!("{n:02}"), "codex")
                    })
                    .collect(),
                cx,
            );
        });
        root.set_route(AppRoute::Chat, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            launcher.runtimes = vec![agent()];
            launcher.default_runtime = "codex".into();
            launcher.crews = (1..=10)
                .map(|n| CrewEntry {
                    id: format!("crew-{n:02}"),
                    name: format!("Crew {n:02}"),
                    handles: vec!["coder".into()],
                    roles: 1,
                    slots: None,
                })
                .collect();
            launcher.focus(window, cx);
            cx.notify();
        });
        view = Some(launcher);
    });
    harness.visual.run_until_parked();
    let launcher = view.unwrap();

    let key_down = gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("down").unwrap(),
        is_held: false,
        prefer_character_input: false,
    };

    // Case 1: arrow to a later row, then edit the query before any draw occurs.
    harness.visual.update(|window, cx| {
        launcher.update(cx, |launcher, cx| {
            for _ in 0..9 {
                assert!(launcher.on_key(&key_down, window, cx));
            }
            assert_eq!(launcher.selected, 9);
            launcher
                .query
                .update(cx, |field, cx| field.reset("Role", cx));
        });
    });
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.selected, 0);
        assert_eq!(
            view.list_scroll.offset().y,
            px(0.),
            "query reset must supersede queued scroll_to_item before draw"
        );
    });
    let scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .unwrap();
    let row0 = harness.visual.debug_bounds("LAUNCHER_ROW:0").unwrap();
    assert!(row0.top() >= scroll.top() - px(0.5) && row0.bottom() <= scroll.bottom() + px(0.5));
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_none());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .is_some());

    // Case 2: arrow to a later row, then switch step to Crews before any draw occurs.
    harness.visual.update(|window, cx| {
        launcher.update(cx, |launcher, cx| {
            for _ in 0..9 {
                assert!(launcher.on_key(&key_down, window, cx));
            }
            assert_eq!(launcher.selected, 9);
            launcher.open_step(Step::Crews, window, cx);
        });
    });
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.step, Step::Crews);
        assert_eq!(view.selected, 0);
        assert_eq!(
            view.list_scroll.offset().y,
            px(0.),
            "step switch must supersede queued scroll_to_item before draw"
        );
    });
    let scroll = harness
        .visual
        .debug_bounds("LAUNCHER_RANKED_SCROLL")
        .unwrap();
    let row0 = harness.visual.debug_bounds("LAUNCHER_ROW:0").unwrap();
    assert!(row0.top() >= scroll.top() - px(0.5) && row0.bottom() <= scroll.bottom() + px(0.5));
    assert!(harness.visual.debug_bounds("LAUNCHER_FADE_TOP").is_none());
    assert!(harness
        .visual
        .debug_bounds("LAUNCHER_FADE_BOTTOM")
        .is_some());
}

#[test]
fn searchable_project_picker_filters_by_name_and_path_hides_no_project_and_keeps_unbound_cwd() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let alpha_dir = tempfile::tempdir().unwrap();
    let beta_dir = tempfile::tempdir().unwrap();
    let default_dir = tempfile::tempdir().unwrap();
    let alpha_path = alpha_dir.path().to_string_lossy().into_owned();
    let beta_path = beta_dir.path().to_string_lossy().into_owned();
    let default_path = default_dir.path().to_string_lossy().into_owned();
    let alpha_leaf = alpha_dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut alpha_id = String::new();
    let mut beta_id = String::new();
    let mut research_id = String::new();
    let mut page = None;
    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, _| {
            store.settings.default_working_dir = default_path.clone();
            store.revisions.settings += 1;
        });
        alpha_id = root
            .core(cx)
            .project_create_checked("Alpha App".into(), Some(alpha_path.clone()))
            .unwrap()
            .id;
        beta_id = root
            .core(cx)
            .project_create_checked("Beta Service".into(), Some(beta_path.clone()))
            .unwrap()
            .id;
        research_id = root
            .core(cx)
            .project_create_checked("Research".into(), None)
            .unwrap()
            .id;
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let projects = &root.app_store.read(cx).projects;
                projects.iter().any(|project| project.id == alpha_id)
                    && projects.iter().any(|project| project.id == beta_id)
                    && projects.iter().any(|project| project.id == research_id)
            })
        },
        "projects synced into store",
    );
    harness.act(|root, window, cx| {
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        page = Some(root.render_launcher(None, true, window, cx));
    });
    let launcher = page.unwrap();
    harness.visual.run_until_parked();

    let trigger = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
    harness
        .visual
        .simulate_click(trigger.center(), Default::default());
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_SEARCH").is_some());
    assert!(harness.bounds("STYLED_SELECT_FOOTER").is_some());
    harness.act(|_, window, cx| {
        let select = launcher.read(cx).project.select();
        let search_input = select.read(cx).search_input().unwrap();
        assert!(
            search_input.read(cx).focus_handle().is_focused(window),
            "opening the picker focuses Filter projects…"
        );
        assert_eq!(
            select.read(cx).visible_option_values(),
            vec![
                String::new(),
                alpha_id.clone(),
                beta_id.clone(),
                research_id.clone()
            ]
        );
    });

    // Filtering by bound path hides No project so Enter picks the top match immediately.
    harness.visual.simulate_input(&alpha_leaf);
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let select = launcher.read(cx).project.select();
        assert_eq!(
            select.read(cx).visible_option_values(),
            vec![alpha_id.clone()]
        );
    });
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.scope(), ProjectScope::Project(alpha_id.clone()));
        assert_eq!(view.cwd.read(cx).text(), alpha_path);
        assert!(view.query.read(cx).focus_handle().is_focused(window));
    });

    // Zero matches (including "directory", which must not falsely match "No default directory").
    let trigger = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
    harness
        .visual
        .simulate_click(trigger.center(), Default::default());
    harness.visual.run_until_parked();
    harness.visual.simulate_input("directory");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_EMPTY").is_some());
    harness.act(|_, _, cx| {
        let select = launcher.read(cx).project.select();
        assert!(select.read(cx).visible_option_values().is_empty());
    });
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    assert!(
        harness.bounds("STYLED_SELECT_MENU").is_some(),
        "Enter on zero matches keeps the picker open"
    );
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_none());
    harness.act(|_, window, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.scope(), ProjectScope::Project(alpha_id.clone()));
        assert!(
            view.query.read(cx).focus_handle().is_focused(window),
            "Esc returns focus to launcher search"
        );
    });

    // Selecting an unbound project keeps the launcher's current directory unchanged.
    let trigger = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
    harness
        .visual
        .simulate_click(trigger.center(), Default::default());
    harness.visual.run_until_parked();
    harness.visual.simulate_input("Res");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let select = launcher.read(cx).project.select();
        assert_eq!(
            select.read(cx).visible_option_values(),
            vec![research_id.clone()]
        );
    });
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.scope(), ProjectScope::Project(research_id.clone()));
        assert_eq!(
            view.cwd.read(cx).text(),
            alpha_path,
            "selecting an unbound project must keep current cwd unchanged"
        );
        assert!(view.query.read(cx).focus_handle().is_focused(window));
    });

    // Typing "no project" matches No project and restores Settings' default directory.
    let trigger = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
    harness
        .visual
        .simulate_click(trigger.center(), Default::default());
    harness.visual.run_until_parked();
    harness.visual.simulate_input("no project");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let select = launcher.read(cx).project.select();
        assert_eq!(select.read(cx).visible_option_values(), vec![String::new()]);
    });
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.scope(), ProjectScope::Root);
        assert_eq!(view.cwd.read(cx).text(), default_path);
        assert!(view.query.read(cx).focus_handle().is_focused(window));
    });

    // Arrow keys (down / up) navigate filtered matches and Enter picks the highlighted row.
    let trigger = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
    harness
        .visual
        .simulate_click(trigger.center(), Default::default());
    harness.visual.run_until_parked();
    harness.visual.simulate_input("a");
    harness.visual.run_until_parked();
    harness.act(|_, _, cx| {
        let select = launcher.read(cx).project.select();
        // Matches Alpha App, Beta Service, and Research (all contain 'a').
        assert_eq!(
            select.read(cx).visible_option_values(),
            vec![alpha_id.clone(), beta_id.clone(), research_id.clone()]
        );
    });
    harness.visual.simulate_keystrokes("down down up enter");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.scope(), ProjectScope::Project(beta_id.clone()));
        assert_eq!(view.cwd.read(cx).text(), beta_path);
        assert!(view.query.read(cx).focus_handle().is_focused(window));
    });
}

#[test]
fn locked_plus_on_unbound_project_seeds_cwd_from_most_recent_tab_then_default_dir() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let default_dir = tempfile::tempdir().unwrap();
    let bound_dir = tempfile::tempdir().unwrap();
    let tab_a_dir = tempfile::tempdir().unwrap();
    let tab_b_dir = tempfile::tempdir().unwrap();
    let default_path = default_dir.path().to_string_lossy().into_owned();
    let bound_path = bound_dir.path().to_string_lossy().into_owned();
    let tab_a_path = tab_a_dir.path().to_string_lossy().into_owned();
    let tab_b_path = tab_b_dir.path().to_string_lossy().into_owned();
    let mut bound_id = String::new();
    let mut research_id = String::new();
    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, _| {
            store.settings.default_working_dir = default_path.clone();
            store.revisions.settings += 1;
        });
        bound_id = root
            .core(cx)
            .project_create_checked("Bound".into(), Some(bound_path.clone()))
            .unwrap()
            .id;
        research_id = root
            .core(cx)
            .project_create_checked("Research".into(), None)
            .unwrap()
            .id;
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let store = root.app_store.read(cx);
                store.projects.iter().any(|project| project.id == bound_id)
                    && store
                        .projects
                        .iter()
                        .any(|project| project.id == research_id)
                    && store.nodes.iter().any(|node| {
                        node.node_type == runner_core::protocol::node::NodeType::Project
                            && node.ref_id.as_deref() == Some(research_id.as_str())
                    })
            })
        },
        "bound and unbound projects synced into store",
    );
    harness.act(|root, window, cx| {
        // First open on the bound project so cwd is bound_path.
        root.open_sidebar_chat_modal(ProjectScope::Project(bound_id.clone()), window, cx);
        let view = root.render_launcher(None, true, window, cx);
        assert_eq!(view.read(cx).cwd.read(cx).text(), bound_path);
    });

    // Clicking + on an empty unbound project falls back to Settings' default working directory.
    harness.act(|root, window, cx| {
        root.open_sidebar_chat_modal(ProjectScope::Project(research_id.clone()), window, cx);
        let view = root.render_launcher(None, true, window, cx);
        assert_eq!(
            view.read(cx).scope(),
            ProjectScope::Project(research_id.clone())
        );
        assert!(view.read(cx).project.select().read(cx).is_disabled());
        assert_eq!(view.read(cx).cwd.read(cx).text(), default_path);
    });

    // With blank Settings default dir and no tabs, falls back to home directory.
    let expected_home = runner_core::app_paths::home_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    harness.act(|root, window, cx| {
        root.app_store.update(cx, |store, _| {
            store.settings.default_working_dir.clear();
            store.revisions.settings += 1;
        });
        root.open_sidebar_chat_modal(ProjectScope::Project(research_id.clone()), window, cx);
        let view = root.render_launcher(None, true, window, cx);
        assert_eq!(view.read(cx).cwd.read(cx).text(), expected_home);
    });

    // Seed two tabs inside the unbound project with different cwds and timestamps.
    harness.act(|root, window, cx| {
        let project_node_id = root
            .app_store
            .read(cx)
            .nodes
            .iter()
            .find(|node| {
                node.node_type == runner_core::protocol::node::NodeType::Project
                    && node.ref_id.as_deref() == Some(research_id.as_str())
            })
            .unwrap()
            .id
            .clone();
        let make_tab = |tab_id: &str,
                        session_id: &str,
                        position: i64,
                        created_at: &str,
                        last_viewed_at: Option<&str>| {
            let mut layout = PaneLayout::single(Some(session_id), &[]);
            layout.id = tab_id.to_owned();
            runner_core::protocol::node::NodeRow {
                id: tab_id.to_owned(),
                parent_id: Some(project_node_id.clone()),
                position,
                node_type: runner_core::protocol::node::NodeType::Tab,
                name: Some(tab_id.to_owned()),
                ref_id: None,
                layout: Some(layout.serialize().unwrap()),
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: last_viewed_at.map(str::to_owned),
                created_at: created_at.to_owned(),
            }
        };
        let make_session = |session_id: &str, cwd: &str, started_at: &str| {
            runner_core::protocol::DirectSessionEntry {
                claude_account: None,
                session_id: session_id.to_owned(),
                project_id: Some(research_id.clone()),
                role_id: None,
                handle: Some("codex".into()),
                agent_runtime: "codex".into(),
                agent_command: "codex".into(),
                agent_model: None,
                agent_effort: None,
                display_name: "Codex".into(),
                status: runner_core::protocol::SessionStatus::Stopped,
                title: None,
                live_title: None,
                cwd: Some(cwd.to_owned()),
                execution_target: Default::default(),
                started_at: chrono::DateTime::parse_from_rfc3339(started_at)
                    .ok()
                    .map(|dt| dt.with_timezone(&chrono::Utc)),
                stopped_at: None,
                resumable: false,
                native_fork: false,
                forkable: false,
                agent_session_key: None,
                pinned: false,
                archived_at: None,
            }
        };
        root.app_store.update(cx, |store, _| {
            store.nodes.push(make_tab(
                "tab-older",
                "sess-older",
                0,
                "2026-12-01T10:00:00Z",
                None,
            ));
            store.nodes.push(make_tab(
                "tab-newer",
                "sess-newer",
                1,
                "2026-12-01T11:00:00Z",
                None,
            ));
            store.sessions.push(make_session(
                "sess-older",
                &tab_a_path,
                "2026-12-01T10:00:00Z",
            ));
            store.sessions.push(make_session(
                "sess-newer",
                &tab_b_path,
                "2026-12-01T11:00:00Z",
            ));
        });
        root.open_sidebar_chat_modal(ProjectScope::Project(research_id.clone()), window, cx);
        let view = root.render_launcher(None, true, window, cx);
        assert_eq!(
            view.read(cx).cwd.read(cx).text(),
            tab_b_path,
            "newest created tab's cwd seeds locked + on unbound project"
        );

        // Once the older tab is viewed more recently, it becomes the seed directory.
        root.app_store.update(cx, |store, _| {
            let older = store
                .nodes
                .iter_mut()
                .find(|node| node.id == "tab-older")
                .unwrap();
            older.last_viewed_at = Some("2026-12-01T12:00:00Z".into());
        });
        root.open_sidebar_chat_modal(ProjectScope::Project(research_id.clone()), window, cx);
        let view = root.render_launcher(None, true, window, cx);
        assert_eq!(
            view.read(cx).cwd.read(cx).text(),
            tab_a_path,
            "most recently viewed tab's cwd supersedes older activity"
        );
    });
}

type RecordedStartCalls = std::sync::Arc<std::sync::Mutex<Vec<(ProjectScope, Option<String>)>>>;

fn record_start_cwds(store: &mut AppStore, calls: RecordedStartCalls) {
    struct RecordStartCwd {
        inner: runner_daemon::daemon::InProcessTransport,
        calls: RecordedStartCalls,
    }
    impl runner_core::protocol::Transport for RecordStartCwd {
        fn call(
            &self,
            request: runner_core::protocol::Request,
        ) -> runner_core::protocol::ClientResult<runner_core::protocol::Response> {
            if let runner_core::protocol::Request::session_start_chat { args } = &request {
                self.calls.lock().unwrap().push((
                    args.scope.clone().unwrap_or(ProjectScope::Infer),
                    args.cwd.clone(),
                ));
                return Ok(runner_core::protocol::Response::session_start_chat(Err(
                    runner_core::protocol::ClientError::msg("recorded launch"),
                )));
            }
            if let runner_core::protocol::Request::session_start_direct_with_speed {
                scope,
                cwd,
                ..
            } = &request
            {
                self.calls
                    .lock()
                    .unwrap()
                    .push((scope.clone(), cwd.clone()));
                return Ok(
                    runner_core::protocol::Response::session_start_direct_with_speed(Err(
                        runner_core::protocol::ClientError::msg("recorded launch"),
                    )),
                );
            }
            self.inner.call(request)
        }
        fn subscribe(&self) -> Box<dyn runner_core::protocol::EventSubscription> {
            self.inner.subscribe()
        }
    }
    store.client = runner_core::protocol::DaemonClient::new(std::sync::Arc::new(RecordStartCwd {
        inner: runner_daemon::daemon::InProcessTransport(store.test_core.clone()),
        calls,
    }));
}

#[test]
fn role_chat_honors_explicit_project_directory() {
    for (locked, pick) in [(false, true), (true, false), (false, false)] {
        let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
        let projects = project_fixture(&mut harness);
        let project = &projects[0];
        let scope = ProjectScope::Project(project.id.clone());
        let recorded = RecordedStartCalls::default();
        let mut role = crate::surfaces::start_chat::tests::test_role("coder", "codex");
        role.working_dir = projects[1].cwd.clone();

        harness.act(|root, window, cx| {
            root.start_chat_modal = None;
            root.app_store.update(cx, |store, cx| {
                record_start_cwds(store, recorded.clone());
                store.replace_roles(vec![role.clone()], cx);
            });
            if pick {
                root.open_role_chat_launcher(Some(RolePreselect::Id(role.id.clone())), window, cx);
            } else {
                root.open_launcher_page(scope.clone(), Step::Start, locked, window, cx);
            }
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |view, cx| {
                if pick {
                    view.choose_project(&project.id, cx);
                }
                assert_eq!(view.cwd.read(cx).text(), project.cwd.as_deref().unwrap());
                view.runtimes = vec![agent()];
                view.start(
                    Choice::Chat(EntryKey::Role(role.id.clone())),
                    false,
                    window,
                    cx,
                );
            });
        });
        harness.wait(
            |_| !recorded.lock().unwrap().is_empty(),
            "role launch recorded",
        );
        let expected = if locked || pick {
            project.cwd.clone()
        } else {
            role.working_dir
        };
        assert_eq!(
            recorded.lock().unwrap().pop(),
            Some((scope, expected)),
            "locked={locked}, pick={pick}"
        );
    }
}

#[test]
fn locked_plus_on_unbound_project_launches_role_in_seeded_tab_cwd_over_role_default() {
    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let tab_dir = tempfile::tempdir().unwrap();
    let role_dir = tempfile::tempdir().unwrap();
    let default_dir = tempfile::tempdir().unwrap();
    let tab_path = tab_dir.path().to_string_lossy().into_owned();
    let role_path = role_dir.path().to_string_lossy().into_owned();
    let default_path = default_dir.path().to_string_lossy().into_owned();
    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut research_id = String::new();
    let mut configured_role = crate::surfaces::start_chat::tests::test_role("coder", "codex");
    configured_role.working_dir = Some(role_path.clone());
    let role_id = configured_role.id.clone();

    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, cx| {
            store.settings.default_working_dir = default_path.clone();
            store.revisions.settings += 1;
            record_start_cwds(store, recorded.clone());
            store.replace_roles(vec![configured_role.clone()], cx);
        });
        research_id = root
            .core(cx)
            .project_create_checked("Research".into(), None)
            .unwrap()
            .id;
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let store = root.app_store.read(cx);
                store
                    .projects
                    .iter()
                    .any(|project| project.id == research_id)
                    && store.nodes.iter().any(|node| {
                        node.node_type == runner_core::protocol::node::NodeType::Project
                            && node.ref_id.as_deref() == Some(research_id.as_str())
                    })
            })
        },
        "unbound project synced",
    );

    // Seed a tab with tab_path inside the unbound project.
    harness.act(|root, window, cx| {
        let project_node_id = root
            .app_store
            .read(cx)
            .nodes
            .iter()
            .find(|node| {
                node.node_type == runner_core::protocol::node::NodeType::Project
                    && node.ref_id.as_deref() == Some(research_id.as_str())
            })
            .unwrap()
            .id
            .clone();
        let mut layout = PaneLayout::single(Some("sess-tab"), &[]);
        layout.id = "tab-1".into();
        root.app_store.update(cx, |store, _| {
            store.nodes.push(runner_core::protocol::node::NodeRow {
                id: "tab-1".into(),
                parent_id: Some(project_node_id),
                position: 0,
                node_type: runner_core::protocol::node::NodeType::Tab,
                name: Some("Existing tab".into()),
                ref_id: None,
                layout: Some(layout.serialize().unwrap()),
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: Some("2026-12-01T12:00:00Z".into()),
                created_at: "2026-12-01T10:00:00Z".into(),
            });
            store
                .sessions
                .push(runner_core::protocol::DirectSessionEntry {
                    claude_account: None,
                    session_id: "sess-tab".into(),
                    project_id: Some(research_id.clone()),
                    role_id: None,
                    handle: Some("codex".into()),
                    agent_runtime: "codex".into(),
                    agent_command: "codex".into(),
                    agent_model: None,
                    agent_effort: None,
                    display_name: "Codex".into(),
                    status: runner_core::protocol::SessionStatus::Stopped,
                    title: None,
                    live_title: None,
                    cwd: Some(tab_path.clone()),
                    execution_target: Default::default(),
                    started_at: None,
                    stopped_at: None,
                    resumable: false,
                    native_fork: false,
                    forkable: false,
                    agent_session_key: None,
                    pinned: false,
                    archived_at: None,
                });
        });
        // 1. Locked + on unbound project seeds tab_path and submits tab_path even for a role with role_path.
        root.open_sidebar_chat_modal(ProjectScope::Project(research_id.clone()), window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| {
            view.runtimes = vec![agent()];
            view.default_runtime = "codex".into();
            assert_eq!(view.cwd.read(cx).text(), tab_path);
            view.start(
                Choice::Chat(EntryKey::Role(role_id.clone())),
                false,
                window,
                cx,
            );
        });
    });
    harness.wait(
        |_| !recorded.lock().unwrap().is_empty(),
        "locked unbound role launch recorded",
    );
    assert_eq!(
        recorded.lock().unwrap().pop(),
        Some((
            ProjectScope::Project(research_id.clone()),
            Some(tab_path.clone())
        )),
        "locked + on unbound project must honor the displayed tab cwd over the role's configured working_dir"
    );

    // 2. Empty unbound project falls back to Settings default_working_dir and still honors it over role_path.
    let mut empty_id = String::new();
    harness.act(|root, _, cx| {
        empty_id = root
            .core(cx)
            .project_create_checked("Empty Unbound".into(), None)
            .unwrap()
            .id;
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let store = root.app_store.read(cx);
                store.projects.iter().any(|project| project.id == empty_id)
                    && store.nodes.iter().any(|node| {
                        node.node_type == runner_core::protocol::node::NodeType::Project
                            && node.ref_id.as_deref() == Some(empty_id.as_str())
                    })
            })
        },
        "empty unbound project synced",
    );
    harness.act(|root, window, cx| {
        root.open_sidebar_chat_modal(ProjectScope::Project(empty_id.clone()), window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| {
            view.pending = None;
            view.runtimes = vec![agent()];
            view.default_runtime = "codex".into();
            assert_eq!(view.cwd.read(cx).text(), default_path);
            view.start(
                Choice::Chat(EntryKey::Role(role_id.clone())),
                false,
                window,
                cx,
            );
        });
    });
    harness.wait(
        |_| !recorded.lock().unwrap().is_empty(),
        "empty unbound settings-default role launch recorded",
    );
    assert_eq!(
        recorded.lock().unwrap().pop(),
        Some((
            ProjectScope::Project(empty_id.clone()),
            Some(default_path.clone())
        )),
        "locked + on empty unbound project must honor Settings default over role working_dir"
    );

    // 3. Empty unbound project with blank Settings default falls back to home and honors home over role_path.
    let expected_home = runner_core::app_paths::home_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .expect("home dir available in test environment");
    harness.act(|root, window, cx| {
        root.app_store.update(cx, |store, _| {
            store.settings.default_working_dir.clear();
            store.revisions.settings += 1;
        });
        root.open_sidebar_chat_modal(ProjectScope::Project(empty_id.clone()), window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| {
            view.pending = None;
            view.runtimes = vec![agent()];
            view.default_runtime = "codex".into();
            assert_eq!(view.cwd.read(cx).text(), expected_home);
            view.start(
                Choice::Chat(EntryKey::Role(role_id.clone())),
                false,
                window,
                cx,
            );
        });
    });
    harness.wait(
        |_| !recorded.lock().unwrap().is_empty(),
        "empty unbound home-fallback role launch recorded",
    );
    assert_eq!(
        recorded.lock().unwrap().pop(),
        Some((ProjectScope::Project(empty_id.clone()), Some(expected_home))),
        "locked + on empty unbound project must honor home fallback over role working_dir"
    );

    // 4. Ordinary unlocked launch from Recents still retains the role's configured working_dir.
    harness.act(|root, window, cx| {
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| {
            view.pending = None;
            view.runtimes = vec![agent()];
            view.default_runtime = "codex".into();
            view.start(
                Choice::Chat(EntryKey::Role(role_id.clone())),
                false,
                window,
                cx,
            );
        });
    });
    harness.wait(
        |_| !recorded.lock().unwrap().is_empty(),
        "unlocked recents role launch recorded",
    );
    assert_eq!(
        recorded.lock().unwrap().pop(),
        Some((ProjectScope::Root, Some(role_path))),
        "ordinary Recents launch must keep the role's configured working_dir"
    );
}

#[test]
fn launcher_tab_ring_traverses_start_worktree_locked_non_git_sample_prompt_and_split_pane() {
    use runner_core::protocol::worktree::WorktreeNameCheck;

    let tmp = tempfile::Builder::new()
        .prefix("1670-tab-ring-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&plain).unwrap();
    init_launcher_git_repo(&repo);
    let checkout_branch = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["checkout", "-q", "-b", "feature/launcher"])
        .output()
        .unwrap();
    assert!(checkout_branch.status.success());
    let repo_str = repo.to_string_lossy().into_owned();
    let plain_str = plain.to_string_lossy().into_owned();

    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut git_project_id = String::new();
    let mut page = None;
    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        git_project_id = root
            .core(cx)
            .project_create_checked("Runner Repo".into(), Some(repo_str.clone()))
            .unwrap()
            .id;
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                root.app_store
                    .read(cx)
                    .projects
                    .iter()
                    .any(|project| project.id == git_project_id)
            })
        },
        "git project synced",
    );
    harness.act(|root, window, cx| {
        root.open_launcher_page(
            ProjectScope::Project(git_project_id.clone()),
            Step::Start,
            false,
            window,
            cx,
        );
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| {
            view.runtimes = vec![agent()];
            view.roles = vec![role()];
            cx.notify();
        });
        page = Some(launcher);
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| {
            h.read_root(|_, cx| launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_some()
                && h.bounds("LAUNCHER_CHANGE").is_some()
        },
        "checkout and change controls rendered on git repo",
    );

    let assert_focused = |harness: &mut ModalHarness, expected: &str| {
        harness.act(|_, window, cx| {
            let view = launcher.read(cx);
            let actual = if view.query.read(cx).focus_handle().is_focused(window) {
                "search"
            } else if view
                .project
                .select()
                .read(cx)
                .focus_handle()
                .is_focused(window)
            {
                "project"
            } else if view.checkout_focus.is_focused(window) {
                "checkout"
            } else if view.change_focus.is_focused(window) {
                "change"
            } else if view
                .new_worktree
                .as_ref()
                .is_some_and(|wt| wt.branch_field.read(cx).focus_handle().is_focused(window))
            {
                "branch"
            } else if view
                .new_worktree
                .as_ref()
                .is_some_and(|wt| wt.base_focus.is_focused(window))
            {
                "base"
            } else if view
                .sample_prompt
                .as_ref()
                .is_some_and(|f| f.read(cx).focus_handle().is_focused(window))
            {
                "sample_prompt"
            } else {
                "other"
            };
            assert_eq!(actual, expected, "unexpected focused launcher stop");
        });
    };

    // 1. Dark & Runner Light: full Tab / Shift+Tab cycle with zero horizontal shift and Row 1 ↵ suppression.
    for variant in [
        runner_app::theme::ThemeVariant::Carbon,
        runner_app::theme::ThemeVariant::RunnerLight,
    ] {
        runner_app::theme::set_active_variant(variant);
        harness.act(|_, _, cx| {
            launcher.update(cx, |_, cx| cx.notify());
        });
        harness.visual.run_until_parked();

        assert_focused(&mut harness, "search");
        assert!(
            harness.bounds("LAUNCHER_SELECTED_ENTER_CUE").is_some(),
            "{variant:?}: search focus shows trailing ↵"
        );
        let project_rest = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
        let checkout_rest = harness.bounds("LAUNCHER_CHECKOUT").unwrap();
        let change_rest = harness.bounds("LAUNCHER_CHANGE").unwrap();

        for (step_name, expect_enter_cue) in [
            ("project", false),
            ("checkout", false),
            ("change", false),
            ("search", true),
        ] {
            harness.visual.simulate_keystrokes("tab");
            harness.visual.run_until_parked();
            assert_focused(&mut harness, step_name);
            assert_eq!(
                harness.bounds("LAUNCHER_SELECTED_ENTER_CUE").is_some(),
                expect_enter_cue,
                "{variant:?} on {step_name}: selected row ↵ visibility"
            );
            let project_now = harness.bounds("STYLED_SELECT_launcher-project").unwrap();
            let checkout_now = harness.bounds("LAUNCHER_CHECKOUT").unwrap();
            let change_now = harness.bounds("LAUNCHER_CHANGE").unwrap();
            assert!(
                (project_now.left() - project_rest.left()).abs() < px(0.5)
                    && (project_now.right() - project_rest.right()).abs() < px(0.5),
                "{variant:?} on {step_name}: project shifted horizontally: rest={project_rest:?}, now={project_now:?}"
            );
            assert!(
                (checkout_now.left() - checkout_rest.left()).abs() < px(0.5)
                    && (checkout_now.right() - checkout_rest.right()).abs() < px(0.5),
                "{variant:?} on {step_name}: checkout shifted horizontally: rest={checkout_rest:?}, now={checkout_now:?}"
            );
            assert!(
                (change_now.left() - change_rest.left()).abs() < px(0.5)
                    && (change_now.right() - change_rest.right()).abs() < px(0.5),
                "{variant:?} on {step_name}: change shifted horizontally: rest={change_rest:?}, now={change_now:?}"
            );
        }

        // Shift+Tab walks the ring in reverse.
        for expected in ["change", "checkout", "project", "search"] {
            harness.visual.simulate_keystrokes("shift-tab");
            harness.visual.run_until_parked();
            assert_focused(&mut harness, expected);
        }
    }
    runner_app::theme::set_active_variant(runner_app::theme::ThemeVariant::Carbon);

    // 2. New worktree open (enabled Base) + onboarding Sample prompt.
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            view.enable_sample_prompt(window, cx);
            view.enter_new_worktree(window, cx);
        });
    });
    harness.wait(
        |h| {
            h.bounds("LAUNCHER_NEW_WORKTREE").is_some()
                && h.bounds("LAUNCHER_WORKTREE_BASE").is_some()
                && h.bounds("LAUNCHER_SAMPLE_PROMPT").is_some()
                && h.read_root(|_, cx| {
                    launcher.read(cx).new_worktree_default_base_for_test()
                        == Some("feature/launcher")
                })
        },
        "new worktree form, default base, and sample prompt visible",
    );
    assert_focused(&mut harness, "branch");
    assert!(harness.bounds("LAUNCHER_SELECTED_ENTER_CUE").is_none());
    let base_rest = harness.bounds("LAUNCHER_WORKTREE_BASE").unwrap();

    for expected in [
        "base",
        "sample_prompt",
        "search",
        "project",
        "checkout",
        "change",
        "branch",
    ] {
        harness.visual.simulate_keystrokes("tab");
        harness.visual.run_until_parked();
        assert_focused(&mut harness, expected);
        assert_eq!(
            harness.bounds("LAUNCHER_SELECTED_ENTER_CUE").is_some(),
            expected == "search"
        );
        let base_now = harness.bounds("LAUNCHER_WORKTREE_BASE").unwrap();
        assert!(
            (base_now.left() - base_rest.left()).abs() < px(0.5)
                && (base_now.right() - base_rest.right()).abs() < px(0.5),
            "on {expected}: base pill shifted horizontally: rest={base_rest:?}, now={base_now:?}"
        );
    }
    for expected in [
        "change",
        "checkout",
        "project",
        "search",
        "sample_prompt",
        "base",
        "branch",
    ] {
        harness.visual.simulate_keystrokes("shift-tab");
        harness.visual.run_until_parked();
        assert_focused(&mut harness, expected);
    }

    // 3. Dimmed Base (already checked-out `feature/launcher`) is skipped by Tab and Shift+Tab.
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_new_worktree_branch_for_test("feature/launcher", cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                matches!(
                    launcher.read(cx).new_worktree_check_state(),
                    Some(WorktreeNameCheck::AlreadyCheckedOut { .. })
                )
            })
        },
        "existing checked-out branch dims base selector",
    );
    assert_focused(&mut harness, "branch");
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert_focused(&mut harness, "sample_prompt");
    harness.visual.simulate_keystrokes("shift-tab");
    harness.visual.run_until_parked();
    assert_focused(&mut harness, "branch");

    // 4. Non-Git folder skips Checkout.
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| {
            view.sample_prompt = None;
            view.set_cwd_for_test(&plain_str, cx);
            view.focus(window, cx);
        });
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| !launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_none()
        },
        "checkout hidden on non-git folder",
    );
    for expected in ["project", "change", "search"] {
        harness.visual.simulate_keystrokes("tab");
        harness.visual.run_until_parked();
        assert_focused(&mut harness, expected);
    }
    for expected in ["change", "project", "search"] {
        harness.visual.simulate_keystrokes("shift-tab");
        harness.visual.run_until_parked();
        assert_focused(&mut harness, expected);
    }

    // 5. Locked project `+` skips disabled Project selector.
    harness.act(|root, window, cx| {
        root.open_sidebar_chat_modal(ProjectScope::Project(git_project_id.clone()), window, cx);
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                let view = launcher.read(cx);
                view.project.select().read(cx).is_disabled() && view.has_checkout()
            }) && h.bounds("LAUNCHER_CHECKOUT").is_some()
        },
        "locked project page with checkout ready",
    );
    assert_focused(&mut harness, "search");
    for expected in ["checkout", "change", "search"] {
        harness.visual.simulate_keystrokes("tab");
        harness.visual.run_until_parked();
        assert_focused(&mut harness, expected);
    }
    for expected in ["change", "checkout", "search"] {
        harness.visual.simulate_keystrokes("shift-tab");
        harness.visual.run_until_parked();
        assert_focused(&mut harness, expected);
    }

    // 6. Split pane keeps plain Tab and Shift+Tab contained on search.
    let mut split_launcher = None;
    harness.act(|root, window, cx| {
        root.test_open_empty_tab(window, cx);
        let pane = root.front_page_layout().unwrap().focused_pane_id.clone();
        root.split_pane(&pane, SplitOrientation::Row, window, cx);
    });
    harness.act(|root, window, cx| {
        let layout = root.front_page_layout().unwrap().clone();
        let view = root.render_launcher(
            Some(PaneKey::new(&layout.id, &layout.focused_pane_id)),
            false,
            window,
            cx,
        );
        view.update(cx, |launcher, cx| launcher.focus(window, cx));
        split_launcher = Some(view);
    });
    let split_launcher = split_launcher.unwrap();
    harness.visual.run_until_parked();
    for key in ["tab", "tab", "shift-tab"] {
        harness.visual.simulate_keystrokes(key);
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            assert!(
                split_launcher
                    .read(cx)
                    .query
                    .read(cx)
                    .focus_handle()
                    .is_focused(window),
                "split pane must keep {key} contained on search"
            );
        });
    }
}

#[test]
fn launcher_tab_and_escape_respect_modifiers_ime_composition_and_update_retry() {
    use gpui::EntityInputHandler as _;

    let tmp = tempfile::Builder::new()
        .prefix("1670-guards-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_launcher_git_repo(&repo);
    let repo_str = repo.to_string_lossy().into_owned();

    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| {
            view.set_cwd_for_test(&repo_str, cx);
            view.enable_sample_prompt(window, cx);
        });
        page = Some(launcher);
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| {
            h.read_root(|_, cx| launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_some()
        },
        "checkout visible for guard tests",
    );

    // 1. Modified Tab chords (Cmd/Ctrl/Alt/Fn) are never hijacked.
    for modifiers in [
        gpui::Modifiers {
            platform: true,
            ..Default::default()
        },
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
        gpui::Modifiers {
            alt: true,
            ..Default::default()
        },
        gpui::Modifiers {
            function: true,
            ..Default::default()
        },
    ] {
        harness.visual.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers,
                key: "tab".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        });
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            assert!(
                launcher
                    .read(cx)
                    .query
                    .read(cx)
                    .focus_handle()
                    .is_focused(window),
                "modified tab ({modifiers:?}) must not leave search"
            );
        });
    }

    // 2. IME composition in Search prevents Tab interception.
    harness.act(|_, window, cx| {
        let query = launcher.read(cx).query.clone();
        query.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
        });
    });
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let query = launcher.read(cx).query.clone();
        assert!(
            query.read(cx).focus_handle().is_focused(window),
            "IME composing in search must not intercept Tab"
        );
        query.update(cx, |input, cx| {
            input.unmark_text(window, cx);
            input.reset("", cx);
        });
    });

    // 3. IME composition in open Project picker search input prevents Tab handoff.
    harness.visual.simulate_keystrokes("tab enter");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let search = launcher
            .read(cx)
            .project
            .select()
            .read(cx)
            .search_input()
            .unwrap();
        assert!(search.read(cx).focus_handle().is_focused(window));
        search.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "xi", Some(2..2), window, cx);
        });
    });
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let select = launcher.read(cx).project.select();
        assert!(
            select.read(cx).is_open(),
            "IME composing in Project picker must not close picker on Tab"
        );
        let search = select.read(cx).search_input().unwrap();
        assert!(search.read(cx).focus_handle().is_focused(window));
        search.update(cx, |input, cx| input.unmark_text(window, cx));
    });
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        assert!(!launcher.read(cx).project.select().read(cx).is_open());
        assert!(launcher.read(cx).checkout_focus.is_focused(window));
    });

    // 4. IME composition in Branch and Sample prompt blocks Tab / Esc return.
    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| view.enter_new_worktree(window, cx));
    });
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let branch = launcher
            .read(cx)
            .new_worktree
            .as_ref()
            .unwrap()
            .branch_field
            .clone();
        branch.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "fe", Some(2..2), window, cx);
        });
    });
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let branch = launcher
            .read(cx)
            .new_worktree
            .as_ref()
            .unwrap()
            .branch_field
            .clone();
        assert!(branch.read(cx).focus_handle().is_focused(window));
        branch.update(cx, |input, cx| {
            input.unmark_text(window, cx);
            input.reset("", cx);
        });
    });

    // Move to Sample prompt and compose: neither Tab nor Esc leaves it.
    harness.visual.simulate_keystrokes("tab tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let prompt = launcher.read(cx).sample_prompt.clone().unwrap();
        assert!(prompt.read(cx).focus_handle().is_focused(window));
        prompt.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
        });
    });
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let prompt = launcher.read(cx).sample_prompt.clone().unwrap();
        assert!(
            prompt.read(cx).focus_handle().is_focused(window),
            "IME composing in Sample prompt must not intercept Tab"
        );
        if !prompt.read(cx).is_composing() {
            prompt.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            });
        }
    });
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let prompt = launcher.read(cx).sample_prompt.clone().unwrap();
        assert!(
            prompt.read(cx).focus_handle().is_focused(window),
            "IME composing in Sample prompt must not intercept Esc"
        );
        prompt.update(cx, |input, cx| input.unmark_text(window, cx));
    });
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        assert!(launcher
            .read(cx)
            .query
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });

    // 5. `update_retry` overlay suppresses launcher Tab ring.
    harness.act(|_, _, cx| {
        launcher.update(cx, |view, cx| {
            view.set_update_retry_for_test(Runtime::Codex, cx);
        });
    });
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_LOCATION").is_none());
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let view = launcher.read(cx);
        assert!(!view
            .project
            .select()
            .read(cx)
            .focus_handle()
            .is_focused(window));
        assert!(!view.checkout_focus.is_focused(window));
        assert!(!view.change_focus.is_focused(window));
    });
}

#[test]
fn launcher_trigger_activation_open_picker_tab_handoff_escape_and_local_dialog_return() {
    let tmp = tempfile::Builder::new()
        .prefix("1670-triggers-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    let chosen_dir = tmp.path().join("chosen");
    let wt_other = tmp.path().join("wt-other");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&chosen_dir).unwrap();
    init_launcher_git_repo(&repo);
    let add = std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "feat/other",
            wt_other.to_str().unwrap(),
            "main",
        ])
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(add.status.success());

    let repo_str = repo.to_string_lossy().into_owned();
    let chosen_str = chosen_dir.to_string_lossy().into_owned();

    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut alpha_id = String::new();
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        alpha_id = root
            .core(cx)
            .project_create_checked("Alpha Repo".into(), Some(repo_str.clone()))
            .unwrap()
            .id;
        root.core(cx)
            .project_create_checked("Beta Folder".into(), Some(chosen_str.clone()))
            .unwrap();
        root.test_open_empty_tab(window, cx);
    });
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                root.app_store
                    .read(cx)
                    .projects
                    .iter()
                    .any(|project| project.id == alpha_id)
            })
        },
        "projects synced",
    );
    harness.act(|root, window, cx| {
        root.open_launcher_page(
            ProjectScope::Project(alpha_id.clone()),
            Step::Start,
            false,
            window,
            cx,
        );
        page = Some(root.render_launcher(None, true, window, cx));
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| {
            h.read_root(|_, cx| launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_some()
        },
        "checkout ready on alpha repo",
    );

    // 1. Project trigger opens on Enter, Space, Down, Up; Tab hands off to Checkout; Shift+Tab hands off to Search.
    for key in ["enter", "space", "down", "up"] {
        harness.visual.simulate_keystrokes("tab");
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            assert!(launcher
                .read(cx)
                .project
                .select()
                .read(cx)
                .focus_handle()
                .is_focused(window));
        });
        harness.visual.simulate_keystrokes(key);
        harness.visual.run_until_parked();
        assert!(
            harness.bounds("STYLED_SELECT_MENU").is_some(),
            "Project picker must open on {key}"
        );
        harness.act(|_, window, cx| {
            let search = launcher
                .read(cx)
                .project
                .select()
                .read(cx)
                .search_input()
                .unwrap();
            assert!(
                search.read(cx).focus_handle().is_focused(window),
                "opening Project picker on {key} focuses filter input"
            );
        });
        harness.visual.simulate_keystrokes("escape");
        harness.visual.run_until_parked();
        assert!(harness.bounds("STYLED_SELECT_MENU").is_none());
        harness.act(|_, window, cx| {
            assert!(launcher
                .read(cx)
                .query
                .read(cx)
                .focus_handle()
                .is_focused(window));
        });
    }

    harness.visual.simulate_keystrokes("tab enter");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_some());
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_none());
    harness.act(|_, window, cx| {
        assert!(
            launcher.read(cx).checkout_focus.is_focused(window),
            "Tab inside open Project picker closes it and focuses Checkout"
        );
    });

    harness.visual.simulate_keystrokes("shift-tab space");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_some());
    harness.visual.simulate_keystrokes("shift-tab");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_none());
    harness.act(|_, window, cx| {
        assert!(
            launcher
                .read(cx)
                .query
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Shift+Tab inside open Project picker closes it and focuses Search"
        );
    });

    // 2. Checkout trigger opens on Enter, Space, Down, Up; Tab -> Change, Shift+Tab -> Project.
    for key in ["enter", "space", "down", "up"] {
        harness.visual.simulate_keystrokes("tab tab");
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            assert!(launcher.read(cx).checkout_focus.is_focused(window));
        });
        harness.visual.simulate_keystrokes(key);
        harness.visual.run_until_parked();
        assert!(
            harness.bounds("LAUNCHER_CHECKOUT_PICKER").is_some(),
            "Checkout picker must open on {key}"
        );
        harness.act(|_, window, cx| {
            let field = launcher
                .read(cx)
                .checkout_picker
                .as_ref()
                .unwrap()
                .field
                .clone();
            assert!(field.read(cx).focus_handle().is_focused(window));
        });
        harness.visual.simulate_keystrokes("escape");
        harness.visual.run_until_parked();
        assert!(harness.bounds("LAUNCHER_CHECKOUT_PICKER").is_none());
        harness.act(|_, window, cx| {
            assert!(launcher
                .read(cx)
                .query
                .read(cx)
                .focus_handle()
                .is_focused(window));
        });
    }

    harness.visual.simulate_keystrokes("tab tab enter");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_CHECKOUT_PICKER").is_some());
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_CHECKOUT_PICKER").is_none());
    harness.act(|_, window, cx| {
        assert!(
            launcher.read(cx).change_focus.is_focused(window),
            "Tab inside open Checkout picker closes it and focuses Change"
        );
    });

    harness.visual.simulate_keystrokes("shift-tab down");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_CHECKOUT_PICKER").is_some());
    harness.visual.simulate_keystrokes("shift-tab");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_CHECKOUT_PICKER").is_none());
    harness.act(|_, window, cx| {
        assert!(
            launcher
                .read(cx)
                .project
                .select()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Shift+Tab inside open Checkout picker closes it and focuses Project"
        );
    });

    // 3. Mouse-free entry into New worktree… via Checkout picker -> Base activation & Tab handoff.
    harness.visual.simulate_keystrokes("tab enter");
    harness.wait(
        |h| {
            h.bounds("LAUNCHER_CHECKOUT_NEW_WORKTREE").is_some()
                && h.bounds("LAUNCHER_CHECKOUT_PICKER_ITEM 1 feat/other")
                    .is_some()
        },
        "checkout picker populated",
    );
    // Highlight starts at 0 (main), 1 (feat/other), 2 (New worktree…).
    harness.visual.simulate_keystrokes("down down enter");
    harness.wait(
        |h| {
            h.read_root(|_, cx| launcher.read(cx).new_worktree_is_open())
                && h.bounds("LAUNCHER_WORKTREE_BASE").is_some()
        },
        "new worktree form opened via keyboard",
    );
    harness.act(|_, window, cx| {
        let wt = launcher.read(cx).new_worktree.as_ref().unwrap();
        assert!(wt.branch_field.read(cx).focus_handle().is_focused(window));
    });

    for key in ["enter", "space", "down", "up"] {
        harness.visual.simulate_keystrokes("tab");
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            let wt = launcher.read(cx).new_worktree.as_ref().unwrap();
            assert!(wt.base_focus.is_focused(window));
        });
        harness.visual.simulate_keystrokes(key);
        harness.visual.run_until_parked();
        assert!(
            harness.bounds("LAUNCHER_BASE_PICKER").is_some(),
            "Base picker must open on {key}"
        );
        harness.act(|_, window, cx| {
            let field = launcher
                .read(cx)
                .new_worktree
                .as_ref()
                .unwrap()
                .base_picker
                .as_ref()
                .unwrap()
                .field
                .clone();
            assert!(field.read(cx).focus_handle().is_focused(window));
        });
        harness.visual.simulate_keystrokes("escape");
        harness.visual.run_until_parked();
        assert!(harness.bounds("LAUNCHER_BASE_PICKER").is_none());
        harness.act(|_, window, cx| {
            let wt = launcher.read(cx).new_worktree.as_ref().unwrap();
            assert!(
                wt.branch_field.read(cx).focus_handle().is_focused(window),
                "Esc in Base picker returns to Branch"
            );
        });
    }

    // Tab inside open Base picker closes it and wraps directly to Search.
    harness.visual.simulate_keystrokes("tab space");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_BASE_PICKER").is_some());
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_BASE_PICKER").is_none());
    harness.act(|_, window, cx| {
        assert!(launcher
            .read(cx)
            .query
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });

    // Shift+Tab inside open Base picker closes it and focuses Branch.
    harness.visual.simulate_keystrokes("shift-tab enter");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_BASE_PICKER").is_some());
    harness.visual.simulate_keystrokes("shift-tab");
    harness.visual.run_until_parked();
    assert!(harness.bounds("LAUNCHER_BASE_PICKER").is_none());
    harness.act(|_, window, cx| {
        let wt = launcher.read(cx).new_worktree.as_ref().unwrap();
        assert!(wt.branch_field.read(cx).focus_handle().is_focused(window));
    });

    // 4. Esc on closed Base returns to Search (keeping New worktree open); Esc in Branch exits New worktree.
    harness.visual.simulate_keystrokes("tab escape");
    harness.visual.run_until_parked();
    harness.act(|root, window, cx| {
        assert_eq!(root.route, AppRoute::Launcher);
        assert!(launcher.read(cx).new_worktree_is_open());
        assert!(launcher
            .read(cx)
            .query
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });
    harness
        .visual
        .simulate_keystrokes("shift-tab shift-tab escape");
    harness.visual.run_until_parked();
    harness.act(|root, window, cx| {
        assert_eq!(root.route, AppRoute::Launcher);
        assert!(!launcher.read(cx).new_worktree_is_open());
        assert!(launcher
            .read(cx)
            .query
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });

    // 5. Esc on closed Project / Checkout / Change returns to Search without closing launcher; second Esc leaves page.
    for tabs in ["tab", "tab tab", "tab tab tab"] {
        harness.visual.simulate_keystrokes(tabs);
        harness.visual.run_until_parked();
        harness.visual.simulate_keystrokes("escape");
        harness.visual.run_until_parked();
        harness.act(|root, window, cx| {
            assert_eq!(root.route, AppRoute::Launcher);
            assert!(
                launcher
                    .read(cx)
                    .query
                    .read(cx)
                    .focus_handle()
                    .is_focused(window),
                "Esc after `{tabs}` must return to Search"
            );
        });
    }
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    harness.act(|root, _, _| {
        assert_eq!(
            root.route,
            AppRoute::Chat,
            "second Esc from Search leaves the launcher page"
        );
    });

    // 6. Focused Change opens OS folder dialog on Enter (cancel) and Space (pick) and returns focus to Search.
    let mut reopened = None;
    harness.act(|root, window, cx| {
        root.open_launcher_page(
            ProjectScope::Project(alpha_id.clone()),
            Step::Start,
            false,
            window,
            cx,
        );
        reopened = Some(root.render_launcher(None, true, window, cx));
    });
    let launcher = reopened.unwrap();
    harness.wait(
        |h| {
            h.read_root(|_, cx| launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_some()
        },
        "reopened launcher checkout ready",
    );

    // Cancel path prompt via Enter on Change.
    harness.visual.simulate_keystrokes("tab tab tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        assert!(launcher.read(cx).change_focus.is_focused(window));
    });
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    assert!(harness.visual.did_prompt_for_paths());
    harness.visual.simulate_path_prompt_response(|_| None);
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        assert!(
            launcher
                .read(cx)
                .query
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "cancelling local OS directory dialog returns focus to Search"
        );
    });

    // Pick folder via Space on Change.
    harness.visual.simulate_keystrokes("tab tab tab space");
    harness.visual.run_until_parked();
    assert!(harness.visual.did_prompt_for_paths());
    harness
        .visual
        .simulate_path_prompt_response(|_| Some(vec![chosen_dir.clone()]));
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        let view = launcher.read(cx);
        assert_eq!(view.cwd.read(cx).text(), chosen_str);
        assert!(
            view.query.read(cx).focus_handle().is_focused(window),
            "completing local OS directory dialog returns focus to Search"
        );
    });
}

#[test]
fn constrained_default_page_tab_focus_reveals_clipped_stops_and_preserves_wheel_scroll() {
    let mut harness = modal_harness(1200., 320., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut view = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.app_store.update(cx, |store, cx| {
            store.replace_roles(
                (1..=9)
                    .map(|n| {
                        crate::surfaces::start_chat::tests::test_role(&format!("{n:02}"), "codex")
                    })
                    .collect(),
                cx,
            );
        });
        root.set_route(AppRoute::Chat, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |launcher, cx| {
            launcher.runtimes = vec![agent()];
            launcher.default_runtime = "codex".into();
            launcher.enable_sample_prompt(window, cx);
            launcher.focus(window, cx);
        });
        view = Some(launcher);
    });
    harness.visual.run_until_parked();
    let launcher = view.unwrap();

    let assert_in_column = |harness: &mut ModalHarness, selector: &'static str, label: &str| {
        let column = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
        let target = harness.visual.debug_bounds(selector).unwrap();
        assert!(
            target.top() >= column.top() - px(0.5) && target.bottom() <= column.bottom() + px(0.5),
            "{label} ({target:?}) must be visible in START_SURFACE_COLUMN ({column:?})"
        );
    };

    // Arrow down to the bottom pinned row so the upper controls clip above the outer viewport.
    for _ in 0..11 {
        harness.visual.simulate_keystrokes("down");
        harness.visual.run_until_parked();
    }
    let column_scrolled = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
    let project_clipped = harness
        .visual
        .debug_bounds("STYLED_SELECT_launcher-project")
        .unwrap();
    assert!(
        project_clipped.top() < column_scrolled.top(),
        "project selector must be clipped above viewport after arrowing to bottom pinned row (project={project_clipped:?}, column={column_scrolled:?})"
    );

    // Tab moves focus to Project and scrolls it back into view.
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        assert!(launcher
            .read(cx)
            .project
            .select()
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });
    assert_in_column(
        &mut harness,
        "STYLED_SELECT_launcher-project",
        "focused Project",
    );

    // Open Project picker, wheel down, then Tab handoff closes it and keeps Change visible.
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_some());
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(harness.bounds("STYLED_SELECT_MENU").is_none());
    harness.act(|_, window, cx| {
        assert!(launcher.read(cx).change_focus.is_focused(window));
    });
    assert_in_column(&mut harness, "LAUNCHER_CHANGE", "focused Change");

    // Tab to Sample prompt reveals it inside the constrained column.
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        assert!(launcher
            .read(cx)
            .sample_prompt
            .as_ref()
            .unwrap()
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });
    assert_in_column(
        &mut harness,
        "LAUNCHER_SAMPLE_PROMPT",
        "focused Sample prompt",
    );

    // Scroll all the way to the bottom so Search is clipped above, then Esc on Sample prompt
    // returns focus to Search and reveals it in the column.
    harness.act(|_, _, cx| {
        launcher.update(cx, |launcher, cx| {
            let max_y = launcher.column_scroll.max_offset().y;
            launcher
                .column_scroll
                .set_offset(gpui::point(px(0.), -max_y));
            cx.notify();
        });
    });
    harness.visual.run_until_parked();
    let column_bottom = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
    let search_clipped = harness.visual.debug_bounds("LAUNCHER_SEARCH").unwrap();
    assert!(
        search_clipped.top() < column_bottom.top(),
        "Search must be clipped above viewport at max scroll (search={search_clipped:?}, column={column_bottom:?})"
    );
    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    harness.act(|_, window, cx| {
        assert!(launcher
            .read(cx)
            .query
            .read(cx)
            .focus_handle()
            .is_focused(window));
    });
    assert_in_column(&mut harness, "LAUNCHER_SEARCH", "Search after Esc return");

    // Wheel-scrolling the outer column after Tab/Esc focus still moves independently without snapping back.
    let before_wheel = harness.read_root(|_, cx| launcher.read(cx).column_scroll.offset().y);
    let column = harness.visual.debug_bounds("START_SURFACE_COLUMN").unwrap();
    harness.visual.simulate_event(gpui::ScrollEvent {
        position: gpui::point(column.center().x, column.top() + px(8.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-60.))),
        ..Default::default()
    });
    harness.visual.run_until_parked();
    let after_wheel = harness.read_root(|_, cx| launcher.read(cx).column_scroll.offset().y);
    assert!(
        after_wheel < before_wheel,
        "wheel scrolling must move column independently after Tab/Esc reveal (before={before_wheel:?}, after={after_wheel:?})"
    );
}

#[test]
fn dimmed_base_resolution_closes_open_base_picker_and_recovers_focus() {
    use runner_core::protocol::worktree::WorktreeNameCheck;

    let tmp = tempfile::Builder::new()
        .prefix("1670-dimmed-base-")
        .tempdir()
        .unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_launcher_git_repo(&repo);
    let branch_out = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["branch", "feat/existing-local"])
        .output()
        .unwrap();
    assert!(branch_out.status.success());
    let repo_str = repo.to_string_lossy().into_owned();

    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut page = None;
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        let launcher = root.render_launcher(None, true, window, cx);
        launcher.update(cx, |view, cx| view.set_cwd_for_test(&repo_str, cx));
        page = Some(launcher);
    });
    let launcher = page.unwrap();
    harness.wait(
        |h| {
            h.read_root(|_, cx| launcher.read(cx).has_checkout())
                && h.bounds("LAUNCHER_CHECKOUT").is_some()
        },
        "checkout ready on git repo",
    );

    harness.act(|_, window, cx| {
        launcher.update(cx, |view, cx| view.enter_new_worktree(window, cx));
    });
    harness.wait(
        |h| {
            h.read_root(|_, cx| {
                launcher.read(cx).new_worktree_default_base_for_test() == Some("main")
            }) && h.bounds("LAUNCHER_WORKTREE_BASE").is_some()
        },
        "new worktree form ready on main",
    );

    for (branch_name, expect_already_checked_out) in
        [("main", true), ("feat/existing-local", false)]
    {
        // A. Open Base picker while worktree_check is still pending, then let check resolve to dimmed.
        let mut gate = None;
        harness.act(|_, window, cx| {
            launcher.update(cx, |view, cx| {
                gate = Some(view.stage_worktree_check_gate_for_test());
                view.set_new_worktree_branch_for_test(branch_name, cx);
                if let Some(wt) = &view.new_worktree {
                    wt.branch_field.read(cx).focus_handle().focus(window, cx);
                }
            });
        });
        let gate = gate.unwrap();
        harness.wait(
            |_| gate.is_entered(),
            "worktree_check parked before applying dimmed state",
        );

        harness.visual.simulate_keystrokes("tab space");
        harness.visual.run_until_parked();
        assert!(
            harness.bounds("LAUNCHER_BASE_PICKER").is_some(),
            "{branch_name}: Base picker opens while check is still pending"
        );
        harness.act(|_, window, cx| {
            let picker_field = launcher
                .read(cx)
                .new_worktree
                .as_ref()
                .unwrap()
                .base_picker
                .as_ref()
                .unwrap()
                .field
                .clone();
            assert!(picker_field.read(cx).focus_handle().is_focused(window));
        });

        let applied = gate.release();
        harness.wait(
            |h| {
                applied.is_applied()
                    && h.bounds("LAUNCHER_BASE_PICKER").is_none()
                    && h.read_root(|_, cx| {
                        launcher
                            .read(cx)
                            .new_worktree
                            .as_ref()
                            .is_some_and(|wt| wt.base_dimmed() && wt.base_picker.is_none())
                    })
            },
            "dimmed resolution closes open Base picker",
        );

        harness.act(|_, window, cx| {
            let wt = launcher.read(cx).new_worktree.as_ref().unwrap();
            if expect_already_checked_out {
                assert!(matches!(
                    wt.check,
                    Some(WorktreeNameCheck::AlreadyCheckedOut { .. })
                ));
            } else {
                assert!(matches!(
                    wt.check,
                    Some(WorktreeNameCheck::ExistingBranch { .. })
                ));
            }
            assert!(wt.base_picker.is_none());
            assert!(wt.base.is_none(), "{branch_name}: no base committed");
            assert!(
                wt.branch_field.read(cx).focus_handle().is_focused(window),
                "{branch_name}: closing dimmed Base picker returns focus to Branch"
            );
        });

        // Reset branch so Base becomes enabled again before testing closed base_focus recovery.
        harness.act(|_, window, cx| {
            launcher.update(cx, |view, cx| {
                view.set_new_worktree_branch_for_test("", cx);
                if let Some(wt) = &view.new_worktree {
                    wt.branch_field.read(cx).focus_handle().focus(window, cx);
                }
            });
        });
        harness.wait(
            |h| {
                h.read_root(|_, cx| {
                    launcher
                        .read(cx)
                        .new_worktree
                        .as_ref()
                        .is_some_and(|wt| !wt.base_dimmed())
                })
            },
            "base re-enabled after clearing branch",
        );

        // B. Closed Base pill focused while worktree_check is pending -> resolves dimmed -> recovers to Branch.
        let mut gate = None;
        harness.act(|_, _, cx| {
            launcher.update(cx, |view, cx| {
                gate = Some(view.stage_worktree_check_gate_for_test());
                view.set_new_worktree_branch_for_test(branch_name, cx);
            });
        });
        let gate = gate.unwrap();
        harness.wait(
            |_| gate.is_entered(),
            "worktree_check parked with closed Base focused",
        );
        harness.visual.simulate_keystrokes("tab");
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            let wt = launcher.read(cx).new_worktree.as_ref().unwrap();
            assert!(wt.base_focus.is_focused(window));
        });

        let applied = gate.release();
        harness.wait(
            |h| {
                applied.is_applied()
                    && h.read_root(|_, cx| {
                        launcher
                            .read(cx)
                            .new_worktree
                            .as_ref()
                            .is_some_and(|wt| wt.base_dimmed())
                    })
            },
            "dimmed resolution updates state while closed Base focused",
        );
        harness.visual.run_until_parked();
        harness.act(|_, window, cx| {
            let wt = launcher.read(cx).new_worktree.as_ref().unwrap();
            assert!(!wt.base_focus.is_focused(window));
            assert!(
                wt.branch_field.read(cx).focus_handle().is_focused(window),
                "{branch_name}: dimming focused Base pill returns focus to Branch"
            );
        });

        // Reset before next case.
        harness.act(|_, window, cx| {
            launcher.update(cx, |view, cx| {
                view.set_new_worktree_branch_for_test("", cx);
                if let Some(wt) = &view.new_worktree {
                    wt.branch_field.read(cx).focus_handle().focus(window, cx);
                }
            });
        });
        harness.wait(
            |h| {
                h.read_root(|_, cx| {
                    launcher
                        .read(cx)
                        .new_worktree
                        .as_ref()
                        .is_some_and(|wt| !wt.base_dimmed())
                })
            },
            "base reset between cases",
        );
    }
}

#[test]
fn local_started_chat_retry_keeps_entry_key_only_reuse_policy() {
    let mut harness = modal_harness(1200., 900., Vec::new(), Vec::new(), ChatMode::Runtime);
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        let launcher = root.render_launcher(None, true, window, cx);
        let codex = EntryKey::Agent("codex".into());
        let claude = EntryKey::Agent("claude".into());
        let scope = ProjectScope::Root;
        let first_key = launcher
            .read(cx)
            .build_chat_launch(
                &codex,
                &scope,
                Some("/tmp/repo-a".into()),
                None,
                false,
                None,
                (80, 24),
                None,
            )
            .1;
        launcher.update(cx, |view, cx| {
            view.finish_local_chat_launch(
                first_key,
                Some("local-session-1".into()),
                &Err(runner_core::protocol::ClientError::msg("layout failed")),
                cx,
            );
            // Picking a checkout or opening/exiting New worktree must not eagerly discard local `started`.
            view.pick_checkout(PathBuf::from("/tmp/repo-b"), window, cx);
        });
        let (retry_same_entry, _) = launcher.read(cx).build_chat_launch(
            &codex,
            &scope,
            Some("/tmp/repo-b".into()),
            Some(WorktreeSpec {
                branch: "feat/local".into(),
                base: Some("main".into()),
            }),
            false,
            None,
            (80, 24),
            None,
        );
        assert_eq!(
            retry_same_entry.started.as_deref(),
            Some("local-session-1"),
            "local retry must preserve EntryKey-only reuse policy"
        );
        let (other_entry, _) = launcher.read(cx).build_chat_launch(
            &claude,
            &scope,
            Some("/tmp/repo-a".into()),
            None,
            false,
            None,
            (80, 24),
            None,
        );
        assert!(
            other_entry.started.is_none(),
            "different local EntryKey must not reuse another agent's started session"
        );
    });
}

#[test]
fn cmd_n_from_focused_empty_split_opens_new_launcher_preserves_split_search_and_fills_only_selected_pane_once(
) {
    let tmp = tempfile::Builder::new()
        .prefix("cmd-n-empty-split-")
        .tempdir()
        .unwrap();
    let project_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_str = project_dir.to_string_lossy().into_owned();

    let mut harness = modal_harness(1200., 1000., Vec::new(), Vec::new(), ChatMode::Runtime);
    let mut project_id = String::new();
    let mut split_tab_id = String::new();
    let mut peer_pane_id = String::new();
    let mut peer_session_id = String::new();
    harness.act(|root, window, cx| {
        root.start_chat_modal = None;
        project_id = root
            .core(cx)
            .project_create_checked("SplitRepo".into(), Some(project_str.clone()))
            .unwrap()
            .id;
        root.new_terminal_tab_in(
            ProjectScope::Project(project_id.clone()),
            Some(project_str.clone()),
            window,
            cx,
        );
    });
    harness.wait(
        |h| {
            h.read_root(|root, _| {
                let Some(layout) = root.tabs.active() else {
                    return false;
                };
                let Some(session_id) = layout.focused_session_id() else {
                    return false;
                };
                split_tab_id = layout.id.clone();
                peer_pane_id = layout.focused_pane_id.clone();
                peer_session_id = session_id.to_owned();
                true
            })
        },
        "initial occupied peer terminal ready",
    );

    // Split Right, leaving the new right pane empty and focused, and type into its search field.
    let mut empty_pane_id = String::new();
    harness.act(|root, window, cx| {
        let mut draft = root.tabs.active().unwrap().clone();
        empty_pane_id = draft.split(&peer_pane_id, SplitOrientation::Row).unwrap();
        *root.tabs.active_mut().unwrap() = draft.clone();
        root.front_page_client(cx)
            .save_local_layout(&draft)
            .unwrap();
        root.reload_tabs(cx).unwrap();
        let pane = PaneKey::new(&split_tab_id, &empty_pane_id);
        let launcher = root.render_launcher(Some(pane), false, window, cx);
        launcher.update(cx, |view, cx| {
            view.focus(window, cx);
            view.query
                .update(cx, |query, cx| query.set_text("terminal", cx));
        });
    });
    harness.visual.run_until_parked();
    let empty_pane = PaneKey::new(&split_tab_id, &empty_pane_id);

    // ⌘N opens a separate full-page New Tab launcher instead of reusing the empty split pane.
    harness.act(|root, window, cx| {
        root.open_new_tab_modal(&NewTab, window, cx);
        assert!(root.launcher_page_visible());
        let target = root.front_page_client(cx).target;
        let page = root.render_launcher(None, true, window, cx);
        assert_eq!(page.read(cx).query.read(cx).text(), "");
        assert_eq!(
            root.launchers
                .pane_query_text(&target, &empty_pane, cx)
                .as_deref(),
            Some("terminal")
        );
        assert_eq!(root.tabs.tabs().len(), 1);
        assert_eq!(root.core(cx).session_list_recent_direct().unwrap().len(), 1);
    });

    // Closing the standalone launcher returns to the split with the empty pane, its search, and
    // its focus restored automatically via leave_launcher_page -> focus_active_terminal.
    harness.act(close_tab);
    harness.visual.run_until_parked();
    harness.act(|root, window, cx| {
        assert!(!root.launcher_page_visible());
        let layout = root.tabs.active().expect("split tab remains active");
        assert_eq!(layout.id, split_tab_id);
        assert_eq!(layout.focused_pane_id, empty_pane_id);
        assert!(layout.focused_session_id().is_none());
        let leaves = layout.root.leaves();
        assert_eq!(leaves.len(), 2);
        let peer = leaves
            .into_iter()
            .find(|leaf| leaf.id == peer_pane_id)
            .unwrap();
        assert_eq!(peer.session_id.as_deref(), Some(peer_session_id.as_str()));
        let target = root.front_page_client(cx).target;
        assert_eq!(
            root.launchers
                .pane_query_text(&target, &empty_pane, cx)
                .as_deref(),
            Some("terminal")
        );
        let shown = root
            .launchers
            .get(&target, Some(&empty_pane))
            .expect("shown split pane launcher should remain cached");
        assert!(
            shown
                .read(cx)
                .query
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "closing the standalone launcher must return focus to the empty split pane launcher"
        );
        assert_eq!(root.core(cx).session_list_recent_direct().unwrap().len(), 1);
    });

    // Pressing Enter without refocusing fills only that selected pane once and keeps the peer.
    harness.visual.simulate_keystrokes("enter");
    let mut filled_session_id = String::new();
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let Some(layout) = root.tabs.active() else {
                    return false;
                };
                if layout.id != split_tab_id || root.tabs.tabs().len() != 1 {
                    return false;
                }
                let leaves = layout.root.leaves();
                if leaves.len() != 2 {
                    return false;
                }
                let peer_ok = leaves.iter().any(|leaf| {
                    leaf.id == peer_pane_id
                        && leaf.session_id.as_deref() == Some(peer_session_id.as_str())
                });
                let filled = leaves
                    .iter()
                    .find(|leaf| leaf.id == empty_pane_id)
                    .and_then(|leaf| leaf.session_id.as_deref());
                let Some(session_id) = filled else {
                    return false;
                };
                filled_session_id = session_id.to_owned();
                let direct_sessions = root.core(cx).session_list_recent_direct().unwrap();
                peer_ok && session_id != peer_session_id && direct_sessions.len() == 2
            })
        },
        "Enter fills only the focused empty split pane once",
    );
    harness.visual.run_until_parked();
    harness.read_root(|root, cx| {
        let direct_sessions = root.core(cx).session_list_recent_direct().unwrap();
        assert_eq!(direct_sessions.len(), 2);
        assert!(direct_sessions
            .iter()
            .any(|s| s.session_id == peer_session_id));
        assert!(direct_sessions
            .iter()
            .any(|s| s.session_id == filled_session_id));
        let layout = root.tabs.active().unwrap();
        assert_eq!(layout.root.leaves().len(), 2);
    });

    // Contrast with ⌘T (NewTerminal): from a focused empty split pane it fills that pane in place.
    let mut third_pane_id = String::new();
    harness.act(|root, window, cx| {
        let mut draft = root.tabs.active().unwrap().clone();
        third_pane_id = draft
            .split(&empty_pane_id, SplitOrientation::Column)
            .unwrap();
        *root.tabs.active_mut().unwrap() = draft.clone();
        root.front_page_client(cx)
            .save_local_layout(&draft)
            .unwrap();
        root.reload_tabs(cx).unwrap();
        let pane = PaneKey::new(&split_tab_id, &third_pane_id);
        let _ = root.render_launcher(Some(pane), false, window, cx);
        root.new_terminal_action(&NewTerminal, window, cx);
    });
    let mut cmd_t_session_id = String::new();
    harness.wait(
        |h| {
            h.read_root(|root, cx| {
                let Some(layout) = root.tabs.active() else {
                    return false;
                };
                if layout.id != split_tab_id || root.tabs.tabs().len() != 1 {
                    return false;
                }
                let leaves = layout.root.leaves();
                if leaves.len() != 3 {
                    return false;
                }
                let Some(session_id) = leaves
                    .into_iter()
                    .find(|leaf| leaf.id == third_pane_id)
                    .and_then(|leaf| leaf.session_id.as_deref())
                else {
                    return false;
                };
                cmd_t_session_id = session_id.to_owned();
                !root.launcher_page_visible()
                    && root.core(cx).session_list_recent_direct().unwrap().len() == 3
            })
        },
        "Cmd+T fills focused empty split pane in place without opening New tab",
    );

    harness.act(|root, _, cx| {
        for id in [&peer_session_id, &filled_session_id, &cmd_t_session_id] {
            if !id.is_empty() {
                let _ = root.core(cx).session_close(id);
            }
        }
    });
}
