use super::core::{failed, DaemonCore, Failure, FailureDetail, Result};
use crate::{ops, repo, AppCore};
use runner_core::{companion::*, protocol as p};
use serde_json::{json, Value};

fn path_unavailable() -> Failure {
    Failure(
        ErrorCode::Failed,
        "The folder on the host is unavailable.",
        None,
    )
}

fn worktree_failure(code: ErrorCode, error: p::WorktreeError) -> Failure {
    Failure(
        code,
        "The host could not complete the worktree request.",
        Some(FailureDetail::Worktree(error)),
    )
}

fn launch_failed(error: crate::error::Error) -> Failure {
    match error {
        crate::error::Error::RuntimeVersionGate(gate) => Failure(
            ErrorCode::Failed,
            "The agent is too old for Runner.",
            Some(FailureDetail::VersionGate(gate)),
        ),
        crate::error::Error::Worktree { error, .. } => {
            let code = match error.kind {
                p::WorktreeErrorKind::InvalidInput => ErrorCode::BadRequest,
                _ => ErrorCode::Failed,
            };
            worktree_failure(code, error)
        }
        crate::error::Error::PathUnavailable { .. } | crate::error::Error::GitTimeout { .. } => {
            path_unavailable()
        }
        error => failed(error),
    }
}

fn validate_worktree_spec(spec: &p::WorktreeSpec) -> Result<()> {
    if spec.branch.trim().is_empty() {
        return Err(worktree_failure(
            ErrorCode::BadRequest,
            p::WorktreeError::invalid_input(),
        ));
    }
    if let Some(base) = spec.base.as_deref()
        && (base.trim().is_empty() || base.trim().starts_with('-'))
    {
        return Err(worktree_failure(
            ErrorCode::BadRequest,
            p::WorktreeError::invalid_input(),
        ));
    }
    Ok(())
}

fn role_failed(error: crate::error::Error) -> Failure {
    use crate::error::RoleRejection;
    match error {
        crate::error::Error::RoleRejected { kind, .. } => {
            let code = match kind {
                RoleRejection::NotRunning => ErrorCode::NotRunning,
                RoleRejection::NotInMission
                | RoleRejection::AlreadyRemoved
                | RoleRejection::NoSession => ErrorCode::NotFound,
                RoleRejection::SpawnPending
                | RoleRejection::HandleInUse
                | RoleRejection::HandleRemoved
                | RoleRejection::FirstTurnTooLarge
                | RoleRejection::Resuming => ErrorCode::Failed,
            };
            Failure(code, kind.companion_message(), None)
        }
        crate::error::Error::RuntimeVersionGate(gate) => {
            launch_failed(crate::error::Error::RuntimeVersionGate(gate))
        }
        error => failed(error),
    }
}

fn mission_exists(core: &AppCore, id: &str) -> Result<()> {
    repo::mission::get(&*core.db.get().map_err(failed)?, id)
        .map_err(failed)?
        .ok_or(Failure(
            ErrorCode::NotFound,
            "No mission has that id.",
            None,
        ))
        .map(drop)
}

fn bad_request() -> Failure {
    Failure(
        ErrorCode::BadRequest,
        "The action has invalid fields.",
        None,
    )
}
fn role(core: &AppCore, id: &str) -> Result<p::Role> {
    repo::role::get(&*core.db.get().map_err(failed)?, id)
        .map_err(failed)?
        .ok_or(Failure(ErrorCode::NotFound, "No role has that id.", None))
}
fn crew(core: &AppCore, id: &str) -> Result<p::Crew> {
    repo::crew::get(&*core.db.get().map_err(failed)?, id)
        .map_err(failed)?
        .ok_or(Failure(ErrorCode::NotFound, "No crew has that id.", None))
}
fn slot(core: &AppCore, id: &str) -> Result<p::Slot> {
    repo::slot::get(&*core.db.get().map_err(failed)?, id)
        .map_err(failed)?
        .ok_or(Failure(ErrorCode::NotFound, "No slot has that id.", None))
}
fn name(value: &str) -> Result<()> {
    if value.trim().is_empty() {
        Err(bad_request())
    } else {
        Ok(())
    }
}
fn handle(value: &str) -> Result<()> {
    if value.is_empty() || runner_core::slot_handle::validate_slot_handle(value).is_some() {
        Err(bad_request())
    } else {
        Ok(())
    }
}
fn agent(value: &str) -> Result<p::Runtime> {
    ops::role::validate_agent_runtime(value).map_err(|_| bad_request())
}
fn speed(value: Option<String>) -> Result<Option<p::CodexSpeed>> {
    value
        .map(|value| match value.as_str() {
            "standard" => Ok(p::CodexSpeed::Standard),
            "fast" => Ok(p::CodexSpeed::Fast),
            _ => Err(bad_request()),
        })
        .transpose()
}
fn permission(value: Option<RolePermissionMode>) -> Result<Option<p::permissions::PermissionMode>> {
    use p::permissions::PermissionMode as Mode;
    value
        .map(|value| match value {
            RolePermissionMode::Default => Ok(Mode::Default),
            RolePermissionMode::AcceptEdits => Ok(Mode::AcceptEdits),
            RolePermissionMode::Auto => Ok(Mode::Auto),
            RolePermissionMode::Bypass => Ok(Mode::Bypass),
            RolePermissionMode::Unrecognized(_) => Err(bad_request()),
        })
        .transpose()
}
fn wire_speed(speed: Option<p::CodexSpeed>) -> Option<String> {
    speed.map(|speed| {
        match speed {
            p::CodexSpeed::Standard => "standard",
            p::CodexSpeed::Fast => "fast",
        }
        .into()
    })
}
fn role_record(role: p::Role) -> RoleRecord {
    use p::permissions::PermissionMode as Mode;
    let permission_mode = p::role::role_permission_mode(&role).map(|mode| match mode {
        Mode::Default => RolePermissionMode::Default,
        Mode::AcceptEdits => RolePermissionMode::AcceptEdits,
        Mode::Auto => RolePermissionMode::Auto,
        Mode::Bypass => RolePermissionMode::Bypass,
    });
    RoleRecord {
        id: role.id,
        handle: role.handle,
        name: role.display_name,
        runtime: role.runtime,
        command: role.command,
        args: role.args,
        working_dir: role.working_dir,
        system_prompt: role.system_prompt,
        model: role.model,
        effort: role.effort,
        speed: wire_speed(role.codex_speed),
        permission_mode,
    }
}
fn available_slot_handle(core: &AppCore, crew: &str, id: Option<&str>, value: &str) -> Result<()> {
    handle(value)?;
    if repo::slot::list_for_crew(&*core.db.get().map_err(failed)?, crew)
        .map_err(failed)?
        .iter()
        .any(|slot| Some(slot.id.as_str()) != id && slot.slot_handle == value)
    {
        return Err(Failure(
            ErrorCode::Failed,
            "That slot handle is already in use. Choose another handle in the crew.",
            None,
        ));
    }
    Ok(())
}
fn role_delete_allowed(core: &AppCore, id: &str) -> Result<()> {
    let conn = core.db.get().map_err(failed)?;
    if !repo::role::crew_names(&conn, id)
        .map_err(failed)?
        .is_empty()
    {
        return Err(Failure(ErrorCode::Failed, "This role is used by crews. Remove its slots from the crews in the catalog before deleting it.", None));
    }
    if !repo::role::unarchived_direct_session_ids(&conn, id)
        .map_err(failed)?
        .is_empty()
    {
        return Err(Failure(
            ErrorCode::Failed,
            "This role has unarchived chats. Archive them on the host before deleting it.",
            None,
        ));
    }
    if !repo::role::unarchived_mission_names(&conn, id)
        .map_err(failed)?
        .is_empty()
    {
        return Err(Failure(ErrorCode::Failed, "This role is used by unarchived missions. Archive them on the host before deleting it.", None));
    }
    Ok(())
}

fn node_id(core: &AppCore, target: &ActionTarget) -> Result<String> {
    let conn = core.db.get().map_err(failed)?;
    let node = match target.kind {
        ActionKind::Tab => repo::node::get(&conn, &target.id)
            .map_err(failed)?
            .filter(|node| node.node_type == repo::node::NodeType::Tab),
        ActionKind::Mission => {
            repo::node::find_by_ref(&conn, repo::node::NodeType::Mission, &target.id)
                .map_err(failed)?
        }
        ActionKind::Project => {
            repo::node::find_by_ref(&conn, repo::node::NodeType::Project, &target.id)
                .map_err(failed)?
        }
        ActionKind::Session => return Err(bad_request()),
    };
    node.map(|node| node.id).ok_or(Failure(
        ErrorCode::NotFound,
        "No sidebar item has that id.",
        None,
    ))
}
fn project_node(core: &AppCore, project: Option<String>) -> Result<Option<String>> {
    project
        .map(|id| {
            node_id(
                core,
                &ActionTarget {
                    kind: ActionKind::Project,
                    id,
                },
            )
        })
        .transpose()
}
fn nodes(core: &AppCore, order: &[ActionTarget]) -> Result<Vec<String>> {
    order.iter().map(|target| node_id(core, target)).collect()
}
fn session_result(session: p::SpawnedSession) -> Value {
    json!({"session":session.id})
}
fn session_placement_result(
    session: p::SpawnedSession,
    placement: ops::session::pane_io::TabPlacement,
) -> Value {
    json!({
        "session": session.id,
        "tabId": placement.tab_id,
        "paneId": placement.pane_id,
    })
}
fn finish_direct_launch_with_optional_tab(
    core: &AppCore,
    session: p::SpawnedSession,
    create_tab: bool,
) -> Value {
    if !create_tab {
        return session_result(session);
    }
    match ops::session::pane_io::ensure_single_pane_tab_for_direct_session(core, &session.id) {
        Ok(placement) => session_placement_result(session, placement),
        Err(error) => {
            log::warn!(
                "companion createTab placement failed after launching session {}: {error}",
                session.id
            );
            json!({
                "session": session.id,
                "tabId": Value::Null,
                "paneId": Value::Null,
                "placementError": true,
            })
        }
    }
}
fn mission_changed(core: &AppCore, id: Option<&str>) {
    match id {
        Some(id) => core
            .events
            .emit("mission/changed", &json!({"mission_id":id})),
        None => core.events.emit("mission/changed", &()),
    }
}

fn pane_layout(pane: ActionPane, slots: &mut Vec<Option<String>>) -> Result<Value> {
    match pane {
        ActionPane::Leaf { id, session } => {
            slots.push(session.clone());
            Ok(json!({"kind":"leaf", "id":id, "session_id":session}))
        }
        ActionPane::Split {
            id,
            split,
            sizes,
            a,
            b,
        } => {
            if !matches!(split, SplitDirection::Row | SplitDirection::Column)
                || sizes.iter().any(|size| !size.is_finite() || *size <= 0.)
            {
                return Err(bad_request());
            }
            let scale = sizes[0].max(sizes[1]);
            let weights = [sizes[0] / scale, sizes[1] / scale];
            let total = weights[0] + weights[1];
            let sizes = [weights[0] / total * 100., weights[1] / total * 100.];
            Ok(
                json!({"kind":"split","id":id,"orientation":split,"sizes":sizes,
                "a":pane_layout(*a,slots)?,"b":pane_layout(*b,slots)?}),
            )
        }
    }
}
fn drawer_layout(core: &AppCore, node: Option<&str>, shells: Vec<String>) -> Result<Value> {
    let conn = core.db.get().map_err(failed)?;
    for session in &shells {
        if !repo::session::effective_runtime(&conn, session)
            .map_err(failed)?
            .as_deref()
            .and_then(p::Runtime::parse)
            .is_some_and(p::Runtime::is_shell)
        {
            return Err(bad_request());
        }
    }
    let layout = node
        .map(|id| repo::node::get(&conn, id))
        .transpose()
        .map_err(failed)?
        .flatten()
        .and_then(|node| node.layout);
    let mut drawer: Value = layout
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(failed)?
        .and_then(|mut layout| layout.get_mut("drawer").map(Value::take))
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let active = drawer["active"].as_u64().unwrap_or(0) as usize;
    let selected = drawer["shells"].get(active).and_then(Value::as_str);
    let next = selected
        .and_then(|id| shells.iter().position(|shell| shell == id))
        .unwrap_or_else(|| active.min(shells.len().saturating_sub(1)));
    drawer["shells"] = json!(shells);
    if next != 0 || drawer.get("active").is_some() {
        drawer["active"] = json!(next);
    }
    Ok(drawer)
}

fn usable_folder(core: &AppCore, path: &str) -> Result<()> {
    let path_owned = std::path::PathBuf::from(path);
    match core
        .files
        .path_lookup
        .run(std::path::Path::new(path), move |_| {
            Ok(std::fs::read_dir(&path_owned).is_ok())
        }) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Failure(
            ErrorCode::BadRequest,
            "Choose an accessible folder on the host.",
            None,
        )),
        Err(error) if error.is_timeout() => Err(path_unavailable()),
        Err(_) => Err(Failure(
            ErrorCode::BadRequest,
            "Choose an accessible folder on the host.",
            None,
        )),
    }
}
fn start_cwd(
    core: &AppCore,
    project: Option<&str>,
    role: Option<&str>,
    cwd: Option<String>,
    require_repo_dir: bool,
) -> Result<Option<String>> {
    let project_cwd = if cwd.is_none() {
        match project {
            Some(project) => {
                let conn = core.db.get().map_err(failed)?;
                ops::project::get(&conn, project).map_err(failed)?.cwd
            }
            None => None,
        }
    } else {
        None
    };
    let role_cwd = if cwd.is_none() && project_cwd.is_none() {
        let conn = core.db.get().map_err(failed)?;
        role.map(|id| {
            ops::role::get(&conn, id)
                .map_err(failed)
                .map(|role| role.working_dir)
        })
        .transpose()?
        .flatten()
    } else {
        None
    };
    let effective = match cwd.or(project_cwd).or(role_cwd) {
        Some(cwd) => cwd,
        None if require_repo_dir => {
            return Err(worktree_failure(
                ErrorCode::BadRequest,
                p::WorktreeError::invalid_input(),
            ));
        }
        None => runner_core::app_paths::home_dir()
            .ok_or_else(bad_request)?
            .to_string_lossy()
            .into_owned(),
    };
    usable_folder(core, &effective)?;
    Ok(Some(effective))
}

impl DaemonCore {
    pub(super) fn action(&self, request: ActionRequest) -> Result<Value> {
        let core = self.core()?;
        let core = core.as_ref();
        use ActionRequest::*;
        match request {
            Role { role: id, .. } => {
                serde_json::to_value(role_record(role(core, &id)?)).map_err(failed)
            }
            Crew { crew: id, .. } => {
                let crew = crew(core, &id)?;
                let slots = ops::slot::slot_list(core, &id)
                    .map_err(failed)?
                    .into_iter()
                    .map(|item| {
                        let slot = item.slot;
                        SlotRecord {
                            id: slot.id,
                            handle: slot.slot_handle,
                            role: slot.role_id,
                            lead: false,
                            runtime: slot.runtime_override,
                            model: slot.model_override,
                            effort: slot.effort_override,
                            speed: wire_speed(slot.codex_speed_override),
                        }
                    })
                    .collect();
                serde_json::to_value(CrewRecord {
                    id: crew.id,
                    name: crew.name,
                    conventions: crew.system_prompt_addendum,
                    slots,
                })
                .map_err(failed)
            }
            CreateRole {
                handle: value,
                name: display_name,
                runtime,
                command,
                args,
                working_dir,
                system_prompt,
                model,
                effort,
                speed: value_speed,
                permission_mode,
                ..
            } => {
                handle(&value)?;
                name(&display_name)?;
                let runtime = agent(&runtime)?;
                let codex_speed = speed(value_speed)?;
                let permission_mode =
                    permission(permission_mode)?.unwrap_or(p::permissions::PermissionMode::Default);
                if repo::role::get_by_handle(&*core.db.get().map_err(failed)?, &value)
                    .map_err(failed)?
                    .is_some()
                {
                    return Err(Failure(
                        ErrorCode::Failed,
                        "That role handle is already in use. Choose another handle in the catalog.",
                        None,
                    ));
                }
                let role = ops::role::role_create(
                    core,
                    p::role::CreateRoleInput {
                        handle: value,
                        display_name,
                        runtime,
                        command: command.unwrap_or_else(|| {
                            runtime
                                .command()
                                .expect("agent runtime has a command")
                                .into()
                        }),
                        args,
                        working_dir,
                        system_prompt,
                        env: Default::default(),
                        model,
                        effort,
                        codex_speed,
                        permission_mode,
                    },
                )
                .map_err(failed)?;
                core.events.emit("role/changed", &());
                Ok(json!({"role":role.id}))
            }
            UpdateRole {
                role: id,
                name: display_name,
                runtime,
                command,
                args,
                working_dir,
                system_prompt,
                model,
                effort,
                speed: value_speed,
                permission_mode,
                ..
            } => {
                role(core, &id)?;
                name(&display_name)?;
                let runtime = agent(&runtime)?;
                let codex_speed = speed(value_speed)?;
                let permission_mode = permission(permission_mode)?;
                ops::role::role_update(
                    core,
                    &id,
                    p::role::UpdateRoleInput {
                        display_name: Some(display_name),
                        runtime: Some(runtime),
                        command: Some(command.unwrap_or_else(|| {
                            runtime
                                .command()
                                .expect("agent runtime has a command")
                                .into()
                        })),
                        args: Some(args),
                        working_dir: Some(working_dir),
                        system_prompt: Some(system_prompt),
                        env: None,
                        model: Some(model),
                        effort: Some(effort),
                        codex_speed: Some(codex_speed),
                        permission_mode,
                    },
                )
                .map_err(failed)?;
                core.events.emit("role/changed", &());
                Ok(Value::Null)
            }
            DeleteRole { role: id, .. } => {
                role(core, &id)?;
                role_delete_allowed(core, &id)?;
                ops::role::role_delete(core, &id).map_err(failed)?;
                core.events.emit("role/changed", &());
                Ok(Value::Null)
            }
            CreateCrew {
                name: value,
                conventions,
                ..
            } => {
                name(&value)?;
                let crew = ops::crew::crew_create(
                    core,
                    p::crew::CreateCrewInput {
                        name: value,
                        system_prompt_addendum: conventions,
                    },
                )
                .map_err(failed)?;
                core.events.emit("crew/changed", &());
                Ok(json!({"crew":crew.id}))
            }
            UpdateCrew {
                crew: id,
                name: value,
                conventions,
                ..
            } => {
                crew(core, &id)?;
                name(&value)?;
                ops::crew::crew_update(
                    core,
                    &id,
                    p::crew::UpdateCrewInput {
                        name: Some(value),
                        system_prompt_addendum: Some(conventions),
                    },
                )
                .map_err(failed)?;
                core.events.emit("crew/changed", &());
                Ok(Value::Null)
            }
            DeleteCrew { crew: id, .. } => {
                crew(core, &id)?;
                ops::crew::crew_delete(core, &id).map_err(failed)?;
                core.events.emit("crew/changed", &());
                core.events.emit("slot/changed", &());
                Ok(Value::Null)
            }
            AddSlot {
                crew: crew_id,
                role: role_id,
                handle,
                runtime,
                model,
                ..
            } => {
                crew(core, &crew_id)?;
                role(core, &role_id)?;
                available_slot_handle(core, &crew_id, None, &handle)?;
                let runtime_override = runtime.as_deref().map(agent).transpose()?;
                let slot = ops::slot::slot_create(
                    core,
                    p::slot::CreateSlotInput {
                        crew_id,
                        role_id,
                        slot_handle: handle,
                        runtime_override,
                        model_override: model,
                    },
                )
                .map_err(failed)?;
                core.events.emit("slot/changed", &());
                Ok(json!({"slot":slot.slot.id}))
            }
            UpdateSlot {
                slot: id,
                handle,
                runtime,
                model,
                effort,
                speed: value_speed,
                ..
            } => {
                let slot = slot(core, &id)?;
                available_slot_handle(core, &slot.crew_id, Some(&id), &handle)?;
                let runtime_override = runtime.as_deref().map(agent).transpose()?;
                let codex_speed_override = speed(value_speed)?;
                ops::slot::slot_update(
                    core,
                    &id,
                    p::slot::UpdateSlotInput {
                        slot_handle: Some(handle),
                        runtime_override: Some(runtime_override),
                        model_override: Some(model),
                        effort_override: Some(effort),
                        codex_speed_override: Some(codex_speed_override),
                    },
                )
                .map_err(failed)?;
                core.events.emit("slot/changed", &());
                Ok(Value::Null)
            }
            RemoveSlot { slot: id, .. } => {
                slot(core, &id)?;
                ops::slot::slot_delete(core, &id).map_err(failed)?;
                core.events.emit("slot/changed", &());
                Ok(Value::Null)
            }
            ReorderSlots {
                crew: id, order, ..
            } => {
                crew(core, &id)?;
                let current = repo::slot::ids_for_crew(&*core.db.get().map_err(failed)?, &id)
                    .map_err(failed)?;
                let mut expected = current;
                expected.sort();
                let mut actual = order.clone();
                actual.sort();
                if actual != expected {
                    return Err(bad_request());
                }
                ops::slot::slot_reorder(core, &id, order).map_err(failed)?;
                core.events.emit("slot/changed", &());
                Ok(Value::Null)
            }
            RuntimeTaskStart { runtime, .. } => {
                let runtime = agent(&runtime)?;
                serde_json::to_value(
                    ops::runtime_tasks::start(core, runtime).map_err(launch_failed)?,
                )
                .map_err(failed)
            }
            RuntimeTask { runtime, .. } => {
                let runtime = agent(&runtime)?;
                serde_json::to_value(
                    ops::runtime_tasks::list(core)
                        .into_iter()
                        .find(|task| task.runtime == runtime),
                )
                .map_err(failed)
            }
            Catalog { .. } => serde_json::to_value(catalog(core)?).map_err(failed),
            Usage { popover, .. } => {
                core.usage
                    .request_refresh(core.clone(), usage_refresh_reason(popover));
                serde_json::to_value(usage(core)?).map_err(failed)
            }
            Folders { path, .. } => {
                serde_json::to_value(folders(&core.files.path_lookup, path)?).map_err(failed)
            }
            StartChat {
                role,
                runtime,
                model,
                effort,
                speed,
                project,
                cwd,
                worktree,
                initial_prompt,
                create_tab,
                cols,
                rows,
                ..
            } => {
                if let Some(ref spec) = worktree {
                    validate_worktree_spec(spec)?;
                }
                if initial_prompt
                    .as_deref()
                    .is_some_and(|prompt| prompt.trim().is_empty())
                {
                    return Err(bad_request());
                }
                let cwd = start_cwd(
                    core,
                    project.as_deref(),
                    role.as_deref(),
                    cwd,
                    worktree.is_some(),
                )?;
                let speed = speed
                    .map(|value| {
                        serde_json::from_value::<p::CodexSpeed>(Value::String(value))
                            .map_err(|_| bad_request())
                    })
                    .transpose()?;
                if role.is_none() && runtime.is_none() {
                    return Err(bad_request());
                }
                let session = ops::session::session_start_direct(
                    core,
                    ops::session::DirectLaunch {
                        role_id: role,
                        runtime,
                        model,
                        effort,
                        speed,
                        scope: p::ProjectScope::or_root(project),
                        cwd,
                        worktree,
                        cols: Some(cols),
                        rows: Some(rows),
                        initial_prompt,
                        ..Default::default()
                    },
                )
                .map(|out| out.session)
                .map_err(launch_failed)?;
                Ok(finish_direct_launch_with_optional_tab(
                    core, session, create_tab,
                ))
            }
            StartShell {
                project,
                cwd,
                worktree,
                create_tab,
                cols,
                rows,
                ..
            } => {
                if let Some(ref spec) = worktree {
                    validate_worktree_spec(spec)?;
                }
                let cwd = start_cwd(core, project.as_deref(), None, cwd, worktree.is_some())?;
                let session = ops::session::session_start_shell_in(
                    core,
                    p::ProjectScope::or_root(project),
                    cwd,
                    Some(cols),
                    Some(rows),
                    worktree,
                )
                .map_err(launch_failed)?;
                Ok(finish_direct_launch_with_optional_tab(
                    core, session, create_tab,
                ))
            }
            Stop { session, .. } => ops::session::session_stop(core, &session)
                .map(|_| Value::Null)
                .map_err(launch_failed),
            MarkViewed { session, .. } => {
                ops::node::mark_direct_sessions_viewed(core, &[session]).map_err(launch_failed)?;
                Ok(Value::Null)
            }
            Close { session, .. } => ops::session::session_close(core, &session)
                .map(|_| Value::Null)
                .map_err(launch_failed),
            Resume {
                session,
                cols,
                rows,
                restore_in_main,
                ..
            } => ops::session::session_resume(
                core,
                &session,
                Some(cols),
                Some(rows),
                restore_in_main,
            )
            .map(session_result)
            .map_err(launch_failed),
            Restart {
                session,
                cols,
                rows,
                ..
            } => ops::session::session_restart(core, &session, Some(cols), Some(rows))
                .map(session_result)
                .map_err(launch_failed),
            Fork {
                session,
                title,
                create_tab,
                cols,
                rows,
                ..
            } => {
                let session =
                    ops::session::session_fork(core, &session, title, Some(cols), Some(rows))
                        .map_err(launch_failed)?;
                Ok(finish_direct_launch_with_optional_tab(
                    core, session, create_tab,
                ))
            }
            Rename { target, name, .. } => {
                match target.kind {
                    ActionKind::Session => {
                        ops::session::session_rename(core, &target.id, Some(name))
                            .map_err(failed)?
                    }
                    ActionKind::Tab => {
                        ops::node::node_rename(core, node_id(core, &target)?, name)
                            .map_err(failed)?;
                    }
                    ActionKind::Mission => {
                        let mission = crate::daemon::block_on(ops::mission::mission_rename_impl(
                            core, target.id, name,
                        ))
                        .map_err(failed)?;
                        mission_changed(core, Some(&mission.id));
                    }
                    ActionKind::Project => {
                        ops::project::project_rename(core, target.id, name).map_err(failed)?;
                    }
                }
                Ok(Value::Null)
            }
            Archive {
                target,
                with_missions,
                ..
            } => {
                match target.kind {
                    ActionKind::Session => {
                        let archived = ops::session::session_archive_direct_with_missions(
                            core,
                            &target.id,
                            with_missions,
                        )
                        .map_err(failed)?;
                        if with_missions {
                            return Ok(json!({"archivedMissions": archived}));
                        }
                    }
                    ActionKind::Tab => {
                        ops::node::node_tab_delete_preserving_apps(core, &node_id(core, &target)?)
                            .map_err(|error| {
                            if error.to_string().contains(
                                "tab has local Files panes; layout changes require the host",
                            ) {
                                Failure(
                                ErrorCode::Failed,
                                "This tab has a local Files pane. Change its layout on the host.",
                                None,
                            )
                            } else {
                                failed(error)
                            }
                        })?
                    }
                    ActionKind::Mission => {
                        let mission = crate::daemon::block_on(ops::mission::mission_archive_impl(
                            core, target.id,
                        ))
                        .map_err(failed)?;
                        mission_changed(core, Some(&mission.id));
                    }
                    ActionKind::Project => return Err(bad_request()),
                }
                Ok(Value::Null)
            }
            Layout {
                target,
                project,
                name,
                panes,
                shells,
                ..
            } => {
                match target.kind {
                    ActionKind::Tab => {
                        if !shells.is_empty() {
                            return Err(Failure(
                                ErrorCode::BadRequest,
                                "Chat tabs have no terminal drawer; add a shell pane instead.",
                                None,
                            ));
                        }
                        let mut slots = vec![];
                        let tree = pane_layout(panes, &mut slots)?;
                        let layout = json!({"tree":tree,"slots":slots}).to_string();
                        ops::node::node_tab_upsert_preserving_apps(
                            core,
                            p::NodeTabUpsertInput {
                                id: target.id.clone(),
                                parent_id: project_node(core, project)?,
                                name,
                                layout,
                            },
                        )
                        .map_err(|error| {
                            if error.to_string().contains(
                                "tab has local Files panes; layout changes require the host",
                            ) {
                                Failure(
                                    ErrorCode::Failed,
                                    "This tab has a local Files pane. Change its layout on the host.",
                                    None,
                                )
                            } else {
                                failed(error)
                            }
                        })?;
                    }
                    ActionKind::Mission => {
                        let node = node_id(core, &target)?;
                        let drawer = drawer_layout(core, Some(&node), shells)?;
                        ops::node::node_mission_layout_set(
                            core,
                            &node,
                            json!({"drawer":drawer}).to_string(),
                        )
                        .map_err(failed)?;
                    }
                    _ => return Err(bad_request()),
                }
                Ok(json!({"target":target}))
            }
            Pin { target, pinned, .. } => {
                match target.kind {
                    ActionKind::Tab => {
                        ops::node::node_set_pinned(core, node_id(core, &target)?, pinned)
                            .map_err(failed)?;
                    }
                    ActionKind::Mission => {
                        let mission = crate::daemon::block_on(ops::mission::mission_pin_impl(
                            core, target.id, pinned,
                        ))
                        .map_err(failed)?;
                        mission_changed(core, Some(&mission.id));
                    }
                    _ => return Err(bad_request()),
                }
                Ok(Value::Null)
            }
            Move {
                target,
                project,
                order,
                ..
            } => {
                ops::node::node_move_companion(
                    core,
                    node_id(core, &target)?,
                    project_node(core, project)?,
                    nodes(core, &order)?,
                )
                .map_err(failed)?;
                Ok(Value::Null)
            }
            ReorderPinned { order, .. } => {
                ops::node::node_reorder_pinned_companion(core, nodes(core, &order)?)
                    .map_err(failed)?;
                Ok(Value::Null)
            }
            CreateProject { name, path, .. } => {
                let row = ops::project::project_create_checked(core, name, path)
                    .map_err(launch_failed)?;
                Ok(json!({"project":row.id}))
            }
            UpdateProject {
                project,
                name,
                path,
                ..
            } => {
                let cwd = match path {
                    None => runner_core::protocol::project::ProjectCwdUpdate::Keep,
                    Some(None) => runner_core::protocol::project::ProjectCwdUpdate::Clear,
                    Some(Some(path)) => runner_core::protocol::project::ProjectCwdUpdate::Set(path),
                };
                let row = ops::project::project_update_checked(core, project, name, cwd).map_err(
                    |error| {
                        if error.to_string().starts_with("project not found:") {
                            Failure(ErrorCode::NotFound, "Project not found.", None)
                        } else {
                            launch_failed(error)
                        }
                    },
                )?;
                Ok(json!({"project":row.id}))
            }
            DeleteProject {
                project,
                force,
                keep_members,
                ..
            } => {
                let result = if keep_members {
                    ops::project::project_delete_keep_members(core, project)
                } else {
                    crate::daemon::block_on(
                        ops::project::project_delete_checked_preserving_app_tabs(
                            core, project, force,
                        ),
                    )
                }
                .map_err(|error| {
                    if error.to_string() == "project has running members" {
                        Failure(
                            ErrorCode::Failed,
                            "The project has running chats or missions.",
                            None,
                        )
                    } else {
                        failed(error)
                    }
                })?;
                Ok(
                    json!({"archivedMissions":result.archived_mission_ids,"archivedSessions":result.archived_session_ids}),
                )
            }
            StartMission {
                crew,
                project,
                title,
                goal,
                cwd,
                worktree,
                cols,
                rows,
                ..
            } => {
                if crew.as_deref().is_some_and(|id| id.trim().is_empty()) {
                    return Err(bad_request());
                }
                if let Some(ref spec) = worktree {
                    validate_worktree_spec(spec)?;
                }
                let cwd = start_cwd(core, project.as_deref(), None, cwd, worktree.is_some())?;
                let output = crate::daemon::block_on(ops::mission::mission_start_impl_with_size(
                    core,
                    p::MissionStart {
                        crew_id: crew,
                        scope: p::ProjectScope::or_root(project),
                        title,
                        goal_override: goal,
                        cwd,
                        worktree,
                        started_by_session_id: None,
                        no_report: false,
                    },
                    Some((cols, rows)),
                ))
                .map_err(launch_failed)?;
                mission_changed(core, None);
                Ok(json!({"mission":output.mission.id}))
            }
            DismissQuestion {
                ref mission,
                ref question,
                ..
            }
            | ReopenQuestion {
                ref mission,
                ref question,
                ..
            } => {
                let kind = if matches!(request, DismissQuestion { .. }) {
                    runner_core::SignalKind::DismissQuestion
                } else {
                    runner_core::SignalKind::ReopenQuestion
                };
                crate::daemon::block_on(ops::mission::mission_signal_impl(
                    core,
                    p::PostSignalInput {
                        mission_id: mission.clone(),
                        from: None,
                        signal_type: kind.as_str().into(),
                        payload: json!({"question_id":question}),
                    },
                ))
                .map_err(failed)?;
                Ok(Value::Null)
            }
            StopMission { mission, .. } => {
                crate::daemon::block_on(ops::mission::mission_stop_impl(core, mission))
                    .map_err(launch_failed)?;
                mission_changed(core, None);
                Ok(Value::Null)
            }
            ResumeMission {
                mission,
                cols,
                rows,
                restore_in_main,
                ..
            } => {
                let output = ops::mission::mission_resume_with_size_and_options(
                    core,
                    &mission,
                    Some((cols, rows)),
                    restore_in_main,
                )
                .map_err(launch_failed)?;
                mission_changed(core, None);
                Ok(json!({"mission":output.mission_id,"sessions":output.resumed_session_ids}))
            }
            LinkMission {
                mission, session, ..
            } => {
                let mission = ops::mission::link::mission_link(
                    core,
                    p::MissionLinkInput {
                        mission_id: mission,
                        session_id: session,
                        no_report: false,
                        caller_session_id: None,
                    },
                )
                .map_err(failed)?;
                mission_changed(core, Some(&mission.id));
                Ok(Value::Null)
            }
            UnlinkMission { mission, .. } => {
                let mission = ops::mission::link::mission_unlink(core, &mission).map_err(failed)?;
                mission_changed(core, Some(&mission.id));
                Ok(Value::Null)
            }
            AddMissionRole {
                mission: mission_id,
                role: role_id,
                handle: slot_handle,
                runtime,
                model,
                effort,
                speed: value_speed,
                task,
                cols,
                rows,
                ..
            } => {
                let runtime = runtime.as_deref().map(agent).transpose()?;
                let speed = speed(value_speed)?;
                if let Some(value) = slot_handle.as_deref() {
                    handle(value)?;
                }
                mission_exists(core, &mission_id)?;
                role(core, &role_id)?;
                let size = (cols.clamp(20, 512), rows.clamp(8, 256));
                let output = ops::mission::roles::add_role_with_size(
                    core,
                    p::MissionAddRoleInput {
                        mission_id,
                        role_id,
                        handle: slot_handle,
                        runtime,
                        model,
                        effort,
                        speed,
                        task,
                        execution_target: None,
                    },
                    Some(size),
                )
                .map_err(role_failed)?;
                mission_changed(core, None);
                core.events.emit(
                    "session/updated",
                    &json!({"mission_id": output.mission_id, "session_id": output.session_id}),
                );
                Ok(json!({
                    "mission": output.mission_id,
                    "handle": output.handle,
                    "session": output.session_id,
                }))
            }
            RemoveMissionRole {
                mission: mission_id,
                handle: slot_handle,
                ..
            } => {
                if slot_handle.trim().is_empty() {
                    return Err(bad_request());
                }
                mission_exists(core, &mission_id)?;
                let output = ops::mission::roles::remove_role(core, &mission_id, &slot_handle)
                    .map_err(role_failed)?;
                mission_changed(core, None);
                core.events.emit(
                    "session/updated",
                    &json!({"mission_id": output.mission_id, "session_id": output.session_id}),
                );
                Ok(json!({
                    "mission": output.mission_id,
                    "handle": output.handle,
                    "session": output.session_id,
                }))
            }
            WorktreeCheckout { cwd, project, .. } => {
                serde_json::to_value(worktree_checkout(core, &cwd, project.as_deref())?)
                    .map_err(failed)
            }
            WorktreeList { cwd, .. } => {
                serde_json::to_value(worktree_list(core, &cwd)?).map_err(failed)
            }
            WorktreeBranches { cwd, .. } => {
                serde_json::to_value(worktree_branches(core, &cwd)?).map_err(failed)
            }
            WorktreeCheck {
                cwd, branch, base, ..
            } => serde_json::to_value(worktree_check(core, &cwd, &branch, base.as_deref())?)
                .map_err(failed),
            WorktreeArchivePreview {
                sessions, missions, ..
            } => serde_json::to_value(worktree_archive_preview(core, sessions, missions)?)
                .map_err(failed),
            WorktreeRemove {
                main_checkout,
                path,
                branch,
                commit,
                ..
            } => serde_json::to_value(worktree_remove(
                core,
                &main_checkout,
                &path,
                branch.as_deref(),
                commit.as_deref(),
            )?)
            .map_err(failed),
        }
    }
}

fn worktree_checkout(
    core: &AppCore,
    cwd: &str,
    project: Option<&str>,
) -> Result<WorktreeCheckoutResult> {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return Err(worktree_failure(
            ErrorCode::BadRequest,
            p::WorktreeError::invalid_input(),
        ));
    }
    let deadline = std::time::Instant::now() + core.files.overview_deadline();
    let checkout = crate::files::worktree::worktree_checkout_with_deadline(
        core,
        std::path::Path::new(trimmed),
        project,
        Some(deadline),
    )
    .map_err(launch_failed)?;
    let default_base = match &checkout {
        p::WorktreeCheckout::Git {
            top,
            missing: false,
            ..
        } => match core
            .files
            .worktree_default_base_bounded(top, Some(deadline))
        {
            Ok(base) => base.map(|base| base.branch),
            Err(error) if error.is_timeout() => return Err(path_unavailable()),
            Err(_) => None,
        },
        _ => None,
    };
    let mut wire_checkout = Checkout::from_protocol(&checkout, None);
    if let Checkout::Git {
        top, main_checkout, ..
    } = &mut wire_checkout
    {
        *top = shown_path(std::mem::take(top));
        *main_checkout = shown_path(std::mem::take(main_checkout));
    }
    Ok(WorktreeCheckoutResult {
        checkout: wire_checkout,
        default_base,
    })
}

fn worktree_list(core: &AppCore, cwd: &str) -> Result<WorktreeListResult> {
    use runner_core::app_paths::{normalize_checkout_path, normalized_checkout_starts_with};
    use std::collections::HashMap;
    use std::path::PathBuf;

    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return Err(worktree_failure(
            ErrorCode::BadRequest,
            p::WorktreeError::invalid_input(),
        ));
    }
    let deadline = std::time::Instant::now() + core.files.overview_deadline();
    let listed = core
        .files
        .worktree_list_detailed(std::path::Path::new(trimmed), Some(deadline))
        .map_err(launch_failed)?;

    let mut raw_occupants: Vec<(PathBuf, WorktreeOccupant)> = Vec::new();
    {
        let conn = core.db.get().map_err(failed)?;
        let project_cwds: HashMap<String, String> = repo::project::list(&conn)
            .map_err(failed)?
            .into_iter()
            .filter_map(|project| {
                let cwd = project.cwd.filter(|c| !c.trim().is_empty())?;
                Some((project.id, cwd))
            })
            .collect();

        for direct in repo::session::list_recent_direct(&conn).map_err(failed)? {
            let row = &direct.row;
            if row.archived_at.is_some() || row.status != crate::model::SessionStatus::Running {
                continue;
            }
            let runtime = repo::session::effective_runtime(&conn, &row.id).map_err(failed)?;
            let is_shell = runtime
                .as_deref()
                .and_then(p::Runtime::parse)
                .is_some_and(p::Runtime::is_shell);
            let live_cwd = is_shell
                .then(|| {
                    core.sessions
                        .terminal_model(&row.id)
                        .ok()
                        .and_then(|model| model.live_cwd())
                })
                .flatten();
            let occ_cwd = live_cwd.or_else(|| {
                row.cwd
                    .as_deref()
                    .filter(|c| !c.trim().is_empty())
                    .map(PathBuf::from)
                    .or_else(|| {
                        row.project_id
                            .as_deref()
                            .and_then(|pid| project_cwds.get(pid))
                            .map(PathBuf::from)
                    })
            });
            if let Some(path) = occ_cwd {
                raw_occupants.push((
                    path,
                    WorktreeOccupant {
                        kind: if is_shell {
                            WorktreeOccupantKind::Terminal
                        } else {
                            WorktreeOccupantKind::Chat
                        },
                        handle: None,
                    },
                ));
            }
        }

        let missions = repo::mission::list(&conn, None).map_err(failed)?;
        for mission in missions {
            if mission.archived_at.is_some() {
                continue;
            }
            let mission_fallback = mission
                .cwd
                .as_deref()
                .filter(|c| !c.trim().is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    mission
                        .project_id
                        .as_deref()
                        .and_then(|pid| project_cwds.get(pid))
                        .map(PathBuf::from)
                });
            let rows = ops::session::list_for_mission(&conn, &core.app_data_dir, &mission.id)
                .map_err(failed)?;
            for row in rows {
                if row.session.status != p::SessionStatus::Running {
                    continue;
                }
                let is_shell = p::Runtime::parse(&row.runtime).is_some_and(p::Runtime::is_shell);
                let live_cwd = is_shell
                    .then(|| {
                        core.sessions
                            .terminal_model(&row.session.id)
                            .ok()
                            .and_then(|model| model.live_cwd())
                    })
                    .flatten();
                let occ_cwd = live_cwd
                    .or_else(|| {
                        row.session
                            .cwd
                            .as_deref()
                            .filter(|c| !c.trim().is_empty())
                            .map(PathBuf::from)
                    })
                    .or_else(|| mission_fallback.clone());
                if let Some(path) = occ_cwd {
                    raw_occupants.push((
                        path,
                        if is_shell {
                            WorktreeOccupant {
                                kind: WorktreeOccupantKind::Terminal,
                                handle: None,
                            }
                        } else {
                            WorktreeOccupant {
                                kind: WorktreeOccupantKind::MissionSlot,
                                handle: Some(row.handle),
                            }
                        },
                    ));
                }
            }
        }
    }

    let mut occupants_by_entry: Vec<Vec<WorktreeOccupant>> = vec![Vec::new(); listed.entries.len()];
    if !raw_occupants.is_empty() {
        let raw_paths: Vec<PathBuf> = raw_occupants.iter().map(|(path, _)| path.clone()).collect();
        let resolved =
            core.files
                .path_lookup
                .run_many(&raw_paths, Some(deadline), 16, |path, _| {
                    Ok(normalize_checkout_path(path))
                });
        for ((_, occupant), outcome) in raw_occupants.into_iter().zip(resolved) {
            let Ok(occ_path) = outcome else {
                continue;
            };
            let matched = listed
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    !entry.prunable && normalized_checkout_starts_with(&occ_path, &entry.path)
                })
                .max_by_key(|(_, entry)| entry.path.components().count())
                .map(|(index, _)| index);
            if let Some(index) = matched {
                occupants_by_entry[index].push(occupant);
            }
        }
    }

    let entries = listed
        .entries
        .into_iter()
        .zip(occupants_by_entry)
        .map(|(entry, occupants)| WorktreeListEntry {
            path: shown_path(entry.path.to_string_lossy().into_owned()),
            kind: match entry.kind {
                p::files::WorktreeKind::Main => CheckoutKind::Main,
                p::files::WorktreeKind::Linked => CheckoutKind::Linked,
            },
            managed: entry.managed,
            branch: entry.branch,
            commit: entry.commit,
            locked: entry.locked,
            prunable: entry.prunable,
            uncommitted: entry.uncommitted,
            occupants,
            launch_cwd: shown_path(entry.launch_cwd.to_string_lossy().into_owned()),
        })
        .collect();

    Ok(WorktreeListResult {
        main_checkout: shown_path(listed.main_checkout.to_string_lossy().into_owned()),
        entries,
    })
}

fn worktree_branches(core: &AppCore, cwd: &str) -> Result<WorktreeBranchesResult> {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return Err(worktree_failure(
            ErrorCode::BadRequest,
            p::WorktreeError::invalid_input(),
        ));
    }
    let deadline = std::time::Instant::now() + core.files.overview_deadline();
    let branches = crate::files::changes::changes_branches_bounded(
        &core.files,
        std::path::Path::new(trimmed),
        Some(deadline),
    )
    .map_err(launch_failed)?;
    Ok(branches.into())
}

fn worktree_check(
    core: &AppCore,
    cwd: &str,
    branch: &str,
    base: Option<&str>,
) -> Result<WorktreeCheckResult> {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return Err(worktree_failure(
            ErrorCode::BadRequest,
            p::WorktreeError::invalid_input(),
        ));
    }
    let deadline = std::time::Instant::now() + core.files.overview_deadline();
    let check = core
        .files
        .worktree_check_bounded_safe(std::path::Path::new(trimmed), branch, base, Some(deadline))
        .map_err(launch_failed)?;
    Ok(match check {
        p::WorktreeNameCheck::NewBranch { base, path } => WorktreeCheckResult::NewBranch {
            base,
            path: shown_path(path.to_string_lossy().into_owned()),
        },
        p::WorktreeNameCheck::ExistingBranch { commit, path } => {
            WorktreeCheckResult::ExistingBranch {
                commit,
                path: shown_path(path.to_string_lossy().into_owned()),
            }
        }
        p::WorktreeNameCheck::AlreadyCheckedOut { path } => {
            WorktreeCheckResult::AlreadyCheckedOut {
                path: shown_path(path.to_string_lossy().into_owned()),
            }
        }
        p::WorktreeNameCheck::Invalid { reason } => WorktreeCheckResult::Invalid { reason },
    })
}

fn worktree_archive_preview(
    core: &AppCore,
    sessions: Vec<WorktreeArchiveSessionTarget>,
    missions: Vec<String>,
) -> Result<WorktreeArchivePreviewResult> {
    use runner_core::app_paths::{
        checkout_path_lookup_key, is_existing_dir, normalize_checkout_path,
        normalized_checkout_starts_with, same_normalized_checkout_path,
    };
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::path::{Path, PathBuf};

    if sessions.is_empty() && missions.is_empty() {
        return Ok(WorktreeArchivePreviewResult {
            linked_missions: Vec::new(),
            candidates: Vec::new(),
        });
    }

    let mut linked_missions: Vec<String> = Vec::new();
    let mut linked_mission_set: HashSet<String> = HashSet::new();
    let mut excluded_sessions: HashSet<String> = sessions.iter().map(|s| s.id.clone()).collect();
    let mut excluded_missions: HashSet<String> = missions.iter().cloned().collect();
    let mut target_cwds: Vec<(String, Option<String>)> = Vec::new();
    let mut seen_target_cwds: HashSet<(String, Option<String>)> = HashSet::new();
    let mut surviving_cwds: Vec<PathBuf> = Vec::new();
    let mut seen_surviving_cwds: HashSet<PathBuf> = HashSet::new();

    {
        let conn = core.db.get().map_err(failed)?;
        let project_cwds: HashMap<String, String> = repo::project::list(&conn)
            .map_err(failed)?
            .into_iter()
            .filter_map(|project| {
                let cwd = project.cwd.filter(|c| !c.trim().is_empty())?;
                Some((project.id, cwd))
            })
            .collect();

        for target in &sessions {
            if target.with_missions {
                for mission in repo::mission::list_linked(&conn, &target.id).map_err(failed)? {
                    if linked_mission_set.insert(mission.id.clone()) {
                        linked_missions.push(mission.id.clone());
                    }
                    excluded_missions.insert(mission.id);
                }
            }
        }

        let mut mission_rows: HashMap<String, crate::model::Mission> = HashMap::new();
        for mission in repo::mission::list(&conn, None).map_err(failed)? {
            if mission.archived_at.is_none() {
                mission_rows.insert(mission.id.clone(), mission);
            }
        }

        for mission_id in &excluded_missions {
            if let Some(mission) = mission_rows.get(mission_id) {
                if let Some(cwd) = mission.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
                    let pair = (cwd.to_owned(), mission.project_id.clone());
                    if seen_target_cwds.insert(pair.clone()) {
                        target_cwds.push(pair);
                    }
                }
            }
            if let Some(node) =
                repo::node::find_by_ref(&conn, repo::node::NodeType::Mission, mission_id)
                    .map_err(failed)?
            {
                for shell_id in repo::node::session_ids(&node) {
                    if repo::session::effective_runtime(&conn, &shell_id)
                        .map_err(failed)?
                        .as_deref()
                        .and_then(p::Runtime::parse)
                        .is_some_and(p::Runtime::is_shell)
                    {
                        excluded_sessions.insert(shell_id);
                    }
                }
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT s.id, s.mission_id, s.project_id, s.cwd, s.status
                 FROM sessions s
                 WHERE s.archived_at IS NULL
                   AND (
                     s.mission_id IS NULL
                     OR EXISTS (SELECT 1 FROM missions m WHERE m.id = s.mission_id AND m.archived_at IS NULL)
                   )",
            )
            .map_err(failed)?;
        let mut rows = stmt.query([]).map_err(failed)?;
        while let Some(row) = rows.next().map_err(failed)? {
            let id: String = row.get(0).map_err(failed)?;
            let mission_id: Option<String> = row.get(1).map_err(failed)?;
            let project_id: Option<String> = row.get(2).map_err(failed)?;
            let cwd: Option<String> = row.get(3).map_err(failed)?;
            let status: String = row.get(4).map_err(failed)?;
            let effective_project = project_id.or_else(|| {
                mission_id
                    .as_deref()
                    .and_then(|mid| mission_rows.get(mid))
                    .and_then(|m| m.project_id.clone())
            });
            let effective_cwd = cwd
                .filter(|c| !c.trim().is_empty())
                .or_else(|| {
                    mission_id
                        .as_deref()
                        .and_then(|mid| mission_rows.get(mid))
                        .and_then(|m| m.cwd.clone())
                        .filter(|c| !c.trim().is_empty())
                })
                .or_else(|| {
                    effective_project
                        .as_deref()
                        .and_then(|pid| project_cwds.get(pid))
                        .cloned()
                });
            let is_excluded = excluded_sessions.contains(&id)
                || mission_id
                    .as_deref()
                    .is_some_and(|mid| excluded_missions.contains(mid));
            if is_excluded {
                if let Some(cwd) = effective_cwd {
                    let pair = (cwd, effective_project);
                    if seen_target_cwds.insert(pair.clone()) {
                        target_cwds.push(pair);
                    }
                }
            } else {
                if let Some(cwd) = effective_cwd {
                    let path = PathBuf::from(cwd);
                    if seen_surviving_cwds.insert(path.clone()) {
                        surviving_cwds.push(path);
                    }
                }
                if status == "running"
                    && repo::session::effective_runtime(&conn, &id)
                        .map_err(failed)?
                        .as_deref()
                        .and_then(p::Runtime::parse)
                        .is_some_and(p::Runtime::is_shell)
                    && let Some(live) = core
                        .sessions
                        .terminal_model(&id)
                        .ok()
                        .and_then(|model| model.live_cwd())
                    && seen_surviving_cwds.insert(live.clone())
                {
                    surviving_cwds.push(live);
                }
            }
        }

        for (mission_id, mission) in &mission_rows {
            if !excluded_missions.contains(mission_id)
                && let Some(cwd) = mission.cwd.as_deref().filter(|c| !c.trim().is_empty())
            {
                let path = PathBuf::from(cwd);
                if seen_surviving_cwds.insert(path.clone()) {
                    surviving_cwds.push(path);
                }
            }
        }
    }

    let deadline = std::time::Instant::now() + core.files.overview_deadline();
    let mut seen_tops: HashSet<PathBuf> = HashSet::new();
    let mut raw_candidates: Vec<(PathBuf, PathBuf)> = Vec::new();

    for (cwd, project_id) in target_cwds {
        let checkout = match crate::files::worktree::worktree_checkout_with_deadline(
            core,
            Path::new(&cwd),
            project_id.as_deref(),
            Some(deadline),
        ) {
            Ok(checkout) => checkout,
            Err(error) if error.is_timeout() => return Err(path_unavailable()),
            Err(_) => continue,
        };
        if let p::WorktreeCheckout::Git {
            top,
            main_checkout,
            kind: p::files::WorktreeKind::Linked,
            managed: true,
            missing: false,
            ..
        } = checkout
        {
            let key = checkout_path_lookup_key(&top);
            if seen_tops.insert(key) {
                raw_candidates.push((main_checkout, top));
            }
        }
    }

    if raw_candidates.is_empty() {
        return Ok(WorktreeArchivePreviewResult {
            linked_missions,
            candidates: Vec::new(),
        });
    }

    let mut normalized_survivors: Vec<PathBuf> = Vec::with_capacity(surviving_cwds.len());
    if !surviving_cwds.is_empty() {
        let resolved =
            core.files
                .path_lookup
                .run_many(&surviving_cwds, Some(deadline), 16, |path, _| {
                    Ok(normalize_checkout_path(path))
                });
        for outcome in resolved {
            match outcome {
                Ok(path) => normalized_survivors.push(path),
                Err(_) => {
                    // Fail closed when any surviving occupant's path cannot be resolved within
                    // the deadline: never offer to remove a checkout whose occupancy is unknown,
                    // while letting archive alone proceed cleanly with `linked_missions`.
                    return Ok(WorktreeArchivePreviewResult {
                        linked_missions,
                        candidates: Vec::new(),
                    });
                }
            }
        }
    }

    let unoccupied: Vec<(PathBuf, PathBuf)> = raw_candidates
        .into_iter()
        .filter(|(_, top)| {
            !normalized_survivors
                .iter()
                .any(|surviving| normalized_checkout_starts_with(surviving, top))
        })
        .collect();

    if unoccupied.is_empty() {
        return Ok(WorktreeArchivePreviewResult {
            linked_missions,
            candidates: Vec::new(),
        });
    }

    let mut repos_by_key: BTreeMap<PathBuf, (PathBuf, Vec<PathBuf>)> = BTreeMap::new();
    for (main_checkout, top) in &unoccupied {
        repos_by_key
            .entry(checkout_path_lookup_key(main_checkout))
            .or_insert_with(|| (main_checkout.clone(), Vec::new()))
            .1
            .push(top.clone());
    }

    let mut entries_by_repo: HashMap<PathBuf, Vec<(p::files::WorktreeEntry, Option<String>)>> =
        HashMap::new();
    for (repo_key, (main_checkout, candidate_tops)) in repos_by_key {
        let git_lookup = core.files.git_lookup();
        let main_owned = main_checkout.clone();
        let listed = core.files.path_lookup.run_with_deadline(
            &main_checkout,
            Some(deadline),
            move |budget| {
                let op_deadline = std::time::Instant::now() + budget;
                let Some(git) = git_lookup.find() else {
                    return Ok(Vec::new());
                };
                let git = git
                    .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
                let mut entries: Vec<p::files::WorktreeEntry> = Vec::new();
                let mut full_commits: Vec<Option<String>> = Vec::new();
                for (mut entry, full_commit) in git.worktrees_with_full_commits(&main_owned)? {
                    if entry.kind != p::files::WorktreeKind::Linked
                        || entry.prunable
                        || entry.locked
                        || !is_existing_dir(&entry.path)
                    {
                        continue;
                    }
                    let norm_entry = normalize_checkout_path(&entry.path);
                    if !crate::files::worktree::is_managed_worktree(&main_owned, &norm_entry)
                        || !candidate_tops
                            .iter()
                            .any(|top| same_normalized_checkout_path(&norm_entry, top))
                    {
                        continue;
                    }
                    entry.path = norm_entry;
                    entries.push(entry);
                    full_commits.push(full_commit);
                }
                let remaining = op_deadline.saturating_duration_since(std::time::Instant::now());
                if !remaining.is_zero() && !entries.is_empty() {
                    git.with_timeout(remaining)
                        .populate_worktree_uncommitted(&mut entries);
                }
                Ok(entries.into_iter().zip(full_commits).collect())
            },
        );
        match listed {
            Ok(entries) => {
                entries_by_repo.insert(repo_key, entries);
            }
            Err(error) if error.is_timeout() => return Err(path_unavailable()),
            Err(_) => {}
        }
    }

    let mut candidates = Vec::new();
    for (main_checkout, top) in unoccupied {
        let repo_key = checkout_path_lookup_key(&main_checkout);
        let Some(entries) = entries_by_repo.get(&repo_key) else {
            continue;
        };
        let Some((entry, full_commit)) = entries
            .iter()
            .find(|(entry, _)| same_normalized_checkout_path(&entry.path, &top))
        else {
            continue;
        };
        let (branch, commit) = match (&entry.branch, full_commit) {
            (Some(branch), _) => (Some(branch.clone()), None),
            (None, Some(commit)) => (None, Some(commit.clone())),
            (None, None) => continue,
        };
        candidates.push(WorktreeArchiveCandidate {
            main_checkout: shown_path(main_checkout.to_string_lossy().into_owned()),
            path: shown_path(entry.path.to_string_lossy().into_owned()),
            branch,
            commit,
            uncommitted: entry.uncommitted,
        });
    }

    Ok(WorktreeArchivePreviewResult {
        linked_missions,
        candidates,
    })
}

fn worktree_remove(
    core: &AppCore,
    main_checkout: &str,
    path: &str,
    branch: Option<&str>,
    commit: Option<&str>,
) -> Result<WorktreeRemoveResult> {
    if main_checkout.is_empty() || path.is_empty() {
        return Err(worktree_failure(
            ErrorCode::BadRequest,
            p::WorktreeError::invalid_input(),
        ));
    }
    let removed = core
        .files
        .worktree_remove_verified_from_pool(
            &core.db,
            std::path::Path::new(main_checkout),
            std::path::Path::new(path),
            branch,
            commit,
            |session_id| {
                core.sessions
                    .terminal_model(session_id)
                    .ok()
                    .and_then(|model| model.live_cwd())
            },
        )
        .map_err(launch_failed)?;
    Ok(WorktreeRemoveResult {
        path: shown_path(removed.path.to_string_lossy().into_owned()),
    })
}

fn usage_refresh_reason(popover: bool) -> p::usage::RefreshReason {
    if popover {
        p::usage::RefreshReason::Open
    } else {
        p::usage::RefreshReason::Schedule
    }
}

fn usage(core: &AppCore) -> Result<runner_core::companion::Usage> {
    let snapshot = core.usage.snapshot();
    let enabled = core.usage.enabled();
    let statuses = crate::ops::runtime::runtime_status_list(core).map_err(failed)?;
    let claude_wsl = statuses.uses_wsl(runner_core::Runtime::ClaudeCode);
    let agents: Vec<_> = statuses
        .runtimes
        .into_iter()
        .filter(|status| {
            enabled.contains(&status.name)
                && crate::runtimes::adapter(status.name).usage().is_some()
                && status.installed_for_usage()
        })
        .map(|status| UsageAgent {
            name: status.name.key().into(),
            value: snapshot.get(status.name).cloned().map(Into::into),
            error: snapshot.error(status.name).map(Into::into),
            sidebar: core.usage.shows_in_sidebar(status.name),
        })
        .collect();
    let active_claude_account = agents
        .iter()
        .any(|agent| !claude_wsl && agent.name == "claude-code")
        .then(|| {
            let accounts = crate::runtimes::claude_code::accounts::load(&core.db).ok()?;
            if accounts.accounts.len() <= 1 {
                return None;
            }
            accounts
                .accounts
                .into_iter()
                .find(|account| account.id == accounts.active_id)
                .map(|account| account.name)
        })
        .flatten();
    Ok(runner_core::companion::Usage {
        agents,
        refreshing: snapshot.refreshing,
        active_claude_account,
    })
}

fn folders(gate: &crate::files::PathLookupGate, path: Option<String>) -> Result<FolderPage> {
    let target = path
        .map(std::path::PathBuf::from)
        .or_else(runner_core::app_paths::home_dir)
        .ok_or_else(bad_request)?;
    let target_owned = target.clone();
    match gate.run(&target, move |_| Ok(folders_inner(target_owned))) {
        Ok(result) => result,
        Err(error) if error.is_timeout() => Err(path_unavailable()),
        Err(error) => Err(failed(error)),
    }
}

fn folders_inner(path: std::path::PathBuf) -> Result<FolderPage> {
    let path = path.canonicalize().map_err(|_| {
        Failure(
            ErrorCode::BadRequest,
            "Choose an accessible folder on the host.",
            None,
        )
    })?;
    let shown = ordinary(&path);
    let entries = std::fs::read_dir(&path).map_err(|_| {
        Failure(
            ErrorCode::BadRequest,
            "Choose an accessible folder on the host.",
            None,
        )
    })?;
    let mut folders = vec![];
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if entry.path().is_dir() {
            if let Some(name) = entry.file_name().to_str() {
                if exact(&shown.join(name)) {
                    folders.push(name.to_owned());
                }
            }
        }
    }
    folders.sort();
    Ok(FolderPage {
        path: shown.to_string_lossy().into_owned(),
        parent: shown.parent().map(|p| p.to_string_lossy().into_owned()),
        folders,
        drives: drives(),
    })
}

/// A Windows path as clients are shown it: without the `\\?\` prefix when
/// the ordinary spelling names the same folder.
#[cfg(windows)]
fn ordinary(path: &std::path::Path) -> std::path::PathBuf {
    let ordinary = crate::runtimes::ordinary_windows_path(path);
    if exact(&ordinary) {
        ordinary
    } else {
        path.to_path_buf()
    }
}

/// Whether Windows leaves `path` as written instead of normalizing it to
/// another folder, as it does by dropping a name's trailing dot or space.
#[cfg(windows)]
fn exact(path: &std::path::Path) -> bool {
    std::path::absolute(path).is_ok_and(|absolute| absolute == path)
}

#[cfg(not(windows))]
fn ordinary(path: &std::path::Path) -> std::path::PathBuf {
    path.to_path_buf()
}

#[cfg(not(windows))]
fn exact(_: &std::path::Path) -> bool {
    true
}

fn shown_path(path: String) -> String {
    ordinary(std::path::Path::new(&path))
        .to_string_lossy()
        .into_owned()
}

#[cfg(windows)]
fn drives() -> Vec<String> {
    // SAFETY: GetLogicalDrives takes no arguments and returns a bitmask.
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    (b'A'..=b'Z')
        .filter(|letter| mask & (1 << (letter - b'A')) != 0)
        .map(|letter| format!(r"{}:\", char::from(letter)))
        .collect()
}

#[cfg(not(windows))]
fn drives() -> Vec<String> {
    Vec::new()
}
fn option(value: p::RuntimeCatalogOption) -> CatalogOption {
    CatalogOption {
        value: value.value,
        label: value.label,
        supported_efforts: value.supported_efforts,
    }
}
fn catalog(core: &AppCore) -> Result<Catalog> {
    let roles = ops::role::role_list(core)
        .map_err(failed)?
        .into_iter()
        .map(|role| CatalogRole {
            id: role.id,
            name: role.display_name,
            handle: role.handle,
            runtime: role.runtime,
            model: role.model,
            effort: role.effort,
            speed: role.codex_speed.map(|s| {
                match s {
                    p::CodexSpeed::Fast => "fast",
                    p::CodexSpeed::Standard => "standard",
                }
                .into()
            }),
        })
        .collect();
    let runtimes = ops::runtime::runtime_catalog(core)
        .map_err(failed)?
        .into_iter()
        .map(|runtime| CatalogRuntime {
            installed_version: runtime.installed_version,
            available_version: runtime.available_version,
            min_version: runtime.min_version,
            below_minimum: runtime.below_minimum,
            name: runtime.name.key().into(),
            label: runtime.display_name,
            available: runtime.available,
            enabled: core
                .usage
                .is_runtime_enabled(runtime.name, runtime.default_enabled),
            native_fork: runtime.native_fork,
            default_model: runtime.default_model,
            default_effort: runtime.default_effort,
            models: runtime.models.into_iter().map(option).collect(),
            efforts: runtime.efforts.into_iter().map(option).collect(),
            speeds: if runtime.capabilities.codex_speed {
                vec!["standard".into(), "fast".into()]
            } else {
                vec![]
            },
        })
        .collect();
    let accounts = crate::runtimes::claude_code::accounts::load(&core.db).map_err(failed)?;
    let crews = {
        let conn = core.db.get().map_err(failed)?;
        ops::crew::list(&conn).map_err(failed)?
    };
    let crews = crews
        .into_iter()
        .map(|item| {
            let slots = ops::slot::slot_list(core, &item.crew.id)
                .map_err(failed)?
                .into_iter()
                .map(|slot| CatalogSlot {
                    handle: slot.slot.slot_handle,
                    role: slot.slot.role_id,
                    lead: false,
                })
                .collect();
            Ok(CatalogCrew {
                id: item.crew.id,
                name: item.crew.name,
                slots,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let projects = ops::project::project_list(core)
        .map_err(failed)?
        .into_iter()
        .map(|p| CatalogProject {
            id: p.id,
            name: p.name,
            path: p.cwd.map(shown_path),
        })
        .collect();
    let mut recent_folders = vec![];
    for session in ops::session::session_list_recent_direct(core).map_err(failed)? {
        if let Some(cwd) = session.cwd.map(shown_path) {
            if !recent_folders.contains(&cwd) {
                recent_folders.push(cwd);
            }
        }
    }
    Ok(Catalog {
        roles,
        runtimes,
        accounts: accounts
            .accounts
            .into_iter()
            .map(|a| CatalogName {
                id: a.id,
                name: a.name,
            })
            .collect(),
        active_account: accounts.active_id,
        crews,
        projects,
        recent_folders,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_pages_use_ordinary_paths_and_list_drives_on_windows() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("child")).unwrap();
        let gate = crate::files::PathLookupGate::default();
        let page = folders(&gate, Some(temp.path().to_string_lossy().into_owned())).unwrap();
        assert_eq!(page.folders, ["child"]);
        let root = temp.path().ancestors().last().unwrap();
        let root = folders(&gate, Some(root.to_string_lossy().into_owned())).unwrap();
        assert_eq!(root.parent, None);
        #[cfg(windows)]
        {
            for path in [&page.path, page.parent.as_ref().unwrap(), &root.path] {
                assert!(!path.starts_with(r"\\"), "{path}");
            }
            assert!(root.drives.contains(&root.path), "{root:?}");
            assert_eq!(page.drives, root.drives);
        }
        #[cfg(not(windows))]
        assert!(page.drives.is_empty() && root.drives.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn folder_pages_hide_folders_an_ordinary_path_cannot_name() {
        let temp = tempfile::tempdir().unwrap();
        let verbatim = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(verbatim.join("work").join("plain")).unwrap();
        std::fs::create_dir_all(verbatim.join("work.").join("dotted")).unwrap();
        let gate = crate::files::PathLookupGate::default();
        let page = folders(&gate, Some(temp.path().to_string_lossy().into_owned())).unwrap();
        assert_eq!(page.folders, ["work"]);
        let work = folders(&gate, Some(format!(r"{}\work", page.path))).unwrap();
        assert_eq!(work.folders, ["plain"]);
        let dotted = verbatim.join("work.").to_string_lossy().into_owned();
        let dotted = folders(&gate, Some(dotted)).unwrap();
        assert!(dotted.path.starts_with(r"\\?\"), "{}", dotted.path);
        assert_eq!(dotted.folders, ["dotted"]);
    }

    #[test]
    fn catalog_shows_saved_verbatim_project_paths_in_their_ordinary_spelling() {
        let core = crate::test_support::test_core();
        crate::test_support::isolate_runtime_path(&core, None);
        let saved = [r"\\?\C:\Work", r"\\?\UNC\nas\share\repo", r"C:\Plain"];
        {
            let conn = core.db.get().unwrap();
            for cwd in saved {
                crate::repo::project::create(&conn, "project", Some(cwd)).unwrap();
            }
        }
        let paths: Vec<_> = catalog(&core)
            .unwrap()
            .projects
            .into_iter()
            .map(|project| project.path)
            .collect();
        if cfg!(windows) {
            assert_eq!(
                paths,
                [
                    Some(r"C:\Work".to_owned()),
                    Some(r"\\nas\share\repo".to_owned()),
                    Some(r"C:\Plain".to_owned()),
                ]
            );
        } else {
            assert_eq!(
                paths,
                saved
                    .into_iter()
                    .map(|s| Some(s.to_owned()))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn usage_projects_only_enabled_installed_agents_and_the_active_account_name() {
        use crate::model::Runtime;
        use crate::usage::{AgentUsage, UsageWindow};
        let mut core = crate::test_support::test_core();
        core.usage = std::sync::Arc::new(crate::usage::UsageService::without_fetch());
        let core = std::sync::Arc::new(core);
        let executable = std::env::current_exe().unwrap();
        crate::db::set_runtime_override(&core.db, "codex", executable.to_str()).unwrap();
        crate::db::set_runtime_override(&core.db, "claude-code", executable.to_str()).unwrap();
        crate::test_support::isolate_runtime_path(&core, None);
        core.usage.set_enabled(vec![Runtime::Codex, Runtime::Pi]);
        let value = AgentUsage {
            credits: Some(p::UsageCredits {
                balance: Some("1250.75".into()),
                has_credits: true,
                unlimited: false,
            }),
            windows: vec![UsageWindow {
                name: "Week".into(),
                used_percent: 41.,
                resets_at: None,
            }],
            updated_at: chrono::Utc::now(),
        };
        crate::db::set_usage_lkg(
            &core.db,
            &crate::db::UsageLkg {
                runtimes: [
                    (Runtime::Codex, value.clone()),
                    (Runtime::ClaudeCode, value.clone()),
                ]
                .into(),
                ..Default::default()
            },
        )
        .unwrap();
        core.usage.restore(&core.db, &core.wsl);
        core.usage.set_polling_enabled(false);
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));
        let request = || ActionRequest::Usage {
            id: 1,
            popover: false,
        };
        let result: runner_core::companion::Usage =
            serde_json::from_value(daemon.action(request()).unwrap()).unwrap();
        assert_eq!(result.agents.len(), 1);
        assert_eq!(result.agents[0].name, "codex");
        assert_eq!(result.agents[0].value, Some(value.into()));
        assert_eq!(result.active_claude_account, None);
        crate::db::app_state_set(&core.db.get().unwrap(), "claude_accounts", &json!({"accounts":[{"id":"native","name":"Personal","folder":"private-folder-canary","native":true},{"id":"work","name":"Work","folder":"private-folder-canary","native":false}],"main_id":"native","active_id":"work"}).to_string()).unwrap();
        assert_eq!(
            daemon.action(request()).unwrap()["activeClaudeAccount"],
            Value::Null
        );
        core.usage
            .set_enabled(vec![Runtime::Codex, Runtime::ClaudeCode]);
        let result = daemon.action(request()).unwrap();
        assert_eq!(result["activeClaudeAccount"], "Work");
        let encoded = result.to_string();
        for private in [
            "folder",
            "private-folder-canary",
            "command",
            "path",
            "main_id",
            "work",
        ] {
            assert!(!encoded.contains(private), "{private}");
        }
        crate::db::app_state_set(
            &core.db.get().unwrap(),
            "claude_accounts",
            "unreadable-json",
        )
        .unwrap();
        let result = daemon.action(request()).unwrap();
        assert_eq!(result["activeClaudeAccount"], Value::Null);
        assert_eq!(
            result["agents"][0]["value"]["windows"][0]["usedPercent"],
            41.
        );
        assert_eq!(
            usage_refresh_reason(false),
            p::usage::RefreshReason::Schedule
        );
        assert_eq!(usage_refresh_reason(true), p::usage::RefreshReason::Open);
    }

    #[cfg(unix)]
    #[test]
    fn remote_updates_join_one_daemon_task_and_only_its_unlisted_terminal_is_attachable() {
        use crate::companion::core::Core;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("codex");
        std::fs::write(&executable, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'codex-cli 0.166.0'; exit; fi\nread answer\necho done\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut core = crate::test_support::test_core_in(dir.path().into());
        crate::test_support::isolate_runtime_path(&core, None);
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            Arc::new(crate::session::pty_runtime::PtyRuntime::new()),
        );
        crate::db::set_runtime_override(&core.db, "codex", executable.to_str()).unwrap();
        let core = Arc::new(core);
        let daemon = Arc::new(DaemonCore::new(Arc::downgrade(&core)));
        let start = || ActionRequest::RuntimeTaskStart {
            id: 1,
            runtime: "codex".into(),
        };
        let first = daemon.action(start()).unwrap();
        let joined = daemon.action(start()).unwrap();
        assert_eq!(first["id"], joined["id"]);
        let id = first["id"].as_str().unwrap();
        let query = ActionRequest::RuntimeTask {
            id: 2,
            runtime: "codex".into(),
        };
        assert_eq!(daemon.action(query).unwrap()["id"], id);
        assert!(repo::session::get_row(&core.db.get().unwrap(), id)
            .unwrap()
            .is_none());
        assert!(daemon.clone().attach(id, 100, 1).is_ok());
        let events: Arc<dyn crate::session::manager::SessionEvents> =
            Arc::new(core.session_events());
        core.sessions
            .prepare_unlisted_terminal("other-unlisted", (80, 24), &core.db, &events)
            .unwrap();
        assert!(daemon.clone().attach("other-unlisted", 100, 1).is_err());
        core.sessions.discard_unlisted_terminal("other-unlisted");
        core.sessions.desktop_input(id, b"done\r").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let task = ops::runtime_tasks::list(&core).pop().unwrap();
            if task.state == p::RuntimeUpdateState::Succeeded {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "update never finished"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            daemon.clone().attach(id, 100, 2).is_ok(),
            "retained output after exit"
        );
        ops::runtime_tasks::dismiss(&core, id).unwrap();
        assert!(daemon.clone().attach(id, 100, 3).is_err());
        core.sessions.drain_terminal_workers();
    }

    #[test]
    fn chat_drawer_layout_requests_fail_without_mutation() {
        let core = std::sync::Arc::new(crate::test_support::test_core());
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));
        let request = serde_json::from_value(json!({"type":"layout","id":1,"target":{"kind":"tab","id":"missing"},"name":"","panes":{"id":"p1","session":null},"shells":["shell"]})).unwrap();
        let error = daemon.action(request).unwrap_err();
        assert_eq!(error.0, ErrorCode::BadRequest);
        assert!(error.1.contains("no terminal drawer"));
        assert!(repo::node::list(&core.db.get().unwrap())
            .unwrap()
            .is_empty());
    }

    struct MissionRoleFixture {
        core: std::sync::Arc<AppCore>,
        _dir: tempfile::TempDir,
    }

    impl MissionRoleFixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let core = std::sync::Arc::new(crate::test_support::test_core_in(dir.path().into()));
            crate::test_support::isolate_runtime_path(&core, None);
            let executable = std::env::current_exe().unwrap();
            crate::db::set_runtime_override(&core.db, "codex", executable.to_str()).unwrap();
            crate::db::set_runtime_override(&core.db, "claude-code", executable.to_str()).unwrap();
            {
                let conn = core.db.get().unwrap();
                conn.execute_batch(
                    "INSERT INTO crews (id,name,created_at,updated_at) VALUES ('c','Team','2026-10-01T00:00:00Z','2026-10-01T00:00:00Z');
                     INSERT INTO missions (id,crew_id,title,status,started_at) VALUES ('m','c','secret-title-canary','running','2026-10-01T00:00:00Z');",
                )
                .unwrap();
                crate::test_support::insert_test_role(&conn, "r-coder", "coder", "codex", "codex");
                crate::test_support::insert_test_role(
                    &conn,
                    "r-reviewer",
                    "reviewer",
                    "codex",
                    "codex",
                );
                crate::test_support::insert_test_slot(
                    &conn, "s-coder", "c", "r-coder", "coder", 0, true,
                );
                let mut row = crate::test_support::test_session_row(
                    "session-coder",
                    crate::model::SessionStatus::Stopped,
                );
                row.mission_id = Some("m".into());
                row.slot_id = Some("s-coder".into());
                row.role_id = Some("r-coder".into());
                crate::test_support::insert_session_row(&conn, &row).unwrap();
                repo::node::upsert(
                    &conn,
                    &repo::node::NodeRow {
                        id: "node-m".into(),
                        parent_id: None,
                        position: 0,
                        node_type: repo::node::NodeType::Mission,
                        name: None,
                        ref_id: Some("m".into()),
                        layout: None,
                        pinned_position: None,
                        last_completed_at: None,
                        last_viewed_at: None,
                        created_at: chrono::Utc::now().to_rfc3339(),
                    },
                )
                .unwrap();
                ops::mission::roster::load(
                    &conn,
                    &core.app_data_dir,
                    &ops::mission::get(&conn, "m").unwrap(),
                )
                .unwrap();
            }
            crate::daemon::block_on(ops::mission::ensure_mission_router_mounted(&core, "m"))
                .unwrap();
            Self { core, _dir: dir }
        }

        fn daemon(&self) -> DaemonCore {
            DaemonCore::new(std::sync::Arc::downgrade(&self.core))
        }

        fn settle(&self) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while self.core.sessions.has_pending_mission_spawns("m")
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(!self.core.sessions.has_pending_mission_spawns("m"));
        }
    }

    impl Drop for MissionRoleFixture {
        fn drop(&mut self) {
            self.settle();
            self.core.buses.unmount("m");
            self.core.routers.unregister("m");
        }
    }

    #[test]
    fn add_and_remove_mission_role_happy_paths_emit_events_and_populate_overview_removed_handles() {
        use crate::companion::core::Core as _;

        assert!(crate::companion::FEATURES.contains(&"addMissionRole"));
        assert!(crate::companion::FEATURES.contains(&"removeMissionRole"));

        let fixture = MissionRoleFixture::new();
        let daemon = fixture.daemon();
        let mut events = fixture.core.events.subscribe();

        // 1. Add with defaults (suggested handle, no overrides, no task).
        let added = daemon
            .action(ActionRequest::AddMissionRole {
                id: 1,
                mission: "m".into(),
                role: "r-reviewer".into(),
                handle: None,
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                task: None,
                cols: 140,
                rows: 42,
            })
            .unwrap();
        assert_eq!(added["mission"], "m");
        assert_eq!(added["handle"], "reviewer");
        let first_session = added["session"].as_str().unwrap().to_owned();
        fixture.settle();

        let mut saw_mission_changed = false;
        let mut saw_session_updated = false;
        while let Ok(event) = events.try_recv() {
            if event.name == "mission/changed" {
                saw_mission_changed = true;
            }
            if event.name == "session/updated"
                && event.payload["mission_id"] == "m"
                && event.payload["session_id"] == first_session
            {
                saw_session_updated = true;
            }
        }
        assert!(
            saw_mission_changed,
            "addMissionRole must emit mission/changed"
        );
        assert!(
            saw_session_updated,
            "addMissionRole must emit session/updated"
        );
        {
            let conn = fixture.core.db.get().unwrap();
            let row = repo::session::get_row(&conn, &first_session)
                .unwrap()
                .unwrap();
            assert_eq!(row.last_cols, Some(140));
            assert_eq!(row.last_rows, Some(42));
        }

        // 2. Add a claude-code role overridden to codex with explicit handle, model/effort/speed, task, and clamped size (20x256).
        {
            let conn = fixture.core.db.get().unwrap();
            crate::test_support::insert_test_role(
                &conn,
                "r-claude",
                "claude-reviewer",
                "claude-code",
                "claude",
            );
        }
        let custom = daemon
            .action(ActionRequest::AddMissionRole {
                id: 2,
                mission: "m".into(),
                role: "r-claude".into(),
                handle: Some("reviewer-custom".into()),
                runtime: Some("codex".into()),
                model: Some("gpt-5.4".into()),
                effort: Some("high".into()),
                speed: Some("fast".into()),
                task: Some("Audit this change".into()),
                cols: 5,
                rows: 999,
            })
            .unwrap();
        assert_eq!(custom["mission"], "m");
        assert_eq!(custom["handle"], "reviewer-custom");
        let custom_session = custom["session"].as_str().unwrap().to_owned();
        fixture.settle();
        {
            let conn = fixture.core.db.get().unwrap();
            let row = repo::session::get_row(&conn, &custom_session)
                .unwrap()
                .unwrap();
            assert_eq!(row.agent_runtime.as_deref(), Some("codex"));
            assert_eq!(row.last_cols, Some(20));
            assert_eq!(row.last_rows, Some(256));
            let def = row.launch_definition.unwrap();
            assert_eq!(def.model.as_deref(), Some("gpt-5.4"));
            assert_eq!(def.effort.as_deref(), Some("high"));
            assert_eq!(def.codex_speed, Some(p::CodexSpeed::Fast));
            let log_events =
                ops::mission::read_events(&fixture.core.app_data_dir, &conn, "m").unwrap();
            assert!(log_events.iter().any(|event| {
                event.from == "human"
                    && event.payload["text"] == "Audit this change"
                    && event.recipients().first().map(String::as_str) == Some("reviewer-custom")
            }));
        }

        // 3. Remove the custom role and verify events + Overview.removedHandles.
        while events.try_recv().is_ok() {}
        let removed = daemon
            .action(ActionRequest::RemoveMissionRole {
                id: 3,
                mission: "m".into(),
                handle: "reviewer-custom".into(),
            })
            .unwrap();
        assert_eq!(
            removed,
            json!({"mission": "m", "handle": "reviewer-custom", "session": custom_session})
        );
        let mut saw_remove_mission_changed = false;
        let mut saw_remove_session_updated = false;
        while let Ok(event) = events.try_recv() {
            if event.name == "mission/changed" {
                saw_remove_mission_changed = true;
            }
            if event.name == "session/updated"
                && event.payload["mission_id"] == "m"
                && event.payload["session_id"] == custom_session
            {
                saw_remove_session_updated = true;
            }
        }
        assert!(
            saw_remove_mission_changed,
            "removeMissionRole must emit mission/changed"
        );
        assert!(
            saw_remove_session_updated,
            "removeMissionRole must emit session/updated"
        );

        let overview = daemon.overview().unwrap();
        assert_eq!(overview.missions.len(), 1);
        assert_eq!(
            overview.missions[0].removed_handles,
            vec!["reviewer-custom"]
        );
        assert!(!overview.missions[0]
            .members
            .iter()
            .any(|member| member.handle == "reviewer-custom"));
    }

    #[test]
    fn add_and_remove_mission_role_map_every_rejection_and_preserve_privacy() {
        let fixture = MissionRoleFixture::new();
        let daemon = fixture.daemon();

        let add = |mission: &str,
                   role: &str,
                   handle: Option<&str>,
                   runtime: Option<&str>,
                   speed: Option<&str>| {
            ActionRequest::AddMissionRole {
                id: 1,
                mission: mission.into(),
                role: role.into(),
                handle: handle.map(str::to_owned),
                runtime: runtime.map(str::to_owned),
                model: None,
                effort: None,
                speed: speed.map(str::to_owned),
                task: None,
                cols: 120,
                rows: 40,
            }
        };
        let remove = |mission: &str, handle: &str| ActionRequest::RemoveMissionRole {
            id: 2,
            mission: mission.into(),
            handle: handle.into(),
        };

        // Pre-validation errors.
        for req in [
            add("m", "r-reviewer", None, Some("shell"), None),
            add("m", "r-reviewer", None, Some("unknown"), None),
            add("m", "r-reviewer", None, None, Some("turbo")),
            add("m", "r-reviewer", Some(""), None, None),
            add("m", "r-reviewer", Some("Bad Handle"), None, None),
            remove("m", ""),
            remove("m", "   "),
        ] {
            let err = daemon.action(req).unwrap_err();
            assert_eq!(err.0, ErrorCode::BadRequest);
        }

        // Missing mission and missing role.
        let err = daemon
            .action(add("missing-mission", "r-reviewer", None, None, None))
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::NotFound);
        assert_eq!(err.1, "No mission has that id.");

        let err = daemon
            .action(add("m", "missing-role", None, None, None))
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::NotFound);
        assert_eq!(err.1, "No role has that id.");

        let err = daemon
            .action(remove("missing-mission", "coder"))
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::NotFound);
        assert_eq!(err.1, "No mission has that id.");

        // HandleInUse.
        let err = daemon
            .action(add("m", "r-reviewer", Some("coder"), None, None))
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::Failed);
        assert_eq!(err.1, "That handle is already in use in this mission.");

        // NotInMission.
        let err = daemon.action(remove("m", "ghost")).unwrap_err();
        assert_eq!(err.0, ErrorCode::NotFound);
        assert_eq!(err.1, "That role is not in this mission.");

        // Add then remove a role to exercise HandleRemoved & AlreadyRemoved.
        daemon
            .action(add("m", "r-reviewer", Some("qa"), None, None))
            .unwrap();
        fixture.settle();
        daemon.action(remove("m", "qa")).unwrap();

        let err = daemon
            .action(add("m", "r-reviewer", Some("qa"), None, None))
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::Failed);
        assert_eq!(
            err.1,
            "That handle was already removed from this mission; choose another handle."
        );

        let err = daemon.action(remove("m", "qa")).unwrap_err();
        assert_eq!(err.0, ErrorCode::NotFound);
        assert_eq!(err.1, "That role was already removed from this mission.");

        // SpawnPending (both add and remove).
        let cancel = fixture.core.sessions.register_pending_mission_cancel("m");
        for req in [
            add("m", "r-reviewer", Some("qa-2"), None, None),
            remove("m", "coder"),
        ] {
            let err = daemon.action(req).unwrap_err();
            assert_eq!(err.0, ErrorCode::Failed);
            assert_eq!(
                err.1,
                "A session in this mission is still starting; try again once it is up."
            );
            assert!(!err.1.contains("secret-title-canary"));
        }
        fixture
            .core
            .sessions
            .drop_pending_mission_cancel("m", &cancel);

        // Resuming.
        let claim = fixture
            .core
            .sessions
            .try_claim_resume("session-coder")
            .unwrap();
        let err = daemon.action(remove("m", "coder")).unwrap_err();
        assert_eq!(err.0, ErrorCode::Failed);
        assert_eq!(
            err.1,
            "That role is being resumed or restarted; try again once it is up."
        );
        drop(claim);

        // NoSession (archive the session row while leaving the slot in roster).
        fixture
            .core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET archived_at='2026-10-02T00:00:00Z' WHERE id='session-coder'",
                [],
            )
            .unwrap();
        let err = daemon.action(remove("m", "coder")).unwrap_err();
        assert_eq!(err.0, ErrorCode::NotFound);
        assert_eq!(err.1, "That role has no session in this mission.");

        // FirstTurnTooLarge.
        let huge = "x".repeat(crate::router::runtime::FIRST_TURN_ARGV_MAX_BYTES + 1024);
        fixture
            .core
            .db
            .get()
            .unwrap()
            .execute(
                "UPDATE roles SET system_prompt=?1 WHERE id='r-reviewer'",
                rusqlite::params![huge],
            )
            .unwrap();
        let err = daemon
            .action(add("m", "r-reviewer", Some("qa-2"), None, None))
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::Failed);
        assert_eq!(err.1, "The mission brief is too large to launch that role.");

        // NotRunning (both add and remove; never leaks mission title).
        fixture
            .core
            .db
            .get()
            .unwrap()
            .execute("UPDATE missions SET status='completed' WHERE id='m'", [])
            .unwrap();
        for req in [
            add("m", "r-reviewer", Some("qa-3"), None, None),
            remove("m", "coder"),
        ] {
            let err = daemon.action(req).unwrap_err();
            assert_eq!(err.0, ErrorCode::NotRunning);
            assert_eq!(err.1, "The mission is not running.");
            assert!(!err.1.contains("secret-title-canary"));
        }

        // RuntimeVersionGate & generic fallback through role_failed.
        let gate = p::RuntimeVersionGate {
            runtime: p::Runtime::Codex,
            installed_version: "0.140.0".into(),
            min_version: "0.164.0".into(),
        };
        let mapped = role_failed(crate::error::Error::RuntimeVersionGate(gate.clone()));
        assert_eq!(mapped.0, ErrorCode::Failed);
        assert_eq!(mapped.1, "The agent is too old for Runner.");
        assert_eq!(mapped.2, Some(FailureDetail::VersionGate(gate)));

        let generic = role_failed(crate::error::Error::msg("internal /secret/path failure"));
        assert_eq!(generic.0, ErrorCode::Failed);
        assert_eq!(generic.1, "The host could not complete the request.");
        assert!(!generic.1.contains("/secret/path"));
    }

    #[test]
    fn remove_mission_role_succeeds_and_notifies_when_leave_notice_append_fails() {
        use crate::companion::core::Core as _;

        let fixture = MissionRoleFixture::new();
        let daemon = fixture.daemon();
        let mut events = fixture.core.events.subscribe();

        ops::mission::roles::tests::inject_leave_notice_failure_for_test();
        let removed = daemon
            .action(ActionRequest::RemoveMissionRole {
                id: 9,
                mission: "m".into(),
                handle: "coder".into(),
            })
            .unwrap();
        assert_eq!(
            removed,
            json!({"mission": "m", "handle": "coder", "session": "session-coder"})
        );

        let mut saw_mission_changed = false;
        let mut saw_session_updated = false;
        while let Ok(event) = events.try_recv() {
            if event.name == "mission/changed" {
                saw_mission_changed = true;
            }
            if event.name == "session/updated"
                && event.payload["mission_id"] == "m"
                && event.payload["session_id"] == "session-coder"
            {
                saw_session_updated = true;
            }
        }
        assert!(saw_mission_changed, "must still emit mission/changed");
        assert!(saw_session_updated, "must still emit session/updated");

        let overview = daemon.overview().unwrap();
        assert!(overview.missions[0].members.is_empty());
        assert_eq!(overview.missions[0].removed_handles, vec!["coder"]);

        let conn = fixture.core.db.get().unwrap();
        let log_events = ops::mission::read_events(&fixture.core.app_data_dir, &conn, "m").unwrap();
        assert!(log_events.iter().any(|event| {
            event.from == "human"
                && event
                    .signal_type
                    .as_ref()
                    .is_some_and(|kind| kind.as_str() == "role_removed")
                && event.payload["handle"] == "coder"
        }));
        assert!(!log_events.iter().any(|event| {
            event.from == "runner"
                && event.payload["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("@coder left the mission."))
        }));
    }

    #[test]
    fn lightweight_project_companion_actions_and_capabilities() {
        use crate::companion::core::DaemonCore;
        use std::sync::Arc;

        for capability in ["optionalProjectPath", "updateProject", "keepProjectMembers"] {
            assert!(
                crate::companion::FEATURES.contains(&capability),
                "missing capability {capability}"
            );
        }

        let temp = tempfile::tempdir().unwrap();
        let dir_a = temp.path().join("alpha");
        let dir_b = temp.path().join("beta");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();

        let core = Arc::new(crate::test_support::test_core_in(temp.path().to_owned()));
        crate::test_support::isolate_runtime_path(&core, None);
        let daemon = DaemonCore::new(Arc::downgrade(&core));

        // Create unbound project.
        let created = daemon
            .action(ActionRequest::CreateProject {
                id: 1,
                name: "Research".into(),
                path: None,
            })
            .unwrap();
        let project_id = created["project"].as_str().unwrap().to_owned();
        let cat = catalog(&core).unwrap();
        let entry = cat
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .expect("created project in catalog");
        assert_eq!(entry.name, "Research");
        assert_eq!(entry.path, None);

        // Bind a directory via UpdateProject, rename without touching path, then switch, then clear.
        daemon
            .action(ActionRequest::UpdateProject {
                id: 2,
                project: project_id.clone(),
                name: Some("Research A".into()),
                path: Some(Some(dir_a.to_string_lossy().into_owned())),
            })
            .unwrap();
        let cat = catalog(&core).unwrap();
        let entry = cat.projects.iter().find(|p| p.id == project_id).unwrap();
        assert_eq!(entry.name, "Research A");
        assert_eq!(
            entry.path.as_deref(),
            Some(dir_a.to_string_lossy().as_ref())
        );

        // Name-only update with omitted path preserves the existing bound directory.
        daemon
            .action(ActionRequest::UpdateProject {
                id: 20,
                project: project_id.clone(),
                name: Some("Research Renamed".into()),
                path: None,
            })
            .unwrap();
        let cat = catalog(&core).unwrap();
        let entry = cat.projects.iter().find(|p| p.id == project_id).unwrap();
        assert_eq!(entry.name, "Research Renamed");
        assert_eq!(
            entry.path.as_deref(),
            Some(dir_a.to_string_lossy().as_ref())
        );

        // Path-only update with omitted name preserves the current name.
        daemon
            .action(ActionRequest::UpdateProject {
                id: 3,
                project: project_id.clone(),
                name: None,
                path: Some(Some(dir_b.to_string_lossy().into_owned())),
            })
            .unwrap();
        let cat = catalog(&core).unwrap();
        let entry = cat.projects.iter().find(|p| p.id == project_id).unwrap();
        assert_eq!(entry.name, "Research Renamed");
        assert_eq!(
            entry.path.as_deref(),
            Some(dir_b.to_string_lossy().as_ref())
        );

        daemon
            .action(ActionRequest::UpdateProject {
                id: 4,
                project: project_id.clone(),
                name: Some("Research Clear".into()),
                path: Some(None),
            })
            .unwrap();
        let cat = catalog(&core).unwrap();
        let entry = cat.projects.iter().find(|p| p.id == project_id).unwrap();
        assert_eq!(entry.name, "Research Clear");
        assert_eq!(entry.path, None);

        // Seed a running chat inside the project and delete with keepMembers = true.
        let tab_id = {
            let conn = core.db.get().unwrap();
            let pnode = repo::node::ensure_project_node(&conn, &project_id).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, status, project_id) VALUES ('chat-1', 'running', ?1)",
                [&project_id],
            )
            .unwrap();
            repo::node::create_tab(
                &conn,
                Some(&pnode.id),
                "Running chat",
                0,
                r#"{"preset":"single","slots":["chat-1"],"sizes":{}}"#,
            )
            .unwrap()
            .id
        };

        let deleted = daemon
            .action(ActionRequest::DeleteProject {
                id: 5,
                project: project_id.clone(),
                force: false,
                keep_members: true,
            })
            .unwrap();
        assert_eq!(deleted["archivedSessions"], json!([]));
        assert_eq!(deleted["archivedMissions"], json!([]));

        let conn = core.db.get().unwrap();
        assert!(repo::project::get(&conn, &project_id).unwrap().is_none());
        let tab = repo::node::get(&conn, &tab_id).unwrap().unwrap();
        assert_eq!(tab.parent_id, None);
        let session = repo::session::get_row(&conn, "chat-1").unwrap().unwrap();
        assert_eq!(session.project_id, None);
        assert_eq!(session.status, crate::model::SessionStatus::Running);
        assert!(session.archived_at.is_none());
    }

    #[test]
    fn usage_projects_host_sidebar_toggles_without_hiding_popover_agents() {
        use crate::model::Runtime;

        let mut core = crate::test_support::test_core();
        core.usage = std::sync::Arc::new(crate::usage::UsageService::without_fetch());
        let core = std::sync::Arc::new(core);
        let executable = std::env::current_exe().unwrap();
        crate::db::set_runtime_override(&core.db, "codex", executable.to_str()).unwrap();
        crate::db::set_runtime_override(&core.db, "claude-code", executable.to_str()).unwrap();
        crate::test_support::isolate_runtime_path(&core, None);
        core.usage
            .set_enabled(vec![Runtime::Codex, Runtime::ClaudeCode]);
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));
        let request = || ActionRequest::Usage {
            id: 1,
            popover: false,
        };

        let wire = daemon.action(request()).unwrap();
        assert!(wire["agents"][0].get("sidebar").is_none());
        assert!(wire["agents"][1].get("sidebar").is_none());

        core.usage.set_sidebar(vec![Runtime::Codex]);
        let wire = daemon.action(request()).unwrap();
        let parsed: runner_core::companion::Usage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(parsed.agents.len(), 2);
        let codex = parsed
            .agents
            .iter()
            .find(|agent| agent.name == "codex")
            .unwrap();
        let claude = parsed
            .agents
            .iter()
            .find(|agent| agent.name == "claude-code")
            .unwrap();
        assert!(codex.sidebar);
        assert!(!claude.sidebar);
        let claude_wire = wire["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["name"] == "claude-code")
            .unwrap();
        assert_eq!(claude_wire["sidebar"], json!(false));

        core.usage.set_sidebar(Vec::new());
        let parsed: runner_core::companion::Usage =
            serde_json::from_value(daemon.action(request()).unwrap()).unwrap();
        assert_eq!(parsed.agents.len(), 2);
        assert!(parsed.agents.iter().all(|agent| !agent.sidebar));

        core.usage.set_enabled(vec![Runtime::Codex]);
        let parsed: runner_core::companion::Usage =
            serde_json::from_value(daemon.action(request()).unwrap()).unwrap();
        assert_eq!(parsed.agents.len(), 1);
        assert_eq!(parsed.agents[0].name, "codex");
        assert!(!parsed.agents[0].sidebar);
    }

    #[test]
    fn catalog_propagates_host_enabled_state_for_all_runtimes_including_copilot_and_trae() {
        use crate::model::Runtime;

        let mut core = crate::test_support::test_core();
        core.usage = std::sync::Arc::new(crate::usage::UsageService::without_fetch());
        let core = std::sync::Arc::new(core);
        let executable = std::env::current_exe().unwrap();
        for key in ["codex", "claude-code", "copilot", "trae"] {
            crate::db::set_runtime_override(&core.db, key, executable.to_str()).unwrap();
        }
        crate::test_support::isolate_runtime_path(&core, None);
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        let default_wire = daemon.action(ActionRequest::Catalog { id: 1 }).unwrap();
        let find_wire = |wire: &Value, name: &str| {
            wire["runtimes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|runtime| runtime["name"] == name)
                .unwrap()
                .clone()
        };
        assert!(find_wire(&default_wire, "codex").get("enabled").is_none());
        assert!(find_wire(&default_wire, "copilot").get("enabled").is_none());
        assert_eq!(find_wire(&default_wire, "trae")["enabled"], json!(false));

        core.usage.set_enabled(vec![Runtime::Codex, Runtime::Trae]);
        let wire = daemon.action(ActionRequest::Catalog { id: 2 }).unwrap();
        assert!(find_wire(&wire, "codex").get("enabled").is_none());
        assert!(find_wire(&wire, "trae").get("enabled").is_none());
        assert_eq!(find_wire(&wire, "claude-code")["enabled"], json!(false));
        assert_eq!(find_wire(&wire, "copilot")["enabled"], json!(false));

        let parsed: Catalog = serde_json::from_value(wire).unwrap();
        let claude = parsed
            .runtimes
            .iter()
            .find(|runtime| runtime.name == "claude-code")
            .unwrap();
        assert!(!claude.enabled);
        assert!(claude.available);
        assert!(
            claude.native_fork,
            "disabled runtimes retain native_fork metadata for existing sessions"
        );
        let copilot = parsed
            .runtimes
            .iter()
            .find(|runtime| runtime.name == "copilot")
            .unwrap();
        assert!(!copilot.enabled);
        let trae = parsed
            .runtimes
            .iter()
            .find(|runtime| runtime.name == "trae")
            .unwrap();
        assert!(trae.enabled);
    }

    fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} in {} failed: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn init_test_repo(dir: &std::path::Path) {
        std::fs::create_dir_all(dir.join("apps/web")).unwrap();
        git_in(dir, &["init", "-q", "-b", "main"]);
        git_in(dir, &["config", "user.name", "Runner Test"]);
        git_in(dir, &["config", "user.email", "test@runner.local"]);
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        std::fs::write(dir.join("apps/web/index.ts"), "export {};\n").unwrap();
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "initial"]);
    }

    struct MockWorktreeRuntime {
        senders: std::sync::Mutex<
            std::collections::HashMap<
                String,
                std::sync::mpsc::Sender<crate::session::runtime::RuntimeOutput>,
            >,
        >,
        spawns: std::sync::Mutex<Vec<crate::session::runtime::SpawnSpec>>,
    }
    impl MockWorktreeRuntime {
        fn new() -> Self {
            Self {
                senders: std::sync::Mutex::new(std::collections::HashMap::new()),
                spawns: std::sync::Mutex::new(Vec::new()),
            }
        }
    }
    impl crate::session::runtime::SessionRuntime for MockWorktreeRuntime {
        fn spawn(
            &self,
            spec: crate::session::runtime::SpawnSpec,
        ) -> crate::session::runtime::RuntimeResult<(
            crate::session::runtime::RuntimeSession,
            crate::session::runtime::OutputStream,
        )> {
            let (tx, rx) = std::sync::mpsc::channel();
            let session_id = spec.session_id.clone();
            self.senders.lock().unwrap().insert(session_id.clone(), tx);
            self.spawns.lock().unwrap().push(spec);
            Ok((
                crate::session::runtime::RuntimeSession {
                    runtime: "fake".into(),
                    session_id,
                },
                crate::session::runtime::OutputStream::new(rx, Default::default()),
            ))
        }
        fn stop(
            &self,
            session: &crate::session::runtime::RuntimeSession,
        ) -> crate::session::runtime::RuntimeResult<()> {
            self.senders.lock().unwrap().remove(&session.session_id);
            Ok(())
        }
        fn send_bytes(
            &self,
            _: &crate::session::runtime::RuntimeSession,
            _: &[u8],
        ) -> crate::session::runtime::RuntimeResult<()> {
            Ok(())
        }
        fn send_key(
            &self,
            _: &crate::session::runtime::RuntimeSession,
            _: &str,
        ) -> crate::session::runtime::RuntimeResult<()> {
            Ok(())
        }
        fn resize(
            &self,
            _: &crate::session::runtime::RuntimeSession,
            _: u16,
            _: u16,
            _: u16,
            _: u16,
        ) -> crate::session::runtime::RuntimeResult<()> {
            Ok(())
        }
        fn status(
            &self,
            session: &crate::session::runtime::RuntimeSession,
        ) -> crate::session::runtime::RuntimeResult<Option<crate::session::runtime::SessionStatus>>
        {
            let alive = self
                .senders
                .lock()
                .unwrap()
                .contains_key(&session.session_id);
            Ok(Some(crate::session::runtime::SessionStatus {
                alive,
                exit_code: (!alive).then_some(0),
                ..Default::default()
            }))
        }
    }

    fn worktree_test_core(dir: &std::path::Path) -> std::sync::Arc<AppCore> {
        let mut core = crate::test_support::test_core_in(dir.to_path_buf());
        core.usage = std::sync::Arc::new(crate::usage::UsageService::without_fetch());
        core.sessions = crate::session::SessionManager::new(
            core.runtime_shell_env.clone(),
            core.runtime_discovery.clone(),
            std::sync::Arc::new(MockWorktreeRuntime::new()),
        );
        std::sync::Arc::new(core)
    }

    fn osc7_cwd(path: &std::path::Path) -> String {
        let raw = path.to_string_lossy().replace('\\', "/");
        let prefixed = if raw.starts_with('/') {
            raw
        } else {
            format!("/{raw}")
        };
        format!(
            "\x1b]7;file://localhost{}\x07",
            prefixed.replace(' ', "%20")
        )
    }

    #[test]
    fn worktree_features_are_all_advertised_in_companion_welcome() {
        for feature in [
            "worktreeCheckout",
            "worktreeList",
            "worktreeBranches",
            "worktreeCheck",
            "worktreeStart",
            "worktreeArchivePreview",
            "worktreeRemove",
            "worktreeRestore",
        ] {
            assert!(
                crate::companion::FEATURES.contains(&feature),
                "missing FEATURES entry: {feature}"
            );
        }
    }

    #[test]
    fn worktree_read_adapters_cover_checkout_list_occupants_branches_and_safe_check() {
        use runner_core::app_paths::{normalize_checkout_path, same_normalized_checkout_path};

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let repo = temp.path().join("repo");
        let plain = temp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        init_test_repo(&repo);

        // Add a local branch and an existing linked worktree without `apps/web`, plus an external one with `apps/web`.
        git_in(&repo, &["branch", "feat/existing"]);
        let managed_wt = repo.join(".worktrees/feat-live");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/live",
                &managed_wt.to_string_lossy(),
            ],
        );
        std::fs::remove_dir_all(managed_wt.join("apps/web")).unwrap();
        std::fs::write(managed_wt.join("dirty.txt"), "uncommitted\n").unwrap();

        let ext_wt = temp.path().join("ext-wt");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/ext",
                &ext_wt.to_string_lossy(),
            ],
        );
        #[cfg(unix)]
        let sym_escape_wt = {
            let wt = repo.join(".worktrees/feat-sym-escape");
            git_in(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/sym-escape",
                    &wt.to_string_lossy(),
                ],
            );
            std::fs::remove_dir_all(wt.join("apps/web")).unwrap();
            std::os::unix::fs::symlink(repo.join("apps/web"), wt.join("apps/web")).unwrap();
            wt
        };

        let core = worktree_test_core(&data_dir);
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r1", "coder", "codex", "codex");
            let now = chrono::Utc::now();
            repo::crew::insert(
                &conn,
                &repo::crew::CrewRow {
                    id: "c1".into(),
                    name: "Team".into(),
                    system_prompt_addendum: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
            crate::test_support::insert_test_slot(&conn, "sl1", "c1", "r1", "coder", 0, true);
            conn.execute(
                "INSERT INTO missions(id,crew_id,title,status,cwd,started_at) VALUES ('m-live','c1','M Live','running',?1,'2026-11-17T00:00:00Z')",
                [ext_wt.to_string_lossy().as_ref()],
            )
            .unwrap();
            let mut running_chat = crate::test_support::test_session_row(
                "s-running-chat",
                crate::model::SessionStatus::Running,
            );
            running_chat.role_id = Some("r1".into());
            running_chat.cwd = Some(managed_wt.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &running_chat).unwrap();

            let mut running_term = crate::test_support::test_session_row(
                "s-running-term",
                crate::model::SessionStatus::Running,
            );
            running_term.agent_runtime = Some("shell".into());
            running_term.cwd = Some(managed_wt.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &running_term).unwrap();

            let mut stopped_chat = crate::test_support::test_session_row(
                "s-stopped-chat",
                crate::model::SessionStatus::Stopped,
            );
            stopped_chat.role_id = Some("r1".into());
            stopped_chat.cwd = Some(repo.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &stopped_chat).unwrap();

            let mut running_slot = crate::test_support::test_session_row(
                "s-running-slot",
                crate::model::SessionStatus::Running,
            );
            running_slot.mission_id = Some("m-live".into());
            running_slot.slot_id = Some("sl1".into());
            running_slot.role_id = Some("r1".into());
            running_slot.cwd = Some(ext_wt.join("apps/web").to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &running_slot).unwrap();
        }

        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        // 1. worktreeCheckout on repo subfolder returns Git checkout + defaultBase (autoBase omitted).
        let checkout_wire = daemon
            .action(ActionRequest::WorktreeCheckout {
                id: 1,
                cwd: repo.join("apps/web").to_string_lossy().into_owned(),
                project: None,
            })
            .unwrap();
        let checkout_res: WorktreeCheckoutResult = serde_json::from_value(checkout_wire).unwrap();
        assert_eq!(checkout_res.default_base.as_deref(), Some("main"));
        match checkout_res.checkout {
            Checkout::Git {
                kind,
                branch,
                auto_base,
                ..
            } => {
                assert_eq!(kind, CheckoutKind::Main);
                assert_eq!(branch.as_deref(), Some("main"));
                assert_eq!(auto_base, None);
            }
            other => panic!("expected Git checkout, got {other:?}"),
        }

        // Plain folder returns Plain.
        let plain_res: WorktreeCheckoutResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeCheckout {
                    id: 2,
                    cwd: plain.to_string_lossy().into_owned(),
                    project: None,
                })
                .unwrap(),
        )
        .unwrap();
        assert_eq!(plain_res.checkout, Checkout::Plain { missing: false });
        assert_eq!(plain_res.default_base, None);

        // 2. worktreeList resolves subfolder `launchCwd`, uncommitted counts, and running-only occupants.
        let list_res: WorktreeListResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeList {
                    id: 3,
                    cwd: repo.join("apps/web").to_string_lossy().into_owned(),
                })
                .unwrap(),
        )
        .unwrap();
        assert!(same_normalized_checkout_path(
            std::path::Path::new(&list_res.main_checkout),
            &normalize_checkout_path(&repo),
        ));
        let main_entry = list_res
            .entries
            .iter()
            .find(|e| e.kind == CheckoutKind::Main)
            .unwrap();
        // Stopped chat on main is NOT included in running occupants.
        assert!(
            main_entry.occupants.is_empty(),
            "{:?}",
            main_entry.occupants
        );
        assert!(same_normalized_checkout_path(
            std::path::Path::new(&main_entry.launch_cwd),
            &normalize_checkout_path(&repo.join("apps/web")),
        ));

        let managed_entry = list_res
            .entries
            .iter()
            .find(|e| e.branch.as_deref() == Some("feat/live"))
            .unwrap();
        assert!(managed_entry.managed);
        assert!(managed_entry.uncommitted.is_some_and(|n| n >= 1));
        // `apps/web` was removed in `managed_wt`, so launch_cwd falls back to worktree root.
        assert!(same_normalized_checkout_path(
            std::path::Path::new(&managed_entry.launch_cwd),
            &normalize_checkout_path(&managed_wt),
        ));
        assert_eq!(managed_entry.occupants.len(), 2);
        assert!(managed_entry
            .occupants
            .iter()
            .any(|o| o.kind == WorktreeOccupantKind::Chat && o.handle.is_none()));
        assert!(managed_entry
            .occupants
            .iter()
            .any(|o| o.kind == WorktreeOccupantKind::Terminal && o.handle.is_none()));

        let ext_entry = list_res
            .entries
            .iter()
            .find(|e| e.branch.as_deref() == Some("feat/ext"))
            .unwrap();
        assert!(!ext_entry.managed);
        // `apps/web` exists in `ext_wt`, so host preserves subfolder.
        assert!(same_normalized_checkout_path(
            std::path::Path::new(&ext_entry.launch_cwd),
            &normalize_checkout_path(&ext_wt.join("apps/web")),
        ));
        assert_eq!(
            ext_entry.occupants,
            vec![WorktreeOccupant {
                kind: WorktreeOccupantKind::MissionSlot,
                handle: Some("coder".into()),
            }]
        );
        #[cfg(unix)]
        {
            // `apps/web` inside `sym_escape_wt` is a symlink pointing back to `repo/apps/web`:
            // canonical containment must fall back to `sym_escape_wt` root instead of escaping to main.
            let escape_entry = list_res
                .entries
                .iter()
                .find(|e| e.branch.as_deref() == Some("feat/sym-escape"))
                .unwrap();
            assert!(
                same_normalized_checkout_path(
                    std::path::Path::new(&escape_entry.launch_cwd),
                    &normalize_checkout_path(&sym_escape_wt),
                ),
                "escaping symlink subfolder must fall back to worktree root, got {}",
                escape_entry.launch_cwd
            );

            // Reverse direction: from `repo/.worktrees/feat-live/apps/sub-link`, pick `main`
            // when `repo/apps/sub-link` is a symlink pointing into `repo/.worktrees/feat-live/apps/sub-link`.
            // The resolved path still starts with `repo`, so deepest live root must catch that it
            // lands in `feat-live` and fall back to `main` root instead of starting on `feat-live`.
            let wt_sub_link = managed_wt.join("apps/sub-link");
            std::fs::create_dir_all(&wt_sub_link).unwrap();
            std::os::unix::fs::symlink(&wt_sub_link, repo.join("apps/sub-link")).unwrap();
            let rev_list: WorktreeListResult = serde_json::from_value(
                daemon
                    .action(ActionRequest::WorktreeList {
                        id: 301,
                        cwd: wt_sub_link.to_string_lossy().into_owned(),
                    })
                    .unwrap(),
            )
            .unwrap();
            let rev_main = rev_list
                .entries
                .iter()
                .find(|e| e.kind == CheckoutKind::Main)
                .unwrap();
            assert!(
                same_normalized_checkout_path(
                    std::path::Path::new(&rev_main.launch_cwd),
                    &normalize_checkout_path(&repo),
                ),
                "reverse symlink into managed worktree must fall back to main root, got {}",
                rev_main.launch_cwd
            );
            std::fs::remove_file(repo.join("apps/sub-link")).unwrap();
        }

        // 3. worktreeBranches returns local refs.
        let branches: WorktreeBranchesResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeBranches {
                    id: 4,
                    cwd: repo.to_string_lossy().into_owned(),
                })
                .unwrap(),
        )
        .unwrap();
        assert!(branches.local.contains(&"main".to_owned()));
        assert!(branches.local.contains(&"feat/existing".to_owned()));

        // 4. worktreeCheck covers newBranch, existingBranch, alreadyCheckedOut, and safe invalid reason.
        let check_new: WorktreeCheckResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeCheck {
                    id: 5,
                    cwd: repo.to_string_lossy().into_owned(),
                    branch: "feat/brand-new".into(),
                    base: Some("main".into()),
                })
                .unwrap(),
        )
        .unwrap();
        assert!(matches!(
            check_new,
            WorktreeCheckResult::NewBranch { ref base, .. } if base == "main"
        ));

        let check_existing: WorktreeCheckResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeCheck {
                    id: 6,
                    cwd: repo.to_string_lossy().into_owned(),
                    branch: "feat/existing".into(),
                    base: None,
                })
                .unwrap(),
        )
        .unwrap();
        assert!(matches!(
            check_existing,
            WorktreeCheckResult::ExistingBranch { .. }
        ));

        let check_live: WorktreeCheckResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeCheck {
                    id: 7,
                    cwd: repo.to_string_lossy().into_owned(),
                    branch: "feat/live".into(),
                    base: None,
                })
                .unwrap(),
        )
        .unwrap();
        assert!(matches!(
            check_live,
            WorktreeCheckResult::AlreadyCheckedOut { .. }
        ));

        let check_invalid: WorktreeCheckResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeCheck {
                    id: 8,
                    cwd: repo.to_string_lossy().into_owned(),
                    branch: "bad..branch".into(),
                    base: None,
                })
                .unwrap(),
        )
        .unwrap();
        match check_invalid {
            WorktreeCheckResult::Invalid { reason } => {
                assert!(
                    !reason.contains("fatal:"),
                    "raw git stderr leaked: {reason}"
                );
                assert!(!reason.is_empty());
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn worktree_start_creates_worktree_skips_role_dir_override_and_never_falls_back() {
        use runner_core::app_paths::{normalize_checkout_path, same_normalized_checkout_path};

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let repo_a = temp.path().join("repo-a");
        let repo_b = temp.path().join("repo-b");
        let plain = temp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        init_test_repo(&repo_a);
        init_test_repo(&repo_b);

        let core = worktree_test_core(&data_dir);
        {
            let conn = core.db.get().unwrap();
            let now = chrono::Utc::now();
            // Role configured for repo B.
            repo::role::insert(
                &conn,
                &repo::role::RoleRow {
                    id: "r-b".into(),
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: "codex".into(),
                    command: "codex".into(),
                    args_json: None,
                    working_dir: Some(repo_b.to_string_lossy().into_owned()),
                    system_prompt: None,
                    env_json: None,
                    model: None,
                    effort: None,
                    codex_speed: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
            repo::crew::insert(
                &conn,
                &repo::crew::CrewRow {
                    id: "c1".into(),
                    name: "Team".into(),
                    system_prompt_addendum: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
            crate::test_support::insert_test_slot(&conn, "sl1", "c1", "r-b", "coder", 0, true);
        }
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        // 1. Role bound to B started with cwd = repo_a + worktree creates in repo_a, NOT repo_b.
        let started = daemon
            .action(ActionRequest::StartChat {
                id: 1,
                role: Some("r-b".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some(repo_a.to_string_lossy().into_owned()),
                worktree: Some(p::WorktreeSpec {
                    branch: "feat/in-a".into(),
                    base: Some("main".into()),
                }),
                initial_prompt: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap();
        let chat_id = started["session"].as_str().unwrap();
        let chat_row = repo::session::get_row(&core.db.get().unwrap(), chat_id)
            .unwrap()
            .unwrap();
        let expected_a_wt = normalize_checkout_path(&repo_a.join(".worktrees/feat-in-a"));
        assert!(same_normalized_checkout_path(
            std::path::Path::new(chat_row.cwd.as_deref().unwrap()),
            &expected_a_wt,
        ));
        assert!(!repo_b.join(".worktrees/feat-in-a").exists());

        // 2. Shell start with worktree creates worktree.
        let shell = daemon
            .action(ActionRequest::StartShell {
                id: 2,
                project: None,
                cwd: Some(repo_a.to_string_lossy().into_owned()),
                worktree: Some(p::WorktreeSpec {
                    branch: "feat/shell-wt".into(),
                    base: None,
                }),
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap();
        let shell_id = shell["session"].as_str().unwrap();
        let shell_row = repo::session::get_row(&core.db.get().unwrap(), shell_id)
            .unwrap()
            .unwrap();
        assert!(same_normalized_checkout_path(
            std::path::Path::new(shell_row.cwd.as_deref().unwrap()),
            &normalize_checkout_path(&repo_a.join(".worktrees/feat-shell-wt")),
        ));

        // 3. Mission start with worktree shares the created directory across mission and member.
        let mission_out = daemon
            .action(ActionRequest::StartMission {
                id: 3,
                crew: Some("c1".into()),
                project: None,
                title: "WT Mission".into(),
                goal: Some("Work in repo A".into()),
                cwd: Some(repo_a.to_string_lossy().into_owned()),
                worktree: Some(p::WorktreeSpec {
                    branch: "feat/mission-a".into(),
                    base: None,
                }),
                cols: 80,
                rows: 24,
            })
            .unwrap();
        let mission_id = mission_out["mission"].as_str().unwrap().to_owned();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while core.sessions.has_pending_mission_spawns(&mission_id)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let expected_m_wt = normalize_checkout_path(&repo_a.join(".worktrees/feat-mission-a"));
        {
            let conn = core.db.get().unwrap();
            let m = repo::mission::get(&conn, &mission_id).unwrap().unwrap();
            assert!(same_normalized_checkout_path(
                std::path::Path::new(m.cwd.as_deref().unwrap()),
                &expected_m_wt,
            ));
            let members =
                ops::session::list_for_mission(&conn, &core.app_data_dir, &mission_id).unwrap();
            assert_eq!(members.len(), 1);
            assert!(same_normalized_checkout_path(
                std::path::Path::new(members[0].session.cwd.as_deref().unwrap()),
                &expected_m_wt,
            ));
        }

        // 4. Reusing an already-checked-out branch starts in the live worktree without failing.
        let reused = daemon
            .action(ActionRequest::StartChat {
                id: 30,
                role: Some("r-b".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some(repo_a.to_string_lossy().into_owned()),
                worktree: Some(p::WorktreeSpec {
                    branch: "feat/in-a".into(),
                    base: Some("main".into()),
                }),
                initial_prompt: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap();
        let reused_row =
            repo::session::get_row(&core.db.get().unwrap(), reused["session"].as_str().unwrap())
                .unwrap()
                .unwrap();
        assert!(same_normalized_checkout_path(
            std::path::Path::new(reused_row.cwd.as_deref().unwrap()),
            &expected_a_wt,
        ));

        // 5. Invalid branch or plain folder fails with typed WorktreeError and spawns NO session.
        let sessions_before: i64 = core
            .db
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        let invalid_branch_err = daemon
            .action(ActionRequest::StartChat {
                id: 4,
                role: Some("r-b".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: None,
                cwd: Some(repo_a.to_string_lossy().into_owned()),
                worktree: Some(p::WorktreeSpec {
                    branch: "bad..name".into(),
                    base: None,
                }),
                initial_prompt: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap_err();
        assert_eq!(
            invalid_branch_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::invalid_input()))
        );

        let plain_err = daemon
            .action(ActionRequest::StartShell {
                id: 5,
                project: None,
                cwd: Some(plain.to_string_lossy().into_owned()),
                worktree: Some(p::WorktreeSpec {
                    branch: "feat/plain".into(),
                    base: None,
                }),
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap_err();
        assert_eq!(
            plain_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::invalid_input()))
        );

        let sessions_after: i64 = core
            .db
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            sessions_before, sessions_after,
            "failed worktree start must never fall back to original folder"
        );

        core.routers.unregister(&mission_id);
        core.buses.unmount(&mission_id);
    }

    #[test]
    fn worktree_archive_preview_and_verified_remove_enforce_occupancy_dirty_and_identity_guards() {
        use runner_core::app_paths::{normalize_checkout_path, same_normalized_checkout_path};

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let repo = temp.path().join("repo");
        init_test_repo(&repo);

        let wt_clean = repo.join(".worktrees/feat-clean");
        let wt_shared = repo.join(".worktrees/feat-shared");
        let wt_dirty = repo.join(".worktrees/feat-dirty");
        let wt_detached = repo.join(".worktrees/feat-detached");
        let wt_ext = temp.path().join("ext-only");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/clean",
                &wt_clean.to_string_lossy(),
            ],
        );
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/shared",
                &wt_shared.to_string_lossy(),
            ],
        );
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/dirty",
                &wt_dirty.to_string_lossy(),
            ],
        );
        std::fs::write(wt_dirty.join("uncommitted.txt"), "dirty\n").unwrap();
        let head_sha = git_in(&repo, &["rev-parse", "HEAD"]);
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &wt_detached.to_string_lossy(),
                &head_sha,
            ],
        );
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/ext-only",
                &wt_ext.to_string_lossy(),
            ],
        );

        let core = worktree_test_core(&data_dir);
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r1", "coder", "codex", "codex");
            let now = chrono::Utc::now();
            repo::crew::insert(
                &conn,
                &repo::crew::CrewRow {
                    id: "c1".into(),
                    name: "Team".into(),
                    system_prompt_addendum: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
            crate::test_support::insert_test_slot(&conn, "sl1", "c1", "r1", "coder", 0, true);

            // Direct chat `chat-main` linked to mission `m-linked` in `wt_clean`, which has a drawer shell with mission_id = NULL!
            let mut chat = crate::test_support::test_session_row(
                "chat-main",
                crate::model::SessionStatus::Stopped,
            );
            chat.role_id = Some("r1".into());
            chat.cwd = Some(wt_dirty.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &chat).unwrap();

            conn.execute(
                "INSERT INTO missions(id,crew_id,title,status,cwd,linked_session_id,started_at)
                 VALUES ('m-linked','c1','Linked M','running',?1,'chat-main','2026-11-17T00:00:00Z')",
                [wt_clean.to_string_lossy().as_ref()],
            )
            .unwrap();
            let mut m_slot = crate::test_support::test_session_row(
                "m-slot-1",
                crate::model::SessionStatus::Stopped,
            );
            m_slot.mission_id = Some("m-linked".into());
            m_slot.slot_id = Some("sl1".into());
            m_slot.role_id = Some("r1".into());
            m_slot.cwd = Some(wt_clean.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &m_slot).unwrap();

            // Drawer shell (mission_id IS NULL!) attached to mission node `m-linked` in `wt_clean`.
            let mut drawer_shell = crate::test_support::test_session_row(
                "drawer-shell-1",
                crate::model::SessionStatus::Running,
            );
            drawer_shell.agent_runtime = Some("shell".into());
            drawer_shell.cwd = Some(wt_clean.join("apps/web").to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &drawer_shell).unwrap();
            repo::node::upsert(
                &conn,
                &repo::node::NodeRow {
                    id: "node-m-linked".into(),
                    parent_id: None,
                    position: 0,
                    node_type: repo::node::NodeType::Mission,
                    name: None,
                    ref_id: Some("m-linked".into()),
                    layout: Some(json!({"drawer":{"shells":["drawer-shell-1"]}}).to_string()),
                    pinned_position: None,
                    last_completed_at: None,
                    last_viewed_at: None,
                    created_at: now.to_rfc3339(),
                },
            )
            .unwrap();

            // Two chats in `wt_shared`: archiving only one keeps `wt_shared` occupied by the stopped subfolder survivor.
            let mut shared_1 = crate::test_support::test_session_row(
                "chat-shared-1",
                crate::model::SessionStatus::Stopped,
            );
            shared_1.role_id = Some("r1".into());
            shared_1.cwd = Some(wt_shared.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &shared_1).unwrap();

            let mut shared_2 = crate::test_support::test_session_row(
                "chat-shared-2",
                crate::model::SessionStatus::Stopped,
            );
            shared_2.role_id = Some("r1".into());
            shared_2.cwd = Some(wt_shared.join("apps/web").to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &shared_2).unwrap();

            // Detached worktree chat and external worktree chat.
            let mut detached_chat = crate::test_support::test_session_row(
                "chat-detached",
                crate::model::SessionStatus::Stopped,
            );
            detached_chat.role_id = Some("r1".into());
            detached_chat.cwd = Some(wt_detached.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &detached_chat).unwrap();

            #[cfg(unix)]
            {
                let wt_sym = repo.join(".worktrees/feat-symlink");
                git_in(
                    &repo,
                    &[
                        "worktree",
                        "add",
                        "-q",
                        "-b",
                        "feat/symlink",
                        &wt_sym.to_string_lossy(),
                    ],
                );
                let alias_link = temp.path().join("alias-wt-sym");
                std::os::unix::fs::symlink(&wt_sym, &alias_link).unwrap();
                let mut sym_arch = crate::test_support::test_session_row(
                    "chat-sym-arch",
                    crate::model::SessionStatus::Stopped,
                );
                sym_arch.role_id = Some("r1".into());
                sym_arch.cwd = Some(wt_sym.to_string_lossy().into_owned());
                crate::test_support::insert_session_row(&conn, &sym_arch).unwrap();
                let mut sym_keep = crate::test_support::test_session_row(
                    "chat-sym-keep",
                    crate::model::SessionStatus::Stopped,
                );
                sym_keep.role_id = Some("r1".into());
                sym_keep.cwd = Some(alias_link.join("apps/web").to_string_lossy().into_owned());
                crate::test_support::insert_session_row(&conn, &sym_keep).unwrap();
            }

            let mut ext_chat = crate::test_support::test_session_row(
                "chat-ext",
                crate::model::SessionStatus::Stopped,
            );
            ext_chat.role_id = Some("r1".into());
            ext_chat.cwd = Some(wt_ext.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &ext_chat).unwrap();
        }

        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        // Preview archiving `chat-main` with `withMissions: true`, `chat-shared-1`, `chat-detached`, `chat-ext`
        // (and on Unix `chat-sym-arch`, whose symlink survivor `chat-sym-keep` must keep `wt_sym` out of candidates).
        let preview_sessions = vec![
            WorktreeArchiveSessionTarget {
                id: "chat-main".into(),
                with_missions: true,
            },
            WorktreeArchiveSessionTarget {
                id: "chat-shared-1".into(),
                with_missions: false,
            },
            WorktreeArchiveSessionTarget {
                id: "chat-detached".into(),
                with_missions: false,
            },
            WorktreeArchiveSessionTarget {
                id: "chat-ext".into(),
                with_missions: false,
            },
            #[cfg(unix)]
            WorktreeArchiveSessionTarget {
                id: "chat-sym-arch".into(),
                with_missions: false,
            },
        ];
        // Start a surviving live shell in the main checkout BEFORE preview; after preview, it will
        // cd into `wt_clean` via OSC 7 and must block verified removal as `Occupied`.
        let live_shell_id = daemon
            .action(ActionRequest::StartShell {
                id: 100,
                project: None,
                cwd: Some(repo.to_string_lossy().into_owned()),
                worktree: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap()["session"]
            .as_str()
            .unwrap()
            .to_owned();

        let preview: WorktreeArchivePreviewResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeArchivePreview {
                    id: 1,
                    sessions: preview_sessions,
                    missions: vec![],
                })
                .unwrap(),
        )
        .unwrap();

        assert_eq!(preview.linked_missions, vec!["m-linked"]);
        // Expect `wt_clean` (uncommitted=0, drawer shell excluded!), `wt_dirty` (uncommitted>=1), and `wt_detached` (full commit, no branch).
        // `wt_shared` excluded because `chat-shared-2` (stopped, subfolder!) survives; `wt_ext` excluded because external.
        assert_eq!(preview.candidates.len(), 3, "{:?}", preview.candidates);
        let clean_cand = preview
            .candidates
            .iter()
            .find(|c| c.branch.as_deref() == Some("feat/clean"))
            .unwrap();
        assert_eq!(clean_cand.uncommitted, Some(0));
        assert_eq!(clean_cand.commit, None);

        let dirty_cand = preview
            .candidates
            .iter()
            .find(|c| c.branch.as_deref() == Some("feat/dirty"))
            .unwrap();
        assert!(dirty_cand.uncommitted.is_some_and(|n| n >= 1));

        let detached_cand = preview
            .candidates
            .iter()
            .find(|c| c.branch.is_none())
            .unwrap();
        assert_eq!(
            detached_cand.commit.as_deref(),
            Some(head_sha.as_str()),
            "detached preview identity must be the full Git object ID"
        );
        assert_eq!(detached_cand.uncommitted, Some(0));

        // Verified removal guards:
        // 1. Occupied (before archiving `chat-main` + `m-linked`) -> Occupied!
        let occ_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 2,
                main_checkout: clean_cand.main_checkout.clone(),
                path: clean_cand.path.clone(),
                branch: clean_cand.branch.clone(),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            occ_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::occupied()))
        );
        assert!(wt_clean.exists());

        // Archive chat-main with missions and chat-detached so both have no persisted occupants left.
        daemon
            .action(ActionRequest::Archive {
                id: 3,
                target: ActionTarget {
                    kind: ActionKind::Session,
                    id: "chat-main".into(),
                },
                with_missions: true,
            })
            .unwrap();
        daemon
            .action(ActionRequest::Archive {
                id: 4,
                target: ActionTarget {
                    kind: ActionKind::Session,
                    id: "chat-detached".into(),
                },
                with_missions: false,
            })
            .unwrap();

        // 1b. Surviving live shell started in main reports OSC 7 into `wt_clean` (via subfolder /
        //     Unix symlink alias) AFTER preview -> removal must fail with `Occupied` and keep checkout!
        #[cfg(unix)]
        let live_shell_target = {
            let alias = temp.path().join("live-shell-clean-alias");
            std::os::unix::fs::symlink(&wt_clean, &alias).unwrap();
            alias.join("apps/web")
        };
        #[cfg(not(unix))]
        let live_shell_target = wt_clean.join("apps/web");
        {
            let model = core.sessions.terminal_model(&live_shell_id).unwrap();
            model.feed_output(1, osc7_cwd(&live_shell_target).as_bytes());
            assert_eq!(model.live_cwd(), Some(live_shell_target.clone()));
        }
        let live_occ_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 101,
                main_checkout: clean_cand.main_checkout.clone(),
                path: clean_cand.path.clone(),
                branch: clean_cand.branch.clone(),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            live_occ_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::occupied()))
        );
        assert!(wt_clean.exists());
        // Move the live shell back to main checkout so subsequent checks exercise non-occupancy guards.
        {
            let model = core.sessions.terminal_model(&live_shell_id).unwrap();
            model.feed_output(2, osc7_cwd(&repo).as_bytes());
            assert_eq!(model.live_cwd(), Some(repo.clone()));
        }

        // 2. Dirty worktree -> Dirty!
        let dirty_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 5,
                main_checkout: dirty_cand.main_checkout.clone(),
                path: dirty_cand.path.clone(),
                branch: dirty_cand.branch.clone(),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            dirty_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::dirty()))
        );
        assert!(wt_dirty.exists());

        // 3. Mismatched branch -> StaleTarget!
        let stale_branch_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 6,
                main_checkout: clean_cand.main_checkout.clone(),
                path: clean_cand.path.clone(),
                branch: Some("feat/wrong".into()),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            stale_branch_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
        );
        assert!(wt_clean.exists());

        // 3b. Path with trailing whitespace is NOT trimmed into a valid checkout -> StaleTarget!
        let padded_path_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 102,
                main_checkout: clean_cand.main_checkout.clone(),
                path: format!("{} ", clean_cand.path),
                branch: clean_cand.branch.clone(),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            padded_path_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
        );
        assert!(wt_clean.exists());

        // 4. Abbreviated 7-char detached commit prefix alone (as well as wrong commit) -> StaleTarget!
        let short_commit_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 7,
                main_checkout: detached_cand.main_checkout.clone(),
                path: detached_cand.path.clone(),
                branch: None,
                commit: Some(head_sha.chars().take(7).collect()),
            })
            .unwrap_err();
        assert_eq!(
            short_commit_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
        );
        assert!(wt_detached.exists());

        let wrong_commit_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 103,
                main_checkout: detached_cand.main_checkout.clone(),
                path: detached_cand.path.clone(),
                branch: None,
                commit: Some("0".repeat(head_sha.len())),
            })
            .unwrap_err();
        assert_eq!(
            wrong_commit_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
        );
        assert!(wt_detached.exists());

        // 5. Locked worktree -> StaleTarget!
        git_in(&repo, &["worktree", "lock", &wt_clean.to_string_lossy()]);
        let locked_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 8,
                main_checkout: clean_cand.main_checkout.clone(),
                path: clean_cand.path.clone(),
                branch: clean_cand.branch.clone(),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            locked_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
        );
        assert!(wt_clean.exists());
        git_in(&repo, &["worktree", "unlock", &wt_clean.to_string_lossy()]);

        // 6. External worktree & main checkout -> StaleTarget!
        let ext_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 9,
                main_checkout: clean_cand.main_checkout.clone(),
                path: wt_ext.to_string_lossy().into_owned(),
                branch: Some("feat/ext-only".into()),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            ext_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
        );
        assert!(wt_ext.exists());

        let main_err = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 10,
                main_checkout: clean_cand.main_checkout.clone(),
                path: clean_cand.main_checkout.clone(),
                branch: Some("main".into()),
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            main_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
        );

        // 7. Missing both branch and commit -> InvalidInput!
        let missing_identity = daemon
            .action(ActionRequest::WorktreeRemove {
                id: 11,
                main_checkout: clean_cand.main_checkout.clone(),
                path: clean_cand.path.clone(),
                branch: None,
                commit: None,
            })
            .unwrap_err();
        assert_eq!(
            missing_identity.2,
            Some(FailureDetail::Worktree(p::WorktreeError::invalid_input()))
        );

        // 8. Clean, unlocked, matching branch removes checkout AND keeps branch!
        let removed: WorktreeRemoveResult = serde_json::from_value(
            daemon
                .action(ActionRequest::WorktreeRemove {
                    id: 12,
                    main_checkout: clean_cand.main_checkout.clone(),
                    path: clean_cand.path.clone(),
                    branch: clean_cand.branch.clone(),
                    commit: None,
                })
                .unwrap(),
        )
        .unwrap();
        assert!(same_normalized_checkout_path(
            std::path::Path::new(&removed.path),
            &normalize_checkout_path(&wt_clean),
        ));
        assert!(!wt_clean.exists());
        let branches_after = git_in(&repo, &["branch", "--list", "feat/clean"]);
        assert!(
            branches_after.contains("feat/clean"),
            "branch must be kept after worktree removal: {branches_after}"
        );

        // 9. Clean detached worktree removes when exact full detached commit matches!
        daemon
            .action(ActionRequest::WorktreeRemove {
                id: 13,
                main_checkout: detached_cand.main_checkout.clone(),
                path: detached_cand.path.clone(),
                branch: None,
                commit: detached_cand.commit.clone(),
            })
            .unwrap();
        assert!(!wt_detached.exists());

        // 10. Symlink swap after `git worktree move`: moving `.worktrees/a` to `.worktrees/b` and
        //     leaving symlink `a -> b` must refuse the old preview row as `StaleTarget` and keep `b`!
        #[cfg(unix)]
        {
            let wt_a = repo.join(".worktrees/feat-move-a");
            let wt_b = repo.join(".worktrees/feat-move-b");
            git_in(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/move-a",
                    &wt_a.to_string_lossy(),
                ],
            );
            {
                let conn = core.db.get().unwrap();
                let mut chat_a = crate::test_support::test_session_row(
                    "chat-move-a",
                    crate::model::SessionStatus::Stopped,
                );
                chat_a.role_id = Some("r1".into());
                chat_a.cwd = Some(wt_a.to_string_lossy().into_owned());
                crate::test_support::insert_session_row(&conn, &chat_a).unwrap();
            }
            let move_preview: WorktreeArchivePreviewResult = serde_json::from_value(
                daemon
                    .action(ActionRequest::WorktreeArchivePreview {
                        id: 104,
                        sessions: vec![WorktreeArchiveSessionTarget {
                            id: "chat-move-a".into(),
                            with_missions: false,
                        }],
                        missions: vec![],
                    })
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(move_preview.candidates.len(), 1);
            let old_row = &move_preview.candidates[0];
            daemon
                .action(ActionRequest::Archive {
                    id: 105,
                    target: ActionTarget {
                        kind: ActionKind::Session,
                        id: "chat-move-a".into(),
                    },
                    with_missions: false,
                })
                .unwrap();

            git_in(
                &repo,
                &[
                    "worktree",
                    "move",
                    &wt_a.to_string_lossy(),
                    &wt_b.to_string_lossy(),
                ],
            );
            std::os::unix::fs::symlink(&wt_b, &wt_a).unwrap();

            let swap_err = daemon
                .action(ActionRequest::WorktreeRemove {
                    id: 106,
                    main_checkout: old_row.main_checkout.clone(),
                    path: old_row.path.clone(),
                    branch: old_row.branch.clone(),
                    commit: old_row.commit.clone(),
                })
                .unwrap_err();
            assert_eq!(
                swap_err.2,
                Some(FailureDetail::Worktree(p::WorktreeError::stale_target()))
            );
            assert!(
                wt_b.exists(),
                "moved worktree b must survive symlink-swap removal of old preview row a"
            );
        }
    }

    #[test]
    fn worktree_resume_and_restore_in_main_preserve_typed_errors_and_enforce_guards() {
        use runner_core::app_paths::{normalize_checkout_path, same_normalized_checkout_path};

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let repo = temp.path().join("repo");
        init_test_repo(&repo);

        let core = worktree_test_core(&data_dir);
        let project = ops::project::project_create_checked(
            &core,
            "Repo".into(),
            Some(repo.to_string_lossy().into_owned()),
        )
        .unwrap();
        {
            let conn = core.db.get().unwrap();
            crate::test_support::insert_test_role(&conn, "r1", "coder", "codex", "codex");
            crate::test_support::insert_test_role(&conn, "r2", "reviewer", "codex", "codex");
            let now = chrono::Utc::now();
            repo::crew::insert(
                &conn,
                &repo::crew::CrewRow {
                    id: "c1".into(),
                    name: "Team".into(),
                    system_prompt_addendum: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
            crate::test_support::insert_test_slot(&conn, "sl1", "c1", "r1", "coder", 0, true);
            crate::test_support::insert_test_slot(&conn, "sl2", "c1", "r2", "reviewer", 1, false);
        }
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        // 1. Ambiguous branches -> BranchAmbiguous with candidateBranches; no path change.
        let wt_ambig = repo.join(".worktrees/feat-a-b");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/a-b",
                &wt_ambig.to_string_lossy(),
            ],
        );
        git_in(&repo, &["branch", "feat/a/b"]);
        git_in(&repo, &["worktree", "remove", &wt_ambig.to_string_lossy()]);
        {
            let conn = core.db.get().unwrap();
            let mut row = crate::test_support::test_session_row(
                "chat-ambig",
                crate::model::SessionStatus::Stopped,
            );
            row.role_id = Some("r1".into());
            row.project_id = Some(project.id.clone());
            row.cwd = Some(wt_ambig.join("apps/web").to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &row).unwrap();
        }
        let ambig_err = daemon
            .action(ActionRequest::Resume {
                id: 1,
                session: "chat-ambig".into(),
                cols: 80,
                rows: 24,
                restore_in_main: false,
            })
            .unwrap_err();
        match ambig_err.2 {
            Some(FailureDetail::Worktree(err)) => {
                assert_eq!(err.kind, p::WorktreeErrorKind::BranchAmbiguous);
                assert!(err.candidate_branches.contains(&"feat/a-b".to_owned()));
                assert!(err.candidate_branches.contains(&"feat/a/b".to_owned()));
            }
            other => panic!("expected BranchAmbiguous, got {other:?}"),
        }

        // 2. Reappeared checkout -> restoreInMain: true refuses with CheckoutReappeared BEFORE relocating!
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                &wt_ambig.to_string_lossy(),
                "feat/a-b",
            ],
        );
        let reappeared_err = daemon
            .action(ActionRequest::Resume {
                id: 2,
                session: "chat-ambig".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })
            .unwrap_err();
        assert_eq!(
            reappeared_err.2,
            Some(FailureDetail::Worktree(
                p::WorktreeError::checkout_reappeared()
            ))
        );
        assert!(runner_core::app_paths::same_checkout_path(
            std::path::Path::new(
                repo::session::get_row(&core.db.get().unwrap(), "chat-ambig")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .as_deref()
                    .unwrap()
            ),
            &wt_ambig.join("apps/web"),
        ));

        // Remove again & delete branches -> BranchGone, then restoreInMain relocates preserving `apps/web`!
        git_in(&repo, &["worktree", "remove", &wt_ambig.to_string_lossy()]);
        git_in(&repo, &["branch", "-D", "feat/a-b"]);
        git_in(&repo, &["branch", "-D", "feat/a/b"]);
        let gone_err = daemon
            .action(ActionRequest::Resume {
                id: 3,
                session: "chat-ambig".into(),
                cols: 80,
                rows: 24,
                restore_in_main: false,
            })
            .unwrap_err();
        assert_eq!(
            gone_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::branch_gone()))
        );
        daemon
            .action(ActionRequest::Resume {
                id: 4,
                session: "chat-ambig".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })
            .unwrap();
        assert!(same_normalized_checkout_path(
            std::path::Path::new(
                repo::session::get_row(&core.db.get().unwrap(), "chat-ambig")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .as_deref()
                    .unwrap()
            ),
            &normalize_checkout_path(&repo.join("apps/web")),
        ));

        // 3. Mission with 2 slots: sibling busy refuses without path change; once stopped, whole-mission
        //    restoreInMain relocates mission + all slots atomically in one transaction and resumes both!
        let wt_m = repo.join(".worktrees/feat-m-gone");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/m-gone",
                &wt_m.to_string_lossy(),
            ],
        );
        git_in(&repo, &["worktree", "remove", &wt_m.to_string_lossy()]);
        git_in(&repo, &["branch", "-D", "feat/m-gone"]);
        let wt_m_sub = wt_m.join("apps/web");
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at)
                 VALUES ('m-gone','c1',?1,'M Gone','running',?2,'2026-11-17T00:00:00Z')",
                [project.id.as_str(), wt_m_sub.to_string_lossy().as_ref()],
            )
            .unwrap();
            for (sid, slot, role, status) in [
                ("ms-1", "sl1", "r1", crate::model::SessionStatus::Stopped),
                ("ms-2", "sl2", "r2", crate::model::SessionStatus::Running),
            ] {
                let mut row = crate::test_support::test_session_row(sid, status);
                row.mission_id = Some("m-gone".into());
                row.slot_id = Some(slot.into());
                row.role_id = Some(role.into());
                row.project_id = Some(project.id.clone());
                row.cwd = Some(wt_m_sub.to_string_lossy().into_owned());
                crate::test_support::insert_session_row(&conn, &row).unwrap();
            }
        }
        // Normal ResumeMission fails with typed BranchGone.
        let m_gone_err = daemon
            .action(ActionRequest::ResumeMission {
                id: 5,
                mission: "m-gone".into(),
                cols: 80,
                rows: 24,
                restore_in_main: false,
            })
            .unwrap_err();
        assert_eq!(
            m_gone_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::branch_gone()))
        );
        // restoreInMain while sibling `ms-2` is Running -> SiblingBusy; no path change!
        let busy_err = daemon
            .action(ActionRequest::ResumeMission {
                id: 6,
                mission: "m-gone".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })
            .unwrap_err();
        assert_eq!(
            busy_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::sibling_busy()))
        );
        assert!(runner_core::app_paths::same_checkout_path(
            std::path::Path::new(
                repo::mission::get(&core.db.get().unwrap(), "m-gone")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .as_deref()
                    .unwrap()
            ),
            &wt_m_sub,
        ));

        // Stop `ms-2`, then ResumeMission with restoreInMain relocates mission + both slots to `repo/apps/web`.
        core.db
            .get()
            .unwrap()
            .execute(
                "UPDATE sessions SET status = 'stopped' WHERE id = 'ms-2'",
                [],
            )
            .unwrap();
        let resumed_m = daemon
            .action(ActionRequest::ResumeMission {
                id: 7,
                mission: "m-gone".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })
            .unwrap();
        assert_eq!(resumed_m["sessions"].as_array().unwrap().len(), 2);
        let expected_main_sub = normalize_checkout_path(&repo.join("apps/web"));
        {
            let conn = core.db.get().unwrap();
            for cwd in [
                repo::mission::get(&conn, "m-gone")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .unwrap(),
                repo::session::get_row(&conn, "ms-1")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .unwrap(),
                repo::session::get_row(&conn, "ms-2")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .unwrap(),
            ] {
                assert!(same_normalized_checkout_path(
                    std::path::Path::new(&cwd),
                    &expected_main_sub,
                ));
            }
        }

        // 4. Zero-member mission with deleted worktree & branch: ResumeMission(restoreInMain: true)
        //    bypasses failed recreation preflight and relocates mission cwd cleanly!
        let wt_zero = repo.join(".worktrees/feat-zero");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/zero",
                &wt_zero.to_string_lossy(),
            ],
        );
        git_in(&repo, &["worktree", "remove", &wt_zero.to_string_lossy()]);
        git_in(&repo, &["branch", "-D", "feat/zero"]);
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at)
                 VALUES ('m-zero','c1',?1,'Zero M','running',?2,'2026-11-17T00:00:00Z')",
                [project.id.as_str(), wt_zero.to_string_lossy().as_ref()],
            )
            .unwrap();
        }
        let zero_err = daemon
            .action(ActionRequest::ResumeMission {
                id: 8,
                mission: "m-zero".into(),
                cols: 80,
                rows: 24,
                restore_in_main: false,
            })
            .unwrap_err();
        assert_eq!(
            zero_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::branch_gone()))
        );
        let zero_ok = daemon
            .action(ActionRequest::ResumeMission {
                id: 9,
                mission: "m-zero".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })
            .unwrap();
        assert_eq!(zero_ok["sessions"], json!([]));
        assert!(runner_core::app_paths::same_checkout_path(
            std::path::Path::new(
                repo::mission::get(&core.db.get().unwrap(), "m-zero")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .as_deref()
                    .unwrap()
            ),
            &repo,
        ));

        // 5. Whole-mission resume where mission.cwd is valid (main checkout) and only a member's
        //    worktree is missing still preserves typed WorktreeError without flattening to generic text.
        let wt_member_only = repo.join(".worktrees/feat-member-only");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/member-only",
                &wt_member_only.to_string_lossy(),
            ],
        );
        git_in(
            &repo,
            &["worktree", "remove", &wt_member_only.to_string_lossy()],
        );
        git_in(&repo, &["branch", "-D", "feat/member-only"]);
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at)
                 VALUES ('m-member-only','c1',?1,'Member Only','running',?2,'2026-11-17T00:00:00Z')",
                [project.id.as_str(), repo.to_string_lossy().as_ref()],
            )
            .unwrap();
            let mut row = crate::test_support::test_session_row(
                "ms-member-only",
                crate::model::SessionStatus::Stopped,
            );
            row.mission_id = Some("m-member-only".into());
            row.slot_id = Some("sl1".into());
            row.role_id = Some("r1".into());
            row.project_id = Some(project.id.clone());
            row.cwd = Some(wt_member_only.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &row).unwrap();
        }
        let member_only_err = daemon
            .action(ActionRequest::ResumeMission {
                id: 10,
                mission: "m-member-only".into(),
                cols: 80,
                rows: 24,
                restore_in_main: false,
            })
            .unwrap_err();
        assert_eq!(
            member_only_err.2,
            Some(FailureDetail::Worktree(p::WorktreeError::branch_gone()))
        );
        // Relocating the mission when mission.cwd is already main and only a member's worktree is
        // missing must succeed (not misreport CheckoutReappeared for main!) and move that member to main.
        let member_only_ok = daemon
            .action(ActionRequest::ResumeMission {
                id: 11,
                mission: "m-member-only".into(),
                cols: 80,
                rows: 24,
                restore_in_main: true,
            })
            .unwrap();
        assert_eq!(member_only_ok["sessions"], json!(["ms-member-only"]));
        assert!(runner_core::app_paths::same_checkout_path(
            std::path::Path::new(
                repo::session::get_row(&core.db.get().unwrap(), "ms-member-only")
                    .unwrap()
                    .unwrap()
                    .cwd
                    .as_deref()
                    .unwrap()
            ),
            &repo,
        ));

        // 6. Reappearance race DURING `restoreInMain: true` resolution (both session and mission):
        //    if the missing worktree appears on disk mid-resolution, return `CheckoutReappeared`
        //    without relocating any DB `cwd`!
        let wt_race_s = repo.join(".worktrees/feat-race-session");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/race-session",
                &wt_race_s.to_string_lossy(),
            ],
        );
        git_in(&repo, &["worktree", "remove", &wt_race_s.to_string_lossy()]);
        git_in(&repo, &["branch", "-D", "feat/race-session"]);
        let wt_race_s_sub = wt_race_s.join("apps/web");
        {
            let conn = core.db.get().unwrap();
            let mut row = crate::test_support::test_session_row(
                "chat-race",
                crate::model::SessionStatus::Stopped,
            );
            row.role_id = Some("r1".into());
            row.project_id = Some(project.id.clone());
            row.cwd = Some(wt_race_s_sub.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &row).unwrap();
        }
        {
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let (proceed_tx, proceed_rx) = std::sync::mpsc::channel();
            core.files
                .worktree_gate()
                .pause_next_restore_resolution(ready_tx, proceed_rx);
            let core_thread = std::sync::Arc::clone(&core);
            let handle = std::thread::spawn(move || {
                let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core_thread));
                daemon.action(ActionRequest::Resume {
                    id: 12,
                    session: "chat-race".into(),
                    cols: 80,
                    rows: 24,
                    restore_in_main: true,
                })
            });
            ready_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("session restoreInMain must reach resolution pause");
            git_in(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/race-session",
                    &wt_race_s.to_string_lossy(),
                ],
            );
            proceed_tx.send(()).unwrap();
            let race_err = handle.join().unwrap().unwrap_err();
            assert_eq!(
                race_err.2,
                Some(FailureDetail::Worktree(
                    p::WorktreeError::checkout_reappeared()
                ))
            );
            assert!(runner_core::app_paths::same_checkout_path(
                std::path::Path::new(
                    repo::session::get_row(&core.db.get().unwrap(), "chat-race")
                        .unwrap()
                        .unwrap()
                        .cwd
                        .as_deref()
                        .unwrap()
                ),
                &wt_race_s_sub,
            ));
        }

        let wt_race_m = repo.join(".worktrees/feat-race-mission");
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/race-mission",
                &wt_race_m.to_string_lossy(),
            ],
        );
        git_in(&repo, &["worktree", "remove", &wt_race_m.to_string_lossy()]);
        git_in(&repo, &["branch", "-D", "feat/race-mission"]);
        let wt_race_m_sub = wt_race_m.join("apps/web");
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "INSERT INTO missions(id,crew_id,project_id,title,status,cwd,started_at)
                 VALUES ('m-race','c1',?1,'M Race','running',?2,'2026-11-17T00:00:00Z')",
                [
                    project.id.as_str(),
                    wt_race_m_sub.to_string_lossy().as_ref(),
                ],
            )
            .unwrap();
            let mut row = crate::test_support::test_session_row(
                "ms-race",
                crate::model::SessionStatus::Stopped,
            );
            row.mission_id = Some("m-race".into());
            row.slot_id = Some("sl1".into());
            row.role_id = Some("r1".into());
            row.project_id = Some(project.id.clone());
            row.cwd = Some(wt_race_m_sub.to_string_lossy().into_owned());
            crate::test_support::insert_session_row(&conn, &row).unwrap();
        }
        {
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let (proceed_tx, proceed_rx) = std::sync::mpsc::channel();
            core.files
                .worktree_gate()
                .pause_next_restore_resolution(ready_tx, proceed_rx);
            let core_thread = std::sync::Arc::clone(&core);
            let handle = std::thread::spawn(move || {
                let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core_thread));
                daemon.action(ActionRequest::ResumeMission {
                    id: 13,
                    mission: "m-race".into(),
                    cols: 80,
                    rows: 24,
                    restore_in_main: true,
                })
            });
            ready_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("mission restoreInMain must reach resolution pause");
            git_in(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/race-mission",
                    &wt_race_m.to_string_lossy(),
                ],
            );
            proceed_tx.send(()).unwrap();
            let race_err = handle.join().unwrap().unwrap_err();
            assert_eq!(
                race_err.2,
                Some(FailureDetail::Worktree(
                    p::WorktreeError::checkout_reappeared()
                ))
            );
            let conn = core.db.get().unwrap();
            assert!(runner_core::app_paths::same_checkout_path(
                std::path::Path::new(
                    repo::mission::get(&conn, "m-race")
                        .unwrap()
                        .unwrap()
                        .cwd
                        .as_deref()
                        .unwrap()
                ),
                &wt_race_m_sub,
            ));
            assert!(runner_core::app_paths::same_checkout_path(
                std::path::Path::new(
                    repo::session::get_row(&conn, "ms-race")
                        .unwrap()
                        .unwrap()
                        .cwd
                        .as_deref()
                        .unwrap()
                ),
                &wt_race_m_sub,
            ));
        }

        // 7. Unix restore-in-main subfolder containment: if `main/apps/sub-link` is a symlink
        //    pointing into another live managed checkout under `.worktrees/`, `restoreInMain`
        //    must fall back to `main` root instead of relocating into that other managed worktree.
        #[cfg(unix)]
        {
            let other_wt = repo.join(".worktrees/feat-other-target");
            git_in(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/other-target",
                    &other_wt.to_string_lossy(),
                ],
            );
            let other_sub = other_wt.join("apps/sub-link");
            std::fs::create_dir_all(&other_sub).unwrap();
            std::os::unix::fs::symlink(&other_sub, repo.join("apps/sub-link")).unwrap();

            let wt_gone_link = repo.join(".worktrees/feat-gone-link");
            git_in(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "feat/gone-link",
                    &wt_gone_link.to_string_lossy(),
                ],
            );
            let wt_gone_sub = wt_gone_link.join("apps/sub-link");
            git_in(
                &repo,
                &["worktree", "remove", &wt_gone_link.to_string_lossy()],
            );
            git_in(&repo, &["branch", "-D", "feat/gone-link"]);

            {
                let conn = core.db.get().unwrap();
                let mut row = crate::test_support::test_session_row(
                    "chat-sym-main",
                    crate::model::SessionStatus::Stopped,
                );
                row.role_id = Some("r1".into());
                row.project_id = Some(project.id.clone());
                row.cwd = Some(wt_gone_sub.to_string_lossy().into_owned());
                crate::test_support::insert_session_row(&conn, &row).unwrap();
            }

            let ok = daemon
                .action(ActionRequest::Resume {
                    id: 14,
                    session: "chat-sym-main".into(),
                    cols: 80,
                    rows: 24,
                    restore_in_main: true,
                })
                .unwrap();
            assert_eq!(ok["session"], "chat-sym-main");
            let relocated = repo::session::get_row(&core.db.get().unwrap(), "chat-sym-main")
                .unwrap()
                .unwrap()
                .cwd
                .unwrap();
            assert!(
                same_normalized_checkout_path(
                    std::path::Path::new(&relocated),
                    &normalize_checkout_path(&repo),
                ),
                "restoreInMain must fall back to main root when destination subfolder symlinks into another managed checkout, got {relocated}"
            );
            std::fs::remove_file(repo.join("apps/sub-link")).unwrap();
        }
    }

    #[test]
    fn crewless_start_mission_accepts_none_rejects_blank_and_allows_add_role() {
        assert!(crate::companion::FEATURES.contains(&CREWLESS_MISSION_START_FEATURE));

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let work_dir = temp.path().join("work");
        std::fs::create_dir_all(&work_dir).unwrap();

        let core = worktree_test_core(&data_dir);
        {
            let conn = core.db.get().unwrap();
            let now = chrono::Utc::now();
            repo::role::insert(
                &conn,
                &repo::role::RoleRow {
                    id: "r-solo".into(),
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: "codex".into(),
                    command: "codex".into(),
                    args_json: None,
                    working_dir: None,
                    system_prompt: None,
                    env_json: None,
                    model: None,
                    effort: None,
                    codex_speed: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
        }
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        for blank in ["", "   "] {
            let err = daemon
                .action(ActionRequest::StartMission {
                    id: 1,
                    crew: Some(blank.into()),
                    project: None,
                    title: "Blank crew".into(),
                    goal: None,
                    cwd: Some(work_dir.to_string_lossy().into_owned()),
                    worktree: None,
                    cols: 120,
                    rows: 40,
                })
                .unwrap_err();
            assert_eq!(err.0, ErrorCode::BadRequest, "blank={blank:?}");
        }

        let started = daemon
            .action(ActionRequest::StartMission {
                id: 2,
                crew: None,
                project: None,
                title: "Ad-hoc mission".into(),
                goal: Some("Investigate".into()),
                cwd: Some(work_dir.to_string_lossy().into_owned()),
                worktree: None,
                cols: 120,
                rows: 40,
            })
            .unwrap();
        let mission_id = started["mission"].as_str().unwrap().to_owned();
        let wait_spawns = |mission_id: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while core.sessions.has_pending_mission_spawns(mission_id)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                !core.sessions.has_pending_mission_spawns(mission_id),
                "timed out waiting for pending mission spawns on {mission_id}"
            );
        };
        wait_spawns(&mission_id);
        {
            let conn = core.db.get().unwrap();
            let mission = repo::mission::get(&conn, &mission_id).unwrap().unwrap();
            assert_eq!(mission.crew_id, None);
            assert_eq!(mission.title, "Ad-hoc mission");
            assert_eq!(mission.goal_override.as_deref(), Some("Investigate"));
        }

        let added = daemon
            .action(ActionRequest::AddMissionRole {
                id: 3,
                mission: mission_id.clone(),
                role: "r-solo".into(),
                handle: Some("worker".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                task: Some("Do the thing".into()),
                cols: 120,
                rows: 40,
            })
            .unwrap();
        assert_eq!(added["mission"], mission_id);
        assert_eq!(added["handle"], "worker");
        assert!(added["session"].as_str().is_some_and(|s| !s.is_empty()));
        wait_spawns(&mission_id);
    }

    #[test]
    fn remote_session_start_prompt_create_tab_concurrent_repair_fast_exit_and_desktop_compat_1807()
    {
        for feature in [
            START_CHAT_PROMPT_FEATURE,
            CREATE_TAB_FEATURE,
            ARCHIVE_WITH_MISSIONS_FEATURE,
        ] {
            assert!(
                crate::companion::FEATURES.contains(&feature),
                "FEATURES must advertise {feature}"
            );
        }

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let proj_dir = temp.path().join("project");
        let recents_dir = temp.path().join("recents");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::create_dir_all(&recents_dir).unwrap();

        let runtime = std::sync::Arc::new(MockWorktreeRuntime::new());
        let mut core = crate::test_support::test_core_in(data_dir);
        core.usage = std::sync::Arc::new(crate::usage::UsageService::without_fetch());
        core.sessions = crate::session::SessionManager::new(
            std::sync::Arc::clone(&core.runtime_shell_env),
            std::sync::Arc::clone(&core.runtime_discovery),
            runtime.clone(),
        );
        let core = std::sync::Arc::new(core);
        let project = ops::project::project_create_checked(
            &core,
            "Alpha".into(),
            Some(proj_dir.to_string_lossy().into_owned()),
        )
        .unwrap();
        {
            let conn = core.db.get().unwrap();
            let now = chrono::Utc::now();
            repo::role::insert(
                &conn,
                &repo::role::RoleRow {
                    id: "r-claude".into(),
                    handle: "coder".into(),
                    display_name: "Coder".into(),
                    runtime: "claude-code".into(),
                    command: "claude".into(),
                    args_json: None,
                    working_dir: None,
                    system_prompt: Some("Role persona".into()),
                    env_json: None,
                    model: Some("sonnet".into()),
                    effort: Some("high".into()),
                    codex_speed: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .unwrap();
        }
        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        // 1. Blank initialPrompt is rejected with BadRequest and spawns zero sessions.
        let blank_err = daemon
            .action(ActionRequest::StartChat {
                id: 1,
                role: Some("r-claude".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: Some(project.id.clone()),
                cwd: None,
                worktree: None,
                initial_prompt: Some("   \n\t  ".into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            })
            .unwrap_err();
        assert_eq!(blank_err.0, ErrorCode::BadRequest);
        assert!(runtime.spawns.lock().unwrap().is_empty());

        // 2. StartChat with initialPrompt + createTab delivers first turn once and creates
        //    exactly one single-pane tab under the project with one chat/layout-changed notice.
        let mut events = core.events.subscribe();
        let prompt_text = "UNIQUE-FIRST-TURN-1807";
        let started = daemon
            .action(ActionRequest::StartChat {
                id: 2,
                role: Some("r-claude".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: Some(project.id.clone()),
                cwd: None,
                worktree: None,
                initial_prompt: Some(prompt_text.into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            })
            .unwrap();
        let chat_id = started["session"].as_str().unwrap().to_owned();
        let tab_id = started["tabId"].as_str().unwrap().to_owned();
        let pane_id = started["paneId"].as_str().unwrap().to_owned();
        assert!(!tab_id.is_empty());
        assert!(!pane_id.is_empty());

        let spawns = runtime.spawns.lock().unwrap().clone();
        assert_eq!(spawns.len(), 1);
        let prompt_occurrences: usize = spawns[0]
            .args
            .iter()
            .filter(|arg| arg.contains(prompt_text))
            .count();
        assert_eq!(
            prompt_occurrences, 1,
            "initial_prompt must be delivered exactly once: {:?}",
            spawns[0].args
        );
        let mut layout_notices = 0usize;
        while let Ok(ev) = events.try_recv() {
            if ev.name == "chat/layout-changed" {
                layout_notices += 1;
            }
        }
        assert_eq!(
            layout_notices, 1,
            "new tab placement emits one layout notice"
        );
        {
            let conn = core.db.get().unwrap();
            let tab = repo::node::get(&conn, &tab_id).unwrap().unwrap();
            assert_eq!(tab.node_type, repo::node::NodeType::Tab);
            assert_eq!(
                repo::node::effective_project(&conn, tab.parent_id.as_deref()).unwrap(),
                Some(project.id.clone())
            );
            assert_eq!(repo::node::session_ids(&tab), vec![chat_id.clone()]);
        }

        // 3. Concurrent placement repair: if a tab already covers the session before placement
        //    runs, ensure_single_pane_tab_for_direct_session reuses it and emits no extra layout notice.
        let mut events_repair = core.events.subscribe();
        let reused =
            ops::session::pane_io::ensure_single_pane_tab_for_direct_session(&core, &chat_id)
                .unwrap();
        assert_eq!(reused.tab_id.as_deref(), Some(tab_id.as_str()));
        assert_eq!(reused.pane_id.as_deref(), Some(pane_id.as_str()));
        let mut extra_notices = 0usize;
        while let Ok(ev) = events_repair.try_recv() {
            if ev.name == "chat/layout-changed" {
                extra_notices += 1;
            }
        }
        assert_eq!(
            extra_notices, 0,
            "reusing existing placement must emit zero chat/layout-changed events"
        );

        // 4. Desktop StartChat (createTab: false) creates NO tab and returns only {"session": ...},
        //    preserving split-pane Layout placement.
        let mut events_desktop = core.events.subscribe();
        let desktop_chat = daemon
            .action(ActionRequest::StartChat {
                id: 3,
                role: Some("r-claude".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: Some(project.id.clone()),
                cwd: None,
                worktree: None,
                initial_prompt: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap();
        let desktop_chat_id = desktop_chat["session"].as_str().unwrap().to_owned();
        assert!(desktop_chat.get("tabId").is_none());
        assert!(desktop_chat.get("paneId").is_none());
        {
            let conn = core.db.get().unwrap();
            assert!(repo::node::find_for_session(&conn, &desktop_chat_id)
                .unwrap()
                .is_none());
        }
        while let Ok(ev) = events_desktop.try_recv() {
            assert_ne!(ev.name, "chat/layout-changed");
        }
        // Desktop can still place it into a split tab via Layout.
        daemon
            .action(ActionRequest::Layout {
                id: 4,
                target: ActionTarget {
                    kind: ActionKind::Tab,
                    id: tab_id.clone(),
                },
                project: Some(project.id.clone()),
                name: String::new(),
                panes: ActionPane::Split {
                    id: "split-1".into(),
                    split: SplitDirection::Row,
                    sizes: [50., 50.],
                    a: Box::new(ActionPane::Leaf {
                        id: pane_id.clone(),
                        session: Some(chat_id.clone()),
                    }),
                    b: Box::new(ActionPane::Leaf {
                        id: "pane-2".into(),
                        session: Some(desktop_chat_id.clone()),
                    }),
                },
                shells: vec![],
            })
            .unwrap();

        // 5. StartShell with createTab: true creates one single-pane tab in Recents when project is None,
        //    while createTab: false creates NO tab (preserving drawer launches).
        let shell_cli = daemon
            .action(ActionRequest::StartShell {
                id: 5,
                project: None,
                cwd: Some(recents_dir.to_string_lossy().into_owned()),
                worktree: None,
                create_tab: true,
                cols: 120,
                rows: 40,
            })
            .unwrap();
        let shell_cli_id = shell_cli["session"].as_str().unwrap().to_owned();
        let shell_tab_id = shell_cli["tabId"].as_str().unwrap().to_owned();
        assert!(shell_cli["paneId"].as_str().is_some());
        {
            let conn = core.db.get().unwrap();
            let tab = repo::node::get(&conn, &shell_tab_id).unwrap().unwrap();
            assert_eq!(tab.parent_id, None, "directory-only shell files in Recents");
            assert_eq!(repo::node::session_ids(&tab), vec![shell_cli_id.clone()]);
        }

        let drawer_shell = daemon
            .action(ActionRequest::StartShell {
                id: 6,
                project: Some(project.id.clone()),
                cwd: None,
                worktree: None,
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap();
        let drawer_shell_id = drawer_shell["session"].as_str().unwrap().to_owned();
        assert!(drawer_shell.get("tabId").is_none());
        assert!(drawer_shell.get("paneId").is_none());
        {
            let conn = core.db.get().unwrap();
            assert!(repo::node::find_for_session(&conn, &drawer_shell_id)
                .unwrap()
                .is_none());
        }

        // 6. Fast shell exit before placement runs leaves NO ghost tab and returns null placement.
        let mut events_fast = core.events.subscribe();
        let fast_placement =
            ops::session::pane_io::ensure_single_pane_tab_for_direct_session_with_hook(
                &core,
                &drawer_shell_id,
                |sid| {
                    ops::session::session_close(&core, sid).unwrap();
                },
            )
            .unwrap();
        assert_eq!(fast_placement.tab_id, None);
        assert_eq!(fast_placement.pane_id, None);
        {
            let conn = core.db.get().unwrap();
            assert!(repo::node::find_for_session(&conn, &drawer_shell_id)
                .unwrap()
                .is_none());
        }
        // Only session_close emitted layout-changed; placement itself created no ghost tab.
        let _ = events_fast.try_recv();

        // 7. Fork with createTab: true creates one tab vs createTab: false (desktop) creates none.
        {
            let conn = core.db.get().unwrap();
            conn.execute(
                "UPDATE sessions SET agent_session_key = '550e8400-e29b-41d4-a716-446655440000' WHERE id = ?1",
                rusqlite::params![&chat_id],
            )
            .unwrap();
        }
        let fork_cli = daemon
            .action(ActionRequest::Fork {
                id: 7,
                session: chat_id.clone(),
                title: Some("Fork CLI".into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            })
            .unwrap();
        let fork_cli_id = fork_cli["session"].as_str().unwrap().to_owned();
        let fork_tab_id = fork_cli["tabId"].as_str().unwrap().to_owned();
        assert!(fork_cli["paneId"].as_str().is_some());
        assert_ne!(fork_tab_id, tab_id);
        {
            let conn = core.db.get().unwrap();
            let tab = repo::node::get(&conn, &fork_tab_id).unwrap().unwrap();
            assert_eq!(
                repo::node::effective_project(&conn, tab.parent_id.as_deref()).unwrap(),
                Some(project.id.clone())
            );
            assert_eq!(repo::node::session_ids(&tab), vec![fork_cli_id]);
        }

        let fork_desktop = daemon
            .action(ActionRequest::Fork {
                id: 8,
                session: chat_id.clone(),
                title: Some("Fork Desktop".into()),
                create_tab: false,
                cols: 80,
                rows: 24,
            })
            .unwrap();
        let fork_desktop_id = fork_desktop["session"].as_str().unwrap().to_owned();
        assert!(fork_desktop.get("tabId").is_none());
        assert!(fork_desktop.get("paneId").is_none());
        {
            let conn = core.db.get().unwrap();
            assert!(repo::node::find_for_session(&conn, &fork_desktop_id)
                .unwrap()
                .is_none());
        }

        // 8. Placement failure AFTER a successful spawn returns a partial receipt carrying the
        //    created session ID and `placementError: true` (distinct from fast-exit null placement).
        {
            let conn = core.db.get().unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_node_insert_1807 BEFORE INSERT ON nodes \
                 BEGIN SELECT RAISE(ABORT, 'simulated placement error'); END;",
            )
            .unwrap();
        }
        let spawns_before_fail = runtime.spawns.lock().unwrap().len();
        let partial_chat = daemon
            .action(ActionRequest::StartChat {
                id: 9,
                role: None,
                runtime: Some("claude-code".into()),
                model: None,
                effort: None,
                speed: None,
                project: Some(project.id.clone()),
                cwd: None,
                worktree: None,
                initial_prompt: Some("KEEP-RECEIPT-ON-PLACEMENT-FAIL".into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            })
            .unwrap();
        let partial_chat_id = partial_chat["session"].as_str().unwrap().to_owned();
        assert!(!partial_chat_id.is_empty());
        assert_eq!(partial_chat["tabId"], Value::Null);
        assert_eq!(partial_chat["paneId"], Value::Null);
        assert_eq!(partial_chat["placementError"], true);
        assert_eq!(runtime.spawns.lock().unwrap().len(), spawns_before_fail + 1);

        let partial_shell = daemon
            .action(ActionRequest::StartShell {
                id: 10,
                project: None,
                cwd: Some(recents_dir.to_string_lossy().into_owned()),
                worktree: None,
                create_tab: true,
                cols: 120,
                rows: 40,
            })
            .unwrap();
        assert!(partial_shell["session"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
        assert_eq!(partial_shell["tabId"], Value::Null);
        assert_eq!(partial_shell["paneId"], Value::Null);
        assert_eq!(partial_shell["placementError"], true);

        let partial_fork = daemon
            .action(ActionRequest::Fork {
                id: 11,
                session: chat_id,
                title: Some("Partial Fork".into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            })
            .unwrap();
        assert!(partial_fork["session"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
        assert_eq!(partial_fork["tabId"], Value::Null);
        assert_eq!(partial_fork["paneId"], Value::Null);
        assert_eq!(partial_fork["placementError"], true);

        {
            let conn = core.db.get().unwrap();
            assert!(repo::session::get_row(&conn, &partial_chat_id)
                .unwrap()
                .is_some());
            assert!(repo::node::find_for_session(&conn, &partial_chat_id)
                .unwrap()
                .is_none());
            conn.execute_batch("DROP TRIGGER fail_node_insert_1807;")
                .unwrap();
        }
    }

    #[test]
    fn companion_projects_mixed_tabs_protects_host_files_and_merges_hidden_sidebar_orders() {
        use crate::companion::core::Core;
        use runner_core::companion::Pane;
        use runner_core::pane_layout::{
            DropSide, FilesPaneNavigator, FilesPaneState, PaneApp, PaneLayout, SplitOrientation,
        };

        let core = std::sync::Arc::new(crate::test_support::test_core());
        let project_dir = tempfile::tempdir().unwrap();
        let files_only_root = project_dir.path().join("only-root");
        let files_mixed_root = project_dir.path().join("mixed-root");
        std::fs::create_dir_all(&files_only_root).unwrap();
        std::fs::create_dir_all(&files_mixed_root).unwrap();

        let (
            project_id,
            project_node_id,
            tab_a,
            tab_files,
            tab_mixed,
            tab_b,
            tab_files_unpinned,
            tab_c,
        ) = {
            let conn = core.db.get().unwrap();
            let project = repo::project::create(
                &conn,
                "Host Project",
                Some(project_dir.path().to_str().unwrap()),
            )
            .unwrap();
            let pnode = repo::node::ensure_project_node(&conn, &project.id).unwrap();

            for (id, rt, cmd) in [
                ("sa", "codex", "codex"),
                ("s1", "codex", "codex"),
                ("s2", "shell", "zsh"),
                ("sb", "codex", "codex"),
                ("sc", "codex", "codex"),
            ] {
                let mut row = repo::session::SessionRowDb::new_running(id.into());
                row.status = crate::model::SessionStatus::Stopped;
                row.agent_runtime = Some(rt.into());
                row.agent_command = Some(cmd.into());
                row.project_id = Some(project.id.clone());
                row.cwd = Some(project_dir.path().to_string_lossy().into_owned());
                repo::session::insert(&conn, &row).unwrap();
            }

            let layout_a = PaneLayout::single(Some("sa"), &["sa".into()]);
            let tab_a = repo::node::create_tab(
                &conn,
                Some(&pnode.id),
                "A",
                0,
                &layout_a.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let layout_files = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
                root: files_only_root.clone(),
                tree_filter: Some("src".into()),
                navigator: FilesPaneNavigator::Files,
            }));
            let tab_files = repo::node::create_tab(
                &conn,
                Some(&pnode.id),
                "",
                1,
                &layout_files.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let mut layout_mixed = PaneLayout::single(Some("s1"), &["s1".into()]);
            let files_pane = layout_mixed
                .split_with_app(
                    "p1",
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(FilesPaneState {
                        root: files_mixed_root.clone(),
                        tree_filter: None,
                        navigator: FilesPaneNavigator::Changes,
                    }),
                )
                .unwrap();
            let s2_pane = layout_mixed
                .split(&files_pane, SplitOrientation::Row)
                .unwrap();
            layout_mixed.assign_session(&s2_pane, "s2").unwrap();
            let tab_mixed = repo::node::create_tab(
                &conn,
                Some(&pnode.id),
                "Mixed",
                2,
                &layout_mixed.serialize().unwrap(),
            )
            .unwrap()
            .id;

            // Unpinned project siblings: tab_b (pos 0), tab_files_unpinned (pos 1), tab_c (pos 2).
            let layout_b = PaneLayout::single(Some("sb"), &["sb".into()]);
            let tab_b = repo::node::create_tab(
                &conn,
                Some(&pnode.id),
                "B",
                0,
                &layout_b.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let layout_files_unpinned = PaneLayout::single_app(PaneApp::Files(FilesPaneState {
                root: files_only_root.clone(),
                tree_filter: None,
                navigator: FilesPaneNavigator::Files,
            }));
            let tab_files_unpinned = repo::node::create_tab(
                &conn,
                Some(&pnode.id),
                "",
                1,
                &layout_files_unpinned.serialize().unwrap(),
            )
            .unwrap()
            .id;

            let layout_c = PaneLayout::single(Some("sc"), &["sc".into()]);
            let tab_c = repo::node::create_tab(
                &conn,
                Some(&pnode.id),
                "C",
                2,
                &layout_c.serialize().unwrap(),
            )
            .unwrap()
            .id;

            // Pin A (0), hidden Files-only (1), Mixed (2).
            repo::node::set_pinned(&conn, &tab_a, true).unwrap();
            repo::node::set_pinned(&conn, &tab_files, true).unwrap();
            repo::node::set_pinned(&conn, &tab_mixed, true).unwrap();

            (
                project.id,
                pnode.id,
                tab_a,
                tab_files,
                tab_mixed,
                tab_b,
                tab_files_unpinned,
                tab_c,
            )
        };

        let daemon = DaemonCore::new(std::sync::Arc::downgrade(&core));

        // 1. Overview omits Files-only tabs & their sidebar nodes, collapses Files out of mixed tab
        //    with `has_local_files: true`, and never leaks local roots.
        let ov = daemon.overview().unwrap();
        let tab_ids: Vec<&str> = ov.tabs.iter().map(|t| t.id.as_str()).collect();
        assert!(!tab_ids.contains(&tab_files.as_str()));
        assert!(!tab_ids.contains(&tab_files_unpinned.as_str()));
        assert!(tab_ids.contains(&tab_a.as_str()));
        assert!(tab_ids.contains(&tab_mixed.as_str()));
        assert!(tab_ids.contains(&tab_b.as_str()));
        assert!(tab_ids.contains(&tab_c.as_str()));
        if let Some(sidebar) = &ov.sidebar {
            assert!(!sidebar
                .iter()
                .any(|n| n.id == tab_files || n.id == tab_files_unpinned));
        }
        let proj_mixed = ov.tabs.iter().find(|t| t.id == tab_mixed).unwrap();
        assert!(proj_mixed.has_local_files);
        assert!(matches!(
            &proj_mixed.panes,
            Pane::Split { a, b, .. }
                if matches!(a.as_ref(), Pane::Leaf { session: Some(s) } if s == "s1")
                && matches!(b.as_ref(), Pane::Leaf { session: Some(s) } if s == "s2")
        ));
        assert!(
            !ov.tabs
                .iter()
                .find(|t| t.id == tab_a)
                .unwrap()
                .has_local_files
        );

        // 2. Older/stale client layout replace or tab delete on mixed/files tab is rejected
        //    without mutating the host layout.
        let err_layout = daemon
            .action(ActionRequest::Layout {
                id: 1,
                target: ActionTarget {
                    kind: ActionKind::Tab,
                    id: tab_mixed.clone(),
                },
                project: Some(project_id.clone()),
                name: "Mixed".into(),
                panes: ActionPane::Leaf {
                    id: "p1".into(),
                    session: Some("s1".into()),
                },
                shells: Vec::new(),
            })
            .unwrap_err();
        assert_eq!(err_layout.0, ErrorCode::Failed);

        let err_delete = daemon
            .action(ActionRequest::Archive {
                id: 2,
                target: ActionTarget {
                    kind: ActionKind::Tab,
                    id: tab_mixed.clone(),
                },
                with_missions: false,
            })
            .unwrap_err();
        assert_eq!(err_delete.0, ErrorCode::Failed);

        // 3. Closing shell s2 in the mixed tab collapses only s2 on the host while keeping s1 + Files;
        //    a stale follow-up layout write from an older client is rejected without undoing the close.
        daemon
            .action(ActionRequest::Close {
                id: 3,
                session: "s2".into(),
            })
            .unwrap();
        let stale_after_close = daemon
            .action(ActionRequest::Layout {
                id: 4,
                target: ActionTarget {
                    kind: ActionKind::Tab,
                    id: tab_mixed.clone(),
                },
                project: Some(project_id.clone()),
                name: "Mixed".into(),
                panes: ActionPane::Leaf {
                    id: "p1".into(),
                    session: Some("s1".into()),
                },
                shells: Vec::new(),
            })
            .unwrap_err();
        assert_eq!(stale_after_close.0, ErrorCode::Failed);
        {
            let conn = core.db.get().unwrap();
            assert!(repo::session::get_row(&conn, "s2").unwrap().is_none());
            let row = repo::node::get(&conn, &tab_mixed).unwrap().unwrap();
            let parsed = PaneLayout::from_node_row(&row).unwrap();
            assert_eq!(parsed.session_ids(), ["s1"]);
            assert!(parsed.has_app_panes());
        }

        // 4. Companion `Move` merges hidden `tab_files_unpinned` back into its relative position
        //    and still rejects missing/duplicate visible IDs.
        let bad_move = daemon.action(ActionRequest::Move {
            id: 5,
            target: ActionTarget {
                kind: ActionKind::Tab,
                id: tab_b.clone(),
            },
            project: Some(project_id.clone()),
            order: vec![ActionTarget {
                kind: ActionKind::Tab,
                id: tab_b.clone(),
            }],
        });
        assert!(bad_move.is_err(), "missing visible sibling tab_c must fail");

        daemon
            .action(ActionRequest::Move {
                id: 6,
                target: ActionTarget {
                    kind: ActionKind::Tab,
                    id: tab_c.clone(),
                },
                project: Some(project_id.clone()),
                order: vec![
                    ActionTarget {
                        kind: ActionKind::Tab,
                        id: tab_c.clone(),
                    },
                    ActionTarget {
                        kind: ActionKind::Tab,
                        id: tab_b.clone(),
                    },
                ],
            })
            .unwrap();
        {
            let conn = core.db.get().unwrap();
            let mut unpinned_children: Vec<_> = repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .filter(|n| {
                    n.parent_id.as_deref() == Some(project_node_id.as_str())
                        && n.pinned_position.is_none()
                })
                .collect();
            unpinned_children.sort_by_key(|n| n.position);
            let ordered: Vec<&str> = unpinned_children.iter().map(|n| n.id.as_str()).collect();
            assert_eq!(ordered, vec![&tab_c, &tab_files_unpinned, &tab_b]);
        }

        // 5. Companion `ReorderPinned` rejects missing visible pins and merges hidden pinned
        //    `tab_files` back at index 1.
        let bad_pin_order = daemon.action(ActionRequest::ReorderPinned {
            id: 7,
            order: vec![ActionTarget {
                kind: ActionKind::Tab,
                id: tab_mixed.clone(),
            }],
        });
        assert!(
            bad_pin_order.is_err(),
            "missing visible pinned tab_a must fail"
        );

        daemon
            .action(ActionRequest::ReorderPinned {
                id: 8,
                order: vec![
                    ActionTarget {
                        kind: ActionKind::Tab,
                        id: tab_mixed.clone(),
                    },
                    ActionTarget {
                        kind: ActionKind::Tab,
                        id: tab_a.clone(),
                    },
                ],
            })
            .unwrap();
        {
            let conn = core.db.get().unwrap();
            let mut pinned: Vec<_> = repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .filter(|n| n.pinned_position.is_some())
                .collect();
            pinned.sort_by_key(|n| n.pinned_position.unwrap());
            let ids: Vec<&str> = pinned.iter().map(|n| n.id.as_str()).collect();
            assert_eq!(ids, vec![&tab_mixed, &tab_files, &tab_a]);
        }

        // 6. Companion `DeleteProject { keep_members: false }` archives visible sessions,
        //    deletes session-only tabs, and preserves BOTH hidden Files-only tabs and the surviving
        //    Files pane from mixed tab in Recents (`parent_id: None`) with pin state & roots intact!
        daemon
            .action(ActionRequest::DeleteProject {
                id: 9,
                project: project_id.clone(),
                force: true,
                keep_members: false,
            })
            .unwrap();
        {
            let conn = core.db.get().unwrap();
            assert!(repo::node::get(&conn, &tab_a).unwrap().is_none());
            assert!(repo::node::get(&conn, &tab_b).unwrap().is_none());
            assert!(repo::node::get(&conn, &tab_c).unwrap().is_none());

            let kept_only = repo::node::get(&conn, &tab_files).unwrap().unwrap();
            assert_eq!(kept_only.parent_id, None);
            assert!(kept_only.pinned_position.is_some());
            let parsed_only = PaneLayout::from_node_row(&kept_only).unwrap();
            assert!(parsed_only.is_app_only());
            assert_eq!(
                parsed_only
                    .focused_leaf()
                    .and_then(|l| l.files_app())
                    .map(|f| &f.root),
                Some(&files_only_root)
            );

            let kept_unpinned = repo::node::get(&conn, &tab_files_unpinned)
                .unwrap()
                .unwrap();
            assert_eq!(kept_unpinned.parent_id, None);
            assert!(kept_unpinned.pinned_position.is_none());

            let kept_mixed = repo::node::get(&conn, &tab_mixed).unwrap().unwrap();
            assert_eq!(kept_mixed.parent_id, None);
            assert!(kept_mixed.pinned_position.is_some());
            let parsed_mixed = PaneLayout::from_node_row(&kept_mixed).unwrap();
            assert!(parsed_mixed.is_app_only());
            assert_eq!(
                parsed_mixed
                    .focused_leaf()
                    .and_then(|l| l.files_app())
                    .map(|f| &f.root),
                Some(&files_mixed_root)
            );
        }

        // 7. Companion `Move` in Recents (`project: None`) merges omitted Files-only Recents
        //    tabs (`kept_unpinned` at its relative index) and still rejects missing visible IDs.
        let (rec_vis_1, rec_vis_2) = {
            let conn = core.db.get().unwrap();
            for sid in ["sr1", "sr2"] {
                let mut row = repo::session::SessionRowDb::new_running(sid.into());
                row.status = crate::model::SessionStatus::Stopped;
                row.agent_runtime = Some("shell".into());
                row.agent_command = Some("zsh".into());
                repo::session::insert(&conn, &row).unwrap();
            }
            let r1 = repo::node::create_tab(
                &conn,
                None,
                "Recent 1",
                0,
                &PaneLayout::single(Some("sr1"), &["sr1".into()])
                    .serialize()
                    .unwrap(),
            )
            .unwrap();
            let r2 = repo::node::create_tab(
                &conn,
                None,
                "Recent 2",
                2,
                &PaneLayout::single(Some("sr2"), &["sr2".into()])
                    .serialize()
                    .unwrap(),
            )
            .unwrap();
            // Arrange unpinned Recents as [r1 (0), tab_files_unpinned (1), r2 (2)].
            conn.execute(
                "UPDATE nodes SET position = 1 WHERE id = ?1",
                [&tab_files_unpinned],
            )
            .unwrap();
            (r1.id, r2.id)
        };
        let bad_recents_move = daemon.action(ActionRequest::Move {
            id: 10,
            target: ActionTarget {
                kind: ActionKind::Tab,
                id: rec_vis_1.clone(),
            },
            project: None,
            order: vec![ActionTarget {
                kind: ActionKind::Tab,
                id: rec_vis_1.clone(),
            }],
        });
        assert!(
            bad_recents_move.is_err(),
            "missing visible Recents sibling must fail"
        );
        daemon
            .action(ActionRequest::Move {
                id: 11,
                target: ActionTarget {
                    kind: ActionKind::Tab,
                    id: rec_vis_2.clone(),
                },
                project: None,
                order: vec![
                    ActionTarget {
                        kind: ActionKind::Tab,
                        id: rec_vis_2.clone(),
                    },
                    ActionTarget {
                        kind: ActionKind::Tab,
                        id: rec_vis_1.clone(),
                    },
                ],
            })
            .unwrap();
        {
            let conn = core.db.get().unwrap();
            let mut recents_unpinned: Vec<_> = repo::node::list(&conn)
                .unwrap()
                .into_iter()
                .filter(|n| {
                    n.parent_id.is_none()
                        && n.pinned_position.is_none()
                        && n.node_type == runner_core::protocol::node::NodeType::Tab
                })
                .collect();
            recents_unpinned.sort_by_key(|n| n.position);
            let ordered: Vec<&str> = recents_unpinned.iter().map(|n| n.id.as_str()).collect();
            assert_eq!(ordered, vec![&rec_vis_2, &tab_files_unpinned, &rec_vis_1]);
        }
    }
}
