use super::*;
use std::path::PathBuf;

#[derive(Debug)]
pub(super) struct CliError {
    pub(super) code: i32,
    pub(super) message: String,
}

impl CliError {
    pub(super) fn usage(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }

    pub(super) fn from_session_op(error: runner_core::protocol::SessionOpError) -> Self {
        match error {
            runner_core::protocol::SessionOpError::Usage(message) => Self::usage(message),
            runner_core::protocol::SessionOpError::Refused(message)
            | runner_core::protocol::SessionOpError::Unknown(message) => Self { code: 1, message },
        }
    }

    pub(super) fn from_session_write_op(error: runner_core::protocol::SessionOpError) -> Self {
        match error {
            runner_core::protocol::SessionOpError::Usage(message) => Self::usage(message),
            runner_core::protocol::SessionOpError::Refused(message) => Self {
                code: 1,
                message: format!("refused  {message}"),
            },
            runner_core::protocol::SessionOpError::Unknown(message) => Self {
                code: 1,
                message: format!("unknown  {message}"),
            },
        }
    }
}

impl From<ClientError> for CliError {
    fn from(error: ClientError) -> Self {
        let code = match error {
            ClientError::NotRunning => 3,
            ClientError::Blocked => 5,
            ClientError::Refused(_) | ClientError::Protocol(_) => 1,
        };
        Self {
            code,
            message: error.to_string(),
        }
    }
}

impl From<RemoteRequestError> for CliError {
    fn from(error: RemoteRequestError) -> Self {
        match error {
            RemoteRequestError::BeforeSubmission(error) | RemoteRequestError::NoReply(error) => {
                error.into()
            }
            RemoteRequestError::Daemon(error) => ClientError::Refused(error.message).into(),
        }
    }
}

pub(super) trait Caller {
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        Box::new(ClosedSubscription)
    }
    async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, CliError>;
    async fn session_list_scoped_v2(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _filter: runner_core::protocol::SessionListFilter,
    ) -> Result<Vec<runner_core::protocol::ScopedSessionEntry>, CliError> {
        Err(CliError {
            code: 1,
            message: "session_list_scoped_v2 is not implemented for this caller".into(),
        })
    }
    async fn session_start_scoped(
        &self,
        _args: runner_core::protocol::ScopedSessionStartArgs,
    ) -> Result<runner_core::protocol::ScopedSessionStartOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_start_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_show_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: Option<&str>,
    ) -> Result<runner_core::protocol::ScopedSessionShow, CliError> {
        Err(CliError {
            code: 1,
            message: "session_show_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_stop_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
    ) -> Result<runner_core::protocol::ScopedSessionIdOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_stop_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_resume_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
    ) -> Result<runner_core::protocol::SpawnedSession, CliError> {
        Err(CliError {
            code: 1,
            message: "session_resume_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_restart_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
    ) -> Result<runner_core::protocol::SpawnedSession, CliError> {
        Err(CliError {
            code: 1,
            message: "session_restart_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_archive_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
        _with_missions: bool,
    ) -> Result<runner_core::protocol::ScopedSessionArchiveOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_archive_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_unarchive_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
    ) -> Result<runner_core::protocol::ScopedSessionIdOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_unarchive_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_rename_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
        _title: String,
    ) -> Result<runner_core::protocol::ScopedSessionRenameOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_rename_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_pin_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
        _pinned: bool,
    ) -> Result<runner_core::protocol::ScopedSessionPinOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_pin_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_fork_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
        _title: Option<String>,
    ) -> Result<runner_core::protocol::ScopedSessionForkOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_fork_scoped is not implemented for this caller".into(),
        })
    }
    async fn mission_link_scoped(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _mission_id: String,
        _chat_ref: Option<String>,
        _no_report: bool,
    ) -> Result<runner_core::protocol::Mission, CliError> {
        Err(CliError {
            code: 1,
            message: "mission_link_scoped is not implemented for this caller".into(),
        })
    }
    async fn session_resolve_live(
        &self,
        _caller: runner_core::protocol::SessionCaller,
        _reference: &str,
    ) -> Result<runner_core::protocol::SessionTarget, CliError> {
        Err(CliError {
            code: 1,
            message: "session_resolve_live is not implemented for this caller".into(),
        })
    }
    async fn session_capture(
        &self,
        _args: runner_core::protocol::SessionCaptureArgs,
    ) -> Result<runner_core::protocol::SessionCaptureOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "session_capture is not implemented for this caller".into(),
        })
    }
    async fn session_send(
        &self,
        _args: runner_core::protocol::SessionSendArgs,
    ) -> Result<runner_core::protocol::SessionWriteOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "refused  session_send is not implemented for this caller".into(),
        })
    }
    async fn session_send_key(
        &self,
        _args: runner_core::protocol::SessionSendKeyArgs,
    ) -> Result<runner_core::protocol::SessionWriteOutput, CliError> {
        Err(CliError {
            code: 1,
            message: "refused  session_send_key is not implemented for this caller".into(),
        })
    }
    async fn remote_status(&self) -> Result<runner_core::remote::RemoteStatus, CliError> {
        Err(CliError {
            code: 1,
            message: "remote_status is not implemented for this caller".into(),
        })
    }
    async fn remote_trust(&self) -> Result<runner_core::remote::RemoteTrust, CliError> {
        Err(CliError {
            code: 1,
            message: "remote_trust is not implemented for this caller".into(),
        })
    }
    async fn remote_computers(&self) -> Result<Vec<runner_core::remote::Computer>, CliError> {
        Err(CliError {
            code: 1,
            message: "remote_computers is not implemented for this caller".into(),
        })
    }
    async fn remote_overview(
        &self,
        _computer: &str,
    ) -> Result<runner_core::companion::Overview, CliError> {
        Err(CliError {
            code: 1,
            message: "remote_overview is not implemented for this caller".into(),
        })
    }
    async fn remote_request(
        &self,
        _computer: &str,
        _request: runner_core::companion::ClientMessage,
    ) -> Result<runner_core::remote::RemoteResult, RemoteRequestError> {
        Err(RemoteRequestError::BeforeSubmission(ClientError::Protocol(
            "remote_request is not implemented for this caller".into(),
        )))
    }
    async fn runtime_catalog(
        &self,
    ) -> Result<Vec<runner_core::protocol::RuntimeCatalogEntry>, CliError> {
        Err(CliError {
            code: 1,
            message: "runtime_catalog is not implemented for this caller".into(),
        })
    }
}

pub(super) struct ClosedSubscription;
impl EventSubscription for ClosedSubscription {
    fn recv(
        &mut self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ClientEvent, EventError>> + Send + '_>,
    > {
        Box::pin(async { Err(EventError::Closed) })
    }
}

impl Caller for SocketClient {
    fn subscribe(&self) -> Box<dyn EventSubscription> {
        SocketClient::subscribe(self)
    }
    async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, CliError> {
        SocketClient::call(self, name, arguments)
            .await
            .map_err(Into::into)
    }
    async fn session_list_scoped_v2(
        &self,
        caller: runner_core::protocol::SessionCaller,
        filter: runner_core::protocol::SessionListFilter,
    ) -> Result<Vec<runner_core::protocol::ScopedSessionEntry>, CliError> {
        SocketClient::session_list_scoped_v2(self, caller, filter)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_start_scoped(
        &self,
        args: runner_core::protocol::ScopedSessionStartArgs,
    ) -> Result<runner_core::protocol::ScopedSessionStartOutput, CliError> {
        SocketClient::session_start_scoped(self, args)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_show_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: Option<&str>,
    ) -> Result<runner_core::protocol::ScopedSessionShow, CliError> {
        SocketClient::session_show_scoped(self, caller, reference.map(str::to_owned))
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_stop_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::ScopedSessionIdOutput, CliError> {
        SocketClient::session_stop_scoped(self, caller, reference.to_owned())
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_resume_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::SpawnedSession, CliError> {
        SocketClient::session_resume_scoped(self, caller, reference.to_owned())
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_restart_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::SpawnedSession, CliError> {
        SocketClient::session_restart_scoped(self, caller, reference.to_owned())
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_archive_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        with_missions: bool,
    ) -> Result<runner_core::protocol::ScopedSessionArchiveOutput, CliError> {
        SocketClient::session_archive_scoped(self, caller, reference.to_owned(), with_missions)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_unarchive_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::ScopedSessionIdOutput, CliError> {
        SocketClient::session_unarchive_scoped(self, caller, reference.to_owned())
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_rename_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        title: String,
    ) -> Result<runner_core::protocol::ScopedSessionRenameOutput, CliError> {
        SocketClient::session_rename_scoped(self, caller, reference.to_owned(), title)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_pin_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        pinned: bool,
    ) -> Result<runner_core::protocol::ScopedSessionPinOutput, CliError> {
        SocketClient::session_pin_scoped(self, caller, reference.to_owned(), pinned)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_fork_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
        title: Option<String>,
    ) -> Result<runner_core::protocol::ScopedSessionForkOutput, CliError> {
        SocketClient::session_fork_scoped(self, caller, reference.to_owned(), title)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn mission_link_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        mission_id: String,
        chat_ref: Option<String>,
        no_report: bool,
    ) -> Result<runner_core::protocol::Mission, CliError> {
        SocketClient::mission_link_scoped(self, caller, mission_id, chat_ref, no_report)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_resolve_live(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: &str,
    ) -> Result<runner_core::protocol::SessionTarget, CliError> {
        SocketClient::session_resolve_live(self, caller, reference.to_owned())
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_capture(
        &self,
        args: runner_core::protocol::SessionCaptureArgs,
    ) -> Result<runner_core::protocol::SessionCaptureOutput, CliError> {
        SocketClient::session_capture(self, args)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_op)
    }
    async fn session_send(
        &self,
        args: runner_core::protocol::SessionSendArgs,
    ) -> Result<runner_core::protocol::SessionWriteOutput, CliError> {
        SocketClient::session_send(self, args)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_write_op)
    }
    async fn session_send_key(
        &self,
        args: runner_core::protocol::SessionSendKeyArgs,
    ) -> Result<runner_core::protocol::SessionWriteOutput, CliError> {
        SocketClient::session_send_key(self, args)
            .await
            .map_err(CliError::from)?
            .map_err(CliError::from_session_write_op)
    }
    async fn remote_status(&self) -> Result<runner_core::remote::RemoteStatus, CliError> {
        SocketClient::remote_status(self)
            .await
            .map_err(CliError::from)
    }
    async fn remote_trust(&self) -> Result<runner_core::remote::RemoteTrust, CliError> {
        SocketClient::remote_trust(self)
            .await
            .map_err(CliError::from)
    }
    async fn remote_computers(&self) -> Result<Vec<runner_core::remote::Computer>, CliError> {
        SocketClient::remote_computers(self)
            .await
            .map_err(CliError::from)
    }
    async fn remote_overview(
        &self,
        computer: &str,
    ) -> Result<runner_core::companion::Overview, CliError> {
        SocketClient::remote_overview(self, computer.to_owned())
            .await
            .map_err(CliError::from)
    }
    async fn remote_request(
        &self,
        computer: &str,
        request: runner_core::companion::ClientMessage,
    ) -> Result<runner_core::remote::RemoteResult, RemoteRequestError> {
        SocketClient::remote_request(self, computer.to_owned(), request).await
    }
    async fn runtime_catalog(
        &self,
    ) -> Result<Vec<runner_core::protocol::RuntimeCatalogEntry>, CliError> {
        SocketClient::runtime_catalog(self)
            .await
            .map_err(CliError::from)
    }
}

pub(super) fn output_view(command: &Command) -> output::View {
    use output::View;

    match command {
        Command::Remote { .. } | Command::Daemon { .. } | Command::Hook { .. } => View::Generic,
        Command::Status => View::Status,
        Command::Node { command } => match command.as_ref().unwrap_or(&NodeCommand::List) {
            NodeCommand::List => View::NodeList,
            NodeCommand::Show { .. } => View::NodeShow,
        },
        Command::Project { command } => match command {
            ProjectCommand::List => View::ProjectList,
            ProjectCommand::Show { .. }
            | ProjectCommand::Create { .. }
            | ProjectCommand::Update { .. }
            | ProjectCommand::Rename { .. } => View::Project,
            ProjectCommand::Delete { .. } => View::Confirmation("Deleted project"),
        },
        Command::Worktree { command } => match command {
            WorktreeCommand::Create { .. } => View::WorktreeCreate,
            WorktreeCommand::List { .. } => View::WorktreeList,
            WorktreeCommand::Remove { .. } => View::WorktreeRemove,
        },
        Command::Role { command } => match command {
            RoleCommand::List => View::RoleList,
            RoleCommand::Show { .. } | RoleCommand::Create { .. } | RoleCommand::Update { .. } => {
                View::Role
            }
            RoleCommand::Delete { .. } => View::Confirmation("Deleted role"),
            RoleCommand::Export { output, .. } => View::TemplateExport {
                to_file: output.is_some(),
            },
            RoleCommand::Import { dry_run: true, .. } => View::TemplateImportDryRun,
            RoleCommand::Import { dry_run: false, .. } => View::RoleImport,
        },
        Command::Crew { command } => match command {
            CrewCommand::List => View::CrewList,
            CrewCommand::Show { .. } => View::CrewShow,
            CrewCommand::Create { .. } | CrewCommand::Update { .. } => View::Crew,
            CrewCommand::Delete { .. } => View::Confirmation("Deleted crew"),
            CrewCommand::Add { .. }
            | CrewCommand::Set { .. }
            | CrewCommand::Remove { .. }
            | CrewCommand::Order { .. } => View::Confirmation("Updated crew slots"),
            CrewCommand::Export { output, .. } => View::TemplateExport {
                to_file: output.is_some(),
            },
            CrewCommand::Import { dry_run: true, .. } => View::TemplateImportDryRun,
            CrewCommand::Import { dry_run: false, .. } => View::CrewImport,
        },
        Command::Mission { command } => match command {
            MissionCommand::List { .. } => View::MissionList,
            MissionCommand::Show { .. } | MissionCommand::Wait { .. } => View::MissionShow,
            MissionCommand::Feed { all: true, .. } => View::AllMissionFeed,
            MissionCommand::Feed { .. } => View::MissionFeed,
            MissionCommand::Resume { .. } => View::Mission,
            MissionCommand::AddRole { .. } => View::RoleChange("Added role"),
            MissionCommand::RemoveRole { .. } => View::RoleChange("Removed role"),
            MissionCommand::DismissQuestion { .. } => View::Confirmation("Dismissed question"),
            MissionCommand::ReopenQuestion { .. } => View::Confirmation("Reopened question"),
            MissionCommand::Answer { .. } => View::Confirmation("Answered question"),
            MissionCommand::Link { .. } | MissionCommand::Unlink { .. } => View::MissionLink,
            MissionCommand::Start { .. }
            | MissionCommand::Stop { .. }
            | MissionCommand::Archive { .. }
            | MissionCommand::Unarchive { .. }
            | MissionCommand::Rename { .. }
            | MissionCommand::Pin { .. }
            | MissionCommand::Unpin { .. }
            | MissionCommand::Move { .. } => View::Mission,
        },
        Command::Session { command } => match command {
            SessionCommand::Start { .. } => View::Confirmation("Started session"),
            SessionCommand::List { .. } => View::SessionList,
            SessionCommand::Capture { .. } => View::SessionCapture,
            SessionCommand::Send { .. } | SessionCommand::SendKey { .. } => View::SessionWrite,
            SessionCommand::Show { .. } => View::SessionShow,
            SessionCommand::Stop { .. } => View::Confirmation("Stopped session"),
            SessionCommand::Resume { .. } => View::Confirmation("Resumed session"),
            SessionCommand::Restart { .. } => View::Confirmation("Restarted session"),
            SessionCommand::Archive { .. } => View::SessionArchive,
            SessionCommand::Unarchive { .. } => View::Confirmation("Unarchived session"),
            SessionCommand::Rename { .. } => View::Confirmation("Renamed session"),
            SessionCommand::Pin { .. } => View::Confirmation("Pinned session"),
            SessionCommand::Unpin { .. } => View::Confirmation("Unpinned session"),
            SessionCommand::Fork { .. } => View::Confirmation("Forked session"),
        },
        Command::Msg { .. } => View::Confirmation("Posted message"),
        Command::Ask(args) if args.withdraw.is_some() => View::Confirmation("Withdrew question"),
        Command::Ask(_) => View::Confirmation("Posted question"),
        Command::Call { .. } => View::Generic,
        Command::Help { .. } => unreachable!(),
    }
}

pub(super) fn postprocess_response(cli: &Cli, response: ToolResponse) -> ToolResponse {
    let Command::Mission {
        command:
            MissionCommand::Feed {
                watch: false,
                types,
                from,
                all,
                ..
            },
    } = &cli.command
    else {
        return response;
    };
    if response.value.get("node").is_some() {
        return response;
    }
    let filter = FeedFilter::new(types.as_deref(), from.as_deref(), *all)
        .expect("feed filters were validated before connecting");
    if cli.json && !filter.is_explicit() {
        response
    } else {
        filter_feed_response(&response, &filter)
    }
}

pub(super) fn mission_signal_args(
    mission_id: &str,
    signal_type: SignalKind,
    payload: Value,
    from: Option<&str>,
) -> Value {
    let mut args = json!({
        "mission_id": mission_id,
        "signal_type": signal_type.as_str(),
        "payload": payload,
    });
    insert_string(&mut args, "from", from);
    args
}

pub(super) async fn resolve_scoped_mission(
    client: &impl Caller,
    target: Option<&str>,
    context: &BusContext,
) -> Result<String, CliError> {
    match target {
        Some(target) => resolve_mission(client, target).await,
        None => match context {
            BusContext::Mission(mission) => Ok(mission.mission_id.clone()),
            BusContext::OffBus => Err(CliError::usage(
                "runner: --mission is required outside a mission",
            )),
            BusContext::Partial { .. } => unreachable!(),
        },
    }
}

pub(super) async fn resolve_mission_arg(
    client: &impl Caller,
    target: Option<&str>,
    context: &BusContext,
) -> Result<String, CliError> {
    match target {
        Some(target) => resolve_mission(client, target).await,
        None => match context {
            BusContext::Mission(mission) => Ok(mission.mission_id.clone()),
            BusContext::OffBus => Err(CliError::usage("mission reference is required")),
            BusContext::Partial { .. } => unreachable!(),
        },
    }
}

pub(super) async fn resolve_mission(
    client: &impl Caller,
    target: &str,
) -> Result<String, CliError> {
    match resolve_prefix(client, "mission", "mission_list", target).await {
        Ok(id) => Ok(id),
        Err(error) if target.len() == 26 && error.code == 2 => {
            match call(client, "mission_get", json!({"id": target})).await {
                Ok(_) => Ok(target.to_owned()),
                Err(fallback) if fallback.code == 1 => Err(error),
                Err(fallback) => Err(fallback),
            }
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug, Clone)]
pub(super) struct Resolved {
    pub(super) id: String,
    pub(super) name: String,
}

#[derive(Debug, Clone)]
pub(super) struct ResolvedProject {
    pub(super) id: String,
    pub(super) cwd: Option<String>,
}

pub(super) async fn resolve_project(
    client: &impl Caller,
    target: &str,
) -> Result<ResolvedProject, CliError> {
    let rows = list(client, "project_list", json!({})).await?;
    let resolved = resolve_named_rows(&rows, "project", target)?;
    let cwd = rows
        .iter()
        .find(|row| field(row, "id") == Some(resolved.id.as_str()))
        .and_then(|row| field(row, "cwd"))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned);
    Ok(ResolvedProject {
        id: resolved.id,
        cwd,
    })
}

pub(super) async fn resolve_named(
    client: &impl Caller,
    kind: &str,
    tool: &str,
    target: &str,
) -> Result<Resolved, CliError> {
    let rows = list(client, tool, json!({})).await?;
    resolve_named_rows(&rows, kind, target)
}

pub(super) fn resolve_named_rows(
    rows: &[Value],
    kind: &str,
    target: &str,
) -> Result<Resolved, CliError> {
    if let Some(row) = rows.iter().find(|row| field(row, "id") == Some(target)) {
        return Ok(Resolved {
            id: target.to_owned(),
            name: field(row, "name").unwrap_or(target).to_owned(),
        });
    }
    let matches = rows
        .iter()
        .filter(|row| field(row, "name") == Some(target))
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [row] => Ok(Resolved {
            id: field(row, "id").unwrap().to_owned(),
            name: target.to_owned(),
        }),
        [] => Err(CliError::usage(format!("{kind} not found: {target}"))),
        rows => Err(CliError::usage(format!(
            "ambiguous {kind} name {target:?}: {}",
            rows.iter()
                .filter_map(|row| field(row, "id"))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

pub(super) async fn resolve_role(client: &impl Caller, handle: &str) -> Result<Resolved, CliError> {
    let rows = list(client, "role_list", json!({})).await?;
    resolve_role_rows(&rows, handle)
}

pub(super) fn resolve_role_rows(rows: &[Value], handle: &str) -> Result<Resolved, CliError> {
    let handle = handle.strip_prefix('@').unwrap_or(handle);
    let row = rows
        .iter()
        .find(|row| field(row, "handle") == Some(handle))
        .ok_or_else(|| CliError::usage(format!("role handle not found: @{handle}")))?;
    Ok(Resolved {
        id: field(row, "id").unwrap().to_owned(),
        name: handle.to_owned(),
    })
}

pub(super) async fn resolve_slot(
    client: &impl Caller,
    crew_id: &str,
    handle: &str,
) -> Result<Resolved, CliError> {
    let rows = list(client, "slot_list", json!({"crew_id": crew_id})).await?;
    let row = rows
        .iter()
        .find(|row| field(row, "slot_handle") == Some(handle))
        .ok_or_else(|| CliError::usage(format!("crew slot handle not found: {handle}")))?;
    Ok(Resolved {
        id: field(row, "id").unwrap().to_owned(),
        name: handle.to_owned(),
    })
}

pub(super) async fn resolve_prefix(
    client: &impl Caller,
    kind: &str,
    tool: &str,
    target: &str,
) -> Result<String, CliError> {
    let rows = list(client, tool, json!({})).await?;
    resolve_prefix_rows(&rows, kind, target)
}

pub(super) fn resolve_prefix_rows(
    rows: &[Value],
    kind: &str,
    target: &str,
) -> Result<String, CliError> {
    if target.trim().is_empty() {
        return Err(CliError::usage(format!(
            "{kind} reference must not be empty"
        )));
    }
    if rows.iter().any(|row| reference_id(row) == Some(target)) {
        return Ok(target.to_owned());
    }
    let matches = rows
        .iter()
        .filter_map(reference_id)
        .filter(|id| id.starts_with(target))
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [id] => Ok((*id).to_owned()),
        [] => Err(CliError::usage(format!("{kind} not found: {target}"))),
        ids => Err(CliError::usage(format!(
            "ambiguous {kind} id prefix {target:?}: {}",
            ids.join(", ")
        ))),
    }
}

pub(super) fn reference_id(value: &Value) -> Option<&str> {
    field(value, "id").or_else(|| field(value, "session_id"))
}

pub(super) async fn list(
    client: &impl Caller,
    tool: &str,
    args: Value,
) -> Result<Vec<Value>, CliError> {
    let response = call(client, tool, args).await?;
    response.value.as_array().cloned().ok_or_else(|| CliError {
        code: 1,
        message: format!("{tool} returned a non-list result"),
    })
}

pub(super) async fn call(
    client: &impl Caller,
    tool: &str,
    args: Value,
) -> Result<ToolResponse, CliError> {
    client.call(tool, args).await
}

pub(super) fn runtime_command(runtime: &str) -> Result<&'static str, CliError> {
    runner_core::Runtime::parse(runtime).and_then(runner_core::Runtime::command).ok_or_else(|| CliError::usage(format!(
        "unknown role runtime {runtime:?}; expected codex, claude-code, antigravity, pi, copilot, trae, cursor, or grok"
    )))
}

pub(super) fn parse_agent_runtime(runtime: &str) -> Result<runner_core::Runtime, CliError> {
    runner_core::Runtime::parse(runtime)
        .filter(|rt| runner_core::protocol::runtime_metadata::catalog_for(*rt).is_some())
        .ok_or_else(|| {
            CliError::usage(format!(
                "unknown agent runtime {runtime:?}; expected a built-in agent runtime"
            ))
        })
}

pub(super) fn parse_runtime_mappings(
    values: &[String],
) -> Result<std::collections::HashMap<runner_core::Runtime, runner_core::Runtime>, CliError> {
    let mut map = std::collections::HashMap::new();
    for entry in values {
        let Some((from, to)) = entry.split_once('=') else {
            return Err(CliError::usage(format!(
                "invalid --map-runtime {entry:?}; expected <from>=<to>"
            )));
        };
        let from_rt = parse_agent_runtime(from.trim())?;
        let to_rt = parse_agent_runtime(to.trim())?;
        map.insert(from_rt, to_rt);
    }
    Ok(map)
}

pub(super) fn write_file_atomic(path: &Path, content: &str) -> Result<String, CliError> {
    use std::io::Write as _;
    let resolved = resolve_host_path(path)?;
    let path = resolved.as_path();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|error| CliError {
        code: 1,
        message: format!(
            "failed to create temporary file near {}: {error}",
            path.display()
        ),
    })?;
    tmp.write_all(content.as_bytes())
        .map_err(|error| CliError {
            code: 1,
            message: format!("failed to write {}: {error}", path.display()),
        })?;
    tmp.flush().map_err(|error| CliError {
        code: 1,
        message: format!("failed to flush {}: {error}", path.display()),
    })?;
    tmp.persist(path).map_err(|error| CliError {
        code: 1,
        message: format!("failed to persist {}: {}", path.display(), error.error),
    })?;
    Ok(path.display().to_string())
}

pub(super) fn warn_uninstalled_runtimes(runtimes: &[runner_core::Runtime]) {
    if runtimes.is_empty() {
        return;
    }
    let names = runtimes
        .iter()
        .map(|rt| rt.key())
        .collect::<Vec<_>>()
        .join(", ");
    eprintln!("warning: runtime(s) not installed on this machine: {names}");
}

pub(super) fn validate_permission(permission: Option<&str>) -> Result<(), CliError> {
    match permission {
        None | Some("default" | "accept_edits" | "auto" | "bypass") => Ok(()),
        Some(other) => Err(CliError::usage(format!(
            "unknown permission mode {other:?}; expected default, accept_edits, auto, or bypass"
        ))),
    }
}

pub(super) fn parse_env(values: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    values
        .iter()
        .map(|value| {
            value
                .split_once('=')
                .filter(|(key, _)| !key.is_empty())
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .ok_or_else(|| {
                    CliError::usage(format!("invalid --env {value:?}; expected KEY=VALUE"))
                })
        })
        .collect()
}

pub(super) fn read_text(
    inline: Option<&str>,
    file: Option<&Path>,
    label: &str,
) -> Result<Option<String>, CliError> {
    read_text_with_stdin(inline, file, label, std::io::stdin().lock())
}

pub(super) fn read_text_with_stdin(
    inline: Option<&str>,
    file: Option<&Path>,
    label: &str,
    stdin: impl std::io::Read,
) -> Result<Option<String>, CliError> {
    if let Some(value) = inline {
        Ok(Some(value.to_owned()))
    } else if let Some(path) = file {
        read_file_with_stdin(path, label, stdin).map(Some)
    } else {
        Ok(None)
    }
}

pub(super) fn read_template_file(path: &Path) -> Result<String, CliError> {
    if path == Path::new("-") {
        runner_core::template::read_template_bounded(std::io::stdin().lock()).map_err(|error| {
            CliError {
                code: 1,
                message: error.to_string(),
            }
        })
    } else {
        let resolved = resolve_host_path(path)?;
        let file = std::fs::File::open(&resolved).map_err(|error| {
            CliError::usage(format!(
                "failed to read template file {}: {error}",
                resolved.display()
            ))
        })?;
        if file.metadata().is_ok_and(|meta| meta.is_dir()) {
            return Err(CliError::usage(format!(
                "template path {} is a directory",
                resolved.display()
            )));
        }
        runner_core::template::read_template_bounded(file).map_err(|error| CliError {
            code: 1,
            message: error.to_string(),
        })
    }
}

pub(super) fn read_file(path: &Path, label: &str) -> Result<String, CliError> {
    read_file_with_stdin(path, label, std::io::stdin().lock())
}

pub(super) fn read_file_with_stdin(
    path: &Path,
    label: &str,
    mut stdin: impl std::io::Read,
) -> Result<String, CliError> {
    if path == Path::new("-") {
        let mut text = String::new();
        stdin.read_to_string(&mut text).map_err(|error| {
            CliError::usage(format!("failed to read {label} from stdin: {error}"))
        })?;
        Ok(text)
    } else {
        let resolved = resolve_host_path(path)?;
        std::fs::read_to_string(&resolved).map_err(|error| {
            CliError::usage(format!(
                "failed to read {label} file {}: {error}",
                resolved.display()
            ))
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WslCliContext {
    pub(super) distro: String,
    pub(super) pwd: String,
    pub(super) automount_root: String,
    pub(super) linux_home: Option<String>,
}

/// Returns WSL2 invocation context when invoked via the Linux `bin/runner`
/// wrapper (`RUNNER_WSL_DISTRO` forwarded over `WSLENV`, #988).
pub(super) fn wsl_context() -> Option<WslCliContext> {
    let distro = std::env::var(runner_core::wsl_paths::RUNNER_WSL_DISTRO_ENV)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())?;
    let pwd = std::env::var(runner_core::wsl_paths::RUNNER_WSL_PWD_ENV)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/".to_owned());
    let automount_root = std::env::var(runner_core::wsl_paths::RUNNER_WSL_AUTOMOUNT_ROOT_ENV)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| runner_core::wsl_paths::DEFAULT_AUTOMOUNT_ROOT.to_owned());
    let linux_home = std::env::var(runner_core::wsl_paths::RUNNER_WSL_HOME_ENV)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s.starts_with('/'));
    Some(WslCliContext {
        distro,
        pwd,
        automount_root,
        linux_home,
    })
}

/// Translates a CLI path argument from WSL2 Linux semantics into the host
/// Windows path (`\\wsl.localhost\<distro>\…` or `C:\…`) when `RUNNER_WSL_DISTRO`
/// is set; leaves host paths unchanged otherwise.
pub(super) fn resolve_host_path(path: &Path) -> Result<PathBuf, CliError> {
    resolve_host_path_with_context(path, wsl_context().as_ref())
}

pub(super) fn resolve_host_path_with_context(
    path: &Path,
    wsl_ctx: Option<&WslCliContext>,
) -> Result<PathBuf, CliError> {
    let Some(ctx) = wsl_ctx else {
        return Ok(path.to_path_buf());
    };
    let raw = path.to_string_lossy();
    runner_core::wsl_paths::resolve_wsl_cli_path_with_home(
        &ctx.distro,
        &ctx.pwd,
        ctx.linux_home.as_deref(),
        &raw,
        &ctx.automount_root,
    )
    .map(PathBuf::from)
    .map_err(CliError::usage)
}

/// Resolves a `--file` / `--image` attachment path: translates Linux paths via
/// WSL context when `RUNNER_WSL_DISTRO` is set (#988 SF-15), and absolutizes
/// native paths via `std::path::absolute` otherwise.
pub(super) fn resolve_attachment_path(path: &Path) -> Result<PathBuf, CliError> {
    resolve_attachment_path_with_context(path, wsl_context().as_ref())
}

pub(super) fn resolve_attachment_path_with_context(
    path: &Path,
    wsl_ctx: Option<&WslCliContext>,
) -> Result<PathBuf, CliError> {
    if wsl_ctx.is_some() {
        resolve_host_path_with_context(path, wsl_ctx)
    } else {
        std::path::absolute(path).map_err(|error| CliError {
            code: 1,
            message: error.to_string(),
        })
    }
}

/// Translates a `String`-typed argument that may be either a branch name or a
/// filesystem path (e.g. `worktree remove <target>`, `role --cwd`) when running
/// from inside WSL2.
pub(super) fn translate_wsl_path_like_arg(raw: &str, force_path: bool) -> Result<String, CliError> {
    translate_wsl_path_like_arg_with_context(raw, force_path, wsl_context())
}

pub(super) fn translate_wsl_path_like_arg_with_context(
    raw: &str,
    force_path: bool,
    wsl_ctx: Option<WslCliContext>,
) -> Result<String, CliError> {
    let Some(ctx) = wsl_ctx else {
        return Ok(raw.to_owned());
    };
    let looks_like_path = force_path
        || raw == "."
        || raw == ".."
        || raw == "~"
        || raw.starts_with('/')
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with("~/")
        || runner_core::wsl_paths::parse_wsl_unc(raw).is_some();
    if !looks_like_path {
        return Ok(raw.to_owned());
    }
    runner_core::wsl_paths::resolve_wsl_cli_path_with_home(
        &ctx.distro,
        &ctx.pwd,
        ctx.linux_home.as_deref(),
        raw,
        &ctx.automount_root,
    )
    .map_err(CliError::usage)
}

pub(super) fn absolute_path(path: &Path) -> Result<String, CliError> {
    if let Some(ctx) = wsl_context() {
        return runner_core::wsl_paths::resolve_wsl_cli_path_with_home(
            &ctx.distro,
            &ctx.pwd,
            ctx.linux_home.as_deref(),
            &path.to_string_lossy(),
            &ctx.automount_root,
        )
        .map_err(CliError::usage);
    }
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|error| CliError::usage(format!("failed to read current directory: {error}")))?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component.as_os_str()),
        }
    }
    Ok(normalized.to_string_lossy().into_owned())
}

pub(super) fn parse_json_object(value: &str) -> Result<Value, CliError> {
    let value: Value = serde_json::from_str(value)
        .map_err(|error| CliError::usage(format!("invalid JSON arguments: {error}")))?;
    if value.is_object() {
        Ok(value)
    } else {
        Err(CliError::usage("tool arguments must be a JSON object"))
    }
}

pub(super) fn response(value: Value) -> Result<ToolResponse, CliError> {
    let raw_json = serde_json::to_string(&value).map_err(|error| CliError {
        code: 1,
        message: error.to_string(),
    })?;
    Ok(ToolResponse { value, raw_json })
}

pub(super) fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub(super) fn id_from(value: &Value) -> Result<String, CliError> {
    ["id", "slot_id", "session_id"]
        .iter()
        .find_map(|key| field(value, key))
        .map(str::to_owned)
        .ok_or_else(|| CliError {
            code: 1,
            message: "tool result did not contain an id".to_owned(),
        })
}

pub(super) fn insert_value(target: &mut Value, key: &str, value: Value) {
    target
        .as_object_mut()
        .expect("command arguments are objects")
        .insert(key.to_owned(), value);
}

pub(super) fn insert_string(target: &mut Value, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        insert_value(target, key, json!(value));
    }
}

pub(super) fn insert_speed(target: &mut Value, key: &str, speed: Option<SpeedArg>) {
    if let Some(speed) = speed {
        insert_value(target, key, speed.value());
    }
}

pub(super) fn validate_target(target: Option<TargetArg>) -> Result<(), CliError> {
    if target.is_some() && !cfg!(windows) {
        return Err(CliError::usage("--target is only supported on Windows."));
    }
    Ok(())
}

pub(super) fn insert_target(args: &mut Value, target: Option<TargetArg>) -> Result<(), CliError> {
    validate_target(target)?;
    if let Some(target) = target {
        insert_value(args, "execution_target", json!(target.protocol_value()));
    }
    Ok(())
}

pub(super) fn insert_clearable(target: &mut Value, key: &str, value: Option<&str>, clear: bool) {
    if let Some(value) = value {
        insert_value(
            target,
            key,
            if clear { nullable(value) } else { json!(value) },
        );
    }
}

pub(super) fn nullable(value: &str) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    }
}

#[cfg(test)]
mod attachment_path_tests {
    use super::*;

    #[test]
    fn attachment_paths_translate_linux_paths_in_wsl_context() {
        let ctx = WslCliContext {
            distro: "Ubuntu".into(),
            pwd: "/mnt/c/work/repo".into(),
            automount_root: "/mnt".into(),
            linux_home: Some("/home/alice".into()),
        };

        assert_eq!(
            resolve_attachment_path_with_context(Path::new("/tmp/report.md"), Some(&ctx)).unwrap(),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\tmp\report.md")
        );
        assert_eq!(
            resolve_attachment_path_with_context(Path::new("./shot.png"), Some(&ctx)).unwrap(),
            PathBuf::from(r"C:\work\repo\shot.png")
        );
        assert_eq!(
            resolve_attachment_path_with_context(Path::new("~/notes/pic.png"), Some(&ctx)).unwrap(),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\notes\pic.png")
        );
        assert_eq!(
            resolve_attachment_path_with_context(Path::new("/mnt/d/assets/log.txt"), Some(&ctx))
                .unwrap(),
            PathBuf::from(r"D:\assets\log.txt")
        );

        let native = resolve_attachment_path_with_context(Path::new("relative.txt"), None).unwrap();
        assert!(native.is_absolute());
        assert!(native.ends_with("relative.txt"));
    }
}
