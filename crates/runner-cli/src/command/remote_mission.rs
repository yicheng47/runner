use std::collections::BTreeMap;

use runner_core::companion::{
    self, ActionKind, ActionRequest, ActionTarget, AnswerRequest, Catalog, CatalogCrew,
    CatalogProject, CatalogRole, ClientMessage, FeedContent, FeedEntry, FeedPage, FeedRequest,
    MissionPhase, MissionState, Overview, ANSWER_NOTE_FEATURE, CREWLESS_MISSION_START_FEATURE,
    FEED_INCLUDE_ALL_FEATURE,
};
use runner_core::protocol::WorktreeSpec;

use super::remote_overview::{
    fetch_remote_overview_with_capabilities, interpret_remote_session_status, RemoteMemberBucket,
    RemoteMemberStatus, RemoteOverviewWithCapabilities,
};
use super::remote_write::{ensure_null_reply, malformed_reply, valid_id, write_error};
use super::*;

pub(super) const DEFAULT_REMOTE_COLS: u16 = 120;
pub(super) const DEFAULT_REMOTE_ROWS: u16 = 40;
pub(super) const WORKTREE_START_FEATURE: &str = "worktreeStart";
const LINK_MISSION_FEATURE: &str = "linkMission";
const UNLINK_MISSION_FEATURE: &str = "unlinkMission";
const DEFAULT_REMOTE_FEED_LIMIT: usize = 50;
const MAX_REMOTE_FEED_LIMIT: usize = 500;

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
        | MissionCommand::Archive { mission: None }
        | MissionCommand::Pin { mission: None }
        | MissionCommand::Unpin { mission: None }
        | MissionCommand::Move { mission: None, .. }
        | MissionCommand::Feed { mission: None, .. } => Err(CliError::usage(
            "runner: a mission reference is required with --node",
        )),
        MissionCommand::Rename { mission, title } => {
            validate_remote_mission_ref("runner mission rename", mission)?;
            if title.trim().is_empty() {
                return Err(CliError::usage(
                    "runner mission rename: title must not be empty",
                ));
            }
            Ok(())
        }
        MissionCommand::Pin {
            mission: Some(mission),
        } => {
            validate_remote_mission_ref("runner mission pin", mission)?;
            Ok(())
        }
        MissionCommand::Unpin {
            mission: Some(mission),
        } => {
            validate_remote_mission_ref("runner mission unpin", mission)?;
            Ok(())
        }
        MissionCommand::Move {
            mission: Some(mission),
            project,
            unfile,
        } => {
            validate_remote_mission_ref("runner mission move", mission)?;
            if project.is_none() == !*unfile {
                return Err(CliError::usage(
                    "runner mission move requires exactly one of --project or --unfile",
                ));
            }
            if let Some(project) = project.as_deref() {
                if project.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner mission move: --project must not be empty",
                    ));
                }
            }
            Ok(())
        }
        MissionCommand::Feed {
            mission: Some(mission),
            watch,
            since,
            oldest_first,
            types,
            ..
        } => {
            validate_remote_mission_ref("runner mission feed", mission)?;
            if *watch {
                return Err(CliError::usage(
                    "runner mission feed: --watch / --follow is not supported with --node; remote feed returns a single window",
                ));
            }
            if since.is_some() {
                return Err(CliError::usage(
                    "runner mission feed: --since is not supported with --node; remote feed reads the latest window",
                ));
            }
            if *oldest_first {
                return Err(CliError::usage(
                    "runner mission feed: --oldest-first is not supported with --node; remote feed selects the newest window first",
                ));
            }
            parse_feed_types(types.as_deref())?;
            Ok(())
        }
        MissionCommand::DismissQuestion {
            mission,
            question_id,
        } => {
            validate_remote_mission_ref("runner mission dismiss-question", mission)?;
            if question_id.trim().is_empty() {
                return Err(CliError::usage(
                    "runner mission dismiss-question: question ID must not be empty",
                ));
            }
            Ok(())
        }
        MissionCommand::ReopenQuestion {
            mission,
            question_id,
        } => {
            validate_remote_mission_ref("runner mission reopen-question", mission)?;
            if question_id.trim().is_empty() {
                return Err(CliError::usage(
                    "runner mission reopen-question: question ID must not be empty",
                ));
            }
            Ok(())
        }
        MissionCommand::Answer {
            mission,
            question_id,
            choice,
            note,
            note_file,
        } => {
            validate_remote_mission_ref("runner mission answer", mission)?;
            if question_id.trim().is_empty() {
                return Err(CliError::usage(
                    "runner mission answer: question ID must not be empty",
                ));
            }
            if choice.trim().is_empty() {
                return Err(CliError::usage(
                    "runner mission answer: choice must not be empty",
                ));
            }
            if note.is_some() && note_file.is_some() {
                return Err(CliError::usage(
                    "runner mission answer: pass only one of --note or --note-file",
                ));
            }
            if let Some(inline) = note.as_deref() {
                if inline.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner mission answer: the note is blank; give it text or leave out the note flag",
                    ));
                }
            }
            Ok(())
        }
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
            "runner mission: --node currently supports only `mission list|show|start|add-role|remove-role|stop|resume|archive|rename|pin|unpin|move|link|unlink|feed|dismiss-question|reopen-question|answer`",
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

fn require_remote_feature(
    features: &[String],
    feature: &str,
    node: &NodeSummary,
    capability_desc: &str,
) -> Result<(), CliError> {
    if features.iter().any(|f| f == feature) {
        Ok(())
    } else {
        Err(CliError {
            code: 1,
            message: format!(
                "{} requires a newer Runner version to {capability_desc}. Update Runner on that computer.",
                node.name
            ),
        })
    }
}

fn remote_feed_hint(node: &NodeSummary, mission_id: &str) -> String {
    format!(
        "runner --node {} mission feed {}",
        format_cli_arg(&node.id),
        mission_id
    )
}

fn effective_mission_pinned(overview: &Overview, mission: &companion::Mission) -> bool {
    if let Some(linked) = mission.linked_chat.as_ref().filter(|chat| !chat.archived) {
        if let Some(tab) = find_chat_tab(overview, &linked.session_id) {
            return tab.pinned;
        }
    }
    mission.pinned
}

fn requires_full_remote_feed(filter: &FeedFilter, json: bool) -> bool {
    if filter.all || (json && !filter.is_explicit()) {
        return true;
    }
    filter.types.as_ref().is_some_and(|types| {
        types.iter().any(|kind| {
            matches!(
                SignalKind::from_name(kind),
                Some(SignalKind::SessionStatus | SignalKind::InboxRead)
            )
        })
    })
}

fn normalize_feed_attachment(attachment: &companion::FeedAttachment) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("index".into(), json!(attachment.index));
    map.insert(
        "kind".into(),
        json!(match attachment.kind {
            companion::FeedAttachmentKind::Image => "image",
            companion::FeedAttachmentKind::File => "file",
        }),
    );
    map.insert("name".into(), json!(attachment.name));
    if let Some(bytes) = attachment.bytes {
        map.insert("bytes".into(), json!(bytes));
    }
    if let Some(media_type) = &attachment.media_type {
        map.insert("media_type".into(), json!(media_type));
    }
    if let Some(width) = attachment.width {
        map.insert("width".into(), json!(width));
    }
    if let Some(height) = attachment.height {
        map.insert("height".into(), json!(height));
    }
    map.insert("missing".into(), json!(attachment.missing));
    Value::Object(map)
}

fn normalize_remote_feed_entry(mission_id: &str, entry: FeedEntry) -> Value {
    let to = serde_json::to_value(runner_core::Recipients::new(entry.to)).unwrap_or(Value::Null);
    let (kind, signal_type, payload) = match entry.content {
        FeedContent::Message {
            text,
            attachment_count,
            attachments,
            question,
        } => {
            let mut payload = json!({ "text": text });
            if !attachments.is_empty() {
                payload["attachments"] =
                    Value::Array(attachments.iter().map(normalize_feed_attachment).collect());
            } else if attachment_count > 0 {
                payload["attachment_count"] = json!(attachment_count);
            }
            if let Some(question_id) = question.filter(|id| !id.trim().is_empty()) {
                payload["question_id"] = Value::String(question_id);
            }
            ("message".to_owned(), None, payload)
        }
        FeedContent::Ask {
            question,
            prompt,
            choices,
            replaces,
            reason,
            outcome,
        } => {
            let mut payload = json!({ "prompt": prompt });
            if !question.trim().is_empty() && question != entry.id {
                payload["question_id"] = json!(question);
            }
            if let Some(choices) = choices {
                payload["choices"] = json!(choices);
            }
            if let Some(replaces) = replaces {
                payload["replaces"] = json!(replaces);
            }
            if let Some(reason) = reason {
                payload["reason"] = json!(reason);
            }
            if let Some(outcome) = outcome {
                if let Ok(encoded) = serde_json::to_value(outcome) {
                    payload["outcome"] = encoded;
                }
            }
            (
                "signal".to_owned(),
                Some(SignalKind::Ask.as_str().to_owned()),
                payload,
            )
        }
        FeedContent::QuestionUpdate {
            question,
            status,
            reason,
            asker: _,
            prompt: _,
        } => {
            let signal_type = match status {
                companion::QuestionUpdateStatus::Dismissed => SignalKind::DismissQuestion.as_str(),
                companion::QuestionUpdateStatus::Reopened => SignalKind::ReopenQuestion.as_str(),
                companion::QuestionUpdateStatus::Withdrawn => SignalKind::WithdrawQuestion.as_str(),
            };
            let mut payload = json!({ "question_id": question });
            if let Some(reason) = reason {
                payload["reason"] = json!(reason);
            }
            ("signal".to_owned(), Some(signal_type.to_owned()), payload)
        }
        FeedContent::Answer {
            note,
            question,
            text,
        } => {
            let mut payload = json!({
                "question_id": question,
                "choice": text,
            });
            if let Some(note) = note {
                payload["note"] = json!(note);
            }
            (
                "signal".to_owned(),
                Some(SignalKind::Respond.as_str().to_owned()),
                payload,
            )
        }
        FeedContent::Signal { signal, payload } => ("signal".to_owned(), Some(signal), payload),
        FeedContent::Unknown(raw) => {
            let kind = raw
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            (kind, None, raw)
        }
    };

    let mut event = serde_json::Map::new();
    event.insert("id".into(), Value::String(entry.id));
    event.insert("ts".into(), Value::String(entry.ts));
    event.insert("mission_id".into(), Value::String(mission_id.to_owned()));
    event.insert("kind".into(), Value::String(kind));
    event.insert("from".into(), Value::String(entry.from));
    event.insert("to".into(), to);
    if let Some(signal_type) = signal_type {
        event.insert("type".into(), Value::String(signal_type));
    }
    event.insert("payload".into(), payload);
    json!({ "event": Value::Object(event) })
}

fn build_remote_mission_move_order(
    node: &NodeSummary,
    overview: &Overview,
    mission: &companion::Mission,
    target_project_id: Option<&str>,
) -> Result<Vec<ActionTarget>, CliError> {
    if let Some(sidebar) = overview.sidebar.as_deref() {
        let mut siblings: Vec<(usize, i64, ActionTarget)> = Vec::new();
        for (idx, item) in sidebar.iter().enumerate() {
            if item.parent.as_deref() != target_project_id || item.pinned_position.is_some() {
                continue;
            }
            if item.kind == companion::SidebarNodeKind::Mission && item.id == mission.id {
                continue;
            }
            let kind = match &item.kind {
                companion::SidebarNodeKind::Project => ActionKind::Project,
                companion::SidebarNodeKind::Tab => ActionKind::Tab,
                companion::SidebarNodeKind::Mission => ActionKind::Mission,
                companion::SidebarNodeKind::Unrecognized(other) => {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "{} reported an unrecognized sidebar item kind {other:?} in the destination; update Runner before moving missions there.",
                            node.name
                        ),
                    });
                }
            };
            siblings.push((
                idx,
                item.position,
                ActionTarget {
                    kind,
                    id: item.id.clone(),
                },
            ));
        }
        siblings.sort_by_key(|(idx, pos, _)| (*pos, *idx));
        let mut order: Vec<ActionTarget> =
            siblings.into_iter().map(|(_, _, target)| target).collect();
        let mission_is_unpinned = sidebar
            .iter()
            .find(|item| item.kind == companion::SidebarNodeKind::Mission && item.id == mission.id)
            .map_or(!mission.pinned, |item| item.pinned_position.is_none());
        if mission_is_unpinned {
            order.push(ActionTarget {
                kind: ActionKind::Mission,
                id: mission.id.clone(),
            });
        }
        return Ok(order);
    }

    // Legacy hosts that omit `overview.sidebar` cannot disambiguate interleaved node kinds.
    let mut categories = 0usize;
    let mut order = Vec::new();
    if target_project_id.is_none() && !overview.projects.is_empty() {
        categories += 1;
        order.extend(overview.projects.iter().map(|p| ActionTarget {
            kind: ActionKind::Project,
            id: p.id.clone(),
        }));
    }
    let tabs: Vec<ActionTarget> = overview
        .tabs
        .iter()
        .filter(|t| t.project.as_deref() == target_project_id && !t.pinned)
        .map(|t| ActionTarget {
            kind: ActionKind::Tab,
            id: t.id.clone(),
        })
        .collect();
    if !tabs.is_empty() {
        categories += 1;
        order.extend(tabs);
    }
    let missions: Vec<ActionTarget> = overview
        .missions
        .iter()
        .filter(|m| m.project.as_deref() == target_project_id && !m.pinned && m.id != mission.id)
        .map(|m| ActionTarget {
            kind: ActionKind::Mission,
            id: m.id.clone(),
        })
        .collect();
    if !missions.is_empty() {
        categories += 1;
        order.extend(missions);
    }
    if categories > 1 {
        return Err(CliError {
            code: 1,
            message: format!(
                "{} requires a newer Runner version to move a mission into a mixed sidebar section without changing unrelated order. Update Runner on that computer.",
                node.name
            ),
        });
    }
    if !mission.pinned {
        order.push(ActionTarget {
            kind: ActionKind::Mission,
            id: mission.id.clone(),
        });
    }
    Ok(order)
}

fn normalize_mission_org(
    node: &NodeSummary,
    overview: &Overview,
    mission: &companion::Mission,
    catalog: Option<&Catalog>,
) -> Value {
    let crew_name = (!mission.crew.is_empty()).then(|| mission.crew.clone());
    let crew_id = crew_id_for_name(catalog, crew_name.as_deref());
    json!({
        "node": node.id,
        "id": mission.id,
        "title": mission.title,
        "status": map_companion_mission_state(&mission.state),
        "crew_id": crew_id,
        "crew_name": crew_name,
        "project_id": mission.project,
        "cwd": mission.cwd,
        "started_at": Value::Null,
        "pinned": effective_mission_pinned(overview, mission),
        "linked_chat": normalize_linked_chat(mission.linked_chat.as_ref()),
    })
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
        let interpreted = overview
            .sessions
            .get(&member.session)
            .map(|session| interpret_remote_session_status(&session.status))
            .unwrap_or(RemoteMemberStatus::MISSING_MEMBER);
        if interpreted.is_live() {
            live_count += 1;
        }
        session_statuses.push(json!([
            member.session,
            {
                "lifecycle": interpreted.mission_list_lifecycle,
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
        "pinned": effective_mission_pinned(overview, mission),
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
        let interpreted = session
            .map(|s| interpret_remote_session_status(&s.status))
            .unwrap_or(RemoteMemberStatus::MISSING_MEMBER);
        match interpreted.bucket {
            RemoteMemberBucket::Live => live_session_count += 1,
            RemoteMemberBucket::Stopped => stopped_session_count += 1,
            RemoteMemberBucket::Error => crashed_session_count += 1,
            RemoteMemberBucket::Unknown => {}
        }
        latest_by_handle.insert(
            member.handle.clone(),
            json!({ "state": interpreted.session_status }),
        );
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
            "status": interpreted.mission_show_status,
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
            "pinned": effective_mission_pinned(overview, mission),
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

#[cfg(test)]
pub(super) async fn run_remote_mission(
    client: &impl Caller,
    node: &NodeSummary,
    command: &MissionCommand,
) -> Result<ToolResponse, CliError> {
    run_remote_mission_with_stdin(client, node, command, false, std::io::empty()).await
}

pub(super) async fn run_remote_mission_with_stdin(
    client: &impl Caller,
    node: &NodeSummary,
    command: &MissionCommand,
    json: bool,
    stdin: impl std::io::Read,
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
                        include_all: false,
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
            let RemoteOverviewWithCapabilities {
                overview, features, ..
            } = fetch_remote_overview_with_capabilities(client, node).await?;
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
            let RemoteOverviewWithCapabilities {
                overview, features, ..
            } = fetch_remote_overview_with_capabilities(client, node).await?;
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
        MissionCommand::Feed {
            mission,
            limit,
            types,
            from,
            all,
            ..
        } => {
            let target = mission.as_deref().ok_or_else(|| {
                CliError::usage("runner: a mission reference is required with --node")
            })?;
            let filter = FeedFilter::new(types.as_deref(), from.as_deref(), *all)?;
            let overview_caps = fetch_remote_overview_with_capabilities(client, node).await?;
            let resolved = resolve_remote_mission(&overview_caps.overview, target)?;
            let mission_id = resolved.id.clone();

            require_remote_feature(
                &overview_caps.features,
                "feed",
                node,
                "inspect mission feeds remotely",
            )?;
            let peer_has_include_all = overview_caps
                .features
                .iter()
                .any(|f| f == FEED_INCLUDE_ALL_FEATURE);
            let needs_full = requires_full_remote_feed(&filter, json);
            if needs_full {
                if !overview_caps.supports_remote_mission_extensions {
                    return Err(CliError {
                        code: 1,
                        message: "This computer's Runner daemon requires a newer version to request the full remote mission feed. Update or restart Runner on this computer.".into(),
                    });
                }
                if !peer_has_include_all {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "{} requires a newer Runner version to return the full mission feed (including session_status, inbox_read, and answer copies). Update Runner on that computer, or omit --all, omitted --types, and unfiltered --json.",
                            node.name
                        ),
                    });
                }
            }
            let effective_limit = limit
                .unwrap_or(DEFAULT_REMOTE_FEED_LIMIT)
                .min(MAX_REMOTE_FEED_LIMIT);
            if effective_limit == 0 {
                return response(json!({
                    "node": node.id,
                    "mission_id": mission_id,
                    "events": [],
                }));
            }
            let include_all =
                overview_caps.supports_remote_mission_extensions && peer_has_include_all;
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Feed(FeedRequest {
                        id: 0,
                        mission: mission_id.clone(),
                        before: None,
                        limit: effective_limit as u32,
                        include_all,
                    }),
                )
                .await?;
            let page: FeedPage =
                serde_json::from_value(reply.result).map_err(|error| CliError {
                    code: 1,
                    message: format!("invalid remote feed from {}: {error}", node.name),
                })?;
            let events: Vec<Value> = page
                .entries
                .into_iter()
                .map(|entry| normalize_remote_feed_entry(&mission_id, entry))
                .collect();
            let raw = response(json!({
                "node": node.id,
                "mission_id": mission_id,
                "events": events,
            }))?;
            if json && !filter.is_explicit() {
                Ok(raw)
            } else {
                Ok(filter_feed_response(&raw, &filter))
            }
        }
        MissionCommand::DismissQuestion {
            mission,
            question_id,
        }
        | MissionCommand::ReopenQuestion {
            mission,
            question_id,
        } => {
            let dismiss = matches!(command, MissionCommand::DismissQuestion { .. });
            let question_id = question_id.trim().to_owned();
            let overview_caps = fetch_remote_overview_with_capabilities(client, node).await?;
            let (feature, cap_desc, verb_ing) = if dismiss {
                (
                    "dismissQuestion",
                    "dismiss a mission question remotely",
                    "dismissing",
                )
            } else {
                (
                    "reopenQuestion",
                    "reopen a mission question remotely",
                    "reopening",
                )
            };
            require_remote_feature(&overview_caps.features, feature, node, cap_desc)?;
            let mission_id = resolve_remote_mission(&overview_caps.overview, mission)?
                .id
                .clone();
            let action = format!("{verb_ing} question {question_id} in mission {mission_id}");
            let inspect = remote_feed_hint(node, &mission_id);
            let request = if dismiss {
                ActionRequest::DismissQuestion {
                    id: 0,
                    mission: mission_id.clone(),
                    question: question_id.clone(),
                }
            } else {
                ActionRequest::ReopenQuestion {
                    id: 0,
                    mission: mission_id.clone(),
                    question: question_id.clone(),
                }
            };
            let reply = client
                .remote_request(&node.id, ClientMessage::Action(Box::new(request)))
                .await
                .map_err(|error| write_error(node, &action, &inspect, error))?;
            ensure_null_reply(node, &action, &inspect, &reply.result)?;
            response(json!({
                "node": node.id,
                "mission_id": mission_id,
                "question_id": question_id,
            }))
        }
        MissionCommand::Answer {
            mission,
            question_id,
            choice,
            note,
            note_file,
        } => {
            let trimmed_note =
                answer_note_with_stdin(note.as_deref(), note_file.as_deref(), stdin)?;
            let question_id = question_id.trim().to_owned();
            let overview_caps = fetch_remote_overview_with_capabilities(client, node).await?;
            require_remote_feature(
                &overview_caps.features,
                "answer",
                node,
                "answer a mission question remotely",
            )?;
            if trimmed_note.is_some() {
                if !overview_caps.supports_remote_mission_extensions {
                    return Err(CliError {
                        code: 1,
                        message: "This computer's Runner daemon requires a newer version to send an answer note remotely. Update or restart Runner on this computer; no answer was sent.".into(),
                    });
                }
                if !overview_caps
                    .features
                    .iter()
                    .any(|f| f == ANSWER_NOTE_FEATURE)
                {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "{} requires a newer Runner version to accept an answer note remotely. Update Runner on that computer; no answer was sent.",
                            node.name
                        ),
                    });
                }
            }
            let mission_id = resolve_remote_mission(&overview_caps.overview, mission)?
                .id
                .clone();
            let action = format!("answering question {question_id} in mission {mission_id}");
            let inspect = remote_feed_hint(node, &mission_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Answer(AnswerRequest {
                        id: 0,
                        mission: mission_id.clone(),
                        question: question_id.clone(),
                        text: choice.clone(),
                        note: trimmed_note.clone(),
                    }),
                )
                .await
                .map_err(|error| write_error(node, &action, &inspect, error))?;
            ensure_null_reply(node, &action, &inspect, &reply.result)?;
            let mut body = json!({
                "node": node.id,
                "mission_id": mission_id,
                "question_id": question_id,
                "choice": choice,
            });
            if let Some(note) = trimmed_note {
                body["note"] = Value::String(note);
            }
            response(body)
        }
        MissionCommand::Rename { mission, title } => {
            let trimmed_title = title.trim().to_owned();
            let overview_caps = fetch_remote_overview_with_capabilities(client, node).await?;
            require_remote_feature(
                &overview_caps.features,
                "rename",
                node,
                "rename a mission remotely",
            )?;
            let resolved = resolve_remote_mission(&overview_caps.overview, mission)?.clone();
            let mission_id = resolved.id.clone();
            let action_desc = format!("renaming mission {mission_id}");
            let inspect = remote_show_hint(node, &mission_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Rename {
                        id: 0,
                        target: ActionTarget {
                            kind: ActionKind::Mission,
                            id: mission_id.clone(),
                        },
                        name: trimmed_title.clone(),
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
            if confirmed.title != trimmed_title {
                return Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &format!("mission title is {:?}", confirmed.title),
                ));
            }
            let catalog = if !confirmed.crew.is_empty() {
                fetch_remote_catalog(client, node)
                    .await
                    .ok()
                    .map(|(cat, _)| cat)
            } else {
                None
            };
            response(normalize_mission_org(
                node,
                &refreshed,
                confirmed,
                catalog.as_ref(),
            ))
        }
        MissionCommand::Pin { mission } | MissionCommand::Unpin { mission } => {
            let desired_pinned = matches!(command, MissionCommand::Pin { .. });
            let target = mission.as_deref().ok_or_else(|| {
                CliError::usage("runner: a mission reference is required with --node")
            })?;
            let overview_caps = fetch_remote_overview_with_capabilities(client, node).await?;
            require_remote_feature(
                &overview_caps.features,
                "pin",
                node,
                if desired_pinned {
                    "pin a mission remotely"
                } else {
                    "unpin a mission remotely"
                },
            )?;
            let resolved = resolve_remote_mission(&overview_caps.overview, target)?.clone();
            let mission_id = resolved.id.clone();
            let action_desc = format!(
                "{} mission {mission_id}",
                if desired_pinned {
                    "pinning"
                } else {
                    "unpinning"
                }
            );
            let inspect = remote_show_hint(node, &mission_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Pin {
                        id: 0,
                        target: ActionTarget {
                            kind: ActionKind::Mission,
                            id: mission_id.clone(),
                        },
                        pinned: desired_pinned,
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
            let actual_pinned = effective_mission_pinned(&refreshed, confirmed);
            if actual_pinned != desired_pinned {
                return Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    if actual_pinned {
                        "mission is still pinned"
                    } else {
                        "mission is not pinned"
                    },
                ));
            }
            let catalog = if !confirmed.crew.is_empty() {
                fetch_remote_catalog(client, node)
                    .await
                    .ok()
                    .map(|(cat, _)| cat)
            } else {
                None
            };
            response(normalize_mission_org(
                node,
                &refreshed,
                confirmed,
                catalog.as_ref(),
            ))
        }
        MissionCommand::Move {
            mission,
            project,
            unfile: _,
        } => {
            let target = mission.as_deref().ok_or_else(|| {
                CliError::usage("runner: a mission reference is required with --node")
            })?;
            let overview_caps = fetch_remote_overview_with_capabilities(client, node).await?;
            require_remote_feature(
                &overview_caps.features,
                "move",
                node,
                "move a mission remotely",
            )?;
            let resolved = resolve_remote_mission(&overview_caps.overview, target)?.clone();
            let mission_id = resolved.id.clone();

            let (catalog, target_project_id) = match project.as_deref() {
                Some(project_ref) => {
                    let (cat, _) = fetch_remote_catalog(client, node).await?;
                    let target_id = resolve_remote_project(&cat, project_ref)?.id.clone();
                    (Some(cat), Some(target_id))
                }
                None => (None, None),
            };

            if resolved.project.as_deref() == target_project_id.as_deref() {
                let catalog = match catalog {
                    Some(cat) => Some(cat),
                    None if !resolved.crew.is_empty() => fetch_remote_catalog(client, node)
                        .await
                        .ok()
                        .map(|(cat, _)| cat),
                    None => None,
                };
                return response(normalize_mission_org(
                    node,
                    &overview_caps.overview,
                    &resolved,
                    catalog.as_ref(),
                ));
            }

            let order = build_remote_mission_move_order(
                node,
                &overview_caps.overview,
                &resolved,
                target_project_id.as_deref(),
            )?;
            let action_desc = match target_project_id.as_deref() {
                Some(project_id) => format!("moving mission {mission_id} to project {project_id}"),
                None => format!("unfiling mission {mission_id}"),
            };
            let inspect = remote_show_hint(node, &mission_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Move {
                        id: 0,
                        target: ActionTarget {
                            kind: ActionKind::Mission,
                            id: mission_id.clone(),
                        },
                        project: target_project_id.clone(),
                        order,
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
            if confirmed.project.as_deref() != target_project_id.as_deref() {
                return Err(remote_link_unconfirmed_error(
                    node,
                    &action_desc,
                    &mission_id,
                    &match confirmed.project.as_deref() {
                        Some(id) if valid_id(id) => format!("mission is still in project {id}"),
                        Some(_) => "mission is in a different project".into(),
                        None => "mission is still unfiled".into(),
                    },
                ));
            }
            let catalog = match catalog {
                Some(cat) => Some(cat),
                None if !confirmed.crew.is_empty() => fetch_remote_catalog(client, node)
                    .await
                    .ok()
                    .map(|(cat, _)| cat),
                None => None,
            };
            response(normalize_mission_org(
                node,
                &refreshed,
                confirmed,
                catalog.as_ref(),
            ))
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
                    codex_workspace_error: None,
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
                    codex_workspace_error: None,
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
                supports_remote_mission_extensions: true,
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
                codex_workspace_error: None,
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
                    supports_remote_mission_extensions: true,
                });
            let write = write.map(|res| {
                res.map(|result| RemoteResult {
                    result,
                    features: vec![],
                    supports_remote_session_launch: true,
                    supports_remote_mission_extensions: true,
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

    struct ScriptedMission1806Caller {
        overview: Overview,
        features: Vec<String>,
        supports_remote_mission_extensions: bool,
        catalog: Catalog,
        feed_page: Mutex<Option<Result<FeedPage, RemoteRequestError>>>,
        write: Mutex<Option<Result<Value, RemoteRequestError>>>,
        readback: Mutex<Option<Result<Overview, CliError>>>,
        sent: Mutex<Vec<ClientMessage>>,
        writes: Mutex<usize>,
        readbacks: Mutex<usize>,
    }

    impl ScriptedMission1806Caller {
        fn new(overview: Overview, features: Vec<&str>) -> Self {
            Self {
                overview,
                features: features.into_iter().map(str::to_owned).collect(),
                supports_remote_mission_extensions: true,
                catalog: sample_catalog(true),
                feed_page: Mutex::new(None),
                write: Mutex::new(None),
                readback: Mutex::new(None),
                sent: Mutex::new(Vec::new()),
                writes: Mutex::new(0),
                readbacks: Mutex::new(0),
            }
        }

        fn with_feed(mut self, page: Result<FeedPage, RemoteRequestError>) -> Self {
            self.feed_page = Mutex::new(Some(page));
            self
        }

        fn with_write(mut self, write: Result<Value, RemoteRequestError>) -> Self {
            self.write = Mutex::new(Some(write));
            self
        }

        fn with_readback(mut self, readback: Result<Overview, CliError>) -> Self {
            self.readback = Mutex::new(Some(readback));
            self
        }

        fn with_local_extensions(mut self, supported: bool) -> Self {
            self.supports_remote_mission_extensions = supported;
            self
        }

        fn sent(&self) -> Vec<ClientMessage> {
            self.sent.lock().unwrap().clone()
        }

        fn write_count(&self) -> usize {
            *self.writes.lock().unwrap()
        }

        fn readback_count(&self) -> usize {
            *self.readbacks.lock().unwrap()
        }
    }

    impl Caller for ScriptedMission1806Caller {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            panic!("unexpected local call {name}");
        }

        async fn remote_overview(&self, _computer: &str) -> Result<Overview, CliError> {
            *self.readbacks.lock().unwrap() += 1;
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
            self.sent.lock().unwrap().push(request.clone());
            let result = match request {
                ClientMessage::Overview(_) => serde_json::to_value(&self.overview).unwrap(),
                ClientMessage::Action(ref action)
                    if matches!(action.as_ref(), ActionRequest::Catalog { .. }) =>
                {
                    serde_json::to_value(&self.catalog).unwrap()
                }
                ClientMessage::Feed(_) => {
                    let page = self
                        .feed_page
                        .lock()
                        .unwrap()
                        .take()
                        .expect("unexpected Feed call")?;
                    serde_json::to_value(page).unwrap()
                }
                ClientMessage::Answer(_) | ClientMessage::Action(_) => {
                    *self.writes.lock().unwrap() += 1;
                    self.write
                        .lock()
                        .unwrap()
                        .take()
                        .expect("unexpected extra mutation (replay!)")?
                }
                other => panic!("unexpected remote request {other:?}"),
            };
            Ok(RemoteResult {
                result,
                features: self.features.clone(),
                supports_remote_session_launch: true,
                supports_remote_mission_extensions: self.supports_remote_mission_extensions,
            })
        }
    }

    fn sample_feed_page() -> FeedPage {
        // Newest-first, matching host `select_page`.
        FeedPage {
            goal: Some("Goal".into()),
            before: None,
            entries: vec![
                FeedEntry {
                    id: "01E8".into(),
                    ts: "2026-09-18T10:20:37Z".into(),
                    from: "human".into(),
                    to: vec!["qa".into()],
                    content: FeedContent::Message {
                        text: "Answer to \"Ship?\": yes — Only dev".into(),
                        attachment_count: 0,
                        attachments: vec![],
                        question: Some("01E3".into()),
                    },
                },
                FeedEntry {
                    id: "01E7".into(),
                    ts: "2026-09-18T10:20:36Z".into(),
                    from: "human".into(),
                    to: vec![],
                    content: FeedContent::Answer {
                        question: "01E3".into(),
                        text: "yes".into(),
                        note: Some("Only dev".into()),
                    },
                },
                FeedEntry {
                    id: "01E6".into(),
                    ts: "2026-09-18T10:20:35Z".into(),
                    from: "qa".into(),
                    to: vec![],
                    content: FeedContent::Signal {
                        signal: "inbox_read".into(),
                        payload: json!({"through_id": "01E1"}),
                    },
                },
                FeedEntry {
                    id: "01E5".into(),
                    ts: "2026-09-18T10:20:34Z".into(),
                    from: "qa".into(),
                    to: vec![],
                    content: FeedContent::Signal {
                        signal: "session_status".into(),
                        payload: json!({"state": "idle", "status": {"lifecycle": "error"}}),
                    },
                },
                FeedEntry {
                    id: "01E4".into(),
                    ts: "2026-09-18T10:20:33Z".into(),
                    from: "coder".into(),
                    to: vec![],
                    content: FeedContent::Signal {
                        signal: "session_status".into(),
                        payload: json!({"state": "busy", "status": {"lifecycle": "running"}}),
                    },
                },
                FeedEntry {
                    id: "01E3".into(),
                    ts: "2026-09-18T10:20:32Z".into(),
                    from: "qa".into(),
                    to: vec![],
                    content: FeedContent::Ask {
                        question: "01E3".into(),
                        prompt: "Ship?".into(),
                        choices: Some(vec!["yes".into(), "no".into()]),
                        replaces: None,
                        reason: None,
                        outcome: None,
                    },
                },
                FeedEntry {
                    id: "01E2".into(),
                    ts: "2026-09-18T10:20:31Z".into(),
                    from: "human".into(),
                    to: vec![],
                    content: FeedContent::QuestionUpdate {
                        question: "01E3".into(),
                        status: companion::QuestionUpdateStatus::Reopened,
                        reason: None,
                        asker: Some("qa".into()),
                        prompt: Some("Ship?".into()),
                    },
                },
                FeedEntry {
                    id: "01E1".into(),
                    ts: "2026-09-18T10:20:30Z".into(),
                    from: "coder".into(),
                    to: vec!["qa".into(), "reviewer".into()],
                    content: FeedContent::Message {
                        text: "Built screenshot".into(),
                        attachment_count: 1,
                        attachments: vec![companion::FeedAttachment {
                            index: 0,
                            kind: companion::FeedAttachmentKind::Image,
                            name: "shot.png".into(),
                            bytes: Some(512),
                            media_type: Some("image/png".into()),
                            width: Some(640),
                            height: Some(480),
                            missing: false,
                        }],
                        question: None,
                    },
                },
            ],
        }
    }

    #[tokio::test]
    async fn remote_mission_feed_filters_ordering_limits_attachments_and_legacy_hosts_1806() {
        let node = studio_node();
        let full_features = vec!["feed", FEED_INCLUDE_ALL_FEATURE];

        // 1. Unsupported remote feed flags exit 2 with zero peer requests.
        for bad in [
            MissionCommand::Feed {
                mission: None,
                watch: false,
                since: None,
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: false,
            },
            MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: true,
                since: None,
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: false,
            },
            MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: Some(10),
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: false,
            },
            MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: None,
                oldest_first: true,
                types: None,
                from: None,
                all: false,
            },
            MissionCommand::Feed {
                mission: Some("remote:host:01M1".into()),
                watch: false,
                since: None,
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: false,
            },
        ] {
            let caller = ScriptedMission1806Caller::new(sample_overview(), full_features.clone());
            let err = run_remote_mission_with_stdin(&caller, &node, &bad, false, std::io::empty())
                .await
                .unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
            assert!(caller.sent().is_empty(), "{bad:?}");
        }

        // 2. Capable host plain read sends include_all=true, default limit=50, keeps failed status,
        //    hides routine status, inbox_read, and answer copy; JSON newest-first; text chronological; no next_offset.
        let caller = ScriptedMission1806Caller::new(sample_overview(), full_features.clone())
            .with_feed(Ok(sample_feed_page()));
        let plain = run_remote_mission_with_stdin(
            &caller,
            &node,
            &MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: None,
                oldest_first: false,
                types: None,
                from: None,
                all: false,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert!(matches!(
            &caller.sent()[1],
            ClientMessage::Feed(req) if req.limit == 50 && req.include_all && req.before.is_none()
        ));
        assert!(plain.value.get("next_offset").is_none());
        let plain_ids: Vec<&str> = plain.value["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["event"]["id"].as_str().unwrap())
            .collect();
        // Newest-first in JSON: 01E7 (respond), 01E5 (failed status), 01E3 (ask), 01E2 (reopen), 01E1 (msg).
        // Hidden: 01E8 (answer copy), 01E6 (inbox_read), 01E4 (routine status).
        assert_eq!(plain_ids, ["01E7", "01E5", "01E3", "01E2", "01E1"]);
        // Attachment metadata preserved without any host path.
        let msg_event = &plain.value["events"][4]["event"];
        assert_eq!(msg_event["payload"]["attachments"][0]["name"], "shot.png");
        assert!(msg_event["payload"]["attachments"][0].get("path").is_none());
        assert_eq!(msg_event["to"], json!(["qa", "reviewer"]));

        let mut text_buf = Vec::new();
        output::write_output(
            &mut text_buf,
            &plain,
            false,
            false,
            output::View::MissionFeed,
        )
        .unwrap();
        let text = String::from_utf8(text_buf).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5, "{text}");
        assert!(
            lines[0].contains("Built screenshot [1 attachment]"),
            "{text}"
        );
        assert!(
            lines[1].contains("reopen_question") && lines[1].contains("question 01E3"),
            "{text}"
        );
        assert!(
            lines[2].contains("ask") && lines[2].contains("question 01E3: Ship? [yes, no]"),
            "{text}"
        );
        assert!(lines[3].contains("session_status"), "{text}");
        assert!(
            lines[4].contains("respond") && lines[4].contains("question 01E3: yes — Only dev"),
            "{text}"
        );
        assert!(!text.contains("next_offset"), "{text}");
        assert!(!text.contains("shot.png"), "{text}");

        // 2b. Remote ask replacement + long choice & condition stay fully actionable in both plain and `--all` text.
        let long_choice =
            "Approve the release candidate after verifying the macOS and Windows bundles";
        let long_note =
            "Run with the development profile only and hold merge until QA verifies every check";
        let long_page = FeedPage {
            goal: None,
            before: None,
            entries: vec![
                FeedEntry {
                    id: "01ER2".into(),
                    ts: "2026-09-18T10:20:41Z".into(),
                    from: "human".into(),
                    to: vec![],
                    content: FeedContent::Answer {
                        question: "01EQ2".into(),
                        text: long_choice.into(),
                        note: Some(long_note.into()),
                    },
                },
                FeedEntry {
                    id: "01EQ2".into(),
                    ts: "2026-09-18T10:20:40Z".into(),
                    from: "qa".into(),
                    to: vec![],
                    content: FeedContent::Ask {
                        question: "01EQ2".into(),
                        prompt: "Which build should ship?".into(),
                        choices: Some(vec!["Debug".into(), "Release".into()]),
                        replaces: Some("01EQ1".into()),
                        reason: Some("Both artifacts are ready".into()),
                        outcome: None,
                    },
                },
            ],
        };
        for (all_flag, view) in [
            (false, output::View::MissionFeed),
            (true, output::View::AllMissionFeed),
        ] {
            let caller = ScriptedMission1806Caller::new(sample_overview(), full_features.clone())
                .with_feed(Ok(long_page.clone()));
            let out = run_remote_mission_with_stdin(
                &caller,
                &node,
                &MissionCommand::Feed {
                    mission: Some("01M1".into()),
                    watch: false,
                    since: None,
                    limit: None,
                    oldest_first: false,
                    types: None,
                    from: None,
                    all: all_flag,
                },
                false,
                std::io::empty(),
            )
            .await
            .unwrap();
            let mut buf = Vec::new();
            output::write_output(&mut buf, &out, false, false, view).unwrap();
            let rendered = String::from_utf8(buf).unwrap();
            let rendered_lines: Vec<&str> = rendered.lines().collect();
            assert_eq!(rendered_lines.len(), 2, "all={all_flag}: {rendered}");
            assert!(
                rendered_lines[0].contains("question 01EQ2: Which build should ship? [Debug, Release] (replaces 01EQ1 — Both artifacts are ready)"),
                "all={all_flag}: {}",
                rendered_lines[0]
            );
            assert!(
                rendered_lines[1].contains(&format!("question 01EQ2: {long_choice} — {long_note}")),
                "all={all_flag}: {}",
                rendered_lines[1]
            );
        }

        // 3. Unfiltered `--json` and `--all` include routine status, inbox_read, and answer copy.
        for (all, json_flag) in [(true, false), (false, true)] {
            let caller = ScriptedMission1806Caller::new(sample_overview(), full_features.clone())
                .with_feed(Ok(sample_feed_page()));
            let out = run_remote_mission_with_stdin(
                &caller,
                &node,
                &MissionCommand::Feed {
                    mission: Some("01M1".into()),
                    watch: false,
                    since: None,
                    limit: Some(900), // clamped to 500
                    oldest_first: false,
                    types: None,
                    from: None,
                    all,
                },
                json_flag,
                std::io::empty(),
            )
            .await
            .unwrap();
            assert!(matches!(
                &caller.sent()[1],
                ClientMessage::Feed(req) if req.limit == 500 && req.include_all
            ));
            let ids: Vec<&str> = out.value["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["event"]["id"].as_str().unwrap())
                .collect();
            assert_eq!(
                ids,
                ["01E8", "01E7", "01E6", "01E5", "01E4", "01E3", "01E2", "01E1"]
            );
            assert_eq!(
                out.value["events"][0]["event"]["payload"]["question_id"],
                "01E3"
            );
        }

        // 4. Combined `--types` + `--from` filters on the requested window (including `message` and explicit hidden types).
        let caller = ScriptedMission1806Caller::new(sample_overview(), full_features.clone())
            .with_feed(Ok(sample_feed_page()));
        let filtered = run_remote_mission_with_stdin(
            &caller,
            &node,
            &MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: Some(30),
                oldest_first: false,
                types: Some("ask,inbox_read".into()),
                from: Some("qa".into()),
                all: false,
            },
            true,
            std::io::empty(),
        )
        .await
        .unwrap();
        let ids: Vec<&str> = filtered.value["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["event"]["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["01E6", "01E3"]);

        // 4b. Nonzero window boundary: when the newest `--limit 3` window is filled by hidden
        //     events (an older matching ask lies outside the 3-event window), filtering that window
        //     returns zero matches.
        let hidden_window_page = FeedPage {
            goal: None,
            before: Some("01EW2".into()),
            entries: vec![
                FeedEntry {
                    id: "01EW4".into(),
                    ts: "2026-09-18T10:20:34Z".into(),
                    from: "human".into(),
                    to: vec!["qa".into()],
                    content: FeedContent::Message {
                        text: "Answer copy".into(),
                        attachment_count: 0,
                        attachments: vec![],
                        question: Some("01EW1".into()),
                    },
                },
                FeedEntry {
                    id: "01EW3".into(),
                    ts: "2026-09-18T10:20:33Z".into(),
                    from: "qa".into(),
                    to: vec![],
                    content: FeedContent::Signal {
                        signal: "inbox_read".into(),
                        payload: json!({"through_id": "01EW1"}),
                    },
                },
                FeedEntry {
                    id: "01EW2".into(),
                    ts: "2026-09-18T10:20:32Z".into(),
                    from: "coder".into(),
                    to: vec![],
                    content: FeedContent::Signal {
                        signal: "session_status".into(),
                        payload: json!({"state": "busy", "status": {"lifecycle": "running"}}),
                    },
                },
            ],
        };
        let boundary_caller =
            ScriptedMission1806Caller::new(sample_overview(), full_features.clone())
                .with_feed(Ok(hidden_window_page));
        let boundary_out = run_remote_mission_with_stdin(
            &boundary_caller,
            &node,
            &MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: Some(3),
                oldest_first: false,
                types: Some("ask".into()),
                from: Some("qa".into()),
                all: false,
            },
            true,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert!(matches!(
            &boundary_caller.sent()[1],
            ClientMessage::Feed(req) if req.limit == 3 && req.include_all
        ));
        assert_eq!(boundary_out.value["events"], json!([]));

        // 5. `--limit 0` resolves mission and checks capabilities, returns empty without sending `Feed`.
        let zero_caller = ScriptedMission1806Caller::new(sample_overview(), full_features.clone());
        let zero_out = run_remote_mission_with_stdin(
            &zero_caller,
            &node,
            &MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: Some(0),
                oldest_first: false,
                types: None,
                from: None,
                all: false,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(zero_out.value["events"], json!([]));
        assert_eq!(zero_caller.sent().len(), 1); // Overview only, no Feed.

        // 6. Legacy host (has `feed`, lacks `feedIncludeAll`) and legacy local daemon:
        //    plain / `--from` / visible `--types` succeed with `include_all: false`,
        //    while `--all`, unfiltered `--json`, and omitted `--types` refuse BEFORE calling `Feed`.
        let legacy_plain_caller = ScriptedMission1806Caller::new(sample_overview(), vec!["feed"])
            .with_feed(Ok(FeedPage {
                goal: None,
                before: None,
                entries: vec![FeedEntry {
                    id: "01L1".into(),
                    ts: "2026-09-18T10:20:30Z".into(),
                    from: "qa".into(),
                    to: vec![],
                    content: FeedContent::Message {
                        text: "Legacy msg".into(),
                        attachment_count: 2,
                        attachments: vec![],
                        question: None,
                    },
                }],
            }));
        let legacy_plain = run_remote_mission_with_stdin(
            &legacy_plain_caller,
            &node,
            &MissionCommand::Feed {
                mission: Some("01M1".into()),
                watch: false,
                since: None,
                limit: Some(10),
                oldest_first: false,
                types: Some("message".into()),
                from: Some("qa".into()),
                all: false,
            },
            true,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert!(matches!(
            &legacy_plain_caller.sent()[1],
            ClientMessage::Feed(req) if !req.include_all
        ));
        assert_eq!(
            legacy_plain.value["events"][0]["event"]["payload"]["attachment_count"],
            2
        );

        for (types, all, json_flag) in [
            (None, true, false),
            (None, false, true),
            (Some("session_status"), false, false),
            (Some("inbox_read"), false, true),
        ] {
            let legacy_peer = ScriptedMission1806Caller::new(sample_overview(), vec!["feed"]);
            let err = run_remote_mission_with_stdin(
                &legacy_peer,
                &node,
                &MissionCommand::Feed {
                    mission: Some("01M1".into()),
                    watch: false,
                    since: None,
                    limit: None,
                    oldest_first: false,
                    types: types.map(str::to_owned),
                    from: None,
                    all,
                },
                json_flag,
                std::io::empty(),
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message.contains("newer Runner version"),
                "{}",
                err.message
            );
            assert_eq!(legacy_peer.sent().len(), 1); // Overview only, no Feed.

            let legacy_local =
                ScriptedMission1806Caller::new(sample_overview(), full_features.clone())
                    .with_local_extensions(false);
            let err = run_remote_mission_with_stdin(
                &legacy_local,
                &node,
                &MissionCommand::Feed {
                    mission: Some("01M1".into()),
                    watch: false,
                    since: None,
                    limit: None,
                    oldest_first: false,
                    types: types.map(str::to_owned),
                    from: None,
                    all,
                },
                json_flag,
                std::io::empty(),
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message.contains("This computer's Runner daemon"),
                "{}",
                err.message
            );
            assert_eq!(legacy_local.sent().len(), 1);
        }
    }

    #[tokio::test]
    async fn remote_question_actions_notes_capabilities_stale_ids_and_zero_replays_1806() {
        let node = studio_node();
        let all_q_features = vec![
            "dismissQuestion",
            "reopenQuestion",
            "answer",
            ANSWER_NOTE_FEATURE,
        ];

        // 1. Validation failures (blank note, conflicting note flags, missing file, blank stdin, empty ids)
        //    exit 2 with ZERO peer calls.
        let missing_path = std::env::temp_dir().join("runner-1806-definitely-missing-note.txt");
        for (cmd, stdin_bytes) in [
            (
                MissionCommand::Answer {
                    mission: "01M1".into(),
                    question_id: "q-1".into(),
                    choice: "yes".into(),
                    note: Some("   ".into()),
                    note_file: None,
                },
                &b""[..],
            ),
            (
                MissionCommand::Answer {
                    mission: "01M1".into(),
                    question_id: "q-1".into(),
                    choice: "yes".into(),
                    note: Some("inline".into()),
                    note_file: Some(missing_path.clone()),
                },
                &b""[..],
            ),
            (
                MissionCommand::Answer {
                    mission: "01M1".into(),
                    question_id: "q-1".into(),
                    choice: "yes".into(),
                    note: None,
                    note_file: Some(missing_path),
                },
                &b""[..],
            ),
            (
                MissionCommand::Answer {
                    mission: "01M1".into(),
                    question_id: "q-1".into(),
                    choice: "yes".into(),
                    note: None,
                    note_file: Some(PathBuf::from("-")),
                },
                &b"  \n\t "[..],
            ),
            (
                MissionCommand::DismissQuestion {
                    mission: "01M1".into(),
                    question_id: "  ".into(),
                },
                &b""[..],
            ),
            (
                MissionCommand::ReopenQuestion {
                    mission: "01M1".into(),
                    question_id: "  ".into(),
                },
                &b""[..],
            ),
        ] {
            let caller = ScriptedMission1806Caller::new(sample_overview(), all_q_features.clone());
            let err = run_remote_mission_with_stdin(&caller, &node, &cmd, false, stdin_bytes)
                .await
                .unwrap_err();
            assert_eq!(err.code, 2, "{cmd:?}: {err:?}");
            assert!(caller.sent().is_empty(), "{cmd:?}");
            assert_eq!(caller.write_count(), 0, "{cmd:?}");
        }

        // 2. Dismiss and reopen send exact actions without pre-filtering against overview.asks.
        let dismiss_caller =
            ScriptedMission1806Caller::new(sample_overview(), vec!["dismissQuestion"])
                .with_write(Ok(Value::Null));
        let dismissed = run_remote_mission_with_stdin(
            &dismiss_caller,
            &node,
            &MissionCommand::DismissQuestion {
                mission: "01M1".into(),
                question_id: "  q-1  ".into(),
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(dismiss_caller.write_count(), 1);
        assert_eq!(dismissed.value["question_id"], "q-1");
        assert!(matches!(
            &dismiss_caller.sent()[1],
            ClientMessage::Action(a)
                if matches!(a.as_ref(), ActionRequest::DismissQuestion { mission, question, .. } if mission == "01M10000000000000000000001" && question == "q-1")
        ));

        let reopen_caller =
            ScriptedMission1806Caller::new(sample_overview(), vec!["reopenQuestion"])
                .with_write(Ok(Value::Null));
        let reopened = run_remote_mission_with_stdin(
            &reopen_caller,
            &node,
            &MissionCommand::ReopenQuestion {
                mission: "01M1".into(),
                question_id: "q-dismissed-not-in-overview".into(),
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(reopen_caller.write_count(), 1);
        assert_eq!(reopened.value["question_id"], "q-dismissed-not-in-overview");

        // 3. Answer with inline note, local file, and stdin trims note and sends choice+note together in one AnswerRequest.
        let note_file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(note_file.path(), "  From local file  \n").unwrap();
        for (cmd, stdin_bytes, expected_note) in [
            (
                MissionCommand::Answer {
                    mission: "01M1".into(),
                    question_id: "q-1".into(),
                    choice: "yes".into(),
                    note: Some("  Inline condition  ".into()),
                    note_file: None,
                },
                &b""[..],
                "Inline condition",
            ),
            (
                MissionCommand::Answer {
                    mission: "01M1".into(),
                    question_id: "q-1".into(),
                    choice: "yes".into(),
                    note: None,
                    note_file: Some(note_file.path().to_path_buf()),
                },
                &b""[..],
                "From local file",
            ),
            (
                MissionCommand::Answer {
                    mission: "01M1".into(),
                    question_id: "q-1".into(),
                    choice: "yes".into(),
                    note: None,
                    note_file: Some(PathBuf::from("-")),
                },
                &b"  From caller stdin\n"[..],
                "From caller stdin",
            ),
        ] {
            let caller = ScriptedMission1806Caller::new(sample_overview(), all_q_features.clone())
                .with_write(Ok(Value::Null));
            let out = run_remote_mission_with_stdin(&caller, &node, &cmd, false, stdin_bytes)
                .await
                .unwrap();
            assert_eq!(caller.write_count(), 1);
            assert_eq!(out.value["question_id"], "q-1");
            assert_eq!(out.value["choice"], "yes");
            assert_eq!(out.value["note"], expected_note);
            assert!(matches!(
                &caller.sent()[1],
                ClientMessage::Answer(req)
                    if req.question == "q-1"
                        && req.text == "yes"
                        && req.note.as_deref() == Some(expected_note)
            ));
        }

        // 4. Legacy host without `answerNote` refuses a noted answer BEFORE dispatch (0 writes),
        //    and legacy local daemon refuses a noted answer BEFORE dispatch (0 writes),
        //    while an unnoted answer still succeeds on the legacy host!
        let legacy_peer_noted = ScriptedMission1806Caller::new(sample_overview(), vec!["answer"]);
        let err = run_remote_mission_with_stdin(
            &legacy_peer_noted,
            &node,
            &MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: Some("Must not drop".into()),
                note_file: None,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(
            err.message.contains("no answer was sent"),
            "{}",
            err.message
        );
        assert_eq!(legacy_peer_noted.write_count(), 0);

        let legacy_local_noted =
            ScriptedMission1806Caller::new(sample_overview(), all_q_features.clone())
                .with_local_extensions(false);
        let err = run_remote_mission_with_stdin(
            &legacy_local_noted,
            &node,
            &MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: Some("Must not drop".into()),
                note_file: None,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(
            err.message.contains("no answer was sent"),
            "{}",
            err.message
        );
        assert_eq!(legacy_local_noted.write_count(), 0);

        let legacy_peer_plain = ScriptedMission1806Caller::new(sample_overview(), vec!["answer"])
            .with_write(Ok(Value::Null));
        let plain_ans = run_remote_mission_with_stdin(
            &legacy_peer_plain,
            &node,
            &MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: None,
                note_file: None,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap();
        assert_eq!(legacy_peer_plain.write_count(), 1);
        assert!(plain_ans.value.get("note").is_none());
        assert!(matches!(
            &legacy_peer_plain.sent()[1],
            ClientMessage::Answer(req) if req.note.is_none()
        ));

        // 5. Stale/wrong question ID host failure and lost reply after dispatch: at most 1 mutation,
        //    zero automatic replays, and points to `mission feed` on the selected node.
        let expected_feed_hint = format!(
            "runner --node \"{}\" mission feed 01M10000000000000000000001",
            node.id
        );
        let stale_caller =
            ScriptedMission1806Caller::new(sample_overview(), all_q_features.clone())
                .with_write(Err(host_error(ErrorCode::Failed, "question not pending")));
        let stale_err = run_remote_mission_with_stdin(
            &stale_caller,
            &node,
            &MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-stale".into(),
                choice: "yes".into(),
                note: None,
                note_file: None,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(stale_err.code, 1);
        assert!(
            stale_err.message.contains(&expected_feed_hint),
            "{}",
            stale_err.message
        );
        assert_eq!(stale_caller.write_count(), 1);

        let lost_reply_caller =
            ScriptedMission1806Caller::new(sample_overview(), all_q_features.clone()).with_write(
                Err(RemoteRequestError::NoReply(ClientError::Protocol(
                    "channel closed".into(),
                ))),
            );
        let lost_err = run_remote_mission_with_stdin(
            &lost_reply_caller,
            &node,
            &MissionCommand::Answer {
                mission: "01M1".into(),
                question_id: "q-1".into(),
                choice: "yes".into(),
                note: Some("Condition".into()),
                note_file: None,
            },
            false,
            std::io::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(lost_err.code, 1);
        assert!(lost_err.message.contains("unknown"), "{}", lost_err.message);
        assert!(
            lost_err.message.contains(&expected_feed_hint),
            "{}",
            lost_err.message
        );
        assert_eq!(lost_reply_caller.write_count(), 1);
    }

    #[tokio::test]
    async fn remote_mission_organization_rename_pin_move_sidebar_order_and_safety_1806() {
        let node = studio_node();
        let org_features = vec!["rename", "pin", "move"];
        let m1 = "01M10000000000000000000001";
        let m2 = "01M20000000000000000000002";

        // 1. Validation failures exit 2 with zero peer requests.
        for bad in [
            MissionCommand::Rename {
                mission: "01M1".into(),
                title: "   ".into(),
            },
            MissionCommand::Pin { mission: None },
            MissionCommand::Unpin { mission: None },
            MissionCommand::Move {
                mission: Some("01M1".into()),
                project: None,
                unfile: false,
            },
            MissionCommand::Move {
                mission: Some("01M1".into()),
                project: Some("proj-1".into()),
                unfile: true,
            },
            MissionCommand::Move {
                mission: Some("01M1".into()),
                project: Some("   ".into()),
                unfile: false,
            },
        ] {
            let caller = ScriptedMission1806Caller::new(sample_overview(), org_features.clone());
            let err = run_remote_mission(&caller, &node, &bad).await.unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
            assert!(caller.sent().is_empty(), "{bad:?}");
        }

        // 2. Rename trims title, confirms readback, returns normalized mission.
        let mut after_rename = sample_overview();
        after_rename.missions[0].title = "Review desktop release".into();
        let rename_caller = ScriptedMission1806Caller::new(sample_overview(), vec!["rename"])
            .with_write(Ok(Value::Null))
            .with_readback(Ok(after_rename));
        let renamed = run_remote_mission(
            &rename_caller,
            &node,
            &MissionCommand::Rename {
                mission: "01M1".into(),
                title: "  Review desktop release  ".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(rename_caller.write_count(), 1);
        assert_eq!(rename_caller.readback_count(), 1);
        assert_eq!(renamed.value["title"], "Review desktop release");

        // 3. Pinning a linked mission checks effective pin via the linked chat's tab!
        let mut linked_ov = sample_overview();
        linked_ov.tabs.push(companion::Tab {
            id: "tab-chat-1".into(),
            project: Some("proj-1".into()),
            name: "Main".into(),
            pinned: false,
            panes: companion::Pane::Leaf {
                session: Some("chat-1".into()),
            },
            shells: vec![],
            has_local_files: false,
        });
        let mut after_linked_pin = linked_ov.clone();
        // Host pins the chat tab and leaves `mission.pinned == false`.
        after_linked_pin.tabs[0].pinned = true;
        let pin_caller = ScriptedMission1806Caller::new(linked_ov, vec!["pin"])
            .with_write(Ok(Value::Null))
            .with_readback(Ok(after_linked_pin));
        let pinned = run_remote_mission(
            &pin_caller,
            &node,
            &MissionCommand::Pin {
                mission: Some("01M1".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(pin_caller.write_count(), 1);
        assert_eq!(pinned.value["pinned"], true);

        // 4. Same-project move is a strict no-op (zero Move actions).
        let noop_caller = ScriptedMission1806Caller::new(sample_overview(), vec!["move"]);
        let noop = run_remote_mission(
            &noop_caller,
            &node,
            &MissionCommand::Move {
                mission: Some("01M1".into()),
                project: Some("Runner".into()),
                unfile: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(noop_caller.write_count(), 0);
        assert_eq!(noop_caller.readback_count(), 0);
        assert_eq!(noop.value["project_id"], "proj-1");

        // 5. Cross-project move into mixed sidebar (tab at pos 0, mission at pos 1) preserves order and appends moved unpinned mission.
        let mut mixed_ov = sample_overview();
        mixed_ov.projects = vec![
            companion::Project {
                id: "proj-1".into(),
                name: "Runner".into(),
            },
            companion::Project {
                id: "proj-2".into(),
                name: "Other".into(),
            },
        ];
        mixed_ov.sidebar = Some(vec![
            companion::SidebarNode {
                kind: companion::SidebarNodeKind::Project,
                id: "proj-1".into(),
                parent: None,
                position: 0,
                pinned_position: None,
            },
            companion::SidebarNode {
                kind: companion::SidebarNodeKind::Project,
                id: "proj-2".into(),
                parent: None,
                position: 1,
                pinned_position: None,
            },
            companion::SidebarNode {
                kind: companion::SidebarNodeKind::Tab,
                id: "tab-root".into(),
                parent: None,
                position: 2,
                pinned_position: None,
            },
            companion::SidebarNode {
                kind: companion::SidebarNodeKind::Mission,
                id: m2.into(),
                parent: None,
                position: 3,
                pinned_position: None,
            },
            companion::SidebarNode {
                kind: companion::SidebarNodeKind::Tab,
                id: "tab-in-p1".into(),
                parent: Some("proj-1".into()),
                position: 0,
                pinned_position: None,
            },
            companion::SidebarNode {
                kind: companion::SidebarNodeKind::Mission,
                id: m1.into(),
                parent: Some("proj-1".into()),
                position: 1,
                pinned_position: None,
            },
        ]);

        // Unfile m1 to Recents (root): order must be [proj-1, proj-2, tab-root, m2, m1]!
        let mut after_unfile = mixed_ov.clone();
        after_unfile.missions[0].project = None;
        after_unfile.missions[0].linked_chat = None;
        let unfile_caller = ScriptedMission1806Caller::new(mixed_ov.clone(), vec!["move"])
            .with_write(Ok(Value::Null))
            .with_readback(Ok(after_unfile));
        let unfiled = run_remote_mission(
            &unfile_caller,
            &node,
            &MissionCommand::Move {
                mission: Some("01M1".into()),
                project: None,
                unfile: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(unfile_caller.write_count(), 1);
        assert_eq!(unfiled.value["project_id"], Value::Null);
        assert_eq!(unfiled.value["linked_chat"], Value::Null);
        let expected_unfile_order = vec![
            ActionTarget {
                kind: ActionKind::Project,
                id: "proj-1".into(),
            },
            ActionTarget {
                kind: ActionKind::Project,
                id: "proj-2".into(),
            },
            ActionTarget {
                kind: ActionKind::Tab,
                id: "tab-root".into(),
            },
            ActionTarget {
                kind: ActionKind::Mission,
                id: m2.into(),
            },
            ActionTarget {
                kind: ActionKind::Mission,
                id: m1.into(),
            },
        ];
        assert!(matches!(
            &unfile_caller.sent()[1],
            ClientMessage::Action(a)
                if matches!(a.as_ref(), ActionRequest::Move { project: None, order, .. } if *order == expected_unfile_order)
        ));

        // 6. Pinned unlinked mission move omits the pinned mission from destination unpinned `order`.
        let mut pinned_ov = mixed_ov.clone();
        pinned_ov.missions[1].pinned = true;
        pinned_ov.sidebar.as_mut().unwrap()[3].pinned_position = Some(0);
        let mut after_pinned_move = pinned_ov.clone();
        after_pinned_move.missions[1].project = Some("proj-1".into());
        let pinned_move_caller = ScriptedMission1806Caller::new(pinned_ov, vec!["move"])
            .with_write(Ok(Value::Null))
            .with_readback(Ok(after_pinned_move));
        let moved_pinned = run_remote_mission(
            &pinned_move_caller,
            &node,
            &MissionCommand::Move {
                mission: Some("01M2".into()),
                project: Some("Runner".into()),
                unfile: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(moved_pinned.value["project_id"], "proj-1");
        assert_eq!(moved_pinned.value["pinned"], true);
        let expected_pinned_order = vec![
            ActionTarget {
                kind: ActionKind::Tab,
                id: "tab-in-p1".into(),
            },
            ActionTarget {
                kind: ActionKind::Mission,
                id: m1.into(),
            },
        ];
        assert!(matches!(
            pinned_move_caller.sent().last().unwrap(),
            ClientMessage::Action(a)
                if matches!(a.as_ref(), ActionRequest::Move { project: Some(p), order, .. } if p == "proj-1" && *order == expected_pinned_order)
        ));

        // 7. Legacy host omitting `overview.sidebar` refuses mixed destination scopes before writing.
        let mut legacy_mixed = sample_overview();
        legacy_mixed.sidebar = None;
        legacy_mixed.projects = vec![companion::Project {
            id: "proj-1".into(),
            name: "Runner".into(),
        }];
        // Root has both a project (`proj-1`) and an unpinned mission (`m2`) -> mixed categories!
        let legacy_mixed_caller = ScriptedMission1806Caller::new(legacy_mixed, vec!["move"]);
        let err = run_remote_mission(
            &legacy_mixed_caller,
            &node,
            &MissionCommand::Move {
                mission: Some("01M1".into()),
                project: None,
                unfile: true,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(err.message.contains("mixed sidebar"), "{}", err.message);
        assert_eq!(legacy_mixed_caller.write_count(), 0);
    }

    fn serialized_status_parity_overview_json() -> Value {
        json!({
            "projects": [{ "id": "proj-1", "name": "Runner" }],
            "tabs": [],
            "missions": [
                {
                    "id": "01M_KNOWN_LIVE",
                    "project": "proj-1",
                    "title": "Known Live",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [
                        { "handle": "h-starting", "session": "s-starting", "lead": true },
                        { "handle": "h-idle", "session": "s-idle", "lead": false },
                        { "handle": "h-working", "session": "s-working", "lead": false },
                        { "handle": "h-needs", "session": "s-needs-you", "lead": false }
                    ],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_UNKNOWN_ONLY",
                    "project": "proj-1",
                    "title": "Unknown Only",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [
                        { "handle": "coder", "session": "s-paused-only", "lead": true }
                    ],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_MIXED_LIVE_UNKNOWN",
                    "project": "proj-1",
                    "title": "Live Plus Unknown",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [
                        { "handle": "coder", "session": "s-mixed-working", "lead": true },
                        { "handle": "reviewer", "session": "s-mixed-paused", "lead": false }
                    ],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_MIXED_STOPPED_UNKNOWN",
                    "project": "proj-1",
                    "title": "Stopped Plus Unknown",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [
                        { "handle": "coder", "session": "s-mixed-stopped", "lead": true },
                        { "handle": "reviewer", "session": "s-mixed-paused-2", "lead": false }
                    ],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_ALL_STOPPED",
                    "project": "proj-1",
                    "title": "All Stopped",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [
                        { "handle": "coder", "session": "s-stopped-only", "lead": true }
                    ],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_ALL_ERROR",
                    "project": "proj-1",
                    "title": "All Error",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [
                        { "handle": "coder", "session": "s-error-only", "lead": true }
                    ],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_MISSING_MEMBER",
                    "project": "proj-1",
                    "title": "Missing Member",
                    "crew": "Duo",
                    "state": "running",
                    "pinned": false,
                    "members": [
                        { "handle": "coder", "session": "s-absent-from-overview", "lead": true }
                    ],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_EMPTY_ROSTER",
                    "project": "proj-1",
                    "title": "Empty Roster",
                    "crew": "",
                    "state": "running",
                    "pinned": false,
                    "members": [],
                    "asks": [],
                    "shells": []
                },
                {
                    "id": "01M_FUTURE_MISSION_STATE",
                    "project": "proj-1",
                    "title": "Future State",
                    "crew": "Duo",
                    "state": "draining",
                    "pinned": false,
                    "members": [
                        { "handle": "coder", "session": "s-paused-future-state", "lead": true }
                    ],
                    "asks": [],
                    "shells": []
                }
            ],
            "sessions": {
                "s-starting": {
                    "kind": "agent", "title": "starting", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "starting", "reason": null, "unread": false
                },
                "s-idle": {
                    "kind": "agent", "title": "idle", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "idle", "reason": null, "unread": false
                },
                "s-working": {
                    "kind": "agent", "title": "working", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "working", "reason": null, "unread": false
                },
                "s-needs-you": {
                    "kind": "agent", "title": "needs", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "needsYou", "reason": "answer", "unread": true
                },
                "s-paused-only": {
                    "kind": "agent", "title": "paused-only", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "paused", "reason": null, "unread": false
                },
                "s-mixed-working": {
                    "kind": "agent", "title": "mixed-working", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "working", "reason": null, "unread": false
                },
                "s-mixed-paused": {
                    "kind": "agent", "title": "mixed-paused", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "paused", "reason": null, "unread": false
                },
                "s-mixed-stopped": {
                    "kind": "agent", "title": "mixed-stopped", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "stopped", "reason": null, "unread": false
                },
                "s-mixed-paused-2": {
                    "kind": "agent", "title": "mixed-paused-2", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "paused", "reason": null, "unread": false
                },
                "s-stopped-only": {
                    "kind": "agent", "title": "stopped-only", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "stopped", "reason": null, "unread": false
                },
                "s-error-only": {
                    "kind": "agent", "title": "error-only", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "error", "reason": null, "unread": false
                },
                "s-paused-future-state": {
                    "kind": "agent", "title": "paused-future-state", "runtime": "codex",
                    "cwd": "/remote/runner", "status": "paused", "reason": null, "unread": false
                }
            }
        })
    }

    #[tokio::test]
    async fn remote_session_and_mission_status_parity_across_known_future_mixed_absent_and_empty_1950(
    ) {
        let overview: Overview = serde_json::from_value(serialized_status_parity_overview_json())
            .expect("serialized overview must decode");
        let mut caller = FakeRemoteMissionCaller::new(vec!["overview", "catalog"], true);
        caller.overview = overview;
        let node = studio_node();

        // 1. Session list (all and --live) + session show (JSON and human).
        let session_all = run_remote_session_with_stdin(
            &caller,
            &node,
            &SessionCommand::List {
                live: false,
                kind: None,
                project: None,
                mission: None,
                tab: None,
                search: None,
                archived: false,
            },
            std::io::empty(),
        )
        .await
        .unwrap();
        let all_sessions = session_all.value.as_array().unwrap();
        let status_of = |id: &str| {
            all_sessions
                .iter()
                .find(|r| r["session_id"] == id)
                .map(|r| r["status"].as_str().unwrap())
        };
        assert_eq!(status_of("s-starting"), Some("starting"));
        assert_eq!(status_of("s-idle"), Some("idle"));
        assert_eq!(status_of("s-working"), Some("working"));
        assert_eq!(status_of("s-needs-you"), Some("needs_you"));
        assert_eq!(status_of("s-stopped-only"), Some("stopped"));
        assert_eq!(status_of("s-error-only"), Some("error"));
        assert_eq!(status_of("s-paused-only"), Some("unknown"));
        assert_eq!(status_of("s-mixed-working"), Some("working"));
        assert_eq!(status_of("s-mixed-paused"), Some("unknown"));
        assert_eq!(status_of("s-mixed-stopped"), Some("stopped"));
        assert_eq!(status_of("s-mixed-paused-2"), Some("unknown"));
        assert_eq!(status_of("s-paused-future-state"), Some("unknown"));
        assert_eq!(status_of("s-absent-from-overview"), None);

        let mut session_list_text = Vec::new();
        output::write_output_for_host(
            &mut session_list_text,
            &session_all,
            false,
            false,
            output::View::SessionList,
            Some(&node.name),
        )
        .unwrap();
        let session_list_text = String::from_utf8(session_list_text).unwrap();
        for (sid, expected) in [
            ("s-starting", "starting"),
            ("s-idle", "idle"),
            ("s-working", "working"),
            ("s-needs-you", "needs_you"),
            ("s-stopped-only", "stopped"),
            ("s-error-only", "error"),
            ("s-paused-only", "unknown"),
        ] {
            let line = session_list_text
                .lines()
                .find(|line| line.starts_with(sid))
                .unwrap_or_else(|| panic!("missing {sid} in:\n{session_list_text}"));
            let cols: Vec<&str> = line
                .split("  ")
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect();
            assert_eq!(cols[0], sid, "session list row: {line}");
            assert_eq!(cols[1], expected, "session list status column: {line}");
        }

        let session_live = run_remote_session_with_stdin(
            &caller,
            &node,
            &SessionCommand::List {
                live: true,
                kind: None,
                project: None,
                mission: None,
                tab: None,
                search: None,
                archived: false,
            },
            std::io::empty(),
        )
        .await
        .unwrap();
        let live_ids: Vec<&str> = session_live
            .value
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["session_id"].as_str().unwrap())
            .collect();
        for expected_live in [
            "s-starting",
            "s-idle",
            "s-working",
            "s-needs-you",
            "s-mixed-working",
        ] {
            assert!(
                live_ids.contains(&expected_live),
                "expected {expected_live} in --live: {live_ids:?}"
            );
        }
        for expected_non_live in [
            "s-stopped-only",
            "s-error-only",
            "s-paused-only",
            "s-mixed-paused",
            "s-mixed-stopped",
            "s-mixed-paused-2",
            "s-paused-future-state",
        ] {
            assert!(
                !live_ids.contains(&expected_non_live),
                "unexpected {expected_non_live} in --live: {live_ids:?}"
            );
        }

        for (sid, expected) in [
            ("s-starting", "starting"),
            ("s-idle", "idle"),
            ("s-working", "working"),
            ("s-needs-you", "needs_you"),
            ("s-stopped-only", "stopped"),
            ("s-error-only", "error"),
            ("s-paused-only", "unknown"),
        ] {
            let shown = run_remote_session_with_stdin(
                &caller,
                &node,
                &SessionCommand::Show {
                    session: Some(sid.into()),
                },
                std::io::empty(),
            )
            .await
            .unwrap();
            assert_eq!(shown.value["status"], expected, "session={sid}");
            let mut show_text = Vec::new();
            output::write_output_for_host(
                &mut show_text,
                &shown,
                false,
                false,
                output::View::SessionShow,
                Some(&node.name),
            )
            .unwrap();
            let show_text = String::from_utf8(show_text).unwrap();
            assert!(
                show_text
                    .lines()
                    .any(|line| line.starts_with("STATUS") && line.trim_end().ends_with(expected)),
                "session={sid} expected STATUS {expected}:\n{show_text}"
            );
        }

        // 2. Mission list (JSON and human) from the exact same overview.
        let mission_list = run_remote_mission(
            &caller,
            &node,
            &MissionCommand::List {
                crew: None,
                linked_here: false,
            },
        )
        .await
        .unwrap();
        let mission_rows = mission_list.value.as_array().unwrap();
        let mission_row = |id: &str| {
            mission_rows
                .iter()
                .find(|m| m["id"] == id)
                .unwrap_or_else(|| panic!("missing mission {id}"))
        };

        let mut mission_list_text = Vec::new();
        output::write_output(
            &mut mission_list_text,
            &mission_list,
            false,
            false,
            output::View::MissionList,
        )
        .unwrap();
        let mission_list_text = String::from_utf8(mission_list_text).unwrap();
        let list_line = |id: &str| {
            mission_list_text
                .lines()
                .find(|line| line.starts_with(id))
                .unwrap_or_else(|| panic!("missing list line for {id}:\n{mission_list_text}"))
        };

        struct ListExpectation<'a> {
            id: &'a str,
            json_status: &'a str,
            lifecycles: &'a [&'a str],
            any_live: bool,
            all_live: bool,
            human_status: &'a str,
            human_live: &'a str,
        }

        for exp in [
            ListExpectation {
                id: "01M_KNOWN_LIVE",
                json_status: "running",
                lifecycles: &["running", "running", "running", "running"],
                any_live: true,
                all_live: true,
                human_status: "running",
                human_live: "4/4",
            },
            ListExpectation {
                id: "01M_UNKNOWN_ONLY",
                json_status: "running",
                lifecycles: &["unknown"],
                any_live: false,
                all_live: false,
                human_status: "running",
                human_live: "0/1",
            },
            ListExpectation {
                id: "01M_MIXED_LIVE_UNKNOWN",
                json_status: "running",
                lifecycles: &["running", "unknown"],
                any_live: true,
                all_live: false,
                human_status: "running",
                human_live: "1/2",
            },
            ListExpectation {
                id: "01M_MIXED_STOPPED_UNKNOWN",
                json_status: "running",
                lifecycles: &["stopped", "unknown"],
                any_live: false,
                all_live: false,
                human_status: "running",
                human_live: "0/2",
            },
            ListExpectation {
                id: "01M_ALL_STOPPED",
                json_status: "running",
                lifecycles: &["stopped"],
                any_live: false,
                all_live: false,
                human_status: "stopped",
                human_live: "0/1",
            },
            ListExpectation {
                id: "01M_ALL_ERROR",
                json_status: "running",
                lifecycles: &["error"],
                any_live: false,
                all_live: false,
                human_status: "stopped",
                human_live: "0/1",
            },
            ListExpectation {
                id: "01M_MISSING_MEMBER",
                json_status: "running",
                lifecycles: &["stopped"],
                any_live: false,
                all_live: false,
                human_status: "stopped",
                human_live: "0/1",
            },
            ListExpectation {
                id: "01M_EMPTY_ROSTER",
                json_status: "running",
                lifecycles: &[],
                any_live: false,
                all_live: false,
                human_status: "running",
                human_live: "0/0",
            },
            ListExpectation {
                id: "01M_FUTURE_MISSION_STATE",
                json_status: "stopped",
                lifecycles: &["unknown"],
                any_live: false,
                all_live: false,
                human_status: "stopped",
                human_live: "0/1",
            },
        ] {
            let row = mission_row(exp.id);
            assert_eq!(row["status"], exp.json_status, "id={}", exp.id);
            let actual_lifecycles: Vec<&str> = row["session_statuses"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| pair[1]["lifecycle"].as_str().unwrap())
                .collect();
            assert_eq!(actual_lifecycles, exp.lifecycles, "id={}", exp.id);
            assert_eq!(row["any_session_live"], exp.any_live, "id={}", exp.id);
            assert_eq!(row["all_sessions_live"], exp.all_live, "id={}", exp.id);

            let line = list_line(exp.id);
            let cols: Vec<&str> = line
                .split("  ")
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect();
            assert_eq!(
                cols[3], exp.human_status,
                "list human status for {}: {line}",
                exp.id
            );
            assert_eq!(
                cols[4], exp.human_live,
                "list human live for {}: {line}",
                exp.id
            );
        }

        // 3. Mission show (JSON and human, with and without optional counts) from the same overview.
        struct ShowExpectation<'a> {
            id: &'a str,
            json_status: &'a str,
            human_status: &'a str,
            live: u64,
            stopped: u64,
            crashed: u64,
            rows: &'a [(&'a str, &'a str, &'a str)], // (handle, session row status, detail state)
        }

        for exp in [
            ShowExpectation {
                id: "01M_KNOWN_LIVE",
                json_status: "running",
                human_status: "running",
                live: 4,
                stopped: 0,
                crashed: 0,
                rows: &[
                    ("h-starting", "running", "starting"),
                    ("h-idle", "running", "idle"),
                    ("h-working", "running", "working"),
                    ("h-needs", "running", "needs_you"),
                ],
            },
            ShowExpectation {
                id: "01M_UNKNOWN_ONLY",
                json_status: "running",
                human_status: "running",
                live: 0,
                stopped: 0,
                crashed: 0,
                rows: &[("coder", "unknown", "unknown")],
            },
            ShowExpectation {
                id: "01M_MIXED_LIVE_UNKNOWN",
                json_status: "running",
                human_status: "running",
                live: 1,
                stopped: 0,
                crashed: 0,
                rows: &[
                    ("coder", "running", "working"),
                    ("reviewer", "unknown", "unknown"),
                ],
            },
            ShowExpectation {
                id: "01M_MIXED_STOPPED_UNKNOWN",
                json_status: "running",
                human_status: "running",
                live: 0,
                stopped: 1,
                crashed: 0,
                rows: &[
                    ("coder", "stopped", "stopped"),
                    ("reviewer", "unknown", "unknown"),
                ],
            },
            ShowExpectation {
                id: "01M_ALL_STOPPED",
                json_status: "running",
                human_status: "stopped",
                live: 0,
                stopped: 1,
                crashed: 0,
                rows: &[("coder", "stopped", "stopped")],
            },
            ShowExpectation {
                id: "01M_ALL_ERROR",
                json_status: "running",
                human_status: "stopped",
                live: 0,
                stopped: 0,
                crashed: 1,
                rows: &[("coder", "crashed", "error")],
            },
            ShowExpectation {
                id: "01M_MISSING_MEMBER",
                json_status: "running",
                human_status: "stopped",
                live: 0,
                stopped: 1,
                crashed: 0,
                rows: &[("coder", "stopped", "stopped")],
            },
            ShowExpectation {
                id: "01M_EMPTY_ROSTER",
                json_status: "running",
                human_status: "running",
                live: 0,
                stopped: 0,
                crashed: 0,
                rows: &[],
            },
            ShowExpectation {
                id: "01M_FUTURE_MISSION_STATE",
                json_status: "stopped",
                human_status: "stopped",
                live: 0,
                stopped: 0,
                crashed: 0,
                rows: &[("coder", "unknown", "unknown")],
            },
        ] {
            let show = run_remote_mission(
                &caller,
                &node,
                &MissionCommand::Show {
                    mission: Some(exp.id.into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(
                show.value["mission"]["status"], exp.json_status,
                "{}",
                exp.id
            );
            assert_eq!(show.value["live_session_count"], exp.live, "{}", exp.id);
            assert_eq!(
                show.value["stopped_session_count"], exp.stopped,
                "{}",
                exp.id
            );
            assert_eq!(
                show.value["crashed_session_count"], exp.crashed,
                "{}",
                exp.id
            );
            let sessions = show.value["sessions"].as_array().unwrap();
            assert_eq!(sessions.len(), exp.rows.len(), "{}", exp.id);
            for (idx, (handle, row_status, state)) in exp.rows.iter().enumerate() {
                assert_eq!(sessions[idx]["handle"], *handle, "{}", exp.id);
                assert_eq!(sessions[idx]["status"], *row_status, "{}", exp.id);
                assert_eq!(
                    show.value["latest_session_status_by_handle"][*handle]["state"], *state,
                    "{}",
                    exp.id
                );
            }

            let mut full_text = Vec::new();
            output::write_output(
                &mut full_text,
                &show,
                false,
                false,
                output::View::MissionShow,
            )
            .unwrap();
            let full_text = String::from_utf8(full_text).unwrap();
            assert!(
                full_text.lines().any(|line| line
                    .strip_prefix("STATUS")
                    .is_some_and(|rest| rest.trim() == exp.human_status)),
                "show human status for {} expected {}:\n{full_text}",
                exp.id,
                exp.human_status
            );
            for (handle, row_status, state) in exp.rows {
                let line = full_text
                    .lines()
                    .find(|line| line.starts_with(handle))
                    .unwrap_or_else(|| {
                        panic!(
                            "missing show row for {} handle={handle}:\n{full_text}",
                            exp.id
                        )
                    });
                let cols: Vec<&str> = line
                    .split("  ")
                    .map(str::trim)
                    .filter(|cell| !cell.is_empty())
                    .collect();
                assert_eq!(cols[0], *handle, "show row for {}: {line}", exp.id);
                assert_eq!(
                    cols[3], *row_status,
                    "show STATUS column for {} handle={handle}: {line}",
                    exp.id
                );
                assert_eq!(
                    cols[4], *state,
                    "show STATE column for {} handle={handle}: {line}",
                    exp.id
                );
            }

            // Show rendering stays identical when optional stopped/crashed counts are omitted.
            let mut without_optional_counts = show.value.clone();
            if let Some(obj) = without_optional_counts.as_object_mut() {
                obj.remove("stopped_session_count");
                obj.remove("crashed_session_count");
            }
            let stripped_resp = ToolResponse {
                raw_json: without_optional_counts.to_string(),
                value: without_optional_counts,
            };
            let mut stripped_text = Vec::new();
            output::write_output(
                &mut stripped_text,
                &stripped_resp,
                false,
                false,
                output::View::MissionShow,
            )
            .unwrap();
            assert_eq!(
                String::from_utf8(stripped_text).unwrap(),
                full_text,
                "omitting stopped/crashed counts changed show rendering for {}",
                exp.id
            );
        }
    }
}
