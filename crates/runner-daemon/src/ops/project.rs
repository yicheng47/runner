use crate::error::{Error, Result};
use crate::model::{MissionStatus, SessionStatus};
use crate::repo;
use crate::repo::project::ProjectRow;
use crate::session::manager::{SessionEvents, SessionUpdatedEvent};
use crate::AppCore;

fn clean_value(value: String, label: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::msg(format!("project {label} cannot be empty")));
    }
    Ok(value.to_owned())
}

fn validate_optional_cwd(state: &AppCore, cwd: Option<String>) -> Result<Option<String>> {
    let Some(cwd) = runner_core::protocol::project::normalize_optional_cwd(cwd) else {
        return Ok(None);
    };
    let cwd_path = std::path::Path::new(&cwd);
    if !cwd_path.is_absolute() {
        return Err(Error::msg(
            "cwd must be an absolute path to an existing directory",
        ));
    }
    let check_path = cwd_path.to_path_buf();
    let is_dir = state.files.path_lookup().run(cwd_path, move |_| {
        Ok(std::fs::metadata(&check_path).is_ok_and(|metadata| metadata.is_dir()))
    })?;
    if !is_dir {
        return Err(Error::msg(
            "cwd must be an absolute path to an existing directory",
        ));
    }
    Ok(Some(cwd))
}

fn emit_changed(state: &AppCore) {
    state.events.emit("project/changed", &serde_json::json!({}));
}

pub fn list(conn: &rusqlite::Connection) -> Result<Vec<ProjectRow>> {
    Ok(repo::project::list(conn)?)
}

pub fn get(conn: &rusqlite::Connection, id: &str) -> Result<ProjectRow> {
    repo::project::get(conn, id)?.ok_or_else(|| Error::msg(format!("project not found: {id}")))
}

#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct LiveMembers {
    pub session_ids: Vec<String>,
    pub mission_ids: Vec<String>,
}

pub(crate) fn live_members(conn: &rusqlite::Connection, id: &str) -> Result<LiveMembers> {
    get(conn, id)?;
    let Some(node) = repo::node::find_by_ref(conn, repo::node::NodeType::Project, id)? else {
        return Ok(LiveMembers::default());
    };
    let children = crate::ops::node::container_children(conn, &node.id)?;
    let mut session_ids = Vec::new();
    for session_id in children.session_ids {
        if repo::session::get_row(conn, &session_id)?
            .is_some_and(|row| row.status == SessionStatus::Running)
        {
            session_ids.push(session_id);
        }
    }
    let mission_ids = children
        .missions
        .into_iter()
        .filter(|(_, status)| *status == MissionStatus::Running)
        .map(|(id, _)| id)
        .collect();
    Ok(LiveMembers {
        session_ids,
        mission_ids,
    })
}

pub use runner_core::protocol::project::ProjectDeleteOutcome;

pub use runner_core::protocol::project::ProjectScope;

/// Decide the project and working directory of a new session or mission.
/// `Root` never consults the directory. Snapshots project rows from SQLite and
/// drops the connection before any filesystem work runs.
pub(crate) fn resolve_scope(
    db: &crate::db::DbPool,
    files: &crate::files::FilesService,
    scope: &ProjectScope,
    cwd: Option<String>,
) -> Result<(Option<String>, Option<String>)> {
    let projects = match scope {
        ProjectScope::Root => return Ok((None, cwd)),
        ProjectScope::Project(id) => vec![get(&*db.get()?, id)?],
        ProjectScope::Infer => repo::project::list(&*db.get()?)?,
    };
    resolve_scope_from_projects(&projects, Some(files), scope, cwd)
}

pub(crate) fn resolve_scope_from_projects(
    projects: &[ProjectRow],
    files: Option<&crate::files::FilesService>,
    scope: &ProjectScope,
    cwd: Option<String>,
) -> Result<(Option<String>, Option<String>)> {
    match scope {
        ProjectScope::Root => Ok((None, cwd)),
        ProjectScope::Project(id) => {
            let p = projects
                .iter()
                .find(|p| p.id == *id)
                .ok_or_else(|| Error::msg(format!("project not found: {id}")))?;
            Ok((Some(p.id.clone()), cwd.or_else(|| p.cwd.clone())))
        }
        ProjectScope::Infer => {
            let Some(cwd_str) = cwd.as_deref() else {
                return Ok((None, None));
            };
            let mut id = find_project_in_snapshot(projects, files, cwd_str)?;
            if id.is_none() {
                if let Some(main) = files
                    .map(|f| f.linked_main_checkout(std::path::Path::new(cwd_str)))
                    .transpose()?
                    .flatten()
                {
                    id = find_project_in_snapshot(projects, files, &main.to_string_lossy())?;
                }
            }
            Ok((id, cwd))
        }
    }
}

const MAX_CONCURRENT_PROJECT_PROBES: usize = 16;

fn find_project_in_snapshot(
    projects: &[ProjectRow],
    files: Option<&crate::files::FilesService>,
    cwd: &str,
) -> Result<Option<String>> {
    if projects.is_empty() {
        return Ok(None);
    }
    if runner_core::app_paths::is_wsl_unc_lexical(cwd) {
        let bound: Vec<&ProjectRow> = projects.iter().filter(|p| p.cwd.is_some()).collect();
        return Ok(runner_core::protocol::project::deepest_folder_of(
            bound.iter().map(|p| p.cwd.as_deref().unwrap()),
            cwd,
            false,
        )
        .map(|i| bound[i].id.clone()));
    }
    let Some(files) = files else {
        let bound: Vec<&ProjectRow> = projects.iter().filter(|p| p.cwd.is_some()).collect();
        return Ok(runner_core::protocol::project::deepest_folder_of(
            bound.iter().map(|p| p.cwd.as_deref().unwrap()),
            cwd,
            true,
        )
        .map(|i| bound[i].id.clone()));
    };
    let target = std::path::Path::new(cwd);
    let owned = target.to_path_buf();
    let resolved_target = files.path_lookup.run(target, move |_| {
        #[cfg(any(test, feature = "test-support"))]
        runner_core::app_paths::test_hooks::record_fs_syscall("find_project_in_snapshot", &owned);
        Ok(owned.canonicalize().ok())
    })?;

    // Deduplicate only exact stored path strings so case-sensitive directories
    // on Windows (where the gate's admission key ASCII-folds) never share a
    // canonicalized result across distinct spellings.
    // Skip saved WSL UNC projects when matching a native path so inferring a
    // native folder never probes `\\wsl.localhost\...` and wakes a stopped distro.
    let mut unique_paths: Vec<std::path::PathBuf> = Vec::new();
    let mut path_to_probe: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    let project_probe_idx: Vec<Option<usize>> = projects
        .iter()
        .map(|project| {
            let project_cwd = project.cwd.as_deref()?;
            if runner_core::app_paths::is_wsl_unc_lexical(project_cwd) {
                return None;
            }
            let probe_idx = *path_to_probe.entry(project_cwd).or_insert_with(|| {
                let idx = unique_paths.len();
                unique_paths.push(std::path::PathBuf::from(project_cwd));
                idx
            });
            Some(probe_idx)
        })
        .collect();

    let resolved_folders: Vec<Option<std::path::PathBuf>> = files
        .path_lookup
        .run_many(
            &unique_paths,
            None,
            MAX_CONCURRENT_PROJECT_PROBES,
            |folder, _| {
                #[cfg(any(test, feature = "test-support"))]
                runner_core::app_paths::test_hooks::record_fs_syscall(
                    "find_project_in_snapshot",
                    folder,
                );
                Ok(folder.canonicalize().ok())
            },
        )
        .into_iter()
        .map(|res| res.ok().flatten())
        .collect();

    Ok(projects
        .iter()
        .enumerate()
        .filter_map(|(idx, project)| {
            let project_cwd = project.cwd.as_deref()?;
            if runner_core::app_paths::is_wsl_unc_lexical(project_cwd) {
                return None;
            }
            let folder = std::path::Path::new(project_cwd);
            let resolved_folder =
                project_probe_idx[idx].and_then(|probe_idx| resolved_folders[probe_idx].as_deref());
            let depth = match (resolved_target.as_deref(), resolved_folder) {
                (Some(t), Some(f)) => t.starts_with(f).then(|| f.components().count()),
                _ => target
                    .starts_with(folder)
                    .then(|| folder.components().count()),
            }?;
            Some((depth, idx))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, idx)| projects[idx].id.clone()))
}

#[cfg(test)]
pub(crate) fn resolve_scope_in_conn(
    conn: &rusqlite::Connection,
    scope: &ProjectScope,
    cwd: Option<String>,
) -> Result<(Option<String>, Option<String>)> {
    let projects = repo::project::list(conn)?;
    resolve_scope_from_projects(&projects, None, scope, cwd)
}

#[cfg(test)]
pub(crate) fn resolve_cwd(
    conn: &rusqlite::Connection,
    project_id: Option<&str>,
    cwd: Option<String>,
) -> Result<(Option<String>, Option<String>)> {
    let scope = match project_id {
        Some(id) => ProjectScope::Project(id.to_owned()),
        None => ProjectScope::Infer,
    };
    resolve_scope_in_conn(conn, &scope, cwd)
}

pub fn project_list(state: &AppCore) -> Result<Vec<ProjectRow>> {
    let conn = state.db.get()?;
    list(&conn)
}

pub fn project_create(state: &AppCore, name: String, cwd: Option<String>) -> Result<ProjectRow> {
    let conn = state.db.get()?;
    let cwd = runner_core::protocol::project::normalize_optional_cwd(cwd);
    let row = repo::project::create(&conn, &clean_value(name, "name")?, cwd.as_deref())?;
    repo::node::ensure_project_node(&conn, &row.id)?;
    emit_changed(state);
    state
        .events
        .emit("chat/layout-changed", &serde_json::json!({}));
    Ok(row)
}

pub fn project_update(
    state: &AppCore,
    id: String,
    name: Option<String>,
    cwd: runner_core::protocol::project::ProjectCwdUpdate,
) -> Result<ProjectRow> {
    let conn = state.db.get()?;
    let name = name.map(|value| clean_value(value, "name")).transpose()?;
    let cwd = cwd.normalize();
    if repo::project::update(&conn, &id, name.as_deref(), &cwd)? == 0 {
        return Err(Error::msg(format!("project not found: {id}")));
    }
    let row = repo::project::get(&conn, &id)?.ok_or_else(|| Error::msg("project disappeared"))?;
    emit_changed(state);
    Ok(row)
}

pub fn project_rename(state: &AppCore, id: String, name: String) -> Result<ProjectRow> {
    let conn = state.db.get()?;
    if repo::project::rename(&conn, &id, &clean_value(name, "name")?)? == 0 {
        return Err(Error::msg(format!("project not found: {id}")));
    }
    let row = repo::project::get(&conn, &id)?.ok_or_else(|| Error::msg("project disappeared"))?;
    emit_changed(state);
    Ok(row)
}

/// Remove a project container while keeping all member tabs and missions alive
/// in Recents (and preserving pinned order and `#748` linked chat-mission
/// groups). Runs in a single Immediate SQLite transaction.
pub(crate) fn project_delete_keep_members_impl(
    state: &AppCore,
    id: &str,
) -> Result<ProjectDeleteOutcome> {
    let mut conn = state.db.get()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if repo::project::get(&tx, id)?.is_none() {
        return Err(Error::msg(format!("project not found: {id}")));
    }
    repo::node::delete_project_node(&tx, id)?;
    repo::session::unbind_project(&tx, id)?;
    repo::mission::unbind_project(&tx, id)?;
    repo::mission::unlink_across_projects(&tx)?;
    if repo::project::delete(&tx, id)? == 0 {
        return Err(Error::msg(format!("project not found: {id}")));
    }
    tx.commit()?;
    drop(conn);
    state.sessions.note_control_layout_changed();
    Ok(ProjectDeleteOutcome {
        archived_mission_ids: Vec::new(),
        archived_session_ids: Vec::new(),
    })
}

/// Delete a project after archiving member missions and chats and closing member
/// terminals. Missions archive first as complete self-consistent operations;
/// member tabs and the project node and row then change in one transaction,
/// which unbinds the archived rows' pointers, so restored items come back
/// unfiled. Returns archived member ids for event fanout.
#[cfg(test)]
pub(crate) async fn project_delete_impl(state: &AppCore, id: &str) -> Result<ProjectDeleteOutcome> {
    project_delete_impl_with_options(state, id, false).await
}

async fn project_delete_impl_with_options(
    state: &AppCore,
    id: &str,
    preserve_app_tabs: bool,
) -> Result<ProjectDeleteOutcome> {
    let (project_node, children) = {
        let conn = state.db.get()?;
        if repo::project::get(&conn, id)?.is_none() {
            return Err(Error::msg(format!("project not found: {id}")));
        }
        let node = repo::node::find_by_ref(&conn, repo::node::NodeType::Project, id)?;
        let children = match node.as_ref() {
            Some(node) => crate::ops::node::container_children(&conn, &node.id)?,
            None => crate::ops::node::ContainerChildren {
                session_ids: Vec::new(),
                missions: Vec::new(),
            },
        };
        (node, children)
    };

    crate::ops::node::archive_child_missions(state, &children.missions).await?;
    crate::ops::node::kill_running_children(state, &children.session_ids)?;

    let (archived_ids, deleted_ids) = {
        let mut conn = state.db.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // Tabs are re-queried inside the transaction (not the earlier
        // snapshot), so late arrivals archive too — or fail the guard
        // if their sessions are still running.
        let removed = match project_node.as_ref() {
            Some(node) => super::node::delete_container_tabs_and_archive_with_options(
                &tx,
                &node.id,
                preserve_app_tabs,
            )?,
            None => (Vec::new(), Vec::new()),
        };
        // Refused while the node has children: a child that arrived during
        // the archive gap (another window moving a mission in) fails
        // the whole transaction loudly instead of being silently
        // reparented and unbound.
        if let Some(node) = project_node.as_ref() {
            repo::node::delete(&tx, &node.id)?;
        }
        repo::session::unbind_project(&tx, id)?;
        repo::mission::unbind_project(&tx, id)?;
        if repo::project::delete(&tx, id)? == 0 {
            return Err(Error::msg(format!("project not found: {id}")));
        }
        tx.commit()?;
        removed
    };
    for session_id in archived_ids.iter().chain(&deleted_ids) {
        state.uploads.remove_session_uploads(session_id);
        state.sessions.forget_session_state(session_id);
    }
    Ok(ProjectDeleteOutcome {
        archived_mission_ids: children.missions.into_iter().map(|(id, _)| id).collect(),
        archived_session_ids: archived_ids,
    })
}

pub fn project_delete_keep_members(state: &AppCore, id: String) -> Result<ProjectDeleteOutcome> {
    let outcome = project_delete_keep_members_impl(state, &id)?;
    emit_changed(state);
    state.events.emit("mission/changed", &serde_json::json!({}));
    state.events.emit("session/updated", &serde_json::json!({}));
    state
        .events
        .emit("chat/layout-changed", &serde_json::json!({}));
    Ok(outcome)
}

pub async fn project_delete(state: &AppCore, id: String) -> Result<ProjectDeleteOutcome> {
    project_delete_with_options(state, id, false).await
}

async fn project_delete_with_options(
    state: &AppCore,
    id: String,
    preserve_app_tabs: bool,
) -> Result<ProjectDeleteOutcome> {
    let result = project_delete_impl_with_options(state, &id, preserve_app_tabs).await;
    // Mission archives commit one by one BEFORE the final transaction,
    // so even a failed delete may have durably archived children —
    // invalidate every consuming surface regardless of outcome.
    emit_changed(state);
    state.events.emit("mission/changed", &serde_json::json!({}));
    state.events.emit("session/updated", &serde_json::json!({}));
    state
        .events
        .emit("chat/layout-changed", &serde_json::json!({}));
    let outcome = result?;
    for session_id in &outcome.archived_session_ids {
        state.session_events().archived(&SessionUpdatedEvent {
            session_id: session_id.clone(),
            mission_id: None,
        });
    }
    Ok(outcome)
}

pub fn project_create_checked(
    state: &AppCore,
    name: String,
    cwd: Option<String>,
) -> Result<ProjectRow> {
    let cwd = validate_optional_cwd(state, cwd)?;
    project_create(state, name, cwd)
}

pub fn project_update_checked(
    state: &AppCore,
    id: String,
    name: Option<String>,
    cwd: runner_core::protocol::project::ProjectCwdUpdate,
) -> Result<ProjectRow> {
    let cwd = match cwd.normalize() {
        runner_core::protocol::project::ProjectCwdUpdate::Keep => {
            runner_core::protocol::project::ProjectCwdUpdate::Keep
        }
        runner_core::protocol::project::ProjectCwdUpdate::Clear => {
            runner_core::protocol::project::ProjectCwdUpdate::Clear
        }
        runner_core::protocol::project::ProjectCwdUpdate::Set(path) => {
            match validate_optional_cwd(state, Some(path))? {
                Some(valid) => runner_core::protocol::project::ProjectCwdUpdate::Set(valid),
                None => runner_core::protocol::project::ProjectCwdUpdate::Clear,
            }
        }
    };
    project_update(state, id, name, cwd)
}

pub async fn project_delete_checked(
    state: &AppCore,
    id: String,
    force: bool,
) -> Result<ProjectDeleteOutcome> {
    project_delete_checked_with_options(state, id, force, false).await
}

pub(crate) async fn project_delete_checked_preserving_app_tabs(
    state: &AppCore,
    id: String,
    force: bool,
) -> Result<ProjectDeleteOutcome> {
    project_delete_checked_with_options(state, id, force, true).await
}

async fn project_delete_checked_with_options(
    state: &AppCore,
    id: String,
    force: bool,
    preserve_app_tabs: bool,
) -> Result<ProjectDeleteOutcome> {
    if !force {
        let conn = state.db.get()?;
        let live = live_members(&conn, &id)?;
        if !live.session_ids.is_empty() || !live.mission_ids.is_empty() {
            return Err(Error::msg("project has running members"));
        }
    }
    project_delete_with_options(state, id, preserve_app_tabs).await
}

#[cfg(test)]
mod tests {
    use super::{clean_value, resolve_cwd, resolve_scope_in_conn as resolve_scope, ProjectScope};
    use crate::{db, repo};

    fn create_dir(root: &std::path::Path, relative: &str) -> String {
        let path = root.join(relative);
        std::fs::create_dir_all(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn clean_value_trims_and_rejects_blank() {
        assert_eq!(clean_value("  Runner  ".into(), "name").unwrap(), "Runner");
        assert!(clean_value("  ".into(), "cwd").is_err());
    }

    #[test]
    fn resolve_cwd_defaults_from_project() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let project = repo::project::create(&conn, "Runner", Some("/project")).unwrap();

        assert_eq!(
            resolve_cwd(&conn, Some(&project.id), None).unwrap(),
            (Some(project.id), Some("/project".into()))
        );
    }

    #[test]
    fn resolve_cwd_infers_an_exact_project_path() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let cwd = create_dir(temp.path(), "runner");
        let project = repo::project::create(&conn, "Runner", Some(&cwd)).unwrap();

        assert_eq!(
            resolve_cwd(&conn, None, Some(cwd.clone())).unwrap(),
            (Some(project.id), Some(cwd))
        );
    }

    #[test]
    fn resolve_cwd_infers_a_project_from_a_deep_descendant() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let project_cwd = create_dir(temp.path(), "runner");
        let cwd = create_dir(temp.path(), "runner/.worktrees/feat-680/src");
        let project = repo::project::create(&conn, "Runner", Some(&project_cwd)).unwrap();

        assert_eq!(
            resolve_cwd(&conn, None, Some(cwd.clone())).unwrap(),
            (Some(project.id), Some(cwd))
        );
    }

    #[test]
    fn resolve_cwd_picks_the_longest_project_ancestor() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let parent_cwd = create_dir(temp.path(), "yicheng47");
        let project_cwd = create_dir(temp.path(), "yicheng47/runner");
        let cwd = create_dir(temp.path(), "yicheng47/runner/.worktrees/feat-680");
        repo::project::create(&conn, "All repos", Some(&parent_cwd)).unwrap();
        let runner = repo::project::create(&conn, "Runner", Some(&project_cwd)).unwrap();

        assert_eq!(
            resolve_cwd(&conn, None, Some(cwd.clone())).unwrap(),
            (Some(runner.id), Some(cwd))
        );
    }

    #[test]
    fn resolve_cwd_does_not_match_a_string_prefix_sibling() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let project_cwd = create_dir(temp.path(), "yicheng47/runner");
        let cwd = create_dir(temp.path(), "yicheng47/runner-wt");
        repo::project::create(&conn, "Runner", Some(&project_cwd)).unwrap();

        assert_eq!(
            resolve_cwd(&conn, None, Some(cwd.clone())).unwrap(),
            (None, Some(cwd))
        );
    }

    #[test]
    fn resolve_cwd_lexical_fallback_uses_path_components() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let project_cwd = temp.path().join("missing/runner");
        let descendant = project_cwd.join(".worktrees/feat-680");
        let sibling = temp.path().join("missing/runner-wt");
        let project = repo::project::create(
            &conn,
            "Runner",
            Some(project_cwd.to_string_lossy().as_ref()),
        )
        .unwrap();

        assert_eq!(
            resolve_cwd(&conn, None, Some(descendant.to_string_lossy().into_owned()))
                .unwrap()
                .0,
            Some(project.id)
        );
        assert_eq!(
            resolve_cwd(&conn, None, Some(sibling.to_string_lossy().into_owned()))
                .unwrap()
                .0,
            None
        );
    }

    #[test]
    fn resolve_cwd_leaves_an_unbound_path_unfiled() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let cwd = create_dir(temp.path(), "unbound");

        assert_eq!(
            resolve_cwd(&conn, None, Some(cwd.clone())).unwrap(),
            (None, Some(cwd))
        );
        assert_eq!(resolve_cwd(&conn, None, None).unwrap(), (None, None));
    }

    #[test]
    fn resolve_cwd_explicit_project_beats_an_inferable_cwd() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let explicit_cwd = create_dir(temp.path(), "explicit");
        let inferred_cwd = create_dir(temp.path(), "inferred");
        let cwd = create_dir(temp.path(), "inferred/worktree");
        let explicit = repo::project::create(&conn, "Explicit", Some(&explicit_cwd)).unwrap();
        repo::project::create(&conn, "Inferred", Some(&inferred_cwd)).unwrap();

        assert_eq!(
            resolve_cwd(&conn, Some(&explicit.id), Some(cwd.clone())).unwrap(),
            (Some(explicit.id), Some(cwd))
        );
    }

    #[test]
    fn resolve_cwd_explicit_cwd_beats_the_projects_bound_cwd() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let project_cwd = create_dir(temp.path(), "project");
        let cwd = create_dir(temp.path(), "override");
        let project = repo::project::create(&conn, "Runner", Some(&project_cwd)).unwrap();

        assert_eq!(
            resolve_cwd(&conn, Some(&project.id), Some(cwd.clone())).unwrap(),
            (Some(project.id), Some(cwd))
        );
    }

    #[test]
    fn scope_constructors_read_a_missing_project_by_caller() {
        assert_eq!(ProjectScope::or_infer(None), ProjectScope::Infer);
        assert_eq!(ProjectScope::or_root(None), ProjectScope::Root);
        for scope in [
            ProjectScope::or_infer(Some("p".into())),
            ProjectScope::or_root(Some("p".into())),
        ] {
            assert_eq!(scope, ProjectScope::Project("p".into()));
        }
    }

    #[test]
    fn resolve_scope_root_never_infers_from_the_cwd() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let project_cwd = create_dir(temp.path(), "runner");
        let cwd = create_dir(temp.path(), "runner/.worktrees/fix-718");
        repo::project::create(&conn, "Runner", Some(&project_cwd)).unwrap();

        assert_eq!(
            resolve_scope(&conn, &ProjectScope::Root, Some(project_cwd.clone())).unwrap(),
            (None, Some(project_cwd))
        );
        assert_eq!(
            resolve_scope(&conn, &ProjectScope::Root, Some(cwd.clone())).unwrap(),
            (None, Some(cwd))
        );
        assert_eq!(
            resolve_scope(&conn, &ProjectScope::Root, None).unwrap(),
            (None, None)
        );
    }

    #[test]
    fn resolve_scope_infers_or_takes_the_named_project() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let project_cwd = create_dir(temp.path(), "runner");
        let cwd = create_dir(temp.path(), "runner/.worktrees/fix-718");
        let project = repo::project::create(&conn, "Runner", Some(&project_cwd)).unwrap();

        assert_eq!(
            resolve_scope(&conn, &ProjectScope::Infer, Some(cwd.clone())).unwrap(),
            (Some(project.id.clone()), Some(cwd))
        );
        assert_eq!(
            resolve_scope(&conn, &ProjectScope::Project(project.id.clone()), None).unwrap(),
            (Some(project.id), Some(project_cwd))
        );
    }

    #[test]
    fn resolve_scope_and_find_for_path_ignore_unbound_projects() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let bound_cwd = create_dir(temp.path(), "runner");
        let other_cwd = create_dir(temp.path(), "scratch");
        let unbound = repo::project::create(&conn, "Research", None).unwrap();
        let bound = repo::project::create(&conn, "Runner", Some(&bound_cwd)).unwrap();

        assert_eq!(
            repo::project::find_for_path(&conn, &bound_cwd)
                .unwrap()
                .map(|p| p.id),
            Some(bound.id.clone())
        );
        assert!(repo::project::find_for_path(&conn, &other_cwd)
            .unwrap()
            .is_none());
        assert_eq!(
            resolve_scope(&conn, &ProjectScope::Infer, Some(other_cwd.clone())).unwrap(),
            (None, Some(other_cwd.clone()))
        );
        assert_eq!(
            resolve_scope(
                &conn,
                &ProjectScope::Project(unbound.id.clone()),
                Some(other_cwd.clone())
            )
            .unwrap(),
            (Some(unbound.id.clone()), Some(other_cwd))
        );
        assert_eq!(
            resolve_scope(&conn, &ProjectScope::Project(unbound.id.clone()), None).unwrap(),
            (Some(unbound.id), None)
        );
    }

    #[test]
    fn resolve_cwd_rejects_unknown_project() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();

        let error = resolve_cwd(&conn, Some("missing"), None).unwrap_err();

        assert_eq!(error.to_string(), "project not found: missing");
    }

    #[test]
    fn resolve_scope_matches_symlinked_project_behind_multiple_stalled_roots_1637() {
        use std::sync::mpsc;
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let stalled_a = temp.path().join("stalled-a");
        let stalled_b = temp.path().join("stalled-b");
        let healthy_real = temp.path().join("healthy-real");
        let healthy_sub = healthy_real.join("nested");
        std::fs::create_dir_all(&stalled_a).unwrap();
        std::fs::create_dir_all(&stalled_b).unwrap();
        std::fs::create_dir_all(&healthy_sub).unwrap();

        #[cfg(unix)]
        let healthy_project_path = {
            let link = temp.path().join("healthy-link");
            std::os::unix::fs::symlink(&healthy_real, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let healthy_project_path = healthy_real.clone();

        let pool = db::open_in_memory().unwrap();
        let healthy_id = {
            let conn = pool.get().unwrap();
            repo::project::create(&conn, "Stalled A", Some(stalled_a.to_str().unwrap())).unwrap();
            repo::project::create(&conn, "Stalled B", Some(stalled_b.to_str().unwrap())).unwrap();
            repo::project::create(
                &conn,
                "Healthy",
                Some(healthy_project_path.to_str().unwrap()),
            )
            .unwrap()
            .id
        };

        let files = crate::files::FilesService::default();
        files.path_lookup.set_timeout(Duration::from_millis(120));

        let (entered_a, release_a) = files.path_lookup.hold_path(&stalled_a);
        let (entered_b, release_b) = files.path_lookup.hold_path(&stalled_b);
        let (healthy_tx, healthy_rx) = mpsc::channel();
        files.path_lookup.add_hook(&healthy_project_path, move || {
            let _ = healthy_tx.send(());
        });

        let cwd = healthy_sub.to_string_lossy().into_owned();
        let (resolved_id, resolved_cwd) =
            super::resolve_scope(&pool, &files, &ProjectScope::Infer, Some(cwd.clone())).unwrap();
        assert_eq!(resolved_id.as_deref(), Some(healthy_id.as_str()));
        assert_eq!(resolved_cwd.as_deref(), Some(cwd.as_str()));

        entered_a.recv_timeout(Duration::from_secs(5)).unwrap();
        entered_b.recv_timeout(Duration::from_secs(5)).unwrap();
        healthy_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("healthy project root probe must run alongside stalled roots");

        // While both stalled roots remain stuck, a follow-up inference fast-fails
        // both without spawning threads for them and still matches the healthy root.
        let spawns_before_retry = files.path_lookup.spawn_count();
        let (retry_id, _) =
            super::resolve_scope(&pool, &files, &ProjectScope::Infer, Some(cwd)).unwrap();
        assert_eq!(retry_id.as_deref(), Some(healthy_id.as_str()));
        assert_eq!(
            files.path_lookup.spawn_count(),
            spawns_before_retry + 2,
            "retry must only spawn target + healthy project lookups"
        );

        release_a.send(()).unwrap();
        release_b.send(()).unwrap();
        assert!(files
            .path_lookup
            .wait_until_clear(&stalled_a, Duration::from_secs(5)));
        assert!(files
            .path_lookup
            .wait_until_clear(&stalled_b, Duration::from_secs(5)));
        assert_eq!(files.path_lookup.active_entries(), 0);
    }

    #[test]
    fn resolve_scope_deduplicates_exact_paths_and_probes_distinct_spellings_1637() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("repo");
        let nested = dir.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        let dir_str = dir.to_string_lossy().into_owned();
        let alias_str = dir.join(".").to_string_lossy().into_owned();

        let pool = db::open_in_memory().unwrap();
        let exact_dup_id = {
            let conn = pool.get().unwrap();
            repo::project::create(&conn, "First", Some(&dir_str)).unwrap();
            repo::project::create(&conn, "ExactDup", Some(&dir_str))
                .unwrap()
                .id
        };

        let files = crate::files::FilesService::default();
        let cwd = nested.to_string_lossy().into_owned();
        let (resolved_id, _) =
            super::resolve_scope(&pool, &files, &ProjectScope::Infer, Some(cwd.clone())).unwrap();
        assert_eq!(resolved_id.as_deref(), Some(exact_dup_id.as_str()));
        assert_eq!(
            files.path_lookup.spawn_count(),
            2,
            "identical stored paths must spawn only target + one shared folder probe"
        );
        assert_eq!(files.path_lookup.active_entries(), 0);

        // A distinct spelling that maps to the same gate admission key still gets
        // its own canonical probe (serialized through the gate) rather than
        // reusing another spelling's result.
        let alias_id = {
            let conn = pool.get().unwrap();
            repo::project::create(&conn, "Alias", Some(&alias_str))
                .unwrap()
                .id
        };
        let spawns_before = files.path_lookup.spawn_count();
        let (resolved_alias_id, _) =
            super::resolve_scope(&pool, &files, &ProjectScope::Infer, Some(cwd)).unwrap();
        assert_eq!(resolved_alias_id.as_deref(), Some(alias_id.as_str()));
        assert_eq!(
            files.path_lookup.spawn_count(),
            spawns_before + 3,
            "distinct spellings must each get their own probe alongside target"
        );
        assert_eq!(files.path_lookup.active_entries(), 0);
    }
}

#[cfg(test)]
mod client_tests {
    use crate::ops::project;
    use crate::repo::node::NodeType;
    use crate::repo::project::ProjectRow;
    use crate::test_support::test_core;
    use crate::{db, repo, AppCore};
    fn result_json(result: impl serde::Serialize) -> serde_json::Value {
        serde_json::to_value(result).unwrap()
    }
    fn seed_members(state: &AppCore, session_status: &str, mission_status: &str) -> ProjectRow {
        let conn = state.db.get().unwrap();
        let project = repo::project::create(&conn, "Project", Some("/project")).unwrap();
        let node = repo::node::ensure_project_node(&conn, &project.id).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, status, project_id) VALUES ('chat', ?1, ?2)",
            rusqlite::params![session_status, project.id],
        )
        .unwrap();
        repo::node::create_tab(
            &conn,
            Some(&node.id),
            "Chat",
            0,
            r#"{"preset":"single","slots":["chat"],"sizes":{}}"#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO crews (id, name, created_at, updated_at)
             VALUES ('crew', 'Crew', '2026-09-10T00:00:00Z', '2026-09-10T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO missions (id, crew_id, title, status, started_at, project_id)
             VALUES ('mission', 'crew', 'Mission', ?1, '2026-09-10T00:00:00Z', ?2)",
            rusqlite::params![mission_status, project.id],
        )
        .unwrap();
        repo::node::ensure_mission_node(&conn, "mission", Some(&project.id)).unwrap();
        project
    }

    #[tokio::test]
    async fn project_create_validates_cwd_and_appends_project_and_node() {
        let handler = test_core();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "file").unwrap();
        for cwd in [
            "relative".to_owned(),
            dir.path().join("missing").to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
        ] {
            let error =
                project::project_create_checked(&handler, "Project".into(), Some(cwd)).unwrap_err();

            assert_eq!(
                error.to_string(),
                "cwd must be an absolute path to an existing directory"
            );
        }
        let previous = {
            let conn = handler.db.get().unwrap();
            assert!(repo::project::list(&conn).unwrap().is_empty());
            assert!(repo::node::list(&conn).unwrap().is_empty());
            let project = repo::project::create(&conn, "Previous", Some("/previous")).unwrap();
            conn.execute(
                "UPDATE projects SET position = 7 WHERE id = ?1",
                [&project.id],
            )
            .unwrap();
            repo::node::ensure_project_node(&conn, &project.id).unwrap()
        };
        let error = project::project_create_checked(
            &handler,
            "  ".into(),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .unwrap_err();

        assert_eq!(error.to_string(), "project name cannot be empty");

        let mut events = handler.events.subscribe();
        let created = result_json(
            project::project_create_checked(
                &handler,
                "  New project  ".into(),
                Some(format!("  {}  ", dir.path().display())),
            )
            .unwrap(),
        );
        let conn = handler.db.get().unwrap();
        let row = repo::project::get(&conn, created["id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(created, serde_json::json!(row));
        assert_eq!(row.name, "New project");
        assert_eq!(
            row.cwd.as_deref(),
            Some(dir.path().to_string_lossy().as_ref())
        );
        assert_eq!(row.position, 8);
        let node = repo::node::find_by_ref(&conn, NodeType::Project, &row.id)
            .unwrap()
            .unwrap();
        assert_eq!(node.position, previous.position + 1);
        drop(conn);
        assert_eq!(events.try_recv().unwrap().name, "project/changed");
        assert_eq!(events.try_recv().unwrap().name, "chat/layout-changed");

        let unbound = project::project_create_checked(&handler, "Research".into(), None).unwrap();
        assert_eq!(unbound.name, "Research");
        assert_eq!(unbound.cwd, None);
        let blank_unbound =
            project::project_create_checked(&handler, "Ops".into(), Some("   ".into())).unwrap();
        assert_eq!(blank_unbound.cwd, None);
        let conn = handler.db.get().unwrap();
        assert!(
            repo::node::find_by_ref(&conn, NodeType::Project, &unbound.id)
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn project_update_checked_updates_name_and_optional_directory() {
        use runner_core::protocol::project::ProjectCwdUpdate;

        let handler = test_core();
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let dir_a_path = dir_a.path().to_string_lossy().into_owned();
        let dir_b_path = dir_b.path().to_string_lossy().into_owned();
        let created = project::project_create_checked(&handler, "Research".into(), None).unwrap();
        assert_eq!(created.cwd, None);

        let err = project::project_update_checked(
            &handler,
            created.id.clone(),
            Some("Research".into()),
            ProjectCwdUpdate::Set("relative/path".into()),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "cwd must be an absolute path to an existing directory"
        );

        let mut events = handler.events.subscribe();
        let bound = project::project_update_checked(
            &handler,
            created.id.clone(),
            Some("  Research A ".into()),
            ProjectCwdUpdate::Set(dir_a_path.clone()),
        )
        .unwrap();
        assert_eq!(bound.name, "Research A");
        assert_eq!(bound.cwd.as_deref(), Some(dir_a_path.as_str()));
        assert_eq!(events.try_recv().unwrap().name, "project/changed");

        // Name-only update does not re-validate an unavailable/unplugged original directory.
        drop(dir_a);
        assert!(!std::path::Path::new(&dir_a_path).exists());
        let renamed_unplugged = project::project_update_checked(
            &handler,
            created.id.clone(),
            Some("Research Unplugged".into()),
            ProjectCwdUpdate::Keep,
        )
        .unwrap();
        assert_eq!(renamed_unplugged.name, "Research Unplugged");
        assert_eq!(renamed_unplugged.cwd.as_deref(), Some(dir_a_path.as_str()));

        // Path-only update preserves the updated name without clobbering it.
        let path_only = project::project_update_checked(
            &handler,
            created.id.clone(),
            None,
            ProjectCwdUpdate::Set(dir_b_path.clone()),
        )
        .unwrap();
        assert_eq!(path_only.name, "Research Unplugged");
        assert_eq!(path_only.cwd.as_deref(), Some(dir_b_path.as_str()));

        let cleared = project::project_update_checked(
            &handler,
            created.id.clone(),
            None,
            ProjectCwdUpdate::Clear,
        )
        .unwrap();
        assert_eq!(cleared.name, "Research Unplugged");
        assert_eq!(cleared.cwd, None);

        let missing = project::project_update_checked(
            &handler,
            "missing".into(),
            Some("X".into()),
            ProjectCwdUpdate::Keep,
        )
        .unwrap_err();
        assert_eq!(missing.to_string(), "project not found: missing");
    }

    #[tokio::test]
    async fn project_rename_rejects_unknown_and_returns_updated_name() {
        let handler = test_core();
        let error =
            project::project_rename(&handler, "missing".into(), "Renamed".into()).unwrap_err();

        assert_eq!(error.to_string(), "project not found: missing");
        let row = project::project_create(&handler, "Old".into(), Some("/project".into())).unwrap();
        let mut events = handler.events.subscribe();
        let renamed = result_json(
            project::project_rename(&handler, row.id.clone(), "  Renamed  ".into()).unwrap(),
        );
        assert_eq!(renamed["id"], row.id);
        assert_eq!(renamed["name"], "Renamed");
        assert_eq!(events.try_recv().unwrap().name, "project/changed");
    }

    #[tokio::test]
    async fn project_delete_refuses_running_members_without_mutations() {
        for (session_status, mission_status) in [
            ("running", "aborted"),
            ("stopped", "running"),
            ("running", "running"),
        ] {
            let handler = test_core();
            let project = seed_members(&handler, session_status, mission_status);
            let mut events = handler.events.subscribe();
            let error = project::project_delete_checked(&handler, project.id.clone(), false)
                .await
                .unwrap_err();

            assert_eq!(error.to_string(), "project has running members");
            assert_eq!(
                serde_json::to_value(
                    project::live_members(&handler.db.get().unwrap(), &project.id).unwrap()
                )
                .unwrap(),
                serde_json::json!({
                    "session_ids": if session_status == "running" { vec!["chat"] } else { vec![] },
                    "mission_ids": if mission_status == "running" { vec!["mission"] } else { vec![] },
                })
            );
            let conn = handler.db.get().unwrap();
            assert!(repo::project::get(&conn, &project.id).unwrap().is_some());
            assert_eq!(repo::node::list(&conn).unwrap().len(), 3);
            let session = repo::session::get_row(&conn, "chat").unwrap().unwrap();
            assert!(session.archived_at.is_none());
            assert_eq!(
                session.status,
                if session_status == "running" {
                    crate::model::SessionStatus::Running
                } else {
                    crate::model::SessionStatus::Stopped
                }
            );
            let mission = repo::mission::get(&conn, "mission").unwrap().unwrap();
            assert!(mission.archived_at.is_none());
            assert_eq!(
                mission.status,
                if mission_status == "running" {
                    crate::model::MissionStatus::Running
                } else {
                    crate::model::MissionStatus::Aborted
                }
            );
            assert!(events.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn project_delete_keep_members_moves_live_pinned_and_linked_work_to_recents() {
        let handler = test_core();
        let project = seed_members(&handler, "running", "running");
        let (root_tab_id, project_tab_id, mission_node_id) = {
            let conn = handler.db.get().unwrap();
            // Existing unpinned root tab so reparented items append after it.
            conn.execute(
                "INSERT INTO sessions (id, status, project_id) VALUES ('root-chat', 'running', NULL)",
                [],
            )
            .unwrap();
            let root_tab = repo::node::create_tab(
                &conn,
                None,
                "Root",
                10,
                r#"{"preset":"single","slots":["root-chat"],"sizes":{}}"#,
            )
            .unwrap();
            // Link the mission to the project's chat (#748) and pin the chat tab.
            repo::mission::set_link(&conn, "mission", Some("chat"), true).unwrap();
            let nodes = repo::node::list(&conn).unwrap();
            let project_tab = nodes
                .iter()
                .find(|n| n.node_type == NodeType::Tab && n.parent_id.is_some())
                .unwrap()
                .id
                .clone();
            let mission_node = nodes
                .iter()
                .find(|n| n.node_type == NodeType::Mission)
                .unwrap()
                .id
                .clone();
            repo::node::set_pinned(&conn, &project_tab, true).unwrap();
            (root_tab.id, project_tab, mission_node)
        };

        let mut events = handler.events.subscribe();
        let outcome = project::project_delete_keep_members(&handler, project.id.clone()).unwrap();
        assert!(outcome.archived_session_ids.is_empty());
        assert!(outcome.archived_mission_ids.is_empty());

        let conn = handler.db.get().unwrap();
        assert!(repo::project::get(&conn, &project.id).unwrap().is_none());
        assert!(
            repo::node::find_by_ref(&conn, NodeType::Project, &project.id)
                .unwrap()
                .is_none()
        );

        let root_tab = repo::node::get(&conn, &root_tab_id).unwrap().unwrap();
        let moved_tab = repo::node::get(&conn, &project_tab_id).unwrap().unwrap();
        let moved_mission = repo::node::get(&conn, &mission_node_id).unwrap().unwrap();
        assert_eq!(moved_tab.parent_id, None);
        assert_eq!(moved_mission.parent_id, None);
        assert_eq!(moved_tab.pinned_position, Some(0));
        assert!(moved_mission.position > root_tab.position);

        let session = repo::session::get_row(&conn, "chat").unwrap().unwrap();
        assert_eq!(session.status, crate::model::SessionStatus::Running);
        assert!(session.archived_at.is_none());
        assert_eq!(session.project_id, None);

        let mission = repo::mission::get(&conn, "mission").unwrap().unwrap();
        assert_eq!(mission.status, crate::model::MissionStatus::Running);
        assert!(mission.archived_at.is_none());
        assert_eq!(mission.project_id, None);
        assert_eq!(
            mission
                .linked_chat
                .as_ref()
                .map(|chat| chat.session_id.as_str()),
            Some("chat")
        );

        let mut names = Vec::new();
        while let Ok(event) = events.try_recv() {
            names.push(event.name);
        }
        for expected in [
            "project/changed",
            "mission/changed",
            "session/updated",
            "chat/layout-changed",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
    }

    #[tokio::test]
    async fn project_delete_archives_stopped_members_and_returns_both_lists() {
        let handler = test_core();
        let project = seed_members(&handler, "stopped", "aborted");
        let mut events = handler.events.subscribe();
        let outcome = result_json(
            project::project_delete_checked(&handler, project.id.clone(), false)
                .await
                .unwrap(),
        );
        assert_eq!(
            outcome,
            serde_json::json!({
                "archived_session_ids": ["chat"], "archived_mission_ids": ["mission"],
            })
        );
        let conn = handler.db.get().unwrap();
        assert!(repo::project::get(&conn, &project.id).unwrap().is_none());
        assert!(repo::node::list(&conn).unwrap().is_empty());
        let session = repo::session::get_row(&conn, "chat").unwrap().unwrap();
        assert!(session.archived_at.is_some());
        assert!(session.project_id.is_none());
        let mission = repo::mission::get(&conn, "mission").unwrap().unwrap();
        assert!(mission.archived_at.is_some());
        assert!(mission.project_id.is_none());
        let mut names = Vec::new();
        while let Ok(event) = events.try_recv() {
            names.push(event.name);
        }
        for expected in [
            "project/changed",
            "mission/changed",
            "session/updated",
            "chat/layout-changed",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
    }

    #[tokio::test]
    async fn project_delete_force_bypasses_guard_and_reaches_running_row_check() {
        let handler = test_core();
        let project = seed_members(&handler, "running", "aborted");
        let error = project::project_delete_checked(&handler, project.id.clone(), true)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("session chat is missing or still running"),
            "{error}"
        );
        let conn = handler.db.get().unwrap();
        assert!(repo::project::get(&conn, &project.id).unwrap().is_some());
    }

    #[tokio::test]
    async fn project_delete_rejects_unknown_id_with_or_without_force() {
        let handler = test_core();
        for force in [false, true] {
            let error = project::project_delete_checked(&handler, "missing".into(), force)
                .await
                .unwrap_err();

            assert_eq!(error.to_string(), "project not found: missing");
        }
        let error = project::project_delete_keep_members(&handler, "missing".into()).unwrap_err();
        assert_eq!(error.to_string(), "project not found: missing");
    }

    #[test]
    fn project_delete_and_checked_wire_requests_honor_optional_keep_members() {
        for raw_template in [
            r#"{"project_delete_checked":{"id":"__ID__","force":false,"keep_members":true}}"#,
            r#"{"project_delete":{"id":"__ID__","keep_members":true}}"#,
        ] {
            let handler = test_core();
            let project = seed_members(&handler, "stopped", "aborted");
            let wire = raw_template.replace("__ID__", &project.id);
            let request: runner_core::protocol::Request = serde_json::from_str(&wire).unwrap();
            let response = crate::daemon::dispatch(&handler, request);
            match response {
                runner_core::protocol::Response::project_delete_checked(Ok(outcome))
                | runner_core::protocol::Response::project_delete(Ok(outcome)) => {
                    assert!(
                        outcome.archived_session_ids.is_empty()
                            && outcome.archived_mission_ids.is_empty(),
                        "keep_members=true must not archive stopped members: {outcome:?}"
                    );
                }
                other => panic!("unexpected dispatch response for {raw_template}: {other:?}"),
            }
            let conn = handler.db.get().unwrap();
            assert!(repo::project::get(&conn, &project.id).unwrap().is_none());
            let session = repo::session::get_row(&conn, "chat").unwrap().unwrap();
            assert!(
                session.archived_at.is_none(),
                "stopped chat must survive keep_members=true on {raw_template}"
            );
            assert!(session.project_id.is_none());
            let mission = repo::mission::get(&conn, "mission").unwrap().unwrap();
            assert!(
                mission.archived_at.is_none(),
                "stopped mission must survive keep_members=true on {raw_template}"
            );
            assert!(mission.project_id.is_none());
            let nodes = repo::node::list(&conn).unwrap();
            assert_eq!(
                nodes.len(),
                2,
                "tab and mission nodes must survive in Recents"
            );
            assert!(nodes.iter().all(|node| node.parent_id.is_none()));
        }
    }

    #[test]
    fn project_discovery_lists_and_gets_bound_cwd() {
        let pool = db::open_in_memory().unwrap();
        let conn = pool.get().unwrap();
        let created = repo::project::create(&conn, "Runner", Some("/runner")).unwrap();

        let listed = project::list(&conn).unwrap();
        let fetched = project::get(&conn, &created.id).unwrap();

        assert_eq!(listed, vec![created.clone()]);
        assert_eq!(fetched, created);
    }

    #[test]
    fn infer_project_for_native_cwd_skips_saved_wsl_project_without_unc_probes() {
        use runner_core::protocol::project::ProjectScope;
        let handler = test_core();
        handler.wsl.set_test_running_distros(Some(&[]));
        let temp = tempfile::tempdir().unwrap();
        let native_root = temp.path().join("native-repo");
        let native_sub = native_root.join("src");
        std::fs::create_dir_all(&native_sub).unwrap();

        let conn = handler.db.get().unwrap();
        let wsl_project = repo::project::create(
            &conn,
            "WSL Repo",
            Some(r"\\wsl.localhost\Ubuntu\home\alice\repo"),
        )
        .unwrap();
        let wsl_upper = repo::project::create(
            &conn,
            "WSL Upper",
            Some(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\Foo"),
        )
        .unwrap();
        let native_project =
            repo::project::create(&conn, "Native Repo", Some(&native_root.to_string_lossy()))
                .unwrap();
        let projects = repo::project::list(&conn).unwrap();
        drop(conn);

        // Picking or inferring a native folder with a saved stopped WSL project
        // must never touch `\\wsl.localhost\Ubuntu` while still resolving the native project.
        let (inferred_native, _) = runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(
            std::path::Path::new(r"\\wsl.localhost\Ubuntu"),
            || {
                project::resolve_scope_from_projects(
                    &projects,
                    Some(&handler.files),
                    &ProjectScope::Infer,
                    Some(native_sub.to_string_lossy().into_owned()),
                )
                .unwrap()
            },
        );
        assert_eq!(inferred_native.as_deref(), Some(native_project.id.as_str()));

        // Inferring a WSL path uses pure lexical matching (case-sensitive Linux suffix,
        // case-insensitive server/distro) with zero FS probes under the stopped distro.
        let (inferred_lower, _) = runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(
            std::path::Path::new(r"\\wsl.localhost\Ubuntu"),
            || {
                project::resolve_scope_from_projects(
                    &projects,
                    Some(&handler.files),
                    &ProjectScope::Infer,
                    Some(r"\\wsl$\UBUNTU\home\alice\repo\.worktrees\foo\src".into()),
                )
                .unwrap()
            },
        );
        assert_eq!(inferred_lower.as_deref(), Some(wsl_project.id.as_str()));

        let (inferred_upper, _) = runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(
            std::path::Path::new(r"\\wsl.localhost\Ubuntu"),
            || {
                project::resolve_scope_from_projects(
                    &projects,
                    Some(&handler.files),
                    &ProjectScope::Infer,
                    Some(r"\\wsl$\ubuntu\home\alice\repo\.worktrees\Foo\src".into()),
                )
                .unwrap()
            },
        );
        assert_eq!(inferred_upper.as_deref(), Some(wsl_upper.id.as_str()));
    }
}
