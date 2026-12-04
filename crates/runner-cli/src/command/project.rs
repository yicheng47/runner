use super::*;

pub(super) async fn run_project(
    client: &impl Caller,
    command: &ProjectCommand,
) -> Result<ToolResponse, CliError> {
    match command {
        ProjectCommand::List => call(client, "project_list", json!({})).await,
        ProjectCommand::Show { project } => {
            let project = resolve_named(client, "project", "project_list", project).await?;
            call(client, "project_get", json!({"id": project.id})).await
        }
        ProjectCommand::Create { name, path } => {
            let cwd = path.as_deref().map(absolute_path).transpose()?;
            call(client, "project_create", json!({"name": name, "cwd": cwd})).await
        }
        ProjectCommand::Update {
            project,
            name,
            path,
            clear_path,
        } => {
            if name.is_none() && path.is_none() && !clear_path {
                return Err(CliError::usage(
                    "specify at least one of --name, --path, or --clear-path",
                ));
            }
            let project = resolve_named(client, "project", "project_list", project).await?;
            let cwd = if *clear_path {
                runner_core::protocol::project::ProjectCwdUpdate::Clear
            } else if let Some(path) = path.as_deref() {
                runner_core::protocol::project::ProjectCwdUpdate::Set(absolute_path(path)?)
            } else {
                runner_core::protocol::project::ProjectCwdUpdate::Keep
            };
            call(
                client,
                "project_update",
                json!({"id": project.id, "name": name, "cwd": cwd}),
            )
            .await
        }
        ProjectCommand::Rename { project, name } => {
            let project = resolve_named(client, "project", "project_list", project).await?;
            call(
                client,
                "project_rename",
                json!({"id": project.id, "name": name}),
            )
            .await
        }
        ProjectCommand::Delete {
            project,
            keep_members,
            force,
        } => {
            let project = resolve_named(client, "project", "project_list", project).await?;
            let mut response = if *keep_members {
                call(
                    client,
                    "project_delete_keep_members",
                    json!({"id": project.id}),
                )
                .await?
            } else {
                call(
                    client,
                    "project_delete",
                    json!({"id": project.id, "force": force}),
                )
                .await?
            };
            response
                .value
                .as_object_mut()
                .unwrap()
                .insert("id".into(), json!(project.id));
            Ok(response)
        }
    }
}
