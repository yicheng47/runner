use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::TimeZone;
use gpui::{div, prelude::*, Context, Entity, Render, TestAppContext, WeakEntity, Window};
use runner_core::companion::{
    Checkout, CheckoutKind, LinkedChat as CompanionLinkedChat, Mission as CompanionMission,
    MissionState, Overview, Pane, Project as CompanionProject, Session as CompanionSession,
    SessionKind, SessionStatus as CompanionSessionStatus, SidebarNode, SidebarNodeKind,
    SplitDirection, Status as CompanionStatus, Tab as CompanionTab,
};
use runner_core::protocol::files::WorktreeKind;
use runner_core::protocol::mission::MissionSummary;
use runner_core::protocol::model::{Mission, MissionStatus, Role, SessionStatus};
use runner_core::protocol::node::{NodeRow as ProtocolNodeRow, NodeType};
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::session::DirectSessionEntry;
use runner_core::protocol::status::{Activity, AgentObservation, AgentStatus, Lifecycle};
use runner_core::protocol::worktree::WorktreeCheckout;
use runner_core::protocol::{LinkedChat, MissionPhase};

use super::projection_index::metrics::{measure, ProjectionMetrics};
use super::*;
use crate::app_settings::{AppSettings, PresetKind, SidebarSelection};
use crate::app_store::WorktreeQueryKey;
use crate::surfaces::front_page::{FrontPageClient, FrontPageTarget, RemoteAccess};
use crate::surfaces::remote_client::model::Connection;

struct BareWindow;

impl Render for BareWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn empty_store(cx: &mut TestAppContext, temp: &std::path::Path) -> Entity<AppStore> {
    use runner_daemon::{db, session, shell_path};
    use std::sync::RwLock;

    let pool = Arc::new(db::open_fixture_pool(&temp.join("runner.db")).unwrap());
    let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
    let runtime_discovery = Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
    let core = crate::test_support::core(
        pool,
        temp.to_owned(),
        session::SessionManager::new(
            runtime_shell_env.clone(),
            runtime_discovery.clone(),
            Arc::new(session::pty_runtime::PtyRuntime::new()),
        ),
        runtime_shell_env,
        runtime_discovery,
    );
    cx.new(|cx| {
        AppStore::new(
            core,
            None,
            None,
            temp.join("settings.json"),
            AppSettings::default(),
            None,
            cx,
        )
    })
}

fn make_worktree(
    top: &str,
    main_checkout: &str,
    kind: WorktreeKind,
    branch: Option<&str>,
    commit: Option<&str>,
    missing: bool,
) -> WorktreeCheckout {
    WorktreeCheckout::Git {
        top: PathBuf::from(top),
        main_checkout: PathBuf::from(main_checkout),
        kind,
        managed: kind == WorktreeKind::Linked,
        branch: branch.map(str::to_owned),
        commit: commit.map(str::to_owned),
        missing,
        missing_branch: None,
        candidate_branches: Vec::new(),
    }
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

fn make_role(id: &str, handle: &str, display_name: &str, runtime: &str) -> Role {
    let ts = chrono::Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
    Role {
        id: id.into(),
        handle: handle.into(),
        display_name: display_name.into(),
        runtime: runtime.into(),
        command: runtime.into(),
        args: Vec::new(),
        working_dir: None,
        system_prompt: None,
        env: HashMap::new(),
        model: None,
        effort: None,
        codex_speed: None,
        created_at: ts,
        updated_at: ts,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_session(
    session_id: &str,
    project_id: Option<&str>,
    role_id: Option<&str>,
    handle: Option<&str>,
    runtime: &str,
    title: Option<&str>,
    cwd: Option<&str>,
    pinned: bool,
) -> DirectSessionEntry {
    let ts = chrono::Utc.with_ymd_and_hms(2026, 12, 1, 1, 0, 0).unwrap();
    DirectSessionEntry {
        claude_account: None,
        session_id: session_id.into(),
        project_id: project_id.map(str::to_owned),
        role_id: role_id.map(str::to_owned),
        handle: handle.map(str::to_owned),
        agent_runtime: runtime.into(),
        agent_command: runtime.into(),
        agent_model: None,
        agent_effort: None,
        display_name: handle.unwrap_or(runtime).into(),
        status: SessionStatus::Running,
        title: title.map(str::to_owned),
        live_title: None,
        cwd: cwd.map(str::to_owned),
        started_at: Some(ts),
        stopped_at: None,
        resumable: true,
        native_fork: false,
        forkable: false,
        agent_session_key: None,
        pinned,
        archived_at: None,
        execution_target: Default::default(),
    }
}

fn make_tab_layout(tab_id: &str, parent_id: Option<&str>, session_ids: &[&str]) -> PaneLayout {
    let mut layout = PaneLayout::single(Some(session_ids[0]), &[]);
    if session_ids.len() > 1 {
        let second = layout
            .split("p1", runner_core::pane_layout::SplitOrientation::Row)
            .unwrap();
        layout.assign_session(&second, session_ids[1]).unwrap();
    }
    layout.id = tab_id.into();
    layout.parent_id = parent_id.map(str::to_owned);
    layout
}

fn make_mission_summary(
    id: &str,
    title: &str,
    project_id: Option<&str>,
    cwd: Option<&str>,
    linked_chat: Option<LinkedChat>,
    pinned: bool,
) -> MissionSummary {
    let ts = chrono::Utc.with_ymd_and_hms(2026, 12, 1, 2, 0, 0).unwrap();
    MissionSummary {
        session_statuses: vec![(format!("{id}-slot"), running_status(Activity::Working))],
        mission: Mission {
            id: id.into(),
            crew_id: Some("crew-0".into()),
            project_id: project_id.map(str::to_owned),
            title: title.into(),
            status: MissionStatus::Running,
            goal_override: None,
            cwd: cwd.map(str::to_owned),
            started_at: ts,
            stopped_at: None,
            pinned_at: pinned.then_some(ts),
            archived_at: None,
            linked_chat,
        },
        crew_name: Some("Crew".into()),
        pending_ask_count: 0,
        any_session_live: true,
        all_sessions_live: true,
        activity: None,
        phase: Some(MissionPhase::Working),
    }
}

fn iso_timestamp(seq: usize) -> String {
    let secs = (seq % 60) as u32;
    let mins = ((seq / 60) % 60) as u32;
    let hours = ((seq / 3600) % 24) as u32;
    format!("2026-12-10T{hours:02}:{mins:02}:{secs:02}Z")
}

struct ScaleFixture {
    _temp: tempfile::TempDir,
    cx: TestAppContext,
    store: Entity<AppStore>,
    sidebar: Entity<Sidebar>,
    window: gpui::WindowHandle<BareWindow>,
    tabs: TabSet,
    total_nodes: usize,
    project_count: usize,
    leaf_count: usize,
}

impl ScaleFixture {
    fn new(total_nodes: usize) -> Self {
        let project_count = match total_nodes {
            10 => 2,
            100 => 10,
            1_000 => 50,
            n => (n / 20).clamp(2, 50),
        };
        assert!(total_nodes >= project_count + 8);
        let leaf_count = total_nodes - project_count;

        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = empty_store(&mut cx, temp.path());

        let roles = vec![
            make_role("role-0", "coder", "Coder", "codex"),
            make_role("role-1", "reviewer", "Reviewer", "codex"),
            make_role("role-2", "architect", "Architect", "claude-code"),
            make_role("role-3", "ops", "Ops", "gemini"),
        ];

        let mut projects = Vec::with_capacity(project_count);
        let mut nodes = Vec::with_capacity(total_nodes);
        let mut sessions = Vec::new();
        let mut missions = Vec::new();
        let mut statuses = BTreeMap::new();
        let mut worktrees = BTreeMap::new();

        for p in 0..project_count {
            let proj_id = format!("proj-{p:03}");
            let node_id = format!("node-proj-{p:03}");
            let main_cwd = format!("/Users/fixture/repos/project-{p:03}");
            let wt_a = format!("{main_cwd}/.worktrees/feat-a");
            let wt_b = format!("{main_cwd}/.worktrees/feat-b");
            let branch_a = format!("feat/p{p:03}-a");
            let branch_b = format!("feat/p{p:03}-b");

            projects.push(ProjectRow {
                id: proj_id.clone(),
                name: format!("Project {p:03}"),
                cwd: Some(main_cwd.clone()),
                position: p as i64,
                created_at: iso_timestamp(p),
            });
            nodes.push(ProtocolNodeRow {
                id: node_id,
                parent_id: None,
                position: p as i64,
                node_type: NodeType::Project,
                name: None,
                ref_id: Some(proj_id.clone()),
                layout: None,
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: None,
                created_at: iso_timestamp(p),
            });
            worktrees.insert(
                WorktreeQueryKey {
                    cwd: main_cwd.clone(),
                    project_id: Some(proj_id.clone()),
                },
                make_worktree(
                    &main_cwd,
                    &main_cwd,
                    WorktreeKind::Main,
                    Some("main"),
                    Some("aaaa111"),
                    false,
                ),
            );
            worktrees.insert(
                WorktreeQueryKey {
                    cwd: wt_a.clone(),
                    project_id: Some(proj_id.clone()),
                },
                make_worktree(
                    &wt_a,
                    &main_cwd,
                    WorktreeKind::Linked,
                    Some(&branch_a),
                    Some("bbbb222"),
                    false,
                ),
            );
            worktrees.insert(
                WorktreeQueryKey {
                    cwd: wt_b.clone(),
                    project_id: Some(proj_id.clone()),
                },
                make_worktree(
                    &wt_b,
                    &main_cwd,
                    WorktreeKind::Linked,
                    Some(&branch_b),
                    Some("cccc333"),
                    false,
                ),
            );
        }

        let mut pinned_pos = 0i64;
        let max_pinned = (total_nodes / 10).max(2);
        let mut last_linkable_by_project: HashMap<usize, (String, String)> = HashMap::new();
        let mut leaf3_session_id = String::new();

        for i in 0..leaf_count {
            let p = i % project_count;
            let proj_id = format!("proj-{p:03}");
            let proj_node_id = format!("node-proj-{p:03}");
            let main_cwd = format!("/Users/fixture/repos/project-{p:03}");
            let wt_a = format!("{main_cwd}/.worktrees/feat-a");
            let wt_b = format!("{main_cwd}/.worktrees/feat-b");
            let pos = (project_count + i) as i64;
            let created = iso_timestamp(project_count + i);

            let kind = if i < 8 {
                i
            } else {
                match i % 8 {
                    0 => 3, // role chat
                    1 => 4, // linked mission
                    2 => 2, // split tab
                    3 => {
                        if (pinned_pos as usize) < max_pinned {
                            0 // pinned tab
                        } else {
                            5 // regular project tab
                        }
                    }
                    4 => 5, // regular project tab
                    5 => 6, // unfiled / Recents tab
                    6 => 3, // role chat
                    _ => 7, // standalone mission
                }
            };

            match kind {
                0 => {
                    // Pinned project tab on linked worktree
                    let tab_id = format!("tab-pinned-{i:04}");
                    let sid = format!("sess-pinned-{i:04}");
                    let layout = make_tab_layout(&tab_id, Some(&proj_node_id), &[&sid]);
                    sessions.push(make_session(
                        &sid,
                        Some(&proj_id),
                        None,
                        None,
                        "codex",
                        Some(&format!("Pinned chat {i}")),
                        Some(&wt_a),
                        true,
                    ));
                    statuses.insert(sid.clone(), running_status(Activity::Ready));
                    nodes.push(ProtocolNodeRow {
                        id: tab_id,
                        parent_id: Some(proj_node_id),
                        position: pos,
                        node_type: NodeType::Tab,
                        name: None,
                        ref_id: None,
                        layout: Some(layout.serialize().unwrap()),
                        pinned_position: Some(pinned_pos),
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                    pinned_pos += 1;
                }
                1 => {
                    // Pinned standalone mission on linked worktree
                    let mission_id = format!("mission-pinned-{i:04}");
                    let node_id = format!("node-mission-pinned-{i:04}");
                    missions.push(make_mission_summary(
                        &mission_id,
                        &format!("Pinned mission {i}"),
                        Some(&proj_id),
                        Some(&wt_b),
                        None,
                        true,
                    ));
                    nodes.push(ProtocolNodeRow {
                        id: node_id,
                        parent_id: Some(proj_node_id),
                        position: pos,
                        node_type: NodeType::Mission,
                        name: None,
                        ref_id: Some(mission_id),
                        layout: None,
                        pinned_position: Some(pinned_pos),
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                    pinned_pos += 1;
                }
                2 => {
                    // Split tab with two distinct checkouts (MultipleCheckouts)
                    let tab_id = format!("tab-split-{i:04}");
                    let s1 = format!("sess-split-{i:04}-a");
                    let s2 = format!("sess-split-{i:04}-b");
                    let layout = make_tab_layout(&tab_id, Some(&proj_node_id), &[&s1, &s2]);
                    sessions.push(make_session(
                        &s1,
                        Some(&proj_id),
                        None,
                        None,
                        "codex",
                        Some(&format!("Split left {i}")),
                        Some(&wt_a),
                        false,
                    ));
                    sessions.push(make_session(
                        &s2,
                        Some(&proj_id),
                        None,
                        None,
                        "claude-code",
                        Some(&format!("Split right {i}")),
                        Some(&wt_b),
                        false,
                    ));
                    statuses.insert(s1.clone(), running_status(Activity::Working));
                    statuses.insert(s2.clone(), running_status(Activity::Ready));
                    nodes.push(ProtocolNodeRow {
                        id: tab_id,
                        parent_id: Some(proj_node_id),
                        position: pos,
                        node_type: NodeType::Tab,
                        name: Some(format!("Split tab {i}")),
                        ref_id: None,
                        layout: Some(layout.serialize().unwrap()),
                        pinned_position: None,
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                }
                3 => {
                    // Active role chat (with runtime override on every 2nd role chat)
                    let role = &roles[i % roles.len()];
                    let tab_id = format!("tab-role-{i:04}");
                    let sid = format!("sess-role-{i:04}");
                    let runtime = if i == 3 || i % 2 == 1 {
                        "claude-code"
                    } else {
                        role.runtime.as_str()
                    };
                    let cwd = if i % 3 == 0 { &wt_a } else { &main_cwd };
                    let p_idx = if i == 3 { 0 } else { p };
                    let r_proj_id = format!("proj-{p_idx:03}");
                    let r_proj_node = format!("node-proj-{p_idx:03}");
                    let r_cwd = if i == 3 {
                        "/Users/fixture/repos/project-000/.worktrees/feat-a".to_owned()
                    } else {
                        cwd.clone()
                    };
                    let layout = make_tab_layout(&tab_id, Some(&r_proj_node), &[&sid]);
                    let title = format!("Role chat {i}");
                    sessions.push(make_session(
                        &sid,
                        Some(&r_proj_id),
                        Some(&role.id),
                        Some(&role.handle),
                        runtime,
                        Some(&title),
                        Some(&r_cwd),
                        false,
                    ));
                    statuses.insert(sid.clone(), running_status(Activity::Ready));
                    nodes.push(ProtocolNodeRow {
                        id: tab_id,
                        parent_id: Some(r_proj_node),
                        position: pos,
                        node_type: NodeType::Tab,
                        name: None,
                        ref_id: None,
                        layout: Some(layout.serialize().unwrap()),
                        pinned_position: None,
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                    if i == 3 {
                        leaf3_session_id = sid.clone();
                    }
                    last_linkable_by_project.insert(p_idx, (sid, title));
                }
                4 => {
                    // Linked mission (linked to leaf 3 or most recent linkable chat in project)
                    let (target_proj_idx, linked) = if i == 4 && !leaf3_session_id.is_empty() {
                        (
                            0,
                            Some(LinkedChat {
                                session_id: leaf3_session_id.clone(),
                                title: "Role chat 3".into(),
                                archived: false,
                                reports: true,
                            }),
                        )
                    } else if let Some((sid, title)) = last_linkable_by_project.get(&p) {
                        (
                            p,
                            Some(LinkedChat {
                                session_id: sid.clone(),
                                title: title.clone(),
                                archived: false,
                                reports: true,
                            }),
                        )
                    } else {
                        (p, None)
                    };
                    let m_proj_id = format!("proj-{target_proj_idx:03}");
                    let m_proj_node = format!("node-proj-{target_proj_idx:03}");
                    let m_cwd = format!(
                        "/Users/fixture/repos/project-{target_proj_idx:03}/.worktrees/feat-b"
                    );
                    let mission_id = format!("mission-linked-{i:04}");
                    let node_id = format!("node-mission-linked-{i:04}");
                    missions.push(make_mission_summary(
                        &mission_id,
                        &format!("Linked mission {i}"),
                        Some(&m_proj_id),
                        Some(&m_cwd),
                        linked,
                        false,
                    ));
                    nodes.push(ProtocolNodeRow {
                        id: node_id,
                        parent_id: Some(m_proj_node),
                        position: pos,
                        node_type: NodeType::Mission,
                        name: None,
                        ref_id: Some(mission_id),
                        layout: None,
                        pinned_position: None,
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                }
                5 => {
                    // Regular project tab (alternating main and feat-b)
                    let tab_id = format!("tab-proj-{i:04}");
                    let sid = format!("sess-proj-{i:04}");
                    let cwd = if i % 2 == 0 { &wt_b } else { &main_cwd };
                    let layout = make_tab_layout(&tab_id, Some(&proj_node_id), &[&sid]);
                    let title = format!("Project chat {i}");
                    sessions.push(make_session(
                        &sid,
                        Some(&proj_id),
                        None,
                        None,
                        "codex",
                        Some(&title),
                        Some(cwd),
                        false,
                    ));
                    statuses.insert(sid.clone(), running_status(Activity::Ready));
                    nodes.push(ProtocolNodeRow {
                        id: tab_id,
                        parent_id: Some(proj_node_id),
                        position: pos,
                        node_type: NodeType::Tab,
                        name: None,
                        ref_id: None,
                        layout: Some(layout.serialize().unwrap()),
                        pinned_position: None,
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                    last_linkable_by_project.insert(p, (sid, title));
                }
                6 => {
                    // Unfiled / Recents tab (alternating fallback project_id and None)
                    let tab_id = format!("tab-unfiled-{i:04}");
                    let sid = format!("sess-unfiled-{i:04}");
                    let fallback_proj = (i > 6 && i % 2 == 0).then_some(proj_id.as_str());
                    let unfiled_cwd = format!("/Users/fixture/scratch/unfiled-{i:04}");
                    let layout = make_tab_layout(&tab_id, None, &[&sid]);
                    sessions.push(make_session(
                        &sid,
                        fallback_proj,
                        None,
                        None,
                        "claude-code",
                        Some(&format!("Unfiled chat {i}")),
                        Some(&unfiled_cwd),
                        false,
                    ));
                    statuses.insert(sid.clone(), running_status(Activity::Ready));
                    nodes.push(ProtocolNodeRow {
                        id: tab_id,
                        parent_id: None,
                        position: pos,
                        node_type: NodeType::Tab,
                        name: None,
                        ref_id: None,
                        layout: Some(layout.serialize().unwrap()),
                        pinned_position: None,
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                }
                _ => {
                    // Standalone mission (in project or unfiled with fallback project_id)
                    let unfiled = i > 7 && i % 4 == 3;
                    let mission_id = format!("mission-standalone-{i:04}");
                    let node_id = format!("node-mission-standalone-{i:04}");
                    missions.push(make_mission_summary(
                        &mission_id,
                        &format!("Standalone mission {i}"),
                        Some(&proj_id),
                        Some(&wt_a),
                        None,
                        false,
                    ));
                    nodes.push(ProtocolNodeRow {
                        id: node_id,
                        parent_id: (!unfiled).then_some(proj_node_id),
                        position: pos,
                        node_type: NodeType::Mission,
                        name: None,
                        ref_id: Some(mission_id),
                        layout: None,
                        pinned_position: None,
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: created,
                    });
                }
            }
        }

        assert_eq!(nodes.len(), total_nodes);
        let tabs = TabSet::from_rows(&nodes);

        store.update(&mut cx, |store, _| {
            store.home_dir = Some(PathBuf::from("/Users/fixture"));
            store.roles = roles;
            store.projects = projects;
            store.nodes = nodes;
            store.sessions = sessions;
            store.missions = missions;
            store.session_statuses = statuses;
            store.worktree_checkouts = worktrees;
            store.settings.sidebar_projects_open = true;
            store.settings.sidebar_chats_open = true;
            store.settings.sidebar_collapsed_projects.clear();
            store.settings.sidebar_collapsed_active_groups.clear();
            store.settings.sidebar_collapsed_roles.clear();
            store.settings.sidebar_collapsed_link_groups.clear();
            store.settings.sidebar.current = SidebarSelection::View(PresetKind::Projects);
        });

        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
        let window = cx.add_window(|_, _| BareWindow);

        Self {
            _temp: temp,
            cx,
            store,
            sidebar,
            window,
            tabs,
            total_nodes,
            project_count,
            leaf_count,
        }
    }

    fn set_preset(&mut self, preset: PresetKind) {
        self.store.update(&mut self.cx, |store, _| {
            store.settings.sidebar.current = SidebarSelection::View(preset);
        });
    }

    fn render_once(&mut self) -> ProjectionMetrics {
        let sidebar = self.sidebar.clone();
        let tabs = &self.tabs;
        let (_, metrics) = self
            .window
            .update(&mut self.cx, |_, window, cx| {
                measure(|| {
                    sidebar.update(cx, |sidebar, cx| {
                        let _ = sidebar.render_sidebar_contents_with_tabs(Some(tabs), window, cx);
                    });
                })
            })
            .unwrap();
        metrics
    }

    fn time_render_median(&mut self, iterations: usize) -> Duration {
        let sidebar = self.sidebar.clone();
        let tabs = &self.tabs;
        // 1 warmup pass
        self.window
            .update(&mut self.cx, |_, window, cx| {
                sidebar.update(cx, |sidebar, cx| {
                    let _ = sidebar.render_sidebar_contents_with_tabs(Some(tabs), window, cx);
                });
            })
            .unwrap();
        let mut samples = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            let elapsed = self
                .window
                .update(&mut self.cx, |_, window, cx| {
                    let start = Instant::now();
                    sidebar.update(cx, |sidebar, cx| {
                        let _ = sidebar.render_sidebar_contents_with_tabs(Some(tabs), window, cx);
                    });
                    start.elapsed()
                })
                .unwrap();
            samples.push(elapsed);
        }
        samples.sort();
        samples[samples.len() / 2]
    }

    fn preview_once(&mut self, preset: PresetKind) -> (usize, ProjectionMetrics) {
        let view = self
            .store
            .read_with(&self.cx, |s, _| s.settings.sidebar.view(preset));
        let tabs = &self.tabs;
        self.sidebar.read_with(&self.cx, |sidebar, cx| {
            let (preview, metrics) =
                measure(|| sidebar.preview_for_tabs(tabs, &view, |_| None, cx).unwrap());
            let row_count = count_preview_rows(&preview);
            (row_count, metrics)
        })
    }

    fn time_preview_median(&mut self, preset: PresetKind, iterations: usize) -> Duration {
        let view = self
            .store
            .read_with(&self.cx, |s, _| s.settings.sidebar.view(preset));
        let tabs = &self.tabs;
        self.sidebar.read_with(&self.cx, |sidebar, cx| {
            let _ = sidebar.preview_for_tabs(tabs, &view, |_| None, cx);
            let mut samples = Vec::with_capacity(iterations);
            for _ in 0..iterations {
                let start = Instant::now();
                let _ = sidebar.preview_for_tabs(tabs, &view, |_| None, cx);
                samples.push(start.elapsed());
            }
            samples.sort();
            samples[samples.len() / 2]
        })
    }

    fn refresh_shortcuts_once(&mut self, preset: PresetKind) -> ProjectionMetrics {
        self.set_preset(preset);
        let tabs = &self.tabs;
        let (_, metrics) = self.sidebar.update(&mut self.cx, |sidebar, cx| {
            measure(|| {
                sidebar.refresh_shortcut_rows(tabs, cx);
            })
        });
        metrics
    }

    fn time_shortcuts_median(&mut self, preset: PresetKind, iterations: usize) -> Duration {
        self.set_preset(preset);
        let tabs = &self.tabs;
        self.sidebar.update(&mut self.cx, |sidebar, cx| {
            sidebar.refresh_shortcut_rows(tabs, cx);
            let mut samples = Vec::with_capacity(iterations);
            for _ in 0..iterations {
                let start = Instant::now();
                sidebar.refresh_shortcut_rows(tabs, cx);
                samples.push(start.elapsed());
            }
            samples.sort();
            samples[samples.len() / 2]
        })
    }
}

fn count_preview_rows(preview: &SidebarPreviewData) -> usize {
    let count_slice =
        |rows: &[SidebarPreviewRow]| -> usize { rows.iter().map(|r| 1 + r.missions.len()).sum() };
    match preview {
        SidebarPreviewData::Projects {
            pinned,
            projects,
            recents,
        } => {
            count_slice(pinned)
                + projects
                    .iter()
                    .map(|(_, _, rows)| count_slice(rows))
                    .sum::<usize>()
                + count_slice(recents)
        }
        SidebarPreviewData::Active {
            pinned,
            roles,
            sessions,
            missions,
        } => {
            count_slice(pinned)
                + roles
                    .iter()
                    .map(|g| count_slice(&g.visible_rows))
                    .sum::<usize>()
                + count_slice(sessions)
                + count_slice(missions)
        }
        SidebarPreviewData::AllHosts {
            pinned,
            online_hosts,
            ..
        } => {
            count_slice(pinned)
                + online_hosts
                    .iter()
                    .map(|host| count_slice(&host.rows))
                    .sum::<usize>()
        }
    }
}

struct RemoteScaleFixture {
    _temp: tempfile::TempDir,
    cx: TestAppContext,
    sidebar: Entity<Sidebar>,
    window: gpui::WindowHandle<BareWindow>,
    total_nodes: usize,
    leaf_count: usize,
}

impl RemoteScaleFixture {
    fn new(total_nodes: usize) -> Self {
        let project_count = match total_nodes {
            10 => 2,
            100 => 10,
            1_000 => 50,
            n => (n / 20).clamp(2, 50),
        };
        let leaf_count = total_nodes - project_count;

        let temp = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::single();
        let store = empty_store(&mut cx, temp.path());

        // Seed colliding local state so remote isolation is simultaneously verified.
        store.update(&mut cx, |store, _| {
            store.home_dir = Some(PathBuf::from("/Users/local-secret"));
            store.projects.push(ProjectRow {
                id: "rproj-000".into(),
                name: "LOCAL COLLIDING PROJECT".into(),
                cwd: Some("/Users/local-secret/local-proj".into()),
                position: 0,
                created_at: iso_timestamp(0),
            });
            store.roles.push(make_role(
                "local-role",
                "architect",
                "LOCAL COLLIDING ROLE",
                "codex",
            ));
        });

        let mut projects = Vec::with_capacity(project_count);
        let mut tabs = Vec::new();
        let mut missions = Vec::new();
        let mut sessions = BTreeMap::new();
        let mut sidebar_nodes = Vec::with_capacity(total_nodes);
        let mut layouts = HashMap::new();
        let mut session_displays = HashMap::new();
        let mut project_paths = HashMap::new();

        for p in 0..project_count {
            let pid = format!("rproj-{p:03}");
            let main_cwd = format!("/srv/remote/repo-{p:03}");
            projects.push(CompanionProject {
                id: pid.clone(),
                name: format!("Remote Proj {p:03}"),
            });
            project_paths.insert(pid.clone(), Some(main_cwd));
            sidebar_nodes.push(SidebarNode {
                kind: SidebarNodeKind::Project,
                id: pid,
                parent: None,
                position: p as i64,
                pinned_position: None,
            });
        }

        let mut pinned_pos = 0i64;
        let max_pinned = (total_nodes / 10).max(2);
        let mut last_role_sid: Option<String> = None;

        for i in 0..leaf_count {
            let p = i % project_count;
            let pid = format!("rproj-{p:03}");
            let main_cwd = format!("/srv/remote/repo-{p:03}");
            let wt_a = format!("{main_cwd}/.worktrees/r-feat-a");
            let pos = (project_count + i) as i64;
            let kind = if i < 6 { i } else { i % 6 };

            match kind {
                0 | 1 => {
                    // Remote role chat (alternating codex / claude-code override)
                    let tab_id = format!("rtab-role-{i:04}");
                    let sid = format!("rsess-role-{i:04}");
                    let runtime = if kind == 1 { "claude-code" } else { "codex" };
                    let session = CompanionSession {
                        kind: SessionKind::Chat,
                        title: format!("Remote role chat {i}"),
                        title_pinned: Some(true),
                        default_title: None,
                        runtime: Some(runtime.into()),
                        model: None,
                        effort: None,
                        resumable: Some(true),
                        role_handle: Some("architect".into()),
                        cwd: Some(wt_a.clone()),
                        execution_target: Default::default(),
                        checkout: Some(Checkout::Git {
                            top: wt_a.clone(),
                            main_checkout: main_cwd.clone(),
                            kind: CheckoutKind::Linked,
                            managed: true,
                            branch: Some(format!("remote/p{p:03}-a")),
                            commit: Some("ddd4444".into()),
                            missing: false,
                            missing_branch: None,
                            candidate_branches: Vec::new(),
                            auto_base: None,
                        }),
                        status: CompanionSessionStatus {
                            startup_error: None,
                            codex_workspace_error: None,
                            status: CompanionStatus::Working,
                            reason: None,
                            unread: false,
                            error_acknowledged: false,
                            interrupted_since: None,
                        },
                    };
                    let display = SessionDisplay::remote(&sid, &session, false, false, true);
                    sessions.insert(sid.clone(), session);
                    session_displays.insert(sid.clone(), display);
                    let layout = make_tab_layout(&tab_id, Some(&pid), &[&sid]);
                    layouts.insert(tab_id.clone(), layout);
                    tabs.push(CompanionTab {
                        id: tab_id.clone(),
                        project: Some(pid.clone()),
                        name: format!("Remote role chat {i}"),
                        pinned: false,
                        has_local_files: false,
                        panes: Pane::Leaf {
                            session: Some(sid.clone()),
                        },
                        shells: Vec::new(),
                    });
                    sidebar_nodes.push(SidebarNode {
                        kind: SidebarNodeKind::Tab,
                        id: tab_id,
                        parent: Some(pid),
                        position: pos,
                        pinned_position: None,
                    });
                    last_role_sid = Some(sid);
                }
                2 => {
                    // Remote linked mission
                    let mid = format!("rmission-{i:04}");
                    let linked = last_role_sid.as_ref().map(|sid| CompanionLinkedChat {
                        session_id: sid.clone(),
                        title: "Remote role chat".into(),
                        archived: false,
                        reports: true,
                    });
                    missions.push(CompanionMission {
                        id: mid.clone(),
                        project: Some(pid.clone()),
                        title: format!("Remote mission {i}"),
                        crew: "Crew".into(),
                        state: MissionState::Running,
                        phase: None,
                        cwd: Some(wt_a.clone()),
                        checkout: Some(Checkout::Git {
                            top: wt_a.clone(),
                            main_checkout: main_cwd.clone(),
                            kind: CheckoutKind::Linked,
                            managed: true,
                            branch: Some(format!("remote/p{p:03}-m")),
                            commit: Some("eee5555".into()),
                            missing: false,
                            missing_branch: None,
                            candidate_branches: Vec::new(),
                            auto_base: None,
                        }),
                        pinned: false,
                        linked_chat: linked,
                        members: Vec::new(),
                        removed_handles: Vec::new(),
                        asks: Vec::new(),
                        shells: Vec::new(),
                    });
                    sidebar_nodes.push(SidebarNode {
                        kind: SidebarNodeKind::Mission,
                        id: mid,
                        parent: Some(pid),
                        position: pos,
                        pinned_position: None,
                    });
                }
                3 => {
                    // Remote split tab
                    let tab_id = format!("rtab-split-{i:04}");
                    let s1 = format!("rsess-split-{i:04}-a");
                    let s2 = format!("rsess-split-{i:04}-b");
                    for (sid, branch) in [(&s1, "main"), (&s2, "remote/split-b")] {
                        let is_main = branch == "main";
                        let cwd = if is_main { &main_cwd } else { &wt_a };
                        let session = CompanionSession {
                            kind: SessionKind::Chat,
                            title: format!("Split {sid}"),
                            title_pinned: Some(true),
                            default_title: None,
                            runtime: Some("codex".into()),
                            model: None,
                            effort: None,
                            resumable: Some(true),
                            role_handle: None,
                            cwd: Some(cwd.clone()),
                            execution_target: Default::default(),
                            checkout: Some(Checkout::Git {
                                top: cwd.clone(),
                                main_checkout: main_cwd.clone(),
                                kind: if is_main {
                                    CheckoutKind::Main
                                } else {
                                    CheckoutKind::Linked
                                },
                                managed: !is_main,
                                branch: Some(branch.into()),
                                commit: Some("fff6666".into()),
                                missing: false,
                                missing_branch: None,
                                candidate_branches: Vec::new(),
                                auto_base: None,
                            }),
                            status: CompanionSessionStatus {
                                startup_error: None,
                                codex_workspace_error: None,
                                status: CompanionStatus::Working,
                                reason: None,
                                unread: false,
                                error_acknowledged: false,
                                interrupted_since: None,
                            },
                        };
                        let display = SessionDisplay::remote(sid, &session, false, false, true);
                        sessions.insert(sid.clone(), session);
                        session_displays.insert(sid.clone(), display);
                    }
                    let layout = make_tab_layout(&tab_id, Some(&pid), &[&s1, &s2]);
                    layouts.insert(tab_id.clone(), layout);
                    tabs.push(CompanionTab {
                        id: tab_id.clone(),
                        project: Some(pid.clone()),
                        name: format!("Remote split {i}"),
                        pinned: false,
                        has_local_files: false,
                        panes: Pane::Split {
                            split: SplitDirection::Row,
                            sizes: [0.5, 0.5],
                            a: Box::new(Pane::Leaf {
                                session: Some(s1.clone()),
                            }),
                            b: Box::new(Pane::Leaf {
                                session: Some(s2.clone()),
                            }),
                        },
                        shells: Vec::new(),
                    });
                    sidebar_nodes.push(SidebarNode {
                        kind: SidebarNodeKind::Tab,
                        id: tab_id,
                        parent: Some(pid),
                        position: pos,
                        pinned_position: None,
                    });
                }
                4 => {
                    // Remote pinned tab
                    let tab_id = format!("rtab-pinned-{i:04}");
                    let sid = format!("rsess-pinned-{i:04}");
                    let is_pinned = (pinned_pos as usize) < max_pinned;
                    let pin_pos = is_pinned.then(|| {
                        let current = pinned_pos;
                        pinned_pos += 1;
                        current
                    });
                    let session = CompanionSession {
                        kind: SessionKind::Chat,
                        title: format!("Remote pinned {i}"),
                        title_pinned: Some(true),
                        default_title: None,
                        runtime: Some("codex".into()),
                        model: None,
                        effort: None,
                        resumable: Some(true),
                        role_handle: None,
                        cwd: Some(main_cwd.clone()),
                        execution_target: Default::default(),
                        checkout: None,
                        status: CompanionSessionStatus {
                            startup_error: None,
                            codex_workspace_error: None,
                            status: CompanionStatus::Idle,
                            reason: None,
                            unread: false,
                            error_acknowledged: false,
                            interrupted_since: None,
                        },
                    };
                    let display = SessionDisplay::remote(&sid, &session, is_pinned, false, true);
                    sessions.insert(sid.clone(), session);
                    session_displays.insert(sid.clone(), display);
                    let layout = make_tab_layout(&tab_id, Some(&pid), &[&sid]);
                    layouts.insert(tab_id.clone(), layout);
                    tabs.push(CompanionTab {
                        id: tab_id.clone(),
                        project: Some(pid.clone()),
                        name: format!("Remote pinned {i}"),
                        pinned: is_pinned,
                        has_local_files: false,
                        panes: Pane::Leaf {
                            session: Some(sid.clone()),
                        },
                        shells: Vec::new(),
                    });
                    sidebar_nodes.push(SidebarNode {
                        kind: SidebarNodeKind::Tab,
                        id: tab_id,
                        parent: Some(pid),
                        position: pos,
                        pinned_position: pin_pos,
                    });
                }
                _ => {
                    // Remote unfiled tab
                    let tab_id = format!("rtab-unfiled-{i:04}");
                    let sid = format!("rsess-unfiled-{i:04}");
                    let session = CompanionSession {
                        kind: SessionKind::Chat,
                        title: format!("Remote unfiled {i}"),
                        title_pinned: Some(true),
                        default_title: None,
                        runtime: Some("codex".into()),
                        model: None,
                        effort: None,
                        resumable: Some(true),
                        role_handle: None,
                        cwd: Some(format!("/srv/remote/scratch-{i:04}")),
                        execution_target: Default::default(),
                        checkout: None,
                        status: CompanionSessionStatus {
                            startup_error: None,
                            codex_workspace_error: None,
                            status: CompanionStatus::Idle,
                            reason: None,
                            unread: false,
                            error_acknowledged: false,
                            interrupted_since: None,
                        },
                    };
                    let display = SessionDisplay::remote(&sid, &session, false, false, true);
                    sessions.insert(sid.clone(), session);
                    session_displays.insert(sid.clone(), display);
                    let layout = make_tab_layout(&tab_id, None, &[&sid]);
                    layouts.insert(tab_id.clone(), layout);
                    tabs.push(CompanionTab {
                        id: tab_id.clone(),
                        project: None,
                        name: format!("Remote unfiled {i}"),
                        pinned: false,
                        has_local_files: false,
                        panes: Pane::Leaf {
                            session: Some(sid.clone()),
                        },
                        shells: Vec::new(),
                    });
                    sidebar_nodes.push(SidebarNode {
                        kind: SidebarNodeKind::Tab,
                        id: tab_id,
                        parent: None,
                        position: pos,
                        pinned_position: None,
                    });
                }
            }
        }

        assert_eq!(sidebar_nodes.len(), total_nodes);
        let overview = Overview {
            projects,
            tabs,
            missions,
            sessions,
            sidebar: Some(sidebar_nodes),
            terminal_palette: None,
        };

        let remote_clients = store.read_with(&cx, |s, _| s.remote_clients.clone());
        remote_clients.update(&mut cx, |clients, cx| {
            clients
                .connections
                .insert("remote-host".into(), Connection::Connected);
            let generation = clients.begin_reconcile_load("remote-host");
            clients.apply_refreshed_overview("remote-host", generation, overview, cx);
        });

        let client = store.read_with(&cx, |s, _| s.client.clone());
        let access = RemoteAccess::new(FrontPageTarget::Remote {
            computer: "remote-host".into(),
            fingerprint: "fp-test".into(),
            generation: 1,
        });
        let front_page = FrontPageClient::remote(client, access);

        let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
        sidebar.update(&mut cx, |sidebar, cx| {
            sidebar.set_front_page_target(front_page, cx);
            sidebar.set_remote_presentation(layouts, session_displays, None, cx);
            sidebar.set_remote_project_paths(project_paths, cx);
            sidebar.set_remote_role_names(
                HashMap::from([("architect".into(), "Remote Architect".into())]),
                cx,
            );
            if let Some(settings) = sidebar.remote_settings.as_mut() {
                settings.sidebar_projects_open = true;
                settings.sidebar_chats_open = true;
                settings.sidebar_collapsed_projects.clear();
                settings.sidebar_collapsed_active_groups.clear();
                settings.sidebar_collapsed_roles.clear();
                settings.sidebar_collapsed_link_groups.clear();
                settings.sidebar.current = SidebarSelection::View(PresetKind::Projects);
            }
        });

        let window = cx.add_window(|_, _| BareWindow);

        Self {
            _temp: temp,
            cx,
            sidebar,
            window,
            total_nodes,
            leaf_count,
        }
    }

    fn set_preset(&mut self, preset: PresetKind) {
        self.sidebar.update(&mut self.cx, |sidebar, _| {
            if let Some(settings) = sidebar.remote_settings.as_mut() {
                settings.sidebar.current = SidebarSelection::View(preset);
            }
        });
    }

    fn render_once(&mut self) -> ProjectionMetrics {
        let sidebar = self.sidebar.clone();
        let empty_tabs = TabSet::default();
        let (_, metrics) = self
            .window
            .update(&mut self.cx, |_, window, cx| {
                measure(|| {
                    sidebar.update(cx, |sidebar, cx| {
                        let _ = sidebar.render_sidebar_contents_with_tabs(
                            Some(&empty_tabs),
                            window,
                            cx,
                        );
                    });
                })
            })
            .unwrap();
        metrics
    }

    fn time_render_median(&mut self, iterations: usize) -> Duration {
        let sidebar = self.sidebar.clone();
        let empty_tabs = TabSet::default();
        self.window
            .update(&mut self.cx, |_, window, cx| {
                sidebar.update(cx, |sidebar, cx| {
                    let _ =
                        sidebar.render_sidebar_contents_with_tabs(Some(&empty_tabs), window, cx);
                });
            })
            .unwrap();
        let mut samples = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            let elapsed = self
                .window
                .update(&mut self.cx, |_, window, cx| {
                    let start = Instant::now();
                    sidebar.update(cx, |sidebar, cx| {
                        let _ = sidebar.render_sidebar_contents_with_tabs(
                            Some(&empty_tabs),
                            window,
                            cx,
                        );
                    });
                    start.elapsed()
                })
                .unwrap();
            samples.push(elapsed);
        }
        samples.sort();
        samples[samples.len() / 2]
    }
}

#[test]
#[ignore = "local timing report; run explicitly with --ignored --nocapture"]
fn print_sidebar_projection_scaling_report() {
    let iterations = 5;
    eprintln!(
        "\n| Surface | Nodes | Rows (rendered/walked) | Source copies | Linear scans | Index builds | Lookup visits | Median time (ms) |"
    );
    eprintln!("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    for size in [10usize, 100, 1_000] {
        let mut f = ScaleFixture::new(size);

        f.set_preset(PresetKind::Projects);
        let m = f.render_once();
        let t = f.time_render_median(iterations);
        eprintln!(
            "| Local Projects render | {} | {} | {} | {} | {} | {} | {:.3} |",
            f.total_nodes,
            m.rendered_rows,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );

        f.set_preset(PresetKind::Active);
        let m = f.render_once();
        let t = f.time_render_median(iterations);
        eprintln!(
            "| Local Active render (Roles+tooltips) | {} | {} | {} | {} | {} | {} | {:.3} |",
            f.total_nodes,
            m.rendered_rows,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );

        let (rows, m) = f.preview_once(PresetKind::Projects);
        let t = f.time_preview_median(PresetKind::Projects, iterations);
        eprintln!(
            "| Settings preview (Projects) | {} | {} | {} | {} | {} | {} | {:.3} |",
            f.total_nodes,
            rows,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );

        let (rows, m) = f.preview_once(PresetKind::Active);
        let t = f.time_preview_median(PresetKind::Active, iterations);
        eprintln!(
            "| Settings preview (Active) | {} | {} | {} | {} | {} | {} | {:.3} |",
            f.total_nodes,
            rows,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );

        let m = f.refresh_shortcuts_once(PresetKind::Projects);
        let t = f.time_shortcuts_median(PresetKind::Projects, iterations);
        eprintln!(
            "| Shortcuts refresh (Projects) | {} | {} | {} | {} | {} | {} | {:.3} |",
            f.total_nodes,
            m.shortcut_rows_walked,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );

        let m = f.refresh_shortcuts_once(PresetKind::Active);
        let t = f.time_shortcuts_median(PresetKind::Active, iterations);
        eprintln!(
            "| Shortcuts refresh (Active) | {} | {} | {} | {} | {} | {} | {:.3} |",
            f.total_nodes,
            m.shortcut_rows_walked,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );

        let mut rf = RemoteScaleFixture::new(size);
        rf.set_preset(PresetKind::Projects);
        let m = rf.render_once();
        let t = rf.time_render_median(iterations);
        eprintln!(
            "| Remote Projects render | {} | {} | {} | {} | {} | {} | {:.3} |",
            rf.total_nodes,
            m.rendered_rows,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );

        rf.set_preset(PresetKind::Active);
        let m = rf.render_once();
        let t = rf.time_render_median(iterations);
        eprintln!(
            "| Remote Active render (Roles+tooltips) | {} | {} | {} | {} | {} | {} | {:.3} |",
            rf.total_nodes,
            m.rendered_rows,
            m.source_collection_copies(),
            m.linear_helper_scans,
            m.index_builds,
            m.lookup_visits,
            t.as_secs_f64() * 1000.0
        );
    }
}

#[test]
fn sidebar_projection_scales_linearly_without_per_row_copies_across_10_100_1000_nodes() {
    let mut projects_visits = Vec::new();
    let mut active_visits = Vec::new();
    let mut preview_projects_visits = Vec::new();
    let mut preview_active_visits = Vec::new();
    let mut shortcut_projects_visits = Vec::new();
    let mut shortcut_active_visits = Vec::new();

    for size in [10usize, 100, 1_000] {
        let mut f = ScaleFixture::new(size);
        let expected_rows = f.leaf_count;
        let linear_budget = 6 * (f.total_nodes + f.project_count + expected_rows) + 32;

        // 1. Local Projects render
        f.set_preset(PresetKind::Projects);
        let m = f.render_once();
        assert_eq!(m.rendered_rows, expected_rows, "Projects rows at N={size}");
        assert_eq!(
            m.source_collection_copies(),
            0,
            "Projects render must not copy source collections at N={size}: {m:?}"
        );
        assert_eq!(
            m.linear_helper_scans, 0,
            "Projects render must perform zero linear helper scans at N={size}: {m:?}"
        );
        assert_eq!(m.index_builds, 1, "Projects render builds index once");
        assert!(
            m.lookup_visits <= linear_budget,
            "Projects lookup visits {} exceeded O(N+P+R) budget {} at N={size}",
            m.lookup_visits,
            linear_budget
        );
        projects_visits.push(m.lookup_visits);

        // 2. Local Active render (Roles ON + role tooltips + pinned + linked missions)
        f.set_preset(PresetKind::Active);
        let m = f.render_once();
        assert_eq!(m.rendered_rows, expected_rows, "Active rows at N={size}");
        assert_eq!(
            m.source_collection_copies(),
            0,
            "Active render must not copy source collections at N={size}: {m:?}"
        );
        assert_eq!(
            m.linear_helper_scans, 0,
            "Active render must perform zero linear helper scans at N={size}: {m:?}"
        );
        assert_eq!(m.index_builds, 1, "Active render builds index once");
        assert!(
            m.lookup_visits <= linear_budget,
            "Active lookup visits {} exceeded O(N+P+R) budget {} at N={size}",
            m.lookup_visits,
            linear_budget
        );
        active_visits.push(m.lookup_visits);

        // 3. Settings live preview (Projects)
        let (rows, m) = f.preview_once(PresetKind::Projects);
        assert_eq!(rows, expected_rows, "Projects preview rows at N={size}");
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        preview_projects_visits.push(m.lookup_visits);

        // 4. Settings live preview (Active)
        let (rows, m) = f.preview_once(PresetKind::Active);
        assert_eq!(rows, expected_rows, "Active preview rows at N={size}");
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        preview_active_visits.push(m.lookup_visits);

        // 5. Shortcut rows refresh (Projects & Active)
        let m = f.refresh_shortcuts_once(PresetKind::Projects);
        assert_eq!(
            m.shortcut_rows_walked, expected_rows,
            "Projects shortcut walk rows at N={size}"
        );
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        shortcut_projects_visits.push(m.lookup_visits);

        let m = f.refresh_shortcuts_once(PresetKind::Active);
        assert_eq!(
            m.shortcut_rows_walked, expected_rows,
            "Active shortcut walk rows at N={size}"
        );
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        shortcut_active_visits.push(m.lookup_visits);
    }

    // 100 -> 1,000 is 10x input growth; linear growth stays <= 12x (quadratic would be ~100x).
    for (name, series) in [
        ("Projects render", &projects_visits),
        ("Active render", &active_visits),
        ("Settings preview (Projects)", &preview_projects_visits),
        ("Settings preview (Active)", &preview_active_visits),
        ("Shortcuts refresh (Projects)", &shortcut_projects_visits),
        ("Shortcuts refresh (Active)", &shortcut_active_visits),
    ] {
        assert!(
            series[2] <= series[1] * 12,
            "{name} lookup visits scaled super-linearly: 10={}, 100={}, 1000={}",
            series[0],
            series[1],
            series[2]
        );
    }

    // Positive standalone control: node_project_id records linear_helper_scans on a child
    // node (proving the zero-scan assertions above are active) and short-circuits on a root node.
    let f = ScaleFixture::new(100);
    f.store.read_with(&f.cx, |store, _| {
        let root_node = store
            .nodes
            .iter()
            .find(|n| n.parent_id.is_none() && n.node_type == NodeType::Tab)
            .unwrap();
        let (proj, m) = measure(|| node_project_id(&store.nodes, root_node));
        assert_eq!(proj, None);
        assert_eq!(m.source_collection_copies(), 0);
        assert_eq!(m.linear_helper_scans, 0, "root node must not scan nodes");
        assert_eq!(m.lookup_visits, 0, "root node must not scan nodes");

        let child_node = store
            .nodes
            .iter()
            .find(|n| n.parent_id.is_some() && n.node_type == NodeType::Tab)
            .unwrap();
        let (proj, m) = measure(|| node_project_id(&store.nodes, child_node));
        assert!(proj.is_some());
        assert_eq!(m.source_collection_copies(), 0);
        assert_eq!(
            m.linear_helper_scans, 1,
            "positive control must record a standalone linear parent scan"
        );
        assert!(m.lookup_visits >= 1 && m.lookup_visits <= store.nodes.len());
    });
}

#[test]
fn remote_sidebar_projection_scales_linearly_without_overview_clones() {
    let mut projects_visits = Vec::new();
    let mut active_visits = Vec::new();
    let mut preview_active_visits = Vec::new();
    let mut shortcut_active_visits = Vec::new();

    for size in [10usize, 100, 1_000] {
        let mut rf = RemoteScaleFixture::new(size);
        let expected_rows = rf.leaf_count;
        let linear_budget = 6 * (rf.total_nodes + expected_rows) + 32;

        rf.set_preset(PresetKind::Projects);
        let m = rf.render_once();
        assert_eq!(m.rendered_rows, expected_rows, "Remote Projects N={size}");
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.remote_overview_clones, 0);
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        projects_visits.push(m.lookup_visits);

        rf.set_preset(PresetKind::Active);
        let m = rf.render_once();
        assert_eq!(m.rendered_rows, expected_rows, "Remote Active N={size}");
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.remote_overview_clones, 0);
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        active_visits.push(m.lookup_visits);

        // Remote Settings preview (Active)
        let active_view = rf.sidebar.read_with(&rf.cx, |sidebar, cx| {
            sidebar.settings(cx).sidebar.view(PresetKind::Active)
        });
        let (preview, m) = rf.sidebar.read_with(&rf.cx, |sidebar, cx| {
            measure(|| {
                sidebar
                    .preview_for_tabs(&TabSet::default(), &active_view, |_| None, cx)
                    .unwrap()
            })
        });
        assert_eq!(count_preview_rows(&preview), expected_rows);
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        preview_active_visits.push(m.lookup_visits);

        // Remote shortcut refresh (Active)
        let (_, m) = rf.sidebar.update(&mut rf.cx, |sidebar, cx| {
            measure(|| sidebar.refresh_shortcut_rows(&TabSet::default(), cx))
        });
        assert_eq!(m.shortcut_rows_walked, expected_rows);
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.index_builds, 1);
        assert!(m.lookup_visits <= linear_budget);
        shortcut_active_visits.push(m.lookup_visits);
    }

    for (name, series) in [
        ("Remote Projects render", &projects_visits),
        ("Remote Active render", &active_visits),
        ("Remote preview (Active)", &preview_active_visits),
        ("Remote shortcuts (Active)", &shortcut_active_visits),
    ] {
        assert!(
            series[2] <= series[1] * 12,
            "{name} scaled super-linearly: 10={}, 100={}, 1000={}",
            series[0],
            series[1],
            series[2]
        );
    }
}

#[test]
fn indexed_projection_preserves_parity_across_projects_active_roles_tooltips_fallbacks_and_shortcuts(
) {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = empty_store(&mut cx, temp.path());

    let proj_a_cwd = "/Users/fixture/repos/alpha";
    let proj_a_wt = "/Users/fixture/repos/alpha/.worktrees/feat-x";
    let proj_a_wt_alias = "/Users/fixture/repos/alpha/./.worktrees/feat-x";
    let proj_a_detached = "/Users/fixture/repos/alpha/.worktrees/detached";
    let proj_a_missing = "/Users/fixture/repos/alpha/.worktrees/gone";
    let proj_b_cwd = "/Users/fixture/repos/beta";

    let t_pinned_role = make_tab_layout("tab-pinned-role", Some("node-proj-a"), &["s-pinned-role"]);
    let t_override_role = make_tab_layout(
        "tab-override-role",
        Some("node-proj-a"),
        &["s-override-role"],
    );
    let t_split = make_tab_layout(
        "tab-split",
        Some("node-proj-a"),
        &["s-split-1", "s-split-2"],
    );
    let t_detached = make_tab_layout("tab-detached", Some("node-proj-a"), &["s-detached"]);
    let t_missing = make_tab_layout("tab-missing", Some("node-proj-a"), &["s-missing"]);
    let t_unfiled_fallback = make_tab_layout("tab-unfiled-fb", None, &["s-unfiled-fb"]);
    let t_unfiled_plain = make_tab_layout("tab-unfiled-plain", None, &["s-unfiled-plain"]);
    let t_empty_role = make_tab_layout("tab-empty-role", None, &["s-empty-role"]);

    let nodes = vec![
        ProtocolNodeRow {
            id: "node-proj-a".into(),
            parent_id: None,
            position: 0,
            node_type: NodeType::Project,
            name: None,
            ref_id: Some("proj-a".into()),
            layout: None,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: iso_timestamp(0),
        },
        ProtocolNodeRow {
            id: "node-proj-b".into(),
            parent_id: None,
            position: 1,
            node_type: NodeType::Project,
            name: None,
            ref_id: Some("proj-b".into()),
            layout: None,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: iso_timestamp(1),
        },
        // Pinned role chat: appears under Projects PINNED, stays under Active ROLES when Roles ON,
        // and moves to Active PINNED when Roles OFF (#1769/#1781).
        ProtocolNodeRow {
            id: "tab-pinned-role".into(),
            parent_id: Some("node-proj-a".into()),
            position: 0,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(t_pinned_role.serialize().unwrap()),
            pinned_position: Some(0),
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T01:00:00Z".into(),
        },
        // Overridden role chat (Claude Code on a Codex role) using alias cwd to exercise fallback
        ProtocolNodeRow {
            id: "tab-override-role".into(),
            parent_id: Some("node-proj-a".into()),
            position: 1,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(t_override_role.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T02:00:00Z".into(),
        },
        // Mission linked to the overridden role chat
        ProtocolNodeRow {
            id: "node-m-linked".into(),
            parent_id: Some("node-proj-a".into()),
            position: 2,
            node_type: NodeType::Mission,
            name: None,
            ref_id: Some("m-linked".into()),
            layout: None,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T02:30:00Z".into(),
        },
        // Multi-checkout split tab
        ProtocolNodeRow {
            id: "tab-split".into(),
            parent_id: Some("node-proj-a".into()),
            position: 3,
            node_type: NodeType::Tab,
            name: Some("Split workspace".into()),
            ref_id: None,
            layout: Some(t_split.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T03:00:00Z".into(),
        },
        // Detached commit tab
        ProtocolNodeRow {
            id: "tab-detached".into(),
            parent_id: Some("node-proj-a".into()),
            position: 4,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(t_detached.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T04:00:00Z".into(),
        },
        // Missing worktree tab
        ProtocolNodeRow {
            id: "tab-missing".into(),
            parent_id: Some("node-proj-a".into()),
            position: 5,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(t_missing.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T05:00:00Z".into(),
        },
        // Pinned standalone mission in Project B
        ProtocolNodeRow {
            id: "node-m-pinned".into(),
            parent_id: Some("node-proj-b".into()),
            position: 0,
            node_type: NodeType::Mission,
            name: None,
            ref_id: Some("m-pinned".into()),
            layout: None,
            pinned_position: Some(1),
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T06:00:00Z".into(),
        },
        // Unfiled mission with summary.mission.project_id fallback
        ProtocolNodeRow {
            id: "node-m-unfiled".into(),
            parent_id: None,
            position: 0,
            node_type: NodeType::Mission,
            name: None,
            ref_id: Some("m-unfiled".into()),
            layout: None,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T07:00:00Z".into(),
        },
        // Unfiled tab with member.project_id fallback
        ProtocolNodeRow {
            id: "tab-unfiled-fb".into(),
            parent_id: None,
            position: 1,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(t_unfiled_fallback.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T08:00:00Z".into(),
        },
        // Unfiled tab without any project (compact home path)
        ProtocolNodeRow {
            id: "tab-unfiled-plain".into(),
            parent_id: None,
            position: 2,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(t_unfiled_plain.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T09:00:00Z".into(),
        },
        // Unfiled tab with blank runtime/cwd/project to verify role_chat_tooltip fallback
        ProtocolNodeRow {
            id: "tab-empty-role".into(),
            parent_id: None,
            position: 3,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(t_empty_role.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: "2026-12-10T10:00:00Z".into(),
        },
    ];
    let tabs = TabSet::from_rows(&nodes);

    store.update(&mut cx, |store, _| {
        store.home_dir = Some(PathBuf::from("/Users/fixture"));
        store.roles = vec![make_role("role-rev", "reviewer", "Code Reviewer", "codex")];
        store.projects = vec![
            ProjectRow {
                id: "proj-a".into(),
                name: "Alpha".into(),
                cwd: Some(proj_a_cwd.into()),
                position: 0,
                created_at: iso_timestamp(0),
            },
            ProjectRow {
                id: "proj-b".into(),
                name: "Beta".into(),
                cwd: Some(proj_b_cwd.into()),
                position: 1,
                created_at: iso_timestamp(1),
            },
        ];
        store.nodes = nodes;
        store.sessions = vec![
            make_session(
                "s-pinned-role",
                Some("proj-a"),
                Some("role-rev"),
                Some("reviewer"),
                "codex",
                Some("Pinned review"),
                Some(proj_a_cwd),
                true,
            ),
            make_session(
                "s-override-role",
                Some("proj-b"), // node parent proj-a must win over member.project_id proj-b
                Some("role-rev"),
                Some("reviewer"),
                "claude-code",
                Some("Override review"),
                Some(proj_a_wt_alias),
                false,
            ),
            make_session(
                "s-split-1",
                Some("proj-a"),
                None,
                None,
                "codex",
                None,
                Some(proj_a_cwd),
                false,
            ),
            make_session(
                "s-split-2",
                Some("proj-a"),
                None,
                None,
                "claude-code",
                None,
                Some(proj_a_wt),
                false,
            ),
            make_session(
                "s-detached",
                Some("proj-a"),
                None,
                None,
                "codex",
                Some("Detached chat"),
                Some(proj_a_detached),
                false,
            ),
            make_session(
                "s-missing",
                Some("proj-a"),
                None,
                None,
                "codex",
                Some("Missing wt chat"),
                Some(proj_a_missing),
                false,
            ),
            make_session(
                "s-unfiled-fb",
                Some("proj-b"),
                None,
                None,
                "codex",
                Some("Fallback unfiled"),
                Some(proj_b_cwd),
                false,
            ),
            make_session(
                "s-unfiled-plain",
                None,
                None,
                None,
                "codex",
                Some("Scratch unfiled"),
                Some("/Users/fixture/notes"),
                false,
            ),
            make_session(
                "s-empty-role",
                None,
                None,
                None,
                "",
                Some("Blank"),
                None,
                false,
            ),
        ];
        for s in &store.sessions {
            store
                .session_statuses
                .insert(s.session_id.clone(), running_status(Activity::Ready));
        }
        store.missions = vec![
            make_mission_summary(
                "m-linked",
                "Linked mission",
                Some("proj-b"), // node parent proj-a must win
                Some(proj_a_wt),
                Some(LinkedChat {
                    session_id: "s-override-role".into(),
                    title: "Override review".into(),
                    archived: false,
                    reports: true,
                }),
                false,
            ),
            make_mission_summary(
                "m-pinned",
                "Pinned beta mission",
                Some("proj-b"),
                Some(proj_b_cwd),
                None,
                true,
            ),
            make_mission_summary(
                "m-unfiled",
                "Unfiled fallback mission",
                Some("proj-b"),
                Some(proj_b_cwd),
                None,
                false,
            ),
        ];
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: proj_a_cwd.into(),
                project_id: Some("proj-a".into()),
            },
            make_worktree(
                proj_a_cwd,
                proj_a_cwd,
                WorktreeKind::Main,
                Some("main"),
                Some("1111111"),
                false,
            ),
        );
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: proj_a_wt.into(),
                project_id: Some("proj-a".into()),
            },
            make_worktree(
                proj_a_wt,
                proj_a_cwd,
                WorktreeKind::Linked,
                Some("feat/x"),
                Some("2222222"),
                false,
            ),
        );
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: proj_a_detached.into(),
                project_id: Some("proj-a".into()),
            },
            make_worktree(
                proj_a_detached,
                proj_a_cwd,
                WorktreeKind::Linked,
                None,
                Some("deadbeef"),
                false,
            ),
        );
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: proj_a_missing.into(),
                project_id: Some("proj-a".into()),
            },
            make_worktree(
                proj_a_missing,
                proj_a_cwd,
                WorktreeKind::Linked,
                Some("feat/gone"),
                Some("3333333"),
                true,
            ),
        );
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: proj_b_cwd.into(),
                project_id: Some("proj-b".into()),
            },
            make_worktree(
                proj_b_cwd,
                proj_b_cwd,
                WorktreeKind::Main,
                Some("main"),
                Some("4444444"),
                false,
            ),
        );
    });

    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));

    sidebar.read_with(&cx, |sidebar, cx| {
        let index = sidebar.projection_index(cx);
        let ws_view = sidebar.settings(cx).sidebar.view(PresetKind::Projects);
        let ws =
            sidebar.resolved_workspace_projection_for_tabs_with_index(&tabs, &ws_view, &index, cx);

        // Projects PINNED keeps individual role chat pin + pinned mission in order (#1769/#1781)
        let ws_pinned_ids: Vec<&str> = ws
            .pinned
            .iter()
            .map(|i| i.head.node().id.as_str())
            .collect();
        assert_eq!(ws_pinned_ids, vec!["tab-pinned-role", "node-m-pinned"]);

        // Projects order and grouping
        let project_ids: Vec<&str> = ws.projects.iter().map(|g| g.project.id.as_str()).collect();
        assert_eq!(project_ids, vec!["proj-a", "proj-b"]);
        let proj_a_heads: Vec<&str> = ws.projects[0]
            .items
            .iter()
            .map(|i| i.head.node().id.as_str())
            .collect();
        assert_eq!(
            proj_a_heads,
            vec![
                "tab-override-role",
                "tab-split",
                "tab-detached",
                "tab-missing"
            ]
        );
        assert_eq!(
            ws.projects[0].items[0]
                .missions
                .iter()
                .map(|m| m.node().id.as_str())
                .collect::<Vec<_>>(),
            vec!["node-m-linked"]
        );

        // Active with Roles ON: pinned role chat is grouped under ROLES (not PINNED),
        // preserving oldest-first ordering and keeping linked mission grouped beneath it.
        let mut active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
        active_view.roles_section = true;
        let active =
            sidebar.resolved_active_projection_for_tabs_with_index(&tabs, &active_view, &index, cx);
        assert_eq!(
            active
                .pinned
                .iter()
                .map(|i| i.head.source.node().id.as_str())
                .collect::<Vec<_>>(),
            vec!["node-m-pinned"]
        );
        assert_eq!(active.roles.len(), 1);
        assert_eq!(active.roles[0].identity.label, "Code Reviewer");
        assert_eq!(
            active.roles[0]
                .visible_items
                .iter()
                .map(|i| i.head.source.node().id.as_str())
                .collect::<Vec<_>>(),
            vec!["tab-pinned-role", "tab-override-role"]
        );
        assert_eq!(active.roles[0].visible_items[1].missions.len(), 1);

        // Active with Roles OFF: pinned role chat returns to Active PINNED.
        let mut active_roles_off = active_view.clone();
        active_roles_off.roles_section = false;
        let active_off = sidebar.resolved_active_projection_for_tabs_with_index(
            &tabs,
            &active_roles_off,
            &index,
            cx,
        );
        assert!(active_off.roles.is_empty());
        assert_eq!(
            active_off
                .pinned
                .iter()
                .map(|i| i.head.source.node().id.as_str())
                .collect::<Vec<_>>(),
            vec!["tab-pinned-role", "node-m-pinned"]
        );

        // Verify locations, live titles, fallback projects, and role tooltips
        let by_id: HashMap<&str, &SidebarRow> = ws
            .all_rows
            .iter()
            .map(|r| (r.node().id.as_str(), r))
            .collect();

        // 1. Overridden role chat (node parent proj-a beats member.project_id proj-b; alias path hits fallback checkout)
        let SidebarRow::Tab { node, members, .. } = by_id["tab-override-role"] else {
            panic!("expected tab");
        };
        let loc = sidebar.tab_location_in(node, members, &index, cx);
        assert_eq!(loc.kind, LocationKind::Branch);
        assert_eq!(loc.projects_line.as_deref(), Some("feat/x"));
        assert_eq!(loc.active_line, "Alpha › feat/x");
        let tip = sidebar
            .role_chat_tooltip_in(node, members, &loc, &index)
            .unwrap();
        assert!(
            tip.contains("Claude Code")
                && !tip.contains("Codex")
                && tip.contains("Alpha")
                && !tip.contains("Beta")
                && tip.contains("feat/x")
                && tip.contains("feat-x"),
            "override role tooltip: {tip:?}"
        );

        // 2. Multi-checkout split tab with live titles
        let SidebarRow::Tab { node, members, .. } = by_id["tab-split"] else {
            panic!("expected split tab");
        };
        let split_loc = sidebar.tab_location_with_live_title_in(
            node,
            members,
            |sid| match sid {
                "s-split-1" => Some("Live Left".into()),
                "s-split-2" => Some("Live Right".into()),
                _ => None,
            },
            &index,
            cx,
        );
        assert_eq!(split_loc.kind, LocationKind::MultipleCheckouts);
        assert!(split_loc.active_line.starts_with("Alpha › "));
        assert_eq!(
            split_loc.tooltip.as_deref(),
            Some("Live Left: main\nLive Right: feat/x")
        );

        // 3. Detached commit & missing worktree
        let SidebarRow::Tab { node, members, .. } = by_id["tab-detached"] else {
            panic!("expected detached tab");
        };
        let det_loc = sidebar.tab_location_in(node, members, &index, cx);
        assert_eq!(det_loc.kind, LocationKind::DetachedCommit);
        assert_eq!(det_loc.projects_line.as_deref(), Some("deadbeef"));
        assert_eq!(det_loc.active_line, "Alpha › deadbeef");

        let SidebarRow::Tab { node, members, .. } = by_id["tab-missing"] else {
            panic!("expected missing tab");
        };
        let miss_loc = sidebar.tab_location_in(node, members, &index, cx);
        assert_eq!(miss_loc.kind, LocationKind::MissingWorktree);
        assert_eq!(
            miss_loc.active_missing,
            Some(("Alpha".into(), "feat/gone".into()))
        );

        // 4. Unfiled tab with member.project_id fallback vs plain compact home cwd
        let SidebarRow::Tab { node, members, .. } = by_id["tab-unfiled-fb"] else {
            panic!("expected unfiled fallback tab");
        };
        let fb_loc = sidebar.tab_location_in(node, members, &index, cx);
        assert_eq!(fb_loc.projects_line, None);
        assert_eq!(fb_loc.active_line, "Beta");

        let SidebarRow::Tab { node, members, .. } = by_id["tab-unfiled-plain"] else {
            panic!("expected plain unfiled tab");
        };
        let plain_loc = sidebar.tab_location_in(node, members, &index, cx);
        assert_eq!(plain_loc.active_line, "~/notes");

        // 5. Role tooltip fallback to location.tooltip when parts are empty
        let SidebarRow::Tab { node, members, .. } = by_id["tab-empty-role"] else {
            panic!("expected empty role tab");
        };
        let mut fake_loc = sidebar.tab_location_in(node, members, &index, cx);
        fake_loc.tooltip = Some("fallback-tip".into());
        assert_eq!(
            sidebar.role_chat_tooltip_in(node, members, &fake_loc, &index),
            Some("fallback-tip".into())
        );

        // 6. Mission location fallback precedence: node_project_id > project_id_hint > summary.mission.project_id
        let SidebarRow::Mission { node, summary, .. } = by_id["node-m-linked"] else {
            panic!("expected linked mission");
        };
        let linked_m_loc = sidebar.mission_location_in(node, summary, Some("proj-b"), &index, cx);
        assert_eq!(linked_m_loc.active_line, "Alpha › feat/x");
        assert_eq!(
            linked_m_loc,
            sidebar.mission_location(node, summary, Some("proj-b"), cx)
        );

        let SidebarRow::Mission { node, summary, .. } = by_id["node-m-unfiled"] else {
            panic!("expected unfiled mission");
        };
        let hinted_loc = sidebar.mission_location_in(node, summary, Some("proj-a"), &index, cx);
        assert_eq!(hinted_loc.active_line, "Alpha");
        let summary_fb_loc = sidebar.mission_location_in(node, summary, None, &index, cx);
        assert_eq!(summary_fb_loc.active_line, "Beta");

        // 7. Settings preview live titles and subtitles
        let SidebarPreviewData::Active {
            pinned,
            roles,
            sessions,
            missions,
        } = sidebar
            .preview_for_tabs(
                &tabs,
                &active_view,
                |sid| (sid == "s-split-1").then(|| "Live Split".into()),
                cx,
            )
            .unwrap()
        else {
            panic!("expected Active preview");
        };
        assert_eq!(pinned[0].id, "node-m-pinned");
        assert_eq!(pinned[0].subtitle.as_deref(), Some("Beta"));
        assert_eq!(roles[0].label, "Code Reviewer");
        assert_eq!(roles[0].visible_rows[0].subtitle.as_deref(), Some("Alpha"));
        assert_eq!(
            roles[0].visible_rows[1].subtitle.as_deref(),
            Some("Alpha › feat/x")
        );
        assert_eq!(
            roles[0].visible_rows[1].missions[0].subtitle.as_deref(),
            Some("Alpha › feat/x")
        );
        let split_preview = sessions.iter().find(|r| r.id == "tab-split").unwrap();
        assert!(split_preview
            .subtitle
            .as_deref()
            .is_some_and(|s| s.starts_with("Alpha › ")));
        assert_eq!(missions[0].id, "node-m-unfiled");
        assert_eq!(missions[0].subtitle.as_deref(), Some("Beta"));
    });

    // 8. Verify numbered shortcuts match naive node_project_id oracle in both Projects and Active
    for preset in [PresetKind::Projects, PresetKind::Active] {
        store.update(&mut cx, |store, _| {
            store.settings.sidebar.current = SidebarSelection::View(preset);
        });
        sidebar.update(&mut cx, |sidebar, cx| {
            sidebar.refresh_shortcut_rows(&tabs, cx);
            let nodes = &sidebar.app_store.read(cx).nodes;
            assert!(!sidebar.numbered_shortcut_rows.is_empty());
            for row in &sidebar.numbered_shortcut_rows {
                if let SidebarActivationTarget::Mission { project_id, .. } = &row.target {
                    let node = nodes.iter().find(|n| n.id == row.node_id).unwrap();
                    assert_eq!(
                        *project_id,
                        node_project_id(nodes, node),
                        "shortcut mission project_id mismatch in {preset:?} for {}",
                        row.node_id
                    );
                }
            }
        });
    }
}

#[test]
fn reparenting_worktree_updates_and_live_titles_reflect_immediately_across_projections() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = empty_store(&mut cx, temp.path());

    let proj_a_cwd = "/Users/fixture/repos/alpha";
    let wt_dir = "/Users/fixture/repos/alpha/.worktrees/work";
    let proj_b_cwd = "/Users/fixture/repos/beta";
    let layout = make_tab_layout("tab-1", Some("node-proj-a"), &["s-1"]);

    let nodes = vec![
        ProtocolNodeRow {
            id: "node-proj-a".into(),
            parent_id: None,
            position: 0,
            node_type: NodeType::Project,
            name: None,
            ref_id: Some("proj-a".into()),
            layout: None,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: iso_timestamp(0),
        },
        ProtocolNodeRow {
            id: "node-proj-b".into(),
            parent_id: None,
            position: 1,
            node_type: NodeType::Project,
            name: None,
            ref_id: Some("proj-b".into()),
            layout: None,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: iso_timestamp(1),
        },
        ProtocolNodeRow {
            id: "tab-1".into(),
            parent_id: Some("node-proj-a".into()),
            position: 0,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(layout.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: iso_timestamp(2),
        },
        ProtocolNodeRow {
            id: "node-m-1".into(),
            parent_id: Some("node-proj-a".into()),
            position: 1,
            node_type: NodeType::Mission,
            name: None,
            ref_id: Some("m-1".into()),
            layout: None,
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: iso_timestamp(3),
        },
    ];
    let tabs = TabSet::from_rows(&nodes);

    store.update(&mut cx, |store, _| {
        store.home_dir = Some(PathBuf::from("/Users/fixture"));
        store.roles = vec![make_role("role-1", "coder", "Coder V1", "codex")];
        store.projects = vec![
            ProjectRow {
                id: "proj-a".into(),
                name: "Alpha".into(),
                cwd: Some(proj_a_cwd.into()),
                position: 0,
                created_at: iso_timestamp(0),
            },
            ProjectRow {
                id: "proj-b".into(),
                name: "Beta".into(),
                cwd: Some(proj_b_cwd.into()),
                position: 1,
                created_at: iso_timestamp(1),
            },
        ];
        store.nodes = nodes;
        store.sessions = vec![make_session(
            "s-1",
            None,
            Some("role-1"),
            Some("coder"),
            "codex",
            Some("Task chat"),
            Some(wt_dir),
            false,
        )];
        store
            .session_statuses
            .insert("s-1".into(), running_status(Activity::Ready));
        store.missions = vec![make_mission_summary(
            "m-1",
            "Mission One",
            None,
            Some(wt_dir),
            None,
            false,
        )];
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: wt_dir.into(),
                project_id: Some("proj-a".into()),
            },
            make_worktree(
                wt_dir,
                proj_a_cwd,
                WorktreeKind::Linked,
                Some("feat/v1"),
                Some("aaaa111"),
                false,
            ),
        );
    });

    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));

    let read_state = |sidebar: &Entity<Sidebar>, cx: &TestAppContext, live: Option<&str>| {
        sidebar.read_with(cx, |sidebar, cx| {
            let mut active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
            active_view.roles_section = true;
            let index = sidebar.projection_index(cx);
            let active = sidebar.resolved_active_projection_for_tabs_with_index(
                &tabs,
                &active_view,
                &index,
                cx,
            );
            let SidebarRow::Tab { node, members, .. } =
                &active.roles[0].visible_items[0].head.source
            else {
                panic!("expected role tab");
            };
            let tab_loc = sidebar.tab_location_with_live_title_in(
                node,
                members,
                |_| live.map(str::to_owned),
                &index,
                cx,
            );
            let tooltip = sidebar.role_chat_tooltip_in(node, members, &tab_loc, &index);
            let SidebarRow::Mission {
                node: m_node,
                summary,
                ..
            } = &active.missions[0].head.source
            else {
                panic!("expected mission");
            };
            let mission_loc = sidebar.mission_location_in(m_node, summary, None, &index, cx);
            let mission_target = active.missions[0]
                .head
                .shortcut_row_with_index(&index)
                .target;
            (
                active.roles[0].identity.label.clone(),
                tab_loc,
                tooltip,
                mission_loc,
                mission_target,
            )
        })
    };

    // Initial: Alpha + feat/v1
    let (role_label, tab_loc, tip, m_loc, m_target) = read_state(&sidebar, &cx, None);
    assert_eq!(role_label, "Coder V1");
    assert_eq!(tab_loc.active_line, "Alpha › feat/v1");
    assert_eq!(tab_loc.projects_line.as_deref(), Some("feat/v1"));
    assert!(tip.as_deref().unwrap().contains("Alpha · feat/v1"));
    assert_eq!(m_loc.active_line, "Alpha › feat/v1");
    assert_eq!(
        m_target,
        SidebarActivationTarget::Mission {
            mission_id: "m-1".into(),
            project_id: Some("proj-a".into()),
        }
    );

    // 1. Reparent tab & mission from Alpha -> Beta and rename role display_name
    store.update(&mut cx, |store, _| {
        for node in &mut store.nodes {
            if matches!(node.id.as_str(), "tab-1" | "node-m-1") {
                node.parent_id = Some("node-proj-b".into());
            }
        }
        store.roles[0].display_name = "Coder V2".into();
    });
    let (role_label, tab_loc, tip, m_loc, m_target) = read_state(&sidebar, &cx, None);
    assert_eq!(role_label, "Coder V2");
    assert_eq!(tab_loc.active_line, "Beta › feat/v1");
    assert!(tip.as_deref().unwrap().contains("Beta · feat/v1"));
    assert_eq!(m_loc.active_line, "Beta › feat/v1");
    assert_eq!(
        m_target,
        SidebarActivationTarget::Mission {
            mission_id: "m-1".into(),
            project_id: Some("proj-b".into()),
        }
    );

    // 2. Branch rename feat/v1 -> feat/v2 in worktree_checkouts
    store.update(&mut cx, |store, _| {
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: wt_dir.into(),
                project_id: Some("proj-a".into()),
            },
            make_worktree(
                wt_dir,
                proj_a_cwd,
                WorktreeKind::Linked,
                Some("feat/v2"),
                Some("bbbb222"),
                false,
            ),
        );
    });
    let (_, tab_loc, tip, m_loc, _) = read_state(&sidebar, &cx, None);
    assert_eq!(tab_loc.projects_line.as_deref(), Some("feat/v2"));
    assert_eq!(tab_loc.active_line, "Beta › feat/v2");
    assert!(tip.as_deref().unwrap().contains("Beta · feat/v2"));
    assert_eq!(m_loc.active_line, "Beta › feat/v2");

    // 3. Reparent to Recents (parent_id = None) and rename worktree to missing
    store.update(&mut cx, |store, _| {
        for node in &mut store.nodes {
            if matches!(node.id.as_str(), "tab-1" | "node-m-1") {
                node.parent_id = None;
            }
        }
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: wt_dir.into(),
                project_id: Some("proj-a".into()),
            },
            make_worktree(
                wt_dir,
                proj_a_cwd,
                WorktreeKind::Linked,
                Some("feat/v2"),
                Some("bbbb222"),
                true,
            ),
        );
    });
    let (_, tab_loc, _, m_loc, m_target) = read_state(&sidebar, &cx, None);
    assert_eq!(tab_loc.kind, LocationKind::MissingWorktree);
    assert_eq!(
        tab_loc.active_missing,
        Some(("~/repos/alpha".into(), "feat/v2".into()))
    );
    assert_eq!(m_loc.kind, LocationKind::MissingWorktree);
    assert_eq!(
        m_target,
        SidebarActivationTarget::Mission {
            mission_id: "m-1".into(),
            project_id: None,
        }
    );

    // 4. Live title update reflected in Settings preview immediately
    store.update(&mut cx, |store, _| {
        store.sessions[0].title = None;
    });
    sidebar.read_with(&cx, |sidebar, cx| {
        let mut active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
        active_view.roles_section = true;
        let SidebarPreviewData::Active { roles, .. } = sidebar
            .preview_for_tabs(&tabs, &active_view, |_| Some("Dynamic Title".into()), cx)
            .unwrap()
        else {
            panic!("expected Active preview");
        };
        assert_eq!(roles[0].visible_rows[0].title, "Dynamic Title");
    });
}

#[test]
fn remote_sidebar_index_enforces_strict_isolation_across_online_offline_missing_and_legacy_hosts() {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = empty_store(&mut cx, temp.path());

    // Local AppStore intentionally collides on project ID, role handle, home_dir, and checkout cwd!
    let shared_cwd = "/srv/remote/repo-shared";
    let local_tab = make_tab_layout("shared-tab", Some("shared-proj"), &["local-sess"]);
    store.update(&mut cx, |store, _| {
        store.home_dir = Some(PathBuf::from("/srv/remote"));
        store.projects = vec![ProjectRow {
            id: "shared-proj".into(),
            name: "LOCAL SECRET PROJECT".into(),
            cwd: Some(shared_cwd.into()),
            position: 0,
            created_at: iso_timestamp(0),
        }];
        store.roles = vec![make_role(
            "local-role-id",
            "architect",
            "LOCAL SECRET ROLE",
            "codex",
        )];
        store.nodes = vec![
            ProtocolNodeRow {
                id: "shared-proj".into(),
                parent_id: None,
                position: 0,
                node_type: NodeType::Project,
                name: None,
                ref_id: Some("shared-proj".into()),
                layout: None,
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: None,
                created_at: iso_timestamp(0),
            },
            ProtocolNodeRow {
                id: "shared-tab".into(),
                parent_id: Some("shared-proj".into()),
                position: 1,
                node_type: NodeType::Tab,
                name: None,
                ref_id: None,
                layout: Some(local_tab.serialize().unwrap()),
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: None,
                created_at: iso_timestamp(1),
            },
        ];
        store.worktree_checkouts.insert(
            WorktreeQueryKey {
                cwd: shared_cwd.into(),
                project_id: Some("shared-proj".into()),
            },
            make_worktree(
                shared_cwd,
                shared_cwd,
                WorktreeKind::Linked,
                Some("local-leaked-branch"),
                Some("0000000"),
                false,
            ),
        );
    });

    // Build legacy remote overview (sidebar: None) to exercise synthesized sidebar nodes too!
    let remote_session = CompanionSession {
        kind: SessionKind::Chat,
        title: "Host chat".into(),
        title_pinned: Some(true),
        default_title: None,
        runtime: Some("claude-code".into()),
        model: None,
        effort: None,
        resumable: Some(true),
        role_handle: Some("architect".into()),
        cwd: Some(shared_cwd.into()),
        execution_target: Default::default(),
        checkout: Some(Checkout::Git {
            top: shared_cwd.into(),
            main_checkout: "/srv/remote/main-repo".into(),
            kind: CheckoutKind::Linked,
            managed: true,
            branch: Some("remote/feature".into()),
            commit: Some("abc1234".into()),
            missing: false,
            missing_branch: None,
            candidate_branches: Vec::new(),
            auto_base: None,
        }),
        status: CompanionSessionStatus {
            startup_error: None,
            codex_workspace_error: None,
            status: CompanionStatus::Working,
            reason: None,
            unread: false,
            error_acknowledged: false,
            interrupted_since: None,
        },
    };
    let remote_member_session = CompanionSession {
        kind: SessionKind::Chat,
        title: "Mission slot".into(),
        title_pinned: Some(true),
        default_title: None,
        runtime: Some("codex".into()),
        model: None,
        effort: None,
        resumable: Some(true),
        role_handle: None,
        cwd: Some(shared_cwd.into()),
        execution_target: Default::default(),
        checkout: None,
        status: CompanionSessionStatus {
            startup_error: None,
            codex_workspace_error: None,
            status: CompanionStatus::Working,
            reason: None,
            unread: false,
            error_acknowledged: false,
            interrupted_since: None,
        },
    };
    let remote_display = SessionDisplay::remote("rs-1", &remote_session, false, false, true);
    let mut sessions = BTreeMap::new();
    sessions.insert("rs-1".into(), remote_session);
    sessions.insert("rs-m-slot".into(), remote_member_session);
    let overview = Overview {
        projects: vec![CompanionProject {
            id: "shared-proj".into(),
            name: "Remote Host Project".into(),
        }],
        tabs: vec![CompanionTab {
            id: "shared-tab".into(),
            project: Some("shared-proj".into()),
            name: "Host chat".into(),
            pinned: false,
            has_local_files: false,
            panes: Pane::Leaf {
                session: Some("rs-1".into()),
            },
            shells: Vec::new(),
        }],
        missions: vec![CompanionMission {
            id: "rm-1".into(),
            project: Some("shared-proj".into()),
            title: "Remote Mission".into(),
            crew: "Crew".into(),
            state: MissionState::Running,
            phase: None,
            cwd: Some(shared_cwd.into()),
            checkout: None,
            pinned: false,
            linked_chat: None,
            members: vec![runner_core::companion::Member {
                handle: "coder".into(),
                session: "rs-m-slot".into(),
                lead: false,
            }],
            removed_handles: Vec::new(),
            asks: Vec::new(),
            shells: Vec::new(),
        }],
        sessions,
        sidebar: None,
        terminal_palette: None,
    };

    let remote_clients = store.read_with(&cx, |s, _| s.remote_clients.clone());
    remote_clients.update(&mut cx, |clients, cx| {
        clients
            .connections
            .insert("remote-host".into(), Connection::Connected);
        let generation = clients.begin_reconcile_load("remote-host");
        clients.apply_refreshed_overview("remote-host", generation, overview, cx);
    });

    let client = store.read_with(&cx, |s, _| s.client.clone());
    let access = RemoteAccess::new(FrontPageTarget::Remote {
        computer: "remote-host".into(),
        fingerprint: "fp-iso".into(),
        generation: 1,
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    sidebar.update(&mut cx, |sidebar, cx| {
        sidebar.set_front_page_target(FrontPageClient::remote(client, access), cx);
        sidebar.set_remote_presentation(
            HashMap::from([(
                "shared-tab".into(),
                make_tab_layout("shared-tab", Some("shared-proj"), &["rs-1"]),
            )]),
            HashMap::from([("rs-1".into(), remote_display)]),
            None,
            cx,
        );
        sidebar.set_remote_project_paths(
            HashMap::from([("shared-proj".into(), Some(shared_cwd.into()))]),
            cx,
        );
        // Leave remote_role_names empty so handle fallback is tested (never local "LOCAL SECRET ROLE")
    });

    // 1. RemoteOnline: uses remote project, remote checkout, remote handle fallback, and home = None
    sidebar.read_with(&cx, |sidebar, cx| {
        let mut active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
        active_view.roles_section = true;
        let (result, m) = measure(|| {
            let index = sidebar.projection_index(cx);
            assert_eq!(index.location_mode(), LocationMode::RemoteOnline);
            assert_eq!(index.home_dir(), None);
            let active = sidebar.resolved_active_projection_for_tabs_with_index(
                &TabSet::default(),
                &active_view,
                &index,
                cx,
            );
            let role = &active.roles[0];
            assert_eq!(role.identity.label, "architect");
            assert_ne!(role.identity.label, "LOCAL SECRET ROLE");
            let SidebarRow::Tab { node, members, .. } = &role.visible_items[0].head.source else {
                panic!("expected remote role tab");
            };
            let loc = sidebar.tab_location_in(node, members, &index, cx);
            let tip = sidebar
                .role_chat_tooltip_in(node, members, &loc, &index)
                .unwrap();
            let SidebarRow::Mission {
                node: m_node,
                summary,
                ..
            } = &active.missions[0].head.source
            else {
                panic!("expected remote mission");
            };
            let m_loc = sidebar.mission_location_in(m_node, summary, None, &index, cx);
            (loc, tip, m_loc)
        });
        assert_eq!(m.source_collection_copies(), 0, "{m:?}");
        assert_eq!(m.linear_helper_scans, 0, "{m:?}");
        assert_eq!(m.index_builds, 1);

        let (loc, tip, m_loc) = result;
        assert_eq!(loc.active_line, "Remote Host Project › remote/feature");
        assert!(!loc.active_line.contains("LOCAL SECRET"));
        assert!(!loc.active_line.contains("local-leaked-branch"));
        assert!(
            tip.contains("Claude Code")
                && tip.contains("Remote Host Project")
                && tip.contains("remote/feature")
                && tip.contains("/srv/remote/repo-shared")
                && !tip.contains('~'),
            "remote tooltip must not compact path using local home_dir: {tip:?}"
        );
        // Remote mission uses remote by_cwd checkout (remote/feature), never local checkout
        assert_eq!(m_loc.active_line, "Remote Host Project › remote/feature");
    });

    // 2. RemoteOffline: drops to Folder and never reads local worktree_checkouts
    remote_clients.update(&mut cx, |clients, _| {
        clients
            .connections
            .insert("remote-host".into(), Connection::Offline);
    });
    sidebar.read_with(&cx, |sidebar, cx| {
        let mut active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
        active_view.roles_section = true;
        let index = sidebar.projection_index(cx);
        assert_eq!(index.location_mode(), LocationMode::RemoteOffline);
        let active = sidebar.resolved_active_projection_for_tabs_with_index(
            &TabSet::default(),
            &active_view,
            &index,
            cx,
        );
        let SidebarRow::Tab { node, members, .. } = &active.roles[0].visible_items[0].head.source
        else {
            panic!("expected remote tab");
        };
        let loc = sidebar.tab_location_in(node, members, &index, cx);
        assert_eq!(loc.kind, LocationKind::Folder);
        assert_eq!(loc.projects_line, None);
        assert_eq!(loc.active_line, "Remote Host Project");
    });

    // 3. Missing remote overview: index is empty and never falls back to local nodes/projects
    remote_clients.update(&mut cx, |clients, _| {
        clients.overviews.remove("remote-host");
    });
    sidebar.read_with(&cx, |sidebar, cx| {
        let ws_view = sidebar.settings(cx).sidebar.view(PresetKind::Projects);
        let index = sidebar.projection_index(cx);
        assert!(!index.has_project("shared-proj"));
        assert!(!index.is_project_node("shared-proj"));
        let ws = sidebar.resolved_workspace_projection_for_tabs_with_index(
            &TabSet::default(),
            &ws_view,
            &index,
            cx,
        );
        assert!(ws.projects.is_empty());
        assert!(ws.pinned.is_empty());
        assert!(ws.recents.is_empty());
        assert!(sidebar
            .preview_for_tabs(&TabSet::default(), &ws_view, |_| None, cx)
            .is_none());
    });
}

#[test]
fn visual_sidebar_render_preserves_selection_branches_and_role_groups() {
    use gpui::{size, VisualTestContext};

    struct VisualSidebarHost {
        sidebar: Entity<Sidebar>,
        tabs: TabSet,
    }

    impl Render for VisualSidebarHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tabs = &self.tabs;
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.sidebar.update(cx, |sidebar, cx| {
                    sidebar.render_sidebar_contents_with_tabs(Some(tabs), window, cx)
                }))
        }
    }

    let _theme = crate::theme_snapshot::ThemeGuard::new();
    let f = ScaleFixture::new(10);
    let ScaleFixture {
        _temp,
        mut cx,
        store,
        sidebar,
        tabs,
        ..
    } = f;

    let host = cx.add_window(|_, _| VisualSidebarHost {
        sidebar: sidebar.clone(),
        tabs,
    });
    let mut visual = VisualTestContext::from_window(host.into(), &cx);
    visual.simulate_resize(size(px(320.), px(900.)));

    // Projects view: pinned section, branch subtitle, and linked group all render cleanly.
    store.update(&mut visual, |store, cx| {
        store.settings.sidebar.current = SidebarSelection::View(PresetKind::Projects);
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(visual.debug_bounds("WORKSPACE_PINNED_SECTION").is_some());
    assert!(visual
        .debug_bounds("SIDEBAR_BRANCH tab-pinned-0000")
        .is_some());
    assert!(visual.debug_bounds("LINK_GROUP tab-role-0003").is_some());

    // Active view with Roles enabled: role group header and active location lines render cleanly.
    store.update(&mut visual, |store, cx| {
        store.settings.sidebar.current = SidebarSelection::View(PresetKind::Active);
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .roles_section = true;
        cx.notify();
    });
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
    assert!(visual.debug_bounds("SIDEBAR_ROLE:role-3").is_some());
    assert!(visual
        .debug_bounds("ACTIVE_LOCATION tab-role-0003")
        .is_some());
    assert!(visual
        .debug_bounds("ACTIVE_LOCATION tab-unfiled-0006")
        .is_some());
}

#[test]
fn remote_projects_preserves_unrecognized_compatible_tab_kinds_across_projection_preview_and_shortcuts(
) {
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = empty_store(&mut cx, temp.path());

    let make_remote_chat = |title: &str| CompanionSession {
        kind: SessionKind::Chat,
        title: title.into(),
        title_pinned: Some(true),
        default_title: None,
        runtime: Some("codex".into()),
        model: None,
        effort: None,
        resumable: Some(true),
        role_handle: None,
        cwd: Some("/srv/remote/repo".into()),
        execution_target: Default::default(),
        checkout: None,
        status: CompanionSessionStatus {
            startup_error: None,
            codex_workspace_error: None,
            status: CompanionStatus::Working,
            reason: None,
            unread: false,
            error_acknowledged: false,
            interrupted_since: None,
        },
    };
    let pinned_sess = make_remote_chat("Future pinned tab");
    let proj_sess = make_remote_chat("Future project tab");
    let pinned_display = SessionDisplay::remote("rs-future-pin", &pinned_sess, true, false, true);
    let proj_display = SessionDisplay::remote("rs-future-proj", &proj_sess, false, false, true);

    let mut sessions = BTreeMap::new();
    sessions.insert("rs-future-pin".into(), pinned_sess);
    sessions.insert("rs-future-proj".into(), proj_sess);

    let overview = Overview {
        projects: vec![CompanionProject {
            id: "rproj-compat".into(),
            name: "Compat Project".into(),
        }],
        tabs: vec![
            CompanionTab {
                id: "rtab-future-pin".into(),
                project: Some("rproj-compat".into()),
                name: "Future pinned tab".into(),
                pinned: true,
                has_local_files: false,
                panes: Pane::Leaf {
                    session: Some("rs-future-pin".into()),
                },
                shells: Vec::new(),
            },
            CompanionTab {
                id: "rtab-future-proj".into(),
                project: Some("rproj-compat".into()),
                name: "Future project tab".into(),
                pinned: false,
                has_local_files: false,
                panes: Pane::Leaf {
                    session: Some("rs-future-proj".into()),
                },
                shells: Vec::new(),
            },
        ],
        missions: Vec::new(),
        sessions,
        sidebar: Some(vec![
            SidebarNode {
                kind: SidebarNodeKind::Project,
                id: "rproj-compat".into(),
                parent: None,
                position: 0,
                pinned_position: None,
            },
            SidebarNode {
                kind: SidebarNodeKind::Unrecognized("futureTab".into()),
                id: "rtab-future-pin".into(),
                parent: Some("rproj-compat".into()),
                position: 0,
                pinned_position: Some(0),
            },
            SidebarNode {
                kind: SidebarNodeKind::Unrecognized("futureTab".into()),
                id: "rtab-future-proj".into(),
                parent: Some("rproj-compat".into()),
                position: 1,
                pinned_position: None,
            },
        ]),
        terminal_palette: None,
    };

    let remote_clients = store.read_with(&cx, |s, _| s.remote_clients.clone());
    remote_clients.update(&mut cx, |clients, cx| {
        clients
            .connections
            .insert("remote-compat".into(), Connection::Connected);
        let generation = clients.begin_reconcile_load("remote-compat");
        clients.apply_refreshed_overview("remote-compat", generation, overview, cx);
    });

    let client = store.read_with(&cx, |s, _| s.client.clone());
    let access = RemoteAccess::new(FrontPageTarget::Remote {
        computer: "remote-compat".into(),
        fingerprint: "fp-compat".into(),
        generation: 1,
    });
    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    sidebar.update(&mut cx, |sidebar, cx| {
        sidebar.set_front_page_target(FrontPageClient::remote(client, access), cx);
        sidebar.set_remote_presentation(
            HashMap::from([
                (
                    "rtab-future-pin".into(),
                    make_tab_layout("rtab-future-pin", Some("rproj-compat"), &["rs-future-pin"]),
                ),
                (
                    "rtab-future-proj".into(),
                    make_tab_layout(
                        "rtab-future-proj",
                        Some("rproj-compat"),
                        &["rs-future-proj"],
                    ),
                ),
            ]),
            HashMap::from([
                ("rs-future-pin".into(), pinned_display),
                ("rs-future-proj".into(), proj_display),
            ]),
            None,
            cx,
        );
        if let Some(settings) = sidebar.remote_settings.as_mut() {
            settings.sidebar_projects_open = true;
            settings.sidebar_collapsed_projects.clear();
            settings.sidebar.current = SidebarSelection::View(PresetKind::Projects);
        }
    });

    // 1. Projects projection & Settings preview retain both Unrecognized("futureTab") tabs.
    sidebar.read_with(&cx, |sidebar, cx| {
        let ws_view = sidebar.settings(cx).sidebar.view(PresetKind::Projects);
        let ws = sidebar.resolved_workspace_projection_for_tabs(&TabSet::default(), &ws_view, cx);
        assert_eq!(
            ws.pinned
                .iter()
                .map(|i| i.head.node().id.as_str())
                .collect::<Vec<_>>(),
            vec!["rtab-future-pin"]
        );
        assert_eq!(ws.projects.len(), 1);
        assert_eq!(
            ws.projects[0]
                .items
                .iter()
                .map(|i| i.head.node().id.as_str())
                .collect::<Vec<_>>(),
            vec!["rtab-future-proj"]
        );

        let SidebarPreviewData::Projects {
            pinned, projects, ..
        } = sidebar
            .preview_for_tabs(&TabSet::default(), &ws_view, |_| None, cx)
            .unwrap()
        else {
            panic!("expected remote Projects preview");
        };
        assert_eq!(
            pinned.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["rtab-future-pin"]
        );
        assert_eq!(
            projects[0]
                .2
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["rtab-future-proj"]
        );
    });

    // 2. Projects shortcut walk includes both Unrecognized("futureTab") tabs in order.
    sidebar.update(&mut cx, |sidebar, cx| {
        sidebar.refresh_shortcut_rows(&TabSet::default(), cx);
        let ids: Vec<&str> = sidebar
            .numbered_shortcut_rows
            .iter()
            .map(|r| r.node_id.as_str())
            .collect();
        assert_eq!(ids, vec!["rtab-future-pin", "rtab-future-proj"]);
    });
}

#[test]
fn dense_single_project_and_multi_role_history_rank_stay_linear_and_exact() {
    // 1 project holding 500 tabs (verifies shared Rc<[String]> avoids O(R^2) ID-list cloning)
    // plus two roles exercising single-pass history rank selection vs newest-created fallback.
    let temp = tempfile::tempdir().unwrap();
    let mut cx = TestAppContext::single();
    let store = empty_store(&mut cx, temp.path());

    let total_tabs = 500usize;
    let main_cwd = "/Users/fixture/repos/monorepo";
    let mut nodes = Vec::with_capacity(1 + total_tabs);
    let mut sessions = Vec::with_capacity(total_tabs);
    let mut statuses = BTreeMap::new();

    nodes.push(ProtocolNodeRow {
        id: "node-mono".into(),
        parent_id: None,
        position: 0,
        node_type: NodeType::Project,
        name: None,
        ref_id: Some("proj-mono".into()),
        layout: None,
        pinned_position: None,
        last_completed_at: None,
        last_viewed_at: None,
        created_at: iso_timestamp(0),
    });

    for i in 0..total_tabs {
        let tab_id = format!("tab-dense-{i:04}");
        let sid = format!("sess-dense-{i:04}");
        let layout = make_tab_layout(&tab_id, Some("node-mono"), &[&sid]);
        let (role_id, handle) = match i {
            0..=2 => (Some("role-a"), Some("alpha")),
            3..=5 => (Some("role-b"), Some("beta")),
            _ => (None, None),
        };
        sessions.push(make_session(
            &sid,
            Some("proj-mono"),
            role_id,
            handle,
            "codex",
            Some(&format!("Dense chat {i}")),
            Some(main_cwd),
            i < 100,
        ));
        statuses.insert(sid, running_status(Activity::Ready));
        nodes.push(ProtocolNodeRow {
            id: tab_id,
            parent_id: Some("node-mono".into()),
            position: i as i64,
            node_type: NodeType::Tab,
            name: None,
            ref_id: None,
            layout: Some(layout.serialize().unwrap()),
            pinned_position: (6..106).contains(&i).then(|| (i - 6) as i64),
            last_completed_at: None,
            last_viewed_at: None,
            created_at: iso_timestamp(i + 1),
        });
    }
    let tabs = TabSet::from_rows(&nodes);

    store.update(&mut cx, |store, _| {
        store.home_dir = Some(PathBuf::from("/Users/fixture"));
        store.roles = vec![
            make_role("role-a", "alpha", "Alpha Role", "codex"),
            make_role("role-b", "beta", "Beta Role", "codex"),
        ];
        store.projects = vec![ProjectRow {
            id: "proj-mono".into(),
            name: "Monorepo".into(),
            cwd: Some(main_cwd.into()),
            position: 0,
            created_at: iso_timestamp(0),
        }];
        store.nodes = nodes;
        store.sessions = sessions;
        store.session_statuses = statuses;
        // History names sess-dense-0001 (earlier rank than sess-dense-0000), while role-b
        // has no matching history entry and must fall back to newest created (sess-dense-0005).
        store.settings.chat_view_history = vec![
            "unmatched-session".into(),
            "sess-dense-0001".into(),
            "sess-dense-0000".into(),
            "sess-dense-0001".into(),
        ];
        store.settings.sidebar_projects_open = true;
        store.settings.sidebar_chats_open = true;
        store.settings.sidebar_collapsed_projects.clear();
        store.settings.sidebar_collapsed_active_groups.clear();
        store.settings.sidebar_collapsed_roles.clear();
    });

    let sidebar = cx.new(|cx| Sidebar::new(WeakEntity::new_invalid(), store.clone(), None, cx));
    let window = cx.add_window(|_, _| BareWindow);

    // Projects render with 400 tabs in one project + 100 pinned rows
    store.update(&mut cx, |store, _| {
        store.settings.sidebar.current = SidebarSelection::View(PresetKind::Projects);
    });
    let (_, m_proj) = window
        .update(&mut cx, |_, window, cx| {
            measure(|| {
                sidebar.update(cx, |sidebar, cx| {
                    let _ = sidebar.render_sidebar_contents_with_tabs(Some(&tabs), window, cx);
                });
            })
        })
        .unwrap();
    assert_eq!(m_proj.rendered_rows, total_tabs);
    assert_eq!(m_proj.source_collection_copies(), 0);
    assert_eq!(m_proj.linear_helper_scans, 0);
    assert_eq!(m_proj.index_builds, 1);
    assert!(
        m_proj.lookup_visits <= total_tabs * 6,
        "dense single-project Projects render must stay linear: {:?}",
        m_proj
    );

    // Active render + role target history rank verification
    store.update(&mut cx, |store, _| {
        store.settings.sidebar.current = SidebarSelection::View(PresetKind::Active);
        store
            .settings
            .sidebar
            .view_mut(PresetKind::Active)
            .unwrap()
            .roles_section = true;
    });
    let (_, m_active) = window
        .update(&mut cx, |_, window, cx| {
            measure(|| {
                sidebar.update(cx, |sidebar, cx| {
                    let _ = sidebar.render_sidebar_contents_with_tabs(Some(&tabs), window, cx);
                });
            })
        })
        .unwrap();
    assert_eq!(m_active.rendered_rows, total_tabs);
    assert_eq!(m_active.source_collection_copies(), 0);
    assert_eq!(m_active.linear_helper_scans, 0);
    assert_eq!(m_active.index_builds, 1);
    assert!(
        m_active.lookup_visits <= total_tabs * 6,
        "dense single-project Active render must stay linear: {:?}",
        m_active
    );

    sidebar.read_with(&cx, |sidebar, cx| {
        let active_view = sidebar.settings(cx).sidebar.view(PresetKind::Active);
        let active = sidebar.resolved_active_projection_for_tabs(&tabs, &active_view, cx);
        assert_eq!(active.roles.len(), 2);
        assert_eq!(active.roles[0].identity.handle, "alpha");
        assert_eq!(
            active.roles[0].target,
            ("tab-dense-0001".into(), "sess-dense-0001".into()),
            "alpha role must pick lowest-rank viewed session from history"
        );
        assert_eq!(active.roles[1].identity.handle, "beta");
        assert_eq!(
            active.roles[1].target,
            ("tab-dense-0005".into(), "sess-dense-0005".into()),
            "beta role with no history hit must fall back to newest created chat"
        );
    });
}
