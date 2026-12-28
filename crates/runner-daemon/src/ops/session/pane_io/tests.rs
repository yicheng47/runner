use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use crate::model::{Mission, MissionStatus, Role, SessionStatus};
use chrono::Utc;
use runner_core::event_log;
use runner_core::mission_roster::{MissionRoster, RosterSlot};
use runner_core::pane_layout::{MissionLayout, PaneLayout};
use runner_core::protocol::node::{NodeRow, NodeType};
use runner_core::protocol::session::{
    ScopedSessionEntry, ScopedSessionStartArgs, ScopedSessionStartTarget, SessionCaller,
    SessionCaptureArgs, SessionCaptureFormat, SessionCaptureOutput, SessionCaptureScreen,
    SessionKind, SessionListFilter, SessionOpError, SessionRawBytes, SessionSendArgs,
    SessionSendKeyArgs, SessionSendPayload, SessionWriteOutcome, CAPTURE_MAX_BYTES,
    INPUT_MAX_BYTES,
};
use runner_core::protocol::{wire, Response};
use tokio_util::sync::CancellationToken;

use crate::ops::project::ProjectScope;
use crate::ops::session::{self, DirectLaunch};
use crate::session::runtime::{
    BoundInput, OutputStream, RuntimeError, RuntimeOutput, RuntimeResult, RuntimeSession,
    SessionRuntime, SessionStatus as RuntimeSessionStatus, SpawnSpec,
};
use crate::{repo, AppCore};

use super::{
    check_capture_wire_size, ensure_single_pane_tab_for_direct_session_with_hook,
    mission_link_scoped, session_archive_scoped, session_capture, session_capture_inner,
    session_fork_scoped, session_list_scoped, session_pin_scoped, session_rename_scoped,
    session_resolve_live, session_restart_scoped, session_resume_scoped, session_send,
    session_send_inner, session_send_key, session_send_key_inner, session_send_with_hooks,
    session_show_scoped, session_start_scoped, session_start_scoped_with_hook, session_stop_scoped,
    session_stop_scoped_with_hook, session_unarchive_scoped,
};

type WriteGate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

#[derive(Default)]
struct ControlledRuntime {
    outputs: Mutex<HashMap<String, std::sync::mpsc::Sender<RuntimeOutput>>>,
    writes: Arc<Mutex<HashMap<String, Vec<Vec<u8>>>>>,
    write_gates: Arc<Mutex<HashMap<String, VecDeque<WriteGate>>>>,
    write_errors: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
}

impl ControlledRuntime {
    fn send_output(&self, session_id: &str, bytes: &[u8]) {
        let guard = self.outputs.lock().unwrap();
        let tx = guard.get(session_id).expect("live session output sender");
        tx.send(RuntimeOutput::Stream(bytes.to_vec())).unwrap();
    }

    fn send_runtime_output(&self, session_id: &str, output: RuntimeOutput) {
        let guard = self.outputs.lock().unwrap();
        let tx = guard.get(session_id).expect("live session output sender");
        tx.send(output).unwrap();
    }

    fn send_agent_event_sync(
        &self,
        session_id: &str,
        event: crate::session::state::agent::AgentEvent,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.send_runtime_output(
            session_id,
            RuntimeOutput::AgentEvent {
                event,
                feedback: Some(tx),
            },
        );
        rx.recv_timeout(Duration::from_secs(5))
            .expect("forwarder processed agent event");
    }

    fn take_writes(&self, session_id: &str) -> Vec<Vec<u8>> {
        self.writes
            .lock()
            .unwrap()
            .remove(session_id)
            .unwrap_or_default()
    }

    fn block_next_write(
        &self,
        session_id: &str,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        self.write_gates
            .lock()
            .unwrap()
            .entry(session_id.to_owned())
            .or_default()
            .push_back((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    fn fail_next_write(&self, session_id: &str, message: &str) {
        self.write_errors
            .lock()
            .unwrap()
            .entry(session_id.to_owned())
            .or_default()
            .push_back(message.to_owned());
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

    fn send_bytes(&self, session: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
        self.writes
            .lock()
            .unwrap()
            .entry(session.session_id.clone())
            .or_default()
            .push(bytes.to_vec());
        Ok(())
    }

    fn send_key(&self, session: &RuntimeSession, key: &str) -> RuntimeResult<()> {
        let bytes = if key == "Enter" {
            b"\r".to_vec()
        } else {
            key.as_bytes().to_vec()
        };
        self.send_bytes(session, &bytes)
    }

    fn bind_input(&self, session: &RuntimeSession) -> Option<BoundInput> {
        let session_id = session.session_id.clone();
        let writes = Arc::clone(&self.writes);
        let gates = Arc::clone(&self.write_gates);
        let errors = Arc::clone(&self.write_errors);
        Some(Box::new(move |bytes: &[u8]| {
            let gate = gates
                .lock()
                .unwrap()
                .get_mut(&session_id)
                .and_then(VecDeque::pop_front);
            if let Some((entered_tx, release_rx)) = gate {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            }
            let err = errors
                .lock()
                .unwrap()
                .get_mut(&session_id)
                .and_then(VecDeque::pop_front);
            if let Some(msg) = err {
                return Err(RuntimeError::Msg(msg));
            }
            writes
                .lock()
                .unwrap()
                .entry(session_id.clone())
                .or_default()
                .push(bytes.to_vec());
            Ok(())
        }))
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
        // Spawn via `SessionManager::restart` directly so test seeding does not append
        // `slot_restarted` bus notices that trigger router deliveries to sibling members.
        let _ = core.sessions.restart(
            session_id,
            Some(40),
            Some(6),
            &core.app_data_dir,
            core.db.clone(),
            Arc::new(core.session_events()),
        )?;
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

fn unique_prefix(target: &str, others: &[&str]) -> String {
    for len in 1..target.len() {
        let candidate = &target[..len];
        if others
            .iter()
            .all(|other| *other == target || !other.starts_with(candidate))
        {
            return candidate.to_owned();
        }
    }
    panic!("cannot derive strict unique prefix for {target:?} against {others:?}");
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

    // 5. --tab here resolves single containing tab for direct chat, refuses shell/prefix/missing/duplicate/mission.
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

    // Split shell sharing the same tab must be refused on --tab here.
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(Some(&shell_tab)),
            SessionListFilter {
                tab: Some("here".into()),
                ..Default::default()
            }
        )
        .unwrap(),
        Err(SessionOpError::Usage(_))
    ));

    // Unique prefix of the direct chat must be refused on --tab here (exact ID only).
    let chat_live_prefix = unique_prefix(
        &chat_live,
        &[
            &chat_dup_title,
            &chat_stopped,
            &shell_tab,
            &drawer_shell,
            m1_coder,
        ],
    );
    assert!(matches!(
        session_list_scoped(
            &fx.core,
            operator(Some(&chat_live_prefix)),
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
fn scoped_session_entry_serializes_exact_fourteen_fields_with_nulls() {
    let entry = ScopedSessionEntry {
        session_id: "01S1".into(),
        status: SessionStatus::Running,
        activity: Some(runner_core::protocol::Activity::Idle),
        kind: SessionKind::Member,
        title: None,
        runtime: "codex".into(),
        role_handle: Some("reviewer".into()),
        cwd: Some("/tmp/repo".into()),
        project_id: None,
        tab_id: None,
        pane_id: None,
        mission_id: Some("01M1".into()),
        handle: Some("reviewer".into()),
        pinned: false,
    };
    let val = serde_json::to_value(&entry).unwrap();
    assert_eq!(
        val,
        serde_json::json!({
            "session_id": "01S1",
            "status": "running",
            "activity": "idle",
            "kind": "member",
            "title": null,
            "runtime": "codex",
            "role_handle": "reviewer",
            "cwd": "/tmp/repo",
            "project_id": null,
            "tab_id": null,
            "pane_id": null,
            "mission_id": "01M1",
            "handle": "reviewer",
            "pinned": false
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

impl Fixture {
    fn make_agent_idle(&self, session_id: &str) {
        self.runtime.send_agent_event_sync(
            session_id,
            crate::session::state::agent::AgentEvent::ProgramTurnFinished,
        );
        self.runtime
            .send_agent_event_sync(session_id, crate::session::state::agent::AgentEvent::Ready);
    }

    fn make_agent_working(&self, session_id: &str) {
        self.runtime.send_agent_event_sync(
            session_id,
            crate::session::state::agent::AgentEvent::TurnStarted,
        );
    }

    fn wait_for_mode(
        &self,
        session_id: &str,
        flag: runner_terminal::TerminalModeFlags,
        expected: bool,
    ) {
        let model = self.core.sessions.terminal_model(session_id).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if model
                .try_mode()
                .is_some_and(|mode| mode.contains(flag) == expected)
            {
                return;
            }
            std::thread::yield_now();
        }
        panic!("timed out waiting for mode {flag:?} == {expected} in {session_id}");
    }
}

#[test]
fn write_access_matrix_enforces_operator_and_drawer_only_mission_scope() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");
    let proj_b = fx.create_project("Beta");

    let direct_chat = fx.start_live_chat("role-coder", Some(&proj_b));
    let direct_shell = fx.start_live_shell(Some(&proj_b));
    let m1_drawer = fx.start_live_shell(Some(&proj_a));
    let stale_tab_shell = fx.start_live_shell(Some(&proj_a));
    let stale_other_proj_shell = fx.start_live_shell(Some(&proj_b));
    let non_shell_in_drawer = fx.start_live_chat("role-coder", Some(&proj_a));

    let tab_id = ulid::Ulid::new().to_string();
    fx.insert_tab(&tab_id, None, &[&stale_tab_shell]);

    let m1 = "01MISSION_W_A_000000000001";
    let m1_coder = "01MEM_W_A_CODER_0000000001";
    let m1_rev = "01MEM_W_A_REV_000000000002";
    fx.seed_mission(
        m1,
        Some(&proj_a),
        false,
        &[
            (m1_coder, "slot-wa1", "role-coder", "coder", true),
            (m1_rev, "slot-wa2", "role-reviewer", "reviewer", true),
        ],
        Some(&[
            &m1_drawer,
            &stale_tab_shell,
            &stale_other_proj_shell,
            &non_shell_in_drawer,
        ]),
    );

    let m2 = "01MISSION_W_B_000000000002";
    let m2_coder = "01MEM_W_B_CODER_0000000001";
    fx.seed_mission(
        m2,
        Some(&proj_b),
        false,
        &[(m2_coder, "slot-wb1", "role-coder", "coder", true)],
        None,
    );

    fx.make_agent_idle(&direct_chat);
    fx.make_agent_idle(m1_rev);
    fx.make_agent_idle(m2_coder);
    fx.make_agent_idle(&non_shell_in_drawer);

    let m1_caller = member_caller(m1, "coder", Some(m1_coder));

    // Mission caller CAN write (text, raw, key) to its own mission's verified drawer shell.
    let drawer_target = session_resolve_live(&fx.core, m1_caller.clone(), &m1_drawer)
        .unwrap()
        .unwrap();
    let out = session_send(
        &fx.core,
        SessionSendArgs {
            caller: m1_caller.clone(),
            session_id: drawer_target.session_id.clone(),
            started_at: drawer_target.started_at,
            payload: SessionSendPayload::Text("echo hi".into()),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(out.session_id, m1_drawer);
    assert_eq!(out.outcome, SessionWriteOutcome::Written);
    assert_eq!(out.bytes_written, 7);

    let out = session_send(
        &fx.core,
        SessionSendArgs {
            caller: m1_caller.clone(),
            session_id: drawer_target.session_id.clone(),
            started_at: drawer_target.started_at,
            payload: SessionSendPayload::Raw(SessionRawBytes(vec![0x00, 0xff])),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(out.bytes_written, 2);

    let out = session_send_key(
        &fx.core,
        SessionSendKeyArgs {
            caller: m1_caller.clone(),
            session_id: drawer_target.session_id.clone(),
            started_at: drawer_target.started_at,
            key: "Ctrl+C".into(),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(out.bytes_written, 1);
    assert_eq!(
        fx.runtime.take_writes(&m1_drawer),
        vec![b"echo hi".to_vec(), vec![0x00, 0xff], vec![0x03]]
    );

    // Mission caller is REFUSED on its own mission's member (text, raw, key), pointing to `runner msg post`.
    let rev_target = session_resolve_live(&fx.core, m1_caller.clone(), m1_rev)
        .unwrap()
        .unwrap();
    for res in [
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: m1_caller.clone(),
                session_id: rev_target.session_id.clone(),
                started_at: rev_target.started_at,
                payload: SessionSendPayload::Text("hello".into()),
            },
        )
        .unwrap(),
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: m1_caller.clone(),
                session_id: rev_target.session_id.clone(),
                started_at: rev_target.started_at,
                payload: SessionSendPayload::Raw(SessionRawBytes(b"raw".to_vec())),
            },
        )
        .unwrap(),
        session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: m1_caller.clone(),
                session_id: rev_target.session_id.clone(),
                started_at: rev_target.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap(),
    ] {
        assert!(
            matches!(res, Err(SessionOpError::Refused(ref msg)) if msg.contains("runner msg post")),
            "expected drawer-only refusal pointing to runner msg post, got {res:?}"
        );
    }
    assert!(fx.runtime.take_writes(m1_rev).is_empty());

    // Mission caller gets not-found (no leak, zero writes) for out-of-scope targets even with real started_at.
    for forbidden in [
        direct_chat.as_str(),
        direct_shell.as_str(),
        m2_coder,
        stale_tab_shell.as_str(),
        stale_other_proj_shell.as_str(),
        non_shell_in_drawer.as_str(),
    ] {
        let real = session_resolve_live(&fx.core, operator(None), forbidden)
            .unwrap()
            .unwrap();
        let send_err = session_send(
            &fx.core,
            SessionSendArgs {
                caller: m1_caller.clone(),
                session_id: real.session_id.clone(),
                started_at: real.started_at,
                payload: SessionSendPayload::Text("nope".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(send_err, SessionOpError::Usage(ref msg) if msg.contains("not found")),
            "{forbidden}: {send_err:?}"
        );
        let key_err = session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: m1_caller.clone(),
                session_id: real.session_id,
                started_at: real.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(key_err, SessionOpError::Usage(ref msg) if msg.contains("not found")),
            "{forbidden}: {key_err:?}"
        );
        assert!(fx.runtime.take_writes(forbidden).is_empty());
    }

    // Incomplete or mismatched mission caller context is REFUSED.
    for bad_caller in [
        member_caller("", "coder", None),
        member_caller(m1, "unknown-handle", None),
        member_caller(m1, "coder", Some(m2_coder)),
    ] {
        let err = session_send(
            &fx.core,
            SessionSendArgs {
                caller: bad_caller,
                session_id: drawer_target.session_id.clone(),
                started_at: drawer_target.started_at,
                payload: SessionSendPayload::Text("x".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(matches!(err, SessionOpError::Refused(_)), "{err:?}");
    }
    assert!(fx.runtime.take_writes(&m1_drawer).is_empty());

    // Operator CAN write to direct chat, direct shell, drawer shell, and mission member.
    for target_id in [
        direct_chat.as_str(),
        direct_shell.as_str(),
        m1_drawer.as_str(),
        m1_rev,
    ] {
        let target = session_resolve_live(&fx.core, operator(None), target_id)
            .unwrap()
            .unwrap();
        let out = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id,
                started_at: target.started_at,
                payload: SessionSendPayload::Text("ok".into()),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(out.outcome, SessionWriteOutcome::Written);
        assert_eq!(fx.runtime.take_writes(target_id), vec![b"ok".to_vec()]);
    }

    // Checked write never re-resolves a prefix passed directly in session_id.
    let err = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: direct_shell[..8].to_owned(),
            started_at: session_resolve_live(&fx.core, operator(None), &direct_shell)
                .unwrap()
                .unwrap()
                .started_at,
            payload: SessionSendPayload::Text("prefix".into()),
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(matches!(err, SessionOpError::Usage(ref msg) if msg.contains("not found")));
    assert!(fx.runtime.take_writes(&direct_shell).is_empty());
}

#[test]
fn write_admission_races_recheck_controller_process_paste_mode_composition_and_delivery_gate() {
    let fx = Fixture::new();
    let shell = fx.start_live_shell(None);
    let target = session_resolve_live(&fx.core, operator(None), &shell)
        .unwrap()
        .unwrap();

    // 1. Desktop control with zero attached viewers ("Keep running") stays writable.
    let out = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Text("keep-running".into()),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(out.bytes_written, 12);
    assert_eq!(
        fx.runtime.take_writes(&shell),
        vec![b"keep-running".to_vec()]
    );

    // 2. Controller changes to browser right before admission: refused, no takeover, zero bytes.
    let err = session_send_inner(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Text("blocked-by-remote".into()),
        },
        || {
            fx.core
                .sessions
                .browser_resize(&shell, 42, "Phone", 80, 24, 0, 0, true, false, &fx.core.db)
                .unwrap();
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(err, SessionOpError::Refused(ref msg) if msg.contains("desktop control")),
        "{err:?}"
    );
    let key_err = session_send_key(
        &fx.core,
        SessionSendKeyArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            key: "Ctrl+C".into(),
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(matches!(key_err, SessionOpError::Refused(_)));
    assert!(fx.runtime.take_writes(&shell).is_empty());
    // Controller was NOT taken over by the CLI.
    assert_eq!(
        fx.core.sessions.browser_controller(&shell, 42),
        runner_core::companion::Controller::You
    );

    // Take control back on desktop -> writes succeed again.
    fx.core
        .sessions
        .take_back_terminal(&shell, 80, 24, 0, 0, &fx.core.db)
        .unwrap();
    session_send_key(
        &fx.core,
        SessionSendKeyArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            key: "Enter".into(),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(fx.runtime.take_writes(&shell), vec![b"\r".to_vec()]);

    // 3. Active IME composition refuses writes; clearing composition allows them.
    fx.core
        .sessions
        .observe_terminal_input(
            &shell,
            7,
            runner_core::protocol::terminal::InputEvent::Composing { composing: true },
        )
        .unwrap();
    assert!(matches!(
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("during-ime".into()),
            },
        )
        .unwrap(),
        Err(SessionOpError::Refused(ref msg)) if msg.contains("composition")
    ));
    assert!(matches!(
        session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap(),
        Err(SessionOpError::Refused(ref msg)) if msg.contains("composition")
    ));
    assert!(fx.runtime.take_writes(&shell).is_empty());
    fx.core
        .sessions
        .observe_terminal_input(
            &shell,
            7,
            runner_core::protocol::terminal::InputEvent::Composing { composing: false },
        )
        .unwrap();

    // 4. Conflicting delivery reservation refuses immediately without waiting.
    let chat = fx.start_live_chat("role-coder", None);
    // Without output, the forwarder can prune the empty session state during the stop in step 6.
    fx.feed_and_wait(&chat, b"OLD_GENERATION");
    fx.make_agent_idle(&chat);
    let chat_target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();
    let token = match fx.core.sessions.reserve_delivery(&chat).unwrap() {
        crate::router::DeliveryReservation::Ready(token) => token,
        other => panic!("expected Ready reservation, got {other:?}"),
    };
    let err = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: chat_target.session_id.clone(),
            started_at: chat_target.started_at,
            payload: SessionSendPayload::Text("while-delivering".into()),
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(err, SessionOpError::Refused(ref msg) if msg.contains("in flight")),
        "{err:?}"
    );
    assert!(fx.runtime.take_writes(&chat).is_empty());
    fx.core.sessions.finish_delivery(&chat, token);

    // 5. Bracketed paste mode toggled right before admission.
    fx.runtime.send_output(&shell, b"\x1b[?2004h");
    fx.wait_for_mode(
        &shell,
        runner_terminal::TerminalModeFlags::BRACKETED_PASTE,
        true,
    );
    // Multiline text succeeds while bracketed paste is ON, counting paste markers in bytes_written.
    let bp_out = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Text("line1\nline2\t!".into()),
        },
    )
    .unwrap()
    .unwrap();
    let expected_bp = b"\x1b[200~line1\nline2\t!\x1b[201~".to_vec();
    assert_eq!(bp_out.bytes_written, expected_bp.len());
    assert_eq!(fx.runtime.take_writes(&shell), vec![expected_bp]);

    // Turn bracketed paste OFF between preparation and admission: multiline/tab/newline refused.
    let err = session_send_inner(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Text("cmd\n".into()),
        },
        || {
            fx.runtime.send_output(&shell, b"\x1b[?2004l");
            fx.wait_for_mode(
                &shell,
                runner_terminal::TerminalModeFlags::BRACKETED_PASTE,
                false,
            );
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(err, SessionOpError::Refused(ref msg) if msg.contains("bracketed paste")),
        "{err:?}"
    );
    assert!(fx.runtime.take_writes(&shell).is_empty());

    // Single-line text when bracketed paste switches OFF before admission is sent unbracketed.
    fx.runtime.send_output(&shell, b"\x1b[?2004h");
    fx.wait_for_mode(
        &shell,
        runner_terminal::TerminalModeFlags::BRACKETED_PASTE,
        true,
    );
    let plain_out = session_send_inner(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Text("plain text".into()),
        },
        || {
            fx.runtime.send_output(&shell, b"\x1b[?2004l");
            fx.wait_for_mode(
                &shell,
                runner_terminal::TerminalModeFlags::BRACKETED_PASTE,
                false,
            );
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(plain_out.bytes_written, 10);
    assert_eq!(fx.runtime.take_writes(&shell), vec![b"plain text".to_vec()]);

    // 6. Process replaced (stop + resume) right before admission: refused, zero bytes to new process.
    let replaced_err = session_send_inner(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: chat_target.session_id.clone(),
            started_at: chat_target.started_at,
            payload: SessionSendPayload::Text("old-generation".into()),
        },
        || {
            session::session_stop(&fx.core, &chat).unwrap();
            session::session_resume(&fx.core, &chat, Some(40), Some(6), false).unwrap();
            fx.make_agent_idle(&chat);
            let fresh = session_resolve_live(&fx.core, operator(None), &chat)
                .unwrap()
                .unwrap();
            assert_ne!(fresh.started_at, chat_target.started_at);
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(replaced_err, SessionOpError::Refused(ref msg) if msg.contains("restarted")),
        "{replaced_err:?}"
    );
    assert!(fx.runtime.take_writes(&chat).is_empty());

    // Same for send-key with stale started_at.
    let key_replaced = session_send_key_inner(
        &fx.core,
        SessionSendKeyArgs {
            caller: operator(None),
            session_id: chat_target.session_id,
            started_at: chat_target.started_at,
            key: "Enter".into(),
        },
        || {},
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(key_replaced, SessionOpError::Refused(ref msg) if msg.contains("restarted")),
        "{key_replaced:?}"
    );
    assert!(fx.runtime.take_writes(&chat).is_empty());
}

#[test]
fn managed_agent_input_policy_and_draft_inbox_tracking() {
    use crate::session::state::agent::AgentEvent;
    use runner_core::protocol::status::{TurnOutcome, WaitReason};

    let fx = Fixture::new();
    let chat = fx.start_live_chat("role-coder", None);
    let target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();

    // 1. Startup gate refuses text, raw, and keys.
    for res in [
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("early".into()),
            },
        )
        .unwrap(),
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Raw(SessionRawBytes(b"early".to_vec())),
            },
        )
        .unwrap(),
        session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: "Ctrl+C".into(),
            },
        )
        .unwrap(),
    ] {
        assert!(
            matches!(res, Err(SessionOpError::Refused(ref msg)) if msg.contains("starting up")),
            "expected startup refusal, got {res:?}"
        );
    }
    assert!(fx.runtime.take_writes(&chat).is_empty());

    // Bring agent to Idle and render an empty composer prompt.
    fx.make_agent_idle(&chat);
    fx.feed_and_wait(&chat, b"> ");

    // 2. Human interaction (needs_you) refuses text, raw, AND Ctrl+C / Escape / Enter.
    fx.runtime.send_agent_event_sync(
        &chat,
        AgentEvent::InteractionOpened {
            reason: WaitReason::Approval,
            owners: vec!["tool-1".into()],
        },
    );
    for key in ["Ctrl+C", "Escape", "Enter"] {
        assert!(matches!(
            session_send_key(
                &fx.core,
                SessionSendKeyArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    key: key.into(),
                },
            )
            .unwrap(),
            Err(SessionOpError::Refused(ref msg)) if msg.contains("human interaction")
        ));
    }
    assert!(matches!(
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("nope".into()),
            },
        )
        .unwrap(),
        Err(SessionOpError::Refused(ref msg)) if msg.contains("human interaction")
    ));
    assert!(fx.runtime.take_writes(&chat).is_empty());
    fx.runtime.send_agent_event_sync(
        &chat,
        AgentEvent::InteractionClosed {
            owner: "tool-1".into(),
            reason: None,
        },
    );

    // 3. Pending Feed ask alone does NOT restrict terminal input.
    let m1 = "01MISSION_ASK_000000000001";
    let m1_coder = "01MEM_ASK_CODER_0000000001";
    fx.seed_mission(
        m1,
        None,
        false,
        &[(m1_coder, "slot-ask", "role-coder", "coder", true)],
        None,
    );
    fx.make_agent_idle(m1_coder);
    let m1_dir = event_log::mission_dir(&fx.core.app_data_dir, None, m1);
    let log = event_log::EventLog::open(&m1_dir).unwrap();
    log.append(runner_core::model::EventDraft::signal(
        None,
        m1,
        "coder",
        runner_core::model::SignalKind::Ask,
        serde_json::json!({"prompt": "Ship?", "choices": ["yes", "no"]}),
    ))
    .unwrap();
    let m1_target = session_resolve_live(&fx.core, operator(None), m1_coder)
        .unwrap()
        .unwrap();
    session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: m1_target.session_id.clone(),
            started_at: m1_target.started_at,
            payload: SessionSendPayload::Text("still writable".into()),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        fx.runtime.take_writes(m1_coder),
        vec![b"still writable".to_vec()]
    );

    // 4. Recent human typing observed immediately (even while probe still Idle) refuses writes.
    let t0 = Instant::now();
    crate::session::clock::at(t0, 1_000, || {
        fx.core
            .sessions
            .observe_terminal_input(
                &chat,
                1,
                runner_core::protocol::terminal::InputEvent::Key {
                    kind: runner_core::protocol::terminal::InputKind::Navigate,
                },
            )
            .unwrap();
        let err = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("too-soon".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(err, SessionOpError::Refused(ref msg) if msg.contains("settling")),
            "{err:?}"
        );
    });
    assert!(fx.runtime.take_writes(&chat).is_empty());

    // 5. CLI paste counts as user input for draft & inbox tracking; second paste/raw refused even past OBSERVED_DRAFT_HOLD_CAP;
    //    explicit key still allowed once typing settles; refused write changes no draft.
    let t1 = t0 + Duration::from_secs(10);
    crate::session::clock::at(t1, 11_000, || {
        // Paste into empty composer succeeds.
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("my draft".into()),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(fx.runtime.take_writes(&chat), vec![b"my draft".to_vec()]);

        // Immediately after paste, inbox delivery is blocked (RecentlyTyping) before echo even arrives.
        assert!(matches!(
            fx.core.sessions.delivery_readiness(&chat),
            crate::router::DeliveryReadiness::RecentlyTyping(_)
        ));
    });

    // Echo the pasted text into the terminal composer so InputTracker enters Drafting.
    fx.feed_and_wait(&chat, b"my draft");

    // Jump well past OBSERVED_DRAFT_HOLD_CAP (> 20 minutes): router hold expires,
    // yet checked CLI text and raw writes MUST still see the draft and refuse!
    let t_expired = t1 + Duration::from_secs(30 * 60);
    crate::session::clock::at(t_expired, 2_000_000, || {
        for payload in [
            SessionSendPayload::Text("second paste".into()),
            SessionSendPayload::Raw(SessionRawBytes(b"raw over draft".to_vec())),
        ] {
            let err = session_send(
                &fx.core,
                SessionSendArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    payload,
                },
            )
            .unwrap()
            .unwrap_err();
            assert!(
                matches!(err, SessionOpError::Refused(ref msg) if msg.contains("draft")),
                "expected draft refusal past hold cap, got {err:?}"
            );
        }
        assert!(fx.runtime.take_writes(&chat).is_empty());

        // Explicit send-key CAN submit the idle draft once typing has settled!
        let submit = session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(submit.bytes_written, 1);
        assert_eq!(fx.runtime.take_writes(&chat), vec![b"\r".to_vec()]);
    });

    // 6. Working turn: refuses text, raw, and all keys except exact Ctrl+C and Escape.
    fx.make_agent_working(&chat);
    let t_work = t_expired + Duration::from_secs(10);
    crate::session::clock::at(t_work, 2_010_000, || {
        assert!(matches!(
            session_send(
                &fx.core,
                SessionSendArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    payload: SessionSendPayload::Text("mid-turn".into()),
                },
            )
            .unwrap(),
            Err(SessionOpError::Refused(ref msg)) if msg.contains("working")
        ));
        assert!(matches!(
            session_send(
                &fx.core,
                SessionSendArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    payload: SessionSendPayload::Raw(SessionRawBytes(b"\x03".to_vec())),
                },
            )
            .unwrap(),
            Err(SessionOpError::Refused(ref msg)) if msg.contains("working")
        ));
        for forbidden_key in [
            "Enter",
            "Shift+Enter",
            "Ctrl+Enter",
            "Ctrl+Shift+C",
            "Alt+Escape",
            "Up",
        ] {
            let err = session_send_key(
                &fx.core,
                SessionSendKeyArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    key: forbidden_key.into(),
                },
            )
            .unwrap()
            .unwrap_err();
            assert!(
                matches!(err, SessionOpError::Refused(ref msg) if msg.contains("Ctrl+C or Escape")),
                "{forbidden_key}: {err:?}"
            );
        }
        assert!(fx.runtime.take_writes(&chat).is_empty());

        // Exact Ctrl+C and Escape ARE allowed during a working turn.
        session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: "Ctrl+C".into(),
            },
        )
        .unwrap()
        .unwrap();
    });
    let t_work2 = t_work + Duration::from_secs(10);
    crate::session::clock::at(t_work2, 2_020_000, || {
        session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: "Escape".into(),
            },
        )
        .unwrap()
        .unwrap();
    });
    assert_eq!(fx.runtime.take_writes(&chat), vec![vec![0x03], vec![0x1b]]);

    // 7. Return to Idle -> arbitrary binary raw does NOT synthesize submission (stays Idle),
    //    and unsent inbox notice refuses all input.
    fx.runtime.send_agent_event_sync(
        &chat,
        AgentEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
        },
    );
    // Clear composer screen to a fresh empty prompt and wait for both screen and tracker to settle.
    let chat_model = fx.core.sessions.terminal_model(&chat).unwrap();
    fx.runtime.send_output(&chat, b"\x1b[2J\x1b[H");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !chat_model
            .visible_lines()
            .iter()
            .any(|line| line.contains("my draft"))
        {
            break;
        }
        std::thread::yield_now();
    }
    fx.feed_and_wait(&chat, b"> ");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if chat_model
            .try_input_snapshot()
            .is_some_and(|s| s.observation.state == runner_terminal::input_state::InputState::Idle)
        {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        chat_model.try_input_snapshot().unwrap().observation.state,
        runner_terminal::input_state::InputState::Idle
    );
    let t_bin = t_work2 + Duration::from_secs(10);
    crate::session::clock::at(t_bin, 2_030_000, || {
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Raw(SessionRawBytes(vec![0x00, 0x01, 0xff])),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(fx.runtime.take_writes(&chat), vec![vec![0x00, 0x01, 0xff]]);
        // Arbitrary binary did not arm submit-busy (agent stays Idle).
        assert_eq!(
            fx.core.sessions.activity_snapshot().get(&chat).copied(),
            Some(runner_core::protocol::session::SessionActivityState::Idle)
        );
    });

    // Unsubmitted inbox notice in composer refuses text, raw, and keys.
    let t_unsent = t_bin + Duration::from_secs(10);
    crate::session::clock::at(t_unsent, 2_040_000, || {
        let model = fx.core.sessions.terminal_model(&chat).unwrap();
        model.track_delivery_input("notice text");
        fx.feed_and_wait(&chat, b"notice text");
        model.track_delivery_submit();
        // Wait for Unsent observation to propagate.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if model.try_input_snapshot().is_some_and(|s| s.unsent_notice) {
                break;
            }
            std::thread::yield_now();
        }
        for res in [
            session_send(
                &fx.core,
                SessionSendArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    payload: SessionSendPayload::Text("after-notice".into()),
                },
            )
            .unwrap(),
            session_send_key(
                &fx.core,
                SessionSendKeyArgs {
                    caller: operator(None),
                    session_id: target.session_id.clone(),
                    started_at: target.started_at,
                    key: "Enter".into(),
                },
            )
            .unwrap(),
        ] {
            assert!(
                matches!(res, Err(SessionOpError::Refused(ref msg)) if msg.contains("inbox notice")),
                "expected unsent-notice refusal, got {res:?}"
            );
        }
        assert!(fx.runtime.take_writes(&chat).is_empty());
    });

    // 8. Unknown readiness (StatusBridgeFailed -> Activity::Unavailable) refuses all writes.
    let chat_unknown = fx.start_live_chat("role-coder", None);
    fx.make_agent_idle(&chat_unknown);
    fx.runtime
        .send_runtime_output(&chat_unknown, RuntimeOutput::StatusBridgeFailed);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if fx
            .core
            .sessions
            .agent_status(&chat_unknown)
            .observation
            .activity
            == runner_core::protocol::status::Activity::Unavailable
        {
            break;
        }
        std::thread::yield_now();
    }
    let unk_target = session_resolve_live(&fx.core, operator(None), &chat_unknown)
        .unwrap()
        .unwrap();
    assert!(matches!(
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: unk_target.session_id.clone(),
                started_at: unk_target.started_at,
                payload: SessionSendPayload::Text("unknown".into()),
            },
        )
        .unwrap(),
        Err(SessionOpError::Refused(ref msg)) if msg.contains("readiness is unknown")
    ));
    assert!(matches!(
        session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: unk_target.session_id,
                started_at: unk_target.started_at,
                key: "Ctrl+C".into(),
            },
        )
        .unwrap(),
        Err(SessionOpError::Refused(ref msg)) if msg.contains("readiness is unknown")
    ));
    assert!(fx.runtime.take_writes(&chat_unknown).is_empty());

    // 9. Shells accept text, raw, and keys even while busy/running a command.
    let shell = fx.start_live_shell(None);
    fx.runtime.send_runtime_output(
        &shell,
        RuntimeOutput::StatusTransition {
            state: runner_core::protocol::session::SessionActivityState::Busy,
            source: crate::session::state::StatusSource::Forwarder,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while fx.core.sessions.activity_snapshot().get(&shell).copied()
        != Some(runner_core::protocol::session::SessionActivityState::Busy)
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for shell Busy status transition"
        );
        std::thread::yield_now();
    }
    let shell_target = session_resolve_live(&fx.core, operator(None), &shell)
        .unwrap()
        .unwrap();
    session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: shell_target.session_id.clone(),
            started_at: shell_target.started_at,
            payload: SessionSendPayload::Text("shell-while-busy".into()),
        },
    )
    .unwrap()
    .unwrap();
    session_send_key(
        &fx.core,
        SessionSendKeyArgs {
            caller: operator(None),
            session_id: shell_target.session_id,
            started_at: shell_target.started_at,
            key: "Ctrl+C".into(),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        fx.runtime.take_writes(&shell),
        vec![b"shell-while-busy".to_vec(), vec![0x03]]
    );
}

#[test]
fn send_key_encodes_live_terminal_modes_and_matches_desktop_bytes() {
    use runner_terminal::mappings::encode_key;
    use runner_terminal::TerminalModeFlags;

    let fx = Fixture::new();
    let shell = fx.start_live_shell(None);
    let target = session_resolve_live(&fx.core, operator(None), &shell)
        .unwrap()
        .unwrap();

    let send_k = |key: &str| {
        let out = session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: key.into(),
            },
        )
        .unwrap()
        .unwrap();
        let writes = fx.runtime.take_writes(&shell);
        assert_eq!(writes.len(), 1);
        assert_eq!(out.bytes_written, writes[0].len());
        writes.into_iter().next().unwrap()
    };

    // Legacy mode (APP_CURSOR off, Kitty off).
    let legacy = TerminalModeFlags::empty();
    assert_eq!(
        send_k("up"),
        encode_key("up", false, false, false, None, legacy).unwrap()
    );
    assert_eq!(
        send_k("Enter"),
        encode_key("enter", false, false, false, None, legacy).unwrap()
    );
    assert_eq!(
        send_k("Shift+Enter"),
        encode_key("enter", false, false, true, None, legacy).unwrap()
    );
    assert_eq!(
        send_k("Ctrl+Enter"),
        encode_key("enter", true, false, false, None, legacy).unwrap()
    );
    assert_eq!(
        send_k("Ctrl+C"),
        encode_key("c", true, false, false, None, legacy).unwrap()
    );
    assert_eq!(
        send_k("Escape"),
        encode_key("escape", false, false, false, None, legacy).unwrap()
    );
    assert_eq!(
        send_k("Shift+A"),
        encode_key("a", false, false, true, Some("A"), legacy).unwrap()
    );
    assert_eq!(send_k("shift+z"), b"Z");

    // Toggle APP_CURSOR ON -> Up switches from \x1b[A to \x1bOA.
    fx.runtime.send_output(&shell, b"\x1b[?1h");
    fx.wait_for_mode(&shell, TerminalModeFlags::APP_CURSOR, true);
    assert_eq!(send_k("Up"), b"\x1bOA");

    // Toggle APP_CURSOR OFF -> Up reverts to \x1b[A.
    fx.runtime.send_output(&shell, b"\x1b[?1l");
    fx.wait_for_mode(&shell, TerminalModeFlags::APP_CURSOR, false);
    assert_eq!(send_k("Up"), b"\x1b[A");

    // Toggle Kitty keyboard DISAMBIGUATE_ESC_CODES ON -> Escape, Ctrl+C, Shift+Enter, Ctrl+Enter use CSI u.
    fx.runtime.send_output(&shell, b"\x1b[>1u");
    fx.wait_for_mode(&shell, TerminalModeFlags::DISAMBIGUATE_ESC_CODES, true);
    let kitty = TerminalModeFlags::DISAMBIGUATE_ESC_CODES;
    assert_eq!(
        send_k("Escape"),
        encode_key("escape", false, false, false, None, kitty).unwrap()
    );
    assert_eq!(
        send_k("Ctrl+C"),
        encode_key("c", true, false, false, None, kitty).unwrap()
    );
    assert_eq!(
        send_k("Shift+Enter"),
        encode_key("enter", false, false, true, None, kitty).unwrap()
    );
    assert_eq!(
        send_k("Ctrl+Enter"),
        encode_key("enter", true, false, false, None, kitty).unwrap()
    );
    assert_eq!(
        send_k("Shift+A"),
        encode_key("a", false, false, true, Some("A"), kitty).unwrap()
    );
    assert_eq!(send_k("shift+z"), b"Z");

    // Pop Kitty keyboard stack -> reverts to legacy encoding.
    fx.runtime.send_output(&shell, b"\x1b[<u");
    fx.wait_for_mode(&shell, TerminalModeFlags::DISAMBIGUATE_ESC_CODES, false);
    assert_eq!(send_k("Escape"), b"\x1b");
    assert_eq!(send_k("Ctrl+C"), b"\x03");
}

#[test]
fn write_outcomes_overdue_stop_in_flight_sink_error_boundaries_and_healthy_sibling() {
    let fx = Fixture::new();
    fx.core
        .sessions
        .set_input_deadline(Duration::from_millis(80));

    let shell_a = fx.start_live_shell(None);
    let shell_b = fx.start_live_shell(None);
    let shell_c = fx.start_live_shell(None);
    let shell_d = fx.start_live_shell(None);

    let target_a = session_resolve_live(&fx.core, operator(None), &shell_a)
        .unwrap()
        .unwrap();
    let target_b = session_resolve_live(&fx.core, operator(None), &shell_b)
        .unwrap()
        .unwrap();
    let target_c = session_resolve_live(&fx.core, operator(None), &shell_c)
        .unwrap()
        .unwrap();
    let target_d = session_resolve_live(&fx.core, operator(None), &shell_d)
        .unwrap()
        .unwrap();

    // 1. Boundary sizes and disallowed controls (zero echo of secret input, zero PTY writes).
    let exact_raw = vec![b'a'; INPUT_MAX_BYTES];
    let exact_out = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target_b.session_id.clone(),
            started_at: target_b.started_at,
            payload: SessionSendPayload::Raw(SessionRawBytes(exact_raw.clone())),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(exact_out.bytes_written, INPUT_MAX_BYTES);
    assert_eq!(fx.runtime.take_writes(&shell_b), vec![exact_raw]);

    let secret = "TOP_SECRET_INPUT_VALUE";
    for bad in [
        SessionSendPayload::Text(String::new()),
        SessionSendPayload::Text("x".repeat(INPUT_MAX_BYTES + 1)),
        SessionSendPayload::Text(format!("{secret}\x1b[31m")),
        SessionSendPayload::Text(format!("{secret}\x00")),
        SessionSendPayload::Text(format!("{secret}\x07")),
        SessionSendPayload::Text(format!("{secret}\x7f")),
        SessionSendPayload::Raw(SessionRawBytes(Vec::new())),
        SessionSendPayload::Raw(SessionRawBytes(vec![0; INPUT_MAX_BYTES + 1])),
    ] {
        let err = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target_b.session_id.clone(),
                started_at: target_b.started_at,
                payload: bad,
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(err, SessionOpError::Usage(ref msg) if !msg.contains(secret)),
            "{err:?}"
        );
    }
    let bad_key = session_send_key(
        &fx.core,
        SessionSendKeyArgs {
            caller: operator(None),
            session_id: target_b.session_id.clone(),
            started_at: target_b.started_at,
            key: format!("Ctrl+{secret}"),
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(matches!(bad_key, SessionOpError::Usage(ref msg) if !msg.contains(secret)));
    assert!(fx.runtime.take_writes(&shell_b).is_empty());

    // 2. Overdue write returns Unknown (no session/input-error, no retry) while healthy sibling stays usable.
    let mut events_rx = fx.core.events.subscribe();
    let (entered_a, release_a) = fx.runtime.block_next_write(&shell_a);
    let core_a = fx.core.clone();
    let target_a_clone = target_a.clone();
    let overdue_thread = std::thread::spawn(move || {
        session_send(
            &core_a,
            SessionSendArgs {
                caller: operator(None),
                session_id: target_a_clone.session_id,
                started_at: target_a_clone.started_at,
                payload: SessionSendPayload::Text("slow-write".into()),
            },
        )
        .unwrap()
    });
    entered_a
        .recv_timeout(Duration::from_secs(5))
        .expect("writer entered blocked sink");

    // While shell_a is stalled in flight:
    // (a) healthy sibling shell_b succeeds immediately.
    let sibling_out = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target_b.session_id.clone(),
            started_at: target_b.started_at,
            payload: SessionSendPayload::Text("healthy-sibling".into()),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(sibling_out.outcome, SessionWriteOutcome::Written);
    assert_eq!(
        fx.runtime.take_writes(&shell_b),
        vec![b"healthy-sibling".to_vec()]
    );

    // (b) a second write to stalled shell_a is refused immediately.
    let busy_err = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target_a.session_id.clone(),
            started_at: target_a.started_at,
            payload: SessionSendPayload::Text("queued-behind".into()),
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(busy_err, SessionOpError::Refused(_)),
        "{busy_err:?}"
    );

    // Wait for the overdue call to return Unknown.
    let overdue_err = overdue_thread.join().unwrap().unwrap_err();
    assert!(
        matches!(overdue_err, SessionOpError::Unknown(ref msg) if msg.contains("timed out")),
        "{overdue_err:?}"
    );
    // CLI overdue write must NOT emit desktop `session/input-error`.
    while let Ok(ev) = events_rx.try_recv() {
        assert_ne!(
            ev.name, "session/input-error",
            "CLI overdue write must not emit session/input-error"
        );
    }

    // Release blocked writer -> exactly ONE write landed in shell_a (never retried).
    release_a.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut landed = Vec::new();
    while Instant::now() < deadline {
        landed = fx.runtime.take_writes(&shell_a);
        if !landed.is_empty() {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(landed, vec![b"slow-write".to_vec()]);

    // 3. Stop during write in flight -> Unknown (never Refused).
    let (entered_c, release_c) = fx.runtime.block_next_write(&shell_c);
    let core_c = fx.core.clone();
    let stop_thread = std::thread::spawn(move || {
        session_send(
            &core_c,
            SessionSendArgs {
                caller: operator(None),
                session_id: target_c.session_id,
                started_at: target_c.started_at,
                payload: SessionSendPayload::Text("in-flight-stop".into()),
            },
        )
        .unwrap()
    });
    entered_c
        .recv_timeout(Duration::from_secs(5))
        .expect("shell_c writer entered sink");
    session::session_stop(&fx.core, &shell_c).unwrap();
    let stop_err = stop_thread.join().unwrap().unwrap_err();
    let _ = release_c.send(());
    assert!(
        matches!(stop_err, SessionOpError::Unknown(_)),
        "stop during write in flight must be Unknown, got {stop_err:?}"
    );

    // 4. Sink write error after admission -> Unknown.
    fx.runtime.fail_next_write(&shell_d, "broken pipe");
    let sink_err = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target_d.session_id,
            started_at: target_d.started_at,
            payload: SessionSendPayload::Text("sink-fail".into()),
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(sink_err, SessionOpError::Unknown(_)),
        "sink error after admission must be Unknown, got {sink_err:?}"
    );
}

#[cfg(unix)]
#[test]
fn real_pty_raw_byte_equality_over_64kib_and_mode_toggling() {
    let temp = tempfile::tempdir().unwrap();
    let app_data_dir = temp.path().join("app-data");
    std::fs::create_dir_all(&app_data_dir).unwrap();
    let mut core = crate::test_support::test_core_in(app_data_dir);
    core.sessions = crate::session::SessionManager::new(
        Arc::clone(&core.runtime_shell_env),
        Arc::clone(&core.runtime_discovery),
        Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
    );

    let shell = session::session_start_shell_in(
        &core,
        ProjectScope::Root,
        Some(temp.path().to_string_lossy().into_owned()),
        Some(80),
        Some(24),
        None,
    )
    .unwrap()
    .id;

    let wait_screen = |needle: &str| {
        let model = core.sessions.terminal_model(&shell).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if model
                .visible_lines()
                .iter()
                .any(|line| line.contains(needle))
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "timed out waiting for {needle:?}; screen:\n{}",
            model.visible_lines().join("\n")
        );
    };

    let target = session_resolve_live(&core, operator(None), &shell)
        .unwrap()
        .unwrap();

    // 1. Raw-mode byte-for-byte equality > 64 KiB including NUL, invalid UTF-8, CR, LF, ESC, Ctrl+C.
    let out_file = temp.path().join("raw-capture.bin");
    let mut payload = Vec::with_capacity(70_000);
    // Include every byte 0x00..=0xFF explicitly, including NUL, Ctrl+C, Ctrl+D, CR, LF, ESC, 0x80, 0xFE, 0xFF.
    for i in 0..70_000usize {
        payload.push((i % 256) as u8);
    }
    let cmd = format!(
        "stty raw -echo -isig -ixon -ixoff; printf 'RAW_%s\\r\\n' READY; dd bs=1 count={} of='{}' 2>/dev/null; stty sane; printf 'RAW_%s\\r\\n' DONE\n",
        payload.len(),
        out_file.display()
    );
    session_send(
        &core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Raw(SessionRawBytes(cmd.into_bytes())),
        },
    )
    .unwrap()
    .unwrap();
    wait_screen("RAW_READY");

    let raw_out = session_send(
        &core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Raw(SessionRawBytes(payload.clone())),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(raw_out.outcome, SessionWriteOutcome::Written);
    assert_eq!(raw_out.bytes_written, payload.len());
    wait_screen("RAW_DONE");

    let received = std::fs::read(&out_file).unwrap();
    assert_eq!(received.len(), payload.len());
    assert_eq!(received, payload);

    // 2. Mode-aware send-key on the live PTY: enable APP_CURSOR + Kitty, read exact key bytes.
    let key_file = temp.path().join("key-capture.bin");
    let key_cmd = format!(
        "stty raw -echo -isig -ixon -ixoff; printf '\\033[?1h\\033[>1uKEY_%s\\r\\n' READY; dd bs=1 count=15 of='{}' 2>/dev/null; printf '\\033[?1l\\033[<u'; stty sane; printf 'KEY_%s\\r\\n' DONE\n",
        key_file.display()
    );
    session_send(
        &core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Raw(SessionRawBytes(key_cmd.into_bytes())),
        },
    )
    .unwrap()
    .unwrap();
    wait_screen("KEY_READY");
    // Wait until TerminalModel has applied both APP_CURSOR and DISAMBIGUATE_ESC_CODES.
    let model = core.sessions.terminal_model(&shell).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if model.try_mode().is_some_and(|m| {
            m.contains(runner_terminal::TerminalModeFlags::APP_CURSOR)
                && m.contains(runner_terminal::TerminalModeFlags::DISAMBIGUATE_ESC_CODES)
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // Up in APP_CURSOR = "\x1bOA" (3 bytes), Escape in Kitty = "\x1b[27u" (5 bytes), Ctrl+C in Kitty = "\x1b[99;5u" (7 bytes) => 15 bytes total.
    let mut expected_keys = Vec::new();
    for (key, expected) in [
        ("Up", b"\x1bOA".as_slice()),
        ("Escape", b"\x1b[27u".as_slice()),
        ("Ctrl+C", b"\x1b[99;5u".as_slice()),
    ] {
        let out = session_send_key(
            &core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: key.into(),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(out.bytes_written, expected.len(), "{key}");
        expected_keys.extend_from_slice(expected);
    }
    wait_screen("KEY_DONE");
    assert_eq!(std::fs::read(&key_file).unwrap(), expected_keys);

    session::session_stop(&core, &shell).unwrap();
    core.sessions.drain_terminal_workers();
}

#[test]
fn desktop_frame_registered_between_snapshot_and_final_push_refuses_cli_write_cleanly() {
    let fx = Fixture::new();
    let chat = fx.start_live_chat("role-coder", None);
    fx.make_agent_idle(&chat);
    fx.feed_and_wait(&chat, b"> ");
    let target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();

    let model = fx.core.sessions.terminal_model(&chat).unwrap();
    let before_guard = model.input_reset_guard();
    let before_readiness = fx.core.sessions.delivery_readiness(&chat);
    let held_desktop_guard = Mutex::new(None);

    let err = session_send_with_hooks(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id.clone(),
            started_at: target.started_at,
            payload: SessionSendPayload::Text("cli-must-not-overtake".into()),
        },
        || {},
        || {
            // Simulate a desktop wire::INPUT frame arriving on the server reader thread
            // after `try_input_snapshot` succeeded and right before `push_when_idle`.
            *held_desktop_guard.lock().unwrap() =
                Some(fx.core.sessions.begin_pending_desktop_input(&chat));
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(err, SessionOpError::Refused(ref msg) if msg.contains("desktop input")),
        "expected desktop-input refusal, got {err:?}"
    );
    assert!(fx.runtime.take_writes(&chat).is_empty());
    assert_eq!(model.input_reset_guard(), before_guard);
    assert_eq!(fx.core.sessions.delivery_readiness(&chat), before_readiness);

    // Once the desktop frame completes and drops its guard, a fresh CLI write succeeds.
    drop(held_desktop_guard.lock().unwrap().take());
    let out = session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: target.session_id,
            started_at: target.started_at,
            payload: SessionSendPayload::Text("after-desktop".into()),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(out.outcome, SessionWriteOutcome::Written);
    assert_eq!(
        fx.runtime.take_writes(&chat),
        vec![b"after-desktop".to_vec()]
    );
}

#[test]
fn mission_drawer_move_and_controller_roundtrip_races_are_refused_at_admission() {
    let fx = Fixture::new();
    let m1 = "01MISSION_RACE_00000000001";
    let m1_coder = "01MEMBER_RACE_000000000001";
    let drawer = fx.start_live_shell(None);
    fx.seed_mission(
        m1,
        None,
        false,
        &[(m1_coder, "slot-1", "role-coder", "coder", true)],
        Some(&[&drawer]),
    );
    let mission_node_id = {
        let conn = fx.core.db.get().unwrap();
        repo::node::find_by_ref(&conn, NodeType::Mission, m1)
            .unwrap()
            .expect("mission node")
            .id
    };

    let caller = member_caller(m1, "coder", Some(m1_coder));
    let drawer_target = session_resolve_live(&fx.core, caller.clone(), &drawer)
        .unwrap()
        .unwrap();

    // 1a. Drawer shell removed from mission layout between verify_target and admission -> send refused.
    let move_send_err = session_send_inner(
        &fx.core,
        SessionSendArgs {
            caller: caller.clone(),
            session_id: drawer_target.session_id.clone(),
            started_at: drawer_target.started_at,
            payload: SessionSendPayload::Text("moved-out".into()),
        },
        || {
            let empty_layout = MissionLayout::default().serialize().unwrap();
            crate::ops::node::node_mission_layout_set(&fx.core, &mission_node_id, empty_layout)
                .unwrap();
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(move_send_err, SessionOpError::Refused(ref msg) if msg.contains("scope or layout changed")),
        "expected layout/scope refusal for send, got {move_send_err:?}"
    );
    assert!(fx.runtime.take_writes(&drawer).is_empty());

    // 1b. Restore drawer shell, then verify send-key refuses the same race too.
    let mut restored = MissionLayout::default();
    restored.drawer.add(drawer.clone());
    crate::ops::node::node_mission_layout_set(
        &fx.core,
        &mission_node_id,
        restored.serialize().unwrap(),
    )
    .unwrap();
    let move_key_err = session_send_key_inner(
        &fx.core,
        SessionSendKeyArgs {
            caller,
            session_id: drawer_target.session_id,
            started_at: drawer_target.started_at,
            key: "Enter".into(),
        },
        || {
            let empty_layout = MissionLayout::default().serialize().unwrap();
            crate::ops::node::node_mission_layout_set(&fx.core, &mission_node_id, empty_layout)
                .unwrap();
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(move_key_err, SessionOpError::Refused(ref msg) if msg.contains("scope or layout changed")),
        "expected layout/scope refusal for send-key, got {move_key_err:?}"
    );
    assert!(fx.runtime.take_writes(&drawer).is_empty());

    // 2. Desktop -> Browser -> Desktop controller round-trip before admission is detected via controller_revision.
    let shell = fx.start_live_shell(None);
    let shell_target = session_resolve_live(&fx.core, operator(None), &shell)
        .unwrap()
        .unwrap();
    let roundtrip_err = session_send_inner(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: shell_target.session_id.clone(),
            started_at: shell_target.started_at,
            payload: SessionSendPayload::Text("roundtrip".into()),
        },
        || {
            fx.core
                .sessions
                .browser_resize(&shell, 7, "Remote", 80, 24, 0, 0, true, false, &fx.core.db)
                .unwrap();
            fx.core
                .sessions
                .take_back_terminal(&shell, 80, 24, 0, 0, &fx.core.db)
                .unwrap();
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(roundtrip_err, SessionOpError::Refused(ref msg) if msg.contains("control changed")),
        "expected controller-changed refusal on Desktop->Browser->Desktop roundtrip, got {roundtrip_err:?}"
    );
    assert!(fx.runtime.take_writes(&shell).is_empty());

    // A fresh call after control settles on Desktop succeeds.
    session_send(
        &fx.core,
        SessionSendArgs {
            caller: operator(None),
            session_id: shell_target.session_id,
            started_at: shell_target.started_at,
            payload: SessionSendPayload::Text("fresh-desktop".into()),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        fx.runtime.take_writes(&shell),
        vec![b"fresh-desktop".to_vec()]
    );
}

#[test]
fn desktop_clear_edit_retains_recent_typing_protection_until_window_expires() {
    use runner_core::protocol::terminal::{InputEvent, InputKind};
    use runner_terminal::input_state::InputState;

    let fx = Fixture::new();
    let chat = fx.start_live_chat("role-coder", None);
    fx.make_agent_idle(&chat);
    fx.feed_and_wait(&chat, b"> ");
    let target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();
    let model = fx.core.sessions.terminal_model(&chat).unwrap();

    // Desktop user types a draft and sees it echoed into Drafting.
    let t0 = Instant::now();
    crate::session::clock::at(t0, 10_000, || {
        fx.core
            .sessions
            .observe_terminal_input(
                &chat,
                1,
                InputEvent::Key {
                    kind: InputKind::Content { text: "a".into() },
                },
            )
            .unwrap();
        fx.feed_and_wait(&chat, b"a");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if model
                .try_input_snapshot()
                .is_some_and(|s| s.observation.state == InputState::Drafting)
            {
                break;
            }
            std::thread::yield_now();
        }
        assert_eq!(
            model.try_input_snapshot().unwrap().observation.state,
            InputState::Drafting
        );
    });

    // Desktop user clears the draft with Backspace; prompt redraws empty and InputTracker returns Idle.
    let t1 = t0 + Duration::from_secs(10);
    crate::session::clock::at(t1, 20_000, || {
        fx.core
            .sessions
            .observe_terminal_input(
                &chat,
                1,
                InputEvent::Key {
                    kind: InputKind::Edit,
                },
            )
            .unwrap();
        fx.runtime.send_output(&chat, b"\x1b[2J\x1b[H");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !model.visible_lines().iter().any(|l| l.contains("> a")) {
                break;
            }
            std::thread::yield_now();
        }
        fx.feed_and_wait(&chat, b"> ");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if model
                .try_input_snapshot()
                .is_some_and(|s| s.observation.state == InputState::Idle)
            {
                break;
            }
            std::thread::yield_now();
        }
        assert_eq!(
            model.try_input_snapshot().unwrap().observation.state,
            InputState::Idle
        );

        // Router delivery readiness is NOT artificially held by the clear edit.
        assert_eq!(
            fx.core.sessions.delivery_readiness(&chat),
            crate::router::DeliveryReadiness::Ready { idle: true }
        );
    });

    // Inside RECENT_LOCAL_INPUT_WINDOW after the clear edit, both CLI verbs are still refused.
    let t_soon = t1 + Duration::from_millis(500);
    crate::session::clock::at(t_soon, 20_500, || {
        let send_err = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("too-soon-after-clear".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(send_err, SessionOpError::Refused(ref msg) if msg.contains("settling")),
            "expected settling refusal after clear edit, got {send_err:?}"
        );
        let key_err = session_send_key(
            &fx.core,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(key_err, SessionOpError::Refused(ref msg) if msg.contains("settling")),
            "expected settling refusal for key after clear edit, got {key_err:?}"
        );
        assert!(fx.runtime.take_writes(&chat).is_empty());
    });

    // Once RECENT_LOCAL_INPUT_WINDOW expires, CLI write succeeds cleanly.
    let t_after = t1 + Duration::from_secs(3);
    crate::session::clock::at(t_after, 23_000, || {
        session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id,
                started_at: target.started_at,
                payload: SessionSendPayload::Text("after-window".into()),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            fx.runtime.take_writes(&chat),
            vec![b"after-window".to_vec()]
        );
    });
}

#[test]
fn stopped_in_flight_enter_suppresses_stale_effects_and_not_started_rolls_back_tracker() {
    use runner_terminal::input_state::InputState;

    let fx = Fixture::new();

    // Part A: Stopping a mission member while Enter is in flight returns Unknown and suppresses
    // all post-stop `session/status` events and `events.ndjson` `input-submit` writes.
    let m_stop = "01MISSION_STOP_00000000001";
    let m_baseline = "01MEMBER_BASE_000000000001";
    let m_coder = "01MEMBER_STOP_000000000002";
    fx.seed_mission(
        m_stop,
        None,
        false,
        &[
            (m_baseline, "slot-0", "role-coder", "baseline", true),
            (m_coder, "slot-1", "role-coder", "coder", true),
        ],
        None,
    );
    fx.make_agent_idle(m_baseline);
    fx.feed_and_wait(m_baseline, b"> ");
    let baseline_target = session_resolve_live(&fx.core, operator(None), m_baseline)
        .unwrap()
        .unwrap();
    fx.make_agent_idle(m_coder);
    fx.feed_and_wait(m_coder, b"> ");
    let member_target = session_resolve_live(&fx.core, operator(None), m_coder)
        .unwrap()
        .unwrap();

    let events_path = event_log::events_path(&fx.core.app_data_dir, None, m_stop);
    let log = event_log::EventLog::open(events_path.parent().unwrap()).unwrap();
    let submit_source = crate::session::state::StatusSource::InputSubmit.as_str();
    let has_submit_in_log = |entries: &[runner_core::event_log::LogEntry], handle: &str| {
        entries.iter().any(|entry| {
            entry.event.from == handle
                && entry
                    .event
                    .signal_type
                    .as_ref()
                    .is_some_and(|t| t.is_session_status())
                && entry.event.payload.get("source").and_then(|v| v.as_str()) == Some(submit_source)
        })
    };
    let drain_submit_in_channel =
        |rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>, session_id: &str| {
            let mut saw = false;
            while let Ok(ev) = rx.try_recv() {
                if ev.name == "session/status"
                    && ev.payload.get("session_id").and_then(|v| v.as_str()) == Some(session_id)
                    && ev.payload.get("source").and_then(|v| v.as_str()) == Some(submit_source)
                {
                    saw = true;
                }
            }
            saw
        };

    // Baseline: verify a normal live member Enter matches BOTH the log and channel predicates.
    let before_normal_entries = log.read_from(0).unwrap().len();
    let mut channel_rx = fx.core.events.subscribe();
    session_send_key(
        &fx.core,
        SessionSendKeyArgs {
            caller: operator(None),
            session_id: baseline_target.session_id,
            started_at: baseline_target.started_at,
            key: "Enter".into(),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(fx.runtime.take_writes(m_baseline), vec![b"\r".to_vec()]);
    let after_normal_entries = log.read_from(0).unwrap();
    assert!(
        has_submit_in_log(&after_normal_entries[before_normal_entries..], "baseline"),
        "normal member Enter must append `{submit_source}` session_status to events.ndjson"
    );
    assert!(
        drain_submit_in_channel(&mut channel_rx, m_baseline),
        "normal member Enter must emit `{submit_source}` session/status on channel"
    );

    let before_entries = log.read_from(0).unwrap().len();
    let _ = drain_submit_in_channel(&mut channel_rx, m_coder);

    let (entered_rx, release_tx) = fx.runtime.block_next_write(m_coder);
    let core_t = fx.core.clone();
    let target_t = member_target.clone();
    let handle = std::thread::spawn(move || {
        session_send_key(
            &core_t,
            SessionSendKeyArgs {
                caller: operator(None),
                session_id: target_t.session_id,
                started_at: target_t.started_at,
                key: "Enter".into(),
            },
        )
        .unwrap()
    });
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("Enter entered blocked PTY writer");

    session::session_stop(&fx.core, m_coder).unwrap();
    let _ = release_tx.send(());
    let stop_res = handle.join().unwrap();
    assert!(
        matches!(stop_res, Err(SessionOpError::Unknown(_))),
        "expected Unknown after stopping in-flight Enter, got {stop_res:?}"
    );

    let after_entries = log.read_from(0).unwrap();
    assert!(
        !has_submit_in_log(&after_entries[before_entries..], "coder"),
        "stopped in-flight Enter must not append stale `{submit_source}` to events.ndjson: {:?}",
        after_entries[before_entries..]
            .iter()
            .map(|entry| &entry.event)
            .collect::<Vec<_>>()
    );
    assert!(
        !drain_submit_in_channel(&mut channel_rx, m_coder),
        "stopped in-flight Enter must not emit stale session/status `{submit_source}`"
    );

    // Part B: Write closed before dequeue (`WriteFailure::NotStarted`) returns Refused and rolls back
    // BOTH `SessionModel` and `TerminalModel`'s `InputTracker`.
    let chat = fx.start_live_chat("role-coder", None);
    fx.make_agent_idle(&chat);
    fx.feed_and_wait(&chat, b"> ");
    let chat_target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();
    let model = fx.core.sessions.terminal_model(&chat).unwrap();
    let before_guard = model.input_reset_guard();

    fx.core.sessions.set_hold_input_dequeue(&chat, true);
    let core_b = fx.core.clone();
    let target_b = chat_target.clone();
    let handle_b = std::thread::spawn(move || {
        session_send(
            &core_b,
            SessionSendArgs {
                caller: operator(None),
                session_id: target_b.session_id,
                started_at: target_b.started_at,
                payload: SessionSendPayload::Text("never-started".into()),
            },
        )
        .unwrap()
    });
    fx.core.sessions.wait_for_queued_input(&chat, 1);
    fx.core.sessions.close_input_writer_for_test(&chat);

    let not_started_res = handle_b.join().unwrap();
    assert!(
        matches!(not_started_res, Err(SessionOpError::Refused(_))),
        "queued write closed before dequeue must return Refused, got {not_started_res:?}"
    );
    assert!(fx.runtime.take_writes(&chat).is_empty());
    assert_eq!(
        model.input_reset_guard(),
        before_guard,
        "NotStarted must roll back TerminalModel InputTracker"
    );
    assert_eq!(
        fx.core.sessions.delivery_readiness(&chat),
        crate::router::DeliveryReadiness::Ready { idle: true },
        "NotStarted must roll back SessionModel input hold"
    );
    // Subsequent output must not falsely enter Drafting from a leaked pending paste.
    fx.feed_and_wait(&chat, b"unrelated output");
    assert_eq!(
        model.try_input_snapshot().unwrap().observation.state,
        InputState::Idle
    );
}

#[test]
fn raw_writes_stay_byte_only_including_invalid_bytes_inside_paste_markers() {
    use runner_core::protocol::session::SessionActivityState;
    use runner_terminal::input_state::InputState;

    let fx = Fixture::new();
    let chat = fx.start_live_chat("role-coder", None);
    fx.make_agent_idle(&chat);
    fx.feed_and_wait(&chat, b"> ");
    let target = session_resolve_live(&fx.core, operator(None), &chat)
        .unwrap()
        .unwrap();
    let model = fx.core.sessions.terminal_model(&chat).unwrap();

    // 1. Invalid UTF-8 + NUL inside bracketed paste markers: exact bytes written, no UTF-8 decode,
    //    no synthesized submit (agent stays Idle), draft/typing hold engaged.
    let invalid_bracketed = b"\x1b[200~abc\xff\x00def\x1b[201~".to_vec();
    let t0 = Instant::now();
    crate::session::clock::at(t0, 30_000, || {
        let out = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Raw(SessionRawBytes(invalid_bracketed.clone())),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(out.outcome, SessionWriteOutcome::Written);
        assert_eq!(out.bytes_written, invalid_bracketed.len());
        assert_eq!(
            fx.runtime.take_writes(&chat),
            vec![invalid_bracketed.clone()]
        );
        assert_eq!(
            fx.core.sessions.activity_snapshot().get(&chat).copied(),
            Some(SessionActivityState::Idle)
        );
        assert!(matches!(
            fx.core.sessions.delivery_readiness(&chat),
            crate::router::DeliveryReadiness::RecentlyTyping(_)
        ));
    });

    // Follow-up write right after binary bracketed paste is refused while typing settles,
    // without fabricating UTF-8 replacement text into InputTracker.
    let t0_soon = t0 + Duration::from_millis(500);
    crate::session::clock::at(t0_soon, 30_500, || {
        let err = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Text("too-soon-after-binary-paste".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(err, SessionOpError::Refused(ref msg) if msg.contains("settling")),
            "expected settling refusal after binary bracketed paste, got {err:?}"
        );
        assert!(fx.runtime.take_writes(&chat).is_empty());
    });

    // 2. Raw payload containing CR still writes exact bytes and never synthesizes Busy/submission.
    let raw_cr = b"echo hi\r".to_vec();
    let t1 = t0 + Duration::from_secs(10);
    let t2 = t1 + Duration::from_secs(10);
    crate::session::clock::at(t2, 50_000, || {
        let out = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Raw(SessionRawBytes(raw_cr.clone())),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(out.bytes_written, raw_cr.len());
        assert_eq!(fx.runtime.take_writes(&chat), vec![raw_cr.clone()]);
        assert_eq!(
            fx.core.sessions.activity_snapshot().get(&chat).copied(),
            Some(SessionActivityState::Idle)
        );
    });

    // 3. Pure printable ASCII raw preserves draft tracking once echoed so follow-up text paste is refused.
    let t3 = t2 + Duration::from_secs(10);
    crate::session::clock::at(t3, 60_000, || {
        let out = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id.clone(),
                started_at: target.started_at,
                payload: SessionSendPayload::Raw(SessionRawBytes(b"plain raw".to_vec())),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(out.bytes_written, 9);
        assert_eq!(fx.runtime.take_writes(&chat), vec![b"plain raw".to_vec()]);
    });
    fx.feed_and_wait(&chat, b"plain raw");
    let t4 = t3 + Duration::from_secs(10);
    crate::session::clock::at(t4, 70_000, || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if model
                .try_input_snapshot()
                .is_some_and(|s| s.observation.state == InputState::Drafting)
                && fx.core.sessions.delivery_readiness(&chat)
                    == crate::router::DeliveryReadiness::Drafting
            {
                break;
            }
            std::thread::yield_now();
        }
        assert_eq!(
            model.try_input_snapshot().unwrap().observation.state,
            InputState::Drafting
        );
        assert_eq!(
            fx.core.sessions.delivery_readiness(&chat),
            crate::router::DeliveryReadiness::Drafting
        );
        let err = session_send(
            &fx.core,
            SessionSendArgs {
                caller: operator(None),
                session_id: target.session_id,
                started_at: target.started_at,
                payload: SessionSendPayload::Text("over-raw-draft".into()),
            },
        )
        .unwrap()
        .unwrap_err();
        assert!(
            matches!(err, SessionOpError::Refused(ref msg) if msg.contains("draft")),
            "expected draft refusal after echoed printable raw, got {err:?}"
        );
        assert!(fx.runtime.take_writes(&chat).is_empty());
    });

    // 4. Printable non-ASCII Unicode raw (both unbracketed "你好" and bracketed "café") preserves
    //    Drafting, delivery hold, and follow-up refusal past the 2-second typing window without
    //    decoding raw payloads as UTF-8.
    for (raw_payload, echoed_bytes, label) in [
        (
            "你好".as_bytes().to_vec(),
            "你好".as_bytes(),
            "plain-unicode",
        ),
        (
            b"\x1b[200~caf\xc3\xa9\x1b[201~".to_vec(),
            "café".as_bytes(),
            "bracketed-unicode",
        ),
    ] {
        let uchat = fx.start_live_chat("role-coder", None);
        fx.make_agent_idle(&uchat);
        fx.feed_and_wait(&uchat, b"> ");
        let utarget = session_resolve_live(&fx.core, operator(None), &uchat)
            .unwrap()
            .unwrap();
        let umodel = fx.core.sessions.terminal_model(&uchat).unwrap();

        let tu0 = t4 + Duration::from_secs(10);
        crate::session::clock::at(tu0, 80_000, || {
            let out = session_send(
                &fx.core,
                SessionSendArgs {
                    caller: operator(None),
                    session_id: utarget.session_id.clone(),
                    started_at: utarget.started_at,
                    payload: SessionSendPayload::Raw(SessionRawBytes(raw_payload.clone())),
                },
            )
            .unwrap()
            .unwrap();
            assert_eq!(out.bytes_written, raw_payload.len(), "{label}");
            assert_eq!(
                fx.runtime.take_writes(&uchat),
                vec![raw_payload.clone()],
                "{label}"
            );
            assert_eq!(
                fx.core.sessions.activity_snapshot().get(&uchat).copied(),
                Some(SessionActivityState::Idle),
                "{label}"
            );
        });
        fx.feed_and_wait(&uchat, echoed_bytes);
        let tu1 = tu0 + Duration::from_secs(10);
        crate::session::clock::at(tu1, 90_000, || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if umodel
                    .try_input_snapshot()
                    .is_some_and(|s| s.observation.state == InputState::Drafting)
                    && fx.core.sessions.delivery_readiness(&uchat)
                        == crate::router::DeliveryReadiness::Drafting
                {
                    break;
                }
                std::thread::yield_now();
            }
            assert_eq!(
                umodel.try_input_snapshot().unwrap().observation.state,
                InputState::Drafting,
                "{label} should enter Drafting"
            );
            assert_eq!(
                fx.core.sessions.delivery_readiness(&uchat),
                crate::router::DeliveryReadiness::Drafting,
                "{label} must hold inbox delivery past typing window"
            );
            let err = session_send(
                &fx.core,
                SessionSendArgs {
                    caller: operator(None),
                    session_id: utarget.session_id,
                    started_at: utarget.started_at,
                    payload: SessionSendPayload::Text("over-unicode-raw".into()),
                },
            )
            .unwrap()
            .unwrap_err();
            assert!(
                matches!(err, SessionOpError::Refused(ref msg) if msg.contains("draft")),
                "{label}: expected draft refusal past typing window, got {err:?}"
            );
            assert_eq!(fx.runtime.take_writes(&uchat).len(), 0, "{label}");
        });
    }
}

fn drain_event_names(
    rx: &mut tokio::sync::broadcast::Receiver<crate::events::AppEvent>,
) -> Vec<String> {
    let mut names = Vec::new();
    while let Ok(event) = rx.try_recv() {
        names.push(event.name.to_owned());
    }
    names
}

#[test]
fn scoped_session_list_supports_kind_and_archived_filters_with_mission_isolation() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");
    let proj_b = fx.create_project("Beta");

    // Role-backed direct chat (pinned), runtime-only chat (no role), standalone shell.
    let role_chat = fx.start_live_chat("role-coder", Some(&proj_a));
    let tab_role = ulid::Ulid::new().to_string();
    fx.insert_tab(&tab_role, None, &[&role_chat]);
    session::session_pin(&fx.core, &role_chat, true).unwrap();

    let runtime_chat = session::session_start_direct(
        &fx.core,
        DirectLaunch {
            role_id: None,
            runtime: Some(crate::model::Runtime::Codex.key().to_owned()),
            scope: ProjectScope::or_root(Some(proj_b.clone())),
            cols: Some(40),
            rows: Some(6),
            ..Default::default()
        },
    )
    .unwrap()
    .session
    .id;
    let standalone_shell = fx.start_live_shell(Some(&proj_a));

    // Archived direct chat (project A) + defensive archived shell row (must never appear in --archived).
    let archived_chat = "01ARCHIVED_CHAT_0000000001";
    let archived_shell = "01ARCHIVED_SHELL_000000001";
    {
        let conn = fx.core.db.get().unwrap();
        let now = Utc::now();
        let mut row = repo::session::SessionRowDb::new_running(archived_chat.into());
        row.role_id = Some("role-coder".into());
        row.project_id = Some(proj_a.clone());
        row.status = SessionStatus::Stopped;
        row.started_at = Some(now);
        row.stopped_at = Some(now);
        row.archived_at = Some(now);
        row.title = Some("Old parser chat".into());
        row.agent_runtime = Some("codex".into());
        repo::session::insert(&conn, &row).unwrap();

        let mut srow = repo::session::SessionRowDb::new_running(archived_shell.into());
        srow.project_id = Some(proj_a.clone());
        srow.status = SessionStatus::Stopped;
        srow.started_at = Some(now);
        srow.stopped_at = Some(now);
        srow.archived_at = Some(now);
        srow.agent_runtime = Some("shell".into());
        repo::session::insert(&conn, &srow).unwrap();
    }

    // Active mission with member + drawer shell.
    let drawer_shell = fx.start_live_shell(Some(&proj_a));
    let m1 = "01MISSION_LIST_KIND_000001";
    let m1_coder = "01MEM_LIST_KIND_CODER_0001";
    fx.seed_mission(
        m1,
        Some(&proj_a),
        false,
        &[(m1_coder, "slot-lk-1", "role-coder", "coder", true)],
        Some(&[&drawer_shell]),
    );

    // 1. Bare list returns all unarchived sessions across kinds with new fields populated.
    let all = session_list_scoped(&fx.core, operator(None), SessionListFilter::default())
        .unwrap()
        .unwrap();
    let by_id: HashMap<&str, &ScopedSessionEntry> =
        all.iter().map(|e| (e.session_id.as_str(), e)).collect();
    assert!(by_id.contains_key(role_chat.as_str()));
    assert!(by_id.contains_key(runtime_chat.as_str()));
    assert!(by_id.contains_key(standalone_shell.as_str()));
    assert!(by_id.contains_key(drawer_shell.as_str()));
    assert!(by_id.contains_key(m1_coder));
    assert!(!by_id.contains_key(archived_chat));
    assert!(!by_id.contains_key(archived_shell));

    let role_entry = by_id[role_chat.as_str()];
    assert_eq!(role_entry.kind, SessionKind::Chat);
    assert_eq!(role_entry.role_handle.as_deref(), Some("coder"));
    assert_eq!(role_entry.handle, None);
    assert!(role_entry.pinned);
    assert!(role_entry.activity.is_some());

    let rt_entry = by_id[runtime_chat.as_str()];
    assert_eq!(rt_entry.kind, SessionKind::Chat);
    assert_eq!(rt_entry.role_handle, None);
    assert_eq!(rt_entry.handle, None);
    assert!(!rt_entry.pinned);

    let shell_entry = by_id[standalone_shell.as_str()];
    assert_eq!(shell_entry.kind, SessionKind::Shell);
    assert_eq!(shell_entry.role_handle, None);
    assert_eq!(shell_entry.handle, None);
    assert_eq!(shell_entry.activity, None);

    let mem_entry = by_id[m1_coder];
    assert_eq!(mem_entry.kind, SessionKind::Member);
    assert_eq!(mem_entry.role_handle.as_deref(), Some("coder"));
    assert_eq!(mem_entry.handle.as_deref(), Some("coder"));
    assert_eq!(mem_entry.mission_id.as_deref(), Some(m1));

    // 2. --kind filtering across chat / member / shell.
    for (kind, expected_ids) in [
        (
            SessionKind::Chat,
            vec![role_chat.as_str(), runtime_chat.as_str()],
        ),
        (SessionKind::Member, vec![m1_coder]),
        (
            SessionKind::Shell,
            vec![standalone_shell.as_str(), drawer_shell.as_str()],
        ),
    ] {
        let filtered = session_list_scoped(
            &fx.core,
            operator(None),
            SessionListFilter {
                kind: Some(kind),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(filtered.len(), expected_ids.len(), "kind={kind:?}");
        for id in expected_ids {
            assert!(filtered.iter().any(|e| e.session_id == id), "missing {id}");
        }
    }

    // 3. --archived lists archived direct chats only (defensively excludes shells) and honors --project / --search / --kind chat.
    let archived = session_list_scoped(
        &fx.core,
        operator(None),
        SessionListFilter {
            archived: true,
            kind: Some(SessionKind::Chat),
            project: Some("Alpha".into()),
            search: Some("parser".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].session_id, archived_chat);
    assert_eq!(archived[0].kind, SessionKind::Chat);
    assert_eq!(archived[0].activity, None);

    // --archived conflicts with --live, --mission, --tab, and non-chat --kind.
    for bad_filter in [
        SessionListFilter {
            archived: true,
            live: true,
            ..Default::default()
        },
        SessionListFilter {
            archived: true,
            mission: Some(m1.into()),
            ..Default::default()
        },
        SessionListFilter {
            archived: true,
            tab: Some(tab_role.clone()),
            ..Default::default()
        },
        SessionListFilter {
            archived: true,
            kind: Some(SessionKind::Member),
            ..Default::default()
        },
        SessionListFilter {
            archived: true,
            kind: Some(SessionKind::Shell),
            ..Default::default()
        },
    ] {
        let err = session_list_scoped(&fx.core, operator(None), bad_filter)
            .unwrap()
            .unwrap_err();
        assert!(matches!(err, SessionOpError::Usage(_)), "{err:?}");
    }

    // 4. Inside a mission: sees only own member & drawer shell, refuses --archived.
    let mission_caller = member_caller(m1, "coder", Some(m1_coder));
    let visible_in_mission = session_list_scoped(
        &fx.core,
        mission_caller.clone(),
        SessionListFilter::default(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(visible_in_mission.len(), 2);
    assert!(visible_in_mission.iter().any(|e| e.session_id == m1_coder));
    assert!(visible_in_mission
        .iter()
        .any(|e| e.session_id == drawer_shell));

    let chats_in_mission = session_list_scoped(
        &fx.core,
        mission_caller.clone(),
        SessionListFilter {
            kind: Some(SessionKind::Chat),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(chats_in_mission.is_empty());

    let archived_in_mission = session_list_scoped(
        &fx.core,
        mission_caller,
        SessionListFilter {
            archived: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(archived_in_mission, SessionOpError::Refused(_)),
        "{archived_in_mission:?}"
    );
}

#[test]
fn scoped_session_show_normalizes_kinds_titles_lifecycles_and_privacy() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");

    // 1. Live direct chat with title=None, persisted live_title="D", secret env in LaunchDefinition.
    let chat = fx.start_live_chat("role-coder", Some(&proj_a));
    let tab_id = ulid::Ulid::new().to_string();
    fx.insert_tab(&tab_id, None, &[&chat]);
    {
        let conn = fx.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET title = NULL, live_title = 'D', agent_session_key = 'key-abc' WHERE id = ?1",
            [&chat],
        )
        .unwrap();
        let mut def = repo::session::get_row(&conn, &chat)
            .unwrap()
            .unwrap()
            .launch_definition
            .unwrap();
        def.command = "codex-custom".into();
        def.env
            .insert("TOP_SECRET".into(), "NEVER_LEAK_1797".into());
        repo::session::set_launch(&conn, &chat, "codex", &def).unwrap();
    }
    let chat_prefix = unique_prefix(&chat, &[]);
    let show_chat = session_show_scoped(&fx.core, operator(None), Some(&chat_prefix))
        .unwrap()
        .unwrap();
    assert_eq!(show_chat.session_id, chat);
    assert_eq!(show_chat.kind, SessionKind::Chat);
    // Astra note (a): title stays null and separate from live_title="D".
    assert_eq!(show_chat.title, None);
    assert_eq!(show_chat.live_title.as_deref(), Some("D"));
    assert_eq!(show_chat.command.as_deref(), Some("codex-custom"));
    assert_eq!(show_chat.role_handle.as_deref(), Some("coder"));
    assert_eq!(show_chat.tab_id.as_deref(), Some(tab_id.as_str()));
    assert_eq!(show_chat.project_id.as_deref(), Some(proj_a.as_str()));
    assert_eq!(show_chat.project_name.as_deref(), Some("Alpha"));
    assert_eq!(show_chat.agent_session_key.as_deref(), Some("key-abc"));
    assert_eq!(show_chat.live_cwd, None);
    assert_eq!(show_chat.has_foreground_process, None);
    let show_json = serde_json::to_string(&show_chat).unwrap();
    assert!(!show_json.contains("NEVER_LEAK_1797"));
    let parsed: serde_json::Value = serde_json::from_str(&show_json).unwrap();
    assert_eq!(
        parsed["execution_target"],
        serde_json::json!({"type": "native"})
    );

    // Ignored raw OSC title on an agent chat must not override persisted row.live_title.
    let unkeyed_chat = fx.start_live_chat("role-coder", Some(&proj_a));
    fx.runtime
        .send_output(&unkeyed_chat, b"\x1b]2;unfiltered-raw-osc\x07");
    fx.feed_and_wait(&unkeyed_chat, b"hello");
    {
        let conn = fx.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET title = NULL, live_title = NULL WHERE id = ?1",
            [&unkeyed_chat],
        )
        .unwrap();
    }
    let show_unfiltered = session_show_scoped(&fx.core, operator(None), Some(&unkeyed_chat))
        .unwrap()
        .unwrap();
    assert_eq!(show_unfiltered.title, None);
    assert_eq!(show_unfiltered.live_title, None);

    // 2. Persisted stopped and crashed chats without live state (Astra note (b)).
    let stopped_id = "01SHOW_STOPPED_00000000001";
    let crashed_id = "01SHOW_CRASHED_00000000001";
    {
        let conn = fx.core.db.get().unwrap();
        let now = Utc::now();
        for (id, status) in [
            (stopped_id, SessionStatus::Stopped),
            (crashed_id, SessionStatus::Crashed),
        ] {
            let mut row = repo::session::SessionRowDb::new_running(id.into());
            row.role_id = Some("role-coder".into());
            row.project_id = Some(proj_a.clone());
            row.status = status;
            row.started_at = Some(now);
            row.stopped_at = Some(now);
            row.agent_runtime = Some("codex".into());
            repo::session::insert(&conn, &row).unwrap();
        }
    }
    let show_stopped = session_show_scoped(&fx.core, operator(None), Some(stopped_id))
        .unwrap()
        .unwrap();
    assert_eq!(show_stopped.status, SessionStatus::Stopped);
    assert_eq!(
        show_stopped.lifecycle,
        runner_core::protocol::Lifecycle::Stopped
    );
    assert_eq!(
        show_stopped.agent_status.lifecycle,
        runner_core::protocol::Lifecycle::Stopped
    );
    assert_eq!(show_stopped.activity, None);

    let show_crashed = session_show_scoped(&fx.core, operator(None), Some(crashed_id))
        .unwrap()
        .unwrap();
    assert_eq!(show_crashed.status, SessionStatus::Crashed);
    assert_eq!(
        show_crashed.lifecycle,
        runner_core::protocol::Lifecycle::Error
    );
    assert_eq!(
        show_crashed.agent_status.lifecycle,
        runner_core::protocol::Lifecycle::Error
    );
    assert_eq!(show_crashed.activity, None);

    // 3. Live shell surfaces live_cwd via OSC 7 and has_foreground_process.
    let shell = fx.start_live_shell(Some(&proj_a));
    fx.runtime.send_output(
        &shell,
        b"\x1b]7;file://localhost/tmp/shell-sub\x07\x1b]2;vim\x07",
    );
    fx.feed_and_wait(&shell, b"ready");
    let show_shell = session_show_scoped(&fx.core, operator(None), Some(&shell))
        .unwrap()
        .unwrap();
    assert_eq!(show_shell.kind, SessionKind::Shell);
    assert_eq!(show_shell.live_title.as_deref(), Some("vim"));
    assert_eq!(show_shell.live_cwd.as_deref(), Some("/tmp/shell-sub"));
    assert!(show_shell.has_foreground_process.is_some());
    assert_eq!(show_shell.activity, None);
    assert!(!show_shell.resumable);
    assert!(!show_shell.forkable);

    // 4. Implicit RUNNER_SESSION_ID matches strictly exact-only (never as prefix).
    let implicit_exact = session_show_scoped(&fx.core, operator(Some(&chat)), None)
        .unwrap()
        .unwrap();
    assert_eq!(implicit_exact.session_id, chat);
    let chat_unique_prefix = unique_prefix(&chat, &[&unkeyed_chat, stopped_id, crashed_id, &shell]);
    let implicit_prefix = session_show_scoped(&fx.core, operator(Some(&chat_unique_prefix)), None)
        .unwrap()
        .unwrap_err();
    assert!(matches!(implicit_prefix, SessionOpError::Usage(_)));

    // 5. Archived direct chat + archived mission member: exact works off-bus, prefix rejected, mission caller refused.
    let archived_direct = "01SHOW_ARCHIVED_DIRECT_001";
    {
        let conn = fx.core.db.get().unwrap();
        let now = Utc::now();
        let mut row = repo::session::SessionRowDb::new_running(archived_direct.into());
        row.role_id = Some("role-coder".into());
        row.status = SessionStatus::Stopped;
        row.started_at = Some(now);
        row.stopped_at = Some(now);
        row.archived_at = Some(now);
        row.agent_runtime = Some("codex".into());
        repo::session::insert(&conn, &row).unwrap();
    }
    let m_arch = "01MISSION_SHOW_ARCHIVED_01";
    let m_arch_mem = "01MEM_SHOW_ARCHIVED_000001";
    fx.seed_mission(
        m_arch,
        Some(&proj_a),
        true,
        &[(m_arch_mem, "slot-sa-1", "role-coder", "coder", false)],
        None,
    );

    let show_arch_direct = session_show_scoped(&fx.core, operator(None), Some(archived_direct))
        .unwrap()
        .unwrap();
    assert!(show_arch_direct.archived_at.is_some());
    let show_arch_mem = session_show_scoped(&fx.core, operator(None), Some(m_arch_mem))
        .unwrap()
        .unwrap();
    assert_eq!(show_arch_mem.kind, SessionKind::Member);
    assert!(
        show_arch_mem.archived_at.is_some(),
        "archived mission member must inherit parent mission's archived_at"
    );
    assert!(matches!(
        session_show_scoped(&fx.core, operator(None), Some(&archived_direct[..14]))
            .unwrap()
            .unwrap_err(),
        SessionOpError::Usage(_)
    ));
    assert!(matches!(
        session_show_scoped(&fx.core, operator(None), Some(&m_arch_mem[..14]))
            .unwrap()
            .unwrap_err(),
        SessionOpError::Usage(_)
    ));
    // Operator restarting a member of an archived mission is refused cleanly.
    assert!(matches!(
        session_restart_scoped(&fx.core, operator(None), m_arch_mem)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(ref msg) if msg.contains("archived")
    ));

    // Mission caller can see own member/drawer, never foreign or archived sessions.
    let m_active = "01MISSION_SHOW_ACTIVE_0001";
    let m_active_mem = "01MEM_SHOW_ACTIVE_00000001";
    let m_drawer = fx.start_live_shell(Some(&proj_a));
    fx.seed_mission(
        m_active,
        Some(&proj_a),
        false,
        &[(m_active_mem, "slot-act-1", "role-coder", "coder", true)],
        Some(&[&m_drawer]),
    );
    let m_caller = member_caller(m_active, "coder", Some(m_active_mem));
    assert_eq!(
        session_show_scoped(&fx.core, m_caller.clone(), None)
            .unwrap()
            .unwrap()
            .session_id,
        m_active_mem
    );
    let m_drawer_prefix = unique_prefix(&m_drawer, &[m_active_mem]);
    assert_eq!(
        session_show_scoped(&fx.core, m_caller.clone(), Some(&m_drawer_prefix))
            .unwrap()
            .unwrap()
            .session_id,
        m_drawer
    );
    for forbidden in [chat.as_str(), archived_direct, m_arch_mem] {
        assert!(
            matches!(
                session_show_scoped(&fx.core, m_caller.clone(), Some(forbidden))
                    .unwrap()
                    .unwrap_err(),
                SessionOpError::Usage(_)
            ),
            "mission caller must not view {forbidden}"
        );
    }
}

#[test]
fn scoped_session_start_and_tab_placement_handle_repair_fast_exit_and_raw_shell_invariance() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");
    let proj_node_id = {
        let mut conn = fx.core.db.get().unwrap();
        let nodes = repo::node::list_with_repair(&mut conn).unwrap();
        nodes
            .into_iter()
            .find(|n| n.node_type == NodeType::Project && n.ref_id.as_deref() == Some(&proj_a))
            .unwrap()
            .id
    };

    // 1. Normal chat start and standalone --shell start create single-pane tabs under project node
    //    and emit `chat/layout-changed`.
    let mut events = fx.core.events.subscribe();
    let chat_out = session_start_scoped(
        &fx.core,
        ScopedSessionStartArgs {
            caller: operator(None),
            target: ScopedSessionStartTarget::Role {
                role_id: "role-coder".into(),
                model: None,
                effort: None,
                speed: None,
                initial_prompt: None,
                execution_target: None,
            },
            project_id: Some(proj_a.clone()),
            cwd: None,
            worktree: None,
            scope: None,
            cols: Some(40),
            rows: Some(6),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(chat_out.kind, SessionKind::Chat);
    assert!(chat_out.tab_id.is_some());
    assert!(chat_out.pane_id.is_some());
    assert!(drain_event_names(&mut events).contains(&"chat/layout-changed".to_owned()));
    {
        let conn = fx.core.db.get().unwrap();
        let tab = repo::node::find_for_session(&conn, &chat_out.session_id)
            .unwrap()
            .expect("chat tab created");
        assert_eq!(tab.id, chat_out.tab_id.as_deref().unwrap());
        assert_eq!(tab.parent_id.as_deref(), Some(proj_node_id.as_str()));
    }

    let _ = drain_event_names(&mut events);
    let shell_out = session_start_scoped(
        &fx.core,
        ScopedSessionStartArgs {
            caller: operator(None),
            target: ScopedSessionStartTarget::Shell,
            project_id: Some(proj_a.clone()),
            cwd: None,
            worktree: None,
            scope: None,
            cols: Some(40),
            rows: Some(6),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(shell_out.kind, SessionKind::Shell);
    assert_eq!(shell_out.runtime, "shell");
    assert!(shell_out.tab_id.is_some());
    assert!(shell_out.pane_id.is_some());
    assert!(drain_event_names(&mut events).contains(&"chat/layout-changed".to_owned()));

    // 2. Concurrent `node_list` repair before placement: reuses repaired tab, returns actual
    //    (tab_id, pane_id), creates NO duplicate tab, and emits NO extra `chat/layout-changed`.
    let repaired_tab_info = Mutex::new(None::<(String, String)>);
    let _ = drain_event_names(&mut events);
    let repaired_out = session_start_scoped_with_hook(
        &fx.core,
        ScopedSessionStartArgs {
            caller: operator(None),
            target: ScopedSessionStartTarget::Shell,
            project_id: Some(proj_a.clone()),
            cwd: None,
            worktree: None,
            scope: None,
            cols: Some(40),
            rows: Some(6),
        },
        |sid| {
            let nodes = crate::ops::node::node_list(&fx.core).unwrap();
            let tab = nodes
                .iter()
                .find(|n| {
                    n.node_type == NodeType::Tab
                        && PaneLayout::from_node_row(n)
                            .ok()
                            .is_some_and(|l| l.session_ids().iter().any(|s| s == sid))
                })
                .expect("node_list repair created tab");
            let pane_id = PaneLayout::from_node_row(tab)
                .unwrap()
                .root
                .leaves()
                .into_iter()
                .find(|l| l.session_id.as_deref() == Some(sid))
                .unwrap()
                .id
                .clone();
            *repaired_tab_info.lock().unwrap() = Some((tab.id.clone(), pane_id));
            // Drain any events emitted before placement transaction runs.
            let _ = drain_event_names(&mut events);
        },
    )
    .unwrap()
    .unwrap();
    let (expected_tab, expected_pane) = repaired_tab_info.into_inner().unwrap().unwrap();
    assert_eq!(repaired_out.tab_id.as_deref(), Some(expected_tab.as_str()));
    assert_eq!(
        repaired_out.pane_id.as_deref(),
        Some(expected_pane.as_str())
    );
    assert!(!drain_event_names(&mut events).contains(&"chat/layout-changed".to_owned()));
    {
        let conn = fx.core.db.get().unwrap();
        let tab_count = repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|n| {
                n.node_type == NodeType::Tab
                    && PaneLayout::from_node_row(n)
                        .ok()
                        .is_some_and(|l| l.session_ids().contains(&repaired_out.session_id))
            })
            .count();
        assert_eq!(tab_count, 1, "must never duplicate repaired tab");
    }

    // 3. Fast-exited / removed shell row before placement: no ghost tab, returns (None, None).
    let _ = drain_event_names(&mut events);
    let exited_out = session_start_scoped_with_hook(
        &fx.core,
        ScopedSessionStartArgs {
            caller: operator(None),
            target: ScopedSessionStartTarget::Shell,
            project_id: Some(proj_a.clone()),
            cwd: None,
            worktree: None,
            scope: None,
            cols: Some(40),
            rows: Some(6),
        },
        |sid| {
            session::session_close(&fx.core, sid).unwrap();
            let _ = drain_event_names(&mut events);
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(exited_out.tab_id, None);
    assert_eq!(exited_out.pane_id, None);
    assert!(!drain_event_names(&mut events).contains(&"chat/layout-changed".to_owned()));
    {
        let conn = fx.core.db.get().unwrap();
        assert!(repo::node::find_for_session(&conn, &exited_out.session_id)
            .unwrap()
            .is_none());
    }

    // 4. Raw `session_start_shell_in` still creates NO tab node (safe for mission drawers & splits).
    let raw_shell = fx.start_live_shell(Some(&proj_a));
    {
        let conn = fx.core.db.get().unwrap();
        assert!(repo::node::find_for_session(&conn, &raw_shell)
            .unwrap()
            .is_none());
    }

    // 5. Shared atomic placement helper works identically for fork placement (reuse & create).
    let fork_like = fx.start_live_chat("role-coder", Some(&proj_a));
    let created =
        ensure_single_pane_tab_for_direct_session_with_hook(&fx.core, &fork_like, |_| {}).unwrap();
    let reused =
        ensure_single_pane_tab_for_direct_session_with_hook(&fx.core, &fork_like, |_| {}).unwrap();
    assert!(created.tab_id.is_some());
    assert_eq!(created.tab_id, reused.tab_id);
    assert_eq!(created.pane_id, reused.pane_id);

    // 6. Mission caller refused on session_start_scoped.
    let err = session_start_scoped(
        &fx.core,
        ScopedSessionStartArgs {
            caller: member_caller("01M1", "coder", None),
            target: ScopedSessionStartTarget::Shell,
            project_id: None,
            cwd: None,
            worktree: None,
            scope: None,
            cols: None,
            rows: None,
        },
    )
    .unwrap()
    .unwrap_err();
    assert!(matches!(err, SessionOpError::Refused(_)));
}

#[test]
fn scoped_session_stop_handles_shells_tabs_idempotency_and_drawer_recheck() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");
    let proj_b = fx.create_project("Beta");

    // 1. Operator stopping standalone shell closes row & tab cleanly.
    let standalone = session_start_scoped(
        &fx.core,
        ScopedSessionStartArgs {
            caller: operator(None),
            target: ScopedSessionStartTarget::Shell,
            project_id: Some(proj_a.clone()),
            cwd: None,
            worktree: None,
            scope: None,
            cols: Some(40),
            rows: Some(6),
        },
    )
    .unwrap()
    .unwrap();
    let standalone_prefix = unique_prefix(&standalone.session_id, &[]);
    session_stop_scoped(&fx.core, operator(None), &standalone_prefix)
        .unwrap()
        .unwrap();
    {
        let conn = fx.core.db.get().unwrap();
        assert!(repo::session::get_row(&conn, &standalone.session_id)
            .unwrap()
            .is_none());
        assert!(
            repo::node::get(&conn, standalone.tab_id.as_deref().unwrap())
                .unwrap()
                .is_none()
        );
    }

    // 2. Operator stopping split-pane shell removes only its pane and preserves surviving chat pane.
    let survivor_chat = fx.start_live_chat("role-coder", Some(&proj_a));
    let split_shell = fx.start_live_shell(Some(&proj_a));
    let split_tab = ulid::Ulid::new().to_string();
    fx.insert_tab(&split_tab, None, &[&survivor_chat, &split_shell]);
    session_stop_scoped(&fx.core, operator(None), &split_shell)
        .unwrap()
        .unwrap();
    {
        let conn = fx.core.db.get().unwrap();
        assert!(repo::session::get_row(&conn, &split_shell)
            .unwrap()
            .is_none());
        let tab = repo::node::get(&conn, &split_tab)
            .unwrap()
            .expect("split tab survives");
        let layout = PaneLayout::from_node_row(&tab).unwrap();
        assert!(layout.session_ids().contains(&survivor_chat));
        assert!(!layout.session_ids().contains(&split_shell));
    }

    // 3. Operator stopping chat leaves it resumable & idempotent; raw ops::session::session_stop
    //    on a resume_on_launch shell leaves the row intact (unlike session_close).
    session_stop_scoped(&fx.core, operator(None), &survivor_chat)
        .unwrap()
        .unwrap();
    session_stop_scoped(&fx.core, operator(None), &survivor_chat)
        .unwrap()
        .unwrap();
    {
        let conn = fx.core.db.get().unwrap();
        let row = repo::session::get_row(&conn, &survivor_chat)
            .unwrap()
            .unwrap();
        assert_eq!(row.status, SessionStatus::Stopped);
    }
    let raw_stop_shell = fx.start_live_shell(Some(&proj_a));
    {
        let mut conn = fx.core.db.get().unwrap();
        repo::session::mark_running_for_resume_on_launch(&mut conn).unwrap();
    }
    session::session_stop(&fx.core, &raw_stop_shell).unwrap();
    {
        let conn = fx.core.db.get().unwrap();
        let row = repo::session::get_row(&conn, &raw_stop_shell)
            .unwrap()
            .expect("raw session_stop must keep resume_on_launch shell row intact");
        assert!(row.resume_on_launch);
    }

    // 4. Mission caller stopping own drawer shell succeeds; sibling member refused.
    let m1 = "01MISSION_STOP_SCOPE_00001";
    let m1_coder = "01MEM_STOP_CODER_000000001";
    let m1_rev = "01MEM_STOP_REV_00000000001";
    let ok_drawer = fx.start_live_shell(Some(&proj_a));
    let race_stale = fx.start_live_shell(Some(&proj_a));
    let race_moved = fx.start_live_shell(Some(&proj_a));
    let race_tabbed = fx.start_live_shell(Some(&proj_a));
    let race_slots_only_tab = fx.start_live_shell(Some(&proj_a));
    fx.seed_mission(
        m1,
        Some(&proj_a),
        false,
        &[
            (m1_coder, "slot-st-1", "role-coder", "coder", true),
            (m1_rev, "slot-st-2", "role-reviewer", "reviewer", true),
        ],
        Some(&[
            &ok_drawer,
            &race_stale,
            &race_moved,
            &race_tabbed,
            &race_slots_only_tab,
        ]),
    );
    let m_caller = member_caller(m1, "coder", Some(m1_coder));

    // Sibling member refused.
    assert!(matches!(
        session_stop_scoped(&fx.core, m_caller.clone(), m1_rev)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));

    // Own drawer shell closes cleanly and disappears from mission drawer layout.
    session_stop_scoped(&fx.core, m_caller.clone(), &ok_drawer)
        .unwrap()
        .unwrap();
    {
        let conn = fx.core.db.get().unwrap();
        assert!(repo::session::get_row(&conn, &ok_drawer).unwrap().is_none());
        let m_node = repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.node_type == NodeType::Mission && n.ref_id.as_deref() == Some(m1))
            .unwrap();
        let layout = MissionLayout::from_node_row(&m_node).unwrap();
        assert!(!layout.drawer.shells().iter().any(|s| s == &ok_drawer));
    }

    // 5. Drawer-ownership recheck right before `session_close` fails closed without killing shell:
    //    (a) stale drawer claim (removed from drawer), (b) cross-project move, (c) added to saved tab.
    let err_stale = session_stop_scoped_with_hook(&fx.core, m_caller.clone(), &race_stale, || {
        let conn = fx.core.db.get().unwrap();
        let mut m_node = repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .find(|n| n.node_type == NodeType::Mission && n.ref_id.as_deref() == Some(m1))
            .unwrap();
        let mut layout = MissionLayout::from_node_row(&m_node).unwrap();
        layout.drawer.remove(&race_stale);
        m_node.layout = Some(layout.serialize().unwrap());
        repo::node::upsert(&conn, &m_node).unwrap();
    })
    .unwrap()
    .unwrap_err();
    assert!(matches!(err_stale, SessionOpError::Refused(_)));
    assert!(fx.core.sessions.session_live(&race_stale));

    let err_moved = session_stop_scoped_with_hook(&fx.core, m_caller.clone(), &race_moved, || {
        let conn = fx.core.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET project_id = ?2 WHERE id = ?1",
            [&race_moved, &proj_b],
        )
        .unwrap();
    })
    .unwrap()
    .unwrap_err();
    assert!(matches!(err_moved, SessionOpError::Refused(_)));
    assert!(fx.core.sessions.session_live(&race_moved));

    let err_tabbed =
        session_stop_scoped_with_hook(&fx.core, m_caller.clone(), &race_tabbed, || {
            let tid = ulid::Ulid::new().to_string();
            fx.insert_tab(&tid, None, &[&race_tabbed]);
        })
        .unwrap()
        .unwrap_err();
    assert!(matches!(err_tabbed, SessionOpError::Refused(_)));
    assert!(fx.core.sessions.session_live(&race_tabbed));

    // (d) Conflicting slots-only saved tab (lacking tree/preset so PaneLayout decode fails,
    //     while repo::node::session_ids still reports it) must also fail closed without closing.
    let err_slots_only =
        session_stop_scoped_with_hook(&fx.core, m_caller, &race_slots_only_tab, || {
            let conn = fx.core.db.get().unwrap();
            let node = NodeRow {
                id: ulid::Ulid::new().to_string(),
                parent_id: None,
                position: 99,
                node_type: NodeType::Tab,
                name: Some("Slots-only conflict".into()),
                ref_id: None,
                layout: Some(format!(r#"{{"slots":["{race_slots_only_tab}"]}}"#)),
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: None,
                created_at: Utc::now().to_rfc3339(),
            };
            repo::node::upsert(&conn, &node).unwrap();
        })
        .unwrap()
        .unwrap_err();
    assert!(matches!(err_slots_only, SessionOpError::Refused(_)));
    assert!(fx.core.sessions.session_live(&race_slots_only_tab));
}

#[test]
fn scoped_parity_verbs_ambiguity_wrong_kinds_and_mission_link_isolation() {
    let fx = Fixture::new();
    let proj_a = fx.create_project("Alpha");

    // Seed two sessions sharing prefix "01AMBIG_PFX_" across different kinds (chat + shell)
    // plus a live chat, shell, and mission with member.
    let ambig_chat = "01AMBIG_PFX_CHAT_000000001";
    let ambig_shell = "01AMBIG_PFX_SHELL_00000001";
    let arch_chat = "01UNARCH_PFX_CHAT_00000001";
    {
        let conn = fx.core.db.get().unwrap();
        let now = Utc::now();
        for (id, rt, archived) in [
            (ambig_chat, "codex", false),
            (ambig_shell, "shell", false),
            (arch_chat, "codex", true),
        ] {
            let mut row = repo::session::SessionRowDb::new_running(id.into());
            row.role_id = (rt != "shell").then(|| "role-coder".into());
            row.project_id = Some(proj_a.clone());
            row.status = SessionStatus::Stopped;
            row.started_at = Some(now);
            row.stopped_at = Some(now);
            row.archived_at = archived.then_some(now);
            row.title = Some(format!("Title {id}"));
            row.agent_runtime = Some(rt.into());
            repo::session::insert(&conn, &row).unwrap();
        }
    }
    let live_chat = fx.start_live_chat("role-coder", Some(&proj_a));
    let live_shell = fx.start_live_shell(Some(&proj_a));
    let m1 = "01MISSION_PARITY_000000001";
    let m1_coder = "01MEM_PARITY_CODER_0000001";
    fx.seed_mission(
        m1,
        Some(&proj_a),
        false,
        &[(m1_coder, "slot-par-1", "role-coder", "coder", true)],
        None,
    );

    // 1. Ambiguous prefix across visible kinds exits Usage and mutates nothing.
    for err in [
        session_show_scoped(&fx.core, operator(None), Some("01AMBIG_PFX_"))
            .unwrap()
            .unwrap_err(),
        session_stop_scoped(&fx.core, operator(None), "01AMBIG_PFX_")
            .unwrap()
            .unwrap_err(),
        session_rename_scoped(&fx.core, operator(None), "01AMBIG_PFX_", "Nope".into())
            .unwrap()
            .unwrap_err(),
        session_pin_scoped(&fx.core, operator(None), "01AMBIG_PFX_", true)
            .unwrap()
            .unwrap_err(),
        session_archive_scoped(&fx.core, operator(None), "01AMBIG_PFX_", false)
            .unwrap()
            .unwrap_err(),
    ] {
        assert!(
            matches!(err, SessionOpError::Usage(ref msg) if msg.contains(ambig_chat) && msg.contains(ambig_shell)),
            "{err:?}"
        );
    }
    {
        let conn = fx.core.db.get().unwrap();
        let row = repo::session::get_row(&conn, ambig_chat).unwrap().unwrap();
        assert_eq!(
            row.title.as_deref(),
            Some("Title 01AMBIG_PFX_CHAT_000000001")
        );
        assert!(row.pinned_at.is_none());
        assert!(row.archived_at.is_none());
    }

    // 2. Rename, pin, unpin on direct chat succeed; blank rename/fork title rejected;
    //    wrong kinds (member, shell) and archived chat refused.
    let live_chat_prefix = unique_prefix(
        &live_chat,
        &[ambig_chat, ambig_shell, arch_chat, &live_shell, m1_coder],
    );
    let renamed = session_rename_scoped(
        &fx.core,
        operator(None),
        &live_chat_prefix,
        "  My Title ".into(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(renamed.session_id, live_chat);
    assert_eq!(renamed.title, "My Title");
    assert!(matches!(
        session_rename_scoped(&fx.core, operator(None), &live_chat, "   ".into())
            .unwrap()
            .unwrap_err(),
        SessionOpError::Usage(_)
    ));

    let pinned = session_pin_scoped(&fx.core, operator(None), &live_chat_prefix, true)
        .unwrap()
        .unwrap();
    assert!(pinned.pinned);
    let unpinned = session_pin_scoped(&fx.core, operator(None), &live_chat_prefix, false)
        .unwrap()
        .unwrap();
    assert!(!unpinned.pinned);

    for bad_target in [m1_coder, live_shell.as_str(), arch_chat] {
        assert!(matches!(
            session_rename_scoped(&fx.core, operator(None), bad_target, "X".into())
                .unwrap()
                .unwrap_err(),
            SessionOpError::Refused(_)
        ));
        assert!(matches!(
            session_pin_scoped(&fx.core, operator(None), bad_target, true)
                .unwrap()
                .unwrap_err(),
            SessionOpError::Refused(_)
        ));
        assert!(matches!(
            session_fork_scoped(&fx.core, operator(None), bad_target, None)
                .unwrap()
                .unwrap_err(),
            SessionOpError::Refused(_)
        ));
    }

    // Blank fork --title and unkeyed direct chat refused cleanly.
    assert!(matches!(
        session_fork_scoped(&fx.core, operator(None), &live_chat, Some("  ".into()))
            .unwrap()
            .unwrap_err(),
        SessionOpError::Usage(_)
    ));
    assert!(matches!(
        session_fork_scoped(&fx.core, operator(None), &live_chat, None)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(ref msg) if msg.contains("conversation key")
    ));

    // Wrong kinds on resume/restart/archive.
    assert!(matches!(
        session_resume_scoped(&fx.core, operator(None), &live_shell)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        session_resume_scoped(&fx.core, operator(None), arch_chat)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        session_restart_scoped(&fx.core, operator(None), &live_chat)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        session_restart_scoped(&fx.core, operator(None), &live_shell)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        session_archive_scoped(&fx.core, operator(None), m1_coder, false)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        session_archive_scoped(&fx.core, operator(None), &live_shell, false)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));

    // 3. Unarchive resolves archived direct chats by unique prefix, refuses active/member/shell.
    assert!(matches!(
        session_unarchive_scoped(&fx.core, operator(None), &live_chat)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        session_unarchive_scoped(&fx.core, operator(None), m1_coder)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        session_unarchive_scoped(&fx.core, operator(None), &live_shell)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    let unarchived = session_unarchive_scoped(&fx.core, operator(None), "01UNARCH_PFX_")
        .unwrap()
        .unwrap();
    assert_eq!(unarchived.session_id, arch_chat);
    {
        let conn = fx.core.db.get().unwrap();
        assert!(repo::session::get_row(&conn, arch_chat)
            .unwrap()
            .unwrap()
            .archived_at
            .is_none());
    }

    // 4. mission_link_scoped: operator explicit prefix & implicit exact work, implicit prefix rejected,
    //    mission caller refused with zero link/report mutation.
    let m_caller = member_caller(m1, "coder", Some(m1_coder));
    assert!(matches!(
        mission_link_scoped(&fx.core, m_caller.clone(), m1, Some(&live_chat), true)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    assert!(matches!(
        mission_link_scoped(&fx.core, m_caller.clone(), m1, None, true)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));
    {
        let conn = fx.core.db.get().unwrap();
        let m = repo::mission::get(&conn, m1).unwrap().unwrap();
        assert!(m.linked_chat.is_none());
    }

    // Operator implicit prefix rejected with Usage.
    assert!(matches!(
        mission_link_scoped(&fx.core, operator(Some(&live_chat_prefix)), m1, None, false)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Usage(_)
    ));
    // Operator implicit exact links mission.
    let linked = mission_link_scoped(&fx.core, operator(Some(&live_chat)), m1, None, false)
        .unwrap()
        .unwrap();
    assert_eq!(
        linked.linked_chat.as_ref().map(|c| c.session_id.as_str()),
        Some(live_chat.as_str())
    );
    // Operator explicit prefix re-links mission with no_report=true.
    let relinked = mission_link_scoped(&fx.core, operator(None), m1, Some(&live_chat_prefix), true)
        .unwrap()
        .unwrap();
    assert_eq!(
        relinked
            .linked_chat
            .as_ref()
            .map(|c| (c.session_id.as_str(), c.reports)),
        Some((live_chat.as_str(), false))
    );

    // 5. Archive with_missions archives linked mission and returns archived_mission_ids; repeated archive refused.
    let archived_with = session_archive_scoped(&fx.core, operator(None), &live_chat_prefix, true)
        .unwrap()
        .unwrap();
    assert_eq!(archived_with.session_id, live_chat);
    assert_eq!(
        archived_with.archived_mission_ids,
        Some(vec![m1.to_owned()])
    );
    assert!(matches!(
        session_archive_scoped(&fx.core, operator(None), &live_chat, false)
            .unwrap()
            .unwrap_err(),
        SessionOpError::Refused(_)
    ));

    // 6. Mission caller refused on all operator-only lifecycle verbs.
    for err in [
        session_resume_scoped(&fx.core, m_caller.clone(), ambig_chat)
            .unwrap()
            .unwrap_err(),
        session_restart_scoped(&fx.core, m_caller.clone(), m1_coder)
            .unwrap()
            .unwrap_err(),
        session_archive_scoped(&fx.core, m_caller.clone(), ambig_chat, false)
            .unwrap()
            .unwrap_err(),
        session_unarchive_scoped(&fx.core, m_caller.clone(), &live_chat)
            .unwrap()
            .unwrap_err(),
        session_rename_scoped(&fx.core, m_caller.clone(), ambig_chat, "X".into())
            .unwrap()
            .unwrap_err(),
        session_pin_scoped(&fx.core, m_caller.clone(), ambig_chat, true)
            .unwrap()
            .unwrap_err(),
        session_fork_scoped(&fx.core, m_caller, ambig_chat, None)
            .unwrap()
            .unwrap_err(),
    ] {
        assert!(matches!(err, SessionOpError::Refused(_)), "{err:?}");
    }
}
