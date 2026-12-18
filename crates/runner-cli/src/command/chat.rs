use super::*;

pub(super) async fn run_chat(
    client: &impl Caller,
    command: &ChatCommand,
) -> Result<ToolResponse, CliError> {
    let ChatCommand::Start {
        role,
        runtime,
        model,
        effort,
        speed,
        project,
        cwd,
        worktree,
        base,
        target,
    } = command;
    let role_id = match role {
        Some(role) => Some(resolve_role(client, role).await?.id),
        None => None,
    };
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
    let mut args = json!({
        "role_id": role_id,
        "runtime": runtime,
        "model": model,
        "effort": effort,
        "project_id": project_id,
        "cwd": cwd,
    });
    if let Some(branch) = worktree {
        args["worktree"] = json!({
            "branch": branch,
            "base": base,
        });
    }
    insert_speed(&mut args, "speed", *speed);
    insert_target(&mut args, *target)?;
    call(client, "session_start_direct", args).await
}
