use super::*;
use crate::surfaces::remote_client::tests::{
    action_trace, add_window, choose_host, enable_front_page, fixture, overview,
};
use gpui::{TestAppContext, VisualTestContext};

#[test]
fn direct_role_start_refreshes_recency_in_both_remote_launcher_windows() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    data.tabs.clear();
    data.sessions.clear();
    fake.set_overview(data);
    let first = add_window(&mut cx, &store, temp.path(), "recent-first");
    let second = add_window(&mut cx, &store, temp.path(), "recent-second");
    for window in [first, second] {
        window.update(&mut cx, choose_host).unwrap();
    }
    cx.run_until_parked();
    for window in [first, second] {
        window
            .update(&mut cx, |root, window, cx| {
                root.render_launcher(None, true, window, cx);
            })
            .unwrap();
    }
    cx.run_until_parked();

    for window in [first, second] {
        window
            .update(&mut cx, |root, window, cx| {
                let launcher = root.render_launcher(None, true, window, cx);
                assert_eq!(
                    launcher.read(cx).rows(cx).0[0].choice,
                    Choice::Chat(EntryKey::Agent("codex".into()))
                );
            })
            .unwrap();
    }
    first
        .update(&mut cx, |root, window, cx| {
            root.open_remote_role_chat("host-role".into(), window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(action_trace(&fake, "startChat").len(), 1);
    for window in [first, second] {
        window
            .update(&mut cx, |root, window, cx| {
                let launcher = root.render_launcher(None, true, window, cx);
                assert_eq!(
                    launcher.read(cx).rows(cx).0[0].choice,
                    Choice::Chat(EntryKey::Role("host-role".into()))
                );
            })
            .unwrap();
    }
}

#[test]
fn no_tab_remote_terminal_click_and_shortcut_send_a_nonempty_tab_id() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for shortcut in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        data.tabs.clear();
        data.sessions.clear();
        fake.set_overview(data);
        let window = add_window(&mut cx, &store, temp.path(), "no-tab-terminal");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |root, window, cx| {
                let view = root.render_launcher(None, true, window, cx);
                if shortcut {
                    root.new_terminal_action(&NewTerminal, window, cx);
                } else {
                    view.update(cx, |launcher, cx| {
                        launcher.start(Choice::Terminal, false, window, cx)
                    });
                }
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(action_trace(&fake, "startShell").len(), 1);
        let layouts = action_trace(&fake, "layout");
        assert_eq!(layouts.len(), 1);
        assert!(!layouts[0]["target"]["id"].as_str().unwrap().is_empty());
        assert_eq!(layouts[0]["panes"]["session"], "started-session");
    }
}

#[test]
fn remote_role_launch_reveals_the_destination_only_for_single_role_tabs() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use runner_core::companion::{Pane, SplitDirection};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    // (grouped, split, sibling_role_handle, expect_role_revealed, expect_sessions_revealed)
    for (grouped, split, sibling_role, expect_role_revealed, expect_sessions_revealed) in [
        (true, false, None, true, false),
        (false, false, None, false, true),
        (true, true, None, true, false),
        (true, true, Some("host-coder"), true, false),
        (true, true, Some("other-role"), false, false),
        (false, true, None, false, false),
        (false, true, Some("host-coder"), false, false),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        data.tabs[0].pinned = false;
        if let Some(handle) = sibling_role {
            if let Pane::Leaf {
                session: Some(sibling_id),
            } = &data.tabs[0].panes
            {
                if let Some(session) = data.sessions.get_mut(sibling_id) {
                    session.role_handle = Some(handle.into());
                }
            }
        }
        let empty = Pane::Leaf { session: None };
        data.tabs[0].panes = if split {
            Pane::Split {
                split: SplitDirection::Row,
                sizes: [0.5, 0.5],
                a: Box::new(empty),
                b: Box::new(data.tabs[0].panes.clone()),
            }
        } else {
            empty
        };
        fake.set_overview(data);
        store.update(&mut cx, |store, _| {
            store
                .settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .roles_section = grouped;
        });
        let window = add_window(&mut cx, &store, temp.path(), "remote-role-reveal");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let (sidebar, view) = window
            .update(&mut cx, |root, window, cx| {
                let sidebar = root.front_page_sidebar();
                sidebar.update(cx, |sidebar, cx| {
                    let settings = sidebar.remote_settings.as_mut().unwrap();
                    settings.sidebar.current = SidebarSelection::View(PresetKind::Active);
                    settings.sidebar_collapsed_roles.insert("host-coder".into());
                    settings
                        .sidebar_collapsed_active_groups
                        .extend(["roles".into(), "sessions".into()]);
                    cx.notify();
                });
                let layout = root.front_page_layout().unwrap();
                let pane = PaneKey::new(&layout.id, &layout.root.leaves()[0].id);
                (sidebar, root.render_launcher(Some(pane), true, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    assert!(launcher
                        .roles
                        .iter()
                        .any(|role| role.handle == "host-coder"));
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(action_trace(&fake, "startChat").len(), 1);
        assert_eq!(action_trace(&fake, "layout").len(), 1);
        sidebar.read_with(&cx, |sidebar, cx| {
            let settings = sidebar.settings(cx);
            assert_eq!(
                settings.sidebar_collapsed_roles.contains("host-coder"),
                !expect_role_revealed
            );
            assert_eq!(
                settings.sidebar_collapsed_active_groups.contains("roles"),
                !expect_role_revealed
            );
            assert_eq!(
                settings
                    .sidebar_collapsed_active_groups
                    .contains("sessions"),
                !expect_sessions_revealed
            );
        });
    }
}

#[test]
fn split_role_launch_in_all_hosts_unfolds_folded_host_without_mutating_active_sessions() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::surfaces::sidebar::LOCAL_HOST_COLLAPSE_KEY;
    use runner_core::companion::{Pane, SplitDirection};
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // 1. Remote split launch of a same-role chat in All Hosts while the remote host is folded.
    {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        data.tabs[0].pinned = false;
        if let Pane::Leaf {
            session: Some(sibling_id),
        } = &data.tabs[0].panes
        {
            if let Some(session) = data.sessions.get_mut(sibling_id) {
                session.role_handle = Some("host-coder".into());
            }
        }
        data.tabs[0].panes = Pane::Split {
            split: SplitDirection::Row,
            sizes: [0.5, 0.5],
            a: Box::new(Pane::Leaf { session: None }),
            b: Box::new(data.tabs[0].panes.clone()),
        };
        fake.set_overview(data);
        let window = add_window(
            &mut cx,
            &store,
            temp.path(),
            "all-hosts-remote-split-reveal",
        );
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let (local_sidebar, remote_sidebar, view) = window
            .update(&mut cx, |root, window, cx| {
                root.all_hosts_mode = true;
                let local_sidebar = root.sidebar.clone();
                let remote_sidebar = root.active_host_sidebar();
                local_sidebar.update(cx, |sidebar, cx| {
                    sidebar.update_app_settings(cx, false, |settings| {
                        settings.sidebar.current = SidebarSelection::View(PresetKind::AllHosts);
                        settings.sidebar_collapsed_hosts.insert("host".into());
                        settings
                            .sidebar_collapsed_active_groups
                            .extend(["roles".into(), "sessions".into()]);
                        true
                    });
                });
                remote_sidebar.update(cx, |sidebar, cx| {
                    let settings = sidebar.remote_settings.as_mut().unwrap();
                    settings.sidebar_collapsed_roles.insert("host-coder".into());
                    settings
                        .sidebar_collapsed_active_groups
                        .extend(["roles".into(), "sessions".into()]);
                    cx.notify();
                });
                let layout = root.front_page_layout().unwrap();
                let pane = PaneKey::new(&layout.id, &layout.root.leaves()[0].id);
                (
                    local_sidebar,
                    remote_sidebar,
                    root.render_launcher(Some(pane), true, window, cx),
                )
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(action_trace(&fake, "startChat").len(), 1);
        assert_eq!(action_trace(&fake, "layout").len(), 1);
        local_sidebar.read_with(&cx, |sidebar, cx| {
            let settings = sidebar.settings(cx);
            assert!(
                !settings.sidebar_collapsed_hosts.contains("host"),
                "split launch in All Hosts must unfold the folded active remote host"
            );
            assert!(
                settings
                    .sidebar_collapsed_active_groups
                    .contains("sessions"),
                "split launch in All Hosts must not mutate unrelated Active Sessions collapse state"
            );
            assert!(settings.sidebar_collapsed_active_groups.contains("roles"));
        });
        remote_sidebar.read_with(&cx, |sidebar, cx| {
            let settings = sidebar.settings(cx);
            assert!(settings.sidebar_collapsed_roles.contains("host-coder"));
            assert!(settings
                .sidebar_collapsed_active_groups
                .contains("sessions"));
        });
    }

    // 2. Local split launch of a same-role chat in All Hosts (folded local host) and Active Roles-off.
    for (all_hosts, roles_section, expect_host_unfolded, expect_roles_unfolded) in [
        (true, true, true, false),
        (false, false, false, false),
        (false, true, false, true),
    ] {
        let mut harness = crate::surfaces::start_chat::tests::modal_harness(
            1100.,
            820.,
            Vec::new(),
            Vec::new(),
            crate::surfaces::start_chat::ChatMode::Runtime,
        );
        let (core, store, sidebar) = harness.read_root(|root, cx| {
            (
                root.app_store.read(cx).test_core.clone(),
                root.app_store.clone(),
                root.sidebar.clone(),
            )
        });
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO roles(id, handle, display_name, runtime, command, created_at, updated_at)
                 VALUES ('r-local', 'local-coder', 'Local Coder', 'codex', 'codex', '2026-12-27T00:00:00Z', '2026-12-27T00:00:00Z')",
                [],
            )
            .unwrap();
            for sid in ["s-local-1", "s-local-2"] {
                conn.execute(
                    "INSERT INTO sessions(id, status, agent_runtime, agent_command, title, role_id)
                     VALUES (?1, 'running', 'codex', 'codex', ?1, 'r-local')",
                    [sid],
                )
                .unwrap();
            }
            let mut layout = runner_app::pane_layout::PaneLayout::single(
                Some("s-local-1"),
                &["s-local-1".into()],
            );
            let p2 = layout
                .split("p1", runner_core::pane_layout::SplitOrientation::Row)
                .unwrap();
            layout.assign_session(&p2, "s-local-2").unwrap();
            let row = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "Local split",
                0,
                &layout.serialize().unwrap(),
            )
            .unwrap();
            layout.id = row.id.clone();
            conn.execute(
                "UPDATE nodes SET layout = ?2 WHERE id = ?1",
                (&row.id, layout.serialize().unwrap()),
            )
            .unwrap();
        }
        harness.act(|root, _, cx| {
            root.app_store.update(cx, |store, cx| {
                store.refresh_roles_inner();
                store.refresh(StoreRefreshKind::All, cx);
            });
        });
        harness.wait(
            |h| {
                store.read_with(&h.visual, |s, _| {
                    s.sessions.iter().any(|chat| chat.session_id == "s-local-2")
                        && s.nodes.iter().any(|node| {
                            runner_app::pane_layout::PaneLayout::from_node_row(node)
                                .is_ok_and(|layout| layout.contains_session("s-local-2"))
                        })
                })
            },
            "local split loaded",
        );
        harness.act(|root, window, cx| {
            root.reload_tabs(cx).unwrap();
            root.all_hosts_mode = all_hosts;
            root.sidebar.update(cx, |sidebar, cx| {
                sidebar.update_app_settings(cx, false, |settings| {
                    settings.sidebar.current = SidebarSelection::View(if all_hosts {
                        PresetKind::AllHosts
                    } else {
                        PresetKind::Active
                    });
                    settings
                        .sidebar
                        .view_mut(PresetKind::Active)
                        .unwrap()
                        .roles_section = roles_section;
                    settings
                        .sidebar_collapsed_hosts
                        .insert(LOCAL_HOST_COLLAPSE_KEY.into());
                    settings.sidebar_collapsed_roles.insert("r-local".into());
                    settings
                        .sidebar_collapsed_active_groups
                        .extend(["roles".into(), "sessions".into()]);
                    true
                });
            });
            root.finish_local_chat_launch(
                None,
                Ok(crate::surfaces::front_page::client::ChatLaunched {
                    session: "s-local-2".into(),
                    layout: None,
                }),
                window,
                cx,
            );
        });
        harness.visual.run_until_parked();
        sidebar.read_with(&harness.visual, |sidebar, cx| {
            let settings = sidebar.settings(cx);
            assert_eq!(
                !settings
                    .sidebar_collapsed_hosts
                    .contains(LOCAL_HOST_COLLAPSE_KEY),
                expect_host_unfolded,
                "All Hosts local split launch must unfold folded local host"
            );
            assert!(
                settings
                    .sidebar_collapsed_active_groups
                    .contains("sessions"),
                "local split launch must not unfold a folded Active Sessions section"
            );
            assert_eq!(
                !settings.sidebar_collapsed_active_groups.contains("roles"),
                expect_roles_unfolded
            );
            assert_eq!(
                !settings.sidebar_collapsed_roles.contains("r-local"),
                expect_roles_unfolded
            );
        });
    }
}

#[test]
fn remote_role_chat_honors_explicit_project_directory() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    #[derive(Debug)]
    enum Entry {
        Picker,
        ProjectPlus,
        ReusedProjectPlus,
        RoleDuringRefresh,
        FolderDuringRefresh,
    }
    use Entry::*;
    for entry in [
        Picker,
        ProjectPlus,
        ReusedProjectPlus,
        RoleDuringRefresh,
        FolderDuringRefresh,
    ] {
        let reuse = !matches!(entry, Picker | ProjectPlus);
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        fake.set_features(&["catalog", "startChat", "layout", "role"]);
        let mut data = overview();
        data.projects[0].id = "host-project".into();
        data.tabs[0].project = None;
        fake.set_overview(data);
        let window = add_window(&mut cx, &store, temp.path(), "remote-role-project");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        if reuse {
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));
            window
                .update(&mut cx, |root, window, cx| {
                    root.open_new_tab_modal(&NewTab, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    let launcher = root.render_launcher(None, true, window, cx);
                    launcher.update(cx, |view, cx| {
                        assert!(view.project.choice("host-project").is_none());
                        view.choose_project("proj-repo", cx);
                        assert_eq!(view.cwd.read(cx).text(), r"C:\Users\dev\repo");
                    });
                })
                .unwrap();
        }
        window
            .update(&mut cx, |root, window, cx| {
                if !matches!(entry, Picker) {
                    root.open_sidebar_chat_modal(
                        ProjectScope::Project("host-project".into()),
                        window,
                        cx,
                    );
                    if matches!(entry, RoleDuringRefresh) {
                        root.open_role_chat_launcher(
                            Some(RolePreselect::Id("host-role".into())),
                            window,
                            cx,
                        );
                    }
                    if reuse {
                        let launcher = root.render_launcher(None, true, window, cx);
                        launcher.update(cx, |view, cx| {
                            assert!(view.loading);
                            assert!(view.rows(cx).0.is_empty());
                            if matches!(entry, FolderDuringRefresh) {
                                view.cwd
                                    .update(cx, |field, cx| field.reset(r"C:\custom", cx));
                                view.changed_directory = true;
                            }
                        });
                    }
                } else {
                    root.open_new_tab_modal(&NewTab, window, cx);
                }
            })
            .unwrap();
        cx.run_until_parked();
        let expected = if matches!(entry, FolderDuringRefresh) {
            r"C:\custom"
        } else {
            r"C:\work"
        };
        window
            .update(&mut cx, |root, window, cx| {
                let launcher = root.render_launcher(None, true, window, cx);
                launcher.update(cx, |view, cx| {
                    if matches!(entry, Picker) {
                        view.choose_project("host-project", cx);
                    }
                    assert_eq!(view.scope().project_id(), Some("host-project"));
                    assert_eq!(view.cwd.read(cx).text(), expected);
                    view.start(
                        Choice::Chat(EntryKey::Role("host-role".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(fake.request_count("role"), 0, "{entry:?}");
        let calls = action_trace(&fake, "startChat");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["project"], "host-project");
        assert_eq!(calls[0]["cwd"], expected);
    }
}

#[test]
fn host_role_directory_metadata_and_explicit_change_keep_role_settings_without_overrides() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (metadata, changed) in [(true, false), (true, true), (false, false)] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        data.tabs[0].panes = runner_core::companion::Pane::Leaf { session: None };
        fake.set_overview(data);
        let window = add_window(&mut cx, &store, temp.path(), "launcher-role-folder");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        if metadata && !changed {
            fake.queue_result("role", Ok(serde_json::json!({"id":"host-role","handle":"host-coder","name":"Host coder","runtime":"codex","command":"codex","args":[],"workingDir":"/role-directory","systemPrompt":null,"model":"host-model","effort":"low","speed":null,"permissionMode":null})));
        }
        let view = window
            .update(&mut cx, |root, window, cx| {
                let layout = root.front_page_layout().unwrap();
                let pane = PaneKey::new(&layout.id, &layout.focused_pane_id);
                let view = root.render_launcher(Some(pane), true, window, cx);
                let access = crate::surfaces::front_page::RemoteAccess::new(
                    root.front_page_client(cx).target,
                );
                let mut features = vec!["catalog".into(), "startChat".into(), "layout".into()];
                if metadata {
                    features.push("role".into());
                }
                access.set_features(features);
                let client = FrontPageClient::remote(root.core(cx).clone(), access);
                view.update(cx, |launcher, cx| {
                    launcher.client = client;
                    launcher
                        .cwd
                        .update(cx, |field, cx| field.reset("/shown", cx));
                    launcher.changed_directory = changed;
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role".into())),
                        false,
                        window,
                        cx,
                    );
                });
                view
            })
            .unwrap();
        cx.run_until_parked();
        let calls = action_trace(&fake, "startChat");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["role"], "host-role");
        assert_eq!(
            calls[0]["cwd"],
            if metadata && !changed {
                "/role-directory"
            } else {
                "/shown"
            }
        );
        for field in ["runtime", "model", "effort", "speed"] {
            assert!(calls[0][field].is_null(), "{field}");
        }
        view.read_with(&cx, |launcher, _| assert!(launcher.pending.is_some()));
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        view.update(&mut visual, |launcher, cx| {
            assert!(launcher.pending.is_some());
            launcher.selected = 0;
            cx.notify();
        });
        visual.run_until_parked();
    }
}

#[test]
fn remote_launcher_hides_host_disabled_agents_keeps_saved_roles_and_falls_back_for_older_hosts() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let mut data = overview();
    data.tabs.clear();
    data.sessions.clear();
    fake.set_overview(data);

    let host_catalog = serde_json::json!({
        "roles": [
            {
                "id": "host-claude-role",
                "name": "Host Claude Role",
                "handle": "claude-helper",
                "runtime": "claude-code",
                "model": null,
                "effort": null,
                "speed": null
            },
            {
                "id": "host-missing-role",
                "name": "Host Missing Role",
                "handle": "missing-helper",
                "runtime": "pi",
                "model": null,
                "effort": null,
                "speed": null
            }
        ],
        "runtimes": [
            {
                "name": "codex",
                "label": "Codex",
                "available": true,
                "nativeFork": true,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            },
            {
                "name": "claude-code",
                "label": "Claude Code",
                "available": true,
                "enabled": false,
                "nativeFork": true,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            },
            {
                "name": "copilot",
                "label": "GitHub Copilot CLI",
                "available": true,
                "enabled": false,
                "nativeFork": false,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            },
            {
                "name": "pi",
                "label": "Pi",
                "available": false,
                "enabled": false,
                "nativeFork": false,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            }
        ],
        "accounts": [],
        "activeAccount": "",
        "crews": [],
        "projects": [],
        "recentFolders": []
    });
    // Workspace metadata fetch + launcher catalog fetch.
    fake.queue_result("catalog", Ok(host_catalog.clone()));
    fake.queue_result("catalog", Ok(host_catalog.clone()));

    let window = add_window(&mut cx, &store, temp.path(), "remote-launcher-disabled");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    let view = window
        .update(&mut cx, |root, window, cx| {
            root.render_launcher(None, true, window, cx)
        })
        .unwrap();
    cx.run_until_parked();

    let assert_rows = |rows: &[Row]| {
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("codex".into()))));
        assert!(!rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("claude-code".into()))));
        assert!(!rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("copilot".into()))));
        assert!(!rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("pi".into()))));

        let claude_role = rows
            .iter()
            .find(|row| row.choice == Choice::Chat(EntryKey::Role("host-claude-role".into())))
            .expect("saved host role using an installed disabled runtime stays listed");
        assert!(
            !claude_role.unavailable,
            "installed disabled runtime must remain actionable for saved roles"
        );
        assert!(claude_role.detail.contains("Claude Code"));

        let missing_role = rows
            .iter()
            .find(|row| row.choice == Choice::Chat(EntryKey::Role("host-missing-role".into())))
            .expect("saved host role using an uninstalled runtime stays listed");
        assert!(
            missing_role.unavailable,
            "missing binary must mark saved role unavailable"
        );
    };

    view.read_with(&cx, |launcher, cx| {
        let (rows, _) = launcher.rows(cx);
        assert_rows(&rows);
    });

    // Version refresh preserves host runtime availability while keeping direct disabled agents hidden.
    let parsed_catalog: runner_core::companion::Catalog =
        serde_json::from_value(host_catalog).unwrap();
    view.update(&mut cx, |launcher, cx| {
        launcher.apply_remote_runtimes(&parsed_catalog.runtimes, cx);
        let (rows, _) = launcher.rows(cx);
        assert_rows(&rows);
    });

    // Starting the missing-binary role is ignored, while starting the installed disabled-runtime role launches it.
    window
        .update(&mut cx, |_, window, cx| {
            view.update(cx, |launcher, cx| {
                let (rows, _) = launcher.rows(cx);
                let missing = rows
                    .iter()
                    .find(|row| {
                        row.choice == Choice::Chat(EntryKey::Role("host-missing-role".into()))
                    })
                    .unwrap();
                launcher.start(missing.choice.clone(), missing.unavailable, window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(action_trace(&fake, "startChat").is_empty());

    window
        .update(&mut cx, |_, window, cx| {
            view.update(cx, |launcher, cx| {
                let (rows, _) = launcher.rows(cx);
                let role = rows
                    .iter()
                    .find(|row| {
                        row.choice == Choice::Chat(EntryKey::Role("host-claude-role".into()))
                    })
                    .unwrap();
                launcher.start(role.choice.clone(), role.unavailable, window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    let starts = action_trace(&fake, "startChat");
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["role"], "host-claude-role");

    // Older hosts omitting `enabled` fall back to showing every available direct agent.
    let legacy_runtimes: Vec<runner_core::companion::CatalogRuntime> =
        serde_json::from_value(serde_json::json!([
            {
                "name": "codex",
                "label": "Codex",
                "available": true,
                "nativeFork": true,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            },
            {
                "name": "claude-code",
                "label": "Claude Code",
                "available": true,
                "nativeFork": true,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            }
        ]))
        .unwrap();
    view.update(&mut cx, |launcher, cx| {
        launcher.apply_remote_runtimes(&legacy_runtimes, cx);
        let (rows, _) = launcher.rows(cx);
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("codex".into()))));
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("claude-code".into()))));
    });
}

#[test]
fn remote_empty_workspace_open_new_tab_modal_refreshes_host_catalog_and_recovers() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let mut data = overview();
    data.tabs.clear();
    data.missions.clear();
    data.sessions.clear();
    fake.set_overview(data);

    let host_catalog = |claude_enabled: bool| {
        serde_json::json!({
            "roles": [
                {
                    "id": "host-claude-role",
                    "name": "Host Claude Role",
                    "handle": "claude-helper",
                    "runtime": "claude-code",
                    "model": null,
                    "effort": null,
                    "speed": null
                }
            ],
            "runtimes": [
                {
                    "name": "codex",
                    "label": "Codex",
                    "available": true,
                    "nativeFork": true,
                    "defaultModel": null,
                    "defaultEffort": null,
                    "models": [],
                    "efforts": [],
                    "speeds": []
                },
                {
                    "name": "claude-code",
                    "label": "Claude Code",
                    "available": true,
                    "enabled": claude_enabled,
                    "nativeFork": true,
                    "defaultModel": null,
                    "defaultEffort": null,
                    "models": [],
                    "efforts": [],
                    "speeds": []
                }
            ],
            "accounts": [],
            "activeAccount": "",
            "crews": [],
            "projects": [
                {
                    "id": "host-project",
                    "name": "Host project",
                    "path": "/host/work"
                }
            ],
            "recentFolders": []
        })
    };

    // Workspace metadata fetch + initial empty-state launcher catalog fetch.
    fake.queue_result("catalog", Ok(host_catalog(true)));
    fake.queue_result("catalog", Ok(host_catalog(true)));

    let window = add_window(&mut cx, &store, temp.path(), "remote-empty-reentry");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    // Empty remote workspace renders and caches the launcher page on connect.
    let view = window
        .update(&mut cx, |root, window, cx| {
            assert!(root.launcher_is_empty_state());
            assert!(root.launcher_page_visible());
            root.render_launcher(None, true, window, cx)
        })
        .unwrap();
    cx.run_until_parked();

    view.read_with(&cx, |launcher, cx| {
        let (rows, _) = launcher.rows(cx);
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("codex".into()))));
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("claude-code".into()))));
    });

    // Host disables Claude Code; explicit New Chat re-entry refreshes the cached remote launcher
    // and preserves form state edited while the refresh is in flight.
    fake.queue_result("catalog", Ok(host_catalog(false)));
    let before_disable = fake.request_count("catalog");
    window
        .update(&mut cx, |root, window, cx| {
            root.open_new_tab_modal(&NewTab, window, cx);
            view.update(cx, |launcher, cx| {
                launcher
                    .cwd
                    .update(cx, |field, cx| field.reset("/host/custom", cx));
                launcher
                    .query
                    .update(cx, |field, cx| field.reset("host", cx));
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("catalog"), before_disable + 1);

    view.update(&mut cx, |launcher, cx| {
        assert_eq!(launcher.cwd.read(cx).text(), "/host/custom");
        assert_eq!(launcher.query.read(cx).text(), "host");
        launcher.query.update(cx, |field, cx| field.reset("", cx));
        let (rows, _) = launcher.rows(cx);
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("codex".into()))));
        assert!(!rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("claude-code".into()))));
        let role = rows
            .iter()
            .find(|row| row.choice == Choice::Chat(EntryKey::Role("host-claude-role".into())))
            .unwrap();
        assert!(!role.unavailable);
    });

    // Host re-enables Claude Code; invoking New Chat again recovers the direct agent choice.
    fake.queue_result("catalog", Ok(host_catalog(true)));
    let before_recover = fake.request_count("catalog");
    window
        .update(&mut cx, |root, window, cx| {
            root.open_new_tab_modal(&NewTab, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(fake.request_count("catalog"), before_recover + 1);

    view.read_with(&cx, |launcher, cx| {
        let (rows, _) = launcher.rows(cx);
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("codex".into()))));
        assert!(rows
            .iter()
            .any(|row| row.choice == Choice::Chat(EntryKey::Agent("claude-code".into()))));
    });
}

#[test]
fn remote_launcher_tab_ring_and_folder_picker_return_focus_and_tab_handoff() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    crate::surfaces::remote_client::tests::enable_missions(&fake);

    let host_catalog = serde_json::json!({
        "roles": [
            {
                "id": "host-role",
                "name": "Host coder",
                "handle": "host-coder",
                "runtime": "codex",
                "model": null,
                "effort": null,
                "speed": null
            }
        ],
        "runtimes": [
            {
                "name": "codex",
                "label": "Codex",
                "available": true,
                "nativeFork": true,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            }
        ],
        "accounts": [],
        "activeAccount": "",
        "crews": [
            {
                "id": "host-crew",
                "name": "Host duo",
                "slots": [
                    {"handle": "coder", "role": "host-role", "lead": true}
                ]
            }
        ],
        "projects": [
            {
                "id": "host-project",
                "name": "Host project",
                "path": "/host/work"
            }
        ],
        "recentFolders": ["/host/recent"]
    });
    fake.queue_result("catalog", Ok(host_catalog.clone()));
    fake.queue_result("catalog", Ok(host_catalog));

    let window = add_window(&mut cx, &store, temp.path(), "remote-tab-focus");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    let view = window
        .update(&mut cx, |root, window, cx| {
            root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
            root.render_launcher(None, true, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.run_until_parked();

    assert!(visual.debug_bounds("LAUNCHER_CHANGE").is_some());
    assert!(visual.debug_bounds("LAUNCHER_CHECKOUT").is_none());

    let assert_focus = |visual: &mut VisualTestContext, expected: &str| {
        window
            .update(visual, |_, window, cx| {
                let launcher = view.read(cx);
                assert!(
                    !launcher.cwd.read(cx).focus_handle().is_focused(window),
                    "focus must never drop onto hidden cwd field"
                );
                let actual = if launcher.query.read(cx).focus_handle().is_focused(window) {
                    "search"
                } else if launcher.goal.read(cx).focus_handle().is_focused(window) {
                    "goal"
                } else if launcher
                    .project
                    .select()
                    .read(cx)
                    .focus_handle()
                    .is_focused(window)
                {
                    "project"
                } else if launcher.change_focus.is_focused(window) {
                    "change"
                } else {
                    "other"
                };
                assert_eq!(actual, expected);
            })
            .unwrap();
    };

    // 1. Remote Start page skips Checkout: Search -> Project -> Change -> Search.
    assert_focus(&mut visual, "search");
    for expected in ["project", "change", "search"] {
        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
        assert_focus(&mut visual, expected);
    }
    for expected in ["change", "project", "search"] {
        visual.simulate_keystrokes("shift-tab");
        visual.run_until_parked();
        assert_focus(&mut visual, expected);
    }

    // 2. Enter on Change opens remote FolderPicker; Esc returns focus to Search (not hidden cwd).
    visual.simulate_keystrokes("tab tab enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_none());
    assert_focus(&mut visual, "search");

    // 3. Space on Change opens FolderPicker; Enter picks a folder and returns focus to Search.
    visual.simulate_keystrokes("tab tab space");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_some());
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_none());
    assert_focus(&mut visual, "search");
    view.read_with(&visual, |launcher, cx| {
        assert_eq!(launcher.cwd.read(cx).text(), "/host/work");
    });

    // 4. Tab inside open FolderPicker closes it and wraps to Search; Shift+Tab moves to Project.
    visual.simulate_keystrokes("tab tab enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_some());
    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_none());
    assert_focus(&mut visual, "search");

    visual.simulate_keystrokes("tab tab enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_some());
    visual.simulate_keystrokes("shift-tab");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_none());
    assert_focus(&mut visual, "project");

    // 5. On Step::Goal, FolderPicker Esc returns focus to Goal (not Search or hidden cwd).
    window
        .update(&mut visual, |_, window, cx| {
            view.update(cx, |launcher, cx| {
                launcher.open_step(Step::Goal(Some("host-crew".into())), window, cx);
            });
        })
        .unwrap();
    visual.run_until_parked();
    assert_focus(&mut visual, "goal");

    visual.simulate_keystrokes("tab tab enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_none());
    assert_focus(&mut visual, "goal");

    visual.simulate_keystrokes("tab tab enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_some());
    visual.simulate_keystrokes("shift-tab");
    visual.run_until_parked();
    assert!(visual.debug_bounds("HOST_FOLDER_MENU").is_none());
    assert_focus(&mut visual, "project");

    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_focus(&mut visual, "goal");
}

fn worktree_windows_catalog() -> serde_json::Value {
    serde_json::json!({
        "roles": [
            {
                "id": "host-role-b",
                "name": "Host coder B",
                "handle": "coder-b",
                "runtime": "codex",
                "model": null,
                "effort": null,
                "speed": null
            }
        ],
        "runtimes": [
            {
                "name": "codex",
                "label": "Codex",
                "available": true,
                "nativeFork": true,
                "defaultModel": null,
                "defaultEffort": null,
                "models": [],
                "efforts": [],
                "speeds": []
            }
        ],
        "accounts": [],
        "activeAccount": "",
        "crews": [
            {
                "id": "host-crew",
                "name": "Host duo",
                "slots": [
                    {"handle": "coder", "role": "host-role-b", "lead": true}
                ]
            }
        ],
        "projects": [
            {
                "id": "proj-repo",
                "name": "Repo",
                "path": r"C:\Users\dev\repo"
            },
            {
                "id": "proj-web",
                "name": "Web",
                "path": r"C:\Users\dev\repo\apps\web"
            },
            {
                "id": "proj-other",
                "name": "Other",
                "path": r"C:\Users\dev\other"
            }
        ],
        "recentFolders": [r"C:\Users\dev\repo"]
    })
}

fn git_checkout_json(
    top: &str,
    main_checkout: &str,
    kind: &str,
    managed: bool,
    branch: Option<&str>,
    default_base: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "checkout": {
            "status": "git",
            "top": top,
            "mainCheckout": main_checkout,
            "kind": kind,
            "managed": managed,
            "branch": branch,
            "commit": "abc1234",
            "missing": false
        },
        "defaultBase": default_base
    })
}

#[test]
fn remote_worktree_capabilities_gate_legacy_partial_plain_and_split_pane() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        // 1. Legacy host (no worktree features): Checkout hidden and zero worktreeCheckout calls.
        {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            enable_front_page(&fake);
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));

            let window = add_window(&mut cx, &store, temp.path(), "wt-legacy");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    root.open_launcher_page(
                        ProjectScope::Project("proj-repo".into()),
                        Step::Start,
                        false,
                        window,
                        cx,
                    );
                    root.render_launcher(None, true, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();
            assert!(visual.debug_bounds("LAUNCHER_CHECKOUT").is_none());
            assert_eq!(fake.request_count("worktreeCheckout"), 0);
        }

        // 2. Partial host (picker only: worktreeCheckout + worktreeList, no worktreeStart):
        //    Checkout picker works for existing worktrees, while `New worktree…` is hidden.
        {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            crate::surfaces::remote_client::tests::enable_worktree_picker_only(&fake);
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));
            fake.queue_result(
                "worktreeCheckout",
                Ok(git_checkout_json(
                    r"C:\Users\dev\repo",
                    r"C:\Users\dev\repo",
                    "main",
                    false,
                    Some("main"),
                    Some("origin/main"),
                )),
            );
            fake.queue_result(
                "worktreeList",
                Ok(serde_json::json!({
                    "mainCheckout": r"C:\Users\dev\repo",
                    "entries": [
                        {
                            "path": r"C:\Users\dev\repo",
                            "kind": "main",
                            "managed": false,
                            "branch": "main",
                            "commit": "abc1234",
                            "locked": false,
                            "prunable": false,
                            "uncommitted": 0,
                            "occupants": [],
                            "launchCwd": r"C:\Users\dev\repo"
                        },
                        {
                            "path": r"C:\Users\dev\repo\.worktrees\feat-a",
                            "kind": "linked",
                            "managed": true,
                            "branch": "feat/a",
                            "commit": "abc1234",
                            "locked": false,
                            "prunable": false,
                            "uncommitted": 0,
                            "occupants": [],
                            "launchCwd": r"C:\Users\dev\repo\.worktrees\feat-a"
                        }
                    ]
                })),
            );

            let window = add_window(&mut cx, &store, temp.path(), "wt-partial");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let view = window
                .update(&mut cx, |root, window, cx| {
                    root.open_launcher_page(
                        ProjectScope::Project("proj-repo".into()),
                        Step::Start,
                        false,
                        window,
                        cx,
                    );
                    root.render_launcher(None, true, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();
            assert!(visual.debug_bounds("LAUNCHER_CHECKOUT").is_some());

            // Open picker and verify items render WITHOUT the `New worktree…` footer.
            window
                .update(&mut visual, |_, window, cx| {
                    view.update(cx, |launcher, cx| {
                        launcher.toggle_checkout_picker(window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("LAUNCHER_CHECKOUT_PICKER").is_some());
            assert!(visual
                .debug_bounds("LAUNCHER_CHECKOUT_NEW_WORKTREE")
                .is_none());
            view.read_with(&visual, |launcher, _| {
                assert_eq!(
                    launcher.checkout_picker_labels_for_test(),
                    Some(vec!["main".into(), "feat/a".into()])
                );
                assert!(!launcher.new_worktree_is_open());
            });
            // Pressing down past the last item never selects a hidden `New worktree…` row.
            visual.simulate_keystrokes("down down down enter");
            visual.run_until_parked();
            view.read_with(&visual, |launcher, cx| {
                assert!(!launcher.new_worktree_is_open());
                assert_eq!(
                    launcher.cwd.read(cx).text(),
                    r"C:\Users\dev\repo\.worktrees\feat-a"
                );
            });
        }

        // 3. Full-capability host: plain folder AND empty split pane both hide Checkout.
        {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            crate::surfaces::remote_client::tests::enable_worktrees(&fake);
            let mut data = overview();
            data.tabs[0].panes = runner_core::companion::Pane::Split {
                split: runner_core::companion::SplitDirection::Row,
                sizes: [0.5, 0.5],
                a: Box::new(runner_core::companion::Pane::Leaf {
                    session: Some("existing-s".into()),
                }),
                b: Box::new(runner_core::companion::Pane::Leaf { session: None }),
            };
            fake.set_overview(data);
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));
            fake.queue_result(
                "worktreeCheckout",
                Ok(serde_json::json!({
                    "checkout": {"status": "plain", "missing": false},
                    "defaultBase": null
                })),
            );

            let window = add_window(&mut cx, &store, temp.path(), "wt-plain-split");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            window
                .update(&mut cx, |root, window, cx| {
                    root.open_launcher_page(
                        ProjectScope::Project("proj-repo".into()),
                        Step::Start,
                        false,
                        window,
                        cx,
                    );
                    root.render_launcher(None, true, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            visual.run_until_parked();
            assert!(visual.debug_bounds("LAUNCHER_CHECKOUT").is_none());

            // Empty split pane (`default_page = false`) never queries `worktreeCheckout` or renders Checkout.
            let before_split = fake.request_count("worktreeCheckout");
            fake.queue_result("catalog", Ok(worktree_windows_catalog()));
            window
                .update(&mut visual, |root, window, cx| {
                    let tab_id = root.remote_client.overview(cx).unwrap().tabs[0].id.clone();
                    root.select_remote_item(
                        crate::surfaces::remote_client::RemoteItem::Tab(tab_id),
                        cx,
                    );
                    let layout = root.front_page_layout().unwrap();
                    let empty_pane_id = layout
                        .root
                        .leaves()
                        .into_iter()
                        .find(|leaf| leaf.session_id.is_none())
                        .expect("split tab must have an empty pane")
                        .id
                        .clone();
                    let pane = PaneKey::new(&layout.id, &empty_pane_id);
                    let split = root.render_launcher(Some(pane), false, window, cx);
                    assert!(!split.read(cx).supports_checkout_picker());
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(fake.request_count("worktreeCheckout"), before_split);
        }
    });
}

#[test]
fn remote_worktree_existing_pick_badges_windows_paths_project_rules_and_role_skip_make_zero_local_fs_calls(
) {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        crate::surfaces::remote_client::tests::enable_worktrees(&fake);
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        fake.queue_result(
            "worktreeList",
            Ok(serde_json::json!({
                "mainCheckout": r"C:\Users\dev\repo",
                "entries": [
                    {
                        "path": r"C:\Users\dev\repo",
                        "kind": "main",
                        "managed": false,
                        "branch": "main",
                        "commit": "abc1234",
                        "locked": false,
                        "prunable": false,
                        "uncommitted": 0,
                        "occupants": [],
                        "launchCwd": r"C:\Users\dev\repo\apps\web"
                    },
                    {
                        "path": r"C:\Users\dev\repo\.worktrees\feat-win",
                        "kind": "linked",
                        "managed": true,
                        "branch": "feat/win",
                        "commit": "abc1234",
                        "locked": false,
                        "prunable": false,
                        "uncommitted": 2,
                        "occupants": [{"kind": "chat"}],
                        "launchCwd": r"C:\Users\dev\repo\.worktrees\feat-win\apps\web"
                    },
                    {
                        "path": r"C:\Users\dev\ext-wt",
                        "kind": "linked",
                        "managed": false,
                        "branch": "feat/ext",
                        "commit": "abc1234",
                        "locked": false,
                        "prunable": false,
                        "uncommitted": 0,
                        "occupants": [{"kind": "missionSlot", "handle": "coder"}],
                        "launchCwd": r"C:\Users\dev\ext-wt"
                    },
                    {
                        "path": r"C:\Users\dev\repo\.worktrees\busy",
                        "kind": "linked",
                        "managed": true,
                        "branch": "feat/busy",
                        "commit": "abc1234",
                        "locked": false,
                        "prunable": false,
                        "uncommitted": 0,
                        "occupants": [{"kind": "chat"}, {"kind": "terminal"}],
                        "launchCwd": r"C:\Users\dev\repo\.worktrees\busy"
                    },
                    {
                        "path": r"C:\Users\dev\repo\.worktrees\det",
                        "kind": "linked",
                        "managed": true,
                        "branch": null,
                        "commit": "deadbee",
                        "locked": false,
                        "prunable": false,
                        "uncommitted": 0,
                        "occupants": [{"kind": "terminal"}],
                        "launchCwd": r"C:\Users\dev\repo\.worktrees\det"
                    }
                ]
            })),
        );
        // After picking `feat/win` (`launchCwd: ...\apps\web`), refresh returns linked checkout.
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo\.worktrees\feat-win",
                r"C:\Users\dev\repo",
                "linked",
                true,
                Some("feat/win"),
                Some("origin/main"),
            )),
        );
        // Role B would redirect to another repo if the role directory override were NOT skipped!
        fake.queue_result(
            "role",
            Ok(serde_json::json!({
                "id": "host-role-b",
                "handle": "coder-b",
                "name": "Host coder B",
                "runtime": "codex",
                "command": "codex",
                "args": [],
                "workingDir": r"C:\Users\dev\other",
                "systemPrompt": null,
                "model": null,
                "effort": null,
                "speed": null,
                "permissionMode": null
            })),
        );

        let window = add_window(&mut cx, &store, temp.path(), "wt-existing-win");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();

        let view = window
            .update(&mut cx, |root, window, cx| {
                root.open_launcher_page(
                    ProjectScope::Project("proj-web".into()),
                    Step::Start,
                    false,
                    window,
                    cx,
                );
                root.render_launcher(None, true, window, cx)
            })
            .unwrap();
        cx.run_until_parked();

        // Exercise checkout picker load, localized badges, Windows host path formatting, and
        // subfolder `launchCwd` pick under `assert_no_fs_syscalls`.
        runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
            window
                .update(&mut cx, |_, window, cx| {
                    view.update(cx, |launcher, cx| {
                        launcher.toggle_checkout_picker(window, cx);
                    });
                })
                .unwrap();
            cx.run_until_parked();

            view.read_with(&cx, |launcher, _| {
                let items = launcher.checkout_picker_items_for_test().unwrap();
                let by_branch = |name: &str| {
                    items
                        .iter()
                        .find(|(branch, _, _)| branch == name)
                        .cloned()
                        .unwrap_or_else(|| panic!("missing picker row {name}: {items:?}"))
                };
                assert_eq!(by_branch("main").2, None);
                let (_, win_short, win_badge) = by_branch("feat/win");
                assert_eq!(win_short, "…/feat-win");
                assert_eq!(win_badge.as_deref(), Some("chat"));
                let (_, ext_short, ext_badge) = by_branch("feat/ext");
                assert!(
                    !ext_short.starts_with('~'),
                    "no local home abbreviation: {ext_short}"
                );
                assert_eq!(ext_badge.as_deref(), Some("mission · coder"));
                assert_eq!(by_branch("feat/busy").2.as_deref(), Some("2 sessions"));
                assert_eq!(
                    by_branch("detached at deadbee").2.as_deref(),
                    Some("terminal")
                );
            });

            // Pick `feat/win` -> uses host-resolved `launchCwd` (`...\apps\web`), sets
            // `changed_directory`, and keeps the deepest matching host project (`proj-repo`, since
            // `.worktrees\feat-win` is inside `C:\Users\dev\repo` and not `C:\Users\dev\repo\apps\web`).
            window
                .update(&mut cx, |_, window, cx| {
                    view.update(cx, |launcher, cx| {
                        launcher.pick_checkout(
                            PathBuf::from(r"C:\Users\dev\repo\.worktrees\feat-win"),
                            window,
                            cx,
                        );
                    });
                })
                .unwrap();
            cx.run_until_parked();
        });

        view.read_with(&cx, |launcher, cx| {
            assert_eq!(
                launcher.cwd.read(cx).text(),
                r"C:\Users\dev\repo\.worktrees\feat-win\apps\web"
            );
            assert!(launcher.changed_directory);
            assert_eq!(launcher.scope(), ProjectScope::Project("proj-repo".into()));
        });

        // Starting role B WITHOUT clicking Change must start in the picked worktree of A, NOT B!
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role-b".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        let starts = action_trace(&fake, "startChat");
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["role"], "host-role-b");
        assert_eq!(
            starts[0]["cwd"],
            r"C:\Users\dev\repo\.worktrees\feat-win\apps\web"
        );
        assert!(starts[0]["worktree"].is_null());
        assert_eq!(
            fake.request_count("role"),
            0,
            "picking an existing checkout must skip the remote role directory override"
        );

        // Unlocked external worktree picked through the REAL checkout picker from a nested project
        // (`proj-web` at `...\repo\apps\web`) updates the project synchronously via `follow_external_repo`
        // BEFORE the follow-up `worktreeCheckout` reply arrives, so pressing Start immediately sends
        // `proj-repo` rather than the old nested `proj-web`!
        fake.queue_result(
            "worktreeList",
            Ok(serde_json::json!({
                "mainCheckout": r"C:\Users\dev\repo",
                "entries": [
                    {
                        "path": r"C:\Users\dev\repo",
                        "kind": "main",
                        "managed": false,
                        "branch": "main",
                        "commit": "abc1234",
                        "locked": false,
                        "prunable": false,
                        "uncommitted": 0,
                        "occupants": [],
                        "launchCwd": r"C:\Users\dev\repo"
                    },
                    {
                        "path": r"C:\Users\dev\ext-wt",
                        "kind": "linked",
                        "managed": false,
                        "branch": "feat/ext",
                        "commit": "abc1234",
                        "locked": false,
                        "prunable": false,
                        "uncommitted": 0,
                        "occupants": [],
                        "launchCwd": r"C:\Users\dev\ext-wt"
                    }
                ]
            })),
        );
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        window
            .update(&mut visual, |_, _, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.choose_project("proj-web", cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.toggle_checkout_picker(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        // Gate the follow-up `worktreeCheckout` for `C:\Users\dev\ext-wt`, pick it through the
        // real open picker via keyboard Enter, and press Start BEFORE releasing the gate!
        fake.queue_result(
            "worktreeCheckout",
            Err(runner_core::protocol::ClientError::msg("follow-up failed")),
        );
        let ext_followup_gate = view.update(&mut visual, |launcher, _| {
            launcher.stage_worktree_checkout_gate_for_test()
        });
        // Move highlight to `feat/ext` (index 1) and press Enter in the real checkout picker.
        visual.simulate_keystrokes("down enter");
        visual.run_until_parked();
        view.read_with(&visual, |launcher, cx| {
            assert_eq!(launcher.cwd.read(cx).text(), r"C:\Users\dev\ext-wt");
            assert_eq!(
                launcher.scope(),
                ProjectScope::Project("proj-repo".into()),
                "unlocked external worktree must follow main checkout's host project synchronously before worktreeCheckout finishes"
            );
        });
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        let starts_after_ext = action_trace(&fake, "startChat");
        assert_eq!(starts_after_ext.len(), 2);
        assert_eq!(starts_after_ext[1]["project"], "proj-repo");
        assert_eq!(starts_after_ext[1]["cwd"], r"C:\Users\dev\ext-wt");
        ext_followup_gate.release();
        visual.run_until_parked();

        // Lock project to `proj-other` and pick the same external worktree: locked project stays fixed!
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\ext-wt",
                r"C:\Users\dev\repo",
                "linked",
                false,
                Some("feat/ext"),
                Some("origin/main"),
            )),
        );
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.project.choose("proj-other", r"C:\Users\dev\other");
                    launcher.project.set_locked(true, cx);
                    launcher.pick_checkout(PathBuf::from(r"C:\Users\dev\ext-wt"), window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert_eq!(
                launcher.scope(),
                ProjectScope::Project("proj-other".into()),
                "locked project must stay fixed on external worktree pick"
            );
        });
    });
}

#[test]
fn remote_worktree_new_form_coalesces_checks_respects_keyboard_base_and_starts_chat_terminal_mission_once(
) {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        crate::surfaces::remote_client::tests::enable_worktrees(&fake);
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        fake.queue_result(
            "worktreeBranches",
            Ok(serde_json::json!({
                "local": ["main", "develop", "origin/main"],
                "remotes": [{"remote": "origin", "branches": ["origin/main"]}]
            })),
        );

        let window = add_window(&mut cx, &store, temp.path(), "wt-new-form");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let view = window
            .update(&mut cx, |root, window, cx| {
                root.open_launcher_page(
                    ProjectScope::Project("proj-repo".into()),
                    Step::Start,
                    false,
                    window,
                    cx,
                );
                root.render_launcher(None, true, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        // Enter `New worktree…`: empty field disables Start, default base seeded from `defaultBase`.
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.enter_new_worktree(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert!(launcher.new_worktree_is_open());
            assert!(!launcher.new_worktree_allows_start());
            assert_eq!(
                launcher.new_worktree_default_base_for_test(),
                Some("origin/main")
            );
            assert_eq!(
                launcher.new_worktree_base_label_for_test().as_deref(),
                Some("origin/main")
            );
        });

        // Keyboard Tab ring on remote with Checkout + New worktree:
        // Branch -> Base -> Search -> Project -> Checkout -> Change -> Branch.
        let assert_focus = |visual: &mut VisualTestContext, expected: &str| {
            window
                .update(visual, |_, window, cx| {
                    let launcher = view.read(cx);
                    let actual = if launcher.query.read(cx).focus_handle().is_focused(window) {
                        "search"
                    } else if launcher
                        .project
                        .select()
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                    {
                        "project"
                    } else if launcher.checkout_focus.is_focused(window) {
                        "checkout"
                    } else if launcher.change_focus.is_focused(window) {
                        "change"
                    } else if launcher.new_worktree.as_ref().is_some_and(|wt| {
                        wt.branch_field.read(cx).focus_handle().is_focused(window)
                    }) {
                        "branch"
                    } else if launcher
                        .new_worktree
                        .as_ref()
                        .is_some_and(|wt| wt.base_focus.is_focused(window))
                    {
                        "base"
                    } else {
                        "other"
                    };
                    assert_eq!(actual, expected);
                })
                .unwrap();
        };
        assert_focus(&mut visual, "branch");
        for expected in ["base", "search", "project", "checkout", "change", "branch"] {
            visual.simulate_keystrokes("tab");
            visual.run_until_parked();
            assert_focus(&mut visual, expected);
        }

        // Open base picker -> fetches `worktreeBranches` containing BOTH a local `origin/main`
        // and a remote `origin/main`, verifying full explicit refs (`refs/heads/...` vs
        // `refs/remotes/...`) are preserved on wire while shortened for display.
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.toggle_base_picker_for_test(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        let (local_origin_ref, remote_origin_ref, develop_ref) =
            view.read_with(&visual, |launcher, _| {
                let items = launcher.base_picker_refs_for_test().unwrap();
                let local_origin = items
                    .iter()
                    .find(|(_, r)| r.as_deref() == Some("refs/heads/origin/main"))
                    .and_then(|(_, r)| r.clone())
                    .expect("local origin/main must expose refs/heads/origin/main");
                let remote_origin = items
                    .iter()
                    .find(|(_, r)| r.as_deref() == Some("refs/remotes/origin/main"))
                    .and_then(|(_, r)| r.clone())
                    .expect("remote origin/main must expose refs/remotes/origin/main");
                let develop = items
                    .iter()
                    .find(|(_, r)| r.as_deref() == Some("refs/heads/develop"))
                    .and_then(|(_, r)| r.clone())
                    .expect("develop must expose refs/heads/develop");
                (local_origin, remote_origin, develop)
            });
        // Pick the actual remote `origin/main` item via keyboard Enter in the base picker
        // (items: 0=Default, 1=main, 2=develop, 3=local origin/main, 4=remote origin/main).
        visual.simulate_keystrokes("down down down down enter");
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert_eq!(
                launcher.new_worktree_base_label_for_test().as_deref(),
                Some("origin/main"),
                "display label must shorten refs/remotes/ prefix"
            );
            assert_eq!(
                launcher.new_worktree.as_ref().unwrap().base.as_deref(),
                Some(remote_origin_ref.as_str()),
                "remote base must retain full refs/remotes/origin/main ref"
            );
        });
        // Pick the actual local `origin/main` picker item directly -> retains `refs/heads/origin/main`.
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.pick_base(Some(local_origin_ref.clone()), window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert_eq!(
                launcher.new_worktree_base_label_for_test().as_deref(),
                Some("origin/main")
            );
            assert_eq!(
                launcher.new_worktree.as_ref().unwrap().base.as_deref(),
                Some(local_origin_ref.as_str())
            );
        });
        // Pick the actual `develop` picker item (`refs/heads/develop`).
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.pick_base(Some(develop_ref.clone()), window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert_eq!(
                launcher.new_worktree_base_label_for_test().as_deref(),
                Some("develop")
            );
        });

        // Coalesced `worktreeCheck`: gate the 1st check while typing rapidly (`feat/a` -> `feat/ab` -> `feat/abc`).
        // Verify at most ONE `worktreeCheck` is in flight, `feat/ab` is skipped, and Start stays disabled while pending!
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "newBranch",
                "base": "refs/heads/develop",
                "path": r"C:\Users\dev\repo\.worktrees\feat-a"
            })),
        );
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "newBranch",
                "base": "refs/heads/develop",
                "path": r"C:\Users\dev\repo\.worktrees\feat-abc"
            })),
        );
        let gate1 = view.update(&mut visual, |launcher, _| {
            launcher.stage_worktree_check_gate_for_test()
        });
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/a", cx);
        });
        visual.run_until_parked();
        assert_eq!(fake.request_count("worktreeCheck"), 1);
        view.read_with(&visual, |launcher, _| {
            assert!(!launcher.new_worktree_allows_start());
        });
        // Type two more updates while 1st check is still in flight -> ZERO additional requests yet!
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/ab", cx);
            launcher.set_new_worktree_branch_for_test("feat/abc", cx);
        });
        visual.run_until_parked();
        assert_eq!(
            fake.request_count("worktreeCheck"),
            1,
            "pending remote worktreeCheck calls must coalesce instead of queuing every keystroke"
        );
        gate1.release();
        visual.run_until_parked();
        let checks = action_trace(&fake, "worktreeCheck");
        assert_eq!(checks.len(), 2, "{checks:?}");
        assert_eq!(checks[0]["branch"], "feat/a");
        assert_eq!(checks[1]["branch"], "feat/abc");
        assert_eq!(checks[1]["base"], "refs/heads/develop");
        view.read_with(&visual, |launcher, cx| {
            assert!(launcher.new_worktree_allows_start());
            assert_eq!(
                launcher.worktree_spec(),
                Some(WorktreeSpec {
                    branch: "feat/abc".into(),
                    base: Some("refs/heads/develop".into()),
                })
            );
            let hint = launcher.new_worktree_hint_for_test().unwrap();
            assert!(
                hint.contains("develop") && !hint.contains("refs/heads/"),
                "hint must shorten full ref for display: {hint}"
            );
            let (shown, is_preview) = launcher.location_display_path(cx);
            assert!(is_preview);
            assert_eq!(shown, r".worktrees\feat-abc");
        });

        // Invalid check disables Start; ExistingBranch dims base and omits `base` from `WorktreeSpec`.
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "invalid",
                "reason": "Branch name is not valid."
            })),
        );
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("bad..name", cx);
        });
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert!(!launcher.new_worktree_allows_start());
            assert_eq!(launcher.worktree_spec(), None);
        });

        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "existingBranch",
                "commit": "abc1234",
                "path": r"C:\Users\dev\repo\.worktrees\feat-existing"
            })),
        );
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/existing", cx);
        });
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert!(launcher.new_worktree_allows_start());
            assert!(launcher.new_worktree.as_ref().unwrap().base_dimmed());
            assert_eq!(
                launcher.worktree_spec(),
                Some(WorktreeSpec {
                    branch: "feat/existing".into(),
                    base: None,
                })
            );
        });

        // Switch back to a valid NewBranch and start Chat (with role bound to B, NO Change click!),
        // Terminal, and Mission (through Step::Goal) -> each sends `worktree` once!
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "newBranch",
                "base": "develop",
                "path": r"C:\Users\dev\repo\.worktrees\feat-abc"
            })),
        );
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/abc", cx);
        });
        visual.run_until_parked();

        // 1. Chat start with role bound to another repo skips role directory override.
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    assert!(!launcher.changed_directory);
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role-b".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        let chat_calls = action_trace(&fake, "startChat");
        assert_eq!(chat_calls.len(), 1);
        assert_eq!(chat_calls[0]["cwd"], r"C:\Users\dev\repo");
        assert_eq!(
            chat_calls[0]["worktree"],
            serde_json::json!({"branch": "feat/abc", "base": "refs/heads/develop"})
        );
        assert_eq!(
            fake.request_count("role"),
            0,
            "New worktree launch must skip remote role directory override"
        );

        // 2. Terminal start sends `worktree` once.
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.start(Choice::Terminal, false, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        let shell_calls = action_trace(&fake, "startShell");
        assert_eq!(shell_calls.len(), 1);
        assert_eq!(shell_calls[0]["cwd"], r"C:\Users\dev\repo");
        assert_eq!(
            shell_calls[0]["worktree"],
            serde_json::json!({"branch": "feat/abc", "base": "refs/heads/develop"})
        );

        // 3. Mission start through Step::Goal preserves New worktree and sends `worktree` once.
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.open_step(Step::Goal(Some("host-crew".into())), window, cx);
                    assert!(launcher.new_worktree_is_open());
                    launcher.start_mission(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        let mission_calls = action_trace(&fake, "startMission");
        assert_eq!(mission_calls.len(), 1);
        assert_eq!(mission_calls[0]["cwd"], r"C:\Users\dev\repo");
        assert_eq!(
            mission_calls[0]["worktree"],
            serde_json::json!({"branch": "feat/abc", "base": "refs/heads/develop"})
        );
    });
}

#[test]
fn remote_worktree_failed_launch_downgrade_and_stale_delayed_replies_never_fall_back() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        crate::surfaces::remote_client::tests::enable_worktrees(&fake);
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "newBranch",
                "base": "origin/main",
                "path": r"C:\Users\dev\repo\.worktrees\feat-fail"
            })),
        );

        let window = add_window(&mut cx, &store, temp.path(), "wt-errors-stale");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let view = window
            .update(&mut cx, |root, window, cx| {
                root.open_launcher_page(
                    ProjectScope::Project("proj-repo".into()),
                    Step::Start,
                    false,
                    window,
                    cx,
                );
                root.render_launcher(None, true, window, cx)
            })
            .unwrap();
        cx.run_until_parked();

        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        // 1. Failed remote worktree start keeps the form open, shows localized typed error,
        //    and NEVER retries in the original folder!
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.enter_new_worktree(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/fail", cx);
        });
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert!(
                launcher.new_worktree_allows_start(),
                "new worktree check must succeed before start: {:?}",
                launcher.new_worktree_check_state()
            );
        });
        fake.queue_result(
            "startChat",
            Err(runner_core::protocol::ClientError {
                message: "raw host detail".into(),
                version_gate: None,
                worktree_error: Some(Box::new(
                    runner_core::protocol::WorktreeError::stale_target(),
                )),
                upload_error: None,
                remote_dispatch: None,
                wsl_settings_hint: false,
            }),
        );
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(
            action_trace(&fake, "startChat").len(),
            1,
            "failed worktree start must never retry in original folder"
        );
        view.read_with(&visual, |launcher, _| {
            assert!(launcher.new_worktree_is_open());
            let err = launcher.error.as_deref().unwrap();
            assert_eq!(err, crate::i18n::text("worktree.error.stale_target"));
            assert!(
                !err.to_lowercase().contains("removal") && !err.to_lowercase().contains("kept"),
                "launch staleTarget error must not use removal copy: {err}"
            );
        });

        // Invalid check hint under zh-Hans must show a localized safe hint (never raw English host text),
        // and launch staleTarget copy under zh-Hans must not mention removal.
        runner_app::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
            let zh_launch_err = crate::surfaces::worktree_restore::format_typed_worktree_error(
                &runner_core::protocol::WorktreeError::stale_target(),
                "raw",
            );
            assert!(!zh_launch_err.contains("移除"), "{zh_launch_err}");
            let (_, zh_invalid_hint, _) = super::worktree::format_new_worktree_hint(
                "bad..name",
                Some(&runner_core::protocol::WorktreeNameCheck::Invalid {
                    reason: "Branch name is not valid.".into(),
                }),
                Path::new(r"C:\Users\dev\repo"),
                None,
                true,
            );
            assert_eq!(
                zh_invalid_hint,
                crate::i18n::text("launcher.worktree_hint_invalid")
            );
            assert!(
                !zh_invalid_hint.contains("Branch name is not valid"),
                "zh-Hans invalid hint must not leak English host text: {zh_invalid_hint}"
            );
        });

        // 2. Host downgrade between selection and send (`worktreeStart` disappears):
        //    refuses locally with localized error, keeps form open, sends ZERO requests!
        let before_downgrade_chat = fake.request_count("startChat");
        let before_downgrade_shell = fake.request_count("startShell");
        let before_downgrade_mission = fake.request_count("startMission");
        fake.without_features(&["worktreeStart"]);
        window
            .update(&mut visual, |root, window, cx| {
                root.front_page_client(cx).discover().unwrap();
                view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startChat"), before_downgrade_chat);
        view.read_with(&visual, |launcher, _| {
            assert!(launcher.new_worktree_is_open());
            assert_eq!(
                launcher.error.as_deref(),
                Some(crate::i18n::text("launcher.worktree_host_unsupported"))
            );
        });
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(Choice::Terminal, false, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startShell"), before_downgrade_shell);
        view.read_with(&visual, |launcher, _| {
            assert!(launcher.new_worktree_is_open());
            assert_eq!(
                launcher.error.as_deref(),
                Some(crate::i18n::text("launcher.worktree_host_unsupported"))
            );
        });
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.open_step(Step::Goal(Some("host-crew".into())), window, cx);
                    launcher.start_mission(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startMission"), before_downgrade_mission);
        view.read_with(&visual, |launcher, _| {
            assert_eq!(
                launcher.error.as_deref(),
                Some(crate::i18n::text("launcher.worktree_host_unsupported"))
            );
        });

        // 3. Stale/delayed `worktreeCheckout` reply from folder A ignored after moving to folder B.
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo-a",
                r"C:\Users\dev\repo-a",
                "main",
                false,
                Some("branch-a"),
                Some("main"),
            )),
        );
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo-b",
                r"C:\Users\dev\repo-b",
                "main",
                false,
                Some("branch-b"),
                Some("main"),
            )),
        );
        let stale_checkout_gate = view.update(&mut visual, |launcher, cx| {
            let gate = launcher.stage_worktree_checkout_gate_for_test();
            launcher
                .cwd
                .update(cx, |f, cx| f.reset(r"C:\Users\dev\repo-a", cx));
            launcher.refresh_checkout_state(cx);
            gate
        });
        visual.run_until_parked();
        assert!(stale_checkout_gate.is_entered());
        view.update(&mut visual, |launcher, cx| {
            launcher
                .cwd
                .update(cx, |f, cx| f.reset(r"C:\Users\dev\repo-b", cx));
            launcher.refresh_checkout_state(cx);
        });
        visual.run_until_parked();
        stale_checkout_gate.release();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| match &launcher.checkout {
            Some(WorktreeCheckout::Git { branch, .. }) => {
                assert_eq!(branch.as_deref(), Some("branch-b"));
            }
            other => panic!("expected branch-b checkout, got {other:?}"),
        });

        // 4. Stale `worktreeCheck` reply after `RemoteAccess` invalidation (computer switch /
        //    disconnect) is ignored and leaves Start disabled.
        let invalidated_access = window
            .update(&mut visual, |root, _, cx| {
                let access = crate::surfaces::front_page::RemoteAccess::new(
                    root.front_page_client(cx).target,
                );
                access.set_features(vec![
                    "worktreeCheckout".into(),
                    "worktreeList".into(),
                    "worktreeBranches".into(),
                    "worktreeCheck".into(),
                    "worktreeStart".into(),
                ]);
                let client = FrontPageClient::remote(root.core(cx).clone(), access.clone());
                view.update(cx, |launcher, _| launcher.client = client);
                access
            })
            .unwrap();
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.enter_new_worktree(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "newBranch",
                "base": "main",
                "path": r"C:\Users\dev\repo-b\.worktrees\feat-stale"
            })),
        );
        let stale_check_gate = view.update(&mut visual, |launcher, cx| {
            let gate = launcher.stage_worktree_check_gate_for_test();
            launcher.set_new_worktree_branch_for_test("feat/stale", cx);
            gate
        });
        visual.run_until_parked();
        invalidated_access.invalidate();
        stale_check_gate.release();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert!(!launcher.new_worktree_allows_start());
            assert_eq!(launcher.new_worktree_check_state(), None);
        });

        // 5. Switching from Git repo A to plain folder B clears A's checkout/base immediately while
        //    B's `worktreeCheckout` is pending, so `New worktree…` cannot open against repo A!
        crate::surfaces::remote_client::tests::enable_worktrees(&fake);
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        window
            .update(&mut visual, |root, _, cx| {
                root.front_page_client(cx).discover().unwrap();
                let client = root.front_page_client(cx);
                view.update(cx, |launcher, cx| {
                    launcher.client = client;
                    launcher.choose_project("proj-repo", cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert!(
                launcher.has_checkout(),
                "repo A must be loaded before switch"
            );
        });
        fake.queue_result(
            "worktreeCheckout",
            Ok(serde_json::json!({
                "checkout": {"kind": "plain", "missing": false}
            })),
        );
        let switch_gate = view.update(&mut visual, |launcher, cx| {
            let gate = launcher.stage_worktree_checkout_gate_for_test();
            launcher.choose_project("proj-other", cx);
            gate
        });
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    assert!(
                        !launcher.has_checkout(),
                        "previous repo checkout must be cleared while new folder lookup is pending"
                    );
                    assert!(launcher.checkout_default_base.is_none());
                    launcher.enter_new_worktree(window, cx);
                    assert!(
                        !launcher.new_worktree_is_open(),
                        "New worktree must not open against stale repo A while B is pending"
                    );
                });
            })
            .unwrap();
        switch_gate.release();
        visual.run_until_parked();
        view.read_with(&visual, |launcher, _| {
            assert!(!launcher.has_checkout());
            assert!(!launcher.new_worktree_is_open());
        });
    });
}

#[test]
fn remote_staged_placement_retry_scopes_to_original_choice_for_shell_and_chat() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    runner_app::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        crate::surfaces::remote_client::tests::enable_worktrees(&fake);
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );

        let window = add_window(&mut cx, &store, temp.path(), "wt-staged-retry");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let view = window
            .update(&mut cx, |root, window, cx| {
                root.open_launcher_page(
                    ProjectScope::Project("proj-repo".into()),
                    Step::Start,
                    false,
                    window,
                    cx,
                );
                root.render_launcher(None, true, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();

        // 1. Shell: startShell succeeds in main, layout fails -> explicit Retry is layout-only.
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("layout refused 1")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(Choice::Terminal, false, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startShell"), 1);
        assert_eq!(fake.request_count("layout"), 1);

        let retry_btn = visual
            .debug_bounds("TOAST_ACTION")
            .expect("staged shell layout failure must show inline Retry");
        visual.simulate_click(retry_btn.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            fake.request_count("startShell"),
            1,
            "explicit Retry must stay layout-only without spawning a second shell"
        );
        assert_eq!(fake.request_count("layout"), 2);

        // 2. Shell: stage another layout failure in main, then change cwd -> must start a fresh shell
        //    in the new cwd instead of revealing the old main shell!
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("layout refused 2")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.start(Choice::Terminal, false, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startShell"), 2);
        assert_eq!(fake.request_count("layout"), 3);

        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo\.worktrees\feat-other",
                r"C:\Users\dev\repo",
                "linked",
                true,
                Some("feat/other"),
                Some("origin/main"),
            )),
        );
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.pick_checkout(
                        PathBuf::from(r"C:\Users\dev\repo\.worktrees\feat-other"),
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(Choice::Terminal, false, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        let shells = action_trace(&fake, "startShell");
        assert_eq!(
            shells.len(),
            3,
            "changing cwd after staged shell layout failure must call startShell for the new cwd"
        );
        assert_eq!(shells[2]["cwd"], r"C:\Users\dev\repo\.worktrees\feat-other");

        // 3. Shell: stage a layout failure, then choose New worktree… -> must call startShell with worktree!
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("layout refused 3")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.start(Choice::Terminal, false, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startShell"), 4);

        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "newBranch",
                "base": "origin/main",
                "path": r"C:\Users\dev\repo\.worktrees\feat-term-wt"
            })),
        );
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.clear_pending(cx);
                    launcher.enter_new_worktree(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/term-wt", cx);
        });
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| {
                    launcher.start(Choice::Terminal, false, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        let shells = action_trace(&fake, "startShell");
        assert_eq!(
            shells.len(),
            5,
            "choosing New worktree after staged shell layout failure must send fresh startShell with worktree"
        );
        assert_eq!(
            shells[4]["worktree"],
            serde_json::json!({"branch": "feat/term-wt", "base": "origin/main"})
        );

        // 4. Single-empty-pane full launcher Chat: startChat succeeds in main, layout fails ->
        //    retrying unchanged choice reuses chat (layout-only); changing cwd or choosing
        //    New worktree sends a fresh startChat with the new cwd / worktree spec!
        let mut empty_overview = crate::surfaces::remote_client::tests::overview();
        empty_overview.tabs = vec![runner_core::companion::Tab {
            id: "empty-single".into(),
            name: String::new(),
            project: Some("proj-repo".into()),
            pinned: false,
            panes: runner_core::companion::Pane::Leaf { session: None },
            shells: Vec::new(),
            has_local_files: false,
        }];
        fake.set_overview(empty_overview);
        visual.run_until_parked();
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        let pane_view = window
            .update(&mut visual, |root, window, cx| {
                root.select_remote_item(
                    crate::surfaces::remote_client::RemoteItem::Tab("empty-single".into()),
                    cx,
                );
                let pane_id = root.front_page_layout().unwrap().root.leaves()[0]
                    .id
                    .clone();
                root.render_launcher(
                    Some(crate::surfaces::panes::PaneKey::new(
                        "empty-single",
                        &pane_id,
                    )),
                    true,
                    window,
                    cx,
                )
            })
            .unwrap();
        visual.run_until_parked();
        let before_chat_layouts = fake.request_count("layout");
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("chat layout 1")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startChat"), 1);
        assert_eq!(fake.request_count("layout"), before_chat_layouts + 1);

        // Same-checkout reselect before retry still reuses already-started chat (1 start, 2 layouts)!
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("chat layout 2")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.pick_checkout(PathBuf::from(r"C:\Users\dev\repo"), window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(
            fake.request_count("startChat"),
            1,
            "reselecting the same checkout before retry must reuse staged session"
        );
        assert_eq!(fake.request_count("layout"), before_chat_layouts + 2);

        // Changing cwd (picking another checkout) sends a fresh startChat for the new cwd!
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo\.worktrees\feat-chat-cwd",
                r"C:\Users\dev\repo",
                "linked",
                true,
                Some("feat/chat-cwd"),
                Some("origin/main"),
            )),
        );
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("chat layout 3")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.pick_checkout(
                        PathBuf::from(r"C:\Users\dev\repo\.worktrees\feat-chat-cwd"),
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        let chats = action_trace(&fake, "startChat");
        assert_eq!(
            chats.len(),
            2,
            "changing cwd after staged chat layout failure must send fresh startChat"
        );
        assert_eq!(
            chats[1]["cwd"],
            r"C:\Users\dev\repo\.worktrees\feat-chat-cwd"
        );

        // Now pick New worktree and start the same agent `codex` -> must send fresh startChat with worktree!
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "newBranch",
                "base": "origin/main",
                "path": r"C:\Users\dev\repo\.worktrees\feat-chat-wt"
            })),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.enter_new_worktree(window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        pane_view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/chat-wt", cx);
        });
        visual.run_until_parked();
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("chat layout 4")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        let chats = action_trace(&fake, "startChat");
        assert_eq!(
            chats.len(),
            3,
            "changing to New worktree after staged chat layout failure must send fresh startChat"
        );
        assert_eq!(
            chats[2]["worktree"],
            serde_json::json!({"branch": "feat/chat-wt", "base": "origin/main"})
        );

        // Re-entering already-open New worktree form is a no-op and still reuses staged chat!
        let before_noop_layouts = fake.request_count("layout");
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("chat layout 5")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.enter_new_worktree(window, cx);
                    launcher.start(
                        Choice::Chat(EntryKey::Agent("codex".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(
            fake.request_count("startChat"),
            3,
            "re-entering already-open New worktree form must keep staged chat reusable"
        );
        assert_eq!(fake.request_count("layout"), before_noop_layouts + 1);

        // Role with directory override: explicitly picking the displayed repo flips
        // `use_role_directory` from true to false, so retry starts fresh in the chosen repo,
        // and #1767's single-pane role reveal fires only once placement succeeds (including
        // after a StartedChatKey-scoped staged placement retry).
        let sidebar = window
            .update(&mut visual, |root, window, cx| {
                let sidebar = root.front_page_sidebar();
                sidebar.update(cx, |sidebar, cx| {
                    let settings = sidebar.remote_settings.as_mut().unwrap();
                    settings.sidebar.current = crate::app_settings::SidebarSelection::View(
                        crate::app_settings::PresetKind::Active,
                    );
                    settings
                        .sidebar
                        .view_mut(crate::app_settings::PresetKind::Active)
                        .unwrap()
                        .roles_section = true;
                    settings.sidebar_collapsed_roles.insert("coder-b".into());
                    cx.notify();
                });
                pane_view.update(cx, |launcher, cx| {
                    launcher.exit_new_worktree(window, cx);
                    launcher.changed_directory = false;
                    launcher.honors_displayed_cwd = false;
                });
                sidebar
            })
            .unwrap();
        visual.run_until_parked();
        fake.queue_result(
            "role",
            Ok(serde_json::json!({
                "id": "host-role-b",
                "handle": "coder-b",
                "name": "Host coder B",
                "runtime": "codex",
                "command": "codex",
                "args": [],
                "workingDir": r"C:\Users\dev\other-repo",
                "systemPrompt": null,
                "model": null,
                "effort": null,
                "speed": null,
                "permissionMode": null
            })),
        );
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("role layout 1")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role-b".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(fake.request_count("startChat"), 4);
        assert_eq!(
            action_trace(&fake, "startChat")[3]["cwd"],
            r"C:\Users\dev\other-repo"
        );
        sidebar.read_with(&visual, |sidebar, cx| {
            assert!(
                sidebar
                    .settings(cx)
                    .sidebar_collapsed_roles
                    .contains("coder-b"),
                "failed staged placement must not reveal collapsed role early"
            );
        });
        // Now explicitly pick the displayed checkout without changing the path string; stage
        // one placement failure in that chosen checkout, then retry unchanged to verify both
        // StartedChatKey reuse and #1767's role reveal on completion.
        let displayed_cwd = pane_view.read_with(&visual, |launcher, cx| {
            launcher.cwd.read(cx).text().to_owned()
        });
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                &displayed_cwd,
                r"C:\Users\dev\repo",
                "linked",
                true,
                Some("feat/chat-cwd"),
                Some("origin/main"),
            )),
        );
        fake.queue_result(
            "layout",
            Err(runner_core::protocol::ClientError::msg("role layout 2")),
        );
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.pick_checkout(PathBuf::from(&displayed_cwd), window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role-b".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        let chats = action_trace(&fake, "startChat");
        assert_eq!(
            chats.len(),
            5,
            "explicitly picking displayed repo after a role-override launch must start fresh in the chosen repo"
        );
        assert_eq!(chats[4]["cwd"], displayed_cwd);
        sidebar.read_with(&visual, |sidebar, cx| {
            assert!(
                sidebar
                    .settings(cx)
                    .sidebar_collapsed_roles
                    .contains("coder-b"),
                "failed chosen-checkout placement must still keep role collapsed"
            );
        });
        let layouts_before_role_retry = fake.request_count("layout");
        window
            .update(&mut visual, |_, window, cx| {
                pane_view.update(cx, |launcher, cx| {
                    launcher.start(
                        Choice::Chat(EntryKey::Role("host-role-b".into())),
                        false,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(
            fake.request_count("startChat"),
            5,
            "retrying unchanged chosen-checkout role launch must reuse staged session via StartedChatKey"
        );
        assert_eq!(fake.request_count("layout"), layouts_before_role_retry + 1);
        sidebar.read_with(&visual, |sidebar, cx| {
            assert!(
                !sidebar
                    .settings(cx)
                    .sidebar_collapsed_roles
                    .contains("coder-b"),
                "single-pane chosen-checkout role launch completion must reveal the collapsed role"
            );
        });
    });

    // zh-Hans locale: host Invalid uses generic localized hint, while translated request errors
    // (such as StaleTarget) stay intact instead of being replaced by the generic invalid-name hint.
    runner_app::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        crate::surfaces::remote_client::tests::enable_worktrees(&fake);
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result("catalog", Ok(worktree_windows_catalog()));
        fake.queue_result(
            "worktreeCheckout",
            Ok(git_checkout_json(
                r"C:\Users\dev\repo",
                r"C:\Users\dev\repo",
                "main",
                false,
                Some("main"),
                Some("origin/main"),
            )),
        );
        let window = add_window(&mut cx, &store, temp.path(), "remote-wt-zh-hint");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        let view = window
            .update(&mut cx, |root, window, cx| {
                root.open_launcher_page(
                    ProjectScope::Project("proj-repo".into()),
                    Step::Start,
                    false,
                    window,
                    cx,
                );
                root.render_launcher(None, true, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.run_until_parked();
        window
            .update(&mut visual, |_, window, cx| {
                view.update(cx, |launcher, cx| launcher.enter_new_worktree(window, cx));
            })
            .unwrap();
        visual.run_until_parked();

        // 1. Host Ok(Invalid) -> generic zh-Hans invalid-name hint.
        fake.queue_result(
            "worktreeCheck",
            Ok(serde_json::json!({
                "status": "invalid",
                "reason": "english host git reason"
            })),
        );
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("bad..name", cx);
        });
        visual.run_until_parked();
        let invalid_hint = view.read_with(&visual, |launcher, _| {
            assert!(launcher.new_worktree.as_ref().unwrap().is_invalid());
            assert!(!launcher.new_worktree_allows_start());
            launcher.new_worktree_hint_for_test().unwrap()
        });
        assert_eq!(
            invalid_hint,
            crate::i18n::text("launcher.worktree_hint_invalid")
        );

        // 2. Request Err(WorktreeError::stale_target()) -> preserves translated StaleTarget error!
        fake.queue_result(
            "worktreeCheck",
            Err(runner_core::protocol::ClientError {
                message: "raw english stale".into(),
                version_gate: None,
                worktree_error: Some(Box::new(
                    runner_core::protocol::WorktreeError::stale_target(),
                )),
                upload_error: None,
                remote_dispatch: None,
                wsl_settings_hint: false,
            }),
        );
        view.update(&mut visual, |launcher, cx| {
            launcher.set_new_worktree_branch_for_test("feat/stale", cx);
        });
        visual.run_until_parked();
        let err_hint = view.read_with(&visual, |launcher, _| {
            assert!(launcher.new_worktree.as_ref().unwrap().is_invalid());
            assert!(!launcher.new_worktree_allows_start());
            launcher.new_worktree_hint_for_test().unwrap()
        });
        assert_eq!(err_hint, crate::i18n::text("worktree.error.stale_target"));
    });
}
