use runner_core::protocol::{
    parse_key_chord, validate_text_input, SessionCaller, SessionCaptureArgs, SessionRawBytes,
    SessionSendArgs, SessionSendKeyArgs, SessionSendPayload, INPUT_MAX_BYTES,
};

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
        SessionCommand::Send {
            session: target,
            text,
            stdin,
            raw,
        } => {
            validate_live_session_ref("runner session send", target)?;
            if *raw && !*stdin {
                return Err(CliError::usage(
                    "runner session send: --raw requires --stdin",
                ));
            }
            match (text.as_deref(), *stdin) {
                (Some(_), true) => Err(CliError::usage(
                    "runner session send: choose either positional text or --stdin",
                )),
                (None, false) => Err(CliError::usage(
                    "runner session send: provide text or --stdin",
                )),
                (Some(text), false) => {
                    validate_text_input(text)
                        .map_err(|err| CliError::usage(format!("runner session send: {err}")))?;
                    Ok(())
                }
                (None, true) => Ok(()),
            }
        }
        SessionCommand::SendKey {
            session: target,
            key,
        } => {
            validate_live_session_ref("runner session send-key", target)?;
            parse_key_chord(key)
                .map_err(|err| CliError::usage(format!("runner session send-key: {err}")))?;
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

pub(super) fn read_stdin_payload(
    mut reader: impl std::io::Read,
    raw: bool,
) -> Result<SessionSendPayload, CliError> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((INPUT_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            CliError::usage(format!(
                "runner session send: failed to read stdin: {error}"
            ))
        })?;
    if bytes.is_empty() {
        return Err(CliError::usage(
            "runner session send: input must not be empty",
        ));
    }
    if bytes.len() > INPUT_MAX_BYTES {
        return Err(CliError::usage(format!(
            "runner session send: input exceeds the {} MiB limit",
            INPUT_MAX_BYTES / (1024 * 1024)
        )));
    }
    if raw {
        Ok(SessionSendPayload::Raw(SessionRawBytes(bytes)))
    } else {
        let text = String::from_utf8(bytes).map_err(|_| {
            CliError::usage(
                "runner session send: stdin is not valid UTF-8; use --raw --stdin for raw bytes",
            )
        })?;
        validate_text_input(&text)
            .map_err(|err| CliError::usage(format!("runner session send: {err}")))?;
        Ok(SessionSendPayload::Text(text))
    }
}

pub(super) fn map_write_resolve_error(error: CliError) -> CliError {
    if error.code == 1
        && !error.message.starts_with("refused  ")
        && !error.message.starts_with("unknown  ")
    {
        CliError {
            code: 1,
            message: format!("refused  {}", error.message),
        }
    } else {
        error
    }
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
    run_session_with_stdin(
        client,
        command,
        context,
        caller_session,
        std::io::stdin().lock(),
    )
    .await
}

pub(super) async fn run_session_with_stdin(
    client: &impl Caller,
    command: &SessionCommand,
    context: &BusContext,
    caller_session: Option<&str>,
    stdin: impl std::io::Read,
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
        SessionCommand::Send {
            session,
            text,
            stdin: from_stdin,
            raw,
        } => {
            validate_live_session_ref("runner session send", session)?;
            let payload = if *from_stdin {
                read_stdin_payload(stdin, *raw)?
            } else {
                let text = text.as_deref().ok_or_else(|| {
                    CliError::usage("runner session send: provide text or --stdin")
                })?;
                validate_text_input(text)
                    .map_err(|err| CliError::usage(format!("runner session send: {err}")))?;
                SessionSendPayload::Text(text.to_owned())
            };
            let caller = session_caller(context, caller_session)?;
            let target = client
                .session_resolve_live(caller.clone(), session)
                .await
                .map_err(map_write_resolve_error)?;
            let output = client
                .session_send(SessionSendArgs {
                    caller,
                    session_id: target.session_id,
                    started_at: target.started_at,
                    payload,
                })
                .await?;
            let value = serde_json::to_value(output).map_err(|error| CliError {
                code: 1,
                message: error.to_string(),
            })?;
            response(value)
        }
        SessionCommand::SendKey { session, key } => {
            validate_live_session_ref("runner session send-key", session)?;
            parse_key_chord(key)
                .map_err(|err| CliError::usage(format!("runner session send-key: {err}")))?;
            let caller = session_caller(context, caller_session)?;
            let target = client
                .session_resolve_live(caller.clone(), session)
                .await
                .map_err(map_write_resolve_error)?;
            let output = client
                .session_send_key(SessionSendKeyArgs {
                    caller,
                    session_id: target.session_id,
                    started_at: target.started_at,
                    key: key.clone(),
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
