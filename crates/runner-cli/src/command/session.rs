use runner_core::protocol::{SessionCaller, SessionCaptureArgs};

use super::*;

pub(super) fn validate_session_command(
    command: &SessionCommand,
    quiet: bool,
    context: &BusContext,
    session: Option<&str>,
) -> Result<(), CliError> {
    match command {
        SessionCommand::List {
            project,
            mission,
            tab,
            ..
        } => {
            if let Some(project) = project.as_deref() {
                if project.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session list: --project must not be empty",
                    ));
                }
            }
            if let Some(mission) = mission.as_deref() {
                if mission.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session list: --mission must not be empty",
                    ));
                }
            }
            if let Some(tab) = tab.as_deref() {
                if tab.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session list: --tab must not be empty",
                    ));
                }
                if tab == "here" {
                    if matches!(context, BusContext::Mission(_)) {
                        return Err(CliError::usage(
                            "runner session list: --tab here is not available inside a mission",
                        ));
                    }
                    if session.is_none_or(|id| id.trim().is_empty()) {
                        return Err(CliError::usage(
                            "runner session list: --tab here requires RUNNER_SESSION_ID",
                        ));
                    }
                }
            }
            Ok(())
        }
        SessionCommand::Capture {
            session: target,
            lines,
            ..
        } => {
            if quiet {
                return Err(CliError::usage(
                    "runner session capture: -q is not supported",
                ));
            }
            validate_live_session_ref("runner session capture", target)?;
            if *lines == Some(0) {
                return Err(CliError::usage(
                    "runner session capture: --lines must be greater than zero",
                ));
            }
            Ok(())
        }
        SessionCommand::Show { session: None } => {
            if session.is_none_or(|id| id.trim().is_empty()) {
                return Err(CliError::usage(
                    "runner: a session reference is required outside a session",
                ));
            }
            Ok(())
        }
        SessionCommand::Show {
            session: Some(session),
        }
        | SessionCommand::Stop { session }
        | SessionCommand::Archive { session, .. }
        | SessionCommand::Resume { session }
        | SessionCommand::Restart { session } => {
            if session.trim().is_empty() {
                return Err(CliError::usage("session reference must not be empty"));
            }
            Ok(())
        }
    }
}

fn validate_live_session_ref(command: &str, target: &str) -> Result<(), CliError> {
    if target.trim().is_empty() {
        return Err(CliError::usage(format!(
            "{command}: session reference must not be empty"
        )));
    }
    if runner_core::remote::terminal_target(target).is_some() || target.starts_with("remote:") {
        return Err(CliError::usage(format!(
            "{command}: remote session targets are not supported: {target}"
        )));
    }
    Ok(())
}

pub(super) fn session_caller(
    context: &BusContext,
    session: Option<&str>,
) -> Result<SessionCaller, CliError> {
    match context {
        BusContext::OffBus => Ok(SessionCaller::Operator {
            session_id: session.map(str::to_owned),
        }),
        BusContext::Mission(mission) => Ok(SessionCaller::Mission {
            mission_id: mission.mission_id.clone(),
            handle: mission.handle.clone(),
            session_id: session.map(str::to_owned),
        }),
        BusContext::Partial { missing } => Err(CliError::usage(format!(
            "runner: missing required env var(s): {}",
            missing.join(", ")
        ))),
    }
}

pub(super) async fn run_session(
    client: &impl Caller,
    command: &SessionCommand,
    context: &BusContext,
    caller_session: Option<&str>,
) -> Result<ToolResponse, CliError> {
    match command {
        SessionCommand::List { .. } => {
            let Some(filter) = command.list_filter() else {
                return call(client, "session_list", json!({})).await;
            };
            let caller = session_caller(context, caller_session)?;
            let entries = client.session_list_scoped(caller, filter).await?;
            let value = serde_json::to_value(entries).map_err(|error| CliError {
                code: 1,
                message: error.to_string(),
            })?;
            response(value)
        }
        SessionCommand::Capture {
            session,
            history,
            lines,
            format,
            trim,
            unwrap,
        } => {
            validate_live_session_ref("runner session capture", session)?;
            if *lines == Some(0) {
                return Err(CliError::usage(
                    "runner session capture: --lines must be greater than zero",
                ));
            }
            let caller = session_caller(context, caller_session)?;
            let target = client.session_resolve_live(caller.clone(), session).await?;
            let output = client
                .session_capture(SessionCaptureArgs {
                    caller,
                    session_id: target.session_id,
                    started_at: target.started_at,
                    history: *history,
                    lines: *lines,
                    format: (*format).into(),
                    trim: *trim,
                    unwrap: *unwrap,
                })
                .await?;
            let value = serde_json::to_value(output).map_err(|error| CliError {
                code: 1,
                message: error.to_string(),
            })?;
            response(value)
        }
        SessionCommand::Show { session } => {
            let session_id =
                resolve_session_arg(client, session.as_deref(), caller_session).await?;
            call(client, "session_get", json!({"session_id": session_id})).await
        }
        SessionCommand::Stop { session } => {
            let session_id = resolve_session(client, session).await?;
            call(client, "session_stop", json!({"session_id": session_id})).await
        }
        SessionCommand::Archive {
            session,
            with_missions,
        } => {
            let session_id = resolve_session(client, session).await?;
            let args = if *with_missions {
                json!({"session_id": session_id, "with_missions": true})
            } else {
                json!({"session_id": session_id})
            };
            call(client, "session_archive", args).await
        }
        SessionCommand::Resume { session } | SessionCommand::Restart { session } => {
            let id = resolve_session(client, session).await?;
            let tool = if matches!(command, SessionCommand::Resume { .. }) {
                "session_resume"
            } else {
                "session_restart"
            };
            call(client, tool, json!({"session_id": id})).await
        }
    }
}
