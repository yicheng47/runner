use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use runner_core::event_log;
use runner_core::mission_roster::MissionRoster;
use runner_core::pane_layout::{MissionLayout, PaneLayout};
use runner_core::protocol::node::NodeType;
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::session::{
    parse_key_chord, validate_raw_input, validate_text_input, ScopedSessionArchiveOutput,
    ScopedSessionEntry, ScopedSessionForkOutput, ScopedSessionIdOutput, ScopedSessionPinOutput,
    ScopedSessionRenameOutput, ScopedSessionShow, ScopedSessionStartArgs, ScopedSessionStartOutput,
    ScopedSessionStartTarget, SessionCaller, SessionCaptureArgs, SessionCaptureFormat,
    SessionCaptureOutput, SessionCaptureScreen, SessionKind, SessionListFilter, SessionOpError,
    SessionSendArgs, SessionSendKeyArgs, SessionSendPayload, SessionTarget, SessionWriteOutput,
    SpawnedSession, StartDirectSessionArgs, CAPTURE_MAX_BYTES,
};
use runner_core::protocol::status::{
    Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
};
use runner_core::protocol::{session_title, wire};
use runner_core::wsl_paths::ExecutionTarget;
use runner_terminal::terminal::{CaptureError, CaptureFormat, CaptureOptions, CaptureScreen};

use crate::error::Result;
use crate::model::{Mission, Runtime, SessionStatus, Timestamp};
use crate::ops::mission::MissionLinkInput;
use crate::ops::project::ProjectScope;
use crate::session::manager::{CliWriteKind, WriteAdmissionRevisions};
use crate::{repo, AppCore};

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetAccess {
    CapturePreRead,
    CapturePostRead,
    Write,
}

struct PermittedSession {
    entry: ScopedSessionEntry,
    started_at: Option<Timestamp>,
    is_live: bool,
    tab_ids: Vec<String>,
}

struct PermittedScope {
    sessions: Vec<PermittedSession>,
    projects: Vec<ProjectRow>,
    missions: Vec<Mission>,
    saved_tab_ids: HashSet<String>,
    tab_locations: HashMap<String, Vec<(String, String)>>,
    is_mission_caller: bool,
}

struct PendingDirect {
    row: repo::session::DirectSessionRow,
    runtime: String,
    kind: SessionKind,
    tab_id: Option<String>,
    pane_id: Option<String>,
    tab_ids: Vec<String>,
    mission_id: Option<String>,
    is_live: bool,
}

struct PendingMember {
    row: repo::session::SessionRowDb,
    handle: String,
    role_handle: Option<String>,
    runtime: String,
    project_id: Option<String>,
    tab_id: Option<String>,
    pane_id: Option<String>,
    tab_ids: Vec<String>,
    mission_id: String,
    is_live: bool,
}

struct NodeLayoutIndex {
    saved_tab_ids: HashSet<String>,
    tab_locations: HashMap<String, Vec<(String, String)>>,
    tab_session_ids: HashSet<String>,
    drawer_owner_by_shell: HashMap<String, String>,
}

pub fn session_list_scoped(
    state: &AppCore,
    caller: SessionCaller,
    filter: SessionListFilter,
) -> Result<std::result::Result<Vec<ScopedSessionEntry>, SessionOpError>> {
    if filter.archived {
        return session_list_archived_scoped(state, &caller, &filter);
    }

    let scope = match load_permitted_scope(state, &caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };

    let project_id = match filter.project.as_deref() {
        Some(target) => match resolve_project(&scope.projects, target) {
            Ok(id) => Some(id),
            Err(err) => return Ok(Err(err)),
        },
        None => None,
    };

    let mission_id = match filter.mission.as_deref() {
        Some(target) => match resolve_mission(&scope.missions, target) {
            Ok(id) => Some(id),
            Err(err) => return Ok(Err(err)),
        },
        None => None,
    };

    let tab_id = match filter.tab.as_deref() {
        Some(target) => match resolve_tab(&scope, &caller, target) {
            Ok(id) => Some(id),
            Err(err) => return Ok(Err(err)),
        },
        None => None,
    };

    let search_lower = filter.search.as_deref().map(str::to_lowercase);

    let entries = scope
        .sessions
        .into_iter()
        .filter(|session| !filter.live || session.is_live)
        .filter(|session| filter.kind.is_none_or(|kind| session.entry.kind == kind))
        .filter(|session| {
            project_id
                .as_deref()
                .is_none_or(|pid| session.entry.project_id.as_deref() == Some(pid))
        })
        .filter(|session| {
            mission_id
                .as_deref()
                .is_none_or(|mid| session.entry.mission_id.as_deref() == Some(mid))
        })
        .filter(|session| {
            tab_id
                .as_deref()
                .is_none_or(|tid| session.tab_ids.iter().any(|existing| existing == tid))
        })
        .filter(|session| {
            search_lower
                .as_deref()
                .is_none_or(|needle| matches_search(&session.entry, needle))
        })
        .map(|session| session.entry)
        .collect();

    Ok(Ok(entries))
}

fn session_list_archived_scoped(
    state: &AppCore,
    caller: &SessionCaller,
    filter: &SessionListFilter,
) -> Result<std::result::Result<Vec<ScopedSessionEntry>, SessionOpError>> {
    if matches!(caller, SessionCaller::Mission { .. }) {
        return Ok(Err(SessionOpError::Refused(
            "archived sessions cannot be listed from inside a mission".into(),
        )));
    }
    if filter.live {
        return Ok(Err(SessionOpError::Usage(
            "runner session list: --archived cannot be combined with --live".into(),
        )));
    }
    if filter.mission.is_some() {
        return Ok(Err(SessionOpError::Usage(
            "runner session list: --archived cannot be combined with --mission".into(),
        )));
    }
    if filter.tab.is_some() {
        return Ok(Err(SessionOpError::Usage(
            "runner session list: --archived cannot be combined with --tab".into(),
        )));
    }
    if filter.kind.is_some_and(|kind| kind != SessionKind::Chat) {
        return Ok(Err(SessionOpError::Usage(
            "runner session list: --archived only applies to chat sessions".into(),
        )));
    }

    let (projects, archived_rows) = {
        let conn = state.db.get()?;
        let projects = repo::project::list(&conn)?;
        let archived_rows = repo::session::list_archived_direct(&conn)?;
        (projects, archived_rows)
    };

    let project_id = match filter.project.as_deref() {
        Some(target) => match resolve_project(&projects, target) {
            Ok(id) => Some(id),
            Err(err) => return Ok(Err(err)),
        },
        None => None,
    };

    let search_lower = filter.search.as_deref().map(str::to_lowercase);
    let mut entries = Vec::with_capacity(archived_rows.len());
    for row in archived_rows {
        let runtime = row.row.agent_runtime.clone().unwrap_or_default();
        if Runtime::parse(&runtime).is_some_and(Runtime::is_shell) {
            continue;
        }
        let title = session_title::preferred_title(
            row.row.title.as_deref(),
            None,
            row.row.live_title.as_deref(),
            &runtime,
            row.row.cwd.as_deref(),
        )
        .or_else(|| Some(repo::session::direct_title(&row)));
        let entry = ScopedSessionEntry {
            session_id: row.row.id,
            status: row.row.status,
            activity: None,
            kind: SessionKind::Chat,
            title,
            runtime,
            role_handle: row.role_handle,
            cwd: row.row.cwd,
            project_id: row.row.project_id,
            tab_id: None,
            pane_id: None,
            mission_id: None,
            handle: None,
            pinned: row.row.pinned_at.is_some(),
        };
        if project_id
            .as_deref()
            .is_some_and(|pid| entry.project_id.as_deref() != Some(pid))
        {
            continue;
        }
        if search_lower
            .as_deref()
            .is_some_and(|needle| !matches_search(&entry, needle))
        {
            continue;
        }
        entries.push(entry);
    }

    Ok(Ok(entries))
}

pub(crate) struct TabPlacement {
    pub(crate) tab_id: Option<String>,
    pub(crate) pane_id: Option<String>,
    pub(crate) runtime: Option<String>,
    pub(crate) execution_target: ExecutionTarget,
}

pub(crate) fn ensure_single_pane_tab_for_direct_session(
    state: &AppCore,
    session_id: &str,
) -> Result<TabPlacement> {
    ensure_single_pane_tab_for_direct_session_with_hook(state, session_id, |_| {})
}

pub(crate) fn ensure_single_pane_tab_for_direct_session_with_hook(
    state: &AppCore,
    session_id: &str,
    before_transaction: impl FnOnce(&str),
) -> Result<TabPlacement> {
    before_transaction(session_id);
    let (placement, created) = {
        let mut conn = state.db.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(row) = repo::session::get_row_tolerant(&tx, session_id)? else {
            return Ok(TabPlacement {
                tab_id: None,
                pane_id: None,
                runtime: None,
                execution_target: ExecutionTarget::Native,
            });
        };
        let runtime = row.agent_runtime.clone();
        let execution_target = row.execution_target();
        let is_shell = runtime
            .as_deref()
            .and_then(Runtime::parse)
            .is_some_and(Runtime::is_shell);
        if row.mission_id.is_some()
            || row.slot_id.is_some()
            || row.archived_at.is_some()
            || (is_shell && row.status != SessionStatus::Running && !row.resume_on_launch)
        {
            return Ok(TabPlacement {
                tab_id: None,
                pane_id: None,
                runtime,
                execution_target,
            });
        }

        if let Some(existing) = repo::node::find_for_session(&tx, session_id)? {
            let pane_id = pane_id_for_session(&existing, session_id);
            tx.commit()?;
            return Ok(TabPlacement {
                tab_id: Some(existing.id),
                pane_id,
                runtime,
                execution_target,
            });
        }

        let parent_id = match row.project_id.as_deref() {
            Some(project_id) if repo::project::get(&tx, project_id)?.is_some() => {
                Some(repo::node::ensure_project_node(&tx, project_id)?.id)
            }
            _ => None,
        };
        let layout = serde_json::json!({
            "preset": "single",
            "slots": [session_id],
            "sizes": {},
        })
        .to_string();
        let position = repo::node::new_node_position(&tx, parent_id.as_deref())?;
        let created_node =
            repo::node::create_tab(&tx, parent_id.as_deref(), "", position, &layout)?;
        let pane_id = pane_id_for_session(&created_node, session_id);
        tx.commit()?;
        (
            TabPlacement {
                tab_id: Some(created_node.id),
                pane_id,
                runtime,
                execution_target,
            },
            true,
        )
    };
    if created {
        state
            .events
            .emit("chat/layout-changed", &serde_json::json!({}));
    }
    Ok(placement)
}

fn pane_id_for_session(
    node: &runner_core::protocol::node::NodeRow,
    session_id: &str,
) -> Option<String> {
    PaneLayout::from_node_row(node).ok().and_then(|layout| {
        layout
            .root
            .leaves()
            .into_iter()
            .find(|leaf| leaf.session_id.as_deref() == Some(session_id))
            .map(|leaf| leaf.id.clone())
    })
}

pub fn session_start_scoped(
    state: &AppCore,
    args: ScopedSessionStartArgs,
) -> Result<std::result::Result<ScopedSessionStartOutput, SessionOpError>> {
    session_start_scoped_with_hook(state, args, |_| {})
}

fn session_start_scoped_with_hook(
    state: &AppCore,
    args: ScopedSessionStartArgs,
    before_tab_placement: impl FnOnce(&str),
) -> Result<std::result::Result<ScopedSessionStartOutput, SessionOpError>> {
    if matches!(args.caller, SessionCaller::Mission { .. }) {
        return Ok(Err(SessionOpError::Refused(
            "starting sessions is not allowed inside a mission; ask the person or an external operator"
                .into(),
        )));
    }

    let ScopedSessionStartArgs {
        caller: _,
        target,
        project_id,
        cwd,
        worktree,
        scope,
        cols,
        rows,
    } = args;

    match target {
        ScopedSessionStartTarget::Shell => start_scoped_shell(
            state,
            project_id,
            cwd,
            worktree,
            scope,
            cols,
            rows,
            before_tab_placement,
        ),
        ScopedSessionStartTarget::Runtime {
            runtime,
            model,
            effort,
            speed,
            initial_prompt,
            execution_target,
        } if runtime.is_shell() => {
            if model.is_some()
                || effort.is_some()
                || speed.is_some()
                || initial_prompt.is_some()
                || execution_target.is_some()
            {
                return Ok(Err(SessionOpError::Usage(
                    "runner session start: --model, --effort, --speed, --target, --prompt, and --prompt-file cannot be used with --shell or --runtime shell"
                        .into(),
                )));
            }
            start_scoped_shell(
                state,
                project_id,
                cwd,
                worktree,
                scope,
                cols,
                rows,
                before_tab_placement,
            )
        }
        ScopedSessionStartTarget::Role {
            role_id,
            model,
            effort,
            speed,
            initial_prompt,
            execution_target,
        } => {
            if initial_prompt
                .as_deref()
                .is_some_and(|p| p.trim().is_empty())
            {
                return Ok(Err(SessionOpError::Usage(
                    "runner session start: prompt must not be blank".into(),
                )));
            }
            let out = match super::session_start_chat(
                state,
                StartDirectSessionArgs {
                    role_id: Some(role_id),
                    runtime: None,
                    model,
                    effort,
                    speed,
                    project_id,
                    cwd,
                    worktree,
                    scope,
                    cols,
                    rows,
                    initial_prompt,
                    execution_target,
                },
            ) {
                Ok(out) => out,
                Err(err) => return Ok(Err(SessionOpError::Refused(err.to_string()))),
            };
            let placement = ensure_single_pane_tab_for_direct_session_with_hook(
                state,
                &out.session.id,
                before_tab_placement,
            )?;
            let runtime = placement.runtime.unwrap_or_default();
            Ok(Ok(ScopedSessionStartOutput {
                session_id: out.session.id,
                kind: SessionKind::Chat,
                tab_id: placement.tab_id,
                pane_id: placement.pane_id,
                runtime,
                role_id: out.session.role_id,
                handle: out.session.handle,
                project_id: out.project_id,
                cwd: out.cwd,
                execution_target: placement.execution_target,
            }))
        }
        ScopedSessionStartTarget::Runtime {
            runtime,
            model,
            effort,
            speed,
            initial_prompt,
            execution_target,
        } => {
            if initial_prompt
                .as_deref()
                .is_some_and(|p| p.trim().is_empty())
            {
                return Ok(Err(SessionOpError::Usage(
                    "runner session start: prompt must not be blank".into(),
                )));
            }
            let out = match super::session_start_chat(
                state,
                StartDirectSessionArgs {
                    role_id: None,
                    runtime: Some(runtime),
                    model,
                    effort,
                    speed,
                    project_id,
                    cwd,
                    worktree,
                    scope,
                    cols,
                    rows,
                    initial_prompt,
                    execution_target,
                },
            ) {
                Ok(out) => out,
                Err(err) => return Ok(Err(SessionOpError::Refused(err.to_string()))),
            };
            let placement = ensure_single_pane_tab_for_direct_session_with_hook(
                state,
                &out.session.id,
                before_tab_placement,
            )?;
            let runtime_name = placement
                .runtime
                .unwrap_or_else(|| runtime.key().to_owned());
            Ok(Ok(ScopedSessionStartOutput {
                session_id: out.session.id,
                kind: SessionKind::Chat,
                tab_id: placement.tab_id,
                pane_id: placement.pane_id,
                runtime: runtime_name,
                role_id: None,
                handle: out.session.handle,
                project_id: out.project_id,
                cwd: out.cwd,
                execution_target: placement.execution_target,
            }))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn start_scoped_shell(
    state: &AppCore,
    project_id: Option<String>,
    cwd: Option<String>,
    worktree: Option<runner_core::protocol::WorktreeSpec>,
    scope: Option<ProjectScope>,
    cols: Option<u16>,
    rows: Option<u16>,
    before_tab_placement: impl FnOnce(&str),
) -> Result<std::result::Result<ScopedSessionStartOutput, SessionOpError>> {
    let resolved_scope = scope.unwrap_or_else(|| ProjectScope::or_infer(project_id));
    let out = match super::session_start_shell_in_output(
        state,
        resolved_scope,
        cwd,
        cols,
        rows,
        worktree,
    ) {
        Ok(out) => out,
        Err(err) => return Ok(Err(SessionOpError::Refused(err.to_string()))),
    };
    let placement = ensure_single_pane_tab_for_direct_session_with_hook(
        state,
        &out.session.id,
        before_tab_placement,
    )?;
    Ok(Ok(ScopedSessionStartOutput {
        session_id: out.session.id,
        kind: SessionKind::Shell,
        tab_id: placement.tab_id,
        pane_id: placement.pane_id,
        runtime: Runtime::Shell.key().to_owned(),
        role_id: None,
        handle: out.session.handle,
        project_id: out.project_id,
        cwd: out.cwd,
        execution_target: ExecutionTarget::Native,
    }))
}

fn resolve_permitted_in_scope<'a>(
    scope: &'a PermittedScope,
    reference: &str,
) -> std::result::Result<Option<&'a PermittedSession>, SessionOpError> {
    if let Some(exact) = scope
        .sessions
        .iter()
        .find(|s| s.entry.session_id == reference)
    {
        return Ok(Some(exact));
    }
    let matches: Vec<&PermittedSession> = scope
        .sessions
        .iter()
        .filter(|s| s.entry.session_id.starts_with(reference))
        .collect();
    match matches.as_slice() {
        [single] => Ok(Some(single)),
        [] => Ok(None),
        many => {
            let ids = many
                .iter()
                .map(|s| s.entry.session_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(SessionOpError::Usage(format!(
                "ambiguous session id prefix {reference:?}: {ids}"
            )))
        }
    }
}

struct ArchivedExactRow {
    row: repo::session::SessionRowDb,
    mission: Option<Mission>,
}

fn find_archived_exact_for_operator(
    conn: &rusqlite::Connection,
    reference: &str,
) -> Result<Option<ArchivedExactRow>> {
    let Some(row) = repo::session::get_row_tolerant(conn, reference)? else {
        return Ok(None);
    };
    match (row.mission_id.as_deref(), row.slot_id.as_deref()) {
        (None, None) if row.archived_at.is_some() => {
            Ok(Some(ArchivedExactRow { row, mission: None }))
        }
        (Some(mid), Some(_)) => {
            let mission = repo::mission::get(conn, mid)?;
            let mission_archived = mission.as_ref().is_some_and(|m| m.archived_at.is_some());
            if row.archived_at.is_some() || mission_archived {
                Ok(Some(ArchivedExactRow { row, mission }))
            } else {
                Ok(None)
            }
        }
        _ => Ok(None),
    }
}

pub fn session_show_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: Option<&str>,
) -> Result<std::result::Result<ScopedSessionShow, SessionOpError>> {
    let scope = match load_permitted_scope(state, &caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };

    let (resolved_id, scoped_match, archived_mission): (
        String,
        Option<&PermittedSession>,
        Option<Mission>,
    ) = match reference {
        None => {
            let caller_sid = match &caller {
                SessionCaller::Operator { session_id }
                | SessionCaller::Mission { session_id, .. } => session_id.as_deref(),
            };
            let Some(caller_sid) = caller_sid.filter(|id| !id.trim().is_empty()) else {
                return Ok(Err(SessionOpError::Usage(
                    "runner: a session reference is required outside a session".into(),
                )));
            };
            if let Err(err) = validate_session_reference(caller_sid) {
                return Ok(Err(err));
            }
            // Implicit RUNNER_SESSION_ID is matched strictly as an exact ID, never as a prefix.
            if let Some(exact) = scope
                .sessions
                .iter()
                .find(|s| s.entry.session_id == caller_sid)
            {
                (exact.entry.session_id.clone(), Some(exact), None)
            } else if !scope.is_mission_caller {
                let conn = state.db.get()?;
                if let Some(archived) = find_archived_exact_for_operator(&conn, caller_sid)? {
                    (archived.row.id, None, archived.mission)
                } else {
                    return Ok(Err(SessionOpError::Usage(format!(
                        "session not found: {caller_sid}"
                    ))));
                }
            } else {
                return Ok(Err(SessionOpError::Usage(format!(
                    "session not found: {caller_sid}"
                ))));
            }
        }
        Some(raw_ref) => {
            if let Err(err) = validate_session_reference(raw_ref) {
                return Ok(Err(err));
            }
            match resolve_permitted_in_scope(&scope, raw_ref) {
                Ok(Some(found)) => (found.entry.session_id.clone(), Some(found), None),
                Ok(None) => {
                    if !scope.is_mission_caller {
                        let conn = state.db.get()?;
                        if let Some(archived) = find_archived_exact_for_operator(&conn, raw_ref)? {
                            (archived.row.id, None, archived.mission)
                        } else {
                            return Ok(Err(SessionOpError::Usage(format!(
                                "session not found: {raw_ref}"
                            ))));
                        }
                    } else {
                        return Ok(Err(SessionOpError::Usage(format!(
                            "session not found: {raw_ref}"
                        ))));
                    }
                }
                Err(err) => return Ok(Err(err)),
            }
        }
    };

    // Snapshot liveness and live agent status before DB checkout to keep lock order.
    let is_live = state.sessions.session_live(&resolved_id);
    let live_agent_status = state.sessions.live_agent_status(&resolved_id);

    let (
        row,
        kind,
        runtime,
        role_handle,
        slot_handle,
        project_id,
        project_name,
        mission_id,
        archived_at,
    ) = {
        let conn = state.db.get()?;
        let Some(row) = repo::session::get_row_tolerant(&conn, &resolved_id)? else {
            return Ok(Err(SessionOpError::Usage(format!(
                "session not found: {resolved_id}"
            ))));
        };
        let mission = match archived_mission {
            Some(mission) => Some(mission),
            None => match row.mission_id.as_deref() {
                Some(mid) => repo::mission::get(&conn, mid)?,
                None => None,
            },
        };
        let role = match row.role_id.as_deref() {
            Some(rid) => repo::role::get(&conn, rid)?,
            None => None,
        };
        let runtime = row
            .agent_runtime
            .clone()
            .or_else(|| role.as_ref().map(|r| r.runtime.to_string()))
            .unwrap_or_default();
        let kind = if row.mission_id.is_some() && row.slot_id.is_some() {
            SessionKind::Member
        } else if Runtime::parse(&runtime).is_some_and(Runtime::is_shell) {
            SessionKind::Shell
        } else {
            SessionKind::Chat
        };
        let role_handle = (kind != SessionKind::Shell)
            .then(|| role.as_ref().map(|r| r.handle.clone()))
            .flatten();
        let slot_handle = if kind == SessionKind::Member {
            scoped_match
                .and_then(|s| s.entry.handle.clone())
                .or_else(|| {
                    mission
                        .as_ref()
                        .and_then(|m| read_persisted_roster_readonly(&state.app_data_dir, m))
                        .and_then(|roster| {
                            row.slot_id.as_deref().and_then(|slot_id| {
                                roster
                                    .slots
                                    .into_iter()
                                    .find(|s| s.id == slot_id)
                                    .map(|s| s.handle)
                            })
                        })
                })
                .or_else(|| {
                    row.slot_id
                        .as_deref()
                        .and_then(|slot_id| repo::slot::get(&conn, slot_id).ok().flatten())
                        .map(|slot| slot.slot_handle)
                })
                .or_else(|| role_handle.clone())
        } else {
            None
        };
        let raw_project_id = match &mission {
            Some(mission) => mission.project_id.clone(),
            None => row.project_id.clone(),
        };
        let project_name = match raw_project_id.as_deref() {
            Some(pid) => repo::project::get(&conn, pid)?.map(|p| p.name),
            None => None,
        };
        let project_id = project_name.as_ref().and(raw_project_id);
        let mission_id = match kind {
            SessionKind::Member => row.mission_id.clone(),
            SessionKind::Shell => scoped_match.and_then(|s| s.entry.mission_id.clone()),
            SessionKind::Chat => None,
        };
        let archived_at = row
            .archived_at
            .or_else(|| mission.as_ref().and_then(|m| m.archived_at));
        (
            row,
            kind,
            runtime,
            role_handle,
            slot_handle,
            project_id,
            project_name,
            mission_id,
            archived_at,
        )
    };

    // DB connection is dropped; read terminal model metadata without holding DB locks.
    let mut agent_status = live_agent_status.unwrap_or_else(|| AgentStatus {
        lifecycle: match row.status {
            SessionStatus::Running => Lifecycle::Running,
            SessionStatus::Stopped => Lifecycle::Stopped,
            SessionStatus::Crashed => Lifecycle::Error,
        },
        ..Default::default()
    });
    if !is_live {
        match row.status {
            SessionStatus::Stopped => {
                agent_status.lifecycle = Lifecycle::Stopped;
                agent_status.error_since = None;
                agent_status.failed_since = None;
            }
            SessionStatus::Crashed => {
                agent_status.lifecycle = Lifecycle::Error;
                agent_status.failed_since = None;
            }
            SessionStatus::Running => {}
        }
    }
    if kind == SessionKind::Shell {
        agent_status.failed_since = None;
        agent_status.interrupted_since = None;
        agent_status.unread_since = None;
        agent_status.observation = AgentObservation {
            activity: Activity::Idle,
            source: ObservationSource::Baseline,
            ..Default::default()
        };
    }
    let lifecycle = agent_status.lifecycle;
    let activity =
        (is_live && kind != SessionKind::Shell).then_some(agent_status.observation.activity);

    let live_title = match kind {
        SessionKind::Shell => is_live
            .then(|| live_terminal_title(state, &row.id))
            .flatten()
            .filter(|title| !title.is_empty())
            .or(row.live_title.clone()),
        SessionKind::Chat | SessionKind::Member => row.live_title.clone(),
    };

    let (live_cwd, has_foreground_process) = if kind == SessionKind::Shell && is_live {
        let live_cwd = state
            .sessions
            .terminal_model(&row.id)
            .ok()
            .and_then(|model| model.live_cwd())
            .map(|path| path.to_string_lossy().into_owned());
        let has_fg = state.sessions.has_foreground_process(&row.id).ok();
        (live_cwd, has_fg)
    } else {
        (None, None)
    };

    let definition = row.launch_definition.as_ref();
    let command = definition
        .map(|d| d.command.clone())
        .or_else(|| row.agent_command.clone());
    let model = (kind != SessionKind::Shell)
        .then(|| definition.and_then(|d| d.model.clone()))
        .flatten();
    let effort = (kind != SessionKind::Shell)
        .then(|| definition.and_then(|d| d.effort.clone()))
        .flatten();
    let speed = (kind != SessionKind::Shell)
        .then(|| definition.and_then(|d| d.codex_speed))
        .flatten();
    let execution_target = row.execution_target();
    let unsupported = row.unsupported_launch_definition_version.is_some();
    let native_fork = crate::runtimes::for_key(&runtime)
        .catalog()
        .is_some_and(|catalog| catalog.native_fork);
    let resumable = kind != SessionKind::Shell && !unsupported && row.agent_session_key.is_some();
    let forkable = kind == SessionKind::Chat
        && !unsupported
        && native_fork
        && row.agent_session_key.is_some()
        && row.archived_at.is_none();
    let agent_session_key = (kind != SessionKind::Shell)
        .then(|| row.agent_session_key.clone())
        .flatten();
    let (tab_id, pane_id) = scoped_match
        .map(|s| (s.entry.tab_id.clone(), s.entry.pane_id.clone()))
        .unwrap_or((None, None));
    let pinned = kind != SessionKind::Member && row.pinned_at.is_some();

    Ok(Ok(ScopedSessionShow {
        session_id: row.id,
        kind,
        title: row.title,
        live_title,
        runtime,
        command,
        role_handle,
        model,
        effort,
        speed,
        execution_target,
        project_id,
        project_name,
        mission_id,
        handle: slot_handle,
        tab_id,
        pane_id,
        pinned,
        archived_at,
        resumable,
        forkable,
        agent_session_key,
        cwd: row.cwd,
        status: row.status,
        lifecycle,
        activity,
        agent_status,
        live_cwd,
        has_foreground_process,
    }))
}

pub fn session_stop_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
) -> Result<std::result::Result<ScopedSessionIdOutput, SessionOpError>> {
    session_stop_scoped_with_hook(state, caller, reference, || {})
}

fn session_stop_scoped_with_hook(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
    before_close: impl FnOnce(),
) -> Result<std::result::Result<ScopedSessionIdOutput, SessionOpError>> {
    if let Err(err) = validate_session_reference(reference) {
        return Ok(Err(err));
    }
    let scope = match load_permitted_scope(state, &caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };
    let target = match resolve_permitted_in_scope(&scope, reference) {
        Ok(Some(target)) => target,
        Ok(None) => {
            if !scope.is_mission_caller {
                let conn = state.db.get()?;
                if find_archived_exact_for_operator(&conn, reference)?.is_some() {
                    return Ok(Err(SessionOpError::Refused(format!(
                        "session {reference} is archived"
                    ))));
                }
            }
            return Ok(Err(SessionOpError::Usage(format!(
                "session not found: {reference}"
            ))));
        }
        Err(err) => return Ok(Err(err)),
    };
    let target_id = target.entry.session_id.clone();
    let target_kind = target.entry.kind;

    match &caller {
        SessionCaller::Mission {
            mission_id,
            handle,
            session_id: caller_sid,
        } => {
            if target_kind != SessionKind::Shell {
                return Ok(Err(SessionOpError::Refused(
                    "mission members can only stop their own mission's drawer shells; ask the person to stop a mission member"
                        .into(),
                )));
            }
            before_close();
            // Recheck verified drawer ownership immediately before calling `session_close`,
            // since `session_close` itself checks only shell runtime.
            let still_owned = {
                let conn = state.db.get()?;
                let (mission, _roster) = match verify_mission_caller(
                    &conn,
                    &state.app_data_dir,
                    mission_id,
                    handle,
                    caller_sid.as_deref(),
                )? {
                    Ok(verified) => verified,
                    Err(err) => return Ok(Err(err)),
                };
                match repo::session::get_row(&conn, &target_id)? {
                    Some(row)
                        if row.archived_at.is_none()
                            && row.mission_id.is_none()
                            && row.slot_id.is_none()
                            && row
                                .agent_runtime
                                .as_deref()
                                .and_then(Runtime::parse)
                                .is_some_and(Runtime::is_shell) =>
                    {
                        let all_missions = repo::mission::list(&conn, None)?;
                        let nodes = repo::node::list(&conn)?;
                        let layout_index = build_node_layout_index(&nodes, &all_missions);
                        verified_drawer_owner(
                            &row.id,
                            row.project_id.as_deref(),
                            &layout_index,
                            &all_missions,
                        )
                        .as_deref()
                            == Some(mission.id.as_str())
                    }
                    _ => false,
                }
            };
            if !still_owned {
                return Ok(Err(SessionOpError::Refused(format!(
                    "session {target_id} is no longer a verified drawer shell of mission {mission_id}"
                ))));
            }
            if let Err(err) = super::session_close(state, &target_id) {
                return Ok(Err(SessionOpError::Refused(err.to_string())));
            }
            state.sessions.note_control_layout_changed();
            Ok(Ok(ScopedSessionIdOutput {
                session_id: target_id,
            }))
        }
        SessionCaller::Operator { .. } => {
            if target_kind == SessionKind::Shell {
                if let Err(err) = super::session_close(state, &target_id) {
                    return Ok(Err(SessionOpError::Refused(err.to_string())));
                }
                state.sessions.note_control_layout_changed();
            } else if let Err(err) = super::session_stop(state, &target_id) {
                return Ok(Err(SessionOpError::Refused(err.to_string())));
            }
            Ok(Ok(ScopedSessionIdOutput {
                session_id: target_id,
            }))
        }
    }
}

pub fn session_resume_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
) -> Result<std::result::Result<SpawnedSession, SessionOpError>> {
    if matches!(caller, SessionCaller::Mission { .. }) {
        return Ok(Err(SessionOpError::Refused(
            "resuming sessions is not allowed inside a mission; ask the person or an external operator"
                .into(),
        )));
    }
    if let Err(err) = validate_session_reference(reference) {
        return Ok(Err(err));
    }
    let scope = match load_permitted_scope(state, &caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };
    let target = match resolve_permitted_in_scope(&scope, reference) {
        Ok(Some(target)) => target,
        Ok(None) => {
            let conn = state.db.get()?;
            if find_archived_exact_for_operator(&conn, reference)?.is_some() {
                return Ok(Err(SessionOpError::Refused(format!(
                    "session {reference} is archived; unarchive it before resuming"
                ))));
            }
            return Ok(Err(SessionOpError::Usage(format!(
                "session not found: {reference}"
            ))));
        }
        Err(err) => return Ok(Err(err)),
    };
    if target.entry.kind == SessionKind::Shell {
        return Ok(Err(SessionOpError::Refused(format!(
            "session {} is a terminal; terminals cannot be resumed",
            target.entry.session_id
        ))));
    }
    let id = target.entry.session_id.clone();
    match super::session_resume(state, &id, None, None, false) {
        Ok(spawned) => Ok(Ok(spawned)),
        Err(err) => Ok(Err(SessionOpError::Refused(err.to_string()))),
    }
}

pub fn session_restart_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
) -> Result<std::result::Result<SpawnedSession, SessionOpError>> {
    if matches!(caller, SessionCaller::Mission { .. }) {
        return Ok(Err(SessionOpError::Refused(
            "restarting sessions is not allowed inside a mission; ask the person or an external operator"
                .into(),
        )));
    }
    if let Err(err) = validate_session_reference(reference) {
        return Ok(Err(err));
    }
    let scope = match load_permitted_scope(state, &caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };
    let target = match resolve_permitted_in_scope(&scope, reference) {
        Ok(Some(target)) => target,
        Ok(None) => {
            let conn = state.db.get()?;
            if let Some(archived) = find_archived_exact_for_operator(&conn, reference)? {
                if archived.row.mission_id.is_some() {
                    return Ok(Err(SessionOpError::Refused(format!(
                        "session {reference} is archived; unarchive its mission before restarting"
                    ))));
                }
                return Ok(Err(SessionOpError::Refused(
                    "only mission slots can be restarted".into(),
                )));
            }
            return Ok(Err(SessionOpError::Usage(format!(
                "session not found: {reference}"
            ))));
        }
        Err(err) => return Ok(Err(err)),
    };
    if target.entry.kind != SessionKind::Member {
        return Ok(Err(SessionOpError::Refused(
            "only mission slots can be restarted".into(),
        )));
    }
    let id = target.entry.session_id.clone();
    match super::session_restart(state, &id, None, None) {
        Ok(spawned) => Ok(Ok(spawned)),
        Err(err) => Ok(Err(SessionOpError::Refused(err.to_string()))),
    }
}

pub fn session_archive_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
    with_missions: bool,
) -> Result<std::result::Result<ScopedSessionArchiveOutput, SessionOpError>> {
    if matches!(caller, SessionCaller::Mission { .. }) {
        return Ok(Err(SessionOpError::Refused(
            "archiving sessions is not allowed inside a mission; ask the person or an external operator"
                .into(),
        )));
    }
    if let Err(err) = validate_session_reference(reference) {
        return Ok(Err(err));
    }
    let scope = match load_permitted_scope(state, &caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };
    let target = match resolve_permitted_in_scope(&scope, reference) {
        Ok(Some(target)) => target,
        Ok(None) => {
            let conn = state.db.get()?;
            if let Some(archived) = find_archived_exact_for_operator(&conn, reference)? {
                if archived.row.mission_id.is_some() || archived.row.slot_id.is_some() {
                    return Ok(Err(SessionOpError::Refused(format!(
                        "session {reference} is mission-scoped; only direct chats can be archived"
                    ))));
                }
                return Ok(Err(SessionOpError::Refused(format!(
                    "session {reference} is already archived"
                ))));
            }
            return Ok(Err(SessionOpError::Usage(format!(
                "session not found: {reference}"
            ))));
        }
        Err(err) => return Ok(Err(err)),
    };
    let id = target.entry.session_id.clone();
    match target.entry.kind {
        SessionKind::Member => {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {id} is mission-scoped; only direct chats can be archived"
            ))));
        }
        SessionKind::Shell => {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {id} is a terminal; terminals close rather than archive"
            ))));
        }
        SessionKind::Chat => {}
    }
    match super::session_archive_direct_with_missions(state, &id, with_missions) {
        Ok(archived_missions) => Ok(Ok(ScopedSessionArchiveOutput {
            session_id: id,
            archived_mission_ids: with_missions.then_some(archived_missions),
        })),
        Err(err) => Ok(Err(SessionOpError::Refused(err.to_string()))),
    }
}

pub fn session_unarchive_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
) -> Result<std::result::Result<ScopedSessionIdOutput, SessionOpError>> {
    if matches!(caller, SessionCaller::Mission { .. }) {
        return Ok(Err(SessionOpError::Refused(
            "unarchiving sessions is not allowed inside a mission; ask the person or an external operator"
                .into(),
        )));
    }
    if let Err(err) = validate_session_reference(reference) {
        return Ok(Err(err));
    }

    let archived_chats: Vec<String> = {
        let conn = state.db.get()?;
        repo::session::list_archived_direct(&conn)?
            .into_iter()
            .filter(|row| {
                !row.row
                    .agent_runtime
                    .as_deref()
                    .and_then(Runtime::parse)
                    .is_some_and(Runtime::is_shell)
            })
            .map(|row| row.row.id)
            .collect()
    };

    let resolved_id = if let Some(exact) = archived_chats.iter().find(|id| id.as_str() == reference)
    {
        exact.clone()
    } else {
        let matches: Vec<&str> = archived_chats
            .iter()
            .map(String::as_str)
            .filter(|id| id.starts_with(reference))
            .collect();
        match matches.as_slice() {
            [single] => (*single).to_owned(),
            many if many.len() > 1 => {
                return Ok(Err(SessionOpError::Usage(format!(
                    "ambiguous session id prefix {reference:?}: {}",
                    many.join(", ")
                ))));
            }
            _ => {
                // No archived direct chat matched: provide a clear refusal if the reference
                // identifies an unarchived chat, mission member, or terminal.
                let scope = match load_permitted_scope(state, &caller)? {
                    Ok(scope) => scope,
                    Err(err) => return Ok(Err(err)),
                };
                match resolve_permitted_in_scope(&scope, reference) {
                    Ok(Some(active)) => {
                        return Ok(Err(SessionOpError::Refused(match active.entry.kind {
                            SessionKind::Chat => format!(
                                "session {} is not archived",
                                active.entry.session_id
                            ),
                            SessionKind::Member => format!(
                                "session {} is a mission member; only archived direct chats can be unarchived",
                                active.entry.session_id
                            ),
                            SessionKind::Shell => format!(
                                "session {} is a terminal; terminals cannot be unarchived",
                                active.entry.session_id
                            ),
                        })));
                    }
                    Ok(None) => {
                        let conn = state.db.get()?;
                        if let Some(archived) = find_archived_exact_for_operator(&conn, reference)?
                        {
                            if archived.row.mission_id.is_some() || archived.row.slot_id.is_some() {
                                return Ok(Err(SessionOpError::Refused(format!(
                                    "session {reference} is a mission member; only archived direct chats can be unarchived"
                                ))));
                            }
                            return Ok(Err(SessionOpError::Refused(format!(
                                "session {reference} is a terminal; terminals cannot be unarchived"
                            ))));
                        }
                        return Ok(Err(SessionOpError::Usage(format!(
                            "archived session not found: {reference}"
                        ))));
                    }
                    Err(err) => return Ok(Err(err)),
                }
            }
        }
    };

    if let Err(err) = super::session_unarchive(state, &resolved_id, false) {
        return Ok(Err(SessionOpError::Refused(err.to_string())));
    }
    Ok(Ok(ScopedSessionIdOutput {
        session_id: resolved_id,
    }))
}

fn resolve_unarchived_direct_chat(
    state: &AppCore,
    caller: &SessionCaller,
    reference: &str,
    verb_gerund: &str,
    verb_past: &str,
) -> Result<std::result::Result<String, SessionOpError>> {
    if matches!(caller, SessionCaller::Mission { .. }) {
        return Ok(Err(SessionOpError::Refused(format!(
            "{verb_gerund} sessions is not allowed inside a mission; ask the person or an external operator"
        ))));
    }
    if let Err(err) = validate_session_reference(reference) {
        return Ok(Err(err));
    }
    let scope = match load_permitted_scope(state, caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };
    let target = match resolve_permitted_in_scope(&scope, reference) {
        Ok(Some(target)) => target,
        Ok(None) => {
            let conn = state.db.get()?;
            if find_archived_exact_for_operator(&conn, reference)?.is_some() {
                return Ok(Err(SessionOpError::Refused(format!(
                    "session {reference} is archived; only unarchived direct chats can be {verb_past}"
                ))));
            }
            return Ok(Err(SessionOpError::Usage(format!(
                "session not found: {reference}"
            ))));
        }
        Err(err) => return Ok(Err(err)),
    };
    let id = target.entry.session_id.clone();
    match target.entry.kind {
        SessionKind::Chat => {}
        SessionKind::Member => {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {id} is a mission member; only direct chats can be {verb_past}"
            ))));
        }
        SessionKind::Shell => {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {id} is a terminal; only direct chats can be {verb_past}"
            ))));
        }
    }
    // Recheck persisted row state so concurrent archive/kind changes cannot bypass the guard.
    let conn = state.db.get()?;
    let Some(row) = repo::session::get_row_tolerant(&conn, &id)? else {
        return Ok(Err(SessionOpError::Usage(format!(
            "session not found: {id}"
        ))));
    };
    if row.mission_id.is_some() || row.slot_id.is_some() {
        return Ok(Err(SessionOpError::Refused(format!(
            "session {id} is a mission member; only direct chats can be {verb_past}"
        ))));
    }
    if row
        .agent_runtime
        .as_deref()
        .and_then(Runtime::parse)
        .is_some_and(Runtime::is_shell)
    {
        return Ok(Err(SessionOpError::Refused(format!(
            "session {id} is a terminal; only direct chats can be {verb_past}"
        ))));
    }
    if row.archived_at.is_some() {
        return Ok(Err(SessionOpError::Refused(format!(
            "session {id} is archived; only unarchived direct chats can be {verb_past}"
        ))));
    }
    Ok(Ok(id))
}

pub fn session_rename_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
    title: String,
) -> Result<std::result::Result<ScopedSessionRenameOutput, SessionOpError>> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Ok(Err(SessionOpError::Usage(
            "runner session rename: title must not be blank".into(),
        )));
    }
    let id = match resolve_unarchived_direct_chat(state, &caller, reference, "renaming", "renamed")?
    {
        Ok(id) => id,
        Err(err) => return Ok(Err(err)),
    };
    if let Err(err) = super::session_rename(state, &id, Some(trimmed.to_owned())) {
        return Ok(Err(SessionOpError::Refused(err.to_string())));
    }
    Ok(Ok(ScopedSessionRenameOutput {
        session_id: id,
        title: trimmed.to_owned(),
    }))
}

pub fn session_pin_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
    pinned: bool,
) -> Result<std::result::Result<ScopedSessionPinOutput, SessionOpError>> {
    let (gerund, past) = if pinned {
        ("pinning", "pinned")
    } else {
        ("unpinning", "unpinned")
    };
    let id = match resolve_unarchived_direct_chat(state, &caller, reference, gerund, past)? {
        Ok(id) => id,
        Err(err) => return Ok(Err(err)),
    };
    if let Err(err) = super::session_pin(state, &id, pinned) {
        return Ok(Err(SessionOpError::Refused(err.to_string())));
    }
    Ok(Ok(ScopedSessionPinOutput {
        session_id: id,
        pinned,
    }))
}

pub fn session_fork_scoped(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
    title: Option<String>,
) -> Result<std::result::Result<ScopedSessionForkOutput, SessionOpError>> {
    session_fork_scoped_with_hook(state, caller, reference, title, |_| {})
}

fn session_fork_scoped_with_hook(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
    title: Option<String>,
    before_tab_placement: impl FnOnce(&str),
) -> Result<std::result::Result<ScopedSessionForkOutput, SessionOpError>> {
    let normalized_title = match title {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(Err(SessionOpError::Usage(
                    "runner session fork: --title must not be blank".into(),
                )));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    let id = match resolve_unarchived_direct_chat(state, &caller, reference, "forking", "forked")? {
        Ok(id) => id,
        Err(err) => return Ok(Err(err)),
    };
    {
        let conn = state.db.get()?;
        let Some(row) = repo::session::get_row_tolerant(&conn, &id)? else {
            return Ok(Err(SessionOpError::Usage(format!(
                "session not found: {id}"
            ))));
        };
        if row.unsupported_launch_definition_version.is_some() {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {id} uses a newer launch definition version and cannot be forked"
            ))));
        }
        let runtime = row.agent_runtime.as_deref().unwrap_or_default();
        let native_fork = crate::runtimes::for_key(runtime)
            .catalog()
            .is_some_and(|catalog| catalog.native_fork);
        if !native_fork {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {id} runtime `{runtime}` does not support forking"
            ))));
        }
        if row.agent_session_key.is_none() {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {id} is not forkable yet (no captured conversation key)"
            ))));
        }
    }
    let spawned = match super::session_fork(state, &id, normalized_title, None, None) {
        Ok(spawned) => spawned,
        Err(err) => return Ok(Err(SessionOpError::Refused(err.to_string()))),
    };
    let placement = ensure_single_pane_tab_for_direct_session_with_hook(
        state,
        &spawned.id,
        before_tab_placement,
    )?;
    Ok(Ok(ScopedSessionForkOutput {
        session_id: spawned.id,
        tab_id: placement.tab_id,
        pane_id: placement.pane_id,
    }))
}

pub fn mission_link_scoped(
    state: &AppCore,
    caller: SessionCaller,
    mission_id: &str,
    chat_ref: Option<&str>,
    no_report: bool,
) -> Result<std::result::Result<Mission, SessionOpError>> {
    let caller_session_id = match &caller {
        SessionCaller::Mission { .. } => {
            return Ok(Err(SessionOpError::Refused(
                "linking missions is not allowed inside a mission; ask the person or an external operator"
                    .into(),
            )));
        }
        SessionCaller::Operator { session_id } => session_id.clone(),
    };

    let resolved_chat_id = match chat_ref {
        Some(raw_ref) => {
            if let Err(err) = validate_session_reference(raw_ref) {
                return Ok(Err(err));
            }
            let scope = match load_permitted_scope(state, &caller)? {
                Ok(scope) => scope,
                Err(err) => return Ok(Err(err)),
            };
            match resolve_permitted_in_scope(&scope, raw_ref) {
                Ok(Some(found)) => found.entry.session_id.clone(),
                Ok(None) => {
                    let conn = state.db.get()?;
                    if repo::session::exists(&conn, raw_ref)? {
                        raw_ref.to_owned()
                    } else {
                        return Ok(Err(SessionOpError::Usage(format!(
                            "session not found: {raw_ref}"
                        ))));
                    }
                }
                Err(err) => return Ok(Err(err)),
            }
        }
        None => {
            let Some(sid) = caller_session_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
            else {
                return Ok(Err(SessionOpError::Usage(
                    "runner mission link without --chat is for a Runner chat; outside one, pass --chat <session>"
                        .into(),
                )));
            };
            if let Err(err) = validate_session_reference(sid) {
                return Ok(Err(err));
            }
            // Implicit RUNNER_SESSION_ID is matched strictly as an exact ID, never as a prefix.
            let conn = state.db.get()?;
            if !repo::session::exists(&conn, sid)? {
                return Ok(Err(SessionOpError::Usage(format!(
                    "session not found: {sid}"
                ))));
            }
            sid.to_owned()
        }
    };

    match crate::ops::mission::link::mission_link(
        state,
        MissionLinkInput {
            mission_id: mission_id.to_owned(),
            session_id: resolved_chat_id,
            no_report,
            caller_session_id,
        },
    ) {
        Ok(mission) => Ok(Ok(mission)),
        Err(err) => Ok(Err(SessionOpError::Refused(err.to_string()))),
    }
}

pub fn session_resolve_live(
    state: &AppCore,
    caller: SessionCaller,
    reference: &str,
) -> Result<std::result::Result<SessionTarget, SessionOpError>> {
    if let Err(err) = validate_session_reference(reference) {
        return Ok(Err(err));
    }
    let scope = match load_permitted_scope(state, &caller)? {
        Ok(scope) => scope,
        Err(err) => return Ok(Err(err)),
    };

    let live: Vec<&PermittedSession> = scope.sessions.iter().filter(|s| s.is_live).collect();

    if let Some(exact) = live.iter().find(|s| s.entry.session_id == reference) {
        return Ok(target_from_session(exact));
    }

    let prefix_matches: Vec<&PermittedSession> = live
        .iter()
        .copied()
        .filter(|s| s.entry.session_id.starts_with(reference))
        .collect();
    match prefix_matches.as_slice() {
        [single] => return Ok(target_from_session(single)),
        [] => {}
        many => {
            let ids = many
                .iter()
                .map(|s| s.entry.session_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Ok(Err(SessionOpError::Usage(format!(
                "ambiguous session id prefix {reference:?}: {ids}"
            ))));
        }
    }

    // No live match: inspect non-live sessions strictly within the caller's permitted scope.
    let non_live: Vec<&PermittedSession> = scope.sessions.iter().filter(|s| !s.is_live).collect();
    if let Some(exact) = non_live.iter().find(|s| s.entry.session_id == reference) {
        return Ok(Err(non_live_error(exact)));
    }
    let non_live_prefix: Vec<&PermittedSession> = non_live
        .iter()
        .copied()
        .filter(|s| s.entry.session_id.starts_with(reference))
        .collect();
    if let [single] = non_live_prefix.as_slice() {
        return Ok(Err(non_live_error(single)));
    }

    if !scope.is_mission_caller {
        let conn = state.db.get()?;
        if let Some(row) = repo::session::get_row(&conn, reference)? {
            let archived_mission = match row.mission_id.as_deref() {
                Some(mid) => repo::mission::get(&conn, mid)?
                    .is_some_and(|mission| mission.archived_at.is_some()),
                None => false,
            };
            if row.archived_at.is_some() || archived_mission {
                return Ok(Err(SessionOpError::Usage(format!(
                    "session {reference} is archived"
                ))));
            }
        }
    }

    Ok(Err(SessionOpError::Usage(format!(
        "session not found: {reference}"
    ))))
}

pub fn session_capture(
    state: &AppCore,
    args: SessionCaptureArgs,
) -> Result<std::result::Result<SessionCaptureOutput, SessionOpError>> {
    session_capture_inner(state, args, CAPTURE_MAX_BYTES, wire::MAX_FRAME, || {})
}

fn session_capture_inner(
    state: &AppCore,
    args: SessionCaptureArgs,
    max_bytes: usize,
    max_frame: usize,
    after_read_hook: impl FnOnce(),
) -> Result<std::result::Result<SessionCaptureOutput, SessionOpError>> {
    if let Err(err) = validate_session_reference(&args.session_id) {
        return Ok(Err(err));
    }
    if args.lines == Some(0) {
        return Ok(Err(SessionOpError::Usage(
            "--lines must be greater than zero".into(),
        )));
    }

    if let Err(err) = verify_target(
        state,
        &args.caller,
        &args.session_id,
        args.started_at,
        TargetAccess::CapturePreRead,
    )? {
        return Ok(Err(err));
    }

    let model = match state.sessions.terminal_model(&args.session_id) {
        Ok(model) => model,
        Err(_) => {
            return Ok(Err(SessionOpError::Refused(format!(
                "terminal model is unavailable for session {}",
                args.session_id
            ))));
        }
    };

    let capture_opts = CaptureOptions {
        history: args.history,
        lines: args.lines,
        format: match args.format {
            SessionCaptureFormat::Plain => CaptureFormat::Plain,
            SessionCaptureFormat::Vt => CaptureFormat::Vt,
            SessionCaptureFormat::Html => CaptureFormat::Html,
        },
        trim: args.trim,
        unwrap: args.unwrap,
        max_bytes,
    };

    let captured = match model.capture(capture_opts) {
        Ok(captured) => captured,
        Err(CaptureError::InvalidLines) => {
            return Ok(Err(SessionOpError::Usage(
                "--lines must be greater than zero".into(),
            )));
        }
        Err(CaptureError::Stopped) => {
            return Ok(Err(SessionOpError::Refused(format!(
                "session {} is no longer live",
                args.session_id
            ))));
        }
        Err(err) => return Ok(Err(SessionOpError::Refused(err.to_string()))),
    };

    after_read_hook();

    // `terminal_model` retains the same actor across ordinary stop and resume,
    // so recheck scope, liveness and persisted `started_at` after the read.
    if let Err(err) = verify_target(
        state,
        &args.caller,
        &args.session_id,
        args.started_at,
        TargetAccess::CapturePostRead,
    )? {
        return Ok(Err(err));
    }

    let output = SessionCaptureOutput {
        session_id: args.session_id,
        screen: match captured.screen {
            CaptureScreen::Primary => SessionCaptureScreen::Primary,
            CaptureScreen::Alternate => SessionCaptureScreen::Alternate,
        },
        cols: captured.cols,
        rows: captured.rows,
        history_rows: captured.history_rows,
        format: args.format,
        content: captured.content,
    };

    if let Err(err) = check_capture_wire_size(&output, max_frame) {
        return Ok(Err(err));
    }

    Ok(Ok(output))
}

pub fn session_send(
    state: &AppCore,
    args: SessionSendArgs,
) -> Result<std::result::Result<SessionWriteOutput, SessionOpError>> {
    session_send_with_hooks(state, args, || {}, || {})
}

#[cfg(test)]
fn session_send_inner(
    state: &AppCore,
    args: SessionSendArgs,
    before_admission: impl FnOnce(),
) -> Result<std::result::Result<SessionWriteOutput, SessionOpError>> {
    session_send_with_hooks(state, args, before_admission, || {})
}

fn session_send_with_hooks(
    state: &AppCore,
    args: SessionSendArgs,
    before_admission: impl FnOnce(),
    before_final_push: impl FnOnce(),
) -> Result<std::result::Result<SessionWriteOutput, SessionOpError>> {
    if let Err(err) = validate_session_reference(&args.session_id) {
        return Ok(Err(err));
    }
    let kind = match args.payload {
        SessionSendPayload::Text(text) => {
            if let Err(err) = validate_text_input(&text) {
                return Ok(Err(SessionOpError::Usage(err)));
            }
            CliWriteKind::Text(text)
        }
        SessionSendPayload::Raw(raw) => {
            if let Err(err) = validate_raw_input(&raw.0) {
                return Ok(Err(SessionOpError::Usage(err)));
            }
            CliWriteKind::Raw(raw.0)
        }
    };
    let rev_snap = state.sessions.write_admission_snapshot(&args.session_id);
    if let Err(err) = verify_target(
        state,
        &args.caller,
        &args.session_id,
        args.started_at,
        TargetAccess::Write,
    )? {
        return Ok(Err(err));
    }
    let revisions = WriteAdmissionRevisions {
        layout_rev: matches!(args.caller, SessionCaller::Mission { .. })
            .then_some(rev_snap.layout_rev),
        expected_controller_rev: rev_snap.controller_rev,
    };
    let events = state.session_events();
    Ok(state.sessions.cli_write_checked_with_hooks(
        &args.session_id,
        args.started_at,
        revisions,
        kind,
        &events,
        before_admission,
        before_final_push,
    ))
}

pub fn session_send_key(
    state: &AppCore,
    args: SessionSendKeyArgs,
) -> Result<std::result::Result<SessionWriteOutput, SessionOpError>> {
    session_send_key_with_hooks(state, args, || {}, || {})
}

#[cfg(test)]
fn session_send_key_inner(
    state: &AppCore,
    args: SessionSendKeyArgs,
    before_admission: impl FnOnce(),
) -> Result<std::result::Result<SessionWriteOutput, SessionOpError>> {
    session_send_key_with_hooks(state, args, before_admission, || {})
}

fn session_send_key_with_hooks(
    state: &AppCore,
    args: SessionSendKeyArgs,
    before_admission: impl FnOnce(),
    before_final_push: impl FnOnce(),
) -> Result<std::result::Result<SessionWriteOutput, SessionOpError>> {
    if let Err(err) = validate_session_reference(&args.session_id) {
        return Ok(Err(err));
    }
    let parsed = match parse_key_chord(&args.key) {
        Ok(parsed) => parsed,
        Err(err) => return Ok(Err(SessionOpError::Usage(err))),
    };
    let rev_snap = state.sessions.write_admission_snapshot(&args.session_id);
    if let Err(err) = verify_target(
        state,
        &args.caller,
        &args.session_id,
        args.started_at,
        TargetAccess::Write,
    )? {
        return Ok(Err(err));
    }
    let revisions = WriteAdmissionRevisions {
        layout_rev: matches!(args.caller, SessionCaller::Mission { .. })
            .then_some(rev_snap.layout_rev),
        expected_controller_rev: rev_snap.controller_rev,
    };
    let events = state.session_events();
    Ok(state.sessions.cli_write_checked_with_hooks(
        &args.session_id,
        args.started_at,
        revisions,
        CliWriteKind::Key(parsed),
        &events,
        before_admission,
        before_final_push,
    ))
}

/// Strictly read-only target verification shared by capture and checked writes.
/// Checks caller scope, liveness, and persisted `started_at` without scanning
/// unrelated sessions or touching `roster.json` on disk for direct chats.
fn verify_target(
    state: &AppCore,
    caller: &SessionCaller,
    session_id: &str,
    expected_started_at: Timestamp,
    access: TargetAccess,
) -> Result<std::result::Result<(), SessionOpError>> {
    let post_read = access == TargetAccess::CapturePostRead;
    // Snapshot target liveness before checking out SQLite to keep lock order.
    let is_live = state.sessions.session_live(session_id);

    let conn = state.db.get()?;
    let target_row = repo::session::get_row(&conn, session_id)?;

    let stale_err = || {
        SessionOpError::Refused(format!(
            "session {session_id} stopped or restarted during capture"
        ))
    };

    match caller {
        SessionCaller::Operator { .. } => {
            let Some(row) = target_row.filter(|row| row.archived_at.is_none()) else {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Usage(format!("session not found: {session_id}"))
                }));
            };
            let eligible = match (row.mission_id.as_deref(), row.slot_id.as_deref()) {
                (None, None) => true,
                (None, Some(_)) => false,
                (Some(mid), Some(slot_id)) => {
                    match repo::mission::get(&conn, mid)?
                        .filter(|mission| mission.archived_at.is_none())
                    {
                        Some(mission) => {
                            read_persisted_roster_readonly(&state.app_data_dir, &mission)
                                .is_some_and(|roster| {
                                    roster.slots.iter().any(|slot| slot.id == slot_id)
                                })
                        }
                        None => false,
                    }
                }
                (Some(_), None) => false,
            };
            if !eligible {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Usage(format!("session not found: {session_id}"))
                }));
            }
            if !is_live {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Refused(format!("session {session_id} is no longer live"))
                }));
            }
            if row.started_at != Some(expected_started_at) {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Refused(format!(
                        "session {session_id} was restarted since target resolution"
                    ))
                }));
            }
            Ok(Ok(()))
        }
        SessionCaller::Mission {
            mission_id,
            handle,
            session_id: caller_session_id,
        } => {
            let (mission, roster) = match verify_mission_caller(
                &conn,
                &state.app_data_dir,
                mission_id,
                handle,
                caller_session_id.as_deref(),
            )? {
                Ok(verified) => verified,
                Err(err) => return Ok(Err(err)),
            };

            let Some(row) = target_row.filter(|row| row.archived_at.is_none()) else {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Usage(format!("session not found: {session_id}"))
                }));
            };

            let is_own_member = row.mission_id.as_deref() == Some(mission.id.as_str())
                && row
                    .slot_id
                    .as_deref()
                    .is_some_and(|slot_id| roster.slots.iter().any(|slot| slot.id == slot_id));
            if is_own_member && access == TargetAccess::Write {
                return Ok(Err(SessionOpError::Refused(
                    "mission members cannot write to another member's terminal; use `runner msg post` instead"
                        .into(),
                )));
            }

            let in_scope = if is_own_member {
                true
            } else if row.mission_id.is_none()
                && row.slot_id.is_none()
                && row
                    .agent_runtime
                    .as_deref()
                    .and_then(Runtime::parse)
                    .is_some_and(Runtime::is_shell)
            {
                let all_missions = repo::mission::list(&conn, None)?;
                let nodes = repo::node::list(&conn)?;
                let layout_index = build_node_layout_index(&nodes, &all_missions);
                let owner = verified_drawer_owner(
                    &row.id,
                    row.project_id.as_deref(),
                    &layout_index,
                    &all_missions,
                );
                owner.as_deref() == Some(mission.id.as_str())
            } else {
                false
            };

            if !in_scope {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Usage(format!("session not found: {session_id}"))
                }));
            }
            if !is_live {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Refused(format!("session {session_id} is no longer live"))
                }));
            }
            if row.started_at != Some(expected_started_at) {
                return Ok(Err(if post_read {
                    stale_err()
                } else {
                    SessionOpError::Refused(format!(
                        "session {session_id} was restarted since target resolution"
                    ))
                }));
            }
            Ok(Ok(()))
        }
    }
}

fn load_permitted_scope(
    state: &AppCore,
    caller: &SessionCaller,
) -> Result<std::result::Result<PermittedScope, SessionOpError>> {
    // Snapshot live process IDs and live statuses before checking out SQLite to keep lock order.
    let live_ids: HashSet<String> = state.sessions.live_session_ids().into_iter().collect();
    let live_statuses = state.sessions.status_snapshot();

    let (
        projects,
        missions,
        saved_tab_ids,
        tab_locations,
        pending_direct,
        pending_members,
        is_mission_caller,
    ) = {
        let conn = state.db.get()?;
        let all_missions = repo::mission::list(&conn, None)?;
        let all_projects = repo::project::list(&conn)?;
        let role_handles: HashMap<String, String> = repo::role::list(&conn)?
            .into_iter()
            .map(|role| (role.id, role.handle))
            .collect();
        let nodes = repo::node::list(&conn)?;
        let layout_index = build_node_layout_index(&nodes, &all_missions);

        match caller {
            SessionCaller::Operator { .. } => {
                let direct_rows = repo::session::list_recent_direct(&conn)?;
                let mut pending_direct = Vec::with_capacity(direct_rows.len());
                for row in direct_rows {
                    let runtime = row.row.agent_runtime.clone().unwrap_or_default();
                    let is_shell = Runtime::parse(&runtime).is_some_and(Runtime::is_shell);
                    let kind = if is_shell {
                        SessionKind::Shell
                    } else {
                        SessionKind::Chat
                    };
                    let drawer_mission = if is_shell {
                        verified_drawer_owner(
                            &row.row.id,
                            row.row.project_id.as_deref(),
                            &layout_index,
                            &all_missions,
                        )
                    } else {
                        None
                    };
                    let locs = layout_index.tab_locations.get(&row.row.id);
                    let (tab_id, pane_id) = locs
                        .and_then(|v| v.first())
                        .map(|(t, p)| (Some(t.clone()), Some(p.clone())))
                        .unwrap_or((None, None));
                    let tab_ids = distinct_tab_ids(locs);
                    let is_live = live_ids.contains(&row.row.id);
                    pending_direct.push(PendingDirect {
                        row,
                        runtime,
                        kind,
                        tab_id,
                        pane_id,
                        tab_ids,
                        mission_id: drawer_mission,
                        is_live,
                    });
                }

                let mut pending_members = Vec::new();
                for mission in &all_missions {
                    if let Some(roster) =
                        read_persisted_roster_readonly(&state.app_data_dir, mission)
                    {
                        collect_mission_members(
                            &conn,
                            mission,
                            &roster,
                            &role_handles,
                            &live_ids,
                            &layout_index.tab_locations,
                            &mut pending_members,
                        )?;
                    }
                }

                (
                    all_projects,
                    all_missions,
                    layout_index.saved_tab_ids,
                    layout_index.tab_locations,
                    pending_direct,
                    pending_members,
                    false,
                )
            }
            SessionCaller::Mission {
                mission_id,
                handle,
                session_id,
            } => {
                let (mission, roster) = match verify_mission_caller(
                    &conn,
                    &state.app_data_dir,
                    mission_id,
                    handle,
                    session_id.as_deref(),
                )? {
                    Ok(verified) => verified,
                    Err(err) => return Ok(Err(err)),
                };

                let mut pending_members = Vec::new();
                collect_mission_members(
                    &conn,
                    &mission,
                    &roster,
                    &role_handles,
                    &live_ids,
                    &layout_index.tab_locations,
                    &mut pending_members,
                )?;

                let direct_rows = repo::session::list_recent_direct(&conn)?;
                let mut pending_direct = Vec::new();
                for row in direct_rows {
                    let runtime = row.row.agent_runtime.clone().unwrap_or_default();
                    let is_shell = Runtime::parse(&runtime).is_some_and(Runtime::is_shell);
                    if !is_shell {
                        continue;
                    }
                    let owner = verified_drawer_owner(
                        &row.row.id,
                        row.row.project_id.as_deref(),
                        &layout_index,
                        &all_missions,
                    );
                    if owner.as_deref() != Some(mission.id.as_str()) {
                        continue;
                    }
                    let is_live = live_ids.contains(&row.row.id);
                    pending_direct.push(PendingDirect {
                        row,
                        runtime,
                        kind: SessionKind::Shell,
                        tab_id: None,
                        pane_id: None,
                        tab_ids: Vec::new(),
                        mission_id: Some(mission.id.clone()),
                        is_live,
                    });
                }

                let permitted_projects = match mission.project_id.as_deref() {
                    Some(pid) => all_projects
                        .into_iter()
                        .filter(|project| project.id == pid)
                        .collect(),
                    None => Vec::new(),
                };

                (
                    permitted_projects,
                    vec![mission],
                    HashSet::new(),
                    HashMap::new(),
                    pending_direct,
                    pending_members,
                    true,
                )
            }
        }
    };

    // DB connection is dropped; read live titles from terminal models without holding DB locks.
    let mut seen = HashSet::new();
    let mut sessions = Vec::with_capacity(pending_direct.len() + pending_members.len());

    for item in pending_direct {
        if !seen.insert(item.row.row.id.clone()) {
            continue;
        }
        let live_title = item
            .is_live
            .then(|| live_terminal_title(state, &item.row.row.id))
            .flatten();
        let title = session_title::preferred_title(
            item.row.row.title.as_deref(),
            live_title.as_deref(),
            item.row.row.live_title.as_deref(),
            &item.runtime,
            item.row.row.cwd.as_deref(),
        )
        .or_else(|| Some(repo::session::direct_title(&item.row)));
        let started_at = item.row.row.started_at;
        let activity = (item.is_live && item.kind != SessionKind::Shell).then(|| {
            live_statuses
                .get(&item.row.row.id)
                .map(|status| status.observation.activity)
                .unwrap_or_default()
        });
        let role_handle = (item.kind != SessionKind::Shell)
            .then_some(item.row.role_handle)
            .flatten();
        let pinned = item.row.row.pinned_at.is_some();
        sessions.push(PermittedSession {
            entry: ScopedSessionEntry {
                session_id: item.row.row.id,
                status: item.row.row.status,
                activity,
                kind: item.kind,
                title,
                runtime: item.runtime,
                role_handle,
                cwd: item.row.row.cwd,
                project_id: item.row.row.project_id,
                tab_id: item.tab_id,
                pane_id: item.pane_id,
                mission_id: item.mission_id,
                handle: None,
                pinned,
            },
            started_at,
            is_live: item.is_live,
            tab_ids: item.tab_ids,
        });
    }

    for item in pending_members {
        if !seen.insert(item.row.id.clone()) {
            continue;
        }
        let live_title = item
            .is_live
            .then(|| live_terminal_title(state, &item.row.id))
            .flatten();
        let title = session_title::preferred_title(
            item.row.title.as_deref(),
            live_title.as_deref(),
            item.row.live_title.as_deref(),
            &item.runtime,
            item.row.cwd.as_deref(),
        );
        let started_at = item.row.started_at;
        let activity = item.is_live.then(|| {
            live_statuses
                .get(&item.row.id)
                .map(|status| status.observation.activity)
                .unwrap_or_default()
        });
        sessions.push(PermittedSession {
            entry: ScopedSessionEntry {
                session_id: item.row.id,
                status: item.row.status,
                activity,
                kind: SessionKind::Member,
                title,
                runtime: item.runtime,
                role_handle: item.role_handle,
                cwd: item.row.cwd,
                project_id: item.project_id,
                tab_id: item.tab_id,
                pane_id: item.pane_id,
                mission_id: Some(item.mission_id),
                handle: Some(item.handle),
                pinned: false,
            },
            started_at,
            is_live: item.is_live,
            tab_ids: item.tab_ids,
        });
    }

    Ok(Ok(PermittedScope {
        sessions,
        projects,
        missions,
        saved_tab_ids,
        tab_locations,
        is_mission_caller,
    }))
}

fn build_node_layout_index(
    nodes: &[runner_core::protocol::node::NodeRow],
    unarchived_missions: &[Mission],
) -> NodeLayoutIndex {
    let unarchived_mission_ids: HashSet<&str> = unarchived_missions
        .iter()
        .map(|mission| mission.id.as_str())
        .collect();
    let mut saved_tab_ids = HashSet::new();
    let mut tab_locations: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut tab_session_ids = HashSet::new();
    let mut drawer_owners: HashMap<String, HashSet<String>> = HashMap::new();

    for node in nodes {
        match node.node_type {
            NodeType::Tab => {
                saved_tab_ids.insert(node.id.clone());
                for sid in repo::node::session_ids(node) {
                    tab_session_ids.insert(sid);
                }
                if let Ok(layout) = PaneLayout::from_node_row(node) {
                    for leaf in layout.root.leaves() {
                        if let Some(sid) = leaf.session_id.as_deref() {
                            tab_session_ids.insert(sid.to_owned());
                            let locs = tab_locations.entry(sid.to_owned()).or_default();
                            if !locs
                                .iter()
                                .any(|(tid, pid)| tid == &node.id && pid == &leaf.id)
                            {
                                locs.push((node.id.clone(), leaf.id.clone()));
                            }
                        }
                    }
                }
            }
            NodeType::Mission => {
                let Some(mid) = node.ref_id.as_deref() else {
                    continue;
                };
                if !unarchived_mission_ids.contains(mid) {
                    continue;
                }
                if let Ok(layout) = MissionLayout::from_node_row(node) {
                    for shell_id in layout.drawer.shells() {
                        drawer_owners
                            .entry(shell_id.clone())
                            .or_default()
                            .insert(mid.to_owned());
                    }
                }
            }
            NodeType::Project => {}
        }
    }

    // Fail closed when a shell appears in more than one mission's layout.
    let drawer_owner_by_shell = drawer_owners
        .into_iter()
        .filter_map(|(shell_id, owners)| {
            if owners.len() == 1 {
                owners.into_iter().next().map(|owner| (shell_id, owner))
            } else {
                None
            }
        })
        .collect();

    NodeLayoutIndex {
        saved_tab_ids,
        tab_locations,
        tab_session_ids,
        drawer_owner_by_shell,
    }
}

/// Derive a direct shell's mission drawer owner, failing closed when the shell
/// is also referenced by a saved tab layout or its current project membership
/// disagrees with the claiming mission's project.
fn verified_drawer_owner(
    shell_id: &str,
    shell_project_id: Option<&str>,
    layout_index: &NodeLayoutIndex,
    unarchived_missions: &[Mission],
) -> Option<String> {
    if layout_index.tab_session_ids.contains(shell_id)
        || layout_index
            .tab_locations
            .get(shell_id)
            .is_some_and(|locs| !locs.is_empty())
    {
        return None;
    }
    let owner_id = layout_index.drawer_owner_by_shell.get(shell_id)?;
    let owner_mission = unarchived_missions
        .iter()
        .find(|mission| mission.id == *owner_id)?;
    if owner_mission.project_id.as_deref() != shell_project_id {
        return None;
    }
    Some(owner_id.clone())
}

/// Strictly read-only `roster.json` loader. Never repairs or writes a sidecar
/// when the file is missing or malformed.
fn read_persisted_roster_readonly(app_data_dir: &Path, mission: &Mission) -> Option<MissionRoster> {
    let dir = event_log::mission_dir(app_data_dir, mission.crew_id.as_deref(), &mission.id);
    let bytes = std::fs::read(dir.join("roster.json")).ok()?;
    serde_json::from_slice::<MissionRoster>(&bytes).ok()
}

fn verify_mission_caller(
    conn: &rusqlite::Connection,
    app_data_dir: &Path,
    mission_id: &str,
    handle: &str,
    caller_session_id: Option<&str>,
) -> Result<std::result::Result<(Mission, MissionRoster), SessionOpError>> {
    if mission_id.trim().is_empty() || handle.trim().is_empty() {
        return Ok(Err(SessionOpError::Refused(
            "incomplete mission caller context".into(),
        )));
    }
    if let Some(sid) = caller_session_id {
        if sid.trim().is_empty() {
            return Ok(Err(SessionOpError::Refused(
                "incomplete mission caller context".into(),
            )));
        }
    }
    let Some(mission) =
        repo::mission::get(conn, mission_id)?.filter(|mission| mission.archived_at.is_none())
    else {
        return Ok(Err(SessionOpError::Refused(
            "caller mission is not active".into(),
        )));
    };
    let Some(roster) = read_persisted_roster_readonly(app_data_dir, &mission) else {
        return Ok(Err(SessionOpError::Refused(
            "caller mission roster is unavailable".into(),
        )));
    };
    let Some(caller_slot) = roster.slots.iter().find(|slot| slot.handle == handle) else {
        return Ok(Err(SessionOpError::Refused(
            "caller is not an active member of this mission".into(),
        )));
    };
    if let Some(sid) = caller_session_id {
        let valid_session = repo::session::get_row(conn, sid)?.is_some_and(|row| {
            row.archived_at.is_none()
                && row.mission_id.as_deref() == Some(mission.id.as_str())
                && row.slot_id.as_deref() == Some(caller_slot.id.as_str())
        });
        if !valid_session {
            return Ok(Err(SessionOpError::Refused(
                "caller session does not belong to this mission".into(),
            )));
        }
    }
    Ok(Ok((mission, roster)))
}

fn collect_mission_members(
    conn: &rusqlite::Connection,
    mission: &Mission,
    roster: &MissionRoster,
    role_handles: &HashMap<String, String>,
    live_ids: &HashSet<String>,
    tab_locations: &HashMap<String, Vec<(String, String)>>,
    out: &mut Vec<PendingMember>,
) -> Result<()> {
    let slot_info: HashMap<&str, (usize, &str, &str)> = roster
        .slots
        .iter()
        .enumerate()
        .map(|(idx, slot)| {
            (
                slot.id.as_str(),
                (idx, slot.handle.as_str(), slot.role_id.as_str()),
            )
        })
        .collect();

    let mut matched: Vec<(usize, PendingMember)> = Vec::new();
    for row in repo::session::roster_rows_for_mission(conn, &mission.id)? {
        if row.archived_at.is_some() {
            continue;
        }
        let Some(slot_id) = row.slot_id.as_deref() else {
            continue;
        };
        let Some(&(order, handle, slot_role_id)) = slot_info.get(slot_id) else {
            continue;
        };
        let role_handle = row
            .role_id
            .as_deref()
            .and_then(|rid| role_handles.get(rid))
            .or_else(|| role_handles.get(slot_role_id))
            .cloned();
        let runtime = row.agent_runtime.clone().unwrap_or_default();
        let project_id = row
            .project_id
            .clone()
            .or_else(|| mission.project_id.clone());
        let locs = tab_locations.get(&row.id);
        let (tab_id, pane_id) = locs
            .and_then(|v| v.first())
            .map(|(t, p)| (Some(t.clone()), Some(p.clone())))
            .unwrap_or((None, None));
        let tab_ids = distinct_tab_ids(locs);
        let is_live = live_ids.contains(&row.id);
        matched.push((
            order,
            PendingMember {
                row,
                handle: handle.to_owned(),
                role_handle,
                runtime,
                project_id,
                tab_id,
                pane_id,
                tab_ids,
                mission_id: mission.id.clone(),
                is_live,
            },
        ));
    }
    matched.sort_by_key(|(order, _)| *order);
    out.extend(matched.into_iter().map(|(_, member)| member));
    Ok(())
}

fn distinct_tab_ids(locs: Option<&Vec<(String, String)>>) -> Vec<String> {
    let mut tabs = Vec::new();
    if let Some(locs) = locs {
        for (tab_id, _) in locs {
            if !tabs.contains(tab_id) {
                tabs.push(tab_id.clone());
            }
        }
    }
    tabs
}

fn live_terminal_title(state: &AppCore, session_id: &str) -> Option<String> {
    state
        .sessions
        .terminal_model(session_id)
        .ok()
        .map(|model| model.title())
}

fn validate_session_reference(reference: &str) -> std::result::Result<(), SessionOpError> {
    if reference.trim().is_empty() {
        return Err(SessionOpError::Usage(
            "session reference must not be empty".into(),
        ));
    }
    if runner_core::remote::terminal_target(reference).is_some() || reference.starts_with("remote:")
    {
        return Err(SessionOpError::Usage(format!(
            "remote session targets are not supported: {reference}"
        )));
    }
    Ok(())
}

fn target_from_session(
    session: &PermittedSession,
) -> std::result::Result<SessionTarget, SessionOpError> {
    let Some(started_at) = session.started_at else {
        return Err(SessionOpError::Refused(format!(
            "session {} has no recorded start time",
            session.entry.session_id
        )));
    };
    Ok(SessionTarget {
        session_id: session.entry.session_id.clone(),
        started_at,
    })
}

fn non_live_error(session: &PermittedSession) -> SessionOpError {
    let label = match session.entry.status {
        SessionStatus::Running => "not live",
        SessionStatus::Stopped => "stopped",
        SessionStatus::Crashed => "crashed",
    };
    SessionOpError::Usage(format!(
        "session {} is not live ({label})",
        session.entry.session_id
    ))
}

fn resolve_project(
    projects: &[ProjectRow],
    target: &str,
) -> std::result::Result<String, SessionOpError> {
    if target.trim().is_empty() {
        return Err(SessionOpError::Usage(
            "project reference must not be empty".into(),
        ));
    }
    if let Some(exact) = projects.iter().find(|project| project.id == target) {
        return Ok(exact.id.clone());
    }
    let matches: Vec<&ProjectRow> = projects
        .iter()
        .filter(|project| project.name == target)
        .collect();
    match matches.as_slice() {
        [single] => Ok(single.id.clone()),
        [] => Err(SessionOpError::Usage(format!(
            "project not found: {target}"
        ))),
        many => Err(SessionOpError::Usage(format!(
            "ambiguous project name {target:?}: {}",
            many.iter()
                .map(|project| project.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn resolve_mission(
    missions: &[Mission],
    target: &str,
) -> std::result::Result<String, SessionOpError> {
    if target.trim().is_empty() {
        return Err(SessionOpError::Usage(
            "mission reference must not be empty".into(),
        ));
    }
    if let Some(exact) = missions.iter().find(|mission| mission.id == target) {
        return Ok(exact.id.clone());
    }
    let matches: Vec<&Mission> = missions
        .iter()
        .filter(|mission| mission.id.starts_with(target))
        .collect();
    match matches.as_slice() {
        [single] => Ok(single.id.clone()),
        [] => Err(SessionOpError::Usage(format!(
            "mission not found: {target}"
        ))),
        many => Err(SessionOpError::Usage(format!(
            "ambiguous mission id prefix {target:?}: {}",
            many.iter()
                .map(|mission| mission.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn resolve_tab(
    scope: &PermittedScope,
    caller: &SessionCaller,
    target: &str,
) -> std::result::Result<String, SessionOpError> {
    if target.trim().is_empty() {
        return Err(SessionOpError::Usage(
            "tab reference must not be empty".into(),
        ));
    }
    if target == "here" {
        let SessionCaller::Operator { session_id } = caller else {
            return Err(SessionOpError::Usage(
                "runner session list: --tab here is not available inside a mission".into(),
            ));
        };
        let Some(caller_sid) = session_id.as_deref().filter(|id| !id.trim().is_empty()) else {
            return Err(SessionOpError::Usage(
                "runner session list: --tab here requires RUNNER_SESSION_ID".into(),
            ));
        };
        // --tab here requires an exact unarchived direct chat session (never a prefix, shell, or member).
        let is_direct_chat = scope
            .sessions
            .iter()
            .any(|s| s.entry.session_id == caller_sid && s.entry.kind == SessionKind::Chat);
        if !is_direct_chat {
            return Err(SessionOpError::Usage(
                "runner session list: --tab here requires a direct chat session".into(),
            ));
        }
        let tabs = distinct_tab_ids(scope.tab_locations.get(caller_sid));
        return match tabs.as_slice() {
            [single] => Ok(single.clone()),
            [] => Err(SessionOpError::Usage(
                "runner session list: no saved tab contains the current session".into(),
            )),
            many => Err(SessionOpError::Usage(format!(
                "runner session list: current session appears in multiple saved tabs: {}",
                many.join(", ")
            ))),
        };
    }
    if scope.saved_tab_ids.contains(target) {
        Ok(target.to_owned())
    } else {
        Err(SessionOpError::Usage(format!("tab not found: {target}")))
    }
}

fn matches_search(entry: &ScopedSessionEntry, needle_lower: &str) -> bool {
    entry
        .title
        .as_deref()
        .is_some_and(|title| title.to_lowercase().contains(needle_lower))
        || entry
            .handle
            .as_deref()
            .is_some_and(|handle| handle.to_lowercase().contains(needle_lower))
        || entry.runtime.to_lowercase().contains(needle_lower)
}

struct CountWriter(usize);

impl io::Write for CountWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct WireReplyProbe<'a> {
    id: u64,
    response: WireResponseProbe<'a>,
}

#[derive(serde::Serialize)]
#[allow(non_camel_case_types)]
enum WireResponseProbe<'a> {
    session_capture(std::result::Result<std::result::Result<&'a SessionCaptureOutput, ()>, ()>),
}

fn check_capture_wire_size(
    output: &SessionCaptureOutput,
    max_frame: usize,
) -> std::result::Result<(), SessionOpError> {
    let mut counter = CountWriter(0);
    let probe = WireReplyProbe {
        id: u64::MAX,
        response: WireResponseProbe::session_capture(Ok(Ok(output))),
    };
    serde_json::to_writer(&mut counter, &probe)
        .map_err(|err| SessionOpError::Refused(format!("failed to size capture reply: {err}")))?;
    let frame_len = counter.0.saturating_add(1);
    if frame_len > max_frame {
        return Err(SessionOpError::Refused(format!(
            "captured output exceeds protocol frame limit ({frame_len} bytes, limit {max_frame} bytes); request fewer --history or --lines rows"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
