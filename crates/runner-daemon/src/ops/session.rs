// Session command bodies — thin wrappers over `session::SessionManager`.
//
// Spawn happens inside `mission_start` (see `ops::mission`), so there's
// no `session_spawn` here. The commands below let the frontend:
//   - list persisted sessions for a mission (including ones that have exited)
//   - inject bytes into a live session's stdin
//   - kill a live session
//
// PTY output flows synchronously to the native terminal registry; lifecycle
// events continue over the app event channel.

use crate::model::{CodexSpeed, Runtime};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::{
    error::{Error, Result},
    model::{Role, SessionStatus},
    ops::{
        project::{self, ProjectScope},
        role,
    },
    repo,
    session::manager::{
        runtime_direct_role, SessionActivityState, SessionEvents, SessionUpdatedEvent,
        SpawnedSession,
    },
    AppCore,
};

pub use runner_core::protocol::session::SessionRow;

pub fn list_for_mission(
    conn: &rusqlite::Connection,
    app_data_dir: &std::path::Path,
    mission_id: &str,
) -> Result<Vec<SessionRow>> {
    let rows = repo::session::list_for_mission(conn, mission_id)?;
    let mut rows: Vec<_> = rows
        .into_iter()
        .map(|row| SessionRow {
            session: row.session,
            live_title: row.live_title,
            handle: row.handle,
            runtime: row.runtime,
            agent_model: row.agent_model,
            agent_effort: row.agent_effort,
            role_handle: String::new(),
            lead: false,
            agent_session_key: row.agent_session_key,
            execution_target: row.execution_target,
            unsupported_launch_definition_version: row.unsupported_launch_definition_version,
        })
        .collect();
    let mission = super::mission::get(conn, mission_id)?;
    let roster = super::mission::roster::load(conn, app_data_dir, &mission)?;
    for row in &mut rows {
        if let Some(member) = roster
            .slots
            .iter()
            .find(|member| row.session.slot_id.as_deref() == Some(&member.slot.id))
        {
            row.handle = member.slot.slot_handle.clone();
            row.role_handle = member.role.handle.clone();
        }
    }
    rows.retain(|row| {
        roster
            .file
            .slots
            .iter()
            .any(|slot| row.session.slot_id.as_deref() == Some(&slot.id))
    });
    rows.sort_by_key(|row| {
        roster
            .slots
            .iter()
            .position(|member| row.session.slot_id.as_deref() == Some(&member.slot.id))
            .unwrap_or(usize::MAX)
    });
    Ok(rows)
}

pub fn session_list(state: &AppCore, mission_id: &str) -> Result<Vec<SessionRow>> {
    let conn = state.db.get()?;
    list_for_mission(&conn, &state.app_data_dir, mission_id)
}

pub fn session_kill(state: &AppCore, session_id: &str) -> Result<()> {
    state.sessions.kill(session_id)?;
    if let Err(error) = state.routers.clear_interruption(session_id) {
        log::warn!("clear interruption for stopped session {session_id}: {error}");
    }
    Ok(())
}

pub fn session_status_snapshot(
    state: &AppCore,
) -> Result<BTreeMap<String, crate::session::status::AgentStatus>> {
    use crate::session::status::{
        Activity, AgentObservation, AgentStatus, Lifecycle, ObservationSource,
    };
    #[cfg(test)]
    let scope_buf = format!("core:{}", state.app_data_dir.display());
    #[cfg(test)]
    let scope = scope_buf.as_str();
    #[cfg(not(test))]
    let scope = "";
    let total_timer = crate::slow_stage::StageClock::start(scope);

    let live_timer = crate::slow_stage::StageClock::start(scope);
    let mut statuses = state.sessions.status_snapshot();
    let live_ms = live_timer.elapsed().as_millis();

    let routers_timer = crate::slow_stage::StageClock::start(scope);
    let interrupted = state.routers.interrupted_sessions();
    let routers_ms = routers_timer.elapsed().as_millis();

    let checkout_timer = crate::slow_stage::StageClock::start(scope);
    let conn = match state.db.get() {
        Ok(conn) => conn,
        Err(error) => {
            let db_checkout_ms = checkout_timer.elapsed().as_millis();
            let total = total_timer.elapsed();
            crate::slow_stage::warn_if_slow(
                scope,
                total,
                crate::slow_stage::SLOW_STAGE_THRESHOLD,
                || {
                    format!(
                        "slow session_status_snapshot: total_ms={} live_ms={live_ms} routers_ms={routers_ms} db_checkout_ms={db_checkout_ms} rows_ms=0 outcome=db_checkout_error",
                        total.as_millis()
                    )
                },
            );
            return Err(error.into());
        }
    };
    let db_checkout_ms = checkout_timer.elapsed().as_millis();

    let rows_timer = crate::slow_stage::StageClock::start(scope);
    let rows = match repo::session::status_rows(&conn) {
        Ok(rows) => rows,
        Err(error) => {
            let rows_ms = rows_timer.elapsed().as_millis();
            let total = total_timer.elapsed();
            crate::slow_stage::warn_if_slow(
                scope,
                total,
                crate::slow_stage::SLOW_STAGE_THRESHOLD,
                || {
                    format!(
                        "slow session_status_snapshot: total_ms={} live_ms={live_ms} routers_ms={routers_ms} db_checkout_ms={db_checkout_ms} rows_ms={rows_ms} outcome=status_rows_error",
                        total.as_millis()
                    )
                },
            );
            return Err(error.into());
        }
    };
    drop(conn);
    for row in rows {
        let shell = row
            .runtime
            .as_deref()
            .and_then(Runtime::parse)
            .is_some_and(Runtime::is_shell);
        let interrupted_since = interrupted.get(&row.id).copied();
        let status = statuses.entry(row.id).or_insert(AgentStatus {
            lifecycle: Lifecycle::Running,
            ..Default::default()
        });
        status.unread_since = (!shell).then_some(row.unread_since).flatten();
        match row.status.as_str() {
            "stopped" => {
                status.lifecycle = Lifecycle::Stopped;
                status.error_since = None;
                status.failed_since = None;
            }
            "crashed" => {
                status.lifecycle = Lifecycle::Error;
                status.failed_since = None;
                let stopped = row
                    .stopped_at
                    .as_deref()
                    .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                    .map(|time| time.timestamp_millis());
                let acknowledged = row
                    .error_acknowledged_at
                    .as_deref()
                    .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                    .map(|time| time.timestamp_millis());
                status.error_since =
                    stopped.filter(|time| acknowledged.is_none_or(|viewed| viewed < *time));
            }
            _ => {
                if !shell {
                    status.interrupted_since = interrupted_since;
                }
            }
        }
        if shell {
            status.failed_since = None;
            status.interrupted_since = None;
            status.observation = AgentObservation {
                activity: Activity::Idle,
                source: ObservationSource::Baseline,
                ..Default::default()
            };
        }
    }
    let rows_ms = rows_timer.elapsed().as_millis();
    let total = total_timer.elapsed();
    crate::slow_stage::warn_if_slow(
        scope,
        total,
        crate::slow_stage::SLOW_STAGE_THRESHOLD,
        || {
            format!(
                "slow session_status_snapshot: total_ms={} live_ms={live_ms} routers_ms={routers_ms} db_checkout_ms={db_checkout_ms} rows_ms={rows_ms} outcome=ok",
                total.as_millis()
            )
        },
    );
    Ok(statuses)
}

pub fn session_activity_snapshot(state: &AppCore) -> BTreeMap<String, SessionActivityState> {
    state.sessions.activity_snapshot()
}

/// Live agent processes per runtime, across direct chats, mission slots,
/// drawers and forks: the session manager's attached processes, keyed by
/// each session row's runtime. A process without a row, such as a CLI
/// update in Settings → Agents, is not a session and is not counted.
pub fn live_session_counts(state: &AppCore) -> Result<HashMap<Runtime, usize>> {
    let live_ids = state.sessions.live_session_ids();
    let conn = state.db.get()?;
    count_by_runtime(&conn, &live_ids)
}

fn count_by_runtime(
    conn: &rusqlite::Connection,
    session_ids: &[String],
) -> Result<HashMap<Runtime, usize>> {
    let mut counts = HashMap::new();
    for session_id in session_ids {
        if let Some(runtime) = repo::session::effective_runtime(conn, session_id)?
            .as_deref()
            .and_then(Runtime::parse)
        {
            *counts.entry(runtime).or_default() += 1;
        }
    }
    Ok(counts)
}

/// Paths of files referenced by the platform clipboard, in clipboard order.
pub fn session_clipboard_file_paths() -> Vec<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            System::{
                DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
                Ole::CF_HDROP,
            },
            UI::Shell::DragQueryFileW,
        };

        // GPUI 0.3.3 passes a locked pointer to DragQueryFileW, which expects the HDROP handle.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
            return Vec::new();
        }
        let paths = (|| {
            let hdrop = unsafe { GetClipboardData(CF_HDROP as u32) };
            if hdrop.is_null() {
                return Vec::new();
            }
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0) };
            (0..count)
                .filter_map(|index| {
                    let length = unsafe { DragQueryFileW(hdrop, index, std::ptr::null_mut(), 0) };
                    if length == 0 {
                        return None;
                    }
                    let mut buffer = vec![0u16; length as usize + 1];
                    let copied = unsafe {
                        DragQueryFileW(hdrop, index, buffer.as_mut_ptr(), buffer.len() as u32)
                    };
                    (copied > 0).then(|| String::from_utf16_lossy(&buffer[..copied as usize]))
                })
                .collect()
        })();
        unsafe { CloseClipboard() };
        paths
    }

    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSPasteboard, NSPasteboardTypeFileURL};
        use objc2_foundation::NSURL;

        // SAFETY: AppKit's own flavor constant, read-only.
        let file_url_type = unsafe { NSPasteboardTypeFileURL };
        let Some(items) = NSPasteboard::generalPasteboard().pasteboardItems() else {
            return Vec::new();
        };
        items
            .to_vec()
            .into_iter()
            .filter_map(|item| {
                let url_string = item.stringForType(file_url_type)?;
                let url = NSURL::URLWithString(&url_string)?;
                if !url.isFileURL() {
                    return None;
                }
                Some(url.path()?.to_string())
            })
            .collect()
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Vec::new()
    }
}

pub use runner_core::protocol::session::DirectSessionEntry;

pub use runner_core::protocol::session::StartDirectSessionOutput;

/// Assemble the IPC entry from a repo direct-session row. `ship_key`
/// distinguishes the two surfaces: `session_get` returns the raw
/// `agent_session_key`, while the recent list intentionally ships NULL.
fn direct_entry_from_repo(
    d: repo::session::DirectSessionRow,
    ship_key: bool,
) -> Result<DirectSessionEntry> {
    let handle = d.role_handle;
    let has_key = d.row.agent_session_key.is_some();
    let is_direct = d.row.mission_id.is_none();
    let is_archived = d.row.archived_at.is_some();
    let unsupported = d.row.unsupported_launch_definition_version.is_some();
    let agent_runtime = d
        .row
        .agent_runtime
        .ok_or_else(|| Error::msg(format!("session {} has no agent_runtime", d.row.id)))?;
    let agent_command = d
        .row
        .launch_definition
        .as_ref()
        .map(|definition| definition.command.clone())
        .or(d.row.agent_command)
        .or_else(|| unsupported.then(|| agent_runtime.clone()))
        .ok_or_else(|| Error::msg(format!("session {} has no agent_command", d.row.id)))?;
    let display_name = d
        .role_display_name
        .filter(|_| handle.is_some())
        .unwrap_or_else(|| {
            crate::runtimes::for_key(&agent_runtime)
                .catalog()
                .map(|catalog| catalog.display_name.to_string())
                .unwrap_or_else(|| agent_runtime.to_string())
        });
    let native_fork = crate::runtimes::for_key(&agent_runtime)
        .catalog()
        .is_some_and(|catalog| catalog.native_fork);
    let execution_target = d
        .row
        .launch_definition
        .as_ref()
        .map(|definition| definition.execution_target.clone())
        .unwrap_or_default();
    Ok(DirectSessionEntry {
        claude_account: d.row.launch_definition.as_ref().and_then(|definition| {
            if definition.execution_target.is_wsl() {
                return None;
            }
            definition.claude_account.clone().or_else(|| {
                (agent_runtime == "claude-code")
                    .then(|| definition.env.get("CLAUDE_CONFIG_DIR"))
                    .flatten()
                    .map(|folder| runner_core::protocol::ClaudeSessionAccount {
                        account_id: None,
                        folder: folder.clone(),
                        native: false,
                        pinned: true,
                        origin_folder: folder.clone(),
                        permission_mode: "default".into(),
                    })
            })
        }),
        session_id: d.row.id,
        project_id: d.row.project_id,
        role_id: d.row.role_id,
        handle,
        agent_runtime,
        agent_command,
        agent_model: d
            .row
            .launch_definition
            .as_ref()
            .and_then(|definition| definition.model.clone()),
        agent_effort: d
            .row
            .launch_definition
            .as_ref()
            .and_then(|definition| definition.effort.clone()),
        display_name,
        status: d.row.status,
        title: d.row.title,
        live_title: d.row.live_title,
        cwd: d.row.cwd,
        execution_target,
        started_at: d.row.started_at,
        stopped_at: d.row.stopped_at,
        resumable: !unsupported && has_key,
        native_fork,
        forkable: !unsupported && native_fork && has_key && is_direct && !is_archived,
        agent_session_key: if ship_key {
            d.row.agent_session_key
        } else {
            None
        },
        pinned: d.row.pinned_at.is_some(),
        archived_at: d.row.archived_at,
    })
}

pub fn session_list_recent_direct(state: &AppCore) -> Result<Vec<DirectSessionEntry>> {
    let conn = state.db.get()?;
    repo::session::list_recent_direct(&conn)?
        .into_iter()
        .map(|d| direct_entry_from_repo(d, /*ship_key*/ false))
        .collect()
}

/// Unfiltered single-row lookup for a direct-chat session.
///
/// `session_list_recent_direct` hides archived rows (`archived_at IS
/// NOT NULL`) from the SESSION tray, but the `/roles/:handle/chat/
/// :sessionId` route still mounts when the user navigates by direct
/// URL. RoleChat falls back to this helper when the list lookup
/// misses so it can detect an archived row and render the workspace
/// read-only (no PTY attach, no Resume, no live composer) instead of
/// silently failing to find the session.
///
/// Returns `None` if the id doesn't exist. Mission sessions and
/// slot-bound legacy orphans are not returned here — this command is
/// for direct chats only, matching the surface that `listRecentDirect`
/// covers.
///
/// The SQL lives in `get_direct(...)` below so the test module can
/// exercise the real query against an in-memory DB without spinning
/// up an `AppCore`. If a future refactor adds `AND archived_at IS
/// NULL` to that helper's WHERE clause, the archived-row tests fail
/// and the chat-page lockdown stays honest.
pub fn session_get(state: &AppCore, session_id: &str) -> Result<Option<DirectSessionEntry>> {
    let conn = state.db.get()?;
    get_direct(&conn, session_id)
}

pub fn session_get_with_status(state: &AppCore, session_id: &str) -> Result<serde_json::Value> {
    let (mut row, session, project_id, project_name) = {
        let conn = state.db.get()?;
        let session = repo::session::get_row_tolerant(&conn, session_id)?
            .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?;
        let row = if let Some(direct) = get_direct(&conn, session_id)? {
            serde_json::to_value(direct)?
        } else {
            serde_json::to_value(&session)?
        };
        let raw_project_id = match session.mission_id.as_deref() {
            Some(mission_id) => {
                repo::mission::get(&conn, mission_id)?.and_then(|mission| mission.project_id)
            }
            None => session.project_id.clone(),
        };
        let project_name = match raw_project_id.as_deref() {
            Some(id) => repo::project::get(&conn, id)?.map(|project| project.name),
            None => None,
        };
        let project_id = project_name.as_ref().and(raw_project_id);
        (row, session, project_id, project_name)
    };
    let object = row
        .as_object_mut()
        .ok_or_else(|| Error::msg("session row did not serialize as an object"))?;
    object.remove("launch_definition_json");
    let definition = session.launch_definition.as_ref();
    object.insert("project_id".into(), serde_json::to_value(project_id)?);
    object.insert("project_name".into(), serde_json::to_value(project_name)?);
    object.insert(
        "agent_model".into(),
        serde_json::to_value(definition.and_then(|definition| definition.model.as_ref()))?,
    );
    object.insert(
        "agent_effort".into(),
        serde_json::to_value(definition.and_then(|definition| definition.effort.as_ref()))?,
    );
    object.insert(
        "agent_speed".into(),
        serde_json::to_value(definition.and_then(|definition| definition.codex_speed))?,
    );
    object.insert(
        "agent_runtime".into(),
        serde_json::to_value(session.agent_runtime)?,
    );
    object.insert(
        "agent_command".into(),
        serde_json::to_value(
            definition
                .map(|definition| &definition.command)
                .or(session.agent_command.as_ref()),
        )?,
    );
    object.insert(
        "agent_status".into(),
        serde_json::to_value(state.sessions.agent_status(session_id))?,
    );
    object.insert(
        "activity".into(),
        serde_json::to_value(state.sessions.activity_snapshot().remove(session_id))?,
    );
    Ok(row)
}

fn get_direct(conn: &rusqlite::Connection, session_id: &str) -> Result<Option<DirectSessionEntry>> {
    repo::session::get_direct(conn, session_id)?
        .map(|d| direct_entry_from_repo(d, /*ship_key*/ true))
        .transpose()
}

fn ensure_archivable_session(conn: &rusqlite::Connection, session_id: &str) -> Result<()> {
    if repo::session::effective_runtime(conn, session_id)?
        .as_deref()
        .and_then(Runtime::parse)
        .is_some_and(Runtime::is_shell)
    {
        return Err(Error::msg("terminal sessions cannot be archived"));
    }
    Ok(())
}

/// Soft-delete a session: hides it from the SESSION sidebar tray. The row
/// stays in the table so a future Archived workspace surface can still
/// surface it. Running sessions cannot be archived — kill them first.
/// Terminal sessions are rejected because closing their pane permanently
/// closes the shell instead of preserving a conversation.
///
/// Emits a `session/archived` app event after the row flips so the
/// sidebar's CHAT list can refresh — without it, archiving from the
/// chat page (RoleChat's SessionEnded overlay) would archive the
/// row but leave the sidebar stale until something else triggered a
/// refresh.
pub fn session_archive(state: &AppCore, session_id: &str) -> Result<()> {
    state
        .sessions
        .stop_retained_late_handles_for_session(session_id)?;
    let _publish_guard = state.sessions.lock_publish(session_id);
    let mut conn = state.db.get()?;
    ensure_archivable_session(&conn, session_id)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let updated = repo::session::archive(&tx, session_id, chrono::Utc::now())?;
    if updated == 0 {
        return Err(Error::msg(
            "session not found or still running (kill before archiving)".to_string(),
        ));
    }
    repo::node::remove_session(&tx, session_id)?;
    tx.commit()?;
    drop(conn);
    drop(_publish_guard);
    state.uploads.remove_session_uploads(session_id);
    state.sessions.forget_session_state(session_id);
    state.session_events().archived(&SessionUpdatedEvent {
        session_id: session_id.to_owned(),
        mission_id: None,
    });
    Ok(())
}

/// Clear a direct session's archive marker so it rejoins the SESSION
/// tray (Settings → Archived restore). Single-column flip — status,
/// title, and `agent_session_key` survive, so a restored chat can
/// still resume. Idempotent: unarchiving an active direct chat is a
/// no-op Ok. Unknown ids and mission/slot-bound rows error — the
/// Archived pane only lists direct chats, and restoring a mission-bound
/// row would leak it back into `session_list` for its mission.
///
/// Emits a `session/updated` app event after the flip — the same
/// channel `session_rename` / `session_pin` use — so the sidebar's
/// CHAT list picks the restored row back up without a refresh.
pub(crate) fn restore_missing_worktree_for_cwd(
    state: &AppCore,
    cwd: Option<&str>,
    project_id: Option<&str>,
) -> Result<()> {
    let Some(cwd) = cwd.map(str::trim).filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let project_cwd = match project_id {
        Some(id) => {
            let conn = state.db.get()?;
            repo::project::get(&conn, id)?
                .and_then(|project| project.cwd)
                .map(std::path::PathBuf::from)
        }
        None => None,
    };
    state
        .files
        .restore_if_missing(std::path::Path::new(cwd), project_cwd.as_deref())?;
    Ok(())
}

pub(crate) fn checkout_exists_again_for_cwd(
    state: &AppCore,
    cwd: Option<&str>,
    project_id: Option<&str>,
    extra_repo_hint: Option<&str>,
) -> Result<bool> {
    let Some(cwd) = cwd.map(str::trim).filter(|path| !path.is_empty()) else {
        return Ok(false);
    };
    let project_cwd = match project_id {
        Some(id) => {
            let conn = state.db.get()?;
            repo::project::get(&conn, id)?
                .and_then(|project| project.cwd)
                .map(std::path::PathBuf::from)
        }
        None => None,
    };
    let hint = project_cwd.or_else(|| {
        extra_repo_hint
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    });
    state
        .files
        .worktree_checkout_exists_again(std::path::Path::new(cwd), hint.as_deref())
}

pub(crate) fn restore_main_checkout_for_cwd(
    state: &AppCore,
    cwd: Option<&str>,
    project_id: Option<&str>,
    extra_repo_hint: Option<&str>,
) -> Result<Option<String>> {
    let Some(cwd) = cwd.map(str::trim).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let project_cwd = match project_id {
        Some(id) => {
            let conn = state.db.get()?;
            repo::project::get(&conn, id)?
                .and_then(|project| project.cwd)
                .map(std::path::PathBuf::from)
        }
        None => None,
    };
    let hint = project_cwd.or_else(|| {
        extra_repo_hint
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    });
    let resolved = state
        .files
        .resolve_main_checkout_fallback(std::path::Path::new(cwd), hint.as_deref())?;
    Ok(resolved.map(|path| path.to_string_lossy().into_owned()))
}

pub(crate) fn restore_main_checkout_if_missing_for_cwd(
    state: &AppCore,
    cwd: Option<&str>,
    project_id: Option<&str>,
    extra_repo_hint: Option<&str>,
) -> Result<Option<String>> {
    let Some(cwd) = cwd.map(str::trim).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let project_cwd = match project_id {
        Some(id) => {
            let conn = state.db.get()?;
            repo::project::get(&conn, id)?
                .and_then(|project| project.cwd)
                .map(std::path::PathBuf::from)
        }
        None => None,
    };
    let hint = project_cwd.or_else(|| {
        extra_repo_hint
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    });
    let resolved = state
        .files
        .resolve_main_checkout_fallback_if_missing(std::path::Path::new(cwd), hint.as_deref())?;
    Ok(resolved.map(|path| path.to_string_lossy().into_owned()))
}

fn effective_session_cwd_and_project(
    conn: &rusqlite::Connection,
    row: &repo::session::SessionRowDb,
) -> Result<(Option<String>, Option<String>, bool)> {
    let mission = match row.mission_id.as_deref() {
        Some(id) => repo::mission::get(conn, id)?,
        None => None,
    };
    let mission_archived = mission.as_ref().is_some_and(|m| m.archived_at.is_some());
    let cwd = row
        .cwd
        .clone()
        .or_else(|| mission.as_ref().and_then(|m| m.cwd.clone()));
    let project_id = row
        .project_id
        .clone()
        .or_else(|| mission.as_ref().and_then(|m| m.project_id.clone()));
    Ok((cwd, project_id, mission_archived))
}

pub(crate) fn acquire_mission_relocation_claims(
    state: &AppCore,
    conn: &rusqlite::Connection,
    mission_id: &str,
    exclude_session_id: Option<&str>,
) -> Result<(
    Vec<repo::session::MissionCwdRow>,
    Vec<crate::session::manager::ResumeClaim>,
)> {
    let rows = repo::session::list_mission_cwd_rows(conn, mission_id)?;
    let mut claims = Vec::new();
    for row in &rows {
        if exclude_session_id == Some(row.id.as_str()) {
            continue;
        }
        if row.status == SessionStatus::Running {
            return Err(Error::worktree(
                runner_core::protocol::WorktreeError::sibling_busy(),
                "cannot restore mission checkout to main while another mission member is running",
            ));
        }
        let Some(claim) = state.sessions.try_claim_resume(&row.id) else {
            return Err(Error::worktree(
                runner_core::protocol::WorktreeError::sibling_busy(),
                "cannot restore mission checkout to main while another mission member is resuming",
            ));
        };
        claims.push(claim);
    }
    // Re-read after claiming so a sibling that finished spawning right as we
    // acquired claims or was added before the write gate is caught before edits.
    let rechecked = repo::session::list_mission_cwd_rows(conn, mission_id)?;
    for row in &rechecked {
        if exclude_session_id == Some(row.id.as_str()) {
            continue;
        }
        if row.status == SessionStatus::Running {
            return Err(Error::worktree(
                runner_core::protocol::WorktreeError::sibling_busy(),
                "cannot restore mission checkout to main while another mission member is running",
            ));
        }
    }
    if rechecked
        .iter()
        .filter(|row| exclude_session_id != Some(row.id.as_str()))
        .count()
        != claims.len()
    {
        return Err(Error::worktree(
            runner_core::protocol::WorktreeError::sibling_busy(),
            "cannot restore mission checkout to main while mission members are changing",
        ));
    }
    Ok((rechecked, claims))
}

pub fn session_unarchive(state: &AppCore, session_id: &str, restore_in_main: bool) -> Result<()> {
    // Pre-flight any stopped WSL2 cwd BEFORE acquiring `worktree_gate` so a
    // 30 s cold boot never stalls concurrent worktree operations (#988).
    let preflight_cwd = {
        let conn = state.db.get()?;
        repo::session::get_row_tolerant(&conn, session_id)?
            .filter(|row| {
                row.archived_at.is_some() && row.mission_id.is_none() && row.slot_id.is_none()
            })
            .and_then(|row| row.cwd)
    };
    state
        .wsl
        .preflight_for_cwd(&state.db, preflight_cwd.as_deref())?;
    {
        let _reg_guard = state.files.worktree_gate().read();
        let preflight = {
            let conn = state.db.get()?;
            match repo::session::get_row_tolerant(&conn, session_id)? {
                None => {
                    return Err(Error::msg(format!("session not found: {session_id}")));
                }
                Some(row) if row.mission_id.is_some() || row.slot_id.is_some() => {
                    return Err(Error::msg(format!(
                        "session {session_id} is mission-scoped; only direct chats can be unarchived"
                    )));
                }
                Some(row) => row,
            }
        };
        let new_cwd = if preflight.archived_at.is_some() {
            if restore_in_main {
                restore_main_checkout_for_cwd(
                    state,
                    preflight.cwd.as_deref(),
                    preflight.project_id.as_deref(),
                    None,
                )?
            } else {
                restore_missing_worktree_for_cwd(
                    state,
                    preflight.cwd.as_deref(),
                    preflight.project_id.as_deref(),
                )?;
                None
            }
        } else {
            None
        };
        #[cfg(test)]
        state.files.worktree_gate().fire_before_registration();
        let mut conn = state.db.get()?;
        let tx = conn.transaction()?;
        if let Some(ref cwd) = new_cwd {
            repo::session::set_cwd(&tx, session_id, cwd)?;
        }
        let updated = repo::session::unarchive_direct(&tx, session_id)?;
        if updated == 0 && repo::session::get_row_tolerant(&tx, session_id)?.is_none() {
            return Err(Error::msg(format!("session not found: {session_id}")));
        }
        tx.commit()?;
    }
    state.events.emit(
        "session/updated",
        &serde_json::json!({ "session_id": session_id }),
    );
    Ok(())
}

pub(crate) struct DeletedSessionCapture {
    pub(crate) session_id: String,
    pub(crate) runtime: Option<String>,
    pub(crate) agent_session_key: Option<String>,
}

pub(crate) fn collect_delete_captures(
    tx: &rusqlite::Transaction<'_>,
    ids: &[String],
) -> Result<Vec<DeletedSessionCapture>> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(row) = repo::session::get_row(tx, id)? {
            let runtime = match row.agent_runtime {
                Some(runtime) => Some(runtime),
                None => repo::session::effective_runtime(tx, id)?,
            };
            out.push(DeletedSessionCapture {
                session_id: row.id,
                runtime,
                agent_session_key: row.agent_session_key,
            });
        }
    }
    Ok(out)
}

pub(crate) fn remove_deleted_captures_with<'a>(
    app_data_dir: &std::path::Path,
    captures: &[DeletedSessionCapture],
    adapter_for: impl Fn(&str) -> &'a dyn crate::runtimes::RuntimeAdapter,
) {
    for capture in captures {
        if let Some(runtime) = capture.runtime.as_deref() {
            adapter_for(runtime).remove_capture_for_key(
                app_data_dir,
                &capture.session_id,
                capture.agent_session_key.as_deref(),
            );
        }
        // Session-ULID-scoped capture logs (e.g. Antigravity `--log-file <id>.log`) can exist
        // on rows whose role runtime later changed; clean those by session id only, never by key.
        for runtime in Runtime::ALL {
            if capture.runtime.as_deref() != Some(runtime.key()) {
                adapter_for(runtime.key()).remove_capture(app_data_dir, &capture.session_id);
            }
        }
    }
}

pub(crate) fn remove_deleted_captures(state: &AppCore, captures: &[DeletedSessionCapture]) {
    remove_deleted_captures_with(&state.app_data_dir, captures, |runtime| {
        state.sessions.runtime_adapter(runtime)
    });
}

/// Permanently delete an archived direct chat (Settings → Archived
/// delete, feature 01 Phase 4). Refused for non-archived and
/// mission-scoped rows — archive is the reversible step, delete is
/// not. An Antigravity chat's `--log-file` and any Runner-owned
/// `SessionFile` go with the row; the agent's own external transcript
/// store belongs to the agent runtime, and the scrollback buffer was
/// already purged at archive time.
pub fn session_delete(state: &AppCore, session_id: &str) -> Result<()> {
    let mut conn = state.db.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let capture = match repo::session::get_row_tolerant(&tx, session_id)? {
        None => return Err(Error::msg(format!("session not found: {session_id}"))),
        Some(row) if row.mission_id.is_some() || row.slot_id.is_some() => {
            return Err(Error::msg(format!(
                "session {session_id} is mission-scoped; only direct chats can be deleted"
            )))
        }
        Some(row) if row.archived_at.is_none() => {
            return Err(Error::msg(format!(
                "session {session_id} is not archived; archive it before deleting"
            )))
        }
        Some(row) => {
            let runtime = match row.agent_runtime {
                Some(runtime) => Some(runtime),
                None => repo::session::effective_runtime(&tx, session_id)?,
            };
            DeletedSessionCapture {
                session_id: row.id,
                runtime,
                agent_session_key: row.agent_session_key,
            }
        }
    };
    delete_rows(&tx, &[session_id.to_owned()])?;
    tx.commit()?;
    state.uploads.remove_session_uploads(session_id);
    remove_deleted_captures(state, &[capture]);
    Ok(())
}

/// Delete sessions and the rows keyed by them, one statement per table,
/// inside the caller's transaction. Every path that removes a session comes
/// through here, so none depends on the `session_attention` cascade (#619).
pub(crate) fn delete_rows(tx: &rusqlite::Transaction<'_>, ids: &[String]) -> Result<usize> {
    repo::session_attention::delete_for_sessions(tx, ids)?;
    Ok(repo::session::delete_many(tx, ids)?)
}

pub(crate) fn close_shell_row(conn: &mut rusqlite::Connection, session_id: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    match repo::session::effective_runtime(&tx, session_id)?.as_deref() {
        Some(runtime) if Runtime::parse(runtime).is_some_and(Runtime::is_shell) => {}
        Some(_) => {
            return Err(Error::msg(format!(
                "session {session_id} is not a shell session"
            )))
        }
        None => return Ok(()),
    }
    for row in repo::node::list(&tx)?
        .into_iter()
        .filter(|row| row.node_type == repo::node::NodeType::Tab)
    {
        let stored: serde_json::Value =
            serde_json::from_str(row.layout.as_deref().unwrap_or("{}"))?;
        if !stored
            .get("slots")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|slots| slots.iter().any(|slot| slot.as_str() == Some(session_id)))
        {
            continue;
        }
        let mut layout = runner_core::pane_layout::PaneLayout::from_node_row(&row)
            .map_err(|error| Error::msg(error.to_string()))?;
        let pane = layout
            .root
            .leaves()
            .into_iter()
            .find(|leaf| leaf.session_id.as_deref() == Some(session_id))
            .map(|leaf| leaf.id.clone());
        if let Some(pane) = pane {
            if !layout.close_pane(&pane) {
                layout.remove_session(session_id);
            }
        }
        if !layout.has_members() {
            repo::node::delete(&tx, &row.id)?;
        } else {
            repo::node::set_layout(
                &tx,
                &row.id,
                &layout
                    .serialize()
                    .map_err(|error| Error::msg(error.to_string()))?,
            )?;
        }
    }
    repo::node::remove_session(&tx, session_id)?;
    if delete_rows(&tx, &[session_id.to_owned()])? == 0 {
        return Err(Error::msg(format!("session not found: {session_id}")));
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn retire_chat_drawers(conn: &mut rusqlite::Connection) -> Result<Vec<String>> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut removed = Vec::new();
    for row in repo::node::list(&tx)?
        .into_iter()
        .filter(|row| row.node_type == repo::node::NodeType::Tab)
    {
        let Some(raw) = row.layout.as_deref() else {
            continue;
        };
        let mut layout: serde_json::Value = serde_json::from_str(raw)?;
        let Some(drawer) = layout
            .as_object_mut()
            .and_then(|layout| layout.remove("drawer"))
        else {
            continue;
        };
        let shells = drawer
            .get("shells")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        for id in shells {
            if repo::session::effective_runtime(&tx, id)?.as_deref() == Some("shell") {
                repo::node::remove_session(&tx, id)?;
                delete_rows(&tx, &[id.to_owned()])?;
                removed.push(id.to_owned());
            }
        }
        if let Some(current) = repo::node::get(&tx, &row.id)? {
            let mut current_layout: serde_json::Value = current
                .layout
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?
                .unwrap_or(layout);
            if let Some(obj) = current_layout.as_object_mut() {
                obj.remove("drawer");
            }
            tx.execute(
                "UPDATE nodes SET layout = ?2 WHERE id = ?1",
                rusqlite::params![row.id, current_layout.to_string()],
            )?;
        }
    }
    tx.commit()?;
    Ok(removed)
}

pub(crate) fn close_exited_shells(conn: &mut rusqlite::Connection) -> Result<Vec<String>> {
    let ids = {
        let mut stmt = conn.prepare("SELECT id FROM sessions WHERE mission_id IS NULL AND agent_runtime = 'shell' AND status != 'running' AND resume_on_launch = 0")?;
        stmt.query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for id in &ids {
        close_shell_row(conn, id)?;
    }
    Ok(ids)
}

/// Permanently close a shell-backed terminal session. A running child is
/// stopped first, then the pane's node slot and session row are removed in
/// one transaction. Chat sessions are rejected because closing their panes
/// must preserve the conversation for the sidebar.
pub fn session_close(state: &AppCore, session_id: &str) -> Result<()> {
    loop {
        let status = {
            let conn = state.db.get()?;
            match repo::session::effective_runtime(&conn, session_id)?.as_deref() {
                Some(runtime) if Runtime::parse(runtime).is_some_and(Runtime::is_shell) => {}
                Some(_) => {
                    return Err(Error::msg(format!(
                        "session {session_id} is not a shell session"
                    )))
                }
                None => return Err(Error::msg(format!("session not found: {session_id}"))),
            }
            repo::session::get_row(&conn, session_id)?
                .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?
                .status
        };
        if status == SessionStatus::Running {
            state.sessions.kill(session_id)?;
        } else {
            state
                .sessions
                .stop_retained_late_handles_for_session(session_id)?;
        }
        let _publish_guard = state.sessions.lock_publish(session_id);
        let mut conn = state.db.get()?;
        // If a concurrent resume published a live PTY between the stop step
        // above and acquiring `publish_lock`, loop to kill it before deleting
        // the row. Checking `live_session_ids` avoids spinning on a stale
        // DB-only `running` row that has no live handle.
        if state
            .sessions
            .live_session_ids()
            .iter()
            .any(|id| id == session_id)
        {
            drop(conn);
            drop(_publish_guard);
            continue;
        }
        close_shell_row(&mut conn, session_id)?;
        break;
    }
    state.uploads.remove_session_uploads(session_id);
    state.sessions.forget_session_state(session_id);
    state.events.emit(
        "session/updated",
        &serde_json::json!({ "session_id": session_id }),
    );
    state
        .events
        .emit("chat/layout-changed", &serde_json::json!({}));
    Ok(())
}

/// Report whether a shell-backed terminal currently owns a foreground
/// process group beyond the shell itself. Chat sessions are rejected.
pub fn session_shell_has_foreground_process(state: &AppCore, session_id: &str) -> Result<bool> {
    let conn = state.db.get()?;
    match repo::session::effective_runtime(&conn, session_id)?.as_deref() {
        Some(runtime) if Runtime::parse(runtime).is_some_and(Runtime::is_shell) => {
            state.sessions.has_foreground_process(session_id)
        }
        Some(_) => Err(Error::msg(format!(
            "session {session_id} is not a shell session"
        ))),
        None => Err(Error::msg(format!("session not found: {session_id}"))),
    }
}

/// Archived direct sessions, newest-archived first — the Settings →
/// Archived pane's chat list. Same DTO as `session_list_recent_direct`
/// (keys withheld); archived mission-slot rows stay off this surface.
pub fn session_list_archived(state: &AppCore) -> Result<Vec<DirectSessionEntry>> {
    let conn = state.db.get()?;
    repo::session::list_archived_direct(&conn)?
        .into_iter()
        .map(|d| direct_entry_from_repo(d, /*ship_key*/ false))
        .collect()
}

/// Set or clear the user-facing label for a direct-chat session. Pass
/// `None` (or an all-whitespace string, treated as None) to revert to
/// the auto-derived label (`@handle · <time>`). Trims surrounding
/// whitespace before persisting.
///
/// Emits a `session/updated` app event after the row flips so the
/// sidebar's CHAT list can refresh — without it, renaming from the
/// chat-page kebab would update the row but leave the sidebar's
/// title stale until some other refresh trigger fires.
pub fn session_rename(state: &AppCore, session_id: &str, title: Option<String>) -> Result<()> {
    let normalized: Option<String> = title.and_then(|t| {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    });
    let conn = state.db.get()?;
    let updated = repo::session::set_title(&conn, session_id, normalized.as_deref())?;
    if updated == 0 {
        return Err(Error::msg(format!("session not found: {session_id}")));
    }
    state.events.emit(
        "session/updated",
        &serde_json::json!({ "session_id": session_id }),
    );
    Ok(())
}

/// Pin or unpin a direct-chat session in the SESSION sidebar tray.
/// Pin a session and its tab node together: the whole tab pins (every
/// member session's `pinned_at` writes through) because the sidebar
/// renders pin state from the node (feature 44).
pub(crate) fn pin_session_and_tab(
    conn: &mut rusqlite::Connection,
    session_id: &str,
    pinned: bool,
) -> Result<Option<String>> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let pinned_at = pinned.then(chrono::Utc::now);
    let updated = repo::session::set_pinned_at(&tx, session_id, pinned_at)?;
    if updated == 0 {
        return Err(Error::msg(format!("session not found: {session_id}")));
    }
    repo::node::ensure_active_sessions(&tx)?;
    let tab = repo::node::find_for_session(&tx, session_id)?;
    if let Some(tab) = tab.as_ref() {
        for member in repo::node::session_ids(tab) {
            if member != session_id {
                repo::session::set_pinned_at(&tx, &member, pinned_at)?;
            }
        }
        repo::node::set_pinned(&tx, &tab.id, pinned)?;
    }
    tx.commit()?;
    Ok(tab.map(|tab| tab.id))
}

/// `pinned = false` clears the pin.
///
/// Emits `session/updated` (row content) and `chat/layout-changed`
/// (the tab node's pin drives sidebar ordering) after the flip.
pub fn session_pin(state: &AppCore, session_id: &str, pinned: bool) -> Result<()> {
    let mut conn = state.db.get()?;
    pin_session_and_tab(&mut conn, session_id, pinned)?;
    state.events.emit(
        "session/updated",
        &serde_json::json!({ "session_id": session_id }),
    );
    state
        .events
        .emit("chat/layout-changed", &serde_json::json!({}));
    Ok(())
}

/// Respawn an existing session row. Reuses the row's id and
/// `agent_session_key` so the agent CLI continues the prior conversation
/// (claude-code: `--resume <uuid>`; codex: `codex resume <uuid>` once the
/// key-capture path lands). See `SessionManager::resume` for the detailed
/// contract — refused for running and archived rows.
pub fn session_resume(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    restore_in_main: bool,
) -> Result<SpawnedSession> {
    let launch_deadline =
        std::time::Instant::now() + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT;
    session_resume_with_deadline(
        state,
        session_id,
        cols,
        rows,
        restore_in_main,
        launch_deadline,
    )
}

pub(crate) fn session_resume_with_deadline(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    restore_in_main: bool,
    launch_deadline: std::time::Instant,
) -> Result<SpawnedSession> {
    // Dims decide the PTY fork size; None uses the persisted last-applied
    // size before falling back to 80×24. Logged so a garbled-pane report
    // can be traced back to its resume geometry.
    log::info!(
        "session_resume: session={session_id} cols={cols:?} rows={rows:?} restore_in_main={restore_in_main}"
    );
    let target_claim = state
        .sessions
        .try_claim_resume(session_id)
        .ok_or_else(|| Error::msg(format!("session {session_id} is already being resumed")))?;
    let mut resume_target_is_wsl = false;
    // Run WSL2 pre-flight boot BEFORE acquiring `worktree_gate().write()` so
    // a 30 s cold boot never blocks concurrent launches/worktree ops (#988).
    {
        let wsl_preflight = {
            let conn = state.db.get()?;
            if let Some(row) = repo::session::get_row(&conn, session_id)? {
                if row.archived_at.is_none() && row.status != SessionStatus::Running {
                    let (cwd, _, mission_archived) =
                        effective_session_cwd_and_project(&conn, &row)?;
                    (!mission_archived).then(|| (cwd, row.execution_target()))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((cwd, execution_target)) = wsl_preflight {
            resume_target_is_wsl = execution_target.is_wsl();
            preflight_session_with_deadline(
                state,
                &execution_target,
                cwd.as_deref(),
                launch_deadline,
            )
            .map_err(|e| e.context("session_resume"))?;
        }
    }
    let mission_changed = {
        let _write_guard = restore_in_main.then(|| state.files.worktree_gate().write());
        let _read_guard = (!restore_in_main).then(|| state.files.worktree_gate().read());
        let preflight = {
            let conn = state.db.get()?;
            if let Some(row) = repo::session::get_row(&conn, session_id)? {
                if row.archived_at.is_none() && row.status != SessionStatus::Running {
                    let (cwd, project_id, mission_archived) =
                        effective_session_cwd_and_project(&conn, &row)?;
                    if !mission_archived {
                        let mission = row
                            .mission_id
                            .as_deref()
                            .map(|id| repo::mission::get(&conn, id))
                            .transpose()?
                            .flatten();
                        Some((cwd, project_id, mission))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((cwd, project_id, mission)) = preflight {
            if restore_in_main {
                let (sibling_rows, _sibling_claims) = if let Some(ref m) = mission {
                    let conn = state.db.get()?;
                    acquire_mission_relocation_claims(state, &conn, &m.id, Some(session_id))?
                } else {
                    (Vec::new(), Vec::new())
                };
                let extra_hint = mission.as_ref().and_then(|m| m.cwd.as_deref());
                let new_session_cwd = restore_main_checkout_if_missing_for_cwd(
                    state,
                    cwd.as_deref(),
                    project_id.as_deref(),
                    extra_hint,
                )?;
                let mut new_mission_cwd: Option<(String, String)> = None;
                let mut sibling_updates: Vec<(String, String)> = Vec::new();
                if let Some(ref m) = mission {
                    if let Some(target) = restore_main_checkout_if_missing_for_cwd(
                        state,
                        m.cwd.as_deref(),
                        m.project_id.as_deref().or(project_id.as_deref()),
                        None,
                    )? {
                        new_mission_cwd = Some((m.id.clone(), target));
                    }
                    let hint = m
                        .cwd
                        .as_deref()
                        .or_else(|| new_mission_cwd.as_ref().map(|(_, t)| t.as_str()));
                    for sibling in &sibling_rows {
                        if sibling.id == session_id {
                            continue;
                        }
                        if let Some(starget) = restore_main_checkout_if_missing_for_cwd(
                            state,
                            sibling.cwd.as_deref(),
                            sibling.project_id.as_deref().or(m.project_id.as_deref()),
                            hint,
                        )? {
                            sibling_updates.push((sibling.id.clone(), starget));
                        }
                    }
                }
                #[cfg(test)]
                state.files.worktree_gate().fire_before_registration();
                let has_mission_update = new_mission_cwd.is_some();
                if new_session_cwd.is_some()
                    || new_mission_cwd.is_some()
                    || !sibling_updates.is_empty()
                {
                    if new_session_cwd.is_some()
                        && checkout_exists_again_for_cwd(
                            state,
                            cwd.as_deref(),
                            project_id.as_deref(),
                            extra_hint,
                        )?
                    {
                        return Err(Error::worktree(
                            runner_core::protocol::WorktreeError::checkout_reappeared(),
                            "worktree checkout exists again; resume normally",
                        ));
                    }
                    if let Some(ref m) = mission {
                        if new_mission_cwd.is_some()
                            && checkout_exists_again_for_cwd(
                                state,
                                m.cwd.as_deref(),
                                m.project_id.as_deref().or(project_id.as_deref()),
                                None,
                            )?
                        {
                            return Err(Error::worktree(
                                runner_core::protocol::WorktreeError::checkout_reappeared(),
                                "worktree checkout exists again; resume normally",
                            ));
                        }
                        for (sid, _) in &sibling_updates {
                            if let Some(sibling) = sibling_rows.iter().find(|s| &s.id == sid)
                                && checkout_exists_again_for_cwd(
                                    state,
                                    sibling.cwd.as_deref(),
                                    sibling.project_id.as_deref().or(m.project_id.as_deref()),
                                    m.cwd.as_deref(),
                                )?
                            {
                                return Err(Error::worktree(
                                    runner_core::protocol::WorktreeError::checkout_reappeared(),
                                    "worktree checkout exists again; resume normally",
                                ));
                            }
                        }
                    }
                    let mut conn = state.db.get()?;
                    let tx = conn.transaction()?;
                    if let Some(ref target) = new_session_cwd {
                        repo::session::set_cwd(&tx, session_id, target)?;
                    }
                    if let Some((ref mid, ref target)) = new_mission_cwd {
                        repo::mission::set_cwd(&tx, mid, target)?;
                    }
                    for (sid, target) in sibling_updates {
                        repo::session::set_cwd(&tx, &sid, &target)?;
                    }
                    tx.commit()?;
                }
                has_mission_update
            } else {
                restore_missing_worktree_for_cwd(state, cwd.as_deref(), project_id.as_deref())
                    .map_err(|e| e.context("session_resume"))?;
                false
            }
        } else {
            false
        }
    };
    let emitter: Arc<dyn SessionEvents> = Arc::new(state.session_events());
    let spawned = state
        .sessions
        .resume_claimed_with_deadline(
            target_claim,
            session_id,
            cols,
            rows,
            &state.app_data_dir,
            state.db.clone(),
            emitter,
            true,
            false,
            resume_target_is_wsl.then_some(launch_deadline),
        )
        .map_err(|e| e.context("session_resume"))?;
    state.events.emit(
        "session/updated",
        &crate::session::manager::SessionUpdatedEvent {
            session_id: session_id.to_string(),
            mission_id: spawned.mission_id.clone(),
        },
    );
    if mission_changed {
        state.events.emit("mission/changed", &());
    }
    Ok(spawned)
}

pub fn session_restart(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<SpawnedSession> {
    let row = {
        let conn = state.db.get()?;
        repo::session::get_row(&conn, session_id)?
            .ok_or_else(|| Error::msg(format!("session not found: {session_id}")))?
    };
    let mission_id = row
        .mission_id
        .as_deref()
        .ok_or_else(|| Error::msg("only mission slots can be restarted"))?;
    let router = state
        .routers
        .get(mission_id)
        .ok_or_else(|| Error::msg("mission router is not mounted"))?;
    let restore_target = {
        let conn = state.db.get()?;
        if row.archived_at.is_none() {
            let (cwd, project_id, mission_archived) =
                effective_session_cwd_and_project(&conn, &row)?;
            if !mission_archived {
                Some((cwd, project_id))
            } else {
                None
            }
        } else {
            None
        }
    };
    let launch_deadline =
        std::time::Instant::now() + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT;
    let execution_target = row.execution_target();
    if let Some((cwd, project_id)) = restore_target {
        preflight_session_with_deadline(state, &execution_target, cwd.as_deref(), launch_deadline)
            .map_err(|e| e.context("session_restart"))?;
        restore_missing_worktree_for_cwd(state, cwd.as_deref(), project_id.as_deref())
            .map_err(|e| e.context("session_restart"))?;
    }
    let spawned = state
        .sessions
        .restart_with_deadline(
            session_id,
            cols,
            rows,
            &state.app_data_dir,
            state.db.clone(),
            Arc::new(state.session_events()),
            execution_target.is_wsl().then_some(launch_deadline),
        )
        .map_err(|error| error.context("session_restart"))?;
    if let Err(error) = router.record_slot_restart(
        &spawned.handle,
        session_id,
        row.agent_session_key.as_deref(),
    ) {
        let message = format!("@{} restarted, but its restart notification could not be recorded. Tell the crew to re-send its task and context. {error}", spawned.handle);
        log::warn!("session_restart: {message}");
        state.events.emit(
            "session/warning",
            &crate::session::manager::WarningEvent {
                session_id: session_id.to_owned(),
                mission_id: spawned.mission_id.clone(),
                kind: "slot_restart_notification_failed".into(),
                message,
            },
        );
    }
    state.events.emit(
        "session/updated",
        &SessionUpdatedEvent {
            session_id: session_id.to_string(),
            mission_id: spawned.mission_id.clone(),
        },
    );
    Ok(spawned)
}

pub fn session_fork(
    state: &AppCore,
    source_session_id: &str,
    title: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<SpawnedSession> {
    let fork_started_at = std::time::Instant::now();
    let fork_deadline = fork_started_at + runner_core::protocol::socket::FORK_REQUEST_TIMEOUT;
    if let Some((target, cwd)) = {
        let conn = state.db.get()?;
        repo::session::get_row(&conn, source_session_id)?
            .map(|row| (row.execution_target(), row.cwd))
    } {
        preflight_session_with_deadline(state, &target, cwd.as_deref(), fork_deadline)?;
    }
    let reg_guard = state.files.worktree_gate().read();
    let emitter: Arc<dyn SessionEvents> = Arc::new(state.session_events());
    let spawned = state
        .sessions
        .spawn_fork_with_hooks_and_start(
            source_session_id,
            title,
            cols,
            rows,
            &state.app_data_dir,
            state.db.clone(),
            emitter,
            fork_started_at,
            || {
                #[cfg(test)]
                state.files.worktree_gate().fire_before_registration();
            },
            move || drop(reg_guard),
        )
        .map_err(|error| error.context("session_fork"))?;
    log::info!(
        "session_fork: source={source_session_id} new={} cols={cols:?} rows={rows:?}",
        spawned.id
    );
    state.events.emit(
        "session/updated",
        &crate::session::manager::SessionUpdatedEvent {
            session_id: spawned.id.clone(),
            mission_id: None,
        },
    );
    Ok(spawned)
}

fn finish_launch_resume(conn: &mut rusqlite::Connection, session_id: &str) -> Result<()> {
    repo::session::finish_resume_on_launch(conn, session_id)?;
    // A shell can exit before its launch claim is released by this caller.
    if repo::session::effective_runtime(conn, session_id)?.as_deref() == Some("shell")
        && repo::session::get_row(conn, session_id)?
            .is_some_and(|row| row.status != SessionStatus::Running && !row.resume_on_launch)
    {
        close_shell_row(conn, session_id)?;
    }
    Ok(())
}

/// Settle an in-flight `RESUME_ON_LAUNCH_CLAIMED` row only if daemon shutdown
/// has not started, holding the shutdown read lock across the DB update so
/// `begin_shutdown()` cannot overtake the check before `stamp_shutdown_sessions`.
pub(crate) fn settle_launch_resume_claim(
    state: &AppCore,
    session_id: &str,
    close_exited_shell: bool,
) {
    let _ = state.sessions.run_unless_shutting_down(|| {
        #[cfg(test)]
        state.sessions.run_before_claim_finish_hook(session_id);
        match state.db.get() {
            Ok(mut conn) => {
                let result = if close_exited_shell {
                    finish_launch_resume(&mut conn, session_id)
                } else {
                    repo::session::finish_resume_on_launch(&conn, session_id)
                        .map(drop)
                        .map_err(Into::into)
                };
                if let Err(error) = result {
                    log::warn!(
                        "session_resume: launch claim update failed for {session_id}: {error}"
                    );
                }
            }
            Err(error) => {
                log::warn!(
                    "session_resume: launch claim connection failed for {session_id}: {error}"
                );
            }
        }
    });
}

pub fn session_resume_on_launch(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<SpawnedSession> {
    session_resume_on_launch_with_permit(state, session_id, cols, rows, None)
}

pub(crate) fn session_resume_on_launch_with_permit(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    permit: Option<&crate::session::manager::LaunchResumePermit>,
) -> Result<SpawnedSession> {
    let worker_deadline =
        state.sessions.deadline_now() + crate::daemon::resume::LAUNCH_RESUME_STALL_TIMEOUT;
    session_resume_on_launch_with_permit_and_worker_deadline(
        state,
        session_id,
        cols,
        rows,
        permit,
        worker_deadline,
    )
}

pub(crate) fn session_resume_on_launch_with_permit_and_worker_deadline(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    permit: Option<&crate::session::manager::LaunchResumePermit>,
    worker_deadline: std::time::Instant,
) -> Result<SpawnedSession> {
    let launch_deadline =
        std::time::Instant::now() + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT;
    session_resume_on_launch_with_permit_and_deadlines(
        state,
        session_id,
        cols,
        rows,
        permit,
        launch_deadline,
        worker_deadline,
    )
}

#[cfg(test)]
pub(crate) fn session_resume_on_launch_with_permit_and_deadline(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    permit: Option<&crate::session::manager::LaunchResumePermit>,
    launch_deadline: std::time::Instant,
) -> Result<SpawnedSession> {
    let worker_deadline =
        state.sessions.deadline_now() + crate::daemon::resume::LAUNCH_RESUME_STALL_TIMEOUT;
    session_resume_on_launch_with_permit_and_deadlines(
        state,
        session_id,
        cols,
        rows,
        permit,
        launch_deadline,
        worker_deadline,
    )
}

struct LaunchResumeEligibility {
    timestamps: crate::session::manager::LaunchResumeTimestamps,
    claimed_on_entry: bool,
}

#[allow(clippy::too_many_arguments)]
fn try_resume_on_launch_attempt(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    permit: Option<&crate::session::manager::LaunchResumePermit>,
    launch_deadline: std::time::Instant,
    worker_deadline: std::time::Instant,
    initial_eligibility: &mut Option<LaunchResumeEligibility>,
) -> Result<SpawnedSession> {
    if state.sessions.is_shutting_down() {
        return Err(Error::msg("runnerd is stopping"));
    }
    if permit.is_some_and(crate::session::manager::LaunchResumePermit::is_revoked)
        || state.sessions.deadline_now() >= worker_deadline
    {
        return Err(Error::msg("launch resume timed out"));
    }
    // Release the SQLite connection before touching the workspace filesystem so
    // a stalled volume cannot starve other resumes or shutdown stamping.
    let worktree_check = {
        let conn = state.db.get()?;
        let claimed = repo::session::is_resume_on_launch_claimed(&conn, session_id)?;
        if let Some(row) = repo::session::get_row(&conn, session_id)? {
            let target = row.execution_target();
            let (cwd, project_id, mission_archived) =
                effective_session_cwd_and_project(&conn, &row)?;
            let mission_not_running = match row.mission_id.as_deref() {
                Some(mid) => repo::mission::get(&conn, mid)?.is_none_or(|mission| {
                    mission.archived_at.is_some()
                        || mission.status != crate::model::MissionStatus::Running
                }),
                None => false,
            };
            if row.status == SessionStatus::Running {
                return Err(Error::msg(format!(
                    "session {session_id} is already running — attach instead"
                )));
            }
            if row.archived_at.is_some() {
                return Err(Error::msg(format!(
                    "session {session_id} is archived — un-archive before resuming"
                )));
            }
            if mission_archived || mission_not_running {
                return Err(Error::msg("mission is not running"));
            }
            let timestamps = crate::session::manager::LaunchResumeTimestamps {
                started_at: row.started_at,
                stopped_at: row.stopped_at,
            };
            if let Some(initial) = initial_eligibility.as_ref() {
                if initial.claimed_on_entry && !claimed {
                    return Err(Error::msg(format!(
                        "session {session_id} launch claim was already settled"
                    )));
                }
                if timestamps != initial.timestamps {
                    return Err(Error::msg(format!(
                        "session {session_id} changed state before automatic resume retry"
                    )));
                }
            } else {
                *initial_eligibility = Some(LaunchResumeEligibility {
                    timestamps,
                    claimed_on_entry: claimed,
                });
            }
            let project_cwd = match project_id.as_deref() {
                Some(id) => repo::project::get(&conn, id)?
                    .and_then(|p| p.cwd)
                    .map(std::path::PathBuf::from),
                None => None,
            };
            Some((
                target,
                cwd.filter(|cwd| !cwd.trim().is_empty()),
                project_cwd,
            ))
        } else if initial_eligibility.is_some() {
            return Err(Error::msg(format!("session not found: {session_id}")));
        } else {
            None
        }
    };
    let (wsl_deadline, missing_worktree_cwd) = match worktree_check {
        Some((target, cwd, project_cwd)) => {
            let wsl_deadline = target.is_wsl().then_some(launch_deadline);
            preflight_session_with_deadline(state, &target, cwd.as_deref(), launch_deadline)?;
            let missing = match cwd {
                Some(cwd) => state
                    .files
                    .check_missing_worktree_path_with_deadline(
                        std::path::Path::new(&cwd),
                        project_cwd.as_deref(),
                        Some(worker_deadline),
                    )?
                    .then_some(cwd),
                None => None,
            };
            (wsl_deadline, missing)
        }
        None => (None, None),
    };
    if state.sessions.is_shutting_down() {
        return Err(Error::msg("runnerd is stopping"));
    }
    if permit.is_some_and(crate::session::manager::LaunchResumePermit::is_revoked)
        || state.sessions.deadline_now() >= worker_deadline
    {
        return Err(Error::msg("launch resume timed out"));
    }
    if let Some(missing_cwd) = missing_worktree_cwd {
        return Err(Error::msg(format!(
            "working directory does not exist: {missing_cwd}"
        )));
    }
    let emitter: Arc<dyn SessionEvents> = Arc::new(state.session_events());
    state.sessions.resume_on_launch_with_options(
        session_id,
        cols,
        rows,
        &state.app_data_dir,
        state.db.clone(),
        emitter,
        crate::session::manager::LaunchResumeOptions {
            permit,
            wsl_deadline,
            launch_deadline: Some(worker_deadline),
            expected_timestamps: initial_eligibility.as_ref().map(|i| i.timestamps),
            require_launch_claim: initial_eligibility
                .as_ref()
                .is_some_and(|i| i.claimed_on_entry),
            automatic_resume: true,
        },
    )
}

pub(crate) fn session_resume_on_launch_with_permit_and_deadlines(
    state: &AppCore,
    session_id: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    permit: Option<&crate::session::manager::LaunchResumePermit>,
    launch_deadline: std::time::Instant,
    worker_deadline: std::time::Instant,
) -> Result<SpawnedSession> {
    log::info!("session_resume: session={session_id} cols={cols:?} rows={rows:?} automatic=true");
    if state.sessions.is_shutting_down() {
        return Err(Error::msg("runnerd is stopping").context("session_resume"));
    }
    let worker_started = state.sessions.deadline_now();
    let remaining_budget = worker_deadline.saturating_duration_since(worker_started);
    let retry_reserve = (remaining_budget / 5).min(std::time::Duration::from_secs(2));
    let retry_wait_deadline = worker_deadline
        .checked_sub(retry_reserve)
        .unwrap_or(worker_started);

    let result: Result<SpawnedSession> = (|| {
        let mut initial_eligibility: Option<LaunchResumeEligibility> = None;
        let mut retried_after_stall = false;
        for attempt in 0..=1 {
            match try_resume_on_launch_attempt(
                state,
                session_id,
                cols,
                rows,
                permit,
                launch_deadline,
                worker_deadline,
                &mut initial_eligibility,
            ) {
                Ok(spawned) => {
                    if retried_after_stall {
                        log::info!(
                            "session_resume: automatic resume recovered after transient path stall: session={session_id} elapsed_ms={}",
                            state
                                .sessions
                                .deadline_now()
                                .saturating_duration_since(worker_started)
                                .as_millis(),
                        );
                    }
                    return Ok(spawned);
                }
                Err(error) if attempt == 0 && error.is_path_unavailable() => {
                    if state.sessions.is_shutting_down() {
                        return Err(Error::msg("runnerd is stopping"));
                    }
                    let now = state.sessions.deadline_now();
                    if permit.is_some_and(crate::session::manager::LaunchResumePermit::is_revoked)
                        || now >= worker_deadline
                    {
                        return Err(Error::msg("launch resume timed out"));
                    }
                    let (stalled_path, stall_reason) = match &error {
                        Error::PathUnavailable { path, reason } => (path.clone(), *reason),
                        _ => return Err(error),
                    };
                    let wait_started = now;
                    let wait_budget_ms = retry_wait_deadline
                        .saturating_duration_since(wait_started)
                        .as_millis();
                    log::warn!(
                        "session_resume: automatic resume transient path stall: session={session_id} reason=\"{stall_reason}\" path={} elapsed_ms={} waiting_ms={wait_budget_ms}",
                        stalled_path.display(),
                        now.saturating_duration_since(worker_started).as_millis(),
                    );
                    #[cfg(test)]
                    state.sessions.run_on_path_stall_wait_hook(session_id);
                    match state.files.path_lookup().wait_until_free(
                        &stalled_path,
                        retry_wait_deadline,
                        || {
                            state.sessions.is_shutting_down()
                                || permit.is_some_and(
                                    crate::session::manager::LaunchResumePermit::is_revoked,
                                )
                                || state.sessions.deadline_now() >= worker_deadline
                        },
                    ) {
                        crate::files::path_lookup::PathClearWait::Cleared => {
                            #[cfg(test)]
                            state.sessions.run_before_path_stall_retry_hook(session_id);
                            if state.sessions.is_shutting_down() {
                                return Err(Error::msg("runnerd is stopping"));
                            }
                            let now = state.sessions.deadline_now();
                            if permit.is_some_and(
                                crate::session::manager::LaunchResumePermit::is_revoked,
                            ) || now >= worker_deadline
                            {
                                return Err(Error::msg("launch resume timed out"));
                            }
                            log::info!(
                                "session_resume: automatic resume retrying after transient path stall cleared: session={session_id} path={} waited_ms={} elapsed_ms={}",
                                stalled_path.display(),
                                now.saturating_duration_since(wait_started).as_millis(),
                                now.saturating_duration_since(worker_started).as_millis(),
                            );
                            retried_after_stall = true;
                        }
                        crate::files::path_lookup::PathClearWait::Cancelled => {
                            if state.sessions.is_shutting_down() {
                                return Err(Error::msg("runnerd is stopping"));
                            }
                            return Err(Error::msg("launch resume timed out"));
                        }
                        crate::files::path_lookup::PathClearWait::TimedOut => {
                            let now = state.sessions.deadline_now();
                            log::warn!(
                                "session_resume: automatic resume transient path stall did not clear before retry budget: session={session_id} path={} waited_ms={} elapsed_ms={}",
                                stalled_path.display(),
                                now.saturating_duration_since(wait_started).as_millis(),
                                now.saturating_duration_since(worker_started).as_millis(),
                            );
                            return Err(error);
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("bounded launch-resume retry loop exits on attempt 0 or 1")
    })();
    settle_launch_resume_claim(state, session_id, result.is_ok());
    let spawned = result.map_err(|error| {
        log::warn!("session_resume: automatic resume of {session_id} failed: {error}");
        error.context("session_resume")
    })?;
    state.events.emit(
        "session/updated",
        &crate::session::manager::SessionUpdatedEvent {
            session_id: session_id.to_string(),
            mission_id: spawned.mission_id.clone(),
        },
    );
    Ok(spawned)
}

pub fn session_take_resume_on_launch(state: &AppCore, session_id: &str) -> Result<bool> {
    let mut conn = state.db.get()?;
    Ok(repo::session::take_resume_on_launch_for_session(&mut conn, session_id)?.is_some())
}

/// Spawn a "direct chat" session for a role — a PTY with no parent
/// mission, no orchestrator, no event log (C8.5). Used by the Role
/// Detail page's "Chat now" button: the user picks a working directory
/// and gets a one-on-one terminal with the agent's CLI.
#[cfg(test)]
pub(crate) fn resolve_direct_start(
    conn: &rusqlite::Connection,
    role_id: &str,
    project_id: Option<&str>,
    cwd: Option<String>,
) -> Result<(Role, Option<String>, Option<String>)> {
    resolve_direct_start_in(
        conn,
        role_id,
        &ProjectScope::or_infer(project_id.map(str::to_owned)),
        cwd,
    )
}

/// Working-directory precedence is explicit `cwd`, project cwd, then the
/// role's own `working_dir`.
#[cfg(test)]
pub(crate) fn resolve_direct_start_in(
    conn: &rusqlite::Connection,
    role_id: &str,
    scope: &ProjectScope,
    cwd: Option<String>,
) -> Result<(Role, Option<String>, Option<String>)> {
    let role = role::get(conn, role_id)?;
    let cwd = match scope {
        ProjectScope::Project(_) => cwd,
        ProjectScope::Infer | ProjectScope::Root => cwd.or_else(|| role.working_dir.clone()),
    };
    let (project_id, cwd) = project::resolve_scope_in_conn(conn, scope, cwd)?;
    let cwd = cwd.or_else(|| role.working_dir.clone());
    Ok((role, project_id, cwd))
}

fn resolve_direct_start_in_with_worktree(
    state: &AppCore,
    role_id: &str,
    scope: &ProjectScope,
    cwd: Option<String>,
    worktree: Option<runner_core::protocol::WorktreeSpec>,
) -> Result<(Role, Option<String>, Option<String>)> {
    let (role, explicit_project_cwd) = {
        let conn = state.db.get()?;
        let role = role::get(&conn, role_id)?;
        let project_cwd = match scope {
            ProjectScope::Project(id) => project::get(&conn, id)?.cwd,
            ProjectScope::Infer | ProjectScope::Root => None,
        };
        (role, project_cwd)
    };
    let mut cwd = match scope {
        ProjectScope::Project(_) => cwd,
        ProjectScope::Infer | ProjectScope::Root => cwd.or_else(|| role.working_dir.clone()),
    };
    if let Some(spec) = worktree {
        let explicit_dir = match scope {
            ProjectScope::Project(_) => cwd.as_deref(),
            ProjectScope::Infer | ProjectScope::Root => cwd
                .as_deref()
                .filter(|dir| role.working_dir.as_deref() != Some(*dir)),
        };
        let base_dir = crate::files::worktree::resolve_worktree_base_dir(
            explicit_dir,
            explicit_project_cwd.as_deref(),
            role.working_dir.as_deref(),
        )?;
        let created = state
            .files
            .worktree_create(base_dir, &spec.branch, spec.base.as_deref())?;
        cwd = Some(created.path.to_string_lossy().into_owned());
    }
    let (project_id, cwd) = project::resolve_scope(&state.db, &state.files, scope, cwd)?;
    let cwd = cwd.or_else(|| role.working_dir.clone());
    Ok((role, project_id, cwd))
}

/// Options for starting a direct chat session (role-backed or runtime-direct)
/// through [`session_start_direct`].
#[derive(Debug, Clone)]
pub struct DirectLaunch {
    /// Role ID for a role-backed chat; `None` starts a role-free runtime chat.
    pub role_id: Option<String>,
    /// Raw runtime name: overrides the role's runtime when `role_id` is `Some`,
    /// or selects the runtime directly when `role_id` is `None`.
    pub runtime: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<CodexSpeed>,
    pub scope: ProjectScope,
    pub cwd: Option<String>,
    pub worktree: Option<runner_core::protocol::WorktreeSpec>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub initial_prompt: Option<String>,
    /// Optional explicit execution-target override (CLI `--target`, #988).
    pub execution_target: Option<runner_core::wsl_paths::TargetOverride>,
}

impl Default for DirectLaunch {
    fn default() -> Self {
        Self {
            role_id: None,
            runtime: None,
            model: None,
            effort: None,
            speed: None,
            scope: ProjectScope::Infer,
            cwd: None,
            worktree: None,
            cols: None,
            rows: None,
            initial_prompt: None,
            execution_target: None,
        }
    }
}

pub(crate) fn reject_cross_distro_cwd(
    target: &runner_core::wsl_paths::ExecutionTarget,
    cwd: Option<&str>,
) -> Result<()> {
    let Some(target_distro) = target.wsl_distro() else {
        return Ok(());
    };
    let Some(cwd) = cwd.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(());
    };
    if let Some(unc) = runner_core::wsl_paths::parse_wsl_unc(cwd) {
        if !unc.distro.eq_ignore_ascii_case(target_distro) {
            return Err(Error::wsl(format!(
                "Project folder `{cwd}` belongs to WSL distribution `{}`, not `{target_distro}`.",
                unc.distro
            )));
        }
    }
    Ok(())
}

// A WSL target already boots the distro owning its UNC cwd. Probing that cwd
// again as the current default user would run the wrong user's login scripts.
fn preflight_session_with_deadline(
    state: &AppCore,
    target: &runner_core::wsl_paths::ExecutionTarget,
    cwd: Option<&str>,
    deadline: std::time::Instant,
) -> Result<()> {
    reject_cross_distro_cwd(target, cwd)?;
    if target.is_wsl() {
        state
            .wsl
            .preflight_for_target_with_deadline(&state.db, target, deadline)?;
        Ok(())
    } else {
        state
            .wsl
            .preflight_for_cwd_with_deadline(&state.db, cwd, deadline)
    }
}

/// Resolves the effective base working directory using the exact precedence
/// (`explicit cwd` → `ProjectScope::Project(id).cwd` → `role.working_dir`) used
/// by worktree creation so WSL translation checks cover project-only launches
/// before creating any worktree checkout (#988 SF-2).
fn effective_direct_base_cwd(
    state: &AppCore,
    scope: &ProjectScope,
    cwd: Option<&str>,
    role_working_dir: Option<&str>,
) -> Result<Option<String>> {
    let explicit_cwd = cwd.map(str::trim).filter(|c| !c.is_empty());
    if let Some(dir) = explicit_cwd {
        return Ok(Some(dir.to_owned()));
    }
    if let ProjectScope::Project(project_id) = scope {
        let conn = state.db.get()?;
        if let Some(project_cwd) = repo::project::get(&conn, project_id)?
            .and_then(|project| project.cwd)
            .filter(|c| !c.trim().is_empty())
        {
            return Ok(Some(project_cwd));
        }
    }
    Ok(role_working_dir
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_owned))
}

/// Verifies WSL2 cwd translation, interop, and bundled Windows sidecar once
/// before creating worktrees or inserting project rows (#988 SF-2).
fn verify_wsl_before_side_effects(
    state: &AppCore,
    target: &runner_core::wsl_paths::ExecutionTarget,
    cwd: Option<&str>,
    deadline: std::time::Instant,
) -> Result<()> {
    let runner_core::wsl_paths::ExecutionTarget::Wsl2 { distro, user } = target else {
        return Ok(());
    };
    if let Some(host_cwd) = cwd.map(str::trim).filter(|c| !c.is_empty()) {
        state
            .wsl
            .host_to_linux_with_deadline(distro, host_cwd, deadline)?;
    }
    let sidecar_windows = state
        .app_data_dir
        .join("bin")
        .join(runner_core::cli_install::AGENT_DEST_BIN_NAME);
    state
        .wsl
        .verify_interop_with_deadline(distro, user, &sidecar_windows, deadline)?;
    Ok(())
}

fn preflight_scope_cwd_with_deadline(
    state: &AppCore,
    target: &runner_core::wsl_paths::ExecutionTarget,
    scope: &ProjectScope,
    cwd: Option<&str>,
    deadline: std::time::Instant,
) -> Result<()> {
    reject_cross_distro_cwd(target, cwd)?;
    state
        .wsl
        .preflight_for_cwd_with_deadline(&state.db, cwd, deadline)?;
    if let ProjectScope::Project(project_id) = scope {
        let project_cwd = {
            let conn = state.db.get()?;
            repo::project::get(&conn, project_id)?.and_then(|project| project.cwd)
        };
        reject_cross_distro_cwd(target, project_cwd.as_deref())?;
        state
            .wsl
            .preflight_for_cwd_with_deadline(&state.db, project_cwd.as_deref(), deadline)?;
    }
    Ok(())
}

/// Enforces the SF-2 direct-launch ordering boundary: resolves the effective
/// base cwd, preflights any WSL scope cwd, and runs `verify_wsl` BEFORE calling
/// `create_side_effects` (worktree creation, project creation, or session spawn).
#[allow(clippy::too_many_arguments)]
fn run_direct_launch_preflight_then_create<T>(
    state: &AppCore,
    target: runner_core::wsl_paths::ExecutionTarget,
    scope: &ProjectScope,
    cwd: Option<String>,
    role_working_dir: Option<&str>,
    deadline: std::time::Instant,
    verify_wsl: impl FnOnce(
        &AppCore,
        &runner_core::wsl_paths::ExecutionTarget,
        Option<&str>,
        std::time::Instant,
    ) -> Result<()>,
    create_side_effects: impl FnOnce(
        runner_core::wsl_paths::ExecutionTarget,
        Option<String>,
    ) -> Result<T>,
) -> Result<T> {
    let effective_base_cwd =
        effective_direct_base_cwd(state, scope, cwd.as_deref(), role_working_dir)?;
    preflight_scope_cwd_with_deadline(
        state,
        &target,
        scope,
        effective_base_cwd.as_deref(),
        deadline,
    )?;
    verify_wsl(state, &target, effective_base_cwd.as_deref(), deadline)?;
    create_side_effects(target, cwd)
}

pub fn session_start_direct(
    state: &AppCore,
    launch: DirectLaunch,
) -> Result<StartDirectSessionOutput> {
    let DirectLaunch {
        role_id,
        runtime,
        model,
        effort,
        speed,
        scope,
        cwd,
        worktree,
        cols,
        rows,
        initial_prompt,
        execution_target,
    } = launch;
    match (role_id, runtime) {
        (Some(role_id), runtime) => {
            let (effective_runtime, role_working_dir) = {
                let conn = state.db.get()?;
                let role = role::get(&conn, &role_id)?;
                let rt_key = runtime
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&role.runtime)
                    .to_owned();
                (rt_key, role.working_dir)
            };
            let launch_deadline = std::time::Instant::now()
                + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT;
            let resolved_target = if let Some(rt) = Runtime::parse(&effective_runtime) {
                state
                    .wsl
                    .resolve_launch_target_with_deadline(
                        &state.db,
                        rt,
                        execution_target,
                        launch_deadline,
                    )?
                    .0
            } else {
                runner_core::wsl_paths::ExecutionTarget::Native
            };
            run_direct_launch_preflight_then_create(
                state,
                resolved_target,
                &scope,
                cwd,
                role_working_dir.as_deref(),
                launch_deadline,
                verify_wsl_before_side_effects,
                |resolved_target, cwd| {
                    let reg_guard = state.files.worktree_gate().read();
                    let (role, project_id, cwd) = resolve_direct_start_in_with_worktree(
                        state, &role_id, &scope, cwd, worktree,
                    )?;
                    #[cfg(test)]
                    state.files.worktree_gate().fire_before_registration();
                    let first_turn = crate::router::prompt::compose_direct_first_turn(
                        role.system_prompt.as_deref(),
                    );
                    let emitter: Arc<dyn SessionEvents> = Arc::new(state.session_events());
                    let wsl_deadline = resolved_target.is_wsl().then_some(launch_deadline);
                    let session = state
                        .sessions
                        .spawn_direct_after_insert(
                            &role,
                            crate::session::manager::DirectLaunch {
                                runtime_override: runtime,
                                model_override: model,
                                effort_override: effort,
                                speed_override: speed,
                                project_id: project_id.clone(),
                                cwd: cwd.clone(),
                                cols,
                                rows,
                                first_turn,
                                initial_prompt,
                                runtime_direct: false,
                                execution_target: resolved_target,
                                wsl_deadline,
                            },
                            &state.app_data_dir,
                            state.db.clone(),
                            emitter,
                            move || drop(reg_guard),
                        )
                        .map_err(|e| e.context("session_start_direct"))?;
                    crate::ops::onboarding::mark_completed_on_activity(state)?;
                    Ok(StartDirectSessionOutput {
                        session,
                        project_id,
                        cwd,
                    })
                },
            )
        }
        (None, Some(runtime)) => {
            let mut role =
                runtime_direct_role(&runtime, None, model.as_deref(), effort.as_deref())?;
            if crate::runtimes::for_key(&runtime)
                .capabilities()
                .codex_speed
            {
                role.codex_speed = speed;
            }
            let launch_deadline = std::time::Instant::now()
                + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT;
            let resolved_target = if let Some(rt) = Runtime::parse(&role.runtime) {
                state
                    .wsl
                    .resolve_launch_target_with_deadline(
                        &state.db,
                        rt,
                        execution_target,
                        launch_deadline,
                    )?
                    .0
            } else {
                runner_core::wsl_paths::ExecutionTarget::Native
            };
            run_direct_launch_preflight_then_create(
                state,
                resolved_target,
                &scope,
                cwd,
                None,
                launch_deadline,
                verify_wsl_before_side_effects,
                |resolved_target, cwd| {
                    let reg_guard = state.files.worktree_gate().read();
                    let cwd = resolve_worktree_before_start(state, &scope, cwd, worktree)?;
                    let (project_id, cwd) =
                        project::resolve_scope(&state.db, &state.files, &scope, cwd)?;
                    #[cfg(test)]
                    state.files.worktree_gate().fire_before_registration();
                    let emitter: Arc<dyn SessionEvents> = Arc::new(state.session_events());
                    let wsl_deadline = resolved_target.is_wsl().then_some(launch_deadline);
                    let session = state
                        .sessions
                        .spawn_direct_after_insert(
                            &role,
                            crate::session::manager::DirectLaunch {
                                project_id: project_id.clone(),
                                cwd: cwd.clone(),
                                cols,
                                rows,
                                initial_prompt,
                                runtime_direct: true,
                                execution_target: resolved_target,
                                wsl_deadline,
                                ..Default::default()
                            },
                            &state.app_data_dir,
                            state.db.clone(),
                            emitter,
                            move || drop(reg_guard),
                        )
                        .map_err(|e| e.context("session_start_runtime"))?;
                    if role.runtime != Runtime::Shell.key() {
                        crate::ops::onboarding::mark_completed_on_activity(state)?;
                    }
                    state.events.emit(
                        "session/updated",
                        &serde_json::json!({ "session_id": session.id }),
                    );
                    Ok(StartDirectSessionOutput {
                        session,
                        project_id,
                        cwd,
                    })
                },
            )
        }
        (None, None) => Err(Error::msg("one of role_id or runtime is required")),
    }
}

fn resolve_shell_command(shell: Option<String>) -> Result<String> {
    let shell = crate::shell_path::configured_shell(shell);
    #[cfg(target_os = "linux")]
    {
        shell
            .or_else(crate::shell_path::account_login_shell)
            .ok_or_else(|| Error::msg("Cannot determine the account login shell"))
    }
    #[cfg(not(target_os = "linux"))]
    Ok(shell.unwrap_or_else(|| {
        #[cfg(unix)]
        {
            "/bin/zsh".to_string()
        }
        #[cfg(windows)]
        {
            windows_shell_command(
                &std::env::var("PATH").unwrap_or_default(),
                std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string()),
            )
        }
    }))
}

#[cfg(windows)]
fn windows_shell_command(path: &str, comspec: String) -> String {
    ["pwsh.exe", "powershell.exe"]
        .into_iter()
        .find_map(|command| crate::runtime_status::find_executable(command, path))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or(comspec)
}

/// Spawn the user's configured login shell for a caller that may pass only a
/// directory: without `project_id`, the project is inferred from `cwd`.
fn resolve_worktree_before_start(
    state: &AppCore,
    scope: &ProjectScope,
    cwd: Option<String>,
    worktree: Option<runner_core::protocol::WorktreeSpec>,
) -> Result<Option<String>> {
    let explicit_project_cwd = match scope {
        ProjectScope::Project(id) => {
            let conn = state.db.get()?;
            project::get(&conn, id)?.cwd
        }
        ProjectScope::Infer | ProjectScope::Root => None,
    };
    let Some(spec) = worktree else {
        return Ok(cwd);
    };
    let base_dir = crate::files::worktree::resolve_worktree_base_dir(
        cwd.as_deref(),
        explicit_project_cwd.as_deref(),
        None,
    )?;
    let created = state
        .files
        .worktree_create(base_dir, &spec.branch, spec.base.as_deref())?;
    Ok(Some(created.path.to_string_lossy().into_owned()))
}

pub fn session_start_shell(
    state: &AppCore,
    project_id: Option<String>,
    cwd: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<SpawnedSession> {
    session_start_shell_in(
        state,
        ProjectScope::or_infer(project_id),
        cwd,
        cols,
        rows,
        None,
    )
}

/// Spawn the user's configured login shell as a runtime-only direct session
/// for a terminal pane. An explicit cwd wins over the project's directory;
/// no agent prompt, hooks, Role bus environment, or bundled CLI is added.
pub fn session_start_shell_in(
    state: &AppCore,
    scope: ProjectScope,
    cwd: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    worktree: Option<runner_core::protocol::WorktreeSpec>,
) -> Result<SpawnedSession> {
    session_start_shell_in_output(state, scope, cwd, cols, rows, worktree).map(|out| out.session)
}

pub(crate) fn session_start_shell_in_output(
    state: &AppCore,
    scope: ProjectScope,
    cwd: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    worktree: Option<runner_core::protocol::WorktreeSpec>,
) -> Result<StartDirectSessionOutput> {
    let command = resolve_shell_command(std::env::var("SHELL").ok())?;
    preflight_scope_cwd_with_deadline(
        state,
        &runner_core::wsl_paths::ExecutionTarget::Native,
        &scope,
        cwd.as_deref(),
        std::time::Instant::now() + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT,
    )?;
    let reg_guard = state.files.worktree_gate().read();
    let cwd = resolve_worktree_before_start(state, &scope, cwd, worktree)?;
    let (project_id, cwd) = project::resolve_scope(&state.db, &state.files, &scope, cwd)?;
    #[cfg(test)]
    state.files.worktree_gate().fire_before_registration();
    let emitter: Arc<dyn SessionEvents> = Arc::new(state.session_events());
    let spawned = state
        .sessions
        .spawn_terminal(
            crate::session::manager::TerminalLaunch {
                command,
                project_id: project_id.clone(),
                cwd: cwd.clone(),
                size: cols.zip(rows),
            },
            &state.app_data_dir,
            state.db.clone(),
            emitter,
            move || drop(reg_guard),
        )
        .map_err(|e| Error::msg(format!("session_start_shell: {e}")))?;
    state.events.emit(
        "session/updated",
        &serde_json::json!({ "session_id": spawned.id }),
    );
    Ok(StartDirectSessionOutput {
        session: spawned,
        project_id,
        cwd,
    })
}

pub fn session_stop(state: &AppCore, session_id: &str) -> Result<()> {
    let conn = state.db.get()?;
    if crate::repo::session::get_row_tolerant(&conn, session_id)?.is_none() {
        return Err(Error::msg(format!("session not found: {session_id}")));
    }
    drop(conn);
    session_kill(state, session_id)
}

pub fn session_archive_direct(state: &AppCore, session_id: &str) -> Result<()> {
    session_archive_direct_with_missions(state, session_id, false).map(|_| ())
}

pub fn session_archive_direct_with_missions(
    state: &AppCore,
    session_id: &str,
    with_missions: bool,
) -> Result<Vec<String>> {
    let direct = match session_get(state, session_id)? {
        Some(direct) => direct,
        None => {
            let conn = state.db.get()?;
            return match crate::repo::session::get_row_tolerant(&conn, session_id)? {
                Some(_) => Err(crate::error::Error::msg(format!(
                    "session {session_id} is mission-scoped; only direct chats can be archived"
                ))),
                None => Err(crate::error::Error::msg(format!(
                    "session not found: {session_id}"
                ))),
            };
        }
    };
    if crate::model::Runtime::parse(&direct.agent_runtime)
        .is_some_and(crate::model::Runtime::is_shell)
    {
        return Err(crate::error::Error::msg(format!(
            "session {session_id} is a terminal; terminals close rather than archive"
        )));
    }
    let linked_missions = if with_missions {
        let conn = state.db.get()?;
        crate::repo::mission::list_linked(&conn, session_id)?
    } else {
        Vec::new()
    };
    if direct.status == crate::model::SessionStatus::Running {
        session_kill(state, session_id)?;
        if !state
            .sessions
            .live_session_ids()
            .iter()
            .any(|live| live == session_id)
        {
            let conn = state.db.get()?;
            if crate::repo::session::get_row_tolerant(&conn, session_id)?
                .is_some_and(|row| row.status == crate::model::SessionStatus::Running)
            {
                crate::repo::session::set_exit_status(
                    &conn,
                    session_id,
                    crate::model::SessionStatus::Stopped,
                    chrono::Utc::now(),
                )?;
            }
        }
    }
    session_archive(state, session_id)?;
    let mut archived_mission_ids = Vec::with_capacity(linked_missions.len());
    for mission in linked_missions {
        match crate::daemon::block_on(crate::ops::mission::mission_archive_impl(
            state,
            mission.id.clone(),
        )) {
            Ok(archived) => {
                state.events.emit(
                    "mission/changed",
                    &serde_json::json!({ "mission_id": archived.id }),
                );
                archived_mission_ids.push(archived.id);
            }
            Err(error) => {
                if !crate::ops::mission::mission_get(state, &mission.id)
                    .is_ok_and(|row| row.archived_at.is_some())
                {
                    return Err(error);
                }
            }
        }
    }
    Ok(archived_mission_ids)
}

pub fn session_start_chat(
    state: &AppCore,
    args: runner_core::protocol::StartDirectSessionArgs,
) -> Result<StartDirectSessionOutput> {
    let scope = args
        .scope
        .unwrap_or_else(|| ProjectScope::or_infer(args.project_id));
    session_start_direct(
        state,
        DirectLaunch {
            role_id: args.role_id,
            runtime: args.runtime.map(|runtime| runtime.to_string()),
            model: args.model,
            effort: args.effort,
            speed: args.speed,
            scope,
            cwd: args.cwd,
            worktree: args.worktree,
            cols: args.cols,
            rows: args.rows,
            initial_prompt: args.initial_prompt,
            execution_target: args.execution_target,
        },
    )
}

pub fn session_list_with_activity(state: &AppCore) -> Result<Vec<serde_json::Value>> {
    let sessions = session_list_recent_direct(state)?;
    let statuses = state.sessions.status_snapshot();
    Ok(sessions
        .into_iter()
        .map(|session| {
            let activity = statuses
                .get(&session.session_id)
                .map(|status| status.observation.activity)
                .unwrap_or_default();
            let mut value = serde_json::to_value(session).expect("session row serializes");
            value["activity"] = serde_json::json!(activity);
            value
        })
        .collect())
}

pub(crate) mod pane_io;
pub use pane_io::{
    mission_link_scoped, session_archive_scoped, session_capture, session_fork_scoped,
    session_list_scoped, session_pin_scoped, session_rename_scoped, session_resolve_live,
    session_restart_scoped, session_resume_scoped, session_send, session_send_key,
    session_show_scoped, session_start_scoped, session_stop_scoped, session_unarchive_scoped,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod client_tests;

#[cfg(test)]
mod launch_definition_output_tests;

#[cfg(test)]
mod wsl_direct_preflight_tests {
    use super::*;
    use runner_core::wsl_paths::ExecutionTarget;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn direct_launch_ordering_verifies_project_cwd_before_side_effects_and_reuses_cache() {
        let data_dir = tempfile::tempdir().unwrap();
        let state = crate::test_support::test_core_in(data_dir.path().to_path_buf());

        let conn = state.db.get().unwrap();
        let smb_project =
            repo::project::create(&conn, "SMB Share", Some(r"\\fileserver\share\repo")).unwrap();
        let win_project =
            repo::project::create(&conn, "Win Repo", Some(r"C:\Users\alice\repo")).unwrap();
        drop(conn);

        let target = ExecutionTarget::Wsl2 {
            distro: "Ubuntu".into(),
            user: "alice".into(),
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);

        // 1. Failing verification at the actual launch ordering boundary receives the
        //    project-supplied cwd and prevents side effects (worktree/project creation)
        //    from running at all — without touching git or host WSL (SF-2).
        let created = AtomicBool::new(false);
        let mut seen_cwd = None;
        let err = run_direct_launch_preflight_then_create(
            &state,
            target.clone(),
            &ProjectScope::Project(win_project.id.clone()),
            None,
            None,
            deadline,
            |_, _, cwd, _| {
                seen_cwd = cwd.map(str::to_owned);
                Err(Error::wsl("simulated interop failure"))
            },
            |_, _| {
                created.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("simulated interop failure"), "{err}");
        assert_eq!(seen_cwd.as_deref(), Some(r"C:\Users\alice\repo"));
        assert!(
            !created.load(Ordering::SeqCst),
            "side effects must never run when WSL verification fails"
        );

        // 2. Passing verification executes strictly before side effects.
        let order = std::cell::RefCell::new(Vec::new());
        run_direct_launch_preflight_then_create(
            &state,
            target.clone(),
            &ProjectScope::Project(win_project.id.clone()),
            None,
            None,
            deadline,
            |_, _, cwd, _| {
                assert_eq!(cwd, Some(r"C:\Users\alice\repo"));
                order.borrow_mut().push("verify");
                Ok(())
            },
            |_, _| {
                order.borrow_mut().push("create");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(*order.borrow(), vec!["verify", "create"]);

        // 3. Real `verify_wsl_before_side_effects` on an isolated `WslService` rejects
        //    an untranslatable SMB share before side effects without calling wsl.exe.
        let created_smb = AtomicBool::new(false);
        let err = run_direct_launch_preflight_then_create(
            &state,
            target,
            &ProjectScope::Project(smb_project.id.clone()),
            None,
            None,
            deadline,
            verify_wsl_before_side_effects,
            |_, _| {
                created_smb.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("fileserver")
                || err.contains("cannot be translated")
                || err.contains("WSL"),
            "expected untranslatable path error, got: {err}"
        );
        assert!(!created_smb.load(Ordering::SeqCst));

        // 4. `translated_paths` cache hit returns a cached mapping for a path that
        //    pure translation cannot resolve (and even with an expired deadline),
        //    and fails again once `forget_distro_env` evicts the cache (SF-2).
        let unresolvable = r"\\untranslatable\custom\repo";
        assert!(state
            .wsl
            .host_to_linux_with_deadline("Ubuntu", unresolvable, deadline)
            .is_err());
        state
            .wsl
            .seed_translated_path_for_test("Ubuntu", unresolvable, "/mnt/custom/repo");
        let expired = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        assert_eq!(
            state
                .wsl
                .host_to_linux_with_deadline("Ubuntu", unresolvable, expired)
                .unwrap(),
            "/mnt/custom/repo"
        );
        state.wsl.forget_distro_env("Ubuntu");
        assert!(state
            .wsl
            .host_to_linux_with_deadline("Ubuntu", unresolvable, deadline)
            .is_err());
    }

    #[test]
    fn session_resume_on_launch_preserves_permit_revocation_and_shared_deadline() {
        let data_dir = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let state = crate::test_support::test_core_in(data_dir.path().to_path_buf());
        let now = "2026-12-20T00:00:00Z";
        let cmd = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        {
            let conn = state.db.get().unwrap();
            conn.execute(
                "INSERT INTO roles (id, handle, display_name, runtime, command, created_at, updated_at)
                 VALUES ('r-launch', 'shell', 'Shell', 'shell', ?1, ?2, ?2)",
                rusqlite::params![cmd, now],
            )
            .unwrap();
            let mut row =
                crate::repo::session::SessionRowDb::new_running("sess-launch-permit".into());
            row.role_id = Some("r-launch".into());
            row.cwd = Some(workspace.path().to_string_lossy().into_owned());
            row.status = SessionStatus::Stopped;
            row.agent_runtime = Some("shell".into());
            row.agent_command = Some(cmd.into());
            row.launch_definition = Some(crate::test_support::session_definition("shell", cmd));
            crate::repo::session::insert(&conn, &row).unwrap();
        }

        // Revoked permit still rejects immediately.
        let permit = crate::session::manager::LaunchResumePermit::new();
        assert!(permit.try_revoke());
        let err = session_resume_on_launch_with_permit_and_deadline(
            &state,
            "sess-launch-permit",
            Some(80),
            Some(24),
            Some(&permit),
            std::time::Instant::now() + std::time::Duration::from_secs(30),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("launch resume timed out"), "{err}");
        assert!(!state.sessions.session_live("sess-launch-permit"));
    }
}
