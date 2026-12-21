use super::*;

pub(super) async fn run_ask(
    client: &impl Caller,
    args: &AskArgs,
    context: &BusContext,
) -> Result<ToolResponse, CliError> {
    let mission_id = resolve_scoped_mission(client, args.mission.as_deref(), context).await?;
    let payload = ask_payload(args)?;
    call(
        client,
        "mission_signal",
        mission_signal_args(&mission_id, SignalKind::Ask, payload, args.from.as_deref()),
    )
    .await
}

pub(super) fn ask_payload(args: &AskArgs) -> Result<Value, CliError> {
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
    Ok(json!({"prompt": prompt, "choices": choices}))
}
