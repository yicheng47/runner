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
fn remote_role_launch_reveals_the_destination_only_for_single_pane_tabs() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use runner_core::companion::{Pane, SplitDirection};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for (grouped, split) in [(true, false), (false, false), (true, true)] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let mut data = overview();
        data.tabs[0].pinned = false;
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
                !grouped || split
            );
            assert_eq!(
                settings.sidebar_collapsed_active_groups.contains("roles"),
                !grouped || split
            );
            assert_eq!(
                settings
                    .sidebar_collapsed_active_groups
                    .contains("sessions"),
                grouped
            );
        });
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
