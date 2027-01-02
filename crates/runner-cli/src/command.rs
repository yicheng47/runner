use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::Duration;

use runner_cli::client::{ClientError, RemoteRequestError, SocketClient, ToolResponse};
use runner_core::protocol::{ClientEvent, EventError, EventSubscription};
use serde_json::{json, Value};

use crate::env::{BusContext, MissionEnv};
use crate::msg as bus;
use crate::{env, help, output, signal};
use clap::Parser;
use runner_core::SignalKind;
#[cfg(test)]
use std::path::PathBuf;

mod ask;
mod cli;
mod crew;
mod daemon;
mod feed;
mod mission;
mod msg;
mod node;
mod project;
mod remote_mission;
mod remote_overview;
mod remote_session;
mod remote_write;
mod role;
mod session;
mod shared;
mod status;
mod wait;
mod worktree;

use ask::*;
pub use cli::Cli;
use cli::*;
use crew::*;
use daemon::*;
use feed::*;
use mission::*;
use msg::*;
use node::*;
use project::*;
use remote_mission::*;
use remote_session::*;
use role::*;
use session::*;
use shared::*;
use status::*;
use wait::*;
use worktree::*;

enum CommandOutcome {
    Output {
        response: ToolResponse,
        code: i32,
        remote_host: Option<String>,
    },
    Done,
}

pub fn parse_cli_from(args: &[std::ffi::OsString]) -> Result<Cli, i32> {
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    parse_cli_with_writers(args, &mut stdout, &mut stderr)
}

enum SensitiveSessionCommand {
    Send,
    SendKey,
    StartPrompt,
}

fn sensitive_parse_command(args: &[std::ffi::OsString]) -> Option<SensitiveSessionCommand> {
    let mut positionals = [None, None];
    let mut count = 0usize;
    let mut skip_next = false;
    let mut saw_prompt = false;
    for arg in args.iter().skip(1) {
        let Some(token) = arg.to_str() else {
            skip_next = false;
            continue;
        };
        if skip_next {
            skip_next = false;
            continue;
        }
        if token == "--" {
            break;
        }
        if token == "--prompt" {
            saw_prompt = true;
            skip_next = true;
            continue;
        }
        if token.starts_with("--prompt=") {
            saw_prompt = true;
            continue;
        }
        if matches!(
            token,
            "--node"
                | "--runtime"
                | "--model"
                | "--effort"
                | "--speed"
                | "--project"
                | "--cwd"
                | "--worktree"
                | "--base"
                | "--target"
                | "--prompt-file"
        ) {
            skip_next = true;
            continue;
        }
        if token.starts_with('-') {
            continue;
        }
        if count < 2 {
            positionals[count] = Some(token);
            count += 1;
        }
    }
    match positionals {
        [Some("session"), Some("send")] => Some(SensitiveSessionCommand::Send),
        [Some("session"), Some("send-key")] => Some(SensitiveSessionCommand::SendKey),
        [Some("session"), Some("start")] if saw_prompt => {
            Some(SensitiveSessionCommand::StartPrompt)
        }
        _ => None,
    }
}

fn supports_node_flag(command: &Command) -> bool {
    matches!(
        command,
        Command::Mission {
            command: MissionCommand::List { .. }
                | MissionCommand::Show { .. }
                | MissionCommand::Start { .. }
                | MissionCommand::AddRole { .. }
                | MissionCommand::RemoveRole { .. }
                | MissionCommand::Stop { .. }
                | MissionCommand::Resume { .. }
                | MissionCommand::Archive { .. }
                | MissionCommand::Rename { .. }
                | MissionCommand::Pin { .. }
                | MissionCommand::Unpin { .. }
                | MissionCommand::Move { .. }
                | MissionCommand::Link { .. }
                | MissionCommand::Unlink { .. }
                | MissionCommand::Feed { .. }
                | MissionCommand::DismissQuestion { .. }
                | MissionCommand::ReopenQuestion { .. }
                | MissionCommand::Answer { .. }
        } | Command::Session {
            command: SessionCommand::Start { .. }
                | SessionCommand::List { .. }
                | SessionCommand::Show { .. }
                | SessionCommand::Stop { .. }
                | SessionCommand::Resume { .. }
                | SessionCommand::Restart { .. }
                | SessionCommand::Archive { .. }
                | SessionCommand::Rename { .. }
                | SessionCommand::Pin { .. }
                | SessionCommand::Unpin { .. }
                | SessionCommand::Fork { .. }
        }
    )
}

fn command_label(command: &Command) -> &'static str {
    match command {
        Command::Remote { .. } => "remote",
        Command::Hook { .. } => "hook",
        Command::Daemon { .. } => "daemon",
        Command::Status => "status",
        Command::Node { .. } => "node",
        Command::Project { .. } => "project",
        Command::Worktree { .. } => "worktree",
        Command::Role { .. } => "role",
        Command::Crew { .. } => "crew",
        Command::Mission { command } => match command {
            MissionCommand::List { .. } => "mission list",
            MissionCommand::Show { .. } => "mission show",
            MissionCommand::Start { .. } => "mission start",
            MissionCommand::AddRole { .. } => "mission add-role",
            MissionCommand::RemoveRole { .. } => "mission remove-role",
            MissionCommand::Stop { .. } => "mission stop",
            MissionCommand::Resume { .. } => "mission resume",
            MissionCommand::Archive { .. } => "mission archive",
            MissionCommand::Unarchive { .. } => "mission unarchive",
            MissionCommand::Rename { .. } => "mission rename",
            MissionCommand::Pin { .. } => "mission pin",
            MissionCommand::Unpin { .. } => "mission unpin",
            MissionCommand::Move { .. } => "mission move",
            MissionCommand::Link { .. } => "mission link",
            MissionCommand::Unlink { .. } => "mission unlink",
            MissionCommand::Feed { .. } => "mission feed",
            MissionCommand::Wait { .. } => "mission wait",
            MissionCommand::DismissQuestion { .. } => "mission dismiss-question",
            MissionCommand::ReopenQuestion { .. } => "mission reopen-question",
            MissionCommand::Answer { .. } => "mission answer",
        },
        Command::Session { command } => match command {
            SessionCommand::Start { .. } => "session start",
            SessionCommand::List { .. } => "session list",
            SessionCommand::Show { .. } => "session show",
            SessionCommand::Capture { .. } => "session capture",
            SessionCommand::Send { .. } => "session send",
            SessionCommand::SendKey { .. } => "session send-key",
            SessionCommand::Stop { .. } => "session stop",
            SessionCommand::Resume { .. } => "session resume",
            SessionCommand::Restart { .. } => "session restart",
            SessionCommand::Archive { .. } => "session archive",
            SessionCommand::Unarchive { .. } => "session unarchive",
            SessionCommand::Rename { .. } => "session rename",
            SessionCommand::Pin { .. } => "session pin",
            SessionCommand::Unpin { .. } => "session unpin",
            SessionCommand::Fork { .. } => "session fork",
        },
        Command::Msg { .. } => "msg",
        Command::Ask(_) => "ask",
        Command::Call { .. } => "call",
        Command::Help { .. } => "help",
    }
}

fn validate_node_flag(cli: &Cli, context: Option<&BusContext>) -> Result<(), CliError> {
    let Some(raw) = cli.node.as_deref() else {
        return Ok(());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("runner: --node must not be empty"));
    }
    if matches!(cli.command, Command::Node { .. }) {
        return Err(CliError::usage(
            "runner node: --node is not used with `runner node`; pass the node as a positional argument to `runner node show <node>`",
        ));
    }
    if !supports_node_flag(&cli.command) {
        return Err(CliError::usage(format!(
            "runner {}: --node currently supports only `mission list|show|start|add-role|remove-role|stop|resume|archive|rename|pin|unpin|move|link|unlink|feed|dismiss-question|reopen-question|answer` and `session start|list|show|stop|resume|restart|archive|rename|pin|unpin|fork` (run `runner node list` to inspect nodes)",
            command_label(&cli.command)
        )));
    }
    if matches!(context, Some(BusContext::Mission(_))) && !trimmed.eq_ignore_ascii_case("local") {
        return Err(CliError::usage(
            "runner: targeting remote nodes with --node is not allowed inside a mission; ask the person or an external operator",
        ));
    }
    Ok(())
}

fn parse_cli_with_writers(
    args: &[std::ffi::OsString],
    stdout: &mut impl std::io::Write,
    stderr: &mut impl std::io::Write,
) -> Result<Cli, i32> {
    match Cli::try_parse_from(args) {
        Ok(cli) => Ok(cli),
        Err(err) => {
            if matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                let _ = write!(stdout, "{err}");
                let _ = stdout.flush();
                return Err(0);
            }
            if let Some(sensitive) = sensitive_parse_command(args) {
                // Sanitize malformed `session send` / `session send-key` / prompt-bearing
                // `session start` invocations so clap diagnostics never echo positional input,
                // `--prompt` values, or `--<secret>` arguments.
                let message = match sensitive {
                    SensitiveSessionCommand::Send => "runner session send: invalid arguments; pass <SESSION> <TEXT> (use `--` before text starting with `-`) or <SESSION> --stdin [--raw]. Run `runner session send --help` for usage.",
                    SensitiveSessionCommand::SendKey => "runner session send-key: invalid arguments; pass <SESSION> <KEY>. Run `runner session send-key --help` for usage.",
                    SensitiveSessionCommand::StartPrompt => "runner session start: invalid arguments; pass (<ROLE> | --runtime <RUNTIME> | --shell) with valid options (for prompt text starting with `-`, use `--prompt=<TEXT>` or `--prompt-file <PATH|->`). Run `runner session start --help` for usage.",
                };
                let _ = writeln!(stderr, "{message}");
                let _ = stderr.flush();
                return Err(2);
            }
            let _ = write!(stderr, "{err}");
            let _ = stderr.flush();
            Err(err.exit_code())
        }
    }
}

fn is_write_command(command: &Command) -> bool {
    matches!(
        command,
        Command::Session {
            command: SessionCommand::Send { .. } | SessionCommand::SendKey { .. }
        }
    )
}

fn map_connect_error(command: &Command, error: ClientError) -> CliError {
    let cli_error = CliError::from(error);
    if is_write_command(command) && cli_error.code == 1 {
        session::map_write_resolve_error(cli_error)
    } else {
        cli_error
    }
}

pub fn run(cli: Cli) -> i32 {
    if matches!(
        cli.command,
        Command::Remote { .. } | Command::Hook { .. } | Command::Help { .. }
    ) {
        if let Err(error) = validate_node_flag(&cli, None) {
            eprintln!("{}", error.message);
            return error.code;
        }
    }
    if let Command::Remote { command } = &cli.command {
        return crate::remote::run(command, cli.json);
    }
    if let Command::Hook { command } = &cli.command {
        return runner_cli::hook::run(command);
    }
    if let Command::Help { topic } = &cli.command {
        help::print(topic.as_deref());
        return 0;
    }
    let context = env::resolve();
    if let BusContext::Partial { missing } = &context {
        eprintln!(
            "runner: missing required env var(s): {}",
            missing.join(", ")
        );
        return 2;
    }
    if cli.node.is_none() {
        if let Some(code) = run_local(&cli, &context) {
            return code;
        }
    }
    let session = env::session_id();
    if let Err(error) = validate_remote_with(
        &cli,
        &context,
        session.as_deref(),
        runner_cli::client::mission_title,
    )
    .and_then(|()| match &cli.command {
        Command::Mission { command }
            if cli
                .node
                .as_deref()
                .is_none_or(|n| n.trim().eq_ignore_ascii_case("local")) =>
        {
            require_chat(command, session.as_deref())
        }
        _ => Ok(()),
    }) {
        eprintln!("{}", error.message);
        return error.code;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("runner: failed to start runtime: {error}");
            return 1;
        }
    };
    let code = match runtime.block_on(run_remote(&cli, &context, session.as_deref())) {
        Ok(CommandOutcome::Output {
            response,
            code,
            remote_host,
        }) => {
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            let mut err = std::io::stderr();
            emit_output_for_host(
                &cli,
                response,
                code,
                remote_host.as_deref(),
                &mut out,
                &mut err,
            )
        }
        Ok(CommandOutcome::Done) => 0,
        Err(error) => {
            eprintln!("{}", error.message);
            error.code
        }
    };
    finish_runtime(runtime);
    code
}

fn emit_output(
    cli: &Cli,
    response: ToolResponse,
    code: i32,
    stdout: &mut impl std::io::Write,
    stderr: &mut impl std::io::Write,
) -> i32 {
    emit_output_for_host(cli, response, code, None, stdout, stderr)
}

fn emit_output_for_host(
    cli: &Cli,
    response: ToolResponse,
    code: i32,
    remote_host: Option<&str>,
    stdout: &mut impl std::io::Write,
    stderr: &mut impl std::io::Write,
) -> i32 {
    let response = postprocess_response(cli, response);
    match output::write_output_for_host(
        stdout,
        &response,
        cli.json,
        cli.quiet,
        output_view(&cli.command),
        remote_host,
    ) {
        Ok(()) => code,
        Err(error) => {
            let _ = writeln!(stderr, "runner: failed to write output: {error}");
            1
        }
    }
}

fn finish_runtime(runtime: tokio::runtime::Runtime) {
    // A cancelled feed call may still be waiting on the longer blocking request deadline.
    runtime.shutdown_background();
}

fn run_local(cli: &Cli, context: &BusContext) -> Option<i32> {
    let BusContext::Mission(mission) = context else {
        return None;
    };
    match &cli.command {
        Command::Msg {
            command:
                MsgCommand::Post {
                    attachments,
                    text,
                    to,
                    mission: target,
                    from,
                },
        } if same_mission(target.as_deref(), mission) => {
            if from.is_some() {
                eprintln!("runner msg post: --as is only valid outside the caller's mission");
                Some(2)
            } else {
                Some(bus::post(
                    mission,
                    text.as_deref().unwrap_or_default(),
                    to,
                    &attachments.0,
                ))
            }
        }
        Command::Msg {
            command:
                MsgCommand::Read {
                    all,
                    since,
                    from,
                    mission: target,
                },
        } if same_mission(target.as_deref(), mission) => {
            Some(bus::read(mission, *all, since.as_deref(), from.as_deref()))
        }
        Command::Ask(args) if same_mission(args.mission.as_deref(), mission) => {
            if args.from.is_some() {
                eprintln!("runner ask: --as is only valid outside the caller's mission");
                return Some(2);
            }
            if args.withdraw.is_some() || args.replaces.is_some() {
                return None;
            }
            match ask_payload(args) {
                Ok(payload) => Some(match signal::append(mission, payload) {
                    Ok(event) => emit_output(
                        cli,
                        response(json!(event)).unwrap(),
                        0,
                        &mut std::io::stdout(),
                        &mut std::io::stderr(),
                    ),
                    Err(code) => code,
                }),
                Err(error) => {
                    eprintln!("{}", error.message);
                    Some(error.code)
                }
            }
        }
        _ => None,
    }
}

fn same_mission(target: Option<&str>, mission: &MissionEnv) -> bool {
    target.is_none_or(|target| mission.mission_id.starts_with(target))
}

fn cross_mission_write<'a>(
    cli: &Cli,
    context: &'a BusContext,
) -> Option<(&'static str, &'static str, &'a MissionEnv)> {
    let BusContext::Mission(mission) = context else {
        return None;
    };
    let (command, action, target) = match &cli.command {
        Command::Msg {
            command: MsgCommand::Post {
                mission: target, ..
            },
        } => (
            "runner msg post",
            "posting to another mission isn't allowed",
            target.as_deref(),
        ),
        Command::Ask(args) => (
            "runner ask",
            "asking in another mission isn't allowed",
            args.mission.as_deref(),
        ),
        _ => return None,
    };
    (!same_mission(target, mission)).then_some((command, action, mission))
}

fn cross_mission_error(
    command: &str,
    action: &str,
    mission_id: &str,
    title: Option<&str>,
) -> CliError {
    let current = match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => format!("{title:?}"),
        None => mission_id.to_owned(),
    };
    CliError::usage(format!(
        "{command}: you're in mission {current}; {action} — ask the person"
    ))
}

#[cfg(test)]
fn validate_remote(cli: &Cli, context: &BusContext) -> Result<(), CliError> {
    validate_remote_with(cli, context, None, |_| None)
}

fn validate_remote_with(
    cli: &Cli,
    context: &BusContext,
    session: Option<&str>,
    lookup_title: impl FnOnce(&str) -> Option<String>,
) -> Result<(), CliError> {
    if let BusContext::Partial { missing } = context {
        return Err(CliError::usage(format!(
            "runner: missing required env var(s): {}",
            missing.join(", ")
        )));
    }
    validate_node_flag(cli, Some(context))?;
    if let Command::Node {
        command: Some(NodeCommand::Show { target }),
    } = &cli.command
    {
        if target.trim().is_empty() {
            return Err(CliError::usage("runner node show: node must not be empty"));
        }
    }
    if let Some((command, action, mission)) = cross_mission_write(cli, context) {
        let title = lookup_title(&mission.mission_id);
        return Err(cross_mission_error(
            command,
            action,
            &mission.mission_id,
            title.as_deref(),
        ));
    }
    match &cli.command {
        Command::Mission {
            command: MissionCommand::DismissQuestion { .. } | MissionCommand::ReopenQuestion { .. },
        } if matches!(context, BusContext::Mission(_)) => Err(CliError::usage(
            "runner mission dismiss-question and reopen-question are for the person",
        )),
        Command::Mission {
            command: MissionCommand::Answer { .. },
        } if matches!(context, BusContext::Mission(_)) => Err(CliError::usage(
            "runner mission answer is for the person; ask the person to answer",
        )),
        Command::Mission {
            command: MissionCommand::AddRole { target, .. },
        } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner mission add-role is for the person; ask the person to add a role",
                ));
            }
            if cli
                .node
                .as_deref()
                .is_none_or(|n| n.trim().eq_ignore_ascii_case("local"))
            {
                validate_target(*target)
            } else {
                Ok(())
            }
        }
        Command::Mission {
            command: MissionCommand::RemoveRole { .. },
        } if matches!(context, BusContext::Mission(_)) => Err(CliError::usage(
            "runner mission remove-role is for the person; ask the person to remove a role",
        )),
        Command::Role {
            command: RoleCommand::Create { fields, .. },
        } => {
            let runtime = fields
                .runtime
                .as_deref()
                .ok_or_else(|| CliError::usage("runner role create: --runtime is required"))?;
            runtime_command(runtime)?;
            parse_env(&fields.env)?;
            validate_permission(fields.permission.as_deref())?;
            Ok(())
        }
        Command::Role {
            command: RoleCommand::Update { fields, .. },
        } => {
            if let Some(runtime) = fields.runtime.as_deref() {
                runtime_command(runtime)?;
            }
            parse_env(&fields.env)?;
            validate_permission(fields.permission.as_deref())?;
            Ok(())
        }
        Command::Role {
            command: RoleCommand::Import {
                runtime, handle, ..
            },
        } => {
            if let Some(runtime) = runtime.as_deref() {
                parse_agent_runtime(runtime)?;
            }
            if let Some(handle) = handle.as_deref() {
                let clean = handle.trim().strip_prefix('@').unwrap_or(handle.trim());
                if clean.is_empty() {
                    return Err(CliError::usage(
                        "runner role import: --handle must not be empty",
                    ));
                }
                if let Some(reason) = runner_core::slot_handle::validate_slot_handle(clean) {
                    return Err(CliError::usage(format!(
                        "runner role import: invalid --handle {handle:?}: {reason}"
                    )));
                }
            }
            Ok(())
        }
        Command::Crew {
            command: CrewCommand::Import { map_runtime, .. },
        } => {
            parse_runtime_mappings(map_runtime)?;
            Ok(())
        }
        Command::Crew {
            command: CrewCommand::Add { runtime, .. },
        } => {
            if let Some(runtime) = runtime.as_deref() {
                runtime_command(runtime)?;
            }
            Ok(())
        }
        Command::Crew {
            command: CrewCommand::Set { runtime, .. },
        } => {
            if let Some(runtime) = runtime.as_deref().filter(|runtime| !runtime.is_empty()) {
                runtime_command(runtime)?;
            }
            Ok(())
        }
        Command::Msg {
            command: MsgCommand::Post { mission, .. },
        } if mission.is_none() && matches!(context, BusContext::OffBus) => Err(CliError::usage(
            "runner: --mission is required outside a mission",
        )),
        Command::Msg {
            command: MsgCommand::Read { .. },
        } => Err(CliError::usage(
            "runner msg read is available only inside a mission; use runner mission feed <mission>",
        )),
        Command::Ask(args) => {
            ask_payload(args)?;
            if matches!(context, BusContext::Mission(_)) {
                return if args.from.is_some() {
                    Err(CliError::usage(
                        "runner ask: --as is only valid outside the caller's mission",
                    ))
                } else {
                    Ok(())
                };
            }
            if args.mission.is_none() && matches!(context, BusContext::OffBus) {
                return Err(CliError::usage(
                    "runner ask: --mission is required outside a mission",
                ));
            }
            if args.from.is_none() {
                return Err(CliError::usage(
                    "runner ask: --as <handle> is required outside the caller's mission",
                ));
            }
            Ok(())
        }
        Command::Call { tool, arguments } => {
            validate_call_command(tool, arguments.as_deref(), context)?;
            Ok(())
        }
        Command::Mission {
            command: MissionCommand::Link { chat, .. },
        } => {
            if matches!(context, BusContext::Mission(_)) {
                return Err(CliError::usage(
                    "runner mission link is for the person or an external operator; ask the person to link a mission",
                ));
            }
            if let Some(chat) = chat.as_deref() {
                validate_session_ref("runner mission link", chat.trim())?;
            }
            Ok(())
        }
        Command::Mission {
            command:
                MissionCommand::Feed {
                    types,
                    watch,
                    limit,
                    ..
                },
        } => {
            parse_feed_types(types.as_deref())?;
            if *watch && *limit == Some(0) {
                return Err(CliError::usage(
                    "runner mission feed: --watch requires a positive --limit",
                ));
            }
            Ok(())
        }
        Command::Mission {
            command: MissionCommand::Wait { mission, timeout },
        } => {
            if mission.trim().is_empty() {
                return Err(CliError::usage(
                    "runner mission wait: mission ID must not be empty",
                ));
            }
            if let Some(timeout) = timeout.as_deref() {
                parse_duration(timeout)?;
            }
            Ok(())
        }
        Command::Mission {
            command: MissionCommand::Move {
                project, unfile, ..
            },
        } if project.is_none() == !*unfile => Err(CliError::usage(
            "runner mission move requires exactly one of --project or --unfile",
        )),
        Command::Mission { command }
            if mission_arg(command).is_some_and(|target| {
                target.is_none() && matches!(context, BusContext::OffBus)
            }) =>
        {
            Err(CliError::usage(
                "runner: a mission reference is required outside a mission",
            ))
        }
        Command::Session { command } => validate_session_command_for_node(
            command,
            cli.quiet,
            context,
            session,
            cli.node
                .as_deref()
                .is_none_or(|n| n.trim().eq_ignore_ascii_case("local")),
        ),
        _ => Ok(()),
    }
}

async fn run_remote(
    cli: &Cli,
    context: &BusContext,
    session: Option<&str>,
) -> Result<CommandOutcome, CliError> {
    if let Command::Daemon { command } = &cli.command {
        return daemon_command(command).map(|response| CommandOutcome::Output {
            response,
            code: 0,
            remote_host: None,
        });
    }
    if let Command::Mission {
        command: MissionCommand::Wait { mission, timeout },
    } = &cli.command
    {
        let timeout = timeout.as_deref().map(parse_duration).transpose()?;
        return run_mission_wait(mission, timeout).await;
    }
    let client = SocketClient::connect()
        .await
        .map_err(|error| map_connect_error(&cli.command, error))?;
    if matches!(cli.command, Command::Status) {
        return status_response(&client, context).map(|response| CommandOutcome::Output {
            response,
            code: 0,
            remote_host: None,
        });
    }
    if let Command::Mission {
        command:
            ref mission_command @ MissionCommand::Feed {
                ref mission,
                watch: true,
                since,
                limit,
                oldest_first,
                ref types,
                ref from,
                all,
            },
    } = cli.command
    {
        if let Some(raw_node) = cli.node.as_deref() {
            match resolve_target_node(&client, raw_node, context, false).await? {
                ResolvedTarget::Local => {}
                ResolvedTarget::Remote(_) => {
                    validate_remote_mission_command(mission_command)?;
                    unreachable!("validate_remote_mission_command rejects remote --watch");
                }
            }
        }
        let mission_id = resolve_mission_arg(&client, mission.as_deref(), context).await?;
        let filter = FeedFilter::new(types.as_deref(), from.as_deref(), all)?;
        let stdout = std::io::stdout();
        let mut stdout = stdout.lock();
        follow_feed(
            &client,
            &mission_id,
            since,
            limit,
            oldest_first,
            &filter,
            cli.json,
            cli.quiet,
            &mut stdout,
            &mut std::io::stderr(),
        )
        .await?;
        return Ok(CommandOutcome::Done);
    }
    run_connected_with_host(&client, cli, context, session)
        .await
        .map(|(response, remote_host)| CommandOutcome::Output {
            response,
            code: 0,
            remote_host,
        })
}

/// `session` is the caller's `RUNNER_SESSION_ID`, when it runs in an agent session.
#[cfg(test)]
async fn run_connected(
    client: &impl Caller,
    cli: &Cli,
    context: &BusContext,
    session: Option<&str>,
) -> Result<ToolResponse, CliError> {
    run_connected_with_host(client, cli, context, session)
        .await
        .map(|(response, _)| response)
}

async fn run_connected_with_host(
    client: &impl Caller,
    cli: &Cli,
    context: &BusContext,
    session: Option<&str>,
) -> Result<(ToolResponse, Option<String>), CliError> {
    run_connected_with_stdin_and_host(client, cli, context, session, std::io::stdin()).await
}

async fn run_connected_with_stdin_and_host(
    client: &impl Caller,
    cli: &Cli,
    context: &BusContext,
    session: Option<&str>,
    stdin: impl std::io::Read,
) -> Result<(ToolResponse, Option<String>), CliError> {
    match &cli.command {
        Command::Remote { .. } | Command::Daemon { .. } | Command::Hook { .. } => unreachable!(),
        Command::Status => unreachable!(),
        Command::Node { command } => Ok((run_node(client, command.as_ref(), context).await?, None)),
        Command::Project { command } => Ok((run_project(client, command).await?, None)),
        Command::Worktree { command } => Ok((run_worktree(client, command).await?, None)),
        Command::Role { command } => Ok((run_role(client, command).await?, None)),
        Command::Crew { command } => Ok((run_crew(client, command).await?, None)),
        Command::Mission { command } => {
            if let Some(raw_node) = cli.node.as_deref() {
                let writing = !matches!(
                    command,
                    MissionCommand::List { .. }
                        | MissionCommand::Show { .. }
                        | MissionCommand::Feed { .. }
                );
                match resolve_target_node(client, raw_node, context, writing).await? {
                    ResolvedTarget::Local => Ok((
                        run_mission_with_stdin(client, command, context, session, stdin).await?,
                        None,
                    )),
                    ResolvedTarget::Remote(node) => Ok((
                        run_remote_mission_with_stdin(client, &node, command, cli.json, stdin)
                            .await?,
                        None,
                    )),
                }
            } else {
                Ok((
                    run_mission_with_stdin(client, command, context, session, stdin).await?,
                    None,
                ))
            }
        }
        Command::Session { command } => {
            if let Some(raw_node) = cli.node.as_deref() {
                let writing = !matches!(
                    command,
                    SessionCommand::List { .. } | SessionCommand::Show { .. }
                );
                match resolve_target_node(client, raw_node, context, writing).await? {
                    ResolvedTarget::Local => Ok((
                        run_session_with_stdin(client, command, context, session, stdin).await?,
                        None,
                    )),
                    ResolvedTarget::Remote(node) => Ok((
                        run_remote_session_with_stdin(client, &node, command, stdin).await?,
                        Some(node.name),
                    )),
                }
            } else {
                Ok((
                    run_session_with_stdin(client, command, context, session, stdin).await?,
                    None,
                ))
            }
        }
        Command::Msg { command } => Ok((run_msg(client, command, context).await?, None)),
        Command::Ask(args) => Ok((run_ask(client, args, context).await?, None)),
        Command::Call { tool, arguments } => {
            let parsed = validate_call_command(tool, arguments.as_deref(), context)?;
            Ok((call(client, tool, parsed).await?, None))
        }
        Command::Help { .. } => unreachable!(),
    }
}

const MISSION_FORBIDDEN_CALL_TOOLS: &[&str] = &[
    "session_list",
    "session_get",
    "session_start_direct",
    "session_stop",
    "session_resume",
    "session_restart",
    "session_archive",
    "mission_link",
];

fn validate_call_command(
    tool: &str,
    arguments: Option<&str>,
    context: &BusContext,
) -> Result<Value, CliError> {
    let parsed = parse_json_object(arguments.unwrap_or("{}"))?;
    if parsed.get("caller").is_some() {
        return Err(CliError::usage(
            "runner call: caller fields are not accepted",
        ));
    }
    if let BusContext::Mission(env) = context {
        if MISSION_FORBIDDEN_CALL_TOOLS.contains(&tool) {
            return Err(CliError::usage(format!(
                "runner call {tool} is not allowed inside a mission; use scoped `runner session` commands or ask the person"
            )));
        }
        if tool == "mission_signal"
            && (parsed["mission_id"] != env.mission_id || parsed["from"] != env.handle)
        {
            return Err(CliError::usage(
                "runner call mission_signal: use your own mission ID and handle",
            ));
        }
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests;
