//! Linked groups in the sidebar (#748).

use super::link::{
    chat_row_zone, collapsed_summary, most_urgent, picker_entries, ChatChoice, ChatRowZone,
    LinkGroups, MissionShape, PickerEntry,
};
use super::link_picker::recency;
use super::*;
use crate::surfaces::sidebar::logic::DropKind;
use gpui::{size, Context, Render, TestAppContext, VisualTestContext, Window};
use runner_core::protocol::status::{Activity, AgentObservation, AgentStatus, Lifecycle};
use runner_core::protocol::{LinkedChat, MissionPhase};

fn chat(id: &str, runtime: &str) -> DirectSessionEntry {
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
        status: SessionStatus::Running,
        title: Some(format!("{id} title")),
        live_title: None,
        cwd: None,
        execution_target: Default::default(),
        started_at: None,
        stopped_at: None,
        resumable: false,
        native_fork: false,
        forkable: false,
        agent_session_key: None,
        pinned: false,
        archived_at: None,
    }
}

fn linked(session: &str) -> LinkedChat {
    LinkedChat {
        session_id: session.into(),
        title: format!("{session} title"),
        archived: false,
        reports: true,
    }
}

fn idle() -> AgentStatus {
    AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity: Activity::Idle,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A store with a tab holding `chats` at the root, then missions `m1`..`m3`
/// below it, each running with one live member. Returns the tab's node id.
fn store_with_group(
    cx: &mut TestAppContext,
    temp: &std::path::Path,
    chats: &[(&str, &str)],
) -> (Entity<AppStore>, String) {
    let store = crate::app_store::test_lifecycle_store(cx, temp);
    let core = store.read_with(cx, |store, _| store.test_core.clone());
    let conn = core.db.get().unwrap();
    conn.execute_batch(
        "INSERT INTO crews (id, name, created_at, updated_at)
         VALUES ('crew', 'Crew', '2026-11-03T00:00:00Z', '2026-11-03T00:00:00Z')",
    )
    .unwrap();
    for (index, mission) in ["m1", "m2", "m3"].into_iter().enumerate() {
        conn.execute_batch(&format!(
            "INSERT INTO missions (id, crew_id, title, status, started_at)
             VALUES ('{mission}', 'crew', '{mission}', 'running', '2026-11-03T00:00:0{index}Z')"
        ))
        .unwrap();
        runner_daemon::repo::node::ensure_mission_node(&conn, mission, None).unwrap();
    }
    let ids = chats
        .iter()
        .map(|(id, _)| (*id).to_owned())
        .collect::<Vec<_>>();
    let mut layout = PaneLayout::single(Some(&ids[0]), &ids[..1]);
    for id in &ids[1..] {
        let pane = layout
            .split("p1", runner_core::pane_layout::SplitOrientation::Row)
            .unwrap();
        layout.assign_session(&pane, id).unwrap();
    }
    let tab = runner_daemon::repo::node::create_tab(
        &conn,
        None,
        "Frontman",
        -1,
        &layout.serialize().unwrap(),
    )
    .unwrap();
    drop(conn);
    store.update(cx, |store, cx| {
        store.refresh_nodes(cx).unwrap();
        store.refresh(crate::app_store::StoreRefreshKind::Missions, cx);
    });
    cx.run_until_parked();
    store.update(cx, |store, _| {
        store.sessions = chats
            .iter()
            .map(|(id, runtime)| chat(id, runtime))
            .collect();
        for summary in &mut store.missions {
            summary.mission.status = runner_core::protocol::model::MissionStatus::Running;
            summary.any_session_live = true;
            summary.session_statuses = vec![(format!("{}-member", summary.mission.id), idle())];
        }
    });
    (store, tab.id)
}

fn link(
    store: &Entity<AppStore>,
    cx: &mut TestAppContext,
    mission: &str,
    chat: Option<LinkedChat>,
) {
    store.update(cx, |store, _| {
        let summary = store
            .missions
            .iter_mut()
            .find(|summary| summary.mission.id == mission)
            .unwrap();
        summary.mission.linked_chat = chat;
    });
}

fn mission_node(store: &Entity<AppStore>, cx: &mut TestAppContext, mission: &str) -> String {
    store.read_with(cx, |store, _| {
        store
            .nodes
            .iter()
            .find(|node| node.ref_id.as_deref() == Some(mission))
            .unwrap()
            .id
            .clone()
    })
}

fn groups(sidebar: &Entity<Sidebar>, cx: &mut TestAppContext) -> LinkGroups {
    sidebar.update(cx, |sidebar, cx| {
        let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
        LinkGroups::of(&sidebar.resolved_sidebar_rows_for_tabs(&tabs, cx))
    })
}

#[test]
fn a_chat_with_two_missions_heads_one_group_and_an_unlinked_mission_stays_flat() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    link(&store, &mut cx, "m1", Some(linked("chat")));
    link(&store, &mut cx, "m2", Some(linked("chat")));
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));

    let groups = groups(&sidebar, &mut cx);
    let [m1, m2, m3] = ["m1", "m2", "m3"].map(|id| mission_node(&store, &mut cx, id));
    let mut expected = vec![m1.clone(), m2.clone()];
    let position = |id: &str| {
        store.read_with(&cx, |store, _| {
            store
                .nodes
                .iter()
                .find(|node| node.id == id)
                .unwrap()
                .position
        })
    };
    expected.sort_by_key(|id| position(id));
    assert_eq!(groups.missions(&tab), expected, "in their sidebar order");
    assert_eq!(groups.head(&m1), Some(tab.as_str()));
    assert_eq!(
        groups.head(&m3),
        None,
        "a mission without a link is a flat row"
    );
}

#[test]
fn archiving_the_chat_dissolves_the_group_and_a_terminal_cannot_head_one() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    link(
        &store,
        &mut cx,
        "m1",
        Some(LinkedChat {
            archived: true,
            ..linked("chat")
        }),
    );
    assert!(groups(&sidebar, &mut cx).missions(&tab).is_empty());

    let temp = tempfile::tempdir().unwrap();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("shell", "shell")]);
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    link(&store, &mut cx, "m1", Some(linked("shell")));
    assert!(groups(&sidebar, &mut cx).missions(&tab).is_empty());
}

#[test]
fn an_ended_mission_shows_only_its_unread_dot() {
    use crate::surfaces::sidebar::logic::AttentionState;
    assert_eq!(
        super::link::phase_attention(MissionPhase::Ended, true),
        AttentionState::Unread
    );
    assert_eq!(
        super::link::phase_attention(MissionPhase::Ended, false),
        AttentionState::None
    );
    assert_eq!(
        super::link::phase_attention(MissionPhase::Interrupted, true),
        AttentionState::Interrupted
    );
    assert_eq!(
        super::link::phase_attention(MissionPhase::Unknown, false),
        AttentionState::Working
    );
}

#[test]
fn the_collapsed_summary_names_the_most_urgent_state() {
    use MissionPhase::*;
    assert_eq!(
        most_urgent(&[Some(Settled), Some(Working)]),
        Some((Working, 1))
    );
    assert_eq!(
        most_urgent(&[Some(Working), Some(NeedsYou), Some(Failed), Some(NeedsYou)]),
        Some((NeedsYou, 2))
    );
    assert_eq!(
        most_urgent(&[Some(Settled), Some(Failed)]),
        Some((Failed, 1))
    );
    assert_eq!(
        most_urgent(&[Some(Ended), Some(Settled)]),
        Some((Settled, 1))
    );
    assert_eq!(
        most_urgent(&[Some(Working), Some(Interrupted), Some(Settled)]),
        Some((Interrupted, 1))
    );
    assert_eq!(
        most_urgent(&[Some(Interrupted), Some(Failed)]),
        Some((Failed, 1))
    );
    assert_eq!(
        most_urgent(&[Some(Interrupted), Some(NeedsYou)]),
        Some((NeedsYou, 1))
    );
    assert_eq!(
        collapsed_summary(&[Some(Working), Some(Interrupted)]),
        "2 missions · 1 interrupted"
    );
    assert_eq!(most_urgent(&[None]), None);
    assert_eq!(
        collapsed_summary(&[Some(Working), Some(NeedsYou)]),
        "2 missions · 1 needs you"
    );
    assert_eq!(collapsed_summary(&[Some(Settled)]), "1 mission · 1 settled");
    assert_eq!(collapsed_summary(&[None, None]), "2 missions");
}

#[test]
fn the_middle_half_of_a_chat_row_links_and_its_quarters_reorder() {
    for (y, zone) in [
        (100., ChatRowZone::Before),
        (106., ChatRowZone::Before),
        (108., ChatRowZone::Link),
        (116., ChatRowZone::Link),
        (124., ChatRowZone::Link),
        (125., ChatRowZone::After),
        (131., ChatRowZone::After),
    ] {
        assert_eq!(chat_row_zone(y, 100., 32.), zone, "{y}");
    }
}

#[test]
fn the_picker_lists_linked_chats_then_five_recent_and_searches_every_chat() {
    let choice = |id: &str, active_at: i64, missions: usize| ChatChoice {
        session_id: id.into(),
        title: format!("{id} chat"),
        identity: ChatIdentity {
            runtime: "codex".into(),
            role_handle: None,
        },
        active_at: Some(active_at),
        missions,
    };
    let role_choice = ChatChoice {
        identity: ChatIdentity {
            runtime: "codex".into(),
            role_handle: Some("architect".into()),
        },
        ..choice("role-chat", 10, 0)
    };
    assert_eq!(role_choice.icon().role_avatar_seed(), Some("architect"));
    assert_eq!(choice("plain", 1, 0).icon().asset_path(), "openai.svg");
    let chats = [
        choice("frontman", 1, 2),
        choice("old", 2, 0),
        choice("a", 9, 0),
        choice("b", 8, 0),
        choice("c", 7, 0),
        choice("d", 6, 0),
        choice("e", 5, 0),
        choice("busy", 3, 1),
    ];
    let ids = |entries: Vec<PickerEntry>| {
        entries
            .into_iter()
            .map(|entry| match entry {
                PickerEntry::Heading(key) => key.to_owned(),
                PickerEntry::Chat(chat) => chat.session_id,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(picker_entries(&chats, "")),
        [
            "heading.with_missions",
            "busy",
            "frontman",
            "heading.recent",
            "a",
            "b",
            "c",
            "d",
            "e"
        ]
    );
    assert_eq!(
        ids(picker_entries(&chats, "OLD")),
        ["old"],
        "search reaches every chat"
    );
    assert!(picker_entries(&chats, "nothing").is_empty());
}

#[test]
fn the_picker_hint_says_how_long_ago_a_chat_was_active() {
    use chrono::TimeZone;
    let now = chrono::Local
        .with_ymd_and_hms(2026, 11, 3, 15, 0, 0)
        .unwrap();
    let ago = |minutes: i64| Some((now - chrono::Duration::minutes(minutes)).timestamp_millis());
    assert_eq!(recency(ago(0), now), "now");
    assert_eq!(recency(ago(5), now), "5m");
    assert_eq!(recency(ago(120), now), "2h");
    assert_eq!(recency(ago(20 * 60), now), "Yesterday");
    assert_eq!(recency(None, now), "");
}

#[test]
fn a_mission_drags_onto_a_chat_in_same_or_other_project_that_it_is_not_linked_to() {
    use super::link::DropHint;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let [m1, m2] = ["m1", "m2"].map(|id| mission_node(&store, &mut cx, id));
    link(&store, &mut cx, "m2", Some(linked("chat")));
    let chats = vec![("chat".to_owned(), "chat title".to_owned())];
    sidebar.update(&mut cx, |sidebar, cx| {
        assert!(sidebar.can_link_drop(&m1, &tab, &chats, cx));
        assert_eq!(
            sidebar.link_drop_hint(&m1, &tab, "chat title".into(), cx),
            DropHint::Link("chat title".into())
        );
        assert!(
            !sidebar.can_link_drop(&m2, &tab, &chats, cx),
            "already linked there"
        );
        assert!(
            !sidebar.can_link_drop(&tab, &tab, &chats, cx),
            "only a mission links"
        );
        assert!(
            !sidebar.can_link_drop(&m1, &tab, &[], cx),
            "terminal/empty tabs never accept link drops"
        );
    });
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    let project_node = {
        let conn = core.db.get().unwrap();
        let project =
            runner_daemon::repo::project::create(&conn, "Elsewhere", Some("/tmp/else")).unwrap();
        let project = runner_daemon::repo::node::ensure_project_node(&conn, &project.id).unwrap();
        conn.execute_batch(&format!(
            "UPDATE nodes SET parent_id = '{}' WHERE id = '{m1}'",
            project.id
        ))
        .unwrap();
        project.id
    };
    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    sidebar.update(&mut cx, |sidebar, cx| {
        assert!(
            sidebar.can_link_drop(&m1, &tab, &chats, cx),
            "a mission can drag onto a chat in Recents for 1-step move+link (#1588)"
        );
        assert_eq!(
            sidebar.link_drop_hint(&m1, &tab, "chat title".into(), cx),
            DropHint::MoveAndLinkRecents
        );
    });
    {
        let conn = core.db.get().unwrap();
        conn.execute_batch(&format!(
            "UPDATE nodes SET parent_id = '{project_node}' WHERE id = '{tab}';
             UPDATE nodes SET parent_id = NULL WHERE id = '{m1}'"
        ))
        .unwrap();
    }
    store.update(&mut cx, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    sidebar.update(&mut cx, |sidebar, cx| {
        assert!(
            sidebar.can_link_drop(&m1, &tab, &chats, cx),
            "a mission in Recents can drag onto a chat in a project"
        );
        assert_eq!(
            sidebar.link_drop_hint(&m1, &tab, "chat title".into(), cx),
            DropHint::MoveAndLinkProject("Elsewhere".into())
        );
    });
}

#[test]
fn linking_and_unlinking_go_through_the_daemon_and_unlinking_lands_below_the_group() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    let core = store.read_with(&cx, |store, _| store.test_core.clone());
    core.db
        .get()
        .unwrap()
        .execute(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command, started_at)
             VALUES ('chat', 'running', 'codex', 'codex', '2026-11-03T00:00:00Z')",
            [],
        )
        .unwrap();
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    sidebar.update(&mut cx, |sidebar, cx| {
        sidebar
            .front_page
            .link_mission("m3".into(), "chat".into())
            .unwrap();
        sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
    });
    cx.run_until_parked();
    let linked_to = |cx: &mut TestAppContext| {
        store.read_with(cx, |store, _| {
            store
                .missions
                .iter()
                .find(|summary| summary.mission.id == "m3")
                .and_then(|summary| summary.mission.linked_chat.clone())
                .map(|chat| chat.session_id)
        })
    };
    assert_eq!(linked_to(&mut cx).as_deref(), Some("chat"));
    let m3 = mission_node(&store, &mut cx, "m3");
    assert_eq!(groups(&sidebar, &mut cx).head(&m3), Some(tab.as_str()));

    sidebar.update(&mut cx, |sidebar, cx| {
        sidebar.unlink_mission("m3".into(), cx)
    });
    cx.run_until_parked();
    assert_eq!(linked_to(&mut cx), None);
    let order = store.read_with(&cx, |store, _| {
        let mut root = store
            .nodes
            .iter()
            .filter(|node| node.parent_id.is_none() && node.pinned_position.is_none())
            .collect::<Vec<_>>();
        root.sort_by_key(|node| node.position);
        root.into_iter()
            .map(|node| node.id.clone())
            .collect::<Vec<_>>()
    });
    let tab_at = order.iter().position(|id| *id == tab).unwrap();
    assert_eq!(
        order[tab_at + 1],
        m3,
        "an unlinked mission lands right below its group"
    );
}

struct ScopeRender {
    sidebar: Entity<Sidebar>,
}

impl Render for ScopeRender {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.sidebar.update(cx, |sidebar, cx| {
            let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
            let rows = sidebar.resolved_sidebar_rows_for_tabs(&tabs, cx);
            let groups = LinkGroups::of(&rows);
            let scope = sidebar.scope_rows(&rows, None);
            sidebar.render_scope(
                scope,
                &rows,
                &groups,
                None,
                DropKind::Leaf,
                None,
                &HashMap::new(),
                cx,
            )
        });
        div().w(px(300.)).flex().flex_col().children(rows)
    }
}

#[test]
fn projects_draw_the_group_outline_and_collapse_it_to_a_summary() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    link(&store, &mut cx, "m1", Some(linked("chat")));
    link(&store, &mut cx, "m2", Some(linked("chat")));
    store.update(&mut cx, |store, _| {
        for summary in &mut store.missions {
            summary.phase = Some(if summary.mission.id == "m1" {
                MissionPhase::NeedsYou
            } else {
                MissionPhase::Working
            });
        }
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let host = cx.add_window(|_, _| ScopeRender {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(400.), px(600.)));
    visual.run_until_parked();

    let group = visual
        .debug_bounds(leak(format!("LINK_GROUP {tab}")))
        .unwrap();
    for (mission, inside) in [("m1", true), ("m2", true), ("m3", false)] {
        let row = visual
            .debug_bounds(leak(format!("SIDEBAR_ROW sidebar-mission-{mission}")))
            .unwrap();
        assert_eq!(group.contains(&row.center()), inside, "{mission}");
    }
    assert!(visual
        .debug_bounds(leak(format!("LINK_GROUP_PILL {tab} Expanded 2")))
        .is_some());
    assert!(visual
        .debug_bounds(leak(format!("LINK_GROUP_SUMMARY {tab}")))
        .is_none());

    let toggle = visual
        .debug_bounds(leak(format!("LINK_GROUP_TOGGLE {tab}")))
        .unwrap();
    visual.simulate_click(toggle.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds(leak(format!("LINK_GROUP_PILL {tab} NeedsYou 2")))
        .is_some());
    assert!(visual
        .debug_bounds(leak(format!("LINK_GROUP_SUMMARY {tab}")))
        .is_none());
    assert!(visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m1")
        .is_none());
    assert!(visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m3")
        .is_some());
    store.read_with(&visual, |store, _| {
        assert!(store.settings.sidebar_collapsed_link_groups.contains(&tab));
    });
}

struct ActiveRender {
    sidebar: Entity<Sidebar>,
}

impl Render for ActiveRender {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.sidebar.update(cx, |sidebar, cx| {
                let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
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
    }
}

#[test]
fn active_lists_chats_and_missions_under_agents_with_the_linked_group() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    link(&store, &mut cx, "m2", Some(linked("chat")));
    store.update(&mut cx, |store, _| {
        store.session_statuses.insert("chat".into(), idle());
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    sidebar.update(&mut cx, |sidebar, cx| {
        let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
        let view = sidebar
            .settings(cx)
            .sidebar
            .view(crate::app_settings::PresetKind::Active);
        let projection = sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx);
        assert_eq!(projection.sessions.len(), 1, "one chat tab in Sessions");
        assert_eq!(
            projection.sessions[0].missions.len(),
            1,
            "one linked mission nested under the chat"
        );
        assert_eq!(
            projection.missions.len(),
            2,
            "two standalone missions in Missions"
        );
        let rows = sidebar.resolved_active_rows_for_tabs(&tabs, cx);
        assert_eq!(rows.len(), 4, "the chat and its three missions");
    });
    let host = cx.add_window(|_, _| ActiveRender {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(400.), px(800.)));
    visual.run_until_parked();
    let group = visual
        .debug_bounds(leak(format!("ACTIVE_LINK_GROUP {tab}")))
        .unwrap();
    let m2 = mission_node(&store, &mut visual, "m2");
    let m1 = mission_node(&store, &mut visual, "m1");
    let title = |id: &str| leak(format!("ACTIVE_TITLE {id}"));
    assert!(group.contains(&visual.debug_bounds(title(&m2)).unwrap().center()));
    assert!(!group.contains(&visual.debug_bounds(title(&m1)).unwrap().center()));
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE sessions")
        .is_some());
    assert!(visual
        .debug_bounds("ACTIVE_GROUP_TOGGLE missions")
        .is_some());
    // The same line and alignment as Projects: from the chat's mark, flags 20 px right.
    let near = |a: gpui::Pixels, b: gpui::Pixels| (a - b).abs() <= px(1.);
    let row = |visual: &mut VisualTestContext, id: &str| {
        visual
            .debug_bounds(leak(format!("SIDEBAR_ROW active-{id}")))
            .unwrap()
    };
    let bounds = |visual: &mut VisualTestContext, selector: String| {
        visual
            .debug_bounds(leak(selector.clone()))
            .unwrap_or_else(|| panic!("missing {selector}"))
    };
    let (head, flat, grouped) = (
        row(&mut visual, &tab),
        row(&mut visual, &m1),
        row(&mut visual, &m2),
    );
    let mark = |visual: &mut VisualTestContext, id: &str| {
        bounds(visual, format!("SIDEBAR_MARK active-{id}"))
    };
    let (head_mark, flat_mark, flag) = (
        mark(&mut visual, &tab),
        mark(&mut visual, &m1),
        mark(&mut visual, &m2),
    );
    assert!(near(head.left(), flat.left()), "{head:?} {flat:?}");
    // Without the old leading chevron, the chat's mark aligns directly with peer rows (#1966).
    assert!(
        near(head_mark.left(), flat_mark.left()),
        "{head_mark:?} {flat_mark:?}"
    );
    assert!(near(flag.left(), head_mark.left() + px(20.)), "{flag:?}");
    assert!(near(grouped.right(), flat.right()) && near(head.right(), flat.right()));
    let stub = bounds(&mut visual, format!("LINK_STUB {tab}"));
    assert!(near(stub.center().x, head_mark.center().x), "{stub:?}");
    let branch = bounds(&mut visual, format!("LINK_BRANCH {tab} 0"));
    assert!(branch.right() < flag.left());
    assert!(near(branch.bottom(), grouped.center().y));
    let toggle = bounds(&mut visual, format!("LINK_GROUP_TOGGLE {tab}"));
    let pill = bounds(&mut visual, format!("LINK_GROUP_PILL {tab} Expanded 1"));
    let outline = bounds(&mut visual, format!("LINK_GROUP_OUTLINE {tab}"));
    assert!(
        near(toggle.size.width, px(48.)) && near(toggle.size.height, px(28.)),
        "trailing count button target is 48 x 28 px: {toggle:?}"
    );
    assert!(
        near(pill.size.height, px(20.)) && near(pill.center().y, toggle.center().y),
        "20 px pill centered inside target: {pill:?} {toggle:?}"
    );
    assert!(
        toggle.left() > head_mark.right() && toggle.right() < head.right(),
        "count button sits trailing before the chat status: {toggle:?} {head:?}"
    );
    assert!(near(toggle.center().y, head.center().y));
    assert!(
        grouped.left() == head.left()
            && near(grouped.left(), outline.left())
            && near(grouped.right(), outline.right()),
        "a linked mission's row spans the group like its chat's: {grouped:?} {head:?} {outline:?}"
    );
    assert!(
        near(flat_mark.left(), flat.left() + px(11.)),
        "a flat row keeps its padding: {flat_mark:?} {flat:?}"
    );

    // Collapsing here collapses the group in Projects too: one state per group.
    visual.simulate_click(toggle.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    store.read_with(&visual, |store, _| {
        assert!(store.settings.sidebar_collapsed_link_groups.contains(&tab));
    });
    let collapsed = row(&mut visual, &tab);
    let outline = bounds(&mut visual, format!("LINK_GROUP_OUTLINE {tab}"));
    assert!(
        visual.debug_bounds(title(&m2)).is_none(),
        "its missions hide"
    );
    assert!(
        near(collapsed.size.height, flat.size.height)
            && outline.size.height - collapsed.size.height <= px(2.5),
        "collapsed, the group is one row of the usual height: {collapsed:?} {outline:?} {flat:?}"
    );
    let collapsed_loc = bounds(&mut visual, format!("ACTIVE_LOCATION {tab}"));
    let collapsed_title = bounds(&mut visual, format!("ACTIVE_TITLE {tab}"));
    assert!(
        collapsed.contains(&collapsed_loc.center())
            && collapsed_loc.top() >= collapsed_title.bottom() - px(1.),
        "folding keeps the chat's location line independent: {collapsed_loc:?} {collapsed_title:?}"
    );
    assert!(
        visual
            .debug_bounds(leak(format!("LINK_GROUP_SUMMARY {tab}")))
            .is_none(),
        "collapsed summary line is removed"
    );
    // A hovered row shows its actions instead of its state.
    visual.simulate_mouse_move(
        gpui::point(px(390.), px(790.)),
        None,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    let collapsed_toggle = bounds(&mut visual, format!("LINK_GROUP_TOGGLE {tab}"));
    assert!(
        near(collapsed_toggle.left(), toggle.left())
            && near(collapsed_toggle.size.width, toggle.size.width),
        "count stays in the same horizontal place when folding: before={toggle:?} after={collapsed_toggle:?}"
    );
    assert!([
        "NeedsYou",
        "Failed",
        "Interrupted",
        "Working",
        "Unread",
        "Quiet"
    ]
    .into_iter()
    .find_map(|state| { visual.debug_bounds(leak(format!("LINK_GROUP_PILL {tab} {state} 1"))) })
    .is_some_and(|pill| collapsed.contains(&pill.center())));
    visual.simulate_click(collapsed_toggle.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert!(
        visual.debug_bounds(title(&m2)).is_some(),
        "expanding shows them again"
    );
    assert!(visual
        .debug_bounds(leak(format!("ACTIVE_LOCATION {tab}")))
        .is_some());
    let order = sidebar.update(&mut visual, |sidebar, cx| {
        let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
        sidebar
            .resolved_active_rows_for_tabs(&tabs, cx)
            .iter()
            .map(|row| row.shortcut_row(&sidebar.app_store.read(cx).nodes).node_id)
            .collect::<Vec<_>>()
    });
    let m3 = mission_node(&store, &mut visual, "m3");
    assert_eq!(
        order,
        [tab, m2, m1, m3],
        "Sessions (tab + linked mission) then standalone Missions in creation order"
    );
}

/// A real chat row and a window to drop in, for the drop paths.
fn drop_fixture(
    cx: &mut TestAppContext,
    temp: &std::path::Path,
) -> (Entity<AppStore>, Entity<Sidebar>, VisualTestContext, String) {
    let (store, tab) = store_with_group(cx, temp, &[("chat", "codex")]);
    let core = store.read_with(cx, |store, _| store.test_core.clone());
    core.db
        .get()
        .unwrap()
        .execute_batch(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command, started_at)
             VALUES ('chat', 'running', 'codex', 'codex', '2026-11-03T00:00:00Z')",
        )
        .unwrap();
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let host = cx.add_window(|_, _| ScopeRender {
        sidebar: sidebar.clone(),
    });
    let visual = VisualTestContext::from_window(host.into(), cx);
    (store, sidebar, visual, tab)
}

fn linked_session(
    store: &Entity<AppStore>,
    cx: &mut VisualTestContext,
    mission: &str,
) -> Option<String> {
    store.read_with(cx, |store, _| {
        store
            .missions
            .iter()
            .find(|summary| summary.mission.id == mission)
            .and_then(|summary| summary.mission.linked_chat.as_ref())
            .map(|chat| chat.session_id.clone())
    })
}

#[test]
fn dropping_on_the_middle_of_a_chat_row_links_the_mission() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, sidebar, mut visual, tab) = drop_fixture(&mut cx, temp.path());
    let m1 = mission_node(&store, &mut visual, "m1");

    sidebar.update(&mut visual, |sidebar, cx| {
        sidebar.start_sidebar_drag(m1.clone(), cx);
        sidebar.set_link_drop(
            super::link::LinkDrop {
                mission_node: m1.clone(),
                tab_node: tab.clone(),
                chats: vec![("chat".into(), "chat title".into())],
            },
            cx,
        );
    });
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.commit_sidebar_drop(&m1, window, cx)
        })
    });
    visual.run_until_parked();
    assert_eq!(
        linked_session(&store, &mut visual, "m1").as_deref(),
        Some("chat")
    );
}

#[test]
fn a_drop_into_another_group_links_out_of_its_own_unlinks_and_within_it_keeps_the_link() {
    use super::link::{link_change, LinkChange};
    assert_eq!(
        link_change(Some("tab"), None),
        Some(LinkChange::Link("tab".into()))
    );
    assert_eq!(
        link_change(Some("other"), Some("tab")),
        Some(LinkChange::Link("other".into())),
        "into another chat's group moves the link"
    );
    assert_eq!(link_change(None, Some("tab")), Some(LinkChange::Unlink));
    assert_eq!(
        link_change(Some("tab"), Some("tab")),
        None,
        "reordering keeps the link"
    );
    assert_eq!(link_change(None, None), None);
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn set_phase(
    store: &Entity<AppStore>,
    cx: &mut TestAppContext,
    mission: &str,
    phase: MissionPhase,
) {
    store.update(cx, |store, _| {
        let summary = store
            .missions
            .iter_mut()
            .find(|summary| summary.mission.id == mission)
            .unwrap();
        summary.phase = Some(phase);
    });
}

fn row_attention(
    sidebar: &Entity<Sidebar>,
    cx: &mut TestAppContext,
    mission_node: &str,
) -> crate::surfaces::sidebar::logic::AttentionState {
    sidebar.update(cx, |sidebar, cx| {
        let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
        sidebar
            .resolved_sidebar_rows_for_tabs(&tabs, cx)
            .into_iter()
            .find(|row| row.node().id == mission_node)
            .unwrap()
            .attention()
    })
}

#[test]
fn mission_rows_show_the_daemons_state_over_their_members_statuses() {
    use crate::surfaces::sidebar::logic::AttentionState;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let [m1, m2, m3] = ["m1", "m2", "m3"].map(|id| mission_node(&store, &mut cx, id));

    // A pending question while every member idles.
    set_phase(&store, &mut cx, "m1", MissionPhase::NeedsYou);
    assert_eq!(
        row_attention(&sidebar, &mut cx, &m1),
        AttentionState::NeedsYou
    );
    // A crashed member beside one waiting: the mission needs the person first.
    store.update(&mut cx, |store, _| {
        let summary = store
            .missions
            .iter_mut()
            .find(|s| s.mission.id == "m2")
            .unwrap();
        summary.session_statuses = vec![
            (
                "crashed".into(),
                AgentStatus {
                    lifecycle: Lifecycle::Error,
                    ..Default::default()
                },
            ),
            ("waiting".into(), idle()),
        ];
    });
    set_phase(&store, &mut cx, "m2", MissionPhase::NeedsYou);
    assert_eq!(
        row_attention(&sidebar, &mut cx, &m2),
        AttentionState::NeedsYou
    );
    // Idle members within the settle window are still working.
    set_phase(&store, &mut cx, "m3", MissionPhase::Working);
    assert_eq!(
        row_attention(&sidebar, &mut cx, &m3),
        AttentionState::Working
    );
    set_phase(&store, &mut cx, "m3", MissionPhase::Ended);
    assert_eq!(row_attention(&sidebar, &mut cx, &m3), AttentionState::None);

    let host = cx.add_window(|_, _| ScopeRender {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(400.), px(600.)));
    // A hovered row shows its actions instead of its state.
    visual.simulate_mouse_move(
        gpui::point(px(390.), px(590.)),
        None,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();
    assert!(visual
        .debug_bounds(leak(format!("MISSION_STATE {m1} NeedsYou")))
        .is_some());
    assert!(visual
        .debug_bounds(leak(format!("MISSION_STATE {m3} Ended")))
        .is_some());

    link(&store, &mut visual, "m1", Some(linked("chat")));
    link(&store, &mut visual, "m3", Some(linked("chat")));
    store.update(&mut visual, |store, _| {
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(tab.clone());
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds(leak(format!("LINK_GROUP_PILL {tab} NeedsYou 2")))
            .is_some(),
        "a folded group's count button shows its highest-priority hidden mission signal"
    );
}

#[test]
fn an_ended_linked_mission_stays_in_its_active_group_until_archived() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    link(&store, &mut cx, "m2", Some(linked("chat")));
    store.update(&mut cx, |store, _| {
        store.session_statuses.insert("chat".into(), idle());
        let summary = store
            .missions
            .iter_mut()
            .find(|s| s.mission.id == "m2")
            .unwrap();
        summary.any_session_live = false;
        summary.session_statuses = vec![(
            "m2-member".into(),
            AgentStatus {
                lifecycle: Lifecycle::Stopped,
                ..Default::default()
            },
        )];
        summary.phase = Some(MissionPhase::Ended);
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let m2 = mission_node(&store, &mut cx, "m2");
    let active = |cx: &mut TestAppContext| {
        sidebar.update(cx, |sidebar, cx| {
            let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
            sidebar
                .resolved_active_rows_for_tabs(&tabs, cx)
                .iter()
                .map(|row| row.source.node().id.clone())
                .collect::<Vec<_>>()
        })
    };
    let rows = active(&mut cx);
    assert!(rows.contains(&m2) && rows.contains(&tab));

    store.update(&mut cx, |store, _| {
        let summary = store
            .missions
            .iter_mut()
            .find(|s| s.mission.id == "m2")
            .unwrap();
        summary.mission.archived_at = Some(chrono::Utc::now());
    });
    assert!(!active(&mut cx).contains(&m2), "archiving takes it out");
}

#[test]
fn shortcuts_number_rows_in_the_order_groups_draw() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    // m1..m3 sit below the tab; linking m3 draws it right after the tab.
    link(&store, &mut cx, "m3", Some(linked("chat")));
    let [m1, m2, m3] = ["m1", "m2", "m3"].map(|id| mission_node(&store, &mut cx, id));
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let numbered = |cx: &mut TestAppContext| {
        sidebar.update(cx, |sidebar, cx| {
            let tabs = TabSet::from_rows(&sidebar.app_store.read(cx).nodes);
            sidebar.refresh_shortcut_rows(&tabs, cx);
            sidebar
                .numbered_shortcut_rows
                .iter()
                .map(|row| row.node_id.clone())
                .collect::<Vec<_>>()
        })
    };
    let order = numbered(&mut cx);
    let flat = order
        .iter()
        .filter(|id| **id != tab && **id != m3)
        .cloned()
        .collect::<Vec<_>>();
    let tab_at = order.iter().position(|id| *id == tab).unwrap();
    assert_eq!(
        order[tab_at + 1],
        m3,
        "a linked mission is numbered right after its chat"
    );
    assert_eq!(flat.len(), 2);
    assert!(flat.contains(&m1) && flat.contains(&m2));

    store.update(&mut cx, |store, _| {
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(tab.clone());
    });
    assert!(
        !numbered(&mut cx).contains(&m3),
        "a collapsed group's missions get no numbers"
    );

    store.update(&mut cx, |store, _| {
        store.settings.sidebar_collapsed_link_groups.clear();
        store
            .settings
            .sidebar
            .select(crate::app_settings::SidebarSelection::View(
                crate::app_settings::PresetKind::Active,
            ));
        store.session_statuses.insert("chat".into(), idle());
    });
    let order = numbered(&mut cx);
    let tab_at = order.iter().position(|id| *id == tab).unwrap();
    assert_eq!(
        order[tab_at + 1],
        m3,
        "Active numbers a group's missions under its chat"
    );
    store.update(&mut cx, |store, _| {
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(tab.clone());
    });
    assert!(
        !numbered(&mut cx).contains(&m3),
        "nor while the group is collapsed, in Active too"
    );
}

#[test]
fn recency_follows_the_chats_last_activity_not_its_start() {
    let mut started_yesterday = chat("old", "codex");
    started_yesterday.started_at = Some(chrono::Utc::now() - chrono::Duration::days(1));
    let mut started_today = chat("new", "codex");
    started_today.started_at = Some(chrono::Utc::now() - chrono::Duration::hours(3));
    let layout = PaneLayout::single(Some("old"), &["old".into()]);
    let node = runner_core::protocol::node::NodeRow {
        id: "tab".into(),
        parent_id: None,
        position: 0,
        node_type: runner_core::protocol::node::NodeType::Tab,
        name: None,
        ref_id: None,
        layout: Some(layout.serialize().unwrap()),
        pinned_position: None,
        last_completed_at: Some(chrono::Utc::now().to_rfc3339()),
        last_viewed_at: None,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let nodes = [node];
    let old = super::link::chat_active_at(&started_yesterday, &nodes).unwrap();
    let new = super::link::chat_active_at(&started_today, &nodes).unwrap();
    assert!(
        old > new,
        "the chat used a moment ago is the more recent one"
    );
}

#[test]
fn the_picker_scrolls_within_a_small_window_and_keeps_the_highlight_visible() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, _) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    store.update(&mut cx, |store, _| {
        store.sessions = (0..40)
            .map(|i| chat(&format!("chat-{i:02}"), "codex"))
            .collect();
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    struct PickerHost {
        sidebar: Entity<Sidebar>,
    }
    impl Render for PickerHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .children(self.sidebar.read(cx).link_picker())
        }
    }
    let host = cx.add_window(|_, _| PickerHost {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(500.), px(320.)));
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.open_link_picker(
                "m1".into(),
                None,
                None,
                super::link::PickerAnchor::Pointer,
                window,
                cx,
            )
        })
    });
    visual.run_until_parked();
    // Type to search every chat, then walk far down the list.
    visual.simulate_input("chat-");
    visual.run_until_parked();
    let list = visual.debug_bounds("LINK_PICKER_LIST").unwrap();
    assert!(
        list.bottom() <= px(320.),
        "the list stays inside the window: {list:?}"
    );
    for _ in 0..30 {
        visual.simulate_keystrokes("down");
    }
    visual.run_until_parked();
    let list = visual.debug_bounds("LINK_PICKER_LIST").unwrap();
    let highlighted = visual.debug_bounds("LINK_PICKER_CHAT chat-30").unwrap();
    assert!(
        list.top() <= highlighted.top() && highlighted.bottom() <= list.bottom() + px(1.),
        "the highlighted chat is scrolled into view: {highlighted:?} in {list:?}"
    );

    // A changed search highlights its first match, scrolled back into view.
    visual.simulate_keystrokes("backspace");
    visual.run_until_parked();
    let list = visual.debug_bounds("LINK_PICKER_LIST").unwrap();
    let first = visual.debug_bounds("LINK_PICKER_CHAT chat-00").unwrap();
    assert!(
        list.top() <= first.top() + px(1.) && first.bottom() <= list.bottom() + px(1.),
        "the new first match is in view: {first:?} in {list:?}"
    );
}

/// A real app window over a store whose `chats` are direct chat rows in one tab.
struct RootFixture {
    store: Entity<AppStore>,
    window: gpui::WindowHandle<NativeRoot>,
    sidebar: Entity<Sidebar>,
    tab: String,
    visual: VisualTestContext,
}

impl RootFixture {
    fn new(cx: &mut TestAppContext, temp: &std::path::Path, chats: &[&str]) -> Self {
        let pairs = chats.iter().map(|id| (*id, "codex")).collect::<Vec<_>>();
        let (store, tab) = store_with_group(cx, temp, &pairs);
        let core = store.read_with(cx, |store, _| store.test_core.clone());
        for chat in chats {
            core.db
                .get()
                .unwrap()
                .execute_batch(&format!(
                    "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at)
                     VALUES ('{chat}', 'running', 'codex', 'codex', '{chat} title', '2026-11-03T00:00:00Z')"
                ))
                .unwrap();
        }
        let window =
            crate::surfaces::remote_client::tests::add_window(cx, &store, temp, "link-root");
        let sidebar = window
            .update(cx, |root, _, _| root.sidebar.clone())
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        store.update(&mut visual, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx)
        });
        visual.run_until_parked();
        Self {
            store,
            window,
            sidebar,
            tab,
            visual,
        }
    }

    fn link(&mut self, mission: &str, chat: &str) {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            sidebar
                .front_page
                .link_mission(mission.into(), chat.into())
                .unwrap();
            sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
        });
        self.visual.run_until_parked();
    }

    fn node(&mut self, mission: &str) -> String {
        mission_node(&self.store, &mut self.visual, mission)
    }

    fn linked(&mut self, mission: &str) -> Option<String> {
        linked_session(&self.store, &mut self.visual, mission)
    }

    fn groups(&mut self) -> LinkGroups {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            LinkGroups::of(&sidebar.resolved_sidebar_rows(cx))
        })
    }

    /// The root's own rows, as Recents draws them: grouped missions left out.
    fn flat(&mut self) -> Vec<String> {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            let rows = sidebar.resolved_sidebar_rows(cx);
            let groups = LinkGroups::of(&rows);
            sidebar
                .scope_rows(&rows, None)
                .into_iter()
                .map(|row| row.node().id.clone())
                .filter(|id| groups.head(id).is_none())
                .collect()
        })
    }

    /// Hover then drop in one update, as a real drop arrives: a render between
    /// them clears a drag that no pointer is holding.
    fn drag_drop(
        &mut self,
        dragged: &str,
        kind: DropKind,
        visible: &[String],
        hovered: &str,
        group: Option<String>,
    ) {
        self.drag_drop_at(dragged, kind, visible, hovered, true, group);
    }

    fn drag_drop_at(
        &mut self,
        dragged: &str,
        kind: DropKind,
        visible: &[String],
        hovered: &str,
        after: bool,
        group: Option<String>,
    ) {
        let sidebar = self.sidebar.clone();
        let dragged = dragged.to_owned();
        let visible = visible.to_vec();
        let hovered = hovered.to_owned();
        self.visual.update(|window, cx| {
            sidebar.update(cx, |sidebar, cx| {
                sidebar.start_sidebar_drag(dragged.clone(), cx);
                sidebar.update_row_drop_target(
                    &dragged,
                    kind,
                    None,
                    &visible,
                    &hovered,
                    after,
                    format!("test:{hovered}:{after}"),
                    group,
                    cx,
                );
                assert!(sidebar.drop_target.is_some(), "a drop target");
                sidebar.commit_sidebar_drop(&dragged, window, cx);
            })
        });
        self.visual.run_until_parked();
    }

    /// The label a reorder line shows while `dragged` hovers after `hovered`.
    fn hint(
        &mut self,
        dragged: &str,
        visible: &[String],
        hovered: &str,
        group: Option<String>,
    ) -> Option<super::link::DropHint> {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            sidebar.start_sidebar_drag(dragged.to_owned(), cx);
            sidebar.update_row_drop_target(
                dragged,
                DropKind::Leaf,
                None,
                visible,
                hovered,
                true,
                format!("test:{hovered}:true"),
                group,
                cx,
            );
            let rows = sidebar.resolved_sidebar_rows(cx);
            let hint = sidebar.drop_hint(&rows, &LinkGroups::of(&rows), cx);
            sidebar.clear_sidebar_drag("test", cx);
            hint
        })
    }

    fn pinned(&mut self) -> Vec<String> {
        self.store.read_with(&self.visual, |store, _| {
            let mut pinned = store
                .nodes
                .iter()
                .filter(|node| node.pinned_position.is_some())
                .collect::<Vec<_>>();
            pinned.sort_by_key(|node| node.pinned_position);
            pinned.into_iter().map(|node| node.id.clone()).collect()
        })
    }
}

#[test]
fn dragging_out_of_the_group_unlinks_where_it_drops_and_the_last_one_dissolves_it() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    f.link("m2", "chat");
    let (m1, m2) = (f.node("m1"), f.node("m2"));
    assert_eq!(f.groups().missions(&f.tab).len(), 2);

    let flat = f.flat();
    let tab_at = flat.iter().position(|id| *id == f.tab).unwrap();
    f.drag_drop(&m1, DropKind::Leaf, &flat, flat.last().unwrap(), None);
    assert_eq!(f.linked("m1"), None);
    assert_eq!(
        f.flat().last(),
        Some(&m1),
        "it lands exactly where it was dropped"
    );

    let flat = f.flat();
    f.drag_drop(&m2, DropKind::Leaf, &flat, flat.last().unwrap(), None);
    assert_eq!(f.linked("m2"), None);
    assert!(
        f.groups().missions(&f.tab).is_empty(),
        "the group dissolves"
    );
    let flat = f.flat();
    assert_eq!(
        flat.iter().position(|id| *id == f.tab),
        Some(tab_at),
        "the chat row keeps its place"
    );
}

#[test]
fn a_reorder_line_names_the_chat_its_drop_links_to_or_unlinks_from() {
    use super::link::DropHint;
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    f.link("m2", "chat");
    let (m1, m2, m3) = (f.node("m1"), f.node("m2"), f.node("m3"));
    let tab = f.tab.clone();
    let children = [m1.clone(), m2.clone()];

    let flat = f.flat();
    assert_eq!(
        f.hint(&m1, &flat, flat.last().unwrap(), None),
        Some(DropHint::Unlink("chat title".into())),
        "out of its group among the project's rows"
    );
    assert_eq!(
        f.hint(&m3, &children, &m2, Some(tab.clone())),
        Some(DropHint::Link("chat title".into())),
        "a flat mission dropped after a group's last mission links to its chat"
    );
    assert_eq!(
        f.hint(&m1, &children, &m2, Some(tab)),
        None,
        "a reorder within its own group keeps the link"
    );
    assert_eq!(f.hint(&m3, &flat, &f.tab.clone(), None), None);
}

#[test]
fn dragging_out_into_the_pinned_rows_unlinks_and_pins_it_there() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    let m3 = f.node("m3");
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        let node = sidebar
            .source_nodes(cx)
            .into_iter()
            .find(|node| node.id == m3)
            .unwrap();
        sidebar.front_page.pin(&node, true).unwrap();
        sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
    });
    f.visual.run_until_parked();
    f.link("m1", "chat");
    let m1 = f.node("m1");
    assert_eq!(f.pinned(), std::slice::from_ref(&m3));

    f.drag_drop(&m1, DropKind::Pinned, std::slice::from_ref(&m3), &m3, None);
    assert_eq!(f.linked("m1"), None);
    assert_eq!(f.pinned(), [m3, m1], "pinned exactly where it was dropped");
}

#[test]
fn dragging_out_into_the_pinned_rows_lands_before_the_first_or_between_two() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    for mission in ["m2", "m3"] {
        let node = f.node(mission);
        f.sidebar.update(&mut f.visual, |sidebar, cx| {
            let node = sidebar
                .source_nodes(cx)
                .into_iter()
                .find(|row| row.id == node)
                .unwrap();
            sidebar.front_page.pin(&node, true).unwrap();
            sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
        });
        f.visual.run_until_parked();
    }
    let m1 = f.node("m1");
    let pinned = f.pinned();
    assert_eq!(pinned.len(), 2);

    f.link("m1", "chat");
    f.drag_drop_at(&m1, DropKind::Pinned, &pinned, &pinned[0], false, None);
    assert_eq!(f.linked("m1"), None);
    assert_eq!(
        f.pinned(),
        [m1.clone(), pinned[0].clone(), pinned[1].clone()],
        "before the first pinned row"
    );

    f.link("m1", "chat");
    assert_eq!(
        f.pinned(),
        pinned,
        "linking takes the mission's own pin away"
    );
    f.drag_drop_at(&m1, DropKind::Pinned, &pinned, &pinned[0], true, None);
    assert_eq!(f.linked("m1"), None);
    assert_eq!(
        f.pinned(),
        [pinned[0].clone(), m1, pinned[1].clone()],
        "between the two pinned rows"
    );
}

#[test]
fn a_drop_between_a_several_chat_groups_missions_waits_for_the_chat_and_its_place() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat", "chat2"]);
    f.link("m1", "chat");
    let (m1, m3) = (f.node("m1"), f.node("m3"));
    let order_before = f.flat();

    // Cancelled: nothing changes.
    let tab = f.tab.clone();
    f.drag_drop(
        &m3,
        DropKind::Leaf,
        std::slice::from_ref(&m1),
        &m1,
        Some(tab),
    );
    assert!(f
        .sidebar
        .read_with(&f.visual, |sidebar, _| sidebar.link_picker.is_some()));
    assert_eq!(
        f.linked("m3"),
        None,
        "nothing links before a chat is picked"
    );
    f.visual.simulate_keystrokes("escape");
    f.visual.run_until_parked();
    assert!(f
        .sidebar
        .read_with(&f.visual, |sidebar, _| sidebar.link_picker.is_none()));
    assert_eq!(f.linked("m3"), None);
    assert_eq!(f.flat(), order_before);

    // Picked: the second chat, at the dropped place.
    let tab = f.tab.clone();
    f.drag_drop(
        &m3,
        DropKind::Leaf,
        std::slice::from_ref(&m1),
        &m1,
        Some(tab),
    );
    f.visual.simulate_keystrokes("down enter");
    f.visual.run_until_parked();
    assert_eq!(f.linked("m3").as_deref(), Some("chat2"));
    assert_eq!(
        f.groups().missions(&f.tab),
        [m1, m3],
        "after the mission it was dropped below"
    );
}

#[test]
fn a_chat_the_daemon_rejects_leaves_the_link_and_the_order_as_they_were() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat", "chat2"]);
    f.link("m1", "chat");
    let (m1, m3) = (f.node("m1"), f.node("m3"));
    let order_before = f.flat();

    let tab = f.tab.clone();
    f.drag_drop(
        &m3,
        DropKind::Leaf,
        std::slice::from_ref(&m1),
        &m1,
        Some(tab),
    );
    // The second chat is archived while the picker is open.
    let core = f
        .store
        .read_with(&f.visual, |store, _| store.test_core.clone());
    core.db
        .get()
        .unwrap()
        .execute_batch(
            "UPDATE sessions SET archived_at = '2026-11-03T00:00:00Z' WHERE id = 'chat2'",
        )
        .unwrap();
    f.visual.simulate_keystrokes("down enter");
    f.visual.run_until_parked();
    assert!(f
        .sidebar
        .read_with(&f.visual, |sidebar, _| sidebar.link_picker.is_none()));
    assert_eq!(f.linked("m3"), None, "the link was rejected");
    assert_eq!(f.flat(), order_before, "and the move with it");
    assert_eq!(f.groups().missions(&f.tab), std::slice::from_ref(&m1));
}

#[test]
fn link_to_chat_opens_as_a_submenu_beside_its_row_by_keyboard_and_mouse() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    let m1 = f.node("m1");
    let open_menu = |f: &mut RootFixture| {
        let sidebar = f.sidebar.clone();
        let m1 = m1.clone();
        f.visual.update(|window, cx| {
            sidebar.update(cx, |sidebar, cx| {
                let node = sidebar
                    .source_nodes(cx)
                    .into_iter()
                    .find(|node| node.id == m1)
                    .unwrap();
                let summary = sidebar
                    .app_store
                    .read(cx)
                    .missions
                    .iter()
                    .find(|summary| summary.mission.id == "m1")
                    .cloned()
                    .unwrap();
                sidebar.open_mission_menu(
                    node,
                    summary.into(),
                    gpui::point(px(40.), px(40.)),
                    window,
                    cx,
                );
            })
        });
        f.visual.run_until_parked();
    };
    let state = |f: &mut RootFixture| {
        f.sidebar.read_with(&f.visual, |sidebar, _| {
            (
                sidebar.context_menu.is_some(),
                sidebar.link_picker.is_some(),
            )
        })
    };

    open_menu(&mut f);
    f.visual.simulate_keystrokes("down down right");
    f.visual.run_until_parked();
    assert_eq!(
        state(&mut f),
        (true, true),
        "the menu stays while its submenu opens"
    );
    f.visual.simulate_keystrokes("escape");
    f.visual.run_until_parked();
    assert_eq!(state(&mut f), (true, false), "Escape returns to the menu");

    let row = f.visual.debug_bounds("CONTEXT_MENU_ITEM_2").unwrap();
    f.visual
        .simulate_click(row.center(), gpui::Modifiers::default());
    f.visual.run_until_parked();
    assert_eq!(state(&mut f), (true, true));
    let picker = f.visual.debug_bounds("LINK_PICKER").unwrap();
    assert!(
        picker.left() >= row.right(),
        "beside its row: {picker:?} {row:?}"
    );

    // A press inside the submenu is the submenu's, not its backdrop's.
    let chat = f.visual.debug_bounds("LINK_PICKER_CHAT chat").unwrap();
    f.visual
        .simulate_click(chat.center(), gpui::Modifiers::default());
    f.visual.run_until_parked();
    assert_eq!(state(&mut f), (false, false), "picking closes both");
    assert_eq!(f.linked("m1").as_deref(), Some("chat"));
}

#[test]
fn the_mission_header_links_back_to_its_chat_and_follows_link_changes() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    let window = f.window;
    window
        .update(&mut f.visual, |root, window, cx| {
            root.open_mission("m1".into(), window, cx)
        })
        .unwrap();
    f.visual.run_until_parked();
    let caption = f.visual.debug_bounds("MISSION_LINKED_CHAT").unwrap();

    f.store.update(&mut f.visual, |store, _| {
        let summary = store
            .missions
            .iter_mut()
            .find(|s| s.mission.id == "m1")
            .unwrap();
        summary.mission.linked_chat.as_mut().unwrap().archived = true;
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.visual
        .simulate_click(caption.center(), gpui::Modifiers::default());
    f.visual.run_until_parked();
    let route = window
        .read_with(&f.visual, |root, _| root.route.clone())
        .unwrap();
    assert_eq!(
        route,
        AppRoute::Mission("m1".into()),
        "an archived chat opens nothing"
    );

    f.store.update(&mut f.visual, |store, _| {
        let summary = store
            .missions
            .iter_mut()
            .find(|s| s.mission.id == "m1")
            .unwrap();
        summary.mission.linked_chat.as_mut().unwrap().archived = false;
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let caption = f.visual.debug_bounds("MISSION_LINKED_CHAT").unwrap();
    f.visual
        .simulate_click(caption.center(), gpui::Modifiers::default());
    f.visual.run_until_parked();
    let (route, active) = window
        .read_with(&f.visual, |root, _| {
            (
                root.route.clone(),
                root.tabs.active_tab_id().map(str::to_owned),
            )
        })
        .unwrap();
    assert_eq!(route, AppRoute::Chat, "the caption opens the chat");
    assert_eq!(active.as_deref(), Some(f.tab.as_str()));

    window
        .update(&mut f.visual, |root, window, cx| {
            root.open_mission("m1".into(), window, cx)
        })
        .unwrap();
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.unlink_mission("m1".into(), cx)
    });
    f.visual.run_until_parked();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    assert!(
        f.visual.debug_bounds("MISSION_LINKED_CHAT").is_none(),
        "unlinking takes the caption away"
    );
}

#[test]
fn a_linked_missions_pin_reads_and_acts_on_its_group() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    let m1 = f.node("m1");
    let pinned = |f: &mut RootFixture| {
        let m1 = m1.clone();
        f.sidebar.update(&mut f.visual, |sidebar, cx| {
            let node = sidebar
                .source_nodes(cx)
                .into_iter()
                .find(|node| node.id == m1)
                .unwrap();
            sidebar.mission_menu_pinned(&node, cx)
        })
    };
    assert!(!pinned(&mut f));

    // The menu's Pin goes through the mission's node; the daemon pins the group.
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        let node = sidebar
            .source_nodes(cx)
            .into_iter()
            .find(|node| node.id == m1)
            .unwrap();
        sidebar.front_page.pin(&node, true).unwrap();
        sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
    });
    f.visual.run_until_parked();
    assert_eq!(
        f.pinned(),
        [f.tab.clone()],
        "the group's chat is pinned, not the mission"
    );
    assert!(pinned(&mut f), "the mission's menu now offers Unpin");
}

#[test]
fn the_mission_header_pins_and_unpins_a_linked_missions_group() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    let window = f.window;
    window
        .update(&mut f.visual, |root, window, cx| {
            root.open_mission("m1".into(), window, cx)
        })
        .unwrap();
    f.visual.run_until_parked();
    let workspace = window
        .read_with(&f.visual, |root, _| root.mission_workspace.clone())
        .unwrap();
    let toggle = |f: &mut RootFixture| {
        let workspace = workspace.clone();
        f.visual.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_pin_for_test(window, cx)
            })
        });
        f.visual.run_until_parked();
    };
    let offered =
        |f: &mut RootFixture| workspace.read_with(&f.visual, |w, _| w.menu_pinned_for_test());
    assert!(!offered(&mut f), "the header offers Pin");

    toggle(&mut f);
    assert_eq!(f.pinned(), [f.tab.clone()], "Pin pins the group");
    assert!(offered(&mut f), "the header now offers Unpin");
    toggle(&mut f);
    assert!(f.pinned().is_empty(), "Unpin unpins the group");
    assert!(!offered(&mut f));

    // Pinned from the sidebar, the header follows.
    let tab = f.tab.clone();
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        let node = sidebar
            .source_nodes(cx)
            .into_iter()
            .find(|node| node.id == tab)
            .unwrap();
        sidebar.front_page.pin(&node, true).unwrap();
        sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
    });
    f.visual.run_until_parked();
    assert!(offered(&mut f), "the header follows the sidebar's pin");
}

#[test]
fn a_remote_window_gates_link_and_unlink_drops_on_host_capabilities() {
    use crate::surfaces::remote_client::tests as remote_test;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for capable in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
        remote_test::enable_missions(&fake);
        if !capable {
            fake.without_features(&["linkMission", "unlinkMission"]);
        }
        let mission = |id: &str, linked: bool| {
            let mut mission = serde_json::json!({"id":id,"project":null,"title":id,"crew":"Duo","state":"running","pinned":false,"members":[],"asks":[],"shells":[]});
            if linked {
                mission["linkedChat"] = serde_json::json!({"sessionId":"c","title":"Chat","archived":false,"reports":true});
            }
            mission
        };
        fake.set_overview(
            serde_json::from_value(serde_json::json!({
                "projects":[],
                "tabs":[
                    {"id":"chat-tab","project":null,"name":"Chat tab","pinned":false,"panes":{"session":"c"},"shells":[]},
                    {"id":"pinned-tab","project":null,"name":"Pinned tab","pinned":true,"panes":{"session":"d"},"shells":[]}
                ],
                "missions":[mission("linked-a", true), mission("linked-b", true), mission("flat", false)],
                "sessions":{
                    "c":{"kind":"chat","title":"Chat","runtime":"codex","status":"working","unread":false},
                    "d":{"kind":"chat","title":"Pinned","runtime":"codex","status":"working","unread":false}
                }
            }))
            .unwrap(),
        );
        let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-link-drops");
        window
            .update(&mut cx, |root, window, cx| {
                remote_test::choose_host(root, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let sidebar = window
            .read_with(&cx, |root, _| {
                root.remote_client.workspace().unwrap().sidebar.clone()
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.update(|_, cx| {
            sidebar.update(cx, |sidebar, cx| {
                let rows = sidebar.resolved_sidebar_rows(cx);
                let groups = LinkGroups::of(&rows);
                let node = |mission: &str| {
                    rows.iter()
                        .find_map(|row| match row {
                            SidebarRow::Mission { node, summary, .. }
                                if summary.mission.id == mission =>
                            {
                                Some(node.id.clone())
                            }
                            _ => None,
                        })
                        .unwrap()
                };
                let (a, b, flat) = (node("linked-a"), node("linked-b"), node("flat"));
                let tab = groups.head(&a).unwrap().to_owned();
                assert_eq!(groups.missions(&tab), [a.clone(), b.clone()]);
                let chats = vec![("c".to_owned(), "Chat".to_owned())];
                assert_eq!(
                    sidebar.can_link_drop(&flat, &tab, &chats, cx),
                    capable,
                    "capable={capable}"
                );
                assert!(
                    !sidebar.can_link_drop(&a, &tab, &chats, cx),
                    "already linked there"
                );
                let own_rows = sidebar
                    .scope_rows(&rows, None)
                    .into_iter()
                    .map(|row| row.node().id.clone())
                    .filter(|id| groups.head(id).is_none())
                    .collect::<Vec<_>>();
                let pinned = rows
                    .iter()
                    .filter(|row| row.node().pinned_position.is_some())
                    .map(|row| row.node().id.clone())
                    .collect::<Vec<_>>();
                let mut target = |sidebar: &mut Sidebar,
                                  dragged: &str,
                                  kind: DropKind,
                                  visible: &[String],
                                  hovered: &str,
                                  group: Option<String>| {
                    sidebar.update_row_drop_target(
                        dragged,
                        kind,
                        None,
                        visible,
                        hovered,
                        true,
                        format!("test:{hovered}"),
                        group,
                        cx,
                    );
                    sidebar.drop_target.is_some()
                };
                let last = own_rows.last().unwrap().clone();
                assert_eq!(
                    target(sidebar, &a, DropKind::Leaf, &own_rows, &last, None),
                    capable,
                    "drag out of the group (capable={capable})"
                );
                assert_eq!(
                    target(sidebar, &a, DropKind::Pinned, &pinned, &pinned[0], None),
                    capable,
                    "drag into the pinned rows (capable={capable})"
                );
                let missions = groups.missions(&tab).to_vec();
                assert_eq!(
                    target(
                        sidebar,
                        &flat,
                        DropKind::Leaf,
                        &missions,
                        &a,
                        Some(tab.clone())
                    ),
                    capable,
                    "drag into a group (capable={capable})"
                );
                assert!(
                    target(
                        sidebar,
                        &a,
                        DropKind::Leaf,
                        &missions,
                        &b,
                        Some(tab.clone())
                    ),
                    "a reorder within the group remains"
                );
                assert!(
                    target(sidebar, &flat, DropKind::Leaf, &own_rows, &last, None),
                    "and an unlinked mission still reorders"
                );
            })
        });
    }
}

#[test]
fn remote_mission_menus_and_picker_source_follow_host_capabilities_and_project_scope() {
    use crate::surfaces::remote_client::tests as remote_test;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    for capable in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
        remote_test::enable_missions(&fake);
        if !capable {
            fake.without_features(&["linkMission", "unlinkMission"]);
        }
        // Seed a colliding local project and chat in AppStore so the test proves the
        // remote picker reads only the host overview, never local store rows.
        store.update(&mut cx, |store, _| {
            store
                .projects
                .push(runner_core::protocol::project::ProjectRow {
                    id: "proj-a".into(),
                    name: "Local Colliding Project".into(),
                    cwd: Some("/tmp".into()),
                    position: 0,
                    created_at: "2026-11-13T00:00:00Z".into(),
                });
            let mut local_chat = chat("local-only-chat", "codex");
            local_chat.project_id = Some("proj-a".into());
            store.sessions.push(local_chat);
        });
        let host_overview: runner_core::companion::Overview =
            serde_json::from_value(serde_json::json!({
                "projects":[
                    {"id":"proj-a","name":"Host Project A"},
                    {"id":"proj-b","name":"Host Project B"}
                ],
                "tabs":[
                    {
                        "id":"proj-a-split",
                        "project":"proj-a",
                        "name":"Split tab",
                        "pinned":false,
                        "panes":{
                            "split":"column",
                            "sizes":[0.5, 0.5],
                            "a":{"session":"chat-1"},
                            "b":{"split":"row","sizes":[0.5, 0.5],"a":{"session":"shell-1"},"b":{"session":"chat-2"}}
                        },
                        "shells":["shell-1"]
                    },
                    {
                        "id":"proj-b-tab",
                        "project":"proj-b",
                        "name":"Other project tab",
                        "pinned":false,
                        "panes":{"session":"other-chat"},
                        "shells":[]
                    },
                    {
                        "id":"recents-tab",
                        "project":null,
                        "name":"Recents tab",
                        "pinned":false,
                        "panes":{"session":"recents-chat"},
                        "shells":[]
                    }
                ],
                "missions":[
                    {
                        "id":"linked-m",
                        "project":"proj-a",
                        "title":"Linked mission",
                        "crew":"Duo",
                        "state":"running",
                        "pinned":false,
                        "linkedChat":{"sessionId":"chat-1","title":"Host Chat 1","archived":false,"reports":true},
                        "members":[{"handle":"coder","role":"Coder","runtime":"codex","session":"member-1","lead":true,"status":"working","unread":false}],
                        "asks":[],
                        "shells":[]
                    },
                    {
                        "id":"flat-m",
                        "project":"proj-a",
                        "title":"Flat mission",
                        "crew":"Duo",
                        "state":"running",
                        "pinned":false,
                        "members":[],
                        "asks":[],
                        "shells":[]
                    }
                ],
                "sessions":{
                    "chat-1":{"kind":"chat","title":"Host Chat 1","runtime":"codex","status":"working","unread":false},
                    "chat-2":{"kind":"chat","title":"","runtime":"claude","status":"stopped","unread":false},
                    "shell-1":{"kind":"shell","title":"zsh","status":"working","unread":false},
                    "member-1":{"kind":"agent","title":"@coder","runtime":"codex","status":"working","unread":false},
                    "other-chat":{"kind":"chat","title":"Other Project Chat","runtime":"codex","status":"working","unread":false},
                    "recents-chat":{"kind":"chat","title":"Recents Chat","runtime":"codex","status":"working","unread":false}
                }
            }))
            .unwrap();
        fake.set_overview(host_overview);
        let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-link-menus");
        window
            .update(&mut cx, |root, window, cx| {
                remote_test::choose_host(root, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let sidebar = window
            .read_with(&cx, |root, _| {
                root.remote_client.workspace().unwrap().sidebar.clone()
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);

        let supported_actions = |visual: &mut VisualTestContext, mission_id: &str| {
            visual.update(|_, cx| {
                let s = sidebar.read(cx);
                let rows = s.resolved_sidebar_rows(cx);
                let (node, summary) = rows
                    .into_iter()
                    .find_map(|row| match row {
                        SidebarRow::Mission { node, summary, .. }
                            if summary.mission.id == mission_id =>
                        {
                            Some((node, summary))
                        }
                        _ => None,
                    })
                    .unwrap();
                menus::mission_menu_entries(
                    &node.id,
                    s.mission_menu_pinned(&node, cx),
                    !s.pin_blocked_for_node(&node.id, cx),
                    &summary.mission.id,
                    summary.mission.title,
                    summary.mission.linked_chat.as_ref(),
                )
                .into_iter()
                .filter(|(_, action)| s.menu_action_supported(action, cx))
                .map(|(_, action)| action)
                .collect::<Vec<_>>()
            })
        };

        let linked_actions = supported_actions(&mut visual, "linked-m");
        assert_eq!(
            linked_actions
                .iter()
                .any(|a| matches!(a, SidebarMenuAction::LinkToChat(id) if id == "linked-m")),
            capable
        );
        assert_eq!(
            linked_actions
                .iter()
                .any(|a| matches!(a, SidebarMenuAction::UnlinkMission(id) if id == "linked-m")),
            capable
        );
        let flat_actions = supported_actions(&mut visual, "flat-m");
        assert_eq!(
            flat_actions
                .iter()
                .any(|a| matches!(a, SidebarMenuAction::LinkToChat(id) if id == "flat-m")),
            capable
        );
        assert!(!flat_actions
            .iter()
            .any(|a| matches!(a, SidebarMenuAction::UnlinkMission(_))));

        if !capable {
            continue;
        }

        visual.update(|window, cx| {
            sidebar.update(cx, |sidebar, cx| {
                let choices = sidebar.chat_choices(Some("proj-a"), None, cx);
                assert_eq!(
                    choices
                        .iter()
                        .map(|c| (c.session_id.as_str(), c.title.as_str(), c.missions))
                        .collect::<Vec<_>>(),
                    [("chat-1", "Host Chat 1", 1), ("chat-2", "claude", 0)],
                    "only direct agent chats in proj-a appear, with host titles and mission counts"
                );
                sidebar.open_link_picker(
                    "flat-m".into(),
                    None,
                    None,
                    super::link::PickerAnchor::Pointer,
                    window,
                    cx,
                );
            });
        });
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        let placeholder = sidebar.read_with(&visual, |sidebar, cx| {
            sidebar
                .link_picker
                .as_ref()
                .unwrap()
                .read(cx)
                .search_placeholder(cx)
        });
        assert_eq!(placeholder, "Search chats in Host Project A");
        assert!(visual.debug_bounds("LINK_PICKER_CHAT chat-1").is_some());
        assert!(visual.debug_bounds("LINK_PICKER_CHAT chat-2").is_some());
        assert!(visual.debug_bounds("LINK_PICKER_CHAT shell-1").is_none());
        assert!(visual.debug_bounds("LINK_PICKER_CHAT member-1").is_none());
        assert!(visual.debug_bounds("LINK_PICKER_CHAT other-chat").is_none());
        assert!(visual
            .debug_bounds("LINK_PICKER_CHAT local-only-chat")
            .is_none());
    }
}

#[test]
fn remote_link_unlink_and_drag_wait_for_overview_push_and_surface_errors_without_regrouping() {
    use crate::surfaces::remote_client::tests as remote_test;
    use runner_core::protocol::ClientError;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    remote_test::enable_missions(&fake);

    let build_overview = |m1_chat: Option<(&str, &str)>, m2_chat: Option<(&str, &str)>| {
        let mission_json = |id: &str, linked: Option<(&str, &str)>| {
            let mut m = serde_json::json!({
                "id": id,
                "project": null,
                "title": id,
                "crew": "Duo",
                "state": "running",
                "pinned": false,
                "members": [],
                "asks": [],
                "shells": []
            });
            if let Some((session_id, title)) = linked {
                m["linkedChat"] = serde_json::json!({
                    "sessionId": session_id,
                    "title": title,
                    "archived": false,
                    "reports": true
                });
            }
            m
        };
        serde_json::from_value(serde_json::json!({
            "projects": [],
            "tabs": [
                {
                    "id": "single-tab",
                    "project": null,
                    "name": "Single tab",
                    "pinned": false,
                    "panes": {"session": "c1"},
                    "shells": []
                },
                {
                    "id": "multi-tab",
                    "project": null,
                    "name": "Multi tab",
                    "pinned": false,
                    "panes": {
                        "split": "column",
                        "sizes": [0.5, 0.5],
                        "a": {"session": "c2"},
                        "b": {"session": "c3"}
                    },
                    "shells": []
                },
                {
                    "id": "pinned-tab",
                    "project": null,
                    "name": "Pinned tab",
                    "pinned": true,
                    "panes": {"session": "cp"},
                    "shells": []
                }
            ],
            "missions": [mission_json("m1", m1_chat), mission_json("m2", m2_chat)],
            "sessions": {
                "c1": {"kind": "chat", "title": "Chat 1", "runtime": "codex", "status": "working", "unread": false},
                "c2": {"kind": "chat", "title": "Chat 2", "runtime": "codex", "status": "working", "unread": false},
                "c3": {"kind": "chat", "title": "Chat 3", "runtime": "claude", "status": "working", "unread": false},
                "cp": {"kind": "chat", "title": "Pinned Chat", "runtime": "codex", "status": "working", "unread": false}
            }
        }))
        .unwrap()
    };

    fake.set_overview(build_overview(None, Some(("c2", "Chat 2"))));
    let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-link-actions");
    window
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let local_calls_before = fake.local_call_count();
    let sidebar = window
        .read_with(&cx, |root, _| {
            root.remote_client.workspace().unwrap().sidebar.clone()
        })
        .unwrap();
    let window_entity = window;
    let mut visual = VisualTestContext::from_window(window.into(), &cx);

    let group_head = |visual: &VisualTestContext, mission_id: &str| {
        sidebar.read_with(visual, |sidebar, cx| {
            let rows = sidebar.resolved_sidebar_rows(cx);
            let groups = LinkGroups::of(&rows);
            let node_id = rows
                .iter()
                .find_map(|row| match row {
                    SidebarRow::Mission { node, summary, .. }
                        if summary.mission.id == mission_id =>
                    {
                        Some(node.id.clone())
                    }
                    _ => None,
                })
                .unwrap();
            groups.head(&node_id).map(str::to_owned)
        })
    };
    let action_error = |visual: &VisualTestContext| {
        window_entity
            .read_with(visual, |root, _| {
                root.toasts
                    .active()
                    .filter(|toast| toast.tone == crate::toast::ToastTone::Error)
                    .map(|toast| toast.message.clone())
            })
            .unwrap()
    };

    // 1. Menu LinkToChat -> picker selection sends linkMission, does NOT regroup optimistically,
    //    and regroups only once the host pushes an updated overview.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::LinkToChat("m1".into()),
                window,
                cx,
            );
        });
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let c1_row = visual.debug_bounds("LINK_PICKER_CHAT c1").unwrap();
    visual.simulate_click(c1_row.center(), gpui::Modifiers::default());
    visual.run_until_parked();

    assert_eq!(
        remote_test::action_trace(&fake, "linkMission"),
        [serde_json::json!({"id": 0, "type": "linkMission", "mission": "m1", "session": "c1"})]
    );
    assert_eq!(
        group_head(&visual, "m1"),
        None,
        "remote sidebar must not optimistically regroup before host overview arrives"
    );
    fake.set_overview(build_overview(
        Some(("c1", "Chat 1")),
        Some(("c2", "Chat 2")),
    ));
    visual.run_until_parked();
    assert_eq!(
        group_head(&visual, "m1").as_deref(),
        Some("single-tab"),
        "regroups once host overview includes linkedChat"
    );
    assert_eq!(action_error(&visual), None);

    // 2. Menu UnlinkMission sends unlinkMission, waits for overview push, then ungroups.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::UnlinkMission("m1".into()),
                window,
                cx,
            );
        });
    });
    visual.run_until_parked();
    assert_eq!(
        remote_test::action_trace(&fake, "unlinkMission"),
        [serde_json::json!({"id": 0, "type": "unlinkMission", "mission": "m1"})]
    );
    assert_eq!(
        group_head(&visual, "m1").as_deref(),
        Some("single-tab"),
        "remote sidebar must not optimistically ungroup before host overview arrives"
    );
    fake.set_overview(build_overview(None, Some(("c2", "Chat 2"))));
    visual.run_until_parked();
    assert_eq!(group_head(&visual, "m1"), None);

    // 3. Drag onto a single-chat row sends linkMission; drag into a multi-chat group opens the
    //    picker with PendingMove and sends linkMission followed by move.
    let (m1_node, m2_node) = sidebar.read_with(&visual, |sidebar, cx| {
        let rows = sidebar.resolved_sidebar_rows(cx);
        let find = |id: &str| {
            rows.iter()
                .find_map(|row| match row {
                    SidebarRow::Mission { node, summary, .. } if summary.mission.id == id => {
                        Some(node.id.clone())
                    }
                    _ => None,
                })
                .unwrap()
        };
        (find("m1"), find("m2"))
    });

    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_link_drop(
                super::link::LinkDrop {
                    mission_node: m1_node.clone(),
                    tab_node: "single-tab".into(),
                    chats: vec![("c1".into(), "Chat 1".into())],
                },
                cx,
            );
            sidebar.commit_sidebar_drop(&m1_node, window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(remote_test::action_trace(&fake, "linkMission").len(), 2);
    assert_eq!(
        remote_test::action_trace(&fake, "linkMission")[1],
        serde_json::json!({"id": 0, "type": "linkMission", "mission": "m1", "session": "c1"})
    );

    // Drag `m1` into `multi-tab`'s link group (`m2` is already linked to `c2` in `multi-tab`).
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.update_row_drop_target(
                &m1_node,
                DropKind::Leaf,
                None,
                std::slice::from_ref(&m2_node),
                &m2_node,
                true,
                "test:multi".into(),
                Some("multi-tab".into()),
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop(&m1_node, window, cx);
            assert!(
                sidebar.link_picker.is_some(),
                "dropping into a multi-chat group opens the chat picker"
            );
        });
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    // First verify a rejected linkMission with PendingMove surfaces action_error, skips move,
    // and leaves grouping untouched.
    let moves_before_reject = remote_test::action_trace(&fake, "move").len();
    fake.queue_result(
        "linkMission",
        Err(ClientError::msg("The host could not complete the request.")),
    );
    let c3_row = visual.debug_bounds("LINK_PICKER_CHAT c3").unwrap();
    visual.simulate_click(c3_row.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        action_error(&visual).as_deref(),
        Some("The host could not complete the request.")
    );
    assert_eq!(
        remote_test::action_trace(&fake, "move").len(),
        moves_before_reject,
        "a rejected linkMission short-circuits before sending move"
    );
    assert_eq!(group_head(&visual, "m1"), None);

    // Now succeed with the multi-chat group drop -> sends linkMission then move.
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.update_row_drop_target(
                &m1_node,
                DropKind::Leaf,
                None,
                std::slice::from_ref(&m2_node),
                &m2_node,
                true,
                "test:multi".into(),
                Some("multi-tab".into()),
                cx,
            );
            sidebar.commit_sidebar_drop(&m1_node, window, cx);
        });
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let c3_row = visual.debug_bounds("LINK_PICKER_CHAT c3").unwrap();
    visual.simulate_click(c3_row.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(action_error(&visual), None);
    assert_eq!(
        remote_test::action_trace(&fake, "linkMission")
            .last()
            .unwrap()["session"],
        "c3"
    );
    assert_eq!(
        remote_test::action_trace(&fake, "move").len(),
        moves_before_reject + 1
    );

    // 4. Drag `m2` out of its group: first verify rejected unlinkMission leaves grouping unchanged
    //    and skips move/pin, then verify accepted drops send unlinkMission + move (and + pin + reorderPinned).
    fake.queue_result(
        "unlinkMission",
        Err(ClientError::msg("Cannot unlink right now.")),
    );
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            let own = vec![
                "single-tab".to_owned(),
                "multi-tab".to_owned(),
                m1_node.clone(),
            ];
            sidebar.update_row_drop_target(
                &m2_node,
                DropKind::Leaf,
                None,
                &own,
                "single-tab",
                true,
                "test:unlink-reject".into(),
                None,
                cx,
            );
            sidebar.commit_sidebar_drop(&m2_node, window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(
        action_error(&visual).as_deref(),
        Some("Cannot unlink right now.")
    );
    assert_eq!(
        remote_test::action_trace(&fake, "move").len(),
        moves_before_reject + 1,
        "rejected unlinkMission skips move"
    );
    assert_eq!(group_head(&visual, "m2").as_deref(), Some("multi-tab"));

    // Accepted drag out to pinned rows sends unlinkMission, pin, and reorderPinned.
    let pins_before = remote_test::action_trace(&fake, "pin").len();
    let reorders_before = remote_test::action_trace(&fake, "reorderPinned").len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            let pinned = vec!["pinned-tab".to_owned()];
            sidebar.update_row_drop_target(
                &m2_node,
                DropKind::Pinned,
                None,
                &pinned,
                "pinned-tab",
                true,
                "test:unlink-pin".into(),
                None,
                cx,
            );
            sidebar.commit_sidebar_drop(&m2_node, window, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(action_error(&visual), None);
    assert_eq!(
        remote_test::action_trace(&fake, "unlinkMission")
            .last()
            .unwrap()["mission"],
        "m2"
    );
    assert_eq!(
        remote_test::action_trace(&fake, "pin").len(),
        pins_before + 1
    );
    assert_eq!(
        remote_test::action_trace(&fake, "reorderPinned").len(),
        reorders_before + 1
    );
    assert_eq!(
        fake.local_call_count(),
        local_calls_before,
        "remote link/unlink operations never call the local daemon"
    );
}

#[test]
fn a_group_is_one_card_that_takes_the_selection_without_moving() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    let window = f.window;
    window
        .update(&mut f.visual, |root, _, cx| {
            root.set_route(AppRoute::RoleDetail("role".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let selector = leak(format!("LINK_GROUP_OUTLINE {}", f.tab));
    let outline = f.visual.debug_bounds(selector).unwrap();
    assert_eq!(
        crate::theme_snapshot::recorded_border("LINK_GROUP_OUTLINE_STYLE"),
        Some(theme::chrome_selected_border())
    );
    assert_eq!(
        crate::theme_snapshot::recorded_fill("LINK_GROUP_FILL_STYLE"),
        Some(gpui::Fill::from(theme::chrome_group())),
        "an idle group is a card of its own"
    );

    window
        .update(&mut f.visual, |root, window, cx| {
            root.open_mission("m1".into(), window, cx)
        })
        .unwrap();
    f.visual.run_until_parked();
    assert_eq!(
        crate::theme_snapshot::recorded_fill("LINK_GROUP_FILL_STYLE"),
        Some(gpui::Fill::from(theme::chrome_selected())),
        "a selected linked mission selects its whole group"
    );
    assert_eq!(
        crate::theme_snapshot::recorded_border("LINK_GROUP_OUTLINE_STYLE"),
        Some(theme::chrome_selected_border()),
        "the outline stays the same hairline"
    );
    assert_eq!(
        f.visual.debug_bounds(selector),
        Some(outline),
        "nothing moves"
    );
    assert_eq!(
        crate::theme_snapshot::recorded_border("LINKED_MISSION_ROW_STYLE"),
        Some(gpui::transparent_black()),
        "its row shows no border of its own"
    );

    crate::theme_snapshot::clear_border("LINKED_MISSION_ROW_STYLE");
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .select(crate::app_settings::SidebarSelection::View(
                    crate::app_settings::PresetKind::Active,
                ))
        });
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let node = f.node("m1");
    assert!(f
        .visual
        .debug_bounds(leak(format!("SIDEBAR_ROW active-{node}")))
        .is_some());
    assert_eq!(
        crate::theme_snapshot::recorded_border("LINKED_MISSION_ROW_STYLE"),
        Some(gpui::transparent_black()),
        "nor in Active"
    );
}

#[test]
fn only_the_last_linked_mission_rounds_into_the_outlines_corners() {
    let corners = |shape: MissionShape| {
        let mut row = shape.apply(gpui::div().id("row"));
        let radii = row.style().corner_radii.clone();
        [
            radii.top_left,
            radii.top_right,
            radii.bottom_left,
            radii.bottom_right,
        ]
    };
    let radius = |px: f32| Some(gpui::AbsoluteLength::from(rems(px / 16.)));
    let square = radius(0.);
    for shape in [
        MissionShape::linked(false, false),
        MissionShape::linked(true, false),
    ] {
        assert!(
            corners(shape) == [square; 4],
            "a middle row meets the outline square"
        );
    }
    for shape in [
        MissionShape::linked(false, true),
        MissionShape::linked(true, true),
    ] {
        assert!(
            corners(shape) == [square, square, radius(6.), radius(6.)],
            "the last linked mission rounds into the flush outline's bottom corners"
        );
    }
}

#[test]
fn a_pointer_drag_from_left_of_a_linked_missions_flag_reorders_it_and_takes_it_out() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    f.link("m2", "chat");
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let bounds = |f: &mut RootFixture, selector: String| {
        f.visual
            .debug_bounds(leak(selector.clone()))
            .unwrap_or_else(|| panic!("missing {selector}"))
    };
    let mission_row = |f: &mut RootFixture, mission: &str| {
        bounds(f, format!("SIDEBAR_ROW sidebar-mission-{mission}"))
    };
    let tab = f.tab.clone();
    let outline = bounds(&mut f, format!("LINK_GROUP_OUTLINE {tab}"));
    let drag = |f: &mut RootFixture, mission: &str, target: &str| {
        let row = mission_row(f, mission);
        let flag = bounds(f, format!("SIDEBAR_MARK sidebar-mission-{mission}"));
        let from = gpui::point(outline.left() + px(2.), row.center().y);
        assert!(from.x < flag.left(), "{row:?} {flag:?}");
        let none = gpui::Modifiers::default();
        let left = gpui::MouseButton::Left;
        f.visual.simulate_mouse_move(from, None, none);
        f.visual.simulate_mouse_down(from, left, none);
        let started = gpui::point(from.x, from.y + px(4.));
        f.visual.simulate_mouse_move(started, Some(left), none);
        f.visual.run_until_parked();
        f.visual.update(|window, _| window.refresh());
        f.visual.run_until_parked();
        // Re-read target after drag starts because empty Workspace PINNED reveals Drop to pin.
        let target_row = mission_row(f, target);
        let to = gpui::point(target_row.center().x, target_row.bottom() - px(2.));
        f.visual.simulate_mouse_move(to, Some(left), none);
        f.visual.simulate_mouse_up(to, left, none);
        f.visual.run_until_parked();
        f.visual.update(|window, _| window.refresh());
        f.visual.run_until_parked();
    };
    let m1 = f.node("m1");
    let order = f.groups().missions(&tab).to_vec();
    let (top, bottom) = if order[0] == m1 {
        ("m1", "m2")
    } else {
        ("m2", "m1")
    };

    drag(&mut f, top, bottom);
    assert_eq!(
        f.groups().missions(&tab),
        [order[1].clone(), order[0].clone()],
        "a drag within the group reorders it"
    );
    assert_eq!(f.linked(top).as_deref(), Some("chat"), "and keeps the link");

    drag(&mut f, bottom, "m3");
    assert_eq!(f.linked(bottom), None, "a drag out of the group unlinks it");
    assert_eq!(f.linked(top).as_deref(), Some("chat"));
}

#[test]
fn a_linked_missions_whole_row_answers_and_renaming_it_keeps_its_place() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let bounds = |f: &mut RootFixture, selector: String| {
        f.visual
            .debug_bounds(leak(selector.clone()))
            .unwrap_or_else(|| panic!("missing {selector}"))
    };
    let row = bounds(&mut f, "SIDEBAR_ROW sidebar-mission-m1".into());
    let flag = bounds(&mut f, "SIDEBAR_MARK sidebar-mission-m1".into());
    let tab = f.tab.clone();
    let outline = bounds(&mut f, format!("LINK_GROUP_OUTLINE {tab}"));
    let beside = gpui::point(outline.left() + px(2.), row.center().y);
    assert!(
        beside.x < flag.left() && row.contains(&beside),
        "{row:?} {flag:?}"
    );

    f.visual
        .simulate_mouse_move(beside, None, gpui::Modifiers::default());
    f.visual.run_until_parked();
    let node = f.node("m1");
    f.sidebar.read_with(&f.visual, |sidebar, _| {
        assert_eq!(sidebar.hovered_row.as_deref(), Some(node.as_str()), "hover");
    });
    f.visual.simulate_click(beside, gpui::Modifiers::default());
    f.visual.run_until_parked();
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        assert!(sidebar.mission_selected("m1", cx), "a click opens it");
    });
    f.visual
        .simulate_mouse_down(beside, gpui::MouseButton::Right, gpui::Modifiers::default());
    f.visual.run_until_parked();
    f.sidebar.read_with(&f.visual, |sidebar, _| {
        assert!(
            sidebar.context_menu.is_some(),
            "a right-click opens its menu"
        );
    });
    f.visual.update(|window, cx| {
        f.sidebar
            .update(cx, |sidebar, cx| sidebar.close_context_menu(window, cx))
    });
    f.visual.run_until_parked();

    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.begin_sidebar_rename(
                super::SidebarRenameTarget::Mission {
                    mission_id: "m1".into(),
                    original: "Mission".into(),
                },
                "Mission".into(),
                "Mission name".into(),
                window,
                cx,
            )
        })
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let field = bounds(&mut f, "SIDEBAR_ROW sidebar-rename-m1".into());
    let mark = bounds(&mut f, "SIDEBAR_MARK sidebar-rename-m1".into());
    assert_eq!(
        (field.left(), field.right(), mark.left()),
        (row.left(), row.right(), flag.left()),
        "renaming, the row keeps its span and its flag: {field:?} {mark:?} {row:?} {flag:?}"
    );
    assert_eq!(
        crate::theme_snapshot::recorded_border("LINKED_MISSION_ROW_STYLE"),
        Some(gpui::transparent_black()),
        "and no border of its own"
    );
}

#[test]
fn a_groups_line_starts_at_the_chats_mark_and_its_rows_align_with_flat_rows() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    f.link("m2", "chat");
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let tab = f.tab.clone();
    let bounds = |f: &mut RootFixture, selector: String| {
        f.visual
            .debug_bounds(leak(selector.clone()))
            .unwrap_or_else(|| panic!("missing {selector}"))
    };
    let near = |a: gpui::Pixels, b: gpui::Pixels| (a - b).abs() <= px(1.);
    let head = bounds(&mut f, format!("SIDEBAR_ROW sidebar-tab-{tab}"));
    let flat = bounds(&mut f, "SIDEBAR_ROW sidebar-mission-m3".into());
    let (m1, m2) = (
        bounds(&mut f, "SIDEBAR_ROW sidebar-mission-m1".into()),
        bounds(&mut f, "SIDEBAR_ROW sidebar-mission-m2".into()),
    );
    let (m1_flag, m2_flag) = (
        bounds(&mut f, "SIDEBAR_MARK sidebar-mission-m1".into()),
        bounds(&mut f, "SIDEBAR_MARK sidebar-mission-m2".into()),
    );
    let (first, last, first_flag, last_flag) = if m1.top() < m2.top() {
        (m1, m2, m1_flag, m2_flag)
    } else {
        (m2, m1, m2_flag, m1_flag)
    };

    // Without the old leading chevron, the chat's mark aligns directly with peer rows (#1966).
    let head_mark = bounds(&mut f, format!("SIDEBAR_MARK sidebar-tab-{tab}"));
    let flat_mark = bounds(&mut f, "SIDEBAR_MARK sidebar-mission-m3".into());
    let mark = head_mark.center().x;
    assert!(
        near(head_mark.left(), flat_mark.left()),
        "the chat's mark aligns with peer rows: {head_mark:?} {flat_mark:?}"
    );
    for flag in [first_flag, last_flag] {
        assert!(
            near(flag.left(), head_mark.left() + px(20.)),
            "a mission's flag sits 20 px right of the chat's mark: {flag:?} {head_mark:?}"
        );
    }
    assert!(
        near(flat_mark.left(), flat.left() + px(11.)),
        "a flat row keeps its padding: {flat_mark:?} {flat:?}"
    );
    for row in [head, first, last] {
        assert!(
            near(row.left(), flat.left()) && near(row.right(), flat.right()),
            "linked group rows align flush with flat rows: {row:?} {flat:?}"
        );
    }

    let toggle = bounds(&mut f, format!("LINK_GROUP_TOGGLE {tab}"));
    let pill = bounds(&mut f, format!("LINK_GROUP_PILL {tab} Expanded 2"));
    let outline = bounds(&mut f, format!("LINK_GROUP_OUTLINE {tab}"));
    assert!(
        near(toggle.center().y, head.center().y),
        "the count button is centred on the chat's row"
    );
    assert!(
        near(toggle.size.width, px(48.)) && near(toggle.size.height, px(28.)),
        "the count button target is 48 x 28 px: {toggle:?}"
    );
    assert!(
        near(pill.size.height, px(20.)) && near(pill.center().y, toggle.center().y),
        "the 20 px pill is centred in the target: {pill:?} {toggle:?}"
    );
    assert!(
        near(head.left(), outline.left()) && near(head.right(), outline.right()),
        "the chat row's box spans the group's width: {head:?} {outline:?}"
    );
    for row in [first, last] {
        assert!(
            row.left() == head.left() && near(row.right(), outline.right()),
            "a linked mission's row spans it too: {row:?} {head:?} {outline:?}"
        );
    }
    assert!(
        toggle.left() > head_mark.right() && toggle.right() < head.right(),
        "the count button sits trailing before the chat's own status: {toggle:?} {head:?}"
    );

    let stub = bounds(&mut f, format!("LINK_STUB {tab}"));
    assert!(
        near(stub.center().x, mark),
        "the line starts at the chat's mark: {stub:?}"
    );
    assert!(stub.top() < head.bottom() && stub.bottom() >= head.bottom());
    let line = bounds(&mut f, format!("LINK_LINE {tab} 0"));
    assert!(near(line.center().x, mark));
    assert!(
        line.top() <= first.top() && line.bottom() >= first.bottom(),
        "the line runs past the first mission: {line:?} {first:?}"
    );
    assert!(line.top() <= stub.bottom(), "the line continues the stub");
    for (index, row, flag) in [(0, first, first_flag), (1, last, last_flag)] {
        let branch = bounds(&mut f, format!("LINK_BRANCH {tab} {index}"));
        assert!(near(branch.left(), mark - px(0.5)), "{index}: {branch:?}");
        assert!(
            branch.right() < flag.left(),
            "{index}: the branch ends before the flag"
        );
        let y = if index == 1 {
            branch.bottom()
        } else {
            branch.center().y
        };
        assert!(
            near(y, row.center().y),
            "{index}: the branch meets the mission's row"
        );
    }
    crate::theme_snapshot::assert_fill_color(&mut f.visual, "LINK_STUB_FILL", Some(theme::faint()));
}

#[test]
fn a_pinned_link_group_in_projects_lines_up_with_the_pinned_rows() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Projects);
    f.set_pinned_section(crate::app_settings::PresetKind::Projects, true);
    f.link("m-b1", "chat-b");
    let (tab_a, tab_b) = (f.tab_a.clone(), f.tab_b.clone());
    f.pin_node(&tab_a, true);
    f.pin_node(&tab_b, true);
    f.refresh_ui();

    let row = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{tab_a}"));
    let rim = f.bounds(&format!("SIDEBAR_ROW_RIM sidebar-tab-{tab_a}"));
    let outline = f.bounds(&format!("LINK_GROUP_OUTLINE {tab_b}"));
    assert_eq!(rim, row, "a row's rim covers its whole box");
    assert_eq!(
        (outline.left(), outline.right()),
        (row.left(), row.right()),
        "the pinned group spans the pinned rows' width (#1649)"
    );

    let near = |a: gpui::Pixels, b: gpui::Pixels| (a - b).abs() <= px(1.);
    let toggle = f.bounds(&format!("LINK_GROUP_TOGGLE {tab_b}"));
    let peer_mark = f.bounds(&format!("SIDEBAR_MARK sidebar-tab-{tab_a}"));
    let mark = f.bounds(&format!("SIDEBAR_MARK sidebar-tab-{tab_b}"));
    let stub = f.bounds(&format!("LINK_STUB {tab_b}"));
    let flag = f.bounds("SIDEBAR_MARK sidebar-mission-m-b1");
    let mission = f.bounds("SIDEBAR_ROW sidebar-mission-m-b1");
    assert!(
        near(mark.left(), peer_mark.left()),
        "pinned linked group mark aligns with peer pinned row: {mark:?} {peer_mark:?}"
    );
    assert!(
        toggle.left() > mark.right() && toggle.right() < outline.right(),
        "pinned linked group count button sits trailing before status: {toggle:?} {outline:?}"
    );
    assert!(near(stub.center().x, mark.center().x), "{stub:?} {mark:?}");
    assert!(
        near(flag.left(), mark.left() + px(20.)),
        "{flag:?} {mark:?}"
    );
    assert!(
        near(mission.left(), outline.left()) && near(mission.right(), outline.right()),
        "the mission row spans the group: {mission:?} {outline:?}"
    );
}

#[test]
fn a_pinned_groups_chevron_clears_the_pin_and_its_line_follows_the_drawn_mark() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);
    f.link("m1", "chat");
    f.link("m2", "chat");
    let tab = f.tab.clone();
    let pin_tab = tab.clone();
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        let node = sidebar
            .source_nodes(cx)
            .into_iter()
            .find(|node| node.id == pin_tab)
            .unwrap();
        sidebar.front_page.pin(&node, true).unwrap();
        sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
    });
    f.visual.run_until_parked();
    let redraw = |f: &mut RootFixture| {
        f.visual.update(|window, _| window.refresh());
        f.visual.run_until_parked();
    };
    redraw(&mut f);
    let bounds = |f: &mut RootFixture, selector: String| {
        f.visual
            .debug_bounds(leak(selector.clone()))
            .unwrap_or_else(|| panic!("missing {selector}"))
    };
    let near = |a: gpui::Pixels, b: gpui::Pixels| (a - b).abs() <= px(1.);

    // Expanded: pin leads mark at the usual peer padding; trailing count button sits before status.
    let head = bounds(&mut f, format!("SIDEBAR_ROW sidebar-tab-{tab}"));
    let pin = bounds(&mut f, format!("SIDEBAR_PIN sidebar-tab-{tab}"));
    let mark = bounds(&mut f, format!("SIDEBAR_MARK sidebar-tab-{tab}"));
    let toggle = bounds(&mut f, format!("LINK_GROUP_TOGGLE {tab}"));
    let outline = bounds(&mut f, format!("LINK_GROUP_OUTLINE {tab}"));
    assert!(pin.right() <= mark.left(), "the pin leads the mark");
    assert!(
        near(pin.left(), head.left() + px(11.)),
        "pin stays at normal row padding with no leading chevron shift: {pin:?} {head:?}"
    );
    assert!(
        toggle.left() > mark.right() && toggle.right() < head.right(),
        "trailing count button sits before chat status: {toggle:?} {head:?}"
    );
    assert!(near(toggle.center().y, head.center().y));
    let stub = bounds(&mut f, format!("LINK_STUB {tab}"));
    assert!(near(stub.center().x, mark.center().x), "{stub:?} {mark:?}");
    for mission in ["m1", "m2"] {
        let flag = bounds(&mut f, format!("SIDEBAR_MARK sidebar-mission-{mission}"));
        assert!(
            near(flag.left(), mark.left() + px(20.)),
            "{mission}: {flag:?} {mark:?}"
        );
        let row = bounds(&mut f, format!("SIDEBAR_ROW sidebar-mission-{mission}"));
        assert!(
            row.left() == head.left() && near(row.right(), outline.right()),
            "{mission}: the row still spans the group: {row:?} {head:?} {outline:?}"
        );
    }
    for index in 0..2 {
        let branch = bounds(&mut f, format!("LINK_BRANCH {tab} {index}"));
        assert!(
            near(branch.left(), mark.center().x - px(0.5)),
            "{index}: {branch:?}"
        );
    }

    // Renaming: the field shows no pin, and the line follows the mark it draws.
    let rename = |f: &mut RootFixture, on: bool| {
        let tab = f.tab.clone();
        f.visual.update(|window, cx| {
            f.sidebar.update(cx, |sidebar, cx| {
                if !on {
                    sidebar.rename = None;
                    cx.notify();
                    return;
                }
                sidebar.begin_sidebar_rename(
                    super::SidebarRenameTarget::Tab {
                        node_id: tab,
                        original: "Frontman".into(),
                        session_id: None,
                    },
                    "Frontman".into(),
                    "Tab name".into(),
                    window,
                    cx,
                )
            })
        });
        f.visual.update(|window, _| window.refresh());
        f.visual.run_until_parked();
    };
    rename(&mut f, true);
    let renamed = bounds(&mut f, format!("SIDEBAR_MARK sidebar-rename-{tab}"));
    let stub = bounds(&mut f, format!("LINK_STUB {tab}"));
    assert!(
        near(stub.center().x, renamed.center().x),
        "{stub:?} {renamed:?}"
    );
    let flag = bounds(&mut f, "SIDEBAR_MARK sidebar-mission-m1".into());
    assert!(near(flag.left(), renamed.left() + px(20.)));
    let field = bounds(&mut f, format!("SIDEBAR_ROW sidebar-rename-{tab}"));
    let toggle = bounds(&mut f, format!("LINK_GROUP_TOGGLE {tab}"));
    assert!(
        near(field.left(), outline.left()) && near(field.right(), outline.right()),
        "renaming, the chat row's box spans the group's width: {field:?} {outline:?}"
    );
    assert!(
        toggle.left() > renamed.right() && toggle.right() < field.right(),
        "renaming, the count button stays trailing inside the row: {toggle:?} {field:?}"
    );
    rename(&mut f, false);

    // Collapsed: no summary subtitle; pin and trailing count button stay aligned.
    let collapse_tab = tab.clone();
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, move |settings| {
            settings
                .sidebar_collapsed_link_groups
                .insert(collapse_tab.clone());
            true
        });
    });
    redraw(&mut f);
    assert!(f
        .visual
        .debug_bounds(leak(format!("LINK_GROUP_SUMMARY {tab}")))
        .is_none());
    let head = bounds(&mut f, format!("SIDEBAR_ROW sidebar-tab-{tab}"));
    let pin = bounds(&mut f, format!("SIDEBAR_PIN sidebar-tab-{tab}"));
    let toggle = bounds(&mut f, format!("LINK_GROUP_TOGGLE {tab}"));
    let outline = bounds(&mut f, format!("LINK_GROUP_OUTLINE {tab}"));
    let mark = bounds(&mut f, format!("SIDEBAR_MARK sidebar-tab-{tab}"));
    assert!(
        near(head.left(), outline.left()) && near(head.right(), outline.right()),
        "collapsed, the group is one row: {head:?} {outline:?}"
    );
    assert!(
        near(pin.left(), head.left() + px(11.)),
        "collapsed: pin stays at peer padding: {pin:?} {head:?}"
    );
    assert!(
        toggle.left() > mark.right() && toggle.right() < head.right(),
        "collapsed: trailing count button sits inside row: {toggle:?} {head:?}"
    );
    assert!(near(toggle.center().y, head.center().y));
    let group_pill = |f: &mut RootFixture| {
        [
            "NeedsYou",
            "Failed",
            "Interrupted",
            "Working",
            "Unread",
            "Quiet",
        ]
        .into_iter()
        .find_map(|state| {
            f.visual
                .debug_bounds(leak(format!("LINK_GROUP_PILL {} {state} 2", f.tab)))
        })
        .expect("the folded head shows its count pill")
    };
    assert!(head.contains(&group_pill(&mut f).center()));

    // Renaming a collapsed group: the field replaces only the title and keeps the count pill.
    rename(&mut f, true);
    let field = bounds(&mut f, format!("SIDEBAR_ROW sidebar-rename-{tab}"));
    let mark = bounds(&mut f, format!("SIDEBAR_MARK sidebar-rename-{tab}"));
    let toggle = bounds(&mut f, format!("LINK_GROUP_TOGGLE {tab}"));
    assert!(
        near(field.left(), outline.left()) && near(field.right(), outline.right()),
        "collapsed and renaming, the group is still one row: {field:?} {outline:?}"
    );
    assert!(field.contains(&group_pill(&mut f).center()));
    assert!(toggle.left() > mark.right() && toggle.right() < field.right());
}

#[test]
fn archiving_a_linked_chat_prompts_cancels_and_archives_missions_while_unlinked_stays_instant() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat"]);

    // Unlinked single-chat sidebar archive stays immediate with no confirmation dialog.
    let unlinked_core = f
        .store
        .read_with(&f.visual, |store, _| store.test_core.clone());
    let unlinked_tab = {
        let conn = unlinked_core.db.get().unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, status, agent_runtime, agent_command, title, started_at)
             VALUES ('unlinked', 'stopped', 'codex', 'codex', 'Unlinked', '2026-11-03T00:01:00Z')",
        )
        .unwrap();
        let layout = PaneLayout::single(Some("unlinked"), &["unlinked".to_owned()]);
        runner_daemon::repo::node::create_tab(
            &conn,
            None,
            "Unlinked",
            10,
            &layout.serialize().unwrap(),
        )
        .unwrap()
        .id
    };
    f.store.update(&mut f.visual, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.reload_tabs(cx).unwrap();
        })
        .unwrap();
    f.visual.run_until_parked();

    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.request_archive_all(
                Some(&unlinked_tab),
                vec!["unlinked".into()],
                crate::surfaces::panes::ArchiveAllSource::Sidebar,
                window,
                cx,
            );
            assert!(
                root.panes.close_confirm.is_none(),
                "unlinked chat without shells archives immediately"
            );
        })
        .unwrap();
    f.visual.run_until_parked();
    assert!(
        runner_daemon::ops::session::session_get(&unlinked_core, "unlinked")
            .unwrap()
            .unwrap()
            .archived_at
            .is_some(),
        "unlinked chat was archived directly"
    );

    // Link m1 and m2 to `chat`; leave m3 unlinked.
    f.link("m1", "chat");
    f.link("m2", "chat");
    let tab = f.tab.clone();

    // Sidebar ArchiveTab on the linked group must open Option A's ConfirmDialog instead of archiving.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.request_archive_all(
                Some(&tab),
                vec!["chat".into()],
                crate::surfaces::panes::ArchiveAllSource::Sidebar,
                window,
                cx,
            );
            assert!(
                root.panes.close_confirm.is_some(),
                "linked chat opens confirmation"
            );
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    assert!(f
        .visual
        .debug_bounds("CONFIRM_DIALOG_LINKED_MISSIONS")
        .is_some());
    assert!(f.visual.debug_bounds("CONFIRM_LINKED_MISSION m1").is_some());
    assert!(f.visual.debug_bounds("CONFIRM_LINKED_MISSION m2").is_some());
    assert!(f.visual.debug_bounds("CONFIRM_LINKED_MISSION m3").is_none());

    // Cancel via Escape keeps chat, m1, and m2 unarchived and grouped.
    f.visual.simulate_keystrokes("escape");
    f.visual.run_until_parked();
    f.window
        .read_with(&f.visual, |root, _| {
            assert!(root.panes.close_confirm.is_none());
        })
        .unwrap();
    assert!(
        runner_daemon::ops::session::session_get(&unlinked_core, "chat")
            .unwrap()
            .unwrap()
            .archived_at
            .is_none()
    );
    assert_eq!(f.groups().missions(&tab).len(), 2);

    // Stopped chat card path (`archive_ended_chat_pane`) also gates behind Option A.
    unlinked_core
        .db
        .get()
        .unwrap()
        .execute(
            "UPDATE sessions SET status = 'stopped' WHERE id = 'chat'",
            [],
        )
        .unwrap();
    f.store.update(&mut f.visual, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    f.visual.run_until_parked();

    f.window
        .update(&mut f.visual, |root, window, cx| {
            let chat_pane = root
                .tabs
                .tabs()
                .iter()
                .find(|layout| layout.id == tab)
                .and_then(|layout| {
                    layout
                        .root
                        .leaves()
                        .into_iter()
                        .find(|leaf| leaf.session_id.as_deref() == Some("chat"))
                        .map(|leaf| leaf.id.clone())
                })
                .expect("chat pane exists in tab");
            root.open_mission("m1".into(), window, cx);
            assert_eq!(root.route, crate::AppRoute::Mission("m1".into()));
            root.archive_ended_chat_pane(&tab, &chat_pane, "chat", window, cx);
            assert!(
                root.panes.close_confirm.is_some(),
                "StoppedChatCard archive_ended_chat_pane prompts when linked missions exist"
            );
            root.confirm_terminal_close(window, cx);
        })
        .unwrap();
    f.visual.run_until_parked();

    assert!(
        runner_daemon::ops::session::session_get(&unlinked_core, "chat")
            .unwrap()
            .unwrap()
            .archived_at
            .is_some()
    );
    for id in ["m1", "m2"] {
        let mission = runner_daemon::ops::mission::mission_get(&unlinked_core, id).unwrap();
        assert!(mission.archived_at.is_some(), "{id} should be archived");
        assert_eq!(
            mission.linked_chat.as_ref().map(|c| c.session_id.as_str()),
            Some("chat"),
            "{id} retains linked_session_id"
        );
    }
    assert!(
        runner_daemon::ops::mission::mission_get(&unlinked_core, "m3")
            .unwrap()
            .archived_at
            .is_none(),
        "unlinked mission m3 stays untouched"
    );
    f.window
        .read_with(&f.visual, |root, _| {
            assert_eq!(
                root.route,
                crate::AppRoute::Chat,
                "archiving an open linked mission leaves AppRoute::Mission cleanly"
            );
        })
        .unwrap();
}

#[test]
fn split_tab_single_pane_close_scopes_linked_missions_to_that_pane() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = RootFixture::new(&mut cx, temp.path(), &["chat-a", "chat-b"]);
    f.link("m1", "chat-a");
    f.link("m2", "chat-b");
    let core = f
        .store
        .read_with(&f.visual, |store, _| store.test_core.clone());
    let tab = f.tab.clone();

    let pane_a = f
        .window
        .update(&mut f.visual, |root, window, cx| {
            root.reload_tabs(cx).unwrap();
            root.tabs.activate(&tab);
            root.route = crate::AppRoute::Chat;
            let pane_a = root
                .tabs
                .active()
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|leaf| leaf.session_id.as_deref() == Some("chat-a"))
                .unwrap()
                .id
                .clone();
            root.request_close_chat_pane(&pane_a, "chat-a", window, cx);
            assert!(root.panes.close_confirm.is_some());
            pane_a
        })
        .unwrap();
    let _ = pane_a;
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    assert!(f.visual.debug_bounds("CONFIRM_LINKED_MISSION m1").is_some());
    assert!(
        f.visual.debug_bounds("CONFIRM_LINKED_MISSION m2").is_none(),
        "sibling pane's linked mission is excluded from single-pane close prompt"
    );

    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.confirm_terminal_close(window, cx);
        })
        .unwrap();
    f.visual.run_until_parked();

    assert!(runner_daemon::ops::session::session_get(&core, "chat-a")
        .unwrap()
        .unwrap()
        .archived_at
        .is_some());
    assert!(runner_daemon::ops::mission::mission_get(&core, "m1")
        .unwrap()
        .archived_at
        .is_some());
    assert!(
        runner_daemon::ops::session::session_get(&core, "chat-b")
            .unwrap()
            .unwrap()
            .archived_at
            .is_none(),
        "chat-b stays open in the surviving pane"
    );
    assert!(
        runner_daemon::ops::mission::mission_get(&core, "m2")
            .unwrap()
            .archived_at
            .is_none(),
        "chat-b's linked mission m2 stays unarchived"
    );
}

/// Multi-project local fixture for #1588 Active drag and 1-step cross-project link tests.
struct ActiveDragFixture {
    store: Entity<AppStore>,
    sidebar: Entity<Sidebar>,
    visual: VisualTestContext,
    proj_a_id: String,
    proj_a_node: String,
    proj_b_id: String,
    proj_b_node: String,
    tab_a: String,
    tab_b: String,
    tab_b_split: String,
    tab_recents: String,
    tab_shell: String,
    m_a: String,
    m_b1: String,
    m_b2: String,
    m_recents: String,
}

impl ActiveDragFixture {
    fn new(cx: &mut TestAppContext, temp: &std::path::Path) -> Self {
        let store = crate::app_store::test_lifecycle_store(cx, temp);
        let core = store.read_with(cx, |store, _| store.test_core.clone());
        let (
            proj_a_id,
            proj_a_node,
            proj_b_id,
            proj_b_node,
            tab_a,
            tab_b,
            tab_b_split,
            tab_recents,
            tab_shell,
            m_a,
            m_b1,
            m_b2,
            m_recents,
        ) = {
            let conn = core.db.get().unwrap();
            let proj_a =
                runner_daemon::repo::project::create(&conn, "Alpha", Some("/tmp/alpha")).unwrap();
            let proj_a_node =
                runner_daemon::repo::node::ensure_project_node(&conn, &proj_a.id).unwrap();
            let proj_b =
                runner_daemon::repo::project::create(&conn, "Beta", Some("/tmp/beta")).unwrap();
            let proj_b_node =
                runner_daemon::repo::node::ensure_project_node(&conn, &proj_b.id).unwrap();

            conn.execute_batch(
                "INSERT INTO crews (id, name, created_at, updated_at)
                 VALUES ('crew', 'Crew', '2026-12-08T00:00:00Z', '2026-12-08T00:00:00Z')",
            )
            .unwrap();

            let sql_opt = |value: Option<&str>| match value {
                Some(v) => format!("'{v}'"),
                None => "NULL".to_owned(),
            };
            let insert_session = |id: &str,
                                  runtime: &str,
                                  title: &str,
                                  project_id: Option<&str>| {
                let project = sql_opt(project_id);
                conn.execute_batch(&format!(
                    "INSERT INTO sessions (id, project_id, status, agent_runtime, agent_command, title, started_at)
                     VALUES ('{id}', {project}, 'running', '{runtime}', '{runtime}', '{title}', '2026-12-08T00:00:00Z')"
                ))
                .unwrap();
            };
            insert_session("chat-a", "codex", "Chat A", Some(&proj_a.id));
            insert_session("chat-b", "codex", "Chat B", Some(&proj_b.id));
            insert_session("chat-b2", "claude-code", "Chat B2", Some(&proj_b.id));
            insert_session("chat-b3", "codex", "Chat B3", Some(&proj_b.id));
            insert_session("chat-recents", "codex", "Recents Chat", None);
            insert_session("shell-1", "shell", "zsh", Some(&proj_a.id));

            let tab_a = runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_a_node.id),
                "Chat A",
                0,
                &PaneLayout::single(Some("chat-a"), &["chat-a".into()])
                    .serialize()
                    .unwrap(),
            )
            .unwrap()
            .id;
            let tab_b = runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_b_node.id),
                "Chat B",
                0,
                &PaneLayout::single(Some("chat-b"), &["chat-b".into()])
                    .serialize()
                    .unwrap(),
            )
            .unwrap()
            .id;
            let mut split = PaneLayout::single(Some("chat-b2"), &["chat-b2".into()]);
            let p2 = split
                .split("p1", runner_core::pane_layout::SplitOrientation::Row)
                .unwrap();
            split.assign_session(&p2, "chat-b3").unwrap();
            let tab_b_split = runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_b_node.id),
                "Split B",
                1,
                &split.serialize().unwrap(),
            )
            .unwrap()
            .id;
            let tab_recents = runner_daemon::repo::node::create_tab(
                &conn,
                None,
                "Recents Chat",
                2,
                &PaneLayout::single(Some("chat-recents"), &["chat-recents".into()])
                    .serialize()
                    .unwrap(),
            )
            .unwrap()
            .id;
            let tab_shell = runner_daemon::repo::node::create_tab(
                &conn,
                Some(&proj_a_node.id),
                "zsh",
                1,
                &PaneLayout::single(Some("shell-1"), &["shell-1".into()])
                    .serialize()
                    .unwrap(),
            )
            .unwrap()
            .id;

            let insert_mission = |id: &str, title: &str, project_id: Option<&str>, sec: u8| {
                let project = sql_opt(project_id);
                conn.execute_batch(&format!(
                    "INSERT INTO missions (id, crew_id, project_id, title, status, started_at)
                     VALUES ('{id}', 'crew', {project}, '{title}', 'running', '2026-12-08T00:00:{sec:02}Z');
                     INSERT INTO sessions (id, mission_id, slot_id, project_id, status, agent_runtime, agent_command, started_at)
                     VALUES ('{id}-member', '{id}', 'coder', {project}, 'running', 'codex', 'codex', '2026-12-08T00:00:00Z')"
                ))
                .unwrap();
                runner_daemon::repo::node::ensure_mission_node(&conn, id, project_id)
                    .unwrap()
                    .id
            };
            let m_a = insert_mission("m-a", "Mission A", Some(&proj_a.id), 1);
            let m_b1 = insert_mission("m-b1", "Mission B1", Some(&proj_b.id), 2);
            let m_b2 = insert_mission("m-b2", "Mission B2", Some(&proj_b.id), 3);
            let m_recents = insert_mission("m-recents", "Mission Recents", None, 4);

            (
                proj_a.id,
                proj_a_node.id,
                proj_b.id,
                proj_b_node.id,
                tab_a,
                tab_b,
                tab_b_split,
                tab_recents,
                tab_shell,
                m_a,
                m_b1,
                m_b2,
                m_recents,
            )
        };

        let window =
            crate::surfaces::remote_client::tests::add_window(cx, &store, temp, "active-drag");
        let sidebar = window
            .update(cx, |root, _, _| root.sidebar.clone())
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(size(px(1000.), px(900.)));
        store.update(&mut visual, |store, cx| {
            store.refresh(crate::app_store::StoreRefreshKind::All, cx);
        });
        let mut fixture = Self {
            store,
            sidebar,
            visual,
            proj_a_id,
            proj_a_node,
            proj_b_id,
            proj_b_node,
            tab_a,
            tab_b,
            tab_b_split,
            tab_recents,
            tab_shell,
            m_a,
            m_b1,
            m_b2,
            m_recents,
        };
        let expected_m_a = fixture.m_a.clone();
        let expected_tab_shell = fixture.tab_shell.clone();
        fixture.wait_until("initial daemon-backed store refresh", move |f| {
            f.store.read_with(&f.visual, |store, _| {
                store.projects.len() >= 2
                    && store.nodes.iter().any(|n| n.id == expected_m_a)
                    && store.nodes.iter().any(|n| n.id == expected_tab_shell)
                    && store.missions.iter().any(|m| m.mission.id == "m-a")
            })
        });
        window
            .update(&mut fixture.visual, |root, _, cx| {
                root.reload_tabs(cx).unwrap();
            })
            .unwrap();
        fixture.refresh_ui();
        fixture
    }

    fn wait_until(&mut self, what: &str, mut ready: impl FnMut(&mut Self) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            self.visual.run_until_parked();
            self.visual.update(|window, _| window.refresh());
            self.visual.run_until_parked();
            if ready(self) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn select_view(&mut self, preset: crate::app_settings::PresetKind) {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            sidebar.select_sidebar_view(crate::app_settings::SidebarSelection::View(preset), cx);
        });
        self.refresh_ui();
    }

    fn set_active_pinned_section(&mut self, enabled: bool) {
        self.set_pinned_section(crate::app_settings::PresetKind::Active, enabled);
    }

    fn set_pinned_section(&mut self, preset: crate::app_settings::PresetKind, enabled: bool) {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            sidebar.update_app_settings(cx, true, |settings| {
                if let Some(view) = settings
                    .sidebar
                    .views
                    .iter_mut()
                    .find(|v| v.preset == preset)
                {
                    view.pinned_section = enabled;
                }
                true
            });
        });
        self.refresh_ui();
    }

    fn refresh_ui(&mut self) {
        self.visual.update(|window, _| window.refresh());
        self.visual.run_until_parked();
    }

    fn store_mission_project_and_link(&self, mission: &str) -> (Option<String>, Option<String>) {
        self.store.read_with(&self.visual, |store, _| {
            store
                .missions
                .iter()
                .find(|m| m.mission.id == mission)
                .map(|m| {
                    (
                        m.mission.project_id.clone(),
                        m.mission.linked_chat.as_ref().map(|c| c.session_id.clone()),
                    )
                })
                .unwrap_or((None, None))
        })
    }

    fn link(&mut self, mission: &str, session: &str) {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            sidebar
                .front_page
                .link_mission(mission.into(), session.into())
                .unwrap();
            sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
        });
        let mission = mission.to_owned();
        let session = session.to_owned();
        self.wait_until("linked mission refreshed in store", move |f| {
            f.store_mission_project_and_link(&mission).1.as_deref() == Some(session.as_str())
        });
    }

    fn unlink(&mut self, mission: &str) {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            sidebar.unlink_mission(mission.into(), cx);
        });
        let mission = mission.to_owned();
        self.wait_until("unlinked mission refreshed in store", move |f| {
            f.store_mission_project_and_link(&mission).1.is_none()
        });
    }

    fn pin_node(&mut self, node_id: &str, pinned: bool) {
        self.sidebar.update(&mut self.visual, |sidebar, cx| {
            let node = sidebar
                .source_nodes(cx)
                .into_iter()
                .find(|node| node.id == node_id)
                .unwrap();
            sidebar.front_page.pin(&node, pinned).unwrap();
            sidebar.refresh_store(crate::app_store::StoreRefreshKind::All, cx);
        });
        let node_id = node_id.to_owned();
        self.wait_until("pin state refreshed in store", move |f| {
            f.store.read_with(&f.visual, |store, _| {
                store
                    .nodes
                    .iter()
                    .find(|n| n.id == node_id)
                    .is_some_and(|n| n.pinned_position.is_some() == pinned)
            })
        });
    }

    fn wait_pinned_ids(&mut self, expected: &[String], what: &str) {
        let expected = expected.to_vec();
        self.wait_until(what, move |f| f.pinned_ids() == expected);
    }

    fn wait_mission_state(
        &mut self,
        mission: &str,
        node_id: &str,
        expected_project: Option<&str>,
        expected_link: Option<&str>,
        expected_parent: Option<&str>,
        what: &str,
    ) {
        let mission = mission.to_owned();
        let node_id = node_id.to_owned();
        let expected_project = expected_project.map(str::to_owned);
        let expected_link = expected_link.map(str::to_owned);
        let expected_parent = expected_parent.map(str::to_owned);
        self.wait_until(what, move |f| {
            f.mission_project_and_link(&mission)
                == (expected_project.clone(), expected_link.clone())
                && f.store_mission_project_and_link(&mission)
                    == (expected_project.clone(), expected_link.clone())
                && f.node_parent(&node_id) == expected_parent
        });
    }

    fn wait_group_order(&mut self, tab_id: &str, expected: &[String], what: &str) {
        let tab_id = tab_id.to_owned();
        let expected = expected.to_vec();
        self.wait_until(what, move |f| {
            f.sidebar.update(&mut f.visual, |sidebar, cx| {
                LinkGroups::of(&sidebar.resolved_sidebar_rows(cx))
                    .missions(&tab_id)
                    .to_vec()
                    == expected
            })
        });
    }

    fn pinned_ids(&mut self) -> Vec<String> {
        self.store.read_with(&self.visual, |store, _| {
            let mut pinned = store
                .nodes
                .iter()
                .filter(|node| node.pinned_position.is_some())
                .collect::<Vec<_>>();
            pinned.sort_by_key(|node| node.pinned_position);
            pinned.into_iter().map(|node| node.id.clone()).collect()
        })
    }

    fn mission_project_and_link(&mut self, mission: &str) -> (Option<String>, Option<String>) {
        let core = self
            .store
            .read_with(&self.visual, |store, _| store.test_core.clone());
        let m = runner_daemon::ops::mission::mission_get(&core, mission).unwrap();
        (m.project_id, m.linked_chat.map(|chat| chat.session_id))
    }

    fn node_parent(&self, node_id: &str) -> Option<String> {
        self.store.read_with(&self.visual, |store, _| {
            store
                .nodes
                .iter()
                .find(|node| node.id == node_id)
                .and_then(|node| node.parent_id.clone())
        })
    }

    fn bounds(&mut self, selector: &str) -> gpui::Bounds<gpui::Pixels> {
        self.visual
            .debug_bounds(leak(selector.to_owned()))
            .unwrap_or_else(|| panic!("missing debug bounds: {selector}"))
    }

    fn has_bounds(&mut self, selector: &str) -> bool {
        self.visual
            .debug_bounds(leak(selector.to_owned()))
            .is_some()
    }

    fn begin_pointer_drag(&mut self, from: gpui::Point<gpui::Pixels>) {
        let none = gpui::Modifiers::default();
        let left = gpui::MouseButton::Left;
        self.visual.simulate_mouse_move(from, None, none);
        self.visual.simulate_mouse_down(from, left, none);
        self.visual
            .simulate_mouse_move(gpui::point(from.x, from.y + px(5.)), Some(left), none);
        self.visual.run_until_parked();
        self.refresh_ui();
    }

    fn drag_move_to(&mut self, to: gpui::Point<gpui::Pixels>) {
        self.visual.simulate_mouse_move(
            to,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::default(),
        );
        self.visual.run_until_parked();
        self.refresh_ui();
    }

    fn drop_at(&mut self, to: gpui::Point<gpui::Pixels>) {
        self.drag_move_to(to);
        self.visual
            .simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::default());
        self.visual.run_until_parked();
        self.refresh_ui();
    }
}

#[test]
fn active_empty_pinned_drop_to_pin_follows_option_p1_and_pinned_section_setting() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Active);

    // Hidden at rest when PINNED is empty.
    assert!(!f.has_bounds("ACTIVE_DROP_TO_PIN"));
    assert!(f.pinned_ids().is_empty());

    // Starting a drag reveals dashed Drop to pin at top.
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    f.begin_pointer_drag(tab_a_bounds.center());
    assert!(
        f.has_bounds("ACTIVE_DROP_TO_PIN"),
        "Drop to pin reveals while dragging when PINNED is enabled and empty"
    );

    // Cancelling outside hides Drop to pin cleanly via render backstop (no stale drag).
    f.visual.simulate_mouse_up(
        gpui::point(px(900.), px(800.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.run_until_parked();
    f.refresh_ui();
    assert!(
        !f.has_bounds("ACTIVE_DROP_TO_PIN"),
        "cancelling drag hides Drop to pin and clears stale state"
    );
    assert!(f
        .sidebar
        .read_with(&f.visual, |s, _| s.dragged_id.is_none()));

    // With Pinned section turned off, Drop to pin never appears even while dragging a mission.
    f.set_active_pinned_section(false);
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    f.begin_pointer_drag(m_a_bounds.center());
    assert!(
        !f.has_bounds("ACTIVE_DROP_TO_PIN"),
        "Drop to pin never shows when Pinned section is off"
    );
    f.visual.simulate_mouse_up(
        gpui::point(px(900.), px(800.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.run_until_parked();
    f.refresh_ui();

    // Re-enable Pinned section: dropping a linked mission onto Drop to pin unlinks + pins it.
    f.set_active_pinned_section(true);
    f.link("m-a", "chat-a");
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    f.begin_pointer_drag(m_a_bounds.center());
    let pin_zone = f.bounds("ACTIVE_DROP_TO_PIN");
    f.drag_move_to(pin_zone.center());
    assert!(
        f.has_bounds("ACTIVE_DROP_TO_PIN_ACTIVE"),
        "hovering Drop to pin activates the zone"
    );
    f.drop_at(pin_zone.center());
    let expected_pinned = [f.m_a.clone()];
    f.wait_pinned_ids(&expected_pinned, "linked mission pinned via Drop to pin");
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_a_id.clone()),
        None,
        Some(&f.proj_a_node.clone()),
        "dropping a linked mission onto Drop to pin unlinks it first",
    );
    assert!(
        !f.has_bounds("ACTIVE_DROP_TO_PIN"),
        "Drop to pin hides once PINNED is populated"
    );

    // Unpin it so PINNED is empty again, then drop an unpinned tab onto Drop to pin.
    f.pin_node(&f.m_a.clone(), false);
    f.wait_pinned_ids(&[], "PINNED empty after unpin");
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    f.begin_pointer_drag(tab_a_bounds.center());
    let pin_zone = f.bounds("ACTIVE_DROP_TO_PIN");
    f.drop_at(pin_zone.center());
    let expected_pinned = [f.tab_a.clone()];
    f.wait_pinned_ids(&expected_pinned, "tab pinned via Drop to pin");
}

#[test]
fn active_pinned_reorder_pin_at_index_and_option_a1_unpin_including_all_pinned_and_collapsed() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Active);
    f.pin_node(&f.tab_a.clone(), true);
    f.pin_node(&f.tab_b.clone(), true);
    assert_eq!(f.pinned_ids(), [f.tab_a.clone(), f.tab_b.clone()]);

    // 1. Reorder inside PINNED: drag tab_b before tab_a.
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_b));
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    f.begin_pointer_drag(tab_b_bounds.center());
    f.drop_at(gpui::point(
        tab_a_bounds.center().x,
        tab_a_bounds.top() + px(3.),
    ));
    let expected = [f.tab_b.clone(), f.tab_a.clone()];
    f.wait_pinned_ids(&expected, "PINNED reorder persists in store");

    // 2. Drag unpinned terminal tab from TERMINALS between tab_b and tab_a in PINNED.
    let shell_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_shell));
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_b));
    f.begin_pointer_drag(shell_bounds.center());
    f.drop_at(gpui::point(
        tab_b_bounds.center().x,
        tab_b_bounds.bottom() - px(3.),
    ));
    let expected = [f.tab_b.clone(), f.tab_shell.clone(), f.tab_a.clone()];
    f.wait_pinned_ids(&expected, "unpinned row pins at exact dropped index");

    // 3. Option A1 Unpin: dragging pinned tab_a over SESSIONS shows outline + Unpin pill
    //    with ZERO layout shift of rows in SESSIONS, and dropping unpins it.
    let sessions_row_before = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_recents));
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    f.begin_pointer_drag(tab_a_bounds.center());
    f.drag_move_to(sessions_row_before.center());
    assert!(f.has_bounds("ACTIVE_SECTION_OUTLINE sessions"));
    assert!(f.has_bounds("ACTIVE_SECTION_PILL sessions Unpin"));
    let sessions_row_during = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_recents));
    assert_eq!(
        sessions_row_before, sessions_row_during,
        "Option A1 section outline and header pill must cause zero layout shift"
    );
    f.drop_at(sessions_row_before.center());
    let expected = [f.tab_b.clone(), f.tab_shell.clone()];
    f.wait_pinned_ids(&expected, "dropping on SESSIONS unpins the tab");

    // 4. All standalone missions are pinned: MISSIONS is hidden at rest, reveals fallback drop
    //    zone while dragging a pinned mission, and rejects SESSIONS while accepting MISSIONS.
    f.pin_node(&f.m_a.clone(), true);
    f.pin_node(&f.m_b1.clone(), true);
    f.pin_node(&f.m_b2.clone(), true);
    f.pin_node(&f.m_recents.clone(), true);
    assert!(!f.has_bounds("ACTIVE_GROUP_TOGGLE missions"));
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let sessions_row = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_recents));
    f.begin_pointer_drag(m_a_bounds.center());
    assert!(
        f.has_bounds("ACTIVE_EMPTY_SECTION_DROP missions"),
        "when all missions are pinned, dragging a pinned mission reveals a fallback MISSIONS unpin target"
    );
    f.drag_move_to(sessions_row.center());
    assert!(
        !f.has_bounds("ACTIVE_SECTION_OUTLINE sessions"),
        "a pinned mission does not unpin onto SESSIONS"
    );
    let missions_drop = f.bounds("ACTIVE_EMPTY_SECTION_DROP missions");
    f.drag_move_to(missions_drop.center());
    assert!(f.has_bounds("ACTIVE_SECTION_OUTLINE missions"));
    assert!(f.has_bounds("ACTIVE_SECTION_PILL missions Unpin"));
    f.drop_at(missions_drop.center());
    let expected = [
        f.tab_b.clone(),
        f.tab_shell.clone(),
        f.m_b1.clone(),
        f.m_b2.clone(),
        f.m_recents.clone(),
    ];
    f.wait_pinned_ids(
        &expected,
        "dropping on fallback MISSIONS target unpins the mission",
    );
    assert!(f.has_bounds("ACTIVE_GROUP_TOGGLE missions"));
    f.pin_node(&f.m_b1.clone(), false);
    f.pin_node(&f.m_b2.clone(), false);
    f.pin_node(&f.m_recents.clone(), false);
    f.pin_node(&f.tab_shell.clone(), false);
    f.wait_pinned_ids(&[f.tab_b.clone()], "only tab_b remains pinned");

    // 5. Collapsed SESSIONS section still accepts unpin drops on its header.
    let sessions_toggle = f.bounds("ACTIVE_GROUP_TOGGLE sessions");
    f.visual
        .simulate_click(sessions_toggle.center(), gpui::Modifiers::default());
    f.visual.run_until_parked();
    f.refresh_ui();
    assert!(!f.has_bounds(&format!("SIDEBAR_ROW active-{}", f.tab_recents)));
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_b));
    let collapsed_header = f.bounds("ACTIVE_SECTION sessions");
    f.begin_pointer_drag(tab_b_bounds.center());
    f.drag_move_to(collapsed_header.center());
    assert!(f.has_bounds("ACTIVE_SECTION_OUTLINE sessions"));
    assert!(f.has_bounds("ACTIVE_SECTION_PILL sessions Unpin"));
    f.drop_at(collapsed_header.center());
    f.wait_pinned_ids(&[], "dropping onto collapsed SESSIONS header unpins tab_b");
    // 6. Dragging a linked mission into populated PINNED shows "Unlink from <chat>"
    //    on the reorder line, unlinks it, and pins it at the exact dropped index.
    f.pin_node(&f.tab_a.clone(), true);
    f.pin_node(&f.tab_b.clone(), true);
    f.link("m-a", "chat-a");
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_b));
    let between_a_and_b = gpui::point(tab_b_bounds.center().x, tab_b_bounds.top() + px(2.));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(between_a_and_b);
    assert!(
        f.has_bounds("SIDEBAR_DROP_PILL Unlink from Chat A"),
        "dropping a linked mission into populated PINNED previews Unlink from <chat>"
    );
    f.drop_at(between_a_and_b);
    let expected = [f.tab_a.clone(), f.m_a.clone(), f.tab_b.clone()];
    f.wait_pinned_ids(
        &expected,
        "linked mission dropped into populated PINNED pins at exact dropped index",
    );
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_a_id.clone()),
        None,
        Some(&f.proj_a_node.clone()),
        "linked mission dropped into populated PINNED is unlinked",
    );

    // 7. Inline-renaming a row in Active disables dragging that row.
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.begin_sidebar_rename(
                super::SidebarRenameTarget::Mission {
                    mission_id: "m-a".into(),
                    original: "Mission A".into(),
                },
                "Mission A".into(),
                "Mission name".into(),
                window,
                cx,
            );
        });
    });
    f.refresh_ui();
    let rename_bounds = f.bounds(&format!("ACTIVE_RENAME {}", f.m_a));
    f.begin_pointer_drag(rename_bounds.center());
    assert!(
        f.sidebar
            .read_with(&f.visual, |s, _| s.dragged_id.is_none()),
        "an inline-renaming row in Active must not start a drag"
    );
    f.visual.simulate_mouse_up(
        rename_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.run_until_parked();
}

#[test]
fn active_link_full_row_in_agents_split_zones_in_pinned_and_option_a1_unlink() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Active);
    f.pin_node(&f.tab_b.clone(), true);

    // 1. In AGENTS, dragging m_a onto the TOP edge of chat tab_a still links (full-row target,
    //    no between-row reorder lines in AGENTS).
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    f.begin_pointer_drag(m_a_bounds.center());
    // Hover top quarter of tab_a in AGENTS: must link, NOT reorder!
    let top_edge = gpui::point(tab_a_bounds.center().x, tab_a_bounds.top() + px(2.));
    f.drag_move_to(top_edge);
    assert!(f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_a)));
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Link to Chat A"));
    assert!(f
        .sidebar
        .read_with(&f.visual, |s, _| s.drop_target.is_none()));
    // Hover terminal tab: must reject link drop.
    let shell_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_shell));
    f.drag_move_to(shell_bounds.center());
    assert!(!f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_shell)));
    // Drop on top edge of tab_a -> links m_a to chat-a.
    f.drop_at(top_edge);
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_a_id.clone()),
        Some("chat-a"),
        Some(&f.proj_a_node.clone()),
        "top edge of chat in AGENTS links mission",
    );

    // 2. Linked mission m_a inside SESSIONS:
    //    - Hovering over its OWN group shows NO unlink outline and NO link target.
    //    - Hovering over MISSIONS (m_recents) shows Option A1 outline + "Unlink from Chat A"
    //      pill with zero layout shift.
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    let m_recents_before = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_recents));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(tab_a_bounds.center());
    assert!(
        !f.has_bounds("ACTIVE_SECTION_OUTLINE sessions")
            && !f.has_bounds("ACTIVE_SECTION_OUTLINE missions"),
        "hovering own group must not trigger unlink"
    );
    assert!(
        !f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_a)),
        "own linked chat rejects link drop"
    );
    f.drag_move_to(m_recents_before.center());
    assert!(f.has_bounds("ACTIVE_SECTION_OUTLINE missions"));
    assert!(f.has_bounds("ACTIVE_SECTION_PILL missions Unlink from Chat A"));
    assert_eq!(
        f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_recents)),
        m_recents_before,
        "Option A1 unlink outline must cause zero layout shift"
    );
    f.drop_at(m_recents_before.center());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_a_id.clone()),
        None,
        Some(&f.proj_a_node.clone()),
        "dropping linked mission on MISSIONS unlinks it",
    );

    // 3. In PINNED, agent chat tab_b keeps #748's chat_row_zone split:
    //    - Top quarter sets DropKind::Pinned reorder/pin line (pinned:<id>:false).
    //    - Middle half sets cross-project link drop ("Move to Beta & link").
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_b));
    f.begin_pointer_drag(m_a_bounds.center());
    let pinned_top = gpui::point(tab_b_bounds.center().x, tab_b_bounds.top() + px(2.));
    f.drag_move_to(pinned_top);
    assert_eq!(
        f.sidebar.read_with(&f.visual, |s, _| s.drop_marker.clone()),
        Some(format!("pinned:{}:false", f.tab_b)),
        "top quarter of pinned chat row keeps PINNED reorder marker"
    );
    f.drag_move_to(tab_b_bounds.center());
    assert!(f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_b)));
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Beta & link"));
    // Drop on middle of pinned tab_b -> moves m-a to Beta AND links to chat-b!
    f.drop_at(tab_b_bounds.center());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_b_id.clone()),
        Some("chat-b"),
        Some(&f.proj_b_node.clone()),
        "middle of pinned chat moves and links mission",
    );

    // 4. Dragging m-a out of the PINNED group onto MISSIONS unlinks it and leaves it unpinned!
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let m_recents_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_recents));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(m_recents_bounds.center());
    assert!(f.has_bounds("ACTIVE_SECTION_OUTLINE missions"));
    assert!(f.has_bounds("ACTIVE_SECTION_PILL missions Unlink from Chat B"));
    f.drop_at(m_recents_bounds.center());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_b_id.clone()),
        None,
        Some(&f.proj_b_node.clone()),
        "unlinking from a pinned group keeps the mission in its project unpinned",
    );
    let expected = [f.tab_b.clone()];
    f.wait_pinned_ids(&expected, "group head remains pinned after mission unlinks");

    // 5. Runner Light parity: Option A1 outline + cross-project link overlay render under
    //    ThemeVariant::RunnerLight using live theme tokens.
    crate::theme::set_active_variant(crate::theme::ThemeVariant::RunnerLight);
    f.refresh_ui();
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(tab_a_bounds.center());
    assert!(f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_a)));
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Alpha & link"));
    f.visual.simulate_mouse_up(
        gpui::point(px(900.), px(800.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.run_until_parked();
}

#[test]
fn linked_mission_dropped_on_center_of_own_chat_rejects_in_active_pinned_and_projects() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Active);
    f.pin_node(&f.tab_a.clone(), true);
    f.pin_node(&f.tab_b.clone(), true);
    f.link("m-a", "chat-a");

    // 1. In Active PINNED, dragging linked child m_a into the center (and slightly past
    //    center within the middle half) of its own pinned chat head tab_a MUST reject
    //    without drawing an Unlink reorder line or unlinking on release.
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    let own_chat_center = gpui::point(tab_a_bounds.center().x, tab_a_bounds.center().y + px(2.));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(own_chat_center);
    assert!(
        !f.has_bounds("SIDEBAR_DROP_PILL Unlink from Chat A"),
        "center of own pinned chat head must not preview Unlink reorder line"
    );
    assert!(
        !f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_a)),
        "center of own pinned chat head must not accept link drop"
    );
    assert!(
        f.sidebar.read_with(&f.visual, |s, _| {
            s.drop_target.is_none() && s.drop_marker.is_none() && s.link_drop.is_none()
        }),
        "center of own pinned chat head clears drop state cleanly"
    );
    f.drop_at(own_chat_center);
    assert_eq!(
        f.mission_project_and_link("m-a"),
        (Some(f.proj_a_id.clone()), Some("chat-a".into())),
        "releasing on own pinned chat head preserves link and project"
    );
    let expected_pinned = [f.tab_a.clone(), f.tab_b.clone()];
    f.wait_pinned_ids(
        &expected_pinned,
        "releasing on own pinned chat head does not standalone-pin the mission",
    );

    // 2. Deliberate drag of the linked child beside ANOTHER pinned row still unlinks + pins.
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_b));
    let before_tab_b = gpui::point(tab_b_bounds.center().x, tab_b_bounds.top() + px(2.));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(before_tab_b);
    assert!(
        f.has_bounds("SIDEBAR_DROP_PILL Unlink from Chat A"),
        "deliberate drop beside another pinned row still previews Unlink from <chat>"
    );
    f.drop_at(before_tab_b);
    let expected_pinned = [f.tab_a.clone(), f.m_a.clone(), f.tab_b.clone()];
    f.wait_pinned_ids(
        &expected_pinned,
        "deliberate drop beside another pinned row unlinks and pins at index",
    );
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_a_id.clone()),
        None,
        Some(&f.proj_a_node.clone()),
        "deliberate pinned drop unlinks mission",
    );

    // 3. In Projects too, dragging a linked mission into the middle half of its own chat row
    //    rejects cleanly and preserves the link.
    f.link("m-a", "chat-a");
    f.select_view(crate::app_settings::PresetKind::Projects);
    let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_a));
    let own_center = gpui::point(tab_a_bounds.center().x, tab_a_bounds.center().y + px(2.));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(own_center);
    assert!(
        f.sidebar.read_with(&f.visual, |s, _| {
            s.drop_target.is_none() && s.drop_marker.is_none() && s.link_drop.is_none()
        }),
        "Projects center of own chat row rejects without falling through to unlink reorder"
    );
    f.drop_at(own_center);
    assert_eq!(
        f.mission_project_and_link("m-a"),
        (Some(f.proj_a_id.clone()), Some("chat-a".into())),
        "releasing on own chat center in Projects preserves link"
    );
}

#[test]
fn active_a1_unlink_pill_fits_ordinary_chat_title_at_220px_without_overlap_or_shift() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Active);
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, |settings| {
            settings.sidebar_width = 220.0;
            true
        });
    });
    let core = f.store.read_with(&f.visual, |s, _| s.test_core.clone());
    core.db
        .get()
        .unwrap()
        .execute_batch("UPDATE sessions SET title = 'Alpha Chat' WHERE id = 'chat-a'")
        .unwrap();
    f.store.update(&mut f.visual, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    f.link("m-a", "chat-a");
    f.wait_until("Alpha Chat title reflected in store", |f| {
        f.store.read_with(&f.visual, |store, _| {
            store
                .missions
                .iter()
                .find(|m| m.mission.id == "m-a")
                .and_then(|m| m.mission.linked_chat.as_ref())
                .is_some_and(|c| c.title == "Alpha Chat")
        })
    });

    // Pin tab_b so Option P1's empty Drop to pin strip does not appear; that lets us assert
    // exact zero vertical shift from the A1 section outline and header pill at 220px width.
    f.pin_node(&f.tab_b.clone(), true);
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let m_recents_before = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_recents));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(m_recents_before.center());
    assert!(f.has_bounds("ACTIVE_SECTION_OUTLINE missions"));
    let toggle = f.bounds("ACTIVE_GROUP_TOGGLE missions");
    let pill = f.bounds("ACTIVE_SECTION_PILL missions Unlink from Alpha Chat");
    let section = f.bounds("ACTIVE_SECTION missions");
    assert!(
        toggle.right() <= pill.left(),
        "MISSIONS toggle ({toggle:?}) and unlink pill ({pill:?}) must not overlap at 220px"
    );
    assert!(
        pill.right() <= section.right(),
        "unlink pill ({pill:?}) must stay inside 220px section ({section:?})"
    );
    assert!(
        pill.size.width >= px(134.),
        "unlink pill at 220px should have room for ordinary chat title 'Alpha Chat' without clipping, got {:?}",
        pill.size.width
    );
    assert_eq!(
        f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_recents)),
        m_recents_before,
        "A1 unlink header pill must cause zero vertical row shift at 220px"
    );
    f.visual.simulate_mouse_up(
        gpui::point(px(900.), px(800.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.run_until_parked();
}

#[test]
fn cross_project_one_step_move_and_link_works_in_projects_and_active_single_multi_and_group_drops()
{
    use super::link::DropHint;
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Projects);

    // 1. Projects single-chat cross-project drop: Alpha mission -> Beta chat.
    let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_b));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(tab_b_bounds.center());
    assert!(f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_b)));
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Beta & link"));
    f.drop_at(tab_b_bounds.center());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_b_id.clone()),
        Some("chat-b"),
        Some(&f.proj_b_node.clone()),
        "Projects single-chat cross-project drop moves and links",
    );

    // 2. Projects cross-project drop to Recents: Beta linked mission m-a -> Recents chat.
    let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
    f.begin_pointer_drag(m_a_bounds.center());
    // Re-read target after drag starts because empty Workspace PINNED reveals Drop to pin.
    let recents_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_recents));
    f.drag_move_to(recents_bounds.center());
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Recents & link"));
    f.drop_at(recents_bounds.center());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        None,
        Some("chat-recents"),
        None,
        "Projects cross-project drop to Recents moves and links",
    );

    // 3. Projects cross-project drop onto multi-chat split tab in Beta:
    //    - Picker lists Beta's split chats (chat-b2, chat-b3), NOT Recents chats.
    //    - Escape cancels without moving OR linking.
    //    - Picking chat-b3 moves to Beta AND links to chat-b3.
    let m_recents_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-recents");
    let split_b_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_b_split));
    f.begin_pointer_drag(m_recents_bounds.center());
    f.drag_move_to(split_b_bounds.center());
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Beta & link"));
    f.drop_at(split_b_bounds.center());
    assert!(f
        .sidebar
        .read_with(&f.visual, |s, _| s.link_picker.is_some()));
    let placeholder = f.sidebar.read_with(&f.visual, |s, cx| {
        s.link_picker
            .as_ref()
            .unwrap()
            .read(cx)
            .search_placeholder(cx)
    });
    assert_eq!(placeholder, "Search chats in Beta");
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b2"));
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b3"));
    assert!(!f.has_bounds("LINK_PICKER_CHAT chat-recents"));

    // Escape cancels: neither move nor link happens.
    f.visual.simulate_keystrokes("escape");
    f.visual.run_until_parked();
    f.refresh_ui();
    assert!(f
        .sidebar
        .read_with(&f.visual, |s, _| s.link_picker.is_none()));
    assert_eq!(f.mission_project_and_link("m-recents"), (None, None));
    assert_eq!(f.node_parent(&f.m_recents), None);

    // Drop again and pick chat-b3.
    let m_recents_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-recents");
    let split_b_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_b_split));
    f.begin_pointer_drag(m_recents_bounds.center());
    f.drop_at(split_b_bounds.center());
    let chat_b3_row = f.bounds("LINK_PICKER_CHAT chat-b3");
    f.visual
        .simulate_click(chat_b3_row.center(), gpui::Modifiers::default());
    f.wait_mission_state(
        "m-recents",
        &f.m_recents.clone(),
        Some(&f.proj_b_id.clone()),
        Some("chat-b3"),
        Some(&f.proj_b_node.clone()),
        "picker choice moves and links Recents mission into Beta",
    );

    // 4. Projects between-row group drop (cross-project LinkChange::Link):
    //    Link m-b1 and m-b2 to chat-b (single-chat group in Beta), then drag m-a (in Recents)
    //    between m-b1 and m-b2.
    f.link("m-b1", "chat-b");
    f.link("m-b2", "chat-b");
    let m_a = f.m_a.clone();
    let tab_b = f.tab_b.clone();
    let proj_b_node = f.proj_b_node.clone();
    let initial_group = [f.m_b2.clone(), f.m_b1.clone()];
    f.wait_group_order(&tab_b, &initial_group, "initial Beta chat-b group order");
    let first = initial_group[0].clone();
    let second = initial_group[1].clone();
    let hint = f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.start_sidebar_drag(m_a.clone(), cx);
        sidebar.update_row_drop_target(
            &m_a,
            DropKind::Leaf,
            Some(&proj_b_node),
            &initial_group,
            &first,
            true,
            format!("leaf:{first}:true"),
            Some(tab_b.clone()),
            cx,
        );
        let rows = sidebar.resolved_sidebar_rows(cx);
        let hint = sidebar.drop_hint(&rows, &LinkGroups::of(&rows), cx);
        sidebar.clear_sidebar_drag("test", cx);
        hint
    });
    assert_eq!(
        hint,
        Some(DropHint::MoveAndLinkProject("Beta".into())),
        "cross-project between-row group drop hint names destination project"
    );
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(m_a.clone(), cx);
            sidebar.update_row_drop_target(
                &m_a,
                DropKind::Leaf,
                Some(&proj_b_node),
                &initial_group,
                &first,
                true,
                format!("leaf:{first}:true"),
                Some(tab_b.clone()),
                cx,
            );
            sidebar.commit_sidebar_drop(&m_a, window, cx);
        });
    });
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_b_id.clone()),
        Some("chat-b"),
        Some(&f.proj_b_node.clone()),
        "cross-project group drop moves and links",
    );
    f.wait_group_order(
        &tab_b,
        &[first, m_a, second],
        "cross-project group drop lands at exact dropped position between group missions",
    );

    // 5. Active view cross-project drop onto multi-chat split tab + pinned unlinked mission
    //    cross-project drop!
    f.select_view(crate::app_settings::PresetKind::Active);
    // Unlink m-a and move it back to Alpha, pin it in PINNED, then drag onto Beta split tab.
    f.unlink("m-a");
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    f.begin_pointer_drag(m_a_bounds.center());
    // Re-read tab_a bounds after drag starts because Option P1 reveals Drop to pin at top.
    let tab_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_a));
    f.drag_move_to(tab_a_bounds.center());
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Alpha & link"));
    f.drop_at(tab_a_bounds.center());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_a_id.clone()),
        Some("chat-a"),
        Some(&f.proj_a_node.clone()),
        "Active cross-project drop moves mission back to Alpha",
    );
    // Unlink and pin m-a in Alpha, then drag from PINNED onto Beta split tab in AGENTS.
    f.unlink("m-a");
    f.pin_node(&f.m_a.clone(), true);
    let m_a_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.m_a));
    let split_b_bounds = f.bounds(&format!("SIDEBAR_ROW active-{}", f.tab_b_split));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drag_move_to(split_b_bounds.center());
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Beta & link"));
    f.drop_at(split_b_bounds.center());
    let chat_b2_row = f.bounds("LINK_PICKER_CHAT chat-b2");
    f.visual
        .simulate_click(chat_b2_row.center(), gpui::Modifiers::default());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_b_id.clone()),
        Some("chat-b2"),
        Some(&f.proj_b_node.clone()),
        "pinned mission dragged cross-project onto multi-chat tab moves, unpins, and links",
    );
    f.wait_pinned_ids(&[], "linking pinned mission clears its pin");

    // 6. Projects cross-project between-row drop onto a MULTI-CHAT split tab's group:
    //    Escape leaves project & link untouched; picking a chat moves AND links at the dropped position.
    f.select_view(crate::app_settings::PresetKind::Projects);
    // Move m-a back to Alpha (unlinked) while m-recents is linked to chat-b3 in tab_b_split.
    f.unlink("m-a");
    let m_a = f.m_a.clone();
    let tab_a = f.tab_a.clone();
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_link_drop(
                super::link::LinkDrop {
                    mission_node: m_a.clone(),
                    tab_node: tab_a.clone(),
                    chats: vec![("chat-a".into(), "Chat A".into())],
                },
                cx,
            );
            sidebar.commit_sidebar_drop(&m_a, window, cx);
        });
    });
    f.wait_mission_state(
        "m-a",
        &m_a,
        Some(&f.proj_a_id.clone()),
        Some("chat-a"),
        Some(&f.proj_a_node.clone()),
        "moved m-a back to Alpha",
    );
    f.unlink("m-a");

    // Drop m-a (in Alpha) into tab_b_split's group (in Beta, which holds m-recents).
    let tab_b_split = f.tab_b_split.clone();
    let m_recents = f.m_recents.clone();
    let proj_b_node = f.proj_b_node.clone();
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(m_a.clone(), cx);
            sidebar.update_row_drop_target(
                &m_a,
                DropKind::Leaf,
                Some(&proj_b_node),
                std::slice::from_ref(&m_recents),
                &m_recents,
                true,
                format!("leaf:{m_recents}:true"),
                Some(tab_b_split.clone()),
                cx,
            );
            sidebar.commit_sidebar_drop(&m_a, window, cx);
        });
    });
    f.visual.run_until_parked();
    f.refresh_ui();
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b2"));
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b3"));
    // Escape cancels neither moving nor linking.
    f.visual.simulate_keystrokes("escape");
    f.visual.run_until_parked();
    f.refresh_ui();
    assert_eq!(
        f.mission_project_and_link("m-a"),
        (Some(f.proj_a_id.clone()), None)
    );
    assert_eq!(f.node_parent(&f.m_a), Some(f.proj_a_node.clone()));

    // Drop again and pick chat-b2 -> moves to Beta and links to chat-b2 at exact group position.
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(m_a.clone(), cx);
            sidebar.update_row_drop_target(
                &m_a,
                DropKind::Leaf,
                Some(&proj_b_node),
                std::slice::from_ref(&m_recents),
                &m_recents,
                true,
                format!("leaf:{m_recents}:true"),
                Some(tab_b_split.clone()),
                cx,
            );
            sidebar.commit_sidebar_drop(&m_a, window, cx);
        });
    });
    f.visual.run_until_parked();
    f.refresh_ui();
    let chat_b2_row = f.bounds("LINK_PICKER_CHAT chat-b2");
    f.visual
        .simulate_click(chat_b2_row.center(), gpui::Modifiers::default());
    f.wait_mission_state(
        "m-a",
        &m_a,
        Some(&f.proj_b_id.clone()),
        Some("chat-b2"),
        Some(&f.proj_b_node.clone()),
        "multi-chat split group drop moves and links",
    );
    f.wait_group_order(
        &tab_b_split,
        &[m_recents, m_a],
        "multi-chat split group drop lands after m_recents",
    );

    // 7. If link_mission fails after move_item succeeds (e.g. target chat archived while picker
    //    was open), the store still refreshes cleanly and surfaces the error.
    let m_a_id = f.m_a.clone();
    let tab_a_id = f.tab_a.clone();
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_link_drop(
                super::link::LinkDrop {
                    mission_node: m_a_id.clone(),
                    tab_node: tab_a_id.clone(),
                    chats: vec![("chat-a".into(), "Chat A".into())],
                },
                cx,
            );
            sidebar.commit_sidebar_drop(&m_a_id, window, cx);
        });
    });
    f.wait_mission_state(
        "m-a",
        &m_a_id,
        Some(&f.proj_a_id.clone()),
        Some("chat-a"),
        Some(&f.proj_a_node.clone()),
        "moved m-a to Alpha before archive-race check",
    );
    f.unlink("m-a");
    let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
    let split_b_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_b_split));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drop_at(split_b_bounds.center());
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b3"));
    // Archive chat-b3 directly in SQLite before clicking it in the picker.
    let core = f.store.read_with(&f.visual, |s, _| s.test_core.clone());
    core.db
        .get()
        .unwrap()
        .execute_batch(
            "UPDATE sessions SET archived_at = '2026-12-08T01:00:00Z' WHERE id = 'chat-b3'",
        )
        .unwrap();
    let chat_b3_row = f.bounds("LINK_PICKER_CHAT chat-b3");
    f.visual
        .simulate_click(chat_b3_row.center(), gpui::Modifiers::default());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_b_id.clone()),
        None,
        Some(&f.proj_b_node.clone()),
        "after move succeeds and link fails, store refreshes to reflect committed move unlinked",
    );
}

#[test]
fn projects_leaving_chat_row_into_blank_space_clears_link_drop_without_committing() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Projects);
    f.link("m-a", "chat-a");

    // Hover Beta chat row -> activates cross-project link drop marker.
    let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
    f.begin_pointer_drag(m_a_bounds.center());
    // Re-read targets after drag starts because empty Workspace PINNED reveals Drop to pin.
    let tab_b_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_b));
    let last_recents = f.bounds("SIDEBAR_ROW sidebar-mission-m-recents");
    f.drag_move_to(tab_b_bounds.center());
    assert!(f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_b)));
    assert!(f.has_bounds("SIDEBAR_DROP_PILL Move to Beta & link"));

    // Move directly from Beta's chat row into blank space below the last Recents row
    // and release: the exiting row must clear its own link marker so the scroll
    // container does NOT commit a stale move/link.
    let blank_below_recents = gpui::point(last_recents.center().x, last_recents.bottom() + px(80.));
    f.drag_move_to(blank_below_recents);
    assert!(
        !f.has_bounds(&format!("SIDEBAR_LINK_DROP {}", f.tab_b)),
        "leaving chat row into blank space clears link drop highlight"
    );
    assert!(
        f.sidebar.read_with(&f.visual, |s, _| s.link_drop.is_none()
            && s.drop_marker.is_none()
            && s.drop_target.is_none()),
        "leaving chat row into blank space clears link_drop and drop_marker"
    );
    f.visual.simulate_mouse_up(
        blank_below_recents,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.visual.run_until_parked();
    f.refresh_ui();
    assert_eq!(
        f.mission_project_and_link("m-a"),
        (Some(f.proj_a_id.clone()), Some("chat-a".into())),
        "releasing in blank space preserves original project and link"
    );
    assert_eq!(f.node_parent(&f.m_a), Some(f.proj_a_node.clone()));
}

#[test]
fn split_tab_picker_resolves_fresh_destination_order_after_intervening_reorder_and_insertion() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Projects);

    let core = f.store.read_with(&f.visual, |s, _| s.test_core.clone());

    // 1. Direct cross-project drop onto multi-chat split tab in Beta:
    //    While picker is open, another writer reorders Beta's rows AND inserts a new chat tab.
    let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
    let split_b_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_b_split));
    f.begin_pointer_drag(m_a_bounds.center());
    f.drop_at(split_b_bounds.center());
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b3"));

    // Simulate another window inserting a new chat tab into Beta and reversing Beta's order.
    let extra_tab = {
        let conn = core.db.get().unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO sessions (id, project_id, status, agent_runtime, agent_command, title, started_at)
             VALUES ('chat-b-new', '{}', 'running', 'codex', 'codex', 'New Beta Chat', '2026-12-08T00:05:00Z')",
            f.proj_b_id
        ))
        .unwrap();
        runner_daemon::repo::node::create_tab(
            &conn,
            Some(&f.proj_b_node),
            "New Beta Chat",
            99,
            &PaneLayout::single(Some("chat-b-new"), &["chat-b-new".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap()
        .id
    };
    let reordered_beta = vec![
        extra_tab.clone(),
        f.tab_b_split.clone(),
        f.tab_b.clone(),
        f.m_b1.clone(),
        f.m_b2.clone(),
    ];
    runner_daemon::ops::node::node_move(
        &core,
        extra_tab.clone(),
        Some(f.proj_b_node.clone()),
        reordered_beta.clone(),
    )
    .unwrap();

    // Pick chat-b3: must resolve live Beta order from daemon, succeed despite the new tab,
    // preserve the other window's reorder, and link m-a to chat-b3.
    let chat_b3_row = f.bounds("LINK_PICKER_CHAT chat-b3");
    f.visual
        .simulate_click(chat_b3_row.center(), gpui::Modifiers::default());
    f.wait_mission_state(
        "m-a",
        &f.m_a.clone(),
        Some(&f.proj_b_id.clone()),
        Some("chat-b3"),
        Some(&f.proj_b_node.clone()),
        "picker resolves live destination order after concurrent reorder and insertion",
    );
    let beta_children: Vec<String> = {
        let conn = core.db.get().unwrap();
        let mut nodes = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|n| n.parent_id.as_deref() == Some(f.proj_b_node.as_str()))
            .collect::<Vec<_>>();
        nodes.sort_by_key(|n| n.position);
        nodes.into_iter().map(|n| n.id).collect()
    };
    assert_eq!(
        beta_children,
        [
            extra_tab.clone(),
            f.tab_b_split.clone(),
            f.tab_b.clone(),
            f.m_b1.clone(),
            f.m_b2.clone(),
            f.m_a.clone()
        ],
        "intervening reorder and newly inserted tab in Beta must be preserved"
    );

    // 2. Between-row group drop onto multi-chat split tab's group:
    //    Link m-b1 to chat-b2 so tab_b_split has group [m_b1, m_a], then drag m-recents between
    //    m_b1 and m_a; while picker is open, another writer inserts ANOTHER chat tab into Beta and
    //    moves tab_b ahead of extra_tab; picking chat-b2 preserves BOTH the intervening reorder/insert
    //    AND the between-row anchor [m_b1, m_recents, m_a]!
    f.link("m-b1", "chat-b2");
    let tab_b_split = f.tab_b_split.clone();
    let expected_initial = [f.m_b1.clone(), f.m_a.clone()];
    f.wait_group_order(&tab_b_split, &expected_initial, "split group [m_b1, m_a]");

    let m_recents = f.m_recents.clone();
    let proj_b_node = f.proj_b_node.clone();
    let m_b1 = f.m_b1.clone();
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(m_recents.clone(), cx);
            sidebar.update_row_drop_target(
                &m_recents,
                DropKind::Leaf,
                Some(&proj_b_node),
                &expected_initial,
                &m_b1,
                true,
                format!("leaf:{m_b1}:true"),
                Some(tab_b_split.clone()),
                cx,
            );
            sidebar.commit_sidebar_drop(&m_recents, window, cx);
        });
    });
    f.visual.run_until_parked();
    f.refresh_ui();
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b2"));

    let extra_tab_2 = {
        let conn = core.db.get().unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO sessions (id, project_id, status, agent_runtime, agent_command, title, started_at)
             VALUES ('chat-b-new-2', '{}', 'running', 'codex', 'codex', 'New Beta Chat 2', '2026-12-08T00:06:00Z')",
            f.proj_b_id
        ))
        .unwrap();
        runner_daemon::repo::node::create_tab(
            &conn,
            Some(&f.proj_b_node),
            "New Beta Chat 2",
            100,
            &PaneLayout::single(Some("chat-b-new-2"), &["chat-b-new-2".into()])
                .serialize()
                .unwrap(),
        )
        .unwrap()
        .id
    };
    let concurrent_order = vec![
        f.tab_b.clone(),
        extra_tab_2.clone(),
        extra_tab.clone(),
        f.tab_b_split.clone(),
        f.m_b1.clone(),
        f.m_b2.clone(),
        f.m_a.clone(),
    ];
    runner_daemon::ops::node::node_move(
        &core,
        f.tab_b.clone(),
        Some(f.proj_b_node.clone()),
        concurrent_order,
    )
    .unwrap();

    let chat_b2_row = f.bounds("LINK_PICKER_CHAT chat-b2");
    f.visual
        .simulate_click(chat_b2_row.center(), gpui::Modifiers::default());
    f.wait_mission_state(
        "m-recents",
        &m_recents,
        Some(&f.proj_b_id.clone()),
        Some("chat-b2"),
        Some(&f.proj_b_node.clone()),
        "group drop picker succeeds after concurrent reorder and insertion",
    );
    f.wait_group_order(
        &tab_b_split,
        &[f.m_b1.clone(), m_recents.clone(), f.m_a.clone()],
        "group drop picker preserves exact between-row anchor",
    );
    let beta_children: Vec<String> = {
        let conn = core.db.get().unwrap();
        let mut nodes = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|n| n.parent_id.as_deref() == Some(f.proj_b_node.as_str()))
            .collect::<Vec<_>>();
        nodes.sort_by_key(|n| n.position);
        nodes.into_iter().map(|n| n.id).collect()
    };
    assert_eq!(
        beta_children,
        [
            f.tab_b.clone(),
            extra_tab_2,
            extra_tab,
            f.tab_b_split.clone(),
            f.m_b1.clone(),
            f.m_b2.clone(),
            m_recents,
            f.m_a.clone(),
        ],
        "group drop preserves concurrent reorder, inserted tab, and exact anchor before m_a"
    );
}

#[test]
fn projects_pinned_standalone_mission_drops_between_other_project_group_missions() {
    for pinned_section in [true, false] {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let mut f = ActiveDragFixture::new(&mut cx, temp.path());
        f.select_view(crate::app_settings::PresetKind::Projects);
        f.set_pinned_section(crate::app_settings::PresetKind::Projects, pinned_section);

        // Pin standalone mission m-a in Alpha; link m-b1 and m-b2 to chat-b in Beta.
        f.pin_node(&f.m_a.clone(), true);
        f.link("m-b1", "chat-b");
        f.link("m-b2", "chat-b");
        let tab_b = f.tab_b.clone();
        let initial_group = [f.m_b2.clone(), f.m_b1.clone()];
        f.wait_group_order(
            &tab_b,
            &initial_group,
            "initial Beta group before pinned mission drop",
        );

        // Real Projects pointer drag from pinned m-a onto the bottom half of m-b2
        // (between m-b2 and m-b1 in Beta's group).
        let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
        let m_b2_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-b2");
        let between_b2_and_b1 = gpui::point(m_b2_bounds.center().x, m_b2_bounds.bottom() - px(2.));
        f.begin_pointer_drag(m_a_bounds.center());
        f.drag_move_to(between_b2_and_b1);
        assert!(
            f.has_bounds("SIDEBAR_DROP_PILL Move to Beta & link"),
            "pinned standalone mission dragged between Beta group rows shows Move to Beta & link (pinned_section={pinned_section})"
        );
        f.drop_at(between_b2_and_b1);
        f.wait_mission_state(
            "m-a",
            &f.m_a.clone(),
            Some(&f.proj_b_id.clone()),
            Some("chat-b"),
            Some(&f.proj_b_node.clone()),
            "pinned standalone mission moves to Beta and links (pinned_section)",
        );
        f.wait_pinned_ids(&[], "linking pinned standalone mission clears its pin");
        f.wait_group_order(
            &tab_b,
            &[f.m_b2.clone(), f.m_a.clone(), f.m_b1.clone()],
            "pinned standalone mission lands at exact requested group position between m-b2 and m-b1",
        );
    }
}

#[test]
fn split_tab_picker_aborts_without_breaking_link_when_target_tab_moves_project() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.select_view(crate::app_settings::PresetKind::Projects);
    f.link("m-a", "chat-a");

    let core = f.store.read_with(&f.visual, |s, _| s.test_core.clone());

    // 1. Direct cross-project drop (ScopeEnd): drag linked Alpha mission onto Beta's split tab.
    let m_a_bounds = f.bounds("SIDEBAR_ROW sidebar-mission-m-a");
    f.begin_pointer_drag(m_a_bounds.center());
    // Re-read target after drag starts because empty Workspace PINNED reveals Drop to pin.
    let split_b_bounds = f.bounds(&format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_b_split));
    f.drop_at(split_b_bounds.center());
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b3"));

    // Move the split tab from Beta to Recents in another window while the picker is open.
    let root_order = {
        let conn = core.db.get().unwrap();
        let mut root_ids = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|n| n.parent_id.is_none() && n.pinned_position.is_none())
            .collect::<Vec<_>>();
        root_ids.sort_by_key(|n| n.position);
        let mut ids = root_ids.into_iter().map(|n| n.id).collect::<Vec<_>>();
        ids.push(f.tab_b_split.clone());
        ids
    };
    runner_daemon::ops::node::node_move(&core, f.tab_b_split.clone(), None, root_order).unwrap();

    // Picking chat-b3 must abort BEFORE writing move_item or link_mission, preserving Alpha + chat-a!
    let chat_b3_row = f.bounds("LINK_PICKER_CHAT chat-b3");
    f.visual
        .simulate_click(chat_b3_row.center(), gpui::Modifiers::default());
    f.wait_until("picker closes and store reflects moved split tab", |f| {
        f.sidebar
            .read_with(&f.visual, |s, _| s.link_picker.is_none())
            && f.node_parent(&f.tab_b_split).is_none()
    });
    assert_eq!(
        f.mission_project_and_link("m-a"),
        (Some(f.proj_a_id.clone()), Some("chat-a".into())),
        "aborting after target split tab moved preserves original project and link"
    );
    assert_eq!(f.node_parent(&f.m_a), Some(f.proj_a_node.clone()));

    // 2. Between-row group drop (GroupAnchor): move tab_b_split back to Beta, link m-b1 to it,
    //    open picker from a group drop of linked Alpha mission m-a, then move tab_b_split to Recents
    //    before picking -> must also abort with Alpha + chat-a preserved!
    let beta_order = {
        let conn = core.db.get().unwrap();
        let mut beta_ids = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|n| {
                n.parent_id.as_deref() == Some(f.proj_b_node.as_str())
                    && n.pinned_position.is_none()
            })
            .collect::<Vec<_>>();
        beta_ids.sort_by_key(|n| n.position);
        let mut ids = beta_ids.into_iter().map(|n| n.id).collect::<Vec<_>>();
        ids.push(f.tab_b_split.clone());
        ids
    };
    runner_daemon::ops::node::node_move(
        &core,
        f.tab_b_split.clone(),
        Some(f.proj_b_node.clone()),
        beta_order,
    )
    .unwrap();
    f.store.update(&mut f.visual, |store, cx| {
        store.refresh(crate::app_store::StoreRefreshKind::All, cx);
    });
    let proj_b_node = f.proj_b_node.clone();
    let tab_b_split = f.tab_b_split.clone();
    f.wait_until("split tab back in Beta", move |f| {
        f.node_parent(&tab_b_split) == Some(proj_b_node.clone())
    });
    f.link("m-b1", "chat-b2");
    let m_a = f.m_a.clone();
    let m_b1 = f.m_b1.clone();
    let proj_b_node = f.proj_b_node.clone();
    let tab_b_split = f.tab_b_split.clone();
    f.wait_group_order(
        &tab_b_split,
        std::slice::from_ref(&m_b1),
        "m-b1 in split group",
    );
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(m_a.clone(), cx);
            sidebar.update_row_drop_target(
                &m_a,
                DropKind::Leaf,
                Some(&proj_b_node),
                std::slice::from_ref(&m_b1),
                &m_b1,
                true,
                format!("leaf:{m_b1}:true"),
                Some(tab_b_split.clone()),
                cx,
            );
            sidebar.commit_sidebar_drop(&m_a, window, cx);
        });
    });
    f.visual.run_until_parked();
    f.refresh_ui();
    assert!(f.has_bounds("LINK_PICKER_CHAT chat-b2"));

    // Move tab_b_split to Recents again before clicking chat-b2.
    let root_order = {
        let conn = core.db.get().unwrap();
        let mut root_ids = runner_daemon::repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|n| n.parent_id.is_none() && n.pinned_position.is_none())
            .collect::<Vec<_>>();
        root_ids.sort_by_key(|n| n.position);
        let mut ids = root_ids.into_iter().map(|n| n.id).collect::<Vec<_>>();
        ids.push(f.tab_b_split.clone());
        ids
    };
    runner_daemon::ops::node::node_move(&core, f.tab_b_split.clone(), None, root_order).unwrap();

    let chat_b2_row = f.bounds("LINK_PICKER_CHAT chat-b2");
    f.visual
        .simulate_click(chat_b2_row.center(), gpui::Modifiers::default());
    f.wait_until(
        "group picker closes and store reflects moved split tab",
        |f| {
            f.sidebar
                .read_with(&f.visual, |s, _| s.link_picker.is_none())
                && f.node_parent(&f.tab_b_split).is_none()
        },
    );
    assert_eq!(
        f.mission_project_and_link("m-a"),
        (Some(f.proj_a_id.clone()), Some("chat-a".into())),
        "group drop picker also preserves original project and link when target split tab moved"
    );
    assert_eq!(f.node_parent(&f.m_a), Some(f.proj_a_node.clone()));
}

#[test]
fn remote_active_drag_and_cross_project_link_enforce_capability_gates_and_move_before_link_order() {
    use crate::surfaces::remote_client::tests as remote_test;
    use runner_core::protocol::ClientError;

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, fake, _) = remote_test::fixture(&mut cx, temp.path());
    remote_test::enable_missions(&fake);

    let overview_with = |pinned_tab_pinned: bool| -> runner_core::companion::Overview {
        serde_json::from_value(serde_json::json!({
            "projects": [
                {"id": "proj-a", "name": "Alpha"},
                {"id": "proj-b", "name": "Beta"}
            ],
            "tabs": [
                {
                    "id": "tab-a",
                    "project": "proj-a",
                    "name": "Chat A",
                    "pinned": false,
                    "panes": {"session": "chat-a"},
                    "shells": []
                },
                {
                    "id": "tab-b",
                    "project": "proj-b",
                    "name": "Chat B",
                    "pinned": false,
                    "panes": {"session": "chat-b"},
                    "shells": []
                },
                {
                    "id": "tab-b-split",
                    "project": "proj-b",
                    "name": "Split B",
                    "pinned": false,
                    "panes": {
                        "split": "column",
                        "sizes": [0.5, 0.5],
                        "a": {"session": "chat-b2"},
                        "b": {"session": "chat-b3"}
                    },
                    "shells": []
                },
                {
                    "id": "pinned-tab",
                    "project": "proj-a",
                    "name": "Pinned Chat",
                    "pinned": pinned_tab_pinned,
                    "panes": {"session": "chat-p"},
                    "shells": []
                },
                {
                    "id": "shell-tab",
                    "project": "proj-a",
                    "name": "zsh",
                    "pinned": false,
                    "panes": {"session": "shell-1"},
                    "shells": []
                }
            ],
            "missions": [
                {
                    "id": "m-a",
                    "project": "proj-a",
                    "title": "Mission A",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [{"handle": "coder", "session": "m-a-coder", "lead": true}],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "m-pinned-a",
                    "project": "proj-a",
                    "title": "Pinned A",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": pinned_tab_pinned,
                    "members": [],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "m-linked",
                    "project": "proj-a",
                    "title": "Linked A",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "linkedChat": {"sessionId": "chat-a", "title": "Chat A", "archived": false, "reports": true},
                    "members": [],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "m-b",
                    "project": "proj-b",
                    "title": "Mission B",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "linkedChat": {"sessionId": "chat-b", "title": "Chat B", "archived": false, "reports": true},
                    "members": [],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "m-b2",
                    "project": "proj-b",
                    "title": "Mission B2",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "linkedChat": {"sessionId": "chat-b", "title": "Chat B", "archived": false, "reports": true},
                    "members": [],
                    "asks": [],
                    "shells": []
                }
            ],
            "sessions": {
                "chat-a": {"kind": "chat", "title": "Chat A", "runtime": "codex", "status": "working", "unread": false},
                "chat-b": {"kind": "chat", "title": "Chat B", "runtime": "codex", "status": "working", "unread": false},
                "chat-b2": {"kind": "chat", "title": "Chat B2", "runtime": "codex", "status": "working", "unread": false},
                "chat-b3": {"kind": "chat", "title": "Chat B3", "runtime": "claude", "status": "working", "unread": false},
                "chat-p": {"kind": "chat", "title": "Pinned Chat", "runtime": "codex", "status": "working", "unread": false},
                "m-a-coder": {"kind": "missionSlot", "title": "Coder", "runtime": "codex", "status": "working", "unread": false},
                "shell-1": {"kind": "shell", "title": "zsh", "status": "working", "unread": false}
            }
        }))
        .unwrap()
    };
    fake.set_overview(overview_with(true));

    let window = remote_test::add_window(&mut cx, &store, temp.path(), "remote-active-drag");
    window
        .update(&mut cx, |root, window, cx| {
            remote_test::choose_host(root, window, cx);
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), &cx);
    visual.simulate_resize(size(px(1000.), px(900.)));

    fn wait_remote(
        visual: &mut VisualTestContext,
        what: &str,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            visual.run_until_parked();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
            if ready(visual) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    wait_remote(&mut visual, "remote workspace and overview", |v| {
        window
            .read_with(v, |root, cx| {
                root.remote_client
                    .workspace()
                    .is_some_and(|ws| !ws.sidebar.read(cx).source_nodes(cx).is_empty())
            })
            .unwrap()
    });
    let sidebar = window
        .read_with(&visual, |root, _| {
            root.remote_client.workspace().unwrap().sidebar.clone()
        })
        .unwrap();
    sidebar.update(&mut visual, |sidebar, cx| {
        sidebar.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Active),
            cx,
        );
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    let wait_actions = |visual: &mut VisualTestContext,
                        seq_before: usize,
                        expected_count: usize,
                        what: &str|
     -> Vec<serde_json::Value> {
        let fake_ref = fake.clone();
        wait_remote(visual, what, |_| {
            remote_test::action_sequence(&fake_ref).len() >= seq_before + expected_count
        });
        remote_test::action_sequence(&fake)[seq_before..].to_vec()
    };

    let chats_a = vec![("chat-a".into(), "Chat A".into())];
    let chats_b = vec![("chat-b".into(), "Chat B".into())];

    // 1. Capability gate checks: missing `move` rejects cross-project link but keeps same-project.
    fake.set_features(&["linkMission"]);
    window
        .update(&mut visual, |root, _, _| {
            root.remote_client
                .workspace()
                .unwrap()
                .front_page
                .discover()
                .unwrap();
        })
        .unwrap();
    sidebar.read_with(&visual, |sidebar, cx| {
        assert!(
            sidebar.can_link_drop("m-a", "tab-a", &chats_a, cx),
            "same-project link only requires linkMission"
        );
        assert!(
            !sidebar.can_link_drop("m-a", "tab-b", &chats_b, cx),
            "cross-project link rejects when move capability is missing"
        );
        assert!(
            sidebar.empty_pin_drop("tab-a", cx).is_none(),
            "Drop to pin rejects when pin is missing"
        );
        assert!(
            sidebar
                .active_section_drop("pinned-tab", super::active::ActiveGroup::Sessions, cx)
                .is_none(),
            "Unpin rejects when pin is missing"
        );
        assert!(
            sidebar
                .active_section_drop("m-linked", super::active::ActiveGroup::Missions, cx)
                .is_none(),
            "Unlink rejects when unlinkMission is missing"
        );
    });

    // Missing `linkMission` with `move` + `pin` (NO `reorderPinned`):
    // - Populated PINNED (expanded OR collapsed) rejects drops because `reorderPinned` is missing,
    //   and `empty_pin_drop` returns `None` while PINNED is populated.
    fake.set_features(&["move", "pin"]);
    window
        .update(&mut visual, |root, _, _| {
            root.remote_client
                .workspace()
                .unwrap()
                .front_page
                .discover()
                .unwrap();
        })
        .unwrap();
    sidebar.read_with(&visual, |sidebar, cx| {
        assert!(!sidebar.can_link_drop("m-a", "tab-b", &chats_b, cx));
        assert!(
            sidebar.empty_pin_drop("tab-a", cx).is_none(),
            "empty_pin_drop must not apply when PINNED is populated"
        );
        assert!(
            sidebar
                .active_section_drop("pinned-tab", super::active::ActiveGroup::Sessions, cx)
                .is_some(),
            "Unpin only needs pin"
        );
    });
    // Collapse populated PINNED and drag tab-a over its header with only `pin` (no `reorderPinned`):
    // must reject just like expanded populated PINNED.
    let pinned_toggle = visual.debug_bounds("ACTIVE_GROUP_TOGGLE pinned").unwrap();
    visual.simulate_click(pinned_toggle.center(), gpui::Modifiers::default());
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let tab_a_bounds = visual.debug_bounds("SIDEBAR_ROW active-tab-a").unwrap();
    let collapsed_pinned = visual.debug_bounds("ACTIVE_SECTION pinned").unwrap();
    let none = gpui::Modifiers::default();
    let left = gpui::MouseButton::Left;
    visual.simulate_mouse_move(tab_a_bounds.center(), None, none);
    visual.simulate_mouse_down(tab_a_bounds.center(), left, none);
    visual.simulate_mouse_move(
        gpui::point(tab_a_bounds.center().x, tab_a_bounds.center().y + px(5.)),
        Some(left),
        none,
    );
    visual.simulate_mouse_move(collapsed_pinned.center(), Some(left), none);
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("ACTIVE_SECTION_OUTLINE pinned")
            .is_none(),
        "collapsed populated PINNED rejects pin-only remote host without reorderPinned"
    );
    assert!(sidebar.read_with(&visual, |s, _| s.drop_target.is_none()
        && s.active_drop.is_none()));
    visual.simulate_mouse_up(collapsed_pinned.center(), left, none);
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    // Populated expanded PINNED drop also rejects without reorderPinned.
    sidebar.update(&mut visual, |sidebar, cx| {
        sidebar.update_row_drop_target(
            "tab-a",
            DropKind::Pinned,
            None,
            &["pinned-tab".into()],
            "pinned-tab",
            true,
            "pinned:pinned-tab:true".into(),
            None,
            cx,
        );
        assert!(
            sidebar.drop_target.is_none(),
            "dropping unpinned row into populated PINNED requires reorderPinned as well as pin"
        );
    });

    // When PINNED is ACTUALLY empty, `pin`-only host accepts Drop to pin for unpinned rows,
    // while linked missions still require `unlinkMission` + `pin`.
    fake.set_overview(overview_with(false));
    wait_remote(&mut visual, "empty PINNED remote overview", |v| {
        sidebar.read_with(v, |s, cx| {
            s.source_nodes(cx)
                .iter()
                .all(|n| n.pinned_position.is_none())
        })
    });
    sidebar.read_with(&visual, |sidebar, cx| {
        assert!(
            sidebar.empty_pin_drop("tab-a", cx).is_some(),
            "unpinned row Drop to pin only needs pin when PINNED is empty"
        );
        assert!(
            sidebar.empty_pin_drop("m-linked", cx).is_none(),
            "linked mission Drop to pin also requires unlinkMission"
        );
    });

    // Restore full mission features while PINNED is empty to verify linked Drop to pin -> unlinkMission + pin.
    remote_test::enable_missions(&fake);
    window
        .update(&mut visual, |root, _, _| {
            root.remote_client
                .workspace()
                .unwrap()
                .front_page
                .discover()
                .unwrap();
        })
        .unwrap();
    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            let drop = sidebar
                .empty_pin_drop("m-linked", cx)
                .expect("linked mission can Drop to pin when PINNED is empty and unlinkMission+pin supported");
            sidebar.set_active_drop("m-linked", drop, "active:pin".into(), cx);
            sidebar.commit_sidebar_drop("m-linked", window, cx);
        });
    });
    let seq = wait_actions(
        &mut visual,
        seq_before,
        2,
        "remote empty Drop to pin linked",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["unlinkMission", "pin"]);
    assert_eq!(seq[1]["pinned"], true);

    // Restore populated PINNED overview for populated collapsed/expanded & cross-project checks.
    fake.set_overview(overview_with(true));
    wait_remote(&mut visual, "populated PINNED remote overview", |v| {
        sidebar.read_with(v, |s, cx| {
            s.source_nodes(cx)
                .iter()
                .any(|n| n.id == "pinned-tab" && n.pinned_position.is_some())
        })
    });

    // With full features, dropping onto collapsed populated PINNED uses the populated end-drop
    // path and sends `pin` -> `reorderPinned`.
    let seq_before = remote_test::action_sequence(&fake).len();
    let tab_a_bounds = visual.debug_bounds("SIDEBAR_ROW active-tab-a").unwrap();
    let collapsed_pinned = visual.debug_bounds("ACTIVE_SECTION pinned").unwrap();
    visual.simulate_mouse_move(tab_a_bounds.center(), None, none);
    visual.simulate_mouse_down(tab_a_bounds.center(), left, none);
    visual.simulate_mouse_move(
        gpui::point(tab_a_bounds.center().x, tab_a_bounds.center().y + px(5.)),
        Some(left),
        none,
    );
    visual.simulate_mouse_move(collapsed_pinned.center(), Some(left), none);
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds("ACTIVE_SECTION_OUTLINE pinned")
            .is_some(),
        "collapsed populated PINNED accepts when pin+reorderPinned are supported"
    );
    visual.simulate_mouse_up(collapsed_pinned.center(), left, none);
    let seq = wait_actions(
        &mut visual,
        seq_before,
        2,
        "remote collapsed populated PINNED drop",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(
        types,
        ["pin", "reorderPinned"],
        "collapsed populated PINNED uses populated end-drop path"
    );

    // Expand PINNED back for remaining Active checks.
    let pinned_toggle = visual.debug_bounds("ACTIVE_GROUP_TOGGLE pinned").unwrap();
    visual.simulate_click(pinned_toggle.center(), gpui::Modifiers::default());
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    // 2. Remote cross-project single-chat link drop sends `move` BEFORE `linkMission`.
    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_link_drop(
                super::link::LinkDrop {
                    mission_node: "m-a".into(),
                    tab_node: "tab-b".into(),
                    chats: chats_b.clone(),
                },
                cx,
            );
            sidebar.commit_sidebar_drop("m-a", window, cx);
        });
    });
    let seq = wait_actions(
        &mut visual,
        seq_before,
        2,
        "remote single cross-project link",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(
        types,
        ["move", "linkMission"],
        "cross-project remote link drop MUST send move before linkMission"
    );
    assert_eq!(seq[0]["project"], "proj-b");
    assert_eq!(seq[1]["mission"], "m-a");
    assert_eq!(seq[1]["session"], "chat-b");

    // 3. If remote `move` fails during cross-project drop, `linkMission` is NEVER sent.
    let seq_before = remote_test::action_sequence(&fake).len();
    fake.queue_result("move", Err(ClientError::msg("move rejected")));
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_link_drop(
                super::link::LinkDrop {
                    mission_node: "m-a".into(),
                    tab_node: "tab-b".into(),
                    chats: chats_b.clone(),
                },
                cx,
            );
            sidebar.commit_sidebar_drop("m-a", window, cx);
        });
    });
    let seq = wait_actions(&mut visual, seq_before, 1, "remote failed move");
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(
        types,
        ["move"],
        "failed move short-circuits without sending linkMission"
    );

    // 4. Remote cross-project multi-chat split tab drop opens picker for proj-b, sends move -> linkMission on pick.
    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_link_drop(
                super::link::LinkDrop {
                    mission_node: "m-a".into(),
                    tab_node: "tab-b-split".into(),
                    chats: vec![
                        ("chat-b2".into(), "Chat B2".into()),
                        ("chat-b3".into(), "Chat B3".into()),
                    ],
                },
                cx,
            );
            sidebar.commit_sidebar_drop("m-a", window, cx);
        });
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let b3_row = visual.debug_bounds("LINK_PICKER_CHAT chat-b3").unwrap();
    visual.simulate_click(b3_row.center(), gpui::Modifiers::default());
    // Park cursor outside the sidebar so subsequent programmatic drop tests don't trigger
    // project-row hover catalog refreshes when sections shift vertically.
    visual.simulate_mouse_move(gpui::point(px(900.), px(10.)), None, none);
    let seq = wait_actions(&mut visual, seq_before, 2, "remote split picker move+link");
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(
        types,
        ["move", "linkMission"],
        "remote multi-chat cross-project picker sends move before linkMission"
    );

    // 5. Remote Active unpinned tab dropped into populated PINNED sends pin -> reorderPinned.
    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.update_row_drop_target(
                "tab-a",
                DropKind::Pinned,
                None,
                &["pinned-tab".into()],
                "pinned-tab",
                false,
                "pinned:pinned-tab:false".into(),
                None,
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop("tab-a", window, cx);
        });
    });
    let seq = wait_actions(
        &mut visual,
        seq_before,
        2,
        "remote populated PINNED pin+reorder",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(
        types,
        ["pin", "reorderPinned"],
        "dropping unpinned tab into populated PINNED sends pin then reorderPinned"
    );

    // 6. Remote Projects cross-project between-row group drops:
    //    6a. Unpinned mission sends move -> linkMission.
    //    6b. Pinned standalone mission (with PINNED both on and off) is eligible and sends
    //        move (without pinned mission) -> linkMission (unpins) -> move (exact group position)!
    sidebar.update(&mut visual, |sidebar, cx| {
        sidebar.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Projects),
            cx,
        );
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.update_row_drop_target(
                "m-a",
                DropKind::Leaf,
                Some("proj-b"),
                &["m-b".into(), "m-b2".into()],
                "m-b",
                true,
                "leaf:m-b:true".into(),
                Some("tab-b".into()),
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop("m-a", window, cx);
        });
    });
    let seq = wait_actions(
        &mut visual,
        seq_before,
        2,
        "remote unpinned cross-project group drop",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(
        types,
        ["move", "linkMission"],
        "remote Projects unpinned cross-project group drop sends move before linkMission"
    );

    for pinned_section in [true, false] {
        sidebar.update(&mut visual, |sidebar, cx| {
            sidebar.update_app_settings(cx, true, |settings| {
                if let Some(view) = settings
                    .sidebar
                    .views
                    .iter_mut()
                    .find(|v| v.preset == crate::app_settings::PresetKind::Projects)
                {
                    view.pinned_section = pinned_section;
                }
                true
            });
        });
        let seq_before = remote_test::action_sequence(&fake).len();
        visual.update(|window, cx| {
            sidebar.update(cx, |sidebar, cx| {
                sidebar.update_row_drop_target(
                    "m-pinned-a",
                    DropKind::Leaf,
                    Some("proj-b"),
                    &["m-b".into(), "m-b2".into()],
                    "m-b",
                    true,
                    "leaf:m-b:true".into(),
                    Some("tab-b".into()),
                    cx,
                );
                assert!(
                    sidebar.drop_target.is_some(),
                    "pinned standalone mission must be eligible for cross-project group drop (pinned_section={pinned_section})"
                );
                sidebar.commit_sidebar_drop("m-pinned-a", window, cx);
            });
        });
        let seq = wait_actions(
            &mut visual,
            seq_before,
            3,
            "remote pinned cross-project group drop",
        );
        let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
        assert_eq!(
            types,
            ["move", "linkMission", "move"],
            "remote pinned cross-project group drop moves project, links (unpinning), then positions at group slot (pinned_section={pinned_section})"
        );
        let first_order: Vec<&str> = seq[0]["order"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert!(
            !first_order.contains(&"m-pinned-a"),
            "first move preserves target unpinned order without still-pinned mission"
        );
        assert_eq!(seq[1]["mission"], "m-pinned-a");
        assert_eq!(seq[1]["session"], "chat-b");
        let second_order: Vec<&str> = seq[2]["order"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["id"].as_str())
            .collect();
        let pos_b = second_order.iter().position(|id| *id == "m-b").unwrap();
        let pos_p = second_order
            .iter()
            .position(|id| *id == "m-pinned-a")
            .unwrap();
        let pos_b2 = second_order.iter().position(|id| *id == "m-b2").unwrap();
        assert!(
            pos_b < pos_p && pos_p < pos_b2,
            "second move places newly unpinned mission between m-b and m-b2: {second_order:?}"
        );
    }

    // 7. Remote Active actions:
    //    linked mission into populated PINNED -> unlinkMission + pin + reorderPinned;
    //    Active Unpin -> pin(false); Active Unlink -> unlinkMission.
    sidebar.update(&mut visual, |sidebar, cx| {
        sidebar.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Active),
            cx,
        );
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.update_row_drop_target(
                "m-linked",
                DropKind::Pinned,
                None,
                &["pinned-tab".into()],
                "pinned-tab",
                true,
                "pinned:pinned-tab:true".into(),
                None,
                cx,
            );
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop("m-linked", window, cx);
        });
    });
    let seq = wait_actions(
        &mut visual,
        seq_before,
        3,
        "remote linked mission into populated PINNED",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["unlinkMission", "pin", "reorderPinned"]);

    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            let unpin = sidebar
                .active_section_drop("pinned-tab", super::active::ActiveGroup::Sessions, cx)
                .expect("pinned tab can unpin onto SESSIONS");
            sidebar.set_active_drop("pinned-tab", unpin, "active:sessions".into(), cx);
            sidebar.commit_sidebar_drop("pinned-tab", window, cx);
        });
    });
    let seq = wait_actions(&mut visual, seq_before, 1, "remote Active Unpin");
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["pin"]);
    assert_eq!(seq[0]["pinned"], false);

    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            let unlink = sidebar
                .active_section_drop("m-linked", super::active::ActiveGroup::Missions, cx)
                .expect("linked mission can unlink onto MISSIONS");
            sidebar.set_active_drop("m-linked", unlink, "active:missions".into(), cx);
            sidebar.commit_sidebar_drop("m-linked", window, cx);
        });
    });
    let seq = wait_actions(&mut visual, seq_before, 1, "remote Active Unlink");
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["unlinkMission"]);

    // 8. Remote split-tab picker aborts without sending move or linkMission when an updated
    //    overview moves the target split tab to Recents while the picker is open.
    let seq_before = remote_test::action_sequence(&fake).len();
    visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_link_drop(
                super::link::LinkDrop {
                    mission_node: "m-linked".into(),
                    tab_node: "tab-b-split".into(),
                    chats: vec![
                        ("chat-b2".into(), "Chat B2".into()),
                        ("chat-b3".into(), "Chat B3".into()),
                    ],
                },
                cx,
            );
            sidebar.commit_sidebar_drop("m-linked", window, cx);
        });
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(visual.debug_bounds("LINK_PICKER_CHAT chat-b3").is_some());

    // Push a remote overview where tab-b-split moved from proj-b to Recents (project: null).
    let mut moved_overview = overview_with(true);
    for tab in &mut moved_overview.tabs {
        if tab.id == "tab-b-split" {
            tab.project = None;
        }
    }
    fake.set_overview(moved_overview);
    wait_remote(
        &mut visual,
        "remote overview moves tab-b-split to Recents",
        |v| {
            sidebar.read_with(v, |s, cx| {
                s.source_nodes(cx)
                    .iter()
                    .find(|n| n.id == "tab-b-split")
                    .is_some_and(|n| n.parent_id.is_none())
            })
        },
    );

    let b3_row = visual.debug_bounds("LINK_PICKER_CHAT chat-b3").unwrap();
    visual.simulate_click(b3_row.center(), gpui::Modifiers::default());
    wait_remote(
        &mut visual,
        "remote picker closes on moved tab abort",
        |v| sidebar.read_with(v, |s, _| s.link_picker.is_none()),
    );
    assert_eq!(
        remote_test::action_sequence(&fake).len(),
        seq_before,
        "remote picker must send neither move nor linkMission when target tab moved project"
    );

    // 9. Chat middle-half reservation when `linkMission` is unavailable (real pointer drag):
    //    9a. Projects (`move`-only remote host, NO `linkMission`): dragging unlinked `m-a` onto
    //        the center of standalone chat `tab-b-split` in Beta clears target and sends NO action,
    //        while dragging onto its top quarter still moves `m-a` (`["move"]`).
    //    9b. Active PINNED (`pin`+`reorderPinned`, NO `linkMission`): dragging `m-a` onto the
    //        center of pinned chat `pinned-tab` clears target and sends NO action, while dragging
    //        onto its top quarter still pins `m-a` (`["pin", "reorderPinned"]`).
    fake.set_overview(overview_with(true));
    wait_remote(
        &mut visual,
        "restored remote overview for center reservation",
        |v| {
            sidebar.read_with(v, |s, cx| {
                s.source_nodes(cx)
                    .iter()
                    .find(|n| n.id == "tab-b-split")
                    .is_some_and(|n| n.parent_id.as_deref() == Some("proj-b"))
            })
        },
    );
    let pointer_drag = |visual: &mut VisualTestContext,
                        from: gpui::Point<gpui::Pixels>,
                        to: gpui::Point<gpui::Pixels>| {
        visual.simulate_mouse_move(from, None, none);
        visual.simulate_mouse_down(from, left, none);
        visual.simulate_mouse_move(gpui::point(from.x, from.y + px(5.)), Some(left), none);
        visual.simulate_mouse_move(to, Some(left), none);
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    };

    // 9a. Projects with `move` only (no `linkMission`).
    fake.set_features(&["move"]);
    window
        .update(&mut visual, |root, _, _| {
            root.remote_client
                .workspace()
                .unwrap()
                .front_page
                .discover()
                .unwrap();
        })
        .unwrap();
    sidebar.update(&mut visual, |sidebar, cx| {
        sidebar.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Projects),
            cx,
        );
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    let m_a_bounds = visual.debug_bounds("SIDEBAR_DRAG_ROW m-a").unwrap();
    let tab_a_bounds = visual.debug_bounds("SIDEBAR_DRAG_ROW tab-a").unwrap();
    let split_b_bounds = visual.debug_bounds("SIDEBAR_DRAG_ROW tab-b-split").unwrap();
    let seq_before = remote_test::action_sequence(&fake).len();
    pointer_drag(&mut visual, m_a_bounds.center(), split_b_bounds.center());
    assert!(
        sidebar.read_with(&visual, |s, _| {
            s.drop_marker.is_none() && s.drop_target.is_none() && s.link_drop.is_none()
        }),
        "Projects chat center must reject mission drop when linkMission is missing"
    );
    visual.simulate_mouse_up(split_b_bounds.center(), left, none);
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_eq!(
        remote_test::action_sequence(&fake).len(),
        seq_before,
        "releasing on chat center without linkMission must not fall back to move"
    );

    // Control 1: top quarter of the same chat row still accepts ordinary move for a mission.
    let split_b_top = gpui::point(split_b_bounds.center().x, split_b_bounds.top() + px(2.));
    pointer_drag(&mut visual, m_a_bounds.center(), split_b_top);
    assert_eq!(
        sidebar.read_with(&visual, |s, _| s.drop_marker.clone()),
        Some("leaf:tab-b-split:false".to_owned()),
        "top quarter of chat row keeps move marker when linkMission is missing"
    );
    visual.simulate_mouse_up(split_b_top, left, none);
    let seq = wait_actions(
        &mut visual,
        seq_before,
        1,
        "Projects top-quarter move control",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["move"]);

    // Control 2: dragging a non-mission tab onto the chat center still reorders/moves normally.
    let seq_before = remote_test::action_sequence(&fake).len();
    pointer_drag(&mut visual, tab_a_bounds.center(), split_b_bounds.center());
    assert_eq!(
        sidebar.read_with(&visual, |s, _| s.drop_marker.clone()),
        Some("leaf:tab-b-split:false".to_owned()),
        "non-mission tab drag onto chat center keeps ordinary reorder/move marker"
    );
    visual.simulate_mouse_up(split_b_bounds.center(), left, none);
    let seq = wait_actions(
        &mut visual,
        seq_before,
        1,
        "Projects non-mission center move control",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["move"]);

    // 9b. Active PINNED with `pin` + `reorderPinned` only (no `linkMission`).
    fake.set_features(&["pin", "reorderPinned"]);
    window
        .update(&mut visual, |root, _, _| {
            root.remote_client
                .workspace()
                .unwrap()
                .front_page
                .discover()
                .unwrap();
        })
        .unwrap();
    sidebar.update(&mut visual, |sidebar, cx| {
        sidebar.select_sidebar_view(
            crate::app_settings::SidebarSelection::View(crate::app_settings::PresetKind::Active),
            cx,
        );
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();

    let m_a_bounds = visual.debug_bounds("SIDEBAR_ROW active-m-a").unwrap();
    let tab_a_bounds = visual.debug_bounds("SIDEBAR_ROW active-tab-a").unwrap();
    let pinned_chat_bounds = visual
        .debug_bounds("SIDEBAR_ROW active-pinned-tab")
        .unwrap();
    let seq_before = remote_test::action_sequence(&fake).len();
    pointer_drag(
        &mut visual,
        m_a_bounds.center(),
        pinned_chat_bounds.center(),
    );
    assert!(
        sidebar.read_with(&visual, |s, _| {
            s.drop_marker.is_none() && s.drop_target.is_none() && s.link_drop.is_none()
        }),
        "Active PINNED chat center must reject mission drop when linkMission is missing"
    );
    visual.simulate_mouse_up(pinned_chat_bounds.center(), left, none);
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_eq!(
        remote_test::action_sequence(&fake).len(),
        seq_before,
        "releasing on Active PINNED chat center without linkMission must not fall back to pin"
    );

    // Control 1: top quarter of the same pinned chat row still accepts pin + reorderPinned.
    let pinned_chat_top = gpui::point(
        pinned_chat_bounds.center().x,
        pinned_chat_bounds.top() + px(2.),
    );
    pointer_drag(&mut visual, m_a_bounds.center(), pinned_chat_top);
    assert_eq!(
        sidebar.read_with(&visual, |s, _| s.drop_marker.clone()),
        Some("pinned:pinned-tab:false".to_owned()),
        "top quarter of Active PINNED chat keeps reorder/pin marker when linkMission is missing"
    );
    visual.simulate_mouse_up(pinned_chat_top, left, none);
    let seq = wait_actions(
        &mut visual,
        seq_before,
        2,
        "Active PINNED top-quarter pin control",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["pin", "reorderPinned"]);

    // Control 2: dragging a non-mission tab onto the pinned chat center still pins + reorders.
    let seq_before = remote_test::action_sequence(&fake).len();
    pointer_drag(
        &mut visual,
        tab_a_bounds.center(),
        pinned_chat_bounds.center(),
    );
    assert_eq!(
        sidebar.read_with(&visual, |s, _| s.drop_marker.clone()),
        Some("pinned:pinned-tab:false".to_owned()),
        "non-mission tab drag onto Active PINNED chat center keeps reorder/pin marker"
    );
    visual.simulate_mouse_up(pinned_chat_bounds.center(), left, none);
    let seq = wait_actions(
        &mut visual,
        seq_before,
        2,
        "Active PINNED non-mission center pin control",
    );
    let types: Vec<&str> = seq.iter().filter_map(|req| req["type"].as_str()).collect();
    assert_eq!(types, ["pin", "reorderPinned"]);
}

#[test]
fn active_drag_and_cross_project_i18n_keys_resolve_in_english_and_chinese() {
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        assert_eq!(crate::i18n::text("ui.drop_to_pin"), "Drop to pin");
        assert_eq!(
            crate::i18n::tf(
                "format.move_to_project_and_link",
                &[("project", "quill".into())]
            ),
            "Move to quill & link"
        );
        assert_eq!(
            crate::i18n::text("ui.move_to_recents_and_link"),
            "Move to Recents & link"
        );
        assert_eq!(
            crate::i18n::text("ui.project_unavailable"),
            "Project unavailable"
        );
        assert_eq!(
            crate::i18n::text("ui.target_tab_moved_or_unavailable"),
            "The target tab moved or is no longer available."
        );
    });
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        assert_eq!(crate::i18n::text("ui.drop_to_pin"), "拖放至此置顶");
        assert_eq!(
            crate::i18n::tf(
                "format.move_to_project_and_link",
                &[("project", "quill".into())]
            ),
            "移至 quill 并关联"
        );
        assert_eq!(
            crate::i18n::text("ui.move_to_recents_and_link"),
            "移至最近并关联"
        );
        assert_eq!(crate::i18n::text("ui.project_unavailable"), "项目不可用");
        assert_eq!(
            crate::i18n::text("ui.target_tab_moved_or_unavailable"),
            "目标标签页已移动或不再可用。"
        );
    });
}

#[test]
fn linked_mission_pill_style_keeps_legible_warning_and_error_contrast_across_all_themes() {
    use super::link::{linked_mission_pill_style, LinkedMissionSignal};
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    for variant in crate::theme::ThemeVariant::ALL {
        crate::theme::set_active_variant(variant);
        let expanded = linked_mission_pill_style(false, LinkedMissionSignal::NeedsYou);
        assert_eq!(
            expanded.bg,
            gpui::transparent_black(),
            "{variant:?}: expanded pill has no fill"
        );
        assert_eq!(expanded.count_weight, gpui::FontWeight::MEDIUM);

        for signal in [
            LinkedMissionSignal::NeedsYou,
            LinkedMissionSignal::Interrupted,
            LinkedMissionSignal::Failed,
        ] {
            let style = linked_mission_pill_style(true, signal);
            assert_eq!(style.count_weight, gpui::FontWeight::SEMIBOLD);
            assert!(
                style.bg.a > 0.,
                "{variant:?} {signal:?}: folded pill has fill"
            );
            let tone = match signal {
                LinkedMissionSignal::Failed => crate::theme::danger(),
                _ => crate::theme::warning(),
            };
            for base in [crate::theme::sidebar(), crate::theme::sidebar_selected()] {
                let surface = crate::theme::surface_tint(base, tone, style.bg.a);
                let ratio =
                    crate::theme::contrast_ratio(style.count_color.to_rgb(), surface.to_rgb());
                assert!(
                    ratio >= 4.7,
                    "{variant:?} {signal:?}: foreground contrast {ratio:.2} must stay legible"
                );
            }
        }
    }
}

#[test]
fn linked_mission_signal_priority_summary_and_live_updates() {
    use super::link::{group_summary_text, LinkedMissionSignal};
    let _theme = crate::theme_snapshot::ThemeGuard::new();

    // Unit-check localized summary text and action labels in English and Simplified Chinese.
    crate::i18n::testing::with_locale(crate::i18n::Locale::English, || {
        assert_eq!(crate::i18n::text("ui.expand_missions"), "Expand missions");
        assert_eq!(
            crate::i18n::text("ui.collapse_missions"),
            "Collapse missions"
        );
        assert_eq!(
            group_summary_text(
                &[
                    Some(MissionPhase::NeedsYou),
                    Some(MissionPhase::Failed),
                    Some(MissionPhase::Working),
                ],
                &[
                    LinkedMissionSignal::NeedsYou,
                    LinkedMissionSignal::Failed,
                    LinkedMissionSignal::Working,
                ],
                LinkedMissionSignal::NeedsYou,
            ),
            "3 missions · 1 needs you"
        );
        assert_eq!(
            group_summary_text(
                &[Some(MissionPhase::Settled), Some(MissionPhase::Settled)],
                &[LinkedMissionSignal::Unread, LinkedMissionSignal::Quiet],
                LinkedMissionSignal::Unread,
            ),
            "2 missions · 1 unread"
        );
        assert_eq!(
            group_summary_text(
                &[Some(MissionPhase::Settled), Some(MissionPhase::Ended)],
                &[LinkedMissionSignal::Quiet, LinkedMissionSignal::Quiet],
                LinkedMissionSignal::Quiet,
            ),
            "2 missions · 1 settled"
        );
    });
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        assert_eq!(crate::i18n::text("ui.expand_missions"), "展开任务");
        assert_eq!(crate::i18n::text("ui.collapse_missions"), "折叠任务");
        assert_eq!(
            group_summary_text(
                &[Some(MissionPhase::Settled), Some(MissionPhase::Settled)],
                &[LinkedMissionSignal::Unread, LinkedMissionSignal::Quiet],
                LinkedMissionSignal::Unread,
            ),
            "2 个任务 · 1 个未读"
        );
    });

    // Live transition across all 6 folded signals while keeping chat status independent.
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let (store, tab) = store_with_group(&mut cx, temp.path(), &[("chat", "codex")]);
    for mission in ["m1", "m2", "m3"] {
        link(&store, &mut cx, mission, Some(linked("chat")));
    }
    store.update(&mut cx, |store, cx| {
        store.session_statuses.insert(
            "chat".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity: Activity::Working,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        for m in &mut store.missions {
            m.phase = Some(match m.mission.id.as_str() {
                "m1" => MissionPhase::NeedsYou,
                "m2" => MissionPhase::Failed,
                _ => MissionPhase::Working,
            });
            m.session_statuses.clear();
        }
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(tab.clone());
        cx.notify();
    });

    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let host = cx.add_window(|_, _| ScopeRender {
        sidebar: sidebar.clone(),
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(280.), px(600.)));
    visual.simulate_mouse_move(
        gpui::point(px(270.), px(590.)),
        None,
        gpui::Modifiers::default(),
    );
    visual.run_until_parked();

    let assert_state = |visual: &mut VisualTestContext, expected: &str| {
        assert!(
            visual
                .debug_bounds(leak(format!("LINK_GROUP_PILL {tab} {expected} 3")))
                .is_some(),
            "expected folded pill {expected} 3"
        );
        assert!(
            visual.debug_bounds("STATUS_ROLLUP:Working").is_some(),
            "chat keeps its own Working spinner independently of folded mission signal {expected}"
        );
    };

    assert_state(&mut visual, "NeedsYou");

    // Resolve NeedsYou -> Failed surfaces while staying folded.
    store.update(&mut visual, |store, cx| {
        for m in &mut store.missions {
            if m.mission.id == "m1" {
                m.phase = Some(MissionPhase::Working);
            }
        }
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_state(&mut visual, "Failed");

    // Resolve Failed -> Interrupted surfaces.
    store.update(&mut visual, |store, cx| {
        for m in &mut store.missions {
            if m.mission.id == "m2" {
                m.phase = Some(MissionPhase::Interrupted);
            }
        }
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_state(&mut visual, "Interrupted");

    // Resolve Interrupted -> Working surfaces.
    store.update(&mut visual, |store, cx| {
        for m in &mut store.missions {
            if m.mission.id == "m2" {
                m.phase = Some(MissionPhase::Settled);
            }
        }
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_state(&mut visual, "Working");

    // All settled, one unread -> Unread surfaces.
    store.update(&mut visual, |store, cx| {
        for m in &mut store.missions {
            m.phase = Some(MissionPhase::Settled);
            if m.mission.id == "m3" {
                m.session_statuses = vec![(
                    "slot-3".into(),
                    AgentStatus {
                        lifecycle: Lifecycle::Running,
                        unread_since: Some(42),
                        ..Default::default()
                    },
                )];
            }
        }
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_state(&mut visual, "Unread");

    // Verify the count stays horizontally stationary between folded Unread (5 px dot
    // inside fixed 11 px leading slot) and open (11 px flag).
    let unread_count = visual
        .debug_bounds(leak(format!("LINK_GROUP_TOGGLE_COUNT {tab} 3")))
        .expect("folded Unread count bounds");
    let unread_icon = visual
        .debug_bounds(leak(format!("LINK_GROUP_TOGGLE_ICON {tab}")))
        .expect("folded Unread leading icon wrapper bounds");
    assert!(
        (unread_icon.size.width - px(11.)).abs() <= px(0.5)
            && (unread_icon.size.height - px(11.)).abs() <= px(0.5),
        "Unread leading icon wrapper must hold an 11x11 square: {unread_icon:?}"
    );
    store.update(&mut visual, |store, cx| {
        store.settings.sidebar_collapsed_link_groups.remove(&tab);
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds(leak(format!("LINK_GROUP_PILL {tab} Expanded 3")))
            .is_some(),
        "expected expanded pill"
    );
    let open_count = visual
        .debug_bounds(leak(format!("LINK_GROUP_TOGGLE_COUNT {tab} 3")))
        .expect("expanded count bounds");
    assert!(
        (unread_count.center().x - open_count.center().x).abs() <= px(0.5),
        "count center x must stay stable between folded Unread and open (unread={unread_count:?}, open={open_count:?})"
    );
    store.update(&mut visual, |store, cx| {
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(tab.clone());
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_state(&mut visual, "Unread");

    // Mark read -> Quiet surfaces.
    store.update(&mut visual, |store, cx| {
        for m in &mut store.missions {
            m.session_statuses.clear();
        }
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert_state(&mut visual, "Quiet");

    // Removing the last link removes the count button and reclaims the space.
    for mission in ["m1", "m2", "m3"] {
        link(&store, &mut visual, mission, None);
    }
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(
        visual
            .debug_bounds(leak(format!("LINK_GROUP_TOGGLE {tab}")))
            .is_none(),
        "removing the last linked mission removes the count button"
    );
}

#[test]
fn linked_mission_count_button_hit_targets_focus_selection_hover_shortcuts_and_a11y() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());
    f.link("m-b1", "chat-b");
    f.link("m-b2", "chat-b");
    f.store.update(&mut f.visual, |store, cx| {
        for m in &mut store.missions {
            if m.mission.id == "m-b1" {
                m.phase = Some(MissionPhase::NeedsYou);
            } else if m.mission.id == "m-b2" {
                m.phase = Some(MissionPhase::Working);
            }
        }
        store.session_statuses.insert(
            "chat-b".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity: Activity::Working,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cx.notify();
    });

    // Put real NativeRoot selection on tab_a and focus on a separate focus probe so
    // clicking tab_b's count button proves neither selection nor focus moves across
    // both Projects and Active.
    let tab_a = f.tab_a.clone();
    let tab_b = f.tab_b.clone();
    let test_focus = f.visual.update(|_, cx| cx.focus_handle());
    let focus_probe = test_focus.clone();
    for preset in [
        crate::app_settings::PresetKind::Projects,
        crate::app_settings::PresetKind::Active,
    ] {
        f.select_view(preset);
        f.set_pinned_section(preset, false);
        f.store.update(&mut f.visual, |store, cx| {
            store.settings.sidebar_collapsed_link_groups.clear();
            cx.notify();
        });
        f.refresh_ui();

        let tab_a_row_sel = leak(match preset {
            crate::app_settings::PresetKind::Projects => format!("SIDEBAR_ROW sidebar-tab-{tab_a}"),
            _ => format!("SIDEBAR_ROW active-{tab_a}"),
        });
        let tab_a_row = f.bounds(tab_a_row_sel);
        f.visual
            .simulate_click(tab_a_row.center(), gpui::Modifiers::default());
        f.refresh_ui();
        f.visual.update(|window, cx| {
            focus_probe.focus(window, cx);
        });
        f.refresh_ui();
        assert!(
            f.sidebar.read_with(&f.visual, |s, cx| {
                s.tab_selected(&tab_a, cx) && !s.tab_selected(&tab_b, cx)
            }),
            "{preset:?}: tab_a must be selected before clicking tab_b's count button"
        );
        assert!(
            f.visual.update(|window, _| focus_probe.is_focused(window)),
            "{preset:?}: focus probe must be focused before clicking tab_b's count button"
        );

        let toggle_sel = leak(format!("LINK_GROUP_TOGGLE {tab_b}"));
        let icon_sel = leak(format!("LINK_GROUP_TOGGLE_ICON {tab_b}"));
        let count_sel = leak(format!("LINK_GROUP_TOGGLE_COUNT {tab_b} 2"));
        let chevron_sel = leak(format!("LINK_GROUP_TOGGLE_CHEVRON {tab_b}"));
        let row_sel = leak(match preset {
            crate::app_settings::PresetKind::Projects => format!("SIDEBAR_ROW sidebar-tab-{tab_b}"),
            _ => format!("SIDEBAR_ROW active-{tab_b}"),
        });

        let toggle_expanded = f.bounds(toggle_sel);
        let count_expanded = f.bounds(count_sel);
        let near = |a: gpui::Pixels, b: gpui::Pixels| (a - b).abs() <= px(1.);
        assert!(
            near(toggle_expanded.size.width, px(48.)) && near(toggle_expanded.size.height, px(28.)),
            "{preset:?}: click target is 48x28 px: {toggle_expanded:?}"
        );

        // 1. Clicking icon, number, and chevron separately each toggle once in place
        //    without stealing focus or moving selection.
        for (part_name, part_sel, expect_collapsed) in [
            ("icon", icon_sel, true),
            ("number", count_sel, false),
            ("chevron", chevron_sel, true),
        ] {
            let part = f.bounds(part_sel);
            f.visual
                .simulate_click(part.center(), gpui::Modifiers::default());
            f.refresh_ui();
            let is_collapsed = f.store.read_with(&f.visual, |store, _| {
                store
                    .settings
                    .sidebar_collapsed_link_groups
                    .contains(&tab_b)
            });
            assert_eq!(
                is_collapsed, expect_collapsed,
                "{preset:?}: clicking {part_name} must toggle once"
            );
            assert!(
                f.visual.update(|window, _| focus_probe.is_focused(window)),
                "{preset:?}: clicking {part_name} must preserve focus"
            );
            assert!(
                f.sidebar.read_with(&f.visual, |s, cx| {
                    s.tab_selected(&tab_a, cx) && !s.tab_selected(&tab_b, cx)
                }),
                "{preset:?}: clicking {part_name} must preserve selection on tab_a"
            );
            let after_toggle = f.bounds(toggle_sel);
            let after_count = f.bounds(count_sel);
            assert!(
                near(after_toggle.left(), toggle_expanded.left()),
                "{preset:?}: clicking {part_name} keeps count button horizontal position"
            );
            assert!(
                (after_count.center().x - count_expanded.center().x).abs() <= px(0.5),
                "{preset:?}: clicking {part_name} keeps count center x stable (before={count_expanded:?}, after={after_count:?})"
            );
        }

        // 2. Hovering the count button keeps the chat's own status (no `⋯`);
        //    hovering the title exposes `⋯`.
        let toggle_bounds = f.bounds(toggle_sel);
        f.visual
            .simulate_mouse_move(toggle_bounds.center(), None, gpui::Modifiers::default());
        f.refresh_ui();
        assert!(
            f.sidebar.read_with(&f.visual, |s, _| {
                s.hovered_link_toggle.as_deref() == Some(tab_b.as_str())
                    && !s.row_shows_hover_actions(&tab_b, true)
            }),
            "{preset:?}: hovering count button suppresses row `⋯` so chat status stays visible"
        );
        let row_bounds = f.bounds(row_sel);
        let title_point = gpui::point(row_bounds.left() + px(40.), row_bounds.center().y);
        f.visual
            .simulate_mouse_move(title_point, None, gpui::Modifiers::default());
        f.refresh_ui();
        assert!(
            f.sidebar.read_with(&f.visual, |s, _| {
                s.row_shows_hover_actions(&tab_b, true)
            }),
            "{preset:?}: hovering title exposes row `⋯` menu action"
        );

        // 3. With shortcut hints shown, clicking the left edge (icon) of the count button
        //    while handle_shortcut_interaction suppresses pills on MouseDown still toggles once!
        f.sidebar.update(&mut f.visual, |sidebar, cx| {
            sidebar.set_test_shortcut_pills_shown(cx);
        });
        f.refresh_ui();
        let icon_with_pills = f.bounds(icon_sel);
        let collapsed_before = f.store.read_with(&f.visual, |store, _| {
            store
                .settings
                .sidebar_collapsed_link_groups
                .contains(&tab_b)
        });
        // Simulate real pointer timing through app_shell's capture_any_mouse_down:
        // MouseDown hides shortcut pills -> repaint shifts button right -> MouseUp arrives
        // at the original icon point.
        f.visual.simulate_mouse_down(
            icon_with_pills.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        f.refresh_ui();
        f.visual.simulate_mouse_up(
            icon_with_pills.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        f.refresh_ui();
        let collapsed_after = f.store.read_with(&f.visual, |store, _| {
            store
                .settings
                .sidebar_collapsed_link_groups
                .contains(&tab_b)
        });
        assert_ne!(
            collapsed_before, collapsed_after,
            "{preset:?}: clicking count icon while shortcut pills hide on MouseDown must still toggle once"
        );
        assert!(
            f.visual.update(|window, _| focus_probe.is_focused(window)),
            "{preset:?}: hint-suppression count click must preserve focus"
        );
        assert!(
            f.sidebar.read_with(&f.visual, |s, cx| {
                s.tab_selected(&tab_a, cx) && !s.tab_selected(&tab_b, cx)
            }),
            "{preset:?}: hint-suppression count click must preserve selection on tab_a"
        );
        // A normal click right afterward (without shortcut pills) still toggles once.
        let toggle_after = f.bounds(toggle_sel);
        f.visual
            .simulate_click(toggle_after.center(), gpui::Modifiers::default());
        f.refresh_ui();
        let collapsed_reverted = f.store.read_with(&f.visual, |store, _| {
            store
                .settings
                .sidebar_collapsed_link_groups
                .contains(&tab_b)
        });
        assert_eq!(
            collapsed_reverted, collapsed_before,
            "{preset:?}: subsequent normal click after shortcut-hide click still toggles once"
        );
        assert!(
            f.visual.update(|window, _| focus_probe.is_focused(window)),
            "{preset:?}: normal count click after shortcut-hide click must preserve focus"
        );
        assert!(
            f.sidebar.read_with(&f.visual, |s, cx| {
                s.tab_selected(&tab_a, cx) && !s.tab_selected(&tab_b, cx)
            }),
            "{preset:?}: normal count click after shortcut-hide click must preserve selection on tab_a"
        );

        // 4. AccessKit tree exposes localized action, expanded state, summary description,
        //    and Click action in both English and Simplified Chinese.
        f.store.update(&mut f.visual, |store, cx| {
            store
                .settings
                .sidebar_collapsed_link_groups
                .insert(tab_b.clone());
            cx.notify();
        });
        f.visual.simulate_accessibility_activation();
        f.refresh_ui();
        let find_button =
            |visual: &mut VisualTestContext, label: &str| -> Option<serde_json::Value> {
                let tree: serde_json::Value = serde_json::from_str(
                    &visual
                        .update(|window, _| window.debug_a11y_tree_json())
                        .expect("a11y tree"),
                )
                .unwrap();
                tree["nodes"]
                    .as_object()?
                    .values()
                    .find(|node| node["aria"]["label"].as_str() == Some(label))
                    .cloned()
            };
        let folded_node = find_button(&mut f.visual, "Expand missions")
            .expect("folded count button must appear in AccessKit tree");
        assert_eq!(folded_node["aria"]["role"].as_str(), Some("Button"));
        assert_eq!(folded_node["aria"]["expanded"].as_bool(), Some(false));
        assert_eq!(
            folded_node["aria"]["description"].as_str(),
            Some("2 missions · 1 needs you")
        );
        assert!(folded_node["aria"]["on_action"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("Click"))));

        crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
            f.sidebar.update(&mut f.visual, |_, cx| cx.notify());
            f.refresh_ui();
            let zh_node = find_button(&mut f.visual, "展开任务")
                .expect("zh-Hans folded count button must appear in AccessKit tree");
            assert_eq!(zh_node["aria"]["expanded"].as_bool(), Some(false));
            assert_eq!(
                zh_node["aria"]["description"].as_str(),
                Some("2 个任务 · 1 个需要你")
            );
        });

        // Unfold -> AccessKit label flips to Collapse missions and expanded=true.
        f.store.update(&mut f.visual, |store, cx| {
            store.settings.sidebar_collapsed_link_groups.remove(&tab_b);
            cx.notify();
        });
        f.refresh_ui();
        let open_node = find_button(&mut f.visual, "Collapse missions")
            .expect("expanded count button must update AccessKit label");
        assert_eq!(open_node["aria"]["expanded"].as_bool(), Some(true));
        assert_eq!(
            open_node["aria"]["description"].as_str(),
            Some("2 missions · 1 needs you")
        );

        // Clicking tab_b's title still opens/selects chat B (proving tab_selected tracks clicks).
        f.visual
            .simulate_click(title_point, gpui::Modifiers::default());
        f.refresh_ui();
        assert!(
            f.sidebar.read_with(&f.visual, |s, cx| {
                s.tab_selected(&tab_b, cx) && !s.tab_selected(&tab_a, cx)
            }),
            "{preset:?}: clicking tab_b's title must still activate chat B"
        );
    }
}

#[test]
fn linked_mission_narrow_layout_and_two_digit_count_across_projects_and_active() {
    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let mut f = ActiveDragFixture::new(&mut cx, temp.path());

    // Give chat-b a very long title and 12 linked missions (two-digit count!).
    let long_title = "Reconnect after long sleep across multiple remote hosts";
    {
        let core = f.store.read_with(&f.visual, |s, _| s.test_core.clone());
        let conn = core.db.get().unwrap();
        conn.execute_batch(&format!(
            "UPDATE sessions SET title = '{long_title}' WHERE id = 'chat-b'"
        ))
        .unwrap();
        for i in 1..=10 {
            let mid = format!("m-extra-{i:02}");
            let mtitle = format!("Linked run {i:02}");
            let project_id = &f.proj_b_id;
            conn.execute_batch(&format!(
                "INSERT INTO missions (id, crew_id, project_id, title, status, started_at)
                 VALUES ('{mid}', 'crew', '{project_id}', '{mtitle}', 'running', '2026-12-08T01:{i:02}:00Z');
                 INSERT INTO sessions (id, mission_id, slot_id, project_id, status, agent_runtime, agent_command, started_at)
                 VALUES ('{mid}-member', '{mid}', 'coder', '{project_id}', 'running', 'codex', 'codex', '2026-12-08T01:{i:02}:00Z')"
            ))
            .unwrap();
            runner_daemon::repo::node::ensure_mission_node(&conn, &mid, Some(project_id)).unwrap();
        }
    }
    f.link("m-b1", "chat-b");
    f.link("m-b2", "chat-b");
    for i in 1..=10 {
        f.link(&format!("m-extra-{i:02}"), "chat-b");
    }
    assert!(
        f.store.read_with(&f.visual, |store, _| {
            store
                .sessions
                .iter()
                .any(|s| s.session_id == "chat-b" && s.title.as_deref() == Some(long_title))
        }),
        "long title must be applied in store by the completed f.link refreshes"
    );
    f.store.update(&mut f.visual, |store, cx| {
        for m in &mut store.missions {
            if m.mission.id == "m-b1"
                || m.mission.id == "m-b2"
                || m.mission.id.starts_with("m-extra-")
            {
                m.mission.linked_chat = Some(linked("chat-b"));
                m.any_session_live = true;
                m.phase = Some(if m.mission.id == "m-b1" {
                    MissionPhase::NeedsYou
                } else {
                    MissionPhase::Working
                });
            }
        }
        store.session_statuses.insert(
            "chat-b".into(),
            AgentStatus {
                lifecycle: Lifecycle::Running,
                observation: AgentObservation {
                    activity: Activity::Working,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(f.tab_b.clone());
        cx.notify();
    });

    let tab_a = f.tab_a.clone();
    let tab_b = f.tab_b.clone();
    let near = |a: gpui::Pixels, b: gpui::Pixels| (a - b).abs() <= px(1.);
    for variant in [
        crate::theme::ThemeVariant::Carbon,
        crate::theme::ThemeVariant::RunnerLight,
    ] {
        crate::theme::set_active_variant(variant);
        let mut measured_sidebar_widths = Vec::new();
        for width in [crate::app_settings::SIDEBAR_MIN, 240.] {
            f.sidebar.update(&mut f.visual, |sidebar, cx| {
                sidebar.update_app_settings(cx, false, |settings| {
                    settings.sidebar_width = width;
                    true
                });
            });
            f.refresh_ui();
            let header = f.bounds("SIDEBAR_HEADER");
            assert!(
                near(header.size.width, px(width)),
                "{variant:?}: sidebar width must actually update to {width}px (header={header:?})"
            );
            measured_sidebar_widths.push(header.size.width);
            for preset in [
                crate::app_settings::PresetKind::Projects,
                crate::app_settings::PresetKind::Active,
            ] {
                f.select_view(preset);
                f.set_pinned_section(preset, false);
                f.refresh_ui();

                let row_sel = leak(match preset {
                    crate::app_settings::PresetKind::Projects => {
                        format!("SIDEBAR_ROW sidebar-tab-{tab_b}")
                    }
                    _ => format!("SIDEBAR_ROW active-{tab_b}"),
                });
                let peer_row_sel = leak(match preset {
                    crate::app_settings::PresetKind::Projects => {
                        format!("SIDEBAR_ROW sidebar-tab-{tab_a}")
                    }
                    _ => format!("SIDEBAR_ROW active-{tab_a}"),
                });
                let title_sel = leak(match preset {
                    crate::app_settings::PresetKind::Projects => {
                        format!("SIDEBAR_ITEM_TITLE:{long_title}")
                    }
                    _ => format!("ACTIVE_TITLE {tab_b}"),
                });
                let row = f.bounds(row_sel);
                let peer = f.bounds(peer_row_sel);
                let title = f.bounds(title_sel);
                let toggle = f.bounds(&format!("LINK_GROUP_TOGGLE {tab_b}"));
                let pill = f.bounds(&format!("LINK_GROUP_PILL {tab_b} NeedsYou 12"));

                assert!(
                    row.size.width <= px(width),
                    "{variant:?} {width}px {preset:?}: row must fit inside {width}px sidebar (row={row:?})"
                );
                assert!(
                    near(row.size.height, peer.size.height),
                    "{variant:?} {width}px {preset:?}: row height must match peer row without wrapping (row={row:?}, peer={peer:?})"
                );
                assert!(
                    toggle.size.width >= px(47.5) && near(toggle.size.height, px(28.)),
                    "{variant:?} {width}px {preset:?}: two-digit count target stays >=48x28 (toggle={toggle:?})"
                );
                assert!(
                    near(pill.size.height, px(20.)),
                    "{variant:?} {width}px {preset:?}: two-digit pill stays 20px tall (pill={pill:?})"
                );
                assert!(
                    title.right() <= toggle.left() + px(0.5)
                        && toggle.right() <= row.right() - px(16.),
                    "{variant:?} {width}px {preset:?}: long title truncates before count button and trailing status (title={title:?}, toggle={toggle:?}, row={row:?})"
                );
                if preset == crate::app_settings::PresetKind::Active {
                    let loc = f.bounds(&format!("ACTIVE_LOCATION {tab_b}"));
                    assert!(
                        loc.top() >= title.bottom() - px(1.) && loc.right() <= toggle.left() + px(0.5),
                        "{variant:?} {width}px Active: location stays beneath title clear of count button (loc={loc:?}, toggle={toggle:?})"
                    );
                }
            }
        }
        assert!(
            measured_sidebar_widths[1] - measured_sidebar_widths[0] >= px(19.),
            "{variant:?}: 240px sidebar must measure wider than 220px sidebar: {measured_sidebar_widths:?}"
        );
    }
}
