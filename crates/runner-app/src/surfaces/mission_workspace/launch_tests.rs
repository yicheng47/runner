use super::*;
use crate::surfaces::start_chat::{tests::modal_harness, ChatMode};
use futures::channel::mpsc;
use runner_core::protocol::{
    project::ProjectScope, session::StartDirectSessionOutput, ClientResult, DaemonClient,
    EventSubscription, Request, Response, Transport,
};
use runner_daemon::daemon::InProcessTransport;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Path {
    Chat,
    LauncherShell,
    Tab,
    Split,
    FreshSplit,
    Drawer,
    EmptyChat,
    EmptyShell,
    PageChat,
    PageShell,
    MissionTab,
    Reserve,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum During {
    Stay,
    Switch,
    Delete,
    NewerSnapshot,
    Resize,
    Reconnect,
    LostStart,
    LostLayout,
    Refused,
    Conflict,
    Reversed,
    LostRefresh,
    LostNodes,
    Hide,
    Activate,
    CloseAdd,
    MissingNode,
}

struct Probe {
    hidden_tab: Option<String>,
    pending: crate::surfaces::start_chat::launcher::PendingLauncherTabs,
    during: During,
    inner: InProcessTransport,
    owner: std::thread::ThreadId,
    dispatcher: gpui::TestDispatcher,
    input: mpsc::UnboundedSender<(&'static str, Instant, Arc<AtomicBool>)>,
    calls: Mutex<Vec<(&'static str, bool)>>,
    enabled: AtomicBool,
    sessions: Mutex<Vec<String>>,
}

impl Transport for Probe {
    fn call(&self, request: Request) -> ClientResult<Response> {
        if std::thread::current().id() != self.owner {
            return self.inner.call(request);
        }
        let method = request.method_name();
        let foreground = self.dispatcher.scheduler().is_main_thread();
        let probe = self.enabled.load(Ordering::SeqCst);
        let handled = Arc::new(AtomicBool::new(false));
        if probe {
            self.calls.lock().unwrap().push((method, foreground));
            self.input
                .unbounded_send((method, Instant::now(), handled.clone()))
                .unwrap();
        }
        let mut result =
            match request {
                // A real local PTY exercises attachment and input without running an agent.
                Request::session_start_runtime_with_speed {
                    scope,
                    cwd,
                    cols,
                    rows,
                    ..
                } => {
                    let session = crate::test_support::client(&self.inner.0)
                        .session_start_shell_in(scope, cwd.clone(), cols, rows, None)?;
                    Ok(Response::session_start_runtime_with_speed(Ok(
                        StartDirectSessionOutput {
                            session,
                            cwd,
                            project_id: None,
                        },
                    )))
                }
                Request::session_start_shell_in { .. } if self.during == During::Refused => {
                    Ok(Response::session_start_shell_in(Err(
                        runner_core::protocol::ClientError::msg("bounded refusal"),
                    )))
                }
                other => self.inner.call(other),
            };
        if let Ok(Response::node_list(Ok(rows))) = &mut result {
            rows.retain(|row| {
                Some(&row.id) != self.hidden_tab.as_ref()
                    && !((self.during == During::MissingNode
                        || (self.during == During::Delete
                            && !self.sessions.lock().unwrap().is_empty()))
                        && row.node_type == runner_core::protocol::node::NodeType::Mission)
            });
        }
        let first = self.during == During::Reversed
            && method.starts_with("session_start_")
            && self.sessions.lock().unwrap().is_empty();
        match &result {
            Ok(Response::session_start_runtime_with_speed(Ok(output))) => self
                .sessions
                .lock()
                .unwrap()
                .push(output.session.id.clone()),
            Ok(Response::session_start_shell_in(Ok(output))) => {
                self.sessions.lock().unwrap().push(output.id.clone())
            }
            _ => {}
        }
        // GPUI's test scheduler multiplexes both queues onto one OS thread.
        // Only a background call may yield to the foreground while holding a reply.
        if probe && !foreground {
            while !handled.load(Ordering::SeqCst) {
                assert!(
                    self.dispatcher.tick(false),
                    "no foreground progress during {method}"
                );
            }
        }
        if first {
            // Finish the second tab's entire launch before returning the first start reply.
            while self.pending.lock().unwrap().len() > 1 {
                assert!(self.dispatcher.tick(false), "second launch stalled");
            }
            assert_eq!(self.sessions.lock().unwrap().len(), 2);
        }
        if probe
            && self.during == During::LostRefresh
            && method == "session_list_recent_direct"
            && !self.sessions.lock().unwrap().is_empty()
        {
            return Err(runner_core::protocol::ClientError::msg("refresh refused"));
        }
        if probe
            && self.during == During::LostNodes
            && method == "node_list"
            && self
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(name, _)| *name == "node_tab_upsert")
        {
            return Err(runner_core::protocol::ClientError::msg(
                "node refresh refused",
            ));
        }
        if matches!(
            (self.during, method),
            (During::LostStart, "session_start_shell_in")
                | (
                    During::LostLayout,
                    "node_tab_upsert" | "node_mission_layout_set"
                )
        ) && probe
        {
            return Err(runner_core::protocol::ClientError::msg(
                "runnerd request deadline exceeded",
            ));
        }
        result
    }
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        self.inner.subscribe()
    }
}

#[test]
fn local_launch_replies_allow_other_pane_input() {
    for path in [
        Path::Chat,
        Path::LauncherShell,
        Path::Tab,
        Path::Split,
        Path::Drawer,
    ] {
        exercise_launch(path, During::Stay);
    }
}

#[test]
fn local_launch_preserves_selection_and_handles_lost_replies() {
    for path in [
        Path::Chat,
        Path::LauncherShell,
        Path::Tab,
        Path::Split,
        Path::Drawer,
    ] {
        exercise_launch(path, During::Switch);
    }
    for path in [Path::Chat, Path::LauncherShell, Path::Split, Path::Drawer] {
        for during in [
            During::Delete,
            During::Reconnect,
            During::LostLayout,
            During::LostRefresh,
        ] {
            exercise_launch(path, during);
        }
    }
    for during in [
        During::Conflict,
        During::Reversed,
        During::NewerSnapshot,
        During::LostStart,
        During::Refused,
    ] {
        exercise_launch(Path::Split, during);
    }
    for path in [Path::Chat, Path::LauncherShell] {
        exercise_launch(path, During::LostNodes);
    }
}

#[test]
fn local_launch_splits_a_running_terminal() {
    exercise_launch(Path::FreshSplit, During::Stay);
}

#[test]
fn local_launch_from_page_or_without_tabs() {
    for path in [
        Path::EmptyChat,
        Path::EmptyShell,
        Path::PageChat,
        Path::PageShell,
        Path::MissionTab,
        Path::Reserve,
    ] {
        exercise_launch(path, During::Stay);
    }
}

#[test]
fn local_launch_serializes_drawer_edits() {
    for during in [
        During::Resize,
        During::Hide,
        During::Activate,
        During::CloseAdd,
        During::MissingNode,
    ] {
        exercise_launch(Path::Drawer, during);
    }
}

fn exercise_launch(path: Path, during: During) {
    eprintln!("exercise {path:?} {during:?}");
    let mut h = modal_harness(1600., 900., vec![], vec![], ChatMode::Runtime);
    let (input, mut receive) = mpsc::unbounded::<(&'static str, Instant, Arc<AtomicBool>)>();
    let core = h.read_root(|root, cx| root.app_store.read(cx).test_core.clone());
    let client = crate::test_support::client(&core);
    let cwd = Some(core.app_data_dir.to_string_lossy().into_owned());
    let other = client
        .session_start_shell_in(ProjectScope::Root, cwd.clone(), Some(80), Some(24), None)
        .unwrap()
        .id;
    let zero_tabs = matches!(
        path,
        Path::EmptyChat | Path::EmptyShell | Path::MissionTab | Path::Reserve
    );
    // Keep the independent input mirror alive but outside the zero-tab window.
    let hidden_tab = zero_tabs.then(|| {
        client
            .node_list()
            .unwrap()
            .into_iter()
            .find(|row| {
                PaneLayout::from_node_row(row).is_ok_and(|tab| tab.contains_session(&other))
            })
            .unwrap()
            .id
    });
    let probe = Arc::new(Probe {
        hidden_tab,
        pending: h.read_root(|root, cx| root.app_store.read(cx).launcher_tabs_pending.clone()),
        during,
        inner: InProcessTransport(core.clone()),
        owner: std::thread::current().id(),
        dispatcher: h.read_root(|_, cx| {
            cx.background_executor()
                .dispatcher()
                .as_test()
                .unwrap()
                .clone()
        }),
        input,
        calls: Mutex::default(),
        enabled: AtomicBool::new(false),
        sessions: Mutex::default(),
    });
    let latencies = Arc::new(Mutex::new(Vec::new()));
    let second = (during == During::Reversed).then(|| {
        let mut layout = PaneLayout::single(None, &[]);
        layout.id = runner_core::event_log::UlidGen::new().next().unwrap();
        client
            .node_tab_upsert(layout.upsert_input().unwrap())
            .unwrap();
        layout.id
    });
    let prior = matches!(during, During::Hide | During::Activate | During::CloseAdd).then(|| {
        client
            .session_start_shell_in(ProjectScope::Root, cwd.clone(), Some(80), Some(24), None)
            .unwrap()
            .id
    });
    h.act(|root, window, cx| {
        root.start_chat_modal = None;
        let daemon = DaemonClient::new(probe.clone());
        root.app_store.update(cx, |store, cx| {
            if path == Path::Drawer {
                crate::app_store::seed_mixed_working_sessions(store);
            }
            store.client = daemon.clone();
            store.refresh_sessions(cx);
        });
        let mirror = root.app_store.read(cx).bridge.attach(&other).unwrap();
        let times = latencies.clone();
        let other_id = other.clone();
        let writer = client.clone();
        let second_tab = second.clone();
        let prior_shell = prior.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let mut placed = false;
            let mut changed = false;
            while let Some((method, start, handled)) = receive.next().await {
                mirror.send_text("x").unwrap();
                placed |= method == "node_tab_upsert";
                let intervene = if during == During::NewerSnapshot {
                    placed && method == "node_list"
                } else {
                    method.starts_with("session_start_")
                };
                if !changed && intervene && during != During::Stay {
                    changed = true;
                    weak.update_in(cx, |root, window, cx| match during {
                        During::Switch => {
                            if matches!(path, Path::Tab | Path::Drawer) {
                                root.set_route(AppRoute::Settings, cx);
                            } else {
                                assert!(root.tabs.activate_session(&other_id));
                            }
                            root.root_focus.focus(window, cx);
                        }
                        During::Reversed => {
                            assert!(root.tabs.activate(second_tab.as_deref().unwrap()));
                            let draft = root.tabs.active().unwrap().clone();
                            root.spawn_terminal_in_pane(
                                draft.focused_pane_id.clone(),
                                draft,
                                ProjectScope::Root,
                                None,
                                window,
                                cx,
                            );
                        }
                        During::Hide | During::Activate => {
                            root.mission_workspace.update(cx, |ws, cx| {
                                if during == During::Hide {
                                    ws.hide_terminal_drawer(window, cx);
                                } else {
                                    ws.activate_terminal_drawer_shell(
                                        prior_shell.as_deref().unwrap(),
                                        window,
                                        cx,
                                    );
                                }
                                root.root_focus.focus(window, cx);
                                ws.load_mission_layout(cx).unwrap();
                                assert_eq!(ws.layout.drawer.open(), during != During::Hide);
                            })
                        }
                        During::Delete if path != Path::Drawer => {
                            writer
                                .node_tab_delete(root.tabs.active_tab_id().unwrap())
                                .unwrap();
                        }
                        During::Resize => root.mission_workspace.update(cx, |ws, cx| {
                            ws.layout.drawer.set_height(317.);
                            ws.drawer_resizing = true;
                            ws.load_mission_layout(cx).unwrap();
                            assert_eq!(ws.layout.drawer.height(), 317.);
                            ws.finish_terminal_drawer_resize(cx);
                            ws.load_mission_layout(cx).unwrap();
                            assert_eq!(ws.layout.drawer.height(), 317.);
                        }),
                        During::Reconnect => root.app_store.update(cx, |store, _| {
                            store.mark_daemon_disconnected_sync();
                            store.mark_daemon_reconnected_sync();
                        }),
                        During::NewerSnapshot | During::Conflict => {
                            let rows = writer.node_list().unwrap();
                            let row = rows
                                .iter()
                                .find(|row| Some(row.id.as_str()) == root.tabs.active_tab_id())
                                .unwrap();
                            let mut layout = PaneLayout::from_node_row(row).unwrap();
                            layout.name = Some("newer edit".into());
                            writer
                                .node_tab_upsert(layout.upsert_input().unwrap())
                                .unwrap();
                            let latest = writer.node_list().unwrap();
                            root.app_store
                                .update(cx, |store, cx| store.replace_nodes(latest, cx));
                        }
                        _ => {}
                    })
                    .unwrap();
                }
                times.lock().unwrap().push(start.elapsed());
                handled.store(true, Ordering::SeqCst);
            }
        })
        .detach();
        root.reload_tabs(cx).unwrap();
        root.set_route(AppRoute::Chat, cx);
        if let Some(second) = &second {
            assert!(root.tabs.activate(second));
            let layout = root.tabs.active().unwrap();
            root.render_launcher(
                Some(crate::surfaces::panes::PaneKey::new(
                    second,
                    &layout.focused_pane_id,
                )),
                true,
                window,
                cx,
            );
        }
        if zero_tabs {
            assert!(root.tabs.tabs().is_empty());
        } else {
            assert!(root.tabs.activate_session(&other));
            root.ensure_active_tab_attached(window, cx).unwrap();
        }
        if path == Path::Drawer {
            let node = runner_daemon::repo::node::ensure_mission_node(
                &core.db.get().unwrap(),
                "test-mission",
                None,
            )
            .unwrap();
            if let Some(prior) = &prior {
                let mut layout = MissionLayout::default();
                layout.drawer.add(prior.clone());
                client
                    .node_mission_layout_set(&node.id, layout.serialize().unwrap())
                    .unwrap();
            }
            root.reload_tabs(cx).unwrap();
            root.mission_workspace.update(cx, |ws, cx| {
                ws.mission_id = Some("test-mission".into());
                ws.mission = Some(daemon.mission_get("test-mission").unwrap());
                ws.mission_node_id = (during != During::MissingNode).then_some(node.id);
                ws.load_mission_layout(cx).unwrap();
                ws.client = crate::surfaces::front_page::FrontPageClient::local(daemon);
                ws.active = true;
            });
            root.set_route(AppRoute::Mission("test-mission".into()), cx);
        } else if path == Path::MissionTab {
            root.set_route(AppRoute::Mission("test-mission".into()), cx);
        } else if matches!(path, Path::PageChat | Path::PageShell) {
            root.open_new_tab_modal(&NewTab, window, cx);
            assert_eq!(root.route, AppRoute::Launcher);
        } else if zero_tabs {
            root.render_launcher(None, true, window, cx);
        } else if during == During::Delete {
            root.test_open_empty_tab(window, cx);
        } else if matches!(path, Path::Chat | Path::LauncherShell | Path::Split) {
            let layout = root.tabs.active_mut().unwrap();
            layout
                .split(&layout.focused_pane_id.clone(), SplitOrientation::Row)
                .unwrap();
            let draft = layout.clone();
            root.front_page_client(cx)
                .save_local_layout(&draft)
                .unwrap();
            root.reload_tabs(cx).unwrap();
        }
    });
    if path == Path::FreshSplit {
        h.wait(
            |h| {
                h.read_root(|root, cx| {
                    root.active_focused_session_id().as_ref() == Some(&other)
                        && root.attached.contains_key(&other)
                        && root.session_is_interactive(&other, cx)
                })
            },
            "source shell ready before splitting",
        );
        h.act(|root, window, cx| root.focus_active_terminal(window, cx));
    }
    let tab = h.read_root(|root, _| root.tabs.active_tab_id().unwrap_or_default().to_owned());
    let start = Instant::now();
    probe.enabled.store(true, Ordering::SeqCst);
    h.act(|root, window, cx| {
        for _ in 0..if during == During::Switch { 2 } else { 1 } {
            match path {
                Path::Chat | Path::EmptyChat | Path::PageChat => {
                    root.test_start_local_chat(window, cx)
                }
                Path::Reserve => root.test_reserve_local_chat(window, cx),
                Path::LauncherShell | Path::EmptyShell | Path::PageShell => {
                    root.test_start_launcher_terminal(window, cx)
                }
                Path::Tab | Path::MissionTab => {
                    root.new_terminal_tab_in(ProjectScope::Root, cwd.clone(), window, cx)
                }
                Path::FreshSplit => {
                    let pane = root.tabs.active().unwrap().focused_pane_id.clone();
                    root.split_pane(&pane, SplitOrientation::Row, window, cx);
                }
                Path::Split => {
                    let draft = root.tabs.active().unwrap().clone();
                    root.spawn_terminal_in_pane(
                        draft.focused_pane_id.clone(),
                        draft,
                        ProjectScope::Root,
                        cwd.clone(),
                        window,
                        cx,
                    );
                }
                Path::Drawer => root.mission_workspace.update(cx, |ws, cx| {
                    if during == During::CloseAdd {
                        ws.close_terminal_drawer_shell(prior.as_deref().unwrap(), window, cx);
                    }
                    ws.add_terminal_drawer_shell(window, cx);
                }),
            }
        }
    });
    h.wait(
        |h| {
            h.read_root(|root, cx| {
                root.app_store
                    .read(cx)
                    .launcher_tabs_pending
                    .lock()
                    .unwrap()
                    .is_empty()
                    && root
                        .mission_workspace
                        .read(cx)
                        .starting_drawer_shells
                        .is_empty()
                    && root.mission_workspace.read(cx).pending_drawer_resizes == 0
                    && root.mission_workspace.read(cx).pending_drawer_selections == 0
                    && root
                        .mission_workspace
                        .read(cx)
                        .closing_drawer_shells
                        .is_empty()
                    && (during == During::MissingNode
                        || probe.calls.lock().unwrap().iter().any(|(method, _)| {
                            method.starts_with("session_start_")
                                || (path == Path::Reserve && *method == "node_tab_upsert")
                        }))
            })
        },
        "launch replies applied",
    );
    if during == During::Resize {
        h.wait(
            |_| {
                probe
                    .calls
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(name, _)| *name == "node_mission_layout_set")
                    .count()
                    == 2
            },
            "resize persisted after launch",
        );
    }
    let sessions = probe.sessions.lock().unwrap().clone();

    assert_eq!(
        sessions.len(),
        if during == During::Reversed {
            2
        } else {
            usize::from(
                !matches!(during, During::Refused | During::MissingNode) && path != Path::Reserve,
            )
        },
        "{path:?} {during:?}"
    );
    if path == Path::Reserve {
        h.wait(
            |h| h.read_root(|root, _| root.route == AppRoute::Chat && root.tabs.active().is_some()),
            "reserved tab selected",
        );
    } else if during == During::Stay {
        let id = &sessions[0];
        h.wait(
            |h| {
                h.read_root(|root, cx| {
                    if path == Path::Drawer {
                        let ws = root.mission_workspace.read(cx);
                        ws.layout.drawer.active_shell() == Some(id) && ws.attached.contains_key(id)
                    } else {
                        root.route == AppRoute::Chat
                            && root.active_focused_session_id().as_ref() == Some(id)
                            && root.attached.contains_key(id)
                    }
                })
            },
            "new session selected and attached to the target",
        );
        // A silent PTY can legitimately stay in Starting longer than the harness's usual wait.
        h.wait_with_timeout(
            crate::surfaces::chat_lifecycle::TRANSITION_HARD_TIMEOUT + Duration::from_secs(5),
            |h| {
                probe.dispatcher.advance_clock(Duration::from_millis(100));
                h.read_root(|root, cx| {
                    if path == Path::Drawer {
                        let ws = root.mission_workspace.read(cx);
                        ws.layout.drawer.active_shell() == Some(id)
                            && ws.attached.contains_key(id)
                            && ws.mission_terminal_interactive(id, cx)
                    } else {
                        root.route == AppRoute::Chat
                            && root.active_focused_session_id().as_ref() == Some(id)
                            && root.attached.contains_key(id)
                            && root.session_is_interactive(id, cx)
                    }
                })
            },
            "launched terminal accepts input",
        );
        if matches!(
            path,
            Path::EmptyChat
                | Path::EmptyShell
                | Path::PageChat
                | Path::PageShell
                | Path::MissionTab
        ) {
            h.act(|root, window, cx| {
                assert!(
                    root.chat_focus.is_focused(window)
                        || root.attached[&sessions[0]]
                            .terminal_focus
                            .is_focused(window)
                );
                assert!(root
                    .launchers
                    .page(&root.front_page_client(cx).target)
                    .is_none());
            });
        }
        h.read_root(|root, cx| {
            let chat = if path == Path::Drawer {
                &root.mission_workspace.read(cx).attached[id]
            } else {
                &root.attached[id]
            };
            chat.terminal.send_text("x").unwrap();
        });
    } else {
        let rows = client.node_list().unwrap();
        let target = rows.iter().find(|row| row.id == tab);
        let calls = probe.calls.lock().unwrap().clone();
        assert_eq!(
            calls
                .iter()
                .filter(|(name, _)| name.starts_with("session_start_"))
                .count(),
            if during == During::Reversed {
                2
            } else {
                usize::from(during != During::MissingNode)
            }
        );
        assert_eq!(
            calls
                .iter()
                .filter(|(name, _)| *name == "session_close")
                .count(),
            usize::from(during == During::CloseAdd)
        );
        h.act(|root, window, cx| {
            match during {
                During::Switch => {
                    if matches!(path, Path::Tab | Path::Drawer) {
                        assert_eq!(root.route, AppRoute::Settings);
                    } else {
                        assert_eq!(root.active_focused_session_id(), Some(other.clone()));
                        assert!(PaneLayout::from_node_row(target.unwrap())
                            .unwrap()
                            .contains_session(&sessions[0]));
                    }
                    assert!(root.root_focus.is_focused(window));
                    assert!(root.toasts.active().is_none());
                }
                During::Delete | During::LostRefresh | During::LostNodes | During::MissingNode => {
                    let toast = root.toasts.active().expect("failure must be visible");
                    if path == Path::Drawer {
                        assert!(matches!(&toast.owner, Some(crate::toast::ToastOwner::MissionAction { mission_id, .. }) if mission_id == "test-mission"));
                    }
                    if matches!(during, During::LostRefresh | During::LostNodes) {
                        assert!(toast.message.contains("refresh refused"));
                    } else if path != Path::Drawer {
                        assert!(target.is_none());
                    }
                }
                During::Reversed => {
                    assert_eq!(root.tabs.active_tab_id(), second.as_deref());
                    assert_eq!(root.active_focused_session_id().as_ref(), Some(&sessions[1]));
                    assert!(root.chat_focus.is_focused(window) || root.attached[&sessions[1]].terminal_focus.is_focused(window));
                    assert!(PaneLayout::from_node_row(target.unwrap()).unwrap().contains_session(&sessions[0]));
                    assert!(root.toasts.active().is_none());
                }
                During::NewerSnapshot | During::Conflict => assert_eq!(
                    root.tabs.active().unwrap().name.as_deref(),
                    Some("newer edit")
                ),
                During::Hide | During::Activate | During::CloseAdd | During::Resize => {
                    let ws = root.mission_workspace.read(cx);
                    let row = rows
                        .iter()
                        .find(|row| Some(&row.id) == ws.mission_node_id.as_ref())
                        .unwrap();
                    let layout = MissionLayout::from_node_row(row).unwrap();
                    assert_eq!(ws.layout, layout);
                    assert_eq!(layout.drawer.open(), during != During::Hide);
                    if matches!(during, During::Hide | During::Activate) {
                        assert!(root.root_focus.is_focused(window));
                        assert_eq!(layout.drawer.active_shell(), prior.as_deref());
                        assert!(layout.drawer.shells().contains(&sessions[0]));
                    } else {
                        if during == During::Resize {
                            assert_eq!(layout.drawer.height(), 317.);
                        } else {
                            assert!(ws.drawer_focus.is_focused(window) || ws.attached[&sessions[0]].terminal_focus.is_focused(window));
                        }
                        assert_eq!(layout.drawer.shells(), sessions.as_slice());
                        assert_eq!(layout.drawer.active_shell(), Some(sessions[0].as_str()));
                    }
                }
                During::LostLayout => {
                    let toast = root.toasts.active().expect("placement error must remain visible");
                    assert!(toast.message.contains("deadline exceeded"));
                    if path == Path::Drawer {
                        assert!(matches!(&toast.owner, Some(crate::toast::ToastOwner::MissionAction { mission_id, .. }) if mission_id == "test-mission"));
                        let ws = root.mission_workspace.read(cx);
                        let row = rows
                            .iter()
                            .find(|row| Some(&row.id) == ws.mission_node_id.as_ref())
                            .unwrap();
                        assert_eq!(
                            MissionLayout::from_node_row(row).unwrap().drawer.shells(),
                            sessions.as_slice()
                        );
                    } else {
                        assert!(PaneLayout::from_node_row(target.unwrap())
                            .unwrap()
                            .contains_session(&sessions[0]));
                    }
                }
                During::LostStart | During::Refused | During::Reconnect => {
                    assert!(!calls.iter().any(|(name, _)| *name == "node_tab_upsert"));
                    if during == During::Reconnect {
                        assert!(root.toasts.active().is_none());
                        if matches!(path, Path::Chat | Path::LauncherShell) {
                            let pane = root.tabs.active().unwrap();
                            let key = crate::surfaces::panes::PaneKey::new(&pane.id, &pane.focused_pane_id);
                            let view = root.render_launcher(Some(key), false, window, cx);
                            assert!(view.read(cx).error_for_test().is_none());
                        }
                        assert!(!calls.iter().any(|(name, _)| *name == "node_mission_layout_set"));
                    } else {
                        let message = &root.toasts.active().unwrap().message;
                        assert!(message.contains(if during == During::Refused {
                            "bounded refusal"
                        } else {
                            "deadline exceeded"
                        }));
                    }
                }
                During::Stay => unreachable!(),
            }
            if during == During::Conflict {
                assert!(!calls.iter().any(|(name, _)| *name == "node_tab_upsert"));
                assert!(root.toasts.active().is_some());
            }
            if !matches!(during, During::LostRefresh | During::LostNodes) {
                for id in &sessions {
                    assert!(root.session_entry(id, cx).is_some());
                }
            }
        });
    }
    if during == During::LostNodes {
        let latest = client.node_list().unwrap();
        h.act(|root, window, cx| {
            if root.active_focused_session_id().is_none() {
                assert!(root.launchers.start_pending(
                    &root.front_page_client(cx).target,
                    root.front_page_layout(),
                    cx
                ));
                root.new_terminal_action(&NewTerminal, window, cx);
            }
            root.app_store
                .update(cx, |store, cx| store.replace_nodes(latest, cx));
        });
        h.wait(
            |h| {
                h.read_root(|root, cx| {
                    root.active_focused_session_id().as_ref() == Some(&sessions[0])
                        && !root.launchers.start_pending(
                            &root.front_page_client(cx).target,
                            root.front_page_layout(),
                            cx,
                        )
                })
            },
            "recovered layout replaces pending launcher",
        );
        assert_eq!(probe.sessions.lock().unwrap().len(), 1);
    }
    if during == During::Hide {
        h.act(|root, window, cx| {
            root.mission_workspace
                .update(cx, |ws, cx| ws.toggle_terminal_drawer(window, cx));
        });
        h.wait(
            |h| {
                h.read_root(|root, cx| {
                    let ws = root.mission_workspace.read(cx);
                    ws.pending_drawer_selections == 0
                        && ws.layout.drawer.open()
                        && ws.layout.drawer.active_shell() == prior.as_deref()
                })
            },
            "toggle reopens the selected drawer shell",
        );
        let rows = client.node_list().unwrap();
        let layout = rows
            .iter()
            .find_map(|row| {
                MissionLayout::from_node_row(row)
                    .ok()
                    .filter(|layout| !layout.drawer.shells().is_empty())
            })
            .unwrap();
        assert!(layout.drawer.open());
        assert_eq!(layout.drawer.active_shell(), prior.as_deref());
    }
    probe.enabled.store(false, Ordering::SeqCst);
    let ready = start.elapsed();
    let calls = probe.calls.lock().unwrap().clone();
    let waits = calls.iter().filter(|(_, fg)| *fg).count();
    let times = latencies.lock().unwrap().clone();
    if during == During::Stay || waits > 0 {
        eprintln!(
            "{path:?} waits={waits} input={:?} ready={ready:?} calls={calls:?}",
            times.iter().max()
        );
    }
    if matches!(during, During::Stay | During::Switch | During::LostLayout) {
        let count = |method| calls.iter().filter(|(name, _)| *name == method).count();
        assert_eq!(
            count("node_tab_upsert"),
            usize::from(!matches!(
                path,
                Path::Drawer | Path::Tab | Path::MissionTab | Path::EmptyChat | Path::PageChat
            ))
        );
        assert_eq!(
            count("node_mission_layout_set"),
            usize::from(path == Path::Drawer)
        );
        for method in ["session_list_recent_direct", "session_details", "node_list"] {
            assert!(count(method) > 0, "{path:?} missing {method}");
        }
    }
    for id in sessions {
        client.session_close(&id).unwrap();
    }
    if let Some(prior) = prior.filter(|_| during != During::CloseAdd) {
        client.session_close(&prior).unwrap();
    }
    client.session_close(&other).unwrap();
    assert_eq!(calls.len(), times.len());
    assert_eq!(waits, 0, "{path:?} {during:?}");
}
