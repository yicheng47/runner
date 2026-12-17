use super::*;
use crate::repo::node::{NodeRow, NodeType};
use crate::test_support::test_core;
use rusqlite::params;
fn seed_project_mission(state: &AppCore, id: &str, project_id: Option<&str>) -> NodeRow {
    let conn = state.db.get().unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', '2026-09-10T00:00:00Z', '2026-09-10T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO missions (id, crew_id, title, status, started_at, cwd, project_id)
             VALUES (?1, 'crew', 'Mission', 'aborted', '2026-09-10T00:00:00Z', '/original', ?2)",
        params![id, project_id],
    )
    .unwrap();
    repo::node::ensure_mission_node(&conn, id, project_id).unwrap()
}

fn result_json(result: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(result).unwrap()
}

#[test]
fn mission_set_project_round_trips_and_appends_in_mixed_scopes() {
    let handler = test_core();
    let moved = seed_project_mission(&handler, "moved", None);
    let project =
        project::project_create(&handler, "Project".into(), Some("/project".into())).unwrap();
    seed_project_mission(&handler, "root-sibling", None);
    let project_sibling = seed_project_mission(&handler, "project-sibling", Some(&project.id));
    let pinned_sibling = seed_project_mission(&handler, "pinned-sibling", Some(&project.id));
    {
        let conn = handler.db.get().unwrap();
        repo::node::set_pinned(&conn, &pinned_sibling.id, true).unwrap();
        for parent_id in [None, project_sibling.parent_id.as_deref()] {
            repo::node::create_tab(&conn, parent_id, "Tab", 7, "{}").unwrap();
        }
    }
    for project_id in [Some(project.id.clone()), None] {
        let target_parent = project_id.as_ref().and(project_sibling.parent_id.clone());
        let mut expected: Vec<String> = {
            let conn = handler.db.get().unwrap();
            repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .filter(|row| {
                    row.parent_id == target_parent
                        && row.pinned_position.is_none()
                        && row.id != moved.id
                })
                .map(|row| row.id)
                .collect()
        };
        expected.push(moved.id.clone());
        let mut events = handler.events.subscribe();
        let result =
            result_json(mission_set_project(&handler, "moved".into(), project_id.clone()).unwrap());
        let conn = handler.db.get().unwrap();
        let mission = repo::mission::get(&conn, "moved").unwrap().unwrap();
        assert_eq!(result, serde_json::json!(mission));
        assert_eq!(mission.project_id, project_id);
        assert_eq!(mission.cwd.as_deref(), Some("/original"));
        let node = repo::node::get(&conn, &moved.id).unwrap().unwrap();
        assert_eq!(node.parent_id, target_parent);
        let children: Vec<_> = repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|row| row.parent_id == target_parent && row.pinned_position.is_none())
            .collect();
        assert_eq!(
            children
                .iter()
                .map(|row| row.id.clone())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(node.position, children.len() as i64 - 1);
        assert_eq!(events.try_recv().unwrap().name, "chat/layout-changed");
        assert_eq!(events.try_recv().unwrap().name, "mission/changed");
        assert!(events.try_recv().is_err());
    }
}

#[test]
fn mission_set_project_preserves_pinned_order_and_cwd() {
    let handler = test_core();
    let moved = seed_project_mission(&handler, "moved", None);
    let project =
        project::project_create(&handler, "Project".into(), Some("/project".into())).unwrap();
    let sibling = seed_project_mission(&handler, "sibling", Some(&project.id));
    let pin = {
        let conn = handler.db.get().unwrap();
        repo::node::set_pinned(&conn, &sibling.id, true).unwrap();
        repo::node::set_pinned(&conn, &moved.id, true).unwrap();
        repo::node::get(&conn, &moved.id)
            .unwrap()
            .unwrap()
            .pinned_position
    };
    let unpinned = seed_project_mission(&handler, "unpinned", Some(&project.id));
    for project_id in [Some(project.id.clone()), None] {
        let target_parent = project_id.as_ref().and(sibling.parent_id.clone());
        let result =
            result_json(mission_set_project(&handler, "moved".into(), project_id.clone()).unwrap());
        assert_eq!(result["project_id"], serde_json::json!(project_id));
        assert_eq!(result["cwd"], "/original");
        let conn = handler.db.get().unwrap();
        let node = repo::node::get(&conn, &moved.id).unwrap().unwrap();
        assert_eq!(node.parent_id, target_parent);
        assert_eq!(node.pinned_position, pin);
        assert_eq!(node.position, moved.position);
        let pinned: Vec<_> = repo::node::list(&conn)
            .unwrap()
            .into_iter()
            .filter(|row| row.pinned_position.is_some())
            .map(|row| row.id)
            .collect();
        assert_eq!(pinned, vec![sibling.id.clone(), moved.id.clone()]);
        let unpinned = repo::node::get(&conn, &unpinned.id).unwrap().unwrap();
        assert_eq!(unpinned.parent_id, sibling.parent_id);
        assert_eq!(unpinned.position, 0);
    }
}

#[test]
fn mission_set_project_same_container_is_a_no_op() {
    let handler = test_core();
    let project =
        project::project_create(&handler, "Project".into(), Some("/project".into())).unwrap();
    for (id, project_id) in [("root", None), ("filed", Some(project.id.clone()))] {
        seed_project_mission(&handler, id, project_id.as_deref());
        seed_project_mission(&handler, &format!("{id}-sibling"), project_id.as_deref());
        let (before, nodes) = {
            let conn = handler.db.get().unwrap();
            (
                repo::mission::get(&conn, id).unwrap().unwrap(),
                repo::node::list(&conn).unwrap(),
            )
        };
        let mut events = handler.events.subscribe();
        let result = result_json(mission_set_project(&handler, id.into(), project_id).unwrap());
        assert_eq!(result, serde_json::json!(before));
        let conn = handler.db.get().unwrap();
        assert_eq!(repo::node::list(&conn).unwrap(), nodes);
        assert!(events.try_recv().is_err());
    }
}

#[test]
fn mission_set_project_rejects_missing_mission_node_or_project() {
    let handler = test_core();
    let node = seed_project_mission(&handler, "no-node", None);
    seed_project_mission(&handler, "valid", None);
    {
        let conn = handler.db.get().unwrap();
        repo::node::delete(&conn, &node.id).unwrap();
    }
    let mut events = handler.events.subscribe();
    for (id, project_id, message) in [
        ("missing", None, "mission not found: missing"),
        ("no-node", None, "mission node not found: no-node"),
        (
            "valid",
            Some("missing".into()),
            "project not found: missing",
        ),
    ] {
        let error = mission_set_project(&handler, id.into(), project_id).unwrap_err();

        assert_eq!(error.to_string(), message);
    }
    let conn = handler.db.get().unwrap();
    assert!(repo::node::find_by_ref(&conn, NodeType::Mission, "valid")
        .unwrap()
        .unwrap()
        .parent_id
        .is_none());
    assert!(events.try_recv().is_err());
}

fn seed_chat(state: &AppCore, id: &str, runtime: &str, project_id: Option<&str>) {
    let mut row = crate::test_support::test_session_row(id, SessionStatus::Running);
    row.agent_runtime = Some(runtime.into());
    row.project_id = project_id.map(str::to_owned);
    row.title = Some(format!("{id} title"));
    crate::test_support::insert_session_row(&state.db.get().unwrap(), &row).unwrap();
}

fn start_mission(
    state: &AppCore,
    starter: Option<&str>,
    project_id: Option<&str>,
    cwd: Option<&str>,
) -> Mission {
    start_with_files(
        &mut state.db.get().unwrap(),
        &state.app_data_dir,
        Some(&state.files),
        StartMissionInput {
            crew_id: None,
            project_id: project_id.map(str::to_owned),
            title: "Chat project inheritance".into(),
            goal_override: None,
            cwd: cwd.map(str::to_owned),
            worktree: None,
            started_by_session_id: starter.map(str::to_owned),
            no_report: false,
        },
    )
    .unwrap()
    .mission
}

fn project_node_id(state: &AppCore, project_id: &str) -> String {
    repo::node::find_by_ref(&state.db.get().unwrap(), NodeType::Project, project_id)
        .unwrap()
        .unwrap()
        .id
}

fn mission_parent_node_id(state: &AppCore, mission_id: &str) -> Option<String> {
    repo::node::find_by_ref(&state.db.get().unwrap(), NodeType::Mission, mission_id)
        .unwrap()
        .unwrap()
        .parent_id
}

#[test]
fn chat_started_mission_inherits_folder_only_recents_and_bound_projects() {
    let temp = tempfile::tempdir().unwrap();
    let dir_a = temp.path().join("project-a");
    let dir_b = temp.path().join("project-b");
    let anywhere = temp.path().join("anywhere");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::create_dir_all(&anywhere).unwrap();
    let dir_a_str = dir_a.to_string_lossy().into_owned();
    let dir_b_str = dir_b.to_string_lossy().into_owned();
    let anywhere_str = anywhere.to_string_lossy().into_owned();

    let state = crate::test_support::test_core_in(temp.path().join("app-data"));
    let folder_only = project::project_create(&state, "Research".into(), None).unwrap();
    let bound_a = project::project_create(&state, "Project A".into(), Some(dir_a_str)).unwrap();
    let bound_b =
        project::project_create(&state, "Project B".into(), Some(dir_b_str.clone())).unwrap();

    // Folder-only project chat with cwd anywhere (unbound dir and bound project B dir)
    // files under the folder-only project, keeps the sent cwd, and links.
    seed_chat(&state, "chat-folder", "claude-code", Some(&folder_only.id));
    for launch_cwd in [&anywhere_str, &dir_b_str] {
        let mission = start_mission(&state, Some("chat-folder"), None, Some(launch_cwd));
        assert_eq!(mission.project_id.as_deref(), Some(folder_only.id.as_str()));
        assert_eq!(mission.cwd.as_deref(), Some(launch_cwd.as_str()));
        assert_eq!(
            mission_parent_node_id(&state, &mission.id),
            Some(project_node_id(&state, &folder_only.id))
        );
        let linked = mission.linked_chat.expect("folder-only chat links");
        assert_eq!(linked.session_id, "chat-folder");
        assert!(linked.reports);
    }

    // Recents chat with cwd inside bound project B stays in Recents and links.
    seed_chat(&state, "chat-recents", "codex", None);
    let recents_mission = start_mission(&state, Some("chat-recents"), None, Some(&dir_b_str));
    assert_eq!(recents_mission.project_id, None);
    assert_eq!(recents_mission.cwd.as_deref(), Some(dir_b_str.as_str()));
    assert_eq!(mission_parent_node_id(&state, &recents_mission.id), None);
    assert_eq!(
        recents_mission
            .linked_chat
            .as_ref()
            .map(|c| c.session_id.as_str()),
        Some("chat-recents")
    );

    // Bound project A chat with cwd inside bound project B files under A, keeps cwd B, and links.
    seed_chat(&state, "chat-a", "codex", Some(&bound_a.id));
    let inherited = start_mission(&state, Some("chat-a"), None, Some(&dir_b_str));
    assert_eq!(inherited.project_id.as_deref(), Some(bound_a.id.as_str()));
    assert_eq!(inherited.cwd.as_deref(), Some(dir_b_str.as_str()));
    assert_eq!(
        mission_parent_node_id(&state, &inherited.id),
        Some(project_node_id(&state, &bound_a.id))
    );
    assert_eq!(
        inherited
            .linked_chat
            .as_ref()
            .map(|c| c.session_id.as_str()),
        Some("chat-a")
    );

    // Explicit --project B from chat in A wins: files under B with the explicit cwd, unlinked.
    let overridden = start_mission(
        &state,
        Some("chat-a"),
        Some(&bound_b.id),
        Some(&anywhere_str),
    );
    assert_eq!(overridden.project_id.as_deref(), Some(bound_b.id.as_str()));
    assert_eq!(overridden.cwd.as_deref(), Some(anywhere_str.as_str()));
    assert_eq!(
        mission_parent_node_id(&state, &overridden.id),
        Some(project_node_id(&state, &bound_b.id))
    );
    assert_eq!(overridden.linked_chat, None);
    let status = feed::mission_status(&state, &overridden.id).unwrap();
    assert_eq!(
        status.started_by.as_ref().map(|s| s.session_id.as_str()),
        Some("chat-a")
    );
}

#[test]
fn archived_chat_starts_unlinked_and_non_chat_callers_still_infer_from_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let bound_dir = temp.path().join("bound-repo");
    let other_dir = temp.path().join("other");
    std::fs::create_dir_all(&bound_dir).unwrap();
    std::fs::create_dir_all(&other_dir).unwrap();
    let bound_dir_str = bound_dir.to_string_lossy().into_owned();
    let other_dir_str = other_dir.to_string_lossy().into_owned();

    let state = crate::test_support::test_core_in(temp.path().join("app-data"));
    let folder_only = project::project_create(&state, "Notes".into(), None).unwrap();
    let bound =
        project::project_create(&state, "Bound".into(), Some(bound_dir_str.clone())).unwrap();

    // Archived chat inherits its project, but ensure_linkable leaves the mission unlinked.
    seed_chat(&state, "archived-chat", "codex", Some(&folder_only.id));
    {
        let conn = state.db.get().unwrap();
        conn.execute(
            "UPDATE sessions SET status = 'stopped' WHERE id = 'archived-chat'",
            [],
        )
        .unwrap();
        repo::session::archive(&conn, "archived-chat", chrono::Utc::now()).unwrap();
    }
    let from_archived = start_mission(&state, Some("archived-chat"), None, Some(&other_dir_str));
    assert_eq!(
        from_archived.project_id.as_deref(),
        Some(folder_only.id.as_str())
    );
    assert_eq!(from_archived.linked_chat, None);

    // Terminal session, mission member, unknown session, and no starter all infer from cwd.
    seed_chat(&state, "terminal", "shell", Some(&folder_only.id));
    let host_mission = start_mission(&state, None, Some(&folder_only.id), Some(&other_dir_str));
    {
        let mut slot =
            crate::test_support::test_session_row("mission-member", SessionStatus::Running);
        slot.agent_runtime = Some("codex".into());
        slot.mission_id = Some(host_mission.id);
        slot.slot_id = Some("slot-1".into());
        slot.project_id = Some(folder_only.id.clone());
        crate::test_support::insert_session_row(&state.db.get().unwrap(), &slot).unwrap();
    }

    for starter in [
        Some("terminal"),
        Some("mission-member"),
        Some("missing-session"),
        None,
    ] {
        let mission = start_mission(&state, starter, None, Some(&bound_dir_str));
        assert_eq!(
            mission.project_id.as_deref(),
            Some(bound.id.as_str()),
            "starter={starter:?} must infer bound project from cwd"
        );
        assert_eq!(mission.cwd.as_deref(), Some(bound_dir_str.as_str()));
        assert_eq!(mission.linked_chat, None, "starter={starter:?}");
        let status = feed::mission_status(&state, &mission.id).unwrap();
        assert_eq!(status.started_by, None, "starter={starter:?}");
    }
}

#[test]
fn chat_inherited_mission_with_worktree_resolves_repo_from_launch_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let repo_a = temp.path().join("repo-a");
    let repo_b = temp.path().join("repo-b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();
    crate::files::fixture::git(&repo_a, &["init", "-b", "main"]);
    crate::files::fixture::git(&repo_a, &["config", "user.email", "test@example.com"]);
    crate::files::fixture::git(&repo_a, &["config", "user.name", "Test"]);
    std::fs::write(repo_a.join("README.md"), "a\n").unwrap();
    crate::files::fixture::git(&repo_a, &["add", "."]);
    crate::files::fixture::git(&repo_a, &["commit", "-m", "init a"]);

    crate::files::fixture::git(&repo_b, &["init", "-b", "main"]);
    crate::files::fixture::git(&repo_b, &["config", "user.email", "test@example.com"]);
    crate::files::fixture::git(&repo_b, &["config", "user.name", "Test"]);
    std::fs::write(repo_b.join("README.md"), "b\n").unwrap();
    crate::files::fixture::git(&repo_b, &["add", "."]);
    crate::files::fixture::git(&repo_b, &["commit", "-m", "init b"]);

    let state = crate::test_support::test_core_in(temp.path().join("app-data"));
    let project_a = project::project_create(
        &state,
        "Project A".into(),
        Some(repo_a.to_string_lossy().into_owned()),
    )
    .unwrap();
    let _project_b = project::project_create(
        &state,
        "Project B".into(),
        Some(repo_b.to_string_lossy().into_owned()),
    )
    .unwrap();
    seed_chat(&state, "chat-a", "claude-code", Some(&project_a.id));

    let mission = start_with_files(
        &mut state.db.get().unwrap(),
        &state.app_data_dir,
        Some(&state.files),
        StartMissionInput {
            crew_id: None,
            project_id: None,
            title: "Cross-repo worktree".into(),
            goal_override: None,
            cwd: Some(repo_b.to_string_lossy().into_owned()),
            worktree: Some(runner_core::protocol::worktree::WorktreeSpec {
                branch: "feat/1609-wt".into(),
                base: None,
            }),
            started_by_session_id: Some("chat-a".into()),
            no_report: false,
        },
    )
    .unwrap()
    .mission;

    assert_eq!(mission.project_id.as_deref(), Some(project_a.id.as_str()));
    assert_eq!(
        mission.linked_chat.as_ref().map(|c| c.session_id.as_str()),
        Some("chat-a")
    );
    let expected_wt = repo_b
        .canonicalize()
        .unwrap()
        .join(".worktrees")
        .join("feat-1609-wt");
    let actual_wt = std::path::PathBuf::from(mission.cwd.unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(actual_wt, expected_wt);
}

#[test]
fn chat_moved_between_fs_prep_and_registration_keeps_its_new_project_and_link() {
    let temp = tempfile::tempdir().unwrap();
    let launch_dir = temp.path().join("launch");
    std::fs::create_dir_all(&launch_dir).unwrap();
    let launch_dir_str = launch_dir.to_string_lossy().into_owned();

    let state = crate::test_support::test_core_in(temp.path().join("app-data"));
    let project_a = project::project_create(&state, "Project A".into(), None).unwrap();
    let project_b = project::project_create(&state, "Project B".into(), None).unwrap();
    let node_a = project_node_id(&state, &project_a.id);
    let node_b = project_node_id(&state, &project_b.id);

    for (chat_id, move_target, expected_project, expected_parent) in [
        (
            "chat-move-to-b",
            Some(node_b.clone()),
            Some(project_b.id.clone()),
            Some(node_b),
        ),
        ("chat-move-to-recents", None, None, None),
    ] {
        seed_chat(&state, chat_id, "claude-code", Some(&project_a.id));
        let tab_id = ulid::Ulid::new().to_string();
        crate::ops::node::node_tab_upsert(
            &state,
            runner_core::protocol::NodeTabUpsertInput {
                id: tab_id.clone(),
                parent_id: Some(node_a.clone()),
                name: "Chat".into(),
                layout: format!(r#"{{"slots":["{chat_id}"]}}"#),
            },
        )
        .unwrap();

        let mut input: MissionStart = StartMissionInput {
            crew_id: None,
            project_id: None,
            title: format!("Moved during prep ({chat_id})"),
            goal_override: None,
            cwd: Some(launch_dir_str.clone()),
            worktree: None,
            started_by_session_id: Some(chat_id.into()),
            no_report: false,
        }
        .into();

        let prepared = {
            let conn = state.db.get().unwrap();
            prepare_mission_inputs(&conn, &input).unwrap()
        };
        let (prepped_project_id, cwd) =
            prepare_mission_fs(&state.files, &mut input, &prepared).unwrap();
        assert_eq!(prepped_project_id.as_deref(), Some(project_a.id.as_str()));

        // Simulate the person moving the chat in the sidebar before DB registration.
        let order = crate::ops::node::append_order(
            &state.db.get().unwrap(),
            move_target.as_deref(),
            &tab_id,
        )
        .unwrap();
        crate::ops::node::node_move(&state, tab_id, move_target, order).unwrap();

        let mission = {
            let mut conn = state.db.get().unwrap();
            register_mission_in_db(
                &mut conn,
                &state.app_data_dir,
                prepared.title,
                input,
                prepped_project_id,
                cwd,
            )
            .unwrap()
            .mission
        };

        assert_eq!(mission.project_id, expected_project, "{chat_id}");
        assert_eq!(mission.cwd.as_deref(), Some(launch_dir_str.as_str()));
        assert_eq!(
            mission_parent_node_id(&state, &mission.id),
            expected_parent,
            "{chat_id}"
        );
        let linked = mission
            .linked_chat
            .expect("moved chat must still link to its mission");
        assert_eq!(linked.session_id, chat_id);
        assert!(linked.reports);
    }
}
