use super::*;

pub(super) async fn run_msg(
    client: &impl Caller,
    command: &MsgCommand,
    context: &BusContext,
) -> Result<ToolResponse, CliError> {
    match command {
        MsgCommand::Post {
            attachments,
            text,
            to,
            mission,
            from,
        } => {
            let mission_id = resolve_scoped_mission(client, mission.as_deref(), context).await?;
            let mut args = mission_post_args(
                &mission_id,
                text.as_deref().unwrap_or_default(),
                to,
                from.as_deref(),
            );
            if !attachments.0.is_empty() {
                args["attachments"] =
                    serde_json::to_value(&attachments.0).map_err(|err| CliError {
                        code: 1,
                        message: format!("runner msg post: {err}"),
                    })?;
            }
            call(client, "mission_post", args).await
        }
        MsgCommand::Read { .. } => unreachable!(),
    }
}

pub(super) fn mission_post_args(
    mission_id: &str,
    text: &str,
    to: &[String],
    from: Option<&str>,
) -> Value {
    let to = runner_core::Recipients::new(to.to_vec());
    let mut args = json!({"mission_id": mission_id, "text": text, "to": to});
    insert_string(&mut args, "from", from);
    args
}
