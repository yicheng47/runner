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
