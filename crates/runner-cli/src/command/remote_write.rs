use super::*;
use runner_core::companion::ErrorCode;
use runner_core::protocol::{ClientError as DaemonError, RemoteDispatch};
use runner_core::remote;

pub(super) const HOST_REFUSED_ERROR: &str = "The remote computer refused the request.";
pub(super) const HOST_UNSERVED_ERROR: &str = "The host does not serve that request.";
pub(super) const ACCESSIBLE_FOLDER_ERROR: &str = "Choose an accessible folder on the host.";

enum Outcome<'a> {
    NotSubmitted(&'a ClientError),
    Unsent(&'a DaemonError),
    Refused(&'a DaemonError),
    Failed(&'a DaemonError),
    Partial,
    Unknown,
}

fn classify(error: &RemoteRequestError, combined_archive: bool) -> Outcome<'_> {
    let error = match error {
        RemoteRequestError::BeforeSubmission(error) => return Outcome::NotSubmitted(error),
        RemoteRequestError::NoReply(_) => return Outcome::Unknown,
        RemoteRequestError::Daemon(error) => error,
    };
    let validation = error.worktree_error.is_some() || error.version_gate.is_some();
    match error.remote_dispatch.as_deref() {
        Some(RemoteDispatch::Unsent) => Outcome::Unsent(error),
        Some(RemoteDispatch::PossiblyDispatched) => Outcome::Unknown,
        Some(RemoteDispatch::HostError(ErrorCode::Failed)) if combined_archive => Outcome::Partial,
        Some(RemoteDispatch::HostError(ErrorCode::Unrecognized(_))) => Outcome::Unknown,
        Some(RemoteDispatch::HostError(ErrorCode::Failed)) if !validation => Outcome::Failed(error),
        Some(RemoteDispatch::HostError(_)) => Outcome::Refused(error),
        None if !combined_archive && validation => Outcome::Refused(error),
        None => Outcome::Unknown,
    }
}

fn host_message(error: &DaemonError) -> String {
    if let Some(gate) = &error.version_gate {
        return gate.safe_remote_message();
    }
    if let Some(tree) = error.worktree_error() {
        return tree.safe_message();
    }
    if matches!(
        error.remote_dispatch.as_deref(),
        Some(RemoteDispatch::HostError(
            ErrorCode::UnknownRequest | ErrorCode::UnsupportedVersion
        ))
    ) {
        return HOST_UNSERVED_ERROR.into();
    }
    match error.message.as_str() {
        ACCESSIBLE_FOLDER_ERROR => ACCESSIBLE_FOLDER_ERROR.into(),
        "The project has running chats or missions." => error.message.clone(),
        message => runner_daemon::error::RoleRejection::safe_companion_message(message)
            .unwrap_or(HOST_REFUSED_ERROR)
            .into(),
    }
}

pub(super) fn write_error(
    node: &NodeSummary,
    action: &str,
    inspect: &str,
    error: RemoteRequestError,
) -> CliError {
    format_error(
        node,
        action,
        &format!("`{inspect}`"),
        classify(&error, false),
    )
}

pub(super) fn combined_archive_error(
    node: &NodeSummary,
    session: &str,
    error: RemoteRequestError,
) -> CliError {
    let host = format_cli_arg(&node.id);
    let inspect = format!(
        "`runner --node {host} session list --json` and `runner --node {host} mission list --json`"
    );
    let action = format!("archiving chat {session} with linked missions");
    let outcome = classify(&error, true);
    if matches!(outcome, Outcome::Unknown) {
        return CliError {
            code: 1,
            message: format!("The result of {action} on {} is unknown. The chat or some linked missions may already be archived. Inspect with {inspect}.", node.name),
        };
    }
    format_error(node, &action, &inspect, outcome)
}

fn format_error(node: &NodeSummary, action: &str, inspect: &str, outcome: Outcome<'_>) -> CliError {
    let host = &node.name;
    let message = match outcome {
        Outcome::NotSubmitted(error) => {
            return CliError {
                code: CliError::from(error.clone()).code,
                message: format!("No write was sent to {host} for {action}. The local daemon could not accept the request."),
            };
        }
        Outcome::Unsent(error) => {
            let reason = match error.message.as_str() {
                "Remote request timed out" => "The request expired before dispatch.",
                "Remote request queue is full" => "The remote request queue is full.",
                reason @ (remote::OUTGOING_TURNED_OFF_ERROR
                    | remote::WORKTREE_UNSUPPORTED_ERROR
                    | remote::CREWLESS_MISSION_UNSUPPORTED_ERROR
                    | remote::START_CHAT_PROMPT_UNSUPPORTED_ERROR
                    | remote::CREATE_TAB_UNSUPPORTED_ERROR
                    | remote::FEED_INCLUDE_ALL_UNSUPPORTED_ERROR
                    | remote::ANSWER_NOTE_UNSUPPORTED_ERROR
                    | remote::SLEEPING_ERROR) => reason,
                _ => "Check the connection and the host's supported features.",
            };
            format!("No write was sent to {host} for {action}. {reason}")
        }
        Outcome::Refused(error) => host_message(error),
        Outcome::Failed(error) => {
            let reason = host_message(error);
            format!("{host} reported a failure while {action}. {reason} Inspect with {inspect}.")
        }
        Outcome::Partial => format!(
            "{host} reported a failure while {action}. The archive may have partially completed. Inspect with {inspect}."
        ),
        Outcome::Unknown => format!(
            "The result of {action} on {host} is unknown. The change may have succeeded. Inspect with {inspect}."
        ),
    };
    CliError { code: 1, message }
}

pub(super) fn valid_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn malformed_reply(
    node: &NodeSummary,
    action: &str,
    inspect: &str,
    detail: &str,
) -> CliError {
    CliError {
        code: 1,
        message: format!(
            "{} returned an unexpected acknowledgment for {action} ({detail}). The change may have succeeded. Inspect with `{inspect}`.",
            node.name
        ),
    }
}

pub(super) fn ensure_null_reply(
    node: &NodeSummary,
    action: &str,
    inspect: &str,
    reply: &Value,
) -> Result<(), CliError> {
    if reply.is_null() {
        Ok(())
    } else {
        Err(malformed_reply(
            node,
            action,
            inspect,
            "expected null acknowledgment",
        ))
    }
}

#[cfg(test)]
pub(super) fn host_error(code: ErrorCode, message: &str) -> RemoteRequestError {
    RemoteRequestError::Daemon(Box::new(DaemonError {
        remote_dispatch: Some(Box::new(RemoteDispatch::HostError(code))),
        ..DaemonError::msg(message)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::protocol::{Runtime, RuntimeVersionGate};

    #[test]
    fn unknown_host_codes_and_version_text_cannot_supply_diagnostics() {
        let error = host_error(
            ErrorCode::Unrecognized("private".into()),
            HOST_UNSERVED_ERROR,
        );
        assert!(matches!(classify(&error, false), Outcome::Unknown));
        let gate = RuntimeVersionGate {
            runtime: Runtime::Codex,
            installed_version: "1.2.3\nprivate".into(),
            min_version: "2.0.0".into(),
        };
        let error = DaemonError {
            version_gate: Some(gate),
            ..DaemonError::msg("private")
        };
        assert!(!host_message(&error).contains("private"));
        assert!(host_message(&error).contains("Settings"));
    }
}
