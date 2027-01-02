//! Role chats in Workspace and Active (#1752).

use super::active::ActiveGroup;
use super::logic::DropKind;
use super::*;
use crate::app_settings::{AppSettings, PresetKind, SidebarSelection};
use crate::surfaces::remote_client::tests as remote_test;
use crate::surfaces::remote_client::RemoteItem;
use crate::surfaces::start_chat::launcher::{RolePreselect, Step};
use gpui::{size, TestAppContext, VisualTestContext};
use runner_core::protocol::status::{
    Activity, AgentObservation, AgentStatus, HumanInteraction, Lifecycle, WaitReason,
};
use runner_core::protocol::{LinkedChat, MissionPhase};
use std::collections::HashSet;
use std::path::PathBuf;

const REMOTE_OLDER_ID: &str = "01MA1VP1H6MCZ00WBBRKGZBPBM";
const REMOTE_NEWER_ID: &str = "01MA1VP9H6MCZ00WBBRKGZBPBN";
const REMOTE_SPLIT_ROLE_ID: &str = "01MA1VPHH6MCZ00WBBRKGZBPBP";

fn leak_sel(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

fn insert_role(db: &runner_daemon::db::DbPool, id: &str, handle: &str, display_name: &str) {
    let conn = db.get().unwrap();
    conn.execute(
        "INSERT INTO roles(id, handle, display_name, runtime, command, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'codex', 'codex', '2026-12-17T00:00:00Z', '2026-12-17T00:00:00Z')",
        [id, handle, display_name],
    )
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn insert_chat_session(
    db: &runner_daemon::db::DbPool,
    id: &str,
    status: &str,
    runtime: &str,
    title: &str,
    role_id: Option<&str>,
    project_id: Option<&str>,
    cwd: Option<&str>,
) {
    let conn = db.get().unwrap();
    conn.execute(
        "INSERT INTO sessions(id, status, agent_runtime, agent_command, title, role_id, project_id, cwd)
         VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, ?7)",
        (id, status, runtime, title, role_id, project_id, cwd),
    )
    .unwrap();
}

fn create_project(
    core: &runner_daemon::AppCore,
    dir_name: &str,
    name: &str,
) -> (runner_core::protocol::project::ProjectRow, PathBuf, String) {
    let dir = core.app_data_dir.join(dir_name);
    std::fs::create_dir_all(&dir).unwrap();
    let project = runner_daemon::ops::project::project_create(
        core,
        name.into(),
        Some(dir.to_string_lossy().into_owned()),
    )
    .unwrap();
    let conn = core.db.get().unwrap();
    let node_id = runner_daemon::repo::node::list(&conn)
        .unwrap()
        .into_iter()
        .find(|n| n.ref_id.as_deref() == Some(project.id.as_str()))
        .unwrap()
        .id;
    (project, dir, node_id)
}

fn create_tab_at(
    db: &runner_daemon::db::DbPool,
    parent_id: Option<&str>,
    tab_name: &str,
    session_ids: &[&str],
    position: i64,
    created_at: &str,
    last_viewed_at: Option<&str>,
) -> runner_core::protocol::node::NodeRow {
    let conn = db.get().unwrap();
    let mut layout = PaneLayout::single(Some(session_ids[0]), &[session_ids[0].to_owned()]);
    if session_ids.len() > 1 {
        let second = layout
            .split("p1", runner_core::pane_layout::SplitOrientation::Row)
            .unwrap();
        layout.assign_session(&second, session_ids[1]).unwrap();
    }
    let row = runner_daemon::repo::node::create_tab(
        &conn,
        parent_id,
        tab_name,
        position,
        &layout.serialize().unwrap(),
    )
    .unwrap();
    layout.id = row.id.clone();
    conn.execute(
        "UPDATE nodes SET layout = ?2, created_at = ?3, last_viewed_at = ?4 WHERE id = ?1",
        (
            &row.id,
            layout.serialize().unwrap(),
            created_at,
            last_viewed_at,
        ),
    )
    .unwrap();
    runner_daemon::repo::node::get(&conn, &row.id)
        .unwrap()
        .unwrap()
}

fn insert_mission(
    db: &runner_daemon::db::DbPool,
    id: &str,
    title: &str,
    started_at: &str,
    project_id: Option<&str>,
    linked_session_id: Option<&str>,
) -> runner_core::protocol::node::NodeRow {
    let conn = db.get().unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO crews (id, name, created_at, updated_at)
         VALUES ('crew', 'Crew', '2026-12-17T00:00:00Z', '2026-12-17T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO missions (id, crew_id, title, status, started_at, project_id, linked_session_id)
         VALUES (?1, 'crew', ?2, 'running', ?3, ?4, ?5)",
        (id, title, started_at, project_id, linked_session_id),
    )
    .unwrap();
    runner_daemon::repo::node::ensure_mission_node(&conn, id, project_id).unwrap()
}

fn set_pinned(db: &runner_daemon::db::DbPool, node_id: &str, pinned: bool) {
    let conn = db.get().unwrap();
    runner_daemon::repo::node::set_pinned(&conn, node_id, pinned).unwrap();
}

fn running_status(activity: Activity) -> AgentStatus {
    AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            activity,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn approval_status(id: &str) -> AgentStatus {
    AgentStatus {
        lifecycle: Lifecycle::Running,
        observation: AgentObservation {
            interactions: vec![HumanInteraction {
                id: id.into(),
                reason: WaitReason::Approval,
                owners: Vec::new(),
                since: 1,
            }],
            ..Default::default()
        },
        ..Default::default()
    }
}

fn wait_until(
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

fn open_shell_harness(width: f32, height: f32) -> crate::surfaces::start_chat::tests::ModalHarness {
    let mut harness = crate::surfaces::start_chat::tests::modal_harness(
        width,
        height,
        Vec::new(),
        Vec::new(),
        crate::surfaces::start_chat::ChatMode::Runtime,
    );
    harness.visual.update(|window, _| window.activate_window());
    harness.act(|root, _, cx| {
        root.start_chat_modal = None;
        // Roles-grouping tests explicitly opt into Active's Roles section (off by default).
        root.app_store.update(cx, |store, cx| {
            store
                .settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .roles_section = true;
            cx.notify();
        });
        cx.notify();
    });
    harness
}

fn refresh_and_wait_store(
    harness: &mut crate::surfaces::start_chat::tests::ModalHarness,
    what: &str,
    mut ready: impl FnMut(&AppStore) -> bool,
) {
    let store = harness.read_root(|root, _| root.app_store.clone());
    harness.act(|root, _, cx| {
        root.app_store.update(cx, |store, cx| {
            store.refresh_roles_inner();
            store.refresh(StoreRefreshKind::All, cx);
        });
    });
    wait_until(&mut harness.visual, what, |v| {
        store.read_with(v, |store, _| ready(store))
    });
    harness.act(|root, _, cx| {
        root.reload_tabs(cx).unwrap();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
}

fn pointer_begin(visual: &mut VisualTestContext, from: gpui::Point<gpui::Pixels>) {
    let none = gpui::Modifiers::default();
    let left = gpui::MouseButton::Left;
    visual.simulate_mouse_move(from, None, none);
    visual.simulate_mouse_down(from, left, none);
    visual.simulate_mouse_move(gpui::point(from.x, from.y + px(5.)), Some(left), none);
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
}

fn pointer_drop(visual: &mut VisualTestContext, to: gpui::Point<gpui::Pixels>) {
    let none = gpui::Modifiers::default();
    let left = gpui::MouseButton::Left;
    visual.simulate_mouse_move(to, Some(left), none);
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    visual.simulate_mouse_up(to, left, none);
    visual.run_until_parked();
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
}

struct ProjectionFixture {
    harness: crate::surfaces::start_chat::tests::ModalHarness,
    store: Entity<AppStore>,
    sidebar: Entity<Sidebar>,
    proj_a_id: String,
    proj_b_id: String,
    proj_a_node: String,
    tab_alpha_new: String,
    tab_alpha_old: String,
    tab_pinned_only: String,
    tab_zebra: String,
    tab_plain: String,
    tab_split: String,
    tab_term: String,
    m_role_node: String,
    m_standalone_node: String,
    m_orphan_node: String,
}

impl ProjectionFixture {
    fn new() -> Self {
        let mut harness = open_shell_harness(1100., 960.);
        let (core, store, sidebar) = harness.read_root(|root, cx| {
            (
                root.app_store.read(cx).test_core.clone(),
                root.app_store.clone(),
                root.sidebar.clone(),
            )
        });
        let (proj_a, proj_a_dir, proj_a_node) = create_project(&core, "alpha-repo", "Alpha Repo");
        let (proj_b, proj_b_dir, proj_b_node) = create_project(&core, "beta-repo", "Beta Repo");

        // Roles whose display names deliberately sort OPPOSITE to their handles:
        // handle order must be: `alpha` ("Zeta Name") < `pinned-only` ("Middle") < `zebra` ("Aaron Name").
        insert_role(&core.db, "r-alpha", "alpha", "Zeta Name");
        insert_role(&core.db, "r-pinned", "pinned-only", "Middle");
        insert_role(&core.db, "r-zebra", "zebra", "Aaron Name");

        let a_dir = proj_a_dir.to_str().unwrap();
        let b_dir = proj_b_dir.to_str().unwrap();
        insert_chat_session(
            &core.db,
            "s-alpha-old",
            "running",
            "codex",
            "Alpha old",
            Some("r-alpha"),
            Some(&proj_a.id),
            Some(a_dir),
        );
        insert_chat_session(
            &core.db,
            "s-alpha-new",
            "stopped",
            "codex",
            "Alpha new stopped",
            Some("r-alpha"),
            Some(&proj_a.id),
            Some(a_dir),
        );
        insert_chat_session(
            &core.db,
            "s-pinned-only",
            "running",
            "codex",
            "Pinned role chat",
            Some("r-pinned"),
            Some(&proj_a.id),
            Some(a_dir),
        );
        insert_chat_session(
            &core.db,
            "s-zebra",
            "running",
            "codex",
            "Zebra chat",
            Some("r-zebra"),
            Some(&proj_b.id),
            Some(b_dir),
        );
        insert_chat_session(
            &core.db,
            "s-plain",
            "running",
            "codex",
            "Plain chat",
            None,
            Some(&proj_b.id),
            Some(b_dir),
        );
        insert_chat_session(
            &core.db,
            "s-split-role",
            "running",
            "codex",
            "Split role pane",
            Some("r-alpha"),
            Some(&proj_b.id),
            Some(b_dir),
        );
        insert_chat_session(
            &core.db,
            "s-split-plain",
            "running",
            "codex",
            "Split plain pane",
            None,
            Some(&proj_b.id),
            Some(b_dir),
        );
        insert_chat_session(
            &core.db, "s-term", "running", "shell", "zsh", None, None, None,
        );
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO sessions(id, status, agent_runtime, agent_command, title, archived_at)
                 VALUES ('s-archived', 'stopped', 'codex', 'codex', 'Old chat', '2026-12-16T00:00:00Z')",
                [],
            )
            .unwrap();
        }

        // Give newer alpha chat an EARLIER node position than older alpha chat to verify
        // role chats sort by creation oldest-first, NOT by project position.
        let tab_alpha_new = create_tab_at(
            &core.db,
            Some(&proj_a_node),
            "Alpha new stopped",
            &["s-alpha-new"],
            0,
            "2026-12-17T02:00:00Z",
            None,
        );
        let tab_alpha_old = create_tab_at(
            &core.db,
            Some(&proj_a_node),
            "Alpha old",
            &["s-alpha-old"],
            1,
            "2026-12-17T01:00:00Z",
            None,
        );
        let tab_pinned_only = create_tab_at(
            &core.db,
            Some(&proj_a_node),
            "Pinned role chat",
            &["s-pinned-only"],
            2,
            "2026-12-17T00:30:00Z",
            None,
        );
        set_pinned(&core.db, &tab_pinned_only.id, true);

        let tab_zebra = create_tab_at(
            &core.db,
            Some(&proj_b_node),
            "Zebra chat",
            &["s-zebra"],
            0,
            "2026-12-17T03:00:00Z",
            None,
        );
        let tab_plain = create_tab_at(
            &core.db,
            Some(&proj_b_node),
            "Plain chat",
            &["s-plain"],
            1,
            "2026-12-17T04:00:00Z",
            None,
        );
        let tab_split = create_tab_at(
            &core.db,
            Some(&proj_b_node),
            "Split tab",
            &["s-split-role", "s-split-plain"],
            2,
            "2026-12-17T05:00:00Z",
            None,
        );
        let tab_term = create_tab_at(
            &core.db,
            None,
            "zsh",
            &["s-term"],
            0,
            "2026-12-17T06:00:00Z",
            None,
        );

        let m_role_node = insert_mission(
            &core.db,
            "m-role-linked",
            "Verify zebra",
            "2026-12-17T03:05:00Z",
            Some(&proj_b.id),
            Some("s-zebra"),
        );
        let m_standalone_node = insert_mission(
            &core.db,
            "m-standalone",
            "Standalone run",
            "2026-12-17T07:00:00Z",
            Some(&proj_b.id),
            None,
        );
        let m_orphan_node = insert_mission(
            &core.db,
            "m-orphan",
            "Orphan run",
            "2026-12-17T08:00:00Z",
            None,
            Some("s-archived"),
        );
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "UPDATE nodes SET created_at = '2026-12-17T03:05:00Z' WHERE id = ?1",
                [&m_role_node.id],
            )
            .unwrap();
            conn.execute(
                "UPDATE nodes SET created_at = '2026-12-17T07:00:00Z', position = 3 WHERE id = ?1",
                [&m_standalone_node.id],
            )
            .unwrap();
            conn.execute(
                "UPDATE nodes SET created_at = '2026-12-17T08:00:00Z', position = 1 WHERE id = ?1",
                [&m_orphan_node.id],
            )
            .unwrap();
        }

        refresh_and_wait_store(&mut harness, "seeded store refresh", |s| {
            s.roles.len() >= 3
                && s.sessions.len() >= 8
                && s.missions.len() >= 3
                && s.nodes.len() >= 12
        });

        store.update(&mut harness.visual, |store, cx| {
            let working = running_status(Activity::Working);
            let idle = running_status(Activity::Idle);
            for id in [
                "s-alpha-old",
                "s-pinned-only",
                "s-zebra",
                "s-plain",
                "s-split-role",
                "s-split-plain",
                "s-term",
            ] {
                store.session_statuses.insert(id.into(), idle.clone());
            }
            store
                .session_statuses
                .insert("s-alpha-new".into(), AgentStatus::default());
            for summary in &mut store.missions {
                summary.any_session_live = true;
                summary.phase = Some(MissionPhase::Working);
                if summary.mission.id == "m-role-linked" {
                    summary.mission.linked_chat = Some(LinkedChat {
                        session_id: "s-zebra".into(),
                        title: "Zebra chat".into(),
                        archived: false,
                        reports: true,
                    });
                    summary.session_statuses = vec![("mr-slot".into(), working.clone())];
                } else if summary.mission.id == "m-orphan" {
                    summary.mission.linked_chat = Some(LinkedChat {
                        session_id: "s-archived".into(),
                        title: "Old chat".into(),
                        archived: true,
                        reports: true,
                    });
                    summary.session_statuses = vec![("mo-slot".into(), idle.clone())];
                } else {
                    summary.session_statuses = vec![("ms-slot".into(), idle.clone())];
                }
            }
            store.revisions.sessions += 1;
            store.revisions.missions += 1;
            store.revisions.roles += 1;
            cx.notify();
        });

        Self {
            harness,
            store,
            sidebar,
            proj_a_id: proj_a.id,
            proj_b_id: proj_b.id,
            proj_a_node,
            tab_alpha_new: tab_alpha_new.id,
            tab_alpha_old: tab_alpha_old.id,
            tab_pinned_only: tab_pinned_only.id,
            tab_zebra: tab_zebra.id,
            tab_plain: tab_plain.id,
            tab_split: tab_split.id,
            tab_term: tab_term.id,
            m_role_node: m_role_node.id,
            m_standalone_node: m_standalone_node.id,
            m_orphan_node: m_orphan_node.id,
        }
    }

    fn tabs(&self) -> TabSet {
        self.store.read_with(&self.harness.visual, |store, _| {
            TabSet::from_rows(&store.nodes)
        })
    }
}

#[test]
fn projects_projection_restores_ordinary_projects_and_role_chat_pins_without_roles() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    let mut ws_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Projects)
    });
    assert!(!ws_view.roles_section);
    assert!(!ws_view.shows_roles_section());

    // Even if an older in-memory Projects view had `roles_section = true`, Projects ignores it.
    ws_view.roles_section = true;
    assert!(!ws_view.shows_roles_section());

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        let proj = sidebar.resolved_workspace_projection_for_tabs(&tabs, &ws_view, cx);

        assert_eq!(proj.pinned.len(), 1);
        assert_eq!(proj.pinned[0].head.node().id, f.tab_pinned_only);

        let group_a = proj
            .projects
            .iter()
            .find(|p| p.project.id == f.proj_a_id)
            .unwrap();
        let a_ids: Vec<&str> = group_a
            .items
            .iter()
            .map(|i| i.head.node().id.as_str())
            .collect();
        assert_eq!(
            a_ids,
            vec![f.tab_alpha_new.as_str(), f.tab_alpha_old.as_str()],
            "Projects lists unpinned role chats in normal project position order"
        );

        let group_b = proj
            .projects
            .iter()
            .find(|p| p.project.id == f.proj_b_id)
            .unwrap();
        let b_ids: Vec<&str> = group_b
            .items
            .iter()
            .map(|i| i.head.node().id.as_str())
            .collect();
        assert_eq!(
            b_ids,
            vec![
                f.tab_zebra.as_str(),
                f.tab_plain.as_str(),
                f.tab_split.as_str(),
                f.m_standalone_node.as_str()
            ]
        );
        assert_eq!(group_b.items[0].missions.len(), 1);
        assert_eq!(group_b.items[0].missions[0].node().id, f.m_role_node);

        let recents_ids: Vec<&str> = proj
            .recents
            .iter()
            .map(|i| i.head.node().id.as_str())
            .collect();
        assert_eq!(
            recents_ids,
            vec![f.tab_term.as_str(), f.m_orphan_node.as_str()]
        );

        let mut seen = Vec::new();
        for item in &proj.pinned {
            seen.push(item.head.node().id.as_str());
        }
        for p in &proj.projects {
            for item in &p.items {
                seen.push(item.head.node().id.as_str());
            }
        }
        for item in &proj.recents {
            seen.push(item.head.node().id.as_str());
        }
        let unique: HashSet<&str> = seen.iter().copied().collect();
        assert_eq!(seen.len(), unique.len(), "no duplicate rows in Projects");
        assert_eq!(seen.len(), 9);

        sidebar.refresh_shortcut_rows(&tabs, cx);
        let shortcuts: Vec<&str> = sidebar
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.as_str())
            .collect();
        assert_eq!(
            shortcuts,
            vec![
                f.tab_pinned_only.as_str(),
                f.tab_alpha_new.as_str(),
                f.tab_alpha_old.as_str(),
                f.tab_zebra.as_str(),
                f.m_role_node.as_str(),
                f.tab_plain.as_str(),
                f.tab_split.as_str(),
                f.m_standalone_node.as_str(),
                f.tab_term.as_str(),
            ]
        );

        let SidebarPreviewData::Projects {
            pinned,
            projects,
            recents,
        } = sidebar
            .preview_for_tabs(&tabs, &ws_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Projects preview");
        };
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].icon.role_avatar_seed(), Some("pinned-only"));
        assert!(pinned[0].pinned);
        let preview_a = projects
            .iter()
            .find(|(id, _, _)| *id == f.proj_a_node)
            .unwrap();
        assert_eq!(preview_a.2.len(), 2);
        assert!(preview_a
            .2
            .iter()
            .all(|row| row.icon.role_avatar_seed() == Some("alpha")));
        let preview_b = projects
            .iter()
            .find(|(_, title, _)| title == "Beta Repo")
            .unwrap();
        assert_eq!(preview_b.2[0].icon.role_avatar_seed(), Some("zebra"));
        assert_eq!(preview_b.2[0].missions.len(), 1);
        assert_eq!(recents.len(), 2);
    });

    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    for selector in [
        "WORKSPACE_ROLES_SECTION",
        "SIDEBAR_NEW_ROLE_CHAT",
        "SIDEBAR_ROLE:r-alpha",
        "SIDEBAR_ROLE:r-pinned",
        "SIDEBAR_ROLE:r-zebra",
        leak_sel(format!("SIDEBAR_PROJECT_UNDER_ROLES:{}", f.proj_a_node)),
    ] {
        assert!(
            f.harness.visual.debug_bounds(selector).is_none(),
            "Projects must not render {selector}"
        );
    }
    assert!(
        f.harness
            .visual
            .debug_bounds("CHAT_ROLE_AVATAR:pinned-only")
            .is_some()
            && f.harness
                .visual
                .debug_bounds("CHAT_ROLE_AVATAR:alpha")
                .is_some()
            && f.harness
                .visual
                .debug_bounds("CHAT_ROLE_AVATAR:zebra")
                .is_some(),
        "Projects renders role avatars on pinned and unpinned role chats"
    );
}

#[test]
fn active_projection_shares_role_grouping_counts_shortcuts_and_settings_preview() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    let active_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });
    assert!(active_view.shows_roles_section());

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);

        assert!(
            proj.pinned.is_empty(),
            "individually pinned role chat stays in its role group in Active, not duplicated in PINNED"
        );

        let handles: Vec<&str> = proj
            .roles
            .iter()
            .map(|g| g.identity.handle.as_str())
            .collect();
        assert_eq!(handles, vec!["alpha", "pinned-only", "zebra"]);
        assert_eq!(proj.roles[0].identity.label, "Zeta Name");
        assert_eq!(proj.roles[2].identity.label, "Aaron Name");
        assert_eq!(proj.roles[0].visible_items.len(), 2);
        assert_eq!(proj.roles[0].chat_count, 2);
        assert_eq!(
            proj.roles[0].visible_items[0].head.source.node().id,
            f.tab_alpha_old
        );
        assert_eq!(
            proj.roles[0].visible_items[1].head.source.node().id,
            f.tab_split
        );
        assert_eq!(proj.roles[1].visible_items.len(), 1);
        assert_eq!(proj.roles[1].chat_count, 1);
        assert_eq!(
            proj.roles[1].visible_items[0].head.source.node().id,
            f.tab_pinned_only
        );
        assert_eq!(
            proj.roles[1].target,
            (f.tab_pinned_only.clone(), "s-pinned-only".into())
        );
        assert_eq!(proj.roles[2].visible_items.len(), 1);
        assert_eq!(proj.roles[2].chat_count, 1);
        assert_eq!(proj.roles[2].visible_items[0].missions.len(), 1);
        assert_eq!(
            proj.roles[2].visible_items[0].missions[0].source.node().id,
            f.m_role_node
        );

        let session_ids: Vec<&str> = proj
            .sessions
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            session_ids,
            vec![f.tab_plain.as_str(), f.tab_term.as_str()]
        );
        let mission_ids: Vec<&str> = proj
            .missions
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            mission_ids,
            vec![f.m_standalone_node.as_str(), f.m_orphan_node.as_str()]
        );

        sidebar.refresh_shortcut_rows(&tabs, cx);
        let shortcuts: Vec<&str> = sidebar
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.as_str())
            .collect();
        assert_eq!(
            shortcuts,
            vec![
                f.tab_alpha_old.as_str(),
                f.tab_split.as_str(),
                f.tab_pinned_only.as_str(),
                f.tab_zebra.as_str(),
                f.m_role_node.as_str(),
                f.tab_plain.as_str(),
                f.tab_term.as_str(),
                f.m_standalone_node.as_str(),
                f.m_orphan_node.as_str(),
            ]
        );

        let SidebarPreviewData::Active {
            pinned,
            roles,
            sessions,
            missions,
            ..
        } = sidebar
            .preview_for_tabs(&tabs, &active_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Active preview");
        };
        assert!(pinned.is_empty());
        assert_eq!(roles.len(), 3);
        assert_eq!(roles[0].visible_rows.len(), 2);
        assert_eq!(roles[0].chat_count, 2);
        assert_eq!(roles[1].visible_rows.len(), 1);
        assert_eq!(roles[1].chat_count, 1);
        assert!(
            !roles[1].visible_rows[0].pinned,
            "Active preview suppresses individual pin indicator on grouped role chat"
        );
        assert_eq!(roles[0].visible_rows[0].icon.asset_path(), "openai.svg");
        assert_eq!(roles[0].visible_rows[1].icon.asset_path(), "columns-2.svg");
        assert_eq!(sessions.len(), 2);
        assert_eq!(missions.len(), 2);
    });

    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness
            .visual
            .debug_bounds("ACTIVE_SECTION pinned")
            .is_none()
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_NEW_ROLE_CHAT")
                .is_none()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!(
                    "SIDEBAR_PIN active-{}",
                    f.tab_pinned_only
                )))
                .is_none(),
        "Active omits ROLES section +, standalone PINNED row, and pin icon for grouped role chat"
    );
    let alpha_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-alpha")
        .expect("r-alpha role header rendered");
    let alpha_toggle = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_TOGGLE:r-alpha")
        .expect("r-alpha role toggle rendered");
    let alpha_avatar = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_AVATAR:r-alpha")
        .expect("r-alpha role avatar rendered");
    let alpha_name_at_rest = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-alpha")
        .expect("r-alpha role name rendered");
    let alpha_count_at_rest = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_COUNT:r-alpha")
        .expect("r-alpha role count rendered");
    assert!(
        alpha_name_at_rest.size.width > px(0.)
            && alpha_count_at_rest.top() >= alpha_name_at_rest.bottom(),
        "Option C renders role name above matching chat count at rest"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-alpha:2 chats")
            .is_some()
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-zebra:1 chat")
                .is_some(),
        "role headers show localized matching direct chat counts excluding linked missions"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_ADD:r-alpha")
            .is_none()
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PIN:r-alpha")
                .is_none(),
        "role header hides + at rest and omits Pin role everywhere"
    );
    f.harness
        .visual
        .simulate_mouse_move(alpha_header.center(), None, gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let alpha_add = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-alpha")
        .expect("hovering r-alpha reveals +");
    let alpha_name = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-alpha")
        .expect("r-alpha role name rendered on hover");
    let alpha_count = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_COUNT:r-alpha")
        .expect("r-alpha role count rendered on hover");
    let pinned_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-pinned")
        .expect("r-pinned role header rendered");
    let pinned_avatar = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_AVATAR:r-pinned")
        .expect("r-pinned role avatar rendered");
    let pinned_name = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-pinned")
        .expect("r-pinned role name rendered");
    let zebra_avatar = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_AVATAR:r-zebra")
        .expect("r-zebra role avatar rendered");
    assert!(
        (f32::from(alpha_header.size.height) - 44.).abs() < 0.5,
        "Option C role header must be 44 px tall at default scale (got {alpha_header:?})"
    );
    assert!(
        (f32::from(pinned_header.size.height) - 44.).abs() < 0.5,
        "role header with hidden-pinned chat must also be 44 px tall (got {pinned_header:?})"
    );
    assert!(
        (f32::from(alpha_avatar.size.width) - 16.).abs() < 0.5
            && (f32::from(alpha_avatar.size.height) - 16.).abs() < 0.5,
        "role avatar must be 16x16 px (got {alpha_avatar:?})"
    );
    assert!(
        alpha_toggle.right() <= alpha_avatar.left(),
        "role chevron must sit left of its avatar (toggle={alpha_toggle:?}, avatar={alpha_avatar:?})"
    );
    let chat_icon = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_MARK active-{}", f.tab_alpha_old)))
        .expect("role chat icon rendered");
    let chat_title = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("ACTIVE_TITLE {}", f.tab_alpha_old)))
        .expect("role chat title rendered");
    assert_eq!(
        alpha_name.left() - alpha_avatar.right(),
        chat_title.left() - chat_icon.right(),
        "full-width role and session rows must use the same icon-to-text gap"
    );
    assert_eq!(alpha_count.left(), alpha_name.left());
    assert!(
        alpha_avatar.right() <= alpha_name.left()
            && alpha_name.bottom() <= alpha_count.top()
            && alpha_name.right() <= alpha_add.left()
            && alpha_count.right() <= alpha_add.left(),
        "role header order must be chevron, avatar, two-line name/count, hover +"
    );
    assert!(
        pinned_avatar.right() <= pinned_name.left() && pinned_name.right() <= pinned_header.right()
    );
    assert!(
        alpha_add.right() <= alpha_header.right(),
        "hover + stays inside the right edge of the role header (add={alpha_add:?}, header={alpha_header:?})"
    );
    assert!(
        (alpha_avatar.left() - pinned_avatar.left()).abs() < px(0.5)
            && (alpha_avatar.left() - zebra_avatar.left()).abs() < px(0.5),
        "avatars of all expanded roles must align horizontally (alpha={alpha_avatar:?}, pinned={pinned_avatar:?}, zebra={zebra_avatar:?})"
    );

    let long_name = "Principal Distributed Systems Architecture Reviewer";
    let core = f
        .store
        .read_with(&f.harness.visual, |s, _| s.test_core.clone());
    core.db
        .get()
        .unwrap()
        .execute(
            "UPDATE roles SET display_name = ?1 WHERE id IN ('r-alpha', 'r-pinned')",
            [long_name],
        )
        .unwrap();
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, |settings| {
            settings.sidebar_width = 220.0;
            true
        });
    });
    refresh_and_wait_store(&mut f.harness, "long role name loaded", |s| {
        s.roles
            .iter()
            .any(|r| r.id == "r-alpha" && r.display_name == long_name)
    });
    let narrow_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-alpha")
        .expect("r-alpha header at 220px");
    f.harness
        .visual
        .simulate_mouse_move(narrow_header.center(), None, gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let narrow_toggle = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_TOGGLE:r-alpha")
        .expect("r-alpha toggle at 220px");
    let narrow_avatar = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_AVATAR:r-alpha")
        .expect("r-alpha avatar at 220px");
    let narrow_name = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-alpha")
        .expect("r-alpha name at 220px");
    let narrow_add = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-alpha")
        .expect("r-alpha add at 220px");
    assert!(
        narrow_header.size.width <= px(220.0)
            && narrow_toggle.right() <= narrow_avatar.left()
            && narrow_avatar.right() <= narrow_name.left()
            && narrow_name.right() <= narrow_add.left()
            && narrow_add.right() <= narrow_header.right(),
        "long role name must truncate within 220px while keeping hover + intact (header={narrow_header:?}, toggle={narrow_toggle:?}, avatar={narrow_avatar:?}, name={narrow_name:?}, add={narrow_add:?})"
    );

    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .session_statuses
            .get_mut("s-alpha-old")
            .unwrap()
            .unread_since = Some(10);
        store.revisions.sessions += 1;
        cx.notify();
    });
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.toggle_role("r-alpha", cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let folded_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-alpha")
        .expect("folded r-alpha header");
    f.harness
        .visual
        .simulate_mouse_move(folded_header.center(), None, gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let folded_name = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-alpha")
        .expect("folded r-alpha name");
    let folded_attention = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-alpha")
        .expect("folded r-alpha attention");
    let folded_add = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-alpha")
        .expect("folded r-alpha add");
    assert!(
        folded_name.right() <= folded_attention.left()
            && folded_attention.size.width > px(0.0)
            && folded_attention.right() <= folded_add.left()
            && folded_add.right() <= folded_header.right(),
        "folded role with attention at 220px keeps attention and + readable inside the header (name={folded_name:?}, attn={folded_attention:?}, add={folded_add:?}, header={folded_header:?})"
    );
}

#[test]
fn pinned_disabled_and_restrictive_status_filter_preserve_errors_and_approvals() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    let ws_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Projects)
    });
    let active_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });

    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .session_statuses
            .get_mut("s-alpha-new")
            .unwrap()
            .error_since = Some(10);
        if let Some(m) = store
            .missions
            .iter_mut()
            .find(|m| m.mission.id == "m-role-linked")
        {
            m.phase = Some(MissionPhase::NeedsYou);
            m.pending_ask_count = 1;
            m.session_statuses = vec![("mr-slot".into(), approval_status("ask-1"))];
        }
        store
            .sessions
            .iter_mut()
            .find(|s| s.session_id == "s-zebra")
            .unwrap()
            .status = SessionStatus::Stopped;
        store.session_statuses.get_mut("s-zebra").unwrap().lifecycle = Lifecycle::Stopped;
        store
            .sessions
            .iter_mut()
            .find(|s| s.session_id == "s-pinned-only")
            .unwrap()
            .status = SessionStatus::Stopped;
        store
            .session_statuses
            .get_mut("s-pinned-only")
            .unwrap()
            .lifecycle = Lifecycle::Stopped;
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        cx.notify();
    });

    let mut restrictive_view = active_view.clone();
    restrictive_view.pinned_section = false;
    restrictive_view.statuses.running = false;
    restrictive_view.statuses.attention = false;
    restrictive_view.statuses.stopped = false;

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &restrictive_view, cx);
        assert!(proj.pinned.is_empty());
        let handles: Vec<&str> = proj
            .roles
            .iter()
            .map(|g| g.identity.handle.as_str())
            .collect();
        assert_eq!(handles, vec!["alpha", "zebra"]);
        assert_eq!(
            proj.roles[0].visible_items[0].head.source.node().id,
            f.tab_alpha_new
        );
        assert_eq!(
            proj.roles[1].visible_items[0].head.source.node().id,
            f.tab_zebra
        );
        assert_eq!(proj.roles[1].visible_items[0].missions.len(), 1);

        // Even with Active Pinned section ON and Stopped OFF, a stopped role chat with a hidden
        // individual pin is NOT forced visible.
        let default_active_proj =
            sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);
        assert!(
            default_active_proj.pinned.is_empty()
                && !default_active_proj
                    .roles
                    .iter()
                    .any(|g| g.identity.handle == "pinned-only"),
            "hidden individual pin must not force a stopped grouped role chat visible in Active"
        );

        let mut unpinned_section_ws = ws_view;
        unpinned_section_ws.pinned_section = false;
        let ws_proj =
            sidebar.resolved_workspace_projection_for_tabs(&tabs, &unpinned_section_ws, cx);
        assert!(ws_proj.pinned.is_empty());
        let proj_a = ws_proj
            .projects
            .iter()
            .find(|p| p.project.id == f.proj_a_id)
            .unwrap();
        assert_eq!(
            proj_a.items[0].head.node().id,
            f.tab_pinned_only,
            "with Projects Pinned section off, pinned role chat falls back into its project first"
        );
    });
}

#[test]
fn disabling_roles_restores_project_and_session_rows_with_links_pins_and_shortcuts() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .roles_section = false;
            settings.sidebar_collapsed_roles.insert("r-zebra".into());
            settings.sidebar_pinned_roles = vec!["r-zebra".into()];
            true
        });
        let view = sidebar.active_session_view(cx);
        assert!(!sidebar.is_grouped_role_chat(&f.tab_zebra, cx));
        let active = sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx);
        assert!(active.roles.is_empty());
        assert_eq!(active.pinned.len(), 1);
        assert_eq!(active.pinned[0].head.source.node().id, f.tab_pinned_only);
        assert!(sidebar
            .active_section_drop(&f.tab_pinned_only, ActiveGroup::Sessions, cx)
            .is_some());
        assert!(!active
            .sessions
            .iter()
            .any(|item| item.head.source.node().id == f.tab_alpha_new));
        let zebra = active
            .sessions
            .iter()
            .find(|item| item.head.source.node().id == f.tab_zebra)
            .unwrap();
        assert_eq!(zebra.missions[0].source.node().id, f.m_role_node);
        sidebar.refresh_shortcut_rows(&tabs, cx);
        for id in [
            &f.tab_pinned_only,
            &f.tab_alpha_old,
            &f.tab_zebra,
            &f.m_role_node,
        ] {
            assert_eq!(
                sidebar
                    .numbered_shortcut_rows
                    .iter()
                    .filter(|r| &r.node_id == id)
                    .count(),
                1
            );
        }
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    for selector in [
        "WORKSPACE_ROLES_SECTION",
        "ACTIVE_SECTION roles",
        "SIDEBAR_ROLE:r-zebra",
    ] {
        assert!(f.harness.visual.debug_bounds(selector).is_none());
    }
    assert!(
        f.harness
            .visual
            .debug_bounds("ACTIVE_SECTION pinned")
            .is_some()
            && f.harness
                .visual
                .debug_bounds("CHAT_ROLE_AVATAR:pinned-only")
                .is_some(),
        "Active with Roles off restores saved individual role-chat pin into PINNED with role avatar"
    );

    // Turning Roles back on in Active ignores legacy sidebar_pinned_roles (leaving r-zebra in
    // ROLES without wiping the stored preference) and hides individual role-chat pins again.
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .roles_section = true;
            true
        });
        let view = sidebar.active_session_view(cx);
        let active = sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx);
        assert!(active.pinned.is_empty());
        assert!(
            active.roles.iter().any(|g| g.identity.key == "r-zebra"),
            "legacy saved role pin must keep r-zebra in ROLES"
        );
        assert_eq!(
            sidebar.settings(cx).sidebar_pinned_roles,
            vec!["r-zebra".to_owned()],
            "legacy sidebar_pinned_roles is preserved non-destructively"
        );
    });
}

#[test]
fn single_chat_chevron_moves_selection_for_grouped_roles_in_active() {
    let mut f = ProjectionFixture::new();
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    let click = |visual: &mut VisualTestContext, selector| {
        let bounds = visual.debug_bounds(selector).unwrap();
        visual.simulate_click(bounds.center(), gpui::Modifiers::default());
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    };
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&f.tab_zebra, "s-zebra", window, cx);
    });
    let visual = &mut f.harness.visual;
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_GROUP:r-zebra:selected=false")
        .is_some());
    click(visual, "SIDEBAR_ROLE_TOGGLE:r-zebra");
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_GROUP:r-zebra:selected=true")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-zebra")
        .is_none());
    click(visual, "SIDEBAR_ROLE_TOGGLE:r-zebra");
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_GROUP:r-zebra:selected=false")
        .is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-zebra")
        .is_some());
    click(visual, "SIDEBAR_ROLE_NAME:r-pinned");
    assert!(f.sidebar.read_with(visual, |sidebar, cx| sidebar
        .tab_selected(&f.tab_pinned_only, cx)));
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-pinned")
        .is_some());
    click(visual, "SIDEBAR_ROLE_TOGGLE:r-pinned");
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-pinned")
        .is_none());
    assert!(
        visual
            .debug_bounds("SIDEBAR_ROLE_GROUP:r-pinned:selected=true")
            .is_some(),
        "folding r-pinned highlights the role because its selected chat tab_pinned_only is inside it"
    );
    assert!(f.sidebar.read_with(visual, |sidebar, cx| sidebar
        .tab_selected(&f.tab_pinned_only, cx)));
}

#[test]
fn collapsed_role_skips_shortcuts_in_active_and_leaves_projects_unaffected() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .statuses
                .stopped = true;
            true
        });
        sidebar.toggle_role("r-alpha", cx);
        sidebar.refresh_shortcut_rows(&tabs, cx);
        let shortcuts: Vec<&str> = sidebar
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.as_str())
            .collect();
        assert!(
            !shortcuts.contains(&f.tab_alpha_old.as_str())
                && !shortcuts.contains(&f.tab_alpha_new.as_str())
                && !shortcuts.contains(&f.tab_split.as_str()),
            "folding a multi-chat role removes its single and split children from Active number shortcuts"
        );

        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .statuses
                .stopped = false;
            true
        });
        let active_view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);
        let alpha = proj
            .roles
            .iter()
            .find(|g| g.identity.key == "r-alpha")
            .unwrap();
        assert_eq!(alpha.visible_items.len(), 2);
        assert_eq!(alpha.chat_count, 2);
        assert!(
            alpha.is_collapsed(&sidebar.settings(cx).sidebar_collapsed_roles),
            "the role stays folded when Active filters out stopped chats"
        );
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert!(
            !sidebar
                .numbered_shortcut_rows
                .iter()
                .any(|r| r.node_id == f.tab_alpha_old || r.node_id == f.tab_split)
        );

        // Projects has no Roles section, so collapsed Active roles do not hide chats in Projects.
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert!(
            sidebar
                .numbered_shortcut_rows
                .iter()
                .any(|r| r.node_id == f.tab_alpha_old)
                && sidebar
                    .numbered_shortcut_rows
                    .iter()
                    .any(|r| r.node_id == f.tab_alpha_new),
            "Projects ignores Active role collapse state"
        );

        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        sidebar.toggle_role("r-alpha", cx);
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert!(sidebar
            .numbered_shortcut_rows
            .iter()
            .any(|r| r.node_id == f.tab_alpha_old));
    });
}

#[test]
fn role_chevron_click_focuses_for_space_and_enter_without_double_toggling_or_switching_chat() {
    let mut f = ProjectionFixture::new();
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .statuses
                .stopped = true;
            true
        });
    });
    let tab_plain = f.tab_plain.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_plain, "s-plain", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let is_alpha_collapsed = |f: &ProjectionFixture| {
        f.store.read_with(&f.harness.visual, |store, _| {
            store.settings.sidebar_collapsed_roles.contains("r-alpha")
        })
    };
    let active_tab_id = |f: &ProjectionFixture| {
        f.harness
            .read_root(|root, _| root.tabs.active().map(|t| t.id.clone()))
    };
    let press_key_full = |visual: &mut VisualTestContext, key: &'static str| {
        visual.simulate_keystrokes(key);
        visual.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
    };

    assert!(!is_alpha_collapsed(&f));
    assert!(f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-alpha")
        .is_some());
    assert_eq!(active_tab_id(&f).as_deref(), Some(f.tab_plain.as_str()));

    // 1. Clicking the chevron folds the role, leaves chat selection unchanged, and focuses the toggle.
    let toggle = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_TOGGLE:r-alpha")
        .expect("r-alpha toggle rendered");
    f.harness
        .visual
        .simulate_click(toggle.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        is_alpha_collapsed(&f)
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-alpha")
                .is_none(),
        "clicking the role chevron folds r-alpha"
    );
    assert_eq!(
        active_tab_id(&f).as_deref(),
        Some(f.tab_plain.as_str()),
        "clicking the role chevron must not change the active chat"
    );

    // 2. Full Space (KeyDown + KeyUp) on the focused chevron unfolds exactly once.
    press_key_full(&mut f.harness.visual, "space");
    assert!(
        !is_alpha_collapsed(&f)
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-alpha")
                .is_some(),
        "Space on the focused chevron must unfold r-alpha once without KeyUp double-toggling"
    );
    assert_eq!(
        active_tab_id(&f).as_deref(),
        Some(f.tab_plain.as_str()),
        "Space on the focused chevron must not change the active chat"
    );

    // 3. Full Enter (KeyDown + KeyUp) on the focused chevron folds exactly once.
    press_key_full(&mut f.harness.visual, "enter");
    assert!(
        is_alpha_collapsed(&f)
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-alpha")
                .is_none(),
        "Enter on the focused chevron must fold r-alpha once without KeyUp double-toggling"
    );
    assert_eq!(
        active_tab_id(&f).as_deref(),
        Some(f.tab_plain.as_str()),
        "Enter on the focused chevron must not change the active chat"
    );

    // 4. Clicking the role avatar or name opens the role's target chat without toggling fold state.
    let avatar = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_AVATAR:r-alpha")
        .expect("r-alpha avatar rendered");
    f.harness
        .visual
        .simulate_click(avatar.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert_eq!(
        active_tab_id(&f).as_deref(),
        Some(f.tab_split.as_str()),
        "clicking the role avatar opens the newest eligible role target chat (tab_split)"
    );
    assert!(
        is_alpha_collapsed(&f),
        "clicking the role avatar must not toggle fold state"
    );

    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_plain, "s-plain", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let name = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-alpha")
        .expect("r-alpha name rendered");
    f.harness
        .visual
        .simulate_click(name.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert_eq!(
        active_tab_id(&f).as_deref(),
        Some(f.tab_split.as_str()),
        "clicking the role name opens the newest eligible role target chat (tab_split)"
    );
    assert!(
        is_alpha_collapsed(&f),
        "clicking the role name must not toggle fold state"
    );
}

struct StoppedReviewerFixture {
    harness: crate::surfaces::start_chat::tests::ModalHarness,
    core: runner_daemon::AppCore,
    store: Entity<AppStore>,
    settings_path: PathBuf,
    tab_old: String,
    tab_new: String,
}

impl StoppedReviewerFixture {
    fn seed_unloaded() -> Self {
        let harness = open_shell_harness(1100., 760.);
        let (core, store, settings_path) = harness.read_root(|root, cx| {
            let core = root.app_store.read(cx).test_core.clone();
            let settings_path = core.app_data_dir.join("settings.json");
            (core, root.app_store.clone(), settings_path)
        });
        insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
        insert_chat_session(
            &core.db,
            "s-old",
            "stopped",
            "codex",
            "Old stopped",
            Some("r-rev"),
            None,
            None,
        );
        insert_chat_session(
            &core.db,
            "s-new",
            "stopped",
            "codex",
            "New stopped",
            Some("r-rev"),
            None,
            None,
        );
        let tab_old = create_tab_at(
            &core.db,
            None,
            "Old stopped",
            &["s-old"],
            0,
            "2026-12-17T01:00:00Z",
            Some("2099-01-01T00:00:00Z"),
        );
        let tab_new = create_tab_at(
            &core.db,
            None,
            "New stopped",
            &["s-new"],
            1,
            "2026-12-17T02:00:00Z",
            None,
        );
        Self {
            harness,
            core,
            store,
            settings_path,
            tab_old: tab_old.id,
            tab_new: tab_new.id,
        }
    }

    fn load(&mut self) {
        refresh_and_wait_store(
            &mut self.harness,
            "reviewer role and two tabs loaded",
            |s| {
                s.sessions_loaded
                    && s.roles.iter().any(|r| r.id == "r-rev")
                    && s.sessions.iter().any(|chat| chat.session_id == "s-old")
                    && s.sessions.iter().any(|chat| chat.session_id == "s-new")
            },
        );
    }
}

#[test]
fn view_history_prunes_only_after_sessions_load() {
    let mut f = StoppedReviewerFixture::seed_unloaded();

    f.store.update(&mut f.harness.visual, |store, cx| {
        store.sessions_loaded = false;
        store.settings.chat_view_history = vec!["ghost-before-load".into()];
        store.prune_local_chat_view_history(cx);
        assert_eq!(
            store.settings.chat_view_history,
            vec!["ghost-before-load".to_owned()],
            "view history must never be pruned before sessions_loaded is true"
        );
    });

    f.load();

    f.store.read_with(&f.harness.visual, |store, _| {
        assert!(store.sessions_loaded);
        assert!(
            !store
                .settings
                .chat_view_history
                .iter()
                .any(|id| id == "ghost-before-load"),
            "gone session IDs are pruned once the session list loads"
        );
    });
}

#[test]
fn role_selection_uses_app_view_history_across_reload_and_never_resumes_stopped() {
    let mut f = StoppedReviewerFixture::seed_unloaded();
    f.load();

    f.store.update(&mut f.harness.visual, |store, cx| {
        store.settings.chat_view_history.clear();
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = true;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let role_bounds = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .expect("Reviewer role header rendered");
    f.harness
        .visual
        .simulate_click(role_bounds.center(), gpui::Modifiers::default());
    f.harness.visual.run_until_parked();
    f.harness.read_root(|root, cx| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(
            root.tabs.active().map(|t| t.id.as_str()),
            Some(f.tab_new.as_str()),
            "with no history, role falls back to newest eligible chat, ignoring node.last_viewed_at"
        );
        let session = root
            .app_store
            .read(cx)
            .sessions
            .iter()
            .find(|s| s.session_id == "s-new")
            .unwrap();
        assert_eq!(
            session.status,
            SessionStatus::Stopped,
            "selecting a role must never start or resume a stopped process"
        );
    });

    // An INACTIVE window must not record view history when activating `tab_old`.
    f.harness.visual.deactivate_window();
    let tab_old = f.tab_old.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_old, "s-old", window, cx);
    });
    f.store.read_with(&f.harness.visual, |store, _| {
        assert_ne!(
            store.settings.chat_view_history.first().map(String::as_str),
            Some("s-old"),
            "inactive window must not record chat view history"
        );
    });

    // Focusing the window and viewing `tab_old` records `s-old` first and persists asynchronously.
    f.harness
        .visual
        .update(|window, _| window.activate_window());
    let tab_old = f.tab_old.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_old, "s-old", window, cx);
    });
    wait_until(
        &mut f.harness.visual,
        "settings save persists s-old",
        |_| {
            AppSettings::load(&f.settings_path)
                .ok()
                .and_then(|s| s.chat_view_history.first().cloned())
                .as_deref()
                == Some("s-old")
        },
    );

    // Stamp `tab_new` with a newer `last_viewed_at` + unread completion, reload settings from disk,
    // leave Chat route, and click Reviewer: must STILL open `tab_old`!
    {
        let conn = f.core.db.get().unwrap();
        conn.execute(
            "UPDATE nodes SET last_viewed_at = '2099-12-31T00:00:00Z', last_completed_at = '2099-12-31T00:01:00Z' WHERE id = ?1",
            [&f.tab_new],
        )
        .unwrap();
    }
    let reloaded = AppSettings::load(&f.settings_path).unwrap();
    assert_eq!(reloaded.chat_view_history[0], "s-old");
    f.store.update(&mut f.harness.visual, |store, _| {
        store.settings.chat_view_history = reloaded.chat_view_history;
    });
    let tab_new = f.tab_new.clone();
    refresh_and_wait_store(&mut f.harness, "reloaded node timestamps", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_new && n.last_viewed_at.is_some())
    });
    f.harness.act(|root, window, cx| {
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let role_bounds = f.harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").unwrap();
    f.harness
        .visual
        .simulate_click(role_bounds.center(), gpui::Modifiers::default());
    f.harness.visual.run_until_parked();
    f.harness.read_root(|root, _| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(
            root.tabs.active().map(|t| t.id.as_str()),
            Some(f.tab_old.as_str()),
            "returning via role uses app view history across reload even when another chat has newer last_viewed_at"
        );
    });
}

#[test]
fn archiving_and_restoring_role_chats_updates_target_and_group_visibility() {
    let mut f = StoppedReviewerFixture::seed_unloaded();
    f.load();
    f.store.update(&mut f.harness.visual, |store, cx| {
        store.settings.chat_view_history = vec!["s-old".into()];
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = true;
        store.revisions.settings += 1;
        cx.notify();
    });

    {
        let conn = f.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET archived_at = '2026-12-17T09:00:00Z' WHERE id = 's-old'",
            [],
        )
        .unwrap();
    }
    refresh_and_wait_store(&mut f.harness, "s-old archived", |s| {
        !s.sessions.iter().any(|chat| chat.session_id == "s-old")
    });
    let active_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });
    f.harness.read_root(|root, cx| {
        let proj =
            root.sidebar
                .read(cx)
                .resolved_active_projection_for_tabs(&root.tabs, &active_view, cx);
        assert_eq!(proj.roles.len(), 1);
        assert_eq!(proj.roles[0].target, (f.tab_new.clone(), "s-new".into()));
    });

    {
        let conn = f.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET archived_at = '2026-12-17T09:05:00Z' WHERE id = 's-new'",
            [],
        )
        .unwrap();
    }
    refresh_and_wait_store(&mut f.harness, "s-new archived", |s| {
        !s.sessions.iter().any(|chat| chat.session_id == "s-new")
    });
    assert!(
        f.harness
            .visual
            .debug_bounds("SIDEBAR_ROLE:r-rev")
            .is_none(),
        "archiving the last role chat removes the role group"
    );

    {
        let conn = f.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET archived_at = NULL WHERE id = 's-old'",
            [],
        )
        .unwrap();
    }
    refresh_and_wait_store(&mut f.harness, "s-old restored", |s| {
        s.sessions.iter().any(|chat| chat.session_id == "s-old")
    });
    assert!(
        f.harness
            .visual
            .debug_bounds("SIDEBAR_ROLE:r-rev")
            .is_some(),
        "restoring a role chat brings the role group back"
    );
}

struct DragFixture {
    harness: crate::surfaces::start_chat::tests::ModalHarness,
    core: runner_daemon::AppCore,
    store: Entity<AppStore>,
    sidebar: Entity<Sidebar>,
    proj_a_id: String,
    proj_b_id: String,
    proj_a_dir: PathBuf,
    proj_a_node: String,
    proj_b_node: String,
    tab_c1: String,
    tab_c2: String,
    m_node: String,
}

impl DragFixture {
    fn new(mission_linked: bool) -> Self {
        let mut harness = open_shell_harness(1100., 820.);
        let (core, store, sidebar) = harness.read_root(|root, cx| {
            (
                root.app_store.read(cx).test_core.clone(),
                root.app_store.clone(),
                root.sidebar.clone(),
            )
        });
        let (proj_a, proj_a_dir, proj_a_node) = create_project(&core, "repo-a", "Repo A");
        let (proj_b, proj_b_dir, proj_b_node) = create_project(&core, "repo-b", "Repo B");

        insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
        insert_chat_session(
            &core.db,
            "s-c1",
            "running",
            "codex",
            "Route changes",
            Some("r-rev"),
            Some(&proj_a.id),
            Some(proj_a_dir.to_str().unwrap()),
        );
        insert_chat_session(
            &core.db,
            "s-c2",
            "running",
            "codex",
            "Release checks",
            Some("r-rev"),
            Some(&proj_b.id),
            Some(proj_b_dir.to_str().unwrap()),
        );
        let tab_c1 = create_tab_at(
            &core.db,
            Some(&proj_a_node),
            "Route changes",
            &["s-c1"],
            0,
            "2026-12-17T01:00:00Z",
            None,
        );
        let tab_c2 = create_tab_at(
            &core.db,
            Some(&proj_b_node),
            "Release checks",
            &["s-c2"],
            0,
            "2026-12-17T02:00:00Z",
            None,
        );
        let m_node = insert_mission(
            &core.db,
            "m-verify",
            "Verify routes",
            "2026-12-17T01:10:00Z",
            Some(&proj_a.id),
            mission_linked.then_some("s-c1"),
        );

        refresh_and_wait_store(&mut harness, "drag test fixtures loaded", |s| {
            s.roles.iter().any(|r| r.id == "r-rev")
                && s.sessions.iter().any(|chat| chat.session_id == "s-c1")
                && s.sessions.iter().any(|chat| chat.session_id == "s-c2")
                && s.missions.iter().any(|m| m.mission.id == "m-verify")
        });
        store.update(&mut harness.visual, |store, cx| {
            let idle = running_status(Activity::Idle);
            store.session_statuses.insert("s-c1".into(), idle.clone());
            store.session_statuses.insert("s-c2".into(), idle);
            cx.notify();
        });
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();

        Self {
            harness,
            core,
            store,
            sidebar,
            proj_a_id: proj_a.id,
            proj_b_id: proj_b.id,
            proj_a_dir,
            proj_a_node,
            proj_b_node,
            tab_c1: tab_c1.id,
            tab_c2: tab_c2.id,
            m_node: m_node.id,
        }
    }

    fn pin_both_chats_in_active_ungrouped(&mut self) {
        self.harness.visual.update(|window, cx| {
            self.sidebar.update(cx, |sidebar, cx| {
                let drop = sidebar.empty_pin_drop(&self.tab_c1, cx).expect(
                    "unpinned role chat can Drop to pin in empty Active PINNED when Roles is off",
                );
                sidebar.set_active_drop(&self.tab_c1, drop, "active:pin".into(), cx);
                sidebar.commit_sidebar_drop(&self.tab_c1, window, cx);
            });
        });
        wait_until(&mut self.harness.visual, "tab_c1 pinned", |v| {
            self.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .any(|n| n.id == self.tab_c1 && n.pinned_position.is_some())
            })
        });

        self.harness.visual.update(|window, cx| {
            self.sidebar.update(cx, |sidebar, cx| {
                sidebar.update_row_drop_target(
                    &self.tab_c2,
                    DropKind::Pinned,
                    None,
                    std::slice::from_ref(&self.tab_c1),
                    &self.tab_c1,
                    true,
                    format!("pinned:{}:true", self.tab_c1),
                    None,
                    cx,
                );
                assert!(sidebar.drop_target.is_some());
                sidebar.commit_sidebar_drop(&self.tab_c2, window, cx);
            });
        });
        wait_until(&mut self.harness.visual, "tab_c2 pinned", |v| {
            self.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .any(|n| n.id == self.tab_c2 && n.pinned_position.is_some())
            })
        });
    }
}

#[test]
fn projects_and_active_ungrouped_allow_individual_role_chat_pinning_while_active_grouped_blocks_it()
{
    let mut f = DragFixture::new(true);

    // 1. Projects allows ordinary pinning via menu/actions and reordering within Pinned,
    // without the old special unpinned-to-Pinned role-chat drag override.
    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        assert!(!sidebar.pin_blocked_for_node(&f.tab_c1, cx));
        assert!(!sidebar.pin_blocked_for_node(&f.m_node, cx));
        assert!(sidebar.empty_pin_drop(&f.tab_c1, cx).is_none());
    });
    set_pinned(&f.core.db, &f.tab_c1, true);
    refresh_and_wait_store(&mut f.harness, "tab_c1 pinned in Projects", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == f.tab_c1 && n.pinned_position.is_some())
    });
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_row_drop_target(
                &f.tab_c2,
                DropKind::Pinned,
                None,
                std::slice::from_ref(&f.tab_c1),
                &f.tab_c1,
                true,
                format!("pinned:{}:true", f.tab_c1),
                None,
                cx,
            );
            assert!(
                sidebar.drop_target.is_none(),
                "unpinned role chat in Projects follows normal Projects drag rules (no direct drop into Pinned)"
            );
            sidebar.toggle_tab_pin(f.tab_c2.clone(), false, window, cx);
        });
    });
    wait_until(&mut f.harness.visual, "tab_c2 pinned in Projects", |v| {
        f.store.read_with(v, |s, _| {
            s.nodes
                .iter()
                .any(|n| n.id == f.tab_c2 && n.pinned_position.is_some())
        })
    });
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            let visible = vec![f.tab_c1.clone(), f.tab_c2.clone()];
            sidebar.update_row_drop_target(
                &f.tab_c2,
                DropKind::Pinned,
                None,
                &visible,
                &f.tab_c1,
                false,
                format!("pinned:{}:false", f.tab_c1),
                None,
                cx,
            );
            assert!(
                sidebar.drop_target.is_some(),
                "pinned role chats reorder normally within Pinned in Projects"
            );
            sidebar.commit_sidebar_drop(&f.tab_c2, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "tab_c2 reordered before tab_c1",
        |v| {
            f.store.read_with(v, |s, _| {
                let p1 = s
                    .nodes
                    .iter()
                    .find(|n| n.id == f.tab_c1)
                    .and_then(|n| n.pinned_position);
                let p2 = s
                    .nodes
                    .iter()
                    .find(|n| n.id == f.tab_c2)
                    .and_then(|n| n.pinned_position);
                matches!((p1, p2), (Some(p1), Some(p2)) if p2 < p1)
            })
        },
    );
    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let ws = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        assert_eq!(proj.pinned.len(), 2);
    });

    // 2. Switching to Active (Roles on) hides those pins and blocks drag pin/unpin on grouped chats.
    set_pinned(&f.core.db, &f.tab_c2, false);
    refresh_and_wait_store(&mut f.harness, "tab_c2 unpinned", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == f.tab_c2 && n.pinned_position.is_none())
    });
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        assert!(sidebar.pin_blocked_for_node(&f.tab_c1, cx));
        assert!(sidebar.pin_blocked_for_node(&f.tab_c2, cx));
        assert!(sidebar.pin_blocked_for_node(&f.m_node, cx));
        assert!(
            sidebar.empty_pin_drop(&f.tab_c2, cx).is_none(),
            "grouped role chat must not arm empty Active Drop to pin"
        );
        assert!(
            sidebar
                .active_section_drop(&f.tab_c1, ActiveGroup::Sessions, cx)
                .is_none(),
            "grouped role chat must not unpin onto Sessions"
        );
        sidebar.update_row_drop_target(
            &f.tab_c2,
            DropKind::Pinned,
            None,
            std::slice::from_ref(&f.tab_c1),
            &f.tab_c1,
            true,
            format!("pinned:{}:true", f.tab_c1),
            None,
            cx,
        );
        assert!(
            sidebar.drop_target.is_none(),
            "grouped role chat must not arm DropKind::Pinned"
        );
        let active_view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&active_view, cx);
        assert!(proj.pinned.is_empty());
        assert_eq!(proj.roles.len(), 1);
        assert_eq!(proj.roles[0].visible_items.len(), 2);
    });

    // 3. Turning Roles OFF in Active restores individual pinning and unpinning onto Sessions.
    set_pinned(&f.core.db, &f.tab_c1, false);
    refresh_and_wait_store(
        &mut f.harness,
        "tab_c1 unpinned for ungrouped Active",
        |s| {
            s.nodes
                .iter()
                .any(|n| n.id == f.tab_c1 && n.pinned_position.is_none())
        },
    );
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .roles_section = false;
            true
        });
        assert!(!sidebar.pin_blocked_for_node(&f.tab_c1, cx));
        assert!(!sidebar.pin_blocked_for_node(&f.m_node, cx));
    });
    f.pin_both_chats_in_active_ungrouped();
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            let drop = sidebar
                .active_section_drop(&f.tab_c1, ActiveGroup::Sessions, cx)
                .expect("ungrouped pinned role chat unpins onto Sessions in Active");
            sidebar.set_active_drop(&f.tab_c1, drop, "active:sessions".into(), cx);
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "tab_c1 unpinned onto Sessions in Active (Roles off)",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes.iter().any(|n| {
                    n.id == f.tab_c1
                        && n.pinned_position.is_none()
                        && n.parent_id.as_deref() == Some(f.proj_a_node.as_str())
                })
            })
        },
    );
}

#[test]
fn projects_role_chat_drag_moves_between_projects_and_recents_normally() {
    let mut f = DragFixture::new(false);

    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_project_container_drop_target(&f.tab_c1, &f.proj_b_node, &[], cx);
            assert!(
                sidebar.drop_target.is_some(),
                "Projects uses normal project container drop target for role chats"
            );
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(&mut f.harness.visual, "tab_c1 moved to Repo B", |v| {
        f.store.read_with(v, |s, _| {
            s.nodes
                .iter()
                .any(|n| n.id == f.tab_c1 && n.parent_id.as_deref() == Some(f.proj_b_node.as_str()))
        })
    });

    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_root_container_drop_target(&f.tab_c1, &[], cx);
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(&mut f.harness.visual, "tab_c1 moved to Recents", |v| {
        f.store.read_with(v, |s, _| {
            s.nodes
                .iter()
                .any(|n| n.id == f.tab_c1 && n.parent_id.is_none())
        })
    });

    // A pinned role chat in Projects follows normal Projects drag rules: with PINNED on,
    // dropping onto a project container is rejected (must unpin first, just like a regular chat).
    set_pinned(&f.core.db, &f.tab_c1, true);
    let tab_c1 = f.tab_c1.clone();
    refresh_and_wait_store(&mut f.harness, "tab_c1 pinned in Recents", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_c1 && n.pinned_position.is_some())
    });
    f.harness.visual.update(|_, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_project_container_drop_target(&f.tab_c1, &f.proj_a_node, &[], cx);
            assert!(
                sidebar.drop_target.is_none(),
                "pinned role chat cannot drop onto a project container while PINNED section is on"
            );
        });
    });
    set_pinned(&f.core.db, &f.tab_c1, false);
    refresh_and_wait_store(&mut f.harness, "tab_c1 unpinned in Recents", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_c1 && n.pinned_position.is_none())
    });
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_project_container_drop_target(&f.tab_c1, &f.proj_a_node, &[], cx);
            assert!(sidebar.drop_target.is_some());
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(&mut f.harness.visual, "tab_c1 moved back to Repo A", |v| {
        f.store.read_with(v, |s, _| {
            s.nodes.iter().any(|n| {
                n.id == f.tab_c1
                    && n.parent_id.as_deref() == Some(f.proj_a_node.as_str())
                    && n.pinned_position.is_none()
            })
        })
    });
}

#[test]
fn pointer_dragging_mission_onto_role_header_is_rejected() {
    let mut f = DragFixture::new(false);
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = true;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let m_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.m_node)))
        .expect("standalone mission row visible in Active");
    pointer_begin(&mut f.harness.visual, m_row.center());
    let role_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .expect("role header visible in Active");
    f.harness.visual.simulate_mouse_move(
        role_header.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
    f.sidebar.read_with(&f.harness.visual, |sidebar, _| {
        assert!(sidebar.link_drop.is_none());
        assert!(sidebar.drop_target.is_none());
        assert!(sidebar.active_drop.is_none());
    });
    f.harness.visual.simulate_mouse_up(
        role_header.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
}

#[test]
fn pointer_dragging_plain_tab_onto_linked_mission_in_active_roles_is_rejected() {
    let mut f = DragFixture::new(true);

    let m_b_node = insert_mission(
        &f.core.db,
        "m-b",
        "Verify B",
        "2026-12-17T03:30:00Z",
        Some(&f.proj_b_id),
        Some("s-c2"),
    );
    insert_chat_session(
        &f.core.db,
        "s-plain-a",
        "running",
        "codex",
        "Plain in A",
        None,
        Some(&f.proj_a_id),
        Some(f.proj_a_dir.to_str().unwrap()),
    );
    let tab_plain_a = create_tab_at(
        &f.core.db,
        Some(&f.proj_a_node),
        "Plain in A",
        &["s-plain-a"],
        10,
        "2026-12-17T04:00:00Z",
        None,
    );
    refresh_and_wait_store(&mut f.harness, "role chats and plain tab loaded", |s| {
        s.missions
            .iter()
            .any(|m| m.mission.id == "m-b" && m.mission.linked_chat.is_some())
            && s.nodes.iter().any(|n| n.id == tab_plain_a.id)
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .session_statuses
            .insert("s-plain-a".into(), running_status(Activity::Idle));
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = true;
        store.revisions.sessions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    // Grouped role chat itself is not draggable in Active (Roles on).
    let c1_bounds = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_c1)))
        .expect("tab_c1 row in Active ROLES");
    pointer_begin(&mut f.harness.visual, c1_bounds.center());
    assert!(
        f.harness
            .visual
            .debug_bounds("ACTIVE_DROP_TO_PIN")
            .is_none(),
        "dragging a grouped role chat in Active must not start a drag or reveal Drop to pin"
    );
    pointer_drop(&mut f.harness.visual, c1_bounds.center());

    // Dragging an ordinary tab onto `m-b` inside Active ROLES arms no drop target.
    let plain_bounds = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_plain_a.id)))
        .expect("plain tab in Active Sessions visible");
    pointer_begin(&mut f.harness.visual, plain_bounds.center());
    let mb_bounds = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", m_b_node.id)))
        .expect("m-b linked mission row inside Active ROLES");
    f.harness.visual.simulate_mouse_move(
        mb_bounds.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
    f.sidebar.read_with(&f.harness.visual, |sidebar, _| {
        assert!(
            sidebar.drop_target.is_none()
                && sidebar.active_drop.is_none()
                && sidebar.drop_marker.is_none(),
            "plain tab dragged over a linked mission inside Active ROLES must not arm any drop target"
        );
    });
    pointer_drop(&mut f.harness.visual, mb_bounds.center());
    f.store.read_with(&f.harness.visual, |s, _| {
        assert_eq!(
            s.nodes
                .iter()
                .find(|n| n.id == tab_plain_a.id)
                .and_then(|n| n.parent_id.as_deref()),
            Some(f.proj_a_node.as_str()),
            "plain tab stays in Repo A after drop onto a linked mission inside Active ROLES"
        );
    });
}

#[test]
fn empty_active_drop_to_pin_unlinks_and_pins_linked_mission_without_pinning_role_chat() {
    let mut f = DragFixture::new(true);
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = true;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let m_verify_bounds = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.m_node)))
        .expect("m-verify row under tab_c1 in Active ROLES");
    pointer_begin(&mut f.harness.visual, m_verify_bounds.center());
    let drop_pin_bounds = f
        .harness
        .visual
        .debug_bounds("ACTIVE_DROP_TO_PIN")
        .expect("dragging a linked mission reveals empty Active Drop to pin");
    pointer_drop(&mut f.harness.visual, drop_pin_bounds.center());
    wait_until(
        &mut f.harness.visual,
        "linked mission unlinked and pinned via empty Active Drop to pin",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .any(|n| n.id == f.m_node && n.pinned_position.is_some())
                    && s.nodes
                        .iter()
                        .any(|n| n.id == f.tab_c1 && n.pinned_position.is_none())
                    && s.missions
                        .iter()
                        .find(|m| m.mission.id == "m-verify")
                        .is_some_and(|m| m.mission.linked_chat.is_none())
            })
        },
    );
}

#[test]
fn empty_projects_omits_roles_add_and_roles_launcher_step_offers_new_role_route() {
    let mut harness = open_shell_harness(1100., 760.);

    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_NEW_ROLE_CHAT")
            .is_none(),
        "empty Projects must not show a ROLES + button"
    );
    harness.act(|root, window, cx| {
        root.open_role_chat_launcher(None, window, cx);
    });
    wait_until(&mut harness.visual, "empty Roles step renders", |v| {
        v.debug_bounds("LAUNCHER_NO_ROLES").is_some()
            && v.debug_bounds("LAUNCHER_NO_ROLES_CREATE").is_some()
    });
    let new_role_btn = harness
        .visual
        .debug_bounds("LAUNCHER_NO_ROLES_CREATE")
        .unwrap();
    harness
        .visual
        .simulate_click(new_role_btn.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(root.route, AppRoute::NewRole);
    });
}

fn assert_launcher_under_role(visual: &mut VisualTestContext, key: &str) {
    let children = visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROLE_CHILDREN:{key}")))
        .expect("role expanded");
    let row = visual
        .debug_bounds("SIDEBAR_LAUNCHER_TAB")
        .expect("New tab");
    assert!(
        children.contains(&row.center()),
        "{key}: {children:?} vs {row:?}"
    );
    assert_eq!(row.top(), children.top(), "New tab precedes saved chats");
}

#[test]
fn role_plus_moves_the_launcher_between_roles_in_active_and_projects_keeps_scope_placement() {
    let mut f = ProjectionFixture::new();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&f.tab_plain, "s-plain", window, cx);
    });
    let visual = &mut f.harness.visual;
    let click = |v: &mut VisualTestContext, selector| {
        let center = v.debug_bounds(selector).unwrap().center();
        v.simulate_mouse_move(center, None, gpui::Modifiers::default());
        v.simulate_click(center, gpui::Modifiers::default());
        v.run_until_parked();
    };
    let click_role_add = |v: &mut VisualTestContext, key: &str| {
        let header = v
            .debug_bounds(leak_sel(format!("SIDEBAR_ROLE:{key}")))
            .unwrap();
        v.simulate_mouse_move(header.center(), None, gpui::Modifiers::default());
        v.update(|window, _| window.refresh());
        v.run_until_parked();
        click(v, leak_sel(format!("SIDEBAR_ROLE_ADD:{key}")));
    };
    f.sidebar.update(visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        sidebar.toggle_role("r-alpha", cx);
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-alpha")
        .is_none());
    click_role_add(visual, "r-alpha");
    assert_launcher_under_role(visual, "r-alpha");
    click(visual, "SIDEBAR_ROLE_TOGGLE:r-alpha");
    assert!(visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").is_none());
    click(visual, "SIDEBAR_ROLE_TOGGLE:r-alpha");
    assert_launcher_under_role(visual, "r-alpha");
    click_role_add(visual, "r-pinned");
    assert_launcher_under_role(visual, "r-pinned");

    // Switching to Projects while the role launcher is open never shows a role launcher row;
    // it falls back to normal Recents placement.
    f.sidebar.update(visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    let recents = visual.debug_bounds("SIDEBAR_SECTION:RECENTS").unwrap();
    let row = visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").unwrap();
    assert!(
        row.top() >= recents.bottom() && visual.debug_bounds("SIDEBAR_ROLE:r-pinned").is_none(),
        "Projects uses normal Recents launcher placement with no role placeholder"
    );

    f.sidebar.update(visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").is_none());

    click_role_add(visual, "r-alpha");
    click(visual, "SIDEBAR_LAUNCHER_TAB_CLOSE");
    assert!(visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").is_none());
    f.harness.read_root(|root, _| {
        assert!(!root.launcher_page_visible());
        assert_eq!(root.tabs.active_tab_id(), Some(f.tab_plain.as_str()));
    });
}

#[test]
fn role_plus_preselects_role_across_catalog_and_recency_reordering_and_escapes_to_start() {
    let mut harness = open_shell_harness(1100., 760.);
    let core = harness.read_root(|root, cx| root.app_store.read(cx).test_core.clone());

    insert_role(&core.db, "r-alpha", "alpha", "Alpha");
    insert_role(&core.db, "r-beta", "beta", "Beta");
    insert_chat_session(
        &core.db,
        "s-beta",
        "running",
        "codex",
        "Beta chat",
        Some("r-beta"),
        None,
        None,
    );
    create_tab_at(
        &core.db,
        None,
        "Beta chat",
        &["s-beta"],
        0,
        "2026-12-17T01:00:00Z",
        None,
    );
    refresh_and_wait_store(&mut harness, "two local roles loaded", |s| {
        s.roles.iter().any(|r| r.id == "r-alpha")
            && s.roles.iter().any(|r| r.id == "r-beta")
            && s.sessions.iter().any(|chat| chat.session_id == "s-beta")
    });

    harness.act(|root, window, cx| {
        root.open_role_chat_launcher(Some(RolePreselect::Id("r-beta".into())), window, cx);
    });
    let launcher = harness.read_root(|root, cx| {
        let target = root.front_page_client(cx).target;
        root.launchers
            .page(&target)
            .expect("launcher page exists")
            .clone()
    });
    wait_until(&mut harness.visual, "launcher preselects r-beta", |v| {
        launcher.read_with(v, |page, cx| {
            matches!(
                page.step_for_test(),
                Step::Roles(Some(RolePreselect::Id(id))) if id == "r-beta"
            ) && page.selected_role_for_test(cx) == Some(("r-beta".into(), "beta".into()))
        }) && v.debug_bounds("LAUNCHER_NO_ROLES").is_none()
    });

    insert_role(&core.db, "r-aardvark", "aardvark", "Aardvark");
    refresh_and_wait_store(&mut harness, "new local role loaded ahead of beta", |s| {
        s.roles.iter().any(|r| r.id == "r-aardvark")
    });
    launcher.read_with(&harness.visual, |page, cx| {
        assert_eq!(
            page.selected_role_for_test(cx),
            Some(("r-beta".into(), "beta".into())),
            "local catalog refresh must keep the requested role selected even when order shifts"
        );
    });

    insert_role(&core.db, "r-zulu", "zulu", "Zulu");
    refresh_and_wait_store(&mut harness, "zulu role loaded after beta", |s| {
        s.roles.iter().any(|r| r.id == "r-zulu")
    });
    crate::surfaces::start_chat::launcher::record_launcher_use(
        &core.app_data_dir,
        &crate::surfaces::front_page::FrontPageTarget::Local,
        crate::surfaces::start_chat::launcher_model::EntryKey::Role("r-zulu".into()),
    );
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    launcher.read_with(&harness.visual, |page, cx| {
        assert_eq!(
            page.selected_role_for_test(cx),
            Some(("r-beta".into(), "beta".into())),
            "recency reload must keep the requested role selected even when a later role jumps to first"
        );
    });

    harness.visual.simulate_keystrokes("escape");
    harness.visual.run_until_parked();
    harness.read_root(|root, cx| {
        let target = root.front_page_client(cx).target;
        let page = root.launchers.page(&target).unwrap().read(cx);
        assert!(matches!(page.step_for_test(), Step::Start));
    });
}

fn remote_catalog_json(roles: serde_json::Value, projects: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "roles": roles,
        "runtimes": [{
            "name": "codex",
            "label": "Host Codex",
            "available": true,
            "nativeFork": true,
            "defaultModel": null,
            "defaultEffort": null,
            "models": [],
            "efforts": [],
            "speeds": []
        }],
        "accounts": [],
        "activeAccount": "",
        "crews": [],
        "projects": projects,
        "recentFolders": []
    })
}

struct RemoteRolesFixture {
    _theme: crate::theme_snapshot::ThemeGuard,
    _temp: tempfile::TempDir,
    store: Entity<AppStore>,
    fake: std::sync::Arc<remote_test::Fake>,
    overview: runner_core::companion::Overview,
    window: gpui::WindowHandle<NativeRoot>,
    visual: VisualTestContext,
    sidebar: Entity<Sidebar>,
}

impl RemoteRolesFixture {
    fn new(name: &str) -> Self {
        let theme = crate::theme_snapshot::ThemeGuard::new();
        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let (store, fake, clients) = remote_test::fixture(&mut cx, temp.path());
        remote_test::enable_missions(&fake);

        {
            let core = store.read_with(&cx, |store, _| store.test_core.clone());
            insert_role(&core.db, "local-arch", "architect", "LOCAL WRONG NAME");
            insert_chat_session(
                &core.db,
                "local-only-session",
                "stopped",
                "codex",
                "Local only",
                None,
                None,
                None,
            );
        }

        store.update(&mut cx, |store, cx| {
            // Remote roles-grouping tests explicitly opt into Active's Roles section (off by default).
            store
                .settings
                .sidebar
                .view_mut(PresetKind::Active)
                .unwrap()
                .roles_section = true;
            store.refresh_roles_inner();
            store.refresh(StoreRefreshKind::All, cx);
            store.settings.chat_view_history = vec!["local-only-session".into()];
            store.settings.remote_chat_view_history.insert(
                "host".into(),
                vec!["gone-remote".into(), REMOTE_OLDER_ID.into()],
            );
        });

        // Queue an initial catalog failure so handle fallback is observed first (never local name).
        fake.queue_result(
            "catalog",
            Err(runner_core::protocol::ClientError::msg("catalog offline")),
        );

        let overview: runner_core::companion::Overview = serde_json::from_value(serde_json::json!({
            "projects": [
                {"id": "rproj-1", "name": "Host Proj 1"},
                {"id": "rproj-2", "name": "Host Proj 2"}
            ],
            "tabs": [
                {
                    "id": "rtab-legacy",
                    "project": "rproj-2",
                    "name": "Legacy chat",
                    "pinned": false,
                    "panes": {"session": "s-legacy"},
                    "shells": []
                },
                {
                    "id": "rtab-role-2",
                    "project": "rproj-2",
                    "name": "Arch 2",
                    "pinned": false,
                    "panes": {"session": REMOTE_NEWER_ID},
                    "shells": []
                },
                {
                    "id": "rtab-role-1",
                    "project": "rproj-1",
                    "name": "Arch 1",
                    "pinned": false,
                    "panes": {"session": REMOTE_OLDER_ID},
                    "shells": []
                },
                {
                    "id": "rtab-split",
                    "project": "rproj-2",
                    "name": "Split tab",
                    "pinned": false,
                    "panes": {
                        "split": "column",
                        "sizes": [0.5, 0.5],
                        "a": {"session": REMOTE_SPLIT_ROLE_ID},
                        "b": {"session": "s-split-plain"}
                    },
                    "shells": []
                }
            ],
            "missions": [
                {
                    "id": "rm-1",
                    "project": "rproj-1",
                    "title": "Host mission",
                    "crew": "Crew",
                    "state": "running",
                    "pinned": false,
                    "linkedChat": {"sessionId": REMOTE_OLDER_ID, "title": "Arch 1", "archived": false, "reports": true},
                    "members": [],
                    "asks": [],
                    "shells": []
                }
            ],
            "sessions": {
                "01MA1VP1H6MCZ00WBBRKGZBPBM": {"kind": "chat", "title": "Arch 1", "runtime": "codex", "roleHandle": "architect", "status": "working", "unread": false},
                "01MA1VP9H6MCZ00WBBRKGZBPBN": {"kind": "chat", "title": "Arch 2", "runtime": "claude-code", "roleHandle": "architect", "status": "working", "unread": false},
                "01MA1VPHH6MCZ00WBBRKGZBPBP": {"kind": "chat", "title": "Split role", "runtime": "codex", "roleHandle": "architect", "status": "working", "unread": false},
                "s-legacy": {"kind": "chat", "title": "Legacy chat", "runtime": "codex", "status": "working", "unread": false},
                "s-split-plain": {"kind": "chat", "title": "Split plain", "runtime": "codex", "status": "working", "unread": false}
            }
        }))
        .unwrap();
        fake.set_overview(overview.clone());
        // Clear the stub overview `remote_test::fixture` pre-cached for `"host"` so `choose_host`
        // fetches our overview fresh without pruning history against the stub.
        clients.update(&mut cx, |clients, _| {
            clients.overviews.remove("host");
        });

        let window = remote_test::add_window(&mut cx, &store, temp.path(), name);
        window
            .update(&mut cx, |root, window, cx| {
                window.activate_window();
                remote_test::choose_host(root, window, cx);
            })
            .unwrap();
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(size(px(1080.), px(820.)));

        wait_until(&mut visual, "remote overview loaded and pruned", |v| {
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

        Self {
            _theme: theme,
            _temp: temp,
            store,
            fake,
            overview,
            window,
            visual,
            sidebar,
        }
    }
}

#[test]
fn remote_roles_group_by_handle_sort_by_ulid_show_runtimes_and_prune_per_host_history() {
    let mut f = RemoteRolesFixture::new("remote-roles-projection");

    // In remote Projects view, there is no Roles section: role chats stay under their host
    // projects with role avatars and no under-Roles project notes.
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let ws = sidebar.settings(cx).sidebar.view(PresetKind::Projects);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        let p1 = proj
            .projects
            .iter()
            .find(|p| p.project.id == "rproj-1")
            .unwrap();
        let p1_ids: Vec<&str> = p1.items.iter().map(|i| i.head.node().id.as_str()).collect();
        assert_eq!(p1_ids, vec!["rtab-role-1"]);
        assert_eq!(p1.items[0].missions.len(), 1);
        let p2 = proj
            .projects
            .iter()
            .find(|p| p.project.id == "rproj-2")
            .unwrap();
        let p2_ids: Vec<&str> = p2.items.iter().map(|i| i.head.node().id.as_str()).collect();
        assert_eq!(p2_ids, vec!["rtab-legacy", "rtab-role-2", "rtab-split"]);

        let SidebarPreviewData::Projects { projects, .. } = sidebar
            .preview_for_tabs(&TabSet::default(), &ws, |_| None, cx)
            .unwrap()
        else {
            panic!("expected remote Projects preview");
        };
        let p1_preview = projects.iter().find(|(id, _, _)| id == "rproj-1").unwrap();
        assert_eq!(
            p1_preview.2[0].icon.role_avatar_seed(),
            Some("architect"),
            "remote Projects preview renders role avatar on role chat"
        );
    });
    assert!(
        f.visual.debug_bounds("SIDEBAR_ROLE:architect").is_none()
            && f.visual
                .debug_bounds("CHAT_ROLE_AVATAR:architect")
                .is_some(),
        "remote Projects hides Roles section and renders role avatars on project rows"
    );

    // Switch remote window to Active (Roles on by default): groups by host handle, sorts oldest-
    // first by ULID, shows actual runtimes, and keeps per-host view history isolated.
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
        let active_proj =
            sidebar.resolved_active_projection_for_tabs(&TabSet::default(), &active_view, cx);
        assert_eq!(active_proj.roles.len(), 1);
        assert_eq!(active_proj.roles[0].identity.key, "architect");
        assert_eq!(active_proj.roles[0].identity.label, "architect");
        assert_ne!(active_proj.roles[0].identity.label, "LOCAL WRONG NAME");
        assert_eq!(active_proj.roles[0].visible_items.len(), 3);
        assert_eq!(active_proj.roles[0].chat_count, 3);
        let active_role_order: Vec<&str> = active_proj.roles[0]
            .visible_items
            .iter()
            .map(|item| item.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            active_role_order,
            vec!["rtab-role-1", "rtab-role-2", "rtab-split"],
            "remote Active sorts role chats (including single-role split) oldest-first by ULID even when newer tab comes first"
        );
        assert_eq!(active_proj.roles[0].visible_items[0].missions.len(), 1);

        let SidebarPreviewData::Active {
            roles: active_preview_roles,
            ..
        } = sidebar
            .preview_for_tabs(&TabSet::default(), &active_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected remote Active preview");
        };
        assert_eq!(active_preview_roles[0].visible_rows.len(), 3);
        assert_eq!(active_preview_roles[0].chat_count, 3);
        assert_eq!(
            active_preview_roles[0].visible_rows[0].icon.asset_path(),
            "openai.svg"
        );
        assert_eq!(
            active_preview_roles[0].visible_rows[1].icon.asset_path(),
            "claude.svg"
        );
        assert_eq!(
            active_preview_roles[0].visible_rows[2].icon.asset_path(),
            "columns-2.svg"
        );

        // Remote role chat tooltips include each chat's actual runtime, including overrides.
        if let SidebarRow::Tab { node, members, .. } =
            &active_proj.roles[0].visible_items[0].head.source
        {
            let loc = sidebar.tab_location(node, members, cx);
            let tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
            assert!(
                tip.contains("Codex"),
                "remote role chat tooltip includes Codex: {tip:?}"
            );
        }
        if let SidebarRow::Tab { node, members, .. } =
            &active_proj.roles[0].visible_items[1].head.source
        {
            let loc = sidebar.tab_location(node, members, cx);
            let tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
            assert!(
                tip.contains("Claude Code") && !tip.contains("Codex"),
                "remote overridden role chat tooltip includes actual runtime Claude Code: {tip:?}"
            );
        }
    });

    for selector in [
        "SIDEBAR_MARK_ICON active-rtab-role-1 asset:openai.svg",
        "SIDEBAR_MARK_ICON active-rtab-role-2 asset:claude.svg",
    ] {
        assert!(f.visual.debug_bounds(selector).is_some(), "{selector}");
    }
    assert!(
        f.visual
            .debug_bounds("SIDEBAR_MARK active-rtab-legacy")
            .is_some(),
        "ordinary remote row outside Roles preserves its leading mark"
    );
    assert!(
        f.visual
            .debug_bounds("CHAT_ROLE_AVATAR:architect")
            .is_none(),
        "remote grouped chats keep the avatar on the role header"
    );

    f.store.read_with(&f.visual, |store, _| {
        assert_eq!(
            store.settings.chat_view_history,
            vec!["local-only-session".to_owned()],
            "remote overview pruning never touches local view history"
        );
        let host_history = store.settings.chat_view_history_for(Some("host"));
        assert!(
            !host_history.iter().any(|id| id == "gone-remote"),
            "gone remote session is pruned once host overview loads"
        );
        assert!(
            host_history.iter().any(|id| id == REMOTE_OLDER_ID),
            "live remote session survives overview pruning: {host_history:?}"
        );
    });

    // Older host lacking `overview.sidebar` still recognizes single-role chats and splits.
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        assert!(sidebar.is_role_chat_node("rtab-role-1", cx));
        assert!(!sidebar.is_role_chat_node("rtab-legacy", cx));
        assert!(sidebar.is_role_chat_node("rtab-split", cx));
        assert!(
            sidebar.pin_blocked_for_node("rtab-role-1", cx),
            "remote Active with Roles on blocks individual pinning on grouped role chat"
        );
        assert!(
            sidebar.pin_blocked_for_node("rtab-split", cx),
            "remote Active with Roles on blocks individual pinning on grouped single-role split"
        );
    });

    // A future/unrecognized wire `sidebar` node kind falls back to Tab via `effective()`,
    // so Active still recognizes it as a grouped role chat and blocks individual pinning.
    let mut with_unknown_kind = f.overview.clone();
    with_unknown_kind.sidebar = Some(
        serde_json::from_value(serde_json::json!([
            {"kind": "futureTab", "id": "rtab-role-1", "parent": "rproj-1", "position": 0, "pinnedPosition": 0}
        ]))
        .unwrap(),
    );
    f.fake.set_overview(with_unknown_kind);
    wait_until(
        &mut f.visual,
        "remote overview with unknown sidebar node kind loaded",
        |v| {
            f.sidebar.read_with(v, |s, cx| {
                s.source_nodes(cx)
                    .iter()
                    .any(|n| n.id == "rtab-role-1" && n.pinned_position.is_some())
            })
        },
    );
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        assert!(
            sidebar.is_role_chat_node("rtab-role-1", cx),
            "unrecognized remote sidebar node kind falling back to Tab must still match is_role_chat_node"
        );
        assert!(
            sidebar.pin_blocked_for_node("rtab-role-1", cx),
            "grouped remote role chat with fallback Tab kind still blocks individual pin in Active"
        );
    });
}

#[test]
fn remote_role_selection_uses_host_history_updates_catalog_label_and_syncs_active_project() {
    let mut f = RemoteRolesFixture::new("remote-roles-selection");

    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("rtab-legacy".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    let role_bounds = f
        .visual
        .debug_bounds("SIDEBAR_ROLE:architect")
        .expect("remote architect role rendered in Active");
    f.visual
        .simulate_click(role_bounds.center(), gpui::Modifiers::default());
    wait_until(
        &mut f.visual,
        "clicking remote role returns to rtab-role-1",
        |v| {
            f.window
                .read_with(v, |root, _| {
                    root.remote_client
                        .workspace()
                        .and_then(|ws| ws.active.clone())
                        == Some(RemoteItem::Tab("rtab-role-1".into()))
                })
                .unwrap()
        },
    );

    let seq_before = remote_test::action_sequence(&f.fake).len();
    f.fake.queue_result(
        "catalog",
        Ok(remote_catalog_json(
            serde_json::json!([
                {"id": "host-r-other", "name": "Host Alpha", "handle": "alpha", "runtime": "codex", "model": null, "effort": null, "speed": null},
                {"id": "host-r-arch", "name": "Host Architect", "handle": "architect", "runtime": "codex", "model": null, "effort": null, "speed": null}
            ]),
            serde_json::json!([{"id": "rproj-1", "name": "Host Proj 1", "path": "/host/p1"}]),
        )),
    );
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.remote_client.refresh_remote_catalog(cx);
        })
        .unwrap();
    let fake_ref = f.fake.clone();
    wait_until(&mut f.visual, "remote catalog refresh", |_| {
        remote_test::action_sequence(&fake_ref).len() > seq_before
    });
    wait_until(
        &mut f.visual,
        "remote role label updates to Host Architect",
        |v| {
            f.sidebar.read_with(v, |sidebar, cx| {
                let active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
                sidebar
                    .resolved_active_projection_for_tabs(&TabSet::default(), &active_view, cx)
                    .roles
                    .first()
                    .is_some_and(|g| g.identity.label == "Host Architect")
            })
        },
    );

    f.sidebar.read_with(&f.visual, |sidebar, _| {
        assert_eq!(sidebar.active_project_id.as_deref(), Some("rproj-1"));
    });
    let mut moved_to_p2 = f.overview.clone();
    moved_to_p2
        .tabs
        .iter_mut()
        .find(|t| t.id == "rtab-role-1")
        .unwrap()
        .project = Some("rproj-2".into());
    f.fake.set_overview(moved_to_p2.clone());
    wait_until(
        &mut f.visual,
        "remote active_project_id updates to rproj-2 when selected tab moves",
        |v| {
            f.sidebar
                .read_with(v, |s, _| s.active_project_id.as_deref() == Some("rproj-2"))
        },
    );
    let mut moved_to_recents = moved_to_p2;
    moved_to_recents
        .tabs
        .iter_mut()
        .find(|t| t.id == "rtab-role-1")
        .unwrap()
        .project = None;
    f.fake.set_overview(moved_to_recents);
    wait_until(
        &mut f.visual,
        "remote active_project_id clears when selected tab moves to Recents",
        |v| f.sidebar.read_with(v, |s, _| s.active_project_id.is_none()),
    );
}

#[test]
fn remote_role_launcher_preselects_survives_catalog_shift_and_rejects_absent_role() {
    let mut f = RemoteRolesFixture::new("remote-roles-launcher");
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    f.fake.queue_result(
        "catalog",
        Ok(remote_catalog_json(
            serde_json::json!([
                {"id": "host-r-other", "name": "Host Alpha", "handle": "alpha", "runtime": "codex", "model": null, "effort": null, "speed": null},
                {"id": "host-r-arch", "name": "Host Architect", "handle": "architect", "runtime": "codex", "model": null, "effort": null, "speed": null}
            ]),
            serde_json::json!([]),
        )),
    );
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.open_role_chat_launcher(
                Some(RolePreselect::Handle("architect".into())),
                window,
                cx,
            );
        })
        .unwrap();
    wait_until(&mut f.visual, "remote launcher preselects architect", |v| {
        f.window
            .read_with(v, |root, cx| {
                let target = root.front_page_client(cx).target;
                root.launchers.page(&target).is_some_and(|entity| {
                    entity
                        .read(cx)
                        .selected_role_for_test(cx)
                        .is_some_and(|(_, handle)| handle == "architect")
                })
            })
            .unwrap()
    });

    assert_launcher_under_role(&mut f.visual, "architect");

    // Second catalog refresh inserts `aardvark` ahead of `architect` (shifting its index 1 -> 2).
    let seq_before = remote_test::action_sequence(&f.fake).len();
    f.fake.queue_result(
        "catalog",
        Ok(remote_catalog_json(
            serde_json::json!([
                {"id": "host-r-0", "name": "Host Aardvark", "handle": "aardvark", "runtime": "codex", "model": null, "effort": null, "speed": null},
                {"id": "host-r-other", "name": "Host Alpha", "handle": "alpha", "runtime": "codex", "model": null, "effort": null, "speed": null},
                {"id": "host-r-arch", "name": "Host Architect", "handle": "architect", "runtime": "codex", "model": null, "effort": null, "speed": null}
            ]),
            serde_json::json!([]),
        )),
    );
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.open_role_chat_launcher(
                Some(RolePreselect::Handle("architect".into())),
                window,
                cx,
            );
        })
        .unwrap();
    let fake_ref = f.fake.clone();
    wait_until(&mut f.visual, "second remote catalog fetched", |_| {
        remote_test::action_sequence(&fake_ref).len() > seq_before
    });
    wait_until(
        &mut f.visual,
        "architect stays selected after catalog refresh inserts role ahead of it",
        |v| {
            f.window
                .read_with(v, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    root.launchers.page(&target).is_some_and(|entity| {
                        let page = entity.read(cx);
                        page.role_handles_for_test()
                            .iter()
                            .any(|handle| handle == "aardvark")
                            && page
                                .selected_role_for_test(cx)
                                .is_some_and(|(_, handle)| handle == "architect")
                    })
                })
                .unwrap()
        },
    );

    // Third catalog omits `architect`: selection clears and Enter must not silently launch another role.
    let seq_before = remote_test::action_sequence(&f.fake).len();
    f.fake.queue_result(
        "catalog",
        Ok(remote_catalog_json(
            serde_json::json!([
                {"id": "host-r-0", "name": "Host Aardvark", "handle": "aardvark", "runtime": "codex", "model": null, "effort": null, "speed": null}
            ]),
            serde_json::json!([]),
        )),
    );
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.open_role_chat_launcher(
                Some(RolePreselect::Handle("architect".into())),
                window,
                cx,
            );
        })
        .unwrap();
    let fake_ref = f.fake.clone();
    wait_until(&mut f.visual, "third remote catalog fetched", |_| {
        remote_test::action_sequence(&fake_ref).len() > seq_before
    });
    wait_until(
        &mut f.visual,
        "absent requested role clears selection instead of substituting role 0",
        |v| {
            f.window
                .read_with(v, |root, cx| {
                    let target = root.front_page_client(cx).target;
                    root.launchers
                        .page(&target)
                        .is_some_and(|entity| entity.read(cx).selected_role_for_test(cx).is_none())
                })
                .unwrap()
        },
    );
    let actions_before_enter = remote_test::action_sequence(&f.fake).len();
    f.visual.simulate_keystrokes("enter");
    f.visual.run_until_parked();
    assert_eq!(
        remote_test::action_sequence(&f.fake).len(),
        actions_before_enter,
        "pressing Enter with absent requested role must not silently launch another role"
    );
}

#[test]
fn remote_empty_roles_hides_new_role_and_missing_layout_hides_add_buttons() {
    let mut f = RemoteRolesFixture::new("remote-roles-capabilities");
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    f.fake.queue_result(
        "catalog",
        Ok(remote_catalog_json(
            serde_json::json!([]),
            serde_json::json!([]),
        )),
    );
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.open_role_chat_launcher(None, window, cx);
        })
        .unwrap();
    wait_until(
        &mut f.visual,
        "empty remote roles hides New role button",
        |v| {
            v.debug_bounds("LAUNCHER_NO_ROLES").is_some()
                && v.debug_bounds("LAUNCHER_NO_ROLES_CREATE").is_none()
        },
    );

    // With full capabilities, hovering/focusing a remote role header reveals its +.
    let arch_header = f
        .visual
        .debug_bounds("SIDEBAR_ROLE:architect")
        .expect("remote architect role header rendered");
    f.visual
        .simulate_mouse_move(arch_header.center(), None, gpui::Modifiers::default());
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    assert!(
        f.visual
            .debug_bounds("SIDEBAR_ROLE_ADD:architect")
            .is_some(),
        "capable remote host reveals role + on hover"
    );

    f.fake.set_features(&["catalog", "startChat"]);
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.remote_client
                .workspace()
                .unwrap()
                .front_page
                .discover()
                .unwrap();
            root.front_page_sidebar().update(cx, |_, cx| cx.notify());
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    let arch_header = f
        .visual
        .debug_bounds("SIDEBAR_ROLE:architect")
        .expect("remote architect role header remains rendered");
    f.visual
        .simulate_mouse_move(arch_header.center(), None, gpui::Modifiers::default());
    let (arch_focus, _, _) = f
        .sidebar
        .read_with(&f.visual, |s, _| s.role_action_focus_handles("architect"))
        .unwrap();
    f.visual.update(|window, cx| {
        window.focus(&arch_focus, cx);
        window.refresh();
    });
    f.visual.run_until_parked();
    assert!(
        f.visual.debug_bounds("SIDEBAR_NEW_ROLE_CHAT").is_none()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_ADD:architect")
                .is_none(),
        "remote host missing layout capability hides Roles + and role + even on hover/focus"
    );
}

struct MixedScopeFixture {
    harness: crate::surfaces::start_chat::tests::ModalHarness,
    core: runner_daemon::AppCore,
    store: Entity<AppStore>,
    sidebar: Entity<Sidebar>,
    proj_node: String,
    tab_role: String,
    tab_a: String,
    tab_b: String,
}

impl MixedScopeFixture {
    fn new() -> Self {
        let mut harness = open_shell_harness(1100., 820.);
        let (core, store, sidebar) = harness.read_root(|root, cx| {
            (
                root.app_store.read(cx).test_core.clone(),
                root.app_store.clone(),
                root.sidebar.clone(),
            )
        });
        let (proj, proj_dir, proj_node) = create_project(&core, "mixed-repo", "Mixed Repo");
        let dir = proj_dir.to_str().unwrap();

        insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
        insert_chat_session(
            &core.db,
            "s-role",
            "running",
            "codex",
            "Role chat",
            Some("r-rev"),
            Some(&proj.id),
            Some(dir),
        );
        insert_chat_session(
            &core.db,
            "s-a",
            "running",
            "codex",
            "Plain A",
            None,
            Some(&proj.id),
            Some(dir),
        );
        insert_chat_session(
            &core.db,
            "s-b",
            "running",
            "codex",
            "Plain B",
            None,
            Some(&proj.id),
            Some(dir),
        );
        // Stored order: [role (pos 0), plain_a (pos 1), plain_b (pos 2)].
        let tab_role = create_tab_at(
            &core.db,
            Some(&proj_node),
            "Role chat",
            &["s-role"],
            0,
            "2026-12-17T01:00:00Z",
            None,
        );
        let tab_a = create_tab_at(
            &core.db,
            Some(&proj_node),
            "Plain A",
            &["s-a"],
            1,
            "2026-12-17T02:00:00Z",
            None,
        );
        let tab_b = create_tab_at(
            &core.db,
            Some(&proj_node),
            "Plain B",
            &["s-b"],
            2,
            "2026-12-17T03:00:00Z",
            None,
        );
        refresh_and_wait_store(&mut harness, "mixed scope loaded", |s| {
            s.roles.iter().any(|r| r.id == "r-rev") && s.sessions.len() >= 3
        });

        Self {
            harness,
            core,
            store,
            sidebar,
            proj_node,
            tab_role: tab_role.id,
            tab_a: tab_a.id,
            tab_b: tab_b.id,
        }
    }
}

#[test]
fn active_hidden_role_pin_order_survives_unrelated_pin_reorders_and_empty_pin_drops() {
    let mut f = MixedScopeFixture::new();
    let dir = f
        .core
        .db
        .get()
        .unwrap()
        .query_row("SELECT cwd FROM sessions WHERE id = 's-a'", [], |row| {
            row.get::<_, Option<String>>(0)
        })
        .unwrap();
    let proj_id: Option<String> = f
        .core
        .db
        .get()
        .unwrap()
        .query_row(
            "SELECT project_id FROM sessions WHERE id = 's-a'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    insert_chat_session(
        &f.core.db,
        "s-c",
        "running",
        "codex",
        "Plain C",
        None,
        proj_id.as_deref(),
        dir.as_deref(),
    );
    let tab_c = create_tab_at(
        &f.core.db,
        Some(&f.proj_node),
        "Plain C",
        &["s-c"],
        3,
        "2026-12-17T04:00:00Z",
        None,
    );
    // Stored pinned order: [tab_a (0), tab_role (1), tab_b (2)].
    set_pinned(&f.core.db, &f.tab_a, true);
    set_pinned(&f.core.db, &f.tab_role, true);
    set_pinned(&f.core.db, &f.tab_b, true);
    refresh_and_wait_store(&mut f.harness, "mixed pin order loaded", |s| {
        s.nodes.iter().any(|n| n.id == tab_c.id)
            && s.nodes
                .iter()
                .filter(|n| n.pinned_position.is_some())
                .count()
                == 3
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
        for id in ["s-role", "s-a", "s-b", "s-c"] {
            store
                .session_statuses
                .insert(id.into(), running_status(Activity::Idle));
        }
        store
            .settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        store.revisions.sessions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    // Active (Roles on) shows only [tab_a, tab_b] in PINNED; tab_role stays in ROLES.
    let visible_pinned = vec![f.tab_a.clone(), f.tab_b.clone()];
    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        let pinned_ids: Vec<&str> = proj
            .pinned
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(pinned_ids, vec![f.tab_a.as_str(), f.tab_b.as_str()]);
        assert_eq!(
            proj.roles[0].visible_items[0].head.source.node().id,
            f.tab_role
        );
    });

    // Reorder tab_b BEFORE tab_a in Active PINNED: hidden tab_role stays in slot 1!
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(f.tab_b.clone(), cx);
            sidebar.update_row_drop_target(
                &f.tab_b,
                DropKind::Pinned,
                None,
                &visible_pinned,
                &f.tab_a,
                false,
                format!("pinned:{}:false", f.tab_a),
                None,
                cx,
            );
            sidebar.commit_sidebar_drop(&f.tab_b, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "reordering visible Active PINNED preserves hidden role chat in slot 1",
        |v| {
            f.store.read_with(v, |s, _| {
                let mut pinned: Vec<_> = s
                    .nodes
                    .iter()
                    .filter(|n| n.pinned_position.is_some())
                    .collect();
                pinned.sort_by_key(|n| n.pinned_position.unwrap_or(i64::MAX));
                let ids: Vec<&str> = pinned.iter().map(|n| n.id.as_str()).collect();
                ids == vec![f.tab_b.as_str(), f.tab_role.as_str(), f.tab_a.as_str()]
            })
        },
    );

    // Unpin both regular chats so ONLY hidden-pinned tab_role remains pinned in storage.
    // Active PINNED is now visually empty, so dragging Plain C onto Drop to pin still works
    // and keeps tab_role's stored pin intact when returning to Projects!
    set_pinned(&f.core.db, &f.tab_a, false);
    set_pinned(&f.core.db, &f.tab_b, false);
    refresh_and_wait_store(&mut f.harness, "only hidden role pin left", |s| {
        s.nodes
            .iter()
            .filter(|n| n.pinned_position.is_some())
            .count()
            == 1
    });
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            let drop = sidebar
                .empty_pin_drop(&tab_c.id, cx)
                .expect("ordinary chat can Drop to pin when only a hidden role pin exists");
            sidebar.set_active_drop(&tab_c.id, drop, "active:pin".into(), cx);
            sidebar.commit_sidebar_drop(&tab_c.id, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "Plain C pinned while hidden role chat pin survives",
        |v| {
            f.store.read_with(v, |s, _| {
                let mut pinned: Vec<_> = s
                    .nodes
                    .iter()
                    .filter(|n| n.pinned_position.is_some())
                    .collect();
                pinned.sort_by_key(|n| n.pinned_position.unwrap_or(i64::MAX));
                let ids: Vec<&str> = pinned.iter().map(|n| n.id.as_str()).collect();
                ids == vec![f.tab_role.as_str(), tab_c.id.as_str()]
            })
        },
    );

    // Switching back to Projects shows both pins in preserved order.
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
        let ws = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        let ids: Vec<&str> = proj
            .pinned
            .iter()
            .map(|i| i.head.node().id.as_str())
            .collect();
        assert_eq!(ids, vec![f.tab_role.as_str(), tab_c.id.as_str()]);
    });
}

#[test]
fn projects_mixed_scope_pinned_off_reorder_reorders_ordinary_and_role_chats_together() {
    let mut f = MixedScopeFixture::new();
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Projects)
            .unwrap()
            .pinned_section = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    set_pinned(&f.core.db, &f.tab_role, true);
    set_pinned(&f.core.db, &f.tab_b, true);
    set_pinned(&f.core.db, &f.tab_a, true);
    refresh_and_wait_store(&mut f.harness, "all three tabs pinned", |s| {
        s.nodes
            .iter()
            .filter(|n| n.pinned_position.is_some())
            .count()
            == 3
    });

    let visible_pinned = vec![f.tab_role.clone(), f.tab_b.clone(), f.tab_a.clone()];
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(f.tab_b.clone(), cx);
            sidebar.update_row_drop_target(
                &f.tab_b,
                DropKind::Leaf,
                Some(&f.proj_node),
                &visible_pinned,
                &f.tab_a,
                true,
                format!("leaf:{}:true", f.tab_a),
                None,
                cx,
            );
            sidebar.commit_sidebar_drop(&f.tab_b, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "pinned plain_b reordered after pinned plain_a in Projects with Pinned off",
        |v| {
            f.store.read_with(v, |s, _| {
                let mut pinned: Vec<_> = s
                    .nodes
                    .iter()
                    .filter(|n| n.pinned_position.is_some())
                    .collect();
                pinned.sort_by_key(|n| n.pinned_position.unwrap_or(i64::MAX));
                let ids: Vec<&str> = pinned.iter().map(|n| n.id.as_str()).collect();
                ids == vec![f.tab_role.as_str(), f.tab_a.as_str(), f.tab_b.as_str()]
            })
        },
    );
}

struct LinkedRoleFixture {
    harness: crate::surfaces::start_chat::tests::ModalHarness,
    core: runner_daemon::AppCore,
    store: Entity<AppStore>,
    sidebar: Entity<Sidebar>,
    tab_head: String,
}

impl LinkedRoleFixture {
    fn new() -> Self {
        let mut harness = open_shell_harness(1100., 820.);
        let (core, store, sidebar) = harness.read_root(|root, cx| {
            (
                root.app_store.read(cx).test_core.clone(),
                root.app_store.clone(),
                root.sidebar.clone(),
            )
        });
        insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
        insert_chat_session(
            &core.db,
            "s-head",
            "running",
            "codex",
            "Route changes",
            Some("r-rev"),
            None,
            None,
        );
        let tab_head = create_tab_at(
            &core.db,
            None,
            "Route changes",
            &["s-head"],
            0,
            "2026-12-17T01:00:00Z",
            None,
        );
        insert_mission(
            &core.db,
            "m-settled",
            "Settled run",
            "2026-12-17T02:00:00Z",
            None,
            Some("s-head"),
        );
        refresh_and_wait_store(
            &mut harness,
            "linked chat and settled mission loaded",
            |s| {
                s.roles.iter().any(|r| r.id == "r-rev")
                    && s.sessions.iter().any(|chat| chat.session_id == "s-head")
                    && s.missions.iter().any(|m| m.mission.id == "m-settled")
            },
        );
        Self {
            harness,
            core,
            store,
            sidebar,
            tab_head: tab_head.id,
        }
    }
}

#[test]
fn collapsed_linked_role_chat_surfaces_urgent_head_and_ranks_needs_you_before_error() {
    let mut f = LinkedRoleFixture::new();

    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .session_statuses
            .insert("s-head".into(), approval_status("head-ask"));
        if let Some(m) = store
            .missions
            .iter_mut()
            .find(|m| m.mission.id == "m-settled")
        {
            m.phase = Some(MissionPhase::Settled);
            m.any_session_live = true;
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-head".into(),
                title: "Route changes".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("ms-slot".into(), running_status(Activity::Idle))];
        }
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(f.tab_head.clone());
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let summary_sel = leak_sel(format!("LINK_GROUP_SUMMARY {}", f.tab_head));
    let quiet_pill_sel = leak_sel(format!("LINK_GROUP_PILL {} Quiet 1", f.tab_head));
    let needs_pill_sel = leak_sel(format!("LINK_GROUP_PILL {} NeedsYou 2", f.tab_head));
    let failed_pill_sel = leak_sel(format!("LINK_GROUP_PILL {} Failed 2", f.tab_head));
    assert!(
        f.harness.visual.debug_bounds(summary_sel).is_none()
            && f.harness.visual.debug_bounds(quiet_pill_sel).is_some()
            && f.harness
                .visual
                .debug_bounds("STATUS_ROLLUP:Approval")
                .is_some(),
        "Workspace keeps chat approval status separate from a quiet folded mission pill"
    );

    f.store.update(&mut f.harness.visual, |store, cx| {
        let st = store.session_statuses.get_mut("s-head").unwrap();
        st.observation.interactions.clear();
        st.lifecycle = Lifecycle::Error;
        st.error_since = Some(10);
        store.revisions.sessions += 1;
        cx.notify();
    });
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness.visual.debug_bounds(summary_sel).is_none()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", f.tab_head)))
                .is_some()
            && f.harness.visual.debug_bounds(quiet_pill_sel).is_some()
            && f.harness
                .visual
                .debug_bounds("STATUS_ROLLUP:Error")
                .is_some(),
        "Active keeps chat error status and location line separate from a quiet folded mission pill"
    );

    // Mixed-state urgency: with an errored head AND a Failed mission alongside a NeedsYou mission,
    // the count button ranks NeedsYou ahead of Failed while the chat keeps its own Error status.
    insert_mission(
        &f.core.db,
        "m-failed",
        "Failed run",
        "2026-12-17T02:30:00Z",
        None,
        Some("s-head"),
    );
    refresh_and_wait_store(&mut f.harness, "second linked mission loaded", |s| {
        s.missions.iter().any(|m| m.mission.id == "m-failed")
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
        let mut head_err = running_status(Activity::Idle);
        head_err.lifecycle = Lifecycle::Error;
        head_err.error_since = Some(10);
        store.session_statuses.insert("s-head".into(), head_err);
        for m in &mut store.missions {
            m.any_session_live = true;
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-head".into(),
                title: "Route changes".into(),
                archived: false,
                reports: true,
            });
            if m.mission.id == "m-settled" {
                m.phase = Some(MissionPhase::NeedsYou);
                m.pending_ask_count = 1;
                m.session_statuses = vec![("ms-slot".into(), approval_status("m-ask-mix"))];
            } else if m.mission.id == "m-failed" {
                m.phase = Some(MissionPhase::Failed);
                let mut err = running_status(Activity::Idle);
                err.error_since = Some(2);
                m.session_statuses = vec![("mf-slot".into(), err)];
            }
        }
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness.visual.debug_bounds(needs_pill_sel).is_some()
            && f.harness.visual.debug_bounds(failed_pill_sel).is_none()
            && f.harness
                .visual
                .debug_bounds("STATUS_ROLLUP:Error")
                .is_some(),
        "Active folded count button ranks NeedsYou ahead of Failed independently of chat Error status"
    );
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness.visual.debug_bounds(needs_pill_sel).is_some()
            && f.harness.visual.debug_bounds(failed_pill_sel).is_none()
            && f.harness
                .visual
                .debug_bounds("STATUS_ROLLUP:Error")
                .is_some(),
        "Workspace folded count button ranks NeedsYou ahead of Failed independently of chat Error status"
    );
}

#[test]
fn collapsed_active_roles_attention_unfolds_section_and_link_group_to_open_mission() {
    let mut f = LinkedRoleFixture::new();

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    // Even with a legacy saved role pin for `r-rev`, it stays under ROLES (never PINNED),
    // and collapsing Active ROLES surfaces urgent activity from a folded linked mission.
    f.store.update(&mut f.harness.visual, |store, cx| {
        store.settings.sidebar_pinned_roles = vec!["r-rev".into()];
        store
            .session_statuses
            .insert("s-head".into(), running_status(Activity::Idle));
        if let Some(m) = store
            .missions
            .iter_mut()
            .find(|m| m.mission.id == "m-settled")
        {
            m.phase = Some(MissionPhase::NeedsYou);
            m.pending_ask_count = 1;
            m.any_session_live = true;
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-head".into(),
                title: "Route changes".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("ms-slot".into(), approval_status("m-ask"))];
        }
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(f.tab_head.clone());
        store
            .settings
            .sidebar_collapsed_active_groups
            .insert("roles".into());
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    assert!(
        f.harness
            .visual
            .debug_bounds("ACTIVE_SECTION pinned")
            .is_none()
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_NEW_ROLE_CHAT")
                .is_none(),
        "legacy role pin must not create PINNED section and ROLES heading has no +"
    );
    let roles_attention = f
        .harness
        .visual
        .debug_bounds("ACTIVE_SECTION_ATTENTION:roles")
        .expect("collapsed Active ROLES header renders attention badge");
    assert!(
        roles_attention.size.width > px(0.) && roles_attention.size.height > px(0.),
        "collapsed Active ROLES attention badge must be visible, got {roles_attention:?}"
    );
    f.harness
        .visual
        .simulate_click(roles_attention.center(), gpui::Modifiers::default());
    f.harness.visual.run_until_parked();
    f.store.read_with(&f.harness.visual, |s, _| {
        assert!(
            !s.settings.sidebar_collapsed_active_groups.contains("roles"),
            "clicking collapsed Active ROLES attention unfolds ROLES"
        );
        assert!(
            !s.settings
                .sidebar_collapsed_link_groups
                .contains(&f.tab_head),
            "clicking hidden linked approval unfolds its collapsed link group"
        );
    });
    f.harness.read_root(|root, _| {
        assert_eq!(root.route, AppRoute::Mission("m-settled".into()));
    });
}

#[test]
fn first_use_empty_workspace_shows_no_chats_yet_without_launcher_row() {
    let mut harness = open_shell_harness(1100., 820.);

    harness.read_root(|root, cx| {
        assert!(root.launcher_is_empty_state());
        assert_eq!(
            root.front_page_sidebar().read(cx).launcher_row_scope(cx),
            None
        );
    });
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_LAUNCHER_TAB")
            .is_none(),
        "first-use automatic empty state must not draw SIDEBAR_LAUNCHER_TAB over No chats yet."
    );
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_EMPTY_ROOT_LABEL")
            .is_some(),
        "first-use Workspace renders the empty Recents 'No chats yet.' state"
    );
}

#[test]
fn drawer_shell_search_and_archive_cancel_record_parent_chat_view_history() {
    let mut harness = open_shell_harness(1100., 820.);
    let (core, store) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
        )
    });

    insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
    insert_chat_session(
        &core.db,
        "s-a",
        "running",
        "codex",
        "Chat A",
        Some("r-rev"),
        None,
        None,
    );
    insert_chat_session(
        &core.db,
        "s-b",
        "running",
        "codex",
        "Chat B",
        Some("r-rev"),
        None,
        None,
    );
    insert_chat_session(
        &core.db, "s-drawer", "running", "shell", "zsh", None, None, None,
    );
    let tab_a = create_tab_at(
        &core.db,
        None,
        "Chat A",
        &["s-a"],
        0,
        "2026-12-17T01:00:00Z",
        None,
    );
    let tab_b = create_tab_at(
        &core.db,
        None,
        "Chat B",
        &["s-b"],
        1,
        "2026-12-17T02:00:00Z",
        None,
    );
    {
        let conn = core.db.get().unwrap();
        let layout = PaneLayout::single(Some("s-b"), &["s-b".to_owned()]);
        let mut raw_layout: serde_json::Value =
            serde_json::from_str(&layout.serialize().unwrap()).unwrap();
        raw_layout["drawer"] = serde_json::json!({
            "open": false,
            "height": 240.0,
            "shells": ["s-drawer"],
            "active": 0
        });
        conn.execute(
            "UPDATE nodes SET layout = ?2 WHERE id = ?1",
            (&tab_b.id, raw_layout.to_string()),
        )
        .unwrap();
    }
    refresh_and_wait_store(&mut harness, "role chats and drawer shell loaded", |s| {
        s.roles.iter().any(|r| r.id == "r-rev")
            && s.sessions.iter().any(|chat| chat.session_id == "s-a")
            && s.sessions.iter().any(|chat| chat.session_id == "s-b")
            && s.sessions.iter().any(|chat| chat.session_id == "s-drawer")
    });
    harness.read_root(|root, _| {
        assert!(
            root.tabs
                .tabs()
                .iter()
                .any(|t| t.id == tab_b.id && t.drawer_shells() == ["s-drawer"]),
            "tab_b must hold s-drawer as a drawer shell"
        );
        assert!(
            !root
                .tabs
                .tabs()
                .iter()
                .any(|t| t.session_ids().iter().any(|id| id == "s-drawer")),
            "s-drawer must not exist as a standalone tab pane"
        );
    });

    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_a.id, "s-a", window, cx);
    });
    store.read_with(&harness.visual, |s, _| {
        assert_eq!(
            s.settings.chat_view_history.first().map(String::as_str),
            Some("s-a")
        );
    });

    harness.act(|root, window, cx| {
        assert!(root.open_chat_session("s-drawer", window, cx));
    });
    store.read_with(&harness.visual, |s, _| {
        assert_eq!(
            s.settings.chat_view_history.first().map(String::as_str),
            Some("s-b"),
            "activating a drawer shell records its parent tab's direct chat"
        );
        assert!(
            !s.settings
                .chat_view_history
                .iter()
                .any(|id| id == "s-drawer"),
            "drawer shell ID must never enter chat_view_history"
        );
    });

    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_a.id, "s-a", window, cx);
    });
    store.read_with(&harness.visual, |s, _| {
        assert_eq!(
            s.settings.chat_view_history.first().map(String::as_str),
            Some("s-a")
        );
    });
    harness.act(|root, window, cx| {
        root.request_archive_all(
            Some(&tab_b.id),
            vec!["s-b".into(), "s-drawer".into()],
            crate::surfaces::ArchiveAllSource::Sidebar,
            window,
            cx,
        );
    });
    harness.act(|root, window, cx| {
        root.cancel_terminal_close(window, cx);
    });
    store.read_with(&harness.visual, |s, _| {
        assert_eq!(
            s.settings.chat_view_history.first().map(String::as_str),
            Some("s-b"),
            "cancelling archive confirmation leaves tab_b active and records s-b"
        );
    });

    harness.act(|root, window, cx| {
        root.sidebar.update(cx, |sidebar, cx| {
            sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        });
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
    });
    store.update(&mut harness.visual, |store, cx| {
        let idle = running_status(Activity::Idle);
        store.session_statuses.insert("s-a".into(), idle.clone());
        store.session_statuses.insert("s-b".into(), idle);
        store.revisions.sessions += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let role_bounds = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .expect("Reviewer role header in Active");
    harness
        .visual
        .simulate_click(role_bounds.center(), gpui::Modifiers::default());
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(
            root.tabs.active().map(|t| t.id.as_str()),
            Some(tab_b.id.as_str())
        );
    });
}

#[test]
fn restoring_older_role_chat_preserves_oldest_first_order_and_newest_fallback() {
    let mut harness = open_shell_harness(1100., 820.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });

    insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
    insert_chat_session(
        &core.db,
        REMOTE_OLDER_ID,
        "running",
        "codex",
        "QA1752 Older",
        Some("r-rev"),
        None,
        None,
    );
    insert_chat_session(
        &core.db,
        REMOTE_NEWER_ID,
        "running",
        "codex",
        "QA1752 Newer",
        Some("r-rev"),
        None,
        None,
    );

    // Simulate Restore: Older's tab node was recreated AFTER Newer while retaining REMOTE_OLDER_ID.
    let tab_newer = create_tab_at(
        &core.db,
        None,
        "QA1752 Newer",
        &[REMOTE_NEWER_ID],
        0,
        "2026-12-17T11:20:00Z",
        None,
    );
    let tab_older_restored = create_tab_at(
        &core.db,
        None,
        "QA1752 Older",
        &[REMOTE_OLDER_ID],
        1,
        "2026-12-17T11:25:00Z",
        None,
    );

    refresh_and_wait_store(
        &mut harness,
        "restored older and newer role chats loaded",
        |s| {
            s.roles.iter().any(|r| r.id == "r-rev")
                && s.sessions
                    .iter()
                    .any(|chat| chat.session_id == REMOTE_OLDER_ID)
                && s.sessions
                    .iter()
                    .any(|chat| chat.session_id == REMOTE_NEWER_ID)
        },
    );
    store.update(&mut harness.visual, |store, cx| {
        let idle = running_status(Activity::Idle);
        store
            .session_statuses
            .insert(REMOTE_OLDER_ID.into(), idle.clone());
        store.session_statuses.insert(REMOTE_NEWER_ID.into(), idle);
        store.settings.chat_view_history.clear();
        store.revisions.sessions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });

    // Even if Newer has a hidden individual pin and Pinned section is off, Active keeps strict
    // oldest-first creation order inside the role group.
    set_pinned(&core.db, &tab_newer.id, true);
    refresh_and_wait_store(&mut harness, "newer role chat pinned", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_newer.id && n.pinned_position.is_some())
    });

    let tabs = store.read_with(&harness.visual, |store, _| TabSet::from_rows(&store.nodes));
    let active_view = store.read_with(&harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });
    let mut active_pinned_off = active_view.clone();
    active_pinned_off.pinned_section = false;

    sidebar.read_with(&harness.visual, |sidebar, cx| {
        for view in [&active_view, &active_pinned_off] {
            let active = sidebar.resolved_active_projection_for_tabs(&tabs, view, cx);
            assert!(active.pinned.is_empty());
            assert_eq!(active.roles.len(), 1);
            let active_order: Vec<&str> = active.roles[0]
                .visible_items
                .iter()
                .map(|item| item.head.source.node().id.as_str())
                .collect();
            assert_eq!(
                active_order,
                vec![tab_older_restored.id.as_str(), tab_newer.id.as_str()],
                "Active keeps restored Older ahead of Newer despite recreated tab created_at or hidden pin"
            );
            assert_eq!(
                active.roles[0].target,
                (tab_newer.id.clone(), REMOTE_NEWER_ID.to_owned()),
                "Active empty-history newest fallback still picks Newer"
            );
        }
    });
}

#[test]
fn non_ulid_session_id_falls_back_to_node_created_at_for_order_and_target() {
    let mut harness = open_shell_harness(1100., 820.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });

    const OVERFLOWING_ULID: &str = "80000000000000000000000000";

    insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
    insert_chat_session(
        &core.db,
        "legacy-zzz-older",
        "running",
        "codex",
        "Older legacy",
        Some("r-rev"),
        None,
        None,
    );
    insert_chat_session(
        &core.db,
        OVERFLOWING_ULID,
        "running",
        "codex",
        "Newer legacy",
        Some("r-rev"),
        None,
        None,
    );
    let tab_newer = create_tab_at(
        &core.db,
        None,
        "Newer legacy",
        &[OVERFLOWING_ULID],
        0,
        "2026-12-17T02:00:00Z",
        None,
    );
    let tab_older = create_tab_at(
        &core.db,
        None,
        "Older legacy",
        &["legacy-zzz-older"],
        1,
        "2026-12-17T01:00:00Z",
        None,
    );

    refresh_and_wait_store(&mut harness, "non-ulid role chats loaded", |s| {
        s.roles.iter().any(|r| r.id == "r-rev")
            && s.sessions
                .iter()
                .any(|chat| chat.session_id == "legacy-zzz-older")
            && s.sessions
                .iter()
                .any(|chat| chat.session_id == OVERFLOWING_ULID)
    });
    store.update(&mut harness.visual, |store, cx| {
        let idle = running_status(Activity::Idle);
        store
            .session_statuses
            .insert("legacy-zzz-older".into(), idle.clone());
        store.session_statuses.insert(OVERFLOWING_ULID.into(), idle);
        store.settings.chat_view_history.clear();
        store.revisions.sessions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });

    let tabs = store.read_with(&harness.visual, |store, _| TabSet::from_rows(&store.nodes));
    let active_view = store.read_with(&harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });

    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let active = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);
        let active_order: Vec<&str> = active.roles[0]
            .visible_items
            .iter()
            .map(|item| item.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            active_order,
            vec![tab_older.id.as_str(), tab_newer.id.as_str()]
        );
        assert_eq!(
            active.roles[0].target,
            (tab_newer.id.clone(), OVERFLOWING_ULID.to_owned())
        );
    });
}

struct RoleIconFixture {
    harness: crate::surfaces::start_chat::tests::ModalHarness,
    core: runner_daemon::AppCore,
    store: Entity<AppStore>,
    sidebar: Entity<Sidebar>,
    tab_codex: String,
    tab_claude: String,
    tab_pinned: String,
    tab_plain: String,
    pinned_role_icon_sel: &'static str,
    pinned_mark_sel: &'static str,
    plain_mark_sel: &'static str,
}

impl RoleIconFixture {
    fn new() -> Self {
        let mut harness = open_shell_harness(1100., 860.);
        let (core, store, sidebar) = harness.read_root(|root, cx| {
            (
                root.app_store.read(cx).test_core.clone(),
                root.app_store.clone(),
                root.sidebar.clone(),
            )
        });

        insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
        insert_chat_session(
            &core.db,
            "s-codex",
            "running",
            "codex",
            "Route changes",
            Some("r-rev"),
            None,
            Some("/tmp/repo-routes"),
        );
        insert_chat_session(
            &core.db,
            "s-claude",
            "running",
            "claude-code",
            "Runtime override",
            Some("r-rev"),
            None,
            Some("/tmp/repo-override"),
        );
        insert_chat_session(
            &core.db,
            "s-pinned",
            "running",
            "pi",
            "Pinned review",
            Some("r-rev"),
            None,
            Some("/tmp/repo-pinned"),
        );
        insert_chat_session(
            &core.db,
            "s-plain",
            "running",
            "codex",
            "Ordinary chat",
            None,
            None,
            Some("/tmp/repo-plain"),
        );
        let tab_codex = create_tab_at(
            &core.db,
            None,
            "Route changes",
            &["s-codex"],
            0,
            "2026-12-17T01:00:00Z",
            None,
        );
        let tab_claude = create_tab_at(
            &core.db,
            None,
            "Runtime override",
            &["s-claude"],
            1,
            "2026-12-17T02:00:00Z",
            None,
        );
        let tab_pinned = create_tab_at(
            &core.db,
            None,
            "Pinned review",
            &["s-pinned"],
            2,
            "2026-12-17T03:00:00Z",
            None,
        );
        let tab_plain = create_tab_at(
            &core.db,
            None,
            "Ordinary chat",
            &["s-plain"],
            3,
            "2026-12-17T04:00:00Z",
            None,
        );
        set_pinned(&core.db, &tab_pinned.id, true);
        insert_mission(
            &core.db,
            "m-link",
            "Verify routes",
            "2026-12-17T01:05:00Z",
            None,
            Some("s-codex"),
        );

        refresh_and_wait_store(
            &mut harness,
            "role chats with runtime override loaded",
            |s| {
                s.roles.iter().any(|r| r.id == "r-rev")
                    && s.sessions.iter().any(|chat| chat.session_id == "s-codex")
                    && s.sessions.iter().any(|chat| chat.session_id == "s-claude")
                    && s.sessions.iter().any(|chat| chat.session_id == "s-pinned")
                    && s.sessions.iter().any(|chat| chat.session_id == "s-plain")
                    && s.missions.iter().any(|m| m.mission.id == "m-link")
            },
        );
        store.update(&mut harness.visual, |store, cx| {
            let idle = running_status(Activity::Idle);
            store
                .session_statuses
                .insert("s-codex".into(), idle.clone());
            store
                .session_statuses
                .insert("s-claude".into(), idle.clone());
            store
                .session_statuses
                .insert("s-pinned".into(), idle.clone());
            store.session_statuses.insert("s-plain".into(), idle);
            if let Some(m) = store.missions.iter_mut().find(|m| m.mission.id == "m-link") {
                m.phase = Some(MissionPhase::Working);
                m.any_session_live = true;
                m.mission.linked_chat = Some(LinkedChat {
                    session_id: "s-codex".into(),
                    title: "Route changes".into(),
                    archived: false,
                    reports: true,
                });
                m.session_statuses = vec![("ml-slot".into(), running_status(Activity::Working))];
            }
            store.revisions.sessions += 1;
            store.revisions.missions += 1;
            cx.notify();
        });
        harness.act(|root, window, cx| {
            root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
        });
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();

        let pinned_role_icon_sel = leak_sel(format!(
            "SIDEBAR_MARK_ICON sidebar-tab-{} role:reviewer",
            tab_pinned.id
        ));
        let pinned_mark_sel = leak_sel(format!("SIDEBAR_MARK sidebar-tab-{}", tab_pinned.id));
        let plain_mark_sel = leak_sel(format!("SIDEBAR_MARK sidebar-tab-{}", tab_plain.id));

        Self {
            harness,
            core,
            store,
            sidebar,
            tab_codex: tab_codex.id,
            tab_claude: tab_claude.id,
            tab_pinned: tab_pinned.id,
            tab_plain: tab_plain.id,
            pinned_role_icon_sel,
            pinned_mark_sel,
            plain_mark_sel,
        }
    }
}

#[test]
fn role_chat_rows_under_roles_show_actual_runtimes_align_titles_and_anchor_linked_elbows() {
    let mut f = RoleIconFixture::new();

    // In Projects, there is no Roles section: pinned and unpinned role chats keep their role
    // avatars and compact non-Active rows, and ordinary chats keep their runtime marks.
    assert!(f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .is_none());
    let pinned_mark = f
        .harness
        .visual
        .debug_bounds(f.pinned_mark_sel)
        .expect("pinned role chat keeps its mark in Projects");
    let pinned_avatar = f
        .harness
        .visual
        .debug_bounds("CHAT_ROLE_AVATAR:reviewer")
        .expect("role chats keep role avatar in Projects");
    assert!(
        pinned_avatar.size.width > px(0.0) && pinned_mark.size.width > px(0.0),
        "Projects renders role avatars on role chats"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(f.pinned_role_icon_sel)
            .is_some(),
        "pinned role chat mark renders reviewer role avatar in Projects"
    );
    let plain_mark = f
        .harness
        .visual
        .debug_bounds(f.plain_mark_sel)
        .expect("ordinary chat keeps its runtime mark");
    let plain_title = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Ordinary chat")
        .expect("ordinary chat title");
    assert!(
        plain_title.left() >= plain_mark.right() + px(5.0),
        "ordinary chat title sits after its runtime mark (mark={plain_mark:?}, title={plain_title:?})"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", f.tab_codex)))
            .is_none(),
        "Projects keeps compact non-Active rows"
    );

    // Inline rename in Projects keeps the role chat's role avatar mark.
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.begin_sidebar_rename(
                super::SidebarRenameTarget::Tab {
                    node_id: f.tab_claude.clone(),
                    original: "Runtime override".into(),
                    session_id: Some("s-claude".into()),
                },
                "Runtime override".into(),
                crate::i18n::text("sidebar.rename_chat_placeholder").into(),
                window,
                cx,
            );
        });
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!(
                "SIDEBAR_ROW sidebar-rename-{}",
                f.tab_claude
            )))
            .is_some(),
        "Projects inline rename renders normally"
    );
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.cancel_sidebar_rename(window, cx);
        });
    });

    // Switch to Active (Roles on): ALL three Reviewer chats (including individually pinned
    // tab_pinned!) group under ROLES with actual runtime icons, two-line Active locations,
    // aligned linked-mission elbows, and NO individual pin mark or standalone duplicate.
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let toggle_sel = leak_sel(format!("LINK_GROUP_TOGGLE {}", f.tab_codex));
    let m_link_node = f.store.read_with(&f.harness.visual, |s, _| {
        s.nodes
            .iter()
            .find(|n| n.ref_id.as_deref() == Some("m-link"))
            .unwrap()
            .id
            .clone()
    });
    let active_codex_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:openai.svg",
        f.tab_codex
    ));
    let active_claude_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:claude.svg",
        f.tab_claude
    ));
    let active_pi_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:pi.svg",
        f.tab_pinned
    ));
    let active_claude_row_sel = leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_claude));
    let active_plain_row_sel = leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_plain));
    let active_codex_title_sel = leak_sel(format!("ACTIVE_TITLE {}", f.tab_codex));
    let active_codex_loc_sel = leak_sel(format!("ACTIVE_LOCATION {}", f.tab_codex));
    let active_claude_loc_sel = leak_sel(format!("ACTIVE_LOCATION {}", f.tab_claude));
    let active_mission_row_sel = leak_sel(format!("SIDEBAR_ROW active-{m_link_node}"));
    let active_mission_flag_sel = leak_sel(format!("SIDEBAR_MARK active-{m_link_node}"));
    let active_mission_loc_sel = leak_sel(format!("ACTIVE_LOCATION {m_link_node}"));
    let active_outline_sel = leak_sel(format!("LINK_GROUP_OUTLINE {}", f.tab_codex));
    let active_group_sel = leak_sel(format!("ACTIVE_LINK_GROUP {}", f.tab_codex));
    let active_count_1_sel = leak_sel(format!("LINK_GROUP_PILL {} Expanded 1", f.tab_codex));

    let active_codex_mark = f
        .harness
        .visual
        .debug_bounds(active_codex_mark_sel)
        .expect("Active role chat uses Codex runtime mark");
    assert!(
        f.harness
            .visual
            .debug_bounds(active_claude_mark_sel)
            .is_some()
            && f.harness.visual.debug_bounds(active_pi_mark_sel).is_some()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("SIDEBAR_PIN active-{}", f.tab_pinned)))
                .is_none()
            && f.harness
                .visual
                .debug_bounds("ACTIVE_SECTION pinned")
                .is_none()
            && f.harness
                .visual
                .debug_bounds("CHAT_ROLE_AVATAR:reviewer")
                .is_none(),
        "Active role chats (including hidden-pinned pi chat) stay under Roles with actual runtime icons and no pin mark"
    );
    let active_claude_row = f
        .harness
        .visual
        .debug_bounds(active_claude_row_sel)
        .expect("Active role child row rendered");
    let active_plain_row = f
        .harness
        .visual
        .debug_bounds(active_plain_row_sel)
        .expect("Active ordinary session row rendered");
    assert!(
        (active_claude_row.size.height - active_plain_row.size.height).abs() <= px(1.0),
        "Active role chat matches two-line Sessions row height (role={active_claude_row:?}, session={active_plain_row:?})"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(active_claude_loc_sel)
            .is_some()
            && f.harness
                .visual
                .debug_bounds(active_codex_loc_sel)
                .is_some()
            && f.harness
                .visual
                .debug_bounds(active_mission_loc_sel)
                .is_some(),
        "Active role chats and expanded linked missions render ACTIVE_LOCATION"
    );
    assert!(
        f.harness.visual.debug_bounds(active_group_sel).is_some()
            && f.harness.visual.debug_bounds(active_count_1_sel).is_some(),
        "Active linked role chat renders ACTIVE_LINK_GROUP with link count"
    );
    let toggle = f.harness.visual.debug_bounds(toggle_sel).unwrap();
    let stub = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("LINK_STUB {}", f.tab_codex)))
        .unwrap();
    let branch = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("LINK_BRANCH {} 0", f.tab_codex)))
        .unwrap();
    let outline = f.harness.visual.debug_bounds(active_outline_sel).unwrap();
    let guide = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rev")
        .unwrap();
    let head_title = f
        .harness
        .visual
        .debug_bounds(active_codex_title_sel)
        .unwrap();
    let mission_flag = f
        .harness
        .visual
        .debug_bounds(active_mission_flag_sel)
        .unwrap();
    let mission_row = f
        .harness
        .visual
        .debug_bounds(active_mission_row_sel)
        .unwrap();
    assert!(
        (active_claude_row.left() - outline.left()).abs() <= px(1.0)
            && outline.left() >= guide.left() + px(8.0),
        "Active linked role group aligns flush with sibling role chats, clear of the straight guide (guide={guide:?}, outline={outline:?}, sibling={active_claude_row:?})"
    );
    assert!(
        (stub.center().x - active_codex_mark.center().x).abs() <= px(1.0)
            && stub.top() >= active_codex_mark.center().y - px(0.5),
        "Active: connector stub aligns below the runtime icon (mark={active_codex_mark:?}, stub={stub:?})"
    );
    assert!(
        (branch.left() - stub.left()).abs() <= px(0.5)
            && (f32::from(mission_flag.left() - branch.right()) - 3.0).abs() <= 1.5
            && (branch.bottom() - mission_row.center().y).abs() <= px(1.0),
        "Active: mission elbow connects stub to mission flag center (stub={stub:?}, branch={branch:?}, flag={mission_flag:?}, row={mission_row:?})"
    );
    assert!(
        (active_codex_mark.left() - active_claude_row.left() - px(11.)).abs() <= px(1.5)
            && (head_title.left() - active_codex_mark.right() - px(8.)).abs() <= px(1.5)
            && toggle.left() > head_title.left()
            && toggle.right() < outline.right(),
        "Active: linked role chat aligns runtime mark with peer role chats and places count button trailing (toggle={toggle:?}, mark={active_codex_mark:?}, title={head_title:?}, outline={outline:?})"
    );

    // Active independent disclosure and hit targets: folding linked missions keeps location and updates count pill.
    f.harness
        .visual
        .simulate_click(toggle.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness
            .visual
            .debug_bounds(active_mission_row_sel)
            .is_none()
            && f.harness
                .visual
                .debug_bounds(active_codex_loc_sel)
                .is_some()
            && f.harness
                .visual
                .debug_bounds(active_count_1_sel)
                .is_none()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("LINK_GROUP_PILL {} Working 1", f.tab_codex)))
                .is_some()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("LINK_GROUP_SUMMARY {}", f.tab_codex)))
                .is_none()
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rev")
                .is_some(),
        "Active: folding linked missions keeps location independent, switches count pill to folded signal, and leaves role expanded"
    );
    let collapsed_head_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_codex)))
        .unwrap();
    assert!(
        (collapsed_head_row.size.height - active_claude_row.size.height).abs() <= px(1.0),
        "Active: folded linked role chat keeps the two-line row height (collapsed={collapsed_head_row:?}, ordinary={active_claude_row:?})"
    );
    let toggle = f.harness.visual.debug_bounds(toggle_sel).unwrap();
    f.harness
        .visual
        .simulate_click(toggle.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness
            .visual
            .debug_bounds(active_codex_loc_sel)
            .is_some()
            && f.harness
                .visual
                .debug_bounds(active_mission_loc_sel)
                .is_some(),
        "Active: unfolding restores both chat and mission locations"
    );
    let head_title = f
        .harness
        .visual
        .debug_bounds(active_codex_title_sel)
        .unwrap();
    f.harness
        .visual
        .simulate_click(head_title.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert_eq!(
        f.harness
            .read_root(|root, _| root.tabs.active().map(|t| t.id.clone()))
            .as_deref(),
        Some(f.tab_codex.as_str()),
        "Active: clicking linked role chat title selects chat without folding"
    );
    let mission_row = f
        .harness
        .visual
        .debug_bounds(active_mission_row_sel)
        .unwrap();
    f.harness
        .visual
        .simulate_click(mission_row.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.sidebar
            .read_with(&f.harness.visual, |s, cx| s.mission_selected("m-link", cx)),
        "Active: clicking linked mission selects the mission"
    );
    let role_toggle = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_TOGGLE:r-rev")
        .unwrap();
    for selected in [true, false] {
        f.harness
            .visual
            .simulate_click(role_toggle.center(), gpui::Modifiers::default());
        f.harness.visual.update(|window, _| window.refresh());
        f.harness.visual.run_until_parked();
        assert!(f
            .harness
            .visual
            .debug_bounds(leak_sel(format!(
                "SIDEBAR_ROLE_GROUP:r-rev:selected={selected}"
            )))
            .is_some());
    }

    // Add a second linked mission and verify multi-mission vertical line + elbow alignment.
    insert_mission(
        &f.core.db,
        "m-link-2",
        "Verify second route",
        "2026-12-17T01:06:00Z",
        None,
        Some("s-codex"),
    );
    refresh_and_wait_store(&mut f.harness, "second linked mission loaded", |s| {
        s.missions.iter().any(|m| m.mission.id == "m-link-2")
            && s.nodes
                .iter()
                .any(|n| n.ref_id.as_deref() == Some("m-link-2"))
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
        if let Some(m) = store
            .missions
            .iter_mut()
            .find(|m| m.mission.id == "m-link-2")
        {
            m.phase = Some(MissionPhase::Working);
            m.any_session_live = true;
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-codex".into(),
                title: "Route changes".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("ml2-slot".into(), running_status(Activity::Working))];
        }
        store.revisions.missions += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let stub_sel = leak_sel(format!("LINK_STUB {}", f.tab_codex));
    let line_sel = leak_sel(format!("LINK_LINE {} 0", f.tab_codex));
    let branch_1_sel = leak_sel(format!("LINK_BRANCH {} 1", f.tab_codex));
    let stub = f.harness.visual.debug_bounds(stub_sel).unwrap();
    let line = f
        .harness
        .visual
        .debug_bounds(line_sel)
        .expect("multi-mission trunk line");
    let branch_1 = f
        .harness
        .visual
        .debug_bounds(branch_1_sel)
        .expect("second mission elbow");
    assert!(
        (line.left() - stub.left()).abs() <= px(0.5)
            && (branch_1.left() - stub.left()).abs() <= px(0.5),
        "multi-mission vertical trunk and last elbow stay aligned with the runtime icon (stub={stub:?}, line={line:?}, branch1={branch_1:?})"
    );
    let m_link_2_node = f.store.read_with(&f.harness.visual, |s, _| {
        s.nodes
            .iter()
            .find(|n| n.ref_id.as_deref() == Some("m-link-2"))
            .unwrap()
            .id
            .clone()
    });
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {m_link_2_node}")))
            .is_some()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("LINK_GROUP_PILL {} Expanded 2", f.tab_codex)))
                .is_some(),
        "Active: second expanded linked mission renders ACTIVE_LOCATION and head updates count pill to 2"
    );

    // Inline rename in Active keeps location and actual runtime mark visible for both ordinary and linked role chats.
    for (tab_id, session_id, title, mark_sel) in [
        (
            f.tab_claude.clone(),
            "s-claude",
            "Runtime override",
            active_claude_mark_sel,
        ),
        (
            f.tab_codex.clone(),
            "s-codex",
            "Route changes",
            active_codex_mark_sel,
        ),
    ] {
        f.harness.visual.update(|window, cx| {
            f.sidebar.update(cx, |sidebar, cx| {
                sidebar.begin_sidebar_rename(
                    super::SidebarRenameTarget::Tab {
                        node_id: tab_id.clone(),
                        original: title.into(),
                        session_id: Some(session_id.into()),
                    },
                    title.into(),
                    crate::i18n::text("sidebar.rename_chat_placeholder").into(),
                    window,
                    cx,
                );
            });
        });
        f.harness.visual.update(|window, _| window.refresh());
        f.harness.visual.run_until_parked();
        let rename_bounds = f
            .harness
            .visual
            .debug_bounds(leak_sel(format!("ACTIVE_RENAME {tab_id}")))
            .expect("Active role chat inline rename input rendered");
        let loc_bounds = f
            .harness
            .visual
            .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {tab_id}")))
            .expect("Active role chat keeps location visible during inline rename");
        assert!(
            loc_bounds.top() >= rename_bounds.bottom() - px(1.0),
            "Active role chat location stays below inline rename input (rename={rename_bounds:?}, loc={loc_bounds:?})"
        );
        assert!(
            f.harness.visual.debug_bounds(mark_sel).is_some(),
            "Active role chat inline rename keeps actual runtime icon"
        );
    }
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.cancel_sidebar_rename(window, cx);
        });
    });
}

#[test]
fn role_chat_tooltip_reports_actual_runtime_including_override_project_branch_and_directory() {
    let mut f = DragFixture::new(true);

    // Add a runtime-override chat (Claude Code on a Codex role) in Repo A with a linked worktree branch.
    let wt_dir = f.proj_a_dir.join(".worktrees/feat-runtime-tip");
    std::fs::create_dir_all(&wt_dir).unwrap();
    insert_chat_session(
        &f.core.db,
        "s-override",
        "running",
        "claude-code",
        "Override chat",
        Some("r-rev"),
        Some(&f.proj_a_id),
        Some(wt_dir.to_str().unwrap()),
    );
    let tab_override = create_tab_at(
        &f.core.db,
        Some(&f.proj_a_node),
        "Override chat",
        &["s-override"],
        5,
        "2026-12-17T03:00:00Z",
        None,
    );
    refresh_and_wait_store(&mut f.harness, "override chat loaded", |s| {
        s.nodes.iter().any(|n| n.id == tab_override.id)
            && s.sessions
                .iter()
                .any(|chat| chat.session_id == "s-override")
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .session_statuses
            .insert("s-override".into(), running_status(Activity::Idle));
        store.revisions.sessions += 1;
        cx.notify();
    });

    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let active_view = f.store.read(cx).settings.sidebar.view(PresetKind::Active);
        let proj = sidebar.resolved_active_projection(&active_view, cx);
        let items = &proj.roles[0].visible_items;

        let SidebarRow::Tab { node, members, .. } = &items[0].head.source else {
            panic!("expected codex tab");
        };
        let loc = sidebar.tab_location(node, members, cx);
        let codex_tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
        assert!(
            codex_tip.contains("Codex")
                && codex_tip.contains("Repo A")
                && codex_tip.contains("repo-a"),
            "default runtime tooltip must include Codex, project and cwd: {codex_tip:?}"
        );

        let override_item = items
            .iter()
            .find(|item| item.head.source.node().id == tab_override.id)
            .expect("override role chat item");
        let SidebarRow::Tab { node, members, .. } = &override_item.head.source else {
            panic!("expected override tab");
        };
        // Set the branch on a local RowLocation rather than writing into the live store's
        // worktree_checkouts map while background checkout resolution may also populate it.
        let mut loc = sidebar.tab_location(node, members, cx);
        loc.projects_line = Some("feat/runtime-tip".into());
        let override_tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
        assert!(
            override_tip.contains("Claude Code")
                && !override_tip.contains("Codex")
                && override_tip.contains("Repo A")
                && override_tip.contains("feat/runtime-tip")
                && override_tip.contains("feat-runtime-tip"),
            "override tooltip must report actual runtime Claude Code plus project, branch and directory: {override_tip:?}"
        );
    });
}

#[test]
fn pinned_off_hides_individual_pin_under_active_roles_while_projects_and_pane_header_keep_avatar() {
    let mut f = RoleIconFixture::new();

    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar_collapsed_link_groups
            .insert(f.tab_codex.clone());
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Projects)
            .unwrap()
            .pinned_section = false;
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .pinned_section = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let pinned_pin_sel = leak_sel(format!("SIDEBAR_PIN sidebar-tab-{}", f.tab_pinned));
    assert!(
        f.harness
            .visual
            .debug_bounds("CHAT_ROLE_AVATAR:reviewer")
            .is_some()
            && f.harness.visual.debug_bounds(pinned_pin_sel).is_some()
            && f.harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").is_none(),
        "with Projects Pinned off, pinned role chat stays in Recents with role avatar and leading pin glyph"
    );

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness
            .visual
            .debug_bounds("CHAT_ROLE_AVATAR:reviewer")
            .is_none(),
        "Active role chats under Roles omit CHAT_ROLE_AVATAR"
    );
    let active_pinned_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:pi.svg",
        f.tab_pinned
    ));
    let active_pinned_pin_sel = leak_sel(format!("SIDEBAR_PIN active-{}", f.tab_pinned));
    let active_codex_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:openai.svg",
        f.tab_codex
    ));
    let active_claude_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:claude.svg",
        f.tab_claude
    ));
    assert!(f
        .harness
        .visual
        .debug_bounds(active_pinned_mark_sel)
        .is_some());
    assert!(
        f.harness
            .visual
            .debug_bounds(active_pinned_pin_sel)
            .is_none(),
        "Active (Roles on, Pinned off) suppresses the individual pin glyph on grouped role chat"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", f.tab_pinned)))
            .is_some(),
        "Active: with Pinned off, grouped role chat shows its Active location line"
    );
    assert!(f
        .harness
        .visual
        .debug_bounds(active_codex_mark_sel)
        .is_some());
    assert!(f
        .harness
        .visual
        .debug_bounds(active_claude_mark_sel)
        .is_some());
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!("SIDEBAR_MARK active-{}", f.tab_plain)))
            .is_some(),
        "Active ordinary session renders its runtime mark"
    );

    let tab_claude = f.tab_claude.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_claude, "s-claude", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let pane_avatar = f
        .harness
        .visual
        .debug_bounds("CHAT_ROLE_AVATAR:reviewer")
        .expect("pane header keeps role avatar for active role chat");
    assert!(
        (f32::from(pane_avatar.size.width) - 15.).abs() < 0.5,
        "pane header role avatar stays 15×15, got {pane_avatar:?}"
    );
    assert!(f
        .harness
        .visual
        .debug_bounds(active_claude_mark_sel)
        .is_some());
}

#[test]
fn settings_preview_shows_role_chat_runtimes_and_keeps_pinned_avatars_and_ordinary_marks() {
    let mut f = RoleIconFixture::new();
    {
        let conn = f.core.db.get().unwrap();
        runner_daemon::repo::mission::set_cwd(&conn, "m-link", "/tmp/repo-mission").unwrap();
    }
    f.store.update(&mut f.harness.visual, |store, cx| {
        if let Some(m) = store.missions.iter_mut().find(|m| m.mission.id == "m-link") {
            m.mission.cwd = Some("/tmp/repo-mission".into());
        }
        store.revisions.missions += 1;
        cx.notify();
    });
    let tabs = f.store.read_with(&f.harness.visual, |store, _| {
        TabSet::from_rows(&store.nodes)
    });
    let ws_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Projects)
    });
    let active_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });

    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let SidebarPreviewData::Projects {
            pinned,
            recents,
            ..
        } = sidebar
            .preview_for_tabs(&tabs, &ws_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Projects preview");
        };
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].icon.role_avatar_seed(), Some("reviewer"));
        assert!(pinned[0].pinned);
        assert_eq!(recents.len(), 3);
        assert_eq!(recents[0].icon.role_avatar_seed(), Some("reviewer"));
        assert_eq!(recents[1].icon.role_avatar_seed(), Some("reviewer"));
        assert_eq!(recents[2].icon.asset_path(), "openai.svg");
        assert!(
            recents
                .iter()
                .all(|row| row.subtitle.is_none()
                    && row.missions.iter().all(|m| m.subtitle.is_none())),
            "Projects preview keeps role chats and linked missions compact without location subtitles"
        );

        let SidebarPreviewData::Active {
            pinned,
            roles,
            sessions,
            ..
        } = sidebar
            .preview_for_tabs(&tabs, &active_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Active preview");
        };
        assert!(
            pinned.is_empty(),
            "Active preview (Roles on) does not duplicate individually pinned role chat in PINNED"
        );
        assert_eq!(roles[0].visible_rows.len(), 3);
        assert_eq!(roles[0].visible_rows[0].icon.asset_path(), "openai.svg");
        assert_eq!(roles[0].visible_rows[1].icon.asset_path(), "claude.svg");
        assert_eq!(roles[0].visible_rows[2].icon.asset_path(), "pi.svg");
        assert!(
            roles[0].visible_rows.iter().all(|r| !r.pinned),
            "Active preview suppresses individual pin mark on grouped role chats"
        );
        assert!(
            roles[0].visible_rows[0]
                .subtitle
                .as_deref()
                .is_some_and(|s| s.contains("repo-routes"))
                && roles[0].visible_rows[1]
                    .subtitle
                    .as_deref()
                    .is_some_and(|s| s.contains("repo-override"))
                && roles[0].visible_rows[2]
                    .subtitle
                    .as_deref()
                    .is_some_and(|s| s.contains("repo-pinned")),
            "Active preview includes location subtitles on grouped role chats: {:?}",
            roles[0]
                .visible_rows
                .iter()
                .map(|r| &r.subtitle)
                .collect::<Vec<_>>()
        );
        assert!(
            roles[0].visible_rows[0]
                .missions
                .first()
                .and_then(|m| m.subtitle.as_deref())
                .is_some_and(|s| s.contains("repo-mission")),
            "Active preview preserves a linked mission's own distinct location subtitle: {:?}",
            roles[0].visible_rows[0]
                .missions
                .iter()
                .map(|m| &m.subtitle)
                .collect::<Vec<_>>()
        );
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].icon.asset_path(), "openai.svg");
        assert!(sessions[0]
            .subtitle
            .as_deref()
            .is_some_and(|s| s.contains("repo-plain")));
    });

    // Also render Settings -> Left sidebar populated live preview for both Projects and Active.
    f.harness.act(|root, window, cx| {
        root.enter_settings_route(Some("sidebar"), window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let role_codex_mark = leak_sel(format!("SETTINGS_PREVIEW_MARK:{}", f.tab_codex));
    let role_claude_mark = leak_sel(format!("SETTINGS_PREVIEW_MARK:{}", f.tab_claude));
    let pinned_mark = leak_sel(format!("SETTINGS_PREVIEW_MARK:{}", f.tab_pinned));
    let pinned_pin = leak_sel(format!("SETTINGS_PREVIEW_PIN:{}", f.tab_pinned));
    let plain_mark = leak_sel(format!("SETTINGS_PREVIEW_MARK:{}", f.tab_plain));
    let role_claude_row = leak_sel(format!("SETTINGS_PREVIEW_ROW:{}", f.tab_claude));
    let role_claude_title = leak_sel(format!("SETTINGS_PREVIEW_TITLE:{}", f.tab_claude));
    let role_claude_subtitle = leak_sel(format!("SETTINGS_PREVIEW_SUBTITLE:{}", f.tab_claude));
    let role_codex_subtitle = leak_sel(format!("SETTINGS_PREVIEW_SUBTITLE:{}", f.tab_codex));
    let mission_node_id = f.store.read_with(&f.harness.visual, |store, _| {
        store
            .nodes
            .iter()
            .find(|node| node.ref_id.as_deref() == Some("m-link"))
            .expect("linked mission node")
            .id
            .clone()
    });
    let mission_subtitle = leak_sel(format!("SETTINGS_PREVIEW_SUBTITLE:{mission_node_id}"));

    // Projects populated preview: no Roles section, no Roles toggle, pinned role chat shows pin mark.
    assert!(
        f.harness
            .visual
            .debug_bounds("SETTINGS_SIDEBAR_ROLES_TOGGLE")
            .is_none()
            && f.harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE:r-rev")
                .is_none()
            && f.harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
                .is_some()
            && f.harness.visual.debug_bounds(pinned_pin).is_some()
            && f.harness.visual.debug_bounds(pinned_mark).is_some()
            && f.harness.visual.debug_bounds(plain_mark).is_some()
            && f.harness.visual.debug_bounds(role_claude_subtitle).is_none()
            && f.harness.visual.debug_bounds(role_codex_subtitle).is_none()
            && f.harness.visual.debug_bounds(mission_subtitle).is_none(),
        "Projects populated preview omits Roles section and shows compact role chats with individual pin mark"
    );
    let projects_height = f
        .harness
        .visual
        .debug_bounds(role_claude_row)
        .unwrap()
        .size
        .height;

    // Switch Settings editor to Active: Roles section appears, hidden pin has NO pin mark.
    let active_view_row = f
        .harness
        .visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:active")
        .unwrap();
    f.harness
        .visual
        .simulate_click(active_view_row.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let preview_role = f
        .harness
        .visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE:r-rev")
        .expect("Active populated preview role header");
    let preview_avatar = f
        .harness
        .visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE_AVATAR:r-rev")
        .expect("Active populated preview role avatar");
    let preview_chevron = f
        .harness
        .visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE_CHEVRON:r-rev")
        .expect("Active populated preview role chevron");
    let preview_count = f
        .harness
        .visual
        .debug_bounds("SETTINGS_PREVIEW_ROLE_COUNT:r-rev")
        .expect("Active populated preview role chat count");
    assert!(
        (preview_avatar.center().y - preview_chevron.center().y).abs() < px(2.0)
            && preview_chevron.right() <= preview_avatar.left()
            && preview_avatar.right() <= preview_count.left()
            && preview_role.contains(&preview_count.center())
            && f.harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_COUNT_TEXT:r-rev:3 chats")
                .is_some()
            && f.harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:r-rev")
                .is_none(),
        "Active populated preview role header shows leading chevron, avatar, name and direct chat count excluding linked missions, with no role pin"
    );
    assert!(f.harness.visual.debug_bounds(role_codex_mark).is_some());
    let child_mark = f.harness.visual.debug_bounds(role_claude_mark).unwrap();
    let child_row = f.harness.visual.debug_bounds(role_claude_row).unwrap();
    let child_title = f.harness.visual.debug_bounds(role_claude_title).unwrap();
    assert!(
        (child_mark.left() - child_row.left() - px(6.)).abs() < px(1.5)
            && (child_title.left() - child_mark.right() - px(5.)).abs() < px(1.5),
        "Active populated preview puts runtime icon before grouped chat title"
    );
    assert!(
        f.harness.visual.debug_bounds(role_claude_subtitle).is_some()
            && f.harness.visual.debug_bounds(role_codex_subtitle).is_some()
            && f.harness.visual.debug_bounds(mission_subtitle).is_some()
            && f.harness.visual.debug_bounds(pinned_pin).is_none()
            && f.harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
                .is_none()
            && f.harness.visual.debug_bounds(plain_mark).is_some()
            && child_row.size.height > projects_height + px(4.0),
        "Active populated preview renders taller two-line grouped role rows and suppresses hidden individual pin"
    );
}

#[test]
fn active_role_rows_show_project_worktree_folder_missing_and_fallback_locations_with_preview_parity(
) {
    use runner_core::protocol::files::WorktreeKind;
    use runner_core::protocol::worktree::WorktreeCheckout;

    let mut harness = open_shell_harness(1100., 860.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });

    let (proj, proj_dir, proj_node) = create_project(&core, "repo-runner", "Runner");
    let wt_dir = proj_dir.join(".worktrees/fix-ci");
    let missing_dir = proj_dir.join(".worktrees/gone-wt");
    let notes_dir = core.app_data_dir.join("notes");
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::create_dir_all(&notes_dir).unwrap();
    let proj_dir_str = proj_dir.to_string_lossy().into_owned();
    let wt_dir_str = wt_dir.to_string_lossy().into_owned();
    let missing_dir_str = missing_dir.to_string_lossy().into_owned();
    let notes_dir_str = notes_dir.to_string_lossy().into_owned();

    // Initialize a real git repo + linked worktree so background checkout discovery resolves real checkouts.
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&proj_dir, &["init", "-q", "-b", "main"]);
    git(&proj_dir, &["config", "user.email", "test@example.com"]);
    git(&proj_dir, &["config", "user.name", "Test"]);
    std::fs::write(proj_dir.join("README.md"), "runner\n").unwrap();
    git(&proj_dir, &["add", "README.md"]);
    git(&proj_dir, &["commit", "-q", "-m", "init"]);
    std::fs::remove_dir_all(&wt_dir).unwrap();
    git(
        &proj_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix/ci",
            wt_dir.to_str().unwrap(),
        ],
    );
    git(
        &proj_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix/gone",
            missing_dir.to_str().unwrap(),
        ],
    );
    std::fs::remove_dir_all(&missing_dir).unwrap();

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_chat_session(
        &core.db,
        "s-main",
        "running",
        "codex",
        "Release notes",
        Some("r-rei"),
        Some(&proj.id),
        Some(&proj_dir_str),
    );
    insert_chat_session(
        &core.db,
        "s-wt",
        "running",
        "claude-code",
        "CI retry policy",
        Some("r-rei"),
        Some(&proj.id),
        Some(&wt_dir_str),
    );
    insert_chat_session(
        &core.db,
        "s-notes",
        "running",
        "claude-code",
        "Draft outline",
        Some("r-rei"),
        None,
        Some(&notes_dir_str),
    );
    insert_chat_session(
        &core.db,
        "s-missing",
        "running",
        "codex",
        "Missing worktree",
        Some("r-rei"),
        Some(&proj.id),
        Some(&missing_dir_str),
    );
    insert_chat_session(
        &core.db,
        "s-fallback",
        "running",
        "codex",
        "No folder fallback",
        Some("r-rei"),
        None,
        None,
    );
    insert_chat_session(
        &core.db,
        "s-plain",
        "running",
        "claude-code",
        "Desktop refactor",
        None,
        Some(&proj.id),
        Some(&proj_dir_str),
    );

    let tab_main = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Release notes",
        &["s-main"],
        0,
        "2026-12-17T01:00:00Z",
        None,
    );
    let tab_wt = create_tab_at(
        &core.db,
        Some(&proj_node),
        "CI retry policy",
        &["s-wt"],
        1,
        "2026-12-17T02:00:00Z",
        None,
    );
    let tab_notes = create_tab_at(
        &core.db,
        None,
        "Draft outline",
        &["s-notes"],
        2,
        "2026-12-17T03:00:00Z",
        None,
    );
    let tab_missing = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Missing worktree",
        &["s-missing"],
        3,
        "2026-12-17T04:00:00Z",
        None,
    );
    let tab_fallback = create_tab_at(
        &core.db,
        None,
        "No folder fallback",
        &["s-fallback"],
        4,
        "2026-12-17T05:00:00Z",
        None,
    );
    let tab_plain = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Desktop refactor",
        &["s-plain"],
        5,
        "2026-12-17T06:00:00Z",
        None,
    );
    let mission_wt_node = insert_mission(
        &core.db,
        "m-wt",
        "Verify worktree",
        "2026-12-17T01:05:00Z",
        Some(&proj.id),
        Some("s-main"),
    );
    {
        let conn = core.db.get().unwrap();
        runner_daemon::repo::mission::set_cwd(&conn, "m-wt", &wt_dir_str).unwrap();
    }

    refresh_and_wait_store(&mut harness, "all role location tabs loaded", |s| {
        [
            "s-main",
            "s-wt",
            "s-notes",
            "s-missing",
            "s-fallback",
            "s-plain",
        ]
        .into_iter()
        .all(|id| s.sessions.iter().any(|chat| chat.session_id == id))
            && s.roles.iter().any(|r| r.id == "r-rei")
            && s.missions.iter().any(|m| m.mission.id == "m-wt")
    });
    wait_until(
        &mut harness.visual,
        "worktree checkouts resolved for s-wt and s-missing",
        |v| {
            store.read_with(v, |s, _| {
                let wt_ok = matches!(
                    s.worktree_checkout_for(&wt_dir_str, Some(&proj.id)),
                    Some(WorktreeCheckout::Git {
                        kind: WorktreeKind::Linked,
                        branch: Some(b),
                        missing: false,
                        ..
                    }) if b == "fix/ci"
                );
                let missing_ok = matches!(
                    s.worktree_checkout_for(&missing_dir_str, Some(&proj.id)),
                    Some(WorktreeCheckout::Git {
                        kind: WorktreeKind::Linked,
                        branch: Some(b),
                        missing: true,
                        ..
                    }) if b == "fix/gone"
                );
                wt_ok && missing_ok
            })
        },
    );

    store.update(&mut harness.visual, |s, cx| {
        s.home_dir = Some(core.app_data_dir.clone());
        for id in [
            "s-main",
            "s-wt",
            "s-notes",
            "s-missing",
            "s-fallback",
            "s-plain",
        ] {
            s.session_statuses
                .insert(id.into(), running_status(Activity::Idle));
        }
        if let Some(m) = s.missions.iter_mut().find(|m| m.mission.id == "m-wt") {
            m.phase = Some(MissionPhase::Working);
            m.any_session_live = true;
            m.mission.cwd = Some(wt_dir_str.clone());
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-main".into(),
                title: "Release notes".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("mwt-slot".into(), running_status(Activity::Working))];
        }
        s.revisions.sessions += 1;
        s.revisions.missions += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Workspace stays compact: main/notes/fallback are 1-line, linked worktree shows SIDEBAR_BRANCH.
    let ws_main_row = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW sidebar-tab-{}", tab_main.id)))
        .expect("Workspace main role row");
    let ws_wt_row = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW sidebar-tab-{}", tab_wt.id)))
        .expect("Workspace worktree role row");
    assert!(
        harness
            .visual
            .debug_bounds(leak_sel(format!("SIDEBAR_BRANCH {}", tab_wt.id)))
            .is_some()
            && harness
                .visual
                .debug_bounds(leak_sel(format!("SIDEBAR_BRANCH {}", tab_main.id)))
                .is_none()
            && harness
                .visual
                .debug_bounds(leak_sel(format!("SIDEBAR_BRANCH {}", tab_notes.id)))
                .is_none()
            && harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", tab_main.id)))
                .is_none(),
        "Workspace keeps main and outside-project role rows compact and shows branch subtitle only for worktrees"
    );
    assert!(
        ws_wt_row.size.height > ws_main_row.size.height,
        "Workspace worktree row is taller than compact main row (main={ws_main_row:?}, wt={ws_wt_row:?})"
    );

    // Switch to Active at 288 px and 220 px: every role chat uses the two-line Active layout.
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    for sidebar_width in [288., 220.] {
        store.update(&mut harness.visual, |s, cx| {
            s.settings.sidebar_width = sidebar_width;
            s.revisions.settings += 1;
            cx.notify();
        });
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();

        let plain_row = harness
            .visual
            .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_plain.id)))
            .expect("Active ordinary session row");
        for tab in [&tab_main, &tab_wt, &tab_notes, &tab_missing, &tab_fallback] {
            let row = harness
                .visual
                .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab.id)))
                .unwrap_or_else(|| {
                    panic!("width={sidebar_width}: missing Active role row {}", tab.id)
                });
            let loc = harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", tab.id)))
                .unwrap_or_else(|| {
                    panic!("width={sidebar_width}: missing ACTIVE_LOCATION {}", tab.id)
                });
            assert!(
                (row.size.height - plain_row.size.height).abs() <= px(1.5),
                "width={sidebar_width}: Active role row {} matches Sessions two-line height (row={row:?}, plain={plain_row:?})",
                tab.id
            );
            assert!(
                loc.right() <= row.right() + px(1.0),
                "width={sidebar_width}: location stays inside row bounds (row={row:?}, loc={loc:?})"
            );
        }
        assert!(
            harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", mission_wt_node.id)))
                .is_some(),
            "width={sidebar_width}: expanded linked mission renders its own Active location line"
        );
        assert!(
            harness
                .visual
                .debug_bounds(leak_sel(format!(
                    "ACTIVE_MISSING_STATUS {}",
                    tab_missing.id
                )))
                .is_some(),
            "width={sidebar_width}: missing worktree keeps ACTIVE_MISSING_STATUS badge under Roles"
        );
        assert!(
            harness
                .visual
                .debug_bounds(leak_sel(format!(
                    "SIDEBAR_MARK_ICON active-{} asset:claude.svg",
                    tab_wt.id
                )))
                .is_some(),
            "width={sidebar_width}: runtime override role chat keeps Claude icon in Active"
        );
    }

    // Verify resolved location strings, tooltips and Settings populated preview parity.
    let tabs = store.read_with(&harness.visual, |s, _| TabSet::from_rows(&s.nodes));
    let ws_view = store.read_with(&harness.visual, |s, _| {
        s.settings.sidebar.view(PresetKind::Projects)
    });
    let active_view = store.read_with(&harness.visual, |s, _| {
        s.settings.sidebar.view(PresetKind::Active)
    });
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let active_proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);
        let role_items = &active_proj.roles[0].visible_items;
        let loc_for = |tab_id: &str| {
            let item = role_items
                .iter()
                .find(|item| item.head.source.node().id == tab_id)
                .unwrap();
            let SidebarRow::Tab { node, members, .. } = &item.head.source else {
                panic!("expected tab");
            };
            let loc = sidebar.tab_location(node, members, cx);
            let tip = sidebar.role_chat_tooltip(node, members, &loc, cx);
            (loc, tip)
        };
        let (main_loc, main_tip) = loc_for(&tab_main.id);
        assert_eq!(main_loc.active_line, "Runner");
        assert_eq!(main_loc.kind, super::location::LocationKind::Folder);
        assert!(main_tip
            .as_deref()
            .is_some_and(|t| t.contains("Codex") && t.contains("Runner")));

        let (wt_loc, wt_tip) = loc_for(&tab_wt.id);
        assert_eq!(wt_loc.active_line, "Runner › fix/ci");
        assert_eq!(wt_loc.kind, super::location::LocationKind::Branch);
        assert!(
            wt_tip.as_deref().is_some_and(|t| t.contains("Claude Code")
                && t.contains("Runner")
                && t.contains("fix/ci")),
            "override worktree tooltip preserves actual runtime, project and branch: {wt_tip:?}"
        );

        let expected_notes = format!("~{}notes", std::path::MAIN_SEPARATOR);
        let (notes_loc, notes_tip) = loc_for(&tab_notes.id);
        assert_eq!(notes_loc.active_line, expected_notes);
        assert_eq!(notes_loc.kind, super::location::LocationKind::Folder);
        assert!(notes_tip
            .as_deref()
            .is_some_and(|t| t.contains("Claude Code") && t.contains(&expected_notes)));

        let (missing_loc, _) = loc_for(&tab_missing.id);
        assert_eq!(
            missing_loc.kind,
            super::location::LocationKind::MissingWorktree
        );
        assert_eq!(
            missing_loc.active_missing,
            Some(("Runner".into(), "fix/gone".into()))
        );

        let (fallback_loc, fallback_tip) = loc_for(&tab_fallback.id);
        assert_eq!(fallback_loc.active_line, "");
        assert_eq!(fallback_loc.kind, super::location::LocationKind::Folder);
        assert_eq!(fallback_tip.as_deref(), Some("Codex"));

        let SidebarPreviewData::Projects {
            projects: ws_preview_projects,
            recents: ws_preview_recents,
            ..
        } = sidebar
            .preview_for_tabs(&tabs, &ws_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Projects preview");
        };
        assert!(
            ws_preview_projects
                .iter()
                .flat_map(|(_, _, rows)| rows.iter())
                .chain(ws_preview_recents.iter())
                .all(|r| r.subtitle.is_none() && r.missions.iter().all(|m| m.subtitle.is_none())),
            "Projects populated preview omits Active location subtitles"
        );

        let SidebarPreviewData::Active {
            roles: active_preview_roles,
            ..
        } = sidebar
            .preview_for_tabs(&tabs, &active_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Active preview");
        };
        let preview_row = |tab_id: &str| {
            active_preview_roles[0]
                .visible_rows
                .iter()
                .find(|r| r.id == tab_id)
                .unwrap()
        };
        let preview_sub = |tab_id: &str| preview_row(tab_id).subtitle.as_deref();
        assert_eq!(preview_sub(&tab_main.id), Some("Runner"));
        assert_eq!(
            preview_row(&tab_main.id)
                .missions
                .iter()
                .find(|m| m.id == mission_wt_node.id)
                .and_then(|m| m.subtitle.as_deref()),
            Some("Runner › fix/ci"),
            "Active populated preview shows a linked mission's distinct worktree location"
        );
        assert_eq!(preview_sub(&tab_wt.id), Some("Runner › fix/ci"));
        assert_eq!(preview_sub(&tab_notes.id), Some(expected_notes.as_str()));
        assert!(
            preview_sub(&tab_missing.id)
                .is_some_and(|s| s.starts_with("Runner › ") && s.contains("fix/gone")),
            "Active populated preview preserves missing worktree text: {:?}",
            preview_sub(&tab_missing.id)
        );
        assert_eq!(preview_sub(&tab_fallback.id), None);
    });
}

#[test]
fn active_pinned_off_linked_role_group_suppresses_pin_grouped_and_shifts_when_ungrouped() {
    let mut f = RoleIconFixture::new();
    set_pinned(&f.core.db, &f.tab_codex, true);
    refresh_and_wait_store(&mut f.harness, "codex linked role tab pinned", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == f.tab_codex && n.pinned_position.is_some())
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .pinned_section = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let m_link_node = f.store.read_with(&f.harness.visual, |s, _| {
        s.nodes
            .iter()
            .find(|n| n.ref_id.as_deref() == Some("m-link"))
            .unwrap()
            .id
            .clone()
    });
    let mark_sel = leak_sel(format!("SIDEBAR_MARK active-{}", f.tab_codex));
    let pin_sel = leak_sel(format!("SIDEBAR_PIN active-{}", f.tab_codex));
    let toggle_sel = leak_sel(format!("LINK_GROUP_TOGGLE {}", f.tab_codex));
    let stub_sel = leak_sel(format!("LINK_STUB {}", f.tab_codex));
    let branch_sel = leak_sel(format!("LINK_BRANCH {} 0", f.tab_codex));
    let flag_sel = leak_sel(format!("SIDEBAR_MARK active-{m_link_node}"));

    // With Roles ON, the hidden individual pin is suppressed: no pin glyph, unshifted connector,
    // and the trailing linked-mission count button stays rendered.
    assert!(
        f.harness.visual.debug_bounds(pin_sel).is_none()
            && f.harness.visual.debug_bounds(toggle_sel).is_some(),
        "Active (Roles on, Pinned off) suppresses leading pin glyph on grouped linked role chat while keeping trailing count button"
    );
    let grouped_mark = f.harness.visual.debug_bounds(mark_sel).unwrap();
    let grouped_stub = f.harness.visual.debug_bounds(stub_sel).unwrap();
    let grouped_branch = f.harness.visual.debug_bounds(branch_sel).unwrap();
    let grouped_flag = f.harness.visual.debug_bounds(flag_sel).unwrap();
    assert!(
        (grouped_stub.center().x - grouped_mark.center().x).abs() <= px(1.0)
            && (f32::from(grouped_flag.left() - grouped_branch.right()) - 3.0).abs() <= 1.5,
        "Grouped linked role chat aligns connector under unshifted runtime mark"
    );

    // Turning Roles OFF in Active restores the individual pin mark in Sessions (with Pinned off)
    // and shifts the connector; inline rename hides the pin and realigns it.
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .roles_section = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness.visual.debug_bounds(pin_sel).is_some()
            && f.harness.visual.debug_bounds(toggle_sel).is_some(),
        "Active (Roles off, Pinned off) shows leading pin glyph and trailing count button on pinned linked chat"
    );
    let pinned_mark = f.harness.visual.debug_bounds(mark_sel).unwrap();
    let pinned_stub = f.harness.visual.debug_bounds(stub_sel).unwrap();
    let pinned_branch = f.harness.visual.debug_bounds(branch_sel).unwrap();
    let pinned_flag = f.harness.visual.debug_bounds(flag_sel).unwrap();
    assert!(
        (pinned_stub.center().x - pinned_mark.center().x).abs() <= px(1.0)
            && (f32::from(pinned_flag.left() - pinned_branch.right()) - 3.0).abs() <= 1.5,
        "Ungrouped pinned linked chat keeps connector aligned under shifted mark"
    );

    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.begin_sidebar_rename(
                super::SidebarRenameTarget::Tab {
                    node_id: f.tab_codex.clone(),
                    original: "Route changes".into(),
                    session_id: Some("s-codex".into()),
                },
                "Route changes".into(),
                crate::i18n::text("sidebar.rename_chat_placeholder").into(),
                window,
                cx,
            );
        });
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness.visual.debug_bounds(pin_sel).is_none()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_RENAME {}", f.tab_codex)))
                .is_some()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", f.tab_codex)))
                .is_some(),
        "Inline rename hides pin while keeping rename input and location visible"
    );
    let rename_mark = f.harness.visual.debug_bounds(mark_sel).unwrap();
    let rename_stub = f.harness.visual.debug_bounds(stub_sel).unwrap();
    let rename_branch = f.harness.visual.debug_bounds(branch_sel).unwrap();
    let rename_flag = f.harness.visual.debug_bounds(flag_sel).unwrap();
    assert!(
        pinned_mark.left() - rename_mark.left() > px(12.0)
            && (rename_stub.center().x - rename_mark.center().x).abs() <= px(1.0)
            && (f32::from(rename_flag.left() - rename_branch.right()) - 3.0).abs() <= 1.5,
        "Inline rename realigns connector and mission flag under unshifted mark"
    );
}

#[test]
fn active_role_chat_pointer_drag_links_unlinks_and_ungrouped_unpins() {
    let mut f = RoleIconFixture::new();
    let m_free_node = insert_mission(
        &f.core.db,
        "m-free",
        "Standalone check",
        "2026-12-17T02:30:00Z",
        None,
        None,
    );
    refresh_and_wait_store(&mut f.harness, "standalone mission loaded", |s| {
        s.missions.iter().any(|m| m.mission.id == "m-free")
            && s.nodes.iter().any(|n| n.id == m_free_node.id)
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
        // Include stopped missions so background refreshes from drag commits never drop DB-only
        // test missions out of Active view while dragging.
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = true;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    // 1. With Roles ON, tab_pinned lives under ROLES (not PINNED), and dragging a standalone
    // mission onto an Active role chat links it under that role chat.
    assert!(f
        .harness
        .visual
        .debug_bounds("ACTIVE_SECTION pinned")
        .is_none());
    let free_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", m_free_node.id)))
        .expect("standalone mission in Active MISSIONS");
    pointer_begin(&mut f.harness.visual, free_row.center());
    // Re-read after pointer_begin because dragging when PINNED is empty reveals Drop to pin above ROLES.
    let claude_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_claude)))
        .expect("role chat in Active ROLES");
    f.harness.visual.simulate_mouse_move(
        claude_row.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!("SIDEBAR_LINK_DROP {}", f.tab_claude)))
            .is_some(),
        "dragging standalone mission over Active role chat shows link drop overlay"
    );
    pointer_drop(&mut f.harness.visual, claude_row.center());
    wait_until(
        &mut f.harness.visual,
        "standalone mission linked to Active role chat",
        |v| {
            f.store.read_with(v, |s, _| {
                s.missions
                    .iter()
                    .find(|m| m.mission.id == "m-free")
                    .and_then(|m| m.mission.linked_chat.as_ref())
                    .is_some_and(|chat| chat.session_id == "s-claude")
            }) && v
                .debug_bounds(leak_sel(format!("ACTIVE_LINK_GROUP {}", f.tab_claude)))
                .is_some()
                && v.debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", m_free_node.id)))
                    .is_some()
        },
    );

    // 2. Dragging the linked mission over its own Active role group clears drop target; dropping on MISSIONS unlinks.
    let linked_free_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", m_free_node.id)))
        .expect("m-free rendered inside Active ROLES link group");
    pointer_begin(&mut f.harness.visual, linked_free_row.center());
    let claude_head = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_claude)))
        .expect("linked role chat head");
    f.harness.visual.simulate_mouse_move(
        claude_head.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
    f.sidebar.read_with(&f.harness.visual, |sidebar, _| {
        assert!(
            sidebar.link_drop.is_none()
                && sidebar.active_drop.is_none()
                && sidebar.drop_target.is_none(),
            "dragging a linked mission over its own Active role group arms no drop"
        );
    });
    let empty_missions = f
        .harness
        .visual
        .debug_bounds("ACTIVE_EMPTY_SECTION_DROP missions")
        .expect("dragging linked mission reveals empty Active MISSIONS drop zone");
    pointer_drop(&mut f.harness.visual, empty_missions.center());
    wait_until(
        &mut f.harness.visual,
        "linked mission unlinked via Active MISSIONS drop zone",
        |v| {
            f.store.read_with(v, |s, _| {
                s.missions
                    .iter()
                    .find(|m| m.mission.id == "m-free")
                    .is_some_and(|m| m.mission.linked_chat.is_none())
            })
        },
    );

    // 3. Turning Roles OFF restores tab_pinned into Active PINNED and allows unpinning onto Sessions.
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .roles_section = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let pinned_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_pinned)))
        .expect("pinned role chat restored to Active PINNED when Roles is off");
    let plain_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_plain)))
        .expect("ordinary chat in Active Sessions");
    pointer_begin(&mut f.harness.visual, pinned_row.center());
    f.harness.visual.simulate_mouse_move(
        plain_row.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
    pointer_drop(&mut f.harness.visual, plain_row.center());
    wait_until(
        &mut f.harness.visual,
        "ungrouped pinned role chat unpinned onto Sessions",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .find(|n| n.id == f.tab_pinned)
                    .is_some_and(|n| n.pinned_position.is_none())
            })
        },
    );
}

#[test]
fn layout_role_rows_pairs_consecutive_collapsed_roles_at_240px_and_above() {
    use super::roles::{layout_role_rows, RoleLayoutRow, ROLE_PAIR_MIN_WIDTH};

    assert_eq!(ROLE_PAIR_MIN_WIDTH, 240.);
    let five_collapsed = [true, true, true, true, true];
    for narrow in [220., 239., 239.9] {
        assert_eq!(
            layout_role_rows(&five_collapsed, narrow),
            vec![
                RoleLayoutRow::Full(0),
                RoleLayoutRow::Full(1),
                RoleLayoutRow::Full(2),
                RoleLayoutRow::Full(3),
                RoleLayoutRow::Full(4),
            ],
            "sidebar width {narrow} (< 240) must use one column"
        );
    }
    for wide in [240., 288., 480.] {
        assert_eq!(
            layout_role_rows(&five_collapsed, wide),
            vec![
                RoleLayoutRow::Pair(0, 1),
                RoleLayoutRow::Pair(2, 3),
                RoleLayoutRow::Full(4),
            ],
            "sidebar width {wide} (>= 240) pairs consecutive collapsed roles with odd tail full width"
        );
    }
    assert_eq!(
        layout_role_rows(&[false, true, true, true, true], 288.),
        vec![
            RoleLayoutRow::Full(0),
            RoleLayoutRow::Pair(1, 2),
            RoleLayoutRow::Pair(3, 4),
        ]
    );
    assert_eq!(
        layout_role_rows(&[true, false, true, true, true], 240.),
        vec![
            RoleLayoutRow::Full(0),
            RoleLayoutRow::Full(1),
            RoleLayoutRow::Pair(2, 3),
            RoleLayoutRow::Full(4),
        ]
    );
    assert_eq!(
        layout_role_rows(&[true, false, true, false], 288.),
        vec![
            RoleLayoutRow::Full(0),
            RoleLayoutRow::Full(1),
            RoleLayoutRow::Full(2),
            RoleLayoutRow::Full(3),
        ]
    );
    assert_eq!(
        layout_role_rows(&[true], 288.),
        vec![RoleLayoutRow::Full(0)]
    );
    assert!(layout_role_rows(&[], 288.).is_empty());
}

#[test]
fn active_role_grid_pairs_at_240_reflows_stacks_actions_and_preserves_keyboard_order() {
    let mut harness = open_shell_harness(1160., 860.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });

    let proj = runner_daemon::repo::project::create(
        &core.db.get().unwrap(),
        "Runner",
        Some("/tmp/repo-role-grid"),
    )
    .unwrap();
    let proj_node =
        runner_daemon::repo::node::ensure_project_node(&core.db.get().unwrap(), &proj.id)
            .unwrap()
            .id;

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_role(
        &core.db,
        "r-rev",
        "reviewer",
        "Principal Distributed Systems Architecture Reviewer",
    );
    insert_role(&core.db, "r-sage", "sage", "Sage");
    insert_role(&core.db, "r-scout", "scout", "Scout");
    insert_role(&core.db, "r-writer", "writer", "Writer");

    for (sid, title, runtime, role_id, status) in [
        (
            "s-rei-1",
            "Release notes",
            "codex",
            Some("r-rei"),
            "running",
        ),
        (
            "s-rei-2",
            "Ship checklist",
            "claude-code",
            Some("r-rei"),
            "running",
        ),
        (
            "s-rei-3",
            "Draft outline",
            "claude-code",
            Some("r-rei"),
            "running",
        ),
        (
            "s-rev-1",
            "Route changes",
            "codex",
            Some("r-rev"),
            "running",
        ),
        (
            "s-rev-2",
            "Layout review",
            "codex",
            Some("r-rev"),
            "running",
        ),
        (
            "s-sage-1",
            "Architecture notes",
            "claude-code",
            Some("r-sage"),
            "running",
        ),
        (
            "s-scout-1",
            "Log sweep",
            "codex",
            Some("r-scout"),
            "running",
        ),
        (
            "s-scout-2",
            "Old trace",
            "codex",
            Some("r-scout"),
            "stopped",
        ),
        (
            "s-writer-1",
            "Changelog draft",
            "claude-code",
            Some("r-writer"),
            "running",
        ),
        (
            "s-plain",
            "Desktop refactor",
            "claude-code",
            None,
            "running",
        ),
    ] {
        insert_chat_session(
            &core.db,
            sid,
            status,
            runtime,
            title,
            role_id,
            Some(&proj.id),
            Some("/tmp/repo-role-grid"),
        );
    }

    let tab_rei_1 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Release notes",
        &["s-rei-1"],
        0,
        "2026-12-17T01:00:00Z",
        None,
    );
    let _tab_rei_2 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Ship checklist",
        &["s-rei-2"],
        1,
        "2026-12-17T02:00:00Z",
        None,
    );
    let _tab_rei_3 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Draft outline",
        &["s-rei-3"],
        2,
        "2026-12-17T03:00:00Z",
        None,
    );
    let _tab_rev_1 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Route changes",
        &["s-rev-1"],
        3,
        "2026-12-17T04:00:00Z",
        None,
    );
    let _tab_rev_2 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Layout review",
        &["s-rev-2"],
        4,
        "2026-12-17T05:00:00Z",
        None,
    );
    let _tab_sage_1 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Architecture notes",
        &["s-sage-1"],
        5,
        "2026-12-17T06:00:00Z",
        None,
    );
    let _tab_scout_1 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Log sweep",
        &["s-scout-1"],
        6,
        "2026-12-17T07:00:00Z",
        None,
    );
    let _tab_scout_2 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Old trace",
        &["s-scout-2"],
        7,
        "2026-12-17T08:00:00Z",
        None,
    );
    let _tab_writer_1 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Changelog draft",
        &["s-writer-1"],
        8,
        "2026-12-17T09:00:00Z",
        None,
    );
    let tab_plain = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Desktop refactor",
        &["s-plain"],
        9,
        "2026-12-17T10:00:00Z",
        None,
    );
    let _mission_node = insert_mission(
        &core.db,
        "m-rei",
        "Verify release",
        "2026-12-17T02:05:00Z",
        Some(&proj.id),
        Some("s-rei-2"),
    );

    refresh_and_wait_store(&mut harness, "role grid fixture loaded", |s| {
        s.roles.len() >= 5
            && s.sessions.iter().any(|c| c.session_id == "s-writer-1")
            && s.missions.iter().any(|m| m.mission.id == "m-rei")
    });
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_rei_1.id, "s-rei-1", window, cx);
    });
    store.update(&mut harness.visual, |s, cx| {
        for id in [
            "s-rei-1",
            "s-rei-2",
            "s-rei-3",
            "s-rev-1",
            "s-rev-2",
            "s-writer-1",
            "s-plain",
        ] {
            s.session_statuses
                .insert(id.into(), running_status(Activity::Idle));
        }
        s.session_statuses
            .insert("s-sage-1".into(), approval_status("ask-sage"));
        let mut scout_unread = running_status(Activity::Idle);
        scout_unread.unread_since = Some(20);
        s.session_statuses.insert("s-scout-1".into(), scout_unread);
        if let Some(m) = s.missions.iter_mut().find(|m| m.mission.id == "m-rei") {
            m.phase = Some(MissionPhase::NeedsYou);
            m.pending_ask_count = 1;
            m.any_session_live = true;
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-rei-2".into(),
                title: "Ship checklist".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("mr-slot".into(), approval_status("ask-rei"))];
        }
        s.settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        s.settings.sidebar_width = 288.;
        s.revisions.sessions += 1;
        s.revisions.missions += 1;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Expanded Option C headers: 44 px, counts exclude linked missions & filtered chats, no section + or role pin.
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_NEW_ROLE_CHAT")
            .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PIN:r-rei")
                .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
                .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rei:3 chats")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rev:2 chats")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-sage:1 chat")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-scout:1 chat")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-writer:1 chat")
                .is_some(),
        "expanded Active roles show localized counts excluding linked missions and filtered-out chats, with no section + or pin action"
    );
    for key in ["r-rei", "r-rev", "r-sage", "r-scout", "r-writer"] {
        let h = harness
            .visual
            .debug_bounds(leak_sel(format!("SIDEBAR_ROLE:{key}")))
            .unwrap();
        assert!(
            (f32::from(h.size.height) - 44.).abs() < 0.5,
            "expanded role {key} must be 44 px tall (got {h:?})"
        );
    }

    // Localized Chinese counts render when zh-Hans locale is active.
    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        sidebar.update(&mut harness.visual, |_, cx| cx.notify());
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();
        assert!(
            harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rei:3 个对话")
                .is_some()
                && harness
                    .visual
                    .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-sage:1 个对话")
                    .is_some(),
            "zh-Hans renders localized role chat counts"
        );
    });
    sidebar.update(&mut harness.visual, |_, cx| cx.notify());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Collapse all 5 roles at 288 px -> [r-rei, r-rev], [r-sage, r-scout], unpaired full-width r-writer.
    store.update(&mut harness.visual, |s, cx| {
        for key in ["r-rei", "r-rev", "r-sage", "r-scout", "r-writer"] {
            s.settings.sidebar_collapsed_roles.insert(key.into());
        }
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    let pair1 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_PAIR:r-rei:r-rev")
        .expect("288px pairs first two collapsed roles");
    let pair2 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_PAIR:r-sage:r-scout")
        .expect("288px pairs third and fourth collapsed roles");
    let rei_288 = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    let rev_288 = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").unwrap();
    let writer_288 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-writer")
        .unwrap();
    assert!(
        (rei_288.size.width - rev_288.size.width).abs() <= px(1.)
            && rei_288.right() < rev_288.left()
            && (f32::from(rei_288.size.height) - 44.).abs() < 0.5
            && (f32::from(rev_288.size.height) - 44.).abs() < 0.5
            && (writer_288.size.width - pair1.size.width).abs() <= px(1.)
            && pair1.bottom() <= pair2.top()
            && pair2.bottom() <= writer_288.top(),
        "288px pairs consecutive collapsed roles equally left-to-right and gives unpaired odd role full row"
    );
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_GROUP:r-rei:selected=true")
            .is_some(),
        "collapsed Rei preserves selection highlight (selected=false bounds: {:?})",
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_GROUP:r-rei:selected=false")
    );
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-rei")
            .is_some(),
        "collapsed Rei preserves urgent rollup from its folded linked mission"
    );
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-rev")
            .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-writer")
                .is_none(),
        "idle collapsed roles omit empty attention (rev={:?}, writer={:?})",
        harness.visual.debug_bounds("SIDEBAR_ROLE_ATTENTION:r-rev"),
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-writer"),
    );

    // At 240 px, pairs remain active; focusing Rei stacks + OVER activity with no overlap.
    store.update(&mut harness.visual, |s, cx| {
        s.settings.sidebar_width = 240.;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_PAIR:r-rei:r-rev")
            .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_ADD:r-rei")
                .is_none(),
        "240px keeps collapsed pairs and hides + at rest"
    );
    let (rei_header_focus, rei_toggle_focus, rei_add_focus) = sidebar
        .read_with(&harness.visual, |s, _| s.role_action_focus_handles("r-rei"))
        .unwrap();
    let (rev_header_focus, rev_toggle_focus, rev_add_focus) = sidebar
        .read_with(&harness.visual, |s, _| s.role_action_focus_handles("r-rev"))
        .unwrap();
    harness.visual.update(|window, cx| {
        window.focus(&rei_header_focus, cx);
        window.refresh();
    });
    harness.visual.run_until_parked();
    let rei_240 = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    let rei_name_240 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-rei")
        .unwrap();
    let rei_count_240 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_COUNT:r-rei")
        .unwrap();
    let rei_add_240 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-rei")
        .expect("focusing paired Rei reveals +");
    let rei_attn_240 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-rei")
        .expect("paired Rei keeps activity alongside +");
    let shaped_meta_width = |visual: &mut VisualTestContext, text: &str| -> gpui::Pixels {
        let owned = text.to_owned();
        visual.update(|window, _| {
            let style = window.text_style();
            let font_size = crate::theme::text_meta().to_pixels(window.rem_size());
            window
                .text_system()
                .shape_line(
                    owned.into(),
                    font_size,
                    &[gpui::TextRun {
                        len: text.len(),
                        font: style.font(),
                        color: crate::theme::faint(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                )
                .width
        })
    };
    assert!(
        rei_add_240.bottom() <= rei_attn_240.top()
            && rei_name_240.right() <= rei_add_240.left()
            && rei_count_240.right() <= rei_attn_240.left()
            && rei_240.contains(&rei_add_240.center())
            && rei_240.contains(&rei_attn_240.center()),
        "tight pair at 240px stacks + above activity without overlapping name or count (header={rei_240:?}, name={rei_name_240:?}, count={rei_count_240:?}, add={rei_add_240:?}, attn={rei_attn_240:?})"
    );
    // At 240 px, paired cells leave >= 48 px for the count box even with stacked + and activity,
    // fitting real Core Text widths for "3 chats" (38.2 px), "12 chats" (42.5 px), "1 个对话"
    // (40.6 px), "3 个对话" (42.9 px) and "12 个对话" (47.3 px) as well as MockTextSystem "3 chats".
    assert!(
        rei_count_240.size.width >= px(47.5)
            && rei_count_240.size.width >= shaped_meta_width(&mut harness.visual, "3 chats"),
        "240px focused/active paired count box ({:?}) must fit localized EN/zh-Hans counts without truncation (shaped `3 chats`={:?})",
        rei_count_240.size.width,
        shaped_meta_width(&mut harness.visual, "3 chats")
    );
    let rev_name_240 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-rev")
        .unwrap();
    assert!(
        rev_name_240.size.width >= px(60.),
        "idle paired Reviewer at 240px keeps full resting width ({:?})",
        rev_name_240.size.width
    );
    // Activate AccessKit so GPUI builds the live accessibility tree for role controls.
    harness.visual.simulate_accessibility_activation();
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let focused_a11y_node = |visual: &mut VisualTestContext| -> serde_json::Value {
        let json: serde_json::Value = serde_json::from_str(
            &visual
                .update(|window, _| window.debug_a11y_tree_json())
                .expect("a11y tree captured"),
        )
        .unwrap();
        let focus_id = json["gpui_focus"]
            .as_str()
            .expect("focused element must have an AccessKit node");
        json["nodes"][focus_id].clone()
    };
    let has_action = |node: &serde_json::Value, action: &str| -> bool {
        node["aria"]["on_action"]
            .as_array()
            .is_some_and(|actions| actions.iter().any(|entry| entry.as_str() == Some(action)))
    };

    let rei_header_a11y = focused_a11y_node(&mut harness.visual);
    assert!(
        rei_header_a11y["aria"]["role"].as_str() == Some("ListItem")
            && rei_header_a11y["aria"]["label"].as_str() == Some("Rei · 3 chats")
            && has_action(&rei_header_a11y, "Click")
            && has_action(&rei_header_a11y, "Focus"),
        "focused Rei role header exposes named navigable AccessKit node: {rei_header_a11y}"
    );

    crate::i18n::testing::with_locale(crate::i18n::Locale::SimplifiedChinese, || {
        sidebar.update(&mut harness.visual, |_, cx| cx.notify());
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();
        let rei_count_zh = harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_COUNT:r-rei")
            .unwrap();
        let needed_zh = shaped_meta_width(&mut harness.visual, "3 个对话");
        assert!(
            harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rei:3 个对话")
                .is_some()
                && rei_count_zh.size.width >= px(47.5)
                && rei_count_zh.size.width >= needed_zh,
            "240px focused/active paired zh-Hans count (`3 个对话`, shaped={needed_zh:?}) must fit without clipping (box={rei_count_zh:?})"
        );
        let a11y_zh: serde_json::Value = serde_json::from_str(
            &harness
                .visual
                .update(|window, _| window.debug_a11y_tree_json())
                .expect("zh-Hans a11y tree captured"),
        )
        .unwrap();
        let zh_labels: Vec<&str> = a11y_zh["nodes"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(|node| node["aria"]["label"].as_str())
            .collect();
        assert!(
            zh_labels.contains(&"Rei · 3 个对话")
                && zh_labels.contains(&"展开 Rei")
                && zh_labels.contains(&"新建 Rei 对话"),
            "zh-Hans AccessKit tree exposes localized role header, disclosure, and add labels: {zh_labels:?}"
        );
    });
    sidebar.update(&mut harness.visual, |_, cx| cx.notify());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Real Tab and Shift+Tab keyboard traversal follows left-to-right handle order across paired roles,
    // and each focused role control exposes a named, actionable AccessKit node.
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .update(|window, _| rei_toggle_focus.is_focused(window)),
        "Tab from Rei header moves to Rei chevron toggle"
    );
    let rei_toggle_a11y = focused_a11y_node(&mut harness.visual);
    assert!(
        rei_toggle_a11y["aria"]["role"].as_str() == Some("DisclosureTriangle")
            && rei_toggle_a11y["aria"]["label"].as_str() == Some("Expand Rei")
            && rei_toggle_a11y["aria"]["expanded"].as_bool() == Some(false)
            && has_action(&rei_toggle_a11y, "Click")
            && has_action(&rei_toggle_a11y, "Focus"),
        "focused Rei disclosure exposes named collapsed DisclosureTriangle node: {rei_toggle_a11y}"
    );
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .update(|window, _| rei_add_focus.is_focused(window)),
        "Tab from Rei toggle moves to Rei +"
    );
    let rei_add_a11y = focused_a11y_node(&mut harness.visual);
    assert!(
        rei_add_a11y["aria"]["role"].as_str() == Some("Button")
            && rei_add_a11y["aria"]["label"].as_str() == Some("New Rei chat")
            && has_action(&rei_add_a11y, "Click")
            && has_action(&rei_add_a11y, "Focus"),
        "focused Rei + exposes named actionable Button node: {rei_add_a11y}"
    );
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .update(|window, _| rev_header_focus.is_focused(window)),
        "Tab from Rei + moves left-to-right to paired Reviewer header"
    );
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .update(|window, _| rev_toggle_focus.is_focused(window)),
        "Tab from Reviewer header moves to Reviewer toggle"
    );
    harness.visual.simulate_keystrokes("tab");
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .update(|window, _| rev_add_focus.is_focused(window)),
        "Tab from Reviewer toggle moves to Reviewer +"
    );
    // Shift+Tab back across Reviewer into Rei's + reveals Rei's + immediately.
    for _ in 0..3 {
        harness.visual.simulate_keystrokes("shift-tab");
        harness.visual.run_until_parked();
    }
    assert!(
        harness
            .visual
            .update(|window, _| rei_add_focus.is_focused(window))
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_ADD:r-rei")
                .is_some(),
        "Shift+Tab from Reviewer header lands on Rei + and reveals it"
    );

    // At 1.5× zoom with 240 logical px sidebar width, pairs stay intact and scale cleanly.
    store.update(&mut harness.visual, |s, cx| {
        s.settings.app_zoom = 1.5;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let zoomed_rei = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_PAIR:r-rei:r-rev")
            .is_some()
            && (f32::from(zoomed_rei.size.height) - 66.).abs() < 1.0,
        "240 logical px at 1.5x zoom keeps two-column pairs with 66px scaled role headers (got {zoomed_rei:?})"
    );
    store.update(&mut harness.visual, |s, cx| {
        s.settings.app_zoom = 1.0;
        s.revisions.settings += 1;
        cx.notify();
    });

    // At 239 px and 220 px (< 240), roles switch to one column with horizontal [attention, +].
    for narrow in [239., 220.] {
        store.update(&mut harness.visual, |s, cx| {
            s.settings.sidebar_width = narrow;
            s.revisions.settings += 1;
            cx.notify();
        });
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();
        assert!(
            harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PAIR:r-rei:r-rev")
                .is_none()
                && harness
                    .visual
                    .debug_bounds("SIDEBAR_ROLE_PAIR:r-sage:r-scout")
                    .is_none(),
            "width {narrow} (< 240) uses one column"
        );
        let sage_h = harness.visual.debug_bounds("SIDEBAR_ROLE:r-sage").unwrap();
        let rei_h = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
        assert!(
            (sage_h.size.width - rei_h.size.width).abs() <= px(1.) && rei_h.bottom() < sage_h.top(),
            "single-column roles at {narrow}px span equal full width"
        );
    }
    let (sage_header_focus, _, _) = sidebar
        .read_with(&harness.visual, |s, _| {
            s.role_action_focus_handles("r-sage")
        })
        .unwrap();
    harness.visual.update(|window, cx| {
        window.focus(&sage_header_focus, cx);
        window.refresh();
    });
    harness.visual.run_until_parked();
    let sage_220 = harness.visual.debug_bounds("SIDEBAR_ROLE:r-sage").unwrap();
    let sage_name_220 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-sage")
        .unwrap();
    let sage_attn_220 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-sage")
        .unwrap();
    let sage_add_220 = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-sage")
        .unwrap();
    assert!(
        sage_name_220.right() <= sage_attn_220.left()
            && sage_attn_220.right() <= sage_add_220.left()
            && (sage_attn_220.center().y - sage_add_220.center().y).abs() < px(2.)
            && sage_220.contains(&sage_add_220.center()),
        "220px single-column places activity horizontally beside + (attn={sage_attn_220:?}, add={sage_add_220:?})"
    );

    // Reflow at 288 px on fold/expand, launcher expansion, and status filtering.
    store.update(&mut harness.visual, |s, cx| {
        s.settings.sidebar_width = 288.;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let rei_toggle = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_TOGGLE:r-rei")
        .unwrap();
    harness
        .visual
        .simulate_click(rei_toggle.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rei")
            .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PAIR:r-rev:r-sage")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PAIR:r-scout:r-writer")
                .is_some(),
        "expanding Rei spans Rei full width and reflows remaining 4 collapsed roles into [Reviewer, Sage] and [Scout, Writer]"
    );
    let expanded_rei_toggle_a11y = focused_a11y_node(&mut harness.visual);
    assert!(
        expanded_rei_toggle_a11y["aria"]["role"].as_str() == Some("DisclosureTriangle")
            && expanded_rei_toggle_a11y["aria"]["label"].as_str() == Some("Collapse Rei")
            && expanded_rei_toggle_a11y["aria"]["expanded"].as_bool() == Some(true),
        "expanded Rei disclosure updates accessible label and expanded state: {expanded_rei_toggle_a11y}"
    );

    // Launcher expansion via hovered + on paired Reviewer expands Reviewer to full width,
    // puts dashed New tab first without inflating its chat count, and reflows remaining roles.
    let rev_header = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").unwrap();
    harness
        .visual
        .simulate_mouse_move(rev_header.center(), None, gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let rev_add = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-rev")
        .expect("hovering paired Reviewer reveals +");
    harness
        .visual
        .simulate_click(rev_add.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert_launcher_under_role(&mut harness.visual, "r-rev");
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rev:2 chats")
            .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PAIR:r-sage:r-scout")
                .is_some(),
        "launcher expansion spans Reviewer full width, excludes New tab from count, and pairs [Sage, Scout]"
    );
    harness.act(|root, window, cx| {
        root.close_launcher_page(window, cx);
    });

    // Filtering updates counts and reflows pairs cleanly when a middle role disappears.
    store.update(&mut harness.visual, |s, cx| {
        s.settings.sidebar_collapsed_roles.insert("r-rei".into());
        s.settings.sidebar_collapsed_roles.insert("r-rev".into());
        s.settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = true;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-scout:2 chats")
            .is_some(),
        "turning Stopped on updates Scout's matching direct chat count to 2 chats"
    );

    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .statuses
            .stopped = false;
        for sid in ["s-rev-1", "s-rev-2"] {
            if let Some(chat) = s.sessions.iter_mut().find(|c| c.session_id == sid) {
                chat.status = SessionStatus::Stopped;
            }
        }
        s.revisions.sessions += 1;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PAIR:r-rei:r-sage")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PAIR:r-scout:r-writer")
                .is_some(),
        "filtering out Reviewer leaves no ghost role and reflows remaining 4 collapsed roles into [Rei, Sage] and [Scout, Writer]"
    );

    // Selecting Desktop refactor then pressing Enter on Rei header navigates back to Rei's last viewed chat.
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_plain.id, "s-plain", window, cx);
    });
    let (rei_header_focus, _, _) = sidebar
        .read_with(&harness.visual, |s, _| s.role_action_focus_handles("r-rei"))
        .unwrap();
    harness.visual.update(|window, cx| {
        window.focus(&rei_header_focus, cx);
        window.refresh();
    });
    harness.visual.run_until_parked();
    harness.visual.simulate_keystrokes("enter");
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(
            root.tabs.active().map(|t| t.id.as_str()),
            Some(tab_rei_1.id.as_str()),
            "Enter on focused role header navigates to the last viewed eligible chat"
        );
    });
}

#[test]
fn legacy_saved_role_pins_stay_inert_and_non_destructive_locally_and_in_settings_preview() {
    let mut harness = open_shell_harness(1100., 860.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });

    let proj = runner_daemon::repo::project::create(
        &core.db.get().unwrap(),
        "Runner",
        Some("/tmp/repo-legacy-role-pins"),
    )
    .unwrap();
    let proj_node =
        runner_daemon::repo::node::ensure_project_node(&core.db.get().unwrap(), &proj.id)
            .unwrap()
            .id;

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_role(&core.db, "r-rev", "reviewer", "Reviewer");
    insert_role(&core.db, "r-stopped", "stopped-role", "Stopped Role");

    insert_chat_session(
        &core.db,
        "s-rei-1",
        "running",
        "claude-code",
        "Ship checklist",
        Some("r-rei"),
        Some(&proj.id),
        Some("/tmp/repo-legacy-role-pins"),
    );
    insert_chat_session(
        &core.db,
        "s-rei-2",
        "running",
        "codex",
        "Release notes",
        Some("r-rei"),
        Some(&proj.id),
        Some("/tmp/repo-legacy-role-pins"),
    );
    insert_chat_session(
        &core.db,
        "s-rev-1",
        "running",
        "codex",
        "Route changes",
        Some("r-rev"),
        Some(&proj.id),
        Some("/tmp/repo-legacy-role-pins"),
    );
    insert_chat_session(
        &core.db,
        "s-stopped",
        "stopped",
        "codex",
        "Stopped review",
        Some("r-stopped"),
        Some(&proj.id),
        Some("/tmp/repo-legacy-role-pins"),
    );
    insert_chat_session(
        &core.db,
        "s-plain",
        "running",
        "claude-code",
        "Desktop refactor",
        None,
        Some(&proj.id),
        Some("/tmp/repo-legacy-role-pins"),
    );

    let tab_rei_1 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Ship checklist",
        &["s-rei-1"],
        0,
        "2026-12-17T01:00:00Z",
        None,
    );
    let tab_rei_2 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Release notes",
        &["s-rei-2"],
        1,
        "2026-12-17T02:00:00Z",
        None,
    );
    let tab_rev_1 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Route changes",
        &["s-rev-1"],
        2,
        "2026-12-17T03:00:00Z",
        None,
    );
    let tab_stopped = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Stopped review",
        &["s-stopped"],
        3,
        "2026-12-17T04:00:00Z",
        None,
    );
    let tab_plain = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Desktop refactor",
        &["s-plain"],
        4,
        "2026-12-17T05:00:00Z",
        None,
    );
    // Pin an ordinary chat, a live role chat, and a stopped role chat in Projects.
    set_pinned(&core.db, &tab_plain.id, true);
    set_pinned(&core.db, &tab_rei_1.id, true);
    set_pinned(&core.db, &tab_stopped.id, true);

    refresh_and_wait_store(&mut harness, "legacy role pins fixture loaded", |s| {
        ["s-rei-1", "s-rei-2", "s-rev-1", "s-stopped", "s-plain"]
            .into_iter()
            .all(|id| s.sessions.iter().any(|c| c.session_id == id))
            && s.roles.len() >= 3
    });
    // Seed legacy saved whole-role pins covering live, stopped, and nonexistent roles.
    store.update(&mut harness.visual, |s, cx| {
        for id in ["s-rei-1", "s-rei-2", "s-rev-1", "s-plain"] {
            s.session_statuses
                .insert(id.into(), running_status(Activity::Idle));
        }
        s.settings.sidebar_pinned_roles =
            vec!["r-rei".into(), "r-stopped".into(), "r-nonexistent".into()];
        s.settings
            .sidebar
            .select(SidebarSelection::View(PresetKind::Active));
        s.revisions.sessions += 1;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    let active_pinned = harness
        .visual
        .debug_bounds("ACTIVE_SECTION pinned")
        .expect("Active PINNED shows ordinary Desktop refactor");
    let active_roles = harness
        .visual
        .debug_bounds("ACTIVE_SECTION roles")
        .expect("Active ROLES holds all live roles");
    let plain_b = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_plain.id)))
        .unwrap();
    let rei_b = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    let rev_b = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").unwrap();
    assert!(
        active_pinned.contains(&plain_b.center())
            && !active_pinned.contains(&rei_b.center())
            && active_roles.contains(&rei_b.center())
            && active_roles.contains(&rev_b.center())
            && rei_b.bottom() <= rev_b.top()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE:r-stopped")
                .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE:r-nonexistent")
                .is_none()
            && harness
                .visual
                .debug_bounds(leak_sel(format!("SIDEBAR_PIN active-{}", tab_rei_1.id)))
                .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PIN:r-rei")
                .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
                .is_none()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rei:2 chats")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rev:1 chat")
                .is_some(),
        "legacy saved role pins never move roles into PINNED, create empty groups, or force filtered chats visible"
    );

    // Unpinning the only ordinary pin hides PINNED completely despite legacy sidebar_pinned_roles.
    set_pinned(&core.db, &tab_plain.id, false);
    refresh_and_wait_store(&mut harness, "Desktop refactor unpinned", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_plain.id)
            .is_some_and(|n| n.pinned_position.is_none())
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("ACTIVE_SECTION pinned")
            .is_none(),
        "PINNED stays hidden when no ordinary items are pinned even if legacy sidebar_pinned_roles is populated"
    );

    // Turning Roles off restores Ship checklist's individual pin into PINNED; turning Roles back
    // on returns it to ROLES while keeping legacy sidebar_pinned_roles untouched (non-destructive).
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .roles_section = false;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("ACTIVE_SECTION pinned")
            .is_some()
            && harness
                .visual
                .debug_bounds("ACTIVE_SECTION roles")
                .is_none()
            && harness
                .visual
                .debug_bounds(leak_sel(format!("SIDEBAR_PIN active-{}", tab_rei_1.id)))
                .is_some(),
        "Active with Roles off restores saved individual role-chat pin into PINNED"
    );
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .roles_section = true;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    store.read_with(&harness.visual, |s, _| {
        assert_eq!(
            s.settings.sidebar_pinned_roles,
            vec![
                "r-rei".to_owned(),
                "r-stopped".to_owned(),
                "r-nonexistent".to_owned()
            ],
            "legacy sidebar_pinned_roles is preserved non-destructively"
        );
        assert!(
            s.nodes
                .iter()
                .find(|n| n.id == tab_rei_1.id)
                .is_some_and(|n| n.pinned_position.is_some())
                && s.nodes
                    .iter()
                    .find(|n| n.id == tab_rei_2.id)
                    .is_some_and(|n| n.pinned_position.is_none()),
            "individual pins are never altered by legacy role pins"
        );
    });

    // Archiving Reviewer's last eligible chat removes Reviewer with no ghost role.
    {
        let conn = core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET archived_at = '2026-12-18T00:00:00Z' WHERE id = 's-rev-1'",
            [],
        )
        .unwrap();
        runner_daemon::repo::node::delete(&conn, &tab_rev_1.id).unwrap();
    }
    refresh_and_wait_store(&mut harness, "Reviewer last chat archived", |s| {
        !s.nodes.iter().any(|n| n.id == tab_rev_1.id)
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").is_none(),
        "archiving a role's last eligible chat leaves no ghost role"
    );

    // Populated Settings -> Left sidebar preview mirrors Active (no role pins, count shown)
    // and Reset defaults keeps Active Roles on without surfacing legacy role pins.
    harness.act(|root, window, cx| {
        root.enter_settings_route(Some("sidebar"), window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let active_settings_row = harness
        .visual
        .debug_bounds("SETTINGS_SIDEBAR_VIEW:active")
        .unwrap();
    harness
        .visual
        .simulate_click(active_settings_row.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("SETTINGS_PREVIEW_SECTION:pinned")
            .is_none()
            && harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
                .is_some()
            && harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE:r-rei")
                .is_some()
            && harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_COUNT_TEXT:r-rei:2 chats")
                .is_some()
            && harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:r-rei")
                .is_none()
            && harness
                .visual
                .debug_bounds(leak_sel(format!("SETTINGS_PREVIEW_PIN:{}", tab_rei_1.id)))
                .is_none(),
        "populated Settings Active preview shows Rei in ROLES with 2 chats and no role or individual pin marks"
    );
    let _ = sidebar;
}

#[test]
fn remote_active_role_grid_pairs_reflows_on_resize_and_ignores_legacy_role_pins() {
    let mut f = RemoteRolesFixture::new("remote-role-grid-parity");
    // Add two more host roles (`builder`, `writer`) so we have 3 roles (odd count) alongside
    // `architect`'s 2 direct chats + linked mission `rm-1`.
    let mut overview_json = serde_json::to_value(&f.overview).unwrap();
    overview_json["sessions"]["rs-builder-1"] = serde_json::json!({
        "kind": "chat",
        "title": "Build pass",
        "runtime": "claude-code",
        "roleHandle": "builder",
        "status": "idle",
        "unread": true
    });
    overview_json["sessions"]["rs-writer-1"] = serde_json::json!({
        "kind": "chat",
        "title": "Docs pass",
        "runtime": "codex",
        "roleHandle": "writer",
        "status": "idle",
        "unread": false
    });
    overview_json["tabs"].as_array_mut().unwrap().extend([
        serde_json::json!({
            "id": "rtab-builder-1",
            "project": "rproj-1",
            "name": "Build pass",
            "pinned": false,
            "panes": {"session": "rs-builder-1"},
            "shells": []
        }),
        serde_json::json!({
            "id": "rtab-writer-1",
            "project": "rproj-2",
            "name": "Docs pass",
            "pinned": false,
            "panes": {"session": "rs-writer-1"},
            "shells": []
        }),
    ]);
    let overview: runner_core::companion::Overview = serde_json::from_value(overview_json).unwrap();
    f.fake.set_overview(overview);
    wait_until(&mut f.visual, "remote roles overview loaded", |v| {
        f.sidebar.read_with(v, |s, cx| {
            s.source_nodes(cx).iter().any(|n| n.id == "rtab-writer-1")
        })
    });
    // Seed a legacy saved remote role pin and switch the remote window to Active.
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        sidebar.update_app_settings(cx, true, |settings| {
            settings.sidebar_pinned_roles = vec!["architect".into(), "ghost-role".into()];
            true
        });
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    assert!(
        f.visual.debug_bounds("SIDEBAR_NEW_ROLE_CHAT").is_none()
            && f.visual.debug_bounds("SIDEBAR_ROLE_PIN:architect").is_none()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:architect")
                .is_none()
            && f.visual.debug_bounds("ACTIVE_SECTION pinned").is_none()
            && f.visual.debug_bounds("SIDEBAR_ROLE:ghost-role").is_none()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:architect:3 chats")
                .is_some()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:builder:1 chat")
                .is_some()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:writer:1 chat")
                .is_some(),
        "remote Active omits section + and role pins, ignores legacy pinned_roles, and counts direct chats excluding linked missions"
    );

    // Collapse all 3 remote roles and verify responsive reflow via remote_client.set_sidebar_width.
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, |settings| {
            settings.sidebar_collapsed_roles.insert("architect".into());
            settings.sidebar_collapsed_roles.insert("builder".into());
            settings.sidebar_collapsed_roles.insert("writer".into());
            true
        });
    });
    let set_remote_width = |f: &mut RemoteRolesFixture, width: f32| {
        f.window
            .update(&mut f.visual, |root, _, cx| {
                root.remote_client.set_sidebar_width(width, cx);
            })
            .unwrap();
        f.visual.update(|window, _| window.refresh());
        f.visual.run_until_parked();
    };

    set_remote_width(&mut f, 239.);
    assert!(
        f.visual
            .debug_bounds("SIDEBAR_ROLE_PAIR:architect:builder")
            .is_none(),
        "remote sidebar at 239px uses one column"
    );

    set_remote_width(&mut f, 240.);
    let pair_240 = f
        .visual
        .debug_bounds("SIDEBAR_ROLE_PAIR:architect:builder")
        .expect("remote sidebar at 240px pairs first two collapsed roles");
    let writer_240 = f.visual.debug_bounds("SIDEBAR_ROLE:writer").unwrap();
    assert!(
        (writer_240.size.width - pair_240.size.width).abs() <= px(1.),
        "remote unpaired odd role spans full row at 240px"
    );

    set_remote_width(&mut f, 288.);
    assert!(
        f.visual
            .debug_bounds("SIDEBAR_ROLE_PAIR:architect:builder")
            .is_some(),
        "remote sidebar at 288px preserves pairs"
    );

    set_remote_width(&mut f, 220.);
    assert!(
        f.visual
            .debug_bounds("SIDEBAR_ROLE_PAIR:architect:builder")
            .is_none(),
        "remote sidebar resized back to 220px returns to one column"
    );

    f.store.read_with(&f.visual, |store, _| {
        assert_eq!(
            store.settings.remote_sidebars["host"].pinned_roles,
            vec!["architect".to_owned(), "ghost-role".to_owned()],
            "legacy remote pinned_roles is preserved non-destructively"
        );
    });
    f.sidebar.read_with(&f.visual, |sidebar, _| {
        assert_eq!(
            sidebar.tab_index_by_node.get("rtab-role-1"),
            None,
            "remote shortcuts skip collapsed role chats"
        );
    });
}

#[test]
fn grouped_role_chat_blocks_every_pin_route_locally_while_allowing_unrelated_and_ungrouped() {
    let mut f = ProjectionFixture::new();

    // Switch to Active (Roles on): tab_zebra (direct role chat), tab_split (single-role split),
    // and m_role_node (linked mission) are grouped; tab_plain, tab_term, and m_standalone_node are unrelated.
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    // 1. Sidebar gating: tab_pinned, menu_action_supported, and direct handle_sidebar_menu_action.
    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        assert!(sidebar.pin_blocked_for_node(&f.tab_zebra, cx));
        assert!(sidebar.pin_blocked_for_node(&f.tab_pinned_only, cx));
        assert!(sidebar.pin_blocked_for_node(&f.tab_split, cx));
        assert!(sidebar.pin_blocked_for_node(&f.m_role_node, cx));
        assert!(!sidebar.pin_blocked_for_node(&f.tab_plain, cx));
        assert!(!sidebar.pin_blocked_for_node(&f.tab_term, cx));
        assert!(!sidebar.pin_blocked_for_node(&f.m_standalone_node, cx));

        assert_eq!(sidebar.tab_pinned(&f.tab_zebra, cx), None);
        assert_eq!(sidebar.tab_pinned(&f.tab_pinned_only, cx), None);
        assert_eq!(sidebar.tab_pinned(&f.tab_split, cx), None);
        assert_eq!(sidebar.tab_pinned(&f.tab_plain, cx), Some(false));
        assert_eq!(sidebar.tab_pinned(&f.tab_term, cx), Some(false));

        assert!(!sidebar.menu_action_supported(
            &SidebarMenuAction::TogglePin {
                node_id: f.tab_zebra.clone(),
                pinned: false,
            },
            cx
        ));
        assert!(!sidebar.menu_action_supported(
            &SidebarMenuAction::TogglePin {
                node_id: f.m_role_node.clone(),
                pinned: false,
            },
            cx
        ));
        assert!(sidebar.menu_action_supported(
            &SidebarMenuAction::UnlinkMission("m-role-linked".into()),
            cx
        ));
        assert!(sidebar.menu_action_supported(
            &SidebarMenuAction::TogglePin {
                node_id: f.tab_plain.clone(),
                pinned: false,
            },
            cx
        ));
    });

    // Attempting TogglePin directly via sidebar menu handler does not mutate DB for grouped chat.
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::TogglePin {
                    node_id: f.tab_zebra.clone(),
                    pinned: false,
                },
                window,
                cx,
            );
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::TogglePin {
                    node_id: f.tab_pinned_only.clone(),
                    pinned: true,
                },
                window,
                cx,
            );
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::TogglePin {
                    node_id: f.m_role_node.clone(),
                    pinned: false,
                },
                window,
                cx,
            );
        });
    });
    f.harness.visual.run_until_parked();
    f.store.read_with(&f.harness.visual, |store, _| {
        assert!(store
            .nodes
            .iter()
            .find(|n| n.id == f.tab_zebra)
            .unwrap()
            .pinned_position
            .is_none());
        assert!(store
            .nodes
            .iter()
            .find(|n| n.id == f.tab_pinned_only)
            .unwrap()
            .pinned_position
            .is_some());
    });

    // 2. Chat pane title menu, ⌥⌘P shortcut, and command palette `active_pin_state` on grouped role chat.
    let tab_zebra = f.tab_zebra.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_zebra, "s-zebra", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    f.harness.read_root(|root, cx| {
        assert_eq!(
            root.active_pin_state(cx),
            None,
            "command palette and ⌥⌘P hide Pin/Unpin for grouped role chat"
        );
        let menu = root
            .panes
            .action_menus
            .get("s-zebra")
            .expect("pane title menu built for s-zebra");
        let labels = menu.read(cx).labels();
        assert!(
            !labels.iter().any(|l| l == "Pin" || l == "Unpin"),
            "pane title menu hides Pin/Unpin for grouped role chat: {labels:?}"
        );
    });
    f.harness.visual.dispatch_action(crate::PinTab);
    f.harness.visual.run_until_parked();
    f.store.read_with(&f.harness.visual, |store, _| {
        assert!(
            store
                .nodes
                .iter()
                .find(|n| n.id == f.tab_zebra)
                .unwrap()
                .pinned_position
                .is_none(),
            "⌥⌘P must be a no-op on a grouped role chat"
        );
    });

    // Same for a hidden-pinned grouped role chat: ⌥⌘P must NOT unpin it!
    let tab_pinned_only = f.tab_pinned_only.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_pinned_only, "s-pinned-only", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    f.harness.read_root(|root, cx| {
        assert_eq!(root.active_pin_state(cx), None);
        let menu = root
            .panes
            .action_menus
            .get("s-pinned-only")
            .expect("pane title menu built for s-pinned-only");
        let labels = menu.read(cx).labels();
        assert!(
            !labels.iter().any(|l| l == "Pin" || l == "Unpin"),
            "pane title menu hides Unpin on hidden-pinned grouped role chat: {labels:?}"
        );
    });
    f.harness.visual.dispatch_action(crate::PinTab);
    f.harness.visual.run_until_parked();
    f.store.read_with(&f.harness.visual, |store, _| {
        assert!(
            store
                .nodes
                .iter()
                .find(|n| n.id == f.tab_pinned_only)
                .unwrap()
                .pinned_position
                .is_some(),
            "⌥⌘P must not clear a hidden individual pin on a grouped role chat"
        );
    });

    // 3. Linked mission header menu, ⌥⌘P shortcut, and palette on mission linked to grouped role chat.
    f.harness.act(|root, window, cx| {
        root.open_mission("m-role-linked".to_string(), window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    f.harness.act(|root, _, cx| {
        assert_eq!(
            root.active_pin_state(cx),
            None,
            "palette hides Pin/Unpin for mission linked to grouped role chat"
        );
        assert!(
            !root
                .mission_workspace
                .update(cx, |mw, cx| mw.menu_offers_pin_for_test(cx)),
            "mission header menu hides Pin/Unpin when linked to grouped role chat"
        );
    });
    f.harness.visual.dispatch_action(crate::PinTab);
    f.harness.visual.run_until_parked();
    f.store.read_with(&f.harness.visual, |store, _| {
        assert!(
            store
                .nodes
                .iter()
                .find(|n| n.id == f.tab_zebra)
                .unwrap()
                .pinned_position
                .is_none()
                && store
                    .nodes
                    .iter()
                    .find(|n| n.id == f.m_role_node)
                    .unwrap()
                    .pinned_position
                    .is_none(),
            "⌥⌘P on linked mission under grouped role chat must not pin head chat or mission"
        );
    });

    // 4. Switching to Projects (or turning Active Roles off) immediately restores header menu + palette Pin!
    f.harness.act(|root, window, cx| {
        root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    f.harness.act(|root, _, cx| {
        assert_eq!(root.active_pin_state(cx), Some(false));
        assert!(
            root.mission_workspace
                .update(cx, |mw, cx| mw.menu_offers_pin_for_test(cx)),
            "mission header menu restores Pin when switching to Projects"
        );
    });

    // Switch back to Active (Roles on): standalone mission & ordinary chat STILL pin via ⌥⌘P!
    f.harness.act(|root, window, cx| {
        root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
        root.open_mission("m-standalone".to_string(), window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    f.harness.act(|root, _, cx| {
        assert_eq!(root.active_pin_state(cx), Some(false));
        assert!(root
            .mission_workspace
            .update(cx, |mw, cx| mw.menu_offers_pin_for_test(cx)));
    });
    let tab_plain = f.tab_plain.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_plain, "s-plain", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    f.harness.read_root(|root, cx| {
        assert_eq!(root.active_pin_state(cx), Some(false));
        let menu = root
            .panes
            .action_menus
            .get("s-plain")
            .expect("pane title menu built for s-plain");
        assert!(menu.read(cx).labels().iter().any(|label| label == "Pin"));
    });
    f.harness.visual.dispatch_action(crate::PinTab);
    wait_until(
        &mut f.harness.visual,
        "ordinary chat pinned via ⌥⌘P in Active",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .find(|n| n.id == f.tab_plain)
                    .is_some_and(|n| n.pinned_position.is_some())
            })
        },
    );

    // Turning Active Roles OFF restores pane menu, ⌥⌘P and palette Pin on role chat.
    f.store.update(&mut f.harness.visual, |store, cx| {
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .roles_section = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_zebra, "s-zebra", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    f.harness.read_root(|root, cx| {
        assert_eq!(root.active_pin_state(cx), Some(false));
        let menu = root
            .panes
            .action_menus
            .get("s-zebra")
            .expect("pane title menu built for ungrouped s-zebra");
        assert!(menu.read(cx).labels().iter().any(|label| label == "Pin"));
    });
    f.harness.visual.dispatch_action(crate::PinTab);
    wait_until(
        &mut f.harness.visual,
        "role chat pinned via ⌥⌘P when Active Roles is off",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .find(|n| n.id == f.tab_zebra)
                    .is_some_and(|n| n.pinned_position.is_some())
            })
        },
    );
}

#[test]
fn remote_grouped_role_chat_gates_pin_actions_and_preserves_hidden_pin_across_views() {
    let mut f = RemoteRolesFixture::new("remote-pin-gating-parity");

    // Pin rtab-role-1 on the remote host overview.
    let mut pinned_overview = f.overview.clone();
    pinned_overview
        .tabs
        .iter_mut()
        .find(|t| t.id == "rtab-role-1")
        .unwrap()
        .pinned = true;
    f.fake.set_overview(pinned_overview);
    wait_until(&mut f.visual, "remote rtab-role-1 pinned loaded", |v| {
        f.sidebar.read_with(v, |s, cx| {
            s.source_nodes(cx)
                .iter()
                .any(|n| n.id == "rtab-role-1" && n.pinned_position.is_some())
        })
    });

    // 1. Remote Projects view: rtab-role-1 is pinned in PINNED; pin actions allowed.
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let ws = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        assert_eq!(proj.pinned.len(), 1);
        assert_eq!(proj.pinned[0].head.node().id, "rtab-role-1");
        assert!(!sidebar.pin_blocked_for_node("rtab-role-1", cx));
        assert!(!sidebar.pin_blocked_for_node("rm-1", cx));
        assert_eq!(sidebar.tab_pinned("rtab-role-1", cx), Some(true));
    });

    // 2. Remote Active view (Roles on): rtab-role-1 stays in ROLES (no duplicate in PINNED),
    // and sidebar + palette + ⌥⌘P + mission menu pin actions are blocked for rtab-role-1 and rm-1.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
            root.select_remote_item(RemoteItem::Tab("rtab-role-1".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let active = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&active, cx);
        assert!(
            proj.pinned.is_empty(),
            "remote Active (Roles on) suppresses individual role-chat pin in PINNED"
        );
        assert_eq!(proj.roles[0].visible_items.len(), 3);
        assert_eq!(proj.roles[0].chat_count, 3);
        assert!(sidebar.pin_blocked_for_node("rtab-role-1", cx));
        assert!(sidebar.pin_blocked_for_node("rm-1", cx));
        assert!(!sidebar.pin_blocked_for_node("rtab-legacy", cx));
        assert!(sidebar.pin_blocked_for_node("rtab-split", cx));
        assert_eq!(sidebar.tab_pinned("rtab-role-1", cx), None);
        assert_eq!(sidebar.tab_pinned("rtab-split", cx), None);
        assert_eq!(sidebar.tab_pinned("rtab-legacy", cx), Some(false));
        assert!(!sidebar.menu_action_supported(
            &SidebarMenuAction::TogglePin {
                node_id: "rtab-role-1".into(),
                pinned: true,
            },
            cx
        ));
    });
    f.window
        .update(&mut f.visual, |root, window, cx| {
            window.activate_window();
            root.root_focus.focus(window, cx);
            assert_eq!(
                root.active_pin_state(cx),
                None,
                "remote command palette hides Pin/Unpin on grouped role chat"
            );
        })
        .unwrap();
    let actions_before = remote_test::action_trace(&f.fake, "pin").len();
    f.visual.dispatch_action(crate::PinTab);
    f.visual.run_until_parked();
    assert_eq!(
        remote_test::action_trace(&f.fake, "pin").len(),
        actions_before,
        "remote ⌥⌘P sends no pin RPC for grouped role chat"
    );

    // 3. Remote linked mission rm-1 also hides Pin in palette and mission header menu.
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Mission("rm-1".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.window
        .update(&mut f.visual, |root, window, cx| {
            window.activate_window();
            root.root_focus.focus(window, cx);
            assert_eq!(
                root.active_pin_state(cx),
                None,
                "remote command palette hides Pin/Unpin on mission linked to grouped role chat"
            );
            if let Some(mw) = root.active_mission_workspace() {
                assert!(
                    !mw.update(cx, |mw, cx| mw.menu_offers_pin_for_test(cx)),
                    "remote mission header menu hides Pin/Unpin when linked to grouped role chat"
                );
            }
        })
        .unwrap();
    let mission_actions_before = remote_test::action_trace(&f.fake, "pin").len();
    f.visual.dispatch_action(crate::PinTab);
    f.visual.run_until_parked();
    assert_eq!(
        remote_test::action_trace(&f.fake, "pin").len(),
        mission_actions_before,
        "remote ⌥⌘P sends no pin RPC for mission linked to grouped role chat"
    );

    // 4. Remote Projects restores rtab-role-1 in PINNED and restores mission Pin offer.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.window
        .update(&mut f.visual, |root, _, cx| {
            assert_eq!(root.active_pin_state(cx), Some(true));
            if let Some(mw) = root.active_mission_workspace() {
                assert!(mw.update(cx, |mw, cx| mw.menu_offers_pin_for_test(cx)));
            }
        })
        .unwrap();
}

#[test]
fn remote_two_window_mission_pin_gating_follows_each_windows_own_sidebar_view() {
    let mut f = RemoteRolesFixture::new("remote-two-window-pin-a");

    // Pin rtab-role-1 on the host overview (rm-1 is linked to rtab-role-1).
    let mut pinned_overview = f.overview.clone();
    pinned_overview
        .tabs
        .iter_mut()
        .find(|t| t.id == "rtab-role-1")
        .unwrap()
        .pinned = true;
    f.fake.set_overview(pinned_overview);
    wait_until(&mut f.visual, "remote rtab-role-1 pinned loaded", |v| {
        f.sidebar.read_with(v, |s, cx| {
            s.source_nodes(cx)
                .iter()
                .any(|n| n.id == "rtab-role-1" && n.pinned_position.is_some())
        })
    });

    // Direction 1: Window A is in grouped Active viewing linked mission rm-1.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
            root.select_remote_item(RemoteItem::Mission("rm-1".into()), cx);
        })
        .unwrap();
    f.visual.run_until_parked();

    // Open Window B on the same remote host (inherits Active) and switch Window B to Projects
    // while viewing another tab, updating the host's saved remote_sidebars entry to Projects.
    let window_b = remote_test::add_window(
        &mut f.visual,
        &f.store,
        f._temp.path(),
        "remote-two-window-pin-b",
    );
    window_b
        .update(&mut f.visual, |root, window, cx| {
            remote_test::choose_host(root, window, cx);
        })
        .unwrap();
    f.visual.run_until_parked();
    window_b
        .update(&mut f.visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
            root.select_remote_item(RemoteItem::Tab("rtab-legacy".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    // Verify saved host choice disagrees with Window A's open Active view.
    assert_eq!(
        f.store
            .read_with(&f.visual, |s, _| s.settings.remote_sidebars["host"].current),
        SidebarSelection::View(PresetKind::Projects)
    );
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        assert_eq!(sidebar.active_session_preset(cx), PresetKind::Active);
    });

    // Window A must still suppress Pin/Unpin in palette, mission header menu, and ⌥⌘P.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            window.activate_window();
            root.root_focus.focus(window, cx);
            assert_eq!(
                root.active_pin_state(cx),
                None,
                "Window A (grouped Active) must stay pin-blocked even when Window B saves Projects"
            );
            let mw = root
                .active_mission_workspace()
                .expect("Window A remote mission workspace");
            assert!(
                !mw.update(cx, |mw, cx| mw.menu_offers_pin_for_test(cx)),
                "Window A mission header menu must stay pin-blocked when Window B saves Projects"
            );
        })
        .unwrap();
    let pins_before_active = remote_test::action_trace(&f.fake, "pin").len();
    f.visual.dispatch_action(crate::PinTab);
    f.visual.run_until_parked();
    assert_eq!(
        remote_test::action_trace(&f.fake, "pin").len(),
        pins_before_active,
        "⌥⌘P in Window A (grouped Active) must send no pin RPC when Window B saves Projects"
    );

    // Direction 2: Window A switches to Projects (still viewing rm-1),
    // while Window B switches the host's saved remote_sidebars entry to grouped Active.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), window, cx);
        })
        .unwrap();
    window_b
        .update(&mut f.visual, |root, window, cx| {
            root.select_sidebar_view(SidebarSelection::View(PresetKind::Active), window, cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    assert_eq!(
        f.store
            .read_with(&f.visual, |s, _| s.settings.remote_sidebars["host"].current),
        SidebarSelection::View(PresetKind::Active)
    );
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        assert_eq!(sidebar.active_session_preset(cx), PresetKind::Projects);
    });

    // Window A (Projects) must keep valid Unpin offered in palette, mission header menu, and ⌥⌘P.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            window.activate_window();
            root.root_focus.focus(window, cx);
            assert_eq!(
                root.active_pin_state(cx),
                Some(true),
                "Window A (Projects) must still offer Unpin even when Window B saves Active"
            );
            let mw = root
                .active_mission_workspace()
                .expect("Window A remote mission workspace");
            assert!(
                mw.update(cx, |mw, cx| mw.menu_offers_pin_for_test(cx)),
                "Window A mission header menu must still offer Unpin when Window B saves Active"
            );
        })
        .unwrap();
    let pins_before_projects = remote_test::action_trace(&f.fake, "pin").len();
    f.visual.dispatch_action(crate::PinTab);
    wait_until(
        &mut f.visual,
        "Window A (Projects) ⌥⌘P sends pin RPC when Window B saves Active",
        |_| remote_test::action_trace(&f.fake, "pin").len() > pins_before_projects,
    );
    let sent_pins = remote_test::action_trace(&f.fake, "pin");
    let unpin_req = sent_pins.last().expect("pin RPC recorded");
    assert_eq!(unpin_req["target"]["kind"], "mission");
    assert_eq!(unpin_req["target"]["id"], "rm-1");
    assert_eq!(unpin_req["pinned"], false);

    window_b
        .update(&mut f.visual, |_, window, _| window.remove_window())
        .unwrap();
}

fn create_tab_with_layout(
    db: &runner_daemon::db::DbPool,
    parent_id: Option<&str>,
    tab_name: &str,
    mut layout: PaneLayout,
    position: i64,
    created_at: &str,
) -> runner_core::protocol::node::NodeRow {
    let conn = db.get().unwrap();
    let row = runner_daemon::repo::node::create_tab(
        &conn,
        parent_id,
        tab_name,
        position,
        &layout.serialize().unwrap(),
    )
    .unwrap();
    layout.id = row.id.clone();
    conn.execute(
        "UPDATE nodes SET layout = ?2, created_at = ?3 WHERE id = ?1",
        (&row.id, layout.serialize().unwrap(), created_at),
    )
    .unwrap();
    runner_daemon::repo::node::get(&conn, &row.id)
        .unwrap()
        .unwrap()
}

fn update_tab_layout_in_db(db: &runner_daemon::db::DbPool, tab_id: &str, layout: &PaneLayout) {
    let conn = db.get().unwrap();
    conn.execute(
        "UPDATE nodes SET layout = ?2 WHERE id = ?1",
        (tab_id, layout.serialize().unwrap()),
    )
    .unwrap();
}

#[test]
fn splitting_role_chat_into_empty_launcher_keeps_it_under_roles() {
    let mut f = ProjectionFixture::new();
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    let tab_zebra = f.tab_zebra.clone();
    f.harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_zebra, "s-zebra", window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    // Split right into an empty launcher pane.
    f.harness.act(|root, window, cx| {
        root.split_pane(
            "p1",
            runner_core::pane_layout::SplitOrientation::Row,
            window,
            cx,
        );
    });
    let root = f
        .sidebar
        .read_with(&f.harness.visual, |s, _| s.shell.upgrade().unwrap());
    wait_until(&mut f.harness.visual, "split right layout persisted", |v| {
        root.read_with(v, |root, _| {
            root.tabs
                .active()
                .is_some_and(|layout| layout.id == tab_zebra && layout.root.leaves().len() == 2)
        }) && f.store.read_with(v, |s, _| {
            s.nodes
                .iter()
                .find(|n| n.id == tab_zebra)
                .and_then(|n| PaneLayout::from_node_row(n).ok())
                .is_some_and(|layout| layout.root.leaves().len() == 2)
        })
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let active_view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&active_view, cx);
        let zebra = proj
            .roles
            .iter()
            .find(|g| g.identity.key == "r-zebra")
            .expect("split role tab with empty launcher must stay under its role group");
        assert_eq!(zebra.visible_items.len(), 1);
        assert_eq!(zebra.chat_count, 1);
        assert_eq!(zebra.visible_items[0].head.source.node().id, tab_zebra);
        assert_eq!(zebra.visible_items[0].missions.len(), 1);
        assert_eq!(
            zebra.visible_items[0].missions[0].source.node().id,
            f.m_role_node
        );
        assert!(
            !proj
                .sessions
                .iter()
                .any(|item| item.head.source.node().id == tab_zebra),
            "split role tab must not be ejected to Sessions"
        );
        assert!(sidebar.tab_selected(&tab_zebra, cx));
        assert!(
            sidebar.pin_blocked_for_node(&tab_zebra, cx),
            "grouped split role tab must stay pin-blocked"
        );
        assert!(
            sidebar.pin_blocked_for_node(&f.m_role_node, cx),
            "mission linked to grouped split role tab must stay pin-blocked"
        );
    });
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!(
                "SIDEBAR_MARK_ICON active-{tab_zebra} asset:columns-2.svg"
            )))
            .is_some(),
        "grouped split role tab uses the existing split icon"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-zebra:1 chat")
            .is_some(),
        "empty launcher sibling does not inflate role chat count"
    );

    // Split down again from p1: 3 panes (1 role chat + 2 empty launchers) still stay under zebra with count 1.
    f.harness.act(|root, window, cx| {
        root.split_pane(
            "p1",
            runner_core::pane_layout::SplitOrientation::Column,
            window,
            cx,
        );
    });
    wait_until(&mut f.harness.visual, "split down layout persisted", |v| {
        root.read_with(v, |root, _| {
            root.tabs
                .active()
                .is_some_and(|layout| layout.id == tab_zebra && layout.root.leaves().len() == 3)
        }) && f.store.read_with(v, |s, _| {
            s.nodes
                .iter()
                .find(|n| n.id == tab_zebra)
                .and_then(|n| PaneLayout::from_node_row(n).ok())
                .is_some_and(|layout| layout.root.leaves().len() == 3)
        })
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let active_view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&active_view, cx);
        let zebra = proj
            .roles
            .iter()
            .find(|g| g.identity.key == "r-zebra")
            .expect("split-down role tab stays under zebra");
        assert_eq!(zebra.visible_items.len(), 1);
        assert_eq!(zebra.chat_count, 1);
        assert!(sidebar.pin_blocked_for_node(&tab_zebra, cx));
    });
}

#[test]
fn single_role_split_membership_table_counts_icons_and_unrelated_splits_locally() {
    use runner_core::pane_layout::{FilesPaneNavigator, FilesPaneState, PaneApp, SplitOrientation};

    let mut harness = open_shell_harness(1100., 960.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });
    let (proj, proj_dir, proj_node) = create_project(&core, "membership-repo", "Membership");
    let dir_str = proj_dir.to_str().unwrap();

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_role(&core.db, "r-rev", "reviewer", "Reviewer");

    for (id, status, runtime, title, role) in [
        (
            "s-rei-single",
            "running",
            "codex",
            "Rei single",
            Some("r-rei"),
        ),
        (
            "s-rei-empty",
            "running",
            "claude-code",
            "Rei + empty",
            Some("r-rei"),
        ),
        (
            "s-rei-term",
            "running",
            "codex",
            "Rei + term",
            Some("r-rei"),
        ),
        ("s-shell-1", "running", "shell", "zsh", None),
        (
            "s-rei-files",
            "running",
            "codex",
            "Rei + Files",
            Some("r-rei"),
        ),
        (
            "s-rei-plain-1",
            "running",
            "codex",
            "Rei first",
            Some("r-rei"),
        ),
        ("s-plain-1", "running", "claude-code", "Plain second", None),
        ("s-plain-2", "running", "claude-code", "Plain first", None),
        (
            "s-rei-plain-2",
            "running",
            "codex",
            "Rei second",
            Some("r-rei"),
        ),
        ("s-rei-dup-a", "running", "codex", "Rei A", Some("r-rei")),
        (
            "s-rei-dup-b",
            "running",
            "claude-code",
            "Rei B",
            Some("r-rei"),
        ),
        (
            "s-mix-rei-1",
            "running",
            "codex",
            "Mix Rei 1",
            Some("r-rei"),
        ),
        (
            "s-mix-rev-1",
            "running",
            "codex",
            "Mix Rev 1",
            Some("r-rev"),
        ),
        (
            "s-mix-rev-2",
            "running",
            "codex",
            "Mix Rev 2",
            Some("r-rev"),
        ),
        (
            "s-mix-rei-2",
            "running",
            "codex",
            "Mix Rei 2",
            Some("r-rei"),
        ),
        (
            "s-filter-rei",
            "running",
            "codex",
            "Filter Rei",
            Some("r-rei"),
        ),
        (
            "s-filter-rev",
            "stopped",
            "codex",
            "Filter Rev",
            Some("r-rev"),
        ),
        ("s-plain-split-a", "running", "codex", "Plain split A", None),
        (
            "s-plain-split-b",
            "running",
            "claude-code",
            "Plain split B",
            None,
        ),
        ("s-plain-term-chat", "running", "codex", "Plain chat", None),
        ("s-plain-term-sh", "running", "shell", "zsh", None),
        (
            "s-rei-arch-mix",
            "running",
            "codex",
            "Rei + archived Rev",
            Some("r-rei"),
        ),
        (
            "s-rev-archived",
            "stopped",
            "codex",
            "Archived Rev",
            Some("r-rev"),
        ),
        (
            "s-rei-arch-dup-live",
            "running",
            "codex",
            "Rei live",
            Some("r-rei"),
        ),
        (
            "s-rei-arch-dup-gone",
            "stopped",
            "codex",
            "Rei archived",
            Some("r-rei"),
        ),
    ] {
        insert_chat_session(
            &core.db,
            id,
            status,
            runtime,
            title,
            role,
            Some(&proj.id),
            Some(dir_str),
        );
    }

    let tab_rei_single = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei single",
        &["s-rei-single"],
        0,
        "2026-12-27T01:00:00Z",
        None,
    );
    let mut layout_empty = PaneLayout::single(Some("s-rei-empty"), &["s-rei-empty".into()]);
    layout_empty.split("p1", SplitOrientation::Row).unwrap();
    let tab_rei_empty = create_tab_with_layout(
        &core.db,
        Some(&proj_node),
        "Rei + empty",
        layout_empty,
        1,
        "2026-12-27T01:01:00Z",
    );
    let tab_rei_term = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei + term",
        &["s-rei-term", "s-shell-1"],
        2,
        "2026-12-27T01:02:00Z",
        None,
    );
    let mut layout_files = PaneLayout::single(Some("s-rei-files"), &["s-rei-files".into()]);
    let files_pane = layout_files.split("p1", SplitOrientation::Row).unwrap();
    layout_files
        .assign_app(
            &files_pane,
            PaneApp::Files(FilesPaneState {
                root: proj_dir.clone(),
                tree_filter: None,
                navigator: FilesPaneNavigator::Files,
            }),
        )
        .unwrap();
    let tab_rei_files = create_tab_with_layout(
        &core.db,
        Some(&proj_node),
        "Rei + Files",
        layout_files,
        3,
        "2026-12-27T01:03:00Z",
    );
    let tab_rei_plain = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei + plain",
        &["s-rei-plain-1", "s-plain-1"],
        4,
        "2026-12-27T01:04:00Z",
        None,
    );
    let tab_plain_rei = create_tab_at(
        &core.db,
        Some(&proj_node),
        "plain + Rei",
        &["s-plain-2", "s-rei-plain-2"],
        5,
        "2026-12-27T01:05:00Z",
        None,
    );
    let tab_rei_dup = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Two Rei chats",
        &["s-rei-dup-a", "s-rei-dup-b"],
        6,
        "2026-12-27T01:06:00Z",
        None,
    );
    let tab_rei_arch_mix = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei + archived Rev",
        &["s-rei-arch-mix", "s-rev-archived"],
        7,
        "2026-12-27T01:07:00Z",
        None,
    );
    let tab_rei_arch_dup = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei + archived Rei",
        &["s-rei-arch-dup-live", "s-rei-arch-dup-gone"],
        8,
        "2026-12-27T01:08:00Z",
        None,
    );
    let tab_mix_rei_rev = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei + Reviewer",
        &["s-mix-rei-1", "s-mix-rev-1"],
        9,
        "2026-12-27T01:09:00Z",
        None,
    );
    let tab_mix_rev_rei_pinned = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Reviewer + Rei pinned",
        &["s-mix-rev-2", "s-mix-rei-2"],
        10,
        "2026-12-27T01:10:00Z",
        None,
    );
    set_pinned(&core.db, &tab_mix_rev_rei_pinned.id, true);
    let tab_mix_filtered = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Working Rei + Stopped Rev",
        &["s-filter-rei", "s-filter-rev"],
        11,
        "2026-12-27T01:11:00Z",
        None,
    );
    let tab_plain_split = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Plain split",
        &["s-plain-split-a", "s-plain-split-b"],
        12,
        "2026-12-27T01:12:00Z",
        None,
    );
    let tab_plain_term = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Plain + terminal",
        &["s-plain-term-chat", "s-plain-term-sh"],
        13,
        "2026-12-27T01:13:00Z",
        None,
    );
    let m_rei_linked = insert_mission(
        &core.db,
        "m-rei-membership",
        "Linked under split",
        "2026-12-27T01:14:00Z",
        Some(&proj.id),
        Some("s-rei-term"),
    );

    refresh_and_wait_store(&mut harness, "membership tabs loaded", |s| {
        s.roles.len() >= 2 && s.sessions.len() >= 25 && s.nodes.len() >= 16
    });
    store.update(&mut harness.visual, |store, cx| {
        let working = running_status(Activity::Working);
        let idle = running_status(Activity::Idle);
        for session in &mut store.sessions {
            if matches!(
                session.session_id.as_str(),
                "s-rev-archived" | "s-rei-arch-dup-gone"
            ) {
                session.archived_at = Some(chrono::Utc::now());
            }
            let status = if session.session_id == "s-filter-rei" {
                working.clone()
            } else if session.status == SessionStatus::Stopped {
                AgentStatus::default()
            } else {
                idle.clone()
            };
            store
                .session_statuses
                .insert(session.session_id.clone(), status);
        }
        if let Some(m) = store
            .missions
            .iter_mut()
            .find(|m| m.mission.id == "m-rei-membership")
        {
            m.any_session_live = true;
            m.phase = Some(MissionPhase::Working);
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-rei-term".into(),
                title: "Rei + term".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("slot-1".into(), working)];
        }
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        cx.notify();
    });

    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    let tabs = store.read_with(&harness.visual, |s, _| TabSet::from_rows(&s.nodes));
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let mut active_view = sidebar.active_session_view(cx);
        active_view.statuses.stopped = false;
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);

        assert_eq!(proj.roles.len(), 1, "only Rei should form a role group");
        let rei = &proj.roles[0];
        assert_eq!(rei.identity.key, "r-rei");
        let rei_ids: Vec<&str> = rei
            .visible_items
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            rei_ids,
            vec![
                tab_rei_single.id.as_str(),
                tab_rei_empty.id.as_str(),
                tab_rei_term.id.as_str(),
                tab_rei_files.id.as_str(),
                tab_rei_plain.id.as_str(),
                tab_plain_rei.id.as_str(),
                tab_rei_dup.id.as_str(),
                tab_rei_arch_mix.id.as_str(),
                tab_rei_arch_dup.id.as_str(),
            ],
            "all single-role rows stay under Rei in creation order regardless of pane order or archived sibling"
        );
        // 9 rows: 8 tabs contribute 1 Rei chat each + tab_rei_dup contributes 2 Rei chats = 10 chats.
        // Launchers, Files, terminals, plain chats, archived Rei, and linked mission contribute 0.
        assert_eq!(rei.visible_items.len(), 9);
        assert_eq!(rei.chat_count, 10);

        let term_item = rei
            .visible_items
            .iter()
            .find(|i| i.head.source.node().id == tab_rei_term.id)
            .unwrap();
        assert_eq!(term_item.missions.len(), 1);
        assert_eq!(term_item.missions[0].source.node().id, m_rei_linked.id);

        // Pinned mixed-role tab goes to PINNED.
        let pinned_ids: Vec<&str> = proj
            .pinned
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(pinned_ids, vec![tab_mix_rev_rei_pinned.id.as_str()]);

        // Unpinned mixed-role (including working+stopped under Working-only filter!) and unrelated splits go to Sessions.
        let session_ids: Vec<&str> = proj
            .sessions
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            session_ids,
            vec![
                tab_mix_rei_rev.id.as_str(),
                tab_mix_filtered.id.as_str(),
                tab_plain_split.id.as_str(),
                tab_plain_term.id.as_str(),
            ]
        );

        // Every visible tab appears in exactly one section.
        let mut all_visible = Vec::new();
        all_visible.extend(pinned_ids.iter().copied());
        all_visible.extend(rei_ids.iter().copied());
        all_visible.extend(session_ids.iter().copied());
        let unique: HashSet<&str> = all_visible.iter().copied().collect();
        assert_eq!(all_visible.len(), unique.len());
        assert_eq!(all_visible.len(), 14);

        // Icons and Settings preview counts agree with production projection.
        let SidebarPreviewData::Active { roles, .. } = sidebar
            .preview_for_tabs(&tabs, &active_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Active preview");
        };
        assert_eq!(roles[0].visible_rows.len(), 9);
        assert_eq!(roles[0].chat_count, 10);
        assert_eq!(roles[0].visible_rows[0].icon.asset_path(), "openai.svg");
        for row in &roles[0].visible_rows[1..] {
            assert_eq!(
                row.icon.asset_path(),
                "columns-2.svg",
                "grouped split row {} keeps split icon",
                row.title
            );
        }

        // Pin blocking matches membership across single-role, mixed-role, and unrelated splits.
        for grouped_id in &rei_ids {
            assert!(
                sidebar.pin_blocked_for_node(grouped_id, cx),
                "{grouped_id} is grouped under Rei and must be pin-blocked"
            );
        }
        assert!(sidebar.pin_blocked_for_node(&m_rei_linked.id, cx));
        for ungrouped_id in [
            tab_mix_rei_rev.id.as_str(),
            tab_mix_rev_rei_pinned.id.as_str(),
            tab_mix_filtered.id.as_str(),
            tab_plain_split.id.as_str(),
            tab_plain_term.id.as_str(),
        ] {
            assert!(
                !sidebar.pin_blocked_for_node(ungrouped_id, cx),
                "{ungrouped_id} is outside Roles and must allow ordinary pin rules"
            );
        }
    });

    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:r-rei:10 chats")
            .is_some(),
        "rendered role header displays 10 chats across 9 rows"
    );
}

#[test]
fn split_role_transitions_preserve_tab_selection_layout_focus_order_pins_and_linked_missions() {
    use runner_core::pane_layout::SplitOrientation;

    let mut harness = open_shell_harness(1100., 960.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });
    let (proj, proj_dir, proj_node) = create_project(&core, "transition-repo", "Transition");
    let dir_str = proj_dir.to_str().unwrap();

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_role(&core.db, "r-rev", "reviewer", "Reviewer");

    for (id, title, role) in [
        ("s-rei-older", "Rei older", Some("r-rei")),
        ("s-rei-main", "Rei main", Some("r-rei")),
        ("s-rev-second", "Reviewer second", Some("r-rev")),
        ("s-plain-other", "Plain other", None),
        ("s-rei-unpinned", "Rei unpinned", Some("r-rei")),
        ("s-rev-third", "Reviewer third", Some("r-rev")),
    ] {
        insert_chat_session(
            &core.db,
            id,
            "running",
            "codex",
            title,
            role,
            Some(&proj.id),
            Some(dir_str),
        );
    }

    let tab_rei_older = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei older",
        &["s-rei-older"],
        0,
        "2026-12-27T01:00:00Z",
        None,
    );
    let tab_rei_main = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei main",
        &["s-rei-main"],
        1,
        "2026-12-27T02:00:00Z",
        None,
    );
    let tab_plain_other = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Plain other",
        &["s-plain-other"],
        2,
        "2026-12-27T02:30:00Z",
        None,
    );
    let tab_rei_unpinned = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Rei unpinned",
        &["s-rei-unpinned"],
        3,
        "2026-12-27T03:00:00Z",
        None,
    );
    // Pin tab_plain_other first, then tab_rei_main so stored pin order is [tab_plain_other, tab_rei_main].
    set_pinned(&core.db, &tab_plain_other.id, true);
    set_pinned(&core.db, &tab_rei_main.id, true);

    let m_linked = insert_mission(
        &core.db,
        "m-transition-linked",
        "Linked mission",
        "2026-12-27T02:05:00Z",
        Some(&proj.id),
        Some("s-rei-main"),
    );

    refresh_and_wait_store(&mut harness, "transition fixture loaded", |s| {
        s.roles.len() >= 2 && s.sessions.len() >= 6 && !s.missions.is_empty()
    });
    store.update(&mut harness.visual, |store, cx| {
        let idle = running_status(Activity::Idle);
        for s in &store.sessions {
            store
                .session_statuses
                .insert(s.session_id.clone(), idle.clone());
        }
        if let Some(m) = store
            .missions
            .iter_mut()
            .find(|m| m.mission.id == "m-transition-linked")
        {
            m.any_session_live = true;
            m.phase = Some(MissionPhase::Working);
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-rei-main".into(),
                title: "Rei main".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("slot-t".into(), running_status(Activity::Working))];
        }
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        cx.notify();
    });

    // Switch to Active (Roles on) and select tab_rei_main.
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_rei_main.id, "s-rei-main", window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Baseline: tab_rei_main is under Rei (2nd row after tab_rei_older), pin-blocked across every surface.
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        let pinned_ids: Vec<&str> = proj
            .pinned
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(pinned_ids, vec![tab_plain_other.id.as_str()]);
        let rei_ids: Vec<&str> = proj.roles[0]
            .visible_items
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            rei_ids,
            vec![
                tab_rei_older.id.as_str(),
                tab_rei_main.id.as_str(),
                tab_rei_unpinned.id.as_str(),
            ]
        );
        assert!(sidebar.pin_blocked_for_node(&tab_rei_main.id, cx));
        assert!(sidebar.pin_blocked_for_node(&m_linked.id, cx));
        assert!(sidebar.is_grouped_role_chat(&tab_rei_main.id, cx));
        assert!(sidebar
            .active_section_drop(&tab_rei_main.id, ActiveGroup::Sessions, cx)
            .is_none());
    });
    harness.read_root(|root, cx| {
        assert_eq!(root.active_pin_state(cx), None);
    });

    // Transition 1: Add Reviewer into pane 2 of tab_rei_main -> leaves Rei into PINNED in stored pin order!
    let mut mixed_layout = PaneLayout::single(Some("s-rei-main"), &["s-rei-main".into()]);
    mixed_layout.id = tab_rei_main.id.clone();
    let p2 = mixed_layout.split("p1", SplitOrientation::Row).unwrap();
    mixed_layout.assign_session(&p2, "s-rev-second").unwrap();
    mixed_layout.focus_pane(&p2);
    update_tab_layout_in_db(&core.db, &tab_rei_main.id, &mixed_layout);
    refresh_and_wait_store(&mut harness, "mixed layout loaded", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_rei_main.id)
            .and_then(|n| PaneLayout::from_node_row(n).ok())
            .is_some_and(|l| l.contains_session("s-rev-second"))
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        let pinned_ids: Vec<&str> = proj
            .pinned
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            pinned_ids,
            vec![tab_plain_other.id.as_str(), tab_rei_main.id.as_str()],
            "mixed-role split activates stored individual pin in exact saved pin order"
        );
        assert_eq!(
            proj.pinned[1].missions[0].source.node().id,
            m_linked.id,
            "linked mission moves with the same tab into PINNED"
        );
        let rei_ids: Vec<&str> = proj.roles[0]
            .visible_items
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            rei_ids,
            vec![tab_rei_older.id.as_str(), tab_rei_unpinned.id.as_str()]
        );
        assert!(sidebar.tab_selected(&tab_rei_main.id, cx));
        assert!(!sidebar.pin_blocked_for_node(&tab_rei_main.id, cx));
        assert!(!sidebar.pin_blocked_for_node(&m_linked.id, cx));
        assert_eq!(sidebar.tab_pinned(&tab_rei_main.id, cx), Some(true));
        assert!(sidebar
            .active_section_drop(&tab_rei_main.id, ActiveGroup::Sessions, cx)
            .is_some());
    });
    harness.read_root(|root, cx| {
        assert_eq!(
            root.tabs.active().map(|l| l.id.as_str()),
            Some(tab_rei_main.id.as_str())
        );
        assert_eq!(
            root.tabs.active().and_then(|l| l.focused_session_id()),
            Some("s-rei-main"),
            "input focus stays on the previously focused pane across the mixed-role transition"
        );
        assert_eq!(
            root.active_pin_state(cx),
            Some(true),
            "ordinary Unpin restored on mixed-role split in palette/shortcut"
        );
    });

    // Transition 2: Remove Reviewer from tab_rei_main -> returns same tab to Rei in exact original row order,
    // hiding its stored pin while preserving it in DB and restoring pin blocking!
    let mut restored_layout = PaneLayout::single(Some("s-rei-main"), &["s-rei-main".into()]);
    restored_layout.id = tab_rei_main.id.clone();
    update_tab_layout_in_db(&core.db, &tab_rei_main.id, &restored_layout);
    refresh_and_wait_store(&mut harness, "single-role layout restored", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_rei_main.id)
            .and_then(|n| PaneLayout::from_node_row(n).ok())
            .is_some_and(|l| !l.contains_session("s-rev-second"))
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        let pinned_ids: Vec<&str> = proj
            .pinned
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(pinned_ids, vec![tab_plain_other.id.as_str()]);
        let rei_ids: Vec<&str> = proj.roles[0]
            .visible_items
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            rei_ids,
            vec![
                tab_rei_older.id.as_str(),
                tab_rei_main.id.as_str(),
                tab_rei_unpinned.id.as_str(),
            ],
            "tab returns to Rei in its exact original creation-order slot"
        );
        assert_eq!(
            proj.roles[0].visible_items[1].missions[0].source.node().id,
            m_linked.id
        );
        assert!(sidebar.tab_selected(&tab_rei_main.id, cx));
        assert!(sidebar.pin_blocked_for_node(&tab_rei_main.id, cx));
        assert!(sidebar.pin_blocked_for_node(&m_linked.id, cx));
    });
    store.read_with(&harness.visual, |s, _| {
        assert!(
            s.nodes
                .iter()
                .find(|n| n.id == tab_rei_main.id)
                .unwrap()
                .pinned_position
                .is_some(),
            "stored individual pin stays intact across round-trip"
        );
    });

    // Transition 3: Unpinned Rei tab adds Reviewer -> moves to SESSIONS; user pins it there ->
    // moves to PINNED; removing Reviewer returns it to Rei (pin hidden); replacing Rei with a plain
    // chat leaves no role chat -> tab moves out to PINNED under ordinary tab rules!
    let mut unpinned_mixed = PaneLayout::single(Some("s-rei-unpinned"), &["s-rei-unpinned".into()]);
    unpinned_mixed.id = tab_rei_unpinned.id.clone();
    let p_rev = unpinned_mixed.split("p1", SplitOrientation::Row).unwrap();
    unpinned_mixed
        .assign_session(&p_rev, "s-rev-third")
        .unwrap();
    update_tab_layout_in_db(&core.db, &tab_rei_unpinned.id, &unpinned_mixed);
    refresh_and_wait_store(&mut harness, "unpinned mixed layout loaded", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_rei_unpinned.id)
            .and_then(|n| PaneLayout::from_node_row(n).ok())
            .is_some_and(|l| l.contains_session("s-rev-third"))
    });
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        assert!(
            proj.sessions
                .iter()
                .any(|i| i.head.source.node().id == tab_rei_unpinned.id),
            "unpinned mixed-role split moves to Sessions"
        );
        assert!(!sidebar.pin_blocked_for_node(&tab_rei_unpinned.id, cx));
    });

    // Pin while ungrouped via sidebar action.
    harness.visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.handle_sidebar_menu_action(
                SidebarMenuAction::TogglePin {
                    node_id: tab_rei_unpinned.id.clone(),
                    pinned: false,
                },
                window,
                cx,
            );
        });
    });
    wait_until(&mut harness.visual, "mixed tab pinned", |v| {
        store.read_with(v, |s, _| {
            s.nodes
                .iter()
                .find(|n| n.id == tab_rei_unpinned.id)
                .is_some_and(|n| n.pinned_position.is_some())
        })
    });

    // Remove Reviewer -> returns to Rei (stored pin hidden, pin-blocked again).
    let mut returned_rei = PaneLayout::single(Some("s-rei-unpinned"), &["s-rei-unpinned".into()]);
    returned_rei.id = tab_rei_unpinned.id.clone();
    update_tab_layout_in_db(&core.db, &tab_rei_unpinned.id, &returned_rei);
    refresh_and_wait_store(&mut harness, "unpinned tab returned to Rei", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_rei_unpinned.id)
            .and_then(|n| PaneLayout::from_node_row(n).ok())
            .is_some_and(|l| !l.contains_session("s-rev-third"))
    });
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        assert!(proj.roles[0]
            .visible_items
            .iter()
            .any(|i| i.head.source.node().id == tab_rei_unpinned.id));
        assert!(sidebar.pin_blocked_for_node(&tab_rei_unpinned.id, cx));
    });

    // Remove the remaining Rei chat (leaving only a plain chat) -> moves out to PINNED under ordinary rules.
    insert_chat_session(
        &core.db,
        "s-plain-survivor",
        "running",
        "codex",
        "Plain survivor",
        None,
        Some(&proj.id),
        Some(dir_str),
    );
    let mut no_role_layout =
        PaneLayout::single(Some("s-plain-survivor"), &["s-plain-survivor".into()]);
    no_role_layout.id = tab_rei_unpinned.id.clone();
    update_tab_layout_in_db(&core.db, &tab_rei_unpinned.id, &no_role_layout);
    refresh_and_wait_store(&mut harness, "no remaining role chat layout loaded", |s| {
        s.sessions
            .iter()
            .any(|sess| sess.session_id == "s-plain-survivor")
            && s.nodes
                .iter()
                .find(|n| n.id == tab_rei_unpinned.id)
                .and_then(|n| PaneLayout::from_node_row(n).ok())
                .is_some_and(|l| l.contains_session("s-plain-survivor"))
    });
    store.update(&mut harness.visual, |store, cx| {
        store
            .session_statuses
            .insert("s-plain-survivor".into(), running_status(Activity::Idle));
        store.revisions.sessions += 1;
        cx.notify();
    });
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        assert!(
            proj.pinned
                .iter()
                .any(|i| i.head.source.node().id == tab_rei_unpinned.id),
            "losing the last role chat returns the tab to ordinary rules (PINNED via saved pin)"
        );
        assert!(!sidebar.pin_blocked_for_node(&tab_rei_unpinned.id, cx));
    });

    // Switch to Projects and Active Roles-off: both stored pins appear in PINNED in saved order.
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        let ws_view = sidebar.settings(cx).sidebar.view(PresetKind::Projects);
        let ws_proj = sidebar.resolved_workspace_projection(&ws_view, cx);
        let ws_pinned: Vec<&str> = ws_proj
            .pinned
            .iter()
            .map(|i| i.head.node().id.as_str())
            .collect();
        assert_eq!(
            ws_pinned,
            vec![
                tab_plain_other.id.as_str(),
                tab_rei_main.id.as_str(),
                tab_rei_unpinned.id.as_str(),
            ],
            "Projects preserves all stored individual pins in saved order"
        );

        let mut active_roles_off = sidebar.active_session_view(cx);
        active_roles_off.roles_section = false;
        let off_proj = sidebar.resolved_active_projection(&active_roles_off, cx);
        assert!(off_proj.roles.is_empty());
        let off_pinned: Vec<&str> = off_proj
            .pinned
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            off_pinned,
            vec![
                tab_plain_other.id.as_str(),
                tab_rei_main.id.as_str(),
                tab_rei_unpinned.id.as_str(),
            ],
            "Active with Roles off restores all stored individual pins"
        );
    });
}

#[test]
fn role_header_row_and_shortcut_input_destinations_on_single_role_splits() {
    use runner_core::pane_layout::SplitOrientation;

    const ULID_REI_OLD: &str = "01MA2001H6MCZ00WBBRKGZBPB1";
    const ULID_REI_MID: &str = "01MA2005H6MCZ00WBBRKGZBPB2";
    const ULID_REI_NEW: &str = "01MA2009H6MCZ00WBBRKGZBPB3";
    const ULID_PLAIN_SIB: &str = "01MA200FH6MCZ00WBBRKGZBPB4";
    const ULID_OTHER_PLAIN: &str = "01MA200GH6MCZ00WBBRKGZBPB5";
    const ULID_STOPPED_REI: &str = "01MA200HH6MCZ00WBBRKGZBPB6";
    const ULID_STOPPED_PEER: &str = "01MA200JH6MCZ00WBBRKGZBPB7";

    let mut harness = open_shell_harness(1100., 960.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });
    let (proj, proj_dir, proj_node) = create_project(&core, "target-repo", "Target");
    let dir_str = proj_dir.to_str().unwrap();

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_role(&core.db, "r-stopped", "stopped-role", "Stopped Role");

    for (id, status, title, role) in [
        (ULID_REI_OLD, "running", "Rei old", Some("r-rei")),
        (ULID_PLAIN_SIB, "running", "Plain sibling", None),
        (ULID_REI_MID, "running", "Rei mid", Some("r-rei")),
        (ULID_REI_NEW, "running", "Rei new", Some("r-rei")),
        (ULID_OTHER_PLAIN, "running", "Other plain", None),
        (
            ULID_STOPPED_REI,
            "stopped",
            "Stopped Rei",
            Some("r-stopped"),
        ),
        (ULID_STOPPED_PEER, "running", "Live peer", None),
    ] {
        insert_chat_session(
            &core.db,
            id,
            status,
            "codex",
            title,
            role,
            Some(&proj.id),
            Some(dir_str),
        );
    }

    // Tab 1: [Plain_sibling (p1), Rei_old (p2)] so Plain_sibling is the default focused pane!
    let mut layout_1 = PaneLayout::single(Some(ULID_PLAIN_SIB), &[ULID_PLAIN_SIB.into()]);
    let p2 = layout_1.split("p1", SplitOrientation::Row).unwrap();
    layout_1.assign_session(&p2, ULID_REI_OLD).unwrap();
    layout_1.focus_pane("p1");
    let tab_1 = create_tab_with_layout(
        &core.db,
        Some(&proj_node),
        "Plain + Rei",
        layout_1,
        0,
        "2026-12-27T01:00:00Z",
    );

    // Tab 2: [Rei_mid, Rei_new] (two Rei chats in one split!) with Rei_mid focused!
    let mut layout_2 = PaneLayout::single(Some(ULID_REI_MID), &[ULID_REI_MID.into()]);
    let p2_2 = layout_2.split("p1", SplitOrientation::Row).unwrap();
    layout_2.assign_session(&p2_2, ULID_REI_NEW).unwrap();
    layout_2.focus_pane("p1");
    let tab_2 = create_tab_with_layout(
        &core.db,
        Some(&proj_node),
        "Two Rei",
        layout_2,
        1,
        "2026-12-27T02:00:00Z",
    );

    let tab_other = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Other plain",
        &[ULID_OTHER_PLAIN],
        2,
        "2026-12-27T03:00:00Z",
        None,
    );

    // Tab 3: [Stopped_role (stopped), Live_peer (running)] with Live_peer focused!
    let mut layout_stopped = PaneLayout::single(Some(ULID_STOPPED_REI), &[ULID_STOPPED_REI.into()]);
    let ps2 = layout_stopped.split("p1", SplitOrientation::Row).unwrap();
    layout_stopped
        .assign_session(&ps2, ULID_STOPPED_PEER)
        .unwrap();
    layout_stopped.focus_pane(&ps2);
    let tab_stopped_split = create_tab_with_layout(
        &core.db,
        Some(&proj_node),
        "Stopped role + live peer",
        layout_stopped,
        3,
        "2026-12-27T04:00:00Z",
    );

    refresh_and_wait_store(&mut harness, "target fixture loaded", |s| {
        s.roles.len() >= 2 && s.sessions.len() >= 7 && s.nodes.len() >= 5
    });
    store.update(&mut harness.visual, |store, cx| {
        let idle = running_status(Activity::Idle);
        for id in [
            ULID_REI_OLD,
            ULID_PLAIN_SIB,
            ULID_REI_MID,
            ULID_REI_NEW,
            ULID_OTHER_PLAIN,
            ULID_STOPPED_PEER,
        ] {
            store.session_statuses.insert(id.into(), idle.clone());
        }
        store
            .session_statuses
            .insert(ULID_STOPPED_REI.into(), AgentStatus::default());
        // Put unrelated sibling ULID_PLAIN_SIB at rank 0 of chat_view_history!
        store.settings.chat_view_history = vec![ULID_PLAIN_SIB.into()];
        store.revisions.sessions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });

    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_other.id, ULID_OTHER_PLAIN, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // 1. History only has unrelated plain sibling -> header ignores it and falls back to newest Rei (ULID_REI_NEW in tab_2)!
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let view = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection(&view, cx);
        let rei = proj
            .roles
            .iter()
            .find(|g| g.identity.key == "r-rei")
            .unwrap();
        assert_eq!(rei.visible_items.len(), 2);
        assert_eq!(rei.chat_count, 3);
        assert_eq!(
            rei.target,
            (tab_2.id.clone(), ULID_REI_NEW.into()),
            "header ignores unrelated sibling in history and picks newest eligible Rei chat"
        );
    });

    let rei_header = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-rei")
        .unwrap();
    harness
        .visual
        .simulate_click(rei_header.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(
            root.tabs.active().map(|l| l.id.as_str()),
            Some(tab_2.id.as_str())
        );
        assert_eq!(
            root.tabs.active().and_then(|l| l.focused_session_id()),
            Some(ULID_REI_NEW),
            "clicking role header focuses newest eligible Rei pane inside two-Rei split"
        );
    });

    // 2. Now make ULID_REI_OLD the most recently viewed Rei chat while ULID_PLAIN_SIB remains focused in tab_1.
    store.update(&mut harness.visual, |store, cx| {
        store.settings.chat_view_history = vec![
            ULID_PLAIN_SIB.into(),
            ULID_REI_OLD.into(),
            ULID_REI_NEW.into(),
        ];
        store.revisions.settings += 1;
        cx.notify();
    });
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_other.id, ULID_OTHER_PLAIN, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // 2a. Clicking Rei header opens tab_1 and focuses ULID_REI_OLD (NOT plain sibling)!
    let rei_header = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-rei")
        .unwrap();
    harness
        .visual
        .simulate_click(rei_header.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(
            root.tabs.active().map(|l| l.id.as_str()),
            Some(tab_1.id.as_str())
        );
        assert_eq!(
            root.tabs.active().and_then(|l| l.focused_session_id()),
            Some(ULID_REI_OLD),
            "role header focuses the matching Rei pane, ignoring unrelated sibling pane"
        );
    });

    // Restore plain sibling focus on tab_1 (wait for store settle so replace_rows won't clobber)
    // and switch away to tab_other.
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_1.id, ULID_PLAIN_SIB, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_other.id, ULID_OTHER_PLAIN, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // 2b. Clicking tab_1's sidebar ROW keeps existing tab focus policy (focuses ULID_PLAIN_SIB)!
    let tab_1_row = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_1.id)))
        .unwrap();
    harness
        .visual
        .simulate_click(tab_1_row.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(
            root.tabs.active().map(|l| l.id.as_str()),
            Some(tab_1.id.as_str())
        );
        assert_eq!(
            root.tabs.active().and_then(|l| l.focused_session_id()),
            Some(ULID_PLAIN_SIB),
            "row click preserves the tab's focused pane"
        );
    });

    // 2c. Numbered shortcut matches row click and each split consumes exactly one shortcut!
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_other.id, ULID_OTHER_PLAIN, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    sidebar.read_with(&harness.visual, |sidebar, _| {
        let idx_1 = sidebar.test_tab_index_by_node().get(&tab_1.id).copied();
        let idx_2 = sidebar.test_tab_index_by_node().get(&tab_2.id).copied();
        assert_eq!(idx_1, Some(1), "first grouped split consumes shortcut 1");
        assert_eq!(
            idx_2,
            Some(2),
            "second grouped split consumes shortcut 2 (one per split)"
        );
    });
    harness.visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.select_shortcut_row(1, window, cx);
        });
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(
            root.tabs.active().map(|l| l.id.as_str()),
            Some(tab_1.id.as_str())
        );
        assert_eq!(
            root.tabs.active().and_then(|l| l.focused_session_id()),
            Some(ULID_PLAIN_SIB),
            "numbered shortcut matches row click destination"
        );
    });

    // 2d. When plain sibling has attention while Rei is focused, row & shortcut focus attention pane
    //     while role header STILL focuses Rei!
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_1.id, ULID_REI_OLD, window, cx);
        root.activate_sidebar_session(&tab_other.id, ULID_OTHER_PLAIN, window, cx);
    });
    store.update(&mut harness.visual, |store, cx| {
        store
            .session_statuses
            .insert(ULID_PLAIN_SIB.into(), approval_status("ask-plain"));
        store.revisions.sessions += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    harness.visual.update(|window, cx| {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.select_shortcut_row(1, window, cx);
        });
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    harness.read_root(|root, _| {
        assert_eq!(
            root.tabs.active().and_then(|l| l.focused_session_id()),
            Some(ULID_PLAIN_SIB),
            "numbered shortcut focuses the attention pane on a grouped split"
        );
    });

    // 3. Stopped role chat paired with live peer: clicking role header opens and focuses the stopped
    //    role chat WITHOUT auto-resuming it!
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_other.id, ULID_OTHER_PLAIN, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    let stopped_header = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-stopped")
        .expect("stopped role split with live peer is visible under Roles");
    harness
        .visual
        .simulate_click(stopped_header.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    harness.read_root(|root, cx| {
        assert_eq!(
            root.tabs.active().map(|l| l.id.as_str()),
            Some(tab_stopped_split.id.as_str())
        );
        assert_eq!(
            root.tabs.active().and_then(|l| l.focused_session_id()),
            Some(ULID_STOPPED_REI),
            "role header focuses the stopped role chat rather than the live plain peer"
        );
        let stopped_entry = root
            .app_store
            .read(cx)
            .sessions
            .iter()
            .find(|s| s.session_id == ULID_STOPPED_REI)
            .unwrap();
        assert_eq!(
            stopped_entry.status,
            SessionStatus::Stopped,
            "no-auto-resume rule preserved when header opens stopped role chat"
        );
    });
}

#[test]
fn remote_single_role_split_grouping_counts_targeting_transitions_and_all_hosts_parity() {
    const RS_ARCH_A: &str = "01MA3001H6MCZ00WBBRKGZBPB1";
    const RS_ARCH_B: &str = "01MA3005H6MCZ00WBBRKGZBPB2";
    const RS_ARCH_TERM: &str = "01MA3008H6MCZ00WBBRKGZBPB3";
    const RS_ARCH_EMPTY: &str = "01MA300AH6MCZ00WBBRKGZBPB4";
    const RS_REV_1: &str = "01MA300CH6MCZ00WBBRKGZBPB5";

    let mut f = RemoteRolesFixture::new("remote-split-parity");

    let build_overview = |include_second_role_on_pinned: bool| -> runner_core::companion::Overview {
        let pinned_panes = if include_second_role_on_pinned {
            serde_json::json!({
                "split": "row",
                "sizes": [0.5, 0.5],
                "a": {"session": RS_REV_1},
                "b": {"session": REMOTE_OLDER_ID}
            })
        } else {
            serde_json::json!({
                "split": "row",
                "sizes": [0.5, 0.5],
                "a": {"session": REMOTE_OLDER_ID},
                "b": {"session": null}
            })
        };
        serde_json::from_value(serde_json::json!({
            "projects": [
                {"id": "rproj-1", "name": "Host Proj 1"},
                {"id": "rproj-2", "name": "Host Proj 2"}
            ],
            "tabs": [
                {
                    "id": "rtab-pinned-transition",
                    "project": "rproj-1",
                    "name": "Pinned transition",
                    "pinned": true,
                    "panes": pinned_panes,
                    "shells": []
                },
                {
                    "id": "rtab-dup-arch",
                    "project": "rproj-1",
                    "name": "Two architects",
                    "pinned": false,
                    "panes": {
                        "split": "row",
                        "sizes": [0.5, 0.5],
                        "a": {"session": RS_ARCH_A},
                        "b": {"session": RS_ARCH_B}
                    },
                    "shells": []
                },
                {
                    "id": "rtab-arch-term",
                    "project": "rproj-2",
                    "name": "Arch + shell",
                    "pinned": false,
                    "panes": {
                        "split": "column",
                        "sizes": [0.5, 0.5],
                        "a": {"session": "rs-shell"},
                        "b": {"session": RS_ARCH_TERM}
                    },
                    "shells": []
                },
                {
                    "id": "rtab-arch-empty",
                    "project": "rproj-2",
                    "name": "Arch + empty",
                    "pinned": false,
                    "panes": {
                        "split": "row",
                        "sizes": [0.5, 0.5],
                        "a": {"session": RS_ARCH_EMPTY},
                        "b": {"session": null}
                    },
                    "shells": []
                },
                {
                    "id": "rtab-mixed-filtered",
                    "project": "rproj-2",
                    "name": "Working Arch + Stopped Rev",
                    "pinned": false,
                    "panes": {
                        "split": "row",
                        "sizes": [0.5, 0.5],
                        "a": {"session": REMOTE_NEWER_ID},
                        "b": {"session": "rs-rev-stopped"}
                    },
                    "shells": []
                },
                {
                    "id": "rtab-legacy-split",
                    "project": "rproj-2",
                    "name": "Legacy split",
                    "pinned": false,
                    "panes": {
                        "split": "row",
                        "sizes": [0.5, 0.5],
                        "a": {"session": "s-legacy-1"},
                        "b": {"session": "s-legacy-2"}
                    },
                    "shells": []
                }
            ],
            "missions": [
                {
                    "id": "rm-split-linked",
                    "project": "rproj-1",
                    "title": "Remote split mission",
                    "crew": "Crew",
                    "state": "running",
                    "pinned": false,
                    "linkedChat": {"sessionId": REMOTE_OLDER_ID, "title": "Arch 1", "archived": false, "reports": true},
                    "members": [],
                    "asks": [],
                    "shells": []
                }
            ],
            "sessions": {
                "01MA1VP1H6MCZ00WBBRKGZBPBM": {"kind": "chat", "title": "Arch 1", "runtime": "codex", "roleHandle": "architect", "status": "working", "unread": false},
                "01MA1VP9H6MCZ00WBBRKGZBPBN": {"kind": "chat", "title": "Arch mix", "runtime": "codex", "roleHandle": "architect", "status": "working", "unread": false},
                "01MA3001H6MCZ00WBBRKGZBPB1": {"kind": "chat", "title": "Arch A", "runtime": "codex", "roleHandle": "architect", "status": "working", "unread": false},
                "01MA3005H6MCZ00WBBRKGZBPB2": {"kind": "chat", "title": "Arch B", "runtime": "claude-code", "roleHandle": "architect", "status": "working", "unread": false},
                "01MA3008H6MCZ00WBBRKGZBPB3": {"kind": "chat", "title": "Arch Term", "runtime": "codex", "roleHandle": "architect", "status": "idle", "unread": false},
                "01MA300AH6MCZ00WBBRKGZBPB4": {"kind": "chat", "title": "Arch Empty", "runtime": "codex", "roleHandle": "architect", "status": "working", "unread": false},
                "01MA300CH6MCZ00WBBRKGZBPB5": {"kind": "chat", "title": "Rev 1", "runtime": "codex", "roleHandle": "reviewer", "status": "working", "unread": false},
                "rs-rev-stopped": {"kind": "chat", "title": "Rev stopped", "runtime": "codex", "roleHandle": "reviewer", "status": "stopped", "unread": false},
                "rs-shell": {"kind": "shell", "title": "zsh", "runtime": "shell", "status": "idle", "unread": false},
                "s-legacy-1": {"kind": "chat", "title": "Legacy 1", "runtime": "codex", "status": "working", "unread": false},
                "s-legacy-2": {"kind": "chat", "title": "Legacy 2", "runtime": "codex", "status": "working", "unread": false}
            }
        }))
        .unwrap()
    };

    f.fake.set_overview(build_overview(false));
    wait_until(&mut f.visual, "remote split overview loaded", |v| {
        f.sidebar.read_with(v, |s, cx| {
            s.source_nodes(cx)
                .iter()
                .any(|n| n.id == "rtab-pinned-transition")
        })
    });
    f.store.update(&mut f.visual, |store, cx| {
        // Put unrelated remote shell ahead of RS_ARCH_A in host view history.
        store
            .settings
            .remote_chat_view_history
            .insert("host".into(), vec!["rs-shell".into(), RS_ARCH_A.into()]);
        store.revisions.settings += 1;
        cx.notify();
    });
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    // 1. Single-role remote splits group under architect with accurate chat count (5 chats across 4 rows),
    //    ignoring unrelated shell in history and keeping mixed/legacy splits in Sessions.
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let mut active = sidebar.active_session_view(cx);
        active.statuses.stopped = false;
        let proj = sidebar.resolved_active_projection_for_tabs(&TabSet::default(), &active, cx);
        assert!(proj.pinned.is_empty(), "stored remote pin hidden while grouped");
        assert_eq!(proj.roles.len(), 1);
        let arch = &proj.roles[0];
        assert_eq!(arch.identity.key, "architect");
        assert_eq!(arch.visible_items.len(), 4);
        assert_eq!(
            arch.chat_count, 5,
            "rtab-dup-arch contributes 2 chats; empty/shell/linked mission excluded"
        );
        assert_eq!(
            arch.target,
            ("rtab-dup-arch".into(), RS_ARCH_A.into()),
            "remote role header ignores unrelated shell in host history and picks RS_ARCH_A"
        );
        let session_ids: Vec<&str> = proj
            .sessions
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            session_ids,
            vec!["rtab-legacy-split", "rtab-mixed-filtered"],
            "mixed working+stopped remote split leaves Roles before status filtering; legacy split stays in Sessions"
        );
        assert!(sidebar.pin_blocked_for_node("rtab-pinned-transition", cx));
        assert!(sidebar.pin_blocked_for_node("rm-split-linked", cx));
        assert!(sidebar.pin_blocked_for_node("rtab-dup-arch", cx));
        assert!(sidebar.pin_blocked_for_node("rtab-arch-term", cx));
        assert!(sidebar.pin_blocked_for_node("rtab-arch-empty", cx));
        assert!(!sidebar.pin_blocked_for_node("rtab-mixed-filtered", cx));
        assert!(!sidebar.pin_blocked_for_node("rtab-legacy-split", cx));

        let SidebarPreviewData::Active { roles, .. } = sidebar
            .preview_for_tabs(&TabSet::default(), &active, |_| None, cx)
            .unwrap()
        else {
            panic!("expected remote Active preview");
        };
        assert_eq!(roles[0].visible_rows.len(), 4);
        assert_eq!(roles[0].chat_count, 5);
        assert!(roles[0]
            .visible_rows
            .iter()
            .all(|r| r.icon.asset_path() == "columns-2.svg"));
    });
    assert!(
        f.visual
            .debug_bounds("SIDEBAR_ROLE_COUNT_TEXT:architect:5 chats")
            .is_some(),
        "remote rendered role header shows 5 chats across 4 rows"
    );

    // 1b. Compare remote role header destination vs row click vs numbered shortcut on [rs-shell, RS_ARCH_TERM].
    f.store.update(&mut f.visual, |store, cx| {
        store
            .settings
            .remote_chat_view_history
            .insert("host".into(), vec!["rs-shell".into(), RS_ARCH_TERM.into()]);
        store.revisions.settings += 1;
        cx.notify();
    });
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("rtab-legacy-split".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    let arch_header = f
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:architect")
        .unwrap();
    f.visual
        .simulate_click(arch_header.center(), gpui::Modifiers::default());
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.window
        .read_with(&f.visual, |root, _| {
            assert!(
                root.remote_client.active_item() == Some(&RemoteItem::Tab("rtab-arch-term".into()))
            );
            assert_eq!(
                root.front_page_layout()
                    .and_then(PaneLayout::focused_session_id),
                Some(RS_ARCH_TERM),
                "remote role header focuses matching architect pane, ignoring sibling shell"
            );
        })
        .unwrap();

    // Focus the shell pane on rtab-arch-term, switch away, then compare row click vs numbered shortcut.
    f.window
        .update(&mut f.visual, |root, _, cx| {
            if let Some(layout) = root.front_page_layout_mut() {
                layout.focus_session("rs-shell");
            }
            root.remote_client.sync_focused_layout_to_sidebar(cx);
            root.select_remote_item(RemoteItem::Tab("rtab-legacy-split".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    let term_row = f
        .visual
        .debug_bounds("SIDEBAR_ROW active-rtab-arch-term")
        .unwrap();
    f.visual
        .simulate_click(term_row.center(), gpui::Modifiers::default());
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.window
        .read_with(&f.visual, |root, _| {
            assert_eq!(
                root.front_page_layout()
                    .and_then(PaneLayout::focused_session_id),
                Some("rs-shell"),
                "remote split row click preserves focused sibling shell pane"
            );
        })
        .unwrap();

    let term_shortcut_idx = f.sidebar.read_with(&f.visual, |s, _| {
        s.test_tab_index_by_node()
            .get("rtab-arch-term")
            .copied()
            .expect("remote grouped split consumes one shortcut")
    });
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.select_remote_item(RemoteItem::Tab("rtab-legacy-split".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.select_shortcut_row(term_shortcut_idx, window, cx);
        });
    });
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.window
        .read_with(&f.visual, |root, _| {
            assert!(
                root.remote_client.active_item() == Some(&RemoteItem::Tab("rtab-arch-term".into()))
            );
            assert_eq!(
                root.front_page_layout()
                    .and_then(PaneLayout::focused_session_id),
                Some("rs-shell"),
                "remote numbered shortcut matches row click focus destination"
            );
        })
        .unwrap();

    // 2. Remote refresh adds Reviewer to rtab-pinned-transition -> moves out of architect into PINNED
    //    and restores pin behavior for both the tab and its linked mission!
    f.fake.set_overview(build_overview(true));
    wait_until(&mut f.visual, "remote mixed transition loaded", |v| {
        f.sidebar.read_with(v, |s, cx| {
            !s.pin_blocked_for_node("rtab-pinned-transition", cx)
        })
    });
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let active = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection_for_tabs(&TabSet::default(), &active, cx);
        let pinned_ids: Vec<&str> = proj
            .pinned
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(pinned_ids, vec!["rtab-pinned-transition"]);
        assert_eq!(
            proj.pinned[0].missions[0].source.node().id,
            "rm-split-linked"
        );
        assert_eq!(proj.roles[0].visible_items.len(), 3);
        assert_eq!(proj.roles[0].chat_count, 4);
        assert!(!sidebar.pin_blocked_for_node("rtab-pinned-transition", cx));
        assert!(!sidebar.pin_blocked_for_node("rm-split-linked", cx));
        assert_eq!(sidebar.tab_pinned("rtab-pinned-transition", cx), Some(true));
    });

    // 3. Remote refresh removes Reviewer again -> returns to architect with hidden pin preserved!
    f.fake.set_overview(build_overview(false));
    wait_until(&mut f.visual, "remote single-role return loaded", |v| {
        f.sidebar.read_with(v, |s, cx| {
            s.pin_blocked_for_node("rtab-pinned-transition", cx)
        })
    });
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let active = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_active_projection_for_tabs(&TabSet::default(), &active, cx);
        assert!(proj.pinned.is_empty());
        assert_eq!(proj.roles[0].visible_items.len(), 4);
        assert_eq!(proj.roles[0].chat_count, 5);
        assert!(sidebar.pin_blocked_for_node("rm-split-linked", cx));
    });

    // 4. All Hosts view stays unchanged (no Roles section; remote pinned single-role split stays pinned
    //    when Pinned section is on, and All Hosts never applies Active Roles pin blocking).
    let snapshot = f
        .window
        .read_with(&f.visual, |root, cx| root.all_hosts_window_snapshot(cx))
        .unwrap();
    let local_sidebar = f
        .window
        .read_with(&f.visual, |root, _| root.sidebar.clone())
        .unwrap();
    local_sidebar.update(&mut f.visual, |sidebar, cx| {
        assert!(sidebar.has_paired_computers(cx));
        let mut all_hosts_view = sidebar.settings(cx).sidebar.view(PresetKind::AllHosts);
        all_hosts_view.pinned_section = true;
        assert!(!all_hosts_view.shows_roles_section());
        let proj = sidebar.build_all_hosts_projection_with_index(
            &TabSet::default(),
            &all_hosts_view,
            snapshot.active_remote.as_ref(),
            |_| None,
            &sidebar.projection_index(cx),
            cx,
        );
        assert!(
            proj.pinned
                .iter()
                .any(|row| row.head.source.node().id == "rtab-pinned-transition"),
            "All Hosts keeps existing pin rules unchanged for remote single-role split"
        );
        let remote_host = proj
            .online_hosts
            .iter()
            .find(|h| matches!(&h.key, AllHostsKey::Remote(id) if id == "host"))
            .expect("paired remote host shown in All Hosts");
        assert!(
            remote_host
                .items
                .iter()
                .any(|row| row.head.source.node().id == "rtab-dup-arch"),
            "All Hosts keeps unpinned remote single-role split under its host section"
        );
    });
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.all_hosts_override = true;
        assert!(!sidebar.pin_blocked_for_node("rtab-pinned-transition", cx));
        assert!(!sidebar.pin_blocked_for_node("rm-split-linked", cx));
        assert!(!sidebar.is_grouped_role_chat("rtab-pinned-transition", cx));
        sidebar.all_hosts_override = false;
    });
}

#[test]
fn shared_tab_role_key_helpers_cover_local_and_remote_split_fallbacks() {
    use runner_core::companion::{
        Pane, Session, SessionKind, SessionStatus as CompanionStatus, SplitDirection, Status,
    };
    use runner_core::pane_layout::SplitOrientation;

    let make_local_session =
        |id: &str, runtime: &str, role_id: Option<&str>, handle: Option<&str>, archived: bool| {
            DirectSessionEntry {
                claude_account: None,
                session_id: id.into(),
                project_id: None,
                role_id: role_id.map(str::to_owned),
                handle: handle.map(str::to_owned),
                agent_runtime: runtime.into(),
                agent_command: runtime.into(),
                agent_model: None,
                agent_effort: None,
                display_name: id.into(),
                status: SessionStatus::Running,
                title: Some(id.into()),
                live_title: None,
                cwd: None,
                started_at: None,
                stopped_at: None,
                resumable: false,
                native_fork: false,
                forkable: false,
                agent_session_key: None,
                pinned: false,
                archived_at: archived.then(chrono::Utc::now),
                execution_target: Default::default(),
            }
        };

    let sessions = vec![
        make_local_session("s-rei-1", "codex", Some("r-rei"), Some("rei"), false),
        make_local_session("s-rei-2", "claude-code", Some("r-rei"), Some("rei"), false),
        make_local_session("s-rev", "codex", Some("r-rev"), Some("reviewer"), false),
        make_local_session("s-rev-arch", "codex", Some("r-rev"), Some("reviewer"), true),
        make_local_session("s-plain", "codex", None, None, false),
        make_local_session("s-shell", "shell", Some("r-rev"), Some("reviewer"), false),
    ];

    let mut layout = PaneLayout::single(Some("s-rei-1"), &["s-rei-1".into()]);
    let p2 = layout.split("p1", SplitOrientation::Row).unwrap();
    assert_eq!(
        unique_local_tab_role_key(&layout, &sessions).as_deref(),
        Some("r-rei")
    );

    layout.assign_session(&p2, "s-plain").unwrap();
    assert_eq!(
        unique_local_tab_role_key(&layout, &sessions).as_deref(),
        Some("r-rei")
    );

    layout.assign_session(&p2, "s-shell").unwrap();
    assert_eq!(
        unique_local_tab_role_key(&layout, &sessions).as_deref(),
        Some("r-rei")
    );

    layout.assign_session(&p2, "s-rei-2").unwrap();
    assert_eq!(
        unique_local_tab_role_key(&layout, &sessions).as_deref(),
        Some("r-rei")
    );

    layout.assign_session(&p2, "s-rev-arch").unwrap();
    assert_eq!(
        unique_local_tab_role_key(&layout, &sessions).as_deref(),
        Some("r-rei")
    );

    layout.assign_session(&p2, "s-rev").unwrap();
    assert_eq!(unique_local_tab_role_key(&layout, &sessions), None);

    let make_remote_session = |kind: SessionKind, role_handle: Option<&str>| Session {
        kind,
        title: "chat".into(),
        runtime: Some("codex".into()),
        role_handle: role_handle.map(str::to_owned),
        model: None,
        effort: None,
        cwd: None,
        status: CompanionStatus {
            startup_error: None,
            codex_workspace_error: None,
            status: Status::Working,
            reason: None,
            unread: false,
            error_acknowledged: false,
            interrupted_since: None,
        },
        checkout: None,
        resumable: None,
        title_pinned: None,
        default_title: None,
        execution_target: Default::default(),
    };
    let mut remote_sessions = std::collections::BTreeMap::new();
    remote_sessions.insert(
        "rs-1".into(),
        make_remote_session(SessionKind::Chat, Some("rei")),
    );
    remote_sessions.insert(
        "rs-2".into(),
        make_remote_session(SessionKind::Chat, Some("rei")),
    );
    remote_sessions.insert(
        "rs-rev".into(),
        make_remote_session(SessionKind::Chat, Some("reviewer")),
    );
    remote_sessions.insert(
        "rs-agent".into(),
        make_remote_session(SessionKind::Agent, Some("reviewer")),
    );
    remote_sessions.insert(
        "rs-shell".into(),
        make_remote_session(SessionKind::Shell, Some("reviewer")),
    );

    let split_same = Pane::Split {
        split: SplitDirection::Row,
        sizes: [0.5, 0.5],
        a: Box::new(Pane::Leaf {
            session: Some("rs-1".into()),
        }),
        b: Box::new(Pane::Leaf {
            session: Some("rs-2".into()),
        }),
    };
    assert_eq!(
        unique_remote_pane_role_key(&split_same, &remote_sessions).as_deref(),
        Some("rei")
    );

    let split_with_agent_and_shell = Pane::Split {
        split: SplitDirection::Column,
        sizes: [0.5, 0.5],
        a: Box::new(Pane::Leaf {
            session: Some("rs-1".into()),
        }),
        b: Box::new(Pane::Split {
            split: SplitDirection::Row,
            sizes: [0.5, 0.5],
            a: Box::new(Pane::Leaf {
                session: Some("rs-agent".into()),
            }),
            b: Box::new(Pane::Leaf {
                session: Some("rs-shell".into()),
            }),
        }),
    };
    assert_eq!(
        unique_remote_pane_role_key(&split_with_agent_and_shell, &remote_sessions).as_deref(),
        Some("rei")
    );

    let split_mixed = Pane::Split {
        split: SplitDirection::Row,
        sizes: [0.5, 0.5],
        a: Box::new(Pane::Leaf {
            session: Some("rs-rev".into()),
        }),
        b: Box::new(Pane::Leaf {
            session: Some("rs-1".into()),
        }),
    };
    assert_eq!(
        unique_remote_pane_role_key(&split_mixed, &remote_sessions),
        None
    );
}

#[test]
fn remote_split_same_role_pane_focus_updates_header_target_without_refresh() {
    const RS_REI_A: &str = "01MA4001H6MCZ00WBBRKGZBPB1";
    const RS_REI_B: &str = "01MA4009H6MCZ00WBBRKGZBPB2";

    let mut f = RemoteRolesFixture::new("remote-pane-focus-history");
    let overview: runner_core::companion::Overview = serde_json::from_value(serde_json::json!({
        "projects": [{"id": "rproj-1", "name": "Host Proj 1"}],
        "tabs": [
            {
                "id": "rtab-two-rei",
                "project": "rproj-1",
                "name": "Two Rei",
                "pinned": false,
                "panes": {
                    "split": "row",
                    "sizes": [0.5, 0.5],
                    "a": {"session": RS_REI_A},
                    "b": {"session": RS_REI_B}
                },
                "shells": []
            },
            {
                "id": "rtab-other",
                "project": "rproj-1",
                "name": "Other plain",
                "pinned": false,
                "panes": {"session": "rs-other"},
                "shells": []
            }
        ],
        "missions": [],
        "sessions": {
            "01MA4001H6MCZ00WBBRKGZBPB1": {"kind": "chat", "title": "Rei A", "runtime": "codex", "roleHandle": "architect", "status": "idle", "unread": false},
            "01MA4009H6MCZ00WBBRKGZBPB2": {"kind": "chat", "title": "Rei B", "runtime": "codex", "roleHandle": "architect", "status": "idle", "unread": false},
            "rs-other": {"kind": "chat", "title": "Other", "runtime": "codex", "status": "idle", "unread": false}
        }
    }))
    .unwrap();
    f.fake.set_overview(overview);
    wait_until(&mut f.visual, "remote two-Rei split overview loaded", |v| {
        f.sidebar.read_with(v, |s, cx| {
            s.source_nodes(cx).iter().any(|n| n.id == "rtab-two-rei")
        })
    });

    // Clear host view history so no expected history is seeded.
    f.store.update(&mut f.visual, |store, cx| {
        store.settings.remote_chat_view_history.remove("host");
        store.revisions.settings += 1;
        cx.notify();
    });
    f.sidebar.update(&mut f.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    let (pane_a, pane_b) = f
        .window
        .update(&mut f.visual, |root, window, cx| {
            window.activate_window();
            root.window_active = true;
            root.select_remote_item(RemoteItem::Tab("rtab-two-rei".into()), cx);
            let layout = root.front_page_layout().expect("rtab-two-rei layout");
            let leaves = layout.root.leaves();
            let pane_a = leaves
                .iter()
                .find(|l| l.session_id.as_deref() == Some(RS_REI_A))
                .unwrap()
                .id
                .clone();
            let pane_b = leaves
                .iter()
                .find(|l| l.session_id.as_deref() == Some(RS_REI_B))
                .unwrap()
                .id
                .clone();
            (pane_a, pane_b)
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    // 1. Focus B via focus_terminal, immediately leave without any remote refresh, then click role header -> B.
    f.window
        .update(&mut f.visual, |root, window, cx| {
            root.focus_terminal(&pane_b, RS_REI_B, window, cx);
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    let header = f
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:architect")
        .expect("architect header visible");
    f.visual
        .simulate_click(header.center(), gpui::Modifiers::default());
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.window
        .read_with(&f.visual, |root, _| {
            assert!(
                root.remote_client.active_item() == Some(&RemoteItem::Tab("rtab-two-rei".into()))
            );
            assert_eq!(
                root.front_page_layout()
                    .and_then(PaneLayout::focused_session_id),
                Some(RS_REI_B),
                "role header returns to pane B focused before leaving without refresh"
            );
        })
        .unwrap();

    // 2. Focus older pane A via focus_pane, immediately leave without any remote refresh, then click role header -> A
    //    (cannot pass by newest-ULID fallback because B is newer than A!).
    f.window
        .update(&mut f.visual, |root, _, cx| {
            root.focus_pane(&pane_a, cx);
            root.select_remote_item(RemoteItem::Tab("rtab-other".into()), cx);
        })
        .unwrap();
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    let header = f
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:architect")
        .expect("architect header visible");
    f.visual
        .simulate_click(header.center(), gpui::Modifiers::default());
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();
    f.window
        .read_with(&f.visual, |root, _| {
            assert!(
                root.remote_client.active_item() == Some(&RemoteItem::Tab("rtab-two-rei".into()))
            );
            assert_eq!(
                root.front_page_layout()
                    .and_then(PaneLayout::focused_session_id),
                Some(RS_REI_A),
                "role header returns to older pane A focused via focus_pane before leaving without refresh"
            );
        })
        .unwrap();
}
