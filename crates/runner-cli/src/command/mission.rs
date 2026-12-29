use super::*;

pub(super) fn mission_arg(command: &MissionCommand) -> Option<&Option<String>> {
    match command {
        MissionCommand::Show { mission }
        | MissionCommand::Stop { mission }
        | MissionCommand::Resume { mission }
        | MissionCommand::Archive { mission }
        | MissionCommand::Unarchive { mission }
        | MissionCommand::Pin { mission }
        | MissionCommand::Unpin { mission }
        | MissionCommand::Move { mission, .. }
        | MissionCommand::Feed { mission, .. } => Some(mission),
        _ => None,
    }
}

/// Commands that act for the calling chat need one. Checked before Runner
/// is reached, so the hint shows even while it is not running.
pub(super) fn require_chat(
    command: &MissionCommand,
    session: Option<&str>,
) -> Result<(), CliError> {
    if session.is_some() {
        return Ok(());
    }
    match command {
        MissionCommand::List {
            linked_here: true, ..
        } => Err(CliError::usage(
            "runner mission list --linked-here is for a Runner chat; outside one, use runner mission list",
        )),
        MissionCommand::Link { chat: None, .. } => Err(CliError::usage(
            "runner mission link without --chat is for a Runner chat; outside one, pass --chat <session>",
        )),
        _ => Ok(()),
    }
}

pub(super) async fn run_mission_with_stdin(
    client: &impl Caller,
    command: &MissionCommand,
    context: &BusContext,
    session: Option<&str>,
    stdin: impl std::io::Read,
) -> Result<ToolResponse, CliError> {
    require_chat(command, session)?;
    match command {
        MissionCommand::List {
            linked_here: true, ..
        } => {
            call(
                client,
                "mission_list_linked",
                json!({"session_id": session}),
            )
            .await
        }
        MissionCommand::List { crew, .. } => {
            let crew_id = match crew {
                Some(crew) => Some(resolve_named(client, "crew", "crew_list", crew).await?.id),
                None => None,
            };
            call(client, "mission_list_summary", json!({"crew_id": crew_id})).await
        }
        MissionCommand::Show { mission } => {
            let id = resolve_mission_arg(client, mission.as_deref(), context).await?;
            call(client, "mission_status", json!({"id": id})).await
        }
        MissionCommand::Start {
            crew,
            goal,
            goal_file,
            title,
            project,
            cwd,
            worktree,
            base,
            no_report,
        } => {
            let crew = match crew {
                Some(crew) => Some(resolve_named(client, "crew", "crew_list", crew).await?),
                None => {
                    if list(client, "crew_list", json!({})).await?.is_empty() {
                        return Err(CliError::usage(
                            "no crews exist yet; create roles and a crew with `runner role create` and `runner crew create`, or open Runner to run setup",
                        ));
                    }
                    None
                }
            };
            let goal = read_text(goal.as_deref(), goal_file.as_deref(), "goal")?;
            let resolved_project = match project {
                Some(project) => Some(resolve_project(client, project).await?),
                None => None,
            };
            let project_id = resolved_project.as_ref().map(|project| project.id.clone());
            let cwd = match (cwd.as_deref(), resolved_project) {
                (Some(path), _) => Some(absolute_path(path)?),
                (None, Some(project)) if project.cwd.is_some() => None,
                (None, _) => Some(absolute_path(Path::new("."))?),
            };
            let mut body = json!({
                "crew_id": crew.map(|crew| crew.id),
                "project_id": project_id,
                "title": title,
                "goal_override": goal,
                "cwd": cwd,
                "started_by_session_id": session,
                "no_report": no_report,
            });
            if let Some(branch) = worktree {
                body["worktree"] = json!({
                    "branch": branch,
                    "base": base,
                });
            }
            call(client, "mission_start", body).await
        }
        MissionCommand::AddRole {
            mission,
            role,
            handle,
            runtime,
            model,
            effort,
            speed,
            task,
            task_file,
            target,
        } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner mission add-role is for the person; ask the person to add a role",
                ));
            }
            let mission_id = resolve_mission(client, mission).await?;
            let role = resolve_role(client, role).await?;
            let task = read_text(task.as_deref(), task_file.as_deref(), "task")?;
            let mut body = json!({
                "mission_id": mission_id,
                "role_id": role.id,
                "handle": handle,
                "runtime": runtime,
                "model": model,
                "effort": effort,
                "speed": speed.map(SpeedArg::value),
                "task": task,
            });
            insert_target(&mut body, *target)?;
            call(client, "mission_add_role", body).await
        }
        MissionCommand::RemoveRole { mission, handle } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner mission remove-role is for the person; ask the person to remove a role",
                ));
            }
            let mission_id = resolve_mission(client, mission).await?;
            call(
                client,
                "mission_remove_role",
                json!({"mission_id": mission_id, "handle": handle.trim_start_matches('@')}),
            )
            .await
        }
        MissionCommand::Stop { mission } => {
            mission_lifecycle(client, "mission_stop", mission.as_deref(), context).await
        }
        MissionCommand::Resume { mission } => {
            mission_lifecycle(client, "mission_resume", mission.as_deref(), context).await
        }
        MissionCommand::Archive { mission } => {
            mission_lifecycle(client, "mission_archive", mission.as_deref(), context).await
        }
        MissionCommand::Unarchive { mission } => {
            mission_lifecycle(client, "mission_unarchive", mission.as_deref(), context).await
        }
        MissionCommand::Rename { mission, title } => {
            let id = resolve_mission(client, mission).await?;
            call(client, "mission_rename", json!({"id": id, "title": title})).await
        }
        MissionCommand::Pin { mission } | MissionCommand::Unpin { mission } => {
            let id = resolve_mission_arg(client, mission.as_deref(), context).await?;
            call(
                client,
                "mission_pin",
                json!({
                    "id": id,
                    "pinned": matches!(command, MissionCommand::Pin { .. }),
                }),
            )
            .await
        }
        MissionCommand::Move {
            mission,
            project,
            unfile: _,
        } => {
            let mission_id = resolve_mission_arg(client, mission.as_deref(), context).await?;
            let project_id = match project {
                Some(project) => Some(
                    resolve_named(client, "project", "project_list", project)
                        .await?
                        .id,
                ),
                None => None,
            };
            call(
                client,
                "mission_set_project",
                json!({"mission_id": mission_id, "project_id": project_id}),
            )
            .await
        }
        MissionCommand::Link {
            mission,
            chat,
            no_report,
        } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner mission link is for the person or an external operator; ask the person to link a mission",
                ));
            }
            if let Some(chat) = chat.as_deref() {
                validate_session_ref("runner mission link", chat.trim())?;
            }
            let mission_id = resolve_mission(client, mission).await?;
            let caller = session_caller(context, session)?;
            let linked = client
                .mission_link_scoped(caller, mission_id, chat.clone(), *no_report)
                .await?;
            let value = serde_json::to_value(linked).map_err(|error| CliError {
                code: 1,
                message: error.to_string(),
            })?;
            response(value)
        }
        MissionCommand::Unlink { mission } => {
            let mission_id = resolve_mission(client, mission).await?;
            call(client, "mission_unlink", json!({"mission_id": mission_id})).await
        }
        MissionCommand::Feed {
            mission,
            watch: _,
            since,
            limit,
            oldest_first,
            types: _,
            from: _,
            all: _,
        } => {
            let mission_id = resolve_mission_arg(client, mission.as_deref(), context).await?;
            call(
                client,
                "mission_feed",
                json!({
                    "mission_id": mission_id,
                    "since_offset": since,
                    "limit": limit,
                    "order": if *oldest_first { "oldest_first" } else { "newest_first" },
                }),
            )
            .await
        }
        MissionCommand::Wait { .. } => unreachable!("handled in run_remote"),
        MissionCommand::DismissQuestion {
            mission,
            question_id,
        }
        | MissionCommand::ReopenQuestion {
            mission,
            question_id,
        } => {
            let kind = if matches!(command, MissionCommand::DismissQuestion { .. }) {
                SignalKind::DismissQuestion
            } else {
                SignalKind::ReopenQuestion
            };
            let mission_id = resolve_mission(client, mission).await?;
            call(
                client,
                "mission_signal",
                mission_signal_args(&mission_id, kind, json!({"question_id":question_id}), None),
            )
            .await
        }
        MissionCommand::Answer {
            mission,
            question_id,
            choice,
            note,
            note_file,
        } => {
            let note = answer_note_with_stdin(note.as_deref(), note_file.as_deref(), stdin)?;
            let mission_id = resolve_mission(client, mission).await?;
            let mut payload = json!({"question_id": question_id, "choice": choice});
            insert_string(&mut payload, "note", note.as_deref());
            call(
                client,
                "mission_signal",
                mission_signal_args(&mission_id, SignalKind::Respond, payload, None),
            )
            .await
        }
    }
}

pub(super) fn answer_note_with_stdin(
    inline: Option<&str>,
    file: Option<&Path>,
    stdin: impl std::io::Read,
) -> Result<Option<String>, CliError> {
    let Some(note) = read_text_with_stdin(inline, file, "note", stdin)? else {
        return Ok(None);
    };
    let note = note.trim();
    if note.is_empty() {
        return Err(CliError::usage(
            "runner mission answer: the note is blank; give it text or leave out the note flag",
        ));
    }
    Ok(Some(note.to_owned()))
}

pub(super) async fn mission_lifecycle(
    client: &impl Caller,
    tool: &str,
    mission: Option<&str>,
    context: &BusContext,
) -> Result<ToolResponse, CliError> {
    let id = resolve_mission_arg(client, mission, context).await?;
    let mut response = call(client, tool, json!({"id": id})).await?;
    if tool == "mission_resume" {
        let mission = call(client, "mission_get", json!({"id": id})).await?;
        response.value = mission.value;
    } else if tool == "mission_stop" {
        if let Some(mission) = mission_value_mut(&mut response.value).as_object_mut() {
            mission.insert("status".into(), Value::String("stopped".into()));
        }
    }
    let crew_id = mission_value(&response.value)
        .get("crew_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(crew_id) = crew_id {
        if let Some(mission) = mission_value_mut(&mut response.value).as_object_mut() {
            mission.insert("crew_name".into(), Value::Null);
        }
        if let Ok(crews) = list(client, "crew_list", json!({})).await {
            if let Some(name) = crews
                .iter()
                .find(|crew| field(crew, "id") == Some(&crew_id))
                .and_then(|crew| field(crew, "name"))
                .map(str::to_owned)
            {
                let mission = mission_value_mut(&mut response.value);
                if let Some(mission) = mission.as_object_mut() {
                    mission.insert("crew_name".into(), Value::String(name));
                }
            }
        }
    }
    Ok(response)
}

pub(super) fn mission_value(value: &Value) -> &Value {
    value.get("mission").unwrap_or(value)
}

pub(super) fn mission_value_mut(value: &mut Value) -> &mut Value {
    if value.get("mission").is_some() {
        value.get_mut("mission").expect("mission exists")
    } else {
        value
    }
}
