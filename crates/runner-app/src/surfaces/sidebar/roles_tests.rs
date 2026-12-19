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
fn workspace_projection_places_counts_orders_and_numbers_roles_and_settings_preview() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    let ws_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Projects)
    });

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        let proj = sidebar.resolved_workspace_projection_for_tabs(&tabs, &ws_view, cx);

        assert_eq!(proj.pinned.len(), 1);
        assert_eq!(proj.pinned[0].head.node().id, f.tab_pinned_only);

        let handles: Vec<&str> = proj
            .roles
            .iter()
            .map(|g| g.identity.handle.as_str())
            .collect();
        assert_eq!(handles, vec!["alpha", "pinned-only", "zebra"]);
        assert_eq!(proj.roles[0].identity.label, "Zeta Name");
        assert_eq!(proj.roles[2].identity.label, "Aaron Name");

        assert_eq!(proj.roles[0].visible_items.len(), 2);
        assert_eq!(
            proj.roles[0].visible_items[0].head.node().id,
            f.tab_alpha_old
        );
        assert_eq!(
            proj.roles[0].visible_items[1].head.node().id,
            f.tab_alpha_new
        );

        assert!(proj.roles[1].visible_items.is_empty());
        assert_eq!(
            proj.roles[1].target,
            (f.tab_pinned_only.clone(), "s-pinned-only".into())
        );

        assert_eq!(proj.roles[2].visible_items.len(), 1);
        assert_eq!(proj.roles[2].visible_items[0].missions.len(), 1);
        assert_eq!(
            proj.roles[2].visible_items[0].missions[0].node().id,
            f.m_role_node
        );

        let group_a = proj
            .projects
            .iter()
            .find(|p| p.project.id == f.proj_a_id)
            .unwrap();
        assert!(group_a.items.is_empty());
        assert_eq!(group_a.role_chat_count, 2);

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
                f.tab_plain.as_str(),
                f.tab_split.as_str(),
                f.m_standalone_node.as_str()
            ]
        );
        assert_eq!(group_b.role_chat_count, 1);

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
        for role in &proj.roles {
            for item in &role.visible_items {
                seen.push(item.head.node().id.as_str());
            }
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
        assert_eq!(seen.len(), unique.len(), "no duplicate rows in Workspace");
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
                f.tab_alpha_old.as_str(),
                f.tab_alpha_new.as_str(),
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
            roles,
            projects,
            ..
        } = sidebar
            .preview_for_tabs(&tabs, &ws_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Projects preview");
        };
        assert_eq!(pinned.len(), 1);
        assert_eq!(roles.len(), 3);
        assert_eq!(roles[0].visible_rows.len(), 2);
        assert!(roles[1].visible_rows.is_empty());
        assert_eq!(roles[2].visible_rows.len(), 1);
        assert!(roles[0]
            .visible_rows
            .iter()
            .all(|row| row.icon.asset_path() == "openai.svg"));
        assert_eq!(pinned[0].icon.role_avatar_seed(), Some("pinned-only"));
        assert_eq!(roles[2].visible_rows[0].missions.len(), 1);
        let preview_a = projects
            .iter()
            .find(|(id, _, _, _)| *id == f.proj_a_node)
            .unwrap();
        assert_eq!(preview_a.3, 2);
    });

    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    let under_roles_sel = leak_sel(format!("SIDEBAR_PROJECT_UNDER_ROLES:{}", f.proj_a_node));
    assert!(
        f.harness.visual.debug_bounds(under_roles_sel).is_some(),
        "empty project holding role chats under Roles must show the under-Roles line"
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
    let alpha_name = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-alpha")
        .expect("r-alpha role name rendered");
    let alpha_add = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-alpha")
        .expect("r-alpha role add button rendered");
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
    let proj_row_sel = leak_sel(format!("SIDEBAR_ROW sidebar-project-{}", f.proj_a_id));
    let proj_row = f
        .harness
        .visual
        .debug_bounds(proj_row_sel)
        .expect("project header row rendered");
    assert!(
        (f32::from(alpha_header.size.height) - 34.).abs() < 0.5,
        "compact role header must be 34 px tall at default scale (got {alpha_header:?})"
    );
    assert!(
        (f32::from(alpha_header.size.height) - f32::from(proj_row.size.height)).abs() < 1.5,
        "compact role header height must match single-line project row height (role={alpha_header:?}, project={proj_row:?})"
    );
    assert!(
        (f32::from(pinned_header.size.height) - 34.).abs() < 0.5,
        "pinned-only role header must also be 34 px tall (got {pinned_header:?})"
    );
    assert!(
        (f32::from(alpha_avatar.size.width) - 16.).abs() < 0.5
            && (f32::from(alpha_avatar.size.height) - 16.).abs() < 0.5,
        "compact role avatar must be 16x16 px (got {alpha_avatar:?})"
    );
    assert!(
        alpha_toggle.right() <= alpha_avatar.left(),
        "role chevron must sit left of its avatar (toggle={alpha_toggle:?}, avatar={alpha_avatar:?})"
    );
    assert!(
        alpha_avatar.right() <= alpha_name.left() && alpha_name.right() <= alpha_add.left(),
        "role header order must be chevron, avatar, name, add button"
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
        "avatars of all roles must align horizontally (alpha={alpha_avatar:?}, pinned={pinned_avatar:?}, zebra={zebra_avatar:?})"
    );
    assert!(f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_TOGGLE:r-pinned")
        .is_some());
    assert!(f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_TOGGLE:r-zebra")
        .is_some());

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
    let narrow_pinned_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-pinned")
        .expect("r-pinned header at 220px");
    let narrow_pinned_name = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-pinned")
        .expect("r-pinned name at 220px");
    let narrow_pinned_add = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-pinned")
        .expect("r-pinned add at 220px");
    assert!(
        narrow_pinned_name.right() <= narrow_pinned_add.left()
            && narrow_pinned_add.right() <= narrow_pinned_header.right(),
        "pinned-only role keeps its add button visible when name truncates (header={narrow_pinned_header:?}, name={narrow_pinned_name:?}, add={narrow_pinned_add:?})"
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
    let folded_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-alpha")
        .expect("folded r-alpha header");
    assert!(
        folded_name.right() <= folded_attention.left()
            && folded_attention.size.width > px(0.0)
            && folded_attention.right() <= folded_add.left()
            && folded_add.right() <= folded_header.right(),
        "folded role with attention at 220px keeps attention and + readable inside the header (name={folded_name:?}, attn={folded_attention:?}, add={folded_add:?}, header={folded_header:?})"
    );
}

#[test]
fn active_projection_shares_role_grouping_counts_shortcuts_and_settings_preview() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    let active_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);

        assert_eq!(proj.pinned.len(), 1);
        assert_eq!(proj.pinned[0].head.source.node().id, f.tab_pinned_only);

        let handles: Vec<&str> = proj
            .roles
            .iter()
            .map(|g| g.identity.handle.as_str())
            .collect();
        assert_eq!(handles, vec!["alpha", "pinned-only", "zebra"]);
        assert_eq!(proj.roles[0].visible_items.len(), 1);
        assert_eq!(
            proj.roles[0].visible_items[0].head.source.node().id,
            f.tab_alpha_old
        );
        assert!(proj.roles[1].visible_items.is_empty());
        assert_eq!(proj.roles[2].visible_items.len(), 1);
        assert_eq!(proj.roles[2].visible_items[0].missions.len(), 1);

        let session_ids: Vec<&str> = proj
            .sessions
            .iter()
            .map(|i| i.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            session_ids,
            vec![
                f.tab_plain.as_str(),
                f.tab_split.as_str(),
                f.tab_term.as_str()
            ]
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
                f.tab_pinned_only.as_str(),
                f.tab_alpha_old.as_str(),
                f.tab_zebra.as_str(),
                f.m_role_node.as_str(),
                f.tab_plain.as_str(),
                f.tab_split.as_str(),
                f.tab_term.as_str(),
                f.m_standalone_node.as_str(),
                f.m_orphan_node.as_str(),
            ]
        );

        let SidebarPreviewData::Active {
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
        assert_eq!(roles.len(), 3);
        assert_eq!(roles[0].visible_rows.len(), 1);
        assert!(roles[0]
            .visible_rows
            .iter()
            .all(|row| row.icon.asset_path() == "openai.svg"));
        assert_eq!(sessions.len(), 3);
        assert_eq!(missions.len(), 2);
    });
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
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        cx.notify();
    });

    let mut restrictive_view = active_view;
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

        let mut unpinned_section_ws = ws_view;
        unpinned_section_ws.pinned_section = false;
        let ws_proj =
            sidebar.resolved_workspace_projection_for_tabs(&tabs, &unpinned_section_ws, cx);
        assert!(ws_proj.pinned.is_empty());
        let pinned_role = ws_proj
            .roles
            .iter()
            .find(|g| g.identity.handle == "pinned-only")
            .unwrap();
        assert_eq!(pinned_role.visible_items.len(), 1);
        assert_eq!(
            pinned_role.visible_items[0].head.node().id,
            f.tab_pinned_only
        );
    });
}

#[test]
fn disabling_roles_restores_project_and_session_rows_with_links_pins_and_shortcuts() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    for preset in [PresetKind::Projects, PresetKind::Active] {
        f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
            sidebar.select_sidebar_view(SidebarSelection::View(preset), cx);
            sidebar.update_app_settings(cx, true, |settings| {
                settings.sidebar.view_mut(preset).unwrap().roles_section = false;
                settings.sidebar_collapsed_roles.insert("r-zebra".into());
                true
            });
            let view = sidebar.active_session_view(cx);
            assert!(!sidebar.is_grouped_role_chat(&f.tab_zebra, cx));
            assert!(sidebar
                .roles_section_unpin_drop(&f.tab_pinned_only, cx)
                .is_none());
            if preset == PresetKind::Projects {
                let ws = sidebar.resolved_workspace_projection_for_tabs(&tabs, &view, cx);
                assert!(ws.roles.is_empty());
                assert_eq!(ws.pinned.len(), 1);
                assert!(ws.projects.iter().all(|group| group.role_chat_count == 0));
                let a = ws
                    .projects
                    .iter()
                    .find(|p| p.project.id == f.proj_a_id)
                    .unwrap();
                assert_eq!(a.items.len(), 2);
                assert_eq!(a.items[0].head.node().id, f.tab_alpha_new);
                assert_eq!(a.items[1].head.node().id, f.tab_alpha_old);
                let b = ws
                    .projects
                    .iter()
                    .find(|p| p.project.id == f.proj_b_id)
                    .unwrap();
                assert_eq!(b.items[0].head.node().id, f.tab_zebra);
                assert_eq!(b.items[0].missions[0].node().id, f.m_role_node);
            } else {
                let active = sidebar.resolved_active_projection_for_tabs(&tabs, &view, cx);
                assert!(active.roles.is_empty());
                assert_eq!(active.pinned.len(), 1);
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
            }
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
    }
}

#[test]
fn single_chat_chevron_moves_selection_and_pinned_only_chevron_folds_the_note() {
    let mut f = ProjectionFixture::new();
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
    assert!(visual
        .debug_bounds("SIDEBAR_ROLE_GROUP:r-pinned:selected=false")
        .is_some());
    assert!(f.sidebar.read_with(visual, |sidebar, cx| sidebar
        .tab_selected(&f.tab_pinned_only, cx)));
}

#[test]
fn collapsed_role_skips_shortcuts_across_views_even_with_one_chat() {
    let mut f = ProjectionFixture::new();
    let tabs = f.tabs();
    let active_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
        sidebar.toggle_role("r-alpha", cx);
        sidebar.refresh_shortcut_rows(&tabs, cx);
        let shortcuts: Vec<&str> = sidebar
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.as_str())
            .collect();
        assert!(
            !shortcuts.contains(&f.tab_alpha_old.as_str())
                && !shortcuts.contains(&f.tab_alpha_new.as_str()),
            "folding a multi-chat role removes its children from number shortcuts"
        );
    });

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
        let proj = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);
        let alpha = proj
            .roles
            .iter()
            .find(|g| g.identity.key == "r-alpha")
            .unwrap();
        assert_eq!(alpha.visible_items.len(), 1);
        assert!(
            alpha.is_collapsed(&sidebar.settings(cx).sidebar_collapsed_roles),
            "the role stays folded when Active filters it to a single chat"
        );
        sidebar.refresh_shortcut_rows(&tabs, cx);
        assert!(!sidebar
            .numbered_shortcut_rows
            .iter()
            .any(|r| r.node_id == f.tab_alpha_old));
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
        Some(f.tab_alpha_new.as_str()),
        "clicking the role avatar opens the role target chat"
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
        Some(f.tab_alpha_new.as_str()),
        "clicking the role name opens the role target chat"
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
    let ws_view = f.store.read_with(&f.harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Projects)
    });
    f.harness.read_root(|root, cx| {
        let proj = root
            .sidebar
            .read(cx)
            .resolved_workspace_projection_for_tabs(&root.tabs, &ws_view, cx);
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

    fn pin_both_chats(&mut self) {
        self.harness.visual.update(|window, cx| {
            self.sidebar.update(cx, |sidebar, cx| {
                let drop = sidebar
                    .empty_pin_drop(&self.tab_c1, cx)
                    .expect("unpinned role chat can Drop to pin in empty Workspace PINNED");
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
fn workspace_role_chat_pinning_with_roles_off() {
    let mut f = DragFixture::new(true);
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.update_app_settings(cx, true, |settings| {
            settings
                .sidebar
                .view_mut(PresetKind::Projects)
                .unwrap()
                .roles_section = false;
            true
        });
    });
    f.pin_both_chats();
    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let ws = sidebar.active_session_view(cx);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        assert!(proj.roles.is_empty());
        assert_eq!(proj.pinned.len(), 2);
        assert!(sidebar.roles_section_unpin_drop(&f.tab_c2, cx).is_none());
    });
}

#[test]
fn role_chat_pinning_via_empty_and_populated_pinned_and_unpinning_onto_roles() {
    let mut f = DragFixture::new(true);

    f.pin_both_chats();
    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let ws = f.store.read(cx).settings.sidebar.view(PresetKind::Projects);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        assert_eq!(proj.roles.len(), 1);
        assert!(proj.roles[0].visible_items.is_empty());
        assert_eq!(proj.pinned.len(), 2);
    });

    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            let drop = sidebar
                .roles_section_unpin_drop(&f.tab_c2, cx)
                .expect("pinned role chat can unpin onto ROLES in Workspace");
            sidebar.set_active_drop(&f.tab_c2, drop, "active:roles".into(), cx);
            sidebar.commit_sidebar_drop(&f.tab_c2, window, cx);
        });
    });
    wait_until(&mut f.harness.visual, "tab_c2 unpinned onto ROLES", |v| {
        f.store.read_with(v, |s, _| {
            s.nodes.iter().any(|n| {
                n.id == f.tab_c2
                    && n.pinned_position.is_none()
                    && n.parent_id.as_deref() == Some(f.proj_b_node.as_str())
            })
        })
    });

    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
            assert!(
                sidebar
                    .active_section_drop(&f.tab_c1, ActiveGroup::Sessions, cx)
                    .is_none(),
                "pinned role chat must not unpin onto Sessions"
            );
            let drop = sidebar
                .roles_section_unpin_drop(&f.tab_c1, cx)
                .expect("pinned role chat unpins onto ROLES in Active");
            sidebar.set_active_drop(&f.tab_c1, drop, "active:roles".into(), cx);
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "tab_c1 unpinned onto ROLES in Active",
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
fn role_chat_project_and_recents_drops_move_scope_update_tooltip_and_unlink_mission() {
    let mut f = DragFixture::new(true);

    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let ws = f.store.read(cx).settings.sidebar.view(PresetKind::Projects);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        if let SidebarRow::Tab { node, members, .. } = &proj.roles[0].visible_items[0].head {
            let loc = sidebar.tab_location(node, members, cx);
            let tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
            assert!(
                tip.contains("Codex") && tip.contains("Repo A"),
                "initial tooltip {tip:?} names Codex and Repo A"
            );
        } else {
            panic!("expected tab row");
        }
    });

    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            assert!(
                sidebar
                    .role_chat_scope_drop(&f.tab_c1, Some(&f.proj_a_node), cx)
                    .is_none(),
                "unpinned role chat dropped onto its own project is a no-op"
            );
            sidebar.update_project_container_drop_target(&f.tab_c1, &f.proj_b_node, &[], cx);
            assert_eq!(
                sidebar.drop_marker.as_deref(),
                Some(format!("role-scope:{}", f.proj_b_node).as_str())
            );
            assert!(
                sidebar.drop_target.is_none(),
                "project drop uses whole-project scope highlight, not a reorder insertion line"
            );
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "tab_c1 moved to Repo B and unlinked",
        |v| {
            f.store.read_with(v, |s, _| {
                let moved = s.nodes.iter().any(|n| {
                    n.id == f.tab_c1 && n.parent_id.as_deref() == Some(f.proj_b_node.as_str())
                });
                let unlinked = s
                    .missions
                    .iter()
                    .any(|m| m.mission.id == "m-verify" && m.mission.linked_chat.is_none());
                moved && unlinked
            })
        },
    );
    f.store.read_with(&f.harness.visual, |store, _| {
        let mission_node = store.nodes.iter().find(|n| n.id == f.m_node).unwrap();
        assert_eq!(
            mission_node.parent_id.as_deref(),
            Some(f.proj_a_node.as_str()),
            "mission stays in Repo A when its role chat moves to Repo B"
        );
    });
    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let ws = f.store.read(cx).settings.sidebar.view(PresetKind::Projects);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        if let SidebarRow::Tab { node, members, .. } = &proj.roles[0].visible_items[0].head {
            let loc = sidebar.tab_location(node, members, cx);
            let tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
            assert!(
                tip.contains("Codex") && tip.contains("Repo B"),
                "moved tooltip {tip:?} names Codex and Repo B"
            );
        } else {
            panic!("expected tab row");
        }
    });

    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_root_container_drop_target(&f.tab_c1, &[], cx);
            assert_eq!(sidebar.drop_marker.as_deref(), Some("role-scope:root"));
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

    set_pinned(&f.core.db, &f.tab_c1, true);
    let tab_c1 = f.tab_c1.clone();
    refresh_and_wait_store(&mut f.harness, "tab_c1 pinned in Recents", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_c1 && n.pinned_position.is_some())
    });
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_project_container_drop_target(&f.tab_c1, &f.proj_a_node, &[], cx);
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "pinned tab_c1 moved to Repo A and unpinned",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes.iter().any(|n| {
                    n.id == f.tab_c1
                        && n.parent_id.as_deref() == Some(f.proj_a_node.as_str())
                        && n.pinned_position.is_none()
                })
            })
        },
    );
}

#[test]
fn pinned_role_chat_drops_onto_recents_and_unpins_with_pinned_section_off() {
    let mut f = DragFixture::new(false);

    set_pinned(&f.core.db, &f.tab_c1, true);
    let tab_c1 = f.tab_c1.clone();
    refresh_and_wait_store(&mut f.harness, "tab_c1 pinned in Repo A", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_c1 && n.pinned_position.is_some())
    });
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_root_container_drop_target(&f.tab_c1, &[], cx);
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "pinned role chat dropped onto Recents moves and unpins",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes.iter().any(|n| {
                    n.id == f.tab_c1 && n.parent_id.is_none() && n.pinned_position.is_none()
                })
            })
        },
    );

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
    set_pinned(&f.core.db, &f.tab_c1, true);
    refresh_and_wait_store(
        &mut f.harness,
        "tab_c1 pinned with Pinned section off",
        |s| {
            s.nodes
                .iter()
                .any(|n| n.id == tab_c1 && n.pinned_position.is_some())
        },
    );
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            let drop = sidebar
                .roles_section_unpin_drop(&f.tab_c1, cx)
                .expect("pinned role chat can unpin on ROLES even with Pinned section off");
            sidebar.set_active_drop(&f.tab_c1, drop, "active:roles".into(), cx);
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "tab_c1 unpinned on ROLES with Pinned section off",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes.iter().any(|n| {
                    n.id == f.tab_c1 && n.parent_id.is_none() && n.pinned_position.is_none()
                })
            })
        },
    );

    set_pinned(&f.core.db, &f.tab_c1, true);
    refresh_and_wait_store(&mut f.harness, "tab_c1 re-pinned with Pinned off", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_c1 && n.pinned_position.is_some())
    });
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_project_container_drop_target(&f.tab_c1, &f.proj_a_node, &[], cx);
            sidebar.commit_sidebar_drop(&f.tab_c1, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "pinned role chat dropped on Repo A with Pinned off moves AND unpins",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes.iter().any(|n| {
                    n.id == f.tab_c1
                        && n.parent_id.as_deref() == Some(f.proj_a_node.as_str())
                        && n.pinned_position.is_none()
                })
            })
        },
    );
}

#[test]
fn pointer_dragging_mission_onto_role_header_is_rejected() {
    let mut f = DragFixture::new(false);

    let m_row = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m-verify")
        .expect("standalone mission row visible");
    pointer_begin(&mut f.harness.visual, m_row.center());
    let role_header = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .expect("role header visible");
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
fn pointer_dragging_role_chat_or_plain_tab_onto_linked_mission_in_roles_is_rejected() {
    let mut f = DragFixture::new(true);

    insert_mission(
        &f.core.db,
        "m-b",
        "Verify B",
        "2026-12-17T03:30:00Z",
        Some(&f.proj_b_id),
        Some("s-c2"),
    );
    refresh_and_wait_store(&mut f.harness, "both role chats linked to missions", |s| {
        s.missions
            .iter()
            .any(|m| m.mission.id == "m-b" && m.mission.linked_chat.is_some())
            && s.missions
                .iter()
                .any(|m| m.mission.id == "m-verify" && m.mission.linked_chat.is_some())
    });

    // Fold PROJECTS section so only ROLES is expanded above.
    f.store.update(&mut f.harness.visual, |store, cx| {
        store.settings.sidebar_projects_open = false;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let c1_row_sel = leak_sel(format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_c1));
    let c1_bounds = f
        .harness
        .visual
        .debug_bounds(c1_row_sel)
        .expect("tab_c1 row");
    pointer_begin(&mut f.harness.visual, c1_bounds.center());
    let mb_bounds = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m-b")
        .expect("m-b linked mission row inside ROLES");
    f.harness.visual.simulate_mouse_move(
        mb_bounds.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
    f.sidebar.read_with(&f.harness.visual, |sidebar, _| {
        assert!(
            sidebar.active_drop.is_none() && sidebar.drop_target.is_none(),
            "unpinned role chat over linked mission inside ROLES must NOT arm MoveRoleChat"
        );
    });
    pointer_drop(&mut f.harness.visual, mb_bounds.center());
    f.store.read_with(&f.harness.visual, |s, _| {
        let c1_parent = s
            .nodes
            .iter()
            .find(|n| n.id == f.tab_c1)
            .and_then(|n| n.parent_id.as_deref());
        assert_eq!(
            c1_parent,
            Some(f.proj_a_node.as_str()),
            "tab_c1 stayed in Repo A"
        );
        let m_verify = s
            .missions
            .iter()
            .find(|m| m.mission.id == "m-verify")
            .unwrap();
        assert_eq!(
            m_verify
                .mission
                .linked_chat
                .as_ref()
                .map(|c| c.session_id.as_str()),
            Some("s-c1"),
            "tab_c1 kept its linked mission"
        );
    });

    // Reopen PROJECTS and verify dragging an ordinary tab onto `m-b` inside ROLES is rejected.
    f.store.update(&mut f.harness.visual, |store, cx| {
        store.settings.sidebar_projects_open = true;
        store.revisions.settings += 1;
        cx.notify();
    });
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
    refresh_and_wait_store(&mut f.harness, "plain tab in Repo A loaded", |s| {
        s.nodes.iter().any(|n| n.id == tab_plain_a.id)
    });
    let plain_sel = leak_sel(format!("SIDEBAR_ROW sidebar-tab-{}", tab_plain_a.id));
    let plain_bounds = f
        .harness
        .visual
        .debug_bounds(plain_sel)
        .expect("plain tab in Repo A visible");
    pointer_begin(&mut f.harness.visual, plain_bounds.center());
    let mb_bounds = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m-b")
        .expect("m-b linked mission row inside ROLES");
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
            "plain tab dragged over a linked mission inside ROLES must not arm any drop target"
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
            "plain tab stays in Repo A after drop onto a linked mission inside ROLES"
        );
    });
}

#[test]
fn empty_workspace_drop_to_pin_unlinks_and_pins_linked_mission() {
    let mut f = DragFixture::new(true);

    let m_verify_bounds = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m-verify")
        .expect("m-verify row under tab_c1");
    pointer_begin(&mut f.harness.visual, m_verify_bounds.center());
    let drop_pin_bounds = f
        .harness
        .visual
        .debug_bounds("ACTIVE_DROP_TO_PIN")
        .expect("dragging a linked mission reveals empty Workspace Drop to pin");
    pointer_drop(&mut f.harness.visual, drop_pin_bounds.center());
    wait_until(
        &mut f.harness.visual,
        "linked mission unlinked and pinned via empty Workspace Drop to pin",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .any(|n| n.id == f.m_node && n.pinned_position.is_some())
                    && s.missions
                        .iter()
                        .find(|m| m.mission.id == "m-verify")
                        .is_some_and(|m| m.mission.linked_chat.is_none())
            })
        },
    );
}

#[test]
fn empty_local_roles_plus_opens_roles_step_with_new_role_route() {
    let mut harness = open_shell_harness(1100., 760.);

    let roles_add = harness
        .visual
        .debug_bounds("SIDEBAR_NEW_ROLE_CHAT")
        .expect("ROLES + button visible in empty Workspace");
    harness
        .visual
        .simulate_click(roles_add.center(), gpui::Modifiers::default());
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
fn role_plus_moves_the_launcher_between_roles_and_escape_restores_normal_placement() {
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
    for preset in [PresetKind::Projects, PresetKind::Active] {
        f.sidebar.update(visual, |sidebar, cx| {
            sidebar.select_sidebar_view(SidebarSelection::View(preset), cx);
            sidebar.toggle_role("r-alpha", cx);
        });
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert!(visual
            .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-alpha")
            .is_none());
        click(visual, "SIDEBAR_ROLE_ADD:r-alpha");
        assert_launcher_under_role(visual, "r-alpha");
        click(visual, "SIDEBAR_ROLE_TOGGLE:r-alpha");
        assert!(visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").is_none());
        click(visual, "SIDEBAR_ROLE_TOGGLE:r-alpha");
        assert_launcher_under_role(visual, "r-alpha");
        click(visual, "SIDEBAR_ROLE_ADD:r-pinned");
        assert_launcher_under_role(visual, "r-pinned");
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        if preset == PresetKind::Projects {
            let recents = visual.debug_bounds("SIDEBAR_SECTION:RECENTS").unwrap();
            let row = visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").unwrap();
            assert!(row.top() >= recents.bottom());
        } else {
            assert!(visual.debug_bounds("SIDEBAR_LAUNCHER_TAB").is_none());
        }
    }
    click(visual, "SIDEBAR_ROLE_ADD:r-alpha");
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
                        "a": {"session": "s-split-role"},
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
                "s-legacy": {"kind": "chat", "title": "Legacy chat", "runtime": "codex", "status": "working", "unread": false},
                "s-split-role": {"kind": "chat", "title": "Split role", "runtime": "codex", "roleHandle": "architect", "status": "working", "unread": false},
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

    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        let ws = sidebar.settings(cx).sidebar.view(PresetKind::Projects);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        assert_eq!(proj.roles.len(), 1);
        assert_eq!(proj.roles[0].identity.key, "architect");
        assert_eq!(proj.roles[0].identity.label, "architect");
        assert_ne!(proj.roles[0].identity.label, "LOCAL WRONG NAME");
        assert_eq!(proj.roles[0].visible_items.len(), 2);
        let role_order: Vec<&str> = proj.roles[0]
            .visible_items
            .iter()
            .map(|item| item.head.node().id.as_str())
            .collect();
        assert_eq!(
            role_order,
            vec!["rtab-role-1", "rtab-role-2"],
            "remote Workspace sorts role chats oldest-first by ULID even when newer tab comes first"
        );
        assert_eq!(proj.roles[0].visible_items[0].missions.len(), 1);

        let active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
        let active_proj =
            sidebar.resolved_active_projection_for_tabs(&TabSet::default(), &active_view, cx);
        let active_role_order: Vec<&str> = active_proj.roles[0]
            .visible_items
            .iter()
            .map(|item| item.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            active_role_order,
            vec!["rtab-role-1", "rtab-role-2"],
            "remote Active sorts role chats oldest-first by ULID even when newer tab comes first"
        );

        let SidebarPreviewData::Projects {
            roles: ws_preview_roles,
            ..
        } = sidebar
            .preview_for_tabs(&TabSet::default(), &ws, |_| None, cx)
            .unwrap()
        else {
            panic!("expected remote Projects preview");
        };
        assert_eq!(ws_preview_roles[0].visible_rows.len(), 2);
        assert_eq!(
            ws_preview_roles[0].visible_rows[0].icon.asset_path(),
            "openai.svg"
        );
        assert_eq!(
            ws_preview_roles[0].visible_rows[1].icon.asset_path(),
            "claude.svg"
        );

        let SidebarPreviewData::Active {
            roles: active_preview_roles,
            ..
        } = sidebar
            .preview_for_tabs(&TabSet::default(), &active_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected remote Active preview");
        };
        assert_eq!(active_preview_roles[0].visible_rows.len(), 2);
        assert_eq!(
            active_preview_roles[0].visible_rows[0].icon.asset_path(),
            "openai.svg"
        );
        assert_eq!(
            active_preview_roles[0].visible_rows[1].icon.asset_path(),
            "claude.svg"
        );

        // Remote role chat tooltips include each chat's actual runtime, including overrides.
        if let SidebarRow::Tab { node, members, .. } = &proj.roles[0].visible_items[0].head {
            let loc = sidebar.tab_location(node, members, cx);
            let tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
            assert!(
                tip.contains("Codex"),
                "remote role chat tooltip includes Codex: {tip:?}"
            );
        }
        if let SidebarRow::Tab { node, members, .. } = &proj.roles[0].visible_items[1].head {
            let loc = sidebar.tab_location(node, members, cx);
            let tip = sidebar.role_chat_tooltip(node, members, &loc, cx).unwrap();
            assert!(
                tip.contains("Claude Code") && !tip.contains("Codex"),
                "remote overridden role chat tooltip includes actual runtime Claude Code: {tip:?}"
            );
        }

        let p1 = proj
            .projects
            .iter()
            .find(|p| p.project.id == "rproj-1")
            .unwrap();
        assert!(p1.items.is_empty());
        assert_eq!(p1.role_chat_count, 1);

        let p2 = proj
            .projects
            .iter()
            .find(|p| p.project.id == "rproj-2")
            .unwrap();
        let p2_ids: Vec<&str> = p2.items.iter().map(|i| i.head.node().id.as_str()).collect();
        assert_eq!(p2_ids, vec!["rtab-legacy", "rtab-split"]);
    });

    for selector in [
        "SIDEBAR_MARK_ICON sidebar-tab-rtab-role-1 asset:openai.svg",
        "SIDEBAR_MARK_ICON sidebar-tab-rtab-role-2 asset:claude.svg",
    ] {
        assert!(f.visual.debug_bounds(selector).is_some(), "{selector}");
    }
    assert!(
        f.visual
            .debug_bounds("SIDEBAR_MARK sidebar-tab-rtab-legacy")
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

    // Older host lacking `overview.sidebar` still recognizes single-pane role chats.
    f.sidebar.read_with(&f.visual, |sidebar, cx| {
        assert!(sidebar.is_role_chat_node("rtab-role-1", cx));
        assert!(!sidebar.is_role_chat_node("rtab-legacy", cx));
        assert!(!sidebar.is_role_chat_node("rtab-split", cx));
    });

    // A future/unrecognized wire `sidebar` node kind falls back to Tab via `effective()`,
    // so dragging that pinned role chat onto Roles still recognizes and unpins it.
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
            sidebar.roles_section_unpin_drop("rtab-role-1", cx).is_some(),
            "pinned remote role chat with fallback Tab kind can unpin onto Roles"
        );
    });
}

#[test]
fn remote_role_selection_uses_host_history_updates_catalog_label_and_syncs_active_project() {
    let mut f = RemoteRolesFixture::new("remote-roles-selection");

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
        .expect("remote architect role rendered");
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
                let ws = sidebar.settings(cx).sidebar.view(PresetKind::Projects);
                sidebar
                    .resolved_workspace_projection(&ws, cx)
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
    assert!(
        f.visual.debug_bounds("SIDEBAR_NEW_ROLE_CHAT").is_none()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_ADD:architect")
                .is_none(),
        "remote host missing layout capability hides Roles + and role +"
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
fn workspace_mixed_scope_unpinned_reorder_leaves_role_slot_intact() {
    let mut f = MixedScopeFixture::new();
    let visible = vec![f.tab_a.clone(), f.tab_b.clone()];
    f.harness.visual.update(|window, cx| {
        f.sidebar.update(cx, |sidebar, cx| {
            sidebar.start_sidebar_drag(f.tab_a.clone(), cx);
            sidebar.update_row_drop_target(
                &f.tab_a,
                DropKind::Leaf,
                Some(&f.proj_node),
                &visible,
                &f.tab_b,
                true,
                format!("leaf:{}:true", f.tab_b),
                None,
                cx,
            );
            sidebar.commit_sidebar_drop(&f.tab_a, window, cx);
        });
    });
    wait_until(
        &mut f.harness.visual,
        "plain_a reordered after plain_b leaving role slot intact",
        |v| {
            f.store.read_with(v, |s, _| {
                let mut children: Vec<_> = s
                    .nodes
                    .iter()
                    .filter(|n| n.parent_id.as_deref() == Some(f.proj_node.as_str()))
                    .collect();
                children.sort_by_key(|n| n.position);
                let ids: Vec<&str> = children.iter().map(|n| n.id.as_str()).collect();
                ids == vec![f.tab_role.as_str(), f.tab_b.as_str(), f.tab_a.as_str()]
            })
        },
    );
}

#[test]
fn workspace_mixed_scope_pinned_off_reorder_leaves_role_slot_intact() {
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

    let visible_pinned = vec![f.tab_b.clone(), f.tab_a.clone()];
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
        "pinned plain_b reordered after pinned plain_a with Pinned off",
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
    let needs_sel = leak_sel(format!("LINK_GROUP_STATE {} NeedsYou", f.tab_head));
    let error_sel = leak_sel(format!("LINK_GROUP_STATE {} Error", f.tab_head));
    assert!(
        f.harness.visual.debug_bounds(summary_sel).is_some(),
        "Workspace keeps mission summary on collapsed link group"
    );
    assert!(
        f.harness.visual.debug_bounds(needs_sel).is_some(),
        "Workspace collapsed link group surfaces urgent head approval even when child is settled"
    );

    f.store.update(&mut f.harness.visual, |store, cx| {
        let st = store.session_statuses.get_mut("s-head").unwrap();
        st.observation.interactions.clear();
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
        f.harness.visual.debug_bounds(summary_sel).is_some(),
        "Active keeps mission summary on collapsed link group"
    );
    assert!(
        f.harness.visual.debug_bounds(error_sel).is_some(),
        "Active collapsed link group surfaces urgent head error even when child is settled"
    );

    // Mixed-state urgency: with an errored head AND a Failed mission alongside a NeedsYou mission,
    // linked-group urgency ranks NeedsYou before Error/Failed in both Active and Workspace.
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
        f.harness.visual.debug_bounds(needs_sel).is_some()
            && f.harness.visual.debug_bounds(error_sel).is_none(),
        "Active collapsed group ranks NeedsYou ahead of Error/Failed across head and missions"
    );
    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness.visual.debug_bounds(needs_sel).is_some()
            && f.harness.visual.debug_bounds(error_sel).is_none(),
        "Workspace collapsed group ranks NeedsYou ahead of Error/Failed across head and missions"
    );
}

#[test]
fn collapsed_active_pinned_attention_unfolds_section_and_link_group_to_open_mission() {
    let mut f = LinkedRoleFixture::new();

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    set_pinned(&f.core.db, &f.tab_head, true);
    let tab_head = f.tab_head.clone();
    refresh_and_wait_store(&mut f.harness, "tab_head pinned", |s| {
        s.nodes
            .iter()
            .any(|n| n.id == tab_head && n.pinned_position.is_some())
    });
    f.store.update(&mut f.harness.visual, |store, cx| {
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
            .insert("pinned".into());
        store.revisions.sessions += 1;
        store.revisions.missions += 1;
        store.revisions.settings += 1;
        cx.notify();
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let pinned_attention = f
        .harness
        .visual
        .debug_bounds("ACTIVE_SECTION_ATTENTION:pinned")
        .expect("collapsed Active PINNED header renders attention badge");
    assert!(
        pinned_attention.size.width > px(0.) && pinned_attention.size.height > px(0.),
        "collapsed Active PINNED attention badge must be visible, got {pinned_attention:?}"
    );
    f.harness
        .visual
        .simulate_click(pinned_attention.center(), gpui::Modifiers::default());
    f.harness.visual.run_until_parked();
    f.store.read_with(&f.harness.visual, |s, _| {
        assert!(
            !s.settings
                .sidebar_collapsed_active_groups
                .contains("pinned"),
            "clicking collapsed Active PINNED attention unfolds PINNED"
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
        root.open_launcher_page(ProjectScope::Root, Step::Start, false, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let role_bounds = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .expect("Reviewer role header");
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

    let tabs = store.read_with(&harness.visual, |store, _| TabSet::from_rows(&store.nodes));
    let ws_view = store.read_with(&harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Projects)
    });
    let active_view = store.read_with(&harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });

    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let ws = sidebar.resolved_workspace_projection_for_tabs(&tabs, &ws_view, cx);
        assert_eq!(ws.roles.len(), 1);
        let ws_order: Vec<&str> = ws.roles[0]
            .visible_items
            .iter()
            .map(|item| item.head.node().id.as_str())
            .collect();
        assert_eq!(
            ws_order,
            vec![tab_older_restored.id.as_str(), tab_newer.id.as_str()],
            "Workspace keeps restored Older ahead of Newer despite recreated tab created_at"
        );
        assert_eq!(
            ws.roles[0].target,
            (tab_newer.id.clone(), REMOTE_NEWER_ID.to_owned()),
            "empty-history newest fallback still picks Newer, not the restored Older chat"
        );

        let active = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);
        assert_eq!(active.roles.len(), 1);
        let active_order: Vec<&str> = active.roles[0]
            .visible_items
            .iter()
            .map(|item| item.head.source.node().id.as_str())
            .collect();
        assert_eq!(
            active_order,
            vec![tab_older_restored.id.as_str(), tab_newer.id.as_str()],
            "Active keeps restored Older ahead of Newer despite recreated tab created_at"
        );
        assert_eq!(
            active.roles[0].target,
            (tab_newer.id.clone(), REMOTE_NEWER_ID.to_owned()),
            "Active empty-history newest fallback still picks Newer"
        );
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
    let ws_view = store.read_with(&harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Projects)
    });
    let active_view = store.read_with(&harness.visual, |store, _| {
        store.settings.sidebar.view(PresetKind::Active)
    });

    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let ws = sidebar.resolved_workspace_projection_for_tabs(&tabs, &ws_view, cx);
        let ws_order: Vec<&str> = ws.roles[0]
            .visible_items
            .iter()
            .map(|item| item.head.node().id.as_str())
            .collect();
        assert_eq!(ws_order, vec![tab_older.id.as_str(), tab_newer.id.as_str()]);
        assert_eq!(
            ws.roles[0].target,
            (tab_newer.id.clone(), OVERFLOWING_ULID.to_owned())
        );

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
    codex_mark_sel: &'static str,
    claude_mark_sel: &'static str,
    pinned_mark_sel: &'static str,
    plain_mark_sel: &'static str,
    rename_claude_mark_sel: &'static str,
    rename_codex_mark_sel: &'static str,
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
        let codex_mark_sel = leak_sel(format!(
            "SIDEBAR_MARK_ICON sidebar-tab-{} asset:openai.svg",
            tab_codex.id
        ));
        let claude_mark_sel = leak_sel(format!(
            "SIDEBAR_MARK_ICON sidebar-tab-{} asset:claude.svg",
            tab_claude.id
        ));
        let pinned_mark_sel = leak_sel(format!("SIDEBAR_MARK sidebar-tab-{}", tab_pinned.id));
        let plain_mark_sel = leak_sel(format!("SIDEBAR_MARK sidebar-tab-{}", tab_plain.id));
        let rename_claude_mark_sel = leak_sel(format!(
            "SIDEBAR_MARK_ICON sidebar-rename-{} asset:claude.svg",
            tab_claude.id
        ));
        let rename_codex_mark_sel = leak_sel(format!(
            "SIDEBAR_MARK_ICON sidebar-rename-{} asset:openai.svg",
            tab_codex.id
        ));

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
            codex_mark_sel,
            claude_mark_sel,
            pinned_mark_sel,
            plain_mark_sel,
            rename_claude_mark_sel,
            rename_codex_mark_sel,
        }
    }
}

#[test]
fn role_chat_rows_under_roles_show_actual_runtimes_align_titles_and_anchor_linked_elbows() {
    let mut f = RoleIconFixture::new();

    // Pinned role chat and ordinary chat keep their marks outside Roles.
    let pinned_mark = f
        .harness
        .visual
        .debug_bounds(f.pinned_mark_sel)
        .expect("pinned role chat keeps its mark");
    let pinned_avatar = f
        .harness
        .visual
        .debug_bounds("CHAT_ROLE_AVATAR:reviewer")
        .expect("pinned role chat keeps role avatar outside Roles");
    assert!(
        pinned_avatar.left() >= pinned_mark.left() - px(0.5)
            && pinned_avatar.right() <= pinned_mark.right() + px(0.5),
        "CHAT_ROLE_AVATAR:reviewer must belong to the pinned row, not rows under Roles"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(f.pinned_role_icon_sel)
            .is_some(),
        "pinned role chat mark renders reviewer role avatar"
    );
    let plain_row_sel = leak_sel(format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_plain));
    let plain_row = f
        .harness
        .visual
        .debug_bounds(plain_row_sel)
        .expect("ordinary chat row rendered");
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

    let claude_mark = f
        .harness
        .visual
        .debug_bounds(f.claude_mark_sel)
        .expect("the chat uses Claude even though the role defaults to Codex");
    let claude_row_sel = leak_sel(format!("SIDEBAR_ROW sidebar-tab-{}", f.tab_claude));
    let claude_row = f
        .harness
        .visual
        .debug_bounds(claude_row_sel)
        .expect("role child row rendered");
    let claude_title = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Runtime override")
        .expect("role child title rendered");
    assert!(
        (claude_mark.left() - claude_row.left() - px(11.)).abs() < px(1.)
            && (claude_title.left() - claude_row.left() - (plain_title.left() - plain_row.left()))
                .abs()
                < px(1.),
        "grouped and ordinary chats use the same title inset"
    );

    let assert_workspace_linked_geometry = |f: &mut RoleIconFixture| {
        let toggle_sel = leak_sel(format!("LINK_GROUP_TOGGLE {}", f.tab_codex));
        let stub_sel = leak_sel(format!("LINK_STUB {}", f.tab_codex));
        let branch_sel = leak_sel(format!("LINK_BRANCH {} 0", f.tab_codex));
        let count_sel = leak_sel(format!("LINK_GROUP_COUNT {} 1", f.tab_codex));
        let toggle = f
            .harness
            .visual
            .debug_bounds(toggle_sel)
            .expect("chat disclosure toggle rendered");
        let stub = f
            .harness
            .visual
            .debug_bounds(stub_sel)
            .expect("linked connector stub rendered");
        let branch = f
            .harness
            .visual
            .debug_bounds(branch_sel)
            .expect("linked mission elbow branch rendered");
        assert!(
            f.harness.visual.debug_bounds(count_sel).is_some(),
            "Workspace: expanded linked role chat shows link count"
        );
        let head_title = f
            .harness
            .visual
            .debug_bounds("SIDEBAR_ITEM_TITLE:Route changes")
            .expect("linked role chat title rendered");
        let mark = f
            .harness
            .visual
            .debug_bounds(f.codex_mark_sel)
            .expect("Codex icon");
        let mission_flag = f
            .harness
            .visual
            .debug_bounds("SIDEBAR_MARK sidebar-mission-m-link")
            .expect("linked mission flag rendered");
        assert!(
            (stub.center().x - mark.center().x).abs() <= px(1.0),
            "Workspace: connector stub must align with the chat runtime (mark={mark:?}, stub={stub:?})"
        );
        assert!(
            stub.top() >= mark.center().y - px(0.5),
            "Workspace: connector stub begins below the runtime mark (mark={mark:?}, stub={stub:?})"
        );
        assert!(
            (branch.left() - stub.left()).abs() <= px(0.5),
            "Workspace: mission elbow continues directly from the disclosure stub (stub={stub:?}, branch={branch:?})"
        );
        assert!(
            (f32::from(mission_flag.left() - branch.right()) - 3.0).abs() <= 1.5,
            "Workspace: mission elbow stops cleanly ~3px before the mission flag (branch={branch:?}, flag={mission_flag:?})"
        );
        assert!(
            (mark.left() - toggle.right() - px(6.)).abs() <= px(1.5)
                && (head_title.left() - mark.right() - px(6.)).abs() <= px(1.5),
            "Workspace: the runtime mark sits between disclosure and title"
        );
        assert!(
            f.harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", f.tab_codex)))
                .is_none(),
            "Workspace: role chats keep compact non-Active layout"
        );
    };
    assert_workspace_linked_geometry(&mut f);

    // Verify independent toggles and click hit targets for role chevron, chat disclosure, chat title and mission.
    let toggle_sel = leak_sel(format!("LINK_GROUP_TOGGLE {}", f.tab_codex));
    let toggle_bounds = f.harness.visual.debug_bounds(toggle_sel).unwrap();
    f.harness
        .visual
        .simulate_click(toggle_bounds.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.harness
            .visual
            .debug_bounds("SIDEBAR_ROW sidebar-mission-m-link")
            .is_none()
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rev")
                .is_some(),
        "clicking the chat disclosure folds only its linked missions while keeping the role open"
    );
    assert!(
        f.harness.visual.debug_bounds(f.codex_mark_sel).is_some(),
        "folding linked missions preserves the chat runtime"
    );
    // Unfold missions again, then verify Active view matches the same runtime icon alignment.
    let toggle_bounds = f.harness.visual.debug_bounds(toggle_sel).unwrap();
    f.harness
        .visual
        .simulate_click(toggle_bounds.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m-link")
        .is_some());

    // Clicking the linked chat title selects the chat; clicking the mission selects the mission.
    let head_title = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ITEM_TITLE:Route changes")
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
        "clicking linked role chat title selects the chat without folding"
    );
    let mission_row = f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROW sidebar-mission-m-link")
        .unwrap();
    f.harness
        .visual
        .simulate_click(mission_row.center(), gpui::Modifiers::default());
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();
    assert!(
        f.sidebar
            .read_with(&f.harness.visual, |s, cx| s.mission_selected("m-link", cx)),
        "clicking linked mission selects the mission"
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
    let active_codex_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:openai.svg",
        f.tab_codex
    ));
    let active_claude_mark_sel = leak_sel(format!(
        "SIDEBAR_MARK_ICON active-{} asset:claude.svg",
        f.tab_claude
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
    let active_count_1_sel = leak_sel(format!("LINK_GROUP_COUNT {} 1", f.tab_codex));

    let active_codex_mark = f
        .harness
        .visual
        .debug_bounds(active_codex_mark_sel)
        .expect("Active role chat uses Codex runtime mark");
    assert!(
        f.harness
            .visual
            .debug_bounds(active_claude_mark_sel)
            .is_some(),
        "Active role chat override uses Claude runtime mark"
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
        (active_claude_row.left() - outline.left() - px(6.)).abs() <= px(1.0)
            && outline.left() >= guide.left() + px(2.5),
        "Active linked role group extends 6px into the 8px gap, staying clear of the straight guide (guide={guide:?}, outline={outline:?}, sibling={active_claude_row:?})"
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
        (active_codex_mark.left() - toggle.right() - px(6.)).abs() <= px(1.5)
            && (head_title.left() - active_codex_mark.right() - px(8.)).abs() <= px(1.5),
        "Active: runtime mark sits 6px after disclosure and 8px before title (toggle={toggle:?}, mark={active_codex_mark:?}, title={head_title:?})"
    );

    // Active independent disclosure and hit targets: folding linked missions hides locations and shows summary.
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
                .is_none()
            && f.harness
                .visual
                .debug_bounds(active_count_1_sel)
                .is_none()
            && f.harness
                .visual
                .debug_bounds(leak_sel(format!("LINK_GROUP_SUMMARY {}", f.tab_codex)))
                .is_some()
            && f.harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rev")
                .is_some(),
        "Active: folding linked missions replaces location with mission summary while keeping role expanded"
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
                .debug_bounds(leak_sel(format!("LINK_GROUP_COUNT {} 2", f.tab_codex)))
                .is_some(),
        "Active: second expanded linked mission renders ACTIVE_LOCATION and head updates count to 2"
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

    f.sidebar.update(&mut f.harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
    });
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
    let rename_claude_row_sel = leak_sel(format!("SIDEBAR_ROW sidebar-rename-{}", f.tab_claude));
    assert!(
        f.harness
            .visual
            .debug_bounds(rename_claude_row_sel)
            .is_some(),
        "inline rename row under Roles must render"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(f.rename_claude_mark_sel)
            .is_some(),
        "inline rename row under Roles keeps its runtime mark"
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
    let rename_codex_row_sel = leak_sel(format!("SIDEBAR_ROW sidebar-rename-{}", f.tab_codex));
    assert!(
        f.harness
            .visual
            .debug_bounds(rename_codex_row_sel)
            .is_some(),
        "linked role chat inline rename row under Roles must render"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(f.rename_codex_mark_sel)
            .is_some(),
        "linked role chat inline rename row under Roles keeps its runtime mark"
    );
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

    f.sidebar.read_with(&f.harness.visual, |sidebar, cx| {
        let ws = f.store.read(cx).settings.sidebar.view(PresetKind::Projects);
        let proj = sidebar.resolved_workspace_projection(&ws, cx);
        let items = &proj.roles[0].visible_items;

        let SidebarRow::Tab { node, members, .. } = &items[0].head else {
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
            .find(|item| item.head.node().id == tab_override.id)
            .expect("override role chat item");
        let SidebarRow::Tab { node, members, .. } = &override_item.head else {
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
fn pinned_off_shows_runtime_in_roles_while_pane_header_keeps_role_avatar() {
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
            .is_none(),
        "with Pinned off, pinned role chat inside Roles must not render CHAT_ROLE_AVATAR"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!(
                "SIDEBAR_MARK_ICON sidebar-tab-{} asset:pi.svg",
                f.tab_pinned
            )))
            .is_some(),
        "with Pinned off, a pinned chat under Roles shows its runtime"
    );
    assert!(
        f.harness.visual.debug_bounds(pinned_pin_sel).is_some(),
        "with Pinned off, pinned role chat inside Roles keeps its leading pin glyph"
    );
    assert!(f
        .harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .is_some());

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
            .is_some(),
        "Active: with Pinned off, pinned role chat inside Roles keeps its leading pin glyph"
    );
    assert!(
        f.harness
            .visual
            .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", f.tab_pinned)))
            .is_some(),
        "Active: with Pinned off, pinned role chat inside Roles shows its Active location line"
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
            roles,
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
        assert_eq!(roles[0].visible_rows.len(), 2);
        assert_eq!(roles[0].visible_rows[0].icon.asset_path(), "openai.svg");
        assert_eq!(roles[0].visible_rows[1].icon.asset_path(), "claude.svg");
        assert!(
            roles[0]
                .visible_rows
                .iter()
                .all(|row| row.subtitle.is_none()
                    && row.missions.iter().all(|m| m.subtitle.is_none())),
            "Workspace preview keeps role chats and linked missions compact without location subtitles"
        );
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].icon.asset_path(), "openai.svg");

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
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].icon.role_avatar_seed(), Some("reviewer"));
        assert!(pinned[0]
            .subtitle
            .as_deref()
            .is_some_and(|s| s.contains("repo-pinned")));
        assert_eq!(roles[0].visible_rows.len(), 2);
        assert_eq!(roles[0].visible_rows[0].icon.asset_path(), "openai.svg");
        assert_eq!(roles[0].visible_rows[1].icon.asset_path(), "claude.svg");
        assert!(
            roles[0].visible_rows[0]
                .subtitle
                .as_deref()
                .is_some_and(|s| s.contains("repo-routes"))
                && roles[0].visible_rows[1]
                    .subtitle
                    .as_deref()
                    .is_some_and(|s| s.contains("repo-override")),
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

    // Also render Settings -> Left sidebar populated live preview for both Workspace and Active.
    f.harness.act(|root, window, cx| {
        root.enter_settings_route(Some("sidebar"), window, cx);
    });
    f.harness.visual.update(|window, _| window.refresh());
    f.harness.visual.run_until_parked();

    let role_codex_mark = leak_sel(format!("SETTINGS_PREVIEW_MARK:{}", f.tab_codex));
    let role_claude_mark = leak_sel(format!("SETTINGS_PREVIEW_MARK:{}", f.tab_claude));
    let pinned_mark = leak_sel(format!("SETTINGS_PREVIEW_MARK:{}", f.tab_pinned));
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

    let assert_populated_preview = |visual: &mut VisualTestContext,
                                    label: &str,
                                    expect_subtitle: bool|
     -> gpui::Pixels {
        let preview_role = visual
            .debug_bounds("SETTINGS_PREVIEW_ROLE:r-rev")
            .expect("populated preview role header");
        let preview_avatar = visual
            .debug_bounds("SETTINGS_PREVIEW_ROLE_AVATAR:r-rev")
            .expect("populated preview role avatar");
        let preview_chevron = visual
            .debug_bounds("SETTINGS_PREVIEW_ROLE_CHEVRON:r-rev")
            .expect("populated preview role chevron");
        assert!(
                (preview_avatar.center().y - preview_chevron.center().y).abs() < px(2.0)
                    && preview_chevron.right() <= preview_avatar.left()
                    && preview_role.size.height < px(26.0),
                "{label}: populated preview role header stays single-line compact with leading chevron (role={preview_role:?}, avatar={preview_avatar:?})"
            );
        assert!(visual.debug_bounds(role_codex_mark).is_some());
        let child_mark = visual.debug_bounds(role_claude_mark).unwrap();
        let child_row = visual.debug_bounds(role_claude_row).unwrap();
        let child_title = visual.debug_bounds(role_claude_title).unwrap();
        assert!(
            (child_mark.left() - child_row.left() - px(6.)).abs() < px(1.5)
                && (child_title.left() - child_mark.right() - px(5.)).abs() < px(1.5),
            "{label}: runtime icon precedes the grouped chat title"
        );
        assert_eq!(
            visual.debug_bounds(role_claude_subtitle).is_some(),
            expect_subtitle,
            "{label}: role chat subtitle visibility must match view"
        );
        assert_eq!(
            visual.debug_bounds(role_codex_subtitle).is_some(),
            expect_subtitle,
            "{label}: linked role chat subtitle visibility must match view"
        );
        assert_eq!(
            visual.debug_bounds(mission_subtitle).is_some(),
            expect_subtitle,
            "{label}: linked mission subtitle visibility must match view"
        );
        assert!(
            visual.debug_bounds(pinned_mark).is_some() && visual.debug_bounds(plain_mark).is_some(),
            "{label}: populated preview preserves icons in Pinned and ordinary rows"
        );
        child_row.size.height
    };

    let ws_height = assert_populated_preview(&mut f.harness.visual, "Workspace", false);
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
    let active_height = assert_populated_preview(&mut f.harness.visual, "Active", true);
    assert!(
        active_height > ws_height + px(4.0),
        "Active populated preview renders taller two-line role rows than Workspace (ws={ws_height:?}, active={active_height:?})"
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
            roles: ws_preview_roles,
            ..
        } = sidebar
            .preview_for_tabs(&tabs, &ws_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected Projects preview");
        };
        assert!(
            ws_preview_roles[0]
                .visible_rows
                .iter()
                .all(|r| r.subtitle.is_none() && r.missions.iter().all(|m| m.subtitle.is_none())),
            "Workspace populated preview omits location subtitles under Roles and linked missions"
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
fn active_pinned_off_linked_role_group_shifts_connector_and_rename_realigns() {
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
    let stub_sel = leak_sel(format!("LINK_STUB {}", f.tab_codex));
    let branch_sel = leak_sel(format!("LINK_BRANCH {} 0", f.tab_codex));
    let flag_sel = leak_sel(format!("SIDEBAR_MARK active-{m_link_node}"));

    assert!(
        f.harness.visual.debug_bounds(pin_sel).is_some(),
        "Pinned off in Active shows leading pin glyph on linked role chat head"
    );
    let pinned_mark = f.harness.visual.debug_bounds(mark_sel).unwrap();
    let pinned_stub = f.harness.visual.debug_bounds(stub_sel).unwrap();
    let pinned_branch = f.harness.visual.debug_bounds(branch_sel).unwrap();
    let pinned_flag = f.harness.visual.debug_bounds(flag_sel).unwrap();
    assert!(
        (pinned_stub.center().x - pinned_mark.center().x).abs() <= px(1.0)
            && (f32::from(pinned_flag.left() - pinned_branch.right()) - 3.0).abs() <= 1.5,
        "Pinned linked role chat keeps connector aligned under shifted runtime mark (mark={pinned_mark:?}, stub={pinned_stub:?}, branch={pinned_branch:?}, flag={pinned_flag:?})"
    );

    // Inline rename hides the pin glyph, keeps location visible, and shifts stub + mission back under mark.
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
        "Inline rename on pinned linked role chat hides pin while keeping rename input and location visible"
    );
    let rename_mark = f.harness.visual.debug_bounds(mark_sel).unwrap();
    let rename_stub = f.harness.visual.debug_bounds(stub_sel).unwrap();
    let rename_branch = f.harness.visual.debug_bounds(branch_sel).unwrap();
    let rename_flag = f.harness.visual.debug_bounds(flag_sel).unwrap();
    assert!(
        pinned_mark.left() - rename_mark.left() > px(12.0)
            && (rename_stub.center().x - rename_mark.center().x).abs() <= px(1.0)
            && (f32::from(rename_flag.left() - rename_branch.right()) - 3.0).abs() <= 1.5,
        "Inline rename realigns connector and mission flag under unshifted runtime mark (mark={rename_mark:?}, stub={rename_stub:?}, branch={rename_branch:?}, flag={rename_flag:?})"
    );
}

#[test]
fn active_role_chat_pointer_drag_unpins_links_and_unlinks() {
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

    // 1. Drag pinned role chat from PINNED onto an Active role chat row inside ROLES -> unpins onto ROLES.
    let pinned_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_pinned)))
        .expect("pinned role chat in Active PINNED");
    let claude_row = f
        .harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", f.tab_claude)))
        .expect("role chat in Active ROLES");
    pointer_begin(&mut f.harness.visual, pinned_row.center());
    f.harness.visual.simulate_mouse_move(
        claude_row.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    f.harness.visual.run_until_parked();
    f.sidebar.read_with(&f.harness.visual, |sidebar, _| {
        assert_eq!(
            sidebar.drop_marker.as_deref(),
            Some("active:roles"),
            "dragging a pinned role chat over a role child row in Active arms unpin onto ROLES"
        );
    });
    pointer_drop(&mut f.harness.visual, claude_row.center());
    wait_until(
        &mut f.harness.visual,
        "pinned role chat unpinned into Active ROLES",
        |v| {
            f.store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .find(|n| n.id == f.tab_pinned)
                    .is_some_and(|n| n.pinned_position.is_none())
            }) && v
                .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", m_free_node.id)))
                .is_some()
        },
    );

    // 2. Drag standalone mission onto role chat row inside Active ROLES -> links mission under it.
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

    // 3. Dragging the linked mission over its own Active role group clears drop target; dropping on MISSIONS unlinks.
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
}

#[test]
fn pin_role_and_pin_chat_work_independently_in_both_orders_across_views_with_shortcuts_and_reveal()
{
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
        Some("/tmp/repo-pin-role"),
    )
    .unwrap();
    let proj_node =
        runner_daemon::repo::node::ensure_project_node(&core.db.get().unwrap(), &proj.id)
            .unwrap()
            .id;

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_role(&core.db, "r-rev", "reviewer", "Reviewer");

    insert_chat_session(
        &core.db,
        "s-rei-1",
        "running",
        "claude-code",
        "Ship checklist",
        Some("r-rei"),
        Some(&proj.id),
        Some("/tmp/repo-pin-role"),
    );
    insert_chat_session(
        &core.db,
        "s-rei-2",
        "running",
        "codex",
        "Release notes",
        Some("r-rei"),
        Some(&proj.id),
        Some("/tmp/repo-pin-role"),
    );
    insert_chat_session(
        &core.db,
        "s-rev-1",
        "running",
        "codex",
        "Route changes",
        Some("r-rev"),
        Some(&proj.id),
        Some("/tmp/repo-pin-role"),
    );
    insert_chat_session(
        &core.db,
        "s-plain",
        "running",
        "claude-code",
        "Desktop refactor",
        None,
        Some(&proj.id),
        Some("/tmp/repo-pin-role"),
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
    let tab_plain = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Desktop refactor",
        &["s-plain"],
        3,
        "2026-12-17T04:00:00Z",
        None,
    );
    let mission_node = insert_mission(
        &core.db,
        "m-rei",
        "Verify release",
        "2026-12-17T02:05:00Z",
        Some(&proj.id),
        Some("s-rei-2"),
    );
    {
        let conn = core.db.get().unwrap();
        runner_daemon::repo::mission::set_cwd(&conn, "m-rei", "/tmp/repo-pin-role").unwrap();
    }
    // Order A: pin individual chat first, then pin the role.
    set_pinned(&core.db, &tab_rei_1.id, true);

    refresh_and_wait_store(&mut harness, "pin role fixture loaded", |s| {
        ["s-rei-1", "s-rei-2", "s-rev-1", "s-plain"]
            .into_iter()
            .all(|id| s.sessions.iter().any(|chat| chat.session_id == id))
            && s.roles.iter().any(|r| r.id == "r-rei")
            && s.roles.iter().any(|r| r.id == "r-rev")
            && s.missions.iter().any(|m| m.mission.id == "m-rei")
    });
    store.update(&mut harness.visual, |s, cx| {
        for id in ["s-rei-1", "s-rei-2", "s-rev-1", "s-plain"] {
            s.session_statuses
                .insert(id.into(), running_status(Activity::Idle));
        }
        if let Some(m) = s.missions.iter_mut().find(|m| m.mission.id == "m-rei") {
            m.phase = Some(MissionPhase::NeedsYou);
            m.pending_ask_count = 1;
            m.any_session_live = true;
            m.mission.cwd = Some("/tmp/repo-pin-role".into());
            m.mission.linked_chat = Some(LinkedChat {
                session_id: "s-rei-2".into(),
                title: "Release notes".into(),
                archived: false,
                reports: true,
            });
            m.session_statuses = vec![("mr-slot".into(), approval_status("ask-rei"))];
        }
        s.revisions.sessions += 1;
        s.revisions.missions += 1;
        cx.notify();
    });
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&tab_plain.id, "s-plain", window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Clicking Pin role moves Rei into PINNED after Ship checklist without activating, folding or launching.
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
            .is_none(),
        "unpinned role shows no quiet pin indicator"
    );
    let rei_pin_btn = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_PIN:r-rei")
        .expect("unpinned Rei exposes Pin role action");
    harness
        .visual
        .simulate_click(rei_pin_btn.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    harness.read_root(|root, cx| {
        assert_eq!(root.route, AppRoute::Chat);
        assert_eq!(
            root.tabs.active().map(|t| t.id.as_str()),
            Some(tab_plain.id.as_str()),
            "Pin role must not activate a role chat"
        );
        assert!(
            !root.launcher_page_visible(),
            "Pin role must not start a new chat"
        );
        let settings = &root.app_store.read(cx).settings;
        assert_eq!(settings.sidebar_pinned_roles, vec!["r-rei".to_owned()]);
        assert!(
            !settings.sidebar_collapsed_roles.contains("r-rei"),
            "Pin role must not fold the role"
        );
        let rei_2_node = root
            .app_store
            .read(cx)
            .nodes
            .iter()
            .find(|n| n.id == tab_rei_2.id)
            .unwrap();
        assert!(
            rei_2_node.pinned_position.is_none(),
            "Pin role must never bulk-toggle individual chat pins"
        );
    });

    let ws_pinned_section = harness
        .visual
        .debug_bounds("WORKSPACE_PINNED_SECTION")
        .expect("Workspace PINNED section visible");
    let ws_roles_section = harness
        .visual
        .debug_bounds("WORKSPACE_ROLES_SECTION")
        .expect("Workspace ROLES section still visible for Reviewer");
    let ship_row = harness
        .visual
        .debug_bounds(leak_sel(format!(
            "SIDEBAR_ROW sidebar-tab-{}",
            tab_rei_1.id
        )))
        .expect("individually pinned Ship checklist");
    let rei_header = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rei")
        .expect("pinned Rei header");
    let rev_header = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rev")
        .expect("unpinned Reviewer header");
    assert!(
        ws_pinned_section.contains(&ship_row.center())
            && ws_pinned_section.contains(&rei_header.center())
            && ship_row.bottom() <= rei_header.top()
            && ws_roles_section.contains(&rev_header.center())
            && !ws_roles_section.contains(&rei_header.center()),
        "Rei moves into PINNED after individually pinned rows without duplicating under ROLES"
    );
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
            .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rev")
                .is_none(),
        "pinned Rei shows quiet pin indicator at rest"
    );

    // Workspace projection keeps zero duplicates in Projects and preserves under-Roles count.
    let tabs = store.read_with(&harness.visual, |s, _| TabSet::from_rows(&s.nodes));
    let ws_view = store.read_with(&harness.visual, |s, _| {
        s.settings.sidebar.view(PresetKind::Projects)
    });
    sidebar.read_with(&harness.visual, |sidebar, cx| {
        let proj_ws = sidebar.resolved_workspace_projection_for_tabs(&tabs, &ws_view, cx);
        assert_eq!(proj_ws.pinned.len(), 1);
        assert_eq!(proj_ws.pinned_roles.len(), 1);
        assert_eq!(proj_ws.pinned_roles[0].identity.key, "r-rei");
        assert_eq!(proj_ws.roles.len(), 1);
        assert_eq!(proj_ws.roles[0].identity.key, "r-rev");
        assert_eq!(proj_ws.projects[0].items.len(), 1);
        assert_eq!(proj_ws.projects[0].items[0].head.node().id, tab_plain.id);
        assert_eq!(proj_ws.projects[0].role_chat_count, 2);
    });

    // Switch to Active: Rei stays pinned in PINNED with two-line Active locations on chats and linked mission.
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    let active_pinned = harness
        .visual
        .debug_bounds("ACTIVE_SECTION pinned")
        .expect("Active PINNED section");
    let active_roles = harness
        .visual
        .debug_bounds("ACTIVE_SECTION roles")
        .expect("Active ROLES section");
    let active_rei = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-rei")
        .expect("Active pinned Rei header");
    let active_rei_2 = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_rei_2.id)))
        .expect("Active child row under pinned Rei");
    assert!(
        active_pinned.contains(&active_rei.center())
            && active_pinned.contains(&active_rei_2.center())
            && !active_roles.contains(&active_rei.center())
            && harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", tab_rei_2.id)))
                .is_some()
            && harness
                .visual
                .debug_bounds(leak_sel(format!("ACTIVE_LOCATION {}", mission_node.id)))
                .is_some(),
        "Active shares pinned Rei inside PINNED with Active two-line locations on chats and linked missions"
    );

    // Unpinning Ship checklist returns it under pinned Rei; PINNED now contains ONLY a pinned role,
    // stays visible, and number shortcuts start at 1 on Rei's first child (skipping Rei header).
    set_pinned(&core.db, &tab_rei_1.id, false);
    refresh_and_wait_store(&mut harness, "Ship checklist unpinned", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_rei_1.id)
            .is_some_and(|n| n.pinned_position.is_none())
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    sidebar.read_with(&harness.visual, |sidebar, _| {
        assert_eq!(sidebar.tab_index_by_node.get(&tab_rei_1.id), Some(&1));
        assert_eq!(sidebar.tab_index_by_node.get(&tab_rei_2.id), Some(&2));
        assert_eq!(sidebar.tab_index_by_node.get(&mission_node.id), Some(&3));
        assert_eq!(sidebar.tab_index_by_node.get(&tab_rev_1.id), Some(&4));
        assert_eq!(sidebar.tab_index_by_node.get(&tab_plain.id), Some(&5));
    });
    let pinned_only_role = harness
        .visual
        .debug_bounds("ACTIVE_SECTION pinned")
        .expect("PINNED stays visible when holding only a pinned role");
    let returned_ship = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_rei_1.id)))
        .expect("unpinned Ship checklist returned under pinned Rei");
    assert!(
        pinned_only_role.contains(&returned_ship.center()),
        "unpinned chat returns beneath its pinned role inside PINNED"
    );

    // Folding pinned Rei preserves urgent attention and fits at 220 px; folding Active PINNED shows attention.
    store.update(&mut harness.visual, |s, cx| {
        s.settings.sidebar_width = 220.;
        s.revisions.settings += 1;
        cx.notify();
    });
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.toggle_role("r-rei", cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let folded_rei_header = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    let folded_rei_name = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_NAME:r-rei")
        .unwrap();
    let folded_rei_attn = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ATTENTION:r-rei")
        .expect("folded pinned Rei keeps attention visible");
    let folded_rei_pin = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_PIN:r-rei")
        .unwrap();
    let folded_rei_add = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-rei")
        .unwrap();
    assert!(
        folded_rei_name.right() <= folded_rei_attn.left()
            && folded_rei_attn.right() <= folded_rei_pin.left()
            && folded_rei_pin.right() <= folded_rei_add.left()
            && folded_rei_add.right() <= folded_rei_header.right(),
        "at 220px folded pinned role keeps name, attention, Unpin role and + ordered inside header"
    );
    sidebar.read_with(&harness.visual, |sidebar, _| {
        assert_eq!(sidebar.tab_index_by_node.get(&tab_rei_1.id), None);
        assert_eq!(sidebar.tab_index_by_node.get(&tab_rev_1.id), Some(&1));
    });

    // Collapsing Active PINNED while it holds only a pinned role surfaces its urgent attention and skips shortcuts.
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar_collapsed_active_groups
            .insert("pinned".into());
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("ACTIVE_SECTION_ATTENTION:pinned")
            .is_some(),
        "collapsed Active PINNED aggregates urgent attention from pinned role groups"
    );
    store.update(&mut harness.visual, |s, cx| {
        s.settings.sidebar_collapsed_active_groups.remove("pinned");
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Clicking + on folded pinned Rei (even with ROLES collapsed) expands Rei and shows dashed New tab under Rei.
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar_collapsed_active_groups
            .insert("roles".into());
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let rei_add = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_ADD:r-rei")
        .unwrap();
    harness
        .visual
        .simulate_click(rei_add.center(), gpui::Modifiers::default());
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_LAUNCHER_TAB")
            .is_some(),
        "clicking + on a pinned role shows dashed New tab under that role even when ROLES is collapsed"
    );
    harness.read_root(|root, cx| {
        assert!(
            sidebar.read(cx).has_launcher_row_for(root, cx),
            "has_launcher_row_for recognizes pinned roles"
        );
    });
    harness.act(|root, window, cx| {
        root.close_launcher_page(window, cx);
    });

    // A new eligible chat for Rei automatically joins pinned Rei inside PINNED.
    insert_chat_session(
        &core.db,
        "s-rei-3",
        "running",
        "codex",
        "Link audit",
        Some("r-rei"),
        Some(&proj.id),
        Some("/tmp/repo-pin-role"),
    );
    let tab_rei_3 = create_tab_at(
        &core.db,
        Some(&proj_node),
        "Link audit",
        &["s-rei-3"],
        4,
        "2026-12-17T05:00:00Z",
        None,
    );
    refresh_and_wait_store(&mut harness, "new Rei chat loaded", |s| {
        s.sessions.iter().any(|chat| chat.session_id == "s-rei-3")
    });
    store.update(&mut harness.visual, |s, cx| {
        s.session_statuses
            .insert("s-rei-3".into(), running_status(Activity::Idle));
        s.revisions.sessions += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let new_chat_bounds = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_rei_3.id)))
        .expect("new chat joins pinned Rei");
    assert!(
        harness
            .visual
            .debug_bounds("ACTIVE_SECTION pinned")
            .unwrap()
            .contains(&new_chat_bounds.center()),
        "new eligible chat automatically joins pinned Rei inside PINNED"
    );

    // Keyboard activation (Enter / Space) on Pin/Unpin role hides the quiet pin on focus,
    // toggles once without activating/folding/launching, and reveals the destination section.
    set_pinned(&core.db, &tab_rei_1.id, true);
    refresh_and_wait_store(&mut harness, "Ship checklist re-pinned", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_rei_1.id)
            .is_some_and(|n| n.pinned_position.is_some())
    });
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar_collapsed_active_groups
            .insert("roles".into());
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let (header_focus, pin_focus, add_focus) = sidebar
        .read_with(&harness.visual, |s, _| s.role_action_focus_handles("r-rei"))
        .expect("r-rei action focus handles");
    harness.visual.update(|window, cx| {
        window.focus(&header_focus, cx);
        window.refresh();
    });
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
            .is_none(),
        "focusing pinned role header reveals actions and hides the at-rest quiet pin indicator"
    );
    // Traverse via real Tab / Shift+Tab keystrokes: header -> chevron toggle -> Unpin role -> + -> Unpin role.
    let mut reached_pin = false;
    for _ in 0..4 {
        harness.visual.simulate_keystrokes("tab");
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();
        if harness
            .visual
            .update(|window, _| pin_focus.is_focused(window))
        {
            reached_pin = true;
            break;
        }
    }
    assert!(
        reached_pin,
        "real Tab keystroke traversal from role header must reach Pin/Unpin role"
    );
    harness.visual.simulate_keystrokes("tab");
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .update(|window, _| add_focus.is_focused(window)),
        "real Tab keystroke from Pin/Unpin role must reach +"
    );
    harness.visual.simulate_keystrokes("shift-tab");
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .update(|window, _| pin_focus.is_focused(window)),
        "real Shift+Tab keystroke from + must return to Pin/Unpin role"
    );
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
            .is_none(),
        "focusing Unpin role hides the at-rest quiet pin indicator"
    );
    harness.visual.simulate_keystrokes("enter");
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    store.read_with(&harness.visual, |s, _| {
        assert!(
            s.settings.sidebar_pinned_roles.is_empty(),
            "Enter on focused Unpin role unpins Rei once"
        );
        assert!(
            !s.settings.sidebar_collapsed_active_groups.contains("roles"),
            "unpinning Rei reveals collapsed Active ROLES"
        );
        assert!(
            s.nodes
                .iter()
                .find(|n| n.id == tab_rei_1.id)
                .is_some_and(|n| n.pinned_position.is_some()),
            "unpinning Rei preserves Ship checklist's individual pin"
        );
    });

    // Order B: pin Reviewer first, then traverse via Tab to Rei's Pin role and press Space ->
    // pinned roles stay in pin order [r-rev, r-rei], revealing collapsed PINNED and omitting empty ROLES.
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar_collapsed_active_groups
            .insert("pinned".into());
        s.revisions.settings += 1;
        cx.notify();
    });
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.toggle_role_pin("r-rev", cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let (rei_header_focus, rei_pin_focus, _) = sidebar
        .read_with(&harness.visual, |s, _| s.role_action_focus_handles("r-rei"))
        .expect("r-rei action focus handles");
    harness.visual.update(|window, cx| {
        window.focus(&rei_header_focus, cx);
        window.refresh();
    });
    harness.visual.run_until_parked();
    let mut reached_pin = false;
    for _ in 0..4 {
        harness.visual.simulate_keystrokes("tab");
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();
        if harness
            .visual
            .update(|window, _| rei_pin_focus.is_focused(window))
        {
            reached_pin = true;
            break;
        }
    }
    assert!(
        reached_pin,
        "real Tab keystroke must reach unpinned Rei's Pin role action"
    );
    harness.visual.simulate_keystrokes("space");
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    store.read_with(&harness.visual, |s, _| {
        assert_eq!(
            s.settings.sidebar_pinned_roles,
            vec!["r-rev".to_owned(), "r-rei".to_owned()],
            "Space pins Rei after Reviewer in pin order"
        );
        assert!(
            !s.settings
                .sidebar_collapsed_active_groups
                .contains("pinned"),
            "pinning a role reveals collapsed Active PINNED"
        );
    });
    let rev_b = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").unwrap();
    let rei_b = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    assert!(
        rev_b.bottom() <= rei_b.top()
            && harness
                .visual
                .debug_bounds("ACTIVE_SECTION roles")
                .is_none(),
        "pinned roles follow pin order [Reviewer, Rei] and omit empty Active ROLES"
    );

    // Switch back to Workspace: all roles are pinned -> no misleading empty ROLES section!
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("WORKSPACE_ROLES_SECTION")
            .is_none(),
        "Workspace omits empty ROLES section when every role is pinned"
    );
    let ws_rev_b = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rev").unwrap();
    let ws_rei_b = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    assert!(
        ws_rev_b.bottom() <= ws_rei_b.top(),
        "Workspace shares pin order [Reviewer, Rei] inside PINNED"
    );

    // Settings populated preview renders pinned roles inside PINNED with quiet pin in both views.
    harness.act(|root, window, cx| {
        root.enter_settings_route(Some("sidebar"), window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:r-rev")
            .is_some()
            && harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_ROLE_PIN:r-rei")
                .is_some()
            && harness
                .visual
                .debug_bounds("SETTINGS_PREVIEW_SECTION:roles")
                .is_none(),
        "Settings populated preview shows pinned roles with quiet pin inside PINNED and omits empty ROLES"
    );
}

#[test]
fn pin_role_filters_all_pinned_last_archived_toggle_fallback_and_empty_pin_drag() {
    let mut harness = open_shell_harness(1100., 860.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });

    insert_role(&core.db, "r-rei", "rei", "Rei");
    insert_chat_session(
        &core.db,
        "s-stopped",
        "stopped",
        "codex",
        "Stopped review",
        Some("r-rei"),
        None,
        Some("/tmp/repo-stopped"),
    );
    insert_chat_session(
        &core.db,
        "s-plain",
        "running",
        "claude-code",
        "Ordinary chat",
        None,
        None,
        Some("/tmp/repo-plain"),
    );
    let tab_stopped = create_tab_at(
        &core.db,
        None,
        "Stopped review",
        &["s-stopped"],
        0,
        "2026-12-17T01:00:00Z",
        None,
    );
    let tab_plain = create_tab_at(
        &core.db,
        None,
        "Ordinary chat",
        &["s-plain"],
        1,
        "2026-12-17T02:00:00Z",
        None,
    );

    refresh_and_wait_store(&mut harness, "filter and edge fixture loaded", |s| {
        s.roles.iter().any(|r| r.id == "r-rei")
            && s.sessions.iter().any(|c| c.session_id == "s-stopped")
            && s.sessions.iter().any(|c| c.session_id == "s-plain")
    });
    store.update(&mut harness.visual, |s, cx| {
        s.session_statuses
            .insert("s-plain".into(), running_status(Activity::Idle));
        s.settings.sidebar_pinned_roles = vec!["r-rei".into()];
        s.revisions.sessions += 1;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // 1. Workspace (Stopped ON) shows pinned Rei; Active (Stopped OFF) leaves no empty ghost role.
    assert!(harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").is_some());
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").is_none()
            && harness
                .visual
                .debug_bounds("ACTIVE_SECTION pinned")
                .is_none(),
        "Active hides filtered-out pinned role without leaving an empty ghost role or empty PINNED section"
    );
    store.read_with(&harness.visual, |s, _| {
        assert_eq!(s.settings.sidebar_pinned_roles, vec!["r-rei".to_owned()]);
    });

    // Making s-stopped live brings Rei into Active PINNED (with PINNED holding ONLY Rei).
    {
        let conn = core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET status = 'running' WHERE id = 's-stopped'",
            [],
        )
        .unwrap();
    }
    store.update(&mut harness.visual, |s, cx| {
        if let Some(chat) = s.sessions.iter_mut().find(|c| c.session_id == "s-stopped") {
            chat.status = SessionStatus::Running;
        }
        s.session_statuses
            .insert("s-stopped".into(), running_status(Activity::Idle));
        s.revisions.sessions += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").is_some()
            && harness
                .visual
                .debug_bounds("ACTIVE_SECTION pinned")
                .is_some()
    );

    // 2. Per-view Pinned/Roles toggle fallback remembers sidebar_pinned_roles for re-enabling.
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .pinned_section = false;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("ACTIVE_SECTION pinned")
            .is_none()
            && harness
                .visual
                .debug_bounds("ACTIVE_SECTION roles")
                .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PIN:r-rei")
                .is_none(),
        "disabling Active Pinned section keeps Rei in ROLES fallback without pin action"
    );
    // Workspace still has Pinned ON -> Rei stays in Workspace PINNED!
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("WORKSPACE_PINNED_SECTION")
            .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
                .is_some(),
        "per-view Pinned off in Active leaves Workspace pinned role intact"
    );
    // Turning Roles off in Workspace falls back without losing the remembered role pin.
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar
            .view_mut(PresetKind::Projects)
            .unwrap()
            .roles_section = false;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").is_none()
            && harness
                .visual
                .debug_bounds("WORKSPACE_PINNED_SECTION")
                .is_none(),
        "disabling Workspace Roles falls back role chat to Recents and hides empty PINNED"
    );
    // Re-enable both settings: Rei returns to PINNED in both views!
    store.update(&mut harness.visual, |s, cx| {
        s.settings
            .sidebar
            .view_mut(PresetKind::Projects)
            .unwrap()
            .roles_section = true;
        s.settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .pinned_section = true;
        s.revisions.settings += 1;
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("WORKSPACE_PINNED_SECTION")
            .is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:r-rei")
                .is_some(),
        "re-enabling Roles restores remembered pinned role"
    );

    // 3. Dragging an ordinary chat to pin when PINNED contains ONLY a pinned role works without panic.
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Active), cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let plain_row = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_plain.id)))
        .expect("ordinary chat row in Active Sessions");
    pointer_begin(&mut harness.visual, plain_row.center());
    let drop_pin = harness
        .visual
        .debug_bounds("ACTIVE_DROP_TO_PIN")
        .expect("dragging a chat while PINNED holds only a pinned role reveals inline Drop to pin");
    pointer_drop(&mut harness.visual, drop_pin.center());
    wait_until(
        &mut harness.visual,
        "dragged ordinary chat pinned above pinned role",
        |v| {
            store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .find(|n| n.id == tab_plain.id)
                    .is_some_and(|n| n.pinned_position.is_some())
            })
        },
    );
    let pinned_plain_b = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_plain.id)))
        .unwrap();
    let pinned_rei_b = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    assert!(
        pinned_plain_b.bottom() <= pinned_rei_b.top(),
        "individually pinned chat lands above pinned role Rei"
    );

    // 4. All chats of pinned Rei individually pinned -> Rei stays in PINNED with All chats are pinned note.
    set_pinned(&core.db, &tab_stopped.id, true);
    refresh_and_wait_store(&mut harness, "Rei's only chat individually pinned", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_stopped.id)
            .is_some_and(|n| n.pinned_position.is_some())
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").is_some()
            && harness
                .visual
                .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rei")
                .is_some()
            && harness
                .visual
                .debug_bounds("ACTIVE_SECTION roles")
                .is_none(),
        "all-individually-pinned Rei stays in PINNED with its expanded All chats are pinned child slot"
    );

    // 4b. Even when all visible roles are pinned (ROLES hidden at rest), pointer-dragging an
    // individually pinned role chat back onto its pinned role unpins it with outline + pill
    // feedback in both Active and Workspace (while rejecting non-role chats).
    let plain_pinned_row = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_plain.id)))
        .expect("pinned ordinary chat row in Active");
    let rei_header_active = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    pointer_begin(&mut harness.visual, plain_pinned_row.center());
    harness.visual.simulate_mouse_move(
        rei_header_active.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("PINNED_ROLE_UNPIN_PILL:r-rei")
            .is_none(),
        "dragging an ordinary pinned chat over a pinned role must not arm pinned-role unpin"
    );
    harness.visual.simulate_mouse_up(
        rei_header_active.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    harness.visual.run_until_parked();

    let stopped_pinned_active = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_stopped.id)))
        .expect("individually pinned Rei chat in Active PINNED");
    let rei_children_active = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rei")
        .expect("All chats are pinned slot inside pinned Rei");
    pointer_begin(&mut harness.visual, stopped_pinned_active.center());
    harness.visual.simulate_mouse_move(
        rei_children_active.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("PINNED_ROLE_DROP_OUTLINE:r-rei")
            .is_some()
            && harness
                .visual
                .debug_bounds("PINNED_ROLE_UNPIN_PILL:r-rei")
                .is_some(),
        "Active shows outline and Unpin pill when dragging an individually pinned role chat onto its pinned role"
    );
    pointer_drop(&mut harness.visual, rei_children_active.center());
    wait_until(
        &mut harness.visual,
        "Active drag-unpin onto all-pinned Rei unpins chat back under Rei",
        |v| {
            store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .find(|n| n.id == tab_stopped.id)
                    .is_some_and(|n| n.pinned_position.is_none())
            })
        },
    );
    let returned_active_row = harness
        .visual
        .debug_bounds(leak_sel(format!("SIDEBAR_ROW active-{}", tab_stopped.id)))
        .expect("unpinned chat rendered under pinned Rei in Active");
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rei")
            .unwrap()
            .contains(&returned_active_row.center()),
        "unpinned chat returns inside pinned Rei's children in Active"
    );

    // Repeat the same all-individually-pinned drag-unpin back onto pinned Rei in Workspace.
    set_pinned(&core.db, &tab_stopped.id, true);
    refresh_and_wait_store(&mut harness, "Rei chat re-pinned for Workspace drag", |s| {
        s.nodes
            .iter()
            .find(|n| n.id == tab_stopped.id)
            .is_some_and(|n| n.pinned_position.is_some())
    });
    sidebar.update(&mut harness.visual, |sidebar, cx| {
        sidebar.select_sidebar_view(SidebarSelection::View(PresetKind::Projects), cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("WORKSPACE_ROLES_SECTION")
            .is_none(),
        "Workspace keeps empty ROLES hidden at rest when all visible roles are pinned"
    );
    let stopped_pinned_ws = harness
        .visual
        .debug_bounds(leak_sel(format!(
            "SIDEBAR_ROW sidebar-tab-{}",
            tab_stopped.id
        )))
        .expect("individually pinned Rei chat in Workspace PINNED");
    let rei_header_ws = harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").unwrap();
    pointer_begin(&mut harness.visual, stopped_pinned_ws.center());
    harness.visual.simulate_mouse_move(
        rei_header_ws.center(),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    harness.visual.run_until_parked();
    assert!(
        harness
            .visual
            .debug_bounds("PINNED_ROLE_DROP_OUTLINE:r-rei")
            .is_some()
            && harness
                .visual
                .debug_bounds("PINNED_ROLE_UNPIN_PILL:r-rei")
                .is_some(),
        "Workspace shows outline and Unpin pill when dragging an individually pinned role chat onto its pinned role"
    );
    pointer_drop(&mut harness.visual, rei_header_ws.center());
    wait_until(
        &mut harness.visual,
        "Workspace drag-unpin onto all-pinned Rei unpins chat back under Rei",
        |v| {
            store.read_with(v, |s, _| {
                s.nodes
                    .iter()
                    .find(|n| n.id == tab_stopped.id)
                    .is_some_and(|n| n.pinned_position.is_none())
            })
        },
    );
    let returned_ws_row = harness
        .visual
        .debug_bounds(leak_sel(format!(
            "SIDEBAR_ROW sidebar-tab-{}",
            tab_stopped.id
        )))
        .expect("unpinned chat rendered under pinned Rei in Workspace");
    assert!(
        harness
            .visual
            .debug_bounds("SIDEBAR_ROLE_CHILDREN:r-rei")
            .unwrap()
            .contains(&returned_ws_row.center()),
        "unpinned chat returns inside pinned Rei's children in Workspace"
    );

    // 5. Archiving Rei's last chat removes Rei completely (no empty ghost role).
    {
        let conn = core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET archived_at = '2026-12-18T00:00:00Z' WHERE id = 's-stopped'",
            [],
        )
        .unwrap();
        runner_daemon::repo::node::delete(&conn, &tab_stopped.id).unwrap();
    }
    refresh_and_wait_store(&mut harness, "Rei last chat archived", |s| {
        !s.nodes.iter().any(|n| n.id == tab_stopped.id)
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    assert!(
        harness.visual.debug_bounds("SIDEBAR_ROLE:r-rei").is_none(),
        "archiving a pinned role's last chat leaves no empty ghost role"
    );
}

#[test]
fn remote_role_pin_stays_isolated_per_computer_and_updates_shortcuts() {
    let mut f = RemoteRolesFixture::new("remote-role-pin-isolation");
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    assert!(
        f.visual.debug_bounds("SIDEBAR_ROLE:architect").is_some()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_PIN:architect")
                .is_some()
            && f.visual
                .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:architect")
                .is_none(),
        "remote role header exposes Pin role action"
    );

    let pin_btn = f
        .visual
        .debug_bounds("SIDEBAR_ROLE_PIN:architect")
        .expect("remote architect Pin role button");
    f.visual
        .simulate_click(pin_btn.center(), gpui::Modifiers::default());
    f.visual.update(|window, _| window.refresh());
    f.visual.run_until_parked();

    assert!(
        f.visual
            .debug_bounds("SIDEBAR_ROLE_PINNED_INDICATOR:architect")
            .is_some()
            && f.visual.debug_bounds("WORKSPACE_PINNED_SECTION").is_some(),
        "clicking Pin role moves remote architect into PINNED with quiet pin indicator"
    );
    f.store.read_with(&f.visual, |store, _| {
        assert!(
            store.settings.sidebar_pinned_roles.is_empty(),
            "remote role pin must never mutate local computer's sidebar_pinned_roles"
        );
        assert_eq!(
            store.settings.remote_sidebars["host"].pinned_roles,
            vec!["architect".to_owned()],
            "remote role pin persists under the remote computer's remote_sidebars entry"
        );
        assert!(
            !store.settings.remote_sidebars.contains_key("other-host"),
            "remote role pin stays isolated to this remote computer"
        );
    });
    f.sidebar.read_with(&f.visual, |sidebar, _| {
        assert_eq!(
            sidebar.tab_index_by_node.get("rtab-role-1"),
            Some(&1),
            "remote shortcuts immediately reflect pinned role at the top of PINNED"
        );
    });
}

#[test]
fn pin_and_unpin_role_scroll_reveals_moved_header_preserving_fold_and_selection() {
    let mut harness = open_shell_harness(1100., 360.);
    let (core, store, sidebar) = harness.read_root(|root, cx| {
        (
            root.app_store.read(cx).test_core.clone(),
            root.app_store.clone(),
            root.sidebar.clone(),
        )
    });

    insert_role(&core.db, "r-alpha", "alpha", "Alpha");
    insert_role(&core.db, "r-zeta", "zeta", "Zeta");
    let mut pinned_tab_ids = Vec::new();
    for i in 0..8 {
        let sid = format!("s-pin-{i}");
        let title = format!("Pinned chat {i}");
        insert_chat_session(&core.db, &sid, "running", "codex", &title, None, None, None);
        let tab = create_tab_at(
            &core.db,
            None,
            &title,
            &[&sid],
            i,
            &format!("2026-12-17T00:0{i}:00Z"),
            None,
        );
        set_pinned(&core.db, &tab.id, true);
        pinned_tab_ids.push((tab.id, sid));
    }
    for i in 0..6 {
        let sid = format!("s-alpha-{i}");
        let title = format!("Alpha chat {i}");
        insert_chat_session(
            &core.db,
            &sid,
            "running",
            "codex",
            &title,
            Some("r-alpha"),
            None,
            None,
        );
        create_tab_at(
            &core.db,
            None,
            &title,
            &[&sid],
            10 + i,
            &format!("2026-12-17T01:0{i}:00Z"),
            None,
        );
    }
    insert_chat_session(
        &core.db,
        "s-zeta-0",
        "running",
        "codex",
        "Zeta chat",
        Some("r-zeta"),
        None,
        None,
    );
    create_tab_at(
        &core.db,
        None,
        "Zeta chat",
        &["s-zeta-0"],
        20,
        "2026-12-17T02:00:00Z",
        None,
    );

    refresh_and_wait_store(&mut harness, "scrolled role pin fixture loaded", |s| {
        s.sessions.iter().any(|c| c.session_id == "s-zeta-0")
            && s.roles.iter().any(|r| r.id == "r-zeta")
    });
    store.update(&mut harness.visual, |s, cx| {
        for (_, sid) in &pinned_tab_ids {
            s.session_statuses
                .insert(sid.clone(), running_status(Activity::Idle));
        }
        for i in 0..6 {
            s.session_statuses
                .insert(format!("s-alpha-{i}"), running_status(Activity::Idle));
        }
        s.session_statuses
            .insert("s-zeta-0".into(), running_status(Activity::Idle));
        s.settings.sidebar_collapsed_roles.insert("r-zeta".into());
        s.revisions.sessions += 1;
        s.revisions.settings += 1;
        cx.notify();
    });
    let (selected_tab, selected_session) = pinned_tab_ids[0].clone();
    harness.act(|root, window, cx| {
        root.activate_sidebar_session(&selected_tab, &selected_session, window, cx);
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();

    // Scroll to the bottom so PINNED is above the viewport and folded Zeta is visible at the bottom.
    let (viewport, max_y) = sidebar.read_with(&harness.visual, |s, _| {
        (s.scroll.bounds(), s.scroll.max_offset().y)
    });
    assert!(
        max_y > px(120.),
        "fixture must overflow vertically (viewport={viewport:?}, max_y={max_y:?})"
    );
    sidebar.update(&mut harness.visual, |s, cx| {
        s.scroll.set_offset(gpui::point(px(0.), -max_y));
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    let before_pin_scroll = sidebar.read_with(&harness.visual, |s, _| s.scroll.offset().y);

    // Pin folded Zeta: it moves up to PINNED (which was above the viewport) and scrolls into view,
    // preserving both Zeta's fold and the active chat selection.
    sidebar.update(&mut harness.visual, |s, cx| {
        s.toggle_role_pin("r-zeta", cx);
    });
    for _ in 0..3 {
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();
    }
    let (after_pin_scroll, after_pin_viewport) = sidebar.read_with(&harness.visual, |s, _| {
        (s.scroll.offset().y, s.scroll.bounds())
    });
    let pinned_zeta_bounds = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-zeta")
        .expect("pinned Zeta header");
    assert!(
        after_pin_scroll > before_pin_scroll
            && pinned_zeta_bounds.top() >= after_pin_viewport.top() - px(1.)
            && pinned_zeta_bounds.bottom() <= after_pin_viewport.bottom() + px(1.),
        "pinning lower role scrolls moved header into viewport (before={before_pin_scroll:?}, after={after_pin_scroll:?}, header={pinned_zeta_bounds:?}, viewport={after_pin_viewport:?})"
    );
    harness.read_root(|root, cx| {
        assert!(
            root.app_store
                .read(cx)
                .settings
                .sidebar_collapsed_roles
                .contains("r-zeta"),
            "scroll reveal on pin preserves Zeta's fold"
        );
        assert_eq!(
            root.tabs.active().map(|t| t.id.as_str()),
            Some(selected_tab.as_str()),
            "scroll reveal on pin preserves current selection"
        );
    });

    // Scroll back to the very top so ROLES -> Zeta is below the viewport, then unpin Zeta:
    // the sidebar scrolls down to keep Zeta visible under ROLES while preserving fold and selection.
    sidebar.update(&mut harness.visual, |s, cx| {
        s.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    });
    harness.visual.update(|window, _| window.refresh());
    harness.visual.run_until_parked();
    sidebar.update(&mut harness.visual, |s, cx| {
        s.toggle_role_pin("r-zeta", cx);
    });
    for _ in 0..3 {
        harness.visual.update(|window, _| window.refresh());
        harness.visual.run_until_parked();
    }
    let (after_unpin_scroll, after_unpin_viewport) = sidebar.read_with(&harness.visual, |s, _| {
        (s.scroll.offset().y, s.scroll.bounds())
    });
    let unpinned_zeta_bounds = harness
        .visual
        .debug_bounds("SIDEBAR_ROLE:r-zeta")
        .expect("unpinned Zeta header under ROLES");
    assert!(
        after_unpin_scroll < px(0.)
            && unpinned_zeta_bounds.top() >= after_unpin_viewport.top() - px(1.)
            && unpinned_zeta_bounds.bottom() <= after_unpin_viewport.bottom() + px(1.),
        "unpinning role scrolls moved header back into viewport (after={after_unpin_scroll:?}, header={unpinned_zeta_bounds:?}, viewport={after_unpin_viewport:?})"
    );
}
