use std::future::Future;
use std::pin::Pin;

use super::*;

pub(super) const WAIT_EXIT_SETTLED: i32 = 0;
pub(super) const WAIT_EXIT_NEEDS_YOU: i32 = 10;
pub(super) const WAIT_EXIT_FAILED: i32 = 11;
pub(super) const WAIT_EXIT_INTERRUPTED_OR_ENDED: i32 = 12;
pub(super) const WAIT_EXIT_TIMEOUT: i32 = 13;
pub(super) const WAIT_EXIT_SIGINT: i32 = 130;

// Tokio converts Instant deadlines into u64 milliseconds with up to +1ms rounding;
// reject only durations that genuinely overflow either the OS clock or Tokio's tick range.
const MAX_TIMER_TICK_MS: u128 = (u64::MAX - 2) as u128;

pub(super) fn parse_duration(input: &str) -> Result<Duration, CliError> {
    if input.is_empty() {
        return Err(CliError::usage(
            "runner mission wait: --timeout must not be empty (expected e.g. 30s, 5m, 1h30m, 500ms)",
        ));
    }
    let bytes = input.as_bytes();
    let mut index = 0;
    let mut total = Duration::ZERO;
    let mut seen = [false; 4];
    while index < bytes.len() {
        let digits_start = index;
        let mut value: u64 = 0;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            let digit = u64::from(bytes[index] - b'0');
            value = value
                .checked_mul(10)
                .and_then(|acc| acc.checked_add(digit))
                .ok_or_else(|| {
                    CliError::usage(format!(
                        "runner mission wait: invalid --timeout {input:?}: duration overflows"
                    ))
                })?;
            index += 1;
        }
        if index == digits_start {
            return Err(CliError::usage(format!(
                "runner mission wait: invalid --timeout {input:?}: expected positive duration with units ms, s, m, or h"
            )));
        }
        let unit_start = index;
        while index < bytes.len() && !bytes[index].is_ascii_digit() {
            index += 1;
        }
        let unit = &input[unit_start..index];
        let (unit_idx, part) = match unit {
            "" => {
                return Err(CliError::usage(format!(
                    "runner mission wait: invalid --timeout {input:?}: missing unit (expected ms, s, m, or h)"
                )));
            }
            "ms" => (0, Duration::from_millis(value)),
            "s" => (1, Duration::from_secs(value)),
            "m" => (
                2,
                value
                    .checked_mul(60)
                    .map(Duration::from_secs)
                    .ok_or_else(|| {
                        CliError::usage(format!(
                            "runner mission wait: invalid --timeout {input:?}: duration overflows"
                        ))
                    })?,
            ),
            "h" => (
                3,
                value
                    .checked_mul(3600)
                    .map(Duration::from_secs)
                    .ok_or_else(|| {
                        CliError::usage(format!(
                            "runner mission wait: invalid --timeout {input:?}: duration overflows"
                        ))
                    })?,
            ),
            other => {
                return Err(CliError::usage(format!(
                    "runner mission wait: invalid --timeout {input:?}: unknown unit {other:?} (expected ms, s, m, or h)"
                )));
            }
        };
        if seen[unit_idx] {
            return Err(CliError::usage(format!(
                "runner mission wait: invalid --timeout {input:?}: duplicate unit {unit:?}"
            )));
        }
        seen[unit_idx] = true;
        total = total.checked_add(part).ok_or_else(|| {
            CliError::usage(format!(
                "runner mission wait: invalid --timeout {input:?}: duration overflows"
            ))
        })?;
    }
    if total.is_zero() {
        return Err(CliError::usage(format!(
            "runner mission wait: invalid --timeout {input:?}: duration must be greater than zero"
        )));
    }
    let representable = total.as_millis() <= MAX_TIMER_TICK_MS
        && std::time::Instant::now()
            .checked_add(total)
            .and_then(|deadline| deadline.checked_add(Duration::from_millis(1)))
            .is_some();
    if !representable {
        return Err(CliError::usage(format!(
            "runner mission wait: invalid --timeout {input:?}: duration overflows"
        )));
    }
    Ok(total)
}

pub(super) async fn resolve_wait_mission(
    client: &impl Caller,
    target: &str,
) -> Result<String, CliError> {
    match resolve_prefix(client, "mission", "mission_list", target).await {
        Ok(id) => Ok(id),
        Err(error) if error.code == 2 && is_valid_full_mission_id(target) => {
            call(client, "mission_get", json!({"id": target})).await?;
            Ok(target.to_owned())
        }
        Err(error) => Err(error),
    }
}

fn is_valid_full_mission_id(target: &str) -> bool {
    ulid::Ulid::from_string(target).is_ok()
        && matches!(target.as_bytes().first(), Some(b'0'..=b'7'))
}

pub(super) fn wait_exit_code(snapshot: &Value) -> Option<i32> {
    let mission = snapshot.get("mission").unwrap_or(&Value::Null);
    let archived = mission
        .get("archived_at")
        .is_some_and(|value| !value.is_null());
    if archived {
        return Some(ended_exit_code(snapshot));
    }
    match field(snapshot, "phase") {
        Some("settled") => Some(WAIT_EXIT_SETTLED),
        Some("needs_you") => Some(WAIT_EXIT_NEEDS_YOU),
        Some("failed") => Some(WAIT_EXIT_FAILED),
        Some("interrupted") => Some(WAIT_EXIT_INTERRUPTED_OR_ENDED),
        Some("ended") => Some(ended_exit_code(snapshot)),
        Some("working") => None,
        Some(_) => None,
        None => match field(mission, "status") {
            None | Some("running") => None,
            Some(_) => Some(ended_exit_code(snapshot)),
        },
    }
}

fn ended_exit_code(snapshot: &Value) -> i32 {
    if has_crashed_sessions(snapshot) {
        WAIT_EXIT_FAILED
    } else {
        WAIT_EXIT_INTERRUPTED_OR_ENDED
    }
}

fn has_crashed_sessions(snapshot: &Value) -> bool {
    snapshot
        .get("crashed_session_count")
        .and_then(Value::as_u64)
        .is_some_and(|count| count > 0)
        || snapshot
            .get("sessions")
            .and_then(Value::as_array)
            .is_some_and(|sessions| {
                sessions
                    .iter()
                    .any(|session| field(session, "status") == Some("crashed"))
            })
}

pub(super) fn is_wait_trigger(event: &ClientEvent, mission_id: &str) -> bool {
    let target = event.payload.get("mission_id").and_then(Value::as_str);
    if target.is_some_and(|id| id != mission_id) {
        return false;
    }
    matches!(
        event.name.as_str(),
        "mission/changed"
            | "session/exit"
            | "session/updated"
            | "session/spawned"
            | "session/archived"
    )
}

pub(super) async fn run_mission_wait(
    mission: &str,
    timeout: Option<Duration>,
) -> Result<CommandOutcome, CliError> {
    // Poll the Ctrl-C future first so the OS interrupt handler is armed before
    // connecting or resolving the mission reference.
    let (response, code) = with_wait_ctrl_c(tokio::signal::ctrl_c(), async {
        let client = SocketClient::connect().await?;
        let mission_id = resolve_wait_mission(&client, mission).await?;
        wait_mission_inner(&client, &mission_id, timeout).await
    })
    .await?;
    Ok(CommandOutcome::Output {
        response,
        code,
        remote_host: None,
    })
}

#[cfg(test)]
pub(super) async fn wait_mission_until<F>(
    client: &impl Caller,
    mission_id: &str,
    timeout: Option<Duration>,
    shutdown: F,
) -> Result<(ToolResponse, i32), CliError>
where
    F: Future<Output = std::io::Result<()>>,
{
    with_wait_ctrl_c(shutdown, wait_mission_inner(client, mission_id, timeout)).await
}

async fn with_wait_ctrl_c<F, W>(shutdown: F, work: W) -> Result<(ToolResponse, i32), CliError>
where
    F: Future<Output = std::io::Result<()>>,
    W: Future<Output = Result<(ToolResponse, i32), CliError>>,
{
    tokio::pin!(shutdown);
    tokio::select! {
        biased;
        signal = &mut shutdown => Err(handle_wait_ctrl_c(signal)),
        result = work => result,
    }
}

async fn wait_mission_inner(
    client: &impl Caller,
    mission_id: &str,
    timeout: Option<Duration>,
) -> Result<(ToolResponse, i32), CliError> {
    let deadline_at = match timeout {
        Some(duration) => Some(
            tokio::time::Instant::now()
                .checked_add(duration)
                .filter(|at| at.checked_add(Duration::from_millis(1)).is_some())
                .ok_or_else(|| {
                    CliError::usage("runner mission wait: invalid --timeout: duration overflows")
                })?,
        ),
        None => None,
    };
    let deadline_sleep = deadline_at.map(tokio::time::sleep_until);
    tokio::pin!(deadline_sleep);

    // Subscribe before reading the initial snapshot so no transition is missed.
    let mut subscription = client.subscribe();
    let initial = wait_call(client, "mission_status", json!({"id": mission_id})).await?;
    if let Some(code) = wait_exit_code(&initial.value) {
        return Ok((initial, code));
    }
    if deadline_at.is_some_and(|at| tokio::time::Instant::now() >= at) {
        return Ok((initial, WAIT_EXIT_TIMEOUT));
    }

    loop {
        let timed_out = tokio::select! {
            biased;
            () = wait_deadline(deadline_sleep.as_mut().as_pin_mut()) => true,
            trigger = next_wait_trigger(&mut subscription, mission_id) => {
                trigger?;
                false
            }
        };
        // On a trigger or timeout, finish one bounded status read so the output
        // carries the latest snapshot and honors any transition that just landed.
        let snapshot = wait_call(client, "mission_status", json!({"id": mission_id})).await?;
        if let Some(code) = wait_exit_code(&snapshot.value) {
            return Ok((snapshot, code));
        }
        if timed_out || deadline_at.is_some_and(|at| tokio::time::Instant::now() >= at) {
            return Ok((snapshot, WAIT_EXIT_TIMEOUT));
        }
    }
}

async fn next_wait_trigger(
    subscription: &mut Box<dyn EventSubscription>,
    mission_id: &str,
) -> Result<(), CliError> {
    loop {
        match subscription.recv().await {
            Ok(event) if event.name == "daemon/disconnected" => {
                return Err(ClientError::NotRunning.into());
            }
            Ok(event) if is_wait_trigger(&event, mission_id) => return Ok(()),
            Ok(_) => {}
            Err(EventError::Lagged(_)) => return Ok(()),
            Err(EventError::Closed) => return Err(ClientError::NotRunning.into()),
        }
    }
}

async fn wait_call(
    client: &impl Caller,
    tool: &str,
    args: Value,
) -> Result<ToolResponse, CliError> {
    tokio::time::timeout(FEED_REQUEST_TIMEOUT, call(client, tool, args))
        .await
        .map_err(|_| CliError {
            code: 1,
            message: "runner mission wait: request timed out; Runner may still be running".into(),
        })?
}

async fn wait_deadline(deadline: Option<Pin<&mut tokio::time::Sleep>>) {
    match deadline {
        Some(sleep) => sleep.await,
        None => std::future::pending().await,
    }
}

fn handle_wait_ctrl_c(result: std::io::Result<()>) -> CliError {
    match result {
        Ok(()) => CliError {
            code: WAIT_EXIT_SIGINT,
            message: "runner mission wait: interrupted".into(),
        },
        Err(error) => CliError {
            code: 1,
            message: format!("runner mission wait: Ctrl-C handler failed: {error}"),
        },
    }
}
