use super::*;

pub(super) async fn run_ask(
    client: &impl Caller,
    args: &AskArgs,
    context: &BusContext,
) -> Result<ToolResponse, CliError> {
    let (mission_id, from) = match context {
        BusContext::Mission(env) => (env.mission_id.clone(), Some(env.handle.as_str())),
        _ => (
            resolve_scoped_mission(client, args.mission.as_deref(), context).await?,
            args.from.as_deref(),
        ),
    };
    let kind = if args.withdraw.is_some() {
        SignalKind::WithdrawQuestion
    } else {
        SignalKind::Ask
    };
    let payload = ask_payload(args)?;
    call(
        client,
        "mission_signal",
        mission_signal_args(&mission_id, kind, payload, from),
    )
    .await
}

pub(super) fn ask_payload(args: &AskArgs) -> Result<Value, CliError> {
    let reason = args
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if args.withdraw.is_some() || args.replaces.is_some() {
        if reason.is_none() {
            return Err(CliError::usage(
                "runner ask: a nonempty --reason is required",
            ));
        }
    } else if args.reason.is_some() {
        return Err(CliError::usage(
            "runner ask: --reason requires --withdraw or --replaces",
        ));
    }
    if let Some(id) = &args.withdraw {
        return Ok(json!({"question_id": id, "reason":reason}));
    }
    let prompt = args
        .question
        .as_ref()
        .or(args.human.as_ref())
        .ok_or_else(|| CliError::usage("runner ask requires <question> or --human <prompt>"))?;
    let choices = args
        .choices
        .as_deref()
        .map(|choices| {
            choices
                .split(',')
                .map(str::trim)
                .filter(|choice| !choice.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut payload = json!({"prompt": prompt, "choices": choices});
    if let Some(id) = &args.replaces {
        payload["replaces"] = id.clone().into();
        payload["reason"] = json!(reason);
    }
    Ok(payload)
}
