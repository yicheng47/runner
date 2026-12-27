use super::archive::archive_session_plan;
use super::archive::pane_close_after_archive;
use super::elements::chat_tab_row_active;
use super::elements::command_held_alone;
use super::elements::default_session_label_parts;
use super::elements::other_modifiers_held;
use super::elements::sidebar_fork_menu_target;
use super::elements::sidebar_icon_color;
use super::elements::tab_label_live;
use super::elements::tab_shortcut_hint;
use super::elements::TabShortcutHint;
use super::menus::mission_menu_entries;
use super::menus::project_menu_entries;
use super::menus::sidebar_tab_icon;
use super::menus::tab_menu_entries;
use super::rows_render::project_header_icon;
use super::view::sidebar_scroll_container;
use super::view::sidebar_scroll_frame;
use super::*;
use crate::surfaces::sidebar::logic::DropKind;
use gpui::{
    prelude::*, size, Context, Render, ScrollHandle, TestAppContext, VisualTestContext, Window,
};
use runner_core::protocol::node::NodeRow;
use runner_core::protocol::ClientEvent as AppEvent;

struct SidebarRenameTest {
    sidebar: Entity<Sidebar>,
    input: Entity<TextField>,
}

impl Render for SidebarRenameTest {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.input.clone())
            .child(
                div()
                    .id("outside-rename")
                    .h(px(40.))
                    .w_full()
                    .on_click(|_, window, cx| window.blur(cx))
                    .debug_selector(|| "OUTSIDE_RENAME".into()),
            )
    }
}

/// One completed mission, "Original mission", with its sidebar node.
fn seeded_store(
    cx: &mut TestAppContext,
    temp: &std::path::Path,
) -> (Arc<runner_daemon::db::DbPool>, Entity<AppStore>) {
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;

    let pool = Arc::new(db::open_fixture_pool(&temp.join("runner.db")).unwrap());
    let conn = pool.get().unwrap();
    conn.execute_batch(
        "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', '2026-09-06T00:00:00Z', '2026-09-06T00:00:00Z');
             INSERT INTO missions (id, crew_id, title, status, started_at)
             VALUES ('mission', 'crew', 'Original mission', 'completed', '2026-09-06T00:00:00Z');",
    )
    .unwrap();
    runner_daemon::repo::node::ensure_mission_node(&conn, "mission", None).unwrap();
    drop(conn);
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        pool.clone(),
        temp.to_owned(),
        session::SessionManager::new(
            runtime_shell_env.clone(),
            runtime_discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        runtime_shell_env,
        runtime_discovery,
    );
    let store = cx.new(|cx| {
        AppStore::new(
            core,
            None,
            None,
            temp.join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    });
    (pool, store)
}

#[test]
fn paused_mission_hides_unread_without_acknowledging_sessions() {
    use runner_app::ui::agent_status::StatusRollup;
    use runner_core::protocol::model::MissionStatus;
    use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, store) = seeded_store(&mut cx, temp.path());
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    store.update(&mut cx, |store, _| {
        let summary = &mut store.missions[0];
        summary.mission.status = MissionStatus::Running;
        summary.any_session_live = false;
        // An older daemon's summary: attention comes from the members.
        summary.phase = None;
        summary.session_statuses = ["coder", "reviewer"]
            .into_iter()
            .map(|id| {
                (
                    id.into(),
                    AgentStatus {
                        lifecycle: Lifecycle::Stopped,
                        unread_since: Some(1),
                        ..Default::default()
                    },
                )
            })
            .collect();
    });
    let tabs = cx.update(|cx| TabSet::from_rows(&store.read(cx).nodes));
    sidebar.update(&mut cx, |sidebar, cx| {
        let summary = &store.read(cx).missions[0];
        let rollup = sidebar.mission_status_rollup(summary);
        assert_eq!(rollup.priority_value(), 0);
        assert_eq!(rollup.target(), None);
        assert_eq!(rollup.tooltip(), "");
        assert!(summary
            .session_statuses
            .iter()
            .all(|(_, status)| status.unread_since == Some(1)));
        let rows = sidebar.resolved_sidebar_rows_for_tabs(&tabs, cx);
        assert_eq!(rows[0].attention(), AttentionState::None);

        let mut collapsed = rollup;
        collapsed.entries.push((
            "other-chat".into(),
            AgentStatus {
                unread_since: Some(2),
                ..Default::default()
            },
        ));
        assert_eq!(collapsed.priority_value(), 2);
        assert_eq!(collapsed.target(), Some("other-chat"));
        assert_eq!(collapsed.tooltip(), "1 unread response");
    });

    store.update(&mut cx, |store, _| {
        let summary = &mut store.missions[0];
        summary.session_statuses[0].1.unread_since = None;
        summary.any_session_live = true;
        summary.session_statuses[1].1.lifecycle = Lifecycle::Running;
        summary.session_statuses[1].1.observation.activity = Activity::Ready;
    });
    sidebar.update(&mut cx, |sidebar, cx| {
        let rollup = sidebar.mission_status_rollup(&store.read(cx).missions[0]);
        assert_eq!(rollup.priority_value(), 2);
        assert_eq!(rollup.target(), Some("reviewer"));
        assert_eq!(rollup.tooltip(), "1 unread response");
        let rows = sidebar.resolved_sidebar_rows_for_tabs(&tabs, cx);
        assert_eq!(rows[0].attention(), AttentionState::Unread);
        assert_eq!(StatusRollup::priority(&rollup.entries[0].1), 0);
    });
}

#[test]
fn paused_mission_preserves_error_and_approval_attention() {
    use runner_core::protocol::model::MissionStatus;
    use runner_core::protocol::status::{AgentStatus, HumanInteraction, Lifecycle, WaitReason};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_, store) = seeded_store(&mut cx, temp.path());
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    sidebar.update(&mut cx, |sidebar, cx| {
        let mut summary = store.read(cx).missions[0].clone();
        summary.mission.status = MissionStatus::Running;
        summary.any_session_live = false;
        let mut status = AgentStatus {
            lifecycle: Lifecycle::Running,
            unread_since: Some(1),
            ..Default::default()
        };
        status.observation.interactions.push(HumanInteraction {
            id: "approval".into(),
            reason: WaitReason::Approval,
            owners: vec![],
            since: 1,
        });
        summary.session_statuses = vec![("reviewer".into(), status)];
        let approval = sidebar.mission_status_rollup(&summary);
        assert_eq!(approval.priority_value(), 4);
        assert_eq!(approval.target(), Some("reviewer"));
        assert_eq!(approval.tooltip(), "1 approval needed");

        summary.session_statuses[0].1.lifecycle = Lifecycle::Error;
        summary.session_statuses[0].1.error_since = Some(1);
        let error = sidebar.mission_status_rollup(&summary);
        assert_eq!(error.priority_value(), 5);
        assert_eq!(error.target(), Some("reviewer"));
        assert_eq!(error.tooltip(), "1 error");
        assert_eq!(summary.session_statuses[0].1.unread_since, Some(1));

        summary.session_statuses[0].1.error_since = None;
        summary.session_statuses[0].1.failed_since = Some(1);
        let failure = sidebar.mission_status_rollup(&summary);
        assert_eq!(failure.priority_value(), 5);
        assert_eq!(failure.tooltip(), "1 response failed");
    });
}

#[test]
fn sidebar_shortcuts_skip_empty_and_drawer_only_tabs() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let conn = pool.get().unwrap();
    let rows = ["a", "b", "empty", "drawer-only", "c"]
        .into_iter()
        .enumerate()
        .map(|(position, name)| {
            let mut layout = PaneLayout::single(None, &[]);
            if name == "drawer-only" {
                layout.add_drawer_shell("retired-drawer".into());
            } else if name != "empty" {
                conn.execute("INSERT INTO sessions(id, status, agent_runtime, agent_command) VALUES (?1, 'stopped', 'codex', 'codex')", [name]).unwrap();
                layout.assign_session("p1", name).unwrap();
            }
            runner_daemon::repo::node::create_tab(
                &conn, None, name, position as i64, &layout.serialize().unwrap(),
            ).unwrap()
        })
        .collect::<Vec<_>>();
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_sessions(cx);
        store.refresh_nodes(cx).unwrap();
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let tabs = cx.update(|cx| TabSet::from_rows(&store.read(cx).nodes));
    sidebar.update(&mut cx, |sidebar, cx| {
        let visible = sidebar
            .resolved_sidebar_rows_for_tabs(&tabs, cx)
            .into_iter()
            .filter(|row| matches!(row, SidebarRow::Tab { .. }))
            .map(|row| row.node().id.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            visible,
            [rows[0].id.clone(), rows[1].id.clone(), rows[4].id.clone()]
        );
        sidebar.refresh_shortcut_rows(&tabs, cx);
        for invisible in [&rows[2], &rows[3]] {
            assert!(!sidebar.tab_index_by_node.contains_key(&invisible.id));
        }
    });
}

#[test]
fn mission_rename_commits_when_the_field_loses_focus() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let host = cx.add_window(|window, cx| {
        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store, None, cx));
        sidebar.update(cx, |sidebar, cx| {
            sidebar.begin_sidebar_rename(
                SidebarRenameTarget::Mission {
                    mission_id: "mission".into(),
                    original: "Original mission".into(),
                },
                "Original mission".into(),
                "Mission name".into(),
                window,
                cx,
            );
        });
        let input = sidebar.read(cx).rename.as_ref().unwrap().input.clone();
        SidebarRenameTest { sidebar, input }
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(host.into(), &cx);
    window.update(|window, _| window.activate_window());
    window.run_until_parked();
    host.update(&mut window, |host, window, cx| {
        host.input.update(cx, |field, cx| {
            field.set_text("Renamed mission", cx);
            assert!(field.focus_handle().is_focused(window));
        });
    })
    .unwrap();
    let outside = window.debug_bounds("OUTSIDE_RENAME").unwrap();
    window.simulate_click(outside.center(), gpui::Modifiers::default());
    window.run_until_parked();
    host.update(&mut window, |host, _, cx| {
        assert!(host.sidebar.read(cx).rename.is_none());
    })
    .unwrap();
    let title: String = pool
        .get()
        .unwrap()
        .query_row(
            "SELECT title FROM missions WHERE id = 'mission'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(title, "Renamed mission");
}

#[test]
fn sidebar_archive_leaves_the_mission_for_the_tab_only_after_success() {
    for (route, archive_id, expected_route) in [
        (
            AppRoute::Mission("mission".into()),
            "mission",
            AppRoute::Chat,
        ),
        (
            AppRoute::Mission("other".into()),
            "mission",
            AppRoute::Mission("other".into()),
        ),
        (
            AppRoute::RoleDetail("role".into()),
            "mission",
            AppRoute::RoleDetail("role".into()),
        ),
        (
            AppRoute::Mission("missing".into()),
            "missing",
            AppRoute::Mission("missing".into()),
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
        let core = store.read_with(&cx, |store, _| store.test_core.clone());
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO missions (id, title, status, started_at) VALUES ('mission', 'Empty mission', 'running', '2026-10-15T00:00:00Z');
             INSERT INTO sessions (id, status, agent_runtime, agent_command) VALUES ('saved-chat', 'stopped', 'codex', 'codex');",
        ).unwrap();
        let layout = PaneLayout::single(Some("saved-chat"), &["saved-chat".into()]);
        let tab = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Saved chat",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        drop(conn);
        store.update(&mut cx, |store, cx| store.refresh_nodes(cx).unwrap());
        let host = cx.add_window(|window, cx| {
            let mut root = NativeRoot::new(
                "archive-test".into(),
                temp.path().join("logs"),
                None,
                None,
                store.clone(),
                window,
                cx,
            );
            root.set_route(route.clone(), cx);
            root
        });
        host.update(&mut cx, |root, window, cx| {
            assert_eq!(root.tabs.active_tab_id(), Some(tab.id.as_str()));
            root.sidebar.update(cx, |sidebar, cx| {
                sidebar.handle_sidebar_menu_action(
                    SidebarMenuAction::ArchiveMission(archive_id.into()),
                    window,
                    cx,
                );
            });
            assert_eq!(root.route, route);
        })
        .unwrap();
        cx.run_until_parked();
        host.update(&mut cx, |root, window, cx| {
            assert_eq!(root.route, expected_route);
            assert_eq!(root.tabs.active_tab_id(), Some(tab.id.as_str()));
            root.reload_tabs(cx).unwrap();
            assert_eq!(root.tabs.active_tab_id(), Some(tab.id.as_str()));
            assert_eq!(root.tabs.tabs().len(), 1);
            assert!(root.sidebar.read(cx).archiving_missions.is_empty());
            window.remove_window();
        })
        .unwrap();
        let mission = runner_daemon::ops::mission::mission_get(&core, "mission").unwrap();
        assert_eq!(mission.archived_at.is_some(), archive_id == "mission");
    }
}

struct SidebarRowTest {
    sidebar: Entity<Sidebar>,
    _observe: gpui::Subscription,
}

impl Render for SidebarRowTest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = self.sidebar.update(cx, |sidebar, cx| {
            let row = sidebar
                .resolved_sidebar_rows_for_tabs(&TabSet::default(), cx)
                .into_iter()
                .next()
                .unwrap();
            sidebar.render_sidebar_row(row, None, None, DropKind::Leaf, None, Vec::new(), cx)
        });
        div().w(px(260.)).child(row)
    }
}

#[test]
fn hovering_a_row_reveals_its_actions_in_a_frame_that_paints() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (_pool, store) = seeded_store(&mut cx, temp.path());
    let host = cx.add_window(|_, cx| {
        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store, None, cx));
        SidebarRowTest {
            _observe: cx.observe(&sidebar, |_, _, cx| cx.notify()),
            sidebar,
        }
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(host.into(), &cx);
    window.run_until_parked();
    let row = window
        .debug_bounds("SIDEBAR_ROW sidebar-mission-mission")
        .unwrap();
    let hovered_row = |window: &mut VisualTestContext| {
        host.update(window, |host, _, cx| {
            host.sidebar.read(cx).hovered_row.clone()
        })
        .unwrap()
    };

    window.simulate_mouse_move(row.center(), None, gpui::Modifiers::default());
    window.run_until_parked();
    assert!(hovered_row(&mut window).is_some());

    window.simulate_mouse_move(
        row.bottom_right() + gpui::point(px(0.), px(100.)),
        None,
        gpui::Modifiers::default(),
    );
    window.run_until_parked();
    assert_eq!(hovered_row(&mut window), None);
}

fn direct_session(id: &str, runtime: &str, status: SessionStatus) -> DirectSessionEntry {
    DirectSessionEntry {
        claude_account: None,
        session_id: id.into(),
        project_id: None,
        role_id: None,
        handle: None,
        agent_runtime: runtime.into(),
        agent_command: runtime.into(),
        agent_model: None,
        agent_effort: None,
        display_name: runtime.into(),
        status,
        title: None,
        live_title: None,
        cwd: None,
        execution_target: Default::default(),
        started_at: None,
        stopped_at: None,
        resumable: false,
        native_fork: matches!(runtime, "codex" | "claude-code" | "pi"),
        forkable: false,
        agent_session_key: None,
        pinned: false,
        archived_at: None,
    }
}

#[test]
fn session_titles_respect_manual_names_persistence_and_resets() {
    let mut entry = direct_session("chat", "codex", SessionStatus::Running);
    let default = default_session_label(&entry);
    assert_eq!(session_label_live(&entry, None), default);
    entry.live_title = Some("Cars".into());
    assert_eq!(session_label(&entry), "Cars");
    assert_eq!(
        session_label_live(&entry, Some("Electric cars")),
        "Electric cars"
    );
    assert_eq!(session_label_live(&entry, Some("")), "Cars");
    entry.title = Some("My chat".into());
    assert_eq!(session_label_live(&entry, Some("Electric cars")), "My chat");
    assert_eq!(session_label_live(&entry, Some("")), "My chat");
    entry.title = None;
    assert_eq!(
        session_label_live(&entry, Some("Electric cars")),
        "Electric cars"
    );
    entry.status = SessionStatus::Stopped;
    assert_eq!(session_label(&entry), "Cars");
}

#[test]
fn tab_titles_use_live_words_before_the_session_snapshot_refreshes() {
    let mut entry = direct_session("chat", "codex", SessionStatus::Running);
    entry.cwd = Some("/tmp/project".into());
    let layout = PaneLayout::single(Some("chat"), &[]);
    for (live, expected) in [
        (None, "codex"),
        (Some("project"), "codex"),
        (Some("Discuss cars | project"), "Discuss cars"),
    ] {
        assert_eq!(
            tab_label_live(&layout, &[SessionDisplay::local(&entry)], |_| live
                .map(str::to_owned)),
            expected
        );
    }
    entry.live_title = Some("Old topic".into());
    assert_eq!(
        tab_label_live(&layout, &[SessionDisplay::local(&entry)], |_| Some(
            "New topic".into()
        )),
        "New topic"
    );
    entry.title = Some("My chat".into());
    assert_eq!(
        tab_label_live(&layout, &[SessionDisplay::local(&entry)], |_| Some(
            "New topic".into()
        )),
        "My chat"
    );
}

#[test]
fn remote_role_labels_stay_consistent_in_pinned_project_active_rows_and_headers() {
    use crate::surfaces::remote_client::tests::{add_window, choose_host, fixture};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for locale in [
        crate::i18n::Locale::English,
        crate::i18n::Locale::SimplifiedChinese,
    ] {
        runner_app::i18n::testing::with_locale(locale, || {
            let temp = tempfile::tempdir().unwrap();
            let mut cx = TestAppContext::single();
            let (store, fake, _) = fixture(&mut cx, temp.path());
            let mut data: runner_core::companion::Overview = serde_json::from_value(serde_json::json!({
                "projects":[{"id":"project","name":"Host project"}],
                "tabs":[
                    {"id":"pinned","project":"project","name":"","pinned":true,"panes":{"session":"one"},"shells":[]},
                    {"id":"project-tab","project":"project","name":"","pinned":false,"panes":{"session":"two"},"shells":[]},
                    {"id":"recent","project":null,"name":"","pinned":false,"panes":{"session":"three"},"shells":[]}
                ],
                "missions":[],
                "sessions":{
                    "one":{"kind":"chat","title":"@planner","runtime":"pi","status":"working","unread":false},
                    "two":{"kind":"chat","title":"@coder","runtime":"pi","status":"working","unread":false},
                    "three":{"kind":"chat","title":"Fix the parser","runtime":"pi","status":"working","unread":false}
                }
            })).unwrap();
            fake.set_overview(data.clone());
            let window = add_window(&mut cx, &store, temp.path(), "remote-role-labels");
            window.update(&mut cx, choose_host).unwrap();
            cx.run_until_parked();
            let mut visual = VisualTestContext::from_window(window.into(), &cx);
            for (session_title, tab_name, expected) in [
                ("@planner", "", ["@planner", "@coder", "Fix the parser"]),
                (
                    "User session name",
                    "User tab name",
                    ["User session name", "User tab name", "Fix the parser"],
                ),
                ("", "", ["pi", "@coder", "Fix the parser"]),
            ] {
                data.sessions.get_mut("one").unwrap().title = session_title.into();
                data.tabs[1].name = tab_name.into();
                fake.emit(
                    "remote/overview",
                    serde_json::json!({"computer":"host","overview":data}),
                );
                visual.run_until_parked();
                for title in expected {
                    assert!(
                        visual
                            .debug_bounds(Box::leak(
                                format!("SIDEBAR_ITEM_TITLE:{title}").into_boxed_str()
                            ))
                            .is_some(),
                        "{title}"
                    );
                }
                assert!(visual
                    .debug_bounds(Box::leak(
                        format!("PANE_TITLE:{}", expected[0]).into_boxed_str()
                    ))
                    .is_some());
                window
                    .read_with(&visual, |root, cx| {
                        let remote = root.remote_client.workspace().unwrap();
                        let sidebar = remote.sidebar.read(cx);
                        let mut titles = sidebar
                            .resolved_active_rows(cx)
                            .iter()
                            .map(|row| row.title_and_icon(|_| None).0)
                            .collect::<Vec<_>>();
                        titles.sort();
                        let mut wanted = expected.map(str::to_owned);
                        wanted.sort();
                        assert_eq!(titles, wanted);
                        assert_eq!(
                            root.tab_label(root.front_page_layout().unwrap(), cx),
                            expected[0]
                        );
                    })
                    .unwrap();
                window
                    .update(&mut visual, |root, _, cx| {
                        root.remote_client.workspace().unwrap().sidebar.update(
                            cx,
                            |sidebar, cx| {
                                sidebar.cycle_sidebar_view(cx);
                            },
                        );
                    })
                    .unwrap();
                visual.run_until_parked();
                for id in ["pinned", "project-tab", "recent"] {
                    assert!(visual
                        .debug_bounds(Box::leak(format!("ACTIVE_TITLE {id}").into_boxed_str()))
                        .is_some());
                }
                window
                    .update(&mut visual, |root, _, cx| {
                        root.remote_client.workspace().unwrap().sidebar.update(
                            cx,
                            |sidebar, cx| {
                                sidebar.cycle_sidebar_view(cx);
                            },
                        );
                    })
                    .unwrap();
                visual.run_until_parked();
            }
        });
    }
}

#[test]
fn split_tab_titles_follow_layout_order_and_manual_names_instead_of_focus() {
    let first = direct_session("first", "codex", SessionStatus::Running);
    let second = direct_session("second", "claude-code", SessionStatus::Running);
    let sessions = [second, first]
        .iter()
        .map(SessionDisplay::local)
        .collect::<Vec<_>>();
    let live = |id: &str| Some(if id == "first" { "Cars" } else { "Planes" }.into());
    let mut layout = two_pane_layout("first", "second");
    for id in ["first", "second"] {
        assert!(layout.focus_session(id));
        assert_eq!(tab_label_live(&layout, &sessions, live), "Cars");
    }
    layout.name = Some("My workspace".into());
    assert_eq!(tab_label_live(&layout, &sessions, live), "My workspace");
    layout.name = None;
    layout.remove_session("first");
    assert_eq!(tab_label_live(&layout, &sessions, live), "Planes");
    layout.remove_session("second");
    assert_eq!(tab_label_live(&layout, &sessions, live), "Empty tab");
}

#[test]
fn agent_names_follow_manual_provider_and_default_order() {
    let mut entry = direct_session("chat", "codex", SessionStatus::Running);
    entry.cwd = Some("/Users/jason/repos/yicheng47".into());
    let default = default_session_label(&entry);
    for raw in ["Codex", "yicheng47", "⠋ Working | yicheng47"] {
        assert_eq!(session_label_live(&entry, Some(raw)), default);
    }
    entry.live_title = Some("yicheng47".into());
    assert_eq!(session_label(&entry), default);
    assert_eq!(
        session_label_live(&entry, Some("Ready | yicheng47")),
        default
    );
    assert_eq!(
        session_label_live(&entry, Some("Electric cars | yicheng47")),
        "Electric cars"
    );
    entry.live_title = Some("Electric cars | yicheng47".into());
    for raw in ["", "⠋ Working", "yicheng47"] {
        assert_eq!(session_label_live(&entry, Some(raw)), "Electric cars");
    }
    entry.title = Some("My cars".into());
    assert_eq!(session_label_live(&entry, Some("New topic")), "My cars");
    entry.title = None;
    entry.status = SessionStatus::Stopped;
    assert_eq!(session_label(&entry), "Electric cars");

    let shell = direct_session("shell", "shell", SessionStatus::Running);
    assert_eq!(session_label_live(&shell, Some("⠋ /tmp")), "⠋ /tmp");
    assert_eq!(
        session_label_live(&shell, Some("")),
        default_session_label(&shell)
    );
}

struct SidebarScrollLayoutTest {
    scroll: ScrollHandle,
    block_wrapper_scroll: ScrollHandle,
    constrained_section_scroll: ScrollHandle,
    short_scroll: ScrollHandle,
}

impl Render for SidebarScrollLayoutTest {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .child(sidebar_scroll_column(
                self.scroll.clone(),
                "test-sidebar-node-scroll",
                true,
                false,
                6,
                12,
            ))
            .child(sidebar_scroll_column(
                self.block_wrapper_scroll.clone(),
                "test-block-wrapper-sidebar-node-scroll",
                false,
                false,
                6,
                12,
            ))
            .child(sidebar_scroll_column(
                self.constrained_section_scroll.clone(),
                "test-constrained-section-sidebar-node-scroll",
                true,
                true,
                6,
                12,
            ))
            .child(sidebar_scroll_column(
                self.short_scroll.clone(),
                "test-short-sidebar-node-scroll",
                true,
                false,
                1,
                2,
            ))
    }
}

fn sidebar_scroll_column(
    scroll_handle: ScrollHandle,
    id: &'static str,
    flex_frame: bool,
    constrain_sections: bool,
    project_count: usize,
    chat_count: usize,
) -> AnyElement {
    let projects = div()
        .flex()
        .flex_col()
        .children((0..project_count).map(|_| div().h(px(40.)).flex_none()));
    let mut chat_scope = div()
        .flex_1()
        .flex()
        .flex_col()
        .children((0..chat_count).map(|_| div().h(px(28.)).flex_none()));
    if constrain_sections {
        chat_scope = chat_scope.min_h(rems(28. / 16.));
    }
    let chats_selector = format!("TEST_CHATS_{id}");
    let mut chats = div()
        .debug_selector(move || chats_selector.clone())
        .mt(px(20.))
        .flex_1()
        .flex()
        .flex_col()
        .child(div().h(px(24.)).flex_none())
        .child(chat_scope);
    if constrain_sections {
        chats = chats.min_h(px(0.));
    }
    let scroll = sidebar_scroll_container(id, &scroll_handle)
        .child(projects)
        .child(chats);
    let wrapper = if flex_frame {
        sidebar_scroll_frame().child(scroll)
    } else {
        div().relative().min_h(px(0.)).flex_1().child(scroll)
    };

    div()
        .w(px(240.))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .min_h(px(0.))
                .flex_1()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(wrapper),
        )
        .into_any_element()
}

fn appended_event(signal: &str) -> AppEvent {
    AppEvent {
        name: "event/appended".into(),
        payload: serde_json::json!({ "event": { "type": signal } }),
    }
}

fn menu_labels(entries: &[(UiMenuItem, SidebarMenuAction)]) -> Vec<&str> {
    entries
        .iter()
        .map(|(item, _)| item.label.as_ref())
        .collect()
}

#[test]
fn shortcut_pills_use_the_platform_primary_modifier_alone() {
    let mut modifiers = gpui::Modifiers {
        control: cfg!(any(windows, target_os = "linux")),
        platform: cfg!(target_os = "macos"),
        ..Default::default()
    };
    assert!(command_held_alone(modifiers));
    assert!(!other_modifiers_held(modifiers));
    modifiers.shift = true;
    assert!(!command_held_alone(modifiers));
    assert!(other_modifiers_held(modifiers));
    assert!(!command_held_alone(gpui::Modifiers {
        control: cfg!(target_os = "macos"),
        platform: cfg!(any(windows, target_os = "linux")),
        ..Default::default()
    }));
}

#[test]
fn tab_shortcut_pill_labels_include_platform_primary_modifier() {
    let defaults = keymap::KeymapOverrides::new();
    let unbound: keymap::KeymapOverrides = keymap::tab_selection_entries()
        .map(|entry| (entry.id.to_owned(), None))
        .collect();
    for index in 1..=9 {
        let expected = if cfg!(target_os = "macos") {
            TabShortcutHint::CommandDigit(index)
        } else {
            TabShortcutHint::Text(format!("Ctrl+{index}"))
        };
        assert_eq!(tab_shortcut_hint(index, &defaults), Some(expected));
        assert_eq!(tab_shortcut_hint(index, &unbound), None);
    }
}

struct SidebarContentsRenderTest {
    sidebar: Entity<Sidebar>,
    show_pills: bool,
}

impl Render for SidebarContentsRenderTest {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let show_pills = self.show_pills;
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.sidebar.update(cx, |sidebar, cx| {
                let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
                sidebar.shortcut_pills = if show_pills {
                    logic::ShortcutPillState::Shown
                } else {
                    logic::ShortcutPillState::Idle
                };
                sidebar.refresh_shortcut_rows(&tabs, cx);
                let view = sidebar.active_session_view(cx);
                if view.preset == crate::app_settings::PresetKind::Active {
                    sidebar
                        .render_active_groups(
                            sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx),
                            window,
                            cx,
                        )
                        .into_any_element()
                } else {
                    let rows = sidebar.resolved_sidebar_rows_for_tabs(&tabs, cx);
                    let visible = rows
                        .iter()
                        .map(|row| row.node().id.clone())
                        .collect::<Vec<_>>();
                    div()
                        .w_full()
                        .px_3()
                        .flex()
                        .flex_col()
                        .children(rows.into_iter().map(|row| {
                            let shortcut_index =
                                sidebar.tab_index_by_node.get(&row.node().id).copied();
                            sidebar.render_sidebar_row(
                                row,
                                None,
                                shortcut_index,
                                DropKind::Leaf,
                                None,
                                visible.clone(),
                                cx,
                            )
                        }))
                        .into_any_element()
                }
            }))
    }
}

#[test]
fn tab_shortcut_pills_expand_horizontally_within_sidebar_rows() {
    use runner_core::protocol::status::{AgentStatus, Lifecycle};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let long_title =
        "Very long sidebar row title that must truncate cleanly when the shortcut pill shows";
    for active_only in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (pool, store) = seeded_store(&mut cx, temp.path());
        let conn = pool.get().unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO sessions(id, title, cwd, status, agent_runtime, agent_command)
             VALUES ('chat', '{long_title}', '/tmp/shortcut-pill', 'stopped', 'codex', 'codex');"
        ))
        .unwrap();
        let layout = PaneLayout::single(Some("chat"), &["chat".into()]);
        let tab =
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
        drop(conn);
        store.update(&mut cx, |store, cx| {
            store.refresh_sessions(cx);
            store.refresh_nodes(cx).unwrap();
            store
                .settings
                .sidebar
                .select(crate::app_settings::SidebarSelection::View(
                    if active_only {
                        crate::app_settings::PresetKind::Active
                    } else {
                        crate::app_settings::PresetKind::Projects
                    },
                ));
            store.session_statuses.insert(
                "chat".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Stopped,
                    unread_since: Some(1),
                    ..Default::default()
                },
            );
        });
        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
        let host = cx.add_window(|_, _| SidebarContentsRenderTest {
            sidebar: sidebar.clone(),
            show_pills: false,
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(240.), px(600.)));
        visual.run_until_parked();

        let row_selector: &'static str = Box::leak(
            if active_only {
                format!("SIDEBAR_ROW active-{}", tab.id)
            } else {
                format!("SIDEBAR_ROW sidebar-tab-{}", tab.id)
            }
            .into_boxed_str(),
        );
        let resting_row = visual
            .debug_bounds(row_selector)
            .expect("resting sidebar row should render");

        host.update(&mut visual, |view, _, cx| {
            view.show_pills = true;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();

        let target_index = sidebar
            .read_with(&visual, |sidebar, _| {
                sidebar.tab_index_by_node.get(&tab.id).copied()
            })
            .expect("target tab should have a shortcut index");
        let pill_selector: &'static str =
            Box::leak(format!("SIDEBAR_SHORTCUT_{target_index}").into_boxed_str());
        let pill = visual
            .debug_bounds(pill_selector)
            .expect("shortcut pill should render for target tab");
        let title_selector: &'static str = Box::leak(
            if active_only {
                format!("ACTIVE_TITLE {}", tab.id)
            } else {
                format!("SIDEBAR_ITEM_TITLE:{long_title}")
            }
            .into_boxed_str(),
        );
        let row = visual
            .debug_bounds(row_selector)
            .expect("sidebar row should render");
        let title = visual
            .debug_bounds(title_selector)
            .expect("sidebar row title should render");
        assert!(
            (row.size.height - resting_row.size.height).abs() <= px(0.5),
            "active_only={active_only}: revealing pill must not change row height: before={resting_row:?} after={row:?}"
        );
        assert!(
            (pill.size.height - px(18.)).abs() <= px(1.),
            "active_only={active_only}: pill height should be 18 px: {pill:?}"
        );
        assert!(
            pill.size.width > px(16.),
            "active_only={active_only}: pill should widen for modifier + digit: {pill:?}"
        );
        if cfg!(target_os = "macos") {
            let icon_selector: &'static str =
                Box::leak(format!("SIDEBAR_SHORTCUT_ICON_{target_index}").into_boxed_str());
            let icon = visual
                .debug_bounds(icon_selector)
                .expect("macOS shortcut pill should render command icon");
            assert!(
                (icon.size.width - px(9.)).abs() <= px(0.5)
                    && (icon.size.height - px(9.)).abs() <= px(0.5),
                "active_only={active_only}: command icon should be 9x9 px: {icon:?}"
            );
            assert!(
                icon.left() >= pill.left()
                    && icon.right() <= pill.right()
                    && icon.top() >= pill.top()
                    && icon.bottom() <= pill.bottom(),
                "active_only={active_only}: command icon must sit inside pill: icon={icon:?} pill={pill:?}"
            );
        }
        assert!(
            pill.left() >= row.left()
                && pill.right() <= row.right()
                && pill.top() >= row.top()
                && pill.bottom() <= row.bottom(),
            "active_only={active_only}: pill must sit inside its own row: pill={pill:?} row={row:?}"
        );
        assert!(
            title.right() <= pill.left(),
            "active_only={active_only}: truncated title must not overlap pill: title={title:?} pill={pill:?}"
        );

        // Unbinding the tab-selection group suppresses shortcut pills across
        // tab, mission, and active rows and keeps normal trailing indicators.
        store.update(&mut visual, |store, cx| {
            for entry in keymap::tab_selection_entries() {
                store
                    .settings
                    .keymap_overrides
                    .insert(entry.id.into(), None);
            }
            cx.notify();
        });
        host.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.run_until_parked();
        for index in 1..=9 {
            let selector: &'static str =
                Box::leak(format!("SIDEBAR_SHORTCUT_{index}").into_boxed_str());
            assert!(
                visual.debug_bounds(selector).is_none(),
                "active_only={active_only}: unbound group must hide {selector}"
            );
        }
        let unread_dot = visual
            .debug_bounds("STATUS_ROLLUP_UNREAD_DOT")
            .expect("normal trailing status should show when shortcuts are unbound");
        let row = visual
            .debug_bounds(row_selector)
            .expect("sidebar row should still render when shortcuts are unbound");
        assert!(
            unread_dot.top() >= row.top() && unread_dot.bottom() <= row.bottom(),
            "active_only={active_only}: unread dot should belong to target row: dot={unread_dot:?} row={row:?}"
        );

        // Inline rename rows in Projects must also honor the unbound group.
        if !active_only {
            host.update(&mut visual, |_, window, cx| {
                sidebar.update(cx, |sidebar, cx| {
                    sidebar.begin_sidebar_rename(
                        SidebarRenameTarget::Tab {
                            node_id: tab.id.clone(),
                            original: long_title.into(),
                            session_id: Some("chat".into()),
                        },
                        long_title.into(),
                        "Chat name".into(),
                        window,
                        cx,
                    );
                });
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            assert!(
                visual.debug_bounds(pill_selector).is_none(),
                "unbound group must hide shortcut pill on inline-rename row"
            );

            store.update(&mut visual, |store, cx| {
                store.settings.keymap_overrides.clear();
                cx.notify();
            });
            host.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
            visual.run_until_parked();
            let rename_pill = visual
                .debug_bounds(pill_selector)
                .expect("re-enabled group should show shortcut pill on inline-rename row");
            let rename_row_selector: &'static str =
                Box::leak(format!("SIDEBAR_ROW sidebar-rename-{}", tab.id).into_boxed_str());
            let rename_row = visual
                .debug_bounds(rename_row_selector)
                .expect("inline-rename row should render");
            assert!(
                rename_pill.left() >= rename_row.left()
                    && rename_pill.right() <= rename_row.right()
                    && rename_pill.top() >= rename_row.top()
                    && rename_pill.bottom() <= rename_row.bottom(),
                "inline-rename pill must sit inside its row: pill={rename_pill:?} row={rename_row:?}"
            );
        }
    }
}

#[test]
fn project_menu_has_edit_and_delete_with_optional_path_header() {
    let bound = project_menu_entries(
        crate::surfaces::front_page::model::ProjectDisplay {
            id: "project-1".into(),
            name: "Runner".into(),
            cwd: Some("/Users/me/repos/runner".into()),
        },
        Some("/Users/me"),
    );
    assert_eq!(bound.len(), 3);
    assert!(bound[0].0.is_header());
    assert_eq!(bound[0].0.label.as_ref(), "~/repos/runner");
    assert_eq!(
        bound[0].0.tooltip.as_deref(),
        Some("/Users/me/repos/runner")
    );
    assert_eq!(bound[1].0.label.as_ref(), "Edit project");
    assert!(bound[1].0.separator_before);
    assert_eq!(bound[2].0.label.as_ref(), "Delete project");
    assert!(bound[2].0.separator_before);

    let unbound = project_menu_entries(
        crate::surfaces::front_page::model::ProjectDisplay {
            id: "project-2".into(),
            name: "Research".into(),
            cwd: None,
        },
        Some("/Users/me"),
    );
    assert_eq!(menu_labels(&unbound), ["Edit project", "Delete project"]);
    assert!(!unbound[0].0.is_header());
    assert!(!unbound[0].0.separator_before);
    assert!(unbound[1].0.separator_before);
}

#[test]
fn tab_and_mission_menus_have_the_trimmed_item_lists() {
    let separated = |entries: &[(UiMenuItem, SidebarMenuAction)]| {
        entries
            .iter()
            .map(|(item, _)| item.separator_before)
            .collect::<Vec<_>>()
    };
    let split_entries = tab_menu_entries(
        "tab-1",
        false,
        true,
        true,
        "My tab".into(),
        None,
        true,
        None,
        false,
        vec!["session-1".into(), "session-2".into()],
        vec!["session-1".into(), "session-2".into()],
        None,
        &keymap::KeymapOverrides::new(),
    );
    assert_eq!(
        menu_labels(&split_entries),
        ["Rename tab…", "Pin", "Archive all"]
    );
    assert_eq!(separated(&split_entries), [false, false, true]);
    assert!(split_entries[2].0.destructive);
    assert!(split_entries[2].0.shortcut.is_none());
    assert_eq!(
        split_entries
            .iter()
            .map(|(_, action)| action.clone())
            .collect::<Vec<_>>(),
        [
            SidebarMenuAction::Rename(SidebarRenameTarget::Tab {
                node_id: "tab-1".into(),
                original: "My tab".into(),
                session_id: None,
            }),
            SidebarMenuAction::TogglePin {
                node_id: "tab-1".into(),
                pinned: false,
            },
            SidebarMenuAction::ArchiveTab {
                tab_id: "tab-1".into(),
                session_ids: vec!["session-1".into(), "session-2".into()],
            },
        ]
    );

    let pinned_chat_entries = tab_menu_entries(
        "tab-1",
        true,
        true,
        false,
        "Chat".into(),
        Some("chat".into()),
        false,
        None,
        false,
        vec!["chat".into()],
        vec!["chat".into()],
        None,
        &keymap::KeymapOverrides::new(),
    );
    assert_eq!(
        menu_labels(&pinned_chat_entries),
        ["Rename…", "Unpin", "Archive"]
    );
    assert_eq!(
        pinned_chat_entries[1].1,
        SidebarMenuAction::TogglePin {
            node_id: "tab-1".into(),
            pinned: true,
        }
    );

    let mixed_entries = tab_menu_entries(
        "tab-1",
        false,
        true,
        true,
        "Mixed tab".into(),
        None,
        true,
        None,
        false,
        vec!["chat-1".into()],
        vec!["chat-1".into(), "shell-1".into()],
        None,
        &keymap::KeymapOverrides::new(),
    );
    assert_eq!(
        mixed_entries[2].1,
        SidebarMenuAction::ArchiveTab {
            tab_id: "tab-1".into(),
            session_ids: vec!["chat-1".into(), "shell-1".into()],
        }
    );

    let terminal_only_entries = tab_menu_entries(
        "tab-1",
        false,
        true,
        false,
        "Terminal".into(),
        Some("shell-1".into()),
        false,
        None,
        false,
        Vec::new(),
        vec!["shell-1".into()],
        Some("shell-1".into()),
        &keymap::KeymapOverrides::new(),
    );
    assert_eq!(
        menu_labels(&terminal_only_entries),
        ["Rename…", "Pin", "Close terminal"]
    );
    assert_eq!(separated(&terminal_only_entries), [false, false, true]);
    assert_eq!(
        terminal_only_entries[0].1,
        SidebarMenuAction::Rename(SidebarRenameTarget::Tab {
            node_id: "tab-1".into(),
            original: "Terminal".into(),
            session_id: Some("shell-1".into()),
        })
    );
    assert!(terminal_only_entries[2].0.destructive);
    assert_eq!(
        terminal_only_entries[2].0.shortcut.as_deref(),
        Some(keymap::fixed_shortcut("cmd-w").as_str())
    );
    assert_eq!(
        terminal_only_entries[2].1,
        SidebarMenuAction::CloseTerminalTab {
            tab_id: "tab-1".into(),
            session_id: "shell-1".into(),
        }
    );
    for (runtime, path) in [
        (Some("shell"), "square-terminal.svg"),
        (Some("claude-code"), "claude.svg"),
        (Some("codex"), "openai.svg"),
        (Some("trae"), "trae.svg"),
        (Some("copilot"), "copilot.svg"),
        (Some("pi"), "pi.svg"),
        (Some("antigravity"), "antigravity-icon.png"),
        (Some("unknown"), "message-square.svg"),
        (None, "message-square.svg"),
    ] {
        let plain = runtime.map(|runtime| ChatIdentity {
            runtime: runtime.into(),
            role_handle: None,
        });
        let role = ChatIdentity {
            runtime: runtime.unwrap_or_default().into(),
            role_handle: Some("architect".into()),
        };
        assert_eq!(
            sidebar_tab_icon(1, plain.as_ref(), false).asset_path(),
            path
        );
        assert_eq!(
            sidebar_tab_icon(1, Some(&role), false).role_avatar_seed(),
            Some("architect")
        );
        assert_eq!(sidebar_tab_icon(1, Some(&role), true).asset_path(), path);
        for panes in [2, 3, 4] {
            assert_eq!(
                sidebar_tab_icon(panes, plain.as_ref(), false).asset_path(),
                "columns-2.svg"
            );
            assert_eq!(
                sidebar_tab_icon(panes, Some(&role), false).asset_path(),
                "columns-2.svg"
            );
            assert_eq!(
                sidebar_tab_icon(panes, Some(&role), true).asset_path(),
                "columns-2.svg"
            );
            assert_eq!(
                sidebar_tab_icon(panes, None, true).asset_path(),
                "columns-2.svg"
            );
        }
    }

    let mission_entries = mission_menu_entries(
        "mission-node-1",
        false,
        true,
        "mission-1",
        "My mission".into(),
        None,
    );
    assert_eq!(
        menu_labels(&mission_entries),
        ["Pin", "Rename", "Link to chat", "Archive"]
    );
    assert!(mission_entries[3].0.destructive);
    assert_eq!(
        mission_entries
            .iter()
            .map(|(_, action)| action.clone())
            .collect::<Vec<_>>(),
        [
            SidebarMenuAction::TogglePin {
                node_id: "mission-node-1".into(),
                pinned: false,
            },
            SidebarMenuAction::Rename(SidebarRenameTarget::Mission {
                mission_id: "mission-1".into(),
                original: "My mission".into(),
            }),
            SidebarMenuAction::LinkToChat("mission-1".into()),
            SidebarMenuAction::ArchiveMission("mission-1".into()),
        ]
    );
    let linked = runner_core::protocol::LinkedChat {
        session_id: "chat-1".into(),
        title: "Frontman".into(),
        archived: false,
        reports: true,
    };
    let linked_entries = mission_menu_entries(
        "mission-node-1",
        false,
        true,
        "mission-1",
        "My mission".into(),
        Some(&linked),
    );
    assert_eq!(
        menu_labels(&linked_entries),
        [
            "Pin",
            "Rename",
            "Link to chat",
            "Unlink from Frontman",
            "Archive"
        ],
        "a linked mission keeps Link to chat, with Unlink right below it"
    );
    assert_eq!(
        linked_entries[3].1,
        SidebarMenuAction::UnlinkMission("mission-1".into())
    );

    let grouped_mission_entries = mission_menu_entries(
        "mission-node-1",
        true,
        false,
        "mission-1",
        "My mission".into(),
        Some(&linked),
    );
    assert_eq!(
        menu_labels(&grouped_mission_entries),
        ["Rename", "Link to chat", "Unlink from Frontman", "Archive"],
        "grouped role chat linked missions hide Pin/Unpin while keeping Unlink"
    );
    assert!(grouped_mission_entries
        .iter()
        .all(|(_, action)| !matches!(action, SidebarMenuAction::TogglePin { .. })));
}

#[test]
fn mixed_tab_archive_plan_and_confirmation_copy_are_explicit() {
    let sessions = [
        direct_session("shell-1", "shell", SessionStatus::Running),
        direct_session("shell-2", "shell", SessionStatus::Stopped),
        direct_session("active-chat", "codex", SessionStatus::Running),
        direct_session("idle-chat", "claude", SessionStatus::Stopped),
    ];
    let session_ids = vec!["shell-1".into(), "active-chat".into(), "idle-chat".into()];

    assert_eq!(
        archive_session_plan(&session_ids, &sessions, Some("active-chat")),
        [
            (
                "idle-chat".into(),
                ArchiveSessionOperation::ArchiveChat { running: false },
            ),
            (
                "active-chat".into(),
                ArchiveSessionOperation::ArchiveChat { running: true },
            ),
            ("shell-1".into(), ArchiveSessionOperation::CloseTerminal,),
        ]
    );
    assert_eq!(
        archive_all_confirmation_body(
            &["active-chat".into(), "shell-1".into()],
            &sessions,
        ).map(|body| body.resolve().to_string()),
        Some("This archives 1 chat and permanently closes 1 terminal. Archived chats can be restored from Settings → Archived; closed terminals cannot.".into()),
    );
    assert_eq!(
        archive_all_confirmation_body(
            &[
                "active-chat".into(),
                "idle-chat".into(),
                "shell-1".into(),
                "shell-2".into(),
            ],
            &sessions,
        ).map(|body| body.resolve().to_string()),
        Some("This archives 2 chats and permanently closes 2 terminals. Archived chats can be restored from Settings → Archived; closed terminals cannot.".into()),
    );
    assert_eq!(
        archive_all_confirmation_body(&["shell-1".into()], &sessions)
            .map(|body| body.resolve().to_string()),
        Some("This permanently closes 1 terminal. Closed terminals cannot be restored.".into()),
    );
    assert_eq!(
        archive_all_confirmation_body(&["active-chat".into(), "idle-chat".into()], &sessions,),
        None,
    );
}

#[test]
fn archiving_every_chat_in_a_tab_also_closes_its_drawer_shells() {
    let mut single = PaneLayout::single(Some("chat"), &["chat".into()]);
    single.add_drawer_shell("shell-1".into());
    single.add_drawer_shell("shell-2".into());
    assert_eq!(
        archive_targets_for_chats(vec!["chat".into()], &[single]),
        ["chat", "shell-1", "shell-2"]
    );

    let mut split = two_pane_layout("chat-1", "chat-2");
    split.add_drawer_shell("shell".into());
    assert_eq!(
        archive_targets_for_chats(vec!["chat-1".into()], &[split.clone()]),
        ["chat-1"]
    );
    assert_eq!(
        archive_targets_for_chats(vec!["chat-1".into(), "chat-2".into()], &[split],),
        ["chat-1", "chat-2", "shell"]
    );
}

fn two_pane_layout(first: &str, second: &str) -> PaneLayout {
    let mut layout = PaneLayout::single(Some(first), &[first.to_owned()]);
    let pane = layout.split("p1", SplitOrientation::Row).unwrap();
    layout.assign_session(&pane, second).unwrap();
    layout
}

fn pending_pane_close(tab_id: &str, pane_id: &str) -> PendingPaneClose {
    PendingPaneClose {
        tab_id: tab_id.into(),
        pane_id: pane_id.into(),
    }
}

#[test]
fn pane_close_after_archive_finds_the_emptied_leaf_by_tab_id() {
    let mut front = PaneLayout::single(Some("chat-0"), &["chat-0".into()]);
    front.id = "front".into();
    let mut split = two_pane_layout("chat-1", "chat-2");
    split.id = "split".into();
    let mut tabs = vec![front, split];
    assert!(pane_close_after_archive(&tabs, &pending_pane_close("split", "p1")).is_none());

    tabs[1].remove_session("chat-1");
    assert_eq!(
        pane_close_after_archive(&tabs, &pending_pane_close("split", "p1"))
            .map(|layout| layout.id.as_str()),
        Some("split")
    );
    assert!(pane_close_after_archive(&tabs, &pending_pane_close("split", "p3")).is_none());
    assert!(pane_close_after_archive(&tabs, &pending_pane_close("split", "p9")).is_none());
    assert!(pane_close_after_archive(&tabs, &pending_pane_close("gone", "p1")).is_none());

    let mut single = PaneLayout::single(None, &[]);
    single.id = "single".into();
    assert!(pane_close_after_archive(&[single], &pending_pane_close("single", "p1")).is_none());
}

#[test]
fn pending_pane_closes_are_consumed_only_by_the_archive_that_attempted_them() {
    let mut panes = crate::surfaces::panes::PaneState::default();
    panes.track_pending_close("a".to_owned(), pending_pane_close("tab", "p1"));
    panes.track_pending_close("b".to_owned(), pending_pane_close("tab", "p2"));

    let closes = panes.take_pending_closes(&["b".into()], &["b".into()]);
    assert_eq!(closes, [pending_pane_close("tab", "p2")]);
    assert!(panes.has_pending_close("a"));

    assert!(panes
        .take_pending_closes(&["c".into()], &["c".into()])
        .is_empty());
    assert!(panes.has_pending_close("a"));

    assert!(panes.take_pending_closes(&["a".into()], &[]).is_empty());
    assert!(panes.pending_closes.is_empty());
}

#[test]
fn overlapping_pane_closes_collapse_a_three_way_split_one_leaf_at_a_time() {
    let mut layout = two_pane_layout("a", "b");
    let third = layout.split("p3", SplitOrientation::Row).unwrap();
    layout.assign_session(&third, "c").unwrap();
    layout.id = "tab".into();
    let mut tabs = vec![layout];
    let mut panes = crate::surfaces::panes::PaneState::default();
    panes.track_pending_close("a".to_owned(), pending_pane_close("tab", "p1"));
    panes.track_pending_close("b".to_owned(), pending_pane_close("tab", "p3"));

    tabs[0].remove_session("b");
    for close in panes.take_pending_closes(&["b".into()], &["b".into()]) {
        assert_eq!(
            pane_close_after_archive(&tabs, &close).map(|layout| layout.id.as_str()),
            Some("tab")
        );
        assert!(tabs[0].close_pane(&close.pane_id));
    }
    assert_eq!(tabs[0].session_ids(), ["a", "c"]);
    assert_eq!(tabs[0].root.leaves().len(), 2);

    tabs[0].remove_session("a");
    for close in panes.take_pending_closes(&["a".into()], &["a".into()]) {
        assert!(pane_close_after_archive(&tabs, &close).is_some());
        assert!(tabs[0].close_pane(&close.pane_id));
    }
    assert_eq!(tabs[0].session_ids(), ["c"]);
    assert!(matches!(tabs[0].root, PaneNode::Leaf(_)));
    assert!(panes.pending_closes.is_empty());
}

#[test]
fn sidebar_fork_menu_target_exposes_enabled_and_disabled_single_chats() {
    let layout = PaneLayout::single(Some("chat"), &["chat".into()]);
    let mut codex = direct_session("chat", "codex", SessionStatus::Running);
    codex.forkable = true;
    codex.agent_session_key = Some("key".into());
    let members = vec![codex];
    let target = sidebar_fork_menu_target(&layout, &members).expect("fork target");
    assert_eq!(target.session_id, "chat");
    assert!(!target.disabled);
    assert_eq!(target.reason, None);

    let entries = tab_menu_entries(
        "tab-1",
        false,
        true,
        false,
        "Codex".into(),
        None,
        false,
        Some(target.clone()),
        false,
        vec!["chat".into()],
        vec!["chat".into()],
        None,
        &keymap::KeymapOverrides::new(),
    );
    assert_eq!(
        menu_labels(&entries),
        ["Rename…", "Fork chat", "Pin", "Archive"]
    );
    assert_eq!(
        entries
            .iter()
            .map(|(item, _)| item.separator_before)
            .collect::<Vec<_>>(),
        [false, false, false, true]
    );
    assert!(!entries[1].0.disabled);
    assert_eq!(entries[1].1, SidebarMenuAction::ForkChat("chat".into()));
    assert!(entries[..3].iter().all(|(item, _)| item.shortcut.is_none()));
    assert_eq!(
        entries[3].0.shortcut.as_deref(),
        Some(keymap::fixed_shortcut("cmd-w").as_str())
    );

    let busy_entries = tab_menu_entries(
        "tab-1",
        false,
        true,
        false,
        "Codex".into(),
        None,
        false,
        Some(target),
        true,
        vec!["chat".into()],
        vec!["chat".into()],
        None,
        &keymap::KeymapOverrides::from([("close-pane".into(), None)]),
    );
    assert!(busy_entries[1].0.disabled);
    assert!(busy_entries[3].0.shortcut.is_none());

    let mut waiting = direct_session("chat", "codex", SessionStatus::Running);
    waiting.native_fork = true;
    let waiting_members = vec![waiting];
    let waiting_target = sidebar_fork_menu_target(&layout, &waiting_members).unwrap();
    assert!(waiting_target.disabled);
    assert_eq!(waiting_target.reason, Some("No session key captured yet"));
    let waiting_entries = tab_menu_entries(
        "tab-1",
        false,
        true,
        false,
        "Waiting".into(),
        None,
        false,
        Some(waiting_target),
        false,
        vec!["chat".into()],
        vec!["chat".into()],
        None,
        &keymap::KeymapOverrides::new(),
    );
    assert!(waiting_entries[1].0.disabled);
    assert_eq!(waiting_entries[1].0.description, None);
    assert_eq!(
        waiting_entries[1].0.tooltip.clone(),
        Some("No session key captured yet".into())
    );

    let mut trae = direct_session("chat", "trae", SessionStatus::Running);
    trae.native_fork = true;
    trae.forkable = true;
    trae.agent_session_key = Some("019fa1b9-a133-7841-b4dd-730d376ab1d1".into());
    let trae_members = vec![trae];
    let trae_target = sidebar_fork_menu_target(&layout, &trae_members).unwrap();
    assert!(!trae_target.disabled);
    assert_eq!(trae_target.reason, None);

    let copilot_members = vec![direct_session("chat", "copilot", SessionStatus::Running)];
    let copilot_target = sidebar_fork_menu_target(&layout, &copilot_members).unwrap();
    assert!(copilot_target.disabled);
    assert_eq!(copilot_target.reason, None);
    let copilot_entries = tab_menu_entries(
        "tab-1",
        false,
        true,
        false,
        "Copilot".into(),
        None,
        false,
        Some(copilot_target),
        false,
        vec!["chat".into()],
        vec!["chat".into()],
        None,
        &keymap::KeymapOverrides::new(),
    );
    assert!(copilot_entries[1].0.disabled);
    assert_eq!(copilot_entries[1].0.tooltip, None);

    for runtime in ["copilot", "antigravity"] {
        let members = vec![direct_session("chat", runtime, SessionStatus::Running)];
        let target = sidebar_fork_menu_target(&layout, &members).unwrap();
        assert!(target.disabled, "{runtime}");
        assert_eq!(target.reason, None, "{runtime}");
    }

    let shell_members = vec![direct_session("chat", "shell", SessionStatus::Running)];
    assert!(sidebar_fork_menu_target(&layout, &shell_members).is_none());

    let mut grouped = PaneLayout::single(Some("chat"), &["chat".into()]);
    grouped.split("p1", SplitOrientation::Row).unwrap();
    assert!(sidebar_fork_menu_target(&grouped, &members).is_none());
}

#[test]
fn mission_refresh_filters_appended_signals() {
    for signal in [
        "mission_start",
        "mission_stopped",
        "mission_reopened",
        "ask",
        "respond",
        "session_status",
    ] {
        assert_eq!(
            StoreRefreshKind::for_event(&appended_event(signal)),
            Some(StoreRefreshKind::Missions)
        );
    }
    assert_eq!(
        StoreRefreshKind::for_event(&appended_event("inbox_read")),
        None
    );
    assert_eq!(
        StoreRefreshKind::for_event(&AppEvent {
            name: "event/appended".into(),
            payload: serde_json::json!({ "event": { "kind": "message" } }),
        }),
        None
    );
}

#[test]
fn chat_tab_selection_only_appears_on_the_chat_route() {
    assert!(chat_tab_row_active(&AppRoute::Chat, Some("tab-1"), "tab-1"));
    assert!(!chat_tab_row_active(
        &AppRoute::Chat,
        Some("tab-2"),
        "tab-1"
    ));
    assert!(!chat_tab_row_active(
        &AppRoute::Mission("mission-1".into()),
        Some("tab-1"),
        "tab-1"
    ));
    assert!(!chat_tab_row_active(
        &AppRoute::Settings,
        Some("tab-1"),
        "tab-1"
    ));
}

#[test]
fn shell_sessions_default_to_the_shell_command_name() {
    assert_eq!(
        default_session_label_parts("shell", "/bin/zsh", None, "Shell"),
        "zsh"
    );
    assert_eq!(
        default_session_label_parts("shell", "fish", None, "Shell"),
        "fish"
    );
    assert_eq!(
        default_session_label_parts("codex", "codex", Some("coder"), "Codex"),
        "@coder"
    );
}

#[test]
fn sidebar_icons_use_text_opacity_for_liveness_and_provider_tints_only_while_live() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let generic = ChatIcon::generic("message-square.svg");
        assert_eq!(sidebar_icon_color(&generic, true), theme::text());
        assert_eq!(
            sidebar_icon_color(&generic, false),
            theme::with_alpha(theme::text(), 0.45)
        );

        for accented in [
            ChatIcon::mission(),
            ChatIcon::split(),
            ChatIcon::for_runtime("shell"),
        ] {
            assert_eq!(sidebar_icon_color(&accented, true), theme::accent());
            assert_eq!(
                sidebar_icon_color(&accented, false),
                theme::with_alpha(theme::text(), 0.45)
            );
        }

        let provider = ChatIcon::for_runtime("claude-code");
        let tint = gpui::rgb(0xd97757).into();
        assert_eq!(sidebar_icon_color(&provider, true), tint);
        assert_eq!(
            sidebar_icon_color(&provider, false),
            theme::with_alpha(theme::text(), 0.45)
        );
    }
}

#[test]
fn project_header_icon_follows_expansion_state() {
    assert_eq!(project_header_icon(true).asset_path(), "folder.svg");
    assert_eq!(project_header_icon(false).asset_path(), "folder-open.svg");
}

#[test]
fn sidebar_scroll_layout_reports_overflow_and_fills_short_lists() {
    let mut cx = TestAppContext::single();
    let scroll = ScrollHandle::new();
    let test_scroll = scroll.clone();
    let block_wrapper_scroll = ScrollHandle::new();
    let test_block_wrapper_scroll = block_wrapper_scroll.clone();
    let constrained_section_scroll = ScrollHandle::new();
    let test_constrained_section_scroll = constrained_section_scroll.clone();
    let short_scroll = ScrollHandle::new();
    let test_short_scroll = short_scroll.clone();
    let window = cx.add_window(move |_, _| SidebarScrollLayoutTest {
        scroll: test_scroll,
        block_wrapper_scroll: test_block_wrapper_scroll,
        constrained_section_scroll: test_constrained_section_scroll,
        short_scroll: test_short_scroll,
    });
    cx.run_until_parked();
    let mut window = VisualTestContext::from_window(window.into(), &cx);
    window.simulate_resize(size(px(960.), px(160.)));
    window.run_until_parked();

    let viewport = f32::from(scroll.bounds().size.height);
    let max_offset = f32::from(scroll.max_offset().y);
    let block_wrapper_viewport = f32::from(block_wrapper_scroll.bounds().size.height);
    let block_wrapper_max_offset = f32::from(block_wrapper_scroll.max_offset().y);
    let constrained_section_max_offset = f32::from(constrained_section_scroll.max_offset().y);
    let constrained_chats_height = f32::from(
        window
            .debug_bounds("TEST_CHATS_test-constrained-section-sidebar-node-scroll")
            .unwrap()
            .size
            .height,
    );
    let short_chats_height = f32::from(
        window
            .debug_bounds("TEST_CHATS_test-short-sidebar-node-scroll")
            .unwrap()
            .size
            .height,
    );
    assert_eq!(viewport, 160.);
    assert_eq!(max_offset, 460.);
    assert_eq!(block_wrapper_viewport, 620.);
    assert_eq!(block_wrapper_max_offset, 0.);
    assert_eq!(constrained_section_max_offset, 100.);
    assert_eq!(constrained_chats_height, 0.);
    assert_eq!(short_chats_height, 100.);
}

#[cfg(debug_assertions)]
#[test]
fn empty_tab_rename_source_changes_language_while_named_tabs_stay_literal() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        let mut layout = PaneLayout::single(None, &[]);
        let source = super::elements::tab_label_source(&layout, &[] as &[SessionDisplay], |_| None);
        layout.name = Some("Empty tab {name}".into());
        let literal =
            super::elements::tab_label_source(&layout, &[] as &[SessionDisplay], |_| None);
        assert_eq!(source.resolve(), "Empty tab");
        crate::i18n::set_active_locale(crate::i18n::Locale::SimplifiedChinese);
        assert_eq!(source.resolve(), "空标签页");
        assert_eq!(literal.resolve(), "Empty tab {name}");
        crate::i18n::set_active_locale(crate::i18n::Locale::English);
        assert_eq!(source.resolve(), "Empty tab");
    });
}

fn active_row_names(rows: &[super::active::ActiveSidebarRow], nodes: &[NodeRow]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            let id = row.shortcut_row(nodes).node_id;
            nodes
                .iter()
                .find(|node| node.id == id)
                .and_then(|node| node.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or(id)
        })
        .collect()
}

#[test]
fn active_projection_orders_tabs_and_rolls_up_missions_without_drawers() {
    use super::active::ActiveGroup;
    use runner_core::protocol::status::{
        Activity, AgentStatus, HumanInteraction, Lifecycle, ObservationSource, WaitReason,
    };
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let conn = pool.get().unwrap();
    let mut split = two_pane_layout("working-old", "terminal");
    split.add_drawer_shell("drawer".into());
    let split_node =
        runner_daemon::repo::node::create_tab(&conn, None, "Mixed", 0, &split.serialize().unwrap())
            .unwrap();
    for (index, id) in [
        "error",
        "wait",
        "working-new",
        "unread",
        "idle",
        "unavailable",
        "member",
        "working-tie",
    ]
    .iter()
    .enumerate()
    {
        let layout = PaneLayout::single(Some(id), &[(*id).into()]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            id,
            index as i64 + 1,
            &layout.serialize().unwrap(),
        )
        .unwrap();
    }
    for (name, created_at) in [
        ("idle", "2026-10-01T00:00:00Z"),
        ("Mixed", "2026-10-01T00:00:01+00:00"),
        ("unread", "2026-10-01T00:00:01.5+00:00"),
        ("error", "2026-10-01T00:00:02Z"),
        ("working-new", "2026-10-01T00:00:03Z"),
        ("working-tie", "2026-10-01T00:00:03Z"),
        ("wait", "2026-10-01T00:00:04Z"),
        ("unavailable", "2026-10-01T00:00:05Z"),
    ] {
        conn.execute(
            "UPDATE nodes SET created_at = ?2 WHERE name = ?1",
            [name, created_at],
        )
        .unwrap();
    }
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_nodes(cx).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        let working = AgentStatus {
            lifecycle: Lifecycle::Running,
            observation: runner_core::protocol::status::AgentObservation {
                activity: Activity::Working,
                source: ObservationSource::Hook,
                ..Default::default()
            },
            ..Default::default()
        };
        store.sessions = [
            "working-old",
            "terminal",
            "drawer",
            "error",
            "wait",
            "working-new",
            "unread",
            "idle",
            "unavailable",
            "member",
            "working-tie",
        ]
        .into_iter()
        .map(|id| {
            direct_session(
                id,
                if matches!(id, "terminal" | "drawer") {
                    "shell"
                } else {
                    "codex"
                },
                SessionStatus::Running,
            )
        })
        .collect();
        store.session_statuses = store
            .sessions
            .iter()
            .map(|session| (session.session_id.clone(), working.clone()))
            .collect();
        store.session_statuses.get_mut("error").unwrap().error_since = Some(1);
        store
            .session_statuses
            .get_mut("wait")
            .unwrap()
            .observation
            .interactions
            .push(HumanInteraction {
                id: "ask".into(),
                reason: WaitReason::Approval,
                owners: vec![],
                since: 2,
            });
        let unread = store.session_statuses.get_mut("unread").unwrap();
        unread.lifecycle = Lifecycle::Stopped;
        unread.unread_since = Some(4);
        store
            .session_statuses
            .get_mut("idle")
            .unwrap()
            .observation
            .activity = Activity::Ready;
        store
            .session_statuses
            .get_mut("unavailable")
            .unwrap()
            .observation
            .activity = Activity::Unavailable;
        store
            .session_activity
            .insert("terminal".into(), SessionActivityState::Busy);
        store
            .session_activity
            .insert("drawer".into(), SessionActivityState::Busy);
        store.missions[0].session_statuses = vec![("member".into(), working)];
        // An older daemon's summary: the rollup comes from the members.
        store.missions[0].phase = None;
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let mut tabs = cx.update(|cx| TabSet::from_rows(&store.read(cx).nodes));
    let order = sidebar.update(&mut cx, |sidebar, cx| {
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        let nodes = &store.read(cx).nodes;
        let shortcuts = rows
            .iter()
            .map(|row| row.shortcut_row(nodes))
            .collect::<Vec<_>>();
        let tab_id = |name: &str| {
            nodes
                .iter()
                .find(|node| node.name.as_deref() == Some(name))
                .unwrap()
                .id
                .clone()
        };
        let mut tied = ["working-new", "working-tie"];
        tied.sort_by_key(|name| tab_id(name));
        let mission = nodes
            .iter()
            .find(|node| node.node_type == NodeType::Mission)
            .unwrap()
            .id
            .clone();
        assert_eq!(
            active_row_names(&rows, nodes),
            [
                "idle",
                "Mixed",
                "unread",
                "error",
                tied[0],
                tied[1],
                "wait",
                "unavailable",
                mission.as_str(),
            ]
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.group() == ActiveGroup::Sessions)
                .count(),
            8,
            "all tabs (chats, splits and terminals) share the Sessions heading"
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.group() == ActiveGroup::Missions)
                .count(),
            1,
            "standalone missions sit under the Missions heading"
        );
        assert_eq!(
            shortcuts[1].target,
            SidebarActivationTarget::Tab {
                tab_id: split_node.id.clone(),
                session_id: "working-old".into()
            }
        );
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert_eq!(
            sidebar
                .numbered_shortcut_rows
                .iter()
                .map(|row| (&row.node_id, &row.target))
                .collect::<Vec<_>>(),
            shortcuts
                .iter()
                .take(9)
                .map(|row| (&row.node_id, &row.target))
                .collect::<Vec<_>>()
        );
        tabs.activate(&split_node.id);
        tabs.active_mut().unwrap().focus_session("terminal");
        shortcuts
            .into_iter()
            .map(|row| row.node_id)
            .collect::<Vec<_>>()
    });
    store.update(&mut cx, |store, _| {
        store.session_statuses.get_mut("error").unwrap().error_since = None;
        store.session_statuses.get_mut("idle").unwrap().error_since = Some(5);
        store
            .session_statuses
            .get_mut("wait")
            .unwrap()
            .observation
            .interactions
            .clear();
        store
            .session_statuses
            .get_mut("unavailable")
            .unwrap()
            .unread_since = Some(6);
        store
            .sessions
            .iter_mut()
            .find(|session| session.session_id == "unread")
            .unwrap()
            .started_at = Some(chrono::Utc::now());
        store
            .session_activity
            .insert("working-old".into(), SessionActivityState::Busy);
    });
    sidebar.update(&mut cx, |sidebar, cx| {
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        let nodes = &store.read(cx).nodes;
        assert_eq!(
            rows.iter()
                .map(|row| row.shortcut_row(nodes).node_id)
                .collect::<Vec<_>>(),
            order
        );
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert_eq!(
            sidebar
                .numbered_shortcut_rows
                .iter()
                .map(|row| &row.node_id)
                .collect::<Vec<_>>(),
            order.iter().take(9).collect::<Vec<_>>()
        );
    });
    store.update(&mut cx, |store, _| {
        for status in store.session_statuses.values_mut() {
            status.observation.activity = Activity::Idle;
            status.observation.interactions.clear();
            status.error_since = None;
            status.unread_since = None;
        }
        for session in &mut store.sessions {
            if session.session_id != "terminal" {
                session.status = SessionStatus::Stopped;
            }
        }
        for status in store.session_statuses.values_mut() {
            status.lifecycle = Lifecycle::Stopped;
        }
        store.session_activity.clear();
        store.missions[0].session_statuses.clear();
    });
    sidebar.update(&mut cx, |sidebar, cx| {
        let nodes = &store.read(cx).nodes;
        let retained = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(active_row_names(&retained, nodes), ["Mixed"]);
        assert_eq!(
            retained[0].shortcut_row(nodes).target,
            SidebarActivationTarget::Tab {
                tab_id: split_node.id.clone(),
                session_id: "terminal".into()
            }
        );
        tabs.active_mut().unwrap().focus_session("working-old");
        let switched = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(active_row_names(&switched, nodes), ["Mixed"]);
        assert_eq!(
            switched[0].shortcut_row(nodes).target,
            SidebarActivationTarget::Tab {
                tab_id: split_node.id.clone(),
                session_id: "working-old".into()
            }
        );
        assert_eq!(
            store
                .read(cx)
                .nodes
                .iter()
                .find(|node| node.id == split_node.id)
                .unwrap()
                .name
                .as_deref(),
            Some("Mixed")
        );
    });
}

#[test]
fn active_includes_live_idle_chats_and_missions_and_removes_stopped_selection() {
    use super::active::ActiveGroup;
    use runner_core::protocol::model::MissionStatus;
    use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let conn = pool.get().unwrap();
    conn.execute_batch(
        "INSERT INTO missions(id, title, status, started_at) VALUES
         ('stale', 'No live members', 'running', '2026-10-19T00:00:00Z');",
    )
    .unwrap();
    runner_daemon::repo::node::ensure_mission_node(&conn, "stale", None).unwrap();
    let mut chat_tab = None;
    for (index, id) in ["idle", "unknown", "stopped", "unread", "member"]
        .iter()
        .enumerate()
    {
        let layout = PaneLayout::single(Some(id), &[(*id).into()]);
        let node = runner_daemon::repo::node::create_tab(
            &conn,
            None,
            id,
            index as i64,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        if *id == "idle" {
            chat_tab = Some(node);
        }
    }
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_nodes(cx).unwrap();
        store.missions = store.client.mission_list_summary_impl(None).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        store.sessions = ["idle", "unknown", "stopped", "unread", "member"]
            .into_iter()
            .map(|id| {
                direct_session(
                    id,
                    "codex",
                    if matches!(id, "stopped" | "unread") {
                        SessionStatus::Stopped
                    } else {
                        SessionStatus::Running
                    },
                )
            })
            .collect();
        let idle = AgentStatus {
            lifecycle: Lifecycle::Running,
            observation: runner_core::protocol::status::AgentObservation {
                activity: Activity::Ready,
                ..Default::default()
            },
            ..Default::default()
        };
        store.session_statuses.insert("idle".into(), idle.clone());
        store.session_statuses.insert("member".into(), idle.clone());
        store.session_statuses.insert(
            "unread".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                unread_since: Some(1),
                ..Default::default()
            },
        );
        let mission = store
            .missions
            .iter_mut()
            .find(|summary| summary.mission.id == "mission")
            .unwrap();
        mission.mission.status = MissionStatus::Running;
        mission.any_session_live = true;
        mission.session_statuses = vec![("member".into(), idle)];
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let mut tabs = cx.update(|cx| TabSet::from_rows(&store.read(cx).nodes));
    tabs.activate(&chat_tab.unwrap().id);
    sidebar.update(&mut cx, |sidebar, cx| {
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(
            rows.iter()
                .filter(|row| row.group() == ActiveGroup::Sessions)
                .count(),
            3
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.group() == ActiveGroup::Missions)
                .count(),
            1
        );
        let shortcuts = rows
            .iter()
            .map(|row| row.shortcut_row(&store.read(cx).nodes))
            .collect::<Vec<_>>();
        let names = active_row_names(&rows, &store.read(cx).nodes);
        for name in ["idle", "unknown", "unread"] {
            assert!(names.iter().any(|row| row == name));
        }
        for name in ["stopped", "member"] {
            assert!(!names.iter().any(|row| row == name));
        }
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert_eq!(
            sidebar
                .numbered_shortcut_rows
                .iter()
                .map(|row| &row.node_id)
                .collect::<Vec<_>>(),
            shortcuts.iter().map(|row| &row.node_id).collect::<Vec<_>>()
        );
    });
    store.update(&mut cx, |store, _| {
        store
            .sessions
            .iter_mut()
            .find(|session| session.session_id == "idle")
            .unwrap()
            .status = SessionStatus::Stopped;
        let mission = store
            .missions
            .iter_mut()
            .find(|summary| summary.mission.id == "mission")
            .unwrap();
        mission.any_session_live = false;
        mission.mission.status = MissionStatus::Completed;
        mission.session_statuses[0].1.lifecycle = Lifecycle::Stopped;
    });
    sidebar.update(&mut cx, |sidebar, cx| {
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.group() == ActiveGroup::Sessions));
        assert!(!active_row_names(&rows, &store.read(cx).nodes).contains(&"idle".into()));
        let ids = rows
            .iter()
            .map(|row| row.shortcut_row(&store.read(cx).nodes).node_id)
            .collect::<Vec<_>>();
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert_eq!(
            sidebar
                .numbered_shortcut_rows
                .iter()
                .map(|row| &row.node_id)
                .collect::<Vec<_>>(),
            ids.iter().collect::<Vec<_>>()
        );
    });
}

#[test]
fn location_strings_cover_every_sidebar_worktree_and_edge_case() {
    use super::active::active_location;
    use super::location::{resolve_row_location, LocationKind, LocationMode, PaneLocationInput};
    use runner_core::protocol::files::WorktreeKind;
    use runner_core::protocol::worktree::{MissingWorktreeBranchState, WorktreeCheckout};

    let project = runner_core::protocol::project::ProjectRow {
        id: "runner".into(),
        name: "Runner".into(),
        cwd: Some("/home/j/repos/runner".into()),
        position: 0,
        created_at: String::new(),
    };
    let single = |checkout: Option<&WorktreeCheckout>, cwd: &str| {
        resolve_row_location(
            Some(&project),
            &[PaneLocationInput {
                label: "Chat",
                cwd: Some(cwd),
                checkout,
            }],
            Some("/home/j"),
            LocationMode::Local,
        )
    };

    // Main checkout & subfolders & main on another branch: single line, no subfolder, no branch.
    let main_wt = WorktreeCheckout::Git {
        top: "/home/j/repos/runner".into(),
        main_checkout: "/home/j/repos/runner".into(),
        kind: WorktreeKind::Main,
        managed: false,
        branch: Some("feat/switched-main".into()),
        commit: Some("a41e0c2".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
    };
    assert_eq!(
        active_location(
            Some(&project),
            Some("/home/j/repos/runner/crates/app"),
            None
        ),
        "Runner"
    );
    let main_loc = single(Some(&main_wt), "/home/j/repos/runner/crates/app");
    assert_eq!(main_loc.projects_line, None);
    assert_eq!(main_loc.active_line, "Runner");
    assert_eq!(main_loc.kind, LocationKind::Folder);
    assert_eq!(main_loc.tooltip, None);

    // Runner-managed worktree & subfolder of worktree.
    let linked_wt = WorktreeCheckout::Git {
        top: "/home/j/repos/runner/.worktrees/feat-887".into(),
        main_checkout: "/home/j/repos/runner".into(),
        kind: WorktreeKind::Linked,
        managed: true,
        branch: Some("feat/887".into()),
        commit: Some("b2c3d4e".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
    };
    let linked_loc = single(
        Some(&linked_wt),
        "/home/j/repos/runner/.worktrees/feat-887/crates/runner-app",
    );
    assert_eq!(linked_loc.projects_line.as_deref(), Some("feat/887"));
    assert_eq!(linked_loc.active_line, "Runner › feat/887");
    assert_eq!(linked_loc.kind, LocationKind::Branch);
    assert_eq!(linked_loc.tooltip.as_deref(), Some("feat/887"));

    // Outside worktree (e.g. Codex) looks identical to Runner worktree.
    let outside_wt = WorktreeCheckout::Git {
        top: "/home/j/.codex/worktrees/ab12/runner".into(),
        main_checkout: "/home/j/repos/runner".into(),
        kind: WorktreeKind::Linked,
        managed: false,
        branch: Some("fix/outside".into()),
        commit: Some("1122334".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
    };
    let outside_loc = single(Some(&outside_wt), "/home/j/.codex/worktrees/ab12/runner");
    assert_eq!(outside_loc.projects_line.as_deref(), Some("fix/outside"));
    assert_eq!(outside_loc.active_line, "Runner › fix/outside");
    assert_eq!(outside_loc.kind, LocationKind::Branch);
    assert_eq!(outside_loc.tooltip.as_deref(), Some("fix/outside"));

    // Detached HEAD shows short commit with commit icon.
    let detached_wt = WorktreeCheckout::Git {
        top: "/home/j/repos/runner/.worktrees/exp".into(),
        main_checkout: "/home/j/repos/runner".into(),
        kind: WorktreeKind::Linked,
        managed: true,
        branch: None,
        commit: Some("c0ffee9".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
    };
    let detached_loc = single(Some(&detached_wt), "/home/j/repos/runner/.worktrees/exp");
    assert_eq!(detached_loc.projects_line.as_deref(), Some("c0ffee9"));
    assert_eq!(detached_loc.active_line, "Runner › c0ffee9");
    assert_eq!(detached_loc.kind, LocationKind::DetachedCommit);
    assert_eq!(detached_loc.tooltip.as_deref(), Some("c0ffee9"));

    // Mixed checkouts across split panes -> "2 checkouts" + per-pane branch tooltip.
    let mixed = resolve_row_location(
        Some(&project),
        &[
            PaneLocationInput {
                label: "Claude",
                cwd: Some("/home/j/repos/runner"),
                checkout: Some(&main_wt),
            },
            PaneLocationInput {
                label: "Codex",
                cwd: Some("/home/j/repos/runner/.worktrees/feat-887"),
                checkout: Some(&linked_wt),
            },
        ],
        Some("/home/j"),
        LocationMode::Local,
    );
    assert_eq!(mixed.projects_line.as_deref(), Some("2 checkouts"));
    assert_eq!(mixed.active_line, "Runner › 2 checkouts");
    assert_eq!(mixed.kind, LocationKind::MultipleCheckouts);
    assert_eq!(
        mixed.tooltip.as_deref(),
        Some("Claude: feat/switched-main\nCodex: feat/887")
    );

    // Two panes sharing the same worktree show that single branch.
    let shared_split = resolve_row_location(
        Some(&project),
        &[
            PaneLocationInput {
                label: "Claude",
                cwd: Some("/home/j/repos/runner/.worktrees/feat-887"),
                checkout: Some(&linked_wt),
            },
            PaneLocationInput {
                label: "Shell",
                cwd: Some("/home/j/repos/runner/.worktrees/feat-887/crates/runner-app"),
                checkout: Some(&linked_wt),
            },
        ],
        Some("/home/j"),
        LocationMode::Local,
    );
    assert_eq!(shared_split.projects_line.as_deref(), Some("feat/887"));
    assert_eq!(shared_split.kind, LocationKind::Branch);
    assert_eq!(shared_split.tooltip.as_deref(), Some("feat/887"));

    // Missing worktree: surviving branch and gone/ambiguous fallback to folder name.
    let missing_surviving = WorktreeCheckout::Git {
        top: "/home/j/repos/runner/.worktrees/feat-missing".into(),
        main_checkout: "/home/j/repos/runner".into(),
        kind: WorktreeKind::Linked,
        managed: true,
        branch: Some("feat/missing".into()),
        commit: None,
        missing: true,
        missing_branch: Some(MissingWorktreeBranchState::Surviving),
        candidate_branches: Vec::new(),
    };
    let missing_loc = single(
        Some(&missing_surviving),
        "/home/j/repos/runner/.worktrees/feat-missing",
    );
    assert_eq!(
        missing_loc.projects_line.as_deref(),
        Some("missing · feat/missing")
    );
    assert_eq!(missing_loc.active_line, "Runner › missing · feat/missing");
    assert_eq!(missing_loc.kind, LocationKind::MissingWorktree);
    assert_eq!(
        missing_loc.tooltip.as_deref(),
        Some("missing · feat/missing")
    );

    let missing_gone = WorktreeCheckout::Git {
        top: "/home/j/repos/runner/.worktrees/feat-gone".into(),
        main_checkout: "/home/j/repos/runner".into(),
        kind: WorktreeKind::Linked,
        managed: true,
        branch: None,
        commit: None,
        missing: true,
        missing_branch: Some(MissingWorktreeBranchState::Gone),
        candidate_branches: Vec::new(),
    };
    let gone_loc = single(
        Some(&missing_gone),
        "/home/j/repos/runner/.worktrees/feat-gone",
    );
    assert_eq!(
        gone_loc.projects_line.as_deref(),
        Some("missing · feat-gone")
    );
    assert_eq!(gone_loc.kind, LocationKind::MissingWorktree);
    assert_eq!(gone_loc.tooltip.as_deref(), Some("missing · feat-gone"));

    // Unfiled rows (no project) compact home cleanly.
    assert_eq!(
        active_location(None, Some("/home/j/repos/runner"), Some("/home/j")),
        "~/repos/runner"
    );
    let unfiled_wt = resolve_row_location(
        None,
        &[PaneLocationInput {
            label: "Chat",
            cwd: Some("/home/j/repos/runner/.worktrees/feat-887"),
            checkout: Some(&linked_wt),
        }],
        Some("/home/j"),
        LocationMode::Local,
    );
    assert_eq!(unfiled_wt.projects_line.as_deref(), Some("feat/887"));
    assert_eq!(unfiled_wt.active_line, "~/repos/runner › feat/887");
    assert_eq!(unfiled_wt.tooltip.as_deref(), Some("feat/887"));

    // Before git answers and remote offline both fall back cleanly without a placeholder.
    let before_git = single(None, "/home/j/repos/runner/.worktrees/feat-887");
    assert_eq!(before_git.projects_line, None);
    assert_eq!(before_git.active_line, "Runner");
    assert_eq!(before_git.kind, LocationKind::Folder);
    assert_eq!(before_git.tooltip, None);

    let remote_online = resolve_row_location(
        Some(&project),
        &[PaneLocationInput {
            label: "Remote",
            cwd: Some("/home/j/repos/runner/.worktrees/feat-887"),
            checkout: Some(&linked_wt),
        }],
        Some("/home/j"),
        LocationMode::RemoteOnline,
    );
    assert_eq!(remote_online.projects_line.as_deref(), Some("feat/887"));
    assert_eq!(remote_online.active_line, "Runner › feat/887");
    assert_eq!(remote_online.kind, LocationKind::Branch);
    assert_eq!(remote_online.tooltip.as_deref(), Some("feat/887"));

    let remote_offline = resolve_row_location(
        Some(&project),
        &[PaneLocationInput {
            label: "Remote",
            cwd: Some("/home/j/repos/runner/.worktrees/feat-887"),
            checkout: Some(&linked_wt),
        }],
        Some("/home/j"),
        LocationMode::RemoteOffline,
    );
    assert_eq!(remote_offline.projects_line, None);
    assert_eq!(remote_offline.active_line, "Runner");
    assert_eq!(remote_offline.kind, LocationKind::Folder);
    assert_eq!(remote_offline.tooltip, None);

    let win_main = PathBuf::from(r"C:\Users\dev\repo");
    let win_wt_dir = PathBuf::from(r"C:\Users\dev\repo\.worktrees\feat-win");
    let win_linked = WorktreeCheckout::Git {
        top: win_wt_dir.clone(),
        main_checkout: win_main.clone(),
        kind: WorktreeKind::Linked,
        managed: true,
        branch: Some("feat/win".into()),
        commit: Some("deadbee".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
    };
    let win_loc = resolve_row_location(
        Some(&project),
        &[PaneLocationInput {
            label: "Win",
            cwd: Some(r"C:\Users\dev\repo\.worktrees\feat-win\crates\app"),
            checkout: Some(&win_linked),
        }],
        None,
        LocationMode::Local,
    );
    assert_eq!(win_loc.projects_line.as_deref(), Some("feat/win"));
    assert_eq!(win_loc.active_line, "Runner › feat/win");
    assert_eq!(win_loc.tooltip.as_deref(), Some("feat/win"));

    let win_unfiled = resolve_row_location(
        None,
        &[PaneLocationInput {
            label: "Win",
            cwd: Some(r"C:\Users\dev\repo\.worktrees\feat-win"),
            checkout: Some(&win_linked),
        }],
        None,
        LocationMode::Local,
    );
    assert_eq!(win_unfiled.projects_line.as_deref(), Some("feat/win"));
    assert_eq!(win_unfiled.active_line, r"C:\Users\dev\repo › feat/win");
    assert_eq!(win_unfiled.tooltip.as_deref(), Some("feat/win"));

    let win_missing = WorktreeCheckout::Git {
        top: win_wt_dir,
        main_checkout: win_main,
        kind: WorktreeKind::Linked,
        managed: true,
        branch: None,
        commit: None,
        missing: true,
        missing_branch: Some(runner_core::protocol::worktree::MissingWorktreeBranchState::Gone),
        candidate_branches: Vec::new(),
    };
    let win_missing_loc = resolve_row_location(
        Some(&project),
        &[PaneLocationInput {
            label: "Win",
            cwd: Some(r"C:\Users\dev\repo\.worktrees\feat-win"),
            checkout: Some(&win_missing),
        }],
        None,
        LocationMode::Local,
    );
    assert_eq!(
        win_missing_loc.projects_line.as_deref(),
        Some("missing · feat-win")
    );
    assert_eq!(win_missing_loc.active_line, "Runner › missing · feat-win");
    assert_eq!(
        win_missing_loc.active_missing,
        Some(("Runner".into(), "feat-win".into()))
    );
    assert_eq!(
        win_missing_loc.tooltip.as_deref(),
        Some("missing · feat-win")
    );
}

#[test]
fn active_shortcut_and_row_click_focus_the_split_pane_needing_attention() {
    use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    conn.execute_batch("INSERT INTO sessions(id, status, agent_runtime, agent_command) VALUES ('first', 'stopped', 'codex', 'codex'), ('second', 'stopped', 'claude-code', 'claude');").unwrap();
    runner_daemon::repo::session_attention::record_completion(&conn, "second", false, 1).unwrap();
    let mut layout = two_pane_layout("first", "second");
    layout.focus_session("first");
    let tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Split",
        1,
        &layout.serialize().unwrap(),
    )
    .unwrap();
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_sessions(cx);
        store.refresh_nodes(cx).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        for (id, unread_since) in [("first", None), ("second", Some(1))] {
            store.session_statuses.insert(
                id.into(),
                AgentStatus {
                    lifecycle: Lifecycle::Stopped,
                    observation: runner_core::protocol::status::AgentObservation {
                        activity: Activity::Idle,
                        ..Default::default()
                    },
                    unread_since,
                    ..Default::default()
                },
            );
        }
    });
    let host = cx.add_window(|window, cx| {
        let mut root = NativeRoot::new(
            "active-pane-routing".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        );
        root.closing = true;
        root.route = AppRoute::RoleDetail("role".into());
        root.root_focus.focus(window, cx);
        root
    });
    cx.update(|cx| {
        keymap::install_bindings(
            cx,
            &keymap::KeymapOverrides::new(),
            crate::keymap::TerminalCtrlKeys::RunnerFirst,
            false,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.run_until_parked();
    visual.simulate_keystrokes(&keymap::platform_default("cmd-1"));
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(root.tabs.active_tab_id(), Some(tab.id.as_str()));
        assert_eq!(
            root.tabs.active().unwrap().focused_session_id(),
            Some("second")
        );
    })
    .unwrap();
    host.update(&mut visual, |root, _, _| {
        root.route = AppRoute::RoleDetail("role".into());
        root.tabs.active_mut().unwrap().focus_session("first");
    })
    .unwrap();
    visual.run_until_parked();
    let row = visual
        .debug_bounds(Box::leak(
            format!("SIDEBAR_ROW active-{}", tab.id).into_boxed_str(),
        ))
        .unwrap();
    visual.simulate_click(row.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(root.tabs.active_tab_id(), Some(tab.id.as_str()));
        assert_eq!(
            root.tabs.active().unwrap().focused_session_id(),
            Some("second")
        );
    })
    .unwrap();
}

struct ActiveListRenderTest {
    sidebar: Entity<Sidebar>,
}

impl Render for ActiveListRenderTest {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.sidebar.update(cx, |sidebar, cx| {
                let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
                sidebar.shortcut_pills = logic::ShortcutPillState::Shown;
                sidebar.refresh_shortcut_rows(&tabs, cx);
                let view = sidebar
                    .settings(cx)
                    .sidebar
                    .view(crate::app_settings::PresetKind::Active);
                sidebar.render_active_groups(
                    sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx),
                    window,
                    cx,
                )
            }))
            .child(
                div()
                    .id("outside-active-rename")
                    .h(px(40.))
                    .w_full()
                    .on_click(|_, window, cx| window.blur(cx))
                    .debug_selector(|| "OUTSIDE_ACTIVE_RENAME".into()),
            )
            .children(self.sidebar.read(cx).context_menu.clone())
    }
}

#[test]
fn active_rename_edits_only_the_title_and_preserves_enter_escape_and_blur() {
    use runner_core::protocol::status::{AgentStatus, Lifecycle};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for action in ["enter", "escape", "blur"] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (pool, store) = seeded_store(&mut cx, temp.path());
        let conn = pool.get().unwrap();
        conn.execute_batch(
            "INSERT INTO sessions(id, title, cwd, status, agent_runtime, agent_command)
             VALUES ('chat', 'Original chat', '/tmp/active-rename', 'stopped', 'codex', 'codex');",
        )
        .unwrap();
        let layout = PaneLayout::single(Some("chat"), &["chat".into()]);
        let tab =
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
        let selector = |kind: &str| -> &'static str {
            Box::leak(format!("{kind} {}", tab.id).into_boxed_str())
        };
        let (title_selector, location_selector, row_selector) = (
            selector("ACTIVE_TITLE"),
            selector("ACTIVE_LOCATION"),
            Box::leak(format!("SIDEBAR_ROW active-{}", tab.id).into_boxed_str()),
        );
        drop(conn);
        store.update(&mut cx, |store, cx| {
            store.refresh_sessions(cx);
            store.refresh_nodes(cx).unwrap();
            store
                .settings
                .sidebar
                .select(crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Active,
                ));
            store.session_statuses.insert(
                "chat".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Stopped,
                    unread_since: Some(1),
                    ..Default::default()
                },
            );
        });
        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store, None, cx));
        let host = cx.add_window(|_, _| ActiveListRenderTest {
            sidebar: sidebar.clone(),
        });
        let mut visual = VisualTestContext::from_window(host.into(), &cx);
        visual.simulate_resize(size(px(300.), px(400.)));
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();
        assert!(visual.debug_bounds(location_selector).is_some());
        host.update(&mut visual, |_, window, cx| {
            sidebar.update(cx, |sidebar, cx| {
                sidebar.begin_sidebar_rename(
                    SidebarRenameTarget::Tab {
                        node_id: tab.id,
                        original: "Original chat".into(),
                        session_id: Some("chat".into()),
                    },
                    "Original chat".into(),
                    "Chat name".into(),
                    window,
                    cx,
                );
            });
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        let title = visual.debug_bounds(title_selector).unwrap();
        let location = visual.debug_bounds(location_selector).unwrap();
        let row = visual.debug_bounds(row_selector).unwrap();
        assert!(title.size.height > px(0.));
        assert!(location.size.height > px(0.));
        assert!(title.bottom() <= location.top());
        assert!(row.contains(&location.origin));
        assert!(location.bottom() <= row.bottom());
        sidebar.update(&mut visual, |sidebar, cx| {
            sidebar
                .rename
                .as_ref()
                .unwrap()
                .input
                .update(cx, |field, cx| {
                    field.set_text("Renamed chat", cx);
                });
        });
        visual.run_until_parked();
        if action == "blur" {
            let outside = visual.debug_bounds("OUTSIDE_ACTIVE_RENAME").unwrap();
            visual.simulate_click(outside.center(), gpui::Modifiers::default());
        } else {
            visual.simulate_keystrokes(action);
        }
        visual.run_until_parked();
        sidebar.read_with(&visual, |sidebar, _| assert!(sidebar.rename.is_none()));
        let title: String = pool
            .get()
            .unwrap()
            .query_row("SELECT title FROM sessions WHERE id = 'chat'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            title,
            if action == "escape" {
                "Original chat"
            } else {
                "Renamed chat"
            }
        );
    }
}

#[test]
fn active_split_rename_stays_on_its_tab_row_across_status_changes() {
    use runner_core::protocol::status::{AgentStatus, Lifecycle};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let conn = pool.get().unwrap();
    conn.execute_batch(
        "INSERT INTO sessions(id, title, cwd, status, agent_runtime, agent_command) VALUES
         ('chat', 'Original chat', '/tmp/split-chat', 'stopped', 'codex', 'codex'),
         ('terminal', 'Original terminal', '/tmp/split-terminal', 'stopped', 'shell', '/bin/sh'),
         ('other-chat', 'Other chat', '/tmp/other-chat', 'stopped', 'codex', 'codex');",
    )
    .unwrap();
    for id in ["chat", "terminal", "other-chat"] {
        runner_daemon::repo::session_attention::record_completion(&conn, id, false, 1).unwrap();
    }
    let layout = two_pane_layout("chat", "terminal");
    let tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Original split",
        0,
        &layout.serialize().unwrap(),
    )
    .unwrap();
    let other = PaneLayout::single(Some("other-chat"), &["other-chat".into()]);
    let other_tab =
        runner_daemon::repo::node::create_tab(&conn, None, "", 1, &other.serialize().unwrap())
            .unwrap();
    for (id, created_at) in [
        (&other_tab.id, "2026-10-01T00:00:00Z"),
        (&tab.id, "2026-10-01T00:00:01Z"),
    ] {
        conn.execute(
            "UPDATE nodes SET created_at = ?2 WHERE id = ?1",
            [id.as_str(), created_at],
        )
        .unwrap();
    }
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_sessions(cx);
        store.refresh_nodes(cx).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        for (id, since) in [("chat", 1), ("terminal", 1), ("other-chat", 2)] {
            store.session_statuses.insert(
                id.into(),
                AgentStatus {
                    lifecycle: Lifecycle::Stopped,
                    unread_since: Some(since),
                    ..Default::default()
                },
            );
        }
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let host = cx.add_window(|_, cx| {
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        ActiveListRenderTest {
            sidebar: sidebar.clone(),
        }
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(400.), px(900.)));
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    let split_row: &str = Box::leak(format!("SIDEBAR_ROW active-{}", tab.id).into_boxed_str());
    let other_row: &str =
        Box::leak(format!("SIDEBAR_ROW active-{}", other_tab.id).into_boxed_str());
    let split = visual.debug_bounds(split_row).unwrap();
    let other = visual.debug_bounds(other_row).unwrap();
    assert!(split.top() > other.top());
    visual.simulate_mouse_down(
        split.center(),
        MouseButton::Right,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_up(
        split.center(),
        MouseButton::Right,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    sidebar.read_with(&visual, |sidebar, _| {
        assert!(
            sidebar.context_menu.is_some(),
            "split context menu did not open"
        )
    });
    visual.simulate_keystrokes("home enter");
    visual.run_until_parked();
    let split_rename: &str = Box::leak(format!("ACTIVE_RENAME {}", tab.id).into_boxed_str());
    let other_rename: &str = Box::leak(format!("ACTIVE_RENAME {}", other_tab.id).into_boxed_str());
    assert!(visual.debug_bounds(split_rename).is_some());
    assert!(visual.debug_bounds(other_rename).is_none());
    let input = sidebar.read_with(&visual, |sidebar, _| {
        let rename = sidebar.rename.as_ref().unwrap();
        assert!(matches!(&rename.target, SidebarRenameTarget::Tab { node_id, session_id: None, .. } if *node_id == tab.id));
        rename.input.clone()
    });
    store.update(&mut visual, |store, _| {
        store.session_statuses.get_mut("chat").unwrap().error_since = Some(3);
    });
    host.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
    visual.run_until_parked();
    let split = visual.debug_bounds(split_row).unwrap();
    let other = visual.debug_bounds(other_row).unwrap();
    assert!(split.top() > other.top());
    let editor = visual.debug_bounds(split_rename).unwrap();
    let location = visual
        .debug_bounds(Box::leak(
            format!("ACTIVE_LOCATION {}", tab.id).into_boxed_str(),
        ))
        .unwrap();
    assert!(editor.bottom() <= location.top());
    assert!(location.size.height > px(0.));
    assert!(visual.debug_bounds(other_rename).is_none());
    input.update(&mut visual, |field, cx| field.set_text("Renamed split", cx));
    visual.update(|window, cx| assert!(input.read(cx).focus_handle().is_focused(window)));
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    sidebar.read_with(&visual, |sidebar, _| assert!(sidebar.rename.is_none()));
    let conn = pool.get().unwrap();
    let name: String = conn
        .query_row("SELECT name FROM nodes WHERE id = ?1", [&tab.id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(name, "Renamed split");
    let title: String = conn
        .query_row(
            "SELECT title FROM sessions WHERE id = 'terminal'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(title, "Original terminal");
}

#[test]
fn active_render_handles_256_eligible_rows_and_numbers_only_the_first_nine() {
    use runner_core::protocol::status::{AgentStatus, Lifecycle};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    for index in 0..256 {
        let id = format!("chat-{index:03}");
        let layout = PaneLayout::single(Some(&id), std::slice::from_ref(&id));
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            &id,
            index,
            &layout.serialize().unwrap(),
        )
        .unwrap();
    }
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_nodes(cx).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        store.sessions = (0..256)
            .map(|index| {
                direct_session(&format!("chat-{index:03}"), "codex", SessionStatus::Stopped)
            })
            .collect();
        store.session_statuses = store
            .sessions
            .iter()
            .map(|session| {
                (
                    session.session_id.clone(),
                    AgentStatus {
                        lifecycle: Lifecycle::Stopped,
                        unread_since: Some(1),
                        ..Default::default()
                    },
                )
            })
            .collect();
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let host = cx.add_window(|_, _| ActiveListRenderTest {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(400.), px(900.)));
    visual.run_until_parked();
    for selector in [
        "SIDEBAR_SHORTCUT_1",
        "SIDEBAR_SHORTCUT_2",
        "SIDEBAR_SHORTCUT_3",
        "SIDEBAR_SHORTCUT_4",
        "SIDEBAR_SHORTCUT_5",
        "SIDEBAR_SHORTCUT_6",
        "SIDEBAR_SHORTCUT_7",
        "SIDEBAR_SHORTCUT_8",
        "SIDEBAR_SHORTCUT_9",
    ] {
        assert!(visual.debug_bounds(selector).is_some());
    }
    assert!(visual.debug_bounds("SIDEBAR_SHORTCUT_10").is_none());
    sidebar.read_with(&visual, |sidebar, cx| {
        let tabs = TabSet::from_rows(&store.read(cx).nodes);
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(rows.len(), 256);
        assert_eq!(sidebar.numbered_shortcut_rows.len(), 9);
        assert_eq!(
            sidebar.numbered_shortcut_rows.last().unwrap().node_id,
            rows[8].shortcut_row(&store.read(cx).nodes).node_id
        );
    });
}

#[test]
fn active_group_collapse_hides_rows_and_skips_their_shortcuts() {
    use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    let [chat_node, terminal_node] = [("chat", 0), ("terminal", 1)].map(|(id, position)| {
        let layout = PaneLayout::single(Some(id), &[id.into()]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            id,
            position,
            &layout.serialize().unwrap(),
        )
        .unwrap()
    });
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_nodes(cx).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        store.sessions = vec![
            direct_session("chat", "codex", SessionStatus::Stopped),
            direct_session("terminal", "shell", SessionStatus::Running),
        ];
        store.session_statuses.insert(
            "chat".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                unread_since: Some(1),
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "terminal".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: runner_core::protocol::status::AgentObservation {
                    activity: Activity::Idle,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let host = cx.add_window(|_, _| ActiveListRenderTest {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(400.), px(900.)));
    visual.run_until_parked();
    let chat_title: &'static str =
        Box::leak(format!("ACTIVE_TITLE {}", chat_node.id).into_boxed_str());
    let numbered = |visual: &mut VisualTestContext| {
        sidebar.read_with(visual, |sidebar, _| {
            sidebar
                .numbered_shortcut_rows
                .iter()
                .map(|row| row.node_id.clone())
                .collect::<Vec<_>>()
        })
    };
    assert!(visual.debug_bounds(chat_title).is_some());
    assert_eq!(
        numbered(&mut visual),
        [chat_node.id.clone(), terminal_node.id.clone()]
    );

    let toggle = visual.debug_bounds("ACTIVE_GROUP_TOGGLE sessions").unwrap();
    visual.simulate_click(toggle.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds(chat_title).is_none());
    assert!(visual.debug_bounds("SIDEBAR_SHORTCUT_1").is_none());
    assert!(visual.debug_bounds("SIDEBAR_SHORTCUT_2").is_none());
    assert!(numbered(&mut visual).is_empty());
    store.read_with(&visual, |store, _| {
        assert!(store
            .settings
            .sidebar_collapsed_active_groups
            .contains("sessions"));
    });

    let toggle = visual.debug_bounds("ACTIVE_GROUP_TOGGLE sessions").unwrap();
    visual.simulate_click(toggle.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds(chat_title).is_some());
    assert_eq!(
        numbered(&mut visual),
        [chat_node.id.clone(), terminal_node.id.clone()]
    );
}

#[test]
fn active_lists_unselected_idle_shells_until_they_exit() {
    use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let conn = pool.get().unwrap();
    let [chat_node, terminal_node] = [("chat", 0), ("terminal", 1)].map(|(id, position)| {
        let layout = PaneLayout::single(Some(id), &[id.into()]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            id,
            position,
            &layout.serialize().unwrap(),
        )
        .unwrap()
    });
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh_nodes(cx).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        store.sessions = vec![
            direct_session("chat", "codex", SessionStatus::Stopped),
            direct_session("terminal", "shell", SessionStatus::Running),
        ];
        store.session_statuses.insert(
            "chat".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                unread_since: Some(1),
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "terminal".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: runner_core::protocol::status::AgentObservation {
                    activity: Activity::Idle,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let mut tabs = cx.update(|cx| TabSet::from_rows(&store.read(cx).nodes));
    tabs.activate(&chat_node.id);
    sidebar.update(&mut cx, |sidebar, cx| {
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert_eq!(
            sidebar
                .numbered_shortcut_rows
                .iter()
                .map(|row| row.node_id.as_str())
                .collect::<Vec<_>>(),
            [chat_node.id.as_str(), terminal_node.id.as_str()]
        );
    });
    store.update(&mut cx, |store, _| {
        store
            .sessions
            .iter_mut()
            .find(|session| session.session_id == "terminal")
            .unwrap()
            .status = SessionStatus::Stopped;
        let terminal = store.session_statuses.get_mut("terminal").unwrap();
        terminal.lifecycle = Lifecycle::Stopped;
        terminal.exit_code = Some(1);
    });
    sidebar.update(&mut cx, |sidebar, cx| {
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].group(), super::active::ActiveGroup::Sessions);
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert_eq!(sidebar.numbered_shortcut_rows.len(), 1);
        assert_eq!(sidebar.numbered_shortcut_rows[0].node_id, chat_node.id);
    });
    store.update(&mut cx, |store, _| {
        store
            .sessions
            .iter_mut()
            .find(|session| session.session_id == "terminal")
            .unwrap()
            .status = SessionStatus::Crashed;
        let terminal = store.session_statuses.get_mut("terminal").unwrap();
        terminal.lifecycle = Lifecycle::Error;
        terminal.error_since = Some(2);
    });
    sidebar.update(&mut cx, |sidebar, cx| {
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(
            rows.iter()
                .filter(|row| row.group() == super::active::ActiveGroup::Sessions)
                .count(),
            2
        );
    });
    store.update(&mut cx, |store, _| {
        store
            .session_statuses
            .get_mut("terminal")
            .unwrap()
            .error_since = None;
        store.session_statuses.get_mut("chat").unwrap().unread_since = None;
    });
    sidebar.update(&mut cx, |sidebar, cx| {
        assert!(sidebar.resolved_active_rows_for_tabs(&tabs, cx).is_empty());
    });
}

#[test]
fn active_mixed_split_is_one_chat_row_targeting_the_working_chat() {
    use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};
    for (first, second, expected_label) in [
        ("chat", "terminal", "Chat topic"),
        ("terminal", "chat", "Shell command"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (pool, store) = seeded_store(&mut cx, temp.path());
        let conn = pool.get().unwrap();
        let layout = two_pane_layout(first, second);
        let node =
            runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
                .unwrap();
        drop(conn);
        store.update(&mut cx, |store, cx| {
            store.refresh_nodes(cx).unwrap();
            store.sessions = vec![
                direct_session(
                    second,
                    if second == "chat" { "codex" } else { "shell" },
                    SessionStatus::Running,
                ),
                direct_session(
                    first,
                    if first == "chat" { "codex" } else { "shell" },
                    SessionStatus::Running,
                ),
            ];
            store.session_statuses.insert(
                "chat".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Running,
                    observation: runner_core::protocol::status::AgentObservation {
                        activity: Activity::Working,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            store
                .session_activity
                .insert("terminal".into(), SessionActivityState::Busy);
        });
        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
        let mut tabs = cx.update(|cx| TabSet::from_rows(&store.read(cx).nodes));
        tabs.activate(&node.id);
        for focused in ["chat", "terminal"] {
            tabs.active_mut().unwrap().focus_session(focused);
            sidebar.update(&mut cx, |sidebar, cx| {
                let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].group(), super::active::ActiveGroup::Sessions);
                for row in &rows {
                    let (label, icon) = row.title_and_icon(|id| {
                        Some(
                            if id == "chat" {
                                "Chat topic"
                            } else {
                                "Shell command"
                            }
                            .into(),
                        )
                    });
                    assert_eq!(label, expected_label);
                    assert_eq!(icon.asset_path(), "columns-2.svg");
                    assert_eq!(
                        row.shortcut_row(&store.read(cx).nodes).target,
                        SidebarActivationTarget::Tab {
                            tab_id: node.id.clone(),
                            session_id: "chat".into()
                        }
                    );
                }
            });
        }
        tabs.active_mut().unwrap().name = Some("My mixed split".into());
        sidebar.update(&mut cx, |sidebar, cx| {
            for row in sidebar.resolved_active_rows_for_tabs(&tabs, cx) {
                assert_eq!(
                    row.title_and_icon(|_| Some("Later title".into())).0,
                    "My mixed split"
                );
            }
        });
    }
}

#[test]
fn remote_tab_rename_placeholder_uses_the_remote_layout_even_with_colliding_local_ids() {
    use crate::surfaces::remote_client::tests::{
        add_window, choose_host, enable_front_page, fixture,
    };
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for colliding_local_tab in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = fixture(&mut cx, temp.path());
        enable_front_page(&fake);
        let window = add_window(&mut cx, &store, temp.path(), "remote-rename-placeholder");
        window.update(&mut cx, choose_host).unwrap();
        cx.run_until_parked();
        clients.update(&mut cx, |clients, cx| {
            let mut overview = clients.overviews["host"].clone();
            overview.tabs[0].name.clear();
            overview.tabs[0].panes = serde_json::from_value(serde_json::json!({"split":"column","sizes":[0.5,0.5],"a":{"session":"s"},"b":{"session":null}})).unwrap();
            overview.sessions.get_mut("s").unwrap().title = "Host derived title".into();
            clients.apply_event(AppEvent {
                name: "remote/overview".into(),
                payload: serde_json::json!({"computer":"host","overview":overview}),
            });
            cx.notify();
        });
        cx.run_until_parked();
        if colliding_local_tab {
            window.update(&mut cx, |root, _, _| {
                let mut local = PaneLayout::single(Some("s"), &[]);
                local.split("p1", SplitOrientation::Column).unwrap();
                let row = serde_json::from_value(serde_json::json!({"id":"remote-tab","parent_id":null,"position":0,"type":"tab","name":"Local collision label","ref_id":null,"layout":local.serialize().unwrap(),"pinned_position":null,"last_completed_at":null,"last_viewed_at":null,"created_at":"2026-10-24T00:00:00Z"})).unwrap();
                root.tabs = TabSet::from_rows(&[row]);
            }).unwrap();
        }
        let sidebar = window
            .read_with(&cx, |root, _| root.front_page_sidebar().clone())
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.update(|window, cx| {
            window.activate_window();
            sidebar.update(cx, |sidebar, cx| {
                sidebar.handle_sidebar_menu_action(
                    SidebarMenuAction::Rename(SidebarRenameTarget::Tab {
                        node_id: "remote-tab".into(),
                        original: String::new(),
                        session_id: None,
                    }),
                    window,
                    cx,
                )
            });
        });
        visual.run_until_parked();
        sidebar.read_with(&visual, |sidebar, cx| {
            let field = sidebar.rename.as_ref().unwrap().input.read(cx);
            assert_eq!(field.placeholder(), "Host derived title");
            assert!(field.text().is_empty());
        });
        if colliding_local_tab {
            window
                .read_with(&visual, |root, _| {
                    assert_eq!(
                        root.tabs.tabs()[0].name.as_deref(),
                        Some("Local collision label")
                    );
                })
                .unwrap();
        }
    }
}

#[test]
fn terminal_program_status_and_busy_activity_stay_out_of_classic_and_active_rollups() {
    use runner_core::protocol::status::{
        Activity, AgentObservation, AgentStatus, HumanInteraction, Lifecycle, ObservationSource,
        ProgramStatusEvidence, TurnOutcome, WaitReason,
    };
    for mixed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (pool, store) = seeded_store(&mut cx, temp.path());
        let layout = if mixed {
            two_pane_layout("chat", "terminal")
        } else {
            PaneLayout::single(Some("terminal"), &["terminal".into()])
        };
        let node = runner_daemon::repo::node::create_tab(
            &pool.get().unwrap(),
            None,
            "",
            0,
            &layout.serialize().unwrap(),
        )
        .unwrap();
        store.update(&mut cx, |store, cx| {
            store.refresh_nodes(cx).unwrap();
            store.sessions = vec![
                direct_session("chat", "codex", SessionStatus::Running),
                direct_session("terminal", "shell", SessionStatus::Running),
            ];
            store.session_statuses.insert(
                "chat".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Running,
                    observation: AgentObservation {
                        activity: Activity::Idle,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            store
                .session_activity
                .insert("terminal".into(), SessionActivityState::Busy);
        });
        let members = store.read_with(&cx, |store, _| {
            store
                .sessions
                .iter()
                .filter(|session| mixed || session.session_id == "terminal")
                .cloned()
                .map(Into::into)
                .collect::<Vec<SessionDisplay>>()
        });
        let tabs = cx.update(|cx| TabSet::from_rows(&store.read(cx).nodes));
        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
        // Even if stale or hand-run OSC 7501 working/approval/unread data sits on the shell,
        // plain terminals never enter Projects or Active status rollups (#1596).
        for (activity, blocked, reported, unread) in [
            (Activity::Working, false, true, None),
            (Activity::Idle, true, true, None),
            (Activity::Idle, false, true, Some(10)),
            (Activity::Working, false, false, Some(20)),
        ] {
            store.update(&mut cx, |store, _| {
                store.session_statuses.insert(
                    "terminal".into(),
                    AgentStatus {
                        lifecycle: Lifecycle::Running,
                        unread_since: unread,
                        observation: AgentObservation {
                            activity,
                            source: ObservationSource::Baseline,
                            outcome: reported.then_some(TurnOutcome::Completed),
                            program_status: reported.then(ProgramStatusEvidence::default),
                            interactions: if blocked {
                                vec![HumanInteraction {
                                    id: "program-status:1".into(),
                                    reason: WaitReason::Approval,
                                    owners: Vec::new(),
                                    since: 1,
                                }]
                            } else {
                                Vec::new()
                            },
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                );
            });
            sidebar.update(&mut cx, |sidebar, cx| {
                let rollup = sidebar.tab_status_rollup(&members, cx);
                assert!(
                    rollup.entries.iter().all(|(id, _)| id != "terminal"),
                    "shell must never enter Projects tab rollup: {:?}",
                    rollup.entries
                );
                assert_eq!(
                    rollup.priority_value(),
                    0,
                    "idle agent + busy/OSC-7501 shell must stay quiet"
                );
                let active = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
                assert_eq!(
                    active.len(),
                    1,
                    "running terminal tab must remain visible under Active's Running filter"
                );
                assert_eq!(active[0].group(), super::active::ActiveGroup::Sessions);
                assert_eq!(
                    active[0].shortcut_row(&store.read(cx).nodes).target,
                    SidebarActivationTarget::Tab {
                        tab_id: node.id.clone(),
                        session_id: if mixed { "chat" } else { "terminal" }.into(),
                    }
                );
            });
        }

        // Mixed tabs roll up agent Working and agent Unread while still ignoring the shell pane.
        if mixed {
            store.update(&mut cx, |store, _| {
                store
                    .session_statuses
                    .get_mut("chat")
                    .unwrap()
                    .observation
                    .activity = Activity::Working;
            });
            sidebar.update(&mut cx, |sidebar, cx| {
                let rollup = sidebar.tab_status_rollup(&members, cx);
                assert_eq!(rollup.priority_value(), 3);
                assert_eq!(rollup.target(), Some("chat"));
            });
            store.update(&mut cx, |store, _| {
                let chat = store.session_statuses.get_mut("chat").unwrap();
                chat.observation.activity = Activity::Idle;
                chat.unread_since = Some(99);
            });
            sidebar.update(&mut cx, |sidebar, cx| {
                let rollup = sidebar.tab_status_rollup(&members, cx);
                assert_eq!(rollup.priority_value(), 2);
                assert_eq!(rollup.target(), Some("chat"));
            });
        }

        // Unacknowledged crashed shell still surfaces Lifecycle::Error in rollups.
        store.update(&mut cx, |store, _| {
            store
                .sessions
                .iter_mut()
                .find(|session| session.session_id == "terminal")
                .unwrap()
                .status = SessionStatus::Crashed;
            store.session_statuses.insert(
                "terminal".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Error,
                    error_since: Some(55),
                    ..Default::default()
                },
            );
        });
        let crashed_members = store.read_with(&cx, |store, _| {
            store
                .sessions
                .iter()
                .filter(|session| mixed || session.session_id == "terminal")
                .cloned()
                .map(Into::into)
                .collect::<Vec<SessionDisplay>>()
        });
        sidebar.update(&mut cx, |sidebar, cx| {
            let rollup = sidebar.tab_status_rollup(&crashed_members, cx);
            assert_eq!(rollup.priority_value(), 5);
            assert_eq!(rollup.target(), Some("terminal"));
        });
    }
}

#[test]
fn switch_sidebar_view_expands_persists_and_refreshes_local_number_rows() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let rows = store.update(&mut cx, |store, cx| {
        let conn = store.test_core.db.get().unwrap();
        conn.execute_batch("INSERT INTO sessions (id, status, agent_runtime, agent_command) VALUES ('busy-shell', 'running', 'shell', 'shell'), ('direct-agent', 'running', 'codex', 'codex');").unwrap();
        let rows = [("busy-shell", 0, "2026-10-19T00:00:02Z"), ("direct-agent", 1, "2026-10-19T00:00:01Z")].map(|(id, pos, created)| {
            let layout = PaneLayout::single(Some(id), &[id.into()]);
            let node = runner_daemon::repo::node::create_tab(&conn, None, id, pos, &layout.serialize().unwrap())
                .unwrap();
            conn.execute("UPDATE nodes SET created_at = ?1 WHERE id = ?2", [created, &node.id])
                .unwrap();
            node
        });
        drop(conn);
        store.refresh_nodes(cx).unwrap();
        store.refresh_sessions(cx);
        for id in ["busy-shell", "direct-agent"] {
            store.session_statuses.insert(id.into(), runner_core::protocol::AgentStatus {
                lifecycle: runner_core::protocol::Lifecycle::Running,
                ..Default::default()
            });
        }
        rows
    });
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "switch-local",
    );
    host.update(&mut cx, |root, _, cx| {
        root.set_sidebar_collapsed(true, true, cx);
        root.sidebar_preview.open = true;
        root.sidebar_preview.peeking = true;
        root.front_page_sidebar().update(cx, |sidebar, _| {
            sidebar.dragged_id = Some(rows[0].id.clone())
        });
    })
    .unwrap();
    for active in [true, false] {
        host.update(&mut cx, |root, window, cx| {
            root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
            assert!(!root.front_page_sidebar_collapsed());
            assert!(!root.sidebar_preview.open && !root.sidebar_preview.peeking);
            let sidebar = root.front_page_sidebar().read(cx);
            let expected_selection = crate::app_settings::SidebarSelection::View(if active {
                crate::app_settings::PresetKind::Active
            } else {
                crate::app_settings::PresetKind::Projects
            });
            assert_eq!(sidebar.sidebar_selection(cx), expected_selection);
            assert!(sidebar.dragged_id.is_none());
            let expected = if active {
                [&rows[1].id, &rows[0].id]
            } else {
                [&rows[0].id, &rows[1].id]
            };
            assert_eq!(
                sidebar
                    .numbered_shortcut_rows
                    .iter()
                    .map(|row| &row.node_id)
                    .collect::<Vec<_>>(),
                expected
            );
        })
        .unwrap();
        let saved = AppSettings::load(&temp.path().join("settings.json")).unwrap();
        assert_eq!(
            saved.sidebar.current,
            crate::app_settings::SidebarSelection::View(if active {
                crate::app_settings::PresetKind::Active
            } else {
                crate::app_settings::PresetKind::Projects
            })
        );
        assert!(!saved.sidebar_collapsed);
    }
}

#[test]
fn switch_sidebar_view_expands_only_the_remote_computer_and_syncs_number_rows() {
    use crate::surfaces::remote_client::tests::{
        add_window, choose_host, enable_front_page, fixture, overview,
    };
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);
    let mut data = overview();
    let mut stopped = data.tabs[0].clone();
    stopped.id = "stopped-tab".into();
    stopped.pinned = false;
    stopped.project = None;
    stopped.panes = serde_json::from_value(serde_json::json!({"session":"stopped"})).unwrap();
    data.tabs.push(stopped);
    let mut session = data.sessions["s"].clone();
    session.status.status = runner_core::companion::Status::Stopped;
    session.status.unread = false;
    session.status.reason = None;
    data.sessions.insert("stopped".into(), session);
    fake.set_overview(data);
    let host = add_window(&mut cx, &store, temp.path(), "switch-remote");
    host.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let local = store.read_with(&cx, |store, _| {
        (
            store.settings.sidebar.current,
            store.settings.sidebar_collapsed,
        )
    });
    for expected_preset in [
        crate::app_settings::PresetKind::Active,
        crate::app_settings::PresetKind::Projects,
    ] {
        let expected_selection = crate::app_settings::SidebarSelection::View(expected_preset);
        host.update(&mut cx, |root, window, cx| {
            root.set_sidebar_collapsed(true, true, cx);
            root.front_page_sidebar().update(cx, |sidebar, _| {
                sidebar.dragged_id = Some("remote-tab".into())
            });
            root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
            assert!(!root.front_page_sidebar_collapsed());
            let sidebar = root.front_page_sidebar().read(cx);
            assert_eq!(sidebar.sidebar_selection(cx), expected_selection);
            assert!(sidebar.dragged_id.is_none());
            assert!(!root.all_hosts_mode);
            assert_eq!(
                sidebar.tab_index_by_node.contains_key("stopped-tab"),
                expected_preset == crate::app_settings::PresetKind::Projects
            );
            assert_eq!(sidebar.tab_index_by_node.get("remote-tab"), Some(&1));
        })
        .unwrap();
        assert_eq!(
            AppSettings::load(&temp.path().join("settings.json"))
                .unwrap()
                .remote_sidebars["host"]
                .current,
            expected_selection
        );
    }
    assert_eq!(
        store.read_with(&cx, |store, _| (
            store.settings.sidebar.current,
            store.settings.sidebar_collapsed
        )),
        local
    );
    host.update(&mut cx, |root, window, cx| {
        root.choose_all_hosts(window, cx);
        assert!(root.all_hosts_mode);
        let sidebar = root.front_page_sidebar().read(cx);
        assert_eq!(
            sidebar.sidebar_selection(cx),
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::AllHosts)
        );
        assert!(!sidebar
            .tab_index_by_node
            .contains_key("remote:host:stopped-tab"));
        assert_eq!(
            sidebar.tab_index_by_node.get("remote:host:remote-tab"),
            Some(&1)
        );
    })
    .unwrap();
}

#[test]
fn sidebar_shows_worktree_branches_in_both_views_and_tracks_git_switch_and_missing_via_watcher() {
    use runner_core::protocol::files::{FilesStatusChanged, FILES_STATUS_EVENT};
    use runner_core::protocol::worktree::WorktreeCheckout;
    use std::time::{Duration, Instant};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1213-m2-sidebar-")
        .tempdir()
        .unwrap();
    let repo = temp.path().join("repo");
    let wt_path = repo.join(".worktrees").join("feat-alpha");
    std::fs::create_dir_all(repo.join("crates/sub")).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("crates/sub/file.txt"), "hi\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    git(&repo, &["branch", "feat/beta", "main"]);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/alpha",
            wt_path.to_str().unwrap(),
            "main",
        ],
    );

    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let mut events_sub = core.events.subscribe();

    let project = runner_daemon::repo::project::create(
        &core.db.get().unwrap(),
        "Runner",
        Some(repo.to_str().unwrap()),
    )
    .unwrap();
    let conn = core.db.get().unwrap();
    let p_node = runner_daemon::repo::node::ensure_project_node(&conn, &project.id).unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', '2026-11-17T00:00:00Z', '2026-11-17T00:00:00Z');
         INSERT INTO sessions (id, title, status, agent_runtime, agent_command, project_id, cwd)
             VALUES ('main-chat', 'Main chat', 'running', 'claude-code', 'claude', '{pid}', '{sub}'),
                    ('wt-chat', 'WT chat', 'running', 'claude-code', 'claude', '{pid}', '{wt}');
         INSERT INTO missions (id, crew_id, project_id, title, status, cwd, started_at)
             VALUES ('wt-mission', 'crew', '{pid}', 'WT mission', 'completed', '{wt}', '2026-11-17T00:00:02Z');",
        pid = project.id,
        sub = repo.join("crates/sub").to_string_lossy(),
        wt = wt_path.to_string_lossy(),
    ))
    .unwrap();
    let main_tab = runner_daemon::repo::node::create_tab(
        &conn,
        Some(&p_node.id),
        "Main chat",
        0,
        &PaneLayout::single(Some("main-chat"), &["main-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let wt_tab = runner_daemon::repo::node::create_tab(
        &conn,
        Some(&p_node.id),
        "WT chat",
        1,
        &PaneLayout::single(Some("wt-chat"), &["wt-chat".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    runner_daemon::repo::node::ensure_mission_node(&conn, "wt-mission", Some(&p_node.id)).unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "sidebar-wt",
    );
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));

    fn wait_until(
        visual: &mut VisualTestContext,
        what: &str,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            visual.run_until_parked();
            if ready(visual) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
        }
    }

    let wt_str = wt_path.to_string_lossy().into_owned();
    let main_row_sel: &'static str =
        Box::leak(format!("SIDEBAR_ROW sidebar-tab-{}", main_tab.id).into_boxed_str());
    let wt_row_sel: &'static str =
        Box::leak(format!("SIDEBAR_ROW sidebar-tab-{}", wt_tab.id).into_boxed_str());
    let wt_branch_sel: &'static str =
        Box::leak(format!("SIDEBAR_BRANCH {}", wt_tab.id).into_boxed_str());
    let main_branch_sel: &'static str =
        Box::leak(format!("SIDEBAR_BRANCH {}", main_tab.id).into_boxed_str());
    let mission_branch_sel: &'static str =
        Box::leak("SIDEBAR_BRANCH wt-mission".to_owned().into_boxed_str());

    // Wait for initial worktree resolution + rendered branch subtitle + watcher's initial status event.
    let mut wt_watcher_ready = false;
    wait_until(
        &mut visual,
        "initial worktree branch lines and watcher",
        |v| {
            wt_watcher_ready |= std::iter::from_fn(|| events_sub.try_recv().ok()).any(|event| {
                event.name == FILES_STATUS_EVENT
                    && serde_json::from_value::<FilesStatusChanged>(event.payload).is_ok_and(|u| {
                        runner_core::app_paths::same_checkout_path(&u.root, &wt_path)
                    })
            });
            let cache_ready = store.read_with(v, |store, _| {
            matches!(
                store.worktree_checkout_for(&wt_str, Some(&project.id)),
                Some(WorktreeCheckout::Git { branch: Some(b), missing: false, .. }) if b == "feat/alpha"
            )
        });
            cache_ready
                && wt_watcher_ready
                && v.debug_bounds(wt_branch_sel).is_some()
                && v.debug_bounds(mission_branch_sel).is_some()
                && v.debug_bounds(main_branch_sel).is_none()
        },
    );

    // Projects view: main stays 1 line; worktree rows expand to >= 44 px.
    let main_bounds = visual.debug_bounds(main_row_sel).unwrap();
    let wt_bounds = visual.debug_bounds(wt_row_sel).unwrap();
    assert!(
        wt_bounds.size.height >= px(43.5),
        "expected >= 44px worktree row height, got {:?}",
        wt_bounds.size.height
    );
    assert!(wt_bounds.size.height > main_bounds.size.height);

    // Live git switch inside the worktree updates via #634 watcher.
    git(&wt_path, &["switch", "-q", "feat/beta"]);
    wait_until(&mut visual, "watcher branch update to feat/beta", |v| {
        store.read_with(v, |store, _| {
            matches!(
                store.worktree_checkout_for(&wt_str, Some(&project.id)),
                Some(WorktreeCheckout::Git { branch: Some(b), missing: false, .. }) if b == "feat/beta"
            )
        })
    });

    // Deleting the worktree folder updates to missing · feat/beta via watcher.
    wait_until(
        &mut visual,
        "worktree folder removal",
        |_| match std::fs::remove_dir_all(&wt_path) {
            Ok(()) => true,
            #[cfg(windows)]
            Err(error)
                if error.raw_os_error()
                    == Some(windows::Win32::Foundation::ERROR_SHARING_VIOLATION.0 as i32) =>
            {
                false
            }
            Err(error) => panic!("removing {}: {error}", wt_path.display()),
        },
    );
    wait_until(&mut visual, "watcher missing worktree detection", |v| {
        store.read_with(v, |store, _| {
            matches!(
                store.worktree_checkout_for(&wt_str, Some(&project.id)),
                Some(WorktreeCheckout::Git { missing: true, branch: Some(b), .. }) if b == "feat/beta"
            )
        })
    });

    // Active view renders ACTIVE_LOCATION for all rows without subfolders and keeps missing status.
    host.update(&mut visual, |root, window, cx| {
        root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
    })
    .unwrap();
    let main_active_sel: &'static str =
        Box::leak(format!("ACTIVE_LOCATION {}", main_tab.id).into_boxed_str());
    let wt_active_sel: &'static str =
        Box::leak(format!("ACTIVE_LOCATION {}", wt_tab.id).into_boxed_str());
    wait_until(&mut visual, "Active view location rows", |v| {
        v.debug_bounds(main_active_sel).is_some() && v.debug_bounds(wt_active_sel).is_some()
    });

    // Small Issue 1: missing worktree status stays non-truncated beside a very long project name.
    let wt_active_row_sel: &'static str =
        Box::leak(format!("SIDEBAR_ROW active-{}", wt_tab.id).into_boxed_str());
    let active_missing_sel: &'static str =
        Box::leak(format!("ACTIVE_MISSING_STATUS {}", wt_tab.id).into_boxed_str());
    let long_name = "Very Long Project Name That Must Truncate Before Missing Status Badge Disappears In Narrow Sidebar";
    store.update(&mut visual, |store, _| {
        store.projects.first_mut().unwrap().name = long_name.into();
    });
    wait_until(
        &mut visual,
        "active missing status preserved on truncation",
        |v| {
            let Some(row) = v.debug_bounds(wt_active_row_sel) else {
                return false;
            };
            let Some(badge) = v.debug_bounds(active_missing_sel) else {
                return false;
            };
            badge.size.width > px(20.)
                && badge.origin.x + badge.size.width <= row.origin.x + row.size.width + px(1.)
        },
    );
}

#[test]
fn remote_sidebar_worktrees_show_online_and_fall_back_to_one_line_offline() {
    use crate::surfaces::remote_client::tests::{add_window, choose_host, fixture};
    use runner_core::companion::{Checkout, CheckoutKind, Overview};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::Builder::new()
        .prefix("1213-m2-remote-sb-")
        .tempdir()
        .unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());

    let wt_checkout = Checkout::Git {
        top: r"C:\nonexistent-remote\repo\.worktrees\feat-remote".into(),
        main_checkout: r"C:\nonexistent-remote\repo".into(),
        kind: CheckoutKind::Linked,
        managed: true,
        branch: Some("feat/remote".into()),
        commit: Some("abc1234".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
        auto_base: Some("origin/main".into()),
    };
    let main_checkout = Checkout::Git {
        top: r"C:\nonexistent-remote\repo".into(),
        main_checkout: r"C:\nonexistent-remote\repo".into(),
        kind: CheckoutKind::Main,
        managed: false,
        branch: Some("main".into()),
        commit: Some("abc1234".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
        auto_base: None,
    };
    let mission_checkout = Checkout::Git {
        top: "/nonexistent-remote/repo/.worktrees/m-branch".into(),
        main_checkout: "/nonexistent-remote/repo".into(),
        kind: CheckoutKind::Linked,
        managed: true,
        branch: Some("feat/mission-remote".into()),
        commit: Some("beef123".into()),
        missing: false,
        missing_branch: None,
        candidate_branches: Vec::new(),
        auto_base: Some("origin/main".into()),
    };

    let mut data: Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "p", "name": "Host project"}],
        "tabs": [
            {"id": "main-tab", "project": "p", "name": "Main tab", "pinned": false, "panes": {"session": "s-main"}, "shells": []},
            {"id": "wt-tab", "project": "p", "name": "WT tab", "pinned": false, "panes": {"session": "s-wt"}, "shells": []}
        ],
        "missions": [
            {
                "id": "m-wt",
                "project": "p",
                "title": "Remote mission",
                "crew": "Duo",
                "state": "running",
                "pinned": false,
                "cwd": "/nonexistent-remote/repo/.worktrees/m-branch",
                "members": [],
                "asks": [],
                "shells": []
            }
        ],
        "sessions": {
            "s-main": {"kind": "chat", "title": "Main", "runtime": "codex", "cwd": r"C:\nonexistent-remote\repo", "status": "idle", "unread": false},
            "s-wt": {"kind": "chat", "title": "WT", "runtime": "codex", "cwd": r"C:\nonexistent-remote\repo\.worktrees\feat-remote", "status": "idle", "unread": false}
        }
    }))
    .unwrap();
    data.sessions.get_mut("s-main").unwrap().checkout = Some(main_checkout);
    data.sessions.get_mut("s-wt").unwrap().checkout = Some(wt_checkout);
    data.missions[0].checkout = Some(mission_checkout);

    fake.set_overview(data.clone());
    let window = add_window(&mut cx, &store, temp.path(), "remote-worktrees");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "host", "overview": data}),
    );
    window
        .update(&mut visual, |root, _, cx| {
            if let Some(workspace) = root.remote_client.workspace() {
                workspace.sidebar.update(cx, |sidebar, cx| {
                    if sidebar
                        .settings(cx)
                        .sidebar_collapsed_projects
                        .contains("p")
                    {
                        sidebar.toggle_project("p", cx);
                    }
                });
            }
            cx.notify();
        })
        .unwrap();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    let wt_branch_sel: &'static str = "SIDEBAR_BRANCH wt-tab";
    let main_branch_sel: &'static str = "SIDEBAR_BRANCH main-tab";
    let mission_branch_sel: &'static str = "SIDEBAR_BRANCH m-wt";

    fn wait_until(
        visual: &mut VisualTestContext,
        label: &str,
        mut pred: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            if pred(visual) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "timed out: {label}");
            std::thread::yield_now();
        }
    }

    wait_until(&mut visual, "online remote shows worktree branches", |v| {
        v.debug_bounds(wt_branch_sel).is_some()
            && v.debug_bounds(mission_branch_sel).is_some()
            && v.debug_bounds(main_branch_sel).is_none()
    });
    assert!(
        visual.debug_bounds("REMOTE_SIDEBAR_ROW").is_some(),
        "expected remote sidebar rows"
    );

    // Offline -> immediately falls back to 1 line without showing stale branches.
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "reconnecting"}),
    );
    wait_until(&mut visual, "offline remote falls back to 1 line", |v| {
        v.debug_bounds(wt_branch_sel).is_none() && v.debug_bounds(mission_branch_sel).is_none()
    });

    // Reconnected with updated host checkout -> shows fresh branch without touching local disk.
    if let Some(Checkout::Git { branch, .. }) =
        data.sessions.get_mut("s-wt").unwrap().checkout.as_mut()
    {
        *branch = Some("feat/reconnected".into());
    }
    fake.emit(
        "remote/connection",
        serde_json::json!({"computer": "host", "state": "connected"}),
    );
    fake.emit(
        "remote/overview",
        serde_json::json!({"computer": "host", "overview": data}),
    );
    wait_until(
        &mut visual,
        "reconnected remote worktree line returns",
        |v| v.debug_bounds(wt_branch_sel).is_some(),
    );
}

#[test]
fn remote_project_drag_shows_header_drop_indicator_and_reorders_projects() {
    use crate::surfaces::remote_client::tests::{
        action_trace, add_window, choose_host, enable_front_page, fixture,
    };

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    enable_front_page(&fake);

    let data: runner_core::companion::Overview = serde_json::from_value(serde_json::json!({
        "projects": [
            {"id": "p1", "name": "Alpha"},
            {"id": "p2", "name": "Beta"}
        ],
        "tabs": [
            {
                "id": "root-tab",
                "project": null,
                "name": "Standalone",
                "pinned": false,
                "panes": {"session": "s-root"},
                "shells": []
            }
        ],
        "missions": [],
        "sessions": {
            "s-root": {
                "kind": "chat",
                "title": "Standalone",
                "runtime": "codex",
                "status": "idle",
                "unread": false
            }
        }
    }))
    .unwrap();
    fake.set_overview(data);

    let window = add_window(&mut cx, &store, temp.path(), "remote-project-drag");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();
    let sidebar = window
        .read_with(&cx, |root, _| {
            root.remote_client.workspace().unwrap().sidebar.clone()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1000.), px(800.)));
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    let p1 = visual.debug_bounds("SIDEBAR_PROJECT:p1").unwrap();
    let p2 = visual.debug_bounds("SIDEBAR_PROJECT:p2").unwrap();
    assert!(p2.top() > p1.top(), "expected Beta below Alpha");

    // Drag remote project p2 upward over Alpha's upper and lower header halves.
    let p1_top = gpui::point(p1.center().x, p1.top() + px(1.));
    let p1_bottom = gpui::point(p1.center().x, p1.bottom() - px(1.));
    visual.simulate_mouse_down(p2.center(), MouseButton::Left, gpui::Modifiers::default());
    visual.simulate_mouse_move(
        p2.center() + gpui::point(px(0.), px(-12.)),
        Some(MouseButton::Left),
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_move(p1_top, Some(MouseButton::Left), gpui::Modifiers::default());
    visual.run_until_parked();
    sidebar.read_with(&visual, |sidebar, _| {
        assert_eq!(sidebar.drop_marker.as_deref(), Some("project:p1:false"));
        assert_eq!(
            sidebar.drop_target,
            Some(DropTarget {
                kind: DropKind::Project,
                parent_id: None,
                index: 0,
                group: None,
            })
        );
    });

    visual.simulate_mouse_move(
        p1_bottom,
        Some(MouseButton::Left),
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    sidebar.read_with(&visual, |sidebar, _| {
        assert_eq!(sidebar.drop_marker.as_deref(), Some("project:p1:true"));
        assert_eq!(
            sidebar.drop_target,
            Some(DropTarget {
                kind: DropKind::Project,
                parent_id: None,
                index: 1,
                group: None,
            })
        );
    });

    visual.simulate_mouse_move(p1_top, Some(MouseButton::Left), gpui::Modifiers::default());
    visual.simulate_mouse_up(p1_top, MouseButton::Left, gpui::Modifiers::default());
    visual.run_until_parked();

    assert_eq!(
        action_trace(&fake, "move"),
        [serde_json::json!({
            "id": 0,
            "type": "move",
            "target": {"kind": "project", "id": "p2"},
            "project": null,
            "order": [
                {"kind": "project", "id": "p2"},
                {"kind": "project", "id": "p1"},
                {"kind": "tab", "id": "root-tab"}
            ]
        })]
    );

    // Dragging a remote leaf onto a remote project header still targets the project container.
    let root_tab = visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Standalone")
        .unwrap();
    visual.simulate_mouse_down(
        root_tab.center(),
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_move(
        root_tab.center() + gpui::point(px(0.), px(-12.)),
        Some(MouseButton::Left),
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_move(
        p1.center(),
        Some(MouseButton::Left),
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    sidebar.read_with(&visual, |sidebar, _| {
        assert_eq!(sidebar.drop_marker.as_deref(), Some("container:p1"));
        assert_eq!(
            sidebar.drop_target,
            Some(DropTarget {
                kind: DropKind::Leaf,
                parent_id: Some("p1".into()),
                index: 0,
                group: None,
            })
        );
    });

    visual.simulate_mouse_up(p1.center(), MouseButton::Left, gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        action_trace(&fake, "move").last(),
        Some(&serde_json::json!({
            "id": 0,
            "type": "move",
            "target": {"kind": "tab", "id": "root-tab"},
            "project": "p1",
            "order": [
                {"kind": "tab", "id": "root-tab"}
            ]
        }))
    );
}

#[test]
fn views_first_projection_enforces_pinned_section_status_guardrail_links_and_shortcuts() {
    use crate::app_settings::{PresetKind, SidebarSelection, StatusFlags};
    use runner_core::protocol::status::{
        AgentObservation, AgentStatus, HumanInteraction, Lifecycle, WaitReason,
    };

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let project = store
        .read_with(&cx, |store, _| {
            store
                .client
                .project_create("Alpha".into(), Some("/tmp/1330-alpha".into()))
        })
        .unwrap();
    let conn = pool.get().unwrap();
    let project_node = runner_daemon::repo::node::list(&conn)
        .unwrap()
        .into_iter()
        .find(|node| node.ref_id.as_deref() == Some(project.id.as_str()))
        .unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO sessions(id, title, cwd, status, agent_runtime, agent_command, project_id) VALUES
         ('pin-live', 'Pinned Live', '/tmp/1330-alpha', 'running', 'codex', 'codex', '{pid}'),
         ('pin-stop', 'Pinned Stop', '/tmp/1330-alpha', 'stopped', 'codex', 'codex', '{pid}'),
         ('run-idle', 'Running Idle', '/tmp/1330-alpha', 'running', 'codex', 'codex', '{pid}'),
         ('stop-unread', 'Stopped Unread', '/tmp/1330-alpha', 'stopped', 'codex', 'codex', NULL),
         ('stop-err', 'Stopped Error', '/tmp/1330-alpha', 'stopped', 'codex', 'codex', NULL),
         ('run-approve', 'Needs Approval', '/tmp/1330-alpha', 'running', 'codex', 'codex', NULL),
         ('stop-plain', 'Stopped Plain', '/tmp/1330-alpha', 'stopped', 'codex', 'codex', NULL),
         ('term-live', 'Live Term', '/tmp/1330-alpha', 'running', 'shell', 'shell', NULL);",
        pid = project.id
    ))
    .unwrap();
    let make_tab = |sid: &str, parent: Option<&str>, pos: i64| {
        let layout = PaneLayout::single(Some(sid), &[sid.into()]);
        runner_daemon::repo::node::create_tab(&conn, parent, sid, pos, &layout.serialize().unwrap())
            .unwrap()
    };
    let pin_live = make_tab("pin-live", Some(&project_node.id), 0);
    let pin_stop = make_tab("pin-stop", Some(&project_node.id), 1);
    let run_idle = make_tab("run-idle", Some(&project_node.id), 2);
    let stop_unread = make_tab("stop-unread", None, 0);
    let stop_err = make_tab("stop-err", None, 1);
    let run_approve = make_tab("run-approve", None, 2);
    let stop_plain = make_tab("stop-plain", None, 3);
    let term_live = make_tab("term-live", None, 4);
    runner_daemon::repo::node::set_pinned(&conn, &pin_live.id, true).unwrap();
    runner_daemon::repo::node::set_pinned(&conn, &pin_stop.id, true).unwrap();

    // Link a stopped mission to the pinned live chat so #748 grouping is tested under PINNED.
    conn.execute_batch(&format!(
        "INSERT INTO crews (id, name, created_at, updated_at)
         VALUES ('crew-1330', 'Crew', '2026-12-02T00:00:00Z', '2026-12-02T00:00:00Z');
         INSERT INTO missions (id, crew_id, project_id, title, status, started_at)
         VALUES ('mission-1330', 'crew-1330', '{}', 'Linked Mission', 'completed', '2026-12-02T00:00:00Z');",
        project.id
    ))
    .unwrap();
    let mission_node = runner_daemon::repo::node::ensure_mission_node(
        &conn,
        "mission-1330",
        Some(&project_node.id),
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store
            .client
            .mission_link(runner_core::protocol::MissionLinkInput {
                mission_id: "mission-1330".into(),
                session_id: "pin-live".into(),
                no_report: false,
                caller_session_id: None,
            })
            .unwrap();
        store.projects = store.client.project_list().unwrap();
        store.refresh_sessions(cx);
        store.refresh_nodes(cx).unwrap();
        store.missions = store.client.mission_list_summary_impl(None).unwrap();
        store.session_statuses.insert(
            "pin-live".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "run-idle".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "stop-unread".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                unread_since: Some(1),
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "stop-err".into(),
            AgentStatus {
                lifecycle: Lifecycle::Error,
                error_since: Some(1),
                ..Default::default()
            },
        );
        store.session_statuses.insert(
            "run-approve".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    interactions: vec![HumanInteraction {
                        id: "ask".into(),
                        reason: WaitReason::Approval,
                        owners: Vec::new(),
                        since: 1,
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    });

    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let tabs = store.read_with(&cx, |store, _| TabSet::from_rows(&store.nodes));

    // 1. Active with Pinned section ON (default): pinned rows (running + stopped + linked mission)
    // live only under PINNED with zero duplication below.
    let active_on = store.read_with(&cx, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });
    let proj = sidebar.read_with(&cx, |s, cx| {
        s.resolved_active_projection_for_tabs(&tabs, &active_on, cx)
    });
    let pinned_ids: Vec<&str> = proj
        .pinned
        .iter()
        .flat_map(|item| {
            std::iter::once(item.head.source.node().id.as_str())
                .chain(item.missions.iter().map(|m| m.source.node().id.as_str()))
        })
        .collect();
    let active_ids: Vec<&str> = proj
        .sessions
        .iter()
        .chain(proj.missions.iter())
        .flat_map(|item| {
            std::iter::once(item.head.source.node().id.as_str())
                .chain(item.missions.iter().map(|m| m.source.node().id.as_str()))
        })
        .collect();
    assert!(pinned_ids.contains(&pin_live.id.as_str()));
    assert!(pinned_ids.contains(&pin_stop.id.as_str()));
    assert!(
        pinned_ids.contains(&mission_node.id.as_str()),
        "linked mission stays with its pinned chat under PINNED"
    );
    for id in &pinned_ids {
        assert!(
            !active_ids.contains(id),
            "pinned row {id} must not repeat in SESSIONS/MISSIONS"
        );
    }
    assert!(active_ids.contains(&run_idle.id.as_str()));
    assert!(active_ids.contains(&stop_unread.id.as_str()));
    assert!(active_ids.contains(&stop_err.id.as_str()));
    assert!(active_ids.contains(&run_approve.id.as_str()));
    assert!(active_ids.contains(&term_live.id.as_str()));
    assert!(!active_ids.contains(&stop_plain.id.as_str()));

    // 2. Active with Pinned section OFF: no pinned section, running pinned chat + linked mission
    // move into SESSIONS, stopped pinned chat is hidden when Stopped is off.
    let mut active_off = active_on.clone();
    active_off.pinned_section = false;
    let proj_off = sidebar.read_with(&cx, |s, cx| {
        s.resolved_active_projection_for_tabs(&tabs, &active_off, cx)
    });
    assert!(proj_off.pinned.is_empty());
    let off_ids: Vec<&str> = proj_off
        .sessions
        .iter()
        .chain(proj_off.missions.iter())
        .flat_map(|item| {
            std::iter::once(item.head.source.node().id.as_str())
                .chain(item.missions.iter().map(|m| m.source.node().id.as_str()))
        })
        .collect();
    assert!(off_ids.contains(&pin_live.id.as_str()));
    assert!(off_ids.contains(&mission_node.id.as_str()));
    assert!(!off_ids.contains(&pin_stop.id.as_str()));

    // 3. Attention guardrail: errors and pending approvals stay visible under EVERY Status setting,
    // including all-unchecked, in both Workspace and Active.
    for running in [false, true] {
        for attention in [false, true] {
            for stopped in [false, true] {
                let mut view = active_off.clone();
                view.statuses = StatusFlags {
                    running,
                    attention,
                    stopped,
                };
                let active_res = sidebar.read_with(&cx, |s, cx| {
                    s.resolved_active_projection_for_tabs(&tabs, &view, cx)
                });
                let ids: Vec<&str> = active_res
                    .sessions
                    .iter()
                    .chain(active_res.missions.iter())
                    .flat_map(|item| {
                        std::iter::once(item.head.source.node().id.as_str())
                            .chain(item.missions.iter().map(|m| m.source.node().id.as_str()))
                    })
                    .collect();
                assert!(
                    ids.contains(&stop_err.id.as_str()),
                    "Active must keep error under {:?}",
                    view.statuses
                );
                assert!(
                    ids.contains(&run_approve.id.as_str()),
                    "Active must keep pending approval under {:?}",
                    view.statuses
                );

                let mut proj_view = store.read_with(&cx, |store, _| {
                    store.settings.sidebar.view(PresetKind::Projects)
                });
                proj_view.pinned_section = false;
                proj_view.statuses = view.statuses;
                let proj_rows = sidebar.read_with(&cx, |s, cx| {
                    s.projected_projects_rows_for_tabs(&tabs, &proj_view, cx)
                });
                let proj_ids: Vec<&str> = proj_rows.iter().map(|r| r.node().id.as_str()).collect();
                assert!(
                    proj_ids.contains(&stop_err.id.as_str()),
                    "Projects must keep error under {:?}",
                    view.statuses
                );
                assert!(
                    proj_ids.contains(&run_approve.id.as_str()),
                    "Projects must keep pending approval under {:?}",
                    view.statuses
                );
            }
        }
    }

    // 4. Stopped pinned rows dim in Active's PINNED section, and ⌘1–⌘9 follow visible order
    // (including keeping last_view's order with no pills while in Crews or Roles).
    store.update(&mut cx, |store, _| {
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
    });
    let host = cx.add_window(|_, _| SidebarContentsRenderTest {
        sidebar: sidebar.clone(),
        show_pills: true,
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(240.), px(720.)));
    visual.run_until_parked();
    assert!(visual.debug_bounds("ACTIVE_GROUP_TOGGLE pinned").is_some());
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE sessions")
        .is_some());
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE missions")
        .is_none());
    // Stopped pinned row rendered with theme::faint() text color.
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    visual.refresh().unwrap();
    let pin_stop_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROW active-{}", pin_stop.id).into_boxed_str());
    assert!(visual.debug_bounds(pin_stop_selector).is_some());
    assert_eq!(
        crate::theme_snapshot::recorded_text("SIDEBAR_STOPPED_PINNED_ROW"),
        Some(theme::faint())
    );
    let active_order: Vec<String> = sidebar.read_with(&visual, |s, _| {
        s.numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.clone())
            .collect()
    });
    assert_eq!(active_order[0], pin_live.id);
    assert_eq!(active_order[1], mission_node.id);
    assert_eq!(active_order[2], pin_stop.id);

    // Switching to Crews keeps Active's shortcut numbering and hides pills.
    store.update(&mut visual, |store, _| {
        store.settings.sidebar.select(SidebarSelection::Crews);
    });
    sidebar.update(&mut visual, |s, cx| {
        s.refresh_shortcut_rows(&tabs, cx);
        let order: Vec<String> = s
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.clone())
            .collect();
        assert_eq!(order, active_order);
        assert!(s.visible_tab_shortcut(Some(1), cx).is_none());
    });
}

#[test]
fn cmd_period_cycles_enabled_views_in_configured_order_and_returns_from_team_views() {
    use crate::app_settings::{PresetKind, SidebarSelection};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    store.update(&mut cx, |store, _| {
        store.settings.sidebar.move_view(PresetKind::Active, 0);
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
    });
    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "cycle-order",
    );
    host.update(&mut cx, |root, window, cx| {
        // Configured order is [Active, Projects].
        root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Projects)
        );
        root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active)
        );
        // Enter Crews; ⌘. returns to last_view (Active).
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::Crews
        );
        root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active)
        );
        // Disable Projects: ⌘. stays on Active (the only enabled view).
        root.update_app_settings(cx, true, |settings| {
            settings.sidebar.set_enabled(PresetKind::Projects, false)
        });
        root.switch_sidebar_view(&crate::SwitchSidebarView, window, cx);
        assert_eq!(
            root.front_page_sidebar().read(cx).sidebar_selection(cx),
            SidebarSelection::View(PresetKind::Active)
        );
    })
    .unwrap();
}

#[test]
fn crashed_plain_terminal_and_mixed_tab_shell_respect_guardrail_and_dismissal() {
    use crate::app_settings::{PresetKind, SidebarView, StatusFlags};
    use crate::surfaces::sidebar::logic::{AttentionState, SidebarActivationTarget};
    use runner_core::protocol::status::{AgentStatus, HumanInteraction, Lifecycle, WaitReason};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let conn = pool.get().unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at)
         VALUES ('plain-shell', 'crashed', 'shell', 'zsh', 'Plain shell', '2026-10-15T00:00:00Z'),
                ('mixed-chat', 'running', 'codex', 'codex', 'Mixed chat', '2026-10-15T00:01:00Z'),
                ('mixed-shell', 'crashed', 'shell', 'zsh', 'Mixed shell', '2026-10-15T00:01:00Z');",
    )
    .unwrap();
    let plain_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Plain shell",
        0,
        &PaneLayout::single(Some("plain-shell"), &["plain-shell".into()])
            .serialize()
            .unwrap(),
    )
    .unwrap();
    let mut mixed_layout = PaneLayout::single(Some("mixed-chat"), &["mixed-chat".into()]);
    let right = mixed_layout
        .split("p1", runner_app::pane_layout::SplitOrientation::Row)
        .unwrap();
    mixed_layout.assign_session(&right, "mixed-shell").unwrap();
    let mixed_tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Mixed tab",
        1,
        &mixed_layout.serialize().unwrap(),
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    store.update(&mut cx, |store, _| {
        for id in ["plain-shell", "mixed-shell"] {
            store.session_statuses.insert(
                id.into(),
                AgentStatus {
                    lifecycle: Lifecycle::Error,
                    error_since: Some(10),
                    ..Default::default()
                },
            );
        }
        // Give the sibling agent pane an active approval wait (lower priority than Error)
        // so we prove the crashed baseline shell wins both priority and activation target.
        let mut chat_status = AgentStatus {
            lifecycle: Lifecycle::Running,
            ..Default::default()
        };
        chat_status.observation.interactions.push(HumanInteraction {
            id: "wait-1".into(),
            reason: WaitReason::Approval,
            owners: vec![],
            since: 5,
        });
        store
            .session_statuses
            .insert("mixed-chat".into(), chat_status);
    });

    let tabs = store.read_with(&cx, |store, _| TabSet::from_rows(&store.nodes));
    let nodes = store.read_with(&cx, |store, _| store.nodes.clone());
    let sidebar =
        cx.new(|cx| Sidebar::new(gpui::WeakEntity::new_invalid(), store.clone(), None, cx));

    let projects_none = SidebarView {
        preset: PresetKind::Projects,
        enabled: true,
        pinned_section: false,
        roles_section: true,
        statuses: StatusFlags {
            running: false,
            attention: false,
            stopped: false,
        },
        hosts: Default::default(),
    };
    let active_none = SidebarView {
        preset: PresetKind::Active,
        enabled: true,
        pinned_section: false,
        roles_section: true,
        statuses: StatusFlags {
            running: false,
            attention: false,
            stopped: false,
        },
        hosts: Default::default(),
    };

    // Unacknowledged baseline shell crash stays visible in Projects and Active,
    // yields Error priority over a sibling NeedsYou pane, and targets the crashed shell.
    sidebar.read_with(&cx, |sidebar, cx| {
        let proj_rows = sidebar.projected_projects_rows_for_tabs(&tabs, &projects_none, cx);
        let plain_row = proj_rows
            .iter()
            .find(|row| row.node().id == plain_tab.id)
            .expect("crashed plain terminal must stay visible under empty Status in Projects");
        let mixed_row = proj_rows
            .iter()
            .find(|row| row.node().id == mixed_tab.id)
            .expect(
                "mixed tab with crashed shell must stay visible under empty Status in Projects",
            );
        if let SidebarRow::Tab {
            members, attention, ..
        } = plain_row
        {
            assert_eq!(*attention, AttentionState::Error);
            let rollup = sidebar.tab_status_rollup(members, cx);
            assert_eq!(rollup.priority_value(), 5);
            assert_eq!(rollup.target(), Some("plain-shell"));
        } else {
            panic!("expected plain tab row");
        }
        if let SidebarRow::Tab {
            members, attention, ..
        } = mixed_row
        {
            assert_eq!(
                *attention,
                AttentionState::Error,
                "crashed baseline shell must outrank sibling approval wait in Projects"
            );
            let rollup = sidebar.tab_status_rollup(members, cx);
            assert_eq!(rollup.priority_value(), 5);
            assert_eq!(rollup.target(), Some("mixed-shell"));
        } else {
            panic!("expected mixed tab row");
        }

        let active_proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_none, cx);
        let active_plain = active_proj
            .sessions
            .iter()
            .find(|item| item.head.source.node().id == plain_tab.id)
            .map(|item| &item.head)
            .expect("crashed plain terminal must stay visible under empty Status in Active");
        assert_eq!(
            active_plain.shortcut_row(&nodes).target,
            SidebarActivationTarget::Tab {
                tab_id: plain_tab.id.clone(),
                session_id: "plain-shell".into(),
            }
        );
        let active_mixed = active_proj
            .sessions
            .iter()
            .find(|item| item.head.source.node().id == mixed_tab.id)
            .map(|item| &item.head)
            .expect("mixed tab with crashed shell must stay visible under empty Status in Active");
        assert_eq!(
            active_mixed.shortcut_row(&nodes).target,
            SidebarActivationTarget::Tab {
                tab_id: mixed_tab.id.clone(),
                session_id: "mixed-shell".into(),
            },
            "Active activation target must pick the higher-priority crashed shell pane"
        );
    });

    // Dismissing the shell errors hides the plain terminal and hands the mixed tab back to
    // the sibling approval wait; clearing that approval hides the mixed tab too.
    store.update(&mut cx, |store, _| {
        store
            .session_statuses
            .get_mut("plain-shell")
            .unwrap()
            .error_since = None;
        store
            .session_statuses
            .get_mut("mixed-shell")
            .unwrap()
            .error_since = None;
    });
    sidebar.read_with(&cx, |sidebar, cx| {
        let proj_rows = sidebar.projected_projects_rows_for_tabs(&tabs, &projects_none, cx);
        assert!(
            !proj_rows.iter().any(|row| row.node().id == plain_tab.id),
            "dismissed plain terminal error must hide when Stopped is off"
        );
        let mixed_row = proj_rows
            .iter()
            .find(|row| row.node().id == mixed_tab.id)
            .expect("mixed tab still awaits approval on sibling agent pane");
        if let SidebarRow::Tab {
            members, attention, ..
        } = mixed_row
        {
            assert_eq!(*attention, AttentionState::NeedsYou);
            assert_eq!(
                sidebar.tab_status_rollup(members, cx).target(),
                Some("mixed-chat")
            );
        }
        let active_proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_none, cx);
        assert!(!active_proj
            .sessions
            .iter()
            .any(|item| item.head.source.node().id == plain_tab.id));
        let active_mixed = active_proj
            .sessions
            .iter()
            .find(|item| item.head.source.node().id == mixed_tab.id)
            .map(|item| &item.head)
            .unwrap();
        assert_eq!(
            active_mixed.shortcut_row(&nodes).target,
            SidebarActivationTarget::Tab {
                tab_id: mixed_tab.id.clone(),
                session_id: "mixed-chat".into(),
            }
        );
    });

    // Clearing the remaining approval and stopping the chat hides both rows cleanly.
    store.update(&mut cx, |store, _| {
        store
            .session_statuses
            .get_mut("mixed-chat")
            .unwrap()
            .observation
            .interactions
            .clear();
        store
            .sessions
            .iter_mut()
            .find(|s| s.session_id == "mixed-chat")
            .unwrap()
            .status = SessionStatus::Stopped;
    });
    sidebar.read_with(&cx, |sidebar, cx| {
        assert!(sidebar
            .projected_projects_rows_for_tabs(&tabs, &projects_none, cx)
            .is_empty());
        assert!(sidebar
            .resolved_active_projection_for_tabs(&tabs, &active_none, cx)
            .is_empty());
    });
}

#[test]
fn projects_drag_with_pinned_section_off_and_status_filter_preserves_pins_and_hidden_slots() {
    use crate::app_settings::{PresetKind, StatusFlags};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let proj_dir = temp.path().join("proj-b");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj = runner_daemon::ops::project::project_create(
        &core,
        "Proj B".into(),
        Some(proj_dir.to_string_lossy().into_owned()),
    )
    .unwrap();

    let conn = core.db.get().unwrap();
    let proj_node = runner_daemon::repo::node::list(&conn)
        .unwrap()
        .into_iter()
        .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
        .unwrap();
    let p1_pinned_at = "2026-10-01T00:00:01Z";
    let p2_pinned_at = "2026-10-01T00:00:02Z";
    conn.execute_batch(&format!(
        "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at, pinned_at)
         VALUES ('s-a', 'running', 'codex', 'codex', 'A', '2026-10-15T00:00:00Z', NULL),
                ('s-b', 'stopped', 'codex', 'codex', 'B', '2026-10-15T00:01:00Z', NULL),
                ('s-c', 'running', 'codex', 'codex', 'C', '2026-10-15T00:02:00Z', NULL),
                ('s-d', 'running', 'codex', 'codex', 'D', '2026-10-15T00:03:00Z', NULL),
                ('s-p1', 'running', 'codex', 'codex', 'P1', '2026-10-15T00:04:00Z', '{p1_pinned_at}'),
                ('s-p2', 'running', 'codex', 'codex', 'P2', '2026-10-15T00:05:00Z', '{p2_pinned_at}'),
                ('s-in-proj', 'running', 'codex', 'codex', 'InProj', '2026-10-15T00:06:00Z', NULL);"
    ))
    .unwrap();
    let mk_tab = |id: &str, name: &str, parent: Option<&str>, pos: i64| {
        runner_daemon::repo::node::create_tab(
            &conn,
            parent,
            name,
            pos,
            &PaneLayout::single(Some(id), &[id.into()])
                .serialize()
                .unwrap(),
        )
        .unwrap()
    };
    let a = mk_tab("s-a", "A", None, 0);
    let b = mk_tab("s-b", "B", None, 1);
    let c = mk_tab("s-c", "C", None, 2);
    let d = mk_tab("s-d", "D", None, 3);
    let p1 = mk_tab("s-p1", "P1", None, 4);
    let p2 = mk_tab("s-p2", "P2", None, 5);
    let in_proj = mk_tab("s-in-proj", "InProj", Some(&proj_node.id), 0);
    runner_daemon::repo::node::set_pinned(&conn, &p1.id, true).unwrap();
    runner_daemon::repo::node::set_pinned(&conn, &p2.id, true).unwrap();
    drop(conn);

    let read_pinned_at = |session_id: &str| -> Option<String> {
        let conn = core.db.get().unwrap();
        conn.query_row(
            "SELECT pinned_at FROM sessions WHERE id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .unwrap()
    };

    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
        // Hide Stopped so B is hidden, and turn Pinned section off so P1/P2 sit in RECENTS.
        store.update_settings(
            |settings| {
                let projects = settings.sidebar.view_mut(PresetKind::Projects).unwrap();
                projects.pinned_section = false;
                projects.statuses = StatusFlags {
                    running: true,
                    attention: true,
                    stopped: false,
                };
                true
            },
            false,
            cx,
        );
    });
    cx.run_until_parked();

    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "drag-filtered-unpinned-section",
    );
    let sidebar = host.read_with(&cx, |root, _| root.sidebar.clone()).unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);

    // Visible RECENTS order with Pinned section off: pinned first [p1, p2], then unpinned [a, c, d].
    let visible = vec![
        p1.id.clone(),
        p2.id.clone(),
        a.id.clone(),
        c.id.clone(),
        d.id.clone(),
    ];

    // 1. Visible no-op drop across a hidden sibling: dropping A immediately before C must NOT
    //    shift hidden B out of slot 1 and must NOT touch any pin metadata.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(a.id.clone(), cx);
            sidebar.update_row_drop_target(
                &a.id,
                DropKind::Leaf,
                None,
                &visible,
                &c.id,
                false,
                format!("leaf:{}:false", c.id),
                None,
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop(&a.id, window, cx);
        });
    });
    visual.run_until_parked();

    let unpinned_root_ids = || -> Vec<String> {
        let mut leaves: Vec<_> = runner_daemon::repo::node::list(&core.db.get().unwrap())
            .unwrap()
            .into_iter()
            .filter(|n| {
                n.node_type == NodeType::Tab && n.parent_id.is_none() && n.pinned_position.is_none()
            })
            .collect();
        leaves.sort_by_key(|n| n.position);
        leaves.into_iter().map(|n| n.id).collect()
    };
    assert_eq!(
        unpinned_root_ids(),
        vec![a.id.clone(), b.id.clone(), c.id.clone(), d.id.clone()],
        "visible no-op drop before C must preserve [A, hidden B, C, D]"
    );

    // 2. Filtered unpinned reorder: drag D ahead of C while B is hidden -> [A, B, D, C].
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(d.id.clone(), cx);
            sidebar.update_row_drop_target(
                &d.id,
                DropKind::Leaf,
                None,
                &visible,
                &c.id,
                false,
                format!("leaf:{}:false", c.id),
                None,
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop(&d.id, window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(
        unpinned_root_ids(),
        vec![a.id.clone(), b.id.clone(), d.id.clone(), c.id.clone()]
    );
    assert_eq!(read_pinned_at("s-p1").as_deref(), Some(p1_pinned_at));
    assert_eq!(read_pinned_at("s-p2").as_deref(), Some(p2_pinned_at));

    // 3. Pinned sibling reorder within the same scope (Pinned section off): drag P2 before P1
    //    via reorder_pinned without toggling pins or rewriting pinned_at.
    let visible_after_d = vec![
        p1.id.clone(),
        p2.id.clone(),
        a.id.clone(),
        d.id.clone(),
        c.id.clone(),
    ];
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(p2.id.clone(), cx);
            sidebar.update_row_drop_target(
                &p2.id,
                DropKind::Leaf,
                None,
                &visible_after_d,
                &p1.id,
                false,
                format!("leaf:{}:false", p1.id),
                None,
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop(&p2.id, window, cx);
        });
    });
    visual.run_until_parked();
    let pinned_ids = || -> Vec<String> {
        let mut rows: Vec<_> = runner_daemon::repo::node::list(&core.db.get().unwrap())
            .unwrap()
            .into_iter()
            .filter(|n| n.pinned_position.is_some())
            .collect();
        rows.sort_by_key(|n| n.pinned_position);
        rows.into_iter().map(|n| n.id).collect()
    };
    assert_eq!(pinned_ids(), vec![p2.id.clone(), p1.id.clone()]);
    assert_eq!(read_pinned_at("s-p1").as_deref(), Some(p1_pinned_at));
    assert_eq!(read_pinned_at("s-p2").as_deref(), Some(p2_pinned_at));

    // 4. Cross-folder reparent of a pinned row with stale global pin set: insert a third pin
    //    into another project behind store's back so the global pin snapshot is stale. Hovering
    //    another project's row is rejected (no misleading cross-folder pin-slot line); dropping
    //    onto Proj B's folder header commits a single atomic move_item without touching pins.
    let proj_c_dir = temp.path().join("proj-c");
    std::fs::create_dir_all(&proj_c_dir).unwrap();
    let proj_c = runner_daemon::ops::project::project_create(
        &core,
        "Proj C".into(),
        Some(proj_c_dir.to_string_lossy().into_owned()),
    )
    .unwrap();
    let p3_pinned_at = "2026-10-01T00:00:03Z";
    let p3 = {
        let conn = core.db.get().unwrap();
        let proj_c_node = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(proj_c.id.as_str()))
            .unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at, pinned_at)
             VALUES ('s-p3', 'running', 'codex', 'codex', 'P3', '2026-10-15T00:06:30Z', '{p3_pinned_at}');"
        ))
        .unwrap();
        let node = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_c_node.id),
            "P3",
            0,
            &PaneLayout::single(Some("s-p3"), &["s-p3".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        runner_daemon::repo::node::set_pinned(&conn, &node.id, true).unwrap();
        node
    };
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(p1.id.clone(), cx);
            // Hovering an unpinned row in another folder must NOT offer an inline pin slot.
            sidebar.update_row_drop_target(
                &p1.id,
                DropKind::Leaf,
                Some(&proj_node.id),
                std::slice::from_ref(&in_proj.id),
                &in_proj.id,
                false,
                format!("leaf:{}:false", in_proj.id),
                None,
                cx,
            );
            assert!(sidebar.drop_target.is_none());
            // Hovering Proj B's folder header offers a single-write container move.
            sidebar.update_project_container_drop_target(
                &p1.id,
                &proj_node.id,
                std::slice::from_ref(&in_proj.id),
                cx,
            );
            assert!(
                sidebar.drop_target.is_some(),
                "pinned row must reparent onto another project container when Pinned section is off"
            );
            assert_eq!(
                sidebar.drop_marker.as_deref(),
                Some(format!("container:{}", proj_node.id).as_str())
            );
            sidebar.commit_sidebar_drop(&p1.id, window, cx);
        });
    });
    visual.run_until_parked();
    let persisted = runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap();
    let p1_after = persisted.iter().find(|n| n.id == p1.id).unwrap();
    assert_eq!(p1_after.parent_id.as_deref(), Some(proj_node.id.as_str()));
    assert_eq!(
        pinned_ids(),
        vec![p2.id.clone(), p1.id.clone(), p3.id.clone()]
    );
    assert_eq!(read_pinned_at("s-p1").as_deref(), Some(p1_pinned_at));
    assert_eq!(read_pinned_at("s-p2").as_deref(), Some(p2_pinned_at));
    assert_eq!(read_pinned_at("s-p3").as_deref(), Some(p3_pinned_at));

    // Also verify moving a pinned row back out of a project onto the rendered RECENTS header
    // via real mouse drag works atomically without layout shift, and crossing a project header
    // does not leave a stale project drop target.
    let p1_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROW sidebar-tab-{}", p1.id).into_boxed_str());
    let p1_bounds = visual
        .debug_bounds(p1_selector)
        .expect("P1 row rendered inside Proj B");
    let p2_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROW sidebar-tab-{}", p2.id).into_boxed_str());
    let p2_before_drag = visual
        .debug_bounds(p2_selector)
        .expect("P2 row rendered inside populated RECENTS");
    let recents_before = visual
        .debug_bounds("SIDEBAR_SECTION:Recents")
        .or_else(|| visual.debug_bounds("SIDEBAR_SECTION:RECENTS"))
        .expect("RECENTS header bounds rendered");
    let drag_start = p1_bounds.center();
    let drag_mid = gpui::point(drag_start.x, drag_start.y + px(8.));
    let drag_end = recents_before.center();
    visual.simulate_mouse_move(drag_start, None, Default::default());
    visual.simulate_mouse_down(drag_start, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(drag_mid, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    let recents_during = visual
        .debug_bounds("SIDEBAR_SECTION:Recents")
        .or_else(|| visual.debug_bounds("SIDEBAR_SECTION:RECENTS"))
        .expect("RECENTS header bounds during drag");
    assert_eq!(
        recents_during.top(),
        recents_before.top(),
        "starting a sidebar drag must not shift RECENTS vertically"
    );
    visual.simulate_mouse_move(drag_end, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    let recents_marker = visual.read(|cx| sidebar.read(cx).drop_marker.clone());
    assert_eq!(recents_marker.as_deref(), Some("container:root"));
    let recents_highlighted = visual
        .debug_bounds("SIDEBAR_SECTION:Recents")
        .or_else(|| visual.debug_bounds("SIDEBAR_SECTION:RECENTS"))
        .expect("RECENTS header bounds while highlighted");
    let p2_while_highlighted = visual
        .debug_bounds(p2_selector)
        .expect("P2 bounds while RECENTS is highlighted");
    assert_eq!(
        recents_highlighted.top(),
        recents_before.top(),
        "highlighting RECENTS header must not shift RECENTS header vertically"
    );
    assert_eq!(
        p2_while_highlighted.top(),
        p2_before_drag.top(),
        "highlighting RECENTS header must not shift populated RECENTS rows vertically"
    );
    visual.simulate_mouse_up(drag_end, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    let p1_back = runner_daemon::repo::node::list(&core.db.get().unwrap())
        .unwrap()
        .into_iter()
        .find(|n| n.id == p1.id)
        .unwrap();
    assert_eq!(p1_back.parent_id, None);
    assert_eq!(
        pinned_ids(),
        vec![p2.id.clone(), p1.id.clone(), p3.id.clone()]
    );
    assert_eq!(read_pinned_at("s-p1").as_deref(), Some(p1_pinned_at));

    // Refresh store so Proj C is visible, move P1 into Proj B, then drag P1 over Proj C's
    // header and out into the margin gap above RECENTS: leaving Proj C must clear container:Proj C
    // so releasing in the gap does NOT wrongly reparent P1 into Proj C.
    store.update(&mut visual, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(p1.id.clone(), cx);
            sidebar.update_project_container_drop_target(
                &p1.id,
                &proj_node.id,
                std::slice::from_ref(&in_proj.id),
                cx,
            );
            sidebar.commit_sidebar_drop(&p1.id, window, cx);
        });
    });
    visual.run_until_parked();
    let proj_c_node_id = runner_daemon::repo::node::list(&core.db.get().unwrap())
        .unwrap()
        .into_iter()
        .find(|n| n.ref_id.as_deref() == Some(proj_c.id.as_str()))
        .unwrap()
        .id;
    let p1_in_b = visual
        .debug_bounds(p1_selector)
        .expect("P1 rendered in Proj B");
    let proj_c_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROW sidebar-project-{}", proj_c.id).into_boxed_str());
    let proj_c_bounds = visual
        .debug_bounds(proj_c_selector)
        .expect("Proj C header rendered");
    let recents_now = visual
        .debug_bounds("SIDEBAR_SECTION:Recents")
        .or_else(|| visual.debug_bounds("SIDEBAR_SECTION:RECENTS"))
        .expect("RECENTS header bounds");
    let p2_before_cross = visual
        .debug_bounds(p2_selector)
        .expect("P2 row bounds before cross-project drag");
    let gap_above_recents = gpui::point(recents_now.center().x, recents_now.top() - px(8.));
    let cross_mid = gpui::point(p1_in_b.center().x, p1_in_b.center().y + px(8.));
    visual.simulate_mouse_down(
        p1_in_b.center(),
        gpui::MouseButton::Left,
        Default::default(),
    );
    visual.run_until_parked();
    visual.simulate_mouse_move(cross_mid, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(
        proj_c_bounds.center(),
        Some(gpui::MouseButton::Left),
        Default::default(),
    );
    visual.run_until_parked();
    assert_eq!(
        visual
            .read(|cx| sidebar.read(cx).drop_marker.clone())
            .as_deref(),
        Some(format!("container:{proj_c_node_id}").as_str())
    );
    assert_eq!(
        visual
            .debug_bounds("SIDEBAR_SECTION:Recents")
            .or_else(|| visual.debug_bounds("SIDEBAR_SECTION:RECENTS"))
            .unwrap()
            .top(),
        recents_now.top(),
        "highlighting Proj C header must not shift RECENTS vertically"
    );
    assert_eq!(
        visual.debug_bounds(p2_selector).unwrap().top(),
        p2_before_cross.top(),
        "highlighting Proj C header must not shift RECENTS rows vertically"
    );
    visual.simulate_mouse_move(
        gap_above_recents,
        Some(gpui::MouseButton::Left),
        Default::default(),
    );
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| sidebar.read(cx).drop_marker.clone()),
        None,
        "leaving Proj C into the gap above RECENTS must clear stale container:Proj C"
    );
    visual.simulate_mouse_move(
        recents_now.center(),
        Some(gpui::MouseButton::Left),
        Default::default(),
    );
    visual.run_until_parked();
    assert_eq!(
        visual
            .read(|cx| sidebar.read(cx).drop_marker.clone())
            .as_deref(),
        Some("container:root"),
        "continuing onto RECENTS after crossing Proj C must target RECENTS, not Proj C"
    );
    visual.simulate_mouse_up(
        recents_now.center(),
        gpui::MouseButton::Left,
        Default::default(),
    );
    visual.run_until_parked();
    let p1_after_cross = runner_daemon::repo::node::list(&core.db.get().unwrap())
        .unwrap()
        .into_iter()
        .find(|n| n.id == p1.id)
        .unwrap();
    assert_eq!(
        p1_after_cross.parent_id, None,
        "dropping onto RECENTS after crossing Proj C must move P1 to RECENTS, not Proj C"
    );
    assert_eq!(read_pinned_at("s-p1").as_deref(), Some(p1_pinned_at));

    // Move P1 back into Proj B for the failed stale-unpinned-order check below.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(p1.id.clone(), cx);
            sidebar.update_project_container_drop_target(
                &p1.id,
                &proj_node.id,
                std::slice::from_ref(&in_proj.id),
                cx,
            );
            sidebar.commit_sidebar_drop(&p1.id, window, cx);
        });
    });
    visual.run_until_parked();

    // 5. Failed drop (stale destination order): insert an extra unpinned tab into Proj B behind
    //    store's back, then try reparenting P2 onto Proj B. Failure must leave all pins,
    //    pinned_at timestamps, and parent positions untouched.
    {
        let conn = core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at)
             VALUES ('s-stale', 'running', 'codex', 'codex', 'Stale', '2026-10-15T00:07:00Z');",
        )
        .unwrap();
        let _ = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node.id),
            "Stale",
            1,
            &PaneLayout::single(Some("s-stale"), &["s-stale".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
    }
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(p2.id.clone(), cx);
            sidebar.update_project_container_drop_target(
                &p2.id,
                &proj_node.id,
                &[p1.id.clone(), in_proj.id.clone()],
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop(&p2.id, window, cx);
        });
    });
    visual.run_until_parked();

    let after_fail = runner_daemon::repo::node::list(&core.db.get().unwrap()).unwrap();
    let p2_after_fail = after_fail.iter().find(|n| n.id == p2.id).unwrap();
    assert_eq!(
        p2_after_fail.parent_id, None,
        "failed drop must leave P2 in its original parent"
    );
    assert_eq!(
        pinned_ids(),
        vec![p2.id.clone(), p1.id.clone(), p3.id.clone()]
    );
    assert_eq!(read_pinned_at("s-p1").as_deref(), Some(p1_pinned_at));
    assert_eq!(read_pinned_at("s-p2").as_deref(), Some(p2_pinned_at));
    assert_eq!(read_pinned_at("s-p3").as_deref(), Some(p3_pinned_at));
    assert_eq!(
        unpinned_root_ids(),
        vec![a.id.clone(), b.id.clone(), d.id.clone(), c.id.clone()],
        "failed drop must not disturb existing parent positions"
    );
}

#[test]
fn projects_shortcuts_and_pills_follow_pinned_first_order_with_pinned_section_off() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use gpui::{px, size};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let proj_dir = temp.path().join("proj-shortcuts");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj = runner_daemon::ops::project::project_create(
        &core,
        "Proj Shortcuts".into(),
        Some(proj_dir.to_string_lossy().into_owned()),
    )
    .unwrap();

    let conn = core.db.get().unwrap();
    let proj_node = runner_daemon::repo::node::list(&conn)
        .unwrap()
        .into_iter()
        .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
        .unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, project_id, started_at)
         VALUES ('s-proj-a', 'running', 'codex', 'codex', 'Folder A', '{}', '2026-10-15T00:00:00Z'),
                ('s-proj-pin', 'running', 'codex', 'codex', 'Folder Pin', '{}', '2026-10-15T00:01:00Z'),
                ('s-rec-r', 'running', 'codex', 'codex', 'Recent R', NULL, '2026-10-15T00:02:00Z'),
                ('s-rec-pin', 'running', 'codex', 'codex', 'Recent Pin', NULL, '2026-10-15T00:03:00Z');",
        proj.id, proj.id
    ))
    .unwrap();
    let mk_tab = |sid: &str, title: &str, parent: Option<&str>, pos: i64| {
        runner_daemon::repo::node::create_tab(
            &conn,
            parent,
            title,
            pos,
            &PaneLayout::single(Some(sid), &[sid.into()])
                .serialize()
                .unwrap(),
        )
        .unwrap()
    };
    // Deliberately disagree between parent `position` and pin order:
    // unpinned rows have position 0 while pinned rows have higher positions (4 and 3).
    let folder_a = mk_tab("s-proj-a", "Folder A", Some(&proj_node.id), 0);
    let folder_pin = mk_tab("s-proj-pin", "Folder Pin", Some(&proj_node.id), 4);
    let recent_r = mk_tab("s-rec-r", "Recent R", None, 0);
    let recent_pin = mk_tab("s-rec-pin", "Recent Pin", None, 3);
    runner_daemon::repo::node::set_pinned(&conn, &folder_pin.id, true).unwrap();
    runner_daemon::repo::node::set_pinned(&conn, &recent_pin.id, true).unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .select(SidebarSelection::View(PresetKind::Projects));
                settings
                    .sidebar
                    .view_mut(PresetKind::Projects)
                    .unwrap()
                    .pinned_section = false;
                true
            },
            false,
            cx,
        );
    });
    cx.run_until_parked();

    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "projects-pinned-first-shortcuts",
    );
    let sidebar = host.read_with(&cx, |root, _| root.sidebar.clone()).unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(900.)));
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.shortcut_pills = logic::ShortcutPillState::Shown;
            cx.notify();
        });
        window.activate_window();
    });
    visual.run_until_parked();

    let expected_order = vec![
        folder_pin.id.clone(),
        folder_a.id.clone(),
        recent_pin.id.clone(),
        recent_r.id.clone(),
    ];
    sidebar.read_with(&visual, |sidebar, _| {
        let numbered: Vec<String> = sidebar
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.clone())
            .collect();
        assert_eq!(
            numbered, expected_order,
            "shortcut walk must match pinned-first draw order when Pinned section is off"
        );
        for (idx, id) in expected_order.iter().enumerate() {
            assert_eq!(
                sidebar.tab_index_by_node.get(id).copied(),
                Some((idx + 1) as u8)
            );
        }
    });

    // Drawn pills 1..=4 must sit top-to-bottom in exact pinned-first order.
    let pill_1 = visual.debug_bounds("SIDEBAR_SHORTCUT_1").unwrap();
    let pill_2 = visual.debug_bounds("SIDEBAR_SHORTCUT_2").unwrap();
    let pill_3 = visual.debug_bounds("SIDEBAR_SHORTCUT_3").unwrap();
    let pill_4 = visual.debug_bounds("SIDEBAR_SHORTCUT_4").unwrap();
    assert!(pill_1.top() < pill_2.top());
    assert!(pill_2.top() < pill_3.top());
    assert!(pill_3.top() < pill_4.top());

    // Number-key selection opens the pinned row first (1 -> folder_pin, 2 -> folder_a, 3 -> recent_pin).
    visual.dispatch_action(crate::SelectTab1);
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(root.tabs.active_tab_id(), Some(folder_pin.id.as_str()));
    })
    .unwrap();
    visual.dispatch_action(crate::SelectTab2);
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(root.tabs.active_tab_id(), Some(folder_a.id.as_str()));
    })
    .unwrap();
    visual.dispatch_action(crate::SelectTab3);
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(root.tabs.active_tab_id(), Some(recent_pin.id.as_str()));
    })
    .unwrap();

    // Switching to Crews hides shortcut pills while keeping the exact pinned-first ⌘1..⌘4 mapping.
    host.update(&mut visual, |root, window, cx| {
        root.select_sidebar_view(SidebarSelection::Crews, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("SIDEBAR_SHORTCUT_1").is_none(),
        "no shortcut pills may render while Crews view is active"
    );
    visual.dispatch_action(crate::SelectTab1);
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(
            root.tabs.active_tab_id(),
            Some(folder_pin.id.as_str()),
            "Crews must retain the pinned-first Projects mapping for ⌘1"
        );
    })
    .unwrap();
    visual.dispatch_action(crate::SelectTab2);
    visual.run_until_parked();
    host.read_with(&visual, |root, _| {
        assert_eq!(
            root.tabs.active_tab_id(),
            Some(folder_a.id.as_str()),
            "Crews must retain the pinned-first Projects mapping for ⌘2"
        );
    })
    .unwrap();
}

#[test]
fn capability_rejection_clears_cached_drop_target_without_mutation() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::surfaces::remote_client::tests::{
        action_trace, add_window, choose_host, enable_front_page, fixture, overview,
    };
    use runner_core::companion::{Project, SidebarNode, SidebarNodeKind};

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = fixture(&mut cx, temp.path());
    // Host supports `move` but does NOT support `reorderPinned`.
    enable_front_page(&fake);
    fake.without_features(&["reorderPinned"]);

    let mut ov = overview();
    ov.projects = vec![
        Project {
            id: "proj-a".into(),
            name: "Project A".into(),
        },
        Project {
            id: "proj-b".into(),
            name: "Project B".into(),
        },
    ];
    let mut second_tab = ov.tabs[0].clone();
    second_tab.id = "pin-2".into();
    second_tab.name = "Pin 2".into();
    second_tab.project = Some("proj-a".into());
    second_tab.pinned = true;
    ov.tabs[0].id = "pin-1".into();
    ov.tabs[0].name = "Pin 1".into();
    ov.tabs[0].project = Some("proj-a".into());
    ov.tabs[0].pinned = true;
    ov.tabs.push(second_tab);
    ov.sidebar = Some(vec![
        SidebarNode {
            kind: SidebarNodeKind::Project,
            id: "proj-a".into(),
            parent: None,
            position: 0,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Project,
            id: "proj-b".into(),
            parent: None,
            position: 1,
            pinned_position: None,
        },
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "pin-1".into(),
            parent: Some("proj-a".into()),
            position: 0,
            pinned_position: Some(0),
        },
        SidebarNode {
            kind: SidebarNodeKind::Tab,
            id: "pin-2".into(),
            parent: Some("proj-a".into()),
            position: 1,
            pinned_position: Some(1),
        },
    ]);
    fake.set_overview(ov);

    let window = add_window(&mut cx, &store, temp.path(), "cap-reject-clears-drop");
    window.update(&mut cx, choose_host).unwrap();
    cx.run_until_parked();

    let sidebar = window
        .read_with(&cx, |root, _| root.front_page_sidebar())
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.update(|_, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.update_app_settings(cx, false, |s| {
                s.sidebar
                    .select(SidebarSelection::View(PresetKind::Projects));
                s.sidebar
                    .view_mut(PresetKind::Projects)
                    .unwrap()
                    .pinned_section = false;
                true
            });
        });
    });
    visual.run_until_parked();

    // 1. Hover Project B's header (valid: `move` is supported) -> caches container drop target.
    // 2. Hover sibling `pin-2` inside Project A (ineligible: `reorderPinned` unsupported) ->
    //    must clear the cached target and marker rather than leaving Project B cached.
    // 3. Release (`commit_sidebar_drop`) -> zero `move` or `reorderPinned` requests sent.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag("pin-1".into(), cx);
            sidebar.update_project_container_drop_target("pin-1", "proj-b", &[], cx);
            assert!(sidebar.drop_target.is_some());
            assert_eq!(sidebar.drop_marker.as_deref(), Some("container:proj-b"));

            sidebar.update_row_drop_target(
                "pin-1",
                DropKind::Leaf,
                Some("proj-a"),
                &["pin-1".into(), "pin-2".into()],
                "pin-2",
                true,
                "leaf:pin-2:true".into(),
                None,
                cx,
            );
            assert!(
                sidebar.drop_target.is_none(),
                "unsupported hover must clear previously cached drop_target"
            );
            assert!(
                sidebar.drop_marker.is_none(),
                "unsupported hover must clear previously cached drop_marker"
            );

            sidebar.commit_sidebar_drop("pin-1", window, cx);
        });
    });
    visual.run_until_parked();

    assert!(
        action_trace(&fake, "move").is_empty(),
        "releasing over an unsupported hover must not execute the previously cached move"
    );
    assert!(action_trace(&fake, "reorderPinned").is_empty());
}

#[test]
fn empty_recents_container_highlight_causes_zero_vertical_shift() {
    use crate::app_settings::PresetKind;
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};
    use runner_app::pane_layout::PaneLayout;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let proj_dir = temp.path().join("proj-a");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj = runner_daemon::ops::project::project_create(
        &core,
        "Proj A".into(),
        Some(proj_dir.to_string_lossy().into_owned()),
    )
    .unwrap();
    let pin = {
        let conn = core.db.get().unwrap();
        let proj_node = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.ref_id.as_deref() == Some(proj.id.as_str()))
            .unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at)
             VALUES ('s-pin', 'running', 'codex', 'codex', 'Direct pin', '2026-10-15T00:01:00Z');",
        )
        .unwrap();
        let node = runner_daemon::repo::node::create_tab(
            &conn,
            Some(&proj_node.id),
            "Direct pin",
            0,
            &PaneLayout::single(Some("s-pin"), &["s-pin".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        runner_daemon::repo::node::set_pinned(&conn, &node.id, true).unwrap();
        node
    };

    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        store.update_settings(
            |settings| {
                settings
                    .sidebar
                    .view_mut(PresetKind::Projects)
                    .unwrap()
                    .pinned_section = false;
                true
            },
            false,
            cx,
        );
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "empty-recents-zero-shift".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();
    let pin_selector: &'static str =
        Box::leak(format!("SIDEBAR_ROW sidebar-tab-{}", pin.id).into_boxed_str());
    let pin_initial = visual
        .debug_bounds(pin_selector)
        .expect("pinned project row rendered");
    visual.simulate_click(pin_initial.center(), Default::default());
    visual.run_until_parked();
    let pin_bounds = visual
        .debug_bounds(pin_selector)
        .expect("pinned project row rendered after select");
    let recents_before = visual
        .debug_bounds("SIDEBAR_SECTION:Recents")
        .or_else(|| visual.debug_bounds("SIDEBAR_SECTION:RECENTS"))
        .expect("RECENTS header bounds");
    let empty_before = visual
        .debug_bounds("SIDEBAR_EMPTY_ROOT_LABEL")
        .expect("empty RECENTS label rendered");

    let start = pin_bounds.center();
    let mid = gpui::point(start.x, start.y + px(8.));
    visual.simulate_mouse_move(start, None, Default::default());
    visual.simulate_mouse_down(start, gpui::MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(mid, Some(gpui::MouseButton::Left), Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(
        recents_before.center(),
        Some(gpui::MouseButton::Left),
        Default::default(),
    );
    visual.run_until_parked();

    assert_eq!(
        visual
            .read(|cx| sidebar.read(cx).drop_marker.clone())
            .as_deref(),
        Some("container:root")
    );
    let recents_held = visual
        .debug_bounds("SIDEBAR_SECTION:Recents")
        .or_else(|| visual.debug_bounds("SIDEBAR_SECTION:RECENTS"))
        .expect("RECENTS header bounds while held");
    let empty_held = visual
        .debug_bounds("SIDEBAR_EMPTY_ROOT_LABEL")
        .expect("empty RECENTS label bounds while held");
    assert_eq!(
        recents_held.top(),
        recents_before.top(),
        "holding container:root highlight must not shift RECENTS header"
    );
    assert_eq!(
        empty_held.top(),
        empty_before.top(),
        "holding container:root highlight must not shift empty 'No chats yet.' label"
    );

    visual.simulate_mouse_up(
        recents_before.center(),
        gpui::MouseButton::Left,
        Default::default(),
    );
    visual.run_until_parked();
    let persisted = runner_daemon::repo::node::list(&core.db.get().unwrap())
        .unwrap()
        .into_iter()
        .find(|n| n.id == pin.id)
        .unwrap();
    assert_eq!(persisted.parent_id, None);
    assert!(persisted.pinned_position.is_some());
}

#[test]
fn inline_project_editor_create_autofill_clear_tab_cancel_and_palette() {
    use crate::app_settings::{PresetKind, SidebarSelection};
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let bound_dir = temp.path().join("api-server");
    std::fs::create_dir_all(&bound_dir).unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "inline-project-create".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    // 1. Click PROJECTS + -> opens 2-line inline editor, Enter creates unbound project.
    let plus = visual
        .debug_bounds("SIDEBAR_NEW_PROJECT")
        .expect("PROJECTS + rendered");
    visual.simulate_click(plus.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_PROJECT_EDITOR").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_PROJECT_EDITOR_BROWSE")
        .is_some());

    visual.simulate_input("Research");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();

    assert!(visual.debug_bounds("SIDEBAR_PROJECT_EDITOR").is_none());
    let projects = runner_daemon::repo::project::list(&core.db.get().unwrap()).unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].name, "Research");
    assert_eq!(projects[0].cwd, None);

    // 2. Open again -> apply dir auto-fills blank name, Tab cycles focus, Space on x clears, Esc cancels.
    let plus = visual.debug_bounds("SIDEBAR_NEW_PROJECT").unwrap();
    visual.simulate_click(plus.center(), Default::default());
    visual.run_until_parked();
    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_apply_project_editor_dir(
                bound_dir.to_string_lossy().into_owned(),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();

    assert_eq!(
        visual.read(|cx| sidebar.read(cx).project_editor_name(cx)),
        Some("api-server".into())
    );
    assert_eq!(
        visual.read(|cx| sidebar
            .read(cx)
            .project_editor_cwd()
            .flatten()
            .map(str::to_owned)),
        Some(bound_dir.to_string_lossy().into_owned())
    );
    assert!(visual
        .debug_bounds("SIDEBAR_PROJECT_EDITOR_CLEAR")
        .is_some());

    // Tab: name -> browse -> clear; Space on clear removes cwd back to None.
    let (name_focus, browse_focus, clear_focus) = visual
        .read(|cx| sidebar.read(cx).project_editor_focus_handles(cx))
        .unwrap();
    assert!(visual.update(|window, _| name_focus.is_focused(window)));
    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    assert!(visual.update(|window, _| browse_focus.is_focused(window)));
    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    assert!(visual.update(|window, _| clear_focus.is_focused(window)));
    visual.simulate_keystrokes("space");
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| {
            sidebar
                .read(cx)
                .project_editor_cwd()
                .map(|cwd| cwd.map(str::to_owned))
        }),
        Some(None)
    );
    assert!(visual
        .debug_bounds("SIDEBAR_PROJECT_EDITOR_CLEAR")
        .is_none());

    // Esc cancels without creating a second project.
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_PROJECT_EDITOR").is_none());
    assert_eq!(
        runner_daemon::repo::project::list(&core.db.get().unwrap())
            .unwrap()
            .len(),
        1
    );

    // 3. Command palette New project switches from Active -> Projects, expands sidebar/PROJECTS, opens editor.
    host.update(&mut visual, |root, window, cx| {
        root.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .select(SidebarSelection::View(PresetKind::Active));
            settings.sidebar_collapsed = true;
            settings.sidebar_projects_open = false;
            true
        });
        root.open_new_project_inline(true, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    host.read_with(&visual, |root, cx| {
        assert!(!root.settings(cx).sidebar_collapsed);
        assert!(root.settings(cx).sidebar_projects_open);
        assert_eq!(
            root.front_page_sidebar().read(cx).active_session_preset(cx),
            PresetKind::Projects
        );
        assert!(root.front_page_sidebar().read(cx).is_creating_project());
    })
    .unwrap();
}

#[test]
fn inline_project_editor_edit_in_place_binds_clears_and_discards_on_escape() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("research-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let project =
        runner_daemon::ops::project::project_create(&core, "Research".into(), None).unwrap();
    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "inline-project-edit".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();

    // Edit unbound project -> bind directory and rename -> Enter saves both.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_edit_project(project.id.clone(), "Research".into(), None, window, cx);
        });
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_PROJECT_EDITOR").is_some());
    assert!(visual.read(|cx| sidebar.read(cx).is_editing_project(&project.id)));

    visual.simulate_input("Research Lab");
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.test_apply_project_editor_dir(dir.to_string_lossy().into_owned(), window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(
        visual.read(|cx| sidebar.read(cx).project_editor_name(cx)),
        Some("Research Lab".into()),
        "choosing a directory must not overwrite a manually entered name"
    );
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();

    let updated = runner_daemon::repo::project::get(&core.db.get().unwrap(), &project.id)
        .unwrap()
        .unwrap();
    assert_eq!(updated.name, "Research Lab");
    assert_eq!(updated.cwd.as_deref(), Some(dir.to_string_lossy().as_ref()));

    // Edit bound project -> click x to clear directory -> Enter saves cwd = None.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_edit_project(
                project.id.clone(),
                updated.name.clone(),
                updated.cwd.clone(),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    let clear = visual
        .debug_bounds("SIDEBAR_PROJECT_EDITOR_CLEAR")
        .expect("clear button visible for bound project");
    visual.simulate_click(clear.center(), Default::default());
    visual.run_until_parked();
    visual.simulate_keystrokes("tab");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();

    let cleared = runner_daemon::repo::project::get(&core.db.get().unwrap(), &project.id)
        .unwrap()
        .unwrap();
    assert_eq!(cleared.name, "Research Lab");
    assert_eq!(cleared.cwd, None);

    // Edit -> modify name -> Esc discards.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_edit_project(project.id.clone(), "Research Lab".into(), None, window, cx);
        });
    });
    visual.run_until_parked();
    visual.simulate_input("Discarded");
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();

    let unchanged = runner_daemon::repo::project::get(&core.db.get().unwrap(), &project.id)
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.name, "Research Lab");
}

#[test]
fn empty_project_deletes_immediately_and_non_empty_offers_keep_in_recents_or_archive() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};
    use runner_app::pane_layout::PaneLayout;

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());

    let empty = runner_daemon::ops::project::project_create(&core, "Empty".into(), None).unwrap();
    let kept = runner_daemon::ops::project::project_create(&core, "KeepMe".into(), None).unwrap();
    let archived =
        runner_daemon::ops::project::project_create(&core, "ArchiveMe".into(), None).unwrap();
    {
        let conn = core.db.get().unwrap();
        let kept_node = runner_daemon::repo::node::ensure_project_node(&conn, &kept.id).unwrap();
        let arch_node =
            runner_daemon::repo::node::ensure_project_node(&conn, &archived.id).unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('c-del', 'Crew', '2026-10-15T00:00:00Z', '2026-10-15T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, project_id, started_at)
             VALUES ('s-keep', 'running', 'codex', 'codex', 'Kept chat', ?1, '2026-10-15T00:01:00Z'),
                    ('s-arch', 'stopped', 'codex', 'codex', 'Archived chat', ?2, '2026-10-15T00:02:00Z')",
            [kept.id.as_str(), archived.id.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at, project_id, linked_session_id)
             VALUES ('m-keep', 'c-del', 'Linked mission', 'running', '2026-10-15T00:03:00Z', ?1, 's-keep')",
            [kept.id.as_str()],
        )
        .unwrap();
        runner_daemon::repo::node::create_tab(
            &conn,
            Some(&kept_node.id),
            "Kept chat",
            0,
            &PaneLayout::single(Some("s-keep"), &["s-keep".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
        runner_daemon::repo::node::ensure_mission_node(&conn, "m-keep", Some(&kept.id)).unwrap();
        runner_daemon::repo::node::create_tab(
            &conn,
            Some(&arch_node.id),
            "Archived chat",
            0,
            &PaneLayout::single(Some("s-arch"), &["s-arch".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap();
    }
    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "project-delete-modes".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();

    // 1. Empty project deletes immediately with zero popup.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::DeleteProject(empty.id.clone()),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    assert!(
        runner_daemon::repo::project::get(&core.db.get().unwrap(), &empty.id)
            .unwrap()
            .is_none()
    );

    // 2. Non-empty project -> Keep in Recents preserves running chat + #748 linked mission intact.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::DeleteProject(kept.id.clone()),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
    assert!(visual.debug_bounds("confirm-archive-tabs").is_some());
    let keep_btn = visual
        .debug_bounds("confirm-submit")
        .expect("Keep in Recents primary button");
    visual.simulate_click(keep_btn.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    {
        let conn = core.db.get().unwrap();
        assert!(runner_daemon::repo::project::get(&conn, &kept.id)
            .unwrap()
            .is_none());
        let session = runner_daemon::repo::session::get_row(&conn, "s-keep")
            .unwrap()
            .unwrap();
        assert_eq!(session.project_id, None);
        assert!(session.archived_at.is_none());
        assert_eq!(
            session.status,
            runner_core::protocol::model::SessionStatus::Running
        );
        let mission = runner_daemon::repo::mission::get(&conn, "m-keep")
            .unwrap()
            .unwrap();
        assert_eq!(mission.project_id, None);
        assert_eq!(
            mission
                .linked_chat
                .as_ref()
                .map(|chat| chat.session_id.as_str()),
            Some("s-keep")
        );
    }

    // 3. Non-empty project -> Archive tabs archives member chat and deletes project.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::DeleteProject(archived.id.clone()),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    let archive_btn = visual
        .debug_bounds("confirm-archive-tabs")
        .expect("Archive tabs danger button");
    visual.simulate_click(archive_btn.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    {
        let conn = core.db.get().unwrap();
        assert!(runner_daemon::repo::project::get(&conn, &archived.id)
            .unwrap()
            .is_none());
        let session = runner_daemon::repo::session::get_row(&conn, "s-arch")
            .unwrap()
            .unwrap();
        assert!(session.archived_at.is_some());
    }
}

#[test]
fn unbound_project_active_location_labels_use_project_name_without_cwd() {
    use runner_core::protocol::files::WorktreeKind;
    use runner_core::protocol::worktree::WorktreeCheckout;

    let unbound = runner_core::protocol::project::ProjectRow {
        id: "proj-research".into(),
        name: "Research".into(),
        cwd: None,
        position: 0,
        created_at: String::new(),
    };
    let plain = location::resolve_row_location(
        Some(&unbound),
        &[PaneLocationInput {
            label: "Chat",
            cwd: Some("/Users/me/notes"),
            checkout: Some(&WorktreeCheckout::Plain { missing: false }),
        }],
        Some("/Users/me"),
        LocationMode::Local,
    );
    assert_eq!(plain.active_line, "Research");
    assert_eq!(plain.projects_line, None);

    let linked = location::resolve_row_location(
        Some(&unbound),
        &[PaneLocationInput {
            label: "API",
            cwd: Some("/Users/me/api/.worktrees/feat-draft"),
            checkout: Some(&WorktreeCheckout::Git {
                top: std::path::PathBuf::from("/Users/me/api/.worktrees/feat-draft"),
                main_checkout: std::path::PathBuf::from("/Users/me/api"),
                kind: WorktreeKind::Linked,
                branch: Some("feat/draft".into()),
                commit: Some("abc1234".into()),
                managed: true,
                missing: false,
                missing_branch: None,
                candidate_branches: Vec::new(),
            }),
        }],
        Some("/Users/me"),
        LocationMode::Local,
    );
    assert_eq!(linked.active_line, "Research › feat/draft");
    assert_eq!(linked.projects_line.as_deref(), Some("feat/draft"));
}

#[test]
fn compact_project_path_preserves_distinguishing_folder_name_at_narrow_sidebar() {
    let a = "/Users/alice/workspace/company/monorepo/service-a";
    let b = "/Users/alice/workspace/company/monorepo/service-b";
    let compact_a = project_editor::compact_project_path_for_budget(a, Some("/Users/alice"), 21);
    let compact_b = project_editor::compact_project_path_for_budget(b, Some("/Users/alice"), 21);
    assert_ne!(compact_a, compact_b);
    assert!(compact_a.ends_with("service-a"), "{compact_a}");
    assert!(compact_b.ends_with("service-b"), "{compact_b}");
    assert!(compact_a.contains('…'), "{compact_a}");
    assert!(compact_a.chars().count() <= 21, "{compact_a}");

    let menu_a = menus::project_menu_entries(
        crate::surfaces::front_page::model::ProjectDisplay {
            id: "pa".into(),
            name: "Service A".into(),
            cwd: Some(a.into()),
        },
        Some("/Users/alice"),
    );
    let menu_b = menus::project_menu_entries(
        crate::surfaces::front_page::model::ProjectDisplay {
            id: "pb".into(),
            name: "Service B".into(),
            cwd: Some(b.into()),
        },
        Some("/Users/alice"),
    );
    assert_ne!(menu_a[0].0.label, menu_b[0].0.label);
    assert!(
        menu_a[0].0.label.ends_with("service-a"),
        "{}",
        menu_a[0].0.label
    );
    assert!(
        menu_b[0].0.label.ends_with("service-b"),
        "{}",
        menu_b[0].0.label
    );
    assert_eq!(menu_a[0].0.tooltip.as_deref(), Some(a));
    assert_eq!(menu_b[0].0.tooltip.as_deref(), Some(b));
}

#[test]
fn inline_project_edit_renames_project_with_unplugged_directory() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let unplugged_dir = tempfile::tempdir().unwrap();
    let unplugged_path = unplugged_dir.path().to_string_lossy().into_owned();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let project = runner_daemon::ops::project::project_create_checked(
        &core,
        "External Disk".into(),
        Some(unplugged_path.clone()),
    )
    .unwrap();
    // Simulate unplugging/removing the bound directory on disk.
    drop(unplugged_dir);
    assert!(!std::path::Path::new(&unplugged_path).exists());

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "edit-unplugged".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.start_edit_project(
                project.id.clone(),
                "External Disk".into(),
                Some(unplugged_path.clone()),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    visual.simulate_input("Still Renameable");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();

    let updated = runner_daemon::repo::project::get(&core.db.get().unwrap(), &project.id)
        .unwrap()
        .unwrap();
    assert_eq!(updated.name, "Still Renameable");
    assert_eq!(updated.cwd.as_deref(), Some(unplugged_path.as_str()));
}

#[test]
fn delete_counts_unhydrated_tab_nodes_and_prompts_instead_of_immediate_delete() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let project =
        runner_daemon::ops::project::project_create_checked(&core, "Unhydrated".into(), None)
            .unwrap();
    {
        let conn = core.db.get().unwrap();
        let pnode = runner_daemon::repo::node::ensure_project_node(&conn, &project.id).unwrap();
        // Tab node whose layout references a session not hydrated in the UI's TabSet.
        runner_daemon::repo::node::create_tab(
            &conn,
            Some(&pnode.id),
            "Unhydrated tab",
            0,
            r#"{"preset":"single","slots":["missing-session"],"sizes":{}}"#,
        )
        .unwrap();
    }
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "unhydrated-delete".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();
    // Clear loaded tabs to simulate an unhydrated tab node dropped by resolved_sidebar_rows.
    host.update(&mut visual, |root, _, cx| {
        root.tabs = Default::default();
        assert_eq!(
            sidebar.read(cx).project_member_counts(&project.id, cx),
            Some((1, 0))
        );
    })
    .unwrap();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::DeleteProject(project.id.clone()),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();

    assert!(
        visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some(),
        "unhydrated child tab must trigger confirmation instead of immediate delete"
    );
    assert!(
        runner_daemon::repo::project::get(&core.db.get().unwrap(), &project.id)
            .unwrap()
            .is_some()
    );
}

#[test]
fn palette_new_project_enables_disabled_projects_view_and_reveals_overflowing_editor() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    for idx in 0..24 {
        runner_daemon::ops::project::project_create_checked(
            &core,
            format!("Overflow Project {idx:02}"),
            None,
        )
        .unwrap();
    }
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "palette-disabled-overflow".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(420.)));
    visual.run_until_parked();

    // Disable Projects preset in Settings (Active only).
    visual.update(|_, cx| {
        store.update(cx, |store, _| {
            if let Some(view) = store
                .settings
                .sidebar
                .view_mut(crate::app_settings::PresetKind::Projects)
            {
                view.enabled = false;
            }
            if let Some(view) = store
                .settings
                .sidebar
                .view_mut(crate::app_settings::PresetKind::Active)
            {
                view.enabled = true;
            }
            store.settings.sidebar.current = crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            );
            store.settings.sidebar.normalize();
            store.revisions.settings += 1;
        });
    });
    visual.run_until_parked();

    // Invoking Cmd+K -> New project re-enables Projects, switches to it, and scrolls editor into view.
    host.update(&mut visual, |root, window, cx| {
        root.open_new_project_inline(true, window, cx);
    })
    .unwrap();
    visual.run_until_parked();
    visual.run_until_parked();

    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();
    let (projects_enabled, current_view, viewport) = visual.update(|_, cx| {
        let settings = &store.read(cx).settings.sidebar;
        (
            settings.is_preset_enabled(crate::app_settings::PresetKind::Projects),
            settings.current,
            sidebar.read(cx).scroll.bounds(),
        )
    });
    assert!(projects_enabled);
    assert_eq!(
        current_view,
        crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Projects)
    );
    let editor = visual
        .debug_bounds("SIDEBAR_PROJECT_EDITOR")
        .expect("inline editor must be visible after palette invocation");
    assert!(
        editor.top() >= viewport.top() - px(1.) && editor.bottom() <= viewport.bottom() + px(1.),
        "overflowing editor must scroll into viewport: editor={editor:?}, viewport={viewport:?}"
    );

    // Cancel, scroll back to top, then trigger PROJECTS + and verify it also reveals the editor.
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    visual.update(|_, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.scroll.set_offset(gpui::point(px(0.), px(0.)));
            cx.notify();
        });
    });
    visual.run_until_parked();
    let plus = visual.debug_bounds("SIDEBAR_NEW_PROJECT").unwrap();
    visual.simulate_click(plus.center(), Default::default());
    visual.run_until_parked();
    visual.run_until_parked();
    let editor = visual
        .debug_bounds("SIDEBAR_PROJECT_EDITOR")
        .expect("inline editor visible after PROJECTS +");
    let viewport = visual.update(|_, cx| sidebar.read(cx).scroll.bounds());
    assert!(
        editor.top() >= viewport.top() - px(1.) && editor.bottom() <= viewport.bottom() + px(1.),
        "PROJECTS + editor must scroll into viewport: editor={editor:?}, viewport={viewport:?}"
    );
}

#[test]
fn project_delete_confirm_from_context_menu_handles_escape_and_enter_without_leaking_to_session() {
    use crate::theme_snapshot::ThemeGuard;
    use gpui::{px, size, TestAppContext, VisualTestContext};

    let _theme = ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let project =
        runner_daemon::ops::project::project_create_checked(&core, "Keyboard Project".into(), None)
            .unwrap();
    {
        let conn = core.db.get().unwrap();
        let pnode = runner_daemon::repo::node::ensure_project_node(&conn, &project.id).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, project_id) VALUES ('s-kbd', 'running', ?1)",
            [&project.id],
        )
        .unwrap();
        runner_daemon::repo::node::create_tab(
            &conn,
            Some(&pnode.id),
            "Live chat",
            0,
            r#"{"preset":"single","slots":["s-kbd"],"sizes":{}}"#,
        )
        .unwrap();
    }
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let host = cx.add_window(|window, cx| {
        NativeRoot::new(
            "delete-confirm-kbd".into(),
            temp.path().join("logs"),
            None,
            None,
            store.clone(),
            window,
            cx,
        )
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1440.), px(900.)));
    visual.run_until_parked();

    let sidebar = host
        .read_with(&visual, |root, _| root.front_page_sidebar())
        .unwrap();
    let previous_focus = host
        .update(&mut visual, |root, window, cx| {
            let focus = root.chat_focus.clone();
            focus.focus(window, cx);
            focus
        })
        .unwrap();
    visual.run_until_parked();

    let open_delete_via_menu = |visual: &mut VisualTestContext| {
        visual.update(|window, cx| {
            sidebar.update(cx, |sidebar, cx| {
                sidebar.open_project_menu(
                    crate::surfaces::front_page::model::ProjectDisplay {
                        id: project.id.clone(),
                        name: "Keyboard Project".into(),
                        cwd: None,
                    },
                    menus::MenuOrigin::Pointer(gpui::point(px(120.), px(160.))),
                    window,
                    cx,
                );
            });
        });
        visual.run_until_parked();
        // Menu items for unbound project: [0] Edit project (initially highlighted), [1] Delete project.
        visual.simulate_keystrokes("down enter");
        visual.run_until_parked();
    };

    // 1. Escape cancels the popup and restores focus to the prior control.
    open_delete_via_menu(&mut visual);
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
    host.update(&mut visual, |root, window, _| {
        let confirm = root.project_delete_confirm.as_ref().expect("confirm open");
        assert!(
            confirm.focus.is_focused(window),
            "delete confirm dialog must hold keyboard focus"
        );
        assert!(!previous_focus.is_focused(window));
    })
    .unwrap();
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    visual.update(|window, _| {
        assert!(
            previous_focus.is_focused(window),
            "Escape restores focus to previous control"
        );
    });
    assert!(
        runner_daemon::repo::project::get(&core.db.get().unwrap(), &project.id)
            .unwrap()
            .is_some()
    );

    // 2. Enter invokes Keep in Recents, preserving the running session in Recents.
    open_delete_via_menu(&mut visual);
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_some());
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert!(visual.debug_bounds("CONFIRM_DIALOG_PANEL").is_none());
    visual.update(|window, _| {
        assert!(
            previous_focus.is_focused(window),
            "Keep in Recents restores focus to previous control"
        );
    });
    let conn = core.db.get().unwrap();
    assert!(runner_daemon::repo::project::get(&conn, &project.id)
        .unwrap()
        .is_none());
    let session = runner_daemon::repo::session::get_row(&conn, "s-kbd")
        .unwrap()
        .unwrap();
    assert_eq!(session.project_id, None);
    assert!(session.archived_at.is_none());
    assert_eq!(
        session.status,
        runner_core::protocol::model::SessionStatus::Running
    );
}

#[test]
fn bound_project_editor_clear_button_paints_close_svg_in_dark_and_light() {
    struct RecordingAssets {
        loaded: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl gpui::AssetSource for RecordingAssets {
        fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
            let asset = runner_app::assets::Assets.load(path)?;
            if asset.is_some() {
                self.loaded.lock().unwrap().push(path.to_owned());
            }
            Ok(asset)
        }
        fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
            runner_app::assets::Assets.list(path)
        }
    }
    struct ClearIconHost;
    impl gpui::Render for ClearIconHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .group("project-clear-btn")
                .child(project_editor::project_editor_clear_icon(false))
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for variant in [
        theme::ThemeVariant::Carbon,
        theme::ThemeVariant::RunnerLight,
    ] {
        theme::set_active_variant(variant);
        let loaded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut app = gpui::TestApp::with_text_system_and_assets(
            std::sync::Arc::new(gpui::NoopTextSystem),
            std::sync::Arc::new(RecordingAssets {
                loaded: loaded.clone(),
            }),
        );
        let _window = app.open_window(|_, _| ClearIconHost);
        app.run_until_parked();
        assert!(
            loaded
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "close.svg"),
            "bound editor clear icon must paint close.svg in {variant:?}: {:?}",
            loaded.lock().unwrap()
        );
    }
}

#[test]
fn shortcut_pill_reveal_delay_and_modifier_latch_suppress_chords_and_clicks() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    conn.execute_batch(
        "INSERT INTO sessions(id, title, cwd, status, agent_runtime, agent_command)
         VALUES ('chat-1', 'Alpha', '/tmp/s1', 'stopped', 'codex', 'codex');",
    )
    .unwrap();
    let layout = PaneLayout::single(Some("chat-1"), &["chat-1".into()]);
    runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
        .unwrap();
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let host = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "shortcut-pill-latch",
    );
    let sidebar = host.read_with(&cx, |root, _| root.sidebar.clone()).unwrap();
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(1200.), px(800.)));
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();

    let primary_only = gpui::Modifiers {
        platform: cfg!(target_os = "macos"),
        control: cfg!(not(target_os = "macos")),
        ..Default::default()
    };
    let primary_and_shift = gpui::Modifiers {
        shift: true,
        ..primary_only
    };
    let shift_only = gpui::Modifiers {
        shift: true,
        ..Default::default()
    };
    let empty = gpui::Modifiers::default();

    let shown = |visual: &VisualTestContext| {
        sidebar.read_with(visual, |sidebar, _| sidebar.shortcut_pills.is_shown())
    };
    let state =
        |visual: &VisualTestContext| sidebar.read_with(visual, |sidebar, _| sidebar.shortcut_pills);

    // 1. Bare primary hold: hidden at 149 ms, shown at 150 ms.
    visual.simulate_modifiers_change(primary_only);
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(149));
    visual.run_until_parked();
    assert!(!shown(&visual), "pills must stay hidden at 149 ms");
    visual.executor().advance_clock(Duration::from_millis(1));
    visual.run_until_parked();
    assert!(shown(&visual), "pills must reveal at 150 ms");

    // 2. Key down while Shown hides pills and latches Suppressed across spurious ModifiersChanged.
    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Suppressed);
    assert!(!shown(&visual));
    visual.simulate_modifiers_change(primary_only);
    visual.executor().advance_clock(Duration::from_millis(600));
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Suppressed);
    assert!(!shown(&visual));

    // Releasing primary returns to Idle.
    visual.simulate_modifiers_change(empty);
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Idle);

    // 3. Pointer click while Pending (Cmd/Ctrl-click) suppresses pills until release.
    visual.simulate_modifiers_change(primary_only);
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(100));
    visual.simulate_mouse_down(point(px(600.), px(400.)), MouseButton::Left, primary_only);
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Suppressed);
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.run_until_parked();
    assert!(!shown(&visual), "Cmd/Ctrl-click must not reveal pills");
    visual.simulate_modifiers_change(empty);
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Idle);

    // 4. Pressing Shift then Cmd and releasing Shift before Cmd never flashes pills.
    visual.simulate_modifiers_change(shift_only);
    visual.run_until_parked();
    visual.simulate_modifiers_change(primary_and_shift);
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Suppressed);
    visual.simulate_modifiers_change(primary_only);
    visual.executor().advance_clock(Duration::from_millis(600));
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Suppressed);
    assert!(!shown(&visual));
    visual.simulate_modifiers_change(empty);
    visual.run_until_parked();

    // 5. Window deactivation resets Shown -> Idle.
    visual.simulate_modifiers_change(primary_only);
    visual.executor().advance_clock(Duration::from_millis(500));
    visual.run_until_parked();
    assert!(shown(&visual));
    visual.deactivate_window();
    visual.run_until_parked();
    assert_eq!(state(&visual), logic::ShortcutPillState::Idle);
    assert!(!shown(&visual));

    host.update(&mut visual, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn bound_primary_shortcuts_suppress_pills_from_pending_and_shown_without_blocking_actions() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        crate::keymap::install_bindings(
            cx,
            &crate::keymap::KeymapOverrides::default(),
            crate::keymap::TerminalCtrlKeys::default(),
            false,
        );
    });
    let store = crate::app_store::test_lifecycle_store(&mut cx, temp.path());
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    conn.execute_batch(
        "INSERT INTO sessions(id, title, cwd, status, agent_runtime, agent_command)
         VALUES ('chat-1', 'Alpha', '/tmp/s1', 'stopped', 'codex', 'codex');",
    )
    .unwrap();
    let layout = PaneLayout::single(Some("chat-1"), &["chat-1".into()]);
    runner_daemon::repo::node::create_tab(&conn, None, "", 0, &layout.serialize().unwrap())
        .unwrap();
    drop(conn);
    store.update(&mut cx, |store, cx| {
        store.refresh(StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();

    let host1 = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "bound-shortcut-1",
    );
    let host2 = crate::surfaces::remote_client::tests::add_window(
        &mut cx,
        &store,
        temp.path(),
        "bound-shortcut-2",
    );
    let sidebar1 = host1
        .read_with(&cx, |root, _| root.sidebar.clone())
        .unwrap();
    let mut visual1 = VisualTestContext::from_window(host1.into(), &cx);
    visual1.simulate_resize(size(px(1200.), px(800.)));
    visual1.update(|window, _| window.activate_window());
    host1
        .update(&mut visual1, |root, window, cx| {
            root.set_sidebar_collapsed(false, false, cx);
            window.focus(&root.root_focus, cx);
        })
        .unwrap();
    visual1.run_until_parked();

    let primary_only = gpui::Modifiers {
        platform: cfg!(target_os = "macos"),
        control: cfg!(not(target_os = "macos")),
        ..Default::default()
    };
    let empty = gpui::Modifiers::default();
    let toggle_sidebar_key = crate::keymap::effective_binding(
        "toggle-sidebar",
        &crate::keymap::KeymapOverrides::default(),
    )
    .and_then(|combo| crate::keymap::binding_strings(&combo).into_iter().next())
    .expect("toggle-sidebar has a default primary-only binding");

    // 1. Installed primary-only binding from Pending: action fires and latch moves to Suppressed.
    visual1.simulate_modifiers_change(primary_only);
    visual1.run_until_parked();
    visual1.executor().advance_clock(Duration::from_millis(100));
    visual1.run_until_parked();
    assert!(matches!(
        sidebar1.read_with(&visual1, |s, _| s.shortcut_pills),
        logic::ShortcutPillState::Pending { .. }
    ));

    visual1.simulate_keystrokes(&toggle_sidebar_key);
    visual1.run_until_parked();
    assert!(
        host1
            .read_with(&visual1, |root, _| root.sidebar_collapsed)
            .unwrap(),
        "bound primary-only shortcut must still dispatch its action"
    );
    assert_eq!(
        sidebar1.read_with(&visual1, |s, _| s.shortcut_pills),
        logic::ShortcutPillState::Suppressed
    );
    visual1.executor().advance_clock(Duration::from_millis(600));
    visual1.run_until_parked();
    assert!(
        !sidebar1.read_with(&visual1, |s, _| s.shortcut_pills.is_shown()),
        "holding primary after bound shortcut from Pending must never reveal pills"
    );
    visual1.simulate_modifiers_change(empty);
    visual1.run_until_parked();
    assert_eq!(
        sidebar1.read_with(&visual1, |s, _| s.shortcut_pills),
        logic::ShortcutPillState::Idle
    );

    // 2. Installed primary-only binding from Shown: hides pills, latches Suppressed, action fires.
    visual1.simulate_modifiers_change(primary_only);
    visual1.executor().advance_clock(Duration::from_millis(500));
    visual1.run_until_parked();
    assert!(sidebar1.read_with(&visual1, |s, _| s.shortcut_pills.is_shown()));

    visual1.simulate_keystrokes(&toggle_sidebar_key);
    visual1.run_until_parked();
    assert!(
        !host1
            .read_with(&visual1, |root, _| root.sidebar_collapsed)
            .unwrap(),
        "bound primary-only shortcut from Shown must still dispatch its action"
    );
    assert_eq!(
        sidebar1.read_with(&visual1, |s, _| s.shortcut_pills),
        logic::ShortcutPillState::Suppressed
    );
    assert!(!sidebar1.read_with(&visual1, |s, _| s.shortcut_pills.is_shown()));
    visual1.executor().advance_clock(Duration::from_millis(600));
    visual1.run_until_parked();
    assert!(!sidebar1.read_with(&visual1, |s, _| s.shortcut_pills.is_shown()));

    // 3. Keystroke in another window does not disturb window 1's pill latch.
    visual1.simulate_modifiers_change(empty);
    visual1.run_until_parked();
    visual1.simulate_modifiers_change(primary_only);
    visual1.executor().advance_clock(Duration::from_millis(500));
    visual1.run_until_parked();
    assert!(sidebar1.read_with(&visual1, |s, _| s.shortcut_pills.is_shown()));

    let mut visual2 = VisualTestContext::from_window(host2.into(), &cx);
    visual2.simulate_keystrokes("x");
    visual2.run_until_parked();
    assert!(
        sidebar1.read_with(&visual1, |s, _| s.shortcut_pills.is_shown()),
        "keystrokes in a different window must not suppress window 1's shortcut pills"
    );

    host2
        .update(&mut visual2, |_, window, _| window.remove_window())
        .unwrap();
    host1
        .update(&mut visual1, |_, window, _| window.remove_window())
        .unwrap();
}

#[test]
fn active_sessions_and_missions_sections_counts_empty_states_and_legacy_folds() {
    use runner_core::protocol::model::MissionStatus;
    use runner_core::protocol::status::{Activity, AgentStatus, Lifecycle};

    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (pool, store) = seeded_store(&mut cx, temp.path());
    let conn = pool.get().unwrap();
    conn.execute_batch(
        "INSERT INTO missions(id, crew_id, title, status, started_at) VALUES
         ('m-linked', 'crew', 'Linked check', 'running', '2026-10-19T00:01:00Z'),
         ('m-orphan', 'crew', 'Orphan mission', 'running', '2026-10-19T00:02:00Z');",
    )
    .unwrap();
    let chat_layout = PaneLayout::single(Some("chat"), &["chat".into()]);
    let chat_node = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "CLI shortcuts",
        0,
        &chat_layout.serialize().unwrap(),
    )
    .unwrap();
    let shell_layout = PaneLayout::single(Some("term"), &["term".into()]);
    let shell_node = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "cargo nextest",
        1,
        &shell_layout.serialize().unwrap(),
    )
    .unwrap();
    let m_linked_node =
        runner_daemon::repo::node::ensure_mission_node(&conn, "m-linked", None).unwrap();
    let m_orphan_node =
        runner_daemon::repo::node::ensure_mission_node(&conn, "m-orphan", None).unwrap();
    conn.execute(
        "UPDATE nodes SET created_at = '2026-10-19T00:00:01Z' WHERE id = ?1",
        [&chat_node.id],
    )
    .unwrap();
    conn.execute(
        "UPDATE nodes SET created_at = '2026-10-19T00:00:02Z' WHERE id = ?1",
        [&shell_node.id],
    )
    .unwrap();
    drop(conn);

    store.update(&mut cx, |store, cx| {
        store.refresh_nodes(cx).unwrap();
        store.missions = store.client.mission_list_summary_impl(None).unwrap();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        // Saved 0.22 folds on Agents/Terminals must not collapse Sessions or Missions.
        store
            .settings
            .sidebar_collapsed_active_groups
            .insert("agents".into());
        store
            .settings
            .sidebar_collapsed_active_groups
            .insert("terminals".into());
        store.sessions = vec![
            direct_session("chat", "codex", SessionStatus::Running),
            direct_session("term", "shell", SessionStatus::Running),
        ];
        let running = AgentStatus {
            lifecycle: Lifecycle::Running,
            observation: runner_core::protocol::status::AgentObservation {
                activity: Activity::Ready,
                ..Default::default()
            },
            ..Default::default()
        };
        store
            .session_statuses
            .insert("chat".into(), running.clone());
        store
            .session_statuses
            .insert("term".into(), running.clone());
        for summary in &mut store.missions {
            if summary.mission.id == "m-linked" {
                summary.mission.status = MissionStatus::Running;
                summary.any_session_live = true;
                summary.mission.linked_chat = Some(runner_core::protocol::model::LinkedChat {
                    session_id: "chat".into(),
                    title: "CLI shortcuts".into(),
                    archived: false,
                    reports: true,
                });
                summary.session_statuses = vec![("ml-m".into(), running.clone())];
            } else if summary.mission.id == "m-orphan" {
                summary.mission.status = MissionStatus::Running;
                summary.any_session_live = true;
                summary.mission.linked_chat = Some(runner_core::protocol::model::LinkedChat {
                    session_id: "archived-chat".into(),
                    title: "Archived".into(),
                    archived: true,
                    reports: true,
                });
                summary.session_statuses = vec![("mo-m".into(), running.clone())];
            }
        }
    });

    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let tabs = store.read_with(&cx, |store, _| TabSet::from_rows(&store.nodes));
    let view = store.read_with(&cx, |store, _| {
        store
            .settings
            .sidebar
            .view(crate::app_settings::PresetKind::Active)
    });

    // 1. Sessions has both tabs (chat + terminal); linked mission nests under chat without
    //    adding to Sessions or Missions count; archived-chat mission lands standalone in Missions.
    sidebar.update(&mut cx, |sidebar, cx| {
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx);
        assert_eq!(proj.sessions.len(), 2);
        assert_eq!(proj.sessions[0].head.source.node().id, chat_node.id);
        assert_eq!(proj.sessions[0].missions.len(), 1);
        assert_eq!(
            proj.sessions[0].missions[0].source.node().id,
            m_linked_node.id
        );
        assert_eq!(proj.sessions[1].head.source.node().id, shell_node.id);
        assert_eq!(proj.missions.len(), 1);
        assert_eq!(proj.missions[0].head.source.node().id, m_orphan_node.id);

        sidebar.refresh_shortcut_rows(&tabs, cx);
        let shortcut_ids: Vec<&str> = sidebar
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.as_str())
            .collect();
        assert_eq!(
            shortcut_ids,
            vec![
                chat_node.id.as_str(),
                m_linked_node.id.as_str(),
                shell_node.id.as_str(),
                m_orphan_node.id.as_str(),
            ]
        );
    });

    // 2. Render confirms old agents/terminals folds leave Sessions and Missions expanded.
    let host = cx.add_window(|_, _| ActiveListRenderTest {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(300.), px(720.)));
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE sessions")
        .is_some());
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE missions")
        .is_some());
    assert!(visual
        .debug_bounds(Box::leak(
            format!("ACTIVE_TITLE {}", shell_node.id).into_boxed_str()
        ))
        .is_some());
    assert!(visual
        .debug_bounds(Box::leak(
            format!("ACTIVE_TITLE {}", m_orphan_node.id).into_boxed_str()
        ))
        .is_some());

    // 3. Stopping everything except the lone terminal leaves Sessions 1 and hides Missions.
    store.update(&mut visual, |store, cx| {
        store
            .sessions
            .iter_mut()
            .find(|s| s.session_id == "chat")
            .unwrap()
            .status = SessionStatus::Stopped;
        store.session_statuses.get_mut("chat").unwrap().lifecycle = Lifecycle::Stopped;
        for summary in &mut store.missions {
            summary.mission.status = MissionStatus::Completed;
            summary.any_session_live = false;
            summary.phase = Some(runner_core::protocol::MissionPhase::Ended);
            summary.session_statuses.clear();
        }
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    sidebar.read_with(&visual, |sidebar, cx| {
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx);
        assert_eq!(proj.sessions.len(), 1);
        assert_eq!(proj.sessions[0].head.source.node().id, shell_node.id);
        assert!(proj.missions.is_empty());
    });
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE sessions")
        .is_some());
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE missions")
        .is_none());

    // 4. Stopping the lone terminal leaves Active empty (all section headings hidden).
    store.update(&mut visual, |store, cx| {
        store
            .sessions
            .iter_mut()
            .find(|s| s.session_id == "term")
            .unwrap()
            .status = SessionStatus::Stopped;
        store.session_statuses.get_mut("term").unwrap().lifecycle = Lifecycle::Stopped;
        store.revisions.sessions += 1;
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE sessions")
        .is_none());
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE missions")
        .is_none());
}
