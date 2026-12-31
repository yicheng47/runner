use runner_core::app_paths::IpcEndpoint;
use runner_core::protocol::socket::{ConnectError, SocketTransport};
use runner_core::protocol::wire;
use runner_core::protocol::{DaemonClient, EventSubscription};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::time::Duration;

#[cfg(not(target_os = "linux"))]
pub const NOT_RUNNING_MESSAGE: &str = "Runner is not running. Open Runner and retry.";
#[cfg(target_os = "linux")]
pub const NOT_RUNNING_MESSAGE: &str =
    "Runner is not running. Open Runner or run systemctl --user start runnerd and retry.";
pub const BLOCKED_MESSAGE: &str = "Runner cannot be reached from this process: connecting to its socket was denied, which usually means a command sandbox. Run the same command again outside the sandbox.";
pub const VERSION_SKEW_MESSAGE: &str = wire::PROTOCOL_MISMATCH;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    NotRunning,
    Blocked,
    Refused(String),
    Protocol(String),
}
impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning => f.write_str(NOT_RUNNING_MESSAGE),
            Self::Blocked => f.write_str(BLOCKED_MESSAGE),
            Self::Refused(message) | Self::Protocol(message) => f.write_str(message),
        }
    }
}
#[derive(Debug)]
pub enum RemoteRequestError {
    BeforeSubmission(ClientError),
    NoReply(ClientError),
    Daemon(Box<runner_core::protocol::ClientError>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResponse {
    pub value: Value,
    pub raw_json: String,
}
pub fn resolve_endpoint() -> Result<IpcEndpoint, ClientError> {
    let debug = cfg!(debug_assertions);
    let data = runner_core::app_paths::resolve_app_data_dir(debug)
        .map_err(|error| ClientError::Protocol(error.to_string()))?;
    runner_core::app_paths::resolve_daemon_endpoint(&data, debug)
        .map_err(|error| ClientError::Protocol(error.to_string()))
}

pub fn endpoint() -> Option<IpcEndpoint> {
    resolve_endpoint().ok()
}
fn connect_failure(kind: std::io::ErrorKind, endpoint_exists: bool) -> ClientError {
    if kind == std::io::ErrorKind::PermissionDenied && endpoint_exists {
        ClientError::Blocked
    } else {
        ClientError::NotRunning
    }
}
#[cfg(unix)]
fn endpoint_exists(endpoint: &IpcEndpoint) -> bool {
    endpoint.0.exists()
}
#[cfg(windows)]
fn endpoint_exists(_: &IpcEndpoint) -> bool {
    true
}

pub fn mission_read_cursor(
    mission_id: &str,
    handle: &str,
) -> Option<runner_core::protocol::MissionReadCursor> {
    mission_read_cursor_at(&endpoint()?, mission_id, handle)
}

fn mission_read_cursor_at(
    endpoint: &IpcEndpoint,
    mission_id: &str,
    handle: &str,
) -> Option<runner_core::protocol::MissionReadCursor> {
    let transport = SocketTransport::connect_with_timeout(
        endpoint,
        wire::Hello {
            exe_sha256: String::new(),
            client: "cli".into(),
        },
        Duration::from_millis(200),
    )
    .ok()?;
    let response = call_daemon(
        &transport.client(),
        "mission_read_cursor",
        json!({"mission_id": mission_id, "handle": handle}),
    )
    .ok()?;
    serde_json::from_value(response.value).ok().flatten()
}

pub fn mission_title(mission_id: &str) -> Option<String> {
    mission_title_at(&endpoint()?, mission_id)
}

fn mission_title_at(endpoint: &IpcEndpoint, mission_id: &str) -> Option<String> {
    let transport = SocketTransport::connect_with_timeout(
        endpoint,
        wire::Hello {
            exe_sha256: String::new(),
            client: "cli".into(),
        },
        Duration::from_secs(1),
    )
    .ok()?;
    let response = call_daemon(
        &transport.client(),
        "mission_get",
        json!({"id": mission_id}),
    )
    .ok()?;
    response
        .value
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
}

pub struct SocketClient {
    daemon: DaemonClient,
    transport: std::sync::Arc<SocketTransport>,
    endpoint: IpcEndpoint,
    app_version: String,
}
impl SocketClient {
    pub async fn connect() -> Result<Self, ClientError> {
        let endpoint = resolve_endpoint()?;
        match Self::connect_endpoint(endpoint.clone()).await {
            Err(ClientError::NotRunning) if std::env::var_os("SSH_CONNECTION").is_none() => {
                let paths = runner_core::daemon_process::NativePaths::resolve()
                    .map_err(|error| ClientError::Protocol(error.to_string()))?;
                let source = std::env::current_exe()
                    .and_then(|path| path.canonicalize())
                    .map_err(|error| ClientError::Protocol(error.to_string()))?;
                let launch = runner_core::daemon_process::Launch::new(paths, source, false);
                Self::connect_or_start(&launch, false).await
            }
            result => result,
        }
    }

    pub async fn connect_or_start(
        launch: &runner_core::daemon_process::Launch,
        ssh: bool,
    ) -> Result<Self, ClientError> {
        match Self::connect_endpoint(launch.daemon_endpoint.clone()).await {
            Err(ClientError::NotRunning) if !ssh => (),
            result => return result,
        }
        let data = launch.paths.app_data_dir.clone();
        let _starter =
            tokio::task::spawn_blocking(move || runner_core::daemon_process::startup_lock(&data))
                .await
                .map_err(|error| ClientError::Protocol(error.to_string()))?
                .map_err(|error| ClientError::Protocol(error.to_string()))?;
        match Self::connect_endpoint(launch.daemon_endpoint.clone()).await {
            Err(ClientError::NotRunning) => (),
            result => return result,
        }
        let mut child = launch.spawn().map_err(|_| ClientError::NotRunning)?;
        let result = async {
            let deadline =
                tokio::time::Instant::now() + runner_core::daemon_process::DAEMON_START_TIMEOUT;
            loop {
                launch
                    .check_startup(&mut child)
                    .map_err(|error| ClientError::Protocol(error.to_string()))?;
                match Self::connect_endpoint(launch.daemon_endpoint.clone()).await {
                    Err(ClientError::NotRunning) if tokio::time::Instant::now() < deadline => {
                        tokio::time::sleep(Duration::from_millis(20)).await
                    }
                    Err(ClientError::NotRunning) => {
                        return Err(ClientError::Protocol(launch.startup_timeout().to_string()));
                    }
                    result => return result,
                }
            }
        }
        .await;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        result
    }

    pub async fn connect_endpoint(endpoint: IpcEndpoint) -> Result<Self, ClientError> {
        let destination = endpoint.clone();
        let exists = endpoint_exists(&endpoint);
        let transport = tokio::task::spawn_blocking(move || {
            SocketTransport::connect_with_timeout(
                &destination,
                wire::Hello {
                    exe_sha256: String::new(),
                    client: "cli".into(),
                },
                Duration::from_secs(30),
            )
        })
        .await
        .map_err(|error| ClientError::Protocol(error.to_string()))?
        .map_err(|error| match error {
            ConnectError::NotRunning => ClientError::NotRunning,
            ConnectError::Blocked => connect_failure(std::io::ErrorKind::PermissionDenied, exists),
            ConnectError::Mismatch(_) | ConnectError::InUse(_) | ConnectError::Protocol(_) => {
                ClientError::Protocol(VERSION_SKEW_MESSAGE.into())
            }
        })?;
        let daemon = transport.client();
        let probe = daemon.clone();
        let app_version = tokio::task::spawn_blocking(move || probe.app_version())
            .await
            .map_err(|error| ClientError::Protocol(error.to_string()))?
            .map_err(|_| ClientError::Protocol(VERSION_SKEW_MESSAGE.into()))?;
        Ok(Self {
            daemon,
            transport,
            endpoint,
            app_version,
        })
    }
    pub fn daemon(&self) -> DaemonClient {
        self.daemon.clone()
    }
    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }
    pub fn app_version(&self) -> &str {
        &self.app_version
    }
    pub fn subscribe(&self) -> Box<dyn EventSubscription> {
        self.daemon.subscribe()
    }
    pub async fn call(&self, name: &str, arguments: Value) -> Result<ToolResponse, ClientError> {
        let name = name.to_owned();
        self.invoke(move |daemon| call_daemon(&daemon, &name, arguments))
            .await
    }

    pub async fn session_list_scoped_v2(
        &self,
        caller: runner_core::protocol::SessionCaller,
        filter: runner_core::protocol::SessionListFilter,
    ) -> Result<
        Result<
            Vec<runner_core::protocol::ScopedSessionEntry>,
            runner_core::protocol::SessionOpError,
        >,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_list_scoped_v2(caller, filter))
            .await
    }

    pub async fn session_start_scoped(
        &self,
        args: runner_core::protocol::ScopedSessionStartArgs,
    ) -> Result<
        Result<
            runner_core::protocol::ScopedSessionStartOutput,
            runner_core::protocol::SessionOpError,
        >,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_start_scoped(args))
            .await
    }

    pub async fn session_show_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: Option<String>,
    ) -> Result<
        Result<runner_core::protocol::ScopedSessionShow, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_show_scoped(caller, reference))
            .await
    }

    pub async fn session_stop_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
    ) -> Result<
        Result<runner_core::protocol::ScopedSessionIdOutput, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_stop_scoped(caller, &reference))
            .await
    }

    pub async fn session_resume_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
    ) -> Result<
        Result<runner_core::protocol::SpawnedSession, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_resume_scoped(caller, &reference))
            .await
    }

    pub async fn session_restart_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
    ) -> Result<
        Result<runner_core::protocol::SpawnedSession, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_restart_scoped(caller, &reference))
            .await
    }

    pub async fn session_archive_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
        with_missions: bool,
    ) -> Result<
        Result<
            runner_core::protocol::ScopedSessionArchiveOutput,
            runner_core::protocol::SessionOpError,
        >,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| {
            daemon.session_archive_scoped(caller, &reference, with_missions)
        })
        .await
    }

    pub async fn session_unarchive_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
    ) -> Result<
        Result<runner_core::protocol::ScopedSessionIdOutput, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_unarchive_scoped(caller, &reference))
            .await
    }

    pub async fn session_rename_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
        title: String,
    ) -> Result<
        Result<
            runner_core::protocol::ScopedSessionRenameOutput,
            runner_core::protocol::SessionOpError,
        >,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_rename_scoped(caller, &reference, title))
            .await
    }

    pub async fn session_pin_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
        pinned: bool,
    ) -> Result<
        Result<
            runner_core::protocol::ScopedSessionPinOutput,
            runner_core::protocol::SessionOpError,
        >,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_pin_scoped(caller, &reference, pinned))
            .await
    }

    pub async fn session_fork_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
        title: Option<String>,
    ) -> Result<
        Result<
            runner_core::protocol::ScopedSessionForkOutput,
            runner_core::protocol::SessionOpError,
        >,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_fork_scoped(caller, &reference, title))
            .await
    }

    pub async fn mission_link_scoped(
        &self,
        caller: runner_core::protocol::SessionCaller,
        mission_id: String,
        chat_ref: Option<String>,
        no_report: bool,
    ) -> Result<
        Result<runner_core::protocol::Mission, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| {
            daemon.mission_link_scoped(caller, mission_id, chat_ref, no_report)
        })
        .await
    }

    pub async fn session_resolve_live(
        &self,
        caller: runner_core::protocol::SessionCaller,
        reference: String,
    ) -> Result<
        Result<runner_core::protocol::SessionTarget, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_resolve_live(caller, &reference))
            .await
    }

    pub async fn session_capture(
        &self,
        args: runner_core::protocol::SessionCaptureArgs,
    ) -> Result<
        Result<runner_core::protocol::SessionCaptureOutput, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_protocol(move |daemon| daemon.session_capture(args))
            .await
    }

    pub async fn session_send(
        &self,
        args: runner_core::protocol::SessionSendArgs,
    ) -> Result<
        Result<runner_core::protocol::SessionWriteOutput, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_checked_write(
            runner_core::protocol::Request::session_send { args },
            |reply| match reply {
                runner_core::protocol::Response::session_send(result) => Some(result),
                _ => None,
            },
        )
        .await
    }

    pub async fn session_send_key(
        &self,
        args: runner_core::protocol::SessionSendKeyArgs,
    ) -> Result<
        Result<runner_core::protocol::SessionWriteOutput, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        self.invoke_checked_write(
            runner_core::protocol::Request::session_send_key { args },
            |reply| match reply {
                runner_core::protocol::Response::session_send_key(result) => Some(result),
                _ => None,
            },
        )
        .await
    }

    pub async fn remote_status(&self) -> Result<runner_core::remote::RemoteStatus, ClientError> {
        self.invoke_protocol(|daemon| daemon.remote_status()).await
    }

    pub async fn remote_trust(&self) -> Result<runner_core::remote::RemoteTrust, ClientError> {
        self.invoke_protocol(|daemon| daemon.remote_trust()).await
    }

    pub async fn remote_computers(
        &self,
    ) -> Result<Vec<runner_core::remote::Computer>, ClientError> {
        self.invoke_protocol(|daemon| daemon.remote_computers())
            .await
    }

    pub async fn remote_overview(
        &self,
        computer: String,
    ) -> Result<runner_core::companion::Overview, ClientError> {
        self.invoke_protocol(move |daemon| daemon.remote_overview(computer).map(|o| o.0))
            .await
    }

    pub async fn remote_request(
        &self,
        computer: String,
        request: runner_core::companion::ClientMessage,
    ) -> Result<runner_core::remote::RemoteResult, RemoteRequestError> {
        use runner_core::protocol::{socket::DispatchedCallError, Request, Response};
        let transport = self.transport.clone();
        let request = Request::remote_request { computer, request };
        let local_error = |error: runner_core::protocol::ClientError| {
            if error.message == wire::PROTOCOL_MISMATCH {
                ClientError::Protocol(VERSION_SKEW_MESSAGE.into())
            } else if self.transport.is_closed() {
                ClientError::NotRunning
            } else {
                ClientError::Protocol(error.message)
            }
        };
        match tokio::task::spawn_blocking(move || transport.call_checked(request)).await {
            Ok(Ok(Response::remote_request(result))) => {
                result.map_err(|error| RemoteRequestError::Daemon(Box::new(error)))
            }
            Ok(Err(DispatchedCallError::PreDispatch(error))) => {
                Err(RemoteRequestError::BeforeSubmission(local_error(error)))
            }
            Ok(Err(DispatchedCallError::PostDispatch(error))) => {
                Err(RemoteRequestError::NoReply(local_error(error)))
            }
            Ok(Ok(_)) | Err(_) => Err(RemoteRequestError::NoReply(ClientError::Protocol(
                "No valid reply from the local Runner daemon.".into(),
            ))),
        }
    }

    pub async fn runtime_catalog(
        &self,
    ) -> Result<Vec<runner_core::protocol::RuntimeCatalogEntry>, ClientError> {
        self.invoke_protocol(|daemon| daemon.runtime_catalog())
            .await
    }

    async fn invoke_checked_write(
        &self,
        request: runner_core::protocol::Request,
        extract: impl FnOnce(
                runner_core::protocol::Response,
            ) -> Option<
                Result<
                    Result<
                        runner_core::protocol::SessionWriteOutput,
                        runner_core::protocol::SessionOpError,
                    >,
                    runner_core::protocol::ClientError,
                >,
            > + Send
            + 'static,
    ) -> Result<
        Result<runner_core::protocol::SessionWriteOutput, runner_core::protocol::SessionOpError>,
        ClientError,
    > {
        use runner_core::protocol::socket::DispatchedCallError;
        use runner_core::protocol::SessionOpError;

        let transport = self.transport.clone();
        let outcome =
            match tokio::task::spawn_blocking(move || transport.call_checked(request)).await {
                Ok(outcome) => outcome,
                Err(error) => {
                    return Ok(Err(SessionOpError::Unknown(format!(
                        "write task failed ({error}); inspect the session before retrying"
                    ))));
                }
            };

        match outcome {
            Ok(response) => match extract(response) {
                Some(Ok(result)) => Ok(result),
                Some(Err(err)) => Ok(Err(SessionOpError::Unknown(format!(
                    "daemon error after write dispatch ({}); inspect the session before retrying",
                    err.message
                )))),
                None => Ok(Err(SessionOpError::Unknown(
                    "unexpected daemon reply after write dispatch; inspect the session before retrying"
                        .into(),
                ))),
            },
            Err(DispatchedCallError::PreDispatch(err)) => {
                if self.transport.is_closed() {
                    Err(ClientError::NotRunning)
                } else if err.message.contains("too large") {
                    Ok(Err(SessionOpError::Usage(err.message)))
                } else {
                    Ok(Err(SessionOpError::Refused(err.message)))
                }
            }
            Err(DispatchedCallError::PostDispatch(err)) => Ok(Err(SessionOpError::Unknown(
                format!(
                    "write outcome unknown ({}); inspect the session before retrying",
                    err.message
                ),
            ))),
        }
    }

    async fn invoke<T: Send + 'static>(
        &self,
        call: impl FnOnce(DaemonClient) -> Result<T, ClientError> + Send + 'static,
    ) -> Result<T, ClientError> {
        let daemon = self.daemon.clone();
        let result = tokio::task::spawn_blocking(move || call(daemon))
            .await
            .map_err(|error| ClientError::Protocol(error.to_string()))?;
        match result {
            Err(ClientError::Refused(message)) if message == wire::PROTOCOL_MISMATCH => {
                Err(ClientError::Protocol(VERSION_SKEW_MESSAGE.into()))
            }
            Err(_) if self.transport.is_closed() => Err(ClientError::NotRunning),
            result => result,
        }
    }

    async fn invoke_protocol<T: Send + 'static>(
        &self,
        call: impl FnOnce(DaemonClient) -> Result<T, runner_core::protocol::ClientError>
            + Send
            + 'static,
    ) -> Result<T, ClientError> {
        self.invoke(move |daemon| call(daemon).map_err(|error| ClientError::Refused(error.message)))
            .await
    }
}
fn argument<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, ClientError> {
    match args.get(name) {
        Some(value) => parse(value.clone()),
        None => parse(Value::Null).map_err(|_| {
            ClientError::Refused(format!(
                "failed to deserialize parameters: missing field `{name}`"
            ))
        }),
    }
}
fn parse<T: DeserializeOwned>(value: Value) -> Result<T, ClientError> {
    serde_json::from_value(value)
        .map_err(|error| ClientError::Refused(format!("failed to deserialize parameters: {error}")))
}
fn response<T: serde::Serialize>(
    result: Result<T, runner_core::protocol::ClientError>,
) -> Result<ToolResponse, ClientError> {
    let value = result.map_err(|error| ClientError::Refused(error.message))?;
    let raw_json =
        serde_json::to_string(&value).map_err(|error| ClientError::Protocol(error.to_string()))?;
    let value = serde_json::from_str(&raw_json)
        .map_err(|error| ClientError::Protocol(error.to_string()))?;
    Ok(ToolResponse { value, raw_json })
}
pub fn call_daemon(
    client: &DaemonClient,
    name: &str,
    args: Value,
) -> Result<ToolResponse, ClientError> {
    if !args.is_object() {
        return Err(ClientError::Protocol(
            "tool arguments must be a JSON object".into(),
        ));
    }
    if args.get("caller").is_some() {
        return Err(ClientError::Refused(
            "caller fields are not accepted by runner call".into(),
        ));
    }
    match name {
        "crew_list" => response(client.crew_list_all()),
        "crew_get" => response(client.crew_get(&argument::<String>(&args, "id")?)),
        "crew_create" => response(client.crew_create(parse(args)?)),
        "crew_update" => response(
            client.crew_update(&argument::<String>(&args, "id")?, argument(&args, "input")?),
        ),
        "crew_delete" => {
            let id: String = argument(&args, "id")?;
            response(
                client
                    .crew_delete(&id)
                    .map(|()| json!({"deleted": true, "id": id})),
            )
        }
        "template_export_crew" => {
            response(client.template_export_crew(&argument::<String>(&args, "id")?))
        }
        "template_export_role" => {
            response(client.template_export_role(&argument::<String>(&args, "id")?))
        }
        "template_preview" => {
            response(client.template_preview(&argument::<String>(&args, "toml")?))
        }
        "template_import" => response(client.template_import(parse(args)?)),
        "role_list" => response(client.role_list()),
        "role_get" => response(client.role_get(&argument::<String>(&args, "id")?)),
        "role_create" => response(client.role_create(parse(args)?)),
        "role_update" => response(
            client.role_update(&argument::<String>(&args, "id")?, argument(&args, "input")?),
        ),
        "role_delete" => {
            let id: String = argument(&args, "id")?;
            response(
                client
                    .role_delete(&id)
                    .map(|()| json!({"deleted": true, "id": id})),
            )
        }
        "slot_list" => response(client.slot_list(argument::<String>(&args, "crew_id")?.as_str())),
        "slot_create" => response(client.slot_create(parse(args)?)),
        "slot_update" => response(client.slot_update(
            &argument::<String>(&args, "slot_id")?,
            argument(&args, "input")?,
        )),
        "slot_delete" => {
            let id: String = argument(&args, "slot_id")?;
            response(
                client
                    .slot_delete(&id)
                    .map(|()| json!({"deleted": true, "slot_id": id})),
            )
        }
        "role_get_by_handle" => {
            response(client.role_get_by_handle(&argument::<String>(&args, "handle")?))
        }
        "slot_reorder" => response(client.slot_reorder(
            &argument::<String>(&args, "crew_id")?,
            argument(&args, "ordered_slot_ids")?,
        )),
        "project_list" => response(client.project_list()),
        "project_get" => response(client.project_get(&argument::<String>(&args, "id")?)),
        "worktree_default_base" => {
            response(client.worktree_default_base(&argument::<std::path::PathBuf>(&args, "dir")?))
        }
        "worktree_check" => response(client.worktree_check(
            &argument::<std::path::PathBuf>(&args, "dir")?,
            &argument::<String>(&args, "branch")?,
            argument::<Option<String>>(&args, "base")?.as_deref(),
        )),
        "worktree_create" => response(client.worktree_create(
            &argument::<std::path::PathBuf>(&args, "dir")?,
            &argument::<String>(&args, "branch")?,
            argument::<Option<String>>(&args, "base")?.as_deref(),
        )),
        "worktree_list" => {
            response(client.worktree_list(&argument::<std::path::PathBuf>(&args, "dir")?))
        }
        "worktree_remove" => response(client.worktree_remove(
            &argument::<std::path::PathBuf>(&args, "dir")?,
            &argument::<String>(&args, "target")?,
        )),
        "worktree_checkout" => response(client.worktree_checkout(
            &argument::<std::path::PathBuf>(&args, "cwd")?,
            argument::<Option<String>>(&args, "project_id")?.as_deref(),
        )),
        "project_create" => response(
            client.project_create_checked(
                argument(&args, "name")?,
                args.get("cwd")
                    .map(|v| parse::<Option<String>>(v.clone()))
                    .transpose()?
                    .flatten(),
            ),
        ),
        "project_update" => response(
            client.project_update_checked(
                argument(&args, "id")?,
                args.get("name")
                    .map(|v| parse::<Option<String>>(v.clone()))
                    .transpose()?
                    .flatten(),
                args.get("cwd")
                    .map(|v| parse(v.clone()))
                    .transpose()?
                    .unwrap_or(runner_core::protocol::project::ProjectCwdUpdate::Keep),
            ),
        ),
        "project_rename" => {
            response(client.project_rename(argument(&args, "id")?, argument(&args, "name")?))
        }
        "project_delete" => response(
            client.project_delete_checked(
                argument(&args, "id")?,
                args.get("force")
                    .map(|v| parse(v.clone()))
                    .transpose()?
                    .unwrap_or(false),
                None,
            ),
        ),
        "project_delete_keep_members" => {
            response(client.project_delete_keep_members(argument(&args, "id")?))
        }
        "mission_list" => response(client.mission_list(argument(&args, "crew_id")?)),
        "mission_list_summary" => {
            response(client.mission_list_summary_impl(argument(&args, "crew_id")?))
        }
        "mission_list_linked" => {
            response(client.mission_list_linked(&argument::<String>(&args, "session_id")?))
        }
        "mission_link" => response(client.mission_link(parse(args)?)),
        "mission_unlink" => {
            response(client.mission_unlink(&argument::<String>(&args, "mission_id")?))
        }
        "mission_feed" => response(client.mission_feed(parse(args)?)),
        "mission_status" => response(client.mission_status(&argument::<String>(&args, "id")?)),
        "mission_get" => response(client.mission_get(&argument::<String>(&args, "id")?)),
        "mission_start" => response(client.mission_start_impl_with_size(
            parse::<runner_core::protocol::StartMissionInput>(args)?.into(),
            None,
        )),
        "mission_add_role" => response(client.add_mission_role(parse(args)?)),
        "mission_remove_role" => response(client.mission_remove_role(
            &argument::<String>(&args, "mission_id")?,
            &argument::<String>(&args, "handle")?,
        )),
        "mission_resume" => response(client.mission_resume(&argument::<String>(&args, "id")?)),
        "mission_set_project" => response(client.mission_set_project(
            argument(&args, "mission_id")?,
            argument(&args, "project_id")?,
        )),
        "mission_pin" => {
            response(client.mission_pin_impl(argument(&args, "id")?, argument(&args, "pinned")?))
        }
        "mission_rename" => {
            response(client.mission_rename_impl(argument(&args, "id")?, argument(&args, "title")?))
        }
        "session_list" => response(client.session_list_with_activity()),
        "session_get" => {
            response(client.session_get_with_status(&argument::<String>(&args, "session_id")?))
        }
        "session_start_direct" => response(client.start_chat(parse(args)?)),
        "mission_stop" => response(client.mission_stop_impl(argument(&args, "id")?)),
        "mission_archive" => response(client.mission_archive_impl(argument(&args, "id")?)),
        "mission_unarchive" => {
            let restore_in_main = args
                .get("restore_in_main")
                .map(|value| serde_json::from_value::<bool>(value.clone()))
                .transpose()
                .map_err(|_| {
                    ClientError::Refused(
                        "invalid argument restore_in_main: expected boolean".into(),
                    )
                })?
                .unwrap_or(false);
            response(client.mission_unarchive_impl(argument(&args, "id")?, restore_in_main))
        }
        "mission_read_cursor" => response(client.mission_read_cursor(
            &argument::<String>(&args, "mission_id")?,
            &argument::<String>(&args, "handle")?,
        )),
        "mission_post" => response(client.post_message(parse(args)?)),
        "mission_signal" => response(client.mission_signal_impl(parse(args)?)),
        "session_resume" => {
            let restore_in_main = args
                .get("restore_in_main")
                .map(|value| serde_json::from_value::<bool>(value.clone()))
                .transpose()
                .map_err(|_| {
                    ClientError::Refused(
                        "invalid argument restore_in_main: expected boolean".into(),
                    )
                })?
                .unwrap_or(false);
            response(client.session_resume(
                &argument::<String>(&args, "session_id")?,
                None,
                None,
                restore_in_main,
            ))
        }
        "session_restart" => {
            response(client.session_restart(&argument::<String>(&args, "session_id")?, None, None))
        }
        "session_stop" => {
            let id: String = argument(&args, "session_id")?;
            response(client.session_stop(&id).map(|()| json!({"session_id": id})))
        }
        "session_archive" => {
            let id: String = argument(&args, "session_id")?;
            let with_missions = args
                .get("with_missions")
                .map(|value| serde_json::from_value::<bool>(value.clone()))
                .transpose()
                .map_err(|_| {
                    ClientError::Refused("invalid argument with_missions: expected boolean".into())
                })?
                .unwrap_or(false);
            if with_missions {
                response(
                    client.session_archive_direct_with_missions(&id, true).map(
                        |archived| json!({"session_id": id, "archived_mission_ids": archived}),
                    ),
                )
            } else {
                response(
                    client
                        .session_archive_direct(&id)
                        .map(|()| json!({"session_id": id})),
                )
            }
        }
        _ => Err(ClientError::Refused("tool not found".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn denied_existing_endpoint_is_blocked() {
        assert_eq!(
            connect_failure(std::io::ErrorKind::PermissionDenied, true),
            ClientError::Blocked
        );
        assert_eq!(
            connect_failure(std::io::ErrorKind::PermissionDenied, false),
            ClientError::NotRunning
        );
        assert_eq!(
            connect_failure(std::io::ErrorKind::NotFound, false),
            ClientError::NotRunning
        );
    }
}

#[cfg(all(test, unix))]
mod skew_tests {
    use super::*;
    use wire::Frame;

    #[tokio::test]
    async fn old_daemon_without_version_request_reports_restart_instead_of_not_running() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(root.path().join("runnerd.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let hello: wire::Hello = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(hello.exe_sha256.is_empty());
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "old".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(matches!(
                call.request,
                runner_core::protocol::Request::app_version { .. }
            ));
        });
        let error = SocketClient::connect_endpoint(endpoint)
            .await
            .err()
            .unwrap();
        assert_eq!(error, ClientError::Protocol(VERSION_SKEW_MESSAGE.into()));
        server.join().unwrap();
    }

    fn accept_client(listener: std::os::unix::net::UnixListener) -> std::os::unix::net::UnixStream {
        use runner_core::protocol::{Request, Response};
        let (mut stream, _) = listener.accept().unwrap();
        let _hello: wire::Hello = Frame::read(&mut stream).unwrap().decode().unwrap();
        Frame::json(
            wire::WELCOME,
            &wire::Welcome {
                exe_sha256: "test".into(),
                pid: 1,
                started_at: "now".into(),
                app_clients: 0,
            },
        )
        .unwrap()
        .write(&mut stream)
        .unwrap();

        // Answer app_version probe from SocketClient::connect_endpoint.
        let probe: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
        assert!(matches!(probe.request, Request::app_version { .. }));
        Frame::json(
            wire::RESPONSE,
            &wire::Reply {
                id: probe.id,
                response: Response::app_version(Ok("0.0.0-test".into())),
            },
        )
        .unwrap()
        .write(&mut stream)
        .unwrap();

        stream
    }

    #[tokio::test]
    async fn checked_remote_write_preserves_daemon_evidence_and_distinguishes_local_loss() {
        use runner_core::companion::{ActionRequest, ClientMessage, ErrorCode};
        use runner_core::protocol::{
            ClientError as DaemonError, RemoteDispatch, Request, Response, WorktreeError,
        };

        for fault in ["disconnect", "corrupt"] {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join("remote.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let server = std::thread::spawn(move || {
                let mut stream = accept_client(listener);
                for (index, response) in [
                    Response::remote_request(Err(DaemonError::remote_unsent("new wording"))),
                    Response::remote_request(Err(DaemonError {
                        remote_dispatch: Some(Box::new(RemoteDispatch::HostError(
                            ErrorCode::Failed,
                        ))),
                        worktree_error: Some(Box::new(WorktreeError::dirty())),
                        ..DaemonError::msg("new wording")
                    })),
                    Response::remote_request(Err(DaemonError::msg("legacy"))),
                    Response::app_version(Ok("wrong reply type".into())),
                    Response::remote_request(Err(DaemonError::msg("unused"))),
                ]
                .into_iter()
                .enumerate()
                {
                    let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
                    let Request::remote_request { request, .. } = call.request else {
                        panic!()
                    };
                    assert_eq!(request.id(), Some(index as u64), "unexpected replay");
                    if index == 4 {
                        if fault == "corrupt" {
                            Frame {
                                kind: wire::RESPONSE,
                                payload: b"{invalid".to_vec(),
                            }
                            .write(&mut stream)
                            .unwrap();
                        }
                        return;
                    }
                    Frame::json(
                        wire::RESPONSE,
                        &wire::Reply {
                            id: call.id,
                            response,
                        },
                    )
                    .unwrap()
                    .write(&mut stream)
                    .unwrap();
                }
            });
            let client = SocketClient::connect_endpoint(endpoint).await.unwrap();
            let write = |id| {
                client.remote_request(
                    "host".into(),
                    ClientMessage::Action(Box::new(ActionRequest::StopMission {
                        id,
                        mission: "target".into(),
                    })),
                )
            };
            for (id, expected) in [
                (0, Some(RemoteDispatch::Unsent)),
                (1, Some(RemoteDispatch::HostError(ErrorCode::Failed))),
                (2, None),
            ] {
                let RemoteRequestError::Daemon(error) = write(id).await.unwrap_err() else {
                    panic!()
                };
                assert_eq!(error.remote_dispatch.as_deref(), expected.as_ref());
                if id == 1 {
                    assert_eq!(error.worktree_error(), Some(&WorktreeError::dirty()));
                }
            }
            assert!(matches!(
                write(3).await,
                Err(RemoteRequestError::NoReply(_))
            ));
            let RemoteRequestError::NoReply(error) = write(4).await.unwrap_err() else {
                panic!("reply loss must not be mistaken for a local refusal")
            };
            assert_eq!(
                error,
                if fault == "corrupt" {
                    ClientError::Protocol(VERSION_SKEW_MESSAGE.into())
                } else {
                    ClientError::NotRunning
                }
            );
            server.join().unwrap();
            assert!(matches!(
                write(5).await,
                Err(RemoteRequestError::BeforeSubmission(
                    ClientError::NotRunning
                ))
            ));
        }
    }

    #[tokio::test]
    async fn checked_write_reports_unknown_and_never_retries_when_reply_is_lost_or_corrupt() {
        use runner_core::protocol::{
            Request, SessionCaller, SessionOpError, SessionSendArgs, SessionSendKeyArgs,
            SessionSendPayload,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        enum ServerFault {
            DropAfterAccept,
            CorruptReply,
        }

        for (index, fault) in [ServerFault::DropAfterAccept, ServerFault::CorruptReply]
            .into_iter()
            .enumerate()
        {
            let root = tempfile::tempdir().unwrap();
            let endpoint = IpcEndpoint(root.path().join(format!("checked-write-{index}.sock")));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let writes_seen = Arc::new(AtomicUsize::new(0));
            let server_writes = Arc::clone(&writes_seen);
            let server = std::thread::spawn(move || {
                let mut stream = accept_client(listener);
                // Accept the write request, simulate PTY write completing once, then fault the reply.
                let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
                assert!(matches!(
                    call.request,
                    Request::session_send { .. } | Request::session_send_key { .. }
                ));
                server_writes.fetch_add(1, Ordering::AcqRel);
                match fault {
                    ServerFault::DropAfterAccept => drop(stream),
                    ServerFault::CorruptReply => {
                        Frame {
                            kind: wire::RESPONSE,
                            payload: b"{not-valid-json".to_vec(),
                        }
                        .write(&mut stream)
                        .unwrap();
                    }
                }
            });

            let client = SocketClient::connect_endpoint(endpoint).await.unwrap();
            let result = if index == 0 {
                client
                    .session_send(SessionSendArgs {
                        caller: SessionCaller::Operator { session_id: None },
                        session_id: "01S00000000000000000000001".into(),
                        started_at: chrono::Utc::now(),
                        payload: SessionSendPayload::Text("once".into()),
                    })
                    .await
            } else {
                client
                    .session_send_key(SessionSendKeyArgs {
                        caller: SessionCaller::Operator { session_id: None },
                        session_id: "01S00000000000000000000001".into(),
                        started_at: chrono::Utc::now(),
                        key: "Enter".into(),
                    })
                    .await
            };
            server.join().unwrap();

            assert_eq!(
                writes_seen.load(Ordering::Acquire),
                1,
                "write must be dispatched exactly once (case {index})"
            );
            assert!(
                matches!(result, Ok(Err(SessionOpError::Unknown(_)))),
                "lost/corrupt reply after dispatch must map to SessionOpError::Unknown (exit 1), never NotRunning (exit 3); got {result:?}"
            );

            // A subsequent call on the already-closed transport fails PRE-dispatch as NotRunning (exit 3).
            let second = client
                .session_send_key(SessionSendKeyArgs {
                    caller: SessionCaller::Operator { session_id: None },
                    session_id: "01S00000000000000000000001".into(),
                    started_at: chrono::Utc::now(),
                    key: "Enter".into(),
                })
                .await;
            assert_eq!(second, Err(ClientError::NotRunning));
        }
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    use runner_core::protocol::{ClientError as ProtocolError, Request, Response, Transport};

    struct Cursor;
    impl Transport for Cursor {
        fn call(&self, request: Request) -> Result<Response, ProtocolError> {
            let Request::mission_read_cursor { mission_id, handle } = request else {
                panic!("wrong request")
            };
            assert_eq!((mission_id.as_str(), handle.as_str()), ("m", "coder"));
            Ok(Response::mission_read_cursor(Ok(Some(
                runner_core::protocol::MissionReadCursor {
                    start_offset: 123,
                    ack_id: Some("ack".into()),
                    ack_offset: 456,
                },
            ))))
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            panic!("read-only query does not subscribe")
        }
    }
    #[cfg(unix)]
    #[test]
    fn cursor_query_uses_existing_socket_and_missing_or_unavailable_cursor_falls_back() {
        use wire::Frame;
        let dir = tempfile::tempdir().unwrap();
        let endpoint = IpcEndpoint(dir.path().join("cursor.sock"));
        assert!(mission_read_cursor_at(&endpoint, "m", "coder").is_none());
        assert!(!endpoint.0.exists());
        let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let hello: wire::Hello = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(hello.exe_sha256.is_empty());
            Frame::json(
                wire::WELCOME,
                &wire::Welcome {
                    exe_sha256: "existing".into(),
                    pid: 1,
                    started_at: "now".into(),
                    app_clients: 0,
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
            let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
            assert!(
                matches!(call.request, Request::mission_read_cursor { mission_id, handle } if mission_id == "m" && handle == "coder")
            );
            Frame::json(
                wire::RESPONSE,
                &wire::Reply {
                    id: call.id,
                    response: Response::mission_read_cursor(Ok(None)),
                },
            )
            .unwrap()
            .write(&mut stream)
            .unwrap();
        });
        assert!(mission_read_cursor_at(&endpoint, "m", "coder").is_none());
        server.join().unwrap();
    }

    #[test]
    fn cursor_query_uses_typed_cli_adapter() {
        let client = DaemonClient::new(std::sync::Arc::new(Cursor));
        let result = call_daemon(
            &client,
            "mission_read_cursor",
            json!({"mission_id":"m","handle":"coder"}),
        )
        .unwrap();
        assert_eq!(
            result.value,
            json!({"start_offset":123,"ack_id":"ack","ack_offset":456})
        );
    }

    #[cfg(unix)]
    #[test]
    fn title_query_reads_existing_socket_and_falls_back_on_missing_blank_or_error() {
        use runner_core::protocol::{Mission, MissionStatus};
        use wire::Frame;

        let dir = tempfile::tempdir().unwrap();
        let missing = IpcEndpoint(dir.path().join("missing.sock"));
        assert_eq!(mission_title_at(&missing, "m"), None);
        assert!(!missing.0.exists());

        let mission = |title: &str| Mission {
            id: "m".into(),
            crew_id: None,
            project_id: None,
            title: title.into(),
            status: MissionStatus::Running,
            goal_override: None,
            cwd: None,
            started_at: chrono::Utc::now(),
            stopped_at: None,
            pinned_at: None,
            archived_at: None,
            linked_chat: None,
        };

        for (index, (reply, expected)) in [
            (Ok(mission("  Fix login  ")), Some("Fix login")),
            (Ok(mission("   ")), None),
            (Err(ProtocolError::msg("mission does not exist")), None),
        ]
        .into_iter()
        .enumerate()
        {
            let endpoint = IpcEndpoint(dir.path().join(format!("title-{index}.sock")));
            let listener = std::os::unix::net::UnixListener::bind(&endpoint.0).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let hello: wire::Hello = Frame::read(&mut stream).unwrap().decode().unwrap();
                assert!(hello.exe_sha256.is_empty());
                Frame::json(
                    wire::WELCOME,
                    &wire::Welcome {
                        exe_sha256: "existing".into(),
                        pid: 1,
                        started_at: "now".into(),
                        app_clients: 0,
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
                let call: wire::Call = Frame::read(&mut stream).unwrap().decode().unwrap();
                assert!(matches!(call.request, Request::mission_get { id } if id == "m"));
                Frame::json(
                    wire::RESPONSE,
                    &wire::Reply {
                        id: call.id,
                        response: Response::mission_get(reply),
                    },
                )
                .unwrap()
                .write(&mut stream)
                .unwrap();
            });
            assert_eq!(
                mission_title_at(&endpoint, "m").as_deref(),
                expected,
                "case {index}"
            );
            server.join().unwrap();
        }
    }
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    struct NoCalls;
    impl runner_core::protocol::Transport for NoCalls {
        fn call(
            &self,
            _: runner_core::protocol::Request,
        ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError> {
            panic!("remote tools must never reach the daemon through runner call");
        }
        fn subscribe(&self) -> Box<dyn EventSubscription> {
            panic!("no subscription expected");
        }
    }
    #[test]
    fn generic_call_has_no_remote_requests() {
        let client = DaemonClient::new(std::sync::Arc::new(NoCalls));
        for name in [
            "remote_request",
            "remote_overview",
            "remote_computers",
            "remote_follow",
            "remote_take_control",
            "remote_claim_control",
            "remote_status",
            "remote_enroll_start",
            "remote_enroll_confirm",
            "remote_enroll_cancel",
            "remote_set_paused",
            "remote_set_lan",
            "remote_set_tailscale",
            "remote_tailscale_probe",
            "remote_set_tailscale_admission",
            "remote_disable_tailscale_admission",
            "remote_tailscale_preview",
            "remote_tailscale_confirm",
            "remote_tailscale_cancel",
            "remote_set_route_priority",
            "remote_set_computer_routes",
            "remote_save_computer_endpoint",
            "remote_import_computer_routes",
            "remote_test_computer_endpoint",
            "remote_cancel_computer_endpoint_test",
            "remote_retry_computer_route",
            "remote_retry",
            "remote_logout",
            "remote_trust",
            "remote_set_pin",
            "remote_unlock_pin",
            "remote_pair",
            "remote_pair_open",
            "remote_pair_close",
            "remote_pair_link",
            "remote_revoke_device",
            "remote_revoke_device_with_coverage",
            "remote_device_matches",
            "remote_reset_identity",
        ]
        .into_iter()
        .chain(runner_core::companion::ActionRequest::NAMES.iter().copied())
        {
            assert!(
                matches!(call_daemon(&client, name, json!({})), Err(ClientError::Refused(message)) if message == "tool not found")
            );
        }
    }

    #[test]
    fn generic_call_rejects_scoped_session_ops_and_forged_caller_fields() {
        let client = DaemonClient::new(std::sync::Arc::new(NoCalls));
        for name in [
            "session_list_scoped",
            "session_list_scoped_v2",
            "session_start_scoped",
            "session_show_scoped",
            "session_stop_scoped",
            "session_resume_scoped",
            "session_restart_scoped",
            "session_archive_scoped",
            "session_unarchive_scoped",
            "session_rename_scoped",
            "session_pin_scoped",
            "session_fork_scoped",
            "mission_link_scoped",
            "session_resolve_live",
            "session_capture",
            "session_send",
            "session_send_key",
        ] {
            let err = call_daemon(
                &client,
                name,
                json!({
                    "session_id": "01S1",
                }),
            )
            .unwrap_err();
            assert_eq!(err, ClientError::Refused("tool not found".into()), "{name}");
        }
        for name in [
            "session_list",
            "session_get",
            "session_stop",
            "mission_link",
            "role_list",
        ] {
            let forged = call_daemon(&client, name, json!({ "caller": { "kind": "operator" } }))
                .unwrap_err();
            assert!(
                matches!(forged, ClientError::Refused(ref msg) if msg.contains("caller")),
                "{name}: {forged:?}"
            );
        }
    }

    #[test]
    fn explicit_target_override_uses_distinct_request_rejected_by_pre_988_decoder() {
        use std::sync::{Arc, Mutex};

        // Mirrors a pre-#988 runnerd wire decoder that only recognizes the legacy
        // variants and ignores unknown JSON fields inside their payloads.
        #[derive(Debug, serde::Deserialize)]
        #[allow(non_camel_case_types, dead_code)]
        enum Pre988Request {
            session_start_chat { args: serde_json::Value },
            mission_add_role { input: serde_json::Value },
        }

        struct LegacyDecoderTransport {
            seen_methods: Mutex<Vec<String>>,
        }
        impl runner_core::protocol::Transport for LegacyDecoderTransport {
            fn call(
                &self,
                request: runner_core::protocol::Request,
            ) -> Result<runner_core::protocol::Response, runner_core::protocol::ClientError>
            {
                let wire = serde_json::to_string(&request).unwrap();
                self.seen_methods
                    .lock()
                    .unwrap()
                    .push(request.method_name().to_owned());
                if serde_json::from_str::<Pre988Request>(&wire).is_err() {
                    return Err(runner_core::protocol::ClientError::msg(
                        runner_core::protocol::wire::PROTOCOL_MISMATCH,
                    ));
                }
                match request {
                    runner_core::protocol::Request::session_start_chat { .. } => {
                        Ok(runner_core::protocol::Response::session_start_chat(Ok(
                            runner_core::protocol::session::StartDirectSessionOutput {
                                session: runner_core::protocol::session::SpawnedSession {
                                    id: "s1".into(),
                                    mission_id: None,
                                    role_id: None,
                                    handle: "codex".into(),
                                    pid: None,
                                },
                                project_id: None,
                                cwd: None,
                            },
                        )))
                    }
                    runner_core::protocol::Request::mission_add_role { .. } => {
                        Ok(runner_core::protocol::Response::mission_add_role(Ok(
                            runner_core::protocol::mission::MissionRoleChange {
                                mission_id: "m1".into(),
                                handle: "coder".into(),
                                session_id: "s2".into(),
                            },
                        )))
                    }
                    other => panic!("unexpected legacy request: {other:?}"),
                }
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                panic!("no subscription expected");
            }
        }

        let transport = Arc::new(LegacyDecoderTransport {
            seen_methods: Mutex::new(Vec::new()),
        });
        let client = DaemonClient::new(transport.clone());

        // Omitted `--target` uses legacy wire ops and succeeds on a pre-#988 daemon.
        assert!(call_daemon(
            &client,
            "session_start_direct",
            json!({ "runtime": "codex" }),
        )
        .is_ok());
        assert!(call_daemon(
            &client,
            "mission_add_role",
            json!({ "mission_id": "m1", "role_id": "r1" }),
        )
        .is_ok());

        // Explicit `--target wsl` (`wsl2`) or `--target native` uses the new wire op and
        // is rejected by the pre-#988 decoder instead of silently running natively.
        for target in ["wsl2", "native"] {
            let chat_err = call_daemon(
                &client,
                "session_start_direct",
                json!({ "runtime": "codex", "execution_target": target }),
            )
            .unwrap_err();
            assert!(
                matches!(chat_err, ClientError::Refused(ref msg) if msg == runner_core::protocol::wire::PROTOCOL_MISMATCH),
                "target={target}: {chat_err:?}"
            );

            let role_err = call_daemon(
                &client,
                "mission_add_role",
                json!({ "mission_id": "m1", "role_id": "r1", "execution_target": target }),
            )
            .unwrap_err();
            assert!(
                matches!(role_err, ClientError::Refused(ref msg) if msg == runner_core::protocol::wire::PROTOCOL_MISMATCH),
                "target={target}: {role_err:?}"
            );
        }

        assert_eq!(
            *transport.seen_methods.lock().unwrap(),
            vec![
                "session_start_chat",
                "mission_add_role",
                "session_start_chat_with_target",
                "mission_add_role_with_target",
                "session_start_chat_with_target",
                "mission_add_role_with_target",
            ]
        );
    }
}
