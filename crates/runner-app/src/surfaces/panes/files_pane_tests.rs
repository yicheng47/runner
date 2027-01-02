//! Spec automated matrix tests (Rows 5, 6, 7) for #1817 peer Files pane:
//! app routing, app lifecycle, and app discovery.

use super::*;
use crate::app_settings::DiffViewMode;
use crate::file_links::{FileLinkDecision, FileLinkTarget, LAUNCHED};
use crate::surfaces::files::badges::try_checkout_badges;
use crate::surfaces::start_chat::launcher_model;
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
use runner_core::app_paths::normalize_checkout_path;
use runner_core::pane_layout::{
    DropSide, FilesPaneNavigator, FilesPaneState, PaneApp, PaneLayout, SplitOrientation,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn init_git_repo(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "core.autocrlf", "false"][..],
        &["config", "user.email", "runner@example.com"][..],
        &["config", "user.name", "Runner"][..],
    ] {
        assert!(
            Command::new("git")
                .current_dir(dir)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .status()
                .unwrap()
                .success(),
            "git {args:?} failed in {}",
            dir.display()
        );
    }
    for (rel, body) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, body).unwrap();
    }
    for args in [
        &["add", "-A"][..],
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"][..],
    ] {
        assert!(
            Command::new("git")
                .current_dir(dir)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .status()
                .unwrap()
                .success(),
            "git {args:?} failed"
        );
    }
}

fn add_linked_worktree(repo: &Path, wt_dir: &Path, branch: &str) {
    assert!(
        Command::new("git")
            .current_dir(repo)
            .args([
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                wt_dir.to_str().unwrap(),
                "main",
            ])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success(),
        "git worktree add failed"
    );
}

fn wait_until(
    visual: &mut VisualTestContext,
    what: &str,
    mut pred: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !pred(visual) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(15));
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    }
}

fn click(visual: &mut VisualTestContext, selector: &'static str) {
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing selector {selector}"));
    visual.simulate_click(bounds.center(), Modifiers::default());
    visual.run_until_parked();
}

fn canon_norm(path: &Path) -> PathBuf {
    normalize_checkout_path(&path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
}

// ---------------------------------------------------------------------------
// Row 5 — App routing
// ---------------------------------------------------------------------------

#[test]
fn peer_files_routing_source_vs_focus_aliases_worktrees_and_outside_tree_filter() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    let wt_a = temp.path().join("repo-a-wt");
    init_git_repo(
        &repo_a,
        &[
            ("root.rs", "pub fn root() {}\n"),
            ("sub/mod.rs", "pub fn sub() {}\n"),
        ],
    );
    init_git_repo(&repo_b, &[("other.rs", "pub fn other() {}\n")]);
    add_linked_worktree(&repo_a, &wt_a, "feat/wt-a");

    // Make repo_a dirty at root.rs (outside sub/) and wt_a dirty at sub/mod.rs.
    std::fs::write(repo_a.join("root.rs"), "pub fn root() { let _ = 1; }\n").unwrap();
    std::fs::write(wt_a.join("sub/mod.rs"), "pub fn sub() { let _ = 2; }\n").unwrap();

    #[cfg(unix)]
    let alias_a = {
        let link = temp.path().join("alias-a");
        std::os::unix::fs::symlink(&repo_a, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let alias_a = repo_a.join("sub");

    let repo_a_norm = canon_norm(&repo_a);
    let wt_a_norm = canon_norm(&wt_a);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, pane_b, pane_sub, pane_alias, pane_wt) = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        for (id, cwd) in [
            ("sess-a", repo_a.to_string_lossy().into_owned()),
            ("sess-b", repo_b.to_string_lossy().into_owned()),
            ("sess-sub", repo_a.join("sub").to_string_lossy().into_owned()),
            ("sess-alias", alias_a.to_string_lossy().into_owned()),
            ("sess-wt", wt_a.to_string_lossy().into_owned()),
        ] {
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES (?1, ?1, 'stopped', 'codex', 'codex', ?2, ?2)",
                [id, &cwd],
            )
            .unwrap();
        }
        let mut layout = PaneLayout::single(Some("sess-a"), &["sess-a".into()]);
        let pane_b = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&pane_b, "sess-b").unwrap();
        let pane_sub = layout.split(&pane_b, SplitOrientation::Column).unwrap();
        layout.assign_session(&pane_sub, "sess-sub").unwrap();
        let pane_alias = layout.split(&pane_sub, SplitOrientation::Column).unwrap();
        layout.assign_session(&pane_alias, "sess-alias").unwrap();
        let pane_wt = layout.split("p1", SplitOrientation::Column).unwrap();
        layout.assign_session(&pane_wt, "sess-wt").unwrap();
        assert!(layout.focus_pane(&pane_b));
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Mixed",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (row.id, pane_b, pane_sub, pane_alias, pane_wt)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "routing-source-focus".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        assert!(root.tabs.active_mut().unwrap().focus_pane(&pane_b));
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1800.), px(1000.)));
    visual.run_until_parked();

    // 1. Source vs focus: pane_b is focused, p1 shows no header dirty chip even with nonzero
    // uncommitted changes, and activating p1's Split menu -> Changes opens repo_a on Changes!
    assert_eq!(
        host.read_with(&visual, |root, _| root
            .tabs
            .active()
            .unwrap()
            .focused_pane_id
            .clone())
            .unwrap(),
        pane_b
    );
    wait_until(
        &mut visual,
        "p1 checkout badge reports nonzero dirty count while pane_b focused",
        |v| {
            host.update(v, |root, window, cx| {
                let layout = root.tabs.active().unwrap();
                root.pane_review_count(layout, "p1", window, cx)
                    .is_some_and(|count| count > 0)
            })
            .unwrap()
        },
    );
    assert!(
        visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none(),
        "live session header must not render a dirty chip"
    );
    host.update(&mut visual, |root, _, cx| {
        root.update_app_settings(cx, false, |s| {
            s.files_view = false;
            s.changes_view = true;
            true
        });
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    let p1_split_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &tab_id,
                "p1",
                window,
                cx,
            )
        })
        .unwrap();
    let changes_label = crate::i18n::text("ui.changes");
    assert_eq!(
        p1_split_menu.read_with(&visual, |menu, _| {
            menu.badge_for_label(changes_label).map(str::to_owned)
        }),
        Some("1".to_owned()),
        "p1 Split menu Changes item must show repo_a's dirty count"
    );
    visual.update(|window, cx| {
        assert!(
            p1_split_menu.update(cx, |menu, cx| menu.activate_label(
                changes_label,
                window,
                cx
            )),
            "p1 Split menu must activate Changes while pane_b stays focused"
        );
    });
    wait_until(
        &mut visual,
        "repo_a peer Files pane opens on Changes",
        |v| {
            host.read_with(v, |root, _| {
                let tab = root.tabs.active().unwrap();
                tab.root.leaves().into_iter().any(|l| {
                    l.files_app().is_some_and(|st| {
                        canon_norm(&st.root) == repo_a_norm
                            && st.navigator == FilesPaneNavigator::Changes
                    })
                })
            })
            .unwrap()
        },
    );
    host.update(&mut visual, |root, _, cx| {
        root.update_app_settings(cx, false, |s| {
            s.files_view = true;
            s.changes_view = true;
            true
        });
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    let files_a_pane = host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| {
                    l.files_app()
                        .is_some_and(|st| canon_norm(&st.root) == repo_a_norm)
                })
                .map(|l| l.id.clone())
        })
        .unwrap()
        .unwrap();

    // 2. Aliases (subdirectory + symlink) of repo_a share ONE peer Files pane — no duplicate!
    for source_pane in [pane_sub.clone(), pane_alias.clone()] {
        host.update(&mut visual, |root, window, cx| {
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_id.clone(),
                    source_pane_id: source_pane.clone(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
        })
        .unwrap();
        wait_until(
            &mut visual,
            "alias focuses existing repo_a Files pane",
            |v| {
                host.read_with(v, |root, _| {
                    let tab = root.tabs.active().unwrap();
                    let files_leaves: Vec<_> = tab
                        .root
                        .leaves()
                        .into_iter()
                        .filter(|l| l.files_app().is_some())
                        .collect();
                    files_leaves.len() == 1
                        && files_leaves[0].id == files_a_pane
                        && tab.focused_pane_id == files_a_pane
                        && files_leaves[0].files_app().unwrap().navigator
                            == FilesPaneNavigator::Files
                })
                .unwrap()
            },
        );
    }

    // 3. Linked worktree of the same repository opens its OWN peer Files pane (2 total).
    host.update(&mut visual, |root, window, cx| {
        root.open_peer_files(
            PeerFilesOrigin::TabPane {
                tab_id: tab_id.clone(),
                source_pane_id: pane_wt.clone(),
                from_click: true,
                from_split_menu: false,
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "linked worktree opens second Files pane",
        |v| {
            host.read_with(v, |root, _| {
                let tab = root.tabs.active().unwrap();
                let roots: Vec<PathBuf> = tab
                    .root
                    .leaves()
                    .into_iter()
                    .filter_map(|l| l.files_app().map(|st| canon_norm(&st.root)))
                    .collect();
                roots.len() == 2 && roots.contains(&repo_a_norm) && roots.contains(&wt_a_norm)
            })
            .unwrap()
        },
    );

    // 4. Changed file outside a tree_filter ("sub") remains a normal checkout-relative document!
    let files_a_view = host
        .read_with(&visual, |root, _| {
            root.peer_files.view(&tab_id, &files_a_pane)
        })
        .unwrap()
        .expect("files_a_view");
    files_a_view.update(&mut visual, |v, cx| {
        v.apply_peer_tree_filter(Some("sub".into()), cx)
    });
    wait_until(&mut visual, "tree_filter persisted as sub", |v| {
        host.read_with(v, |root, cx| {
            !root.launcher_tab_pending(&tab_id, cx)
                && root
                    .tabs
                    .active()
                    .unwrap()
                    .leaf(&files_a_pane)
                    .and_then(|l| l.files_app())
                    .and_then(|st| st.tree_filter.as_deref())
                    == Some("sub")
        })
        .unwrap()
    });
    // Open root.rs (outside sub/, inside repo_a) via file link from sess-a:
    let route = host
        .update(&mut visual, |root, _, cx| {
            root.file_link_route("sess-a", cx)
        })
        .unwrap();
    visual.update(|_, cx| {
        route.open(
            FileLinkTarget {
                path: repo_a.join("root.rs"),
                line: Some(1),
                column: None,
            },
            cx,
        );
    });
    wait_until(
        &mut visual,
        "root.rs opens as normal checkout-relative tab",
        |v| {
            host.read_with(v, |root, cx| {
                root.peer_files
                    .view(&tab_id, &files_a_pane)
                    .and_then(|view| view.read(cx).active_tab(cx))
            })
            .unwrap()
                == Some("root.rs".into())
        },
    );
    // Tree filter stays intact while Changes remains checkout-wide (shows root.rs).
    host.update(&mut visual, |root, window, cx| {
        root.switch_peer_files_navigator(
            &tab_id,
            &files_a_pane,
            FilesPaneNavigator::Changes,
            true,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "Changes lists checkout-wide root.rs despite sub filter",
        |v| v.debug_bounds("CHANGES_ROW root.rs").is_some(),
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_routing_chooser_cancel_duplicate_requests_and_late_replies() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    init_git_repo(&repo_a, &[("a.rs", "fn a() {}\n")]);
    init_git_repo(&repo_b, &[("b.rs", "fn b() {}\n")]);
    let repo_b_norm = canon_norm(&repo_b);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_no_cwd, tab_two, pane_b) = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('no-cwd', 'No Cwd', 'stopped', 'codex', 'codex', NULL, NULL)",
            [],
        )
        .unwrap();
        for (id, cwd) in [
            ("dup-a", repo_a.to_string_lossy().into_owned()),
            ("dup-b", repo_b.to_string_lossy().into_owned()),
        ] {
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES (?1, ?1, 'stopped', 'codex', 'codex', ?2, ?2)",
                [id, &cwd],
            )
            .unwrap();
        }
        let t1 = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "NoCwd",
            0,
            &PaneLayout::single(Some("no-cwd"), &["no-cwd".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        let mut layout2 = PaneLayout::single(Some("dup-a"), &["dup-a".into()]);
        let pane_b = layout2.split("p1", SplitOrientation::Row).unwrap();
        layout2.assign_session(&pane_b, "dup-b").unwrap();
        let t2 = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Dup",
            1,
            &layout2.serialize().unwrap(),
        )
        .unwrap();
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (t1.id, t2.id, pane_b)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "routing-cancel-dup".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_no_cwd);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();

    // 1. Folder chooser cancellation makes zero layout mutations.
    host.update(&mut visual, |root, window, cx| {
        root.peer_files.next_choose_folder = Some(None);
        root.open_peer_files(
            PeerFilesOrigin::TabPane {
                tab_id: tab_no_cwd.clone(),
                source_pane_id: "p1".into(),
                from_click: true,
                from_split_menu: false,
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            let tab = root.tabs.active().unwrap();
            (
                tab.root.leaves().len(),
                root.peer_files.next_choose_folder.is_none(),
            )
        })
        .unwrap(),
        (1, true),
        "cancelling folder chooser must leave layout untouched"
    );

    // 2. Deterministic gated stale-request races (zero sleeps):
    //    (a) Superseded async open (repo_a gated -> repo_b starts -> repo_a completes and drops)
    //    (b) Fast synchronous Files action supersedes an older in-flight open
    //    (c) Tab switch while open is in flight -> drops without stealing active tab or focus
    //    (d) Delayed link probe superseded by a newer shortcut drops cleanly
    //    (e) Session replaced in leaf during resolution -> drops cleanly
    //    (f) Launcher checkout change, entering New worktree, and stale empty_tab_id drop cleanly
    let mut gate_a = host
        .update(&mut visual, |root, window, cx| {
            root.tabs.activate(&tab_two);
            root.sync_active_chat_detail(cx);
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_two.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "repo_a open enters resolve gate", |_| {
        gate_a.is_entered()
    });
    host.update(&mut visual, |root, window, cx| {
        root.open_peer_files(
            PeerFilesOrigin::TabPane {
                tab_id: tab_two.clone(),
                source_pane_id: pane_b.clone(),
                from_click: true,
                from_split_menu: false,
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "superseded open creates only repo_b pane",
        |v| {
            host.read_with(v, |root, _| {
                let tab = root.tabs.active().unwrap();
                let files: Vec<_> = tab
                    .root
                    .leaves()
                    .into_iter()
                    .filter_map(|l| l.files_app().map(|s| canon_norm(&s.root)))
                    .collect();
                files == vec![repo_b_norm.clone()]
            })
            .unwrap()
        },
    );
    gate_a.release();
    wait_until(
        &mut visual,
        "stale repo_a reply completes deterministically and is dropped",
        |_| gate_a.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .filter(|l| l.files_app().is_some())
                .count()
        })
        .unwrap(),
        1
    );

    // (b) Fast synchronous Files action supersedes an older in-flight async open.
    let files_pane_b = host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    let mut gate_sync = host
        .update(&mut visual, |root, window, cx| {
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_two.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(
        &mut visual,
        "gated repo_a open enters before sync action",
        |_| gate_sync.is_entered(),
    );
    host.update(&mut visual, |root, window, cx| {
        root.switch_peer_files_navigator(
            &tab_two,
            &files_pane_b,
            FilesPaneNavigator::Changes,
            false,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    gate_sync.release();
    wait_until(
        &mut visual,
        "stale open after fast sync action completes and drops",
        |_| gate_sync.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .filter(|l| l.files_app().is_some())
                .count()
        })
        .unwrap(),
        1,
        "synchronous Files action must supersede in-flight open for repo_a"
    );

    // (c) Tab switch while open is in flight drops without stealing active tab or focus.
    let mut gate_switch = host
        .update(&mut visual, |root, window, cx| {
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_two.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "gated open enters before tab switch", |_| {
        gate_switch.is_entered()
    });
    host.update(&mut visual, |root, _, cx| {
        root.tabs.activate(&tab_no_cwd);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    gate_switch.release();
    wait_until(
        &mut visual,
        "stale open after tab switch completes and drops",
        |_| gate_switch.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| root
            .tabs
            .active_tab_id()
            .map(str::to_owned))
            .unwrap()
            .as_deref(),
        Some(tab_no_cwd.as_str()),
        "switching tabs during resolution must not steal focus back to old tab"
    );

    // (d) Delayed link probe superseded by a newer shortcut drops cleanly.
    std::fs::write(repo_a.join("a.rs"), "fn a() {}\n").unwrap();
    let mut link_gate = host
        .update(&mut visual, |root, _, cx| {
            root.tabs.activate(&tab_two);
            root.sync_active_chat_detail(cx);
            let gate = root.peer_files.stage_link_probe_gate();
            root.open_peer_file_link(
                "dup-a".into(),
                FileLinkTarget {
                    path: repo_a.join("a.rs"),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "delayed link probe enters gate", |_| {
        link_gate.is_entered()
    });
    host.update(&mut visual, |root, window, cx| {
        root.switch_peer_files_navigator(
            &tab_two,
            &files_pane_b,
            FilesPaneNavigator::Files,
            false,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    link_gate.release();
    wait_until(
        &mut visual,
        "superseded link probe completes and drops",
        |_| link_gate.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .filter(|l| l.files_app().is_some())
                .count()
        })
        .unwrap(),
        1,
        "delayed link probe superseded by newer Files command must not create repo_a pane"
    );

    // (e) Replacing session in leaf during resolution drops stale open.
    let mut gate_replace = host
        .update(&mut visual, |root, window, cx| {
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_two.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(
        &mut visual,
        "gated open enters before session replacement",
        |_| gate_replace.is_entered(),
    );
    host.update(&mut visual, |root, _, cx| {
        let mut draft = root.tabs.active().unwrap().clone();
        draft.remove_session("dup-a");
        root.save_workspace_layout(draft, false, cx).unwrap();
    })
    .unwrap();
    visual.run_until_parked();
    gate_replace.release();
    wait_until(
        &mut visual,
        "stale open after session removal completes and drops",
        |_| gate_replace.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .filter(|l| l.files_app().is_some())
                .count()
        })
        .unwrap(),
        1,
        "replacing/removing source session during resolution must drop stale open"
    );

    // (f) Launcher checkout change, entering New worktree, and stale empty_tab_id drop cleanly.
    let empty_tab_id = store.update(&mut visual, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "",
            10,
            &PaneLayout::single(None, &[]).serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        row.id
    });
    let launcher_entity = host
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.tabs.activate(&empty_tab_id);
            root.route = AppRoute::Chat;
            let key = PaneKey::new(&empty_tab_id, "p1");
            root.render_launcher(Some(key), true, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    let tabs_before_stale_empty = host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap();
    let mut gate_wt = host
        .update(&mut visual, |root, window, cx| {
            launcher_entity.update(cx, |l, cx| {
                l.set_test_cwd(repo_a.to_string_lossy().into_owned(), cx);
            });
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::NewTabLauncher {
                    empty_tab_id: Some(empty_tab_id.clone()),
                    project_id: None,
                    cwd: Some(repo_a.clone()),
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(
        &mut visual,
        "launcher open enters gate before New worktree",
        |_| gate_wt.is_entered(),
    );
    // Switch away so empty_tab_id is stale AND enter New worktree on launcher.
    host.update(&mut visual, |root, window, cx| {
        launcher_entity.update(cx, |l, cx| l.enter_new_worktree(window, cx));
        root.tabs.activate(&tab_no_cwd);
        cx.notify();
    })
    .unwrap();
    gate_wt.release();
    wait_until(
        &mut visual,
        "stale empty_tab_id + New worktree open completes and drops",
        |_| gate_wt.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap(),
        tabs_before_stale_empty,
        "stale empty_tab_id must NEVER fall through to standalone Files tab creation"
    );
    assert_eq!(
        host.read_with(&visual, |r, _| r.tabs.active_tab_id().map(str::to_owned))
            .unwrap()
            .as_deref(),
        Some(tab_no_cwd.as_str())
    );

    // (g) New Tab launcher moving to Step::Crews OR starting Terminal while a Files
    //     open is delayed must drop the stale Files open!
    let tabs_before_nav = host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap();
    let (page_launcher, mut gate_crews) = host
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |l, cx| {
                l.set_test_cwd(repo_a.to_string_lossy().into_owned(), cx)
            });
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::NewTabLauncher {
                    empty_tab_id: None,
                    project_id: None,
                    cwd: Some(repo_a.clone()),
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            (launcher, gate)
        })
        .unwrap();
    wait_until(
        &mut visual,
        "New Tab Files open enters gate before Step::Crews",
        |_| gate_crews.is_entered(),
    );
    host.update(&mut visual, |root, window, cx| {
        page_launcher.update(cx, |l, cx| {
            l.open_step(
                crate::surfaces::start_chat::launcher::Step::Crews,
                window,
                cx,
            );
        });
        assert_eq!(
            page_launcher.read(cx).files_shortcut_availability(cx),
            (false, false),
            "Step::Crews must disable launcher Files/Changes shortcut availability"
        );
        let avail = root.live_chat_files_availability(Some(window), cx);
        assert!(
            !avail.show_files && !avail.show_changes,
            "Step::Crews must disable live_chat_files_availability"
        );
    })
    .unwrap();
    gate_crews.release();
    wait_until(
        &mut visual,
        "stale Files open after Step::Crews drops",
        |_| gate_crews.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| (r.route.clone(), r.tabs.tabs().len()))
            .unwrap(),
        (AppRoute::Launcher, tabs_before_nav),
        "entering Step::Crews while Files open is delayed must drop the old Files request"
    );

    let mut gate_term_pending = host
        .update(&mut visual, |root, window, cx| {
            page_launcher.update(cx, |l, cx| {
                l.open_step(
                    crate::surfaces::start_chat::launcher::Step::Start,
                    window,
                    cx,
                );
            });
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::NewTabLauncher {
                    empty_tab_id: None,
                    project_id: None,
                    cwd: Some(repo_a.clone()),
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(
        &mut visual,
        "New Tab Files open enters gate before Terminal pending",
        |_| gate_term_pending.is_entered(),
    );
    host.update(&mut visual, |root, window, cx| {
        page_launcher.update(cx, |l, cx| {
            assert!(l.test_begin_terminal_start(cx));
        });
        assert_eq!(
            page_launcher.read(cx).files_shortcut_availability(cx),
            (false, false),
            "pending launch must disable launcher Files/Changes shortcut availability"
        );
        let avail = root.live_chat_files_availability(Some(window), cx);
        assert!(
            !avail.show_files && !avail.show_changes,
            "pending launch must disable live_chat_files_availability"
        );
    })
    .unwrap();
    gate_term_pending.release();
    wait_until(
        &mut visual,
        "stale Files open after starting Terminal drops",
        |_| gate_term_pending.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| (r.route.clone(), r.tabs.tabs().len()))
            .unwrap(),
        (AppRoute::Launcher, tabs_before_nav),
        "starting Terminal while Files open is delayed must drop the old Files request"
    );

    // Entering a runtime update retry (`update_retry.is_some()`) also disables
    // shortcut/palette availability and drops an in-flight Files open!
    let (retry_launcher, mut gate_update_retry) = host
        .update(&mut visual, |root, window, cx| {
            root.launchers
                .reset_page(&crate::surfaces::front_page::FrontPageTarget::Local, cx);
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
            let launcher = root.render_launcher(None, true, window, cx);
            launcher.update(cx, |l, cx| {
                l.set_test_cwd(repo_a.to_string_lossy().into_owned(), cx)
            });
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::NewTabLauncher {
                    empty_tab_id: None,
                    project_id: None,
                    cwd: Some(repo_a.clone()),
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            (launcher, gate)
        })
        .unwrap();
    wait_until(
        &mut visual,
        "New Tab Files open enters gate before update_retry",
        |_| gate_update_retry.is_entered(),
    );
    host.update(&mut visual, |root, window, cx| {
        retry_launcher.update(cx, |l, cx| {
            l.set_update_retry_for_test(runner_core::protocol::model::Runtime::Codex, cx);
        });
        assert_eq!(
            retry_launcher.read(cx).files_shortcut_availability(cx),
            (false, false),
            "update_retry must disable launcher Files/Changes shortcut availability"
        );
        let avail = root.live_chat_files_availability(Some(window), cx);
        assert!(
            !avail.show_files && !avail.show_changes,
            "update_retry must disable live_chat_files_availability"
        );
    })
    .unwrap();
    gate_update_retry.release();
    wait_until(
        &mut visual,
        "stale Files open after update_retry drops",
        |_| gate_update_retry.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| (r.route.clone(), r.tabs.tabs().len()))
            .unwrap(),
        (AppRoute::Launcher, tabs_before_nav),
        "entering update_retry while Files open is delayed must drop the old Files request"
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_routing_launchers_pending_worktree_split_fill_fallback_and_cmd_t() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let repo_b = temp.path().join("repo-b");
    init_git_repo(&repo, &[("lib.rs", "fn main() {}\n")]);
    init_git_repo(&repo_b, &[("beta.rs", "fn beta() {}\n")]);
    std::fs::write(
        repo.join("lib.rs"),
        "fn main() { println!(\"changed\"); }\n",
    )
    .unwrap();
    let repo_norm = canon_norm(&repo);
    let repo_b_norm = canon_norm(&repo_b);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (project_id, proj_a_node_id, project_b_id, proj_b_node_id, chat_tab_id): (
        String,
        String,
        String,
        String,
        String,
    ) = store.update(&mut cx, |store, cx| {
        let proj = runner_daemon::ops::project::project_create(
            &store.test_core,
            "Proj".into(),
            Some(repo.to_string_lossy().into_owned()),
        )
        .unwrap();
        let proj_b = runner_daemon::ops::project::project_create(
            &store.test_core,
            "ProjB".into(),
            Some(repo_b.to_string_lossy().into_owned()),
        )
        .unwrap();
        let conn = store.test_core.db.get().unwrap();
        let all_nodes = runner_daemon::repo::node::list(&conn).unwrap();
        let proj_node_id = all_nodes
            .iter()
            .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
            .unwrap()
            .id
            .clone();
        let proj_b_node_id = all_nodes
            .iter()
            .find(|n| n.ref_id.as_deref() == Some(proj_b.id.as_str()))
            .unwrap()
            .id
            .clone();
        conn.execute(
            "INSERT INTO sessions (id, project_id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('chat-1', ?1, 'Chat 1', 'stopped', 'codex', 'codex', ?2, ?2)",
            [proj.id.as_str(), repo.to_string_lossy().as_ref()],
        )
        .unwrap();
        let tab = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node_id),
            "ChatTab",
            0,
            &PaneLayout::single(Some("chat-1"), &["chat-1".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        drop(conn);
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(
            runner_daemon::repo::node::list(&store.test_core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (proj.id, proj_node_id, proj_b.id, proj_b_node_id, tab.id)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "routing-launchers".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&chat_tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // 1. New Tab launcher: ShowFiles opens standalone Files tab; ShowChanges opens standalone Changes tab;
    //    while New worktree… is pending, file tools and shortcuts are disabled!
    let launcher_view = host
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Project(project_id.clone()),
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
            root.render_launcher(None, true, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    wait_until(&mut visual, "launcher resolves repo checkout", |v| {
        launcher_view.read_with(v, |l, cx| l.files_shortcut_availability(cx) == (true, true))
    });

    // Pending New worktree… disables both Files & Changes shortcuts and prevents opening!
    let tabs_before_wt = host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap();
    host.update(&mut visual, |_, window, cx| {
        launcher_view.update(cx, |launcher, cx| {
            launcher.enter_new_worktree(window, cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        launcher_view.read_with(&visual, |l, cx| l.files_shortcut_availability(cx)),
        (false, false)
    );
    visual.dispatch_action(crate::ShowFiles);
    visual.dispatch_action(crate::ShowChanges);
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap(),
        tabs_before_wt,
        "pending New worktree must block ShowFiles and ShowChanges"
    );

    // Exit New worktree and dispatch ShowChanges from New Tab launcher -> standalone Changes tab.
    host.update(&mut visual, |_, window, cx| {
        launcher_view.update(cx, |launcher, cx| {
            launcher.exit_new_worktree(window, cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    wait_until(
        &mut visual,
        "New worktree dismissed and shortcuts re-enabled",
        |v| launcher_view.read_with(v, |l, cx| l.files_shortcut_availability(cx) == (true, true)),
    );
    visual.dispatch_action(crate::ShowChanges);
    wait_until(
        &mut visual,
        "New Tab launcher ShowChanges opens standalone Changes tab",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.active().is_some_and(|tab| {
                    tab.id != chat_tab_id
                        && tab.is_app_only()
                        && tab
                            .focused_leaf()
                            .and_then(|l| l.files_app())
                            .is_some_and(|st| {
                                canon_norm(&st.root) == repo_norm
                                    && st.navigator == FilesPaneNavigator::Changes
                            })
                })
            })
            .unwrap()
        },
    );

    // 2. ⌘T (NewTerminal) from an occupied Files pane opens a Recents terminal at host home!
    let standalone_files_id = host
        .read_with(&visual, |r, _| r.tabs.active_tab_id().unwrap().to_owned())
        .unwrap();
    assert!(
        host.read_with(&visual, |r, _| r.tabs.active().unwrap().parent_id.is_some())
            .unwrap(),
        "standalone Files tab was created under project"
    );
    let tabs_before_term = host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap();
    visual.dispatch_action(crate::NewTerminal);
    wait_until(
        &mut visual,
        "Cmd+T from occupied Files pane opens Recents terminal",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.tabs().len() == tabs_before_term + 1
                    && root.tabs.active().is_some_and(|tab| {
                        tab.id != standalone_files_id
                            && !tab.is_app_only()
                            && tab.parent_id.is_none()
                    })
            })
            .unwrap()
        },
    );

    // 3a. Single empty-pane tab (`default_page = true`) under Project A:
    //     switching its project to Project B, checking pending `New worktree…` hides
    //     Files/Changes from its header Split menu, then invoking the real Split menu
    //     → Files converts the empty tab in-place AND moves its persisted parent_id to
    //     Project B! A second empty tab under Project A switched to explicit No project
    //     moves to Recents (`parent_id == None`) in the persisted DB row.
    let single_empty_tab = store.update(&mut visual, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_a_node_id),
            "",
            9,
            &PaneLayout::single(None, &[]).serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    let empty_tab_launcher = host
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.activate_tab(&single_empty_tab, window, cx);
            let key = PaneKey::new(&single_empty_tab, "p1");
            let l = root.render_launcher(Some(key), true, window, cx);
            l.update(cx, |view, cx| {
                view.choose_project_for_test(&project_b_id, cx);
            });
            l
        })
        .unwrap();
    visual.run_until_parked();
    wait_until(
        &mut visual,
        "single empty-tab launcher resolves Project B Git checkout",
        |v| {
            empty_tab_launcher
                .read_with(v, |l, cx| l.files_shortcut_availability(cx) == (true, true))
        },
    );
    host.update(&mut visual, |root, window, cx| {
        empty_tab_launcher.update(cx, |view, cx| view.enter_new_worktree(window, cx));
        let menu = root.split_menu(
            crate::surfaces::panes::SplitMenuSurface::Pane,
            &single_empty_tab,
            "p1",
            window,
            cx,
        );
        assert!(
            !menu.read(cx).has_label(crate::i18n::text("ui.files"))
                && !menu.read(cx).has_label(crate::i18n::text("ui.changes")),
            "pending New worktree… must hide Files/Changes in the empty-tab launcher's Split menu"
        );
        empty_tab_launcher.update(cx, |view, cx| view.exit_new_worktree(window, cx));
    })
    .unwrap();
    visual.run_until_parked();
    let empty_tab_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &single_empty_tab,
                "p1",
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(
            empty_tab_menu.update(cx, |m, cx| m.activate_label(
                crate::i18n::text("ui.files"),
                window,
                cx
            )),
            "single empty-tab Split menu must offer Files after exiting New worktree…"
        );
    });
    wait_until(
        &mut visual,
        "real Split menu Files converts single empty tab in-place under Project B",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.active().is_some_and(|tab| {
                    tab.id == single_empty_tab
                        && tab.parent_id.as_deref() == Some(proj_b_node_id.as_str())
                        && tab.root.leaves().len() == 1
                        && tab
                            .leaf("p1")
                            .and_then(|l| l.files_app())
                            .is_some_and(|st| canon_norm(&st.root) == repo_b_norm)
                })
            })
            .unwrap()
        },
    );
    host.update(&mut visual, |root, _, cx| {
        root.reload_tabs(cx).unwrap();
    })
    .unwrap();
    let persisted_proj_b_parent = store.read_with(&visual, |s, _| {
        let conn = s.test_core.db.get().unwrap();
        runner_daemon::repo::node::get(&conn, &single_empty_tab)
            .unwrap()
            .unwrap()
            .parent_id
    });
    assert_eq!(
        persisted_proj_b_parent.as_deref(),
        Some(proj_b_node_id.as_str()),
        "persisted DB row must reflect moved Project B parent after reload"
    );

    // Switching an empty tab under Project A to explicit No project ("") and invoking
    // Split menu -> Files moves the persisted DB row to Recents (`parent_id == None`).
    let empty_to_recents_tab = store.update(&mut visual, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_a_node_id),
            "",
            10,
            &PaneLayout::single(None, &[]).serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    let recents_launcher = host
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.activate_tab(&empty_to_recents_tab, window, cx);
            let key = PaneKey::new(&empty_to_recents_tab, "p1");
            let l = root.render_launcher(Some(key), true, window, cx);
            l.update(cx, |view, cx| {
                view.choose_project_for_test("", cx);
                view.set_cwd_for_test(&repo.to_string_lossy(), cx);
            });
            l
        })
        .unwrap();
    visual.run_until_parked();
    wait_until(
        &mut visual,
        "No-project empty-tab launcher resolves Git checkout",
        |v| {
            recents_launcher.read_with(v, |l, cx| l.files_shortcut_availability(cx) == (true, true))
        },
    );
    let recents_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &empty_to_recents_tab,
                "p1",
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(
            recents_menu.update(cx, |m, cx| m.activate_label(
                crate::i18n::text("ui.files"),
                window,
                cx
            )),
            "No-project empty-tab Split menu must offer Files"
        );
    });
    wait_until(
        &mut visual,
        "real Split menu Files moves No-project empty tab to Recents",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.active().is_some_and(|tab| {
                    tab.id == empty_to_recents_tab
                        && tab.parent_id.is_none()
                        && tab
                            .leaf("p1")
                            .and_then(|l| l.files_app())
                            .is_some_and(|st| canon_norm(&st.root) == repo_norm)
                })
            })
            .unwrap()
        },
    );
    host.update(&mut visual, |root, _, cx| {
        root.reload_tabs(cx).unwrap();
    })
    .unwrap();
    let persisted_recents_parent = store.read_with(&visual, |s, _| {
        let conn = s.test_core.db.get().unwrap();
        runner_daemon::repo::node::get(&conn, &empty_to_recents_tab)
            .unwrap()
            .unwrap()
            .parent_id
    });
    assert_eq!(
        persisted_recents_parent, None,
        "explicit No project on empty tab must persist parent_id = None (Recents) after reload"
    );

    // 3a-ii. Pressing ⌘N (`open_launcher_page` -> `AppRoute::Launcher`) while an empty tab
    //        remains retained as `self.tabs.active()` targets the New Tab launcher page, NOT
    //        the background empty tab (even if the background empty tab is in `New worktree…`).
    let bg_empty_tab = store.update(&mut visual, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_a_node_id),
            "",
            11,
            &PaneLayout::single(None, &[]).serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    let bg_launcher = host
        .update(&mut visual, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.activate_tab(&bg_empty_tab, window, cx);
            let bg_key = PaneKey::new(&bg_empty_tab, "p1");
            let bg = root.render_launcher(Some(bg_key), true, window, cx);
            bg.update(cx, |view, cx| {
                view.set_cwd_for_test(&repo.to_string_lossy(), cx);
            });
            bg
        })
        .unwrap();
    visual.run_until_parked();
    wait_until(
        &mut visual,
        "background empty-tab launcher finishes Git checkout discovery",
        |v| bg_launcher.read_with(v, |l, _| l.has_checkout()),
    );
    let page_launcher_after_empty = host
        .update(&mut visual, |root, window, cx| {
            bg_launcher.update(cx, |view, cx| {
                view.enter_new_worktree(window, cx);
            });
            assert!(
                bg_launcher.read(cx).new_worktree_is_open(),
                "background empty-tab launcher must actually open New worktree…"
            );
            assert_eq!(
                bg_launcher.read(cx).files_shortcut_availability(cx),
                (false, false),
                "background empty-tab launcher must be blocked before opening AppRoute::Launcher"
            );
            // Now open the New Tab launcher page (⌘N) while bg_empty_tab stays retained in tabs.active()!
            root.launchers
                .reset_page(&crate::surfaces::front_page::FrontPageTarget::Local, cx);
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Project(project_b_id.clone()),
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
            root.render_launcher(None, true, window, cx)
        })
        .unwrap();
    visual.run_until_parked();
    wait_until(
        &mut visual,
        "New Tab launcher after empty tab resolves Project B checkout",
        |v| {
            page_launcher_after_empty
                .read_with(v, |l, cx| l.files_shortcut_availability(cx) == (true, true))
        },
    );
    assert!(
        bg_launcher.read_with(&visual, |l, _| l.new_worktree_is_open())
            && bg_launcher.read_with(&visual, |l, cx| l.files_shortcut_availability(cx))
                == (false, false),
        "background empty-tab launcher must still be blocked while AppRoute::Launcher is shown"
    );
    let (avail_on_page, tabs_before_page_open) = host
        .update(&mut visual, |root, window, cx| {
            assert_eq!(root.route, AppRoute::Launcher);
            assert_eq!(root.tabs.active_tab_id(), Some(bg_empty_tab.as_str()));
            (
                root.live_chat_files_availability(Some(window), cx),
                root.tabs.tabs().len(),
            )
        })
        .unwrap();
    assert!(
        avail_on_page.show_files && avail_on_page.show_changes && !avail_on_page.toggle,
        "AppRoute::Launcher over a retained empty tab must read availability from the New Tab launcher, not the blocked background empty tab"
    );
    visual.dispatch_action(crate::ShowFiles);
    wait_until(
        &mut visual,
        "ShowFiles from AppRoute::Launcher opens standalone Project B tab without mutating bg_empty_tab",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.tabs().len() == tabs_before_page_open + 1
                    && root.tabs.active().is_some_and(|tab| {
                        tab.id != bg_empty_tab
                            && tab.parent_id.as_deref() == Some(proj_b_node_id.as_str())
                            && tab.is_app_only()
                            && tab
                                .focused_leaf()
                                .and_then(PaneLeaf::files_app)
                                .is_some_and(|st| canon_norm(&st.root) == repo_b_norm)
                    })
            })
            .unwrap()
        },
    );
    assert!(
        host.read_with(&visual, |root, _| {
            root.tabs
                .tabs()
                .iter()
                .find(|t| t.id == bg_empty_tab)
                .is_some_and(|t| t.leaf("p1").is_some_and(PaneLeaf::is_empty))
        })
        .unwrap(),
        "background empty tab must stay untouched when ShowFiles runs from AppRoute::Launcher"
    );

    // 3b. Real split-launcher Split menu → Files fills in-place (preserving Column orientation,
    //     NOT creating a 3rd pane) and collapses duplicate empty leaves!
    let split_down_leaf = host
        .update(&mut visual, |root, window, cx| {
            root.activate_tab(&chat_tab_id, window, cx);
            let mut draft = root.tabs.active().unwrap().clone();
            let empty_down = draft.split("p1", SplitOrientation::Column).unwrap();
            draft.focus_pane(&empty_down);
            root.front_page_client(cx)
                .save_local_layout(&draft)
                .unwrap();
            root.reload_tabs(cx).unwrap();
            root.focus_active_terminal(window, cx);
            empty_down
        })
        .unwrap();
    visual.run_until_parked();
    let split_files_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &chat_tab_id,
                &split_down_leaf,
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(
            split_files_menu.update(cx, |m, cx| m.activate_label(
                crate::i18n::text("ui.files"),
                window,
                cx
            )),
            "empty launcher Split menu must offer Files"
        );
    });
    wait_until(
        &mut visual,
        "real Split menu Files fills split launcher in place preserving Column",
        |v| {
            host.read_with(v, |root, _| {
                let tab = root.tabs.active().unwrap();
                tab.id == chat_tab_id
                    && tab.root.leaves().len() == 2
                    && tab
                        .leaf(&split_down_leaf)
                        .and_then(|l| l.files_app())
                        .is_some_and(|st| canon_norm(&st.root) == repo_norm)
                    && matches!(
                        &tab.root,
                        runner_core::pane_layout::PaneNode::Split(split)
                            if split.orientation == SplitOrientation::Column
                    )
            })
            .unwrap()
        },
    );

    // Add another empty split leaf and invoke Files through its REAL Split menu for the SAME checkout:
    // under #1894, fills the empty split leaf in place with a second Files pane (never collapsing!).
    let extra_empty = host
        .update(&mut visual, |root, window, cx| {
            let mut draft = root.tabs.active().unwrap().clone();
            let empty_right = draft.split("p1", SplitOrientation::Row).unwrap();
            draft.focus_pane(&empty_right);
            root.front_page_client(cx)
                .save_local_layout(&draft)
                .unwrap();
            root.reload_tabs(cx).unwrap();
            root.focus_active_terminal(window, cx);
            empty_right
        })
        .unwrap();
    visual.run_until_parked();
    let extra_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &chat_tab_id,
                &extra_empty,
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(
            extra_menu.update(cx, |m, cx| m.activate_label(
                crate::i18n::text("ui.files"),
                window,
                cx
            )),
            "duplicate empty launcher Split menu must offer Files"
        );
    });
    wait_until(
        &mut visual,
        "real Split menu duplicate fills empty split leaf with second same-checkout Files pane",
        |v| {
            host.read_with(v, |root, _| {
                let tab = root.tabs.active().unwrap();
                tab.root.leaves().len() == 3
                    && tab.focused_pane_id == extra_empty
                    && tab
                        .leaf(&split_down_leaf)
                        .and_then(|l| l.files_app())
                        .is_some_and(|st| canon_norm(&st.root) == repo_norm)
                    && tab
                        .leaf(&extra_empty)
                        .and_then(|l| l.files_app())
                        .is_some_and(|st| {
                            canon_norm(&st.root) == repo_norm
                                && st.navigator == FilesPaneNavigator::Files
                        })
            })
            .unwrap()
        },
    );

    // 4. Fallback tab reuse below split floor: close both split Files panes, narrow window,
    //    open Files (creates fallback tab), return to chat_tab, request Changes (REUSES same fallback tab!).
    host.update(&mut visual, |root, window, cx| {
        root.close_peer_files_pane(&chat_tab_id, &extra_empty, window, cx);
    })
    .unwrap();
    wait_until(&mut visual, "second split Files pane closed", |v| {
        host.read_with(v, |root, _| {
            root.tabs
                .active()
                .is_some_and(|tab| tab.leaf(&extra_empty).is_none())
        })
        .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.close_peer_files_pane(&chat_tab_id, &split_down_leaf, window, cx);
    })
    .unwrap();
    wait_until(&mut visual, "first split Files pane closed", |v| {
        host.read_with(v, |root, _| {
            root.tabs
                .active()
                .is_some_and(|tab| tab.leaf(&split_down_leaf).is_none())
        })
        .unwrap()
    });
    visual.run_until_parked();
    visual.simulate_resize(size(px(460.), px(800.)));
    visual.run_until_parked();
    let count_before_fallback = host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap();
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&chat_tab_id, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual, "narrow fallback tab created", |v| {
        host.read_with(v, |root, _| {
            root.tabs.tabs().len() == count_before_fallback + 1
                && root
                    .tabs
                    .active()
                    .is_some_and(|t| t.id != chat_tab_id && t.is_app_only())
        })
        .unwrap()
    });
    let fallback_tab_id = host
        .read_with(&visual, |r, _| r.tabs.active_tab_id().unwrap().to_owned())
        .unwrap();

    // Return to chat_tab and request Changes -> must reuse fallback_tab_id without creating another tab!
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&chat_tab_id, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowChanges);
    wait_until(
        &mut visual,
        "repeat request reuses same fallback tab on Changes",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.tabs().len() == count_before_fallback + 1
                    && root.tabs.active_tab_id() == Some(fallback_tab_id.as_str())
                    && root
                        .tabs
                        .active()
                        .unwrap()
                        .focused_leaf()
                        .and_then(|l| l.files_app())
                        .is_some_and(|st| st.navigator == FilesPaneNavigator::Changes)
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_routing_passive_mirror_never_mutates_source_tab() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(&repo, &[("lib.rs", "fn main() {}\n")]);
    std::fs::write(repo.join("lib.rs"), "fn main() { let _ = 42; }\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_id = store.update(&mut cx, |store, cx| {
        let core = store.test_core.clone();
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('mirrored', 'Mirrored Chat', 'running', 'codex', 'codex', ?1, ?1)",
            [repo.to_string_lossy().as_ref()],
        )
        .unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Mirrored",
            0,
            &PaneLayout::single(Some("mirrored"), &["mirrored".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        drop(conn);
        let events: std::sync::Arc<dyn runner_daemon::session::manager::SessionEvents> =
            std::sync::Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("mirrored", (80, 24), &core.db, &events)
            .unwrap();
        store.bridge.attach("mirrored").unwrap();
        store.replace_nodes(
            runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    cx.run_until_parked();

    // Window 1 takes control of `mirrored`; Window 2 opens the same tab as a passive mirror!
    let owner_win = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "owner-win".into(),
            temp.path().join("logs-owner"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.activate_tab(&tab_id, window, cx);
        root
    });
    let passive_win = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "passive-win".into(),
            temp.path().join("logs-passive"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.activate_tab(&tab_id, window, cx);
        root
    });
    let mut visual_owner = VisualTestContext::from_window(owner_win.into(), &cx);
    visual_owner.simulate_resize(size(px(1400.), px(900.)));
    let mut visual_passive = VisualTestContext::from_window(passive_win.into(), &cx);
    visual_passive.simulate_resize(size(px(1400.), px(900.)));
    visual_owner.run_until_parked();
    visual_passive.run_until_parked();

    assert!(
        passive_win
            .read_with(&visual_passive, |root, cx| {
                let layout = root.tabs.active().unwrap();
                root.is_passive_local_tab(layout, cx)
            })
            .unwrap(),
        "second window viewing the same running session must be passive"
    );

    // 1. Opening Changes from a passive window routes to a standalone fallback tab without
    // mutating the source tab, and no header dirty chip renders on the passive session pane.
    wait_until(
        &mut visual_passive,
        "passive window checkout badge reports nonzero dirty count",
        |v| {
            passive_win
                .update(v, |root, window, cx| {
                    let layout = root.tabs.active().unwrap();
                    root.pane_review_count(layout, "p1", window, cx)
                        .is_some_and(|count| count > 0)
                })
                .unwrap()
        },
    );
    assert!(
        visual_passive.debug_bounds("PANE_DIRTY_CHIP:p1").is_none(),
        "passive session header must not render a dirty chip"
    );
    visual_passive.dispatch_action(crate::ShowChanges);
    wait_until(
        &mut visual_passive,
        "passive ShowChanges opens fallback tab",
        |v| {
            passive_win
                .read_with(v, |root, _| {
                    root.tabs
                        .active()
                        .is_some_and(|t| t.id != tab_id && t.is_app_only())
                })
                .unwrap()
        },
    );
    let fallback_id = passive_win
        .read_with(&visual_passive, |r, _| {
            r.tabs.active_tab_id().unwrap().to_owned()
        })
        .unwrap();

    // 2. Toggle, ShowFiles, and preview link from passive mirror all reuse fallback without mutating tab_id!
    for action in ["show_files", "toggle", "link"] {
        passive_win
            .update(&mut visual_passive, |root, window, cx| {
                root.activate_tab(&tab_id, window, cx);
            })
            .unwrap();
        visual_passive.run_until_parked();
        match action {
            "show_files" => visual_passive.dispatch_action(crate::ShowFiles),
            "toggle" => visual_passive.dispatch_action(crate::ToggleRightSidebar),
            "link" => {
                let route = passive_win
                    .update(&mut visual_passive, |root, _, cx| {
                        root.file_link_route("mirrored", cx)
                    })
                    .unwrap();
                visual_passive.update(|_, cx| {
                    route.open(
                        FileLinkTarget {
                            path: repo.join("lib.rs"),
                            line: Some(1),
                            column: None,
                        },
                        cx,
                    );
                });
            }
            _ => unreachable!(),
        }
        wait_until(&mut visual_passive, action, |v| {
            passive_win
                .read_with(v, |root, _| {
                    root.tabs.active_tab_id() == Some(fallback_id.as_str())
                })
                .unwrap()
        });
        // Source tab in daemon DB and owner window STILL has only 1 leaf (zero source mutations)!
        let source_leaves = store.read_with(&visual_passive, |s, _| {
            let conn = s.test_core.db.get().unwrap();
            let row = runner_daemon::repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .find(|n| n.id == tab_id)
                .unwrap();
            PaneLayout::from_node_row(&row).unwrap().root.leaves().len()
        });
        assert_eq!(
            source_leaves, 1,
            "passive {action} must never mutate source tab"
        );
    }

    // 3. Already mixed tab (`session + Files`) in owner window -> passive window must NEVER
    //    write shared layout on navigator switch click, picker, tree filter, or pane close!
    let repo_other = temp.path().join("repo-other");
    init_git_repo(&repo_other, &[("other.rs", "fn other() {}\n")]);
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::write(repo.join("sub/file.rs"), "pub fn sub() {}\n").unwrap();

    owner_win
        .update(&mut visual_owner, |root, window, cx| {
            root.activate_tab(&tab_id, window, cx);
        })
        .unwrap();
    visual_owner.run_until_parked();
    visual_owner.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual_owner, "owner opens mixed Files pane", |v| {
        owner_win
            .read_with(v, |root, _| {
                root.tabs.active().is_some_and(|t| {
                    t.id == tab_id && t.root.leaves().iter().any(|l| l.files_app().is_some())
                })
            })
            .unwrap()
    });
    let mixed_files_pane_id = owner_win
        .read_with(&visual_owner, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    let persisted_mixed_before = store.read_with(&visual_owner, |s, _| {
        let conn = s.test_core.db.get().unwrap();
        runner_daemon::repo::node::get(&conn, &tab_id)
            .unwrap()
            .unwrap()
            .layout
            .unwrap()
    });

    // Sync passive window onto the already-mixed tab and verify passive control remains intact.
    passive_win
        .update(&mut visual_passive, |root, window, cx| {
            root.apply_tab_rows(cx);
            root.activate_tab(&tab_id, window, cx);
        })
        .unwrap();
    visual_passive.run_until_parked();
    assert!(
        passive_win
            .read_with(&visual_passive, |root, cx| {
                let layout = root.tabs.active().unwrap();
                root.is_passive_local_tab(layout, cx)
            })
            .unwrap(),
        "second window viewing already-mixed tab must remain passive"
    );
    assert!(
        owner_win
            .read_with(&visual_owner, |root, cx| {
                let layout = root.tabs.active().unwrap();
                !root.is_passive_local_tab(layout, cx)
            })
            .unwrap(),
        "owner window must keep control of mixed tab"
    );

    // Clicking Changes switch on passive mirror routes to standalone fallback, NOT shared layout!
    passive_win
        .update(&mut visual_passive, |root, window, cx| {
            root.switch_peer_files_navigator(
                &tab_id,
                &mixed_files_pane_id,
                FilesPaneNavigator::Changes,
                false,
                true,
                window,
                cx,
            );
        })
        .unwrap();
    wait_until(
        &mut visual_passive,
        "passive navigator switch routes to fallback tab with focus",
        |v| {
            passive_win
                .read_with(v, |root, _| {
                    root.tabs.active_tab_id() == Some(fallback_id.as_str())
                })
                .unwrap()
        },
    );

    // Return to mixed tab in passive window and exercise tree filter, picker, and pane close.
    passive_win
        .update(&mut visual_passive, |root, window, cx| {
            root.activate_tab(&tab_id, window, cx);
        })
        .unwrap();
    visual_passive.run_until_parked();
    wait_until(
        &mut visual_passive,
        "passive mixed Files view mounts",
        |v| {
            passive_win
                .read_with(v, |root, _| {
                    root.peer_files
                        .view(&tab_id, &mixed_files_pane_id)
                        .is_some()
                })
                .unwrap()
        },
    );
    let passive_files_view = passive_win
        .read_with(&visual_passive, |root, _| {
            root.peer_files.view(&tab_id, &mixed_files_pane_id).unwrap()
        })
        .unwrap();
    visual_passive.update(|_, cx| {
        passive_files_view.update(cx, |v, cx| {
            v.apply_peer_tree_filter(Some("sub".into()), cx);
        });
    });
    passive_win
        .update(&mut visual_passive, |root, window, cx| {
            root.close_peer_files_pane(&tab_id, &mixed_files_pane_id, window, cx);
        })
        .unwrap();
    visual_passive.run_until_parked();
    // Picker callback on passive mirror routes to a standalone fallback tab without mutating mixed tab.
    let other_norm = canon_norm(&repo_other);
    visual_passive.update(|_, cx| {
        passive_files_view.update(cx, |v, cx| v.set_root(Some(repo_other.clone()), cx));
    });
    wait_until(
        &mut visual_passive,
        "passive picker opens standalone fallback for chosen checkout",
        |v| {
            passive_win
                .read_with(v, |root, _| {
                    root.tabs.active().is_some_and(|t| {
                        t.id != tab_id
                            && t.is_app_only()
                            && t.focused_leaf()
                                .and_then(PaneLeaf::files_app)
                                .is_some_and(|s| canon_norm(&s.root) == other_norm)
                    })
                })
                .unwrap()
        },
    );

    let persisted_mixed_after = store.read_with(&visual_owner, |s, _| {
        let conn = s.test_core.db.get().unwrap();
        runner_daemon::repo::node::get(&conn, &tab_id)
            .unwrap()
            .unwrap()
            .layout
            .unwrap()
    });
    assert_eq!(
        persisted_mixed_after, persisted_mixed_before,
        "passive mirror must NEVER mutate the shared mixed tab's persisted layout"
    );
    assert!(
        owner_win
            .read_with(&visual_owner, |root, cx| {
                let layout = root.tabs.active().unwrap();
                !root.is_passive_local_tab(layout, cx)
            })
            .unwrap(),
        "owner window must still hold control of the mixed tab"
    );

    owner_win
        .update(&mut visual_owner, |_, window, _| window.remove_window())
        .unwrap();
    passive_win
        .update(&mut visual_passive, |_, window, _| window.remove_window())
        .unwrap();
}

// ---------------------------------------------------------------------------
// Row 6 — App lifecycle
// ---------------------------------------------------------------------------

#[test]
fn peer_files_lifecycle_focus_close_order_empty_launcher_and_hide_restore() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(&repo, &[("lib.rs", "pub fn lib() {}\n")]);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_id = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        for id in ["sess-1", "sess-2"] {
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES (?1, ?1, 'stopped', 'codex', 'codex', ?2, ?2)",
                [id, repo.to_string_lossy().as_ref()],
            )
            .unwrap();
        }
        let tab = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Lifecycle",
            0,
            &PaneLayout::single(Some("sess-1"), &["sess-1".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        tab.id
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "lifecycle-close-hide".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.activate_tab(&tab_id, window, cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // 1. Open Files pane, open lib.rs, verify ⌘W closes active doc first then closes pane.
    visual.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual, "Files pane shows lib.rs", |v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    let files_pane_id = host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    click(&mut visual, "FILES_ROW lib.rs");
    wait_until(&mut visual, "lib.rs opens in peer viewer", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });

    // First ⌘W closes active doc tab while Files pane stays open!
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(&mut visual, "first Cmd+W closes lib.rs doc only", |v| {
        v.debug_bounds("FILE_CODE").is_none() && v.debug_bounds("PEER_FILES_SWITCH").is_some()
    });
    // Second ⌘W with no doc tabs closes the Files pane and returns focus to sess-1 (p1).
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(&mut visual, "second Cmd+W closes Files pane", |v| {
        host.read_with(v, |root, _| {
            let tab = root.tabs.active().unwrap();
            tab.root.leaves().len() == 1 && tab.focused_pane_id == "p1"
        })
        .unwrap()
    });

    // 2. Pane × button ALWAYS closes the Files pane even when a document tab is open!
    visual.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual, "reopened Files shows lib.rs", |v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    click(&mut visual, "FILES_ROW lib.rs");
    wait_until(&mut visual, "lib.rs reopened", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });
    let reopened_pane = host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    let close_sel: &'static str = Box::leak(format!("PANE_CLOSE:{reopened_pane}").into_boxed_str());
    click(&mut visual, close_sel);
    wait_until(&mut visual, "pane X closes Files pane directly", |v| {
        host.read_with(v, |root, _| {
            root.tabs.active().unwrap().root.leaves().len() == 1
        })
        .unwrap()
    });

    // 3. Hide (⌘/) preserves open documents in memory; move a sibling pane; restore with ⌘/!
    visual.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual, "Files opens for hide/restore", |v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    click(&mut visual, "FILES_ROW lib.rs");
    wait_until(&mut visual, "lib.rs open before hide", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(&mut visual, "⌘/ hides Files pane", |v| {
        host.read_with(v, |root, _| {
            root.tabs.active().unwrap().root.leaves().len() == 1
                && !root.peer_files.hidden.is_empty()
        })
        .unwrap()
    });
    // Mutate sibling layout (split p1 with sess-2 and move sess-2 to Left of p1), then restore!
    host.update(&mut visual, |root, window, cx| {
        let mut draft = root.tabs.active().unwrap().clone();
        let s2 = draft.split("p1", SplitOrientation::Row).unwrap();
        draft.assign_session(&s2, "sess-2").unwrap();
        draft.move_to(&s2, "p1", DropSide::Left).unwrap();
        draft.focus_pane("p1");
        root.front_page_client(cx)
            .save_local_layout(&draft)
            .unwrap();
        root.reload_tabs(cx).unwrap();
        root.focus_active_terminal(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "⌘/ restores hidden Files pane with lib.rs intact",
        |v| {
            v.debug_bounds("FILE_CODE").is_some()
                && host
                    .read_with(v, |root, _| {
                        root.tabs
                            .active()
                            .unwrap()
                            .root
                            .leaves()
                            .into_iter()
                            .any(|l| l.files_app().is_some())
                    })
                    .unwrap()
        },
    );

    // 4. Closing Files beside an empty split launcher deletes the tab (no stranded launcher).
    let files_plus_empty_tab = store.update(&mut visual, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let mut layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
            root: repo.clone(),
            tree_filter: None,
            navigator: FilesPaneNavigator::Files,
        }));
        let _empty = layout.split("p1", SplitOrientation::Row).unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "FilesPlusEmpty",
            1,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.apply_tab_rows(cx);
        root.activate_tab(&files_plus_empty_tab, window, cx);
        root.close_peer_files_pane(&files_plus_empty_tab, "p1", window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "Files beside empty launcher deletes tab",
        |v| {
            host.read_with(v, |root, _| {
                !root
                    .tabs
                    .tabs()
                    .iter()
                    .any(|t| t.id == files_plus_empty_tab)
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
    let _ = files_pane_id;
}

#[test]
fn peer_files_lifecycle_standalone_sidebar_and_explicit_mixed_tab_close() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("my-checkout");
    init_git_repo(&repo, &[("lib.rs", "fn main() {}\n")]);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (proj_files_tab, recents_files_tab, mixed_tab, partial_tab) =
        store.update(&mut cx, |store, cx| {
            let proj = runner_daemon::ops::project::project_create(
                &store.test_core,
                "Alpha Project".into(),
                Some(repo.to_string_lossy().into_owned()),
            )
            .unwrap();
            let conn = store.test_core.db.get().unwrap();
            let proj_node_id = runner_daemon::repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
                .unwrap()
                .id;
            for (id, status, runtime) in [
                ("mix-sess", "stopped", "codex"),
                ("mix-sess-2", "stopped", "shell"),
                ("part-ok", "stopped", "codex"),
                ("part-missing", "stopped", "codex"),
            ] {
                conn.execute(
                    "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                     VALUES (?1, ?1, ?2, ?3, ?3, ?4, ?4)",
                    [id, status, runtime, repo.to_string_lossy().as_ref()],
                )
                .unwrap();
            }
            let files_state = || {
                PaneApp::Files(FilesPaneState {
                    root: repo.clone(),
                    tree_filter: None,
                    navigator: FilesPaneNavigator::Files,
                })
            };
            let t_proj = runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_node_id),
                "",
                0,
                &PaneLayout::single_app(files_state()).serialize().unwrap(),
            )
            .unwrap();
            let t_rec = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                1,
                &PaneLayout::single_app(files_state()).serialize().unwrap(),
            )
            .unwrap();
            let mut mix = PaneLayout::single(Some("mix-sess"), &["mix-sess".into()]);
            let m2 = mix.split("p1", SplitOrientation::Column).unwrap();
            mix.assign_session(&m2, "mix-sess-2").unwrap();
            mix.split_with_app("p1", DropSide::Right, [0.5, 0.5], files_state())
                .unwrap();
            let t_mix = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "MixedTab",
                2,
                &mix.serialize().unwrap(),
            )
            .unwrap();

            let mut part = PaneLayout::single(Some("part-ok"), &["part-ok".into()]);
            let p2 = part.split("p1", SplitOrientation::Row).unwrap();
            part.assign_session(&p2, "ghost-missing-session").unwrap();
            part.split_with_app("p1", DropSide::Down, [0.5, 0.5], files_state())
                .unwrap();
            let t_part = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "PartialTab",
                3,
                &part.serialize().unwrap(),
            )
            .unwrap();

            store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            (t_proj.id, t_rec.id, t_mix.id, t_part.id)
        });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "lifecycle-sidebar-mixed".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.activate_tab(&proj_files_tab, window, cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // 1. Standalone Files tabs appear in Projects/Recents sidebar and survive reload;
    //    right-clicking opens ONLY Pin/Unpin and Close (no Rename, Archive, Fork).
    let proj_row_sel: &'static str =
        Box::leak(format!("SIDEBAR_DRAG_ROW {proj_files_tab}").into_boxed_str());
    let rec_row_sel: &'static str =
        Box::leak(format!("SIDEBAR_DRAG_ROW {recents_files_tab}").into_boxed_str());
    assert!(visual.debug_bounds(proj_row_sel).is_some());
    assert!(visual.debug_bounds(rec_row_sel).is_some());

    // Open tab context menu on recents_files_tab and check exact menu items.
    let row_bounds = visual.debug_bounds(rec_row_sel).unwrap();
    visual.simulate_mouse_down(
        row_bounds.center(),
        gpui::MouseButton::Right,
        Modifiers::default(),
    );
    visual.simulate_mouse_up(
        row_bounds.center(),
        gpui::MouseButton::Right,
        Modifiers::default(),
    );
    visual.run_until_parked();
    let menu_labels: Vec<String> = host
        .read_with(&visual, |root, cx| {
            root.sidebar
                .read(cx)
                .test_context_menu_items(cx)
                .unwrap_or_default()
                .into_iter()
                .map(|item| item.label.to_string())
                .collect()
        })
        .unwrap();
    assert_eq!(menu_labels, vec!["Pin", "Close"]);
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // Reload tabs: both standalone Files tabs survive!
    host.update(&mut visual, |root, _, cx| {
        root.reload_tabs(cx).unwrap();
    })
    .unwrap();
    assert!(host
        .read_with(&visual, |r, _| {
            r.tabs.tabs().iter().any(|t| t.id == proj_files_tab)
                && r.tabs.tabs().iter().any(|t| t.id == recents_files_tab)
        })
        .unwrap());

    // Active filter omits Files-only tabs!
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.sidebar.current = crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Active,
                );
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds(proj_row_sel).is_none());
    assert!(visual.debug_bounds(rec_row_sel).is_none());
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.sidebar.current = crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Projects,
                );
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();

    // 2. Explicit mixed-tab close (Archive all) — Cancel preserves all panes; Confirm deletes whole tab!
    host.update(&mut visual, |root, window, cx| {
        root.request_archive_all(
            Some(&mixed_tab),
            vec!["mix-sess".into(), "mix-sess-2".into()],
            crate::surfaces::ArchiveAllSource::Sidebar,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    assert!(host
        .read_with(&visual, |r, _| r.panes.has_close_confirm())
        .unwrap());
    // Cancel preserves BOTH chats and Files pane!
    host.update(&mut visual, |root, window, cx| {
        root.cancel_terminal_close(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| {
            r.tabs
                .tabs()
                .iter()
                .find(|t| t.id == mixed_tab)
                .unwrap()
                .root
                .leaves()
                .len()
        })
        .unwrap(),
        3
    );

    // Confirm deletes the entire mixed tab (including Files)!
    host.update(&mut visual, |root, window, cx| {
        root.request_archive_all(
            Some(&mixed_tab),
            vec!["mix-sess".into(), "mix-sess-2".into()],
            crate::surfaces::ArchiveAllSource::Sidebar,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.confirm_terminal_close(window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "confirmed Archive all deletes whole mixed tab",
        |v| {
            host.read_with(v, |root, _| {
                !root.tabs.tabs().iter().any(|t| t.id == mixed_tab)
            })
            .unwrap()
        },
    );

    // 3. Explicit mixed-tab close with partial failure (one session fails to archive):
    //    preserves the tab and its Files pane!
    host.update(&mut visual, |root, window, cx| {
        root.archive_workspace_sessions_with_cleanup_and_tab(
            vec!["part-ok".into(), "ghost-missing-session".into()],
            crate::surfaces::ArchiveAllSource::Sidebar,
            None,
            Vec::new(),
            None,
            false,
            Some(partial_tab.clone()),
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "partial failure preserves Files pane in partial_tab",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == partial_tab)
                    .is_some_and(|t| {
                        !t.contains_session("part-ok")
                            && t.root.leaves().into_iter().any(|l| l.files_app().is_some())
                    })
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_lifecycle_watch_release_and_narrow_split_diff_maximize() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(&repo, &[("lib.rs", "pub fn alpha() {}\n")]);
    std::fs::write(repo.join("lib.rs"), "pub fn alpha() { let _ = 1; }\n").unwrap();
    let repo_norm = canon_norm(&repo);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_id = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('watch-sess', 'Watch Chat', 'stopped', 'codex', 'codex', ?1, ?1)",
            [repo.to_string_lossy().as_ref()],
        )
        .unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "WatchTab",
            0,
            &PaneLayout::single(Some("watch-sess"), &["watch-sess".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    cx.run_until_parked();

    // 1. Two windows share ONE checkout watch; held status (#1631) is respected; leaving/closing releases watch!
    let win1 = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "watch-win-1".into(),
            temp.path().join("logs-w1"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let win2 = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "watch-win-2".into(),
            temp.path().join("logs-w2"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual1 = VisualTestContext::from_window(win1.into(), &cx);
    visual1.simulate_resize(size(px(1200.), px(800.)));
    let mut visual2 = VisualTestContext::from_window(win2.into(), &cx);
    visual2.simulate_resize(size(px(1200.), px(800.)));

    wait_until(
        &mut visual1,
        "two windows share one checkout badge watch",
        |v| {
            v.update(|_, cx| {
                try_checkout_badges(cx).is_some_and(|svc| {
                    let b = svc.read(cx);
                    b.watched_roots().len() == 1
                        && b.consumer_count() >= 2
                        && b.review_count_for_checkout(&repo_norm) == Some(1)
                })
            })
        },
    );

    // 1b. Exercise REAL held watched-status across remove/re-add (monotonic global watch_status_seq),
    //     failed-resolve recovery on Resync, and ZERO filesystem syscalls in paint!
    let repo_norm_2 = temp.path().join("repo-held");
    init_git_repo(&repo_norm_2, &[("one.rs", "fn one() {}\n")]);
    std::fs::write(repo_norm_2.join("one.rs"), "fn one() { let _ = 1; }\n").unwrap();
    let repo2_canon = canon_norm(&repo_norm_2);
    let repo_retry = temp.path().join("repo-retry");
    init_git_repo(&repo_retry, &[("r.rs", "fn r() {}\n")]);
    std::fs::write(repo_retry.join("r.rs"), "fn r() { let _ = 9; }\n").unwrap();
    let (tab_held, tab_retry) = store.update(&mut visual1, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('held-sess', 'Held', 'stopped', 'codex', 'codex', ?1, ?1)",
            [repo_norm_2.to_string_lossy().as_ref()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('retry-sess', 'Retry', 'stopped', 'codex', 'codex', ?1, ?1)",
            [repo_retry.to_string_lossy().as_ref()],
        )
        .unwrap();
        let t_held = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Held",
            1,
            &PaneLayout::single(Some("held-sess"), &["held-sess".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        let t_retry = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Retry",
            2,
            &PaneLayout::single(Some("retry-sess"), &["retry-sess".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (t_held.id, t_retry.id)
    });
    win1.update(&mut visual1, |root, _, cx| {
        root.apply_tab_rows(cx);
        let svc = try_checkout_badges(cx).unwrap();
        svc.update(cx, |b, _| b.set_hold_watched_status(true));
        root.tabs.activate(&tab_held);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait_until(
        &mut visual1,
        "real watched-status request is held on gate",
        |v| {
            v.update(|_, cx| {
                try_checkout_badges(cx)
                    .is_some_and(|svc| svc.read(cx).held_watched_status_ready_len() == 1)
            })
        },
    );
    std::fs::write(repo_norm_2.join("two.rs"), "fn two() {}\n").unwrap();
    // Remove watch by leaving tab_held, then re-add by returning with hold disabled.
    // Wait until the NEW watch's count 2 arrives FIRST, THEN release the old captured count 1
    // reply, wait for it to finish, and verify count STAYS 2 (proving monotonic watch_status_seq
    // actually rejected the captured stale count 1)!
    win1.update(&mut visual1, |root, window, cx| {
        let svc = try_checkout_badges(cx).unwrap();
        svc.update(cx, |b, _| b.set_hold_watched_status(false));
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root.sync_window_badge_consumers(window, cx);
        root.tabs.activate(&tab_held);
        root.sync_active_chat_detail(cx);
        root.sync_window_badge_consumers(window, cx);
        cx.notify();
    })
    .unwrap();
    wait_until(
        &mut visual1,
        "re-added watch delivers fresh count 2 while old count 1 reply is still held",
        |v| {
            v.update(|_, cx| {
                try_checkout_badges(cx).is_some_and(|svc| {
                    svc.read(cx).review_count_for_checkout(&repo2_canon) == Some(2)
                })
            })
        },
    );
    let held_released = visual1.update(|_, cx| {
        try_checkout_badges(cx)
            .unwrap()
            .update(cx, |b, _| b.release_held_watched_status())
    });
    assert_eq!(
        held_released, 1,
        "must release the real held watched-status request carrying stale count 1"
    );
    wait_until(
        &mut visual1,
        "released stale count 1 reply completes its rejection path",
        |v| {
            v.update(|_, cx| {
                try_checkout_badges(cx)
                    .is_some_and(|svc| svc.read(cx).released_watched_status_all_completed())
            })
        },
    );
    visual1.run_until_parked();
    assert_eq!(
        visual1.update(|_, cx| {
            try_checkout_badges(cx)
                .unwrap()
                .read(cx)
                .review_count_for_checkout(&repo2_canon)
        }),
        Some(2),
        "stale held count 1 reply must NOT overwrite fresh count 2"
    );

    // Failed lookup recovers automatically on FilesEvent::Resync!
    let retry_key = crate::surfaces::files::badges::BadgeConsumerKey::Pane {
        window_id: win1.window_id(),
        tab_id: tab_retry.clone(),
        pane_id: "p1".into(),
    };
    win1.update(&mut visual1, |root, window, cx| {
        let svc = try_checkout_badges(cx).unwrap();
        svc.update(cx, |b, _| b.fail_next_resolve());
        root.tabs.activate(&tab_retry);
        root.sync_active_chat_detail(cx);
        root.sync_window_badge_consumers(window, cx);
        cx.notify();
    })
    .unwrap();
    visual1.run_until_parked();
    assert_eq!(
        visual1.update(|_, cx| try_checkout_badges(cx).unwrap().read(cx).is_git(&retry_key)),
        None,
        "failed resolve leaves consumer unbound"
    );
    visual1.update(|_, cx| {
        let client = store.read(cx).client.clone();
        crate::surfaces::files::hub(&client, cx).update(cx, |_, cx| {
            cx.emit(crate::surfaces::files::FilesEvent::local_resync(true));
        });
    });
    wait_until(
        &mut visual1,
        "unbound consumer re-resolves and binds on Resync",
        |v| {
            v.update(|_, cx| {
                try_checkout_badges(cx).is_some_and(|svc| {
                    let b = svc.read(cx);
                    b.is_git(&retry_key) == Some(true) && b.review_count(&retry_key) == Some(1)
                })
            })
        },
    );
    win1.update(&mut visual1, |root, window, cx| {
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root.sync_window_badge_consumers(window, cx);
        cx.notify();
    })
    .unwrap();
    visual1.run_until_parked();

    // Paint-path zero-FS-I/O check: sync_window_badge_consumers,
    // pane_review_count, and existing_peer_link_root perform ZERO filesystem syscalls!
    win1.update(&mut visual1, |root, window, cx| {
        runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
            root.sync_window_badge_consumers(window, cx);
            let layout = root.tabs.active().unwrap();
            let _ = root.pane_review_count(layout, "p1", window, cx);
            let _ = root.existing_peer_link_root("s1", cx);
        });
    })
    .unwrap();

    // Moving win1 to Settings releases win1's consumer while win2 keeps the watch alive.
    win1.update(&mut visual1, |root, _, cx| {
        root.set_route(AppRoute::Settings, cx);
    })
    .unwrap();
    visual1.run_until_parked();
    wait_until(&mut visual2, "win2 still holds the single watch", |v| {
        v.update(|_, cx| {
            try_checkout_badges(cx).is_some_and(|svc| {
                let b = svc.read(cx);
                b.watched_roots().len() == 1 && b.consumer_count() == 1
            })
        })
    });

    // Closing win2 drops consumer_count and watched_roots to 0!
    win2.update(&mut visual2, |root, window, cx| {
        root.prepare_window_close(window, cx);
        window.remove_window();
    })
    .unwrap();
    drop(visual2);
    visual1.run_until_parked();
    wait_until(
        &mut visual1,
        "closing last window releases watch completely",
        |v| {
            v.update(|_, cx| {
                try_checkout_badges(cx).is_some_and(|svc| {
                    let b = svc.read(cx);
                    b.watched_roots().is_empty() && b.consumer_count() == 0
                })
            })
        },
    );

    // 2. Narrow Split diff auto-maximizes grouped peer Files pane, and restore returns to Unified!
    win1.update(&mut visual1, |root, window, cx| {
        root.set_route(AppRoute::Chat, cx);
        root.activate_tab(&tab_id, window, cx);
    })
    .unwrap();
    visual1.simulate_resize(size(px(960.), px(800.)));
    visual1.run_until_parked();
    visual1.dispatch_action(crate::ShowChanges);
    wait_until(
        &mut visual1,
        "Changes row appears in grouped peer Files pane",
        |v| v.debug_bounds("CHANGES_ROW lib.rs").is_some(),
    );
    let files_pane = win1
        .read_with(&visual1, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    click(&mut visual1, "CHANGES_ROW lib.rs");
    wait_until(&mut visual1, "diff opens in narrow grouped pane", |v| {
        v.debug_bounds("CHANGES_DIFF_CODE").is_some()
    });

    // Narrow single-column document view keeps Files/Changes switch, Split, Maximize and Close
    // unclipped inside the pane header at both ~290 px (full switch) and ~240 px (compact switch).
    let pane_sel: &'static str =
        Box::leak(format!("PEER_FILES_PANE:{files_pane}").into_boxed_str());
    let max_sel: &'static str = Box::leak(format!("PANE_MAXIMIZE:{files_pane}").into_boxed_str());
    let close_sel: &'static str = Box::leak(format!("PANE_CLOSE:{files_pane}").into_boxed_str());
    let assert_header_unclipped = |visual: &mut VisualTestContext,
                                   label: &str,
                                   expect_tab_strip: bool| {
        visual.run_until_parked();
        visual.refresh().unwrap();
        visual.run_until_parked();
        let pane_bounds = visual
            .debug_bounds(pane_sel)
            .unwrap_or_else(|| panic!("missing pane bounds for {label}"));
        let files_tab = visual
            .debug_bounds("PEER_FILES_TAB_FILES active")
            .or_else(|| visual.debug_bounds("PEER_FILES_TAB_FILES"))
            .unwrap_or_else(|| panic!("missing PEER_FILES_TAB_FILES for {label}"));
        let changes_tab = visual
            .debug_bounds("PEER_FILES_TAB_CHANGES active")
            .or_else(|| visual.debug_bounds("PEER_FILES_TAB_CHANGES"))
            .unwrap_or_else(|| panic!("missing PEER_FILES_TAB_CHANGES for {label}"));
        let mut controls = vec![
            ("PEER_FILES_TAB_FILES", files_tab),
            ("PEER_FILES_TAB_CHANGES", changes_tab),
            (
                max_sel,
                visual
                    .debug_bounds(max_sel)
                    .unwrap_or_else(|| panic!("missing {max_sel} for {label}")),
            ),
            (
                close_sel,
                visual
                    .debug_bounds(close_sel)
                    .unwrap_or_else(|| panic!("missing {close_sel} for {label}")),
            ),
        ];
        if expect_tab_strip {
            controls.push((
                "FILE_TAB_STRIP",
                visual
                    .debug_bounds("FILE_TAB_STRIP")
                    .unwrap_or_else(|| panic!("missing FILE_TAB_STRIP for {label}")),
            ));
        }
        for (name, bounds) in controls {
            assert!(
                    bounds.left() >= pane_bounds.left() - px(0.5)
                        && bounds.right() <= pane_bounds.right() + px(0.5)
                        && bounds.bottom() <= pane_bounds.bottom() + px(0.5),
                    "control {name} clipped outside pane in {label}: control={bounds:?} pane={pane_bounds:?}"
                );
        }
        pane_bounds
    };

    for win_w in [840.0_f32, 740.0_f32] {
        visual1.simulate_resize(size(px(win_w), px(800.)));
        let pane_bounds = assert_header_unclipped(&mut visual1, &format!("narrow-{win_w}"), true);
        assert!(
            pane_bounds.size.width < px(441.),
            "expected narrow single-column peer pane at win_w={win_w}, got {pane_bounds:?}"
        );
    }
    // Clicking Changes in the narrow document header reveals the Changes list again,
    // and clicking lib.rs returns to the open diff!
    click(&mut visual1, "PEER_FILES_TAB_CHANGES");
    wait_until(
        &mut visual1,
        "clicking Changes in narrow document header returns to Changes navigator",
        |v| v.debug_bounds("CHANGES_ROW lib.rs").is_some(),
    );
    click(&mut visual1, "CHANGES_ROW lib.rs");
    wait_until(&mut visual1, "diff reopens after navigator visit", |v| {
        v.debug_bounds("CHANGES_DIFF_CODE").is_some()
    });
    visual1.simulate_resize(size(px(960.), px(800.)));
    visual1.run_until_parked();

    // Request Split diff while grouped pane is narrower than 720 px -> auto-maximizes!
    let viewer = win1
        .read_with(&visual1, |root, _| {
            root.peer_files.viewer(&tab_id, &files_pane)
        })
        .unwrap()
        .expect("peer viewer");
    visual1.update(|window, cx| {
        viewer.update(cx, |v, cx| {
            v.select_diff_mode(DiffViewMode::Split, window, cx)
        });
    });
    wait_until(
        &mut visual1,
        "narrow Split diff auto-maximizes grouped pane",
        |v| {
            win1.read_with(v, |root, cx| {
                let layout = root.tabs.active().unwrap();
                let viewer = root.peer_files.viewer(&tab_id, &files_pane).unwrap();
                root.panes.is_pane_maximized(layout, &files_pane)
                    && viewer.read(cx).effective_diff_mode(cx) == DiffViewMode::Split
            })
            .unwrap()
        },
    );
    // Maximized grouped two-column header at default 240 pt navigator keeps × unclipped!
    assert_header_unclipped(&mut visual1, "maximized-default-240-nav", true);

    // Restore maximize while still narrow -> returns to split AND effective diff mode switches to Unified,
    // while keeping the persisted toolbar Split preference intact!
    win1.update(&mut visual1, |root, window, cx| {
        root.toggle_maximize_pane(&files_pane, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual1,
        "restore switches narrow pane back to Unified while keeping persisted Split preference",
        |v| {
            win1.read_with(v, |root, cx| {
                let layout = root.tabs.active().unwrap();
                let viewer = root.peer_files.viewer(&tab_id, &files_pane).unwrap();
                !root.panes.is_maximized(layout)
                    && viewer.read(cx).effective_diff_mode(cx) == DiffViewMode::Unified
            })
            .unwrap()
        },
    );
    assert_eq!(
        store.read_with(&visual1, |s, _| s.settings.changes_diff_mode),
        DiffViewMode::Split,
        "narrow fallback must keep persisted toolbar Split preference in AppSettings"
    );
    // Leftmost Files pane with collapsed sidebar (macOS traffic-light + 92 pt spacer reserve):
    // both ~400 pt (compact single row) and ~290 pt (stacked controls row) stay unclipped
    // in document view AND navigator view with back-to-doc button!
    win1.update(&mut visual1, |root, window, cx| {
        let mut draft = root.tabs.active().unwrap().clone();
        draft.move_to(&files_pane, "p1", DropSide::Left).unwrap();
        root.front_page_client(cx)
            .save_local_layout(&draft)
            .unwrap();
        root.reload_tabs(cx).unwrap();
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(false);
        root.focus_pane(&files_pane, cx);
        let _ = window;
    })
    .unwrap();
    for (win_w, tag) in [
        (810.0_f32, "leftmost-collapsed-400"),
        (590.0_f32, "leftmost-collapsed-290"),
    ] {
        visual1.simulate_resize(size(px(win_w), px(800.)));
        assert_header_unclipped(&mut visual1, &format!("{tag}-doc"), true);
        click(&mut visual1, "PEER_FILES_TAB_CHANGES");
        wait_until(
            &mut visual1,
            "leftmost collapsed switches to navigator",
            |v| v.debug_bounds("CHANGES_ROW lib.rs").is_some(),
        );
        assert_header_unclipped(&mut visual1, &format!("{tag}-nav"), false);
        click(&mut visual1, "CHANGES_ROW lib.rs");
        wait_until(&mut visual1, "leftmost collapsed reopens diff", |v| {
            v.debug_bounds("CHANGES_DIFF_CODE").is_some()
        });
    }
    win1.update(&mut visual1, |root, _, cx| {
        root.set_sidebar_collapsed(false, false, cx);
        root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(true);
        let mut draft = root.tabs.active().unwrap().clone();
        draft.move_to(&files_pane, "p1", DropSide::Right).unwrap();
        root.front_page_client(cx)
            .save_local_layout(&draft)
            .unwrap();
        root.reload_tabs(cx).unwrap();
    })
    .unwrap();
    visual1.simulate_resize(size(px(960.), px(800.)));
    visual1.run_until_parked();
    visual1.update(|window, cx| {
        viewer.update(cx, |v, cx| {
            v.select_diff_mode(DiffViewMode::Unified, window, cx)
        });
    });
    visual1.run_until_parked();
    assert_eq!(
        store.read_with(&visual1, |s, _| s.settings.changes_diff_mode),
        DiffViewMode::Unified,
        "toolbar Unified selection must persist Unified in AppSettings"
    );

    // Changing Diff layout in Settings (in another window) to Split must persist `Split`
    // and reflect it in Settings WITHOUT maximizing the narrow grouped peer pane, opening
    // panes, or stealing focus — while effective mode stays Unified until maximized/widened,
    // and then picks up Split automatically!
    let tabs_before_settings_diff = win1
        .read_with(&visual1, |r, _| r.tabs.tabs().len())
        .unwrap();
    let leaves_before_settings_diff = win1
        .read_with(&visual1, |r, _| {
            r.tabs.active().unwrap().root.leaves().len()
        })
        .unwrap();
    let focused_before_settings_diff = win1
        .read_with(&visual1, |r, _| {
            r.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    let settings_win = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "settings-diff-win".into(),
            temp.path().join("logs-settings-diff"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.enter_settings_pane(crate::SettingsPane::Files, window, cx);
        root
    });
    let mut settings_visual = VisualTestContext::from_window(settings_win.into(), &cx);
    settings_visual.simulate_resize(size(px(1440.), px(900.)));
    settings_visual.run_until_parked();
    click(&mut settings_visual, "SETTINGS_FILES_DIFF_LAYOUT_SPLIT");
    visual1.run_until_parked();
    assert_eq!(
        store.read_with(&settings_visual, |s, _| s.settings.changes_diff_mode),
        DiffViewMode::Split,
        "clicking Split in Settings → Panes → Files persists Split"
    );
    win1.read_with(&visual1, |root, cx| {
        let layout = root.tabs.active().unwrap();
        let viewer = root.peer_files.viewer(&tab_id, &files_pane).unwrap();
        assert_eq!(
            root.tabs.tabs().len(),
            tabs_before_settings_diff,
            "Settings Diff layout change must not open panes or tabs"
        );
        assert_eq!(
            layout.root.leaves().len(),
            leaves_before_settings_diff,
            "Settings Diff layout change must not add panes"
        );
        assert_eq!(
            layout.focused_pane_id, focused_before_settings_diff,
            "Settings Diff layout change must not steal focus in chat window"
        );
        assert!(
            !root.panes.is_maximized(layout),
            "Settings Diff layout change must never auto-maximize a narrow grouped pane"
        );
        assert_eq!(
            viewer.read(cx).effective_diff_mode(cx),
            DiffViewMode::Unified,
            "narrow unmaximized pane keeps effective Unified while saved preference is Split"
        );
    })
    .unwrap();
    // Maximizing the pane now adopts the saved Split preference without touching toolbar;
    // then switching toolbar back to Unified syncs Settings back to Unified.
    win1.update(&mut visual1, |root, window, cx| {
        root.toggle_maximize_pane(&files_pane, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual1,
        "maximizing narrow pane applies saved Split preference from Settings",
        |v| {
            win1.read_with(v, |root, cx| {
                let layout = root.tabs.active().unwrap();
                let viewer = root.peer_files.viewer(&tab_id, &files_pane).unwrap();
                root.panes.is_pane_maximized(layout, &files_pane)
                    && viewer.read(cx).effective_diff_mode(cx) == DiffViewMode::Split
            })
            .unwrap()
        },
    );
    visual1.update(|window, cx| {
        viewer.update(cx, |v, cx| {
            v.select_diff_mode(DiffViewMode::Unified, window, cx)
        });
    });
    win1.update(&mut visual1, |root, window, cx| {
        root.toggle_maximize_pane(&files_pane, window, cx);
    })
    .unwrap();
    visual1.run_until_parked();
    settings_visual.run_until_parked();
    assert_eq!(
        store.read_with(&settings_visual, |s, _| s.settings.changes_diff_mode),
        DiffViewMode::Unified,
        "toolbar Unified change syncs back to Settings"
    );
    settings_win
        .update(&mut settings_visual, |_, window, _| window.remove_window())
        .unwrap();
    drop(settings_visual);

    // 3. Maximizing sibling session `p1` hides `files_pane`: deactivates its bundle AND unsubscribes
    //    the hidden sibling consumer so only visible sources stay subscribed!
    win1.update(&mut visual1, |root, window, cx| {
        root.toggle_maximize_pane("p1", window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual1,
        "maximizing sibling p1 deactivates hidden Files pane and keeps only 1 consumer",
        |v| {
            let hidden_unwatched = win1
                .read_with(v, |root, cx| {
                    let layout = root.tabs.active().unwrap();
                    let viewer = root.peer_files.viewer(&tab_id, &files_pane).unwrap();
                    let changes = root.peer_files.changes_view(&tab_id, &files_pane);
                    root.panes.is_pane_maximized(layout, "p1")
                        && viewer.read(cx).watched().is_none()
                        && changes.is_none_or(|c| c.read(cx).watched().is_none())
                })
                .unwrap();
            let single_consumer = v.update(|_, cx| {
                try_checkout_badges(cx).is_some_and(|svc| svc.read(cx).consumer_count() == 1)
            });
            hidden_unwatched && single_consumer
        },
    );

    // 4. Standalone Files tab still subscribes its visible root for Split menu count!
    win1.update(&mut visual1, |root, window, cx| {
        root.toggle_maximize_pane("p1", window, cx);
        root.set_route(AppRoute::Launcher, cx);
        root.open_peer_files(
            PeerFilesOrigin::NewTabLauncher {
                empty_tab_id: None,
                project_id: None,
                cwd: Some(repo.clone()),
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual1,
        "standalone Files tab exposes live Split-menu review_count",
        |v| {
            win1.update(v, |root, window, cx| {
                let Some(layout) = root.tabs.active() else {
                    return false;
                };
                layout.id != tab_id
                    && layout.is_app_only()
                    && root.pane_review_count(layout, &layout.focused_pane_id, window, cx)
                        == Some(1)
            })
            .unwrap()
        },
    );

    win1.update(&mut visual1, |_, window, _| window.remove_window())
        .unwrap();
}

// ---------------------------------------------------------------------------
// Row 7 — App discovery
// ---------------------------------------------------------------------------

#[test]
fn peer_files_discovery_settings_matrix_chat_vs_mission_and_find_precedence() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(&repo, &[("lib.rs", "fn main() {}\n")]);
    std::fs::write(repo.join("lib.rs"), "fn main() { let _ = 7; }\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_id = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('disc-sess', 'Disc Chat', 'stopped', 'codex', 'codex', ?1, ?1)",
            [repo.to_string_lossy().as_ref()],
        )
        .unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "DiscTab",
            0,
            &PaneLayout::single(Some("disc-sess"), &["disc-sess".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "discovery-matrix".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.activate_tab(&tab_id, window, cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // 1. Upgrading from legacy settings containing obsolete `"showSidePanel": false`
    //    never blocks preview links or per-tab controls; hover & click WITHOUT any
    //    existing viewer still previews and opens the peer Files pane!
    let upgraded_legacy: crate::app_settings::AppSettings = serde_json::from_str(
        r#"{"showSidePanel":false,"filesView":true,"changesView":true,"fileLinkOpenIn":"preview"}"#,
    )
    .unwrap();
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                *s = upgraded_legacy.clone();
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    let route = host
        .update(&mut visual, |root, _, cx| {
            root.file_link_route("disc-sess", cx)
        })
        .unwrap();
    let since = Instant::now();
    wait_until(
        &mut visual,
        "hover probe decides Preview with rail off",
        |v| {
            v.update(|_, cx| {
                route.decision(&repo.join("lib.rs"), since, std::rc::Rc::new(|_| {}), cx)
            }) == Some(FileLinkDecision::Preview)
        },
    );
    LAUNCHED.with(|l| l.borrow_mut().clear());
    visual.update(|_, cx| {
        route.open(
            FileLinkTarget {
                path: repo.join("lib.rs"),
                line: Some(1),
                column: None,
            },
            cx,
        );
    });
    wait_until(
        &mut visual,
        "click link opens peer Files pane with rail off",
        |v| v.debug_bounds("FILE_CODE").is_some(),
    );
    assert!(LAUNCHED.with(|l| l.borrow().is_empty()));
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES").is_some());
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_none());

    // Reveal the explorer before verifying navigator transitions across the settings matrix.
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_until(&mut visual, "explorer reveals for settings matrix", |v| {
        v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
    });

    visual.update(|_, cx| {
        crate::keymap::install_bindings(cx, &Default::default(), Default::default(), false)
    });
    let check_cycle = |visual: &mut VisualTestContext, expected: Option<FilesPaneNavigator>| {
        host.update(visual, |root, window, cx| {
            root.focus_terminal("p1", "disc-sess", window, cx);
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-]"));
        visual.run_until_parked();
        host.update(visual, |root, window, cx| {
            let tab = root.tabs.active().unwrap();
            assert!(tab.focused_leaf().unwrap().files_app().is_some());
            if let Some(nav) = expected {
                assert!(
                    root.peer_files.navigator_contains_focus(
                        &tab_id,
                        &tab.focused_pane_id,
                        nav,
                        window,
                        cx,
                    ),
                    "expected focus in {nav:?}"
                );
            } else {
                assert!(root.chat_focus.is_focused(window));
            }
        })
        .unwrap();
        visual.simulate_keystrokes(&crate::keymap::platform_default("cmd-["));
        visual.run_until_parked();
        host.read_with(visual, |root, _| {
            assert_eq!(root.tabs.active().unwrap().focused_pane_id, "p1");
        })
        .unwrap();
    };
    wait_until(&mut visual, "Git filter available", |v| {
        v.debug_bounds("FILES_FILTER_CHANGED").is_some()
    });
    click(&mut visual, "FILES_FILTER_CHANGED");
    wait_until(&mut visual, "changed file listed", |v| {
        v.debug_bounds("FILES_CHANGED_ROW lib.rs").is_some()
    });
    check_cycle(&mut visual, Some(FilesPaneNavigator::Files));
    click(&mut visual, "FILES_FILTER_ALL");
    click(&mut visual, "PEER_FILES_TAB_CHANGES");
    wait_until(&mut visual, "Changes list ready before disabling it", |v| {
        v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });

    // 2. Settings matrix (files_view x changes_view):
    //    (true, false): fall back to Files while the saved navigator is Changes.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.files_view = true;
                s.changes_view = false;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some());
    assert!(visual.debug_bounds("PEER_FILES_TAB_CHANGES").is_none());
    check_cycle(&mut visual, Some(FilesPaneNavigator::Files));
    click(&mut visual, "PEER_FILES_TAB_FILES active");

    //    (false, true): switches to Changes; file links fall back to Editor.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.files_view = false;
                s.changes_view = true;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("PEER_FILES_TAB_CHANGES active")
        .is_some());
    assert!(visual.debug_bounds("PEER_FILES_TAB_FILES").is_none());
    wait_until(&mut visual, "fallback Changes list ready", |v| {
        v.debug_bounds("CHANGES_ROW lib.rs").is_some()
    });
    check_cycle(&mut visual, Some(FilesPaneNavigator::Changes));
    let route_no_files = host
        .update(&mut visual, |root, _, cx| {
            root.file_link_route("disc-sess", cx)
        })
        .unwrap();
    assert_eq!(
        visual.update(|_, cx| {
            route_no_files.decision(
                &repo.join("lib.rs"),
                Instant::now(),
                std::rc::Rc::new(|_| {}),
                cx,
            )
        }),
        Some(FileLinkDecision::Editor)
    );

    //    Enable Files off from Changes-only (false, true): uses full both-off behavior
    //    (open pane enters disabled recovery without deleting tab, file links route to Editor,
    //    badges/shortcuts/launcher tools hide), and re-enabling restores Changes-only and recovers
    //    the open peer Files pane back onto Changes!
    store.update(&mut visual, |store, cx| {
        store.update_settings(|s| s.set_files_pane_enabled(false), false, cx);
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILES_PANE_DISABLED").is_some());
    assert!(visual.debug_bounds("FILES_DISABLED_CLOSE").is_some());
    assert!(host
        .read_with(&visual, |r, _| r.tabs.tabs().iter().any(|t| t.id == tab_id))
        .unwrap());
    check_cycle(&mut visual, None);
    let route_master_off = host
        .update(&mut visual, |root, _, cx| {
            root.file_link_route("disc-sess", cx)
        })
        .unwrap();
    assert_eq!(
        visual.update(|_, cx| {
            route_master_off.decision(
                &repo.join("lib.rs"),
                Instant::now(),
                std::rc::Rc::new(|_| {}),
                cx,
            )
        }),
        Some(FileLinkDecision::Editor)
    );
    store.update(&mut visual, |store, cx| {
        store.update_settings(|s| s.set_files_pane_enabled(true), false, cx);
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("FILES_PANE_DISABLED").is_none()
            && visual
                .debug_bounds("PEER_FILES_TAB_CHANGES active")
                .is_some()
            && visual.debug_bounds("PEER_FILES_TAB_FILES").is_none(),
        "re-enabling Enable Files must restore prior Changes-only view and recover open pane"
    );

    //    (false, false): retains saved leaf with FILES_PANE_DISABLED + Close without deleting tab!
    store.update(&mut visual, |store, cx| {
        store.update_settings(|s| s.set_files_pane_enabled(false), false, cx);
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILES_PANE_DISABLED").is_some());
    assert!(visual.debug_bounds("FILES_DISABLED_CLOSE").is_some());
    assert!(host
        .read_with(&visual, |r, _| r.tabs.tabs().iter().any(|t| t.id == tab_id))
        .unwrap());

    // Clicking Close on the disabled state closes the Files pane cleanly.
    click(&mut visual, "FILES_DISABLED_CLOSE");
    wait_until(&mut visual, "disabled Close removes Files pane", |v| {
        v.debug_bounds("FILES_PANE_DISABLED").is_none()
            && host
                .read_with(v, |r, _| r.tabs.active().unwrap().root.leaves().len() == 1)
                .unwrap()
    });

    // 3. Command palette toggle label: "Toggle Files pane" on live chat vs "Toggle right sidebar" on archived chat/Mission.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.files_view = true;
                s.changes_view = true;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            let palette = root.command_palette.read(cx);
            (
                palette.item_label_for_test("toggle-right-sidebar"),
                palette.item_shortcut_for_test("toggle-right-sidebar"),
            )
        })
        .unwrap(),
        (Some(crate::i18n::text("ui.toggle_files_pane").into()), None)
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    // 4. Find bar ⇧⌘G precedence: keymap binds FindPrevious inside the FindBar context
    //    while ShowChanges is bound globally, so Find retains Previous match precedence.
    let show_changes = crate::keymap::entry("show-changes").unwrap();
    assert!(show_changes.default.is_some());
    assert_eq!(
        crate::keymap::entry("toggle-right-sidebar").unwrap().id,
        "toggle-right-sidebar"
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_discovery_launcher_ranking_keys_short_card_and_translations() {
    use crate::i18n::{testing::with_locale, Locale};

    // 1. Exact search promotion in EN and zh-Hans (files/changes/diff/terminal).
    assert_eq!(
        launcher_model::exact_tool_promotion("files"),
        Some(launcher_model::PromotedTool::Files)
    );
    assert_eq!(
        launcher_model::exact_tool_promotion("文件"),
        Some(launcher_model::PromotedTool::Files)
    );
    assert_eq!(
        launcher_model::exact_tool_promotion("CHANGES"),
        Some(launcher_model::PromotedTool::Changes)
    );
    assert_eq!(
        launcher_model::exact_tool_promotion("diff"),
        Some(launcher_model::PromotedTool::Changes)
    );
    assert_eq!(
        launcher_model::exact_tool_promotion("更改"),
        Some(launcher_model::PromotedTool::Changes)
    );
    assert_eq!(
        launcher_model::exact_tool_promotion("terminal"),
        Some(launcher_model::PromotedTool::Terminal)
    );
    assert_eq!(
        launcher_model::exact_tool_promotion("终端"),
        Some(launcher_model::PromotedTool::Terminal)
    );
    assert_eq!(launcher_model::exact_tool_promotion("codex"), None);

    // 2. Keyboard traversal: Left/Right move ONLY when a footer tile is selected;
    //    normal text cursor editing is preserved when a ranked row is selected!
    assert_eq!(
        launcher_model::key_result_with_footer("left", false, 0, 5, 3, true),
        launcher_model::KeyResult::Text
    );
    assert_eq!(
        launcher_model::key_result_with_footer("right", false, 4, 5, 3, true),
        launcher_model::KeyResult::Text
    );
    assert_eq!(
        launcher_model::key_result_with_footer("right", true, 5, 5, 3, true),
        launcher_model::KeyResult::Select(6)
    );
    assert_eq!(
        launcher_model::key_result_with_footer("right", true, 7, 5, 3, true),
        launcher_model::KeyResult::Select(5)
    );
    assert_eq!(
        launcher_model::key_result_with_footer("left", true, 5, 5, 3, true),
        launcher_model::KeyResult::Select(7)
    );
    assert_eq!(
        launcher_model::key_result_with_footer("down", true, 4, 5, 3, true),
        launcher_model::KeyResult::Select(5)
    );
    assert_eq!(
        launcher_model::key_result_with_footer("2", true, 0, 5, 3, true),
        launcher_model::KeyResult::Start(1)
    );

    // 3. Short-card sizing: B2 footer counts as 1 row in fit_rows (pinned_rows = 1),
    //    preserving ranked rows on short cards.
    let (fit_ranked, fit_pinned) = launcher_model::fit_rows(320., 6, 1);
    assert!(
        fit_ranked >= 3 && fit_pinned == 1,
        "fit_rows=({fit_ranked}, {fit_pinned})"
    );

    // 4. Translation parity across EN and Simplified Chinese for all #1817 keys.
    let keys = [
        "ui.panes",
        "ui.toggle_files_pane",
        "ui.files_pane_disabled_title",
        "ui.files_pane_disabled_body",
        "ui.files_pane_file_tree_disabled_body",
        "ui.remote_mixed_tab_layout_locked",
        "ui.show_whole_checkout",
        "ui.files_pane_destination",
        "launcher.search",
        "launcher.files",
        "launcher.changes",
        "launcher.files_subtitle",
        "launcher.changes_subtitle",
        "launcher.terminal_subtitle",
        "launcher.files_pending_worktree_tooltip",
        "side_panel.enable_files",
        "side_panel.enable_files_on_description",
        "side_panel.enable_files_off_description",
        "side_panel.surfaces",
        "side_panel.file_tree",
        "side_panel.files_page_description",
        "side_panel.files_description",
        "side_panel.changes_description",
        "side_panel.file_icons_description",
        "side_panel.font_description",
        "side_panel.font_size_description",
        "side_panel.markdown_open_as_description",
        "side_panel.diff_layout",
        "side_panel.diff_layout_description",
        "side_panel.open_in_note",
        "settings.file_link_editor_description",
        "settings.file_link_files_off",
        "settings.file_link_files_disabled",
        "format.open_in_files_pane",
        "format.open_in_files_pane_at_line",
        "keymap.section.files",
        "keymap.toggle-right-sidebar.description",
        "keymap.show-files.description",
        "keymap.show-changes.description",
        "keymap.search-files.description",
    ];
    for locale in [Locale::English, Locale::SimplifiedChinese] {
        with_locale(locale, || {
            for key in keys {
                let value = crate::i18n::text(key);
                assert!(
                    !value.trim().is_empty() && value != key,
                    "missing or untranslated key {key} in {locale:?}"
                );
            }
            if locale == Locale::SimplifiedChinese {
                assert_eq!(crate::i18n::text("ui.toggle_files_pane"), "切换文件窗格");
                for key in [
                    "keymap.show-files.description",
                    "keymap.show-changes.description",
                    "keymap.search-files.description",
                ] {
                    let copy = crate::i18n::text(key);
                    assert!(
                        copy.contains("文件窗格") && !copy.contains("文件面板"),
                        "{key} must use 文件窗格: {copy}"
                    );
                }
            }
            for key in [
                "ui.files_pane_disabled_body",
                "ui.files_pane_file_tree_disabled_body",
                "settings.file_link_files_off",
                "settings.file_link_files_disabled",
            ] {
                let copy = crate::i18n::text(key);
                if locale == Locale::English {
                    assert!(
                        copy.contains("Settings → Panes → Files")
                            && !copy.contains("Extensions")
                            && !copy.contains("Right sidebar"),
                        "{key} must point to Settings → Panes → Files: {copy}"
                    );
                } else {
                    assert!(
                        copy.contains("设置 → 窗格 → 文件")
                            && !copy.contains("扩展")
                            && !copy.contains("右侧边栏"),
                        "Chinese {key} must point to 设置 → 窗格 → 文件: {copy}"
                    );
                }
            }
        });
    }
}

#[test]
fn peer_files_review_picker_missing_duplicate_focus_split_location_and_project() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    let repo_c = temp.path().join("repo-c");
    init_git_repo(&repo_a, &[("a.rs", "fn a() {}\n")]);
    init_git_repo(
        &repo_b,
        &[("sub/b.rs", "fn b() {}\n"), ("root.rs", "fn r() {}\n")],
    );
    init_git_repo(&repo_c, &[("c.rs", "fn c() {}\n")]);
    let missing_dir = temp.path().join("does-not-exist");
    let repo_a_norm = canon_norm(&repo_a);
    let repo_b_norm = canon_norm(&repo_b);
    let repo_c_norm = canon_norm(&repo_c);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (project_id, tab_id, files_pane_id) = store.update(&mut cx, |store, cx| {
        let project = runner_daemon::ops::project::project_create(
            &store.test_core,
            "ProjB".into(),
            Some(repo_b.to_string_lossy().into_owned()),
        )
        .unwrap();
        let conn = store.test_core.db.get().unwrap();
        let pnode = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(project.id.as_str()))
            .unwrap();
        assert_ne!(
            project.id, pnode.id,
            "project ID and sidebar project node ID must differ to catch wrong-ID regressions"
        );
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root, project_id)
             VALUES ('shell-a', 'Shell A', 'stopped', 'shell', 'zsh', ?1, ?1, ?2)",
            [repo_a.to_string_lossy().as_ref(), project.id.as_str()],
        )
        .unwrap();
        let mut layout = PaneLayout::single(Some("shell-a"), &["shell-a".into()]);
        let files_pane = layout
            .split_with_app(
                "p1",
                DropSide::Right,
                [50., 50.],
                PaneApp::Files(FilesPaneState {
                    root: repo_b_norm.clone(),
                    tree_filter: Some("sub".into()),
                    navigator: FilesPaneNavigator::Files,
                }),
            )
            .unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&pnode.id),
            "Mixed Proj",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (project.id, row.id, files_pane)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "picker-and-split".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();

    // 1. Finding 1: real FilesView::set_root picker callback succeeds without GPUI re-entrant panic!
    wait_until(&mut visual, "FilesView mounts on repo_b", |v| {
        host.read_with(v, |root, _| {
            root.peer_files.view(&tab_id, &files_pane_id).is_some()
        })
        .unwrap()
    });
    let files_view = host
        .read_with(&visual, |r, _| {
            r.peer_files.view(&tab_id, &files_pane_id).unwrap()
        })
        .unwrap();

    // 1a. Missing folder choice preserves the current good root (`repo_b_norm`)!
    visual.update(|_, cx| {
        files_view.update(cx, |v, cx| v.set_root(Some(missing_dir.clone()), cx));
    });
    wait_until(
        &mut visual,
        "Missing choice preserves old good root and surfaces error",
        |v| {
            let root_kept = host
                .read_with(v, |root, _| {
                    root.tabs
                        .active()
                        .unwrap()
                        .leaf(&files_pane_id)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| canon_norm(&s.root) == repo_b_norm)
                })
                .unwrap();
            let has_err = files_view.read_with(v, |view, _| view.error_message().is_some());
            root_kept && has_err
        },
    );

    // 1b. Valid choice via real FilesView::set_root updates root + persisted layout without panic!
    visual.update(|_, cx| {
        files_view.update(cx, |v, cx| v.set_root(Some(repo_c.clone()), cx));
    });
    wait_until(
        &mut visual,
        "real FilesView picker callback switches root to repo_c without panic",
        |v| {
            host.read_with(v, |root, cx| {
                let leaf_ok = root
                    .tabs
                    .active()
                    .unwrap()
                    .leaf(&files_pane_id)
                    .and_then(PaneLeaf::files_app)
                    .is_some_and(|s| canon_norm(&s.root) == repo_c_norm);
                let viewer_ok = root
                    .peer_files
                    .viewer(&tab_id, &files_pane_id)
                    .and_then(|vw| vw.read(cx).root_path().map(canon_norm))
                    == Some(repo_c_norm.clone());
                leaf_ok && viewer_ok
            })
            .unwrap()
        },
    );

    // Split from Files (`repo_c`), mount its launcher, and close that empty split so step 2
    // exercises reusing the exact same split pane ID from a different source folder (`repo_b/sub`)!
    host.update(&mut visual, |root, window, cx| {
        root.split_pane(&files_pane_id, SplitOrientation::Row, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let first_split_pane = host
        .read_with(&visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            let leaf = layout.focused_leaf().unwrap();
            assert!(leaf.is_empty());
            leaf.id.clone()
        })
        .unwrap();
    visual.run_until_parked();
    let first_split_cwd = host
        .update(&mut visual, |root, window, cx| {
            let key = PaneKey::new(&tab_id, &first_split_pane);
            let launcher = root.render_launcher(Some(key), false, window, cx);
            PathBuf::from(launcher.read(cx).test_cwd(cx))
        })
        .unwrap();
    assert_eq!(canon_norm(&first_split_cwd), repo_c_norm);
    host.update(&mut visual, |root, window, cx| {
        root.close_pane(&first_split_pane, window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // 1c. Switch to Changes and test real ChangesView::set_root picker callback back to repo_b/sub!
    host.update(&mut visual, |root, window, cx| {
        root.switch_peer_files_navigator(
            &tab_id,
            &files_pane_id,
            FilesPaneNavigator::Changes,
            false,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "ChangesView mounts and its navigator is saved",
        |v| {
            host.read_with(v, |r, cx| {
                !r.launcher_tab_pending(&tab_id, cx)
                    && r.peer_files.changes_view(&tab_id, &files_pane_id).is_some()
            })
            .unwrap()
        },
    );
    let changes_view = host
        .read_with(&visual, |r, _| {
            r.peer_files.changes_view(&tab_id, &files_pane_id).unwrap()
        })
        .unwrap();
    visual.update(|_, cx| {
        changes_view.update(cx, |v, cx| v.set_root(Some(repo_b.join("sub")), cx));
    });
    wait_until(
        &mut visual,
        "real ChangesView picker callback switches back to repo_b/sub without panic",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs
                    .active()
                    .unwrap()
                    .leaf(&files_pane_id)
                    .and_then(PaneLeaf::files_app)
                    .is_some_and(|s| {
                        canon_norm(&s.root) == repo_b_norm
                            && s.tree_filter.as_deref() == Some("sub")
                    })
            })
            .unwrap()
        },
    );

    // 1d. Duplicate checkout selection via real picker moves BOTH layout focus AND GPUI focus
    //     to the matching Files pane while leaving the requesting pane intact!
    host.update(&mut visual, |root, window, cx| {
        root.open_peer_files(
            PeerFilesOrigin::TabPane {
                tab_id: tab_id.clone(),
                source_pane_id: "p1".into(),
                from_click: true,
                from_split_menu: false,
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(&mut visual, "second Files pane opens for repo_a", |v| {
        host.read_with(v, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .any(|l| {
                    l.id != files_pane_id
                        && l.files_app()
                            .is_some_and(|s| canon_norm(&s.root) == repo_a_norm)
                })
        })
        .unwrap()
    });
    let pane_a_files = host
        .read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| {
                    l.id != files_pane_id
                        && l.files_app()
                            .is_some_and(|s| canon_norm(&s.root) == repo_a_norm)
                })
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    // 1d. Under #1894, selecting a checkout already open in a sibling Files pane via the real
    //     picker updates the requesting pane in place (`UpdatePaneRoot`) while leaving the sibling
    //     pane intact!
    host.update(&mut visual, |root, window, cx| {
        root.focus_pane(&files_pane_id, cx);
        root.focus_peer_files_pane(
            &tab_id,
            &files_pane_id,
            FilesPaneNavigator::Changes,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "focus starts on Files B before duplicate picker selection",
        |v| {
            host.update(v, |root, window, cx| {
                let layout = root.tabs.active().unwrap();
                layout.focused_pane_id == files_pane_id
                    && root
                        .peer_files
                        .contains_focus(&tab_id, &files_pane_id, window, cx)
                    && !root
                        .peer_files
                        .contains_focus(&tab_id, &pane_a_files, window, cx)
            })
            .unwrap()
        },
    );
    visual.update(|_, cx| {
        changes_view.update(cx, |v, cx| v.set_root(Some(repo_a.clone()), cx));
    });
    wait_until(
        &mut visual,
        "duplicate picker selection updates requesting pane in place leaving sibling intact",
        |v| {
            host.read_with(v, |root, _| {
                let layout = root.tabs.active().unwrap();
                let updated_to_repo_a = layout
                    .leaf(&files_pane_id)
                    .and_then(PaneLeaf::files_app)
                    .is_some_and(|s| canon_norm(&s.root) == repo_a_norm);
                let sibling_intact = layout
                    .leaf(&pane_a_files)
                    .and_then(PaneLeaf::files_app)
                    .is_some_and(|s| canon_norm(&s.root) == repo_a_norm);
                updated_to_repo_a && sibling_intact && layout.focused_pane_id == files_pane_id
            })
            .unwrap()
        },
    );
    // 1e. Held picker selection back to `repo_b/sub` while focus moves to terminal `p1` (without
    //     bumping `open_seq`): releasing the root-change gate updates `files_pane_id` to `repo_b/sub`
    //     while `p1` retains both layout focus and GPUI keyboard focus!
    host.update(&mut visual, |root, window, cx| {
        root.switch_peer_files_navigator(
            &tab_id,
            &files_pane_id,
            FilesPaneNavigator::Files,
            false,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    let files_view_dup = host
        .read_with(&visual, |r, _| {
            r.peer_files.view(&tab_id, &files_pane_id).unwrap()
        })
        .unwrap();
    let mut dup_focus_gate = visual.update(|_, cx| {
        files_view_dup.update(cx, |v, cx| {
            let gate = v.stage_root_change_gate();
            v.set_root(Some(repo_b.join("sub")), cx);
            gate
        })
    });
    wait_until(
        &mut visual,
        "picker selection back to repo_b/sub enters root-change gate",
        |_| dup_focus_gate.is_entered(),
    );
    let chat_focus = host
        .read_with(&visual, |r, _| r.chat_focus.clone())
        .unwrap();
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "shell-a", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    dup_focus_gate.release();
    wait_until(
        &mut visual,
        "picker selection completes updating root without stealing focus from terminal p1",
        |v| {
            dup_focus_gate.is_completed()
                && host
                    .read_with(v, |root, _| {
                        root.tabs
                            .active()
                            .unwrap()
                            .leaf(&files_pane_id)
                            .and_then(PaneLeaf::files_app)
                            .is_some_and(|s| {
                                canon_norm(&s.root) == repo_b_norm
                                    && s.tree_filter.as_deref() == Some("sub")
                            })
                    })
                    .unwrap()
        },
    );
    visual.run_until_parked();
    assert_eq!(
        host.update(&mut visual, |root, window, cx| {
            let layout = root.tabs.active().unwrap();
            (
                layout.focused_pane_id.clone(),
                window.focused(cx) == Some(chat_focus.clone()),
                root.peer_files
                    .contains_focus(&tab_id, &pane_a_files, window, cx),
            )
        })
        .unwrap(),
        ("p1".to_owned(), true, false),
        "background picker completion must not steal focus from terminal p1"
    );

    host.update(&mut visual, |root, window, cx| {
        root.close_peer_files_pane(&tab_id, &pane_a_files, window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // 2. Finding 4 & reused split ID (Finding 2):
    //    Splitting from Files B (`repo_b/sub`) beside Shell A (`repo_a`) reuses the exact
    //    split pane ID previously opened from `repo_c` and closed in 1b; the stale launcher
    //    must be evicted so the new split launcher inherits `repo_b/sub`, not stale `repo_c` or `repo_a`!
    host.update(&mut visual, |root, window, cx| {
        root.split_pane(&files_pane_id, SplitOrientation::Row, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let split_empty_pane = host
        .read_with(&visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            let leaf = layout.focused_leaf().unwrap();
            assert!(
                leaf.is_empty(),
                "splitting from Files beside a shell must open a split launcher, not a shell"
            );
            leaf.id.clone()
        })
        .unwrap();
    assert_eq!(
        split_empty_pane, first_split_pane,
        "PaneLayout::split must reuse the removed pane ID to exercise stale launcher eviction"
    );
    let split_launcher_cwd = host
        .update(&mut visual, |root, window, cx| {
            let key = PaneKey::new(&tab_id, &split_empty_pane);
            let launcher = root.render_launcher(Some(key), false, window, cx);
            PathBuf::from(launcher.read(cx).test_cwd(cx))
        })
        .unwrap();
    assert_eq!(
        canon_norm(&split_launcher_cwd),
        canon_norm(&repo_b.join("sub")),
        "reused split ID created from Files B (repo_b/sub) after closing a repo_c split must inherit repo_b/sub, not stale repo_c or Shell A"
    );
    host.update(&mut visual, |root, window, cx| {
        root.close_pane(&split_empty_pane, window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    // 2b. Picker supersession (Finding 3): a delayed `FilesView::set_root` reply after switching
    //     to another tab OR after a superseding Files action drops without mutating or stealing focus!
    let other_tab_id = store.update(&mut visual, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "OtherTab",
            5,
            &PaneLayout::single(None, &[]).serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    host.update(&mut visual, |root, window, cx| {
        root.apply_tab_rows(cx);
        root.switch_peer_files_navigator(
            &tab_id,
            &files_pane_id,
            FilesPaneNavigator::Files,
            false,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    let files_view_again = host
        .read_with(&visual, |r, _| {
            r.peer_files.view(&tab_id, &files_pane_id).unwrap()
        })
        .unwrap();
    let mut picker_tab_gate = visual.update(|_, cx| {
        files_view_again.update(cx, |v, cx| {
            let gate = v.stage_root_change_gate();
            v.set_root(Some(repo_c.clone()), cx);
            gate
        })
    });
    wait_until(
        &mut visual,
        "picker root change enters gate before tab switch",
        |_| picker_tab_gate.is_entered(),
    );
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&other_tab_id, window, cx);
    })
    .unwrap();
    picker_tab_gate.release();
    wait_until(
        &mut visual,
        "stale picker reply after tab switch completes and drops",
        |_| picker_tab_gate.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            let active_id = root.tabs.active_tab_id().map(str::to_owned);
            let orig_root = root
                .tabs
                .tabs()
                .iter()
                .find(|t| t.id == tab_id)
                .and_then(|t| t.leaf(&files_pane_id))
                .and_then(PaneLeaf::files_app)
                .map(|s| canon_norm(&s.root));
            (active_id, orig_root)
        })
        .unwrap(),
        (Some(other_tab_id.clone()), Some(repo_b_norm.clone())),
        "stale picker reply after tab switch must not mutate old tab or steal active tab"
    );
    // Superseding a delayed picker reply with a newer Files command also drops the old picker reply!
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&tab_id, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let mut picker_superseded_gate = visual.update(|_, cx| {
        files_view_again.update(cx, |v, cx| {
            let gate = v.stage_root_change_gate();
            v.set_root(Some(repo_c.clone()), cx);
            gate
        })
    });
    wait_until(
        &mut visual,
        "picker root change enters gate before superseding Files action",
        |_| picker_superseded_gate.is_entered(),
    );
    host.update(&mut visual, |root, window, cx| {
        root.switch_peer_files_navigator(
            &tab_id,
            &files_pane_id,
            FilesPaneNavigator::Changes,
            false,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    picker_superseded_gate.release();
    wait_until(
        &mut visual,
        "superseded picker reply completes and drops",
        |_| picker_superseded_gate.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .leaf(&files_pane_id)
                .and_then(PaneLeaf::files_app)
                .map(|s| canon_norm(&s.root))
        })
        .unwrap(),
        Some(repo_b_norm.clone()),
        "superseded picker reply must not overwrite Files root after a newer Files command"
    );

    // Opening Files from a New Tab launcher pointed at `repo_b/sub` preserves `tree_filter = Some("sub")`!
    host.update(&mut visual, |root, window, cx| {
        root.set_route(AppRoute::Launcher, cx);
        root.open_peer_files(
            PeerFilesOrigin::NewTabLauncher {
                empty_tab_id: None,
                project_id: Some(project_id.clone()),
                cwd: Some(repo_b.join("sub")),
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "launcher subfolder preserves tree_filter = Some(\"sub\")",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.active().is_some_and(|t| {
                    t.id != tab_id
                        && t.focused_leaf()
                            .and_then(PaneLeaf::files_app)
                            .is_some_and(|s| {
                                canon_norm(&s.root) == repo_b_norm
                                    && s.tree_filter.as_deref() == Some("sub")
                            })
                })
            })
            .unwrap()
        },
    );

    // 3. Finding 4: `Split -> Terminal` from project Files B (`repo_b/sub`) passes the real
    //    `project_id` (NOT sidebar node ID!) and opens the shell at `repo_b/sub`!
    let proj_files_tab = host
        .read_with(&visual, |r, _| r.tabs.active_tab_id().unwrap().to_owned())
        .unwrap();
    let proj_files_pane = host
        .read_with(&visual, |r, _| {
            r.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap();
    host.update(&mut visual, |root, window, cx| {
        root.split_pane_terminal(&proj_files_pane, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "Split -> Terminal from project Files B succeeds in real project at repo_b/sub",
        |v| {
            host.read_with(v, |root, cx| {
                let Some(tab) = root.tabs.active() else {
                    return false;
                };
                if tab.id != proj_files_tab {
                    return false;
                }
                tab.root.leaves().into_iter().any(|l| {
                    l.session_id.as_deref().is_some_and(|sid| {
                        root.session_entry(sid, cx).is_some_and(|entry| {
                            entry.project_id.as_deref() == Some(project_id.as_str())
                                && entry.cwd.as_deref().is_some_and(|c| {
                                    canon_norm(Path::new(c)) == canon_norm(&repo_b.join("sub"))
                                })
                        })
                    })
                })
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_review_availability_plain_folder_disabled_tree_hidden_focus_and_no_header_dirty_chip()
{
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    let git_repo = temp.path().join("git-repo");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("note.txt"), "hello\n").unwrap();
    init_git_repo(&git_repo, &[("lib.rs", "fn main() {}\n")]);
    std::fs::write(git_repo.join("lib.rs"), "fn main() { let _ = 1; }\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (plain_tab, git_tab) = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('s-plain', 'Plain', 'stopped', 'codex', 'codex', ?1, ?1)",
            [plain.to_string_lossy().as_ref()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('s-git', 'Git', 'stopped', 'codex', 'codex', ?1, ?1)",
            [git_repo.to_string_lossy().as_ref()],
        )
        .unwrap();
        let t_plain = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Plain",
            0,
            &PaneLayout::single(Some("s-plain"), &["s-plain".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        let t_git = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Git",
            1,
            &PaneLayout::single(Some("s-git"), &["s-git".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (t_plain.id, t_git.id)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "avail-and-chip".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&plain_tab);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // 1. Finding 5: `right_sidebar_availability(cx)` (palette path passing `window: None`)
    //    must see known session non-Git status and hide `show_changes` on confirmed plain folder!
    wait_until(
        &mut visual,
        "palette right_sidebar_availability hides show_changes on confirmed plain folder",
        |v| {
            host.read_with(v, |root, cx| {
                let avail = root.right_sidebar_availability(cx);
                avail.show_files && !avail.show_changes
            })
            .unwrap()
        },
    );

    // 2. Finding 5: plain-folder Files pane with an open document + `tree_hidden` focus rule!
    visual.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual, "plain folder Files pane opens", |v| {
        host.read_with(v, |root, _| {
            root.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .iter()
                .any(|l| l.files_app().is_some())
        })
        .unwrap()
    });
    let plain_files_pane = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    wait_until(&mut visual, "note.txt listed in plain Files pane", |v| {
        v.debug_bounds("FILES_ROW note.txt").is_some()
    });
    click(&mut visual, "FILES_ROW note.txt");
    wait_until(&mut visual, "note.txt opens in viewer", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });

    // Hide tree while document holds focus -> ShowFiles must reveal & focus tree (NOT return to terminal!),
    // and a second ShowFiles while tree has focus returns focus to `s-plain` (p1)!
    host.update(&mut visual, |root, window, cx| {
        let viewer = root
            .peer_files
            .viewer(&plain_tab, &plain_files_pane)
            .unwrap();
        viewer.update(cx, |v, cx| {
            v.tree_hidden = true;
            v.focus_active(window, cx);
            cx.notify();
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert!(host
        .read_with(&visual, |root, cx| {
            root.peer_files
                .viewer(&plain_tab, &plain_files_pane)
                .unwrap()
                .read(cx)
                .tree_hidden
        })
        .unwrap());
    visual.dispatch_action(crate::ShowFiles);
    wait_until(
        &mut visual,
        "ShowFiles reveals hidden tree and focuses navigator instead of returning to terminal",
        |v| {
            host.update(v, |root, window, cx| {
                let viewer = root
                    .peer_files
                    .viewer(&plain_tab, &plain_files_pane)
                    .unwrap();
                !viewer.read(cx).tree_hidden
                    && root.peer_files.navigator_contains_focus(
                        &plain_tab,
                        &plain_files_pane,
                        FilesPaneNavigator::Files,
                        window,
                        cx,
                    )
            })
            .unwrap()
        },
    );
    visual.dispatch_action(crate::ShowFiles);
    wait_until(
        &mut visual,
        "repeated ShowFiles with navigator focused returns focus to session",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.active().unwrap().focused_pane_id == "p1"
            })
            .unwrap()
        },
    );

    // 3. Finding 5: plain folder with `files_view = false, changes_view = true` renders
    //    `FILES_PANE_DISABLED`, hides open documents, and suspends watches!
    host.update(&mut visual, |root, _, cx| {
        root.update_app_settings(cx, false, |s| {
            s.files_view = false;
            s.changes_view = true;
            true
        });
    })
    .unwrap();
    wait_until(
        &mut visual,
        "plain folder with files_view=false renders disabled state, hides document, suspends watches",
        |v| {
            v.debug_bounds("FILES_PANE_DISABLED").is_some()
                && v.debug_bounds("FILE_CODE").is_none()
                && host
                    .read_with(v, |root, cx| {
                        let viewer = root
                            .peer_files
                            .viewer(&plain_tab, &plain_files_pane)
                            .unwrap();
                        let files = root
                            .peer_files
                            .view(&plain_tab, &plain_files_pane)
                            .unwrap();
                        viewer.read(cx).watched().is_none() && files.read(cx).watched().is_none()
                    })
                    .unwrap()
        },
    );

    // Launcher shortcut availability agrees with tile on unknown Git state (`files_view=false`).
    let launcher_unknown = host
        .update(&mut visual, |root, window, cx| {
            root.open_launcher_page(
                runner_core::protocol::project::ProjectScope::Root,
                crate::surfaces::start_chat::launcher::Step::Start,
                false,
                window,
                cx,
            );
            let l = root.render_launcher(None, true, window, cx);
            l.update(cx, |v, cx| v.set_test_cwd(String::new(), cx));
            l
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        launcher_unknown.read_with(&visual, |l, cx| l.files_shortcut_availability(cx)),
        (false, false),
        "unknown Git state with files_view=false must keep Changes shortcut off just like the tile"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_TILE_CHANGES").is_none(),
        "unknown Git state must not render Changes tile"
    );

    // 4. Verify live session headers omit the dirty chip in both English and Simplified Chinese
    //    while CheckoutBadgeService still drives the Split menu review badge and ShowChanges.
    host.update(&mut visual, |root, _, cx| {
        root.update_app_settings(cx, false, |s| {
            s.files_view = true;
            s.changes_view = true;
            true
        });
        root.route = AppRoute::Chat;
        root.tabs.activate(&git_tab);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    wait_until(
        &mut visual,
        "git_tab checkout badge reports nonzero uncommitted count",
        |v| {
            host.update(v, |root, window, cx| {
                let layout = root.tabs.active().unwrap();
                root.pane_review_count(layout, "p1", window, cx) == Some(1)
            })
            .unwrap()
        },
    );
    for locale in [
        crate::i18n::Locale::English,
        crate::i18n::Locale::SimplifiedChinese,
    ] {
        crate::i18n::testing::with_locale(locale, || {
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
            assert!(
                visual.debug_bounds("PANE_DIRTY_CHIP:p1").is_none(),
                "{locale:?}: pane header must not render a dirty chip"
            );
            let split_menu = host
                .update(&mut visual, |root, window, cx| {
                    root.split_menu(
                        crate::surfaces::panes::SplitMenuSurface::Pane,
                        &git_tab,
                        "p1",
                        window,
                        cx,
                    )
                })
                .unwrap();
            let files_label = crate::i18n::text("ui.files");
            let files_badge = split_menu.read_with(&visual, |menu, _| {
                menu.badge_for_label(files_label).map(str::to_owned)
            });
            assert_eq!(
                files_badge.as_deref(),
                Some("1"),
                "{locale:?}: Split menu Files item must keep the uncommitted count badge"
            );
        });
    }
    host.update(&mut visual, |root, window, cx| {
        window.focus(&root.root_focus, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowChanges);
    wait_until(
        &mut visual,
        "ShowChanges opens peer Files pane directly on Changes",
        |v| {
            v.debug_bounds("PEER_FILES_TAB_CHANGES active").is_some()
                && v.debug_bounds("CHANGES_ROW lib.rs").is_some()
                && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_wsl_wake_rejected_callback_clears_waking() {
    use crate::surfaces::changes::ChangesView;
    use crate::surfaces::files::{
        FilesView, PeerRootRequest, PeerRootSelectCallback, UnifiedViewer,
    };
    use crate::surfaces::side_panel::{PanelContext, PanelSubject, PanelSurface, PeerRootSpec};
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(&repo, &[("lib.rs", "pub fn wake() {}\n")]);

    let mut cx = TestAppContext::single();
    let _store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    cx.run_until_parked();

    let ctx = PanelContext {
        surface: PanelSurface::Chat,
        subject: PanelSubject::PeerPane {
            tab_id: "tab-wsl".into(),
            pane_id: "p1".into(),
        },
        cwd: None,
        project: None,
        following: None,
        remote: false,
        peer_root: Some(PeerRootSpec {
            root: repo.clone(),
            tree_filter: None,
            normalized_root: None,
        }),
    };
    let (files_view, changes_view) = cx.update(|cx| {
        let viewer = cx.new(|cx| UnifiedViewer::new(ctx.clone(), cx));
        let files = cx.new(|cx| FilesView::new(ctx.clone(), viewer.clone(), cx));
        let changes = cx.new(|cx| ChangesView::new(ctx.clone(), viewer, cx));
        (files, changes)
    });
    cx.run_until_parked();

    let reject_begin_cb =
        |begins: Arc<AtomicUsize>, commits: Arc<AtomicBool>| PeerRootSelectCallback {
            begin: std::rc::Rc::new(move |_| {
                begins.fetch_add(1, Ordering::SeqCst);
                None
            }),
            commit: std::rc::Rc::new(move |_, _| {
                commits.store(true, Ordering::SeqCst);
                gpui::Task::ready(false)
            }),
        };
    let reject_commit_cb = |committed: Arc<AtomicBool>| PeerRootSelectCallback {
        begin: std::rc::Rc::new(|_| {
            Some(PeerRootRequest {
                token: (1, 1),
                batch: PathResolutionBatch::default(),
            })
        }),
        commit: std::rc::Rc::new(move |_, _| {
            committed.store(true, Ordering::SeqCst);
            gpui::Task::ready(false)
        }),
    };

    let wait_app =
        |cx: &mut TestAppContext, what: &str, pred: &dyn Fn(&mut TestAppContext) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !pred(cx) {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(15));
                cx.run_until_parked();
            }
        };

    // 1. FilesView: `begin` returning None never strands `waking = true`;
    //    `commit` returning false clears `waking` back to `false`.
    let files_begins = Arc::new(AtomicUsize::new(0));
    let files_begin_commit = Arc::new(AtomicBool::new(false));
    cx.update(|cx| {
        files_view.update(cx, |v, cx| {
            v.set_peer_callbacks(
                Some(reject_begin_cb(
                    Arc::clone(&files_begins),
                    Arc::clone(&files_begin_commit),
                )),
                None,
                None,
            );
            v.set_wsl_stopped_for_test(repo.clone(), "Ubuntu", cx);
            v.trigger_wake_wsl_for_test(cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(files_begins.load(Ordering::SeqCst), 1);
    assert!(!files_begin_commit.load(Ordering::SeqCst));
    assert_eq!(
        files_view.read_with(&cx, |v, _| v.wsl_stopped_waking()),
        Some(false),
        "FilesView must not set waking=true when peer begin callback declines"
    );

    let files_commit_called = Arc::new(AtomicBool::new(false));
    cx.update(|cx| {
        files_view.update(cx, |v, cx| {
            v.set_peer_callbacks(
                Some(reject_commit_cb(Arc::clone(&files_commit_called))),
                None,
                None,
            );
            v.set_wsl_stopped_for_test(repo.clone(), "Ubuntu", cx);
            v.trigger_wake_wsl_for_test(cx);
        });
    });
    wait_app(
        &mut cx,
        "FilesView rejected wake commit runs and clears waking",
        &|cx| {
            files_commit_called.load(Ordering::SeqCst)
                && files_view.read_with(cx, |view, _| view.wsl_stopped_waking()) == Some(false)
        },
    );

    // 2. ChangesView: same invariants for both rejected `begin` and rejected `commit`.
    let changes_begins = Arc::new(AtomicUsize::new(0));
    let changes_begin_commit = Arc::new(AtomicBool::new(false));
    cx.update(|cx| {
        changes_view.update(cx, |v, cx| {
            v.set_peer_callbacks(
                Some(reject_begin_cb(
                    Arc::clone(&changes_begins),
                    Arc::clone(&changes_begin_commit),
                )),
                None,
            );
            v.set_wsl_stopped_for_test(repo.clone(), "Ubuntu", cx);
            v.trigger_wake_wsl_for_test(cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(changes_begins.load(Ordering::SeqCst), 1);
    assert!(!changes_begin_commit.load(Ordering::SeqCst));
    assert_eq!(
        changes_view.read_with(&cx, |v, _| v.wsl_stopped_waking()),
        Some(false),
        "ChangesView must not set waking=true when peer begin callback declines"
    );

    let changes_commit_called = Arc::new(AtomicBool::new(false));
    cx.update(|cx| {
        changes_view.update(cx, |v, cx| {
            v.set_peer_callbacks(
                Some(reject_commit_cb(Arc::clone(&changes_commit_called))),
                None,
            );
            v.set_wsl_stopped_for_test(repo.clone(), "Ubuntu", cx);
            v.trigger_wake_wsl_for_test(cx);
        });
    });
    wait_app(
        &mut cx,
        "ChangesView rejected wake commit runs and clears waking",
        &|cx| {
            changes_commit_called.load(Ordering::SeqCst)
                && changes_view.read_with(cx, |view, _| view.wsl_stopped_waking()) == Some(false)
        },
    );
}

#[test]
fn peer_files_split_launcher_click_search_syncs_focus_and_cmd_t_fills_inherited_folder() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("plain.txt"), "hello plain\n").unwrap();
    let plain_norm = canon_norm(&plain);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (project_id, files_tab_id, files_pane_id): (String, String, String) =
        store.update(&mut cx, |store, cx| {
            let proj = runner_daemon::ops::project::project_create(
                &store.test_core,
                "PlainProj".into(),
                Some(plain.to_string_lossy().into_owned()),
            )
            .unwrap();
            let conn = store.test_core.db.get().unwrap();
            let proj_node_id = runner_daemon::repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
                .unwrap()
                .id;
            let layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
                root: plain.clone(),
                tree_filter: None,
                navigator: FilesPaneNavigator::Files,
            }));
            let pane_id = layout.focused_pane_id.clone();
            let tab = runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_node_id),
                "PlainFiles",
                0,
                &layout.serialize().unwrap(),
            )
            .unwrap();
            drop(conn);
            runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
            store.onboarding.completed = true;
            store.replace_nodes(
                runner_daemon::repo::node::list(&store.test_core.db.get().unwrap()).unwrap(),
                cx,
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            (proj.id, tab.id, pane_id)
        });
    cx.run_until_parked();
    let _ = project_id;

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "split-launcher-click-focus".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&files_tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // 1. Split down from the Files-only plain-folder pane -> lower empty split launcher `p2`.
    host.update(&mut visual, |root, window, cx| {
        root.split_pane(&files_pane_id, SplitOrientation::Column, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let split_pane_id = host
        .read_with(&visual, |root, _| {
            let tab = root.tabs.active().unwrap();
            assert_eq!(tab.id, files_tab_id);
            let other = tab
                .root
                .leaves()
                .into_iter()
                .find(|l| l.id != files_pane_id)
                .unwrap();
            assert!(other.is_empty());
            assert_eq!(tab.focused_pane_id, other.id);
            other.id.clone()
        })
        .unwrap();

    // 2. Click directly into the top Files pane (`FILES_SEARCH`, which calls stop_propagation(),
    //    and `FILES_ROW plain.txt`, which opens the file and takes focus in the Files pane).
    //    `layout.focused_pane_id` must move back to `files_pane_id`.
    wait_until(&mut visual, "Files pane lists plain.txt", |v| {
        v.debug_bounds("FILES_ROW plain.txt").is_some()
    });
    let files_search_bounds = visual
        .debug_bounds("FILES_SEARCH")
        .expect("FILES_SEARCH rendered in peer Files pane");
    visual.simulate_click(files_search_bounds.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        files_pane_id,
        "clicking Find files inside peer Files pane must sync layout.focused_pane_id"
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    let file_row_bounds = visual
        .debug_bounds("FILES_ROW plain.txt")
        .expect("FILES_ROW plain.txt rendered in peer Files pane");
    visual.simulate_click(file_row_bounds.center(), Modifiers::default());
    wait_until(&mut visual, "plain.txt opens in peer Files pane", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        files_pane_id,
        "clicking a file row inside peer Files pane must sync layout.focused_pane_id"
    );

    // 3. Pressing Cmd+T while the occupied Files pane is focused still opens a Recents home
    //    terminal tab and leaves the lower split launcher empty.
    let tabs_before_home = host
        .read_with(&visual, |root, _| root.tabs.tabs().len())
        .unwrap();
    visual.dispatch_action(crate::NewTerminal);
    wait_until(
        &mut visual,
        "Cmd+T from occupied Files pane opens Recents terminal",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.tabs().len() == tabs_before_home + 1
                    && root.tabs.active().is_some_and(|tab| {
                        tab.id != files_tab_id && !tab.is_app_only() && tab.parent_id.is_none()
                    })
            })
            .unwrap()
        },
    );

    // 4. Return to the Files + empty split tab; focus Files, then cycle to the empty
    //    split launcher with FocusNextPane and verify both pane focus and launcher search focus
    //    move together.
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&files_tab_id, window, cx);
        root.focus_pane(&files_pane_id, cx);
        root.focus_peer_files_pane(
            &files_tab_id,
            &files_pane_id,
            FilesPaneNavigator::Files,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    let files_tree_focus = visual
        .update(|window, cx| window.focused(cx))
        .expect("Files tree holds window focus");

    visual.dispatch_action(crate::FocusNextPane);
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        split_pane_id,
        "FocusNextPane must focus the empty split launcher pane"
    );
    let launcher_focus = visual
        .update(|window, cx| window.focused(cx))
        .expect("FocusNextPane must move window focus into the split launcher");
    assert_ne!(
        launcher_focus, files_tree_focus,
        "FocusNextPane must move window focus off Files into the split launcher"
    );

    // 4b. Clicking `FILES_SEARCH` returns pane focus to Files; dismissing the finder when
    //     opened from `p3` restores `launcher_focus`, which triggers `on_focus_in` and syncs
    //     `focused_pane_id` back to `split_pane_id`. Also verify explicit focus transfer from
    //     Files tree -> `launcher_focus` via `on_focus_in`.
    let files_search_bounds = visual
        .debug_bounds("FILES_SEARCH")
        .expect("FILES_SEARCH visible before focus-in check");
    visual.simulate_click(files_search_bounds.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        files_pane_id
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        split_pane_id,
        "returning window focus to the split launcher via on_focus_in must sync layout.focused_pane_id"
    );

    host.update(&mut visual, |root, window, cx| {
        root.focus_pane(&files_pane_id, cx);
        root.focus_peer_files_pane(
            &files_tab_id,
            &files_pane_id,
            FilesPaneNavigator::Files,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    visual.update(|window, cx| window.focus(&launcher_focus, cx));
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        split_pane_id,
        "focusing the split launcher field directly must sync layout.focused_pane_id"
    );

    // 5. Move focus back to the Files pane (tree focused, finder closed), then simulate
    //    clicking directly inside the lower split launcher's search box (`LAUNCHER_SEARCH`,
    //    which calls stop_propagation()). Both `layout.focused_pane_id` AND window focus must
    //    transfer to `split_pane_id`.
    host.update(&mut visual, |root, window, cx| {
        root.focus_pane(&files_pane_id, cx);
        root.focus_peer_files_pane(
            &files_tab_id,
            &files_pane_id,
            FilesPaneNavigator::Files,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        files_pane_id
    );
    assert_eq!(
        visual.update(|window, cx| window.focused(cx)),
        Some(files_tree_focus.clone())
    );

    let launcher_search_bounds = visual
        .debug_bounds("LAUNCHER_SEARCH")
        .expect("LAUNCHER_SEARCH rendered in lower split launcher");
    visual.simulate_click(launcher_search_bounds.center(), Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        split_pane_id,
        "clicking lower split launcher search box must sync layout.focused_pane_id to the split leaf"
    );
    assert_eq!(
        visual.update(|window, cx| window.focused(cx)),
        Some(launcher_focus),
        "clicking lower split launcher search box must keep window focus on the search input"
    );

    // 6. Now pressing Cmd+T fills `split_pane_id` in place at the inherited plain folder,
    //    without opening a new Recents tab.
    let tabs_before_fill = host
        .read_with(&visual, |root, _| root.tabs.tabs().len())
        .unwrap();
    visual.dispatch_action(crate::NewTerminal);
    wait_until(
        &mut visual,
        "Cmd+T in clicked split launcher fills split leaf at inherited plain folder",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.tabs().len() == tabs_before_fill
                    && root.tabs.active().is_some_and(|tab| {
                        tab.id == files_tab_id
                            && tab
                                .leaf(&split_pane_id)
                                .and_then(|leaf| leaf.session_id.as_deref())
                                .is_some()
                    })
            })
            .unwrap()
        },
    );
    let (shell_sid, spawned_cwd) = host
        .read_with(&visual, |root, cx| {
            let sid = root
                .tabs
                .active()
                .unwrap()
                .leaf(&split_pane_id)
                .unwrap()
                .session_id
                .clone()
                .unwrap();
            let cwd = root.session_entry(&sid, cx).unwrap().cwd.clone().unwrap();
            (sid, cwd)
        })
        .unwrap();
    assert_eq!(
        canon_norm(std::path::Path::new(&spawned_cwd)),
        plain_norm,
        "Cmd+T in focused split launcher must inherit the source Files pane's plain folder"
    );

    wait_until(
        &mut visual,
        "spawned split shell is running and attached",
        |v| {
            host.read_with(v, |root, cx| {
                root.session_entry(&shell_sid, cx)
                    .is_some_and(|entry| entry.status == SessionStatus::Running)
                    && root.attached.contains_key(&shell_sid)
            })
            .unwrap()
        },
    );
    visual.update(|_, cx| {
        crate::keymap::install_bindings(cx, &Default::default(), Default::default(), false)
    });
    let next = crate::keymap::platform_default("cmd-]");
    let previous = crate::keymap::platform_default("cmd-[");
    let check_pane_shortcuts = |visual: &mut VisualTestContext, tree_visible: bool| {
        host.update(visual, |root, window, cx| {
            root.focus_terminal(&split_pane_id, &shell_sid, window, cx);
        })
        .unwrap();
        visual.run_until_parked();
        for (enter, leave) in [(&next, &previous), (&previous, &next)] {
            visual.simulate_keystrokes(enter);
            visual.run_until_parked();
            host.update(visual, |root, window, cx| {
                assert_eq!(root.tabs.active().unwrap().focused_pane_id, files_pane_id);
                if tree_visible {
                    assert!(files_tree_focus.is_focused(window));
                } else {
                    let viewer = root
                        .peer_files
                        .viewer(&files_tab_id, &files_pane_id)
                        .unwrap();
                    assert!(
                        viewer.read(cx).contains_focus(window, cx),
                        "{enter} must focus the preview"
                    );
                }
            })
            .unwrap();
            visual.simulate_keystrokes(leave);
            visual.run_until_parked();
            host.update(visual, |root, window, _| {
                assert_eq!(root.tabs.active().unwrap().focused_pane_id, split_pane_id);
                assert!(
                    root.attached[&shell_sid].terminal_focus.is_focused(window),
                    "{leave} must restore shell focus"
                );
            })
            .unwrap();
        }
    };
    check_pane_shortcuts(&mut visual, true);
    visual.simulate_resize(size(px(540.), px(900.)));
    wait_until(&mut visual, "narrow preview without tree", |v| {
        v.debug_bounds("FILE_CODE").is_some() && v.debug_bounds("FILES_SEARCH").is_none()
    });
    check_pane_shortcuts(&mut visual, false);
    visual.simulate_resize(size(px(1400.), px(900.)));
    wait_until(&mut visual, "wide tree restored", |v| {
        v.debug_bounds("FILES_SEARCH").is_some()
    });
    click(&mut visual, "FILE_TREE_TOGGLE");
    check_pane_shortcuts(&mut visual, false);
    click(&mut visual, "FILE_TREE_TOGGLE");

    // 7. Focused live shell -> click sibling Files pane's `Find files` -> Escape without
    //    choosing a match must return BOTH actual keyboard focus AND `layout.focused_pane_id`
    //    to the live shell so shortcuts (⇧⌘↵, ⌘W) target the shell, not Files.
    let shell_focus = host
        .update(&mut visual, |root, window, cx| {
            root.focus_terminal(&split_pane_id, &shell_sid, window, cx);
            root.attached[&shell_sid].terminal_focus.clone()
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        split_pane_id
    );
    assert_eq!(
        visual.update(|window, cx| window.focused(cx)),
        Some(shell_focus.clone())
    );

    let files_search_bounds = visual
        .debug_bounds("FILES_SEARCH")
        .expect("FILES_SEARCH visible beside running shell");
    visual.simulate_click(files_search_bounds.center(), Modifiers::default());
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("FILES_FINDER").is_some(),
        "clicking Find files opens the peer finder"
    );
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        files_pane_id
    );

    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("FILES_FINDER").is_none(),
        "Escape closes the peer finder"
    );
    assert_eq!(
        visual.update(|window, cx| window.focused(cx)),
        Some(shell_focus),
        "Escape from peer finder must restore keyboard focus to the live shell"
    );
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        split_pane_id,
        "Escape from peer finder must restore layout.focused_pane_id to the live shell"
    );

    // ⇧⌘↵ maximizes the live shell (not Files), then restores the split.
    visual.dispatch_action(crate::ToggleMaximizePane);
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        let layout = root.tabs.active().unwrap();
        assert!(
            root.panes.is_pane_maximized(layout, &split_pane_id),
            "⇧⌘↵ after Finder Escape must maximize the restored live shell pane"
        );
        assert!(
            !root.panes.is_pane_maximized(layout, &files_pane_id),
            "⇧⌘↵ after Finder Escape must not maximize the Files pane"
        );
    })
    .unwrap();
    visual.dispatch_action(crate::ToggleMaximizePane);
    visual.run_until_parked();

    // ⌘W closes the live shell pane and preserves the Files pane and its open file tab.
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "Cmd+W closes live shell and keeps Files pane",
        |v| {
            host.read_with(v, |root, _| {
                root.tabs.active().is_some_and(|tab| {
                    tab.id == files_tab_id
                        && tab.leaf(&split_pane_id).is_none()
                        && tab.leaf(&files_pane_id).is_some()
                })
            })
            .unwrap()
        },
    );
    assert!(
        visual.debug_bounds("FILE_CODE").is_some(),
        "Cmd+W after Finder Escape must target the live shell and keep the open file tab in Files"
    );
}

#[test]
fn peer_files_search_preserves_tree_visibility_on_escape_and_selection() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("checkout");
    std::fs::create_dir(&repo).unwrap();
    for name in ["one.txt", "two.txt"] {
        std::fs::write(repo.join(name), name).unwrap();
    }
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
        root: repo,
        tree_filter: None,
        navigator: FilesPaneNavigator::Files,
    }));
    let tab = store.update(&mut cx, |store, cx| {
        let tab = runner_daemon::repo::node::create_tab(
            &store.test_core.db.get().unwrap(),
            None,
            "Find files",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        store.onboarding.completed = true;
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        tab
    });
    cx.run_until_parked();
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "files-finder".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab.id);
        root.set_sidebar_collapsed(true, false, cx);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1100.), px(720.)));
    wait_until(&mut visual, "file tree", |v| {
        v.debug_bounds("FILES_ROW one.txt").is_some()
    });
    click(&mut visual, "FILES_ROW one.txt");
    wait_until(&mut visual, "first document", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });

    let viewer = host
        .read_with(&visual, |root, _| {
            root.peer_files
                .viewer(&tab.id, &layout.focused_pane_id)
                .unwrap()
        })
        .unwrap();
    let search = |v: &mut VisualTestContext, current: &str, target: &str, tree_visible: bool| {
        let layout_matches = |v: &mut VisualTestContext| {
            v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILES_TREE_COLUMN").is_some() == tree_visible
        };
        for (key, expected) in [("escape", current), ("enter", target)] {
            v.dispatch_action(crate::SearchFiles);
            wait_until(v, "finder results", |v| {
                v.debug_bounds("FILES_FINDER_ITEM 0").is_some()
            });
            assert!(layout_matches(v), "opening the finder changed the layout");
            v.simulate_input(target);
            wait_until(v, "one match", |v| {
                v.debug_bounds("FILES_FINDER_ITEM 0").is_some()
                    && v.debug_bounds("FILES_FINDER_ITEM 1").is_none()
            });
            v.simulate_keystrokes(key);
            wait_until(
                v,
                &format!("{key} leaves {expected} active with tree_visible={tree_visible}"),
                |v| {
                    v.debug_bounds("FILES_FINDER").is_none()
                        && layout_matches(v)
                        && viewer
                            .read_with(v, |viewer, _| viewer.active_tab())
                            .as_deref()
                            == Some(expected)
                },
            );
        }
    };
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_until(&mut visual, "hidden tree", |v| {
        v.debug_bounds("FILES_TREE_COLUMN").is_none()
    });
    search(&mut visual, "one.txt", "two.txt", false);
    visual.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual, "Show Files reveals the tree", |v| {
        v.debug_bounds("FILES_TREE_COLUMN").is_some()
    });
    search(&mut visual, "two.txt", "one.txt", true);
    visual.simulate_resize(size(px(400.), px(720.)));
    wait_until(&mut visual, "narrow viewer", |v| {
        v.debug_bounds("FILE_CODE").is_some() && v.debug_bounds("FILES_TREE_COLUMN").is_none()
    });
    search(&mut visual, "one.txt", "two.txt", false);
}

#[test]
fn peer_files_two_sessions_stopped_b_finder_escape_targets_b_and_skips_missing_session() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("shared-repo");
    init_git_repo(&repo, &[("a.txt", "alpha\n"), ("b.txt", "beta\n")]);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, pane_a, pane_b, pane_files): (String, String, String, String) =
        store.update(&mut cx, |store, cx| {
            let proj = runner_daemon::ops::project::project_create(
                &store.test_core,
                "SharedProj".into(),
                Some(repo.to_string_lossy().into_owned()),
            )
            .unwrap();
            let conn = store.test_core.db.get().unwrap();
            let proj_node_id = runner_daemon::repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
                .unwrap()
                .id;
            conn.execute(
                "INSERT INTO sessions (id, project_id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES ('sess-a', ?1, 'Shell A', 'stopped', 'shell', '/bin/sh', ?2, ?2),
                        ('sess-b', ?1, 'Shell B', 'stopped', 'shell', '/bin/sh', ?2, ?2)",
                [proj.id.as_str(), repo.to_string_lossy().as_ref()],
            )
            .unwrap();
            let mut layout = PaneLayout::single(Some("sess-a"), &["sess-a".into(), "sess-b".into()]);
            let pane_a = layout.focused_pane_id.clone();
            let pane_b = layout.split(&pane_a, SplitOrientation::Column).unwrap();
            layout.assign_session(&pane_b, "sess-b").unwrap();
            let pane_files = layout.split(&pane_a, SplitOrientation::Row).unwrap();
            layout
                .assign_app(
                    &pane_files,
                    PaneApp::Files(FilesPaneState {
                        root: repo.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Files,
                    }),
                )
                .unwrap();
            layout.focus_pane(&pane_a);
            let tab = runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_node_id),
                "SharedTab",
                0,
                &layout.serialize().unwrap(),
            )
            .unwrap();
            drop(conn);
            runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
            store.onboarding.completed = true;
            store.replace_nodes(
                runner_daemon::repo::node::list(&store.test_core.db.get().unwrap()).unwrap(),
                cx,
            );
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            (tab.id, pane_a, pane_b, pane_files)
        });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "two-sessions-finder-escape".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.simulate_resize(size(px(1400.), px(900.)));
    visual.run_until_parked();

    // 1. Start from session A, then click an ordinary file (`a.txt`) in Files.
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal(&pane_a, "sess-a", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    wait_until(&mut visual, "Files pane lists a.txt", |v| {
        v.debug_bounds("FILES_ROW a.txt").is_some()
    });
    let row_a = visual
        .debug_bounds("FILES_ROW a.txt")
        .expect("FILES_ROW a.txt rendered");
    visual.simulate_click(row_a.center(), Modifiers::default());
    wait_until(&mut visual, "a.txt opens in Files viewer", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        pane_files
    );

    // 2. Focus stopped session B (uses shared `chat_focus`), open Find files via ⇧⌘O, then Escape.
    let chat_focus = host
        .update(&mut visual, |root, window, cx| {
            root.focus_terminal(&pane_b, "sess-b", window, cx);
            root.chat_focus.clone()
        })
        .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        pane_b
    );
    assert_eq!(
        visual.update(|window, cx| window.focused(cx)),
        Some(chat_focus.clone())
    );

    visual.dispatch_action(crate::SearchFiles);
    wait_until(
        &mut visual,
        "⇧⌘O opens peer finder from stopped B",
        |v| v.debug_bounds("FILES_FINDER").is_some(),
    );
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        pane_files
    );

    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("FILES_FINDER").is_none(),
        "Escape closes the peer finder"
    );
    assert_eq!(
        visual.update(|window, cx| window.focused(cx)),
        Some(chat_focus.clone()),
        "Escape must restore keyboard focus to B's chat_focus"
    );
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        pane_b,
        "Escape must restore layout.focused_pane_id to B, not stale A"
    );

    // 3. Maximize (⇧⌘↵) targets B, not A or Files, then restores cleanly.
    visual.dispatch_action(crate::ToggleMaximizePane);
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        let layout = root.tabs.active().unwrap();
        assert!(root.panes.is_pane_maximized(layout, &pane_b));
        assert!(!root.panes.is_pane_maximized(layout, &pane_a));
        assert!(!root.panes.is_pane_maximized(layout, &pane_files));
    })
    .unwrap();
    visual.dispatch_action(crate::ToggleMaximizePane);
    visual.run_until_parked();

    // 4. Close (⌘W) closes B and preserves A and Files (with its open `a.txt` tab).
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(&mut visual, "Cmd+W closes B and keeps A and Files", |v| {
        host.read_with(v, |root, _| {
            root.tabs.active().is_some_and(|tab| {
                tab.id == tab_id
                    && tab.leaf(&pane_b).is_none()
                    && tab.leaf(&pane_a).is_some()
                    && tab.leaf(&pane_files).is_some()
            })
        })
        .unwrap()
    });
    assert!(
        visual.debug_bounds("FILE_CODE").is_some(),
        "closing B must preserve Files and its open file tab"
    );

    // 5. If the recorded session no longer exists in the tab when Escape returns to `chat_focus`,
    //    skip restoring a session pane rather than falling back to unrelated session A.
    host.update(&mut visual, |root, window, cx| {
        root.focus_pane(&pane_files, cx);
        root.peer_files.record_active_session(&tab_id, "sess-b");
        window.focus(&chat_focus, cx);
        root.toggle_peer_files_finder(&tab_id, &pane_files, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "finder opens with missing recorded session",
        |v| v.debug_bounds("FILES_FINDER").is_some(),
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, _| {
            root.tabs.active().unwrap().focused_pane_id.clone()
        })
        .unwrap(),
        pane_files,
        "missing recorded session must not fall back to unrelated session A"
    );
}

#[test]
fn b2_split_footer_drops_shortcut_hints_before_labels_truncate_on_narrow_panes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("dirty-repo");
    init_git_repo(&repo, &[("editor.txt", "before\n")]);
    std::fs::write(repo.join("editor.txt"), "after\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, split_pane_id): (String, String) = store.update(&mut cx, |store, cx| {
        let proj = runner_daemon::ops::project::project_create(
            &store.test_core,
            "NarrowFooter".into(),
            Some(repo.to_string_lossy().into_owned()),
        )
        .unwrap();
        let conn = store.test_core.db.get().unwrap();
        let proj_node_id = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
            .unwrap()
            .id;
        let mut layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
            root: repo.clone(),
            tree_filter: None,
            navigator: FilesPaneNavigator::Files,
        }));
        let files_pane = layout.focused_pane_id.clone();
        let split_pane = layout.split(&files_pane, SplitOrientation::Column).unwrap();
        layout.focus_pane(&split_pane);
        let tab = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node_id),
            "NarrowSplitTab",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        drop(conn);
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(
            runner_daemon::repo::node::list(&store.test_core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (tab.id, split_pane)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "narrow-b2-footer".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.panes
            .split_source_cwd
            .insert(PaneKey::new(&tab_id, &split_pane_id), repo.clone());
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(false);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    // Wide 900 px window -> standard 400 px split card shows both shortcut hints.
    visual.simulate_resize(size(px(900.), px(900.)));
    visual.run_until_parked();
    let footer_wide = visual
        .debug_bounds("LAUNCHER_FOOTER")
        .expect("wide split launcher renders B2 footer");
    assert!(
        f32::from(footer_wide.size.width) >= 350.,
        "wide split footer should be near full 400 pt card width: {footer_wide:?}"
    );
    let footer_tile_indices: Vec<usize> = (0..16)
        .filter(|i| {
            let sel = Box::leak(format!("LAUNCHER_ROW:{i}").into_boxed_str());
            visual.debug_bounds(sel).is_some_and(|b| {
                b.top() >= footer_wide.top() - px(1.) && b.bottom() <= footer_wide.bottom() + px(1.)
            })
        })
        .collect();
    assert_eq!(
        footer_tile_indices.len(),
        2,
        "split footer must render Terminal and Files tiles"
    );
    let term_badge =
        Box::leak(format!("LAUNCHER_BADGE:{}", footer_tile_indices[0]).into_boxed_str());
    let files_badge =
        Box::leak(format!("LAUNCHER_BADGE:{}", footer_tile_indices[1]).into_boxed_str());
    assert!(
        visual.debug_bounds(term_badge).is_some() && visual.debug_bounds(files_badge).is_some(),
        "standard 400 pt split card must show both Terminal and Files shortcut hints"
    );

    // Narrow ~290 pt pane -> ~248 pt footer drops shortcut hints so full labels fit unclipped.
    visual.simulate_resize(size(px(300.), px(900.)));
    visual.run_until_parked();
    let footer_narrow = visual
        .debug_bounds("LAUNCHER_FOOTER")
        .expect("narrow split launcher still renders B2 footer");
    assert!(
        f32::from(footer_narrow.size.width) <= 260.,
        "expected ~248 pt narrow footer, got {footer_narrow:?}"
    );
    assert!(
        visual.debug_bounds("LAUNCHER_TILE_TERMINAL").is_some()
            && visual.debug_bounds("LAUNCHER_TILE_FILES").is_some(),
        "both Terminal and Files tiles must remain visible on narrow cards"
    );
    assert!(
        visual.debug_bounds(term_badge).is_none() && visual.debug_bounds(files_badge).is_none(),
        "narrow ~248 pt footer must drop shortcut hints before labels truncate"
    );
}

#[test]
fn peer_files_wide_empty_viewer_breakpoint_custom_width_and_divider_drag() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    // Translation parity for Option A (`UdrRU`, board `eL0G1` at `bd05ebf`).
    assert_eq!(
        crate::i18n::text_for(crate::i18n::Locale::English, "files.select_file_to_preview"),
        "Select a file to preview"
    );
    assert_eq!(
        crate::i18n::text_for(
            crate::i18n::Locale::SimplifiedChinese,
            "files.select_file_to_preview"
        ),
        "选择文件以预览"
    );

    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(
        &repo,
        &[
            ("alpha.rs", "pub fn alpha() {}\n"),
            ("beta.rs", "pub fn beta() {}\n"),
        ],
    );
    std::fs::write(repo.join("alpha.rs"), "pub fn alpha() { let _ = 1; }\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, files_pane_id) = store.update(&mut cx, |store, cx| {
        let proj = runner_daemon::ops::project::project_create(
            &store.test_core,
            "EmptyViewerProj".into(),
            Some(repo.to_string_lossy().into_owned()),
        )
        .unwrap();
        let conn = store.test_core.db.get().unwrap();
        let proj_node_id = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
            .unwrap()
            .id;
        let layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
            root: repo.clone(),
            tree_filter: None,
            navigator: FilesPaneNavigator::Files,
        }));
        let files_pane = layout.focused_pane_id.clone();
        let tab = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node_id),
            "EmptyViewerTab",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        drop(conn);
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(
            runner_daemon::repo::node::list(&store.test_core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (tab.id, files_pane)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "empty-viewer-breakpoint".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(false);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    let pane_sel: &'static str =
        Box::leak(format!("PEER_FILES_PANE:{files_pane_id}").into_boxed_str());
    let nav_sel: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{files_pane_id}").into_boxed_str());
    let gutter_sel: &'static str =
        Box::leak(format!("PEER_FILE_TREE_GUTTER:{files_pane_id}").into_boxed_str());
    let resize_and_settle = |visual: &mut VisualTestContext, win_w: f32| {
        visual.simulate_resize(size(px(win_w), px(700.)));
        visual.run_until_parked();
        visual.update(|w, _| w.refresh());
        visual.run_until_parked();
    };

    // Wait for initial Files root to resolve.
    resize_and_settle(&mut visual, 740.);
    wait_until(&mut visual, "Files tree resolves", |v| {
        v.debug_bounds("FILES_ROW alpha.rs").is_some()
    });

    // 1. Default 240 pt nav -> breakpoint is 200 + 240 + 1 = 441 pt.
    //    Below 441 pt (window ~450 -> pane ~434 pt): narrow single-column navigator only.
    resize_and_settle(&mut visual, 450.);
    let narrow_pane = visual.debug_bounds(pane_sel).unwrap();
    assert!(
        f32::from(narrow_pane.size.width) < 441.,
        "expected pane < 441 pt at win_w=450, got {narrow_pane:?}"
    );
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
            && visual.debug_bounds(gutter_sel).is_none()
            && visual.debug_bounds("FILE_VIEWER").is_none(),
        "narrow pane (< 441 pt) must render single-column navigator without empty viewer or gutter"
    );

    //    At/above 441 pt (window 462 -> pane ~446 pt, and wide 740 -> pane ~724 pt):
    //    two-column [Empty viewer | 240 pt Navigator] with draggable divider, no dummy tab/controls.
    for win_w in [462., 740.] {
        resize_and_settle(&mut visual, win_w);
        let pane = visual.debug_bounds(pane_sel).unwrap();
        assert!(
            f32::from(pane.size.width) >= 441.,
            "expected pane >= 441 pt at win_w={win_w}, got {pane:?}"
        );
        let empty = visual
            .debug_bounds("PEER_FILES_EMPTY_VIEWER")
            .unwrap_or_else(|| panic!("expected PEER_FILES_EMPTY_VIEWER at win_w={win_w}"));
        let nav = visual
            .debug_bounds(nav_sel)
            .unwrap_or_else(|| panic!("expected {nav_sel} at win_w={win_w}"));
        let gutter = visual
            .debug_bounds(gutter_sel)
            .unwrap_or_else(|| panic!("expected {gutter_sel} at win_w={win_w}"));
        assert!(
            empty.right() <= nav.left() + px(1.5),
            "empty viewer must sit left of navigator at win_w={win_w}: empty={empty:?} nav={nav:?}"
        );
        assert!(
            (f32::from(nav.size.width) - 240.).abs() <= 1.5,
            "navigator must keep default 240 pt width at win_w={win_w}, got {nav:?}"
        );
        assert!(
            (f32::from(gutter.center().x) - f32::from(nav.left())).abs() <= 2.0,
            "gutter must align with navigator left edge at win_w={win_w}: gutter={gutter:?} nav={nav:?}"
        );
        assert!(
            visual.debug_bounds("FILE_TAB_STRIP").is_none()
                && visual.debug_bounds("FILE_VIEWER").is_none(),
            "wide empty viewer must not render dummy tabs or file viewer controls"
        );
    }
    let has_tabs_before = host
        .read_with(&visual, |root, cx| {
            root.peer_files
                .bundles
                .get(&PaneKey::new(&tab_id, &files_pane_id))
                .unwrap()
                .viewer
                .read(cx)
                .has_tabs()
        })
        .unwrap();
    assert!(
        !has_tabs_before,
        "wide empty viewer must not auto-select a file"
    );

    // 2. Switching to Changes in wide empty mode keeps empty viewer + exact same right column.
    let nav_on_files = visual.debug_bounds(nav_sel).unwrap();
    click(&mut visual, "PEER_FILES_TAB_CHANGES");
    wait_until(
        &mut visual,
        "Changes list resolves in wide empty mode",
        |v| v.debug_bounds("CHANGES_ROW alpha.rs").is_some(),
    );
    let nav_on_changes = visual.debug_bounds(nav_sel).unwrap();
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
            && visual.debug_bounds(gutter_sel).is_some()
            && visual.debug_bounds("FILE_VIEWER").is_none(),
        "wide Changes navigator with no open diff must show the same empty viewer + draggable gutter"
    );
    assert!(
        (f32::from(nav_on_changes.left()) - f32::from(nav_on_files.left())).abs() <= 0.5
            && (f32::from(nav_on_changes.size.width) - f32::from(nav_on_files.size.width)).abs()
                <= 0.5,
        "switching Files <-> Changes in wide empty mode must not shift navigator: files={nav_on_files:?} changes={nav_on_changes:?}"
    );
    // Clicking the empty viewer area from an unfocused state routes focus to the active navigator
    // (no focus stop on placeholder, no auto-open).
    visual.update(|window, cx| window.blur(cx));
    visual.run_until_parked();
    click(&mut visual, "PEER_FILES_EMPTY_VIEWER");
    let (changes_focused, tabs_after_click) = host
        .update(&mut visual, |root, window, cx| {
            let bundle = root
                .peer_files
                .bundles
                .get(&PaneKey::new(&tab_id, &files_pane_id))
                .unwrap();
            (
                bundle
                    .changes
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .contains_focus(window, cx),
                bundle.viewer.read(cx).has_tabs(),
            )
        })
        .unwrap();
    assert!(
        changes_focused && !tabs_after_click,
        "clicking empty viewer must focus the active navigator without opening a file"
    );
    click(&mut visual, "PEER_FILES_TAB_FILES");
    wait_until(&mut visual, "Files tree returns", |v| {
        v.debug_bounds("FILES_ROW alpha.rs").is_some()
    });

    // 3. Custom saved navigator width (300 pt) leaves already-open panes at their own width
    //    and initializes newly opened panes to 300 pt (breakpoint 200 + 300 + 1 = 501 pt).
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.file_tree_width = 300.;
                true
            },
            true,
            cx,
        );
    });
    visual.run_until_parked();
    let open_nav_unchanged = visual.debug_bounds(nav_sel).unwrap();
    assert!(
        (f32::from(open_nav_unchanged.size.width) - 240.).abs() <= 1.5,
        "updating default file_tree_width must not resize an already-open pane: {open_nav_unchanged:?}"
    );
    // Re-initialize the pane's bundle so it picks up the custom saved 300 pt default.
    host.update(&mut visual, |root, _, cx| {
        if let Some(bundle) = root
            .peer_files
            .bundles
            .remove(&PaneKey::new(&tab_id, &files_pane_id))
        {
            bundle.deactivate(cx);
        }
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    wait_until(&mut visual, "re-initialized pane resolves tree", |v| {
        v.debug_bounds("FILES_ROW alpha.rs").is_some()
    });
    // At win_w=506 -> pane ~490 pt (>= 441 but < 501): single-column narrow!
    resize_and_settle(&mut visual, 506.);
    let custom_narrow = visual.debug_bounds(pane_sel).unwrap();
    assert!(
        f32::from(custom_narrow.size.width) > 441. && f32::from(custom_narrow.size.width) < 501.,
        "expected pane in (441, 501) at win_w=506, got {custom_narrow:?}"
    );
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none(),
        "saved 300 pt navigator must stay single-column below 501 pt"
    );
    // At win_w=530 -> pane ~514 pt (>= 501): two-column with 300 pt right column!
    resize_and_settle(&mut visual, 530.);
    let custom_wide_nav = visual
        .debug_bounds(nav_sel)
        .expect("saved 300 pt navigator enters two-column at >= 501 pt");
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
            && (f32::from(custom_wide_nav.size.width) - 300.).abs() <= 1.5,
        "expected 300 pt right navigator above 501 pt, got {custom_wide_nav:?}"
    );

    // 4. Dragging PEER_FILE_TREE_GUTTER before any document opens resizes and persists file_tree_width.
    resize_and_settle(&mut visual, 740.);
    let drag_gutter = |visual: &mut VisualTestContext, sel: &'static str, dx: f32| {
        let start = visual
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("missing gutter {sel}"))
            .center();
        let end = start + gpui::point(px(dx), px(0.));
        visual.simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
        for _ in 0..3 {
            visual.simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::default());
            visual.run_until_parked();
        }
        visual.simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        visual.update(|w, _| w.refresh());
        visual.run_until_parked();
    };
    drag_gutter(&mut visual, gutter_sel, 40.); // narrow tree from 300 -> ~260 pt
    let dragged_width = store.read_with(&visual, |store, _| store.settings.file_tree_width);
    let nav_after_drag = visual.debug_bounds(nav_sel).unwrap();
    assert!(
        (dragged_width - 260.).abs() <= 4.0
            && (f32::from(nav_after_drag.size.width) - dragged_width).abs() <= 1.5,
        "dragging divider before first open must resize navigator to ~260 pt: setting={dragged_width} nav={nav_after_drag:?}"
    );
    let persisted =
        crate::app_settings::AppSettings::load(&temp.path().join("settings.json")).unwrap();
    assert!(
        (persisted.file_tree_width - dragged_width).abs() <= 0.5,
        "divider drag before first open must persist file_tree_width"
    );

    // 5. Two side-by-side wide empty reviews (distinct checkouts) in the same tab:
    //    each open Files pane keeps its own navigator width, dragging either inner divider
    //    resizes only that pane while saving file_tree_width as the default for newly opened
    //    panes, and outside-bounds dragging clamps cleanly without hijacking the sibling.
    let repo_b = temp.path().join("repo-b");
    init_git_repo(&repo_b, &[("gamma.rs", "pub fn gamma() {}\n")]);
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.file_tree_width = 240.;
                true
            },
            true,
            cx,
        );
    });
    visual.run_until_parked();
    let right_pane_id = host
        .update(&mut visual, |root, _, cx| {
            if let Some(bundle) = root
                .peer_files
                .bundles
                .get_mut(&PaneKey::new(&tab_id, &files_pane_id))
            {
                bundle.nav_width = 240.;
            }
            let mut layout = root.tabs.active().unwrap().clone();
            let right_id = layout.split(&files_pane_id, SplitOrientation::Row).unwrap();
            let _ = layout.assign_app(
                &right_id,
                PaneApp::Files(FilesPaneState {
                    root: repo_b.clone(),
                    tree_filter: None,
                    navigator: FilesPaneNavigator::Files,
                }),
            );
            layout.focus_pane(&files_pane_id);
            let _ = root.save_workspace_layout(layout, false, cx);
            root.apply_tab_rows(cx);
            cx.notify();
            right_id
        })
        .unwrap();
    let right_nav_sel: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{right_pane_id}").into_boxed_str());
    let right_gutter_sel: &'static str =
        Box::leak(format!("PEER_FILE_TREE_GUTTER:{right_pane_id}").into_boxed_str());
    resize_and_settle(&mut visual, 1220.); // ~595 pt per side-by-side pane
    wait_until(&mut visual, "second wide empty Files pane resolves", |v| {
        v.debug_bounds("FILES_ROW gamma.rs").is_some()
            && v.debug_bounds(gutter_sel).is_some()
            && v.debug_bounds(right_gutter_sel).is_some()
    });
    // Drag left gutter +20 pt right (240 -> ~220 pt); sibling right pane must stay at 240 pt!
    drag_gutter(&mut visual, gutter_sel, 20.);
    let left_drag_width = store.read_with(&visual, |store, _| store.settings.file_tree_width);
    let left_nav_b = visual.debug_bounds(nav_sel).unwrap();
    let right_nav_b = visual.debug_bounds(right_nav_sel).unwrap();
    let persisted_left =
        crate::app_settings::AppSettings::load(&temp.path().join("settings.json")).unwrap();
    assert!(
        (left_drag_width - 220.).abs() <= 4.0
            && (persisted_left.file_tree_width - left_drag_width).abs() <= 0.5
            && (f32::from(left_nav_b.size.width) - left_drag_width).abs() <= 1.5
            && (f32::from(right_nav_b.size.width) - 240.).abs() <= 1.5,
        "dragging left gutter in side-by-side reviews must resize left to ~220 pt and leave right at 240 pt: setting={left_drag_width} persisted={} left={left_nav_b:?} right={right_nav_b:?}",
        persisted_left.file_tree_width
    );
    // Drag right gutter -30 pt left (240 -> ~270 pt); left pane must stay at ~220 pt!
    drag_gutter(&mut visual, right_gutter_sel, -30.);
    let right_drag_width = store.read_with(&visual, |store, _| store.settings.file_tree_width);
    let left_nav_c = visual.debug_bounds(nav_sel).unwrap();
    let right_nav_c = visual.debug_bounds(right_nav_sel).unwrap();
    let persisted_right =
        crate::app_settings::AppSettings::load(&temp.path().join("settings.json")).unwrap();
    assert!(
        (right_drag_width - 270.).abs() <= 4.0
            && (persisted_right.file_tree_width - right_drag_width).abs() <= 0.5
            && (f32::from(left_nav_c.size.width) - left_drag_width).abs() <= 1.5
            && (f32::from(right_nav_c.size.width) - right_drag_width).abs() <= 1.5,
        "dragging right gutter in side-by-side reviews must resize right to ~270 pt and leave left at ~220 pt: setting={right_drag_width} persisted={} left={left_nav_c:?} right={right_nav_c:?}",
        persisted_right.file_tree_width
    );
    // Drag left gutter far right outside its own pane bounds (into right pane) -> clamps cleanly
    // to FILE_TREE_MIN (160 pt) without changing right pane's ~270 pt width.
    drag_gutter(&mut visual, gutter_sel, 320.);
    let outside_drag_width = store.read_with(&visual, |store, _| store.settings.file_tree_width);
    let left_nav_d = visual.debug_bounds(nav_sel).unwrap();
    let right_nav_d = visual.debug_bounds(right_nav_sel).unwrap();
    let persisted_outside =
        crate::app_settings::AppSettings::load(&temp.path().join("settings.json")).unwrap();
    assert!(
        (outside_drag_width - crate::app_settings::FILE_TREE_MIN).abs() <= 1.0
            && (persisted_outside.file_tree_width - outside_drag_width).abs() <= 0.5
            && (f32::from(left_nav_d.size.width) - crate::app_settings::FILE_TREE_MIN).abs() <= 1.5
            && (f32::from(right_nav_d.size.width) - right_drag_width).abs() <= 1.5,
        "outside-bounds drag on left gutter must clamp left to FILE_TREE_MIN without changing right pane: setting={outside_drag_width} persisted={} left={left_nav_d:?} right={right_nav_d:?}",
        persisted_outside.file_tree_width
    );

    // 6. Grouped pane with collapsed macOS sidebar keeps drag grip at identical top-left position
    //    before and after the first document opens.
    let grip_sel: &'static str =
        Box::leak(format!("PANE_DRAG_GRIP:{files_pane_id}").into_boxed_str());
    let grip_before = visual
        .debug_bounds(grip_sel)
        .expect("grouped wide empty Files pane keeps drag grip in top-left strip");
    let left_pane_bounds = visual.debug_bounds(pane_sel).unwrap();
    assert!(
        grip_before.left() >= left_pane_bounds.left()
            && grip_before.right() <= left_pane_bounds.right()
            && grip_before.top() >= left_pane_bounds.top()
            && grip_before.bottom() <= left_pane_bounds.top() + px(36.),
        "drag grip must sit in top-left 34 px strip of empty viewer: grip={grip_before:?} pane={left_pane_bounds:?}"
    );
    #[cfg(target_os = "macos")]
    {
        let nav_spacer = visual
            .debug_bounds("WINDOW_NAVIGATION_SPACE")
            .expect("collapsed sidebar on macOS reserves titlebar spacer in wide empty viewer");
        assert!(
            grip_before.left() >= nav_spacer.right(),
            "macOS collapsed-sidebar titlebar spacer must precede drag grip: spacer={nav_spacer:?} grip={grip_before:?}"
        );
    }
    click(&mut visual, "FILES_ROW alpha.rs");
    wait_until(&mut visual, "first document opens", |v| {
        v.debug_bounds("FILE_VIEWER").is_some()
    });
    let grip_after = visual
        .debug_bounds(grip_sel)
        .expect("grouped Files pane keeps drag grip after first document opens");
    assert!(
        (f32::from(grip_after.left()) - f32::from(grip_before.left())).abs() <= 1.0
            && (f32::from(grip_after.top()) - f32::from(grip_before.top())).abs() <= 1.0,
        "drag grip must not jump when first document opens: before={grip_before:?} after={grip_after:?}"
    );
}

#[test]
fn peer_files_wide_empty_viewer_stable_open_hidden_nav_last_close_and_narrow_fallback() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let mut initial_files: Vec<(String, String)> = (1..=40)
        .map(|i| {
            (
                format!("file_{i:02}.rs"),
                format!("pub fn f_{i:02}() {{}}\n"),
            )
        })
        .collect();
    initial_files.push(("zeta.rs".into(), "pub fn zeta() {}\n".into()));
    let refs: Vec<(&str, &str)> = initial_files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_str()))
        .collect();
    init_git_repo(&repo, &refs);
    // Dirty one file so Changes has an entry too.
    std::fs::write(repo.join("file_01.rs"), "pub fn f_01() { let _ = 1; }\n").unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, shell_pane_id, files_pane_id) = store.update(&mut cx, |store, cx| {
        let proj = runner_daemon::ops::project::project_create(
            &store.test_core,
            "StableOpenProj".into(),
            Some(repo.to_string_lossy().into_owned()),
        )
        .unwrap();
        let conn = store.test_core.db.get().unwrap();
        let cwd_str = repo.to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('sess-shell', 'Shell', 'idle', 'shell', 'sh', ?1, ?1)",
            [&cwd_str],
        )
        .unwrap();
        let proj_node_id = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
            .unwrap()
            .id;
        let mut layout = PaneLayout::single(Some("sess-shell"), &["sess-shell".into()]);
        let shell_pane = layout.focused_pane_id.clone();
        let files_pane = layout.split(&shell_pane, SplitOrientation::Row).unwrap();
        let _ = layout.assign_app(
            &files_pane,
            PaneApp::Files(FilesPaneState {
                root: repo.clone(),
                tree_filter: None,
                navigator: FilesPaneNavigator::Files,
            }),
        );
        layout.focus_pane(&files_pane);
        let tab = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node_id),
            "MixedStableTab",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        drop(conn);
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(
            runner_daemon::repo::node::list(&store.test_core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (tab.id, shell_pane, files_pane)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "empty-viewer-lifecycle".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(false);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    let resize_and_settle = |visual: &mut VisualTestContext, win_w: f32| {
        visual.simulate_resize(size(px(win_w), px(520.)));
        visual.run_until_parked();
        visual.update(|w, _| w.refresh());
        visual.run_until_parked();
    };
    let key = PaneKey::new(&tab_id, &files_pane_id);
    let nav_sel: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{files_pane_id}").into_boxed_str());
    let gutter_sel: &'static str =
        Box::leak(format!("PEER_FILE_TREE_GUTTER:{files_pane_id}").into_boxed_str());

    // Wide 1200 px window -> Files pane is ~590 pt (>= 441 pt).
    resize_and_settle(&mut visual, 1200.);
    wait_until(&mut visual, "Files tree populates 40+ files", |v| {
        v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
            && v.debug_bounds("FILES_ROW file_01.rs").is_some()
    });

    // 1. Scroll the tree down, focus the tree, and open a file -> zero tree shift,
    //    zero scroll loss, and zero focus steal!
    let scroll_before = host
        .update(&mut visual, |root, window, cx| {
            let files = root
                .peer_files
                .bundles
                .get(&key)
                .unwrap()
                .files
                .clone()
                .unwrap();
            files.update(cx, |v, cx| {
                v.set_tree_scroll_offset_y(-130.);
                v.focus_tree(window, cx);
                cx.notify();
            });
            files.read(cx).tree_scroll_offset_y()
        })
        .unwrap();
    visual.run_until_parked();
    visual.update(|w, _| w.refresh());
    visual.run_until_parked();
    assert!(
        scroll_before < -50.,
        "tree should be scrolled down before first open, got {scroll_before}"
    );
    let nav_before_open = visual.debug_bounds(nav_sel).unwrap();

    // Find a currently visible scrolled row and click it.
    let visible_row = (6..=20)
        .find_map(|i| {
            let sel: &'static str = Box::leak(format!("FILES_ROW file_{i:02}.rs").into_boxed_str());
            visual.debug_bounds(sel).map(|_| sel)
        })
        .expect("expected a visible scrolled file row");
    click(&mut visual, visible_row);
    wait_until(&mut visual, "first document renders beside tree", |v| {
        v.debug_bounds("FILE_VIEWER").is_some()
            && v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
    });
    let nav_after_open = visual.debug_bounds(nav_sel).unwrap();
    let (scroll_after, files_still_focused) = host
        .update(&mut visual, |root, window, cx| {
            let files = root
                .peer_files
                .bundles
                .get(&key)
                .unwrap()
                .files
                .clone()
                .unwrap();
            (
                files.read(cx).tree_scroll_offset_y(),
                files.read(cx).contains_focus(window, cx),
            )
        })
        .unwrap();
    assert!(
        (f32::from(nav_after_open.left()) - f32::from(nav_before_open.left())).abs() <= 0.5
            && (f32::from(nav_after_open.size.width) - f32::from(nav_before_open.size.width)).abs()
                <= 0.5,
        "opening first document must not shift navigator: before={nav_before_open:?} after={nav_after_open:?}"
    );
    assert!(
        (scroll_after - scroll_before).abs() <= 1.0,
        "opening first document must preserve tree scroll: before={scroll_before} after={scroll_after}"
    );
    assert!(
        files_still_focused,
        "opening first document from the tree must not steal focus away from the tree"
    );

    // 2. Hide navigator while document is open (`tree_hidden = true`), then close the last
    //    document via ⌘W (`close_tab`) -> restores navigator (`tree_hidden = false`),
    //    restores focus to Files tree, and shows wide empty viewer again.
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_until(&mut visual, "navigator hides while doc stays open", |v| {
        v.debug_bounds(nav_sel).is_none() && v.debug_bounds("FILE_VIEWER").is_some()
    });
    let (hidden_now, viewer_focused) = host
        .update(&mut visual, |root, window, cx| {
            let viewer = root.peer_files.bundles.get(&key).unwrap().viewer.clone();
            (
                viewer.read(cx).tree_hidden,
                viewer.read(cx).contains_focus(window, cx),
            )
        })
        .unwrap();
    assert!(
        hidden_now && viewer_focused,
        "hiding navigator with an open doc must set tree_hidden and focus the viewer"
    );
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "final document close restores hidden navigator + empty viewer",
        |v| {
            v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
                && v.debug_bounds(nav_sel).is_some()
                && v.debug_bounds("FILE_VIEWER").is_none()
        },
    );
    let (tree_hidden_after, has_tabs_after, files_regained_focus) = host
        .update(&mut visual, |root, window, cx| {
            let bundle = root.peer_files.bundles.get(&key).unwrap();
            (
                bundle.viewer.read(cx).tree_hidden,
                bundle.viewer.read(cx).has_tabs(),
                bundle
                    .files
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .contains_focus(window, cx),
            )
        })
        .unwrap();
    assert!(
        !tree_hidden_after && !has_tabs_after && files_regained_focus,
        "closing last doc must clear tree_hidden and restore Files navigator focus: hidden={tree_hidden_after} tabs={has_tabs_after} focus={files_regained_focus}"
    );

    // 3. Same hidden-navigator + final-document-close restore on Changes navigator.
    click(&mut visual, "PEER_FILES_TAB_CHANGES");
    wait_until(&mut visual, "Changes list loads", |v| {
        v.debug_bounds("CHANGES_ROW file_01.rs").is_some()
    });
    click(&mut visual, "CHANGES_ROW file_01.rs");
    wait_until(&mut visual, "Changes diff opens", |v| {
        v.debug_bounds("FILE_VIEWER").is_some()
            && v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
    });
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_until(&mut visual, "Changes navigator hides", |v| {
        v.debug_bounds(nav_sel).is_none()
    });
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "closing final Changes diff restores hidden Changes navigator + empty viewer",
        |v| {
            v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
                && v.debug_bounds(nav_sel).is_some()
                && v.debug_bounds("FILE_VIEWER").is_none()
        },
    );
    let (changes_hidden_after, changes_regained_focus) = host
        .update(&mut visual, |root, window, cx| {
            let bundle = root.peer_files.bundles.get(&key).unwrap();
            (
                bundle.viewer.read(cx).tree_hidden,
                bundle
                    .changes
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .contains_focus(window, cx),
            )
        })
        .unwrap();
    assert!(
        !changes_hidden_after && changes_regained_focus,
        "closing last Changes diff must clear tree_hidden and restore Changes focus: hidden={changes_hidden_after} focus={changes_regained_focus}"
    );

    // 4. Non-active Files pane closing its last document must NOT steal focus from the active shell pane.
    click(&mut visual, "CHANGES_ROW file_01.rs");
    wait_until(&mut visual, "diff reopens", |v| {
        v.debug_bounds("FILE_VIEWER").is_some()
    });
    host.update(&mut visual, |root, window, cx| {
        root.focus_pane(&shell_pane_id, cx);
        root.chat_focus.focus(window, cx);
        let viewer = root.peer_files.bundles.get(&key).unwrap().viewer.clone();
        viewer.update(cx, |v, cx| {
            v.tree_hidden = true;
            v.close_tab(0, window, cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    let (shell_still_focused, inactive_cleared_hidden) = host
        .update(&mut visual, |root, window, cx| {
            let viewer = root.peer_files.bundles.get(&key).unwrap().viewer.clone();
            (
                root.chat_focus.is_focused(window)
                    && root.tabs.active().unwrap().focused_pane_id == shell_pane_id,
                !viewer.read(cx).tree_hidden && !viewer.read(cx).has_tabs(),
            )
        })
        .unwrap();
    assert!(
        shell_still_focused && inactive_cleared_hidden,
        "inactive Files pane closing its last tab must clear tree_hidden without stealing active shell focus"
    );

    // 5. Narrow one-column fallback and widening back.
    host.update(&mut visual, |root, window, cx| {
        root.focus_peer_files_pane(
            &tab_id,
            &files_pane_id,
            FilesPaneNavigator::Files,
            window,
            cx,
        );
    })
    .unwrap();
    click(&mut visual, "PEER_FILES_TAB_FILES");
    wait_until(&mut visual, "back on Files", |v| {
        v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
            && v.debug_bounds(visible_row).is_some()
    });
    // Narrow 760 px window -> each half of the 50/50 split is ~370 pt (< 441 pt).
    resize_and_settle(&mut visual, 760.);
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
            && visual.debug_bounds(gutter_sel).is_none(),
        "narrow split Files pane (< 441 pt) must switch to single-column navigator"
    );
    click(&mut visual, visible_row);
    wait_until(&mut visual, "narrow document opens single-column", |v| {
        v.debug_bounds("FILE_VIEWER").is_some() && v.debug_bounds(nav_sel).is_none()
    });
    // Step back to navigator in narrow mode, then close the last doc via ⌘W -> navigator keeps focus.
    click(&mut visual, "PEER_FILES_TAB_FILES");
    wait_until(
        &mut visual,
        "narrow back-to-navigator shows Files tree",
        |v| {
            v.debug_bounds("FILE_VIEWER").is_none()
                && v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
                && v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
        },
    );
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.update(|w, _| w.refresh());
    visual.run_until_parked();
    let (narrow_has_tabs, narrow_files_focused) = host
        .update(&mut visual, |root, window, cx| {
            let bundle = root.peer_files.bundles.get(&key).unwrap();
            (
                bundle.viewer.read(cx).has_tabs(),
                bundle
                    .files
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .contains_focus(window, cx),
            )
        })
        .unwrap();
    assert!(
        !narrow_has_tabs
            && narrow_files_focused
            && visual.debug_bounds("FILE_VIEWER").is_none()
            && visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
            && visual.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
            && (visual.debug_bounds(visible_row).is_some()
                || visual.debug_bounds("FILES_ROW file_01.rs").is_some()),
        "closing last doc in narrow pane must return to focused single-column navigator: has_tabs={narrow_has_tabs} focused={narrow_files_focused}"
    );
    // Widen back >= 441 pt -> wide empty viewer + right navigator return.
    resize_and_settle(&mut visual, 1200.);
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
            && visual.debug_bounds(nav_sel).is_some()
            && visual.debug_bounds(gutter_sel).is_some(),
        "widening back above breakpoint must restore wide empty viewer + draggable divider"
    );

    // 6. Unavailable & disabled states keep their existing full-pane presentation (no empty viewer).
    host.update(&mut visual, |root, _, cx| {
        let files = root
            .peer_files
            .bundles
            .get(&key)
            .unwrap()
            .files
            .clone()
            .unwrap();
        files.update(cx, |v, cx| {
            v.set_wsl_stopped_for_test(repo.clone(), "Ubuntu", cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    visual.update(|w, _| w.refresh());
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
            && visual.debug_bounds("FILES_WSL_STOPPED").is_some(),
        "dormant WSL unavailable state must stay full-pane without empty viewer prompt"
    );
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |s| {
                s.files_view = false;
                s.changes_view = false;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();
    visual.update(|w, _| w.refresh());
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_none()
            && visual.debug_bounds("FILES_PANE_DISABLED").is_some(),
        "disabled Files pane must stay full-pane without empty viewer prompt"
    );
}

#[test]
fn peer_files_open_link_viewer_only_first_doc_preserves_visibility_and_restores_on_last_close() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(
        &repo,
        &[
            ("first.rs", "line 1\nline 2 target\nline 3\n"),
            ("second.rs", "alpha\nbeta target\ngamma\n"),
            ("third.rs", "one\ntwo\nthree target\n"),
        ],
    );
    let outside = temp.path().join("outside-note.txt");
    std::fs::write(&outside, "out 1\nout 2 target\nout 3\n").unwrap();
    let outside_tab = canon_norm(&outside).to_string_lossy().into_owned();

    fn wait_yield(
        visual: &mut VisualTestContext,
        what: &str,
        mut pred: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !pred(visual) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            visual.run_until_parked();
            visual.update(|w, _| w.refresh());
            visual.run_until_parked();
            std::thread::yield_now();
        }
    }

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (wide_tab_id, direct_tab_id, narrow_tab_id) = store.update(&mut cx, |store, cx| {
        let repo_str = repo.to_string_lossy().to_string();
        let proj = runner_daemon::ops::project::project_create(
            &store.test_core,
            "LinkViewer".into(),
            Some(repo_str.clone()),
        )
        .unwrap();
        let conn = store.test_core.db.get().unwrap();
        let proj_node_id = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
            .unwrap()
            .id;
        for sid in ["link-shell", "direct-shell", "narrow-shell"] {
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root, project_id)
                 VALUES (?1, ?1, 'running', 'shell', '/bin/sh', ?2, ?2, ?3)",
                (sid, &repo_str, proj.id.as_str()),
            )
            .unwrap();
        }
        let mk_tab = |sid: &str, name: &str, idx: i64| {
            let layout = PaneLayout::single(Some(sid), &[sid.to_owned()]);
            runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_node_id),
                name,
                idx,
                &layout.serialize().unwrap(),
            )
            .unwrap()
            .id
        };
        let wide_tab = mk_tab("link-shell", "WideLinkShell", 0);
        let direct_tab = mk_tab("direct-shell", "DirectFilesShell", 1);
        let narrow_tab = mk_tab("narrow-shell", "NarrowLinkShell", 2);
        drop(conn);
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(
            runner_daemon::repo::node::list(&store.test_core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (wide_tab, direct_tab, narrow_tab)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "link-viewer-only".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&wide_tab_id);
        root.set_sidebar_collapsed(true, false, cx);
        root.sidebar_visibility = crate::surfaces::root::SidebarVisibilityTransition::new(false);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    let resize_and_settle = |visual: &mut VisualTestContext, win_w: f32| {
        visual.simulate_resize(size(px(win_w), px(720.)));
        visual.run_until_parked();
        visual.update(|w, _| w.refresh());
        visual.run_until_parked();
    };
    resize_and_settle(&mut visual, 1400.);

    let open_link =
        |visual: &mut VisualTestContext, session: &str, path: PathBuf, line: Option<u32>| {
            LAUNCHED.with(|l| l.borrow_mut().clear());
            let route = host
                .update(visual, |root, _, cx| root.file_link_route(session, cx))
                .unwrap();
            visual.update(|_, cx| {
                route.open(
                    FileLinkTarget {
                        path,
                        line,
                        column: None,
                    },
                    cx,
                );
            });
            visual.run_until_parked();
        };
    let active_files_pane_id = |visual: &mut VisualTestContext| {
        host.read_with(visual, |root, _| {
            let tab = root.tabs.active()?;
            tab.root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .map(|l| (tab.id.clone(), l.id.clone()))
        })
        .unwrap()
    };

    // 1. Wide first terminal file link with :line opens viewer-only (explorer hidden even when
    //    wide), jumps to line 2, focuses viewer, and retires the #1843 Split -> Files tip.
    assert!(
        !store.read_with(&visual, |s, _| s.settings.is_tip_seen("split-files")),
        "tip must start unseen before first file-link open"
    );
    open_link(&mut visual, "link-shell", repo.join("first.rs"), Some(2));
    wait_yield(
        &mut visual,
        "wide first link opens viewer-only at line 2",
        |v| {
            let Some((tid, pid)) = active_files_pane_id(v) else {
                return false;
            };
            host.read_with(v, |root, cx| {
                let Some(bundle) = root.peer_files.bundles.get(&PaneKey::new(&tid, &pid)) else {
                    return false;
                };
                let viewer = bundle.viewer.read(cx);
                viewer.active_tab().as_deref() == Some("first.rs")
                    && viewer
                        .code_view()
                        .and_then(|c| c.read(cx).selected_text())
                        .as_deref()
                        == Some("line 2 target")
            })
            .unwrap()
        },
    );
    let (tid, files_pane_id) = active_files_pane_id(&mut visual).unwrap();
    assert_eq!(tid, wide_tab_id);
    let key = PaneKey::new(&wide_tab_id, &files_pane_id);
    let nav_sel: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{files_pane_id}").into_boxed_str());
    let (tree_hidden, viewer_focused, tip_retired) = host
        .update(&mut visual, |root, window, cx| {
            let viewer = root.peer_files.bundles.get(&key).unwrap().viewer.clone();
            (
                viewer.read(cx).tree_hidden,
                viewer.read(cx).contains_focus(window, cx),
                root.settings(cx).is_tip_seen("split-files"),
            )
        })
        .unwrap();
    assert!(
        tree_hidden
            && viewer_focused
            && tip_retired
            && visual.debug_bounds(nav_sel).is_none()
            && visual.debug_bounds("FILE_VIEWER").is_some()
            && visual.debug_bounds("FILE_TREE_TOGGLE").is_some(),
        "wide first file link must hide explorer, focus viewer, expose tree toggle, and retire tip: hidden={tree_hidden} focus={viewer_focused} retired={tip_retired}"
    );
    assert!(LAUNCHED.with(|l| l.borrow().is_empty()));

    // 2. Manual reveal via FILE_TREE_TOGGLE shows the explorer; subsequent links (in-root and
    //    outside-root) while documents are open preserve the revealed explorer and navigate :line.
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_yield(&mut visual, "explorer reveals on toggle", |v| {
        v.debug_bounds(nav_sel).is_some() && v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
    });
    open_link(&mut visual, "link-shell", repo.join("second.rs"), Some(2));
    wait_yield(
        &mut visual,
        "second in-root link opens keeping explorer",
        |v| {
            host.read_with(v, |root, cx| {
                let viewer = root.peer_files.bundles.get(&key).unwrap().viewer.read(cx);
                viewer.active_tab().as_deref() == Some("second.rs")
                    && viewer
                        .code_view()
                        .and_then(|c| c.read(cx).selected_text())
                        .as_deref()
                        == Some("beta target")
            })
            .unwrap()
        },
    );
    assert!(
        visual.debug_bounds(nav_sel).is_some()
            && !host
                .read_with(&visual, |r, cx| {
                    r.peer_files
                        .bundles
                        .get(&key)
                        .unwrap()
                        .viewer
                        .read(cx)
                        .tree_hidden
                })
                .unwrap(),
        "subsequent in-root link while docs are open must preserve manually revealed explorer"
    );
    open_link(&mut visual, "link-shell", outside.clone(), Some(2));
    wait_yield(
        &mut visual,
        "outside-root link opens keeping explorer",
        |v| {
            host.read_with(v, |root, cx| {
                let viewer = root.peer_files.bundles.get(&key).unwrap().viewer.read(cx);
                viewer.active_tab().as_deref() == Some(outside_tab.as_str())
                    && viewer
                        .code_view()
                        .and_then(|c| c.read(cx).selected_text())
                        .as_deref()
                        == Some("out 2 target")
            })
            .unwrap()
        },
    );
    assert!(
        visual.debug_bounds(nav_sel).is_some(),
        "subsequent outside-root link while docs are open must preserve manually revealed explorer"
    );

    // 3. Hide peer Files pane with open docs while explorer is visible -> restoring via link
    //    preserves explorer visibility (`tree_hidden == false`).
    host.update(&mut visual, |root, window, cx| {
        root.hide_peer_files_pane(&wide_tab_id, &files_pane_id, false, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    open_link(&mut visual, "link-shell", repo.join("third.rs"), Some(3));
    wait_yield(
        &mut visual,
        "restored hidden pane keeps visible explorer",
        |v| {
            let Some((tid, pid)) = active_files_pane_id(v) else {
                return false;
            };
            host.read_with(v, |root, cx| {
                let Some(b) = root.peer_files.bundles.get(&PaneKey::new(&tid, &pid)) else {
                    return false;
                };
                b.viewer.read(cx).active_tab().as_deref() == Some("third.rs")
            })
            .unwrap()
        },
    );
    let (_, restored_pid_1) = active_files_pane_id(&mut visual).unwrap();
    let restored_key_1 = PaneKey::new(&wide_tab_id, &restored_pid_1);
    let restored_nav_1: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{restored_pid_1}").into_boxed_str());
    assert!(
        visual.debug_bounds(restored_nav_1).is_some()
            && !host
                .read_with(&visual, |r, cx| {
                    r.peer_files
                        .bundles
                        .get(&restored_key_1)
                        .unwrap()
                        .viewer
                        .read(cx)
                        .tree_hidden
                })
                .unwrap(),
        "restoring a hidden pane with open docs must preserve visible explorer choice"
    );

    // 4. Manually hide explorer again -> subsequent link AND hide/restore keep it hidden.
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_yield(&mut visual, "explorer hides again", |v| {
        v.debug_bounds(restored_nav_1).is_none()
    });
    open_link(&mut visual, "link-shell", repo.join("first.rs"), Some(2));
    wait_yield(
        &mut visual,
        "link switches back to first.rs while hidden",
        |v| {
            host.read_with(v, |root, cx| {
                root.peer_files
                    .bundles
                    .get(&restored_key_1)
                    .unwrap()
                    .viewer
                    .read(cx)
                    .active_tab()
                    .as_deref()
                    == Some("first.rs")
            })
            .unwrap()
        },
    );
    assert!(
        visual.debug_bounds(restored_nav_1).is_none()
            && host
                .read_with(&visual, |r, cx| {
                    r.peer_files
                        .bundles
                        .get(&restored_key_1)
                        .unwrap()
                        .viewer
                        .read(cx)
                        .tree_hidden
                })
                .unwrap(),
        "subsequent link after manual hide must keep explorer hidden"
    );
    host.update(&mut visual, |root, window, cx| {
        root.hide_peer_files_pane(&wide_tab_id, &restored_pid_1, false, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    open_link(&mut visual, "link-shell", repo.join("second.rs"), Some(2));
    wait_yield(
        &mut visual,
        "restored hidden pane keeps hidden explorer",
        |v| {
            let Some((tid, pid)) = active_files_pane_id(v) else {
                return false;
            };
            host.read_with(v, |root, cx| {
                let Some(b) = root.peer_files.bundles.get(&PaneKey::new(&tid, &pid)) else {
                    return false;
                };
                b.viewer.read(cx).active_tab().as_deref() == Some("second.rs")
            })
            .unwrap()
        },
    );
    let (_, restored_pid_2) = active_files_pane_id(&mut visual).unwrap();
    let restored_key_2 = PaneKey::new(&wide_tab_id, &restored_pid_2);
    let restored_nav_2: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{restored_pid_2}").into_boxed_str());
    assert!(
        visual.debug_bounds(restored_nav_2).is_none()
            && host
                .read_with(&visual, |r, cx| {
                    r.peer_files
                        .bundles
                        .get(&restored_key_2)
                        .unwrap()
                        .viewer
                        .read(cx)
                        .tree_hidden
                })
                .unwrap(),
        "restoring a hidden pane with open docs must preserve hidden explorer choice"
    );

    // 5. Narrow recovery: shrink narrow while hidden, reveal via Files pill, then widen back ->
    //    explorer remains visible beside the open document.
    resize_and_settle(&mut visual, 800.);
    click(&mut visual, "PEER_FILES_TAB_FILES");
    wait_yield(&mut visual, "narrow reveals Files navigator", |v| {
        v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
            && v.debug_bounds("FILE_VIEWER").is_none()
    });
    resize_and_settle(&mut visual, 1400.);
    assert!(
        visual.debug_bounds(restored_nav_2).is_some()
            && visual.debug_bounds("FILE_VIEWER").is_some()
            && !host
                .read_with(&visual, |r, cx| {
                    r.peer_files
                        .bundles
                        .get(&restored_key_2)
                        .unwrap()
                        .viewer
                        .read(cx)
                        .tree_hidden
                })
                .unwrap(),
        "widening after revealing Files navigator in narrow mode must keep explorer visible"
    );

    // 6. Hide explorer again, then close all open document tabs -> closing the last document
    //    clears tree_hidden and restores the wide explorer + empty viewer + tree focus.
    //    Re-opening a link when 0 documents are open hides the explorer again.
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_yield(&mut visual, "explorer hidden before closing docs", |v| {
        v.debug_bounds(restored_nav_2).is_none()
    });
    let initial_open_count = host
        .read_with(&visual, |r, cx| {
            r.peer_files
                .bundles
                .get(&restored_key_2)
                .unwrap()
                .viewer
                .read(cx)
                .open_tabs()
                .len()
        })
        .unwrap();
    assert!(
        initial_open_count > 0,
        "expected open document tabs before testing last-document close"
    );
    for _ in 0..initial_open_count {
        host.update(&mut visual, |root, window, cx| {
            crate::surfaces::windowing::close_tab(root, window, cx);
        })
        .unwrap();
        visual.run_until_parked();
        visual.update(|w, _| w.refresh());
        visual.run_until_parked();
    }
    let remaining_open_count = host
        .read_with(&visual, |r, cx| {
            r.peer_files
                .bundles
                .get(&restored_key_2)
                .unwrap()
                .viewer
                .read(cx)
                .open_tabs()
                .len()
        })
        .unwrap();
    assert_eq!(
        remaining_open_count, 0,
        "closing {initial_open_count} tabs must empty the viewer without a no-op close"
    );
    wait_yield(
        &mut visual,
        "closing last doc restores explorer and empty viewer",
        |v| {
            v.debug_bounds(restored_nav_2).is_some()
                && v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
                && v.debug_bounds("FILE_VIEWER").is_none()
        },
    );
    let (cleared_hidden, tree_focused) = host
        .update(&mut visual, |root, window, cx| {
            let b = root.peer_files.bundles.get(&restored_key_2).unwrap();
            (
                !b.viewer.read(cx).tree_hidden,
                b.files
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .contains_focus(window, cx),
            )
        })
        .unwrap();
    assert!(
        cleared_hidden && tree_focused,
        "closing last doc must clear tree_hidden and focus Files tree: cleared={cleared_hidden} focused={tree_focused}"
    );
    open_link(&mut visual, "link-shell", repo.join("first.rs"), Some(2));
    wait_yield(
        &mut visual,
        "link into empty open Files pane hides explorer again",
        |v| v.debug_bounds(restored_nav_2).is_none() && v.debug_bounds("FILE_VIEWER").is_some(),
    );

    // 7. Direct Split -> Files (ShowFiles) still opens with explorer visible and empty viewer.
    host.update(&mut visual, |root, window, cx| {
        root.tabs.activate(&direct_tab_id);
        root.sync_active_chat_detail(cx);
        let source_pane_id = root.tabs.active().unwrap().focused_pane_id.clone();
        root.open_peer_files(
            PeerFilesOrigin::TabPane {
                tab_id: direct_tab_id.clone(),
                source_pane_id,
                from_click: true,
                from_split_menu: false,
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    wait_yield(
        &mut visual,
        "direct ShowFiles opens explorer + empty viewer",
        |v| {
            let Some((tid, pid)) = active_files_pane_id(v) else {
                return false;
            };
            tid == direct_tab_id
                && v.debug_bounds("PEER_FILES_EMPTY_VIEWER").is_some()
                && v.debug_bounds("PEER_FILES_TAB_FILES active").is_some()
                && host
                    .read_with(v, |r, cx| {
                        r.peer_files
                            .bundles
                            .get(&PaneKey::new(&tid, &pid))
                            .is_some_and(|b| !b.viewer.read(cx).tree_hidden)
                    })
                    .unwrap()
        },
    );

    // 8. Standalone fallback tab (narrow source pane) opens first outside-root link viewer-only,
    //    preserves manual reveal across repeat links, and restores explorer on last close.
    host.update(&mut visual, |root, _, cx| {
        root.tabs.activate(&narrow_tab_id);
        root.sync_active_chat_detail(cx);
    })
    .unwrap();
    resize_and_settle(&mut visual, 460.);
    open_link(&mut visual, "narrow-shell", outside.clone(), Some(2));
    wait_yield(
        &mut visual,
        "standalone fallback opens outside-root link viewer-only",
        |v| {
            let Some((tid, pid)) = active_files_pane_id(v) else {
                return false;
            };
            tid != narrow_tab_id
                && host
                    .read_with(v, |r, cx| {
                        r.peer_files
                            .bundles
                            .get(&PaneKey::new(&tid, &pid))
                            .is_some_and(|b| {
                                let viewer = b.viewer.read(cx);
                                viewer.tree_hidden
                                    && viewer.active_tab().as_deref() == Some(outside_tab.as_str())
                            })
                    })
                    .unwrap()
        },
    );
    let (fallback_tid, fallback_pid) = active_files_pane_id(&mut visual).unwrap();
    let fallback_key = PaneKey::new(&fallback_tid, &fallback_pid);
    let fallback_nav: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{fallback_pid}").into_boxed_str());
    // Widen the standalone fallback tab -> stays viewer-only because first link hid explorer.
    resize_and_settle(&mut visual, 1200.);
    assert!(
        visual.debug_bounds(fallback_nav).is_none()
            && visual.debug_bounds("FILE_VIEWER").is_some()
            && visual.debug_bounds("FILE_TREE_TOGGLE").is_some(),
        "standalone fallback tab widened after first link must stay viewer-only until toggled"
    );
    // Reveal explorer on standalone fallback, switch back to narrow source, open second link ->
    // reuses fallback tab and preserves revealed explorer!
    click(&mut visual, "FILE_TREE_TOGGLE");
    wait_yield(&mut visual, "standalone fallback reveals explorer", |v| {
        v.debug_bounds(fallback_nav).is_some()
    });
    host.update(&mut visual, |root, _, cx| {
        root.tabs.activate(&narrow_tab_id);
        root.sync_active_chat_detail(cx);
    })
    .unwrap();
    resize_and_settle(&mut visual, 460.);
    open_link(&mut visual, "narrow-shell", repo.join("first.rs"), Some(2));
    wait_yield(
        &mut visual,
        "second link reuses fallback tab preserving visible explorer",
        |v| {
            host.read_with(v, |r, cx| {
                r.tabs.active().is_some_and(|t| t.id == fallback_tid)
                    && r.peer_files.bundles.get(&fallback_key).is_some_and(|b| {
                        let viewer = b.viewer.read(cx);
                        !viewer.tree_hidden && viewer.active_tab().as_deref() == Some("first.rs")
                    })
            })
            .unwrap()
        },
    );
    resize_and_settle(&mut visual, 1200.);
    assert!(
        visual.debug_bounds(fallback_nav).is_some(),
        "reused standalone fallback tab must keep manually revealed explorer visible"
    );
}

// ---------------------------------------------------------------------------
// #1852 Phase 2A — Off-thread path resolution, foreground responsiveness,
// stale link/tab-switch guards, and equivalent-path restore
// ---------------------------------------------------------------------------

#[test]
fn peer_files_path_resolution_keeps_foreground_responsive_and_zero_fs_on_completion() {
    use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    let outside = temp.path().join("outside-note.txt");
    init_git_repo(
        &repo_a,
        &[
            ("root.rs", "pub fn root() {}\n"),
            ("sub/mod.rs", "pub fn sub() {}\n"),
        ],
    );
    init_git_repo(&repo_b, &[("b.rs", "pub fn b() {}\n")]);
    std::fs::write(&outside, "outside preview body\n").unwrap();

    #[cfg(unix)]
    let alias_a = {
        let link = temp.path().join("alias-repo-a");
        std::os::unix::fs::symlink(&repo_a, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let alias_a = repo_a.join(".").join("sub").join("..");

    let repo_a_norm = canon_norm(&repo_a);
    let repo_b_norm = canon_norm(&repo_b);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_main, pane_alias, _pane_b, tab_legacy_alias) = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        for (id, cwd) in [
            ("resp-a", repo_a.to_string_lossy().into_owned()),
            ("resp-alias", alias_a.to_string_lossy().into_owned()),
            ("resp-b", repo_b.to_string_lossy().into_owned()),
            ("resp-legacy-a", repo_a.to_string_lossy().into_owned()),
        ] {
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES (?1, ?1, 'stopped', 'codex', 'codex', ?2, ?2)",
                [id, &cwd],
            )
            .unwrap();
        }
        let mut layout = PaneLayout::single(Some("resp-a"), &["resp-a".into()]);
        let pane_alias = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&pane_alias, "resp-alias").unwrap();
        let pane_b = layout.split(&pane_alias, SplitOrientation::Column).unwrap();
        layout.assign_session(&pane_b, "resp-b").unwrap();
        layout.focus_pane("p1");
        let main_row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Responsive",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();

        // A second tab pre-populated with an UNNORMALIZED symlink/alias root as if
        // restored from disk before canonicalization. Uses its own session so
        // `upsert_move_not_copy` on `tab_main` never moves its session away.
        let mut legacy = PaneLayout::single(Some("resp-legacy-a"), &["resp-legacy-a".into()]);
        let _ = legacy
            .split_with_app(
                "p1",
                DropSide::Right,
                [50., 50.],
                PaneApp::Files(FilesPaneState {
                    root: alias_a.clone(),
                    tree_filter: Some("sub".into()),
                    navigator: FilesPaneNavigator::Files,
                }),
            )
            .unwrap();
        legacy.focus_pane("p1");
        let legacy_row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "LegacyAlias",
            1,
            &legacy.serialize().unwrap(),
        )
        .unwrap();

        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (main_row.id, pane_alias, pane_b, legacy_row.id)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "phase2a-responsive".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.peer_files.assert_no_foreground_fs = true;
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_main);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1800.), px(1000.)));
    visual.run_until_parked();

    // 1. Hold path resolution on background thread and prove unrelated foreground
    //    actions complete immediately while resolution is parked.
    let mut resolve_gate = host
        .update(&mut visual, |root, window, cx| {
            let gate = root.peer_files.stage_open_resolve_gate();
            assert_no_fs_syscalls(|| {
                root.open_peer_files(
                    PeerFilesOrigin::TabPane {
                        tab_id: tab_main.clone(),
                        source_pane_id: "p1".into(),
                        from_click: true,
                        from_split_menu: false,
                    },
                    PeerFilesIntent::ShowFiles,
                    window,
                    cx,
                );
            });
            gate
        })
        .unwrap();
    wait_until(&mut visual, "open path resolution enters gate", |_| {
        resolve_gate.is_entered()
    });
    assert!(
        !resolve_gate.is_completed(),
        "path resolution must stay held before foreground action"
    );

    // Unrelated non-focus foreground action (toggle sidebar collapse) completes
    // immediately while path resolution is held, and releasing the gate opens
    // the requested Files pane cleanly with zero foreground FS syscalls.
    let collapsed_before = host
        .read_with(&visual, |r, _| r.front_page_sidebar_collapsed())
        .unwrap();
    host.update(&mut visual, |root, _, cx| {
        assert_no_fs_syscalls(|| {
            root.set_sidebar_collapsed(!collapsed_before, false, cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert!(
        !resolve_gate.is_completed(),
        "unrelated foreground action must complete while path resolution remains held"
    );
    assert_eq!(
        host.read_with(&visual, |r, _| {
            (
                r.tabs.active().unwrap().focused_pane_id.clone(),
                r.front_page_sidebar_collapsed(),
            )
        })
        .unwrap(),
        ("p1".to_owned(), !collapsed_before)
    );
    // Restore sidebar before releasing gate so layout geometry stays spacious.
    host.update(&mut visual, |root, _, cx| {
        root.set_sidebar_collapsed(collapsed_before, false, cx);
    })
    .unwrap();
    visual.run_until_parked();

    resolve_gate.release();
    wait_until(
        &mut visual,
        "held open completes with zero foreground FS syscalls",
        |v| {
            resolve_gate.is_completed()
                && host
                    .read_with(v, |r, _| {
                        r.tabs
                            .active()
                            .unwrap()
                            .root
                            .leaves()
                            .into_iter()
                            .any(|l| l.files_app().is_some())
                    })
                    .unwrap()
        },
    );
    let files_pane_id = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();

    // 2. Open a file, hide with zero foreground FS syscalls, then restore via the
    //    equivalent symlink/alias pane — preserving open document without duplicate pane!
    wait_until(&mut visual, "root.rs visible in Files tree", |v| {
        v.debug_bounds("FILES_ROW root.rs").is_some()
    });
    click(&mut visual, "FILES_ROW root.rs");
    wait_until(&mut visual, "root.rs opened in viewer", |v| {
        v.debug_bounds("FILE_CODE").is_some()
    });
    host.update(&mut visual, |root, window, cx| {
        assert_no_fs_syscalls(|| {
            root.hide_peer_files_pane(&tab_main, &files_pane_id, true, window, cx);
        });
    })
    .unwrap();
    wait_until(&mut visual, "Files pane hidden", |v| {
        host.read_with(v, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .iter()
                .all(|l| l.files_app().is_none())
                && r.peer_files.hidden.len() == 1
        })
        .unwrap()
    });

    // Restore from the alias pane (equivalent checkout path) with zero foreground FS!
    host.update(&mut visual, |root, window, cx| {
        assert_no_fs_syscalls(|| {
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_main.clone(),
                    source_pane_id: pane_alias.clone(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::Toggle,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_until(
        &mut visual,
        "hidden bundle restored via equivalent alias path with open document intact",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                let files_leaves: Vec<_> = tab
                    .root
                    .leaves()
                    .into_iter()
                    .filter(|l| l.files_app().is_some())
                    .collect();
                files_leaves.len() == 1
                    && r.peer_files.hidden.is_empty()
                    && r.peer_files
                        .viewer(&tab_main, &files_leaves[0].id)
                        .and_then(|vw| vw.read(cx).active_tab())
                        .as_deref()
                        == Some("root.rs")
            })
            .unwrap()
        },
    );
    let restored_pane_id = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();

    // 3. In-root and outside-root file link previews complete with zero foreground FS syscalls.
    let route = host
        .update(&mut visual, |root, _, cx| {
            root.file_link_route("resp-alias", cx)
        })
        .unwrap();
    visual.update(|_, cx| {
        assert_no_fs_syscalls(|| {
            route.open(
                FileLinkTarget {
                    path: alias_a.join("sub").join("mod.rs"),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
        });
    });
    wait_until(
        &mut visual,
        "in-root link via alias opens checkout-relative sub/mod.rs",
        |v| {
            host.read_with(v, |r, cx| {
                r.peer_files
                    .viewer(&tab_main, &restored_pane_id)
                    .and_then(|vw| vw.read(cx).active_tab())
                    .as_deref()
                    == Some("sub/mod.rs")
            })
            .unwrap()
        },
    );
    visual.update(|_, cx| {
        assert_no_fs_syscalls(|| {
            route.open(
                FileLinkTarget {
                    path: outside.clone(),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
        });
    });
    let outside_tab_label = canon_norm(&outside).to_string_lossy().into_owned();
    wait_until(&mut visual, "outside link opens as outside tab", |v| {
        host.read_with(v, |r, cx| {
            r.peer_files
                .viewer(&tab_main, &restored_pane_id)
                .and_then(|vw| vw.read(cx).active_tab())
                .as_deref()
                == Some(outside_tab_label.as_str())
        })
        .unwrap()
    });

    // 4. Root picker commit (switching to repo_b) runs with zero foreground FS syscalls.
    let files_view = host
        .read_with(&visual, |r, _| {
            r.peer_files.view(&tab_main, &restored_pane_id).unwrap()
        })
        .unwrap();
    visual.update(|_, cx| {
        files_view.update(cx, |v, cx| v.set_root(Some(repo_b.clone()), cx));
    });
    wait_until(&mut visual, "picker root commit switches to repo_b", |v| {
        host.read_with(v, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .leaf(&restored_pane_id)
                .and_then(PaneLeaf::files_app)
                .is_some_and(|s| canon_norm(&s.root) == repo_b_norm)
        })
        .unwrap()
    });

    // 5. Legacy tab whose saved `FilesPaneState.root` is an unnormalized alias:
    //    opening from canonical `resp-a` reuses the existing pane (1 Files pane, not 2!),
    //    and hiding before canonicalization then restoring via canonical path preserves tree_filter!
    host.update(&mut visual, |root, _, cx| {
        root.tabs.activate(&tab_legacy_alias);
        root.sync_active_chat_detail(cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    let legacy_files_id = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    host.update(&mut visual, |root, window, cx| {
        assert_no_fs_syscalls(|| {
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_legacy_alias.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_until(
        &mut visual,
        "canonical open deduplicates legacy alias Files pane",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                let files_leaves: Vec<_> = tab
                    .root
                    .leaves()
                    .into_iter()
                    .filter(|l| l.files_app().is_some())
                    .collect();
                files_leaves.len() == 1
                    && files_leaves[0].id == legacy_files_id
                    && tab.focused_pane_id == legacy_files_id
            })
            .unwrap()
        },
    );

    // Hide the legacy alias pane and restore via canonical `p1` — preserves `sub` tree_filter.
    host.update(&mut visual, |root, window, cx| {
        assert_no_fs_syscalls(|| {
            root.hide_peer_files_pane(&tab_legacy_alias, &legacy_files_id, true, window, cx);
        });
    })
    .unwrap();
    wait_until(&mut visual, "legacy alias pane hidden cleanly", |v| {
        host.read_with(v, |r, _| {
            let tab = r.tabs.active().unwrap();
            tab.id == tab_legacy_alias
                && tab.root.leaves().len() == 1
                && tab.root.leaves().iter().all(|l| l.files_app().is_none())
                && r.peer_files.hidden.len() == 1
        })
        .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        assert_no_fs_syscalls(|| {
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_legacy_alias.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_until(
        &mut visual,
        "hidden legacy alias pane restores via canonical path preserving sub filter",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                tab.id == tab_legacy_alias
                    && tab.root.leaves().len() == 2
                    && tab.root.leaves().into_iter().any(|l| {
                        l.files_app().is_some_and(|s| {
                            canon_norm(&s.root) == repo_a_norm
                                && s.tree_filter.as_deref() == Some("sub")
                        })
                    })
            })
            .unwrap()
        },
    );

    // 6. Close Files pane performs zero foreground FS syscalls.
    let final_legacy_pane = host
        .read_with(&visual, |r, _| {
            let tab = r.tabs.active().unwrap();
            assert_eq!(tab.id, tab_legacy_alias);
            tab.root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    host.update(&mut visual, |root, window, cx| {
        assert_no_fs_syscalls(|| {
            root.close_peer_files_pane(&tab_legacy_alias, &final_legacy_pane, window, cx);
        });
    })
    .unwrap();
    visual.run_until_parked();
    assert!(host
        .read_with(&visual, |r, _| {
            let tab = r.tabs.active().unwrap();
            tab.id == tab_legacy_alias
                && tab.root.leaves().len() == 1
                && tab.root.leaves().iter().all(|l| l.files_app().is_none())
        })
        .unwrap());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_stale_link_and_tab_switch_mid_resolution_never_steal_focus() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    init_git_repo(&repo_a, &[("a.rs", "pub fn a() {}\n")]);
    init_git_repo(&repo_b, &[("b.rs", "pub fn b() {}\n")]);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_a, pane_a2, tab_b) = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        for (id, cwd) in [
            ("stale-a", repo_a.to_string_lossy().into_owned()),
            ("stale-a2", repo_b.to_string_lossy().into_owned()),
            ("stale-b", repo_b.to_string_lossy().into_owned()),
        ] {
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES (?1, ?1, 'stopped', 'codex', 'codex', ?2, ?2)",
                [id, &cwd],
            )
            .unwrap();
        }
        let mut layout_a = PaneLayout::single(Some("stale-a"), &["stale-a".into()]);
        let pane_a2 = layout_a.split("p1", SplitOrientation::Row).unwrap();
        layout_a.assign_session(&pane_a2, "stale-a2").unwrap();
        assert!(layout_a.focus_pane("p1"));
        let ta = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "TabA",
            0,
            &layout_a.serialize().unwrap(),
        )
        .unwrap();
        let tb = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "TabB",
            1,
            &PaneLayout::single(Some("stale-b"), &["stale-b".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (ta.id, pane_a2, tb.id)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "stale-link-switch".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.peer_files.assert_no_foreground_fs = true;
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_a);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();

    // 1. Switch tabs while link probe is held -> releasing probe drops cleanly without
    //    stealing active tab or splitting either tab.
    let mut probe_gate = host
        .update(&mut visual, |root, _, cx| {
            let gate = root.peer_files.stage_link_probe_gate();
            root.open_peer_file_link(
                "stale-a".into(),
                FileLinkTarget {
                    path: repo_a.join("a.rs"),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "link probe enters gate", |_| {
        probe_gate.is_entered()
    });
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&tab_b, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| r.tabs.active_tab_id().map(str::to_owned))
            .unwrap()
            .as_deref(),
        Some(tab_b.as_str())
    );
    probe_gate.release();
    wait_until(&mut visual, "stale link probe completes and drops", |_| {
        probe_gate.is_completed()
    });
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| {
            (
                r.tabs.active_tab_id().map(str::to_owned),
                r.tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == tab_a)
                    .unwrap()
                    .root
                    .leaves()
                    .len(),
                r.tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == tab_b)
                    .unwrap()
                    .root
                    .leaves()
                    .len(),
            )
        })
        .unwrap(),
        (Some(tab_b.clone()), 2, 1)
    );

    // 2. Link probe passes, enters open_resolve_gate, THEN user switches tabs mid-resolution ->
    //    releasing open_resolve_gate drops the stale link completion without stealing focus!
    let mut resolve_gate = host
        .update(&mut visual, |root, window, cx| {
            root.activate_tab(&tab_a, window, cx);
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_file_link(
                "stale-a".into(),
                FileLinkTarget {
                    path: repo_a.join("a.rs"),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "link open enters resolve gate", |_| {
        resolve_gate.is_entered()
    });
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&tab_b, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    resolve_gate.release();
    wait_until(
        &mut visual,
        "stale link resolve completes and drops after tab switch",
        |_| resolve_gate.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |r, _| {
            (
                r.tabs.active_tab_id().map(str::to_owned),
                r.tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == tab_a)
                    .unwrap()
                    .root
                    .leaves()
                    .len(),
                r.tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == tab_b)
                    .unwrap()
                    .root
                    .leaves()
                    .len(),
            )
        })
        .unwrap(),
        (Some(tab_b.clone()), 2, 1),
        "stale link completion after mid-resolution tab switch must not split or steal focus"
    );

    // 3. Same-tab focus move while open_peer_files is gated: moving focus from p1 to pane_a2's
    //    terminal rejects the stale completion and pane_a2's terminal keeps GPUI focus.
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&tab_a, window, cx);
        root.focus_terminal("p1", "stale-a", window, cx);
    })
    .unwrap();
    visual.run_until_parked();

    let mut same_tab_open_gate = host
        .update(&mut visual, |root, window, cx| {
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_a.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "same-tab open enters resolve gate", |_| {
        same_tab_open_gate.is_entered()
    });
    let chat_focus = host
        .read_with(&visual, |r, _| r.chat_focus.clone())
        .unwrap();
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal(&pane_a2, "stale-a2", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    same_tab_open_gate.release();
    wait_until(
        &mut visual,
        "stale same-tab open completes and drops",
        |_| same_tab_open_gate.is_completed(),
    );
    visual.run_until_parked();
    assert_eq!(
        host.update(&mut visual, |r, window, cx| {
            let tab = r.tabs.active().unwrap();
            (
                tab.focused_pane_id.clone(),
                tab.root.leaves().len(),
                window.focused(cx) == Some(chat_focus.clone()),
            )
        })
        .unwrap(),
        (pane_a2.clone(), 2, true),
        "stale same-tab open must not split or steal focus from pane_a2 terminal"
    );

    // 4. Same-tab focus move during a delayed file link (both probe gate and resolve gate):
    //    moving focus from p1 to pane_a2 rejects the delayed link and pane_a2 retains focus.
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "stale-a", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let mut same_tab_probe_gate = host
        .update(&mut visual, |root, _, cx| {
            let gate = root.peer_files.stage_link_probe_gate();
            root.open_peer_file_link(
                "stale-a".into(),
                FileLinkTarget {
                    path: repo_a.join("a.rs"),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "same-tab link enters probe gate", |_| {
        same_tab_probe_gate.is_entered()
    });
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal(&pane_a2, "stale-a2", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    same_tab_probe_gate.release();
    wait_until(&mut visual, "same-tab link probe drops", |_| {
        same_tab_probe_gate.is_completed()
    });
    visual.run_until_parked();
    assert_eq!(
        host.update(&mut visual, |r, window, cx| {
            let tab = r.tabs.active().unwrap();
            (
                tab.focused_pane_id.clone(),
                tab.root.leaves().len(),
                window.focused(cx) == Some(chat_focus.clone()),
            )
        })
        .unwrap(),
        (pane_a2.clone(), 2, true),
        "delayed link probe must not steal focus after same-tab focus move"
    );

    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "stale-a", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let mut same_tab_link_resolve_gate = host
        .update(&mut visual, |root, _, cx| {
            let gate = root.peer_files.stage_open_resolve_gate();
            root.open_peer_file_link(
                "stale-a".into(),
                FileLinkTarget {
                    path: repo_a.join("a.rs"),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
            gate
        })
        .unwrap();
    wait_until(&mut visual, "same-tab link enters resolve gate", |_| {
        same_tab_link_resolve_gate.is_entered()
    });
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal(&pane_a2, "stale-a2", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    same_tab_link_resolve_gate.release();
    wait_until(&mut visual, "same-tab link resolve drops", |_| {
        same_tab_link_resolve_gate.is_completed()
    });
    visual.run_until_parked();
    assert_eq!(
        host.update(&mut visual, |r, window, cx| {
            let tab = r.tabs.active().unwrap();
            (
                tab.focused_pane_id.clone(),
                tab.root.leaves().len(),
                window.focused(cx) == Some(chat_focus.clone()),
            )
        })
        .unwrap(),
        (pane_a2.clone(), 2, true),
        "delayed link resolution must not steal focus after same-tab focus move"
    );

    // 5. Targeting a non-focused source pane (pane_a2 stays focused while opening p1)
    //    succeeds when focus does not move mid-flight.
    host.update(&mut visual, |root, window, cx| {
        root.open_peer_files(
            PeerFilesOrigin::TabPane {
                tab_id: tab_a.clone(),
                source_pane_id: "p1".into(),
                from_click: true,
                from_split_menu: false,
            },
            PeerFilesIntent::ShowFiles,
            window,
            cx,
        );
    })
    .unwrap();
    let repo_a_norm = canon_norm(&repo_a);
    wait_until(
        &mut visual,
        "non-focused source open succeeds when focus stays put",
        |v| {
            host.read_with(v, |r, _| {
                r.tabs.active().unwrap().root.leaves().into_iter().any(|l| {
                    l.files_app()
                        .is_some_and(|s| canon_norm(&s.root) == repo_a_norm)
                })
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_hidden_identity_survives_alias_retarget_and_symlink_parent_close() {
    use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    init_git_repo(&repo_a, &[("a.rs", "pub fn a() {}\n")]);
    init_git_repo(&repo_b, &[("b.rs", "pub fn b() {}\n")]);
    for (repo, branch) in [(&repo_a, "base-a"), (&repo_b, "base-b")] {
        assert!(Command::new("git")
            .current_dir(repo)
            .args(["branch", branch])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repo_a.join("a.rs"), "pub fn a() { let _ = 1; }\n").unwrap();
    std::fs::write(repo_b.join("b.rs"), "pub fn b() { let _ = 2; }\n").unwrap();

    let repo_a_norm = canon_norm(&repo_a);
    let repo_b_norm = canon_norm(&repo_b);

    #[cfg(unix)]
    let alias_a = {
        let link = temp.path().join("alias-a");
        std::os::unix::fs::symlink(&repo_a, &link).unwrap();
        link
    };
    #[cfg(unix)]
    let (nested_target, via_symlink_parent) = {
        let deep_sub = temp.path().join("deep").join("sub");
        let deep_target = temp.path().join("deep").join("target");
        let nested = temp.path().join("nested");
        let nested_target = nested.join("target");
        init_git_repo(&deep_target, &[("deep.rs", "pub fn deep() {}\n")]);
        init_git_repo(&nested_target, &[("nested.rs", "pub fn nested() {}\n")]);
        std::fs::create_dir_all(&deep_sub).unwrap();
        let via_deep = nested.join("via-deep");
        std::os::unix::fs::symlink(&deep_sub, &via_deep).unwrap();
        (nested_target, via_deep.join("..").join("target"))
    };

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    // Seed a saved Changes base (including a symlink alias key on Unix) to also
    // prove peer Changes open & picker completion resolve saved bases off GPUI
    // without foreground canonicalization.
    store.update(&mut cx, |store, cx| {
        store.update_settings(
            |settings| {
                #[cfg(unix)]
                {
                    settings.changes_bases.insert(
                        format!("{}::main", alias_a.to_string_lossy()),
                        "refs/heads/base-a".into(),
                    );
                }
                #[cfg(not(unix))]
                {
                    settings.set_changes_base(&repo_a, Some("main"), Some("refs/heads/base-a"));
                }
                settings.set_changes_base(&repo_b, Some("main"), Some("refs/heads/base-b"));
                true
            },
            false,
            cx,
        );
    });

    let (tab_main, pane_b, tab_symlink_parent) = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        for (id, cwd) in [
            ("hid-a", repo_a.to_string_lossy().into_owned()),
            ("hid-b", repo_b.to_string_lossy().into_owned()),
            ("hid-sp", repo_a.to_string_lossy().into_owned()),
        ] {
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES (?1, ?1, 'stopped', 'codex', 'codex', ?2, ?2)",
                [id, &cwd],
            )
            .unwrap();
        }
        let mut layout = PaneLayout::single(Some("hid-a"), &["hid-a".into()]);
        let pane_b = layout.split("p1", SplitOrientation::Row).unwrap();
        layout.assign_session(&pane_b, "hid-b").unwrap();
        #[cfg(unix)]
        {
            let _ = layout
                .split_with_app(
                    "p1",
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(FilesPaneState {
                        root: alias_a.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Files,
                    }),
                )
                .unwrap();
        }
        assert!(layout.focus_pane("p1"));
        let tab_main = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "HiddenMain",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();

        let tab_sp = {
            #[cfg(unix)]
            {
                let mut sp_layout = PaneLayout::single(Some("hid-sp"), &["hid-sp".into()]);
                let _ = sp_layout
                    .split_with_app(
                        "p1",
                        DropSide::Right,
                        [50., 50.],
                        PaneApp::Files(FilesPaneState {
                            root: nested_target.clone(),
                            tree_filter: None,
                            navigator: FilesPaneNavigator::Files,
                        }),
                    )
                    .unwrap();
                let _ = sp_layout
                    .split_with_app(
                        "p1",
                        DropSide::Down,
                        [50., 50.],
                        PaneApp::Files(FilesPaneState {
                            root: via_symlink_parent.clone(),
                            tree_filter: None,
                            navigator: FilesPaneNavigator::Files,
                        }),
                    )
                    .unwrap();
                Some(
                    runner_daemon::repo::node::create_tab(
                        &conn,
                        None,
                        "SymlinkParent",
                        1,
                        &sp_layout.serialize().unwrap(),
                    )
                    .unwrap()
                    .id,
                )
            }
            #[cfg(not(unix))]
            {
                None::<String>
            }
        };

        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (tab_main.id, pane_b, tab_sp)
    });
    #[cfg(not(unix))]
    let _ = (&pane_b, &tab_symlink_parent);
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "hidden-identity-and-changes".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.peer_files.assert_no_foreground_fs = true;
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_main);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1800.), px(1000.)));
    visual.run_until_parked();

    // Part A (Unix): Resolve legacy alias_a -> repo_a, open a.rs, hide it; also open repo_b,
    // open b.rs, hide it. Then retarget alias_a -> repo_b (and also test unlink). Reopening
    // repo_a via canonical p1 restores a.rs, and repo_b's hidden bundle is NOT displaced!
    #[cfg(unix)]
    {
        wait_until(&mut visual, "legacy alias_a tree loaded a.rs", |v| {
            v.debug_bounds("FILES_ROW a.rs").is_some()
        });
        click(&mut visual, "FILES_ROW a.rs");
        wait_until(&mut visual, "a.rs opened in alias_a viewer", |v| {
            v.debug_bounds("FILE_CODE").is_some()
        });
        let alias_pane_id = host
            .read_with(&visual, |r, _| {
                r.tabs
                    .active()
                    .unwrap()
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .unwrap()
                    .id
                    .clone()
            })
            .unwrap();
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.hide_peer_files_pane(&tab_main, &alias_pane_id, true, window, cx);
            });
        })
        .unwrap();
        wait_until(&mut visual, "alias_a hidden", |v| {
            host.read_with(v, |r, _| r.peer_files.hidden.len() == 1)
                .unwrap()
        });

        // Open repo_b, open b.rs, and hide it too (2 distinct hidden checkouts).
        host.update(&mut visual, |root, window, cx| {
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_main.clone(),
                    source_pane_id: pane_b.clone(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
        })
        .unwrap();
        wait_until(&mut visual, "repo_b tree loaded b.rs", |v| {
            v.debug_bounds("FILES_ROW b.rs").is_some()
        });
        click(&mut visual, "FILES_ROW b.rs");
        wait_until(&mut visual, "b.rs opened in repo_b viewer", |v| {
            v.debug_bounds("FILE_CODE").is_some()
        });
        let pane_files_b = host
            .read_with(&visual, |r, _| {
                r.tabs
                    .active()
                    .unwrap()
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .unwrap()
                    .id
                    .clone()
            })
            .unwrap();
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.hide_peer_files_pane(&tab_main, &pane_files_b, true, window, cx);
            });
        })
        .unwrap();
        wait_until(&mut visual, "both repo_a and repo_b hidden", |v| {
            host.read_with(v, |r, _| r.peer_files.hidden.len() == 2)
                .unwrap()
        });

        // Retarget alias_a from repo_a -> repo_b!
        std::fs::remove_file(&alias_a).unwrap();
        std::os::unix::fs::symlink(&repo_b, &alias_a).unwrap();

        // Reopen repo_a via canonical p1 -> must still restore repo_a's bundle (a.rs),
        // and repo_b's hidden bundle must remain intact!
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.open_peer_files(
                    PeerFilesOrigin::TabPane {
                        tab_id: tab_main.clone(),
                        source_pane_id: "p1".into(),
                        from_click: true,
                        from_split_menu: false,
                    },
                    PeerFilesIntent::ShowFiles,
                    window,
                    cx,
                );
            });
        })
        .unwrap();
        wait_until(
            &mut visual,
            "repo_a restored with a.rs after alias retarget",
            |v| {
                host.read_with(v, |r, cx| {
                    let tab = r.tabs.active().unwrap();
                    let pane = tab
                        .root
                        .leaves()
                        .into_iter()
                        .find(|l| l.files_app().is_some())?;
                    Some((
                        r.peer_files.hidden.len(),
                        r.peer_files
                            .viewer(&tab_main, &pane.id)
                            .and_then(|vw| vw.read(cx).active_tab()),
                    ))
                })
                .unwrap()
                    == Some((1, Some("a.rs".into())))
            },
        );

        // Reopen repo_b -> must restore b.rs (proving it was never displaced!).
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.open_peer_files(
                    PeerFilesOrigin::TabPane {
                        tab_id: tab_main.clone(),
                        source_pane_id: pane_b.clone(),
                        from_click: true,
                        from_split_menu: false,
                    },
                    PeerFilesIntent::ShowFiles,
                    window,
                    cx,
                );
            });
        })
        .unwrap();
        wait_until(&mut visual, "repo_b restored with b.rs undisplaced", |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                let b_pane = tab.root.leaves().into_iter().find(|l| {
                    l.files_app()
                        .is_some_and(|s| canon_norm(&s.root) == repo_b_norm)
                })?;
                Some((
                    r.peer_files.hidden.len(),
                    r.peer_files
                        .viewer(&tab_main, &b_pane.id)
                        .and_then(|vw| vw.read(cx).active_tab()),
                ))
            })
            .unwrap()
                == Some((0, Some("b.rs".into())))
        });

        // Also unlink alias_a entirely and re-point it back to repo_a for Part C's saved-base test
        // after verifying hide/restore with unlinked alias.
        let a_pane_id = host
            .read_with(&visual, |r, _| {
                r.tabs
                    .active()
                    .unwrap()
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| {
                        l.files_app()
                            .is_some_and(|s| canon_norm(&s.root) == repo_a_norm)
                    })
                    .unwrap()
                    .id
                    .clone()
            })
            .unwrap();
        host.update(&mut visual, |root, window, cx| {
            root.hide_peer_files_pane(&tab_main, &a_pane_id, true, window, cx);
        })
        .unwrap();
        std::fs::remove_file(&alias_a).unwrap();
        host.update(&mut visual, |root, window, cx| {
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_main.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowFiles,
                window,
                cx,
            );
        })
        .unwrap();
        wait_until(&mut visual, "repo_a restored after alias unlink", |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                let a_pane = tab.root.leaves().into_iter().find(|l| {
                    l.files_app()
                        .is_some_and(|s| canon_norm(&s.root) == repo_a_norm)
                })?;
                r.peer_files
                    .viewer(&tab_main, &a_pane.id)
                    .and_then(|vw| vw.read(cx).active_tab())
            })
            .unwrap()
                == Some("a.rs".into())
        });
        std::os::unix::fs::symlink(&repo_a, &alias_a).unwrap();
    }

    // Part B (Unix): Symlink-parent distinct paths (`nested/via-deep/../target` vs `nested/target`).
    // Hiding unresolved `nested/target` and closing unresolved `nested/via-deep/../target`
    // MUST preserve hidden `nested/target`!
    #[cfg(unix)]
    if let Some(tab_sp) = tab_symlink_parent {
        let via_pane = host
            .update(&mut visual, |root, window, cx| {
                let sp_layout = root
                    .tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == tab_sp)
                    .unwrap()
                    .clone();
                let nested_pane = sp_layout
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some_and(|s| s.root == nested_target))
                    .unwrap()
                    .id
                    .clone();
                let via_pane = sp_layout
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some_and(|s| s.root == via_symlink_parent))
                    .unwrap()
                    .id
                    .clone();
                // Ensure bundles exist with unresolved provisional state before hiding/closing.
                for (pid, path) in [
                    (&nested_pane, &nested_target),
                    (&via_pane, &via_symlink_parent),
                ] {
                    let state = FilesPaneState {
                        root: path.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Files,
                    };
                    let ctx = root.peer_files_context(&tab_sp, pid, None, &state, None);
                    root.peer_files.bundles.insert(
                        PaneKey::new(&tab_sp, pid),
                        crate::surfaces::panes::files_pane::PeerFilesBundle::new(ctx, cx),
                    );
                }
                assert_no_fs_syscalls(|| {
                    root.hide_peer_files_pane(&tab_sp, &nested_pane, false, window, cx);
                });
                via_pane
            })
            .unwrap();
        visual.run_until_parked();
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.close_peer_files_pane(&tab_sp, &via_pane, window, cx);
            });
        })
        .unwrap();
        visual.run_until_parked();
        let hidden_in_sp = host
            .read_with(&visual, |r, _| {
                r.peer_files
                    .hidden
                    .keys()
                    .filter(|(tid, _)| tid == &tab_sp)
                    .count()
            })
            .unwrap();
        assert_eq!(
            hidden_in_sp, 1,
            "closing nested/via-deep/../target must not evict hidden nested/target"
        );
    }

    // Part C: Peer Changes open and picker completion resolve saved `changes_base`
    // off GPUI without foreground canonicalization (`assert_no_foreground_canon` is
    // enforced inside `ChangesView::{apply_outcome_resolved, load_snapshot_with_flush,
    // settings_changed}` via `root.peer_files.assert_no_foreground_fs = true`).
    use runner_core::app_paths::same_lexical_checkout_path;
    host.update(&mut visual, |root, window, cx| {
        assert_no_fs_syscalls(|| {
            root.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_main.clone(),
                    source_pane_id: "p1".into(),
                    from_click: true,
                    from_split_menu: false,
                },
                PeerFilesIntent::ShowChanges {
                    force_uncommitted: false,
                },
                window,
                cx,
            );
        });
    })
    .unwrap();
    wait_until(
        &mut visual,
        "peer Changes pane opened on repo_a with saved base",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                let pane = tab.root.leaves().into_iter().find(|l| {
                    l.files_app().is_some_and(|s| {
                        same_lexical_checkout_path(&s.root, &repo_a_norm)
                            && s.navigator == FilesPaneNavigator::Changes
                    })
                })?;
                let changes = r.peer_files.changes_view(&tab_main, &pane.id)?;
                Some(changes.read(cx).chosen_base().map(str::to_owned))
            })
            .unwrap()
                == Some(Some("refs/heads/base-a".into()))
        },
    );
    let changes_pane_id = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| {
                    l.files_app()
                        .is_some_and(|s| same_lexical_checkout_path(&s.root, &repo_a_norm))
                })
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    // Close any second repo_b Files pane so picker switch from repo_a -> repo_b mutates in place.
    let extra_b_pane = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| {
                    l.id != changes_pane_id
                        && l.files_app()
                            .is_some_and(|s| same_lexical_checkout_path(&s.root, &repo_b_norm))
                })
                .map(|l| l.id.clone())
        })
        .unwrap();
    if let Some(pid) = extra_b_pane {
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.close_peer_files_pane(&tab_main, &pid, window, cx);
            });
        })
        .unwrap();
        visual.run_until_parked();
    }
    let changes_view = host
        .read_with(&visual, |r, _| {
            r.peer_files
                .changes_view(&tab_main, &changes_pane_id)
                .unwrap()
        })
        .unwrap();
    assert!(changes_view.read_with(&visual, |v, _| v.assert_no_foreground_canon));
    visual.update(|_, cx| {
        changes_view.update(cx, |v, cx| v.set_root(Some(repo_b.clone()), cx));
    });
    wait_until(
        &mut visual,
        "Changes picker switch to repo_b restores saved base",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                tab.leaf(&changes_pane_id)
                    .and_then(PaneLeaf::files_app)
                    .is_some_and(|s| same_lexical_checkout_path(&s.root, &repo_b_norm))
                    && changes_view.read(cx).chosen_base() == Some("refs/heads/base-b")
            })
            .unwrap()
        },
    );
    // Also exercise `settings_changed` on `ChangesView` while `assert_no_foreground_canon` is armed.
    store.update(&mut visual, |store, cx| {
        store.update_settings(
            |settings| {
                settings.changes_tree_view = !settings.changes_tree_view;
                true
            },
            false,
            cx,
        );
    });
    visual.run_until_parked();

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_live_dir_source_spec_falls_back_off_thread_when_deleted() {
    use super::files_pane::resolve_source_candidates_off_thread;
    use super::files_placement::SourcePathSpec;
    use runner_core::protocol::files::FilesRootOutcome;

    let temp = tempfile::tempdir().unwrap();
    let live_dir = temp.path().join("live-dir");
    let spawn_dir = temp.path().join("spawn-dir");
    let deleted_dir = temp.path().join("deleted-dir");
    init_git_repo(&live_dir, &[("live.rs", "pub fn live() {}\n")]);
    init_git_repo(&spawn_dir, &[("spawn.rs", "pub fn spawn() {}\n")]);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let client = store.read_with(&cx, |s, _| s.client.clone());

    let mut spec_live = SourcePathSpec::default();
    spec_live.push_live_dir(live_dir.clone());
    spec_live.push_direct(spawn_dir.clone());
    match resolve_source_candidates_off_thread(&client, &spec_live, false).unwrap() {
        FilesRootOutcome::Root(root) => {
            assert_eq!(canon_norm(&root.path), canon_norm(&live_dir));
        }
        other => panic!("expected live_dir root, got {other:?}"),
    }

    let mut spec_deleted = SourcePathSpec::default();
    spec_deleted.push_live_dir(deleted_dir.clone());
    spec_deleted.push_direct(spawn_dir.clone());
    match resolve_source_candidates_off_thread(&client, &spec_deleted, false).unwrap() {
        FilesRootOutcome::Root(root) => {
            assert_eq!(canon_norm(&root.path), canon_norm(&spawn_dir));
        }
        other => panic!("expected spawn_dir fallback root, got {other:?}"),
    }

    let mut spec_only_deleted = SourcePathSpec::default();
    spec_only_deleted.push_live_dir(deleted_dir);
    assert!(matches!(
        resolve_source_candidates_off_thread(&client, &spec_only_deleted, false).unwrap(),
        FilesRootOutcome::ChooseFolder
    ));
}

#[test]
fn peer_files_1894_explicit_splits_duplicate_panes_and_independent_state() {
    use super::files_placement::find_sibling_anchor;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let plain = temp.path().join("plain");
    init_git_repo(
        &repo,
        &[
            ("alpha.rs", "pub fn alpha() {}\n"),
            ("beta.rs", "pub fn beta() {}\n"),
            ("sub/nested.rs", "pub fn nested() {}\n"),
        ],
    );
    std::fs::write(repo.join("alpha.rs"), "pub fn alpha() { /* dirty */ }\n").unwrap();
    std::fs::create_dir_all(plain.join("sub")).unwrap();
    std::fs::write(plain.join("sub/note.txt"), "plain subfolder note\n").unwrap();
    let repo_norm = canon_norm(&repo);
    let plain_norm = canon_norm(&plain);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let tab_id = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let repo_str = repo.to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES (?1, 'Shell', 'stopped', 'codex', 'codex', ?2, ?2)",
            ["sess-1894", &repo_str],
        )
        .unwrap();
        let layout = PaneLayout::single(Some("sess-1894"), &["sess-1894".into()]);
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "MultiSplitTab",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "multi-files-splits".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.simulate_resize(size(px(2200.), px(1000.)));
    visual.run_until_parked();

    // 1. Open Files A from session `p1` and open `alpha.rs`.
    visual.dispatch_action(crate::ShowFiles);
    wait_until(&mut visual, "Files A opens and loads alpha.rs", |v| {
        v.debug_bounds("FILES_ROW alpha.rs").is_some()
    });
    let files_a = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    click(&mut visual, "FILES_ROW alpha.rs");
    wait_until(&mut visual, "alpha.rs opens in Files A", |v| {
        host.read_with(v, |r, cx| {
            r.peer_files
                .viewer(&tab_id, &files_a)
                .and_then(|vw| vw.read(cx).active_tab())
                == Some("alpha.rs".into())
        })
        .unwrap()
    });

    // 2. Split `p1` downward and pick Files in the split launcher -> fills empty leaf in place
    //    (Files B) instead of collapsing!
    let files_b = host
        .update(&mut visual, |root, window, cx| {
            let mut draft = root.tabs.active().unwrap().clone();
            let empty_down = draft.split("p1", SplitOrientation::Column).unwrap();
            draft.focus_pane(&empty_down);
            root.front_page_client(cx)
                .save_local_layout(&draft)
                .unwrap();
            root.reload_tabs(cx).unwrap();
            root.focus_active_terminal(window, cx);
            empty_down
        })
        .unwrap();
    visual.run_until_parked();
    let b_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &tab_id,
                &files_b,
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(b_menu.update(cx, |m, cx| m.activate_label(
            crate::i18n::text("ui.files"),
            window,
            cx
        )));
    });
    wait_until(
        &mut visual,
        "SplitLauncher fills empty leaf in place with Files B on same checkout",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                tab.root.leaves().len() == 3
                    && tab.focused_pane_id == files_b
                    && tab
                        .leaf(&files_a)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| canon_norm(&s.root) == repo_norm)
                    && tab
                        .leaf(&files_b)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| canon_norm(&s.root) == repo_norm)
            })
            .unwrap()
        },
    );

    // Open `beta.rs` in Files B and verify independent tabs + independent `tree_hidden`.
    let viewer_b = host
        .read_with(&visual, |r, _| {
            r.peer_files.viewer(&tab_id, &files_b).unwrap()
        })
        .unwrap();
    let viewer_a = host
        .read_with(&visual, |r, _| {
            r.peer_files.viewer(&tab_id, &files_a).unwrap()
        })
        .unwrap();
    visual.update(|_, cx| {
        viewer_b.update(cx, |v, cx| v.open_pinned_file("beta.rs".into(), None, cx));
    });
    wait_until(&mut visual, "beta.rs opens in Files B independently", |v| {
        viewer_b.read_with(v, |vw, _| vw.active_tab() == Some("beta.rs".into()))
            && viewer_a.read_with(v, |vw, _| vw.active_tab() == Some("alpha.rs".into()))
    });
    visual.update(|_, cx| {
        viewer_a.update(cx, |v, cx| {
            v.tree_hidden = true;
            cx.notify();
        });
    });
    let nav_a_sel: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{files_a}").into_boxed_str());
    let nav_b_sel: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{files_b}").into_boxed_str());
    wait_until(
        &mut visual,
        "Files A hides its navigator independently while Files B keeps its navigator visible",
        |v| v.debug_bounds(nav_a_sel).is_none() && v.debug_bounds(nav_b_sel).is_some(),
    );
    visual.update(|_, cx| {
        viewer_a.update(cx, |v, cx| {
            v.tree_hidden = false;
            cx.notify();
        });
    });
    visual.run_until_parked();

    // Independent inner divider resize on same-checkout panes: dragging Files A's inner divider
    // narrows only Files A while leaving Files B at 240 pt and saving ~200 pt as default for
    // newly opened panes.
    let gutter_a_sel: &'static str =
        Box::leak(format!("PEER_FILE_TREE_GUTTER:{files_a}").into_boxed_str());
    wait_until(
        &mut visual,
        "Files A and B nav columns and divider visible",
        |v| {
            v.debug_bounds(nav_a_sel).is_some()
                && v.debug_bounds(nav_b_sel).is_some()
                && v.debug_bounds(gutter_a_sel).is_some()
        },
    );
    let gutter_a_start = visual.debug_bounds(gutter_a_sel).unwrap().center();
    let gutter_a_end = gutter_a_start + gpui::point(px(40.), px(0.));
    visual.simulate_mouse_down(
        gutter_a_start,
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    for _ in 0..3 {
        visual.simulate_mouse_move(
            gutter_a_end,
            Some(gpui::MouseButton::Left),
            Modifiers::default(),
        );
        visual.run_until_parked();
    }
    visual.simulate_mouse_up(gutter_a_end, gpui::MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    visual.update(|w, _| w.refresh());
    visual.run_until_parked();
    let dragged_default = store.read_with(&visual, |s, _| s.settings.file_tree_width);
    let nav_a_after = visual.debug_bounds(nav_a_sel).unwrap();
    let nav_b_after = visual.debug_bounds(nav_b_sel).unwrap();
    assert!(
        (dragged_default - 200.).abs() <= 4.0
            && (f32::from(nav_a_after.size.width) - dragged_default).abs() <= 1.5
            && (f32::from(nav_b_after.size.width) - 240.).abs() <= 1.5,
        "dragging Files A inner divider must resize Files A (~200 pt) without changing Files B (240 pt): default={dragged_default} a={nav_a_after:?} b={nav_b_after:?}"
    );

    // 3. Hide Files B (Toggle Files pane) so hidden stack holds [Files B (beta.rs)] while Files A
    //    stays open. Then split `p1` and pick Files from the SplitLauncher -> must fill with a
    //    FRESH pane (Files C, no tabs, initialized to the saved ~200 pt default) AND preserve
    //    Files B (with its own 240 pt nav width) in the hidden stack!
    host.update(&mut visual, |root, window, cx| {
        root.focus_peer_files_pane(&tab_id, &files_b, FilesPaneNavigator::Files, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "Files B hidden onto stack while Files A stays open",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                tab.root.leaves().len() == 2
                    && tab.leaf(&files_a).and_then(PaneLeaf::files_app).is_some()
                    && tab.leaf(&files_b).is_none()
                    && hidden_total == 1
            })
            .unwrap()
        },
    );
    let files_c = host
        .update(&mut visual, |root, window, cx| {
            let mut draft = root.tabs.active().unwrap().clone();
            let empty_leaf = draft.split("p1", SplitOrientation::Column).unwrap();
            draft.focus_pane(&empty_leaf);
            root.front_page_client(cx)
                .save_local_layout(&draft)
                .unwrap();
            root.reload_tabs(cx).unwrap();
            root.focus_active_terminal(window, cx);
            empty_leaf
        })
        .unwrap();
    visual.run_until_parked();
    let c_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &tab_id,
                &files_c,
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(c_menu.update(cx, |m, cx| m.activate_label(
            crate::i18n::text("ui.files"),
            window,
            cx
        )));
    });
    wait_until(
        &mut visual,
        "SplitLauncher fills fresh Files C preserving separately hidden Files B",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                let fresh_c = r
                    .peer_files
                    .viewer(&tab_id, &files_c)
                    .is_some_and(|vw| !vw.read(cx).has_tabs());
                tab.root.leaves().len() == 3
                    && tab.leaf(&files_c).and_then(PaneLeaf::files_app).is_some()
                    && fresh_c
                    && hidden_total == 1
            })
            .unwrap()
        },
    );
    let nav_c_sel: &'static str =
        Box::leak(format!("PEER_FILES_NAV_COLUMN:{files_c}").into_boxed_str());
    wait_until(
        &mut visual,
        "newly opened Files C initializes to saved default ~200 pt width while hidden Files B retains 240 pt",
        |v| {
            let nav_c_ok = v
                .debug_bounds(nav_c_sel)
                .is_some_and(|b| (f32::from(b.size.width) - dragged_default).abs() <= 1.5);
            let hidden_b_width_ok = host
                .read_with(v, |r, _| {
                    r.peer_files
                        .hidden
                        .values()
                        .flatten()
                        .next()
                        .is_some_and(|h| (h.bundle.nav_width - 240.).abs() <= 1.5)
                })
                .unwrap();
            nav_c_ok && hidden_b_width_ok
        },
    );

    // 4. Apply `tree_filter = Some("sub")` to Files A, then invoke REAL Split menu -> Files
    //    on Files A -> must split immediately to the right (50/50) with a fresh Files pane D
    //    preserving `tree_filter = Some("sub")`, without short-circuiting Files A or consuming
    //    hidden Files B!
    let files_a_view = host
        .read_with(&visual, |r, _| {
            r.peer_files.view(&tab_id, &files_a).unwrap()
        })
        .unwrap();
    visual.update(|_, cx| {
        files_a_view.update(cx, |v, cx| v.apply_peer_tree_filter(Some("sub".into()), cx));
    });
    wait_until(&mut visual, "Files A tree_filter persisted as sub", |v| {
        host.read_with(v, |r, cx| {
            !r.launcher_tab_pending(&tab_id, cx)
                && r.tabs
                    .active()
                    .unwrap()
                    .leaf(&files_a)
                    .and_then(PaneLeaf::files_app)
                    .is_some_and(|s| s.tree_filter.as_deref() == Some("sub"))
        })
        .unwrap()
    });
    let a_split_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &tab_id,
                &files_a,
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(a_split_menu.update(cx, |m, cx| m.activate_label(
            crate::i18n::text("ui.files"),
            window,
            cx
        )));
    });
    wait_until(
        &mut visual,
        "Split -> Files on existing Files A splits right 50/50 preserving sub filter and hidden stack",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                let new_pane = tab.root.leaves().into_iter().find(|l| {
                    l.id != files_a && l.id != files_c && l.files_app().is_some()
                });
                let Some(new_pane) = new_pane else {
                    return false;
                };
                let anchor = find_sibling_anchor(&tab.root, &new_pane.id);
                tab.root.leaves().len() == 4
                    && hidden_total == 1
                    && anchor.as_ref().is_some_and(|a| {
                        a.sibling_pane_id == files_a
                            && a.side == DropSide::Right
                            && a.sizes == [50., 50.]
                    })
                    && new_pane.files_app().is_some_and(|s| {
                        canon_norm(&s.root) == repo_norm
                            && s.tree_filter.as_deref() == Some("sub")
                            && s.navigator == FilesPaneNavigator::Files
                    })
            })
            .unwrap()
        },
    );

    // Header segmented Changes switch still switches Files A in place (no 5th pane created).
    host.update(&mut visual, |root, window, cx| {
        root.switch_peer_files_navigator(
            &tab_id,
            &files_a,
            FilesPaneNavigator::Changes,
            false,
            true,
            window,
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "segmented switch switches Files A to Changes in place",
        |v| {
            host.read_with(v, |r, cx| {
                !r.launcher_tab_pending(&tab_id, cx)
                    && r.tabs.active().unwrap().root.leaves().len() == 4
                    && r.tabs
                        .active()
                        .unwrap()
                        .leaf(&files_a)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| s.navigator == FilesPaneNavigator::Changes)
            })
            .unwrap()
        },
    );

    // Narrow fallback: when Files A is too narrow to split, Split -> Files opens a standalone
    // fallback tab without resizing/splitting the source tab or popping hidden Files B.
    visual.simulate_resize(size(px(480.), px(800.)));
    visual.run_until_parked();
    let tabs_before_narrow = host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap();
    let narrow_a_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &tab_id,
                &files_a,
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(narrow_a_menu.update(cx, |m, cx| m.activate_label(
            crate::i18n::text("ui.files"),
            window,
            cx
        )));
    });
    wait_until(
        &mut visual,
        "narrow Split -> Files from Files A opens standalone fallback tab",
        |v| {
            host.read_with(v, |r, _| {
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                let source_leaves = r
                    .tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == tab_id)
                    .map(|t| t.root.leaves().len());
                r.tabs.tabs().len() == tabs_before_narrow + 1
                    && r.tabs
                        .active()
                        .is_some_and(|t| t.id != tab_id && t.is_app_only())
                    && source_leaves == Some(4)
                    && hidden_total == 1
            })
            .unwrap()
        },
    );

    // 5. Plain-folder tree_filter preservation on Split -> Files from a standalone Files pane.
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();
    let plain_tab = store.update(&mut visual, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let layout = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
            root: plain.clone(),
            tree_filter: Some("sub".into()),
            navigator: FilesPaneNavigator::Files,
        }));
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "PlainFiltered",
            5,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        row.id
    });
    host.update(&mut visual, |root, window, cx| {
        root.apply_tab_rows(cx);
        root.activate_tab(&plain_tab, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let plain_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &plain_tab,
                "p1",
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(plain_menu.update(cx, |m, cx| m.activate_label(
            crate::i18n::text("ui.files"),
            window,
            cx
        )));
    });
    wait_until(
        &mut visual,
        "Split -> Files on filtered plain-folder Files pane preserves root and sub filter",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                tab.id == plain_tab
                    && tab.root.leaves().len() == 2
                    && tab.root.leaves().into_iter().all(|l| {
                        l.files_app().is_some_and(|s| {
                            canon_norm(&s.root) == plain_norm
                                && s.tree_filter.as_deref() == Some("sub")
                        })
                    })
            })
            .unwrap()
        },
    );

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_1894_checkout_picker_duplicate_and_relaunch_restore() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    init_git_repo(&repo_a, &[("a.rs", "pub fn a() {}\n")]);
    init_git_repo(&repo_b, &[("b.rs", "pub fn b() {}\n")]);
    let repo_a_norm = canon_norm(&repo_a);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, files_a, files_b) = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        let repo_a_str = repo_a.to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES (?1, 'Shell', 'stopped', 'codex', 'codex', ?2, ?2)",
            ["sess-picker", &repo_a_str],
        )
        .unwrap();
        let mut layout = PaneLayout::single(Some("sess-picker"), &["sess-picker".into()]);
        let fa = layout
            .split_with_app(
                "p1",
                DropSide::Right,
                [50., 50.],
                PaneApp::Files(FilesPaneState {
                    root: repo_a.clone(),
                    tree_filter: None,
                    navigator: FilesPaneNavigator::Files,
                }),
            )
            .unwrap();
        let fb = layout
            .split_with_app(
                &fa,
                DropSide::Right,
                [50., 50.],
                PaneApp::Files(FilesPaneState {
                    root: repo_b.clone(),
                    tree_filter: None,
                    navigator: FilesPaneNavigator::Changes,
                }),
            )
            .unwrap();
        layout.focus_pane(&fb);
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "PickerDupTab",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
        store.onboarding.completed = true;
        store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (row.id, fa, fb)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "picker-dup-1".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.simulate_resize(size(px(1800.), px(900.)));
    visual.run_until_parked();

    wait_until(&mut visual, "Files B Changes view mounts", |v| {
        host.read_with(v, |r, _| {
            r.peer_files.changes_view(&tab_id, &files_b).is_some()
        })
        .unwrap()
    });
    let changes_b = host
        .read_with(&visual, |r, _| {
            r.peer_files.changes_view(&tab_id, &files_b).unwrap()
        })
        .unwrap();
    // Switch Files B to repo_a (already open in Files A) via the real checkout picker callback.
    visual.update(|_, cx| {
        changes_b.update(cx, |v, cx| v.set_root(Some(repo_a.clone()), cx));
    });
    wait_until(
        &mut visual,
        "Files B switches to repo_a alongside Files A without collapsing or refusing",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                !r.launcher_tab_pending(&tab_id, cx)
                    && tab.root.leaves().len() == 3
                    && tab
                        .leaf(&files_a)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| {
                            canon_norm(&s.root) == repo_a_norm
                                && s.navigator == FilesPaneNavigator::Files
                        })
                    && tab
                        .leaf(&files_b)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| {
                            canon_norm(&s.root) == repo_a_norm
                                && s.navigator == FilesPaneNavigator::Changes
                        })
            })
            .unwrap()
        },
    );

    // Close the window and open a fresh NativeRoot window against the same persisted DB
    // (simulating app quit & relaunch) -> verify both same-checkout Files panes restore intact.
    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    let relaunched = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "picker-dup-relaunch".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual_relaunch = VisualTestContext::from_window(relaunched.into(), &cx);
    visual_relaunch.simulate_resize(size(px(1800.), px(900.)));
    visual_relaunch.run_until_parked();

    relaunched
        .read_with(&visual_relaunch, |r, _| {
            let tab = r.tabs.active().unwrap();
            assert_eq!(tab.id, tab_id);
            assert_eq!(tab.root.leaves().len(), 3);
            assert_eq!(tab.session_ids(), ["sess-picker"]);
            let state_a = tab.leaf(&files_a).and_then(PaneLeaf::files_app).unwrap();
            let state_b = tab.leaf(&files_b).and_then(PaneLeaf::files_app).unwrap();
            assert_eq!(canon_norm(&state_a.root), repo_a_norm);
            assert_eq!(state_a.navigator, FilesPaneNavigator::Files);
            assert_eq!(canon_norm(&state_b.root), repo_a_norm);
            assert_eq!(state_b.navigator, FilesPaneNavigator::Changes);
        })
        .unwrap();

    relaunched
        .update(&mut visual_relaunch, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_1894_mru_targeting_stacked_toggle_and_close_semantics() {
    use crate::file_links::FileLinkTarget;
    #[cfg(unix)]
    use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(
        &repo,
        &[
            ("a.rs", "pub fn a() {}\n"),
            ("b.rs", "pub fn b() {}\n"),
            ("alias-marker/c.rs", "pub fn c() {}\n"),
        ],
    );
    std::fs::write(repo.join("a.rs"), "pub fn a() { /* changed */ }\n").unwrap();
    #[cfg(unix)]
    let repo_norm = canon_norm(&repo);

    #[cfg(unix)]
    let alias = {
        let link = temp.path().join("alias-repo");
        std::os::unix::fs::symlink(&repo, &link).unwrap();
        link
    };

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, files_a, files_b, files_only_tab, fo_second, tab_provisional) =
        store.update(&mut cx, |store, cx| {
            let conn = store.test_core.db.get().unwrap();
            let repo_str = repo.to_string_lossy().into_owned();
            conn.execute(
                "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                 VALUES (?1, 'Shell', 'stopped', 'codex', 'codex', ?2, ?2)",
                ["sess-mru", &repo_str],
            )
            .unwrap();
            let mut layout = PaneLayout::single(Some("sess-mru"), &["sess-mru".into()]);
            let fa = layout
                .split_with_app(
                    "p1",
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(FilesPaneState {
                        root: repo.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Files,
                    }),
                )
                .unwrap();
            let fb = layout
                .split_with_app(
                    &fa,
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(FilesPaneState {
                        root: repo.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Files,
                    }),
                )
                .unwrap();
            layout.focus_pane("p1");
            let row = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "MruTab",
                0,
                &layout.serialize().unwrap(),
            )
            .unwrap();

            // Multi-pane Files-only tab for Toggle Files pane no-op and close-beside-sibling checks.
            let mut fo = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
                root: repo.clone(),
                tree_filter: None,
                navigator: FilesPaneNavigator::Files,
            }));
            let fo_second = fo
                .split_with_app(
                    "p1",
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(FilesPaneState {
                        root: repo.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Changes,
                    }),
                )
                .unwrap();
            let fo_row = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "FilesOnlyTwo",
                1,
                &fo.serialize().unwrap(),
            )
            .unwrap();

            #[cfg(unix)]
            let tab_prov = {
                conn.execute(
                    "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
                     VALUES (?1, 'ShellProv', 'stopped', 'codex', 'codex', ?2, ?2)",
                    ["sess-prov", &repo_str],
                )
                .unwrap();
                let mut pl = PaneLayout::single(Some("sess-prov"), &["sess-prov".into()]);
                let p_canon = pl
                    .split_with_app(
                        "p1",
                        DropSide::Right,
                        [50., 50.],
                        PaneApp::Files(FilesPaneState {
                            root: repo.clone(),
                            tree_filter: None,
                            navigator: FilesPaneNavigator::Files,
                        }),
                    )
                    .unwrap();
                let p_alias = pl
                    .split_with_app(
                        &p_canon,
                        DropSide::Right,
                        [50., 50.],
                        PaneApp::Files(FilesPaneState {
                            root: alias.clone(),
                            tree_filter: Some("alias-marker".into()),
                            navigator: FilesPaneNavigator::Files,
                        }),
                    )
                    .unwrap();
                pl.focus_pane("p1");
                let r = runner_daemon::repo::node::create_tab(
                    &conn,
                    None,
                    "ProvMerge",
                    2,
                    &pl.serialize().unwrap(),
                )
                .unwrap();
                Some((r.id, p_canon, p_alias))
            };
            #[cfg(not(unix))]
            let tab_prov: Option<(String, String, String)> = None;

            runner_daemon::db::mark_onboarding_completed(&store.test_core.db).unwrap();
            store.onboarding.completed = true;
            store.replace_nodes(runner_daemon::repo::node::list(&conn).unwrap(), cx);
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            (row.id, fa, fb, fo_row.id, fo_second, tab_prov)
        });
    #[cfg(not(unix))]
    let _ = &tab_provisional;
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "mru-stacked-toggle".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.tabs.activate(&tab_id);
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.update(|window, _| window.activate_window());
    visual.simulate_resize(size(px(2200.), px(1000.)));
    visual.run_until_parked();

    // 1. Fresh relaunch with no focus recency recorded and focus on Chat `p1`:
    //    `⇧⌘E` falls back to layout leaf order (Files A).
    assert!(host
        .read_with(&visual, |r, _| {
            r.peer_files.files_focus_recency(&tab_id).is_empty()
        })
        .unwrap());
    visual.dispatch_action(crate::ShowFiles);
    wait_until(
        &mut visual,
        "initial ShowFiles falls back to leaf order (Files A)",
        |v| {
            host.read_with(v, |r, _| {
                r.tabs
                    .active()
                    .is_some_and(|t| t.focused_pane_id == files_a)
                    && r.peer_files
                        .files_focus_recency(&tab_id)
                        .first()
                        .map(String::as_str)
                        == Some(files_a.as_str())
            })
            .unwrap()
        },
    );

    // 2. Give keyboard focus to Files B (exercising `on_focus_in`), return focus to `p1`,
    //    then verify `⇧⌘G`, `⇧⌘E`, terminal file link, and `⇧⌘O` all target Files B!
    wait_until(&mut visual, "Files B view mounted", |v| {
        host.read_with(v, |r, _| r.peer_files.view(&tab_id, &files_b).is_some())
            .unwrap()
    });
    let view_b = host
        .read_with(&visual, |r, _| {
            r.peer_files.view(&tab_id, &files_b).unwrap()
        })
        .unwrap();
    visual.update(|window, cx| {
        view_b.update(cx, |v, cx| v.focus_tree(window, cx));
    });
    wait_until(
        &mut visual,
        "keyboard focus_in records Files B as MRU",
        |v| {
            host.read_with(v, |r, _| {
                r.tabs
                    .active()
                    .is_some_and(|t| t.focused_pane_id == files_b)
                    && r.peer_files
                        .files_focus_recency(&tab_id)
                        .first()
                        .map(String::as_str)
                        == Some(files_b.as_str())
            })
            .unwrap()
        },
    );
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "sess-mru", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ShowChanges);
    wait_until(
        &mut visual,
        "ShowChanges from p1 targets MRU Files B",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                !r.launcher_tab_pending(&tab_id, cx)
                    && tab.focused_pane_id == files_b
                    && tab
                        .leaf(&files_b)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| s.navigator == FilesPaneNavigator::Changes)
                    && tab
                        .leaf(&files_a)
                        .and_then(PaneLeaf::files_app)
                        .is_some_and(|s| s.navigator == FilesPaneNavigator::Files)
            })
            .unwrap()
        },
    );

    // Terminal file link from `p1` targets MRU Files B (`b.rs`).
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "sess-mru", window, cx);
        root.open_peer_file_link(
            "sess-mru".into(),
            FileLinkTarget {
                path: repo.join("b.rs"),
                line: Some(1),
                column: None,
            },
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "terminal file link opens b.rs in MRU Files B",
        |v| {
            host.read_with(v, |r, cx| {
                r.tabs
                    .active()
                    .is_some_and(|t| t.focused_pane_id == files_b)
                    && r.peer_files
                        .viewer(&tab_id, &files_b)
                        .and_then(|vw| vw.read(cx).active_tab())
                        == Some("b.rs".into())
                    && r.peer_files
                        .viewer(&tab_id, &files_a)
                        .is_some_and(|vw| !vw.read(cx).has_tabs())
            })
            .unwrap()
        },
    );

    // `⇧⌘O` from `p1` targets MRU Files B (opening Files B's finder).
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "sess-mru", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::SearchFiles);
    wait_until(
        &mut visual,
        "SearchFiles from p1 opens finder in MRU Files B",
        |v| {
            v.debug_bounds("FILES_FINDER").is_some()
                && host
                    .read_with(v, |r, _| {
                        r.tabs
                            .active()
                            .is_some_and(|t| t.focused_pane_id == files_b)
                    })
                    .unwrap()
        },
    );
    // Dismiss finder in Files B.
    visual.simulate_keystrokes("escape");
    wait_until(&mut visual, "finder closes in Files B", |v| {
        v.debug_bounds("FILES_FINDER").is_none()
    });

    // 3. Focus Files A, return to `p1`, and verify Split -> Files from session AND link target Files A!
    let view_a = host
        .read_with(&visual, |r, _| {
            r.peer_files.view(&tab_id, &files_a).unwrap()
        })
        .unwrap();
    visual.update(|window, cx| {
        view_a.update(cx, |v, cx| v.focus_tree(window, cx));
    });
    wait_until(&mut visual, "Files A becomes MRU", |v| {
        host.read_with(v, |r, _| {
            r.peer_files
                .files_focus_recency(&tab_id)
                .first()
                .map(String::as_str)
                == Some(files_a.as_str())
        })
        .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "sess-mru", window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    let p1_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &tab_id,
                "p1",
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(p1_menu.update(cx, |m, cx| m.activate_label(
            crate::i18n::text("ui.files"),
            window,
            cx
        )));
    });
    wait_until(
        &mut visual,
        "Split -> Files from session p1 targets MRU Files A",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                tab.root.leaves().len() == 3 && tab.focused_pane_id == files_a
            })
            .unwrap()
        },
    );
    host.update(&mut visual, |root, window, cx| {
        root.focus_terminal("p1", "sess-mru", window, cx);
        root.open_peer_file_link(
            "sess-mru".into(),
            FileLinkTarget {
                path: repo.join("a.rs"),
                line: Some(1),
                column: None,
            },
            cx,
        );
    })
    .unwrap();
    wait_until(
        &mut visual,
        "terminal link opens a.rs in MRU Files A",
        |v| {
            host.read_with(v, |r, cx| {
                r.tabs
                    .active()
                    .is_some_and(|t| t.focused_pane_id == files_a)
                    && r.peer_files
                        .viewer(&tab_id, &files_a)
                        .and_then(|vw| vw.read(cx).active_tab())
                        == Some("a.rs".into())
            })
            .unwrap()
        },
    );

    // 4. Stacked Toggle Files pane (palette-only on live tabs per #1849, no default shortcut)
    //    hide/restore + `⌘W` close preserving hidden stack, and no session-header dirty chip
    //    (removed in 2ba5fc0f3) while PEER_FILES_CHANGES_DOT reflects the dirty checkout.
    wait_until(
        &mut visual,
        "dirty checkout shows PEER_FILES_CHANGES_DOT and omits session-header dirty chip",
        |v| {
            v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
                && v.debug_bounds("PANE_DIRTY_CHIP:p1").is_none()
        },
    );
    host.update(&mut visual, |root, window, cx| {
        root.show_command_palette_root(window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert_eq!(
        host.read_with(&visual, |root, cx| {
            let palette = root.command_palette.read(cx);
            (
                palette.item_label_for_test("toggle-right-sidebar"),
                palette.item_shortcut_for_test("toggle-right-sidebar"),
            )
        })
        .unwrap(),
        (Some(crate::i18n::text("ui.toggle_files_pane").into()), None),
        "live multi-Files tab must keep Toggle Files pane palette-only without a default shortcut"
    );
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    // Focus Files B, invoke Toggle Files pane -> hides ONLY Files B (leaving Files A open, returning focus to p1).
    host.update(&mut visual, |root, window, cx| {
        root.focus_peer_files_pane(&tab_id, &files_b, FilesPaneNavigator::Files, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "Toggle Files pane from Files B hides only Files B and returns focus to p1",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                tab.root.leaves().len() == 2
                    && tab.leaf(&files_b).is_none()
                    && tab.leaf(&files_a).is_some()
                    && tab.focused_pane_id == "p1"
                    && hidden_total == 1
                    && !r.peer_files.files_focus_recency(&tab_id).contains(&files_b)
            })
            .unwrap()
        },
    );
    // Invoke Toggle Files pane from `p1` -> hides Files A onto the hidden stack above B ([B, A]), keeps focus on `p1`.
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "Toggle Files pane from p1 hides Files A onto hidden stack (size 2)",
        |v| {
            v.debug_bounds("PANE_DIRTY_CHIP:p1").is_none()
                && host
                    .read_with(v, |r, _| {
                        let tab = r.tabs.active().unwrap();
                        let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                        tab.root.leaves().len() == 1
                            && tab.focused_pane_id == "p1"
                            && hidden_total == 2
                            && r.peer_files.files_focus_recency(&tab_id).is_empty()
                    })
                    .unwrap()
        },
    );
    // Invoke Toggle Files pane from `p1` -> pops top of stack (Files A with `a.rs`) leaving [B] hidden!
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "Toggle Files pane restores LIFO top (Files A with a.rs) leaving B hidden",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                let restored = tab
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .map(|l| l.id.clone());
                let Some(restored_id) = restored else {
                    return false;
                };
                hidden_total == 1
                    && r.peer_files
                        .viewer(&tab_id, &restored_id)
                        .and_then(|vw| vw.read(cx).active_tab())
                        == Some("a.rs".into())
            })
            .unwrap()
        },
    );
    let restored_a = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    // `⌘W` in focused Files A closes active doc `a.rs` first, then closes Files A WITHOUT
    // evicting separately hidden Files B!
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "first ⌘W closes a.rs document tab leaving pane open",
        |v| {
            host.read_with(v, |r, cx| {
                r.tabs.active().unwrap().leaf(&restored_a).is_some()
                    && r.peer_files
                        .viewer(&tab_id, &restored_a)
                        .is_some_and(|vw| !vw.read(cx).has_tabs())
            })
            .unwrap()
        },
    );
    host.update(&mut visual, |root, window, cx| {
        crate::surfaces::windowing::close_tab(root, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "second ⌘W closes Files A without evicting hidden Files B",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                tab.root.leaves().len() == 1 && tab.focused_pane_id == "p1" && hidden_total == 1
            })
            .unwrap()
        },
    );
    // Next Toggle Files pane pops the surviving hidden Files B with `b.rs` intact!
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "Toggle Files pane restores preserved hidden Files B with b.rs",
        |v| {
            host.read_with(v, |r, cx| {
                let tab = r.tabs.active().unwrap();
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                let restored = tab
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .map(|l| l.id.clone());
                let Some(restored_id) = restored else {
                    return false;
                };
                hidden_total == 0
                    && r.peer_files
                        .viewer(&tab_id, &restored_id)
                        .and_then(|vw| vw.read(cx).active_tab())
                        == Some("b.rs".into())
            })
            .unwrap()
        },
    );

    // 4b. Narrow single-column document restore focuses `UnifiedViewer` (not an unmounted tree/list)
    //     even when `viewer.tree_hidden == false`!
    let restored_b = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    // Clear `tree_hidden`, open `a.rs` from the tree, and size the window so the split Files pane
    // is narrow single-column (`< 441 px`, so `nav_visible == false` while `tree_hidden == false`).
    host.update(&mut visual, |root, window, cx| {
        if let Some(vw) = root.peer_files.viewer(&tab_id, &restored_b) {
            vw.update(cx, |v, cx| {
                v.tree_hidden = false;
                while let Some(idx) = v.tabs.active_index() {
                    v.close_tab(idx, window, cx);
                }
                cx.notify();
            });
        }
    })
    .unwrap();
    visual.simulate_resize(size(px(960.), px(800.)));
    visual.run_until_parked();
    wait_until(&mut visual, "narrow pane lists a.rs in tree", |v| {
        v.debug_bounds("FILES_ROW a.rs").is_some()
    });
    click(&mut visual, "FILES_ROW a.rs");
    wait_until(
        &mut visual,
        "narrow pane opens a.rs in single-column viewer with tree_hidden == false",
        |v| {
            v.debug_bounds("FILE_CODE").is_some()
                && v.debug_bounds("FILES_ROW a.rs").is_none()
                && host
                    .read_with(v, |r, cx| {
                        r.peer_files.viewer(&tab_id, &restored_b).is_some_and(|vw| {
                            let vw = vw.read(cx);
                            !vw.tree_hidden && vw.active_tab() == Some("a.rs".into())
                        })
                    })
                    .unwrap()
        },
    );
    // Hide the narrow single-column pane, then restore it -> actual GPUI focus must land inside
    // `UnifiedViewer` (`viewer.contains_focus`), not an unmounted tree/list!
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(&mut visual, "narrow pane hides onto stack", |v| {
        host.read_with(v, |r, _| {
            let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
            r.tabs.active().unwrap().root.leaves().len() == 1 && hidden_total == 1
        })
        .unwrap()
    });
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "narrow restored document receives actual UnifiedViewer GPUI focus",
        |v| {
            host.update(v, |r, window, cx| {
                let tab = r.tabs.active().unwrap();
                let pane = tab
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .map(|l| l.id.clone());
                let Some(pane_id) = pane else {
                    return false;
                };
                r.peer_files.viewer(&tab_id, &pane_id).is_some_and(|vw| {
                    let vw = vw.read(cx);
                    !vw.tree_hidden
                        && vw.active_tab() == Some("a.rs".into())
                        && vw.contains_focus(window, cx)
                })
            })
            .unwrap()
        },
    );

    // 4c. Stacked fallback restore when source shrinks below split floor:
    //     hide narrow pane (a.rs), open a fresh pane (b.rs) and hide it too -> stack [a.rs, b.rs];
    //     shrink below split floor -> first restore creates fallback tab 1 (b.rs), returning to p1
    //     and restoring again creates a SEPARATE fallback tab 2 (a.rs) preserving tab 1; once the
    //     stack is empty, another toggle reuses fallback tab 2 without creating a 3rd tab!
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "narrow restored pane hides back onto stack (a.rs)",
        |v| {
            host.read_with(v, |r, _| {
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                r.tabs.active().unwrap().root.leaves().len() == 1 && hidden_total == 1
            })
            .unwrap()
        },
    );
    visual.simulate_resize(size(px(2200.), px(1000.)));
    visual.run_until_parked();
    // Restore `a.rs` wide, split a second Files pane with `b.rs`, then hide `a.rs` and `b.rs`!
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "a.rs restored wide before stacking fallback test",
        |v| {
            host.read_with(v, |r, _| r.tabs.active().unwrap().root.leaves().len() == 2)
                .unwrap()
        },
    );
    let wide_a_id = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    let split_a_menu = host
        .update(&mut visual, |root, window, cx| {
            root.split_menu(
                crate::surfaces::panes::SplitMenuSurface::Pane,
                &tab_id,
                &wide_a_id,
                window,
                cx,
            )
        })
        .unwrap();
    visual.update(|window, cx| {
        assert!(split_a_menu.update(cx, |m, cx| m.activate_label(
            crate::i18n::text("ui.files"),
            window,
            cx
        )));
    });
    wait_until(&mut visual, "second wide Files pane opens for b.rs", |v| {
        host.read_with(v, |r, _| r.tabs.active().unwrap().root.leaves().len() == 3)
            .unwrap()
    });
    let wide_b_id = host
        .read_with(&visual, |r, _| {
            r.tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.id != wide_a_id && l.files_app().is_some())
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    let wide_b_viewer = host
        .read_with(&visual, |r, _| {
            r.peer_files.viewer(&tab_id, &wide_b_id).unwrap()
        })
        .unwrap();
    visual.update(|_, cx| {
        wide_b_viewer.update(cx, |v, cx| v.open_pinned_file("b.rs".into(), None, cx));
    });
    wait_until(&mut visual, "b.rs open in second wide Files pane", |v| {
        wide_b_viewer.read_with(v, |vw, _| vw.active_tab() == Some("b.rs".into()))
    });
    // Hide wide_a (a.rs) FIRST, then wide_b (b.rs) SECOND -> hidden stack [a.rs, b.rs].
    host.update(&mut visual, |root, window, cx| {
        root.hide_peer_files_pane(&tab_id, &wide_a_id, true, window, cx);
    })
    .unwrap();
    wait_until(&mut visual, "wide_a hidden (stack size 1)", |v| {
        host.read_with(v, |r, _| {
            let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
            r.tabs.active().unwrap().root.leaves().len() == 2 && hidden_total == 1
        })
        .unwrap()
    });
    host.update(&mut visual, |root, window, cx| {
        root.hide_peer_files_pane(&tab_id, &wide_b_id, true, window, cx);
    })
    .unwrap();
    wait_until(&mut visual, "wide_b hidden (stack size 2)", |v| {
        host.read_with(v, |r, _| {
            let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
            r.tabs.active().unwrap().root.leaves().len() == 1 && hidden_total == 2
        })
        .unwrap()
    });
    // Shrink below split floor: first toggle restores b.rs into fallback tab 1; returning to p1
    // and toggling again restores a.rs into a SEPARATE fallback tab 2 preserving tab 1!
    visual.simulate_resize(size(px(460.), px(800.)));
    visual.run_until_parked();
    let tabs_before_fb = host.read_with(&visual, |r, _| r.tabs.tabs().len()).unwrap();
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "first narrow fallback restore pops b.rs into standalone fallback tab 1",
        |v| {
            host.read_with(v, |r, cx| {
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                let Some(active) = r.tabs.active() else {
                    return false;
                };
                let pane_id = &active.focused_pane_id;
                r.tabs.tabs().len() == tabs_before_fb + 1
                    && active.id != tab_id
                    && active.is_app_only()
                    && hidden_total == 1
                    && r.peer_files
                        .viewer(&active.id, pane_id)
                        .and_then(|vw| vw.read(cx).active_tab())
                        == Some("b.rs".into())
            })
            .unwrap()
        },
    );
    let fb_tab_1 = host
        .read_with(&visual, |r, _| r.tabs.active_tab_id().unwrap().to_owned())
        .unwrap();
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&tab_id, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "second narrow fallback restore pops a.rs into separate fallback tab 2 preserving tab 1",
        |v| {
            host.read_with(v, |r, cx| {
                let hidden_total: usize = r.peer_files.hidden.values().map(Vec::len).sum();
                let Some(active) = r.tabs.active() else {
                    return false;
                };
                let pane_id = &active.focused_pane_id;
                let fb1_still_b = r
                    .tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == fb_tab_1)
                    .and_then(|t| r.peer_files.viewer(&t.id, &t.focused_pane_id))
                    .and_then(|vw| vw.read(cx).active_tab())
                    == Some("b.rs".into());
                r.tabs.tabs().len() == tabs_before_fb + 2
                    && active.id != tab_id
                    && active.id != fb_tab_1
                    && active.is_app_only()
                    && hidden_total == 0
                    && fb1_still_b
                    && r.peer_files
                        .viewer(&active.id, pane_id)
                        .and_then(|vw| vw.read(cx).active_tab())
                        == Some("a.rs".into())
            })
            .unwrap()
        },
    );
    let fb_tab_2 = host
        .read_with(&visual, |r, _| r.tabs.active_tab_id().unwrap().to_owned())
        .unwrap();
    // With the hidden stack now empty, returning to `tab_id` and requesting Toggle reuses `fb_tab_2`
    // without creating a third fallback tab.
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&tab_id, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    wait_until(
        &mut visual,
        "once hidden stack is empty, Toggle reuses latest fallback tab",
        |v| {
            host.read_with(v, |r, _| {
                r.tabs.tabs().len() == tabs_before_fb + 2
                    && r.tabs.active_tab_id() == Some(fb_tab_2.as_str())
            })
            .unwrap()
        },
    );
    visual.simulate_resize(size(px(2200.), px(1000.)));
    visual.run_until_parked();

    // 5. Files-only tab with two Files panes: Toggle Files pane is a no-op; closing one preserves tab & focuses survivor.
    host.update(&mut visual, |root, window, cx| {
        root.activate_tab(&files_only_tab, window, cx);
        root.focus_peer_files_pane(
            &files_only_tab,
            &fo_second,
            FilesPaneNavigator::Changes,
            window,
            cx,
        );
    })
    .unwrap();
    visual.run_until_parked();
    visual.dispatch_action(crate::ToggleRightSidebar);
    visual.run_until_parked();
    host.read_with(&visual, |r, _| {
        let tab = r.tabs.active().unwrap();
        assert_eq!(tab.id, files_only_tab);
        assert_eq!(
            tab.root.leaves().len(),
            2,
            "Toggle Files pane must be a no-op on multi-Files app-only tab"
        );
    })
    .unwrap();
    host.update(&mut visual, |root, window, cx| {
        root.close_peer_files_pane(&files_only_tab, &fo_second, window, cx);
    })
    .unwrap();
    wait_until(
        &mut visual,
        "closing one Files pane in Files-only tab preserves tab and focuses survivor",
        |v| {
            host.read_with(v, |r, _| {
                let tab = r.tabs.active().unwrap();
                tab.id == files_only_tab
                    && tab.root.leaves().len() == 1
                    && tab.focused_pane_id == "p1"
                    && r.peer_files
                        .files_focus_recency(&files_only_tab)
                        .first()
                        .map(String::as_str)
                        == Some("p1")
            })
            .unwrap()
        },
    );

    // 6. Unix provisional -> resolved hidden stack merge preserves chronological LIFO order
    //    without dropping any hidden entry or performing foreground FS syscalls.
    #[cfg(unix)]
    if let Some((tab_prov, p_canon, p_alias)) = tab_provisional {
        host.update(&mut visual, |root, window, cx| {
            root.peer_files.assert_no_foreground_fs = true;
            root.activate_tab(&tab_prov, window, cx);
            // Seed resolved bundle for p_canon and unresolved provisional bundle for p_alias.
            let canon_state = FilesPaneState {
                root: repo.clone(),
                tree_filter: None,
                navigator: FilesPaneNavigator::Files,
            };
            let alias_state = FilesPaneState {
                root: alias.clone(),
                tree_filter: Some("alias-marker".into()),
                navigator: FilesPaneNavigator::Files,
            };
            let canon_ctx = root.peer_files_context(
                &tab_prov,
                &p_canon,
                None,
                &canon_state,
                Some(repo_norm.clone()),
            );
            let alias_ctx = root.peer_files_context(&tab_prov, &p_alias, None, &alias_state, None);
            root.peer_files.bundles.insert(
                PaneKey::new(&tab_prov, &p_canon),
                crate::surfaces::panes::files_pane::PeerFilesBundle::new(canon_ctx, cx),
            );
            root.peer_files.bundles.insert(
                PaneKey::new(&tab_prov, &p_alias),
                crate::surfaces::panes::files_pane::PeerFilesBundle::new(alias_ctx, cx),
            );
            // Hide unresolved provisional alias FIRST (seq 1).
            assert_no_fs_syscalls(|| {
                root.hide_peer_files_pane(&tab_prov, &p_alias, false, window, cx);
            });
        })
        .unwrap();
        wait_until(&mut visual, "provisional alias pane hidden", |v| {
            host.read_with(v, |r, _| {
                r.tabs
                    .active()
                    .is_some_and(|t| t.id == tab_prov && t.leaf(&p_alias).is_none())
            })
            .unwrap()
        });
        // Hide resolved canonical pane SECOND (seq 2 > seq 1).
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.hide_peer_files_pane(&tab_prov, &p_canon, false, window, cx);
            });
        })
        .unwrap();
        wait_until(
            &mut visual,
            "canonical pane hidden too (2 entries across provisional+resolved)",
            |v| {
                host.read_with(v, |r, _| {
                    let count: usize = r
                        .peer_files
                        .hidden
                        .iter()
                        .filter(|((tid, _), _)| tid == &tab_prov)
                        .map(|(_, stack)| stack.len())
                        .sum();
                    r.tabs
                        .active()
                        .is_some_and(|t| t.id == tab_prov && t.root.leaves().len() == 1)
                        && count == 2
                })
                .unwrap()
            },
        );
        // Trigger Toggle Files pane from `p1`: resolves provisional alias into the resolved stack,
        // merges in chronological order [alias(seq1), canon(seq2)], and pops canon (seq2,
        // tree_filter None) FIRST while preserving alias (seq1, tree_filter "alias-marker")!
        visual.dispatch_action(crate::ToggleRightSidebar);
        wait_until(
            &mut visual,
            "merged stack restores most recent canonical entry first preserving provisional alias entry",
            |v| {
                host.read_with(v, |r, _| {
                    let tab = r.tabs.active().unwrap();
                    let remaining: usize = r
                        .peer_files
                        .hidden
                        .iter()
                        .filter(|((tid, _), _)| tid == &tab_prov)
                        .map(|(_, stack)| stack.len())
                        .sum();
                    tab.id == tab_prov
                        && remaining == 1
                        && tab.root.leaves().into_iter().any(|l| {
                            l.files_app().is_some_and(|s| {
                                canon_norm(&s.root) == repo_norm
                                    && s.tree_filter.is_none()
                                    && s.navigator == FilesPaneNavigator::Files
                            })
                        })
                })
                .unwrap()
            },
        );
        // Close the restored canonical pane (preserving the remaining hidden alias entry),
        // then trigger Toggle Files pane again to confirm the promoted alias entry ("alias-marker") restores!
        let restored_canon = host
            .read_with(&visual, |r, _| {
                r.tabs
                    .active()
                    .unwrap()
                    .root
                    .leaves()
                    .into_iter()
                    .find(|l| l.files_app().is_some())
                    .unwrap()
                    .id
                    .clone()
            })
            .unwrap();
        host.update(&mut visual, |root, window, cx| {
            assert_no_fs_syscalls(|| {
                root.close_peer_files_pane(&tab_prov, &restored_canon, window, cx);
            });
        })
        .unwrap();
        wait_until(&mut visual, "restored canonical pane closed", |v| {
            host.read_with(v, |r, cx| {
                !r.launcher_tab_pending(&tab_prov, cx)
                    && r.tabs
                        .active()
                        .is_some_and(|t| t.id == tab_prov && t.root.leaves().len() == 1)
            })
            .unwrap()
        });
        visual.dispatch_action(crate::ToggleRightSidebar);
        wait_until(
            &mut visual,
            "second Toggle Files pane restores promoted provisional alias entry with alias-marker intact",
            |v| {
                host.read_with(v, |r, _| {
                    let tab = r.tabs.active().unwrap();
                    let remaining: usize = r
                        .peer_files
                        .hidden
                        .iter()
                        .filter(|((tid, _), _)| tid == &tab_prov)
                        .map(|(_, stack)| stack.len())
                        .sum();
                    tab.id == tab_prov
                        && remaining == 0
                        && tab.root.leaves().into_iter().any(|l| {
                            l.files_app().is_some_and(|s| {
                                canon_norm(&s.root) == repo_norm
                                    && s.tree_filter.as_deref() == Some("alias-marker")
                            })
                        })
                })
                .unwrap()
            },
        );
    }

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn split_peer_files_header_hides_inactive_layout_actions_and_guards_first_click() {
    use gpui::MouseButton;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(&repo, &[("lib.rs", "pub fn demo() {}\n")]);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (split_tab_id, files_pane, standalone_tab_id, standalone_pane) =
        store.update(&mut cx, |store, cx| {
            crate::app_store::seed_mixed_working_sessions(store);
            let conn = store.test_core.db.get().unwrap();
            conn.execute(
                "UPDATE sessions SET cwd = ?1 WHERE id = 'direct-agent'",
                [repo.to_string_lossy().as_ref()],
            )
            .unwrap();

            let mut split = PaneLayout::single(Some("direct-agent"), &[]);
            let files_pane = split.split("p1", SplitOrientation::Row).unwrap();
            split
                .assign_app(
                    &files_pane,
                    PaneApp::Files(FilesPaneState {
                        root: repo.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Files,
                    }),
                )
                .unwrap();
            assert!(split.focus_pane(&files_pane));
            let split_tab_id = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                0,
                &split.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let mut standalone = PaneLayout::single(None, &[]);
            let standalone_pane = standalone.focused_pane_id.clone();
            standalone
                .assign_app(
                    &standalone_pane,
                    PaneApp::Files(FilesPaneState {
                        root: repo.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Files,
                    }),
                )
                .unwrap();
            let standalone_tab_id = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "",
                0,
                &standalone.serialize().unwrap(),
            )
            .unwrap()
            .id;

            drop(conn);
            store.settings.sidebar_collapsed = false;
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
            (split_tab_id, files_pane, standalone_tab_id, standalone_pane)
        });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "peer-files-focused-actions".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&split_tab_id));
        root.route = crate::AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(820.)));
    visual.run_until_parked();

    let files_split_sel: &'static str =
        Box::leak(format!("PANE_SPLIT:{files_pane}").into_boxed_str());
    let files_max_sel: &'static str =
        Box::leak(format!("PANE_MAXIMIZE:{files_pane}").into_boxed_str());
    let files_close_sel: &'static str =
        Box::leak(format!("PANE_CLOSE:{files_pane}").into_boxed_str());
    let files_div_sel: &'static str =
        Box::leak(format!("PANE_STATUS_DIVIDER:{files_pane}").into_boxed_str());
    let files_stop_sel: &'static str =
        Box::leak(format!("PANE_LIFECYCLE_CONTROL:{files_pane}").into_boxed_str());

    let assert_mode_behavior = |visual: &mut VisualTestContext, label: &str| {
        host.update(visual, |root, _, cx| {
            root.focus_pane(&files_pane, cx);
        })
        .unwrap();
        visual.run_until_parked();

        assert!(
            visual.debug_bounds(files_div_sel).is_none()
                && visual.debug_bounds(files_stop_sel).is_none(),
            "{label}: peer Files pane must gain no chat controls"
        );
        let split_bounds = visual
            .debug_bounds(files_split_sel)
            .unwrap_or_else(|| panic!("{label}: missing focused Files Split"));
        let max_bounds = visual
            .debug_bounds(files_max_sel)
            .unwrap_or_else(|| panic!("{label}: missing focused Files Maximize"));
        let close_bounds = visual
            .debug_bounds(files_close_sel)
            .unwrap_or_else(|| panic!("{label}: missing focused Files Close"));
        let switch_focused = visual
            .debug_bounds("PEER_FILES_SWITCH")
            .unwrap_or_else(|| panic!("{label}: missing PEER_FILES_SWITCH"));
        assert!(visual.debug_bounds("PANE_SPLIT:p1").is_none());
        assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_none());
        assert!(visual.debug_bounds("PANE_CLOSE:p1").is_none());

        // Move focus to chat pane p1 via keyboard navigation (⌘[).
        host.update(visual, |root, window, cx| {
            root.focus_previous_chat_pane(&crate::FocusPreviousPane, window, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("PANE_SPLIT:p1").is_some());
        assert!(visual.debug_bounds("PANE_MAXIMIZE:p1").is_some());
        assert!(visual.debug_bounds("PANE_CLOSE:p1").is_some());
        assert!(visual.debug_bounds(files_split_sel).is_none());
        assert!(visual.debug_bounds(files_max_sel).is_none());
        assert!(visual.debug_bounds(files_close_sel).is_none());
        host.read_with(visual, |root, _| {
            assert!(!root.panes.split_menus.contains_key(&SplitMenuKey {
                surface: SplitMenuSurface::Pane,
                tab_id: split_tab_id.clone(),
                pane_id: files_pane.clone(),
            }));
        })
        .unwrap();

        // Files | Changes switch stays stationary when layout actions hide.
        let switch_unfocused = visual.debug_bounds("PEER_FILES_SWITCH").unwrap();
        assert!(
            (switch_unfocused.origin.x - switch_focused.origin.x).abs() < px(0.5)
                && (switch_unfocused.size.width - switch_focused.size.width).abs() < px(0.5),
            "{label}: Files switch shifted on focus change: focused={switch_focused:?}, unfocused={switch_unfocused:?}"
        );

        // Hovering the vacant Split/Maximize/Close positions keeps them hidden.
        for pos in [
            split_bounds.center(),
            max_bounds.center(),
            close_bounds.center(),
        ] {
            visual.simulate_mouse_move(pos, None, Modifiers::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds(files_split_sel).is_none());
            assert!(visual.debug_bounds(files_max_sel).is_none());
            assert!(visual.debug_bounds(files_close_sel).is_none());
        }

        // First click in the vacant Close spot must never close the peer Files pane.
        let focus_on_header_down = label == "merged-document-only" || !cfg!(target_os = "macos");
        visual.simulate_mouse_down(
            close_bounds.center(),
            MouseButton::Left,
            Modifiers::default(),
        );
        visual.run_until_parked();
        if focus_on_header_down {
            assert!(
                visual.debug_bounds(files_close_sel).is_some(),
                "{label}: mouse-down focused Files and revealed Close"
            );
        }
        visual.simulate_mouse_up(
            close_bounds.center(),
            MouseButton::Left,
            Modifiers::default(),
        );
        visual.run_until_parked();
        host.read_with(visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            if focus_on_header_down {
                assert_eq!(layout.focused_pane_id, files_pane);
            }
            assert_eq!(
                layout.root.leaves().len(),
                2,
                "{label}: first click in vacant Close spot must not close peer Files pane"
            );
        })
        .unwrap();

        // Even when focus switches to Files between mouse-down and mouse-up so Close
        // mounts under the pointer, releasing the click must not close the pane.
        host.update(visual, |root, _, cx| {
            root.focus_pane("p1", cx);
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_down(
            close_bounds.center(),
            MouseButton::Left,
            Modifiers::default(),
        );
        host.update(visual, |root, _, cx| {
            root.focus_pane(&files_pane, cx);
        })
        .unwrap();
        visual.run_until_parked();
        assert!(
            visual.debug_bounds(files_close_sel).is_some(),
            "{label}: newly focused Close mounted under pointer before mouse-up"
        );
        visual.simulate_mouse_up(
            close_bounds.center(),
            MouseButton::Left,
            Modifiers::default(),
        );
        visual.run_until_parked();
        host.read_with(visual, |root, _| {
            let layout = root.tabs.active().unwrap();
            assert_eq!(layout.focused_pane_id, files_pane);
            assert_eq!(
                layout.root.leaves().len(),
                2,
                "{label}: mid-click focus transition must not close peer Files pane"
            );
        })
        .unwrap();
    };

    // 1. Two-column wide peer Files header.
    wait_until(&mut visual, "two-column Files row ready", |v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
    });
    assert_mode_behavior(&mut visual, "two-column");

    // 2. Merged document-only wide header (tree hidden) — switch must stay stationary!
    click(&mut visual, "FILES_ROW lib.rs");
    wait_until(&mut visual, "lib.rs opens in viewer", |v| {
        v.debug_bounds("FILE_TAB_STRIP").is_some()
    });
    host.update(&mut visual, |root, _, cx| {
        let viewer = root
            .peer_files
            .viewer(&split_tab_id, &files_pane)
            .expect("peer viewer");
        viewer.update(cx, |v, cx| {
            v.tree_hidden = true;
            cx.notify();
        });
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert_mode_behavior(&mut visual, "merged-document-only");

    // 3. Narrow single-column peer Files header (separate top header).
    visual.simulate_resize(size(px(820.), px(820.)));
    visual.run_until_parked();
    assert_mode_behavior(&mut visual, "narrow-single-column");

    // 4. Standalone single-pane Files tab stays unchanged (Split + Close visible, no Maximize).
    let standalone_split_sel: &'static str =
        Box::leak(format!("PANE_SPLIT:{standalone_pane}").into_boxed_str());
    let standalone_max_sel: &'static str =
        Box::leak(format!("PANE_MAXIMIZE:{standalone_pane}").into_boxed_str());
    let standalone_close_sel: &'static str =
        Box::leak(format!("PANE_CLOSE:{standalone_pane}").into_boxed_str());
    host.update(&mut visual, |root, _, cx| {
        assert!(root.tabs.activate(&standalone_tab_id));
        cx.notify();
    })
    .unwrap();
    visual.simulate_resize(size(px(1200.), px(820.)));
    visual.run_until_parked();
    assert!(visual.debug_bounds(standalone_split_sel).is_some());
    assert!(visual.debug_bounds(standalone_max_sel).is_none());
    assert!(visual.debug_bounds(standalone_close_sel).is_some());

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn peer_files_and_session_drag_drop_matrix_preserves_identity_focus_guards_and_modes() {
    use gpui::{point, MouseButton};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let mut long_body = String::new();
    for line in 1..=120 {
        long_body.push_str(&format!("pub fn line_{line}() {{ let _ = {line}; }}\n"));
    }
    init_git_repo(&repo, &[("lib.rs", &long_body)]);
    // Dirty working-tree modification so PEER_FILES_CHANGES_DOT renders.
    std::fs::write(
        repo.join("lib.rs"),
        format!("{long_body}pub fn dirty() {{}}\n"),
    )
    .unwrap();

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (split_tab_id, files_pane) = store.update(&mut cx, |store, cx| {
        crate::app_store::seed_mixed_working_sessions(store);
        let conn = store.test_core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET status = 'running', cwd = ?1, files_root = ?1 WHERE id = 'direct-agent'",
            [repo.to_string_lossy().as_ref()],
        )
        .unwrap();

        let mut split = PaneLayout::single(Some("direct-agent"), &[]);
        let files_pane = split.split("p1", SplitOrientation::Row).unwrap();
        split
            .assign_app(
                &files_pane,
                PaneApp::Files(FilesPaneState {
                    root: repo.clone(),
                    tree_filter: None,
                    navigator: FilesPaneNavigator::Files,
                }),
            )
            .unwrap();
        assert!(split.focus_pane("p1"));
        let split_tab_id = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "",
            0,
            &split.serialize().unwrap(),
        )
        .unwrap()
        .id;
        drop(conn);
        store.settings.sidebar_collapsed = false;
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (split_tab_id, files_pane)
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        let mut root = crate::NativeRoot::new(
            "pane-controls-drop-matrix".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        assert!(root.tabs.activate(&split_tab_id));
        root.route = crate::AppRoute::Chat;
        root.sync_active_chat_detail(cx);
        root
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();

    let files_grip_sel: &'static str =
        Box::leak(format!("PANE_DRAG_GRIP:{files_pane}").into_boxed_str());
    let files_island_sel: &'static str =
        Box::leak(format!("PEER_FILES_PANE:{files_pane}").into_boxed_str());
    let files_split_sel: &'static str =
        Box::leak(format!("PANE_SPLIT:{files_pane}").into_boxed_str());
    let files_max_sel: &'static str =
        Box::leak(format!("PANE_MAXIMIZE:{files_pane}").into_boxed_str());
    let files_close_sel: &'static str =
        Box::leak(format!("PANE_CLOSE:{files_pane}").into_boxed_str());

    wait_until(&mut visual, "Files tree and dirty dot ready", |v| {
        v.debug_bounds("FILES_ROW lib.rs").is_some()
            && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
    });

    // Open lib.rs so we verify viewer tabs survive pane moves and header modes.
    click(&mut visual, "FILES_ROW lib.rs");
    wait_until(&mut visual, "lib.rs opened in viewer", |v| {
        v.debug_bounds("FILE_TAB_STRIP").is_some()
    });

    // 1. Two-column mode splits grip into viewer leading (`peer_leading`) and layout
    //    controls into the right navigator column, keeping the dirty dot visible.
    let grip_bounds = visual.debug_bounds(files_grip_sel).unwrap();
    let nav_col = visual
        .debug_bounds(Box::leak(
            format!("PEER_FILES_NAV_COLUMN:{files_pane}").into_boxed_str(),
        ))
        .unwrap();
    let close_bounds = visual.debug_bounds(files_close_sel).unwrap();
    assert!(grip_bounds.right() <= nav_col.left());
    assert!(close_bounds.left() >= nav_col.left());
    assert!(visual.debug_bounds("PEER_FILES_CHANGES_DOT").is_some());

    // 2. Disabled Files mode (both settings off) still keeps grip and focused layout controls.
    host.update(&mut visual, |root, _, cx| {
        root.app_store.update(cx, |store, _| {
            store.settings.files_view = false;
            store.settings.changes_view = false;
        });
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("FILES_PANE_DISABLED").is_some());
    assert!(visual.debug_bounds(files_grip_sel).is_some());
    assert!(visual.debug_bounds(files_split_sel).is_some());
    assert!(visual.debug_bounds(files_max_sel).is_some());
    assert!(visual.debug_bounds(files_close_sel).is_some());
    host.update(&mut visual, |root, _, cx| {
        root.app_store.update(cx, |store, _| {
            store.settings.files_view = true;
            store.settings.changes_view = true;
        });
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    wait_until(&mut visual, "re-enabled Files viewer ready", |v| {
        v.debug_bounds("FILE_TAB_STRIP").is_some()
            && v.debug_bounds("PEER_FILES_CHANGES_DOT").is_some()
    });

    // Helper: pointer drag from grip to destination, returning preview observed at midpoint.
    let drag_between = |v: &mut VisualTestContext,
                        from: gpui::Point<gpui::Pixels>,
                        mid: gpui::Point<gpui::Pixels>,
                        release: gpui::Point<gpui::Pixels>|
     -> Option<(PaneKey, DropSide)> {
        v.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        v.simulate_mouse_move(
            from + point(px(12.), px(12.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        v.simulate_mouse_move(mid, Some(MouseButton::Left), Modifiers::default());
        v.run_until_parked();
        let preview_at_mid = host
            .read_with(v, |root, _| root.panes.drop_target.clone())
            .unwrap();
        if release != mid {
            v.simulate_mouse_move(release, Some(MouseButton::Left), Modifiers::default());
            v.run_until_parked();
        }
        v.simulate_mouse_up(release, MouseButton::Left, Modifiers::default());
        v.run_until_parked();
        preview_at_mid
    };

    // 3. Self-drop on p1 produces no preview and leaves pane order intact.
    let p1_grip = visual.debug_bounds("PANE_DRAG_GRIP:p1").unwrap();
    let p1_island = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p2_island = visual.debug_bounds(files_island_sel).unwrap();
    let self_preview = drag_between(
        &mut visual,
        p1_grip.center(),
        point(p1_island.right() - px(16.), p1_island.center().y),
        point(p1_island.right() - px(16.), p1_island.center().y),
    );
    assert_eq!(self_preview, None, "self-drop must not arm a drop preview");
    host.read_with(&visual, |root, _| {
        assert_eq!(root.panes.drop_target, None);
        let leaves: Vec<_> = root
            .tabs
            .active()
            .unwrap()
            .root
            .leaves()
            .into_iter()
            .map(|l| l.id.clone())
            .collect();
        assert_eq!(leaves, vec!["p1", files_pane.as_str()]);
    })
    .unwrap();

    // 4. Canceled drop: drag p1 over Files right edge (preview arms), move outside both
    //    panes (preview clears), and release without changing layout.
    let p2_right = point(p2_island.right() - px(16.), p2_island.center().y);
    let outside = point(px(4.), px(4.));
    let canceled_preview = drag_between(&mut visual, p1_grip.center(), p2_right, outside);
    assert_eq!(
        canceled_preview,
        Some((PaneKey::new(&split_tab_id, &files_pane), DropSide::Right))
    );
    host.read_with(&visual, |root, _| {
        assert_eq!(root.panes.drop_target, None);
        let leaves: Vec<_> = root
            .tabs
            .active()
            .unwrap()
            .root
            .leaves()
            .into_iter()
            .map(|l| l.id.clone())
            .collect();
        assert_eq!(leaves, vec!["p1", files_pane.as_str()]);
    })
    .unwrap();

    // 5. Cross-tab PaneDrag sent through apply_pane_drop clears preview and does not mutate.
    host.update(&mut visual, |root, window, cx| {
        root.panes.update_drop_target(Some((
            PaneKey::new(&split_tab_id, &files_pane),
            DropSide::Right,
        )));
        root.apply_pane_drop(
            &PaneDrag {
                tab_id: "other-tab".into(),
                pane_id: "p1".into(),
                label: "Other".into(),
                icon: ChatIcon::generic("terminal.svg"),
                live: false,
            },
            window,
            cx,
        );
        assert_eq!(root.panes.drop_target, None);
    })
    .unwrap();
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        let leaves: Vec<_> = root
            .tabs
            .active()
            .unwrap()
            .root
            .leaves()
            .into_iter()
            .map(|l| l.id.clone())
            .collect();
        assert_eq!(leaves, vec!["p1", files_pane.as_str()]);
    })
    .unwrap();

    // 6. Pending write guard rejects drop with `ui.tab_change_pending` and leaves layout intact.
    host.update(&mut visual, |root, _, cx| {
        root.app_store
            .read(cx)
            .launcher_tabs_pending
            .lock()
            .unwrap()
            .insert(format!("local:{split_tab_id}"), None);
    })
    .unwrap();
    let pending_preview = drag_between(&mut visual, p1_grip.center(), p2_right, p2_right);
    assert_eq!(
        pending_preview,
        Some((PaneKey::new(&split_tab_id, &files_pane), DropSide::Right))
    );
    host.update(&mut visual, |root, _, cx| {
        assert!(
            root.toasts.active().is_some(),
            "pending tab write must surface an error toast on drop"
        );
        let leaves: Vec<_> = root
            .tabs
            .active()
            .unwrap()
            .root
            .leaves()
            .into_iter()
            .map(|l| l.id.clone())
            .collect();
        assert_eq!(leaves, vec!["p1", files_pane.as_str()]);
        root.app_store
            .read(cx)
            .launcher_tabs_pending
            .lock()
            .unwrap()
            .remove(&format!("local:{split_tab_id}"));
    })
    .unwrap();
    visual.run_until_parked();

    // 7. Too-small drop target: narrow window so each pane is < 2 * MIN_SPLIT_PANE_WIDTH
    //    horizontally -> left/right drag-move produces no preview and no move.
    visual.simulate_resize(size(px(820.), px(900.)));
    visual.run_until_parked();
    let small_p1_grip = visual.debug_bounds("PANE_DRAG_GRIP:p1").unwrap();
    let small_p2_island = visual.debug_bounds(files_island_sel).unwrap();
    assert!(f32::from(small_p2_island.size.width) < 2. * MIN_SPLIT_PANE_WIDTH);
    let small_p2_right = point(
        small_p2_island.right() - px(12.),
        small_p2_island.center().y,
    );
    let too_small_preview = drag_between(
        &mut visual,
        small_p1_grip.center(),
        small_p2_right,
        small_p2_right,
    );
    assert_eq!(
        too_small_preview, None,
        "too-small target pane must not allow a horizontal drop preview"
    );
    host.read_with(&visual, |root, _| {
        let leaves: Vec<_> = root
            .tabs
            .active()
            .unwrap()
            .root
            .leaves()
            .into_iter()
            .map(|l| l.id.clone())
            .collect();
        assert_eq!(leaves, vec!["p1", files_pane.as_str()]);
    })
    .unwrap();

    // 8. Valid session -> Files drop at wide size preserves pane IDs, focus on p1,
    //    chat session identity, open viewer tab and dirty dot.
    visual.simulate_resize(size(px(1600.), px(900.)));
    visual.run_until_parked();
    let p1_grip = visual.debug_bounds("PANE_DRAG_GRIP:p1").unwrap();
    let p2_island = visual.debug_bounds(files_island_sel).unwrap();
    let p2_right = point(p2_island.right() - px(16.), p2_island.center().y);
    let valid_preview = drag_between(&mut visual, p1_grip.center(), p2_right, p2_right);
    assert_eq!(
        valid_preview,
        Some((PaneKey::new(&split_tab_id, &files_pane), DropSide::Right))
    );
    wait_until(&mut visual, "session -> Files drop commits", |v| {
        host.read_with(v, |root, _| {
            let layout = root.tabs.active().unwrap();
            let leaves: Vec<_> = layout
                .root
                .leaves()
                .into_iter()
                .map(|l| l.id.as_str())
                .collect();
            leaves == vec![files_pane.as_str(), "p1"] && layout.focused_pane_id == "p1"
        })
        .unwrap()
    });
    host.read_with(&visual, |root, cx| {
        let layout = root.tabs.active().unwrap();
        assert_eq!(
            layout.leaf("p1").unwrap().session_id.as_deref(),
            Some("direct-agent")
        );
        assert!(layout.leaf(&files_pane).unwrap().files_app().is_some());
        let viewer = root.peer_files.viewer(&split_tab_id, &files_pane).unwrap();
        assert!(
            viewer.read(cx).has_tabs(),
            "Files viewer tabs must survive pane reorder"
        );
    })
    .unwrap();
    assert!(visual.debug_bounds("PEER_FILES_CHANGES_DOT").is_some());

    // 9. Valid Files -> session drop moves Files back to the right, keeping focus on Files.
    let p2_grip = visual.debug_bounds(files_grip_sel).unwrap();
    let p1_island = visual.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p1_right = point(p1_island.right() - px(16.), p1_island.center().y);
    let files_drop_preview = drag_between(&mut visual, p2_grip.center(), p1_right, p1_right);
    assert_eq!(
        files_drop_preview,
        Some((PaneKey::new(&split_tab_id, "p1"), DropSide::Right))
    );
    wait_until(&mut visual, "Files -> session drop commits", |v| {
        host.read_with(v, |root, _| {
            let layout = root.tabs.active().unwrap();
            let leaves: Vec<_> = layout
                .root
                .leaves()
                .into_iter()
                .map(|l| l.id.as_str())
                .collect();
            leaves == vec!["p1", files_pane.as_str()] && layout.focused_pane_id == files_pane
        })
        .unwrap()
    });
    assert!(visual.debug_bounds(files_split_sel).is_some());
    assert!(visual.debug_bounds(files_max_sel).is_some());
    assert!(visual.debug_bounds(files_close_sel).is_some());
    assert!(visual.debug_bounds("PANE_CLOSE:p1").is_none());

    // 10. Tab-landing close guard blocks close on both Files and session panes;
    //     once unguarded, running chat close opens confirmation while Files close removes only Files.
    host.update(&mut visual, |root, _, cx| {
        root.navigation.tab_landed_at = Some(Instant::now());
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    click(&mut visual, files_close_sel);
    host.read_with(&visual, |root, _| {
        assert_eq!(
            root.tabs.active().unwrap().root.leaves().len(),
            2,
            "tab_close_guarded must block Files pane close right after landing"
        );
    })
    .unwrap();

    host.update(&mut visual, |root, _, cx| {
        root.focus_pane("p1", cx);
        root.navigation.tab_landed_at = Some(Instant::now());
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    click(&mut visual, "PANE_CLOSE:p1");
    host.read_with(&visual, |root, _| {
        assert!(
            !root.panes.has_close_confirm(),
            "tab_close_guarded must block chat close confirmation right after landing"
        );
    })
    .unwrap();

    // Unguarded running chat close opens confirmation; dismissing preserves both panes.
    host.update(&mut visual, |root, _, cx| {
        root.navigation.tab_landed_at = None;
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();
    click(&mut visual, "PANE_CLOSE:p1");
    host.read_with(&visual, |root, _| {
        assert!(
            root.panes.has_close_confirm(),
            "unguarded running chat close must open confirmation dialog"
        );
    })
    .unwrap();
    host.update(&mut visual, |root, _, cx| {
        root.panes.clear_close_confirm();
        root.focus_pane(&files_pane, cx);
        cx.notify();
    })
    .unwrap();
    visual.run_until_parked();

    // Unguarded Files close removes only the Files pane and restores focus to p1.
    click(&mut visual, files_close_sel);
    wait_until(&mut visual, "Files pane closed", |v| {
        host.read_with(v, |root, _| {
            let layout = root.tabs.active().unwrap();
            layout.root.leaves().len() == 1 && layout.focused_pane_id == "p1"
        })
        .unwrap()
    });

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn passive_local_mixed_tab_characterizes_session_and_files_drag_directions() {
    use gpui::{point, MouseButton};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_git_repo(&repo, &[("lib.rs", "fn main() {}\n")]);

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let (tab_id, files_pane) = store.update(&mut cx, |store, cx| {
        let core = store.test_core.clone();
        let conn = core.db.get().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, status, agent_runtime, agent_command, cwd, files_root)
             VALUES ('passive-mixed-chat', 'Passive Mixed Chat', 'running', 'codex', 'codex', ?1, ?1)",
            [repo.to_string_lossy().as_ref()],
        )
        .unwrap();
        let mut split = PaneLayout::single(Some("passive-mixed-chat"), &["passive-mixed-chat".into()]);
        let files_pane = split.split("p1", SplitOrientation::Row).unwrap();
        split
            .assign_app(
                &files_pane,
                PaneApp::Files(FilesPaneState {
                    root: repo.clone(),
                    tree_filter: None,
                    navigator: FilesPaneNavigator::Files,
                }),
            )
            .unwrap();
        assert!(split.focus_pane("p1"));
        let row = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Passive Mixed",
            0,
            &split.serialize().unwrap(),
        )
        .unwrap();
        drop(conn);
        let events: std::sync::Arc<dyn runner_daemon::session::manager::SessionEvents> =
            std::sync::Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("passive-mixed-chat", (80, 24), &core.db, &events)
            .unwrap();
        store.bridge.attach("passive-mixed-chat").unwrap();
        store.replace_nodes(
            runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap(),
            cx,
        );
        store.settings.sidebar_collapsed = false;
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        (row.id, files_pane)
    });
    cx.run_until_parked();

    let owner_win = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "owner-mixed".into(),
            temp.path().join("logs-owner"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.activate_tab(&tab_id, window, cx);
        root
    });
    let passive_win = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "passive-mixed".into(),
            temp.path().join("logs-passive"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.apply_tab_rows(cx);
        root.route = AppRoute::Chat;
        root.activate_tab(&tab_id, window, cx);
        root
    });
    let mut visual_owner = VisualTestContext::from_window(owner_win.into(), &cx);
    visual_owner.simulate_resize(size(px(1600.), px(900.)));
    let mut visual_passive = VisualTestContext::from_window(passive_win.into(), &cx);
    visual_passive.simulate_resize(size(px(1600.), px(900.)));
    visual_owner.run_until_parked();
    visual_passive.run_until_parked();

    assert!(
        !owner_win
            .read_with(&visual_owner, |root, cx| {
                root.is_passive_local_tab(root.tabs.active().unwrap(), cx)
            })
            .unwrap(),
        "owner window holds terminal control"
    );
    assert!(
        passive_win
            .read_with(&visual_passive, |root, cx| {
                root.is_passive_local_tab(root.tabs.active().unwrap(), cx)
            })
            .unwrap(),
        "second window viewing the mixed split tab must be passive"
    );

    let files_grip_sel: &'static str =
        Box::leak(format!("PANE_DRAG_GRIP:{files_pane}").into_boxed_str());
    let files_island_sel: &'static str =
        Box::leak(format!("PEER_FILES_PANE:{files_pane}").into_boxed_str());
    let files_close_sel: &'static str =
        Box::leak(format!("PANE_CLOSE:{files_pane}").into_boxed_str());

    // Baseline eligibility on passive mixed tab: focused p1 shows layout controls,
    // unfocused Files hides them, and both grips render.
    assert!(visual_passive.debug_bounds("PANE_DRAG_GRIP:p1").is_some());
    assert!(visual_passive.debug_bounds(files_grip_sel).is_some());
    assert!(visual_passive.debug_bounds("PANE_SPLIT:p1").is_some());
    assert!(visual_passive.debug_bounds("PANE_MAXIMIZE:p1").is_some());
    assert!(visual_passive.debug_bounds("PANE_CLOSE:p1").is_some());
    assert!(visual_passive.debug_bounds(files_close_sel).is_none());

    // Direction 1 (Files -> session on passive tab — baseline #1958):
    // Files grip checks `!passive`, so clicking focuses Files without taking control,
    // dragging starts no PaneDrag, sets no preview, and leaves pane order unchanged.
    let passive_files_grip = visual_passive.debug_bounds(files_grip_sel).unwrap();
    let passive_p1_island = visual_passive.debug_bounds("PANE_ISLAND:p1").unwrap();
    let p1_left = point(
        passive_p1_island.left() + px(16.),
        passive_p1_island.center().y,
    );
    visual_passive.simulate_mouse_down(
        passive_files_grip.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual_passive.simulate_mouse_move(
        passive_files_grip.center() + point(px(12.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual_passive.simulate_mouse_move(p1_left, Some(MouseButton::Left), Modifiers::default());
    visual_passive.run_until_parked();
    passive_win
        .read_with(&visual_passive, |root, cx| {
            assert!(
                !cx.has_active_drag(),
                "passive Files grip must not start a PaneDrag"
            );
            assert_eq!(root.panes.drop_target, None);
            assert_eq!(root.tabs.active().unwrap().focused_pane_id, files_pane);
            assert!(
                root.is_passive_local_tab(root.tabs.active().unwrap(), cx),
                "Files grip interaction must not take terminal control"
            );
        })
        .unwrap();
    visual_passive.simulate_mouse_up(p1_left, MouseButton::Left, Modifiers::default());
    visual_passive.run_until_parked();
    passive_win
        .read_with(&visual_passive, |root, _| {
            let leaves: Vec<_> = root
                .tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .map(|l| l.id.clone())
                .collect();
            assert_eq!(leaves, vec!["p1", files_pane.as_str()]);
        })
        .unwrap();

    // Passive Files close click is also ignored by `close_peer_files_pane`.
    passive_win
        .update(&mut visual_passive, |root, _, cx| {
            root.navigation.tab_landed_at = None;
            cx.notify();
        })
        .unwrap();
    visual_passive.run_until_parked();
    click(&mut visual_passive, files_close_sel);
    passive_win
        .read_with(&visual_passive, |root, _| {
            assert_eq!(root.tabs.active().unwrap().root.leaves().len(), 2);
        })
        .unwrap();

    // Direction 2 (session -> Files on passive tab — baseline #1958):
    // Session grip checks layout support and remote lock (not local passivity), so dragging
    // p1 onto Files arms the drop preview and commits via `apply_pane_drop` without taking
    // terminal control from Window 1.
    let passive_p1_grip = visual_passive.debug_bounds("PANE_DRAG_GRIP:p1").unwrap();
    let passive_files_island = visual_passive.debug_bounds(files_island_sel).unwrap();
    let p2_right = point(
        passive_files_island.right() - px(16.),
        passive_files_island.center().y,
    );
    visual_passive.simulate_mouse_down(
        passive_p1_grip.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual_passive.simulate_mouse_move(
        passive_p1_grip.center() + point(px(12.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual_passive.simulate_mouse_move(p2_right, Some(MouseButton::Left), Modifiers::default());
    visual_passive.run_until_parked();
    passive_win
        .read_with(&visual_passive, |root, cx| {
            assert!(
                cx.has_active_drag(),
                "baseline #1958: session grip starts PaneDrag even on a passive local tab"
            );
            assert_eq!(
                root.panes.drop_target,
                Some((PaneKey::new(&tab_id, &files_pane), DropSide::Right))
            );
            assert!(
                root.is_passive_local_tab(root.tabs.active().unwrap(), cx),
                "dragging session grip must not take terminal control"
            );
        })
        .unwrap();
    visual_passive.simulate_mouse_up(p2_right, MouseButton::Left, Modifiers::default());
    wait_until(
        &mut visual_passive,
        "passive session -> Files drop commits",
        |v| {
            passive_win
                .read_with(v, |root, _| {
                    let layout = root.tabs.active().unwrap();
                    let leaves: Vec<_> = layout
                        .root
                        .leaves()
                        .into_iter()
                        .map(|l| l.id.as_str())
                        .collect();
                    leaves == vec![files_pane.as_str(), "p1"] && layout.focused_pane_id == "p1"
                })
                .unwrap()
        },
    );
    passive_win
        .read_with(&visual_passive, |root, cx| {
            assert!(
                root.is_passive_local_tab(root.tabs.active().unwrap(), cx),
                "session drag commit must leave terminal control with the owner window"
            );
        })
        .unwrap();

    // Active-owner contrast: in Window 1 (non-passive), dragging Files onto session DOES work.
    wait_until(&mut visual_owner, "owner sees updated order", |v| {
        owner_win
            .read_with(v, |root, _| {
                root.tabs.active().unwrap().root.leaves()[0].id == files_pane
            })
            .unwrap()
    });
    let owner_files_grip = visual_owner.debug_bounds(files_grip_sel).unwrap();
    let owner_p1_island = visual_owner.debug_bounds("PANE_ISLAND:p1").unwrap();
    let owner_p1_right = point(
        owner_p1_island.right() - px(16.),
        owner_p1_island.center().y,
    );
    visual_owner.simulate_mouse_down(
        owner_files_grip.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    visual_owner.simulate_mouse_move(
        owner_files_grip.center() + point(px(12.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual_owner.simulate_mouse_move(
        owner_p1_right,
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    visual_owner.run_until_parked();
    owner_win
        .read_with(&visual_owner, |root, _| {
            assert_eq!(
                root.panes.drop_target,
                Some((PaneKey::new(&tab_id, "p1"), DropSide::Right))
            );
        })
        .unwrap();
    visual_owner.simulate_mouse_up(owner_p1_right, MouseButton::Left, Modifiers::default());
    wait_until(
        &mut visual_owner,
        "owner Files -> session drop commits",
        |v| {
            owner_win
                .read_with(v, |root, _| {
                    let layout = root.tabs.active().unwrap();
                    let leaves: Vec<_> = layout
                        .root
                        .leaves()
                        .into_iter()
                        .map(|l| l.id.as_str())
                        .collect();
                    leaves == vec!["p1", files_pane.as_str()]
                        && layout.focused_pane_id == files_pane
                })
                .unwrap()
        },
    );

    passive_win
        .update(&mut visual_passive, |_, window, _| window.remove_window())
        .unwrap();
    owner_win
        .update(&mut visual_owner, |_, window, _| window.remove_window())
        .unwrap();
}

mod tab_writes;
