use std::collections::BTreeMap;

use runner_core::companion::{
    self, ActionKind, ActionRequest, ActionTarget, Catalog, CatalogCrew, CatalogProject,
    CatalogRole, ClientMessage, FeedPage, FeedRequest, MissionPhase, MissionState, Overview,
    OverviewRequest, CREWLESS_MISSION_START_FEATURE,
};
use runner_core::protocol::WorktreeSpec;

use super::remote_write::{ensure_null_reply, malformed_reply, valid_id, write_error};
use super::*;

pub(super) const DEFAULT_REMOTE_COLS: u16 = 120;
pub(super) const DEFAULT_REMOTE_ROWS: u16 = 40;
pub(super) const WORKTREE_START_FEATURE: &str = "worktreeStart";
const LINK_MISSION_FEATURE: &str = "linkMission";
const UNLINK_MISSION_FEATURE: &str = "unlinkMission";

fn validate_remote_mission_ref<'a>(command: &str, target: &'a str) -> Result<&'a str, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage(format!(
            "{command}: mission reference must not be empty"
        )));
    }
    if runner_core::remote::terminal_target(trimmed).is_some() || trimmed.starts_with("remote:") {
        return Err(CliError::usage(format!(
            "{command}: remote mission references are not supported; pass the mission ID on the target node with --node: {trimmed}"
        )));
    }
    Ok(trimmed)
}

pub(super) fn validate_remote_mission_command(command: &MissionCommand) -> Result<(), CliError> {
    match command {
        MissionCommand::List {
            linked_here: true, ..
        } => Err(CliError::usage(
            "runner mission list: --linked-here is only available for local Runner chats",
        )),
        MissionCommand::Start {
            no_report: true, ..
        } => Err(CliError::usage(
            "runner mission start: --no-report is only available for local Runner chats; remote missions cannot link to a local chat",
        )),
        MissionCommand::Start {
            project: None,
            cwd: None,
            ..
        } => Err(CliError::usage(
            "runner mission start: remote mission start requires --project or --cwd (local working directory is not inherited)",
        )),
        MissionCommand::Start { cwd: Some(path), .. }
            if path.to_string_lossy().trim().is_empty() =>
        {
            Err(CliError::usage(
                "runner mission start: --cwd must not be empty",
            ))
        }
        MissionCommand::AddRole {
            target: Some(_), ..
        } => Err(CliError::usage(
            "runner mission add-role: --target is not yet supported with --node",
        )),
        MissionCommand::Show { mission: None }
        | MissionCommand::Stop { mission: None }
        | MissionCommand::Resume { mission: None }
        | MissionCommand::Archive { mission: None } => Err(CliError::usage(
            "runner: a mission reference is required with --node",
        )),
        MissionCommand::Link {
            mission,
            chat,
            no_report,
        } => {
            validate_remote_mission_ref("runner mission link", mission)?;
            if *no_report {
                return Err(CliError::usage(
                    "runner mission link: --no-report is not supported with --node; remote mission linking always enables reports",
                ));
            }
            let Some(chat) = chat.as_deref() else {
                return Err(CliError::usage(
                    "runner mission link: --chat <session> is required with --node",
                ));
            };
            validate_session_ref("runner mission link", chat.trim())?;
            Ok(())
        }
        MissionCommand::Unlink { mission } => {
            validate_remote_mission_ref("runner mission unlink", mission)?;
            Ok(())
        }
        MissionCommand::List { .. }
        | MissionCommand::Show { .. }
        | MissionCommand::Start { .. }
        | MissionCommand::AddRole { .. }
        | MissionCommand::RemoveRole { .. }
        | MissionCommand::Stop { .. }
        | MissionCommand::Resume { .. }
        | MissionCommand::Archive { .. } => Ok(()),
        _ => Err(CliError::usage(
            "runner mission: --node currently supports only `mission list|show|start|add-role|remove-role|stop|resume|archive|link|unlink`",
        )),
    }
}

pub(super) fn resolve_remote_mission<'a>(
    overview: &'a Overview,
    target: &str,
) -> Result<&'a companion::Mission, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("mission reference must not be empty"));
    }
    if let Some(mission) = overview.missions.iter().find(|m| m.id == trimmed) {
        return Ok(mission);
    }
    let matches: Vec<&companion::Mission> = overview
        .missions
        .iter()
        .filter(|m| m.id.starts_with(trimmed))
        .collect();
    match matches.as_slice() {
        [mission] => Ok(*mission),
        [] => Err(CliError::usage(format!("mission not found: {trimmed}"))),
        many => Err(CliError::usage(format!(
            "ambiguous mission id prefix {trimmed:?}: {}",
            many.iter()
                .map(|m| format!("{} ({})", m.id, m.title))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

pub(super) fn resolve_remote_session<'a>(
    overview: &'a Overview,
    target: &str,
) -> Result<(&'a str, &'a companion::Session), CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("session reference must not be empty"));
    }
    if let Some((id, session)) = overview.sessions.get_key_value(trimmed) {
        return Ok((id.as_str(), session));
    }
    let matches: Vec<(&str, &companion::Session)> = overview
        .sessions
        .iter()
        .filter(|(id, _)| id.starts_with(trimmed))
        .map(|(id, session)| (id.as_str(), session))
        .collect();
    match matches.as_slice() {
        [(id, session)] => Ok((*id, *session)),
        [] => Err(CliError::usage(format!("session not found: {trimmed}"))),
        many => Err(CliError::usage(format!(
            "ambiguous session id prefix {trimmed:?}: matched {} sessions; pass a longer prefix or the full session ID on that host",
            many.len()
        ))),
    }
}

fn ensure_remote_chat_kind(session_id: &str, session: &companion::Session) -> Result<(), CliError> {
    match &session.kind {
        companion::SessionKind::Chat => Ok(()),
        companion::SessionKind::Shell => Err(CliError {
            code: 1,
            message: format!(
                "session {session_id} is a terminal; only a direct agent chat can be linked"
            ),
        }),
        companion::SessionKind::Agent => Err(CliError {
            code: 1,
            message: format!(
                "session {session_id} is a mission member; only a direct agent chat can be linked"
            ),
        }),
        companion::SessionKind::Unrecognized(kind) => Err(CliError {
            code: 1,
            message: format!(
                "session {session_id} has unsupported kind {kind:?}; only a direct agent chat can be linked"
            ),
        }),
    }
}

fn pane_contains_session(pane: &companion::Pane, session_id: &str) -> bool {
    match pane {
        companion::Pane::Leaf { session: Some(id) } => id == session_id,
        companion::Pane::Leaf { session: None } | companion::Pane::Unknown(_) => false,
        companion::Pane::Split { a, b, .. } => {
            pane_contains_session(a, session_id) || pane_contains_session(b, session_id)
        }
    }
}

fn find_chat_tab<'a>(overview: &'a Overview, session_id: &str) -> Option<&'a companion::Tab> {
    overview
        .tabs
        .iter()
        .find(|tab| pane_contains_session(&tab.panes, session_id))
}

pub(super) async fn fetch_remote_overview_with_features(
    client: &impl Caller,
    node: &NodeSummary,
) -> Result<(Overview, Vec<String>), CliError> {
    let remote = client
        .remote_request(&node.id, ClientMessage::Overview(OverviewRequest { id: 0 }))
        .await?;
    let overview: Overview = serde_json::from_value(remote.result).map_err(|error| CliError {
        code: 1,
        message: format!("invalid remote overview from {}: {error}", node.name),
    })?;
    Ok((overview, remote.features))
}

pub(super) fn format_cli_arg(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        value.to_owned()
    } else {
        format!("{value:?}")
    }
}

fn remote_show_hint(node: &NodeSummary, mission_id: &str) -> String {
    format!(
        "runner --node {} mission show {} --json",
        format_cli_arg(&node.id),
        mission_id
    )
}

fn mission_list_hint(node: &NodeSummary) -> String {
    format!(
        "runner --node {} mission list --json",
        format_cli_arg(&node.id)
    )
}

fn role_receipt(
    node: &NodeSummary,
    action: &str,
    mission: &str,
    result: &Value,
) -> Result<ToolResponse, CliError> {
    let session = result
        .get("session")
        .and_then(Value::as_str)
        .filter(|id| valid_id(id));
    let handle = result
        .get("handle")
        .and_then(Value::as_str)
        .filter(|h| !h.trim().is_empty());
    match (
        result.get("mission").and_then(Value::as_str),
        handle,
        session,
    ) {
        (Some(id), Some(handle), Some(session)) if id == mission => response(json!({
            "node": node.id, "mission_id": id, "handle": handle, "session_id": session,
        })),
        _ => Err(malformed_reply(
            node,
            action,
            &remote_show_hint(node, mission),
            &session.map_or_else(
                || "invalid role receipt".to_owned(),
                |id| format!("invalid role receipt for session {id}"),
            ),
        )),
    }
}

fn remote_link_unconfirmed_error(
    node: &NodeSummary,
    action_desc: &str,
    mission_id: &str,
    detail: &str,
) -> CliError {
    let show_cmd = remote_show_hint(node, mission_id);
    CliError {
        code: 1,
        message: format!(
            "{} acknowledged {action_desc}, but its current state could not be confirmed ({detail}). Inspect with `{show_cmd}`.",
            node.name
        ),
    }
}

fn normalize_mission_link(node: &NodeSummary, mission: &companion::Mission) -> Value {
    json!({
        "node": node.id,
        "id": mission.id,
        "title": mission.title,
        "project_id": mission.project,
        "linked_chat": normalize_linked_chat(mission.linked_chat.as_ref()),
    })
}

fn resolve_remote_crew<'a>(
    catalog: &'a Catalog,
    target: &str,
) -> Result<&'a CatalogCrew, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("crew reference must not be empty"));
    }
    if let Some(crew) = catalog.crews.iter().find(|c| c.id == trimmed) {
        return Ok(crew);
    }
    let matches: Vec<&CatalogCrew> = catalog.crews.iter().filter(|c| c.name == trimmed).collect();
    match matches.as_slice() {
        [crew] => Ok(*crew),
        [] => Err(CliError::usage(format!("crew not found: {trimmed}"))),
        many => Err(CliError::usage(format!(
            "ambiguous crew name {trimmed:?}: {}",
            many.iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

pub(super) fn resolve_remote_project<'a>(
    catalog: &'a Catalog,
    target: &str,
) -> Result<&'a CatalogProject, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("project reference must not be empty"));
    }
    if let Some(project) = catalog.projects.iter().find(|p| p.id == trimmed) {
        return Ok(project);
    }
    let matches: Vec<&CatalogProject> = catalog
        .projects
        .iter()
        .filter(|p| p.name == trimmed)
        .collect();
    match matches.as_slice() {
        [project] => Ok(*project),
        [] => Err(CliError::usage(format!("project not found: {trimmed}"))),
        many => Err(CliError::usage(format!(
            "ambiguous project name {trimmed:?}: {}",
            many.iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

pub(super) fn resolve_remote_role<'a>(
    catalog: &'a Catalog,
    target: &str,
) -> Result<&'a CatalogRole, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("role reference must not be empty"));
    }
    let clean = trimmed.strip_prefix('@').unwrap_or(trimmed);
    if clean.is_empty() {
        return Err(CliError::usage("role reference must not be empty"));
    }
    if !trimmed.starts_with('@') {
        if let Some(role) = catalog.roles.iter().find(|r| r.id == trimmed) {
            return Ok(role);
        }
    }
    let handle_matches: Vec<&CatalogRole> =
        catalog.roles.iter().filter(|r| r.handle == clean).collect();
    match handle_matches.as_slice() {
        [role] => return Ok(*role),
        many if many.len() > 1 => {
            return Err(CliError::usage(format!(
                "ambiguous role handle @{clean}: {}",
                many.iter()
                    .map(|r| r.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        _ => {}
    }
    if let Some(role) = catalog.roles.iter().find(|r| r.id == trimmed) {
        return Ok(role);
    }
    Err(CliError::usage(format!("role handle not found: @{clean}")))
}

fn map_companion_session_status(
    status: &companion::SessionStatus,
) -> (&'static str, &'static str, &'static str, bool) {
    // (list lifecycle, show SessionRow.status, show state, is_live)
    // `output::render_mission_list` counts only `lifecycle == "running"` toward LIVE, and
    // `displayed_mission_status` flips `"running"` to `"stopped"` if `running == 0 && total > 0`.
    match status.status.effective() {
        companion::Status::Starting => ("running", "running", "starting", true),
        companion::Status::Working => ("running", "running", "working", true),
        companion::Status::Idle => ("running", "running", "idle", true),
        companion::Status::NeedsYou => ("running", "running", "needs_you", true),
        companion::Status::Stopped => ("stopped", "stopped", "stopped", false),
        companion::Status::Error => ("error", "crashed", "error", false),
        companion::Status::Unrecognized(_) => ("running", "running", "idle", true),
    }
}

fn map_companion_mission_state(state: &MissionState) -> &'static str {
    match state.effective() {
        MissionState::Running => "running",
        MissionState::Stopped | MissionState::Unrecognized(_) => "stopped",
    }
}

fn map_companion_phase(phase: Option<&MissionPhase>) -> Option<&'static str> {
    match phase? {
        MissionPhase::NeedsYou => Some("needs_you"),
        MissionPhase::Failed => Some("failed"),
        MissionPhase::Interrupted => Some("interrupted"),
        MissionPhase::Working => Some("working"),
        MissionPhase::Settled => Some("settled"),
        MissionPhase::Ended => Some("ended"),
        MissionPhase::Unrecognized(_) => None,
    }
}

fn normalize_linked_chat(linked_chat: Option<&companion::LinkedChat>) -> Value {
    match linked_chat {
        Some(chat) => json!({
            "session_id": chat.session_id,
            "title": chat.title,
            "archived": chat.archived,
            "reports": chat.reports,
        }),
        None => Value::Null,
    }
}

fn crew_id_for_name(catalog: Option<&Catalog>, crew_name: Option<&str>) -> Option<String> {
    let name = crew_name?;
    catalog?
        .crews
        .iter()
        .find(|c| c.name == name)
        .map(|c| c.id.clone())
}

fn normalize_mission_list_item(
    node: &NodeSummary,
    overview: &Overview,
    catalog: Option<&Catalog>,
    mission: &companion::Mission,
) -> Value {
    let crew_name = (!mission.crew.is_empty()).then(|| mission.crew.clone());
    let crew_id = crew_id_for_name(catalog, crew_name.as_deref());

    let mut session_statuses = Vec::with_capacity(mission.members.len());
    let mut live_count = 0usize;
    for member in &mission.members {
        let (lifecycle, _, _, is_live) = overview
            .sessions
            .get(&member.session)
            .map(|session| map_companion_session_status(&session.status))
            .unwrap_or(("stopped", "stopped", "stopped", false));
        if is_live {
            live_count += 1;
        }
        session_statuses.push(json!([
            member.session,
            {
                "lifecycle": lifecycle,
            }
        ]));
    }
    let any_session_live = live_count > 0;
    let all_sessions_live = !mission.members.is_empty() && live_count == mission.members.len();

    json!({
        "id": mission.id,
        "node": node.id,
        "crew_id": crew_id,
        "crew_name": crew_name,
        "project_id": mission.project,
        "title": mission.title,
        "status": map_companion_mission_state(&mission.state),
        "cwd": mission.cwd,
        "pinned_at": Value::Null,
        "linked_chat": normalize_linked_chat(mission.linked_chat.as_ref()),
        "pending_ask_count": mission.asks.len(),
        "phase": map_companion_phase(mission.phase.as_ref()),
        "session_statuses": session_statuses,
        "any_session_live": any_session_live,
        "all_sessions_live": all_sessions_live,
    })
}

fn normalize_mission_show(
    node: &NodeSummary,
    overview: &Overview,
    catalog: Option<&Catalog>,
    mission: &companion::Mission,
    goal: Option<String>,
) -> Value {
    let crew_name = (!mission.crew.is_empty()).then(|| mission.crew.clone());
    let crew_id = crew_id_for_name(catalog, crew_name.as_deref());
    let crew = crew_name.as_ref().map(|name| {
        json!({
            "id": crew_id,
            "name": name,
        })
    });

    let mut sessions = Vec::with_capacity(mission.members.len());
    let mut latest_by_handle = BTreeMap::new();
    let mut live_session_count = 0usize;
    let mut stopped_session_count = 0usize;
    let mut crashed_session_count = 0usize;

    for member in &mission.members {
        let session = overview.sessions.get(&member.session);
        let (_, row_status, state, is_live) = session
            .map(|s| map_companion_session_status(&s.status))
            .unwrap_or(("stopped", "stopped", "stopped", false));
        if is_live {
            live_session_count += 1;
        } else if row_status == "crashed" {
            crashed_session_count += 1;
        } else {
            stopped_session_count += 1;
        }
        latest_by_handle.insert(member.handle.clone(), json!({ "state": state }));
        let role_handle = session
            .and_then(|s| s.role_handle.as_deref())
            .map(str::trim)
            .filter(|handle| !handle.is_empty());
        sessions.push(json!({
            "id": member.session,
            "mission_id": mission.id,
            "handle": member.handle,
            "role_handle": role_handle,
            "runtime": session.and_then(|s| s.runtime.as_deref()),
            "agent_model": session.and_then(|s| s.model.as_deref()),
            "agent_effort": session.and_then(|s| s.effort.as_deref()),
            "cwd": session
                .and_then(|s| s.cwd.as_deref())
                .or(mission.cwd.as_deref()),
            "status": row_status,
            "lead": member.lead,
        }));
    }

    let pending_asks: Vec<Value> = mission
        .asks
        .iter()
        .map(|ask| {
            json!({
                "question_id": ask.question,
                "asker": ask.from,
                "prompt": ask.prompt,
                "choices": ask.choices,
            })
        })
        .collect();

    let mut value = json!({
        "node": node.id,
        "mission": {
            "id": mission.id,
            "crew_id": crew_id,
            "crew_name": crew_name,
            "project_id": mission.project,
            "title": mission.title,
            "status": map_companion_mission_state(&mission.state),
            "goal_override": goal,
            "cwd": mission.cwd,
            "started_at": Value::Null,
            "linked_chat": normalize_linked_chat(mission.linked_chat.as_ref()),
        },
        "phase": map_companion_phase(mission.phase.as_ref()),
        "crew": crew,
        "sessions": sessions,
        "latest_session_status_by_handle": latest_by_handle,
        "pending_asks": pending_asks,
        "dismissed_asks": [],
        "pending_ask_count": mission.asks.len(),
        "live_session_count": live_session_count,
        "stopped_session_count": stopped_session_count,
        "crashed_session_count": crashed_session_count,
        "recent_warnings": [],
        "removed_handles": mission.removed_handles,
    });
    if let Some(checkout) = &mission.checkout {
        if let Ok(encoded) = serde_json::to_value(checkout) {
            value["checkout"] = encoded;
        }
    }
    value
}

fn normalize_mission_lifecycle(
    node: &NodeSummary,
    mission: &companion::Mission,
    catalog: Option<&Catalog>,
    status: &str,
) -> Value {
    let crew_name = (!mission.crew.is_empty()).then(|| mission.crew.clone());
    let crew_id = crew_id_for_name(catalog, crew_name.as_deref());
    json!({
        "node": node.id,
        "id": mission.id,
        "title": mission.title,
        "status": status,
        "crew_id": crew_id,
        "crew_name": crew_name,
        "project_id": mission.project,
        "cwd": mission.cwd,
        "started_at": Value::Null,
    })
}

pub(super) async fn run_remote_mission(
    client: &impl Caller,
    node: &NodeSummary,
    command: &MissionCommand,
) -> Result<ToolResponse, CliError> {
    validate_remote_mission_command(command)?;
    match command {
        MissionCommand::List { crew, .. } => {
            let overview = client.remote_overview(&node.id).await?;
            let catalog = if crew.is_some() {
                Some(fetch_remote_catalog(client, node).await?.0)
            } else {
                fetch_remote_catalog(client, node)
                    .await
                    .ok()
                    .map(|(cat, _)| cat)
            };
            let crew_name_filter = match (crew.as_deref(), catalog.as_ref()) {
                (Some(target), Some(cat)) => Some(resolve_remote_crew(cat, target)?.name.clone()),
                _ => None,
            };
            let rows: Vec<Value> = overview
                .missions
                .iter()
                .filter(|mission| {
                    crew_name_filter
                        .as_deref()
                        .is_none_or(|name| mission.crew == name)
                })
                .map(|mission| {
                    normalize_mission_list_item(node, &overview, catalog.as_ref(), mission)
                })
                .collect();
            response(Value::Array(rows))
        }
        MissionCommand::Show { mission } => {
            let target = mission.as_deref().ok_or_else(|| {
                CliError::usage("runner: a mission reference is required with --node")
            })?;
            let overview = client.remote_overview(&node.id).await?;
            let resolved = resolve_remote_mission(&overview, target)?;
            let catalog = fetch_remote_catalog(client, node)
                .await
                .ok()
                .map(|(cat, _)| cat);
            let goal = match client
                .remote_request(
                    &node.id,
                    ClientMessage::Feed(FeedRequest {
                        id: 0,
                        mission: resolved.id.clone(),
                        before: None,
                        limit: 1,
                    }),
                )
                .await
            {
                Ok(feed_res) => serde_json::from_value::<FeedPage>(feed_res.result)
                    .ok()
                    .and_then(|page| page.goal),
                Err(_) => None,
            };
            response(normalize_mission_show(
                node,
                &overview,
                catalog.as_ref(),
                resolved,
                goal,
            ))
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
            ..
        } => {
            let goal_text = read_text(goal.as_deref(), goal_file.as_deref(), "goal")?;
            let raw_cwd = cwd
                .as_deref()
                .map(|path| path.to_string_lossy().into_owned());
            let (catalog, features) = fetch_remote_catalog(client, node).await?;

            let resolved_crew = match crew.as_deref() {
                Some(target) => Some(resolve_remote_crew(&catalog, target)?),
                None => {
                    if !features.iter().any(|f| f == CREWLESS_MISSION_START_FEATURE) {
                        return Err(CliError {
                            code: 1,
                            message: format!(
                                "{} requires a newer Runner version to start a mission without a crew. Pass --crew <name> or update Runner on that computer.",
                                node.name
                            ),
                        });
                    }
                    None
                }
            };

            let resolved_project = match project.as_deref() {
                Some(target) => Some(resolve_remote_project(&catalog, target)?),
                None => None,
            };
            if raw_cwd.is_none() {
                if let Some(proj) = resolved_project {
                    if proj
                        .path
                        .as_deref()
                        .is_none_or(|path| path.trim().is_empty())
                    {
                        return Err(CliError::usage(format!(
                            "project {} on {} has no default path; pass --cwd <remote-path>",
                            proj.name, node.name
                        )));
                    }
                }
            }

            let worktree_spec = match worktree.as_ref() {
                Some(branch) => {
                    if !features.iter().any(|f| f == WORKTREE_START_FEATURE) {
                        return Err(CliError {
                            code: 1,
                            message: format!(
                                "{} requires a newer Runner version to start a mission in a git worktree. Omit --worktree or update Runner on that computer.",
                                node.name
                            ),
                        });
                    }
                    Some(WorktreeSpec {
                        branch: branch.clone(),
                        base: base.clone(),
                    })
                }
                None => None,
            };

            let action = "starting a mission";
            let inspect = mission_list_hint(node);
            let started = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::StartMission {
                        id: 0,
                        crew: resolved_crew.map(|c| c.id.clone()),
                        project: resolved_project.map(|p| p.id.clone()),
                        title: title.clone(),
                        goal: goal_text.clone(),
                        cwd: raw_cwd.clone(),
                        worktree: worktree_spec,
                        cols: DEFAULT_REMOTE_COLS,
                        rows: DEFAULT_REMOTE_ROWS,
                    })),
                )
                .await
                .map_err(|error| write_error(node, action, &inspect, error))?;
            let mission_id = started
                .result
                .get("mission")
                .and_then(Value::as_str)
                .filter(|id| valid_id(id))
                .ok_or_else(|| malformed_reply(node, action, &inspect, "missing mission id"))?
                .to_owned();

            let refreshed = client
                .remote_overview(&node.id)
                .await
                .ok()
                .and_then(|overview| overview.missions.into_iter().find(|m| m.id == mission_id));
            let effective_cwd = refreshed
                .as_ref()
                .and_then(|m| m.cwd.clone())
                .or(raw_cwd)
                .or_else(|| resolved_project.and_then(|p| p.path.clone()));
            let effective_project = refreshed
                .as_ref()
                .and_then(|m| m.project.clone())
                .or_else(|| resolved_project.map(|p| p.id.clone()));
            let effective_crew_name = resolved_crew.map(|c| c.name.clone()).or_else(|| {
                refreshed
                    .as_ref()
                    .filter(|m| !m.crew.is_empty())
                    .map(|m| m.crew.clone())
            });

            response(json!({
                "node": node.id,
                "mission": {
                    "id": mission_id,
                    "crew_id": resolved_crew.map(|c| c.id.clone()),
                    "crew_name": effective_crew_name,
                    "project_id": effective_project,
                    "title": refreshed.as_ref().map(|m| m.title.as_str()).unwrap_or(title.as_str()),
                    "status": "running",
                    "goal_override": goal_text,
                    "cwd": effective_cwd,
                    "started_at": Value::Null,
                    "linked_chat": Value::Null,
                },
                "goal": goal_text.unwrap_or_default(),
            }))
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
            ..
        } => {
            let task_text = read_text(task.as_deref(), task_file.as_deref(), "task")?;
            let overview = client.remote_overview(&node.id).await?;
            let resolved_mission = resolve_remote_mission(&overview, mission)?;
            let (catalog, _) = fetch_remote_catalog(client, node).await?;
            let resolved_role = resolve_remote_role(&catalog, role)?;
            let wire_speed = match speed {
                None | Some(SpeedArg::Inherit) => None,
                Some(SpeedArg::Standard) => Some("standard".to_owned()),
                Some(SpeedArg::Fast) => Some("fast".to_owned()),
            };
            let mission_id = &resolved_mission.id;
            let action = format!("adding a role to mission {mission_id}");
            let result = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::AddMissionRole {
                        id: 0,
                        mission: resolved_mission.id.clone(),
                        role: resolved_role.id.clone(),
                        handle: handle.clone(),
                        runtime: runtime.clone(),
                        model: model.clone(),
                        effort: effort.clone(),
                        speed: wire_speed,
                        task: task_text,
                        cols: DEFAULT_REMOTE_COLS,
                        rows: DEFAULT_REMOTE_ROWS,
                    })),
                )
                .await
                .map_err(|error| {
                    write_error(node, &action, &remote_show_hint(node, mission_id), error)
                })?;
            role_receipt(node, &action, mission_id, &result.result)
        }
        MissionCommand::RemoveRole { mission, handle } => {
            let overview = client.remote_overview(&node.id).await?;
            let resolved_mission = resolve_remote_mission(&overview, mission)?;
            let clean_handle = handle.trim_start_matches('@').to_owned();
            let mission_id = &resolved_mission.id;
            let action = format!("removing a role from mission {mission_id}");
            let result = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::RemoveMissionRole {
                        id: 0,
                        mission: resolved_mission.id.clone(),
                        handle: clean_handle.clone(),
                    })),
                )
                .await
                .map_err(|error| {
                    write_error(node, &action, &remote_show_hint(node, mission_id), error)
                })?;
            role_receipt(node, &action, mission_id, &result.result)
        }
        MissionCommand::Stop { mission } => {
            let target = mission.as_deref().ok_or_else(|| {
                CliError::usage("runner: a mission reference is required with --node")
            })?;
            let overview = client.remote_overview(&node.id).await?;
            let resolved = resolve_remote_mission(&overview, target)?.clone();
            let catalog = (!resolved.crew.is_empty()).then(|| fetch_remote_catalog(client, node));
            let catalog = match catalog {
                Some(fut) => fut.await.ok().map(|(cat, _)| cat),
                None => None,
            };
            let action = format!("stopping mission {}", resolved.id);
            let inspect = remote_show_hint(node, &resolved.id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::StopMission {
                        id: 0,
                        mission: resolved.id.clone(),
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action, &inspect, error))?;
            ensure_null_reply(node, &action, &inspect, &reply.result)?;
            response(normalize_mission_lifecycle(
                node,
                &resolved,
                catalog.as_ref(),
                "stopped",
            ))
        }
        MissionCommand::Resume { mission } => {
            let target = mission.as_deref().ok_or_else(|| {
                CliError::usage("runner: a mission reference is required with --node")
            })?;
            let overview = client.remote_overview(&node.id).await?;
            let resolved = resolve_remote_mission(&overview, target)?.clone();
            let catalog = (!resolved.crew.is_empty()).then(|| fetch_remote_catalog(client, node));
            let catalog = match catalog {
                Some(fut) => fut.await.ok().map(|(cat, _)| cat),
                None => None,
            };
            let action = format!("resuming mission {}", resolved.id);
            let inspect = remote_show_hint(node, &resolved.id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::ResumeMission {
                        id: 0,
                        mission: resolved.id.clone(),
                        cols: DEFAULT_REMOTE_COLS,
                        rows: DEFAULT_REMOTE_ROWS,
                        restore_in_main: false,
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action, &inspect, error))?;
            if reply.result.get("mission").and_then(Value::as_str) != Some(&resolved.id)
                || !reply
                    .result
                    .get("sessions")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| ids.iter().all(|id| id.as_str().is_some_and(valid_id)))
            {
                return Err(malformed_reply(
                    node,
                    &action,
                    &inspect,
                    "invalid resume receipt",
                ));
            }
            response(normalize_mission_lifecycle(
                node,
                &resolved,
                catalog.as_ref(),
                "running",
            ))
        }
        MissionCommand::Archive { mission } => {
            let target = mission.as_deref().ok_or_else(|| {
                CliError::usage("runner: a mission reference is required with --node")
            })?;
            let overview = client.remote_overview(&node.id).await?;
            let resolved = resolve_remote_mission(&overview, target)?.clone();
            let catalog = (!resolved.crew.is_empty()).then(|| fetch_remote_catalog(client, node));
            let catalog = match catalog {
                Some(fut) => fut.await.ok().map(|(cat, _)| cat),
                None => None,
            };
            let action = format!("archiving mission {}", resolved.id);
            let inspect = mission_list_hint(node);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Archive {
                        id: 0,
                        target: ActionTarget {
                            kind: ActionKind::Mission,
                            id: resolved.id.clone(),
                        },
                        with_missions: false,
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action, &inspect, error))?;
            ensure_null_reply(node, &action, &inspect, &reply.result)?;
            let archived_status = match resolved.state.effective() {
                MissionState::Running => "completed",
                MissionState::Stopped | MissionState::Unrecognized(_) => "stopped",
            };
            response(normalize_mission_lifecycle(
                node,
                &resolved,
                catalog.as_ref(),
                archived_status,
            ))
        }
        MissionCommand::Link { mission, chat, .. } => {
            let chat_target = chat
                .as_deref()
                .expect("validate_remote_mission_command requires --chat");
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            if !features.iter().any(|f| f == LINK_MISSION_FEATURE) {
                return Err(CliError {
                    code: 1,
                    message: format!(
                        "{} requires a newer Runner version to link missions remotely. Update Runner on that computer.",
                        node.name
                    ),
                });
            }
            let resolved_mission = resolve_remote_mission(&overview, mission)?;
            let (resolved_chat_id, resolved_chat) = resolve_remote_session(&overview, chat_target)?;
            ensure_remote_chat_kind(resolved_chat_id, resolved_chat)?;
            if let Some(tab) = find_chat_tab(&overview, resolved_chat_id) {
                if tab.project != resolved_mission.project {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "chat {resolved_chat_id} is in another project; a mission links only to a chat in its own project. Move the mission in the sidebar or choose another chat."
                        ),
                    });
                }
            }
            let mission_id = resolved_mission.id.clone();
            let chat_id = resolved_chat_id.to_owned();
            let action_desc = format!("linking mission {mission_id} to chat {chat_id}");
            let inspect = remote_show_hint(node, &mission_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::LinkMission {
                        id: 0,
                        mission: mission_id.clone(),
                        session: chat_id.clone(),
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action_desc, &inspect, error))?;
            ensure_null_reply(node, &action_desc, &inspect, &reply.result)?;

            let refreshed = client.remote_overview(&node.id).await.map_err(|_| {
                remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    "overview unavailable",
                )
            })?;
            let Some(confirmed) = refreshed.missions.iter().find(|m| m.id == mission_id) else {
                return Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &format!("mission {mission_id} was not found in the refreshed overview"),
                ));
            };
            match confirmed.linked_chat.as_ref() {
                Some(linked)
                    if linked.session_id == chat_id && linked.reports && !linked.archived =>
                {
                    response(normalize_mission_link(node, confirmed))
                }
                None => Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    "mission is currently unlinked",
                )),
                Some(linked) if linked.session_id != chat_id => Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &if valid_id(&linked.session_id) {
                        format!("mission is linked to {}", linked.session_id)
                    } else {
                        "mission is linked to a different chat".into()
                    },
                )),
                Some(linked) if linked.archived => Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &format!("chat {chat_id} is archived"),
                )),
                Some(_) => Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &format!("reports are disabled for chat {chat_id}"),
                )),
            }
        }
        MissionCommand::Unlink { mission } => {
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            if !features.iter().any(|f| f == UNLINK_MISSION_FEATURE) {
                return Err(CliError {
                    code: 1,
                    message: format!(
                        "{} requires a newer Runner version to unlink missions remotely. Update Runner on that computer.",
                        node.name
                    ),
                });
            }
            let mission_id = resolve_remote_mission(&overview, mission)?.id.clone();
            let action_desc = format!("unlinking mission {mission_id}");
            let inspect = remote_show_hint(node, &mission_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::UnlinkMission {
                        id: 0,
                        mission: mission_id.clone(),
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action_desc, &inspect, error))?;
            ensure_null_reply(node, &action_desc, &inspect, &reply.result)?;

            let refreshed = client.remote_overview(&node.id).await.map_err(|_| {
                remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    "overview unavailable",
                )
            })?;
            let Some(confirmed) = refreshed.missions.iter().find(|m| m.id == mission_id) else {
                return Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &format!("mission {mission_id} was not found in the refreshed overview"),
                ));
            };
            if let Some(linked) = confirmed.linked_chat.as_ref() {
                return Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &if valid_id(&linked.session_id) {
                        format!("mission is still linked to {}", linked.session_id)
                    } else {
                        "mission is still linked to a chat".into()
                    },
                ));
            }
            response(normalize_mission_link(node, confirmed))
        }
        _ => unreachable!("validate_remote_mission_command rejected unsupported mission verb"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::remote_write::{host_error, HOST_REFUSED_ERROR, HOST_UNSERVED_ERROR};
    use super::*;
    use runner_core::companion::ErrorCode;
    use runner_core::companion::{
        Ask, CatalogSlot, LinkedChat, Member, Session, SessionKind, SessionStatus, Status,
    };
    use runner_core::remote::{
        Computer, HostInfo, RemoteResult, RemoteStatus, RemoteTrust, RouteKind,
    };
    use std::sync::Mutex;

    fn studio_node() -> NodeSummary {
        NodeSummary {
            id: "a1b2 c3d4 e5f6 7890 abcd".into(),
            name: "Studio".into(),
            current: false,
            online: true,
            turned_off: false,
            platform: Some("macos".into()),
            arch: Some("arm64".into()),
            runner_version: Some("0.22.2".into()),
            active_route: Some(RouteKind::Lan),
            active_rtt_ms: Some(2),
            available_routes: vec![RouteKind::Lan],
        }
    }

    fn sample_catalog(include_crews: bool) -> Catalog {
        Catalog {
            roles: vec![
                CatalogRole {
                    id: "role-coder".into(),
                    name: "Coder".into(),
                    handle: "coder".into(),
                    runtime: "codex".into(),
                    model: Some("gpt-5".into()),
                    effort: Some("high".into()),
                    speed: None,
                },
                CatalogRole {
                    id: "role-rev".into(),
                    name: "Reviewer".into(),
                    handle: "reviewer".into(),
                    runtime: "codex".into(),
                    model: None,
                    effort: None,
                    speed: None,
                },
            ],
            runtimes: vec![],
            accounts: vec![],
            active_account: String::new(),
            crews: if include_crews {
                vec![CatalogCrew {
                    id: "crew-1".into(),
                    name: "Duo".into(),
                    slots: vec![CatalogSlot {
                        handle: "coder".into(),
                        role: "role-coder".into(),
                        lead: true,
                    }],
                }]
            } else {
                vec![]
            },
            projects: vec![
                CatalogProject {
                    id: "proj-1".into(),
                    name: "Runner".into(),
                    path: Some("/remote/runner".into()),
                },
                CatalogProject {
                    id: "proj-pathless".into(),
                    name: "Notes".into(),
                    path: None,
                },
            ],
            recent_folders: vec![],
        }
    }

    fn sample_overview() -> Overview {
        let mut sessions = BTreeMap::new();
        sessions.insert(
            "s-starting".into(),
            Session {
                kind: SessionKind::Agent,
                title: "coder".into(),
                runtime: Some("codex".into()),
                role_handle: Some("coder".into()),
                model: Some("gpt-5".into()),
                effort: Some("high".into()),
                cwd: Some("/remote/runner".into()),
                status: SessionStatus {
                    startup_error: None,
                    status: Status::Starting,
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
            },
        );
        sessions.insert(
            "s-stopped".into(),
            Session {
                kind: SessionKind::Agent,
                title: "reviewer".into(),
                runtime: Some("codex".into()),
                role_handle: Some("reviewer".into()),
                model: None,
                effort: None,
                cwd: Some("/remote/runner".into()),
                status: SessionStatus {
                    startup_error: None,
                    status: Status::Stopped,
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
            },
        );

        Overview {
            projects: vec![],
            tabs: vec![],
            missions: vec![
                companion::Mission {
                    id: "01M10000000000000000000001".into(),
                    project: Some("proj-1".into()),
                    title: "Crew Mission".into(),
                    crew: "Duo".into(),
                    state: MissionState::Running,
                    pinned: false,
                    members: vec![Member {
                        handle: "coder".into(),
                        session: "s-starting".into(),
                        lead: true,
                    }],
                    asks: vec![Ask {
                        question: "q-1".into(),
                        from: "coder".into(),
                        prompt: "Ship?".into(),
                        choices: Some(vec!["yes".into(), "no".into()]),
                    }],
                    shells: vec![],
                    linked_chat: Some(LinkedChat {
                        session_id: "chat-1".into(),
                        title: "Main".into(),
                        archived: false,
                        reports: true,
                    }),
                    phase: Some(MissionPhase::NeedsYou),
                    cwd: Some("/remote/runner".into()),
                    checkout: None,
                    removed_handles: vec![],
                },
                companion::Mission {
                    id: "01M20000000000000000000002".into(),
                    project: None,
                    title: "Crewless Mission".into(),
                    crew: String::new(),
                    state: MissionState::Stopped,
                    pinned: false,
                    members: vec![Member {
                        handle: "reviewer".into(),
                        session: "s-stopped".into(),
                        lead: false,
                    }],
                    asks: vec![],
                    shells: vec![],
                    linked_chat: None,
                    phase: Some(MissionPhase::Ended),
                    cwd: Some("/remote/other".into()),
                    checkout: None,
                    removed_handles: vec![],
                },
            ],
            sessions,
            sidebar: None,
            terminal_palette: None,
        }
    }

    struct FakeRemoteMissionCaller {
        write: Mutex<Option<Result<Value, RemoteRequestError>>>,
        overview: Overview,
        catalog: Catalog,
        features: Vec<String>,
        goal: Option<String>,
        sent: Mutex<Vec<ClientMessage>>,
    }

    impl FakeRemoteMissionCaller {
        fn new(features: Vec<&str>, include_crews: bool) -> Self {
            Self {
                write: Mutex::new(None),
                overview: sample_overview(),
                catalog: sample_catalog(include_crews),
                features: features.into_iter().map(str::to_owned).collect(),
                goal: Some("Remote goal from feed".into()),
                sent: Mutex::new(Vec::new()),
            }
        }
    }

    impl Caller for FakeRemoteMissionCaller {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            Err(CliError {
                code: 1,
                message: format!("unexpected local call {name}"),
            })
        }
        async fn remote_status(&self) -> Result<RemoteStatus, CliError> {
            Ok(RemoteStatus::default())
        }
        async fn remote_trust(&self) -> Result<RemoteTrust, CliError> {
            Ok(RemoteTrust::default())
        }
        async fn remote_computers(&self) -> Result<Vec<Computer>, CliError> {
            Ok(vec![Computer {
                id: "a1b2 c3d4 e5f6 7890 abcd".into(),
                fingerprint: "a1b2 c3d4 e5f6 7890 abcd".into(),
                name: "Studio".into(),
                info: HostInfo::normalized("Studio", "macos", "aarch64", "macOS 15", "0.22.2"),
                online: true,
                paired: true,
                ..Default::default()
            }])
        }
        async fn remote_overview(&self, _computer: &str) -> Result<Overview, CliError> {
            Ok(self.overview.clone())
        }
        async fn remote_request(
            &self,
            _computer: &str,
            request: ClientMessage,
        ) -> Result<RemoteResult, RemoteRequestError> {
            self.sent.lock().unwrap().push(request.clone());
            let result = match request {
                ClientMessage::Action(action) => match *action {
                    ActionRequest::Catalog { .. } => serde_json::to_value(&self.catalog).unwrap(),
                    ActionRequest::StartMission { .. } | ActionRequest::AddMissionRole { .. }
                        if self.write.lock().unwrap().is_some() =>
                    {
                        self.write.lock().unwrap().take().unwrap()?
                    }
                    ActionRequest::StartMission { .. } => {
                        json!({"mission": "01M30000000000000000000003"})
                    }
                    ActionRequest::AddMissionRole {
                        mission, handle, ..
                    } => json!({
                        "mission": mission,
                        "handle": handle.unwrap_or_else(|| "reviewer".into()),
                        "session": "01S_ADDED"
                    }),
                    ActionRequest::RemoveMissionRole {
                        mission, handle, ..
                    } => json!({
                        "mission": mission,
                        "handle": handle,
                        "session": "01S_REMOVED"
                    }),
                    ActionRequest::StopMission { .. } => Value::Null,
                    ActionRequest::ResumeMission { mission, .. } => {
                        json!({"mission": mission, "sessions": ["s-stopped"]})
                    }
                    ActionRequest::Archive { .. } => Value::Null,
                    other => panic!("unexpected action {other:?}"),
                },
                ClientMessage::Feed(_) => serde_json::to_value(FeedPage {
                    goal: self.goal.clone(),
                    entries: vec![],
                    before: None,
                })
                .unwrap(),
                other => panic!("unexpected client message {other:?}"),
            };
            Ok(RemoteResult {
                result,
                features: self.features.clone(),
                supports_remote_session_launch: true,
            })
        }
    }

    #[tokio::test]
    async fn mission_list_maps_starting_to_running_lifecycle_and_filters_by_crew_name() {
        let caller = FakeRemoteMissionCaller::new(
            vec![
                "startMission",
                CREWLESS_MISSION_START_FEATURE,
                WORKTREE_START_FEATURE,
            ],
            true,
        );
        let node = studio_node();

        let all = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::List {
                crew: None,
                linked_here: false,
            },
        )
        .await
        .unwrap();
        let rows = all.value.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        // Status::Starting must map to lifecycle == "running" so output::render_mission_list counts LIVE = 1/1.
        assert_eq!(rows[0]["session_statuses"][0][1]["lifecycle"], "running");
        assert_eq!(rows[0]["any_session_live"], true);
        assert_eq!(rows[0]["all_sessions_live"], true);
        assert_eq!(rows[0]["crew_id"], "crew-1");
        assert_eq!(rows[0]["crew_name"], "Duo");
        assert_eq!(rows[1]["crew_id"], Value::Null);
        assert_eq!(rows[1]["crew_name"], Value::Null);

        let mut rendered_bytes = Vec::new();
        output::write_output(
            &mut rendered_bytes,
            &all,
            false,
            false,
            output::View::MissionList,
        )
        .unwrap();
        let rendered = String::from_utf8(rendered_bytes).unwrap();
        assert!(rendered.contains("1/1"), "{rendered}");
        assert!(rendered.contains("running"), "{rendered}");

        // Filtering by crew ID or name filters against Overview.Mission.crew (which holds crew name).
        for crew_ref in ["crew-1", "Duo"] {
            let filtered = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::List {
                    crew: Some(crew_ref.into()),
                    linked_here: false,
                },
            )
            .await
            .unwrap();
            let filtered_rows = filtered.value.as_array().unwrap();
            assert_eq!(filtered_rows.len(), 1, "crew_ref={crew_ref}");
            assert_eq!(filtered_rows[0]["id"], "01M10000000000000000000001");
        }
    }

    #[tokio::test]
    async fn mission_show_normalizes_goal_starting_state_asks_and_linked_chat() {
        let caller = FakeRemoteMissionCaller::new(vec!["startMission"], true);
        let node = studio_node();

        let out = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Show {
                mission: Some("01M1".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(out.value["mission"]["id"], "01M10000000000000000000001");
        assert_eq!(
            out.value["mission"]["goal_override"],
            "Remote goal from feed"
        );
        assert_eq!(out.value["phase"], "needs_you");
        assert_eq!(out.value["live_session_count"], 1);
        assert_eq!(
            out.value["latest_session_status_by_handle"]["coder"]["state"],
            "starting"
        );
        assert_eq!(
            out.value["sessions"][0]["mission_id"],
            "01M10000000000000000000001"
        );
        assert_eq!(out.value["sessions"][0]["status"], "running");
        assert_eq!(out.value["sessions"][0]["role_handle"], "coder");
        assert_eq!(out.value["sessions"][0]["agent_model"], "gpt-5");
        assert_eq!(out.value["sessions"][0]["agent_effort"], "high");
        assert!(out.value["sessions"][0].get("model").is_none());
        assert!(out.value["sessions"][0].get("effort").is_none());
        assert_eq!(out.value["pending_asks"][0]["question_id"], "q-1");
        assert_eq!(out.value["mission"]["linked_chat"]["session_id"], "chat-1");

        let mut rendered_bytes = Vec::new();
        output::write_output(
            &mut rendered_bytes,
            &out,
            false,
            false,
            output::View::MissionShow,
        )
        .unwrap();
        let rendered = String::from_utf8(rendered_bytes).unwrap();
        assert!(rendered.contains("Remote goal from feed"), "{rendered}");
        assert!(rendered.contains("starting"), "{rendered}");
        assert!(rendered.contains("needs you"), "{rendered}");
        assert!(rendered.contains("Ship?"), "{rendered}");
    }

    #[tokio::test]
    async fn mission_show_trusts_session_role_handle_only_and_ignores_current_crew_catalog() {
        let mut caller = FakeRemoteMissionCaller::new(vec!["startMission"], true);
        // Saved crew now maps slot `impl` to `reviewer`, even though the existing mission's
        // member came from an earlier roster. Never infer role_handle from the current crew.
        caller.catalog.crews[0].slots = vec![CatalogSlot {
            handle: "impl".into(),
            role: "role-rev".into(),
            lead: true,
        }];
        caller.overview.missions[0].members = vec![
            Member {
                handle: "impl".into(),
                session: "s-starting".into(),
                lead: true,
            },
            Member {
                handle: "rev".into(),
                session: "s-stopped".into(),
                lead: false,
            },
        ];
        // Real daemon overviews omit `role_handle` for mission members; blank values also stay null.
        caller
            .overview
            .sessions
            .get_mut("s-starting")
            .unwrap()
            .role_handle = None;
        caller
            .overview
            .sessions
            .get_mut("s-stopped")
            .unwrap()
            .role_handle = Some("   ".into());
        let node = studio_node();

        let out = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Show {
                mission: Some("01M1".into()),
            },
        )
        .await
        .unwrap();
        let sessions = out.value["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0]["mission_id"], "01M10000000000000000000001");
        assert_eq!(sessions[0]["handle"], "impl");
        assert_eq!(sessions[0]["role_handle"], Value::Null);
        assert_eq!(sessions[1]["mission_id"], "01M10000000000000000000001");
        assert_eq!(sessions[1]["handle"], "rev");
        assert_eq!(sessions[1]["role_handle"], Value::Null);

        let mut rendered_bytes = Vec::new();
        output::write_output(
            &mut rendered_bytes,
            &out,
            false,
            false,
            output::View::MissionShow,
        )
        .unwrap();
        let rendered = String::from_utf8(rendered_bytes).unwrap();
        assert!(rendered.contains("impl    -"), "{rendered}");
        assert!(rendered.contains("rev     -"), "{rendered}");
        assert!(!rendered.contains("impl    reviewer"), "{rendered}");
        assert!(!rendered.contains("rev     rev"), "{rendered}");
    }

    #[tokio::test]
    async fn mission_start_handles_crewless_with_zero_crews_raw_cwd_and_feature_gates() {
        let node = studio_node();

        // Crewless start with 0 crews on remote host succeeds when crewlessMissionStart is advertised,
        // and passes raw Windows-style `--cwd` verbatim without local canonicalization.
        let caller = FakeRemoteMissionCaller::new(
            vec![
                "startMission",
                CREWLESS_MISSION_START_FEATURE,
                WORKTREE_START_FEATURE,
            ],
            false,
        );
        let raw_win_path = r"C:\Users\dev\repo";
        let out = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Start {
                crew: None,
                goal: Some("Solo".into()),
                goal_file: None,
                title: "Crewless Remote".into(),
                project: None,
                cwd: Some(PathBuf::from(raw_win_path)),
                worktree: Some("feat/remote".into()),
                base: Some("main".into()),
                no_report: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(out.value["mission"]["id"], "01M30000000000000000000003");
        assert_eq!(out.value["mission"]["cwd"], raw_win_path);
        let start_req = {
            let sent = caller.sent.lock().unwrap();
            sent.iter().find_map(|msg| match msg {
                ClientMessage::Action(action) => match action.as_ref() {
                    ActionRequest::StartMission {
                        crew,
                        cwd,
                        worktree,
                        cols,
                        rows,
                        ..
                    } => Some((crew.clone(), cwd.clone(), worktree.clone(), *cols, *rows)),
                    _ => None,
                },
                _ => None,
            })
        };
        assert_eq!(
            start_req,
            Some((
                None,
                Some(raw_win_path.into()),
                Some(WorktreeSpec {
                    branch: "feat/remote".into(),
                    base: Some("main".into()),
                }),
                120,
                40,
            ))
        );

        // Older host lacking crewlessMissionStart fails with exit 1 before sending StartMission.
        let old_host =
            FakeRemoteMissionCaller::new(vec!["startMission", WORKTREE_START_FEATURE], true);
        let err = run_remote_mission(
            &old_host,
            &node,
            &MissionCommand::Start {
                crew: None,
                goal: None,
                goal_file: None,
                title: "Old Host".into(),
                project: Some("Runner".into()),
                cwd: None,
                worktree: None,
                base: None,
                no_report: false,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(err.message.contains("newer Runner version"));
        assert!(old_host
            .sent
            .lock()
            .unwrap()
            .iter()
            .all(|msg| !matches!(msg, ClientMessage::Action(a) if matches!(a.as_ref(), ActionRequest::StartMission { .. }))));

        // Older host lacking worktreeStart fails with exit 1 before sending StartMission.
        let no_wt_host = FakeRemoteMissionCaller::new(
            vec!["startMission", CREWLESS_MISSION_START_FEATURE],
            true,
        );
        let err = run_remote_mission(
            &no_wt_host,
            &node,
            &MissionCommand::Start {
                crew: Some("Duo".into()),
                goal: None,
                goal_file: None,
                title: "No WT".into(),
                project: Some("Runner".into()),
                cwd: None,
                worktree: Some("feat/wt".into()),
                base: None,
                no_report: false,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(err.message.contains("git worktree"));

        // Pathless remote project without `--cwd` fails with exit 2.
        let pathless_err = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Start {
                crew: None,
                goal: None,
                goal_file: None,
                title: "Pathless".into(),
                project: Some("Notes".into()),
                cwd: None,
                worktree: None,
                base: None,
                no_report: false,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(pathless_err.code, 2);
        assert!(pathless_err.message.contains("has no default path"));
    }

    #[tokio::test]
    async fn local_only_flags_and_missing_target_fail_with_exit_two_without_remote_calls() {
        let caller = FakeRemoteMissionCaller::new(vec!["startMission"], true);
        let node = studio_node();
        let bad_commands = vec![
            MissionCommand::List {
                crew: None,
                linked_here: true,
            },
            MissionCommand::Start {
                crew: Some("Duo".into()),
                goal: None,
                goal_file: None,
                title: "No dir".into(),
                project: None,
                cwd: None,
                worktree: None,
                base: None,
                no_report: false,
            },
            MissionCommand::Start {
                crew: Some("Duo".into()),
                goal: None,
                goal_file: None,
                title: "No report".into(),
                project: Some("Runner".into()),
                cwd: None,
                worktree: None,
                base: None,
                no_report: true,
            },
            MissionCommand::AddRole {
                mission: "01M1".into(),
                role: "reviewer".into(),
                handle: None,
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                task: None,
                task_file: None,
                target: Some(TargetArg::Native),
            },
            MissionCommand::Show { mission: None },
            MissionCommand::Stop { mission: None },
            MissionCommand::Resume { mission: None },
            MissionCommand::Archive { mission: None },
        ];
        for cmd in bad_commands {
            let err = run_remote_mission(&caller, &node, &cmd).await.unwrap_err();
            assert_eq!(err.code, 2, "{cmd:?}");
        }
        assert!(caller.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn remote_start_and_add_role_report_each_write_once_with_inspection_hints() {
        use runner_core::protocol::{ClientError as DaemonError, RemoteDispatch};
        let node = studio_node();
        let start = MissionCommand::Start {
            crew: None,
            goal: Some("private-goal".into()),
            goal_file: None,
            title: "test".into(),
            project: None,
            cwd: Some("/host".into()),
            worktree: None,
            base: None,
            no_report: false,
        };
        let add = MissionCommand::AddRole {
            mission: "01M1".into(),
            role: "@reviewer".into(),
            handle: None,
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            task: Some("private-task".into()),
            task_file: None,
            target: None,
        };
        for (command, hint) in [
            (&start, "mission list --json"),
            (&add, "mission show 01M10000000000000000000001 --json"),
        ] {
            for (outcome, expected) in [
                (
                    Err(RemoteRequestError::Daemon(Box::new(
                        DaemonError::remote_unsent("Remote request timed out"),
                    ))),
                    "No write was sent",
                ),
                (
                    Err(host_error(
                        ErrorCode::BadRequest,
                        "Remote request timed out",
                    )),
                    HOST_REFUSED_ERROR,
                ),
                (
                    Err(RemoteRequestError::Daemon(Box::new(DaemonError {
                        remote_dispatch: Some(Box::new(RemoteDispatch::PossiblyDispatched)),
                        ..DaemonError::msg(HOST_REFUSED_ERROR)
                    }))),
                    hint,
                ),
                (
                    Err(RemoteRequestError::Daemon(Box::new(DaemonError::msg(
                        HOST_REFUSED_ERROR,
                    )))),
                    hint,
                ),
                (
                    Err(RemoteRequestError::NoReply(ClientError::NotRunning)),
                    hint,
                ),
                (
                    Ok(json!({"session": "01S_PARTIAL", "mission": "private-text\n"})),
                    hint,
                ),
            ] {
                let caller =
                    FakeRemoteMissionCaller::new(vec![CREWLESS_MISSION_START_FEATURE], true);
                let partial = outcome.is_ok() && matches!(command, MissionCommand::AddRole { .. });
                *caller.write.lock().unwrap() = Some(outcome);
                let err = run_remote_mission(&caller, &node, command)
                    .await
                    .unwrap_err();
                assert_eq!(err.code, 1);
                assert!(err.message.contains(expected), "{err:?}");
                assert!(!err.message.contains("private-"), "{err:?}");
                if partial {
                    assert!(err.message.contains("01S_PARTIAL"));
                }
                let sent = caller.sent.lock().unwrap();
                assert_eq!(sent.iter().filter(|msg| matches!(msg, ClientMessage::Action(action) if !matches!(action.as_ref(), ActionRequest::Catalog { .. }))).count(), 1);
            }
        }
    }

    #[tokio::test]
    async fn role_and_lifecycle_verbs_normalize_output_and_send_expected_actions() {
        let caller = FakeRemoteMissionCaller::new(vec!["startMission"], true);
        let node = studio_node();

        let added = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::AddRole {
                mission: "01M1".into(),
                role: "@reviewer".into(),
                handle: Some("rev-2".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: Some(SpeedArg::Fast),
                task: Some("Audit".into()),
                task_file: None,
                target: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(added.value["mission_id"], "01M10000000000000000000001");
        assert_eq!(added.value["handle"], "rev-2");
        assert_eq!(added.value["session_id"], "01S_ADDED");

        let removed = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::RemoveRole {
                mission: "01M1".into(),
                handle: "@rev-2".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(removed.value["handle"], "rev-2");
        assert_eq!(removed.value["session_id"], "01S_REMOVED");

        let stopped = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Stop {
                mission: Some("01M1".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(stopped.value["status"], "stopped");
        assert_eq!(stopped.value["crew_name"], "Duo");

        let resumed = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Resume {
                mission: Some("01M2".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(resumed.value["status"], "running");

        let archived_running = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Archive {
                mission: Some("01M1".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(archived_running.value["id"], "01M10000000000000000000001");
        assert_eq!(archived_running.value["status"], "completed");

        let mut rendered_bytes = Vec::new();
        output::write_output(
            &mut rendered_bytes,
            &archived_running,
            false,
            false,
            output::View::Mission,
        )
        .unwrap();
        let rendered = String::from_utf8(rendered_bytes).unwrap();
        assert!(rendered.contains("STATUS   completed"), "{rendered}");

        let archived_stopped = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Archive {
                mission: Some("01M2".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(archived_stopped.value["id"], "01M20000000000000000000002");
        assert_eq!(archived_stopped.value["status"], "stopped");
    }

    fn make_session(kind: SessionKind, title: &str) -> Session {
        Session {
            kind,
            title: title.into(),
            runtime: Some("codex".into()),
            role_handle: None,
            model: None,
            effort: None,
            cwd: Some("/remote/runner".into()),
            status: SessionStatus {
                startup_error: None,
                status: Status::Idle,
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
        }
    }

    fn link_overview() -> Overview {
        let mut overview = sample_overview();
        overview.sessions.insert(
            "01C10000000000000000000001".into(),
            make_session(SessionKind::Chat, "Operator A"),
        );
        overview.sessions.insert(
            "01C20000000000000000000002".into(),
            make_session(SessionKind::Chat, "Operator B"),
        );
        overview.sessions.insert(
            "01C30000000000000000000003".into(),
            make_session(SessionKind::Chat, "Recents Chat"),
        );
        overview.sessions.insert(
            "01C40000000000000000000004".into(),
            make_session(SessionKind::Chat, "Other Project Chat"),
        );
        overview.sessions.insert(
            "01C50000000000000000000005".into(),
            make_session(SessionKind::Chat, "Unknown Pane Chat"),
        );
        overview.sessions.insert(
            "01C60000000000000000000006".into(),
            make_session(SessionKind::Chat, "Tabless Chat"),
        );
        overview.sessions.insert(
            "01SH0000000000000000000001".into(),
            make_session(SessionKind::Shell, "Shell"),
        );
        overview.sessions.insert(
            "01UN0000000000000000000001".into(),
            make_session(SessionKind::Unrecognized("future".into()), "Future"),
        );
        // Ambiguous prefix `01AM` spans both Chat and Shell; exact `01EX` is a prefix of `01EX_LONG`.
        overview.sessions.insert(
            "01AM_CHAT".into(),
            make_session(SessionKind::Chat, "Ambiguous Chat"),
        );
        overview.sessions.insert(
            "01AM_SHELL".into(),
            make_session(SessionKind::Shell, "Ambiguous Shell"),
        );
        overview
            .sessions
            .insert("01EX".into(), make_session(SessionKind::Chat, "Exact Chat"));
        overview.sessions.insert(
            "01EX_LONG".into(),
            make_session(SessionKind::Chat, "Exact Long Chat"),
        );

        overview.tabs = vec![
            companion::Tab {
                id: "tab-split-proj1".into(),
                project: Some("proj-1".into()),
                name: "Split Proj1".into(),
                pinned: false,
                panes: companion::Pane::Split {
                    split: companion::SplitDirection::Row,
                    sizes: [0.5, 0.5],
                    a: Box::new(companion::Pane::Leaf {
                        session: Some("01C10000000000000000000001".into()),
                    }),
                    b: Box::new(companion::Pane::Split {
                        split: companion::SplitDirection::Column,
                        sizes: [0.5, 0.5],
                        a: Box::new(companion::Pane::Leaf {
                            session: Some("01EX".into()),
                        }),
                        b: Box::new(companion::Pane::Leaf {
                            session: Some("01C20000000000000000000002".into()),
                        }),
                    }),
                },
                shells: vec![],
                has_local_files: false,
            },
            companion::Tab {
                id: "tab-recents".into(),
                project: None,
                name: "Recents".into(),
                pinned: false,
                panes: companion::Pane::Leaf {
                    session: Some("01C30000000000000000000003".into()),
                },
                shells: vec![],
                has_local_files: false,
            },
            companion::Tab {
                id: "tab-split-proj2".into(),
                project: Some("proj-2".into()),
                name: "Other Project".into(),
                pinned: false,
                panes: companion::Pane::Split {
                    split: companion::SplitDirection::Row,
                    sizes: [0.5, 0.5],
                    a: Box::new(companion::Pane::Leaf { session: None }),
                    b: Box::new(companion::Pane::Leaf {
                        session: Some("01C40000000000000000000004".into()),
                    }),
                },
                shells: vec![],
                has_local_files: false,
            },
            companion::Tab {
                id: "tab-unknown".into(),
                project: Some("proj-2".into()),
                name: "Unknown".into(),
                pinned: false,
                panes: companion::Pane::Unknown(
                    json!({"futureLayout": "01C50000000000000000000005"}),
                ),
                shells: vec![],
                has_local_files: false,
            },
        ];
        overview
    }

    struct ScriptedLinkCaller {
        lookup: Mutex<Option<Result<RemoteResult, RemoteRequestError>>>,
        write: Mutex<Option<Result<RemoteResult, RemoteRequestError>>>,
        readback: Mutex<Option<Result<Overview, CliError>>>,
        sent_requests: Mutex<Vec<ClientMessage>>,
        write_count: Mutex<usize>,
        readback_count: Mutex<usize>,
    }

    impl ScriptedLinkCaller {
        fn new(
            lookup: Result<(Overview, Vec<&str>), CliError>,
            write: Option<Result<Value, RemoteRequestError>>,
            readback: Option<Result<Overview, CliError>>,
        ) -> Self {
            let lookup = lookup
                .map_err(|error| {
                    RemoteRequestError::BeforeSubmission(match error.code {
                        3 => ClientError::NotRunning,
                        5 => ClientError::Blocked,
                        _ => ClientError::Protocol(error.message),
                    })
                })
                .map(|(ov, features)| RemoteResult {
                    result: serde_json::to_value(ov).unwrap(),
                    features: features.into_iter().map(str::to_owned).collect(),
                    supports_remote_session_launch: true,
                });
            let write = write.map(|res| {
                res.map(|result| RemoteResult {
                    result,
                    features: vec![],
                    supports_remote_session_launch: true,
                })
            });
            Self {
                lookup: Mutex::new(Some(lookup)),
                write: Mutex::new(write),
                readback: Mutex::new(readback),
                sent_requests: Mutex::new(Vec::new()),
                write_count: Mutex::new(0),
                readback_count: Mutex::new(0),
            }
        }

        fn writes(&self) -> usize {
            *self.write_count.lock().unwrap()
        }

        fn readbacks(&self) -> usize {
            *self.readback_count.lock().unwrap()
        }

        fn requests(&self) -> Vec<ClientMessage> {
            self.sent_requests.lock().unwrap().clone()
        }
    }

    impl Caller for ScriptedLinkCaller {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            panic!("unexpected local call {name}");
        }
        async fn remote_overview(&self, _computer: &str) -> Result<Overview, CliError> {
            *self.readback_count.lock().unwrap() += 1;
            self.readback
                .lock()
                .unwrap()
                .take()
                .expect("unexpected extra remote_overview call")
        }
        async fn remote_request(
            &self,
            _computer: &str,
            request: ClientMessage,
        ) -> Result<RemoteResult, RemoteRequestError> {
            self.sent_requests.lock().unwrap().push(request.clone());
            match request {
                ClientMessage::Overview(_) => self
                    .lookup
                    .lock()
                    .unwrap()
                    .take()
                    .expect("unexpected extra lookup overview request"),
                ClientMessage::Action(action)
                    if matches!(
                        action.as_ref(),
                        ActionRequest::LinkMission { .. } | ActionRequest::UnlinkMission { .. }
                    ) =>
                {
                    *self.write_count.lock().unwrap() += 1;
                    self.write
                        .lock()
                        .unwrap()
                        .take()
                        .expect("unexpected extra write action (replay!)")
                }
                other => panic!("unexpected remote request {other:?}"),
            }
        }
    }

    fn overview_with_link(mission_id: &str, linked_chat: Option<LinkedChat>) -> Overview {
        let mut ov = link_overview();
        ov.missions
            .iter_mut()
            .find(|m| m.id == mission_id)
            .unwrap()
            .linked_chat = linked_chat;
        ov
    }

    #[tokio::test]
    async fn remote_mission_link_relink_unlink_outputs_and_three_request_budget() {
        let node = studio_node();
        let mission_id = "01M10000000000000000000001";
        let chat_a = "01C10000000000000000000001";
        let chat_b = "01C20000000000000000000002";

        // 1. Link using trimmed prefixes (with spaces around both mission and chat) -> 3 requests, 0 Catalog.
        let mut initial = link_overview();
        initial.missions[0].linked_chat = None;
        let after_a = overview_with_link(
            mission_id,
            Some(LinkedChat {
                session_id: chat_a.into(),
                title: "Operator A".into(),
                archived: false,
                reports: true,
            }),
        );
        let caller = ScriptedLinkCaller::new(
            Ok((initial, vec![LINK_MISSION_FEATURE])),
            Some(Ok(Value::Null)),
            Some(Ok(after_a)),
        );
        let linked = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::Link {
                mission: "  01M1  ".into(),
                chat: Some("  01C1  ".into()),
                no_report: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(caller.requests().len(), 2);
        assert_eq!(caller.writes(), 1);
        assert_eq!(caller.readbacks(), 1);
        assert!(matches!(
            &caller.requests()[1],
            ClientMessage::Action(a)
                if matches!(a.as_ref(), ActionRequest::LinkMission { mission, session, .. } if mission == mission_id && session == chat_a)
        ));
        assert_eq!(
            linked.value,
            json!({
                "node": node.id,
                "id": mission_id,
                "title": "Crew Mission",
                "project_id": "proj-1",
                "linked_chat": {
                    "session_id": chat_a,
                    "title": "Operator A",
                    "archived": false,
                    "reports": true,
                }
            })
        );

        // Verify JSON, quiet, and human output formats via View::MissionLink.
        let mut json_buf = Vec::new();
        output::write_output(
            &mut json_buf,
            &linked,
            true,
            false,
            output::View::MissionLink,
        )
        .unwrap();
        let parsed_json: Value = serde_json::from_slice(&json_buf).unwrap();
        assert_eq!(parsed_json, linked.value);

        let mut quiet_buf = Vec::new();
        output::write_output(
            &mut quiet_buf,
            &linked,
            false,
            true,
            output::View::MissionLink,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(quiet_buf).unwrap(),
            format!("{mission_id}\n")
        );

        let mut human_buf = Vec::new();
        output::write_output(
            &mut human_buf,
            &linked,
            false,
            false,
            output::View::MissionLink,
        )
        .unwrap();
        let human = String::from_utf8(human_buf).unwrap();
        assert!(human.contains(mission_id), "{human}");
        assert!(human.contains("Crew Mission"), "{human}");
        assert!(
            human.contains(&format!("Operator A ({chat_a}), reports on")),
            "{human}"
        );

        // 2. Relink to second chat in nested right split -> exactly one write.
        let before_relink = overview_with_link(
            mission_id,
            Some(LinkedChat {
                session_id: chat_a.into(),
                title: "Operator A".into(),
                archived: false,
                reports: true,
            }),
        );
        let after_b = overview_with_link(
            mission_id,
            Some(LinkedChat {
                session_id: chat_b.into(),
                title: "Operator B".into(),
                archived: false,
                reports: true,
            }),
        );
        let relink_caller = ScriptedLinkCaller::new(
            Ok((before_relink, vec![LINK_MISSION_FEATURE])),
            Some(Ok(Value::Null)),
            Some(Ok(after_b)),
        );
        let relinked = run_remote_mission(
            &relink_caller,
            &node,
            &MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01C2".into()),
                no_report: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(relink_caller.writes(), 1);
        assert_eq!(relink_caller.readbacks(), 1);
        assert_eq!(relinked.value["linked_chat"]["session_id"], chat_b);

        // 3. Relink to same chat when previously muted (reports: false) still sends one write to re-enable reports.
        let muted = overview_with_link(
            mission_id,
            Some(LinkedChat {
                session_id: chat_b.into(),
                title: "Operator B".into(),
                archived: false,
                reports: false,
            }),
        );
        let unmuted = overview_with_link(
            mission_id,
            Some(LinkedChat {
                session_id: chat_b.into(),
                title: "Operator B".into(),
                archived: false,
                reports: true,
            }),
        );
        let same_caller = ScriptedLinkCaller::new(
            Ok((muted, vec![LINK_MISSION_FEATURE])),
            Some(Ok(Value::Null)),
            Some(Ok(unmuted)),
        );
        let same_out = run_remote_mission(
            &same_caller,
            &node,
            &MissionCommand::Link {
                mission: mission_id.into(),
                chat: Some(chat_b.into()),
                no_report: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(same_caller.writes(), 1);
        assert_eq!(same_out.value["linked_chat"]["reports"], true);

        // 4. Unlink checks only unlinkMission -> 3 requests, null linked_chat, quiet ID, human `-`.
        let before_unlink = overview_with_link(
            mission_id,
            Some(LinkedChat {
                session_id: chat_b.into(),
                title: "Operator B".into(),
                archived: false,
                reports: true,
            }),
        );
        let after_unlink = overview_with_link(mission_id, None);
        let unlink_caller = ScriptedLinkCaller::new(
            Ok((before_unlink, vec![UNLINK_MISSION_FEATURE])),
            Some(Ok(Value::Null)),
            Some(Ok(after_unlink)),
        );
        let unlinked = run_remote_mission(
            &unlink_caller,
            &node,
            &MissionCommand::Unlink {
                mission: "  01M1  ".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(unlink_caller.requests().len(), 2);
        assert_eq!(unlink_caller.writes(), 1);
        assert_eq!(unlink_caller.readbacks(), 1);
        assert_eq!(
            unlinked.value,
            json!({
                "node": node.id,
                "id": mission_id,
                "title": "Crew Mission",
                "project_id": "proj-1",
                "linked_chat": Value::Null,
            })
        );

        let mut unlink_quiet = Vec::new();
        output::write_output(
            &mut unlink_quiet,
            &unlinked,
            false,
            true,
            output::View::MissionLink,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(unlink_quiet).unwrap(),
            format!("{mission_id}\n")
        );

        let mut unlink_human = Vec::new();
        output::write_output(
            &mut unlink_human,
            &unlinked,
            false,
            false,
            output::View::MissionLink,
        )
        .unwrap();
        let unlink_human_str = String::from_utf8(unlink_human).unwrap();
        assert!(
            unlink_human_str.contains("LINKED TO  -"),
            "{unlink_human_str}"
        );
    }

    #[tokio::test]
    async fn remote_mission_link_preflight_ids_kinds_panes_recents_and_capabilities() {
        let node = studio_node();
        let all_features = vec![LINK_MISSION_FEATURE, UNLINK_MISSION_FEATURE];

        // 1. Usage validation failures exit 2 before contacting the peer (zero requests).
        for bad in [
            MissionCommand::Link {
                mission: "   ".into(),
                chat: Some("01C1".into()),
                no_report: false,
            },
            MissionCommand::Link {
                mission: "  remote:host:01M1 ".into(),
                chat: Some("01C1".into()),
                no_report: false,
            },
            MissionCommand::Link {
                mission: "01M1".into(),
                chat: None,
                no_report: false,
            },
            MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("   ".into()),
                no_report: false,
            },
            MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("remote:host:01C1".into()),
                no_report: false,
            },
            MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("  remote:host:01C1  ".into()),
                no_report: false,
            },
            MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01C1".into()),
                no_report: true,
            },
            MissionCommand::Unlink {
                mission: "   ".into(),
            },
            MissionCommand::Unlink {
                mission: "  remote:host:01M1 ".into(),
            },
        ] {
            let caller =
                ScriptedLinkCaller::new(Ok((link_overview(), all_features.clone())), None, None);
            let err = run_remote_mission(&caller, &node, &bad).await.unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
            assert!(caller.requests().is_empty(), "{bad:?}");
            assert_eq!(caller.writes(), 0, "{bad:?}");
        }

        // 2. Missing or ambiguous IDs (including archived chats absent from overview) exit 2 with zero writes.
        for bad in [
            MissionCommand::Link {
                mission: "01M_MISSING".into(),
                chat: Some("01C1".into()),
                no_report: false,
            },
            MissionCommand::Link {
                mission: "01M".into(),
                chat: Some("01C1".into()),
                no_report: false,
            },
            MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01ARCHIVED_ABSENT".into()),
                no_report: false,
            },
            MissionCommand::Unlink {
                mission: "01M_MISSING".into(),
            },
            MissionCommand::Unlink {
                mission: "01M".into(),
            },
        ] {
            let caller =
                ScriptedLinkCaller::new(Ok((link_overview(), all_features.clone())), None, None);
            let err = run_remote_mission(&caller, &node, &bad).await.unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
            assert_eq!(caller.writes(), 0, "{bad:?}");
        }

        // Mixed-kind session prefix ambiguity (Chat + Shell) matches across all kinds,
        // reports only the match count without listing candidate IDs or titles, and makes zero writes.
        let amb_caller =
            ScriptedLinkCaller::new(Ok((link_overview(), all_features.clone())), None, None);
        let amb_err = run_remote_mission(
            &amb_caller,
            &node,
            &MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01AM".into()),
                no_report: false,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(amb_err.code, 2, "{amb_err:?}");
        assert!(
            amb_err.message.contains("matched 2 sessions")
                && amb_err.message.contains("longer prefix"),
            "{}",
            amb_err.message
        );
        for leaked in [
            "01AM_CHAT",
            "01AM_SHELL",
            "Ambiguous Chat",
            "Ambiguous Shell",
        ] {
            assert!(
                !amb_err.message.contains(leaked),
                "ambiguous session error leaked {leaked:?}: {}",
                amb_err.message
            );
        }
        assert_eq!(amb_caller.writes(), 0);

        // Exact session ID wins even when another session starts with it (`01EX` vs `01EX_LONG`).
        let after_exact = overview_with_link(
            "01M10000000000000000000001",
            Some(LinkedChat {
                session_id: "01EX".into(),
                title: "Exact Chat".into(),
                archived: false,
                reports: true,
            }),
        );
        let exact_caller = ScriptedLinkCaller::new(
            Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
            Some(Ok(Value::Null)),
            Some(Ok(after_exact)),
        );
        let exact_out = run_remote_mission(
            &exact_caller,
            &node,
            &MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01EX".into()),
                no_report: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(exact_caller.writes(), 1);
        assert_eq!(exact_out.value["linked_chat"]["session_id"], "01EX");

        // 3. Non-chat kinds (Shell, Agent/member, Unrecognized) exit 1 with zero writes.
        for non_chat in ["01SH", "s-starting", "01UN"] {
            let caller = ScriptedLinkCaller::new(
                Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
                None,
                None,
            );
            let err = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Link {
                    mission: "01M1".into(),
                    chat: Some(non_chat.into()),
                    no_report: false,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1, "{non_chat}: {err:?}");
            assert_eq!(caller.writes(), 0, "{non_chat}");
        }

        // 4. Cross-project refusal (split pane right side, Recents vs project, project vs Recents) exits 1, 0 writes.
        for (mission, chat) in [
            ("01M1", "01C4"), // proj-1 vs split pane in proj-2
            ("01M1", "01C3"), // proj-1 vs Recents
            ("01M2", "01C1"), // Recents vs split pane in proj-1
        ] {
            let caller = ScriptedLinkCaller::new(
                Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
                None,
                None,
            );
            let err = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Link {
                    mission: mission.into(),
                    chat: Some(chat.into()),
                    no_report: false,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1, "{mission}->{chat}: {err:?}");
            assert!(
                err.message.contains("sidebar") && err.message.contains("another chat"),
                "{mission}->{chat}: {}",
                err.message
            );
            assert_eq!(caller.writes(), 0, "{mission}->{chat}");
        }

        // 5. Two known Recents entries match and send one write.
        let after_recents = overview_with_link(
            "01M20000000000000000000002",
            Some(LinkedChat {
                session_id: "01C30000000000000000000003".into(),
                title: "Recents Chat".into(),
                archived: false,
                reports: true,
            }),
        );
        let recents_caller = ScriptedLinkCaller::new(
            Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
            Some(Ok(Value::Null)),
            Some(Ok(after_recents)),
        );
        let recents_out = run_remote_mission(
            &recents_caller,
            &node,
            &MissionCommand::Link {
                mission: "01M2".into(),
                chat: Some("01C3".into()),
                no_report: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(recents_caller.writes(), 1);
        assert_eq!(recents_out.value["project_id"], Value::Null);
        assert_eq!(
            recents_out.value["linked_chat"]["session_id"],
            "01C30000000000000000000003"
        );

        // 6. Visible chat with Pane::Unknown or no decoded leaf delegates project check to the host.
        for chat_id in ["01C50000000000000000000005", "01C60000000000000000000006"] {
            let after_unknown = overview_with_link(
                "01M10000000000000000000001",
                Some(LinkedChat {
                    session_id: chat_id.into(),
                    title: "Chat".into(),
                    archived: false,
                    reports: true,
                }),
            );
            let caller = ScriptedLinkCaller::new(
                Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
                Some(Ok(Value::Null)),
                Some(Ok(after_unknown)),
            );
            let out = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Link {
                    mission: "01M1".into(),
                    chat: Some(chat_id.into()),
                    no_report: false,
                },
            )
            .await
            .unwrap();
            assert_eq!(caller.writes(), 1, "{chat_id}");
            assert_eq!(out.value["linked_chat"]["session_id"], chat_id);
        }

        // 7. Independent capability checks: linkMission only checks linkMission; unlinkMission only checks unlinkMission.
        let unlink_only = ScriptedLinkCaller::new(
            Ok((link_overview(), vec![UNLINK_MISSION_FEATURE])),
            None,
            None,
        );
        let err = run_remote_mission(
            &unlink_only,
            &node,
            &MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01C1".into()),
                no_report: false,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(
            err.message.contains("newer Runner version"),
            "{}",
            err.message
        );
        assert_eq!(unlink_only.writes(), 0);

        let link_only = ScriptedLinkCaller::new(
            Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
            None,
            None,
        );
        let err = run_remote_mission(
            &link_only,
            &node,
            &MissionCommand::Unlink {
                mission: "01M1".into(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(
            err.message.contains("newer Runner version"),
            "{}",
            err.message
        );
        assert_eq!(link_only.writes(), 0);
    }

    #[tokio::test]
    async fn remote_mission_link_and_unlink_failure_classification_recovery_and_zero_replays() {
        let node = studio_node();
        let mission_id = "01M10000000000000000000001";
        let chat_a = "01C10000000000000000000001";
        let expected_show = format!(
            "runner --node \"{}\" mission show {} --json",
            node.id, mission_id
        );

        // 1. Pre-dispatch connection errors on lookup stay unchanged (including exit 3 / exit 5).
        for (code, msg) in [
            (3, runner_cli::client::NOT_RUNNING_MESSAGE),
            (5, runner_cli::client::BLOCKED_MESSAGE),
        ] {
            let caller = ScriptedLinkCaller::new(
                Err(CliError {
                    code,
                    message: msg.into(),
                }),
                None,
                None,
            );
            let err = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Link {
                    mission: "01M1".into(),
                    chat: Some("01C1".into()),
                    no_report: false,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, code);
            assert_eq!(err.message, msg);
            assert_eq!(caller.writes(), 0);
        }

        // 2. Both exact sanitized host refusals preserve the refusal verbatim on exit 1, zero replays.
        for (code, refusal) in [
            (ErrorCode::BadRequest, HOST_REFUSED_ERROR),
            (ErrorCode::UnknownRequest, HOST_UNSERVED_ERROR),
        ] {
            for cmd in [
                MissionCommand::Link {
                    mission: "01M1".into(),
                    chat: Some("01C1".into()),
                    no_report: false,
                },
                MissionCommand::Unlink {
                    mission: "01M1".into(),
                },
            ] {
                let caller = ScriptedLinkCaller::new(
                    Ok((
                        link_overview(),
                        vec![LINK_MISSION_FEATURE, UNLINK_MISSION_FEATURE],
                    )),
                    Some(Err(host_error(code.clone(), "different host copy"))),
                    None,
                );
                let err = run_remote_mission(&caller, &node, &cmd).await.unwrap_err();
                assert_eq!(err.code, 1);
                assert_eq!(err.message, refusal);
                assert_eq!(caller.writes(), 1);
                assert_eq!(caller.readbacks(), 0);
            }
        }

        // 3. Uncertain write errors (timeout, route loss, reconnect/rate-limit retry-advice errors,
        //    local daemon disconnect code 3) exit 1, say change may have succeeded, suppress generic
        //    retry / try-again advice, suggest mission show, 0 replays.
        for write_err in [
            CliError {
                code: 1,
                message: "Remote request timed out".into(),
            },
            CliError {
                code: 1,
                message: "Remote route closed: routeClosed (1006).".into(),
            },
            CliError {
                code: 1,
                message: "The signed-in computer changed; try again.".into(),
            },
            CliError {
                code: 1,
                message: "Remote relay rate limited; waiting to retry.".into(),
            },
            CliError {
                code: 3,
                message: runner_cli::client::NOT_RUNNING_MESSAGE.into(),
            },
        ] {
            for (cmd, expect_chat) in [
                (
                    MissionCommand::Link {
                        mission: "01M1".into(),
                        chat: Some("01C1".into()),
                        no_report: false,
                    },
                    true,
                ),
                (
                    MissionCommand::Unlink {
                        mission: "01M1".into(),
                    },
                    false,
                ),
            ] {
                let caller = ScriptedLinkCaller::new(
                    Ok((
                        link_overview(),
                        vec![LINK_MISSION_FEATURE, UNLINK_MISSION_FEATURE],
                    )),
                    Some(Err(RemoteRequestError::NoReply(if write_err.code == 3 {
                        ClientError::NotRunning
                    } else {
                        ClientError::Protocol(write_err.message.clone())
                    }))),
                    None,
                );
                let err = run_remote_mission(&caller, &node, &cmd).await.unwrap_err();
                assert_eq!(err.code, 1, "{}: {:?}", write_err.message, err);
                assert!(
                    err.message.contains("may have succeeded"),
                    "{}",
                    err.message
                );
                assert!(
                    err.message.contains(&expected_show),
                    "expected `{expected_show}` in `{}`",
                    err.message
                );
                if expect_chat {
                    assert!(err.message.contains(chat_a), "{}", err.message);
                }
                let lower = err.message.to_ascii_lowercase();
                assert!(
                    !lower.contains("retry") && !lower.contains("try again"),
                    "generic retry advice leaked: {}",
                    err.message
                );
                assert!(
                    !err.message.contains("Open Runner"),
                    "generic reconnect advice leaked: {}",
                    err.message
                );
                assert_eq!(caller.writes(), 1);
                assert_eq!(caller.readbacks(), 0);
            }
        }

        let malformed = ScriptedLinkCaller::new(
            Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
            Some(Ok(json!({"private": "untrusted"}))),
            None,
        );
        let error = run_remote_mission(
            &malformed,
            &node,
            &MissionCommand::Link {
                mission: "01M1".into(),
                chat: Some("01C1".into()),
                no_report: false,
            },
        )
        .await
        .unwrap_err();
        assert!(error.message.contains(&expected_show));
        assert!(error.message.contains("may have succeeded"));
        assert!(!error.message.contains("untrusted"));
        assert_eq!(malformed.writes(), 1);
        assert_eq!(malformed.readbacks(), 0);

        // 4. Acknowledged write + failed readback (timeout, route loss, reconnect/rate-limit retry-advice
        //    errors, local disconnect code 3) -> exit 1, says acknowledged but could not be confirmed,
        //    suppresses generic retry / try-again advice, suggests show, 0 replays.
        for readback_err in [
            CliError {
                code: 1,
                message: "Remote request timed out".into(),
            },
            CliError {
                code: 1,
                message: "Local network route closed.".into(),
            },
            CliError {
                code: 1,
                message: "The signed-in computer changed; try again.".into(),
            },
            CliError {
                code: 1,
                message: "Remote relay rate limited; waiting to retry.".into(),
            },
            CliError {
                code: 3,
                message: runner_cli::client::NOT_RUNNING_MESSAGE.into(),
            },
        ] {
            let caller = ScriptedLinkCaller::new(
                Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
                Some(Ok(Value::Null)),
                Some(Err(readback_err)),
            );
            let err = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Link {
                    mission: "01M1".into(),
                    chat: Some("01C1".into()),
                    no_report: false,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(err.message.contains("acknowledged"), "{}", err.message);
            assert!(
                err.message.contains("could not be confirmed"),
                "{}",
                err.message
            );
            assert!(err.message.contains(&expected_show), "{}", err.message);
            assert!(err.message.contains(chat_a), "{}", err.message);
            let lower = err.message.to_ascii_lowercase();
            assert!(
                !lower.contains("retry") && !lower.contains("try again"),
                "{}",
                err.message
            );
            assert_eq!(caller.writes(), 1);
            assert_eq!(caller.readbacks(), 1);
        }

        // 5. Acknowledged link + missing mission or stale/muted/archived readback -> exit 1, 0 replays.
        let mut missing_mission = link_overview();
        missing_mission.missions.retain(|m| m.id != mission_id);
        let stale_cases = vec![
            missing_mission,
            overview_with_link(mission_id, None),
            overview_with_link(
                mission_id,
                Some(LinkedChat {
                    session_id: "01C20000000000000000000002".into(),
                    title: "Operator B".into(),
                    archived: false,
                    reports: true,
                }),
            ),
            overview_with_link(
                mission_id,
                Some(LinkedChat {
                    session_id: chat_a.into(),
                    title: "Operator A".into(),
                    archived: false,
                    reports: false,
                }),
            ),
            overview_with_link(
                mission_id,
                Some(LinkedChat {
                    session_id: chat_a.into(),
                    title: "Operator A".into(),
                    archived: true,
                    reports: true,
                }),
            ),
        ];
        for bad_readback in stale_cases {
            let caller = ScriptedLinkCaller::new(
                Ok((link_overview(), vec![LINK_MISSION_FEATURE])),
                Some(Ok(Value::Null)),
                Some(Ok(bad_readback)),
            );
            let err = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Link {
                    mission: "01M1".into(),
                    chat: Some("01C1".into()),
                    no_report: false,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(err.message.contains("acknowledged"), "{}", err.message);
            assert!(
                err.message.contains("could not be confirmed"),
                "{}",
                err.message
            );
            assert!(err.message.contains(&expected_show), "{}", err.message);
            assert!(err.message.contains(chat_a), "{}", err.message);
            assert_eq!(caller.writes(), 1);
            assert_eq!(caller.readbacks(), 1);
        }

        // 6. Acknowledged unlink + missing mission or still-linked readback -> exit 1, 0 replays.
        let mut missing_for_unlink = link_overview();
        missing_for_unlink.missions.retain(|m| m.id != mission_id);
        for bad_readback in [
            missing_for_unlink,
            overview_with_link(
                mission_id,
                Some(LinkedChat {
                    session_id: chat_a.into(),
                    title: "Operator A".into(),
                    archived: false,
                    reports: true,
                }),
            ),
        ] {
            let caller = ScriptedLinkCaller::new(
                Ok((link_overview(), vec![UNLINK_MISSION_FEATURE])),
                Some(Ok(Value::Null)),
                Some(Ok(bad_readback)),
            );
            let err = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Unlink {
                    mission: "01M1".into(),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(err.message.contains("acknowledged"), "{}", err.message);
            assert!(
                err.message.contains("could not be confirmed"),
                "{}",
                err.message
            );
            assert!(err.message.contains(&expected_show), "{}", err.message);
            assert_eq!(caller.writes(), 1);
            assert_eq!(caller.readbacks(), 1);
        }
    }
}
