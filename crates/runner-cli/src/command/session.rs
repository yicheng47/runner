use runner_core::protocol::{
    parse_key_chord, validate_text_input, ScopedSessionStartArgs, ScopedSessionStartTarget,
    SessionCaller, SessionCaptureArgs, SessionRawBytes, SessionSendArgs, SessionSendKeyArgs,
    SessionSendPayload, INPUT_MAX_BYTES,
};

use super::*;

pub(super) fn validate_session_command(
    command: &SessionCommand,
    quiet: bool,
    context: &BusContext,
    session: Option<&str>,
) -> Result<(), CliError> {
    validate_session_command_for_node(command, quiet, context, session, true)
}

pub(super) fn validate_session_command_for_node(
    command: &SessionCommand,
    quiet: bool,
    context: &BusContext,
    session: Option<&str>,
    is_local_node: bool,
) -> Result<(), CliError> {
    match command {
        SessionCommand::Start {
            role,
            runtime,
            shell,
            model,
            effort,
            speed,
            target,
            prompt,
            prompt_file,
            ..
        } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session start is for the person or an external operator; ask the person to start a session",
                ));
            }
            let selected =
                usize::from(role.is_some()) + usize::from(runtime.is_some()) + usize::from(*shell);
            if selected != 1 {
                return Err(CliError::usage(
                    "runner session start requires exactly one role, --runtime, or --shell",
                ));
            }
            let is_shell = *shell
                || runtime
                    .as_deref()
                    .is_some_and(|rt| rt.trim().eq_ignore_ascii_case("shell"));
            if is_shell {
                if model.is_some()
                    || effort.is_some()
                    || speed.is_some()
                    || target.is_some()
                    || prompt.is_some()
                    || prompt_file.is_some()
                {
                    return Err(CliError::usage(
                        "runner session start: --model, --effort, --speed, --target, --prompt, and --prompt-file cannot be used with --shell or --runtime shell",
                    ));
                }
                return Ok(());
            }
            if prompt.is_some() && prompt_file.is_some() {
                return Err(CliError::usage(
                    "runner session start: choose either --prompt or --prompt-file",
                ));
            }
            if is_local_node {
                if let Some(runtime) = runtime.as_deref() {
                    runtime_command(runtime)?;
                }
                validate_target(*target)?;
            } else {
                if let Some(runtime) = runtime.as_deref() {
                    if runtime.trim().is_empty() {
                        return Err(CliError::usage(
                            "runner session start: --runtime must not be empty",
                        ));
                    }
                }
                if let Some(role) = role.as_deref() {
                    let clean = role.trim().strip_prefix('@').unwrap_or(role.trim());
                    if clean.is_empty() {
                        return Err(CliError::usage(
                            "runner session start: role reference must not be empty",
                        ));
                    }
                }
            }
            if let Some(inline) = prompt.as_deref() {
                if inline.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session start: --prompt must not be blank",
                    ));
                }
            }
            Ok(())
        }
        SessionCommand::List {
            live,
            kind,
            project,
            mission,
            tab,
            archived,
            ..
        } => {
            if *archived {
                if matches!(context, BusContext::Mission(_)) {
                    return Err(CliError::usage(
                        "runner session list: --archived is not available inside a mission",
                    ));
                }
                if *live {
                    return Err(CliError::usage(
                        "runner session list: --archived cannot be combined with --live",
                    ));
                }
                if mission.is_some() {
                    return Err(CliError::usage(
                        "runner session list: --archived cannot be combined with --mission",
                    ));
                }
                if tab.is_some() {
                    return Err(CliError::usage(
                        "runner session list: --archived cannot be combined with --tab",
                    ));
                }
                if kind.is_some_and(|kind| kind != SessionKindArg::Chat) {
                    return Err(CliError::usage(
                        "runner session list: --archived only applies to chat sessions",
                    ));
                }
            }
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
            validate_session_ref("runner session capture", target)?;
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
            validate_session_ref("runner session send", target)?;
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
            validate_session_ref("runner session send-key", target)?;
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
        } => validate_session_ref("runner session show", session),
        SessionCommand::Stop { session } => validate_session_ref("runner session stop", session),
        SessionCommand::Resume { session } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session resume is for the person or an external operator; ask the person to resume a session",
                ));
            }
            validate_session_ref("runner session resume", session)
        }
        SessionCommand::Restart { session } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session restart is for the person or an external operator; ask the person to restart a session",
                ));
            }
            validate_session_ref("runner session restart", session)
        }
        SessionCommand::Archive { session, .. } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session archive is for the person or an external operator; ask the person to archive a session",
                ));
            }
            validate_session_ref("runner session archive", session)
        }
        SessionCommand::Unarchive { session } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session unarchive is for the person or an external operator; ask the person to unarchive a session",
                ));
            }
            validate_session_ref("runner session unarchive", session)
        }
        SessionCommand::Rename { session, title } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session rename is for the person or an external operator; ask the person to rename a session",
                ));
            }
            validate_session_ref("runner session rename", session)?;
            if title.trim().is_empty() {
                return Err(CliError::usage(
                    "runner session rename: title must not be blank",
                ));
            }
            Ok(())
        }
        SessionCommand::Pin { session } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session pin is for the person or an external operator; ask the person to pin a session",
                ));
            }
            validate_session_ref("runner session pin", session)
        }
        SessionCommand::Unpin { session } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session unpin is for the person or an external operator; ask the person to unpin a session",
                ));
            }
            validate_session_ref("runner session unpin", session)
        }
        SessionCommand::Fork { session, title } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner session fork is for the person or an external operator; ask the person to fork a session",
                ));
            }
            validate_session_ref("runner session fork", session)?;
            if let Some(title) = title.as_deref() {
                if title.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session fork: --title must not be blank",
                    ));
                }
            }
            Ok(())
        }
    }
}

pub(super) fn validate_session_ref(command: &str, target: &str) -> Result<(), CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage(format!(
            "{command}: session reference must not be empty"
        )));
    }
    if runner_core::remote::terminal_target(trimmed).is_some() || trimmed.starts_with("remote:") {
        return Err(CliError::usage(format!(
            "{command}: remote session targets are not supported: {trimmed}"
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

fn serialize_tool_response(value: impl serde::Serialize) -> Result<ToolResponse, CliError> {
    let value = serde_json::to_value(value).map_err(|error| CliError {
        code: 1,
        message: error.to_string(),
    })?;
    response(value)
}

pub(super) async fn run_session_with_stdin(
    client: &impl Caller,
    command: &SessionCommand,
    context: &BusContext,
    caller_session: Option<&str>,
    stdin: impl std::io::Read,
) -> Result<ToolResponse, CliError> {
    match command {
        SessionCommand::Start {
            role,
            runtime,
            shell,
            model,
            effort,
            speed,
            project,
            cwd,
            worktree,
            base,
            target,
            prompt,
            prompt_file,
        } => {
            validate_session_command(command, false, context, caller_session)?;
            let is_shell = *shell
                || runtime
                    .as_deref()
                    .is_some_and(|rt| rt.eq_ignore_ascii_case("shell"));
            let initial_prompt = if is_shell {
                None
            } else {
                match read_text_with_stdin(
                    prompt.as_deref(),
                    prompt_file.as_deref(),
                    "prompt",
                    stdin,
                )? {
                    Some(text) if text.trim().is_empty() => {
                        return Err(CliError::usage(
                            "runner session start: prompt must not be blank",
                        ));
                    }
                    other => other,
                }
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
            let worktree = worktree
                .as_ref()
                .map(|branch| runner_core::protocol::WorktreeSpec {
                    branch: branch.clone(),
                    base: base.clone(),
                });
            let speed = speed.and_then(|s| match s {
                SpeedArg::Inherit => None,
                SpeedArg::Standard => Some(runner_core::protocol::CodexSpeed::Standard),
                SpeedArg::Fast => Some(runner_core::protocol::CodexSpeed::Fast),
            });
            let execution_target = target.map(|t| match t {
                TargetArg::Native => runner_core::wsl_paths::TargetOverride::Native,
                TargetArg::Wsl => runner_core::wsl_paths::TargetOverride::Wsl2,
            });
            let start_target = if is_shell {
                ScopedSessionStartTarget::Shell
            } else if let Some(role) = role.as_deref() {
                let role_id = resolve_role(client, role).await?.id;
                ScopedSessionStartTarget::Role {
                    role_id,
                    model: model.clone(),
                    effort: effort.clone(),
                    speed,
                    initial_prompt,
                    execution_target,
                }
            } else {
                let raw_rt = runtime.as_deref().expect("validated exactly one target");
                let parsed_rt = runner_core::Runtime::parse(raw_rt)
                    .ok_or_else(|| CliError::usage(format!("unknown role runtime {raw_rt:?}")))?;
                ScopedSessionStartTarget::Runtime {
                    runtime: parsed_rt,
                    model: model.clone(),
                    effort: effort.clone(),
                    speed,
                    initial_prompt,
                    execution_target,
                }
            };
            let caller = session_caller(context, caller_session)?;
            let output = client
                .session_start_scoped(ScopedSessionStartArgs {
                    caller,
                    target: start_target,
                    project_id,
                    cwd,
                    worktree,
                    scope: None,
                    cols: None,
                    rows: None,
                })
                .await?;
            serialize_tool_response(output)
        }
        SessionCommand::List { .. } => {
            validate_session_command(command, false, context, caller_session)?;
            let filter = command.list_filter().expect("list command has filter");
            let caller = session_caller(context, caller_session)?;
            let entries = client.session_list_scoped_v2(caller, filter).await?;
            serialize_tool_response(entries)
        }
        SessionCommand::Show { session } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let detail = client
                .session_show_scoped(caller, session.as_deref())
                .await?;
            serialize_tool_response(detail)
        }
        SessionCommand::Capture {
            session,
            history,
            lines,
            format,
            trim,
            unwrap,
        } => {
            validate_session_ref("runner session capture", session)?;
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
            serialize_tool_response(output)
        }
        SessionCommand::Send {
            session,
            text,
            stdin: from_stdin,
            raw,
        } => {
            validate_session_ref("runner session send", session)?;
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
            serialize_tool_response(output)
        }
        SessionCommand::SendKey { session, key } => {
            validate_session_ref("runner session send-key", session)?;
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
            serialize_tool_response(output)
        }
        SessionCommand::Stop { session } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client.session_stop_scoped(caller, session).await?;
            serialize_tool_response(out)
        }
        SessionCommand::Resume { session } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client.session_resume_scoped(caller, session).await?;
            serialize_tool_response(out)
        }
        SessionCommand::Restart { session } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client.session_restart_scoped(caller, session).await?;
            serialize_tool_response(out)
        }
        SessionCommand::Archive {
            session,
            with_missions,
        } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client
                .session_archive_scoped(caller, session, *with_missions)
                .await?;
            serialize_tool_response(out)
        }
        SessionCommand::Unarchive { session } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client.session_unarchive_scoped(caller, session).await?;
            serialize_tool_response(out)
        }
        SessionCommand::Rename { session, title } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client
                .session_rename_scoped(caller, session, title.clone())
                .await?;
            serialize_tool_response(out)
        }
        SessionCommand::Pin { session } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client.session_pin_scoped(caller, session, true).await?;
            serialize_tool_response(out)
        }
        SessionCommand::Unpin { session } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client.session_pin_scoped(caller, session, false).await?;
            serialize_tool_response(out)
        }
        SessionCommand::Fork { session, title } => {
            validate_session_command(command, false, context, caller_session)?;
            let caller = session_caller(context, caller_session)?;
            let out = client
                .session_fork_scoped(caller, session, title.clone())
                .await?;
            serialize_tool_response(out)
        }
    }
}
