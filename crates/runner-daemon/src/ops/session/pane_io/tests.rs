use std::collections::HashMap;
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use crate::model::{Mission, MissionStatus, Role, SessionStatus};
use chrono::Utc;
use runner_core::event_log;
use runner_core::mission_roster::{MissionRoster, RosterSlot};
use runner_core::pane_layout::{MissionLayout, PaneLayout};
use runner_core::protocol::node::{NodeRow, NodeType};
use runner_core::protocol::session::{
    ScopedSessionEntry, SessionCaller, SessionCaptureArgs, SessionCaptureFormat,
    SessionCaptureOutput, SessionCaptureScreen, SessionKind, SessionListFilter, SessionOpError,
    CAPTURE_MAX_BYTES,
};
use runner_core::protocol::{wire, Response};
use tokio_util::sync::CancellationToken;

use crate::ops::project::ProjectScope;
use crate::ops::session::{self, DirectLaunch};
use crate::session::runtime::{
    OutputStream, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime,
    SessionStatus as RuntimeSessionStatus, SpawnSpec,
};
use crate::{repo, AppCore};

use super::{
    check_capture_wire_size, session_capture, session_capture_inner, session_list_scoped,
    session_resolve_live,
};

#[derive(Default)]
struct ControlledRuntime {
    outputs: Mutex<HashMap<String, std::sync::mpsc::Sender<RuntimeOutput>>>,
}

impl ControlledRuntime {
    fn send_output(&self, session_id: &str, bytes: &[u8]) {
        let guard = self.outputs.lock().unwrap();
        let tx = guard.get(session_id).expect("live session output sender");
        tx.send(RuntimeOutput::Stream(bytes.to_vec())).unwrap();
    }
}

impl SessionRuntime for ControlledRuntime {
    fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.outputs
            .lock()
            .unwrap()
            .insert(spec.session_id.clone(), tx);
        let session = RuntimeSession {
            runtime: "controlled".into(),
            session_id: spec.session_id,
        };
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        Ok((session, OutputStream::new(rx, stop)))
    }

    fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
        self.outputs.lock().unwrap().remove(&session.session_id);
        Ok(())
    }

    fn send_bytes(&self, _session: &RuntimeSession, _bytes: &[u8]) -> RuntimeResult<()> {
        Ok(())
    }

    fn send_key(&self, _session: &RuntimeSession, _key: &str) -> RuntimeResult<()> {
        Ok(())
    }

    fn resize(
        &self,
        _session: &RuntimeSession,
        _cols: u16,
        _rows: u16,
        _pixel_width: u16,
        _pixel_height: u16,
    ) -> RuntimeResult<()> {
        Ok(())
    }

    fn status(&self, _session: &RuntimeSession) -> RuntimeResult<Option<RuntimeSessionStatus>> {
        Ok(Some(RuntimeSessionStatus {
            alive: false,
            exit_code: Some(0),
            ..Default::default()
        }))
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    core: AppCore,
    runtime: Arc<ControlledRuntime>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let app_data_dir = temp.path().join("app-data");
        std::fs::create_dir_all(&app_data_dir).unwrap();
        let mut core = crate::test_support::test_core_in(app_data_dir);
        let runtime = Arc::new(ControlledRuntime::default());
        core.sessions = crate::session::SessionManager::new(
            Arc::clone(&core.runtime_shell_env),
            Arc::clone(&core.runtime_discovery),
            runtime.clone(),
        );
        let conn = core.db.get().unwrap();
        crate::test_support::insert_test_role(
            &conn,
            "role-coder",
            "coder",
            "codex",
            std::env::current_exe().unwrap().to_string_lossy().as_ref(),
        );
        crate::test_support::insert_test_role(
            &conn,
            "role-reviewer",
            "reviewer",
            "claude-code",
            std::env::current_exe().unwrap().to_string_lossy().as_ref(),
        );
        drop(conn);
        Self {
            _temp: temp,
            core,
            runtime,
        }
    }

    fn create_project(&self, name: &str) -> String {
        let conn = self.core.db.get().unwrap();
        repo::project::create(&conn, name, None).unwrap().id
    }

    fn start_live_chat(&self, role_id: &str, project_id: Option<&str>) -> String {
        let scope = ProjectScope::or_root(project_id.map(str::to_owned));
        session::session_start_direct(
            &self.core,
            DirectLaunch {
                role_id: Some(role_id.to_owned()),
                scope,
                cols: Some(40),
                rows: Some(6),
                ..Default::default()
            },
        )
        .unwrap()
        .session
        .id
    }

    fn start_live_shell(&self, project_id: Option<&str>) -> String {
        let scope = ProjectScope::or_root(project_id.map(str::to_owned));
        session::session_start_shell_in(&self.core, scope, None, Some(40), Some(6), None)
            .unwrap()
            .id
    }

    fn seed_mission(
        &self,
        mission_id: &str,
        project_id: Option<&str>,
        archived: bool,
        members: &[(&str, &str, &str, &str, bool)], // (session_id, slot_id, role_id, handle, live)
        drawer_shells: Option<&[&str]>,
    ) {
        let now = Utc::now();
        let conn = self.core.db.get().unwrap();
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: mission_id.to_owned(),
                crew_id: None,
                project_id: project_id.map(str::to_owned),
                title: format!("Mission {mission_id}"),
                status: MissionStatus::Running,
                goal_override: None,
                cwd: None,
                started_at: now,
                stopped_at: None,
                pinned_at: None,
                archived_at: archived.then_some(now),
                linked_session_id: None,
                report_to_chat: false,
            },
        )
        .unwrap();

        let roster = MissionRoster {
            version: 2,
            crew_name: String::new(),
            crew_addendum: None,
            slots: members
                .iter()
                .enumerate()
                .map(|(position, (_, slot_id, role_id, handle, _))| RosterSlot {
                    id: (*slot_id).to_owned(),
                    role_id: (*role_id).to_owned(),
                    handle: (*handle).to_owned(),
                    lead: false,
                    position: position as i64,
                    execution_target: runner_core::wsl_paths::ExecutionTarget::Native,
                    runtime_override: None,
                    model_override: None,
                    effort_override: None,
                    codex_speed_override: None,
                })
                .collect(),
        };
        let dir = event_log::mission_dir(&self.core.app_data_dir, None, mission_id);
        crate::ops::mission::roster::write(&dir, &roster).unwrap();

        for (session_id, slot_id, role_id, _handle, live) in members {
            let role = repo::role::get(&conn, role_id).unwrap().unwrap();
            let mut row = repo::session::SessionRowDb::new_running((*session_id).to_owned());
            row.mission_id = Some(mission_id.to_owned());
            row.project_id = project_id.map(str::to_owned);
            row.role_id = Some((*role_id).to_owned());
            row.slot_id = Some((*slot_id).to_owned());
            row.status = if *live {
                SessionStatus::Running
            } else {
                SessionStatus::Stopped
            };
            row.started_at = Some(now);
            row.stopped_at = (!*live).then_some(now);
            row.agent_runtime = Some(role.runtime.to_string());
            row.agent_command = Some(role.command.clone());
            repo::session::insert(&conn, &row).unwrap();
        }

        if let Some(shells) = drawer_shells {
            let mut layout = MissionLayout::default();
            for shell in shells {
                layout.drawer.add((*shell).to_owned());
            }
            let node_id = ulid::Ulid::new().to_string();
            let node = NodeRow {
                id: node_id,
                parent_id: None,
                position: 0,
                node_type: NodeType::Mission,
                name: Some(format!("Mission {mission_id}")),
                ref_id: Some(mission_id.to_owned()),
                layout: Some(layout.serialize().unwrap()),
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: None,
                created_at: now.to_rfc3339(),
            };
            repo::node::upsert(&conn, &node).unwrap();
        }
        drop(conn);

        if members.iter().any(|(_, _, _, _, live)| *live) {
            crate::daemon::block_on(crate::ops::mission::mission_attach(&self.core, mission_id))
                .unwrap();
        }
        for (session_id, slot_id, role_id, handle, live) in members {
            if *live {
                let conn = self.core.db.get().unwrap();
                let role = repo::role::get(&conn, role_id).unwrap().unwrap();
                let mission = repo::mission::get(&conn, mission_id).unwrap().unwrap();
                drop(conn);
                self.core
                    .sessions
                    .spawn_for_mission_test(
                        &self.core, session_id, &mission, slot_id, &role, handle,
                    )
                    .unwrap();
            }
        }
    }

    fn insert_tab(&self, tab_id: &str, project_node_id: Option<&str>, sessions: &[&str]) {
        let layout = match sessions {
            [a] => serde_json::json!({
                "tree": {"kind": "leaf", "id": "p1", "session_id": a},
                "slots": [a],
            }),
            [a, b] => serde_json::json!({
                "tree": {
                    "kind": "split",
                    "id": "s1",
                    "orientation": "row",
                    "sizes": [50.0, 50.0],
                    "a": {"kind": "leaf", "id": "p1", "session_id": a},
                    "b": {"kind": "leaf", "id": "p2", "session_id": b}
                },
                "slots": [a, b],
            }),
            [] => serde_json::json!({
                "tree": {"kind": "leaf", "id": "p1", "session_id": null},
                "slots": [null],
            }),
            _ => panic!("test helper supports 0..=2 panes"),
        };
        let node = NodeRow {
            id: tab_id.to_owned(),
            parent_id: project_node_id.map(str::to_owned),
            position: 0,
            node_type: NodeType::Tab,
            name: Some(format!("Tab {tab_id}")),
            ref_id: None,
            layout: Some(layout.to_string()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: Utc::now().to_rfc3339(),
        };
        let conn = self.core.db.get().unwrap();
        let parsed = PaneLayout::from_node_row(&node).unwrap();
        assert_eq!(parsed.id, tab_id);
        repo::node::upsert(&conn, &node).unwrap();
    }

    fn feed_and_wait(&self, session_id: &str, bytes: &[u8]) {
        self.runtime.send_output(session_id, bytes);
        let model = self.core.sessions.terminal_model(session_id).unwrap();
        let expected = String::from_utf8_lossy(bytes);
        let needle = expected.trim();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if needle.is_empty()
                || model
                    .visible_lines()
                    .iter()
                    .any(|line| line.contains(needle))
            {
                return;
            }
            std::thread::yield_now();
        }
        panic!("timed out waiting for output {needle:?} in {session_id}");
    }
}

impl crate::session::SessionManager {
    fn spawn_for_mission_test(
        &self,
        core: &AppCore,
        session_id: &str,
        mission: &Mission,
        slot_id: &str,
        role: &Role,
        handle: &str,
    ) -> crate::error::Result<()> {
        let mut row = {
            let conn = core.db.get()?;
            repo::session::get_row(&conn, session_id)?.unwrap()
        };
        row.status = SessionStatus::Stopped;
        let conn = core.db.get()?;
        conn.execute(
            "UPDATE sessions SET status = 'stopped' WHERE id = ?1",
            [session_id],
        )?;
        drop(conn);
        let _ = (mission, slot_id, role, handle);
        let _ = session::session_restart(core, session_id, Some(40), Some(6))?;
        Ok(())
    }
}

fn operator(session_id: Option<&str>) -> SessionCaller {
    SessionCaller::Operator {
        session_id: session_id.map(str::to_owned),
    }
}

fn member_caller(mission_id: &str, handle: &str, session_id: Option<&str>) -> SessionCaller {
    SessionCaller::Mission {
        mission_id: mission_id.to_owned(),
        handle: handle.to_owned(),
        session_id: session_id.map(str::to_owned),
    }
}

#[test]
fn list_filters_alone_and_combined_with_dedup_search_and_tabs() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");
    let proj_b = fx.create_project("Beta");
    let proj_dup_1 = fx.create_project("Duplicate");
    let proj_dup_2 = fx.create_project("Duplicate");
    assert_ne!(proj_dup_1, proj_dup_2);

    let chat_live = fx.start_live_chat("role-coder", Some(&proj_a));
    let chat_dup_title = fx.start_live_chat("role-coder", Some(&proj_b));
    let chat_stopped = fx.start_live_chat("role-reviewer", Some(&proj_a));
    let shell_tab = fx.start_live_shell(Some(&proj_a));
    let drawer_shell = fx.start_live_shell(Some(&proj_a));
    let archived_chat = fx.start_live_chat("role-coder", Some(&proj_a));

    // Rename with duplicate titles and literal regex-like punctuation.
    session::session_rename(&fx.core, &chat_live, Some("Fix foo.*bar[1]".into())).unwrap();
    session::session_rename(&fx.core, &chat_dup_title, Some("Fix foo.*bar[1]".into())).unwrap();
    session::session_rename(&fx.core, &shell_tab, Some("Build Shell".into())).unwrap();
    session::session_rename(&fx.core, &drawer_shell, Some("Drawer Logs".into())).unwrap();

    // Feed text that ONLY appears in scrollback/screen, never in title/handle/runtime.
    fx.feed_and_wait(&chat_live, b"ONLY_IN_SCROLLBACK_TOKEN");

    session::session_stop(&fx.core, &chat_stopped).unwrap();
    session::session_archive_direct(&fx.core, &archived_chat).unwrap();

    // Split tab containing chat_live (p1) and shell_tab (p2).
    let tab_split = ulid::Ulid::new().to_string();
    fx.insert_tab(&tab_split, None, &[&chat_live, &shell_tab]);
    let tab_empty = ulid::Ulid::new().to_string();
    fx.insert_tab(&tab_empty, None, &[]);

    // Mission m1 in proj_a with live coder, stopped reviewer, and drawer_shell.
    let m1 = "01MISSION_ONE_000000000001";
    let m1_coder = "01MEMBER_M1_CODER_00000001";
    let m1_reviewer = "01MEMBER_M1_REV_0000000002";
    fx.seed_mission(
        m1,
        Some(&proj_a),
        false,
        &[
            (m1_coder, "slot-1", "role-coder", "coder", true),
            (m1_reviewer, "slot-2", "role-reviewer", "reviewer", false),
        ],
        Some(&[&drawer_shell]),
    );

    // Archived mission m_arch must never appear.
    let m_arch = "01MISSION_ARCH_00000000002";
    fx.seed_mission(
        m_arch,
        Some(&proj_a),
        true,
        &[(
            "01MEMBER_ARCH_000000000001",
            "slot-a",
            "role-coder",
            "coder",
            false,
        )],
        None,
    );

    // 1. --live includes live direct chats, live shells, live mission members and excludes stopped/archived.
    let live_list = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            live: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let live_ids: Vec<&str> = live_list.iter().map(|e| e.session_id.as_str()).collect();
    assert!(live_ids.contains(&chat_live.as_str()));
    assert!(live_ids.contains(&chat_dup_title.as_str()));
    assert!(live_ids.contains(&shell_tab.as_str()));
    assert!(live_ids.contains(&drawer_shell.as_str()));
    assert!(live_ids.contains(&m1_coder));
    assert!(!live_ids.contains(&chat_stopped.as_str()));
    assert!(!live_ids.contains(&m1_reviewer));
    assert!(!live_ids.contains(&archived_chat.as_str()));
    assert!(!live_ids.contains(&"01MEMBER_ARCH_000000000001"));
    // Deduplicated by session_id.
    let unique: std::collections::HashSet<&str> = live_ids.iter().copied().collect();
    assert_eq!(unique.len(), live_ids.len());

    // Check exact associations: split tab leaves, hidden mission member, drawer shell.
    let live_chat_entry = live_list
        .iter()
        .find(|e| e.session_id == chat_live)
        .unwrap();
    assert_eq!(live_chat_entry.kind, SessionKind::Chat);
    assert_eq!(live_chat_entry.tab_id.as_deref(), Some(tab_split.as_str()));
    assert_eq!(live_chat_entry.pane_id.as_deref(), Some("p1"));
    assert_eq!(live_chat_entry.mission_id, None);
    assert_eq!(live_chat_entry.handle, None);

    let shell_entry = live_list
        .iter()
        .find(|e| e.session_id == shell_tab)
        .unwrap();
    assert_eq!(shell_entry.kind, SessionKind::Shell);
    assert_eq!(shell_entry.tab_id.as_deref(), Some(tab_split.as_str()));
    assert_eq!(shell_entry.pane_id.as_deref(), Some("p2"));

    let member_entry = live_list.iter().find(|e| e.session_id == m1_coder).unwrap();
    assert_eq!(member_entry.kind, SessionKind::Member);
    assert_eq!(member_entry.tab_id, None);
    assert_eq!(member_entry.pane_id, None);
    assert_eq!(member_entry.mission_id.as_deref(), Some(m1));
    assert_eq!(member_entry.handle.as_deref(), Some("coder"));

    let drawer_entry = live_list
        .iter()
        .find(|e| e.session_id == drawer_shell)
        .unwrap();
    assert_eq!(drawer_entry.kind, SessionKind::Shell);
    assert_eq!(drawer_entry.mission_id.as_deref(), Some(m1));
    assert_eq!(drawer_entry.handle, None);
    assert_eq!(drawer_entry.tab_id, None);
    assert_eq!(drawer_entry.pane_id, None);

    // 2. Without --live, stopped sessions appear.
    let by_mission = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            mission: Some("01MISSION_ONE".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let m_ids: Vec<&str> = by_mission.iter().map(|e| e.session_id.as_str()).collect();
    assert!(m_ids.contains(&m1_coder));
    assert!(m_ids.contains(&m1_reviewer));
    assert!(m_ids.contains(&drawer_shell.as_str()));
    assert_eq!(m_ids.len(), 3);

    // 3. --project by name and ID, ambiguous and missing project errors.
    let by_project_name = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            project: Some("Beta".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(by_project_name.len(), 1);
    assert_eq!(by_project_name[0].session_id, chat_dup_title);

    let by_project_id = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            project: Some(proj_b.clone()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(by_project_id.len(), 1);

    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(None),
            SessionListFilter {
                project: Some("Duplicate".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("ambiguous project name")
    ));
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(None),
            SessionListFilter {
                project: Some("Missing".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("project not found")
    ));

    // 4. --tab by ID, empty tab succeeds with empty list, missing tab is Usage.
    let by_tab = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            tab: Some(tab_split.clone()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(by_tab.len(), 2);

    let by_empty_tab = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            tab: Some(tab_empty.clone()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(by_empty_tab.is_empty());

    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(None),
            SessionListFilter {
                tab: Some("no-such-tab".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(_))
    ));

    // 5. --tab here resolves single containing tab for direct chat, refuses shell/missing/duplicate/mission.
    let here_ok = session_list_scoped(
        &fx.core,
        operator(Some(&chat_live)),
        SessionListFilter {
            tab: Some("here".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(here_ok.len(), 2);

    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(None),
            SessionListFilter {
                tab: Some("here".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(_))
    ));
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(Some(&chat_dup_title)),
            SessionListFilter {
                tab: Some("here".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(_))
    ));
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            member_caller(m1, "coder", Some(m1_coder)),
            SessionListFilter {
                tab: Some("here".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(_))
    ));

    // Duplicate saved tabs containing the same caller session fail closed on --tab here.
    let tab_dup = ulid::Ulid::new().to_string();
    fx.insert_tab(&tab_dup, None, &[&chat_live]);
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(Some(&chat_live)),
            SessionListFilter {
                tab: Some("here".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("multiple saved tabs")
    ));

    // 6. --search: mixed case, literal punctuation, duplicate titles both returned, never reads scrollback.
    let punct_matches = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            search: Some("FOO.*BAR[1]".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(punct_matches.len(), 2);

    let scrollback_matches = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            search: Some("ONLY_IN_SCROLLBACK_TOKEN".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(scrollback_matches.is_empty());

    // Combined AND filters: --live --project Alpha --mission 01MISSION --search coder.
    let combined = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            live: true,
            project: Some("Alpha".into()),
            mission: Some("01MISSION_ONE".into()),
            search: Some("CODER".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].session_id, m1_coder);

    // Move chat_dup_title from proj_b to proj_a and verify project_id updates while ID stays stable.
    {
        let conn = fx.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET project_id = ?2 WHERE id = ?1",
            rusqlite::params![chat_dup_title, proj_a],
        )
        .unwrap();
    }
    let moved = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            project: Some("Beta".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(moved.is_empty());
}

#[test]
fn caller_isolation_and_missing_or_stale_drawer_associations() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");
    let proj_b = fx.create_project("SecretProj");

    let direct_chat = fx.start_live_chat("role-coder", Some(&proj_b));
    let unrelated_shell = fx.start_live_shell(Some(&proj_b));
    let m1_drawer = fx.start_live_shell(Some(&proj_a));
    let m1_non_shell_in_drawer = fx.start_live_chat("role-coder", Some(&proj_a));
    let m1_archived_drawer = fx.start_live_shell(Some(&proj_a));
    {
        let conn = fx.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET status = 'stopped', archived_at = ?2 WHERE id = ?1",
            rusqlite::params![m1_archived_drawer, Utc::now().to_rfc3339()],
        )
        .unwrap();
    }

    let tab_b = ulid::Ulid::new().to_string();
    fx.insert_tab(&tab_b, None, &[&direct_chat]);

    let m1 = "01MISSION_ISO_A_0000000001";
    let m1_coder = "01MEM_ISO_A_CODER_00000001";
    let m1_rev = "01MEM_ISO_A_REV_0000000002";
    // Include valid drawer shell, stale nonexistent ID, archived shell, and non-shell chat in layout.
    fx.seed_mission(
        m1,
        Some(&proj_a),
        false,
        &[
            (m1_coder, "slot-a1", "role-coder", "coder", true),
            (m1_rev, "slot-a2", "role-reviewer", "reviewer", true),
        ],
        Some(&[
            &m1_drawer,
            "01STALE_MISSING_SHELL_0001",
            &m1_archived_drawer,
            &m1_non_shell_in_drawer,
        ]),
    );

    // Mission m2 has NO mission node (missing layout) -> zero drawer shells, never widens access.
    let m2 = "01MISSION_ISO_B_0000000002";
    let m2_coder = "01MEM_ISO_B_CODER_00000001";
    fx.seed_mission(
        m2,
        Some(&proj_b),
        false,
        &[(m2_coder, "slot-b1", "role-coder", "coder", true)],
        None,
    );

    // From m1 coder: sees ONLY m1 members and valid m1_drawer.
    let m1_caller = member_caller(m1, "coder", Some(m1_coder));
    let visible = session_list_scoped(
        &fx.core,
        m1_caller.clone(),
        SessionListFilter {
            live: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let visible_ids: Vec<&str> = visible.iter().map(|e| e.session_id.as_str()).collect();
    assert_eq!(visible_ids.len(), 3);
    assert!(visible_ids.contains(&m1_coder));
    assert!(visible_ids.contains(&m1_rev));
    assert!(visible_ids.contains(&m1_drawer.as_str()));
    assert!(!visible_ids.contains(&m1_non_shell_in_drawer.as_str()));
    assert!(!visible_ids.contains(&direct_chat.as_str()));
    assert!(!visible_ids.contains(&unrelated_shell.as_str()));
    assert!(!visible_ids.contains(&m2_coder));

    // Mission member asking for another mission, another project, or any saved tab gets not-found without leakage.
    for filter in [
        SessionListFilter {
            mission: Some(m2.into()),
            ..Default::default()
        },
        SessionListFilter {
            project: Some("SecretProj".into()),
            ..Default::default()
        },
        SessionListFilter {
            tab: Some(tab_b.clone()),
            ..Default::default()
        },
    ] {
        let err = session_list_scoped(&fx.core, m1_caller.clone(), filter)
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(err, SessionOpError::Usage(ref msg) if msg.contains("not found")),
            "{err:?}"
        );
    }

    // Own project works for m1 caller.
    let own_proj = session_list_scoped(
        &fx.core,
        m1_caller.clone(),
        SessionListFilter {
            project: Some("Alpha".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(own_proj.len(), 3);

    // Mission member resolving out-of-scope targets gets not-found without leaking IDs or contents.
    for forbidden in [
        &direct_chat,
        &unrelated_shell,
        &m1_non_shell_in_drawer,
        &m2_coder.to_owned(),
    ] {
        let err = session_resolve_live(&fx.core, m1_caller.clone(), forbidden)
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(err, SessionOpError::Usage(ref msg) if msg.contains("not found")),
            "{err:?}"
        );
    }

    // Mission member CAN resolve and capture its own mission's member and drawer shell.
    fx.feed_and_wait(m1_rev, b"REVIEWER_OUTPUT_OK");
    fx.feed_and_wait(&m1_drawer, b"DRAWER_OUTPUT_OK");
    for allowed in [m1_rev, m1_drawer.as_str()] {
        let target = session_resolve_live(&fx.core, m1_caller.clone(), allowed)
            .unwrap()
            .unwrap();
        let cap = session_capture(
            &fx.core,
            SessionCaptureArgs {
                caller: m1_caller.clone(),
                session_id: target.session_id,
                started_at: target.started_at,
                history: 0,
                lines: None,
                format: SessionCaptureFormat::Plain,
                trim: true,
                unwrap: false,
            },
        )
        .unwrap()
        .unwrap();
        assert!(!cap.content.is_empty());
    }

    // m2 with missing mission node sees ONLY m2_coder (never widens to unrelated shells).
    let m2_visible = session_list_scoped(
        &fx.core,
        member_caller(m2, "coder", Some(m2_coder)),
        SessionListFilter {
            live: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(m2_visible.len(), 1);
    assert_eq!(m2_visible[0].session_id, m2_coder);

    // Invalid mission caller (unknown handle or mismatched session) is refused.
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            member_caller(m1, "removed", None),
            SessionListFilter {
                live: true,
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Refused(_))
    ));
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            member_caller(m1, "coder", Some(m2_coder)),
            SessionListFilter {
                live: true,
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Refused(_))
    ));
}

#[test]
fn target_resolution_enforces_blank_remote_exact_prefix_live_and_archived() {
    let fx = Fixture::new();
    let live_a = fx.start_live_chat("role-coder", None);
    let live_b = fx.start_live_chat("role-coder", None);
    let stopped = fx.start_live_chat("role-coder", None);
    let archived = fx.start_live_chat("role-coder", None);
    session::session_stop(&fx.core, &stopped).unwrap();
    session::session_archive_direct(&fx.core, &archived).unwrap();

    // Blank / whitespace references rejected with Usage.
    for bad in ["", "   ", "\t\n"] {
        assert!(matches!(
            session_resolve_live(&fx.core, operator(None), bad).unwrap(),
            Err(SessionOpError::Usage(_))
        ));
    }
    // Remote addresses rejected with Usage.
    assert!(matches!(
        session_resolve_live(&fx.core, operator(None), "remote:host-1:01ABC").unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("remote")
    ));

    // Exact match resolves with persisted started_at.
    let resolved = session_resolve_live(&fx.core, operator(None), &live_a)
        .unwrap()
        .unwrap();
    assert_eq!(resolved.session_id, live_a);

    // Ambiguous common prefix across live sessions fails with Usage.
    // All ULIDs generated in the same millisecond share at least their first 4 characters.
    let shared_prefix = &live_a[..4];
    assert!(live_b.starts_with(shared_prefix));
    assert!(matches!(
        session_resolve_live(&fx.core, operator(None), shared_prefix).unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("ambiguous")
    ));

    // Stopped and archived targets are rejected with Usage.
    assert!(matches!(
        session_resolve_live(&fx.core, operator(None), &stopped).unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("not live")
    ));
    assert!(matches!(
        session_resolve_live(&fx.core, operator(None), &archived).unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("archived")
    ));

    // Capture never re-resolves a prefix.
    assert!(matches!(
        session_capture(
            &fx.core,
            SessionCaptureArgs {
                caller: operator(None),
                session_id: live_a[..8].to_owned(),
                started_at: resolved.started_at,
                history: 0,
                lines: None,
                format: SessionCaptureFormat::Plain,
                trim: false,
                unwrap: false,
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(msg)) if msg.contains("not found")
    ));
}

#[test]
fn capture_discards_stale_result_when_session_stops_and_resumes_mid_read() {
    let fx = Fixture::new();
    let chat = fx.start_live_chat("role-coder", None);
    fx.feed_and_wait(&chat, b"OLD_GENERATION");

    let target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();

    // Stop and resume the session between the actor read and the post-read generation check.
    let err = session_capture_inner(
        &fx.core,
        SessionCaptureArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            history: 0,
            lines: None,
            format: SessionCaptureFormat::Plain,
            trim: true,
            unwrap: false,
        },
        CAPTURE_MAX_BYTES,
        runner_core::protocol::wire::MAX_FRAME,
        || {
            session::session_stop(&fx.core, &chat).unwrap();
            session::session_resume(&fx.core, &chat, Some(40), Some(6), false).unwrap();
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(err, SessionOpError::Refused(ref msg) if msg.contains("stopped or restarted")),
        "expected stale capture refusal, got {err:?}"
    );

    // Resolving again picks up the new generation's started_at and succeeds.
    let fresh = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();
    assert_ne!(fresh.started_at, target.started_at);
    let ok = session_capture(
        &fx.core,
        SessionCaptureArgs {
            caller: operator(None),
            session_id: fresh.session_id,
            started_at: fresh.started_at,
            history: 0,
            lines: None,
            format: SessionCaptureFormat::Plain,
            trim: true,
            unwrap: false,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(ok.session_id, chat);
}

#[test]
fn concurrent_capture_and_stop_resume_never_panics_or_returns_stale_generation() {
    let fx = Fixture::new();
    let chat = fx.start_live_chat("role-coder", None);
    fx.feed_and_wait(&chat, b"GEN_ONE_DATA");

    let target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let core_restart = fx.core.clone();
    let chat_restart = chat.clone();
    let b_restart = Arc::clone(&barrier);
    let restarter = std::thread::spawn(move || {
        b_restart.wait();
        session::session_stop(&core_restart, &chat_restart).unwrap();
        session::session_resume(&core_restart, &chat_restart, Some(40), Some(6), false).unwrap();
    });

    barrier.wait();
    let result = session_capture(
        &fx.core,
        SessionCaptureArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            history: 0,
            lines: None,
            format: SessionCaptureFormat::Plain,
            trim: true,
            unwrap: false,
        },
    )
    .unwrap();
    restarter.join().unwrap();

    // Either capture finished cleanly before stop, OR it saw the stop/resume and failed cleanly.
    match result {
        Ok(out) => assert_eq!(out.session_id, chat),
        Err(SessionOpError::Refused(_)) => {}
        Err(other) => panic!("unexpected error: {other:?}"),
    }

    // After restart settles, the old started_at is always refused.
    let stale = session_capture(
        &fx.core,
        SessionCaptureArgs {
            caller: operator(None),
            session_id: target.session_id,
            started_at: target.started_at,
            history: 0,
            lines: None,
            format: SessionCaptureFormat::Plain,
            trim: true,
            unwrap: false,
        },
    )
    .unwrap();
    assert!(matches!(stale, Err(SessionOpError::Refused(_))));
}

#[tokio::test]
async fn oversized_capture_over_socket_is_rejected_and_leaves_daemon_usable() {
    let fx = Fixture::new();
    let chat = fx.start_live_chat("role-coder", None);
    let model = fx.core.sessions.terminal_model(&chat).unwrap();
    model.configure(5_000, runner_terminal::CursorShape::Block);
    model.resize(200, 50);

    // Push enough styled rows so HTML capture exceeds CAPTURE_MAX_BYTES (8 MiB),
    // while plain capture of the bottom grid stays small.
    let mut chunk = String::new();
    for row in 0..1_600 {
        // Alternate SGR colors on each char so HTML emits verbose spans per cell (> 10 MiB total).
        for col in 0..140 {
            let color = 31 + (col % 6);
            chunk.push_str(&format!("\x1b[{color}mX"));
        }
        chunk.push_str(&format!("\x1b[0m {row:04}\r\n"));
    }
    model.feed_output(1, chunk.as_bytes());
    model.feed_output(2, b"SMALL_TAIL_MARKER");

    #[cfg(unix)]
    let endpoint = runner_core::app_paths::IpcEndpoint(fx._temp.path().join("pane-io.sock"));
    #[cfg(windows)]
    let endpoint = runner_core::app_paths::IpcEndpoint(
        format!(r"\\.\pipe\runner-pane-io-test-{}", uuid::Uuid::new_v4()).into(),
    );
    let mut listener = crate::ipc::IpcListener::bind(&endpoint).unwrap();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let server_core = fx.core.clone();
    let server = tokio::spawn(async move {
        let mut id = 0u64;
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                stream = listener.accept() => {
                    let Ok(stream) = stream else { break };
                    id += 1;
                    let core = server_core.clone();
                    let stop = stop.clone();
                    tokio::spawn(async move {
                        let _ = crate::daemon::server::remote_test_connection(stream, core, id, stop).await;
                    });
                }
            }
        }
    });

    let connect_ep = endpoint.clone();
    let client = tokio::task::spawn_blocking(move || {
        runner_core::protocol::socket::SocketTransport::connect_with_timeout(
            &connect_ep,
            wire::Hello {
                exe_sha256: String::new(),
                client: "pane-io-test".into(),
            },
            Duration::from_secs(10),
        )
        .unwrap()
        .client()
    })
    .await
    .unwrap();

    let c = client.clone();
    let chat_id = chat.clone();
    let (oversized_err, follow_up_capture, follow_up_list) =
        tokio::task::spawn_blocking(move || {
            let target = c
                .session_resolve_live(operator(None), &chat_id)
                .unwrap()
                .unwrap();
            let oversized = c
                .session_capture(SessionCaptureArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    history: 5_000,
                    lines: None,
                    format: SessionCaptureFormat::Html,
                    trim: false,
                    unwrap: false,
                })
                .unwrap()
                .unwrap_err();
            let small = c
                .session_capture(SessionCaptureArgs {
                    caller: operator(None),
                    session_id: target.session_id,
                    started_at: target.started_at,
                    history: 0,
                    lines: Some(5),
                    format: SessionCaptureFormat::Plain,
                    trim: true,
                    unwrap: false,
                })
                .unwrap()
                .unwrap();
            let list = c
                .session_list_scoped(
                    operator(None),
                    SessionListFilter {
                        live: true,
                        ..Default::default()
                    },
                )
                .unwrap()
                .unwrap();
            (oversized, small, list)
        })
        .await
        .unwrap();

    assert!(
        matches!(oversized_err, SessionOpError::Refused(ref msg) if msg.contains("too large") && msg.contains("--history")),
        "expected oversize rejection with guidance, got {oversized_err:?}"
    );
    assert!(follow_up_capture.content.contains("SMALL_TAIL_MARKER"));
    assert!(follow_up_list.iter().any(|e| e.session_id == chat));

    cancel.cancel();
    let _ = server.await;
}

#[test]
fn wire_size_probe_matches_real_response_frame_length() {
    let output = SessionCaptureOutput {
        session_id: "01S00000000000000000000001".into(),
        screen: SessionCaptureScreen::Primary,
        cols: 80,
        rows: 24,
        history_rows: 2,
        format: SessionCaptureFormat::Vt,
        content: "\x1b[31mhello \"world\"\nline 2\x1b[0m".into(),
    };
    let real_frame = wire::Frame::json(
        wire::RESPONSE,
        &wire::Reply {
            id: u64::MAX,
            response: Response::session_capture(Ok(Ok(output.clone()))),
        },
    )
    .unwrap();
    let exact_len = real_frame.payload.len() + 1;
    assert!(check_capture_wire_size(&output, exact_len).is_ok());
    assert!(matches!(
        check_capture_wire_size(&output, exact_len - 1),
        Err(SessionOpError::Refused(msg)) if msg.contains("protocol frame limit")
    ));
}

#[test]
fn scoped_session_entry_serializes_exact_ten_fields_with_nulls() {
    let entry = ScopedSessionEntry {
        session_id: "01S1".into(),
        status: SessionStatus::Running,
        kind: SessionKind::Member,
        title: None,
        runtime: "codex".into(),
        project_id: None,
        tab_id: None,
        pane_id: None,
        mission_id: Some("01M1".into()),
        handle: Some("reviewer".into()),
    };
    let val = serde_json::to_value(&entry).unwrap();
    assert_eq!(
        val,
        serde_json::json!({
            "session_id": "01S1",
            "status": "running",
            "kind": "member",
            "title": null,
            "runtime": "codex",
            "project_id": null,
            "tab_id": null,
            "pane_id": null,
            "mission_id": "01M1",
            "handle": "reviewer"
        })
    );
}

#[test]
fn stale_live_drawer_shell_conflicts_fail_closed_for_mission_but_stay_accessible_to_operator() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");
    let proj_b = fx.create_project("Beta");

    // Live shell in a saved direct tab (same project) left in m1's stale drawer.
    let tab_shell = fx.start_live_shell(Some(&proj_a));
    let saved_tab = ulid::Ulid::new().to_string();
    fx.insert_tab(&saved_tab, None, &[&tab_shell]);

    // Live shell moved to another project (no tab) left in m1's stale drawer.
    let moved_shell = fx.start_live_shell(Some(&proj_b));

    fx.feed_and_wait(&tab_shell, b"TAB_SHELL_SECRET");
    fx.feed_and_wait(&moved_shell, b"MOVED_SHELL_SECRET");

    let m1 = "01MISSION_STALE_DRW_000001";
    let m1_coder = "01MEM_STALE_CODER_00000001";
    fx.seed_mission(
        m1,
        Some(&proj_a),
        false,
        &[(m1_coder, "slot-s1", "role-coder", "coder", true)],
        Some(&[&tab_shell, &moved_shell]),
    );

    // Operator retains full access to both live shells, and neither is attributed to m1.
    let op_list = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            live: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let tab_entry = op_list.iter().find(|e| e.session_id == tab_shell).unwrap();
    assert_eq!(tab_entry.mission_id, None);
    assert_eq!(tab_entry.tab_id.as_deref(), Some(saved_tab.as_str()));

    let moved_entry = op_list
        .iter()
        .find(|e| e.session_id == moved_shell)
        .unwrap();
    assert_eq!(moved_entry.mission_id, None);
    assert_eq!(moved_entry.project_id.as_deref(), Some(proj_b.as_str()));

    let tab_target = session_resolve_live(&fx.core, operator(None), &tab_shell)
        .unwrap()
        .unwrap();
    let moved_target = session_resolve_live(&fx.core, operator(None), &moved_shell)
        .unwrap()
        .unwrap();

    for (target, expected) in [
        (&tab_target, "TAB_SHELL_SECRET"),
        (&moved_target, "MOVED_SHELL_SECRET"),
    ] {
        let cap = session_capture(
            &fx.core,
            SessionCaptureArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                history: 0,
                lines: None,
                format: SessionCaptureFormat::Plain,
                trim: true,
                unwrap: false,
            },
        )
        .unwrap()
        .unwrap();
        assert!(cap.content.contains(expected));
    }

    // Mission caller cannot list, resolve, or capture either stale live shell — even with known ID + started_at.
    let m1_caller = member_caller(m1, "coder", Some(m1_coder));
    let m1_list = session_list_scoped(
        &fx.core,
        m1_caller.clone(),
        SessionListFilter {
            live: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let m1_ids: Vec<&str> = m1_list.iter().map(|e| e.session_id.as_str()).collect();
    assert_eq!(m1_ids, vec![m1_coder]);

    for target in [&tab_target, &moved_target] {
        let res_err = session_resolve_live(&fx.core, m1_caller.clone(), &target.session_id)
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(res_err, SessionOpError::Usage(ref msg) if msg.contains("not found")),
            "{res_err:?}"
        );

        let cap_err = session_capture(
            &fx.core,
            SessionCaptureArgs {
                caller: m1_caller.clone(),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                history: 0,
                lines: None,
                format: SessionCaptureFormat::Plain,
                trim: true,
                unwrap: false,
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(cap_err, SessionOpError::Usage(ref msg) if msg.contains("not found")),
            "{cap_err:?}"
        );
    }
}

#[test]
fn read_only_ops_never_overwrite_missing_or_corrupt_roster_and_direct_capture_still_works() {
    let fx = Fixture::new();
    let direct_chat = fx.start_live_chat("role-coder", None);
    fx.feed_and_wait(&direct_chat, b"DIRECT_CHAT_OK");

    let now = Utc::now();
    // Seed a crew + slot so the legacy repair path in ops::mission::roster::load would overwrite roster.json if called.
    {
        let conn = fx.core.db.get().unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('crew-ro', 'CrewRO', ?1, ?1)",
            [now.to_rfc3339()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO slots (id, crew_id, role_id, slot_handle, position, lead, added_at) VALUES ('slot-ro', 'crew-ro', 'role-coder', 'coder', 0, 0, ?1)",
            [now.to_rfc3339()],
        )
        .unwrap();
        // Crew-backed mission with corrupt roster.json.
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: "01MISSION_CORRUPT_00000001".into(),
                crew_id: Some("crew-ro".into()),
                project_id: None,
                title: "Corrupt roster".into(),
                status: MissionStatus::Running,
                goal_override: None,
                cwd: None,
                started_at: now,
                stopped_at: None,
                pinned_at: None,
                archived_at: None,
                linked_session_id: None,
                report_to_chat: false,
            },
        )
        .unwrap();
        let mut corrupt_member =
            repo::session::SessionRowDb::new_running("01MEM_CORRUPT_000000000001".into());
        corrupt_member.mission_id = Some("01MISSION_CORRUPT_00000001".into());
        corrupt_member.role_id = Some("role-coder".into());
        corrupt_member.slot_id = Some("slot-ro".into());
        corrupt_member.started_at = Some(now);
        corrupt_member.agent_runtime = Some("codex".into());
        repo::session::insert(&conn, &corrupt_member).unwrap();

        // Crewless mission with missing roster.json.
        repo::mission::insert(
            &conn,
            &repo::mission::MissionRow {
                id: "01MISSION_MISSING_00000002".into(),
                crew_id: None,
                project_id: None,
                title: "Missing roster".into(),
                status: MissionStatus::Running,
                goal_override: None,
                cwd: None,
                started_at: now,
                stopped_at: None,
                pinned_at: None,
                archived_at: None,
                linked_session_id: None,
                report_to_chat: false,
            },
        )
        .unwrap();
        let mut missing_member =
            repo::session::SessionRowDb::new_running("01MEM_MISSING_000000000002".into());
        missing_member.mission_id = Some("01MISSION_MISSING_00000002".into());
        missing_member.role_id = Some("role-coder".into());
        missing_member.slot_id = Some("slot-missing".into());
        missing_member.started_at = Some(now);
        missing_member.agent_runtime = Some("codex".into());
        repo::session::insert(&conn, &missing_member).unwrap();
    }

    let corrupt_dir = event_log::mission_dir(
        &fx.core.app_data_dir,
        Some("crew-ro"),
        "01MISSION_CORRUPT_00000001",
    );
    std::fs::create_dir_all(&corrupt_dir).unwrap();
    let corrupt_path = corrupt_dir.join("roster.json");
    let corrupt_bytes = b"{broken json";
    std::fs::write(&corrupt_path, corrupt_bytes).unwrap();

    let missing_dir =
        event_log::mission_dir(&fx.core.app_data_dir, None, "01MISSION_MISSING_00000002");
    let missing_path = missing_dir.join("roster.json");
    assert!(!missing_path.exists());

    // Operator listing and unrelated direct capture succeed and skip unverifiable mission rows.
    let listed = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            live: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let ids: Vec<&str> = listed.iter().map(|e| e.session_id.as_str()).collect();
    assert_eq!(ids, vec![direct_chat.as_str()]);

    let target = session_resolve_live(&fx.core, operator(None), &direct_chat)
        .unwrap()
        .unwrap();
    let cap = session_capture(
        &fx.core,
        SessionCaptureArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            history: 0,
            lines: None,
            format: SessionCaptureFormat::Plain,
            trim: true,
            unwrap: false,
        },
    )
    .unwrap()
    .unwrap();
    assert!(cap.content.contains("DIRECT_CHAT_OK"));

    // Callers claiming either broken mission are refused on list, resolve, and capture.
    for broken_mission in ["01MISSION_CORRUPT_00000001", "01MISSION_MISSING_00000002"] {
        let caller = member_caller(broken_mission, "coder", None);
        assert!(matches!(
            session_list_scoped(
                &fx.core,
                caller.clone(),
                SessionListFilter {
                    live: true,
                    ..Default::default()
                }
            )
            .unwrap(),
            Err(SessionOpError::Refused(_))
        ));
        assert!(matches!(
            session_resolve_live(&fx.core, caller.clone(), &direct_chat).unwrap(),
            Err(SessionOpError::Refused(_))
        ));
        assert!(matches!(
            session_capture(
                &fx.core,
                SessionCaptureArgs {
                    caller,
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    history: 0,
                    lines: None,
                    format: SessionCaptureFormat::Plain,
                    trim: true,
                    unwrap: false,
                }
            )
            .unwrap(),
            Err(SessionOpError::Refused(_))
        ));
    }

    // Both sidecar paths remain completely untouched on disk.
    assert_eq!(std::fs::read(&corrupt_path).unwrap(), corrupt_bytes);
    assert!(!missing_path.exists());
}
