use super::*;
use crate::test_support::{StagedReplyGate, StagedReplyHandle};
use futures::{channel::mpsc, StreamExt};
use runner_core::protocol::{
    ClientResult, DaemonClient, EventSubscription, Request, Response, Transport,
};
use runner_daemon::daemon::InProcessTransport;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

struct Probe {
    inner: InProcessTransport,
    owner: std::thread::ThreadId,
    dispatcher: gpui::TestDispatcher,
    input: mpsc::UnboundedSender<Arc<AtomicBool>>,
    calls: Mutex<Vec<&'static str>>,
    reject: AtomicBool,
    lose: AtomicBool,
    fail_reads: AtomicBool,
}

impl Transport for Probe {
    fn call(&self, request: Request) -> ClientResult<Response> {
        let method = request.method_name();
        if method == "files_root_path" {
            self.calls.lock().unwrap().push(method);
        }
        let result = if method == "node_tab_upsert" && self.reject.swap(false, Ordering::AcqRel) {
            Err(runner_core::protocol::ClientError::msg(
                "Rejected tab write",
            ))
        } else if method == "node_list" && self.fail_reads.load(Ordering::Acquire) {
            Err(runner_core::protocol::ClientError::msg(
                "Tab refresh failed",
            ))
        } else {
            let result = self.inner.call(request);
            if method == "node_tab_upsert" && self.lose.swap(false, Ordering::AcqRel) {
                Err(runner_core::protocol::ClientError::msg("Lost tab reply"))
            } else {
                result
            }
        };
        if std::thread::current().id() == self.owner
            && matches!(
                method,
                "node_list" | "node_tab_upsert" | "node_tab_delete" | "node_move"
            )
        {
            assert!(
                !self.dispatcher.scheduler().is_main_thread(),
                "{method} on foreground"
            );
            self.calls.lock().unwrap().push(method);
            let handled = Arc::new(AtomicBool::new(false));
            self.input.unbounded_send(handled.clone()).unwrap();
            while !handled.load(Ordering::Acquire) {
                assert!(
                    self.dispatcher.tick(false),
                    "foreground stalled during {method}"
                );
            }
        }
        result
    }

    fn subscribe(&self) -> Box<dyn EventSubscription> {
        self.inner.subscribe()
    }
}

impl Probe {
    fn count(&self, name: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|method| **method == name)
            .count()
    }
}

type Host = gpui::WindowHandle<NativeRoot>;

struct Fixture {
    a: String,
    b: String,
    files: String,
    folder: PathBuf,
    host: Host,
    second: Host,
    store: Entity<crate::app_store::AppStore>,
    probe: Arc<Probe>,
}

impl Fixture {
    fn hold(&self, v: &mut VisualTestContext, refresh: bool) -> StagedReplyHandle {
        let (gate, handle) = StagedReplyGate::pair();
        self.store.update(v, |store, _| {
            if refresh {
                store.tab_writes.refresh = Some(gate);
            } else {
                store.tab_writes.reply = Some(gate);
            }
        });
        handle
    }

    fn wait(&self, v: &mut VisualTestContext) {
        wait_until(v, "tab reservations released", |v| {
            self.store.read_with(v, |store, _| {
                store.launcher_tabs_pending.lock().unwrap().is_empty()
            })
        });
    }
}

fn with_windows(run: impl FnOnce(&Fixture, &mut VisualTestContext)) {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("repo");
    init_git_repo(&folder, &[("one/lib.rs", "a"), ("two/lib.rs", "b")]);
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.run_until_parked();
    let (a, b, files) = store.update(&mut cx, |store, cx| {
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        let conn = store.test_core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('local-write', 'one', 'stopped', 'codex', 'codex', ?1, ?1)",
            [folder.to_string_lossy().as_ref()],
        )
        .unwrap();
        let mut mixed = PaneLayout::single(Some("local-write"), &[]);
        let files = mixed
            .split_with_app(
                "p1",
                DropSide::Right,
                [55., 45.],
                PaneApp::Files(FilesPaneState {
                    root: canon_norm(&folder),
                    navigator: FilesPaneNavigator::Files,
                    tree_filter: None,
                }),
            )
            .unwrap();
        let project = runner_daemon::repo::project::create(&conn, "Project", None).unwrap();
        let parent = runner_daemon::repo::node::ensure_project_node(&conn, &project.id).unwrap();
        let add = |layout: PaneLayout, parent| {
            runner_daemon::repo::node::create_tab(
                &conn,
                parent,
                "",
                0,
                &layout.serialize().unwrap(),
            )
            .unwrap()
            .id
        };
        let a = add(mixed, None);
        let b = add(PaneLayout::single(None, &[]), Some(&parent.id));
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh_sessions(cx);
        (a, b, files)
    });
    cx.run_until_parked();
    let open = |label: &str, cx: &mut TestAppContext| {
        cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                label.into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.route = AppRoute::Chat;
            root.apply_tab_rows(cx);
            assert!(root.tabs.activate(&a));
            root.tabs.active_mut().unwrap().focus_pane("p1");
            root
        })
    };
    let host = open("writes-a", &mut cx);
    let second = open("writes-b", &mut cx);
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(1000.)));
    visual.run_until_parked();
    let (input, mut receive) = mpsc::unbounded::<Arc<AtomicBool>>();
    let probe = store.update(&mut visual, |store, cx| {
        let probe = Arc::new(Probe {
            owner: std::thread::current().id(),
            inner: InProcessTransport(store.test_core.clone()),
            dispatcher: cx
                .background_executor()
                .dispatcher()
                .as_test()
                .unwrap()
                .clone(),
            input,
            calls: Default::default(),
            reject: AtomicBool::new(false),
            lose: AtomicBool::new(false),
            fail_reads: AtomicBool::new(false),
        });
        store.client = DaemonClient::new(probe.clone());
        cx.spawn(async move |_, cx| {
            while let Some(handled) = receive.next().await {
                second
                    .update(cx, |root, _, cx| {
                        root.set_sidebar_collapsed(!root.sidebar_collapsed, false, cx);
                        handled.store(true, Ordering::Release);
                    })
                    .unwrap();
            }
        })
        .detach();
        probe
    });
    run(
        &Fixture {
            a,
            b,
            files,
            folder,
            host,
            second,
            store,
            probe,
        },
        &mut visual,
    );
    for window in [host, second] {
        let _ = window.update(&mut visual, |_, window, _| window.remove_window());
    }
}

#[test]
fn tab_write_holds_viewer_through_failure_switch_and_other_window_conflict() {
    with_windows(|f, v| {
        let host = f.host;
        let viewer = host
            .read_with(v, |root, _| root.peer_files.viewer(&f.a, &f.files).unwrap())
            .unwrap();
        let reply = f.hold(v, false);
        host.update(v, |root, window, cx| {
            let origin = PeerFilesOrigin::TabPane {
                tab_id: f.a.clone(),
                source_pane_id: f.files.clone(),
                from_click: false,
                from_split_menu: false,
            };
            root.panes
                .toggle_maximized(root.tabs.active().unwrap(), &f.files);
            root.open_peer_files(origin.clone(), PeerFilesIntent::Toggle, window, cx);
            let seq = root.peer_files.open_seq;
            root.open_peer_files(origin, PeerFilesIntent::Toggle, window, cx);
            assert_eq!(root.peer_files.open_seq, seq);
            root.open_peer_file_link(
                "local-write".into(),
                FileLinkTarget {
                    path: f.folder.join("one/lib.rs"),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
            assert_eq!(root.peer_files.open_seq, seq);
            assert_eq!(
                root.toasts.active().unwrap().message,
                crate::i18n::text("ui.tab_change_pending")
            );
        })
        .unwrap();
        wait_until(v, "hide reply held", |_| reply.is_entered());
        f.second
            .update(v, |root, window, cx| {
                root.close_pane(&f.files, window, cx);
                assert_eq!(
                    root.toasts.active().unwrap().message,
                    crate::i18n::text("ui.tab_change_pending")
                );
            })
            .unwrap();
        host.update(v, |root, window, cx| {
            root.apply_tab_rows(cx);
            assert_eq!(root.peer_files.viewer(&f.a, &f.files), Some(viewer.clone()));
            assert!(root.tabs.active().unwrap().leaf(&f.files).is_some());
            root.activate_tab(&f.b, window, cx);
            root.peer_files.next_choose_folder = Some(Some(f.folder.clone()));
            root.open_peer_files(
                PeerFilesOrigin::NewTabLauncher {
                    empty_tab_id: Some(f.b.clone()),
                    project_id: None,
                    cwd: root.launcher_files_cwd(Some(&PaneKey::new(&f.b, "p1")), cx),
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
        })
        .unwrap();
        wait_until(v, "B placed before A completes", |v| {
            host.read_with(v, |root, _| {
                root.tabs
                    .active()
                    .is_some_and(|tab| tab.id == f.b && tab.is_app_only())
            })
            .unwrap()
        });
        reply.release();
        f.wait(v);
        host.update(v, |root, window, cx| {
            assert_eq!(root.tabs.active_tab_id(), Some(f.b.as_str()));
            assert!(!root.panes.maximized.contains_key(&f.a));
            assert_eq!(
                root.peer_files
                    .hidden
                    .values()
                    .next()
                    .unwrap()
                    .last()
                    .unwrap()
                    .bundle
                    .viewer,
                viewer
            );
            root.activate_tab(&f.a, window, cx);
        })
        .unwrap();
        v.run_until_parked();
        assert_eq!(f.probe.count("node_tab_upsert"), 2);
        assert_eq!(f.probe.count("node_move"), 1);
        f.probe.reject.store(true, Ordering::Release);
        v.dispatch_action(crate::ShowFiles);
        wait_until(v, "restore rejected", |v| {
            host.read_with(v, |root, _| {
                root.toasts
                    .active()
                    .is_some_and(|toast| toast.message.contains("Rejected tab write"))
            })
            .unwrap()
        });
        host.read_with(v, |root, _| {
            assert!(!root.tabs.active().unwrap().has_app_panes());
            assert_eq!(
                root.peer_files
                    .hidden
                    .values()
                    .next()
                    .unwrap()
                    .last()
                    .unwrap()
                    .bundle
                    .viewer,
                viewer
            );
        })
        .unwrap();
        v.dispatch_action(crate::ShowFiles);
        wait_until(v, "restore keeps original viewer", |v| {
            host.read_with(v, |root, _| {
                root.peer_files.viewer(&f.a, &f.files) == Some(viewer.clone())
            })
            .unwrap()
        });
        f.probe.lose.store(true, Ordering::Release);
        host.update(v, |root, window, cx| {
            root.hide_peer_files_pane(&f.a, &f.files, true, window, cx)
        })
        .unwrap();
        f.wait(v);
        host.read_with(v, |root, _| {
            assert_eq!(
                root.peer_files
                    .hidden
                    .values()
                    .next()
                    .unwrap()
                    .last()
                    .unwrap()
                    .bundle
                    .viewer,
                viewer
            );
            assert!(root
                .toasts
                .active()
                .unwrap()
                .message
                .contains("Lost tab reply"));
        })
        .unwrap();
        let reply = f.hold(v, false);
        host.update(v, |root, window, cx| root.close_files_tab(&f.b, window, cx))
            .unwrap();
        wait_until(v, "archive reply held", |_| reply.is_entered());
        host.update(v, |root, _, cx| root.focus_pane("p1", cx))
            .unwrap();
        f.probe.fail_reads.store(true, Ordering::Release);
        reply.release();
        f.wait(v);
        host.read_with(v, |root, _| {
            assert!(root.tabs.tabs().iter().all(|tab| tab.id != f.b));
            assert_eq!(root.tabs.active_tab_id(), Some(f.a.as_str()));
            assert!(root
                .toasts
                .active()
                .unwrap()
                .message
                .contains("Tab refresh failed"));
        })
        .unwrap();
        assert_eq!(f.probe.count("node_tab_delete"), 1);
    });
}

#[test]
fn tab_write_coalesces_fields_and_drops_edits_for_closed_panes() {
    with_windows(|f, v| {
        let host = f.host;
        let reply = f.hold(v, false);
        let files = host
            .read_with(v, |root, _| root.peer_files.view(&f.a, &f.files).unwrap())
            .unwrap();
        files.update(v, |view, cx| {
            view.apply_peer_tree_filter(Some("one".into()), cx)
        });
        wait_until(v, "filter held", |_| reply.is_entered());
        files.update(v, |view, cx| {
            view.apply_peer_tree_filter(Some("two".into()), cx)
        });
        host.update(v, |root, window, cx| {
            for (navigator, width) in [
                (FilesPaneNavigator::Changes, 41.),
                (FilesPaneNavigator::Files, 38.),
                (FilesPaneNavigator::Changes, 33.),
            ] {
                root.switch_peer_files_navigator(
                    &f.a, &f.files, navigator, false, false, window, cx,
                );
                let tab = root.tabs.active_mut().unwrap();
                let runner_core::pane_layout::PaneNode::Split(split) = &mut tab.root else {
                    panic!()
                };
                split.sizes = [width, 100. - width];
                root.panes.resize_split(&tab.id, &split.id, split.sizes);
                root.finish_split_resize(cx);
            }
        })
        .unwrap();
        reply.release();
        f.wait(v);
        assert_eq!(f.probe.count("node_tab_upsert"), 2);
        host.read_with(v, |root, _| {
            let tab = root.tabs.active().unwrap();
            let state = tab.leaf(&f.files).unwrap().files_app().unwrap();
            assert_eq!(state.tree_filter.as_deref(), Some("two"));
            assert_eq!(state.navigator, FilesPaneNavigator::Changes);
            let runner_core::pane_layout::PaneNode::Split(split) = &tab.root else {
                panic!()
            };
            assert_eq!(split.sizes, [33., 67.]);
            assert_eq!(tab.focused_session_id(), Some("local-write"));
        })
        .unwrap();
        let held = f.hold(v, false);
        host.update(v, |root, window, cx| {
            root.close_peer_files_pane(&f.a, &f.files, window, cx)
        })
        .unwrap();
        wait_until(v, "close held", |_| held.is_entered());
        host.update(v, |root, window, cx| {
            root.switch_peer_files_navigator(
                &f.a,
                &f.files,
                FilesPaneNavigator::Files,
                false,
                false,
                window,
                cx,
            );
        })
        .unwrap();
        held.release();
        f.wait(v);
        assert_eq!(f.probe.count("node_tab_upsert"), 3);
        assert!(!host
            .read_with(v, |root, _| root.tabs.active().unwrap().has_app_panes())
            .unwrap());
    });
}

#[test]
fn tab_write_rechecks_connection_and_target_before_dispatch() {
    with_windows(|f, v| {
        let viewer = f
            .host
            .read_with(v, |root, _| root.peer_files.viewer(&f.a, &f.files).unwrap())
            .unwrap();
        f.host
            .update(v, |root, window, cx| {
                root.hide_peer_files_pane(&f.a, &f.files, true, window, cx);
                f.store
                    .update(cx, |store, _| store.mark_daemon_reconnected_sync());
            })
            .unwrap();
        f.wait(v);
        assert_eq!(f.probe.count("node_tab_upsert"), 0);
        f.host
            .update(v, |root, window, cx| {
                assert_eq!(root.peer_files.viewer(&f.a, &f.files), Some(viewer.clone()));
                let conn = f.store.read(cx).test_core.db.get().unwrap();
                runner_daemon::repo::node::rename(&conn, &f.a, "Changed elsewhere").unwrap();
                root.hide_peer_files_pane(&f.a, &f.files, true, window, cx);
            })
            .unwrap();
        f.wait(v);
        assert_eq!(f.probe.count("node_tab_upsert"), 0);
        f.host
            .read_with(v, |root, _| {
                assert_eq!(
                    root.tabs.active().unwrap().name.as_deref(),
                    Some("Changed elsewhere")
                );
                assert_eq!(root.peer_files.viewer(&f.a, &f.files), Some(viewer));
                assert!(root.toasts.active().is_some());
            })
            .unwrap();
    });
}

#[test]
fn tab_write_refresh_reconnect_and_closed_window_never_repeat_the_write() {
    with_windows(|f, v| {
        let refresh = f.hold(v, true);
        f.host
            .update(v, |root, window, cx| {
                root.panes
                    .toggle_maximized(root.tabs.active().unwrap(), "p1");
                root.split_pane("p1", SplitOrientation::Column, window, cx)
            })
            .unwrap();
        wait_until(v, "split refresh held", |_| refresh.is_entered());
        let reads = f.probe.count("node_list");
        f.store
            .update(v, |store, _| store.mark_daemon_reconnected_sync());
        f.host
            .update(v, |root, window, cx| root.activate_tab(&f.b, window, cx))
            .unwrap();
        refresh.release();
        f.wait(v);
        assert!(f.probe.count("node_list") > reads);
        assert_eq!(f.probe.count("node_tab_upsert"), 1);
        f.host
            .update(v, |root, window, cx| {
                assert_eq!(root.tabs.active_tab_id(), Some(f.b.as_str()));
                assert!(!root.panes.maximized.contains_key(&f.a));
                assert_eq!(
                    root.tabs
                        .tabs()
                        .iter()
                        .find(|tab| tab.id == f.a)
                        .unwrap()
                        .root
                        .leaves()
                        .len(),
                    3
                );
                root.activate_tab(&f.a, window, cx);
            })
            .unwrap();
        v.run_until_parked();
        let reply = f.hold(v, false);
        f.host
            .update(v, |root, window, cx| {
                root.move_pane(&f.files, "p1", DropSide::Up, window, cx)
            })
            .unwrap();
        wait_until(v, "move held", |_| reply.is_entered());
        f.host
            .update(v, |_, window, _| window.remove_window())
            .unwrap();
        let mut survivor = VisualTestContext::from_window(f.second.into(), v);
        reply.release();
        f.wait(&mut survivor);
        wait_until(&mut survivor, "surviving window reconciled", |v| {
            f.second
                .read_with(v, |root, _| {
                    root.tabs.active().unwrap().root.leaves()[0].id == f.files
                })
                .unwrap()
        });
        assert_eq!(f.probe.count("node_tab_upsert"), 2);
    });
}

#[test]
fn tab_write_root_selection_and_last_files_archive_wait_for_success() {
    with_windows(|f, v| {
        let new_folder = f.folder.with_file_name("another");
        std::fs::create_dir(&new_folder).unwrap();
        let files = f
            .host
            .read_with(v, |root, _| root.peer_files.view(&f.a, &f.files).unwrap())
            .unwrap();
        let reply = f.hold(v, false);
        files.update(v, |view, cx| view.set_root(Some(new_folder.clone()), cx));
        wait_until(v, "root save held", |_| reply.is_entered());
        f.host
            .update(v, |root, _, cx| {
                root.focus_pane("p1", cx);
                assert_eq!(
                    root.tabs
                        .active()
                        .unwrap()
                        .leaf(&f.files)
                        .unwrap()
                        .files_app()
                        .unwrap()
                        .root,
                    canon_norm(&f.folder)
                );
                assert_ne!(
                    files.read(cx).root().map(|r| canon_norm(&r.path)),
                    Some(canon_norm(&new_folder))
                );
            })
            .unwrap();
        f.probe.fail_reads.store(true, Ordering::Release);
        reply.release();
        wait_until(v, "root confirmation", |v| {
            files.read_with(v, |view, _| {
                view.root()
                    .is_some_and(|r| canon_norm(&r.path) == canon_norm(&new_folder))
            })
        });
        f.probe.fail_reads.store(false, Ordering::Release);
        assert_eq!(f.probe.count("node_tab_upsert"), 1);
        f.host
            .update(v, |root, window, cx| {
                root.activate_tab(&f.b, window, cx);
                let mut draft = root.tabs.active().unwrap().clone();
                draft
                    .assign_app(
                        "p1",
                        PaneApp::Files(FilesPaneState {
                            root: new_folder.clone(),
                            navigator: FilesPaneNavigator::Files,
                            tree_filter: None,
                        }),
                    )
                    .unwrap();
                root.save_workspace_layout(draft, false, cx).unwrap();
            })
            .unwrap();
        f.wait(v);
        let reply = f.hold(v, false);
        f.host
            .update(v, |root, window, cx| {
                root.close_peer_files_pane(&f.b, "p1", window, cx)
            })
            .unwrap();
        wait_until(v, "last Files delete held", |_| reply.is_entered());
        f.host
            .update(v, |root, window, cx| {
                assert_eq!(root.tabs.active_tab_id(), Some(f.b.as_str()));
                root.activate_tab(&f.a, window, cx);
            })
            .unwrap();
        reply.release();
        f.wait(v);
        assert_eq!(f.probe.count("node_tab_delete"), 1);
        f.host
            .read_with(v, |root, _| {
                assert_eq!(root.tabs.active_tab_id(), Some(f.a.as_str()));
                assert!(root.tabs.tabs().iter().all(|tab| tab.id != f.b));
            })
            .unwrap();
    });
}

#[test]
fn tab_write_changes_root_completes_after_switching_tabs() {
    use crate::surfaces::files::{hub, FilesEvent};
    with_windows(|f, v| {
        // Only this window should mount Changes and resolve its checkout.
        f.second
            .update(v, |root, window, cx| root.activate_tab(&f.b, window, cx))
            .unwrap();
        f.host
            .update(v, |root, window, cx| {
                root.switch_peer_files_navigator(
                    &f.a,
                    &f.files,
                    FilesPaneNavigator::Changes,
                    false,
                    true,
                    window,
                    cx,
                );
            })
            .unwrap();
        f.wait(v);
        let changes = f
            .host
            .read_with(v, |root, _| {
                root.peer_files.changes_view(&f.a, &f.files).unwrap()
            })
            .unwrap();
        wait_until(v, "Changes shows the original Git checkout", |v| {
            changes.read_with(v, |view, _| view.changes_root_is_git() == Some(true))
        });
        let new_folder = f.folder.with_file_name("no-git");
        std::fs::create_dir(&new_folder).unwrap();
        let delivered = Arc::new(AtomicBool::new(false));
        let observed = delivered.clone();
        let id = changes.entity_id();
        let _events = f
            .host
            .update(v, |root, _, cx| {
                let hub = hub(&root.app_store.read(cx).client.clone(), cx);
                cx.subscribe(&hub, move |_, _, event, _| {
                    if matches!(event, FilesEvent::RootChanged { origin, .. } if *origin == id) {
                        observed.store(true, Ordering::Release);
                    }
                })
            })
            .unwrap();
        let reads = f.probe.count("files_root_path");
        let reply = f.hold(v, false);
        changes.update(v, |view, cx| view.set_root(Some(new_folder.clone()), cx));
        wait_until(v, "Changes root write held", |_| reply.is_entered());
        assert!(!delivered.load(Ordering::Acquire));
        f.host
            .update(v, |root, window, cx| {
                root.activate_tab(&f.b, window, cx);
                root.peer_files.bump_open_seq();
            })
            .unwrap();
        reply.release();
        wait_until(v, "Changes confirms the committed root off tab", |v| {
            delivered.load(Ordering::Acquire)
                && changes.read_with(v, |view, _| view.is_not_in_git())
        });
        f.host
            .read_with(v, |root, _| {
                assert_eq!(root.tabs.active_tab_id(), Some(f.b.as_str()));
                let tab = root.tabs.tabs().iter().find(|tab| tab.id == f.a).unwrap();
                assert_eq!(
                    tab.leaf(&f.files).unwrap().files_app().unwrap().root,
                    canon_norm(&new_folder)
                );
            })
            .unwrap();
        assert_eq!(f.probe.count("node_tab_upsert"), 2);
        assert_eq!(f.probe.count("files_root_path"), reads + 1);
    });
}

#[test]
fn tab_write_rejected_launcher_repeat_preserves_first_activation() {
    with_windows(|f, v| {
        let reply = f.hold(v, false);
        let origin = PeerFilesOrigin::NewTabLauncher {
            empty_tab_id: None,
            project_id: None,
            cwd: Some(f.folder.clone()),
        };
        f.host
            .update(v, |root, window, cx| {
                root.set_route(AppRoute::Launcher, cx);
                root.open_peer_files(origin.clone(), PeerFilesIntent::ShowFiles, window, cx);
            })
            .unwrap();
        wait_until(v, "standalone creation held", |_| reply.is_entered());
        f.host
            .update(v, |root, window, cx| {
                let seq = root.peer_files.open_seq;
                root.open_peer_files(origin, PeerFilesIntent::ShowFiles, window, cx);
                assert_eq!(root.peer_files.open_seq, seq);
                assert_eq!(
                    root.toasts.active().unwrap().message,
                    crate::i18n::text("ui.tab_change_pending")
                );
            })
            .unwrap();
        reply.release();
        f.wait(v);
        f.host
            .read_with(v, |root, _| {
                assert_eq!(root.route, AppRoute::Chat);
                assert!(root.tabs.active().unwrap().is_app_only());
                assert_eq!(root.tabs.tabs().len(), 3);
            })
            .unwrap();
        assert_eq!(f.probe.count("node_tab_upsert"), 1);
    });
}

#[test]
fn tab_write_close_and_empty_tab_delete_land_after_window_deactivation() {
    with_windows(|f, v| {
        f.host
            .update(v, |root, window, cx| {
                root.split_pane("p1", SplitOrientation::Column, window, cx);
            })
            .unwrap();
        f.wait(v);
        let reply = f.hold(v, false);
        let empty = f
            .host
            .update(v, |root, window, cx| {
                let empty = root.tabs.active().unwrap().focused_pane_id.clone();
                assert!(root.tabs.active().unwrap().leaf(&empty).unwrap().is_empty());
                root.close_pane(&empty, window, cx);
                empty
            })
            .unwrap();
        wait_until(v, "empty pane close held", |_| reply.is_entered());
        f.host
            .read_with(v, |root, _| {
                assert!(root.tabs.active().unwrap().leaf(&empty).is_some());
            })
            .unwrap();
        reply.release();
        f.wait(v);
        f.host
            .update(v, |root, window, cx| {
                assert!(root.tabs.active().unwrap().leaf(&empty).is_none());
                root.activate_tab(&f.b, window, cx);
                window.activate_window();
            })
            .unwrap();
        f.store.update(v, |store, cx| {
            let core = &store.test_core;
            core.db
                .get()
                .unwrap()
                .execute(
                    "UPDATE sessions SET status='running' WHERE id='local-write'",
                    [],
                )
                .unwrap();
            let events: Arc<dyn runner_daemon::session::manager::SessionEvents> =
                Arc::new(core.session_events());
            core.sessions
                .prepare_unlisted_terminal("local-write", (80, 24), &core.db, &events)
                .unwrap();
            store.bridge.attach("local-write").unwrap();
            store.refresh_sessions(cx);
        });
        v.run_until_parked();
        let reply = f.hold(v, false);
        f.host
            .update(v, |root, window, cx| {
                assert!(window.is_window_active());
                assert!(!root.attached.contains_key("local-write"));
                root.navigation.tab_landed_at = None;
                root.request_close_single_pane_tab(window, cx);
            })
            .unwrap();
        wait_until(v, "empty tab delete held", |_| reply.is_entered());
        f.second
            .update(v, |_, window, _| window.activate_window())
            .unwrap();
        v.run_until_parked();
        f.host
            .update(v, |root, window, _| {
                assert!(!window.is_window_active());
                assert_eq!(root.tabs.active_tab_id(), Some(f.b.as_str()));
            })
            .unwrap();
        reply.release();
        f.wait(v);
        wait_until(v, "recent tab landed and terminal attached", |v| {
            f.host
                .read_with(v, |root, _| {
                    root.tabs.active_tab_id() == Some(f.a.as_str())
                        && root.navigation.tab_landed_at.is_some()
                        && root.attached.contains_key("local-write")
                })
                .unwrap()
        });
        f.second
            .update(v, |_, window, _| assert!(window.is_window_active()))
            .unwrap();
        assert_eq!(f.probe.count("node_tab_upsert"), 2);
        assert_eq!(f.probe.count("node_tab_delete"), 1);
    });
}
