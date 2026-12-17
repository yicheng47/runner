use super::*;

#[test]
fn direct_and_mission_detail_show_recorded_launch_fields_without_env() {
    let state = crate::test_support::test_core();
    let conn = state.db.get().unwrap();
    crate::test_support::insert_test_role(&conn, "recorded-role", "coder", "codex", "codex");
    conn.execute_batch(
            "INSERT INTO crews (id, name, created_at, updated_at) VALUES ('crew', 'Crew', '2026-10-12T00:00:00Z', '2026-10-12T00:00:00Z');
             INSERT INTO missions (id, crew_id, title, status, started_at) VALUES ('mission', 'crew', 'Mission', 'running', '2026-10-12T00:00:00Z');"
        ).unwrap();
    let mut definition = crate::test_support::session_definition("codex", "configured-command");
    definition
        .env
        .insert("API_KEY".into(), "SECRET_878_SENTINEL".into());
    definition.model = Some("recorded-model".into());
    definition.effort = Some("xhigh".into());
    definition.codex_speed = Some(crate::model::CodexSpeed::Fast);
    for (id, mission) in [("direct", None), ("mission-slot", Some("mission"))] {
        let mut row =
            crate::test_support::test_session_row(id, crate::model::SessionStatus::Stopped);
        row.role_id = Some("recorded-role".into());
        row.mission_id = mission.map(str::to_owned);
        row.agent_runtime = Some("codex".into());
        row.agent_command = Some("/resolved/command".into());
        row.launch_definition = Some(definition.clone());
        repo::session::insert(&conn, &row).unwrap();
    }
    conn.execute("UPDATE roles SET model = 'edited-model', effort = 'high', command = 'edited-command', runtime = 'pi' WHERE id = 'recorded-role'", []).unwrap();
    drop(conn);
    for id in ["direct", "mission-slot"] {
        let detail = session_get_with_status(&state, id).unwrap();
        assert_eq!(detail["agent_runtime"], "codex");
        assert_eq!(detail["agent_command"], "configured-command");
        assert_eq!(detail["agent_model"], "recorded-model");
        assert_eq!(detail["agent_effort"], "xhigh");
        assert_eq!(detail["agent_speed"], "fast");
        assert!(detail.get("launch_definition_json").is_none());
        assert!(detail.get("launch_definition").is_none());
        assert!(!detail.to_string().contains("SECRET_878_SENTINEL"));
    }
    let direct = session_get(&state, "direct").unwrap().unwrap();
    assert_eq!(direct.agent_model.as_deref(), Some("recorded-model"));
    assert_eq!(direct.agent_effort.as_deref(), Some("xhigh"));
    assert_eq!(direct.agent_command, "configured-command");
}

#[test]
fn session_get_with_status_reports_live_project_for_chats_and_mission_members() {
    let temp = tempfile::tempdir().unwrap();
    let state = crate::test_support::test_core_in(temp.path().to_path_buf());
    let alpha = crate::ops::project::project_create(&state, "Alpha".into(), None).unwrap();
    let beta = crate::ops::project::project_create(&state, "Beta".into(), None).unwrap();
    let alpha_node = repo::node::ensure_project_node(&state.db.get().unwrap(), &alpha.id)
        .unwrap()
        .id;
    let beta_node = repo::node::ensure_project_node(&state.db.get().unwrap(), &beta.id)
        .unwrap()
        .id;

    // Direct chat starts in Alpha, moves to Beta, then moves to Recents.
    {
        let conn = state.db.get().unwrap();
        let mut chat =
            crate::test_support::test_session_row("chat", crate::model::SessionStatus::Running);
        chat.agent_runtime = Some("claude-code".into());
        chat.agent_command = Some("claude".into());
        chat.project_id = Some(alpha.id.clone());
        repo::session::insert(&conn, &chat).unwrap();
    }
    let tab_id = ulid::Ulid::new().to_string();
    crate::ops::node::node_tab_upsert(
        &state,
        runner_core::protocol::NodeTabUpsertInput {
            id: tab_id.clone(),
            parent_id: Some(alpha_node),
            name: "Chat".into(),
            layout: r#"{"slots":["chat"]}"#.into(),
        },
    )
    .unwrap();

    let detail = session_get_with_status(&state, "chat").unwrap();
    assert_eq!(detail["project_id"], alpha.id);
    assert_eq!(detail["project_name"], "Alpha");

    let order = crate::ops::node::append_order(&state.db.get().unwrap(), Some(&beta_node), &tab_id)
        .unwrap();
    crate::ops::node::node_move(&state, tab_id.clone(), Some(beta_node), order).unwrap();
    let detail = session_get_with_status(&state, "chat").unwrap();
    assert_eq!(detail["project_id"], beta.id);
    assert_eq!(detail["project_name"], "Beta");

    let order = crate::ops::node::append_order(&state.db.get().unwrap(), None, &tab_id).unwrap();
    crate::ops::node::node_move(&state, tab_id, None, order).unwrap();
    let detail = session_get_with_status(&state, "chat").unwrap();
    assert_eq!(detail["project_id"], serde_json::Value::Null);
    assert_eq!(detail["project_name"], serde_json::Value::Null);

    // Mission member reports its mission's live project (even when sessions.project_id is NULL)
    // and follows mission_set_project moves into another project or Recents.
    let mission = crate::ops::mission::start(
        &mut state.db.get().unwrap(),
        &state.app_data_dir,
        crate::ops::mission::StartMissionInput {
            crew_id: None,
            project_id: Some(alpha.id.clone()),
            title: "Live project mission".into(),
            goal_override: None,
            cwd: None,
            worktree: None,
            started_by_session_id: None,
            no_report: false,
        },
    )
    .unwrap()
    .mission;
    {
        let conn = state.db.get().unwrap();
        let mut slot = crate::test_support::test_session_row(
            "mission-member",
            crate::model::SessionStatus::Running,
        );
        slot.mission_id = Some(mission.id.clone());
        slot.slot_id = Some("slot-1".into());
        slot.agent_runtime = Some("codex".into());
        slot.project_id = None;
        repo::session::insert(&conn, &slot).unwrap();
    }

    let detail = session_get_with_status(&state, "mission-member").unwrap();
    assert_eq!(detail["project_id"], alpha.id);
    assert_eq!(detail["project_name"], "Alpha");

    crate::ops::mission::mission_set_project(&state, mission.id.clone(), Some(beta.id.clone()))
        .unwrap();
    let detail = session_get_with_status(&state, "mission-member").unwrap();
    assert_eq!(detail["project_id"], beta.id);
    assert_eq!(detail["project_name"], "Beta");

    crate::ops::mission::mission_set_project(&state, mission.id, None).unwrap();
    let detail = session_get_with_status(&state, "mission-member").unwrap();
    assert_eq!(detail["project_id"], serde_json::Value::Null);
    assert_eq!(detail["project_name"], serde_json::Value::Null);
}
