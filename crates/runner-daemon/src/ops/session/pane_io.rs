use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use runner_core::event_log;
use runner_core::mission_roster::MissionRoster;
use runner_core::pane_layout::{MissionLayout, PaneLayout};
use runner_core::protocol::node::NodeType;
use runner_core::protocol::project::ProjectRow;
use runner_core::protocol::session::{
    parse_key_chord, validate_raw_input, validate_text_input, ScopedSessionEntry, SessionCaller,
    SessionCaptureArgs, SessionCaptureFormat, SessionCaptureOutput, SessionCaptureScreen,
    SessionKind, SessionListFilter, SessionOpError, SessionSendArgs, SessionSendKeyArgs,
    SessionSendPayload, SessionTarget, SessionWriteOutput, CAPTURE_MAX_BYTES,
};
use runner_core::protocol::{session_title, wire};
use runner_terminal::terminal::{CaptureError, CaptureFormat, CaptureOptions, CaptureScreen};

use crate::error::Result;
use crate::model::{Mission, Runtime, SessionStatus, Timestamp};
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
    drawer_owner_by_shell: HashMap<String, String>,
}

pub fn session_list_scoped(
    state: &AppCore,
    caller: SessionCaller,
    filter: SessionListFilter,
) -> Result<std::result::Result<Vec<ScopedSessionEntry>, SessionOpError>> {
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
    // Snapshot live process IDs before checking out SQLite to keep lock order.
    let live_ids: HashSet<String> = state.sessions.live_session_ids().into_iter().collect();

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
        sessions.push(PermittedSession {
            entry: ScopedSessionEntry {
                session_id: item.row.row.id,
                status: item.row.row.status,
                kind: item.kind,
                title,
                runtime: item.runtime,
                project_id: item.row.row.project_id,
                tab_id: item.tab_id,
                pane_id: item.pane_id,
                mission_id: item.mission_id,
                handle: None,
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
        sessions.push(PermittedSession {
            entry: ScopedSessionEntry {
                session_id: item.row.id,
                status: item.row.status,
                kind: SessionKind::Member,
                title,
                runtime: item.runtime,
                project_id: item.project_id,
                tab_id: item.tab_id,
                pane_id: item.pane_id,
                mission_id: Some(item.mission_id),
                handle: Some(item.handle),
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
    let mut drawer_owners: HashMap<String, HashSet<String>> = HashMap::new();

    for node in nodes {
        match node.node_type {
            NodeType::Tab => {
                saved_tab_ids.insert(node.id.clone());
                if let Ok(layout) = PaneLayout::from_node_row(node) {
                    for leaf in layout.root.leaves() {
                        if let Some(sid) = leaf.session_id.as_deref() {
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
    if layout_index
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
    live_ids: &HashSet<String>,
    tab_locations: &HashMap<String, Vec<(String, String)>>,
    out: &mut Vec<PendingMember>,
) -> Result<()> {
    let slot_info: HashMap<&str, (usize, &str)> = roster
        .slots
        .iter()
        .enumerate()
        .map(|(idx, slot)| (slot.id.as_str(), (idx, slot.handle.as_str())))
        .collect();

    let mut matched: Vec<(usize, PendingMember)> = Vec::new();
    for row in repo::session::roster_rows_for_mission(conn, &mission.id)? {
        if row.archived_at.is_some() {
            continue;
        }
        let Some(slot_id) = row.slot_id.as_deref() else {
            continue;
        };
        let Some(&(order, handle)) = slot_info.get(slot_id) else {
            continue;
        };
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
