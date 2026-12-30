use std::collections::HashMap;

use runner_core::companion::{
    self, ActionKind, ActionRequest, ActionTarget, Catalog, CatalogRuntime, ClientMessage,
    Overview, ARCHIVE_WITH_MISSIONS_FEATURE, CREATE_TAB_FEATURE, START_CHAT_PROMPT_FEATURE,
};
use runner_core::protocol::WorktreeSpec;

use super::remote_mission::{
    fetch_remote_overview_with_features, format_cli_arg, resolve_remote_mission,
    resolve_remote_project, resolve_remote_role, resolve_remote_session, DEFAULT_REMOTE_COLS,
    DEFAULT_REMOTE_ROWS, WORKTREE_START_FEATURE,
};
use super::remote_write::{
    combined_archive_error, ensure_null_reply, malformed_reply, valid_id, write_error,
};
use super::*;

fn validate_remote_ref<'a>(
    command: &str,
    label: &str,
    target: &'a str,
) -> Result<&'a str, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage(format!(
            "{command}: {label} reference must not be empty"
        )));
    }
    if runner_core::remote::terminal_target(trimmed).is_some() || trimmed.starts_with("remote:") {
        return Err(CliError::usage(format!(
            "{command}: remote {label} references are not supported; pass the ID on the target node with --node: {trimmed}"
        )));
    }
    Ok(trimmed)
}

pub(super) fn validate_remote_session_command(command: &SessionCommand) -> Result<(), CliError> {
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
            } else {
                if target.is_some() {
                    return Err(CliError::usage(
                        "runner session start: --target is not supported with --node",
                    ));
                }
                if prompt.is_some() && prompt_file.is_some() {
                    return Err(CliError::usage(
                        "runner session start: choose either --prompt or --prompt-file",
                    ));
                }
                if let Some(raw_role) = role.as_deref() {
                    let trimmed = validate_remote_ref("runner session start", "role", raw_role)?;
                    let clean = trimmed.strip_prefix('@').unwrap_or(trimmed);
                    if clean.is_empty() {
                        return Err(CliError::usage(
                            "runner session start: role reference must not be empty",
                        ));
                    }
                }
                if let Some(raw_runtime) = runtime.as_deref() {
                    validate_remote_ref("runner session start", "runtime", raw_runtime)?;
                }
                if let Some(inline) = prompt.as_deref() {
                    if inline.trim().is_empty() {
                        return Err(CliError::usage(
                            "runner session start: --prompt must not be blank",
                        ));
                    }
                }
            }
            if project.is_none() && cwd.is_none() {
                return Err(CliError::usage(
                    "runner session start: remote session start requires --project or --cwd (local working directory is not inherited)",
                ));
            }
            if let Some(raw_project) = project.as_deref() {
                validate_remote_ref("runner session start", "project", raw_project)?;
            }
            if let Some(path) = cwd.as_deref() {
                let raw = path.to_str().ok_or_else(|| {
                    CliError::usage(
                        "runner session start: --cwd must be valid UTF-8 for remote targets",
                    )
                })?;
                if raw.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session start: --cwd must not be empty",
                    ));
                }
            }
            if let Some(branch) = worktree.as_deref() {
                if branch.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session start: --worktree must not be empty",
                    ));
                }
            }
            if let Some(base_ref) = base.as_deref() {
                if base_ref.trim().is_empty() {
                    return Err(CliError::usage(
                        "runner session start: --base must not be empty",
                    ));
                }
            }
            Ok(())
        }
        SessionCommand::List {
            project,
            mission,
            tab,
            archived,
            ..
        } => {
            if *archived {
                return Err(CliError::usage(
                    "runner session list: --archived is not supported with --node",
                ));
            }
            if let Some(raw_project) = project.as_deref() {
                validate_remote_ref("runner session list", "project", raw_project)?;
            }
            if let Some(raw_mission) = mission.as_deref() {
                validate_remote_ref("runner session list", "mission", raw_mission)?;
            }
            if let Some(raw_tab) = tab.as_deref() {
                let trimmed = validate_remote_ref("runner session list", "tab", raw_tab)?;
                if trimmed == "here" {
                    return Err(CliError::usage(
                        "runner session list: --tab here is only available for local Runner chats",
                    ));
                }
            }
            Ok(())
        }
        SessionCommand::Show { session } => {
            let Some(raw) = session.as_deref() else {
                return Err(CliError::usage(
                    "runner session show: an explicit session reference is required with --node",
                ));
            };
            validate_session_ref("runner session show", raw)
        }
        SessionCommand::Stop { session } => validate_session_ref("runner session stop", session),
        SessionCommand::Resume { session } => {
            validate_session_ref("runner session resume", session)
        }
        SessionCommand::Restart { session } => {
            validate_session_ref("runner session restart", session)
        }
        SessionCommand::Archive { session, .. } => {
            validate_session_ref("runner session archive", session)
        }
        SessionCommand::Rename { session, title } => {
            validate_session_ref("runner session rename", session)?;
            if title.trim().is_empty() {
                return Err(CliError::usage(
                    "runner session rename: title must not be blank",
                ));
            }
            Ok(())
        }
        SessionCommand::Pin { session } => validate_session_ref("runner session pin", session),
        SessionCommand::Unpin { session } => validate_session_ref("runner session unpin", session),
        SessionCommand::Fork { session, title } => {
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
        SessionCommand::Capture { .. }
        | SessionCommand::Send { .. }
        | SessionCommand::SendKey { .. }
        | SessionCommand::Unarchive { .. } => Err(CliError::usage(
            "runner session: --node currently supports only `session start|list|show|stop|resume|restart|archive|rename|pin|unpin|fork`",
        )),
    }
}

fn collect_pane_sessions<'a>(pane: &'a companion::Pane, out: &mut Vec<&'a str>) {
    match pane {
        companion::Pane::Leaf { session: Some(id) } => out.push(id.as_str()),
        companion::Pane::Leaf { session: None } | companion::Pane::Unknown(_) => {}
        companion::Pane::Split { a, b, .. } => {
            collect_pane_sessions(a, out);
            collect_pane_sessions(b, out);
        }
    }
}

struct RemoteOverviewIndex<'a> {
    pane_tabs: HashMap<&'a str, Vec<&'a companion::Tab>>,
    shell_tabs: HashMap<&'a str, Vec<&'a companion::Tab>>,
    member_missions: HashMap<&'a str, Vec<(&'a companion::Mission, &'a str)>>,
    drawer_missions: HashMap<&'a str, Vec<&'a companion::Mission>>,
    project_names: HashMap<&'a str, &'a str>,
}

impl<'a> RemoteOverviewIndex<'a> {
    fn build(overview: &'a Overview) -> Self {
        let mut pane_tabs: HashMap<&'a str, Vec<&'a companion::Tab>> = HashMap::new();
        let mut shell_tabs: HashMap<&'a str, Vec<&'a companion::Tab>> = HashMap::new();
        for tab in &overview.tabs {
            let mut leaves = Vec::new();
            collect_pane_sessions(&tab.panes, &mut leaves);
            for sid in leaves {
                let entry = pane_tabs.entry(sid).or_default();
                if !entry.iter().any(|existing| existing.id == tab.id) {
                    entry.push(tab);
                }
            }
            for shell_id in &tab.shells {
                let entry = shell_tabs.entry(shell_id.as_str()).or_default();
                if !entry.iter().any(|existing| existing.id == tab.id) {
                    entry.push(tab);
                }
            }
        }

        let mut member_missions: HashMap<&'a str, Vec<(&'a companion::Mission, &'a str)>> =
            HashMap::new();
        let mut drawer_missions: HashMap<&'a str, Vec<&'a companion::Mission>> = HashMap::new();
        for mission in &overview.missions {
            for member in &mission.members {
                let entry = member_missions.entry(member.session.as_str()).or_default();
                if !entry.iter().any(|(existing, _)| existing.id == mission.id) {
                    entry.push((mission, member.handle.as_str()));
                }
            }
            for shell_id in &mission.shells {
                let entry = drawer_missions.entry(shell_id.as_str()).or_default();
                if !entry.iter().any(|existing| existing.id == mission.id) {
                    entry.push(mission);
                }
            }
        }

        let project_names = overview
            .projects
            .iter()
            .map(|project| (project.id.as_str(), project.name.as_str()))
            .collect();

        Self {
            pane_tabs,
            shell_tabs,
            member_missions,
            drawer_missions,
            project_names,
        }
    }

    fn all_tabs_for_shell(&self, session_id: &str) -> Vec<&'a companion::Tab> {
        let mut tabs = Vec::new();
        if let Some(list) = self.pane_tabs.get(session_id) {
            for tab in list {
                if !tabs
                    .iter()
                    .any(|existing: &&companion::Tab| existing.id == tab.id)
                {
                    tabs.push(*tab);
                }
            }
        }
        if let Some(list) = self.shell_tabs.get(session_id) {
            for tab in list {
                if !tabs
                    .iter()
                    .any(|existing: &&companion::Tab| existing.id == tab.id)
                {
                    tabs.push(*tab);
                }
            }
        }
        tabs
    }

    fn in_tab(&self, session_id: &str, session: &companion::Session, tab_id: &str) -> bool {
        if self
            .pane_tabs
            .get(session_id)
            .is_some_and(|tabs| tabs.iter().any(|tab| tab.id == tab_id))
        {
            return true;
        }
        matches!(session.kind, companion::SessionKind::Shell)
            && self
                .shell_tabs
                .get(session_id)
                .is_some_and(|tabs| tabs.iter().any(|tab| tab.id == tab_id))
    }

    fn ownership(&self, session_id: &str, session: &companion::Session) -> SessionOwnership<'a> {
        match &session.kind {
            companion::SessionKind::Chat => match self.pane_tabs.get(session_id).map(Vec::as_slice)
            {
                Some([tab]) => SessionOwnership {
                    project_id: tab.project.as_deref(),
                    tab_id: Some(tab.id.as_str()),
                    mission_id: None,
                    handle: None,
                    pinned: Some(tab.pinned),
                },
                _ => SessionOwnership::empty(),
            },
            companion::SessionKind::Agent => {
                match self.member_missions.get(session_id).map(Vec::as_slice) {
                    Some([(mission, handle)]) => SessionOwnership {
                        project_id: mission.project.as_deref(),
                        tab_id: None,
                        mission_id: Some(mission.id.as_str()),
                        handle: Some(*handle),
                        pinned: Some(false),
                    },
                    _ => SessionOwnership {
                        pinned: Some(false),
                        ..SessionOwnership::empty()
                    },
                }
            }
            companion::SessionKind::Shell => {
                let tabs = self.all_tabs_for_shell(session_id);
                if !tabs.is_empty() {
                    if let [tab] = tabs.as_slice() {
                        SessionOwnership {
                            project_id: tab.project.as_deref(),
                            tab_id: Some(tab.id.as_str()),
                            mission_id: None,
                            handle: None,
                            pinned: Some(tab.pinned),
                        }
                    } else {
                        SessionOwnership::empty()
                    }
                } else {
                    match self.drawer_missions.get(session_id).map(Vec::as_slice) {
                        Some([mission]) => SessionOwnership {
                            project_id: mission.project.as_deref(),
                            tab_id: None,
                            mission_id: Some(mission.id.as_str()),
                            handle: None,
                            pinned: Some(false),
                        },
                        _ => SessionOwnership::empty(),
                    }
                }
            }
            companion::SessionKind::Unrecognized(_) => {
                match self.pane_tabs.get(session_id).map(Vec::as_slice) {
                    Some([tab]) => SessionOwnership {
                        project_id: tab.project.as_deref(),
                        tab_id: Some(tab.id.as_str()),
                        mission_id: None,
                        handle: None,
                        pinned: Some(tab.pinned),
                    },
                    _ => match self.member_missions.get(session_id).map(Vec::as_slice) {
                        Some([(mission, handle)]) => SessionOwnership {
                            project_id: mission.project.as_deref(),
                            tab_id: None,
                            mission_id: Some(mission.id.as_str()),
                            handle: Some(*handle),
                            pinned: Some(false),
                        },
                        _ => SessionOwnership::empty(),
                    },
                }
            }
        }
    }

    fn unique_chat_tab(&self, session_id: &str) -> Result<&'a companion::Tab, &'static str> {
        match self.pane_tabs.get(session_id).map(Vec::as_slice) {
            Some([tab]) => Ok(*tab),
            Some(many) if many.len() > 1 => Err("multiple saved tabs contain it"),
            _ => Err("no saved tab contains it"),
        }
    }
}

struct SessionOwnership<'a> {
    project_id: Option<&'a str>,
    tab_id: Option<&'a str>,
    mission_id: Option<&'a str>,
    handle: Option<&'a str>,
    pinned: Option<bool>,
}

impl<'a> SessionOwnership<'a> {
    fn empty() -> Self {
        Self {
            project_id: None,
            tab_id: None,
            mission_id: None,
            handle: None,
            pinned: None,
        }
    }
}

fn companion_kind_label(kind: &companion::SessionKind) -> &'static str {
    match kind {
        companion::SessionKind::Chat => "chat",
        companion::SessionKind::Agent => "member",
        companion::SessionKind::Shell => "shell",
        companion::SessionKind::Unrecognized(_) => "unknown",
    }
}

fn matches_kind_filter(kind: &companion::SessionKind, filter: SessionKindArg) -> bool {
    matches!(
        (kind, filter),
        (companion::SessionKind::Chat, SessionKindArg::Chat)
            | (companion::SessionKind::Agent, SessionKindArg::Member)
            | (companion::SessionKind::Shell, SessionKindArg::Shell)
    )
}

fn companion_status_and_live(status: &companion::SessionStatus) -> (&'static str, bool) {
    match &status.status {
        companion::Status::Starting => ("starting", true),
        companion::Status::Idle => ("idle", true),
        companion::Status::Working => ("working", true),
        companion::Status::NeedsYou => ("needs_you", true),
        companion::Status::Stopped => ("stopped", false),
        companion::Status::Error => ("error", false),
        companion::Status::Unrecognized(_) => ("unknown", false),
    }
}

fn non_empty_str(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn non_blank_verbatim(value: Option<&str>) -> Option<&str> {
    value.filter(|s| !s.trim().is_empty())
}

fn normalize_remote_checkout(checkout: Option<&companion::Checkout>) -> Value {
    match checkout {
        Some(companion::Checkout::Git {
            top,
            main_checkout,
            kind,
            managed,
            branch,
            commit,
            missing,
            missing_branch,
            candidate_branches,
            auto_base,
        }) => {
            let kind_str = match kind {
                companion::CheckoutKind::Main => "main",
                companion::CheckoutKind::Linked => "linked",
                companion::CheckoutKind::Unrecognized(_) => "unknown",
            };
            let missing_branch_str = match missing_branch {
                Some(companion::MissingBranchState::Surviving) => Some("surviving"),
                Some(companion::MissingBranchState::Ambiguous) => Some("ambiguous"),
                Some(companion::MissingBranchState::Gone) => Some("gone"),
                Some(companion::MissingBranchState::Unrecognized(_)) | None => None,
            };
            let mut obj = serde_json::Map::new();
            obj.insert("status".into(), json!("git"));
            obj.insert("top".into(), json!(top));
            obj.insert("main_checkout".into(), json!(main_checkout));
            obj.insert("kind".into(), json!(kind_str));
            obj.insert("managed".into(), json!(managed));
            if let Some(branch) = branch {
                obj.insert("branch".into(), json!(branch));
            }
            if let Some(commit) = commit {
                obj.insert("commit".into(), json!(commit));
            }
            obj.insert("missing".into(), json!(missing));
            if let Some(missing_branch) = missing_branch_str {
                obj.insert("missing_branch".into(), json!(missing_branch));
            }
            if !candidate_branches.is_empty() {
                obj.insert("candidate_branches".into(), json!(candidate_branches));
            }
            if let Some(auto_base) = auto_base {
                obj.insert("auto_base".into(), json!(auto_base));
            }
            Value::Object(obj)
        }
        Some(companion::Checkout::Plain { missing }) => json!({
            "status": "plain",
            "missing": missing,
        }),
        Some(companion::Checkout::Unknown(_)) | None => Value::Null,
    }
}

async fn fetch_remote_catalog_with_support(
    client: &impl Caller,
    node: &NodeSummary,
) -> Result<(Catalog, Vec<String>, bool), CliError> {
    let remote = client
        .remote_request(
            &node.id,
            ClientMessage::Action(Box::new(ActionRequest::Catalog { id: 0 })),
        )
        .await?;
    let catalog: Catalog = serde_json::from_value(remote.result).map_err(|error| CliError {
        code: 1,
        message: format!("invalid remote catalog from {}: {error}", node.name),
    })?;
    Ok((
        catalog,
        remote.features,
        remote.supports_remote_session_launch,
    ))
}

async fn fetch_remote_overview_with_support(
    client: &impl Caller,
    node: &NodeSummary,
) -> Result<(Overview, Vec<String>, bool), CliError> {
    let remote = client
        .remote_request(
            &node.id,
            ClientMessage::Overview(companion::OverviewRequest { id: 0 }),
        )
        .await?;
    let overview: Overview = serde_json::from_value(remote.result).map_err(|error| CliError {
        code: 1,
        message: format!("invalid remote overview from {}: {error}", node.name),
    })?;
    Ok((
        overview,
        remote.features,
        remote.supports_remote_session_launch,
    ))
}

fn require_local_session_launch_support(
    supported: bool,
    action_desc: &str,
) -> Result<(), CliError> {
    if supported {
        Ok(())
    } else {
        Err(CliError {
            code: 1,
            message: format!(
                "The running local Runner daemon is too old to {action_desc} with remote launch options (`createTab`/`initialPrompt`). Restart or update Runner locally and retry."
            ),
        })
    }
}

fn resolve_overview_project<'a>(
    overview: &'a Overview,
    target: &str,
) -> Result<&'a companion::Project, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("project reference must not be empty"));
    }
    if let Some(project) = overview.projects.iter().find(|p| p.id == trimmed) {
        return Ok(project);
    }
    let matches: Vec<&companion::Project> = overview
        .projects
        .iter()
        .filter(|p| p.name == trimmed)
        .collect();
    match matches.as_slice() {
        [project] => Ok(*project),
        [] => Err(CliError::usage(format!("project not found: {trimmed}"))),
        many => Err(CliError::usage(format!(
            "ambiguous project name {trimmed:?}: {}",
            many.iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn resolve_remote_runtime<'a>(
    catalog: &'a Catalog,
    node: &NodeSummary,
    target: &str,
) -> Result<&'a CatalogRuntime, CliError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("runtime must not be empty"));
    }
    catalog
        .runtimes
        .iter()
        .find(|rt| rt.name == trimmed)
        .ok_or_else(|| CliError::usage(format!("unknown runtime {trimmed:?} on {}", node.name)))
}

fn normalize_remote_session_row(
    node: &NodeSummary,
    session_id: &str,
    session: &companion::Session,
    ownership: &SessionOwnership<'_>,
) -> Value {
    let (status, _) = companion_status_and_live(&session.status);
    let title = (!session.title.trim().is_empty()).then_some(session.title.as_str());
    let runtime = non_empty_str(session.runtime.as_deref());
    let role_handle = non_empty_str(session.role_handle.as_deref());
    let cwd = non_blank_verbatim(session.cwd.as_deref());
    json!({
        "node": node.id,
        "session_id": session_id,
        "kind": companion_kind_label(&session.kind),
        "title": title,
        "runtime": runtime,
        "status": status,
        "project_id": ownership.project_id,
        "tab_id": ownership.tab_id,
        "mission_id": ownership.mission_id,
        "handle": ownership.handle,
        "role_handle": role_handle,
        "pinned": ownership.pinned,
        "cwd": cwd,
    })
}

fn normalize_remote_session_show(
    node: &NodeSummary,
    index: &RemoteOverviewIndex<'_>,
    session_id: &str,
    session: &companion::Session,
) -> Value {
    let ownership = index.ownership(session_id, session);
    let (status, _) = companion_status_and_live(&session.status);
    let title = (!session.title.trim().is_empty()).then_some(session.title.as_str());
    let runtime = non_empty_str(session.runtime.as_deref());
    let role_handle = non_empty_str(session.role_handle.as_deref());
    let cwd = non_blank_verbatim(session.cwd.as_deref());
    let model = non_empty_str(session.model.as_deref());
    let effort = non_empty_str(session.effort.as_deref());
    let project_name = ownership
        .project_id
        .and_then(|pid| index.project_names.get(pid).copied());
    let execution_target = serde_json::to_value(&session.execution_target).unwrap_or(Value::Null);
    let checkout = normalize_remote_checkout(session.checkout.as_ref());

    json!({
        "node": node.id,
        "session_id": session_id,
        "kind": companion_kind_label(&session.kind),
        "title": title,
        "runtime": runtime,
        "status": status,
        "project_id": ownership.project_id,
        "project_name": project_name,
        "tab_id": ownership.tab_id,
        "mission_id": ownership.mission_id,
        "handle": ownership.handle,
        "role_handle": role_handle,
        "pinned": ownership.pinned,
        "cwd": cwd,
        "model": model,
        "effort": effort,
        "execution_target": execution_target,
        "checkout": checkout,
        "resumable": session.resumable,
    })
}

fn require_feature(
    features: &[String],
    feature: &str,
    node: &NodeSummary,
    action_desc: &str,
) -> Result<(), CliError> {
    if features.iter().any(|f| f == feature) {
        Ok(())
    } else {
        Err(CliError {
            code: 1,
            message: format!(
                "{} requires a newer Runner version to {action_desc} (missing capability `{feature}`). Update Runner on that computer.",
                node.name
            ),
        })
    }
}

fn remote_session_show_hint(node: &NodeSummary, session_id: &str) -> String {
    format!(
        "runner --node {} session show {} --json",
        format_cli_arg(&node.id),
        session_id
    )
}

fn remote_session_list_hint(node: &NodeSummary) -> String {
    format!(
        "runner --node {} session list --json",
        format_cli_arg(&node.id)
    )
}

fn remote_mission_list_hint(node: &NodeSummary) -> String {
    format!(
        "runner --node {} mission list --json",
        format_cli_arg(&node.id)
    )
}

fn parse_nullable_non_empty_field(
    value: &Value,
    key: &str,
) -> Result<Option<String>, &'static str> {
    match value.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.clone())),
        Some(_) => Err("invalid placement field"),
        None => Err("missing placement field"),
    }
}

fn parse_create_tab_reply(
    node: &NodeSummary,
    action_desc: &str,
    reply: &Value,
) -> Result<(String, Option<String>, Option<String>), CliError> {
    let session_id = reply
        .get("session")
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .map(str::to_owned);
    let Some(session_id) = session_id else {
        return Err(malformed_reply(
            node,
            action_desc,
            &remote_session_list_hint(node),
            "missing session id",
        ));
    };
    let show_hint = remote_session_show_hint(node, &session_id);
    if let Some(placement_error) = reply.get("placementError") {
        match placement_error.as_bool() {
            Some(true) => {
                return Err(CliError {
                    code: 1,
                    message: format!(
                        "{action_desc} on {} created session {session_id}, but tab placement failed on the host; inspect with `{show_hint}`.",
                        node.name
                    ),
                });
            }
            Some(false) => {}
            None => {
                return Err(malformed_reply(
                    node,
                    &format!("{action_desc} (session {session_id})"),
                    &show_hint,
                    "invalid placementError field",
                ));
            }
        }
    }
    let tab_id = parse_nullable_non_empty_field(reply, "tabId").map_err(|detail| {
        malformed_reply(
            node,
            &format!("{action_desc} (session {session_id})"),
            &show_hint,
            detail,
        )
    })?;
    let pane_id = parse_nullable_non_empty_field(reply, "paneId").map_err(|detail| {
        malformed_reply(
            node,
            &format!("{action_desc} (session {session_id})"),
            &show_hint,
            detail,
        )
    })?;
    Ok((session_id, tab_id, pane_id))
}

fn parse_session_id_reply(
    node: &NodeSummary,
    action_desc: &str,
    target_session_id: &str,
    reply: &Value,
) -> Result<String, CliError> {
    reply
        .get("session")
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .map(str::to_owned)
        .ok_or_else(|| {
            malformed_reply(
                node,
                action_desc,
                &remote_session_show_hint(node, target_session_id),
                "missing session id",
            )
        })
}

fn ensure_direct_chat_for_mutation(
    session_id: &str,
    session: &companion::Session,
    verb_past: &str,
) -> Result<(), CliError> {
    match &session.kind {
        companion::SessionKind::Chat => Ok(()),
        companion::SessionKind::Agent => Err(CliError {
            code: 1,
            message: format!(
                "session {session_id} is a mission member; only direct chats can be {verb_past}"
            ),
        }),
        companion::SessionKind::Shell => Err(CliError {
            code: 1,
            message: format!(
                "session {session_id} is a terminal; only direct chats can be {verb_past}"
            ),
        }),
        companion::SessionKind::Unrecognized(kind) => Err(CliError {
            code: 1,
            message: format!(
                "session {session_id} has unsupported kind {kind:?}; only direct chats can be {verb_past}"
            ),
        }),
    }
}

pub(super) async fn run_remote_session_with_stdin(
    client: &impl Caller,
    node: &NodeSummary,
    command: &SessionCommand,
    stdin: impl std::io::Read,
) -> Result<ToolResponse, CliError> {
    validate_remote_session_command(command)?;
    match command {
        SessionCommand::List {
            live,
            kind,
            project,
            mission,
            tab,
            search,
            ..
        } => {
            let overview = client.remote_overview(&node.id).await?;
            let index = RemoteOverviewIndex::build(&overview);

            let project_filter = match project.as_deref() {
                Some(target) => Some(resolve_overview_project(&overview, target)?.id.as_str()),
                None => None,
            };
            let mission_filter = match mission.as_deref() {
                Some(target) => Some(resolve_remote_mission(&overview, target)?.id.as_str()),
                None => None,
            };
            let tab_filter = match tab.as_deref() {
                Some(target) => {
                    let trimmed = target.trim();
                    if overview.tabs.iter().any(|t| t.id == trimmed) {
                        Some(trimmed)
                    } else {
                        return Err(CliError::usage(format!("tab not found: {trimmed}")));
                    }
                }
                None => None,
            };
            let search_lower = search.as_deref().map(str::to_lowercase);

            let mut rows = Vec::new();
            for (session_id, session) in &overview.sessions {
                let (_, is_live) = companion_status_and_live(&session.status);
                if *live && !is_live {
                    continue;
                }
                if let Some(kind_arg) = kind {
                    if !matches_kind_filter(&session.kind, *kind_arg) {
                        continue;
                    }
                }
                let ownership = index.ownership(session_id, session);
                if let Some(pid) = project_filter {
                    if ownership.project_id != Some(pid) {
                        continue;
                    }
                }
                if let Some(mid) = mission_filter {
                    if ownership.mission_id != Some(mid) {
                        continue;
                    }
                }
                if let Some(tid) = tab_filter {
                    if !index.in_tab(session_id, session, tid) {
                        continue;
                    }
                }
                if let Some(needle) = search_lower.as_deref() {
                    let matched = (!session.title.trim().is_empty()
                        && session.title.to_lowercase().contains(needle))
                        || ownership
                            .handle
                            .is_some_and(|handle| handle.to_lowercase().contains(needle))
                        || session
                            .runtime
                            .as_deref()
                            .is_some_and(|rt| rt.to_lowercase().contains(needle));
                    if !matched {
                        continue;
                    }
                }
                rows.push(normalize_remote_session_row(
                    node, session_id, session, &ownership,
                ));
            }
            response(Value::Array(rows))
        }
        SessionCommand::Show { session } => {
            let target = session.as_deref().ok_or_else(|| {
                CliError::usage(
                    "runner session show: an explicit session reference is required with --node",
                )
            })?;
            let overview = client.remote_overview(&node.id).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, target)?;
            let index = RemoteOverviewIndex::build(&overview);
            response(normalize_remote_session_show(
                node,
                &index,
                resolved_id,
                resolved_session,
            ))
        }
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
            prompt,
            prompt_file,
            ..
        } => {
            let is_shell = *shell
                || runtime
                    .as_deref()
                    .is_some_and(|rt| rt.trim().eq_ignore_ascii_case("shell"));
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
            let raw_cwd = match cwd.as_deref() {
                Some(path) => Some(
                    path.to_str()
                        .ok_or_else(|| {
                            CliError::usage(
                                "runner session start: --cwd must be valid UTF-8 for remote targets",
                            )
                        })?
                        .to_owned(),
                ),
                None => None,
            };
            let (catalog, features, local_launch_supported) =
                fetch_remote_catalog_with_support(client, node).await?;

            let resolved_project = match project.as_deref() {
                Some(target) => Some(resolve_remote_project(&catalog, target)?),
                None => None,
            };
            if raw_cwd.is_none() {
                if let Some(proj) = resolved_project {
                    if proj
                        .path
                        .as_deref()
                        .is_none_or(|path| path.trim().is_empty())
                    {
                        return Err(CliError::usage(format!(
                            "project {} on {} has no default path; pass --cwd <remote-path>",
                            proj.name, node.name
                        )));
                    }
                }
            }

            let worktree_spec = worktree.as_ref().map(|branch| WorktreeSpec {
                branch: branch.clone(),
                base: base.clone(),
            });

            if is_shell {
                require_local_session_launch_support(
                    local_launch_supported,
                    "start a remote terminal",
                )?;
                require_feature(&features, "startShell", node, "start a remote terminal")?;
                require_feature(
                    &features,
                    CREATE_TAB_FEATURE,
                    node,
                    "create a tab for a remote terminal",
                )?;
                if worktree_spec.is_some() {
                    require_feature(
                        &features,
                        WORKTREE_START_FEATURE,
                        node,
                        "start a remote terminal in a git worktree",
                    )?;
                }

                let action_desc = "starting remote terminal";
                let list_hint = remote_session_list_hint(node);
                let reply = client
                    .remote_request(
                        &node.id,
                        ClientMessage::Action(Box::new(ActionRequest::StartShell {
                            id: 0,
                            project: resolved_project.map(|p| p.id.clone()),
                            cwd: raw_cwd.clone(),
                            worktree: worktree_spec.clone(),
                            create_tab: true,
                            cols: DEFAULT_REMOTE_COLS,
                            rows: DEFAULT_REMOTE_ROWS,
                        })),
                    )
                    .await
                    .map_err(|error| write_error(node, action_desc, &list_hint, error))?;

                let (session_id, tab_id, pane_id) =
                    parse_create_tab_reply(node, action_desc, &reply.result)?;

                let refreshed = client
                    .remote_overview(&node.id)
                    .await
                    .ok()
                    .and_then(|overview| overview.sessions.get(&session_id).cloned());
                let effective_cwd = refreshed
                    .as_ref()
                    .and_then(|s| non_blank_verbatim(s.cwd.as_deref()).map(str::to_owned))
                    .or_else(|| {
                        worktree_spec.is_none().then(|| {
                            raw_cwd.or_else(|| resolved_project.and_then(|p| p.path.clone()))
                        })?
                    });
                let execution_target = refreshed
                    .as_ref()
                    .and_then(|s| serde_json::to_value(&s.execution_target).ok())
                    .unwrap_or(Value::Null);

                return response(json!({
                    "node": node.id,
                    "session_id": session_id,
                    "kind": "shell",
                    "tab_id": tab_id,
                    "pane_id": pane_id,
                    "runtime": "shell",
                    "role_id": Value::Null,
                    "role_handle": Value::Null,
                    "project_id": resolved_project.map(|p| p.id.clone()),
                    "cwd": effective_cwd,
                    "execution_target": execution_target,
                }));
            }

            let (resolved_role, resolved_runtime_name) = if let Some(role_ref) = role.as_deref() {
                let role = resolve_remote_role(&catalog, role_ref)?;
                (Some(role), None)
            } else {
                let rt_ref = runtime
                    .as_deref()
                    .expect("validate_remote_session_command requires role or runtime");
                let rt = resolve_remote_runtime(&catalog, node, rt_ref)?;
                (None, Some(rt.name.clone()))
            };

            require_local_session_launch_support(local_launch_supported, "start a remote chat")?;
            require_feature(&features, "startChat", node, "start a remote chat")?;
            require_feature(
                &features,
                CREATE_TAB_FEATURE,
                node,
                "create a tab for a remote chat",
            )?;
            if initial_prompt.is_some() {
                require_feature(
                    &features,
                    START_CHAT_PROMPT_FEATURE,
                    node,
                    "start a remote chat with an initial prompt",
                )?;
            }
            if worktree_spec.is_some() {
                require_feature(
                    &features,
                    WORKTREE_START_FEATURE,
                    node,
                    "start a remote chat in a git worktree",
                )?;
            }

            let wire_speed = match speed {
                None | Some(SpeedArg::Inherit) => None,
                Some(SpeedArg::Standard) => Some("standard".to_owned()),
                Some(SpeedArg::Fast) => Some("fast".to_owned()),
            };

            let action_desc = "starting remote chat";
            let list_hint = remote_session_list_hint(node);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::StartChat {
                        id: 0,
                        role: resolved_role.map(|r| r.id.clone()),
                        runtime: resolved_runtime_name.clone(),
                        model: model.clone(),
                        effort: effort.clone(),
                        speed: wire_speed,
                        project: resolved_project.map(|p| p.id.clone()),
                        cwd: raw_cwd.clone(),
                        worktree: worktree_spec.clone(),
                        initial_prompt,
                        create_tab: true,
                        cols: DEFAULT_REMOTE_COLS,
                        rows: DEFAULT_REMOTE_ROWS,
                    })),
                )
                .await
                .map_err(|error| write_error(node, action_desc, &list_hint, error))?;

            let (session_id, tab_id, pane_id) =
                parse_create_tab_reply(node, action_desc, &reply.result)?;

            let refreshed = client
                .remote_overview(&node.id)
                .await
                .ok()
                .and_then(|overview| overview.sessions.get(&session_id).cloned());
            let effective_runtime = refreshed
                .as_ref()
                .and_then(|s| non_empty_str(s.runtime.as_deref()).map(str::to_owned))
                .or(resolved_runtime_name)
                .or_else(|| resolved_role.map(|r| r.runtime.clone()));
            let effective_role_handle = refreshed
                .as_ref()
                .and_then(|s| non_empty_str(s.role_handle.as_deref()).map(str::to_owned))
                .or_else(|| resolved_role.map(|r| r.handle.clone()));
            let effective_cwd = refreshed
                .as_ref()
                .and_then(|s| non_blank_verbatim(s.cwd.as_deref()).map(str::to_owned))
                .or_else(|| {
                    worktree_spec.is_none().then(|| {
                        raw_cwd.or_else(|| resolved_project.and_then(|p| p.path.clone()))
                    })?
                });
            let execution_target = refreshed
                .as_ref()
                .and_then(|s| serde_json::to_value(&s.execution_target).ok())
                .unwrap_or(Value::Null);

            response(json!({
                "node": node.id,
                "session_id": session_id,
                "kind": "chat",
                "tab_id": tab_id,
                "pane_id": pane_id,
                "runtime": effective_runtime,
                "role_id": resolved_role.map(|r| r.id.clone()),
                "role_handle": effective_role_handle,
                "project_id": resolved_project.map(|p| p.id.clone()),
                "cwd": effective_cwd,
                "execution_target": execution_target,
            }))
        }
        SessionCommand::Stop { session } => {
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, session)?;
            let target_id = resolved_id.to_owned();
            match &resolved_session.kind {
                companion::SessionKind::Chat | companion::SessionKind::Agent => {
                    require_feature(&features, "stop", node, "stop a remote session")?;
                    let action_desc = format!("stopping session {target_id}");
                    let show_hint = remote_session_show_hint(node, &target_id);
                    let reply = client
                        .remote_request(
                            &node.id,
                            ClientMessage::Action(Box::new(ActionRequest::Stop {
                                id: 0,
                                session: target_id.clone(),
                            })),
                        )
                        .await
                        .map_err(|error| write_error(node, &action_desc, &show_hint, error))?;
                    ensure_null_reply(node, &action_desc, &show_hint, &reply.result)?;
                }
                companion::SessionKind::Shell => {
                    require_feature(&features, "close", node, "close a remote terminal")?;
                    let action_desc = format!("closing terminal {target_id}");
                    let list_hint = remote_session_list_hint(node);
                    let reply = client
                        .remote_request(
                            &node.id,
                            ClientMessage::Action(Box::new(ActionRequest::Close {
                                id: 0,
                                session: target_id.clone(),
                            })),
                        )
                        .await
                        .map_err(|error| write_error(node, &action_desc, &list_hint, error))?;
                    ensure_null_reply(node, &action_desc, &list_hint, &reply.result)?;
                }
                companion::SessionKind::Unrecognized(kind) => {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "session {target_id} has unsupported kind {kind:?} and cannot be stopped remotely"
                        ),
                    });
                }
            }
            response(json!({
                "node": node.id,
                "session_id": target_id,
            }))
        }
        SessionCommand::Resume { session } => {
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, session)?;
            let target_id = resolved_id.to_owned();
            match &resolved_session.kind {
                companion::SessionKind::Chat | companion::SessionKind::Agent => {}
                companion::SessionKind::Shell => {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "session {target_id} is a terminal; terminals cannot be resumed"
                        ),
                    });
                }
                companion::SessionKind::Unrecognized(kind) => {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "session {target_id} has unsupported kind {kind:?} and cannot be resumed"
                        ),
                    });
                }
            }
            require_feature(&features, "resume", node, "resume a remote session")?;
            let action_desc = format!("resuming session {target_id}");
            let show_hint = remote_session_show_hint(node, &target_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Resume {
                        id: 0,
                        session: target_id.clone(),
                        cols: DEFAULT_REMOTE_COLS,
                        rows: DEFAULT_REMOTE_ROWS,
                        restore_in_main: false,
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action_desc, &show_hint, error))?;
            let acknowledged_id =
                parse_session_id_reply(node, &action_desc, &target_id, &reply.result)?;
            response(json!({
                "node": node.id,
                "session_id": acknowledged_id,
            }))
        }
        SessionCommand::Restart { session } => {
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, session)?;
            let target_id = resolved_id.to_owned();
            match &resolved_session.kind {
                companion::SessionKind::Agent => {}
                companion::SessionKind::Chat
                | companion::SessionKind::Shell
                | companion::SessionKind::Unrecognized(_) => {
                    return Err(CliError {
                        code: 1,
                        message: "only mission slots can be restarted".into(),
                    });
                }
            }
            require_feature(&features, "restart", node, "restart a remote mission slot")?;
            let action_desc = format!("restarting session {target_id}");
            let show_hint = remote_session_show_hint(node, &target_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Restart {
                        id: 0,
                        session: target_id.clone(),
                        cols: DEFAULT_REMOTE_COLS,
                        rows: DEFAULT_REMOTE_ROWS,
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action_desc, &show_hint, error))?;
            let acknowledged_id =
                parse_session_id_reply(node, &action_desc, &target_id, &reply.result)?;
            response(json!({
                "node": node.id,
                "session_id": acknowledged_id,
            }))
        }
        SessionCommand::Rename { session, title } => {
            let trimmed_title = title.trim().to_owned();
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, session)?;
            let target_id = resolved_id.to_owned();
            ensure_direct_chat_for_mutation(&target_id, resolved_session, "renamed")?;
            require_feature(&features, "rename", node, "rename a remote chat")?;
            let action_desc = format!("renaming chat {target_id}");
            let show_hint = remote_session_show_hint(node, &target_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Rename {
                        id: 0,
                        target: ActionTarget {
                            kind: ActionKind::Session,
                            id: target_id.clone(),
                        },
                        name: trimmed_title.clone(),
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action_desc, &show_hint, error))?;
            ensure_null_reply(node, &action_desc, &show_hint, &reply.result)?;
            response(json!({
                "node": node.id,
                "session_id": target_id,
                "title": trimmed_title,
            }))
        }
        SessionCommand::Pin { session } | SessionCommand::Unpin { session } => {
            let pinned = matches!(command, SessionCommand::Pin { .. });
            let verb_past = if pinned { "pinned" } else { "unpinned" };
            let verb_inf = if pinned { "pin" } else { "unpin" };
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, session)?;
            let target_id = resolved_id.to_owned();
            ensure_direct_chat_for_mutation(&target_id, resolved_session, verb_past)?;
            let index = RemoteOverviewIndex::build(&overview);
            let tab = index
                .unique_chat_tab(&target_id)
                .map_err(|reason| CliError {
                    code: 1,
                    message: format!(
                        "cannot {verb_inf} session {target_id} on {}: {reason}",
                        node.name
                    ),
                })?;
            let tab_id = tab.id.clone();
            require_feature(&features, "pin", node, "pin or unpin a remote chat tab")?;
            let action_desc = format!(
                "{} chat {target_id} (tab {tab_id})",
                if pinned { "pinning" } else { "unpinning" }
            );
            let show_hint = remote_session_show_hint(node, &target_id);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Pin {
                        id: 0,
                        target: ActionTarget {
                            kind: ActionKind::Tab,
                            id: tab_id,
                        },
                        pinned,
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action_desc, &show_hint, error))?;
            ensure_null_reply(node, &action_desc, &show_hint, &reply.result)?;
            response(json!({
                "node": node.id,
                "session_id": target_id,
                "pinned": pinned,
            }))
        }
        SessionCommand::Fork { session, title } => {
            let normalized_title = title.as_deref().map(|t| t.trim().to_owned());
            let (overview, features, local_launch_supported) =
                fetch_remote_overview_with_support(client, node).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, session)?;
            let target_id = resolved_id.to_owned();
            ensure_direct_chat_for_mutation(&target_id, resolved_session, "forked")?;
            require_local_session_launch_support(local_launch_supported, "fork a remote chat")?;
            require_feature(&features, "fork", node, "fork a remote chat")?;
            require_feature(
                &features,
                CREATE_TAB_FEATURE,
                node,
                "create a tab for a forked remote chat",
            )?;
            let action_desc = format!("forking chat {target_id}");
            let list_hint = remote_session_list_hint(node);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Fork {
                        id: 0,
                        session: target_id,
                        title: normalized_title,
                        create_tab: true,
                        cols: DEFAULT_REMOTE_COLS,
                        rows: DEFAULT_REMOTE_ROWS,
                    })),
                )
                .await
                .map_err(|error| write_error(node, &action_desc, &list_hint, error))?;
            let (new_session_id, tab_id, pane_id) =
                parse_create_tab_reply(node, &action_desc, &reply.result)?;
            response(json!({
                "node": node.id,
                "session_id": new_session_id,
                "tab_id": tab_id,
                "pane_id": pane_id,
            }))
        }
        SessionCommand::Archive {
            session,
            with_missions,
        } => {
            let (overview, features) = fetch_remote_overview_with_features(client, node).await?;
            let (resolved_id, resolved_session) = resolve_remote_session(&overview, session)?;
            let target_id = resolved_id.to_owned();
            match &resolved_session.kind {
                companion::SessionKind::Chat => {}
                companion::SessionKind::Agent => {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "session {target_id} is mission-scoped; only direct chats can be archived"
                        ),
                    });
                }
                companion::SessionKind::Shell => {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "session {target_id} is a terminal; terminals close rather than archive"
                        ),
                    });
                }
                companion::SessionKind::Unrecognized(kind) => {
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "session {target_id} has unsupported kind {kind:?}; only direct chats can be archived"
                        ),
                    });
                }
            }
            require_feature(&features, "archive", node, "archive a remote chat")?;
            if *with_missions {
                require_feature(
                    &features,
                    ARCHIVE_WITH_MISSIONS_FEATURE,
                    node,
                    "archive a remote chat together with its linked missions",
                )?;
            }
            let list_hint = remote_session_list_hint(node);
            let reply = client
                .remote_request(
                    &node.id,
                    ClientMessage::Action(Box::new(ActionRequest::Archive {
                        id: 0,
                        target: ActionTarget {
                            kind: ActionKind::Session,
                            id: target_id.clone(),
                        },
                        with_missions: *with_missions,
                    })),
                )
                .await
                .map_err(|error| {
                    if *with_missions {
                        combined_archive_error(node, &target_id, error)
                    } else {
                        write_error(
                            node,
                            &format!("archiving chat {target_id}"),
                            &list_hint,
                            error,
                        )
                    }
                })?;

            if *with_missions {
                let sessions_hint = remote_session_list_hint(node);
                let missions_hint = remote_mission_list_hint(node);
                let items = reply
                    .result
                    .get("archivedMissions")
                    .and_then(Value::as_array);
                let archived_mission_ids: Vec<_> = items
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|id| valid_id(id))
                    .collect();
                if items.is_none_or(|items| items.len() != archived_mission_ids.len()) {
                    let known = if archived_mission_ids.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " Reported mission IDs include {}.",
                            archived_mission_ids.join(", ")
                        )
                    };
                    return Err(CliError {
                        code: 1,
                        message: format!(
                            "{} returned an invalid receipt while archiving chat {target_id} with linked missions. The chat or some linked missions may already be archived.{known} Inspect with `{sessions_hint}` and `{missions_hint}`.",
                            node.name
                        ),
                    });
                }
                response(json!({
                    "node": node.id,
                    "session_id": target_id,
                    "archived_mission_ids": archived_mission_ids,
                }))
            } else {
                ensure_null_reply(
                    node,
                    &format!("archiving chat {target_id}"),
                    &list_hint,
                    &reply.result,
                )?;
                response(json!({
                    "node": node.id,
                    "session_id": target_id,
                }))
            }
        }
        SessionCommand::Capture { .. }
        | SessionCommand::Send { .. }
        | SessionCommand::SendKey { .. }
        | SessionCommand::Unarchive { .. } => {
            unreachable!("validate_remote_session_command rejected unsupported session verb")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::remote_write::{
        host_error, ACCESSIBLE_FOLDER_ERROR, HOST_REFUSED_ERROR, HOST_UNSERVED_ERROR,
    };
    use super::*;
    use runner_core::companion::ErrorCode;
    use runner_core::companion::{
        CatalogCrew, CatalogProject, CatalogRole, CatalogRuntime, Checkout, CheckoutKind, Member,
        MissionPhase, MissionState, Pane, Project, Session, SessionKind, SessionStatus,
        SplitDirection, Status, Tab,
    };
    use runner_core::protocol::{
        ScopedSessionArchiveOutput, ScopedSessionEntry, ScopedSessionForkOutput,
        ScopedSessionIdOutput, ScopedSessionPinOutput, ScopedSessionRenameOutput,
        ScopedSessionShow, ScopedSessionStartOutput, SessionStatus as ProtoSessionStatus,
        SpawnedSession,
    };
    use runner_core::remote::{
        Computer, HostInfo, RemoteResult, RemoteStatus, RemoteTrust, RouteKind,
    };
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::Mutex;

    const LOCAL_FP: &str = "1111 2222 3333 4444 5555";
    const STUDIO_FP: &str = "a1b2 c3d4 e5f6 7890 abcd";

    fn all_session_features() -> Vec<&'static str> {
        vec![
            "overview",
            "catalog",
            "startChat",
            START_CHAT_PROMPT_FEATURE,
            "startShell",
            CREATE_TAB_FEATURE,
            WORKTREE_START_FEATURE,
            "stop",
            "close",
            "resume",
            "restart",
            "rename",
            "pin",
            "fork",
            "archive",
            ARCHIVE_WITH_MISSIONS_FEATURE,
        ]
    }

    fn make_session(
        kind: SessionKind,
        title: &str,
        runtime: Option<&str>,
        status: Status,
    ) -> Session {
        Session {
            kind,
            title: title.into(),
            runtime: runtime.map(str::to_owned),
            role_handle: None,
            model: None,
            effort: None,
            cwd: None,
            status: SessionStatus {
                startup_error: None,
                codex_workspace_error: None,
                status,
                reason: None,
                unread: false,
                error_acknowledged: false,
                interrupted_since: None,
            },
            checkout: None,
            resumable: None,
            title_pinned: None,
            default_title: None,
            execution_target: Default::default(),
        }
    }

    fn rich_catalog() -> Catalog {
        Catalog {
            roles: vec![
                CatalogRole {
                    id: "role-coder".into(),
                    name: "Coder".into(),
                    handle: "coder".into(),
                    runtime: "codex".into(),
                    model: Some("gpt-5".into()),
                    effort: Some("high".into()),
                    speed: Some("standard".into()),
                },
                CatalogRole {
                    id: "role-dup-1".into(),
                    name: "Dup 1".into(),
                    handle: "dup".into(),
                    runtime: "codex".into(),
                    model: None,
                    effort: None,
                    speed: None,
                },
                CatalogRole {
                    id: "role-dup-2".into(),
                    name: "Dup 2".into(),
                    handle: "dup".into(),
                    runtime: "claude-code".into(),
                    model: None,
                    effort: None,
                    speed: None,
                },
            ],
            runtimes: vec![
                CatalogRuntime {
                    installed_version: Some("1.0.0".into()),
                    available_version: None,
                    min_version: None,
                    below_minimum: false,
                    name: "codex".into(),
                    label: "Codex".into(),
                    available: true,
                    enabled: true,
                    native_fork: true,
                    default_model: Some("gpt-5".into()),
                    default_effort: Some("high".into()),
                    models: vec![],
                    efforts: vec![],
                    speeds: vec!["standard".into(), "fast".into()],
                },
                CatalogRuntime {
                    installed_version: Some("2.0.0".into()),
                    available_version: None,
                    min_version: None,
                    below_minimum: false,
                    name: "future-agent".into(),
                    label: "Future Agent".into(),
                    available: true,
                    enabled: true,
                    native_fork: false,
                    default_model: None,
                    default_effort: None,
                    models: vec![],
                    efforts: vec![],
                    speeds: vec![],
                },
            ],
            accounts: vec![],
            active_account: String::new(),
            crews: Vec::<CatalogCrew>::new(),
            projects: vec![
                CatalogProject {
                    id: "proj-runner".into(),
                    name: "Runner".into(),
                    path: Some("/host/repos/runner".into()),
                },
                CatalogProject {
                    id: "proj-pathless".into(),
                    name: "Notes".into(),
                    path: None,
                },
                CatalogProject {
                    id: "proj-dup-1".into(),
                    name: "Dup".into(),
                    path: Some("/host/dup1".into()),
                },
                CatalogProject {
                    id: "proj-dup-2".into(),
                    name: "Dup".into(),
                    path: Some("/host/dup2".into()),
                },
            ],
            recent_folders: vec![],
        }
    }

    fn rich_overview() -> Overview {
        let mut sessions = BTreeMap::new();

        let mut chat_left = make_session(
            SessionKind::Chat,
            "Frontman Chat",
            Some("claude-code"),
            Status::Idle,
        );
        chat_left.role_handle = Some("lead".into());
        chat_left.model = Some("sonnet".into());
        chat_left.effort = Some("high".into());
        chat_left.cwd = Some("/host/repos/runner".into());
        chat_left.resumable = Some(true);
        chat_left.checkout = Some(Checkout::Git {
            top: "/host/repos/runner".into(),
            main_checkout: "/host/repos/runner".into(),
            kind: CheckoutKind::Main,
            managed: false,
            branch: Some("main".into()),
            commit: Some("abc1234".into()),
            missing: false,
            missing_branch: None,
            candidate_branches: vec![],
            auto_base: None,
        });
        sessions.insert("01S_CHAT_LEFT".into(), chat_left);

        let mut chat_right = make_session(
            SessionKind::Chat,
            "Review Chat",
            Some("codex"),
            Status::Working,
        );
        chat_right.cwd = Some("/host/repos/runner".into());
        sessions.insert("01S_CHAT_RIGHT".into(), chat_right);

        let mut shell_pane = make_session(SessionKind::Shell, "zsh", Some("shell"), Status::Idle);
        shell_pane.cwd = Some("/host/repos/runner".into());
        sessions.insert("01S_SHELL_PANE".into(), shell_pane);

        let shell_tab_attached =
            make_session(SessionKind::Shell, "tab-shell", Some("shell"), Status::Idle);
        sessions.insert("01S_SHELL_TAB".into(), shell_tab_attached);

        let mut chat_stopped = make_session(
            SessionKind::Chat,
            "Stopped Recents",
            Some("codex"),
            Status::Stopped,
        );
        chat_stopped.cwd = Some("/host/tmp/scratch".into());
        sessions.insert("01S_CHAT_STOPPED".into(), chat_stopped);

        let chat_orphan = make_session(
            SessionKind::Chat,
            "Orphan Unknown Pane",
            Some("codex"),
            Status::NeedsYou,
        );
        sessions.insert("01S_CHAT_ORPHAN".into(), chat_orphan);

        let chat_dup_tab = make_session(
            SessionKind::Chat,
            "Duplicate Tab Chat",
            Some("codex"),
            Status::Idle,
        );
        sessions.insert("01S_CHAT_DUPTAB".into(), chat_dup_tab);

        let mut member_live =
            make_session(SessionKind::Agent, "coder", Some("codex"), Status::Starting);
        member_live.cwd = Some("/host/repos/runner".into());
        sessions.insert("01S_MEMBER_LIVE".into(), member_live);

        let member_err = make_session(
            SessionKind::Agent,
            "qa-slot",
            Some("claude-code"),
            Status::Error,
        );
        sessions.insert("01S_MEMBER_ERR".into(), member_err);

        let shell_drawer = make_session(
            SessionKind::Shell,
            "mission-drawer",
            Some("shell"),
            Status::Idle,
        );
        sessions.insert("01S_SHELL_DRAWER".into(), shell_drawer);

        let shell_two_missions = make_session(
            SessionKind::Shell,
            "ambig-drawer",
            Some("shell"),
            Status::Idle,
        );
        sessions.insert("01S_SHELL_TWO_M".into(), shell_two_missions);

        let shell_tab_and_mission = make_session(
            SessionKind::Shell,
            "tab-wins-shell",
            Some("shell"),
            Status::Idle,
        );
        sessions.insert("01S_SHELL_BOTH".into(), shell_tab_and_mission);

        let unknown_kind = make_session(
            SessionKind::Unrecognized("notebook".into()),
            "Future Widget",
            Some("future"),
            Status::Unrecognized("paused".into()),
        );
        sessions.insert("01S_UNKNOWN_KIND".into(), unknown_kind);

        Overview {
            projects: vec![
                Project {
                    id: "proj-runner".into(),
                    name: "Runner".into(),
                },
                Project {
                    id: "proj-dup-1".into(),
                    name: "Dup".into(),
                },
                Project {
                    id: "proj-dup-2".into(),
                    name: "Dup".into(),
                },
            ],
            tabs: vec![
                Tab {
                    id: "tab-split".into(),
                    project: Some("proj-runner".into()),
                    name: "Main Split".into(),
                    pinned: true,
                    panes: Pane::Split {
                        split: SplitDirection::Row,
                        sizes: [0.5, 0.5],
                        a: Box::new(Pane::Leaf {
                            session: Some("01S_CHAT_LEFT".into()),
                        }),
                        b: Box::new(Pane::Split {
                            split: SplitDirection::Column,
                            sizes: [0.5, 0.5],
                            a: Box::new(Pane::Leaf {
                                session: Some("01S_CHAT_RIGHT".into()),
                            }),
                            b: Box::new(Pane::Leaf {
                                session: Some("01S_SHELL_PANE".into()),
                            }),
                        }),
                    },
                    shells: vec!["01S_SHELL_TAB".into(), "01S_SHELL_BOTH".into()],
                    has_local_files: false,
                },
                Tab {
                    id: "tab-recents".into(),
                    project: None,
                    name: "Scratch".into(),
                    pinned: false,
                    panes: Pane::Leaf {
                        session: Some("01S_CHAT_STOPPED".into()),
                    },
                    shells: vec![],
                    has_local_files: false,
                },
                Tab {
                    id: "tab-unknown".into(),
                    project: Some("proj-runner".into()),
                    name: "Future Layout".into(),
                    pinned: false,
                    panes: Pane::Unknown(json!({"kind": "grid", "cells": ["01S_CHAT_ORPHAN"]})),
                    shells: vec![],
                    has_local_files: false,
                },
                Tab {
                    id: "tab-dup-1".into(),
                    project: Some("proj-runner".into()),
                    name: "Dup 1".into(),
                    pinned: false,
                    panes: Pane::Leaf {
                        session: Some("01S_CHAT_DUPTAB".into()),
                    },
                    shells: vec![],
                    has_local_files: false,
                },
                Tab {
                    id: "tab-dup-2".into(),
                    project: Some("proj-runner".into()),
                    name: "Dup 2".into(),
                    pinned: false,
                    panes: Pane::Leaf {
                        session: Some("01S_CHAT_DUPTAB".into()),
                    },
                    shells: vec![],
                    has_local_files: false,
                },
            ],
            missions: vec![
                companion::Mission {
                    id: "01M10000000000000000000001".into(),
                    project: Some("proj-runner".into()),
                    title: "Mission One".into(),
                    crew: "Duo".into(),
                    state: MissionState::Running,
                    pinned: false,
                    members: vec![Member {
                        handle: "coder".into(),
                        session: "01S_MEMBER_LIVE".into(),
                        lead: true,
                    }],
                    asks: vec![],
                    shells: vec![
                        "01S_SHELL_DRAWER".into(),
                        "01S_SHELL_TWO_M".into(),
                        "01S_SHELL_BOTH".into(),
                    ],
                    linked_chat: None,
                    phase: Some(MissionPhase::Working),
                    cwd: Some("/host/repos/runner".into()),
                    checkout: None,
                    removed_handles: vec![],
                },
                companion::Mission {
                    id: "01M20000000000000000000002".into(),
                    project: None,
                    title: "Mission Two".into(),
                    crew: String::new(),
                    state: MissionState::Stopped,
                    pinned: false,
                    members: vec![Member {
                        handle: "qa".into(),
                        session: "01S_MEMBER_ERR".into(),
                        lead: false,
                    }],
                    asks: vec![],
                    shells: vec!["01S_SHELL_TWO_M".into()],
                    linked_chat: None,
                    phase: Some(MissionPhase::Failed),
                    cwd: None,
                    checkout: None,
                    removed_handles: vec![],
                },
            ],
            sessions,
            sidebar: None,
            terminal_palette: None,
        }
    }

    struct ScriptedSessionCaller {
        overview: Overview,
        refreshed_overview: Option<Result<Overview, CliError>>,
        catalog: Catalog,
        features: Vec<String>,
        local_session_launch: bool,
        overview_error: Option<CliError>,
        write_replies: Mutex<VecDeque<Result<Value, RemoteRequestError>>>,
        sent_requests: Mutex<Vec<ClientMessage>>,
        local_ops: Mutex<Vec<String>>,
    }

    impl ScriptedSessionCaller {
        fn new(features: Vec<&str>) -> Self {
            Self {
                overview: rich_overview(),
                refreshed_overview: None,
                catalog: rich_catalog(),
                features: features.into_iter().map(str::to_owned).collect(),
                local_session_launch: true,
                overview_error: None,
                write_replies: Mutex::new(VecDeque::new()),
                sent_requests: Mutex::new(Vec::new()),
                local_ops: Mutex::new(Vec::new()),
            }
        }

        fn push_write(&self, outcome: Result<Value, RemoteRequestError>) {
            self.write_replies.lock().unwrap().push_back(outcome);
        }

        fn write_requests(&self) -> Vec<ActionRequest> {
            self.sent_requests
                .lock()
                .unwrap()
                .iter()
                .filter_map(|msg| match msg {
                    ClientMessage::Action(action)
                        if !matches!(action.as_ref(), ActionRequest::Catalog { .. }) =>
                    {
                        Some((**action).clone())
                    }
                    _ => None,
                })
                .collect()
        }

        fn local_ops(&self) -> Vec<String> {
            self.local_ops.lock().unwrap().clone()
        }
    }

    impl Caller for ScriptedSessionCaller {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            self.local_ops.lock().unwrap().push(format!("call:{name}"));
            match name {
                "project_list" => response(json!([])),
                "role_list" => response(json!([{"id": "local-role", "handle": "coder"}])),
                _ => response(json!({})),
            }
        }

        async fn session_list_scoped_v2(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            filter: runner_core::protocol::SessionListFilter,
        ) -> Result<Vec<ScopedSessionEntry>, CliError> {
            self.local_ops.lock().unwrap().push(format!(
                "local:list:archived={}:tab={:?}",
                filter.archived, filter.tab
            ));
            Ok(vec![])
        }

        async fn session_start_scoped(
            &self,
            _args: runner_core::protocol::ScopedSessionStartArgs,
        ) -> Result<ScopedSessionStartOutput, CliError> {
            self.local_ops.lock().unwrap().push("local:start".into());
            Ok(ScopedSessionStartOutput {
                session_id: "01S_LOCAL_NEW".into(),
                kind: runner_core::protocol::SessionKind::Chat,
                tab_id: Some("tab-local".into()),
                pane_id: Some("pane-local".into()),
                runtime: "codex".into(),
                role_id: None,
                handle: String::new(),
                project_id: None,
                cwd: Some("/local".into()),
                execution_target: Default::default(),
            })
        }

        async fn session_show_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: Option<&str>,
        ) -> Result<ScopedSessionShow, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:show:{reference:?}"));
            Ok(ScopedSessionShow {
                session_id: reference.unwrap_or("01S_CALLER_LOCAL").into(),
                kind: runner_core::protocol::SessionKind::Chat,
                title: Some("Local".into()),
                live_title: None,
                runtime: "codex".into(),
                command: None,
                role_handle: None,
                model: None,
                effort: None,
                speed: None,
                execution_target: Default::default(),
                project_id: None,
                project_name: None,
                mission_id: None,
                handle: None,
                tab_id: None,
                pane_id: None,
                pinned: false,
                archived_at: None,
                resumable: false,
                forkable: false,
                agent_session_key: None,
                cwd: None,
                status: ProtoSessionStatus::Running,
                lifecycle: runner_core::protocol::Lifecycle::Running,
                activity: None,
                agent_status: Default::default(),
                live_cwd: None,
                has_foreground_process: None,
            })
        }

        async fn session_stop_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: &str,
        ) -> Result<ScopedSessionIdOutput, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:stop:{reference}"));
            Ok(ScopedSessionIdOutput {
                session_id: reference.into(),
            })
        }

        async fn session_resume_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: &str,
        ) -> Result<SpawnedSession, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:resume:{reference}"));
            Ok(SpawnedSession {
                id: reference.into(),
                mission_id: None,
                role_id: None,
                handle: String::new(),
                pid: None,
            })
        }

        async fn session_restart_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: &str,
        ) -> Result<SpawnedSession, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:restart:{reference}"));
            Ok(SpawnedSession {
                id: reference.into(),
                mission_id: None,
                role_id: None,
                handle: String::new(),
                pid: None,
            })
        }

        async fn session_archive_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: &str,
            with_missions: bool,
        ) -> Result<ScopedSessionArchiveOutput, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:archive:{reference}:{with_missions}"));
            Ok(ScopedSessionArchiveOutput {
                session_id: reference.into(),
                archived_mission_ids: with_missions.then_some(vec![]),
            })
        }

        async fn session_rename_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: &str,
            title: String,
        ) -> Result<ScopedSessionRenameOutput, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:rename:{reference}:{title}"));
            Ok(ScopedSessionRenameOutput {
                session_id: reference.into(),
                title,
            })
        }

        async fn session_pin_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: &str,
            pinned: bool,
        ) -> Result<ScopedSessionPinOutput, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:pin:{reference}:{pinned}"));
            Ok(ScopedSessionPinOutput {
                session_id: reference.into(),
                pinned,
            })
        }

        async fn session_fork_scoped(
            &self,
            _caller: runner_core::protocol::SessionCaller,
            reference: &str,
            _title: Option<String>,
        ) -> Result<ScopedSessionForkOutput, CliError> {
            self.local_ops
                .lock()
                .unwrap()
                .push(format!("local:fork:{reference}"));
            Ok(ScopedSessionForkOutput {
                session_id: "01S_LOCAL_FORK".into(),
                tab_id: None,
                pane_id: None,
            })
        }

        async fn remote_status(&self) -> Result<RemoteStatus, CliError> {
            Ok(RemoteStatus {
                fingerprint: Some(LOCAL_FP.into()),
                host_name: Some("LocalBook".into()),
                ..Default::default()
            })
        }

        async fn remote_trust(&self) -> Result<RemoteTrust, CliError> {
            Ok(RemoteTrust {
                fingerprint: Some(LOCAL_FP.into()),
                ..Default::default()
            })
        }

        async fn remote_computers(&self) -> Result<Vec<Computer>, CliError> {
            Ok(vec![
                Computer {
                    id: LOCAL_FP.into(),
                    fingerprint: LOCAL_FP.into(),
                    name: "LocalBook".into(),
                    is_self: true,
                    online: true,
                    paired: true,
                    ..Default::default()
                },
                Computer {
                    id: STUDIO_FP.into(),
                    fingerprint: STUDIO_FP.into(),
                    name: "Studio".into(),
                    info: HostInfo::normalized("Studio", "macos", "aarch64", "macOS 15", "0.22.3"),
                    online: true,
                    paired: true,
                    active_route: Some(RouteKind::Lan),
                    available_routes: vec![RouteKind::Lan],
                    ..Default::default()
                },
            ])
        }

        async fn remote_overview(&self, _computer: &str) -> Result<Overview, CliError> {
            if let Some(err) = &self.overview_error {
                return Err(CliError {
                    code: err.code,
                    message: err.message.clone(),
                });
            }
            if let Some(refreshed) = &self.refreshed_overview {
                return match refreshed {
                    Ok(ov) => Ok(ov.clone()),
                    Err(err) => Err(CliError {
                        code: err.code,
                        message: err.message.clone(),
                    }),
                };
            }
            Ok(self.overview.clone())
        }

        async fn remote_request(
            &self,
            _computer: &str,
            request: ClientMessage,
        ) -> Result<RemoteResult, RemoteRequestError> {
            self.sent_requests.lock().unwrap().push(request.clone());
            let result = match request {
                ClientMessage::Overview(_) => {
                    if let Some(err) = &self.overview_error {
                        return Err(RemoteRequestError::BeforeSubmission(ClientError::Protocol(
                            err.message.clone(),
                        )));
                    }
                    serde_json::to_value(&self.overview).unwrap()
                }
                ClientMessage::Action(action) => match *action {
                    ActionRequest::Catalog { .. } => serde_json::to_value(&self.catalog).unwrap(),
                    _ => match self.write_replies.lock().unwrap().pop_front() {
                        Some(Ok(val)) => val,
                        Some(Err(err)) => return Err(err),
                        None => panic!("unscripted remote write action: {action:?}"),
                    },
                },
                other => panic!("unexpected remote_request {other:?}"),
            };
            Ok(RemoteResult {
                result,
                features: self.features.clone(),
                supports_remote_session_launch: self.local_session_launch,
                supports_remote_mission_extensions: true,
            })
        }
    }

    async fn run_argv(
        caller: &ScriptedSessionCaller,
        argv: &[&str],
        context: &BusContext,
        session: Option<&str>,
        stdin: &[u8],
    ) -> Result<(ToolResponse, Option<String>, Cli), CliError> {
        let cli = Cli::try_parse_from(argv).map_err(|e| CliError::usage(e.to_string()))?;
        validate_remote_with(&cli, context, session, |_| None)?;
        let (resp, host) =
            run_connected_with_stdin_and_host(caller, &cli, context, session, stdin).await?;
        Ok((resp, host, cli))
    }

    #[tokio::test]
    async fn flag_placement_local_passthrough_and_caller_isolation_1807() {
        // 1. Flag placement before, middle, and after subcommand for all 11 supported verbs.
        for argv in [
            vec!["runner", "--node", "Studio", "session", "list"],
            vec!["runner", "session", "list", "--node", "Studio"],
            vec!["runner", "session", "--node=Studio", "list"],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "01S_CHAT_LEFT",
            ],
            vec![
                "runner",
                "session",
                "show",
                "01S_CHAT_LEFT",
                "--node",
                "Studio",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host/x",
            ],
            vec![
                "runner", "session", "start", "coder", "--cwd", "/host/x", "--node", "Studio",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "stop",
                "01S_CHAT_LEFT",
            ],
            vec![
                "runner",
                "session",
                "stop",
                "01S_CHAT_LEFT",
                "--node",
                "Studio",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "resume",
                "01S_CHAT_STOPPED",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "restart",
                "01S_MEMBER_LIVE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "rename",
                "01S_CHAT_LEFT",
                "New",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "pin",
                "01S_CHAT_LEFT",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "unpin",
                "01S_CHAT_LEFT",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_CHAT_LEFT",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_CHAT_LEFT",
            ],
        ] {
            let cli = Cli::try_parse_from(&argv).unwrap();
            assert_eq!(cli.node.as_deref(), Some("Studio"), "{argv:?}");
            validate_remote_with(&cli, &BusContext::OffBus, None, |_| None).unwrap();
        }

        // 2. Local passthrough: no flag, --node local, and --node LocalBook (current node)
        //    all route locally with zero remote requests, preserving --archived, --tab here, implicit show.
        let caller = ScriptedSessionCaller::new(all_session_features());
        for prefix in [vec![], vec!["--node", "local"], vec!["--node", "LocalBook"]] {
            let mut argv = vec!["runner"];
            argv.extend(&prefix);
            argv.extend(["session", "list", "--archived"]);
            let (_, host, _) = run_argv(&caller, &argv, &BusContext::OffBus, None, b"")
                .await
                .unwrap();
            assert_eq!(host, None);

            let mut argv = vec!["runner"];
            argv.extend(&prefix);
            argv.extend(["session", "list", "--tab", "here"]);
            run_argv(&caller, &argv, &BusContext::OffBus, Some("01S_CALLER"), b"")
                .await
                .unwrap();

            let mut argv = vec!["runner"];
            argv.extend(&prefix);
            argv.extend(["session", "show"]);
            run_argv(&caller, &argv, &BusContext::OffBus, Some("01S_CALLER"), b"")
                .await
                .unwrap();
        }
        assert!(
            caller.sent_requests.lock().unwrap().is_empty(),
            "local passthrough must send zero remote companion requests"
        );
        assert_eq!(caller.local_ops().len(), 9);

        // 3. Caller isolation inside a mission:
        //    - --node local allows in-scope list/show/stop and refuses operator-only verbs
        //    - ANY non-local --node (even current node LocalBook or Studio) exits 2 before contacting peers
        //    - Incomplete BusContext::Partial exits 2.
        let mission_ctx = BusContext::Mission(MissionEnv {
            crew_id: Some("crew-1".into()),
            mission_id: "01M1".into(),
            handle: "coder".into(),
            event_log: PathBuf::from("/tmp/events.ndjson"),
        });
        let caller = ScriptedSessionCaller::new(all_session_features());
        run_argv(
            &caller,
            &["runner", "--node", "local", "session", "list"],
            &mission_ctx,
            Some("01S_MEMBER"),
            b"",
        )
        .await
        .unwrap();
        run_argv(
            &caller,
            &["runner", "--node", "local", "session", "show"],
            &mission_ctx,
            Some("01S_MEMBER"),
            b"",
        )
        .await
        .unwrap();
        run_argv(
            &caller,
            &["runner", "--node", "local", "session", "stop", "01S_DRAWER"],
            &mission_ctx,
            Some("01S_MEMBER"),
            b"",
        )
        .await
        .unwrap();
        assert_eq!(caller.local_ops().len(), 3);
        assert!(caller.sent_requests.lock().unwrap().is_empty());

        for forbidden in [
            vec!["runner", "--node", "Studio", "session", "list"],
            vec!["runner", "--node", "LocalBook", "session", "list"],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "01S_CHAT_LEFT",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "stop",
                "01S_SHELL_DRAWER",
            ],
            vec![
                "runner", "--node", "local", "session", "start", "coder", "--cwd", "/tmp",
            ],
            vec!["runner", "--node", "local", "session", "resume", "01S_CHAT"],
            vec!["runner", "--node", "local", "session", "restart", "01S_MEM"],
            vec![
                "runner", "--node", "local", "session", "archive", "01S_CHAT",
            ],
            vec![
                "runner", "--node", "local", "session", "rename", "01S_CHAT", "New",
            ],
            vec!["runner", "--node", "local", "session", "pin", "01S_CHAT"],
            vec!["runner", "--node", "local", "session", "unpin", "01S_CHAT"],
            vec!["runner", "--node", "local", "session", "fork", "01S_CHAT"],
            vec!["runner", "--node", "local", "session", "list", "--archived"],
            vec![
                "runner", "--node", "local", "session", "list", "--tab", "here",
            ],
        ] {
            let err = run_argv(&caller, &forbidden, &mission_ctx, Some("01S_MEMBER"), b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 2, "{forbidden:?}: {err:?}");
        }
        assert!(caller.sent_requests.lock().unwrap().is_empty());

        let partial_ctx = BusContext::Partial {
            missing: vec!["RUNNER_EVENT_LOG"],
        };
        let err = run_argv(
            &caller,
            &["runner", "--node", "Studio", "session", "list"],
            &partial_ctx,
            None,
            b"",
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 2);

        // 4. Never fall back to local execution after a remote error.
        let mut failing_remote = ScriptedSessionCaller::new(all_session_features());
        failing_remote.overview_error = Some(CliError {
            code: 1,
            message: "Remote route closed".into(),
        });
        let err = run_argv(
            &failing_remote,
            &["runner", "--node", "Studio", "session", "list"],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(failing_remote.local_ops().is_empty());
    }

    #[tokio::test]
    async fn remote_list_filters_ownership_nested_splits_drawers_unknowns_and_show_1807() {
        let caller = ScriptedSessionCaller::new(all_session_features());

        // Unfiltered list returns all 13 visible sessions with node & snake_case fields.
        let (all, host, cli) = run_argv(
            &caller,
            &["runner", "--node", "Studio", "session", "list"],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(host.as_deref(), Some("Studio"));
        let rows = all.value.as_array().unwrap();
        assert_eq!(rows.len(), 13);
        assert!(rows.iter().all(|r| r["node"] == STUDIO_FP));

        // Human output includes clear host name + local session table headers.
        let mut human = Vec::new();
        let mut stderr = Vec::new();
        assert_eq!(
            emit_output_for_host(
                &cli,
                all.clone(),
                0,
                host.as_deref(),
                &mut human,
                &mut stderr
            ),
            0
        );
        let human_str = String::from_utf8(human).unwrap();
        assert!(human_str.contains("HOST  Studio"), "{human_str}");
        assert!(human_str.contains("TAB / MISSION"), "{human_str}");

        // Quiet output prints one full session ID per line.
        let (_, _, cli_q) = run_argv(
            &caller,
            &["runner", "--node", "Studio", "session", "list", "-q"],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        let mut quiet_out = Vec::new();
        assert_eq!(
            emit_output_for_host(&cli_q, all, 0, host.as_deref(), &mut quiet_out, &mut stderr),
            0
        );
        assert_eq!(String::from_utf8(quiet_out).unwrap().lines().count(), 13);

        // --live excludes Stopped, Error, and Unrecognized("paused").
        let (live, _, _) = run_argv(
            &caller,
            &["runner", "--node", "Studio", "session", "list", "--live"],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        let live_ids: Vec<&str> = live
            .value
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["session_id"].as_str().unwrap())
            .collect();
        assert!(live_ids.contains(&"01S_CHAT_LEFT"));
        assert!(live_ids.contains(&"01S_CHAT_RIGHT"));
        assert!(live_ids.contains(&"01S_CHAT_ORPHAN"));
        assert!(live_ids.contains(&"01S_MEMBER_LIVE"));
        assert!(!live_ids.contains(&"01S_CHAT_STOPPED"));
        assert!(!live_ids.contains(&"01S_MEMBER_ERR"));
        assert!(!live_ids.contains(&"01S_UNKNOWN_KIND"));

        // --kind filters Chat/Member/Shell; unknown kind matches none of them.
        for (kind, must_have, must_not) in [
            ("chat", "01S_CHAT_LEFT", "01S_UNKNOWN_KIND"),
            ("member", "01S_MEMBER_LIVE", "01S_UNKNOWN_KIND"),
            ("shell", "01S_SHELL_DRAWER", "01S_UNKNOWN_KIND"),
        ] {
            let (filtered, _, _) = run_argv(
                &caller,
                &[
                    "runner", "--node", "Studio", "session", "list", "--kind", kind,
                ],
                &BusContext::OffBus,
                None,
                b"",
            )
            .await
            .unwrap();
            let ids: Vec<&str> = filtered
                .value
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["session_id"].as_str().unwrap())
                .collect();
            assert!(ids.contains(&must_have), "kind={kind}: {ids:?}");
            assert!(!ids.contains(&must_not), "kind={kind}: {ids:?}");
        }

        // --tab traverses nested splits (both sides) and includes tab's attached shells.
        let (by_tab, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--tab",
                "tab-split",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        let tab_ids: Vec<&str> = by_tab
            .value
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["session_id"].as_str().unwrap())
            .collect();
        assert_eq!(
            tab_ids,
            vec![
                "01S_CHAT_LEFT",
                "01S_CHAT_RIGHT",
                "01S_SHELL_BOTH",
                "01S_SHELL_PANE",
                "01S_SHELL_TAB",
            ]
        );

        // --mission prefix includes members + verified drawer shells, excluding conflicting/shared shells.
        let (by_mission, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--mission",
                "01M10000",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        let m_ids: Vec<&str> = by_mission
            .value
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["session_id"].as_str().unwrap())
            .collect();
        assert_eq!(m_ids, vec!["01S_MEMBER_LIVE", "01S_SHELL_DRAWER"]);

        // --project by name matches owning tab/mission project, excludes orphan/unknown-pane/Recents/ambiguous.
        let (by_proj, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--project",
                "Runner",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        let p_ids: Vec<&str> = by_proj
            .value
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["session_id"].as_str().unwrap())
            .collect();
        assert!(p_ids.contains(&"01S_CHAT_LEFT"));
        assert!(p_ids.contains(&"01S_MEMBER_LIVE"));
        assert!(p_ids.contains(&"01S_SHELL_DRAWER"));
        assert!(
            !p_ids.contains(&"01S_CHAT_ORPHAN"),
            "unknown pane cannot establish project"
        );
        assert!(
            !p_ids.contains(&"01S_CHAT_STOPPED"),
            "Recents tab has no project"
        );
        assert!(
            !p_ids.contains(&"01S_CHAT_DUPTAB"),
            "duplicate tabs fail closed"
        );

        // --search matches title, member handle, or runtime case-insensitively + intersects filters.
        let (by_handle, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--mission",
                "01M20000",
                "--search",
                "QA",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(by_handle.value.as_array().unwrap().len(), 1);
        assert_eq!(by_handle.value[0]["session_id"], "01S_MEMBER_ERR");

        // Valid query with no matches returns empty array.
        let (empty, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--project",
                "Runner",
                "--search",
                "no-such-match",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(empty.value, json!([]));

        // Ambiguous project name, ambiguous mission prefix, unknown tab, --archived, --tab here all exit 2.
        for bad in [
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--project",
                "Dup",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--project",
                "Missing",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--mission",
                "01M",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--tab",
                "tab-missing",
            ],
            vec![
                "runner", "--node", "Studio", "session", "list", "--tab", "here",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--archived",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "list",
                "--tab",
                "  remote:host:tab1 ",
            ],
        ] {
            let err = run_argv(&caller, &bad, &BusContext::OffBus, Some("01S_CALLER"), b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
        }

        // `session show <prefix>` returns full companion-visible metadata and hides private fields.
        let (shown, show_host, show_cli) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "  01S_CHAT_L  ",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(show_host.as_deref(), Some("Studio"));
        assert_eq!(shown.value["node"], STUDIO_FP);
        assert_eq!(shown.value["session_id"], "01S_CHAT_LEFT");
        assert_eq!(shown.value["kind"], "chat");
        assert_eq!(shown.value["status"], "idle");
        assert_eq!(shown.value["project_id"], "proj-runner");
        assert_eq!(shown.value["project_name"], "Runner");
        assert_eq!(shown.value["tab_id"], "tab-split");
        assert_eq!(shown.value["pinned"], true);
        assert_eq!(shown.value["model"], "sonnet");
        assert_eq!(shown.value["effort"], "high");
        assert_eq!(shown.value["resumable"], true);
        assert_eq!(shown.value["checkout"]["status"], "git");
        assert!(shown.value.get("command").is_none());
        assert!(shown.value.get("agent_session_key").is_none());
        assert!(shown.value.get("env").is_none());

        let mut show_human = Vec::new();
        assert_eq!(
            emit_output_for_host(
                &show_cli,
                shown,
                0,
                show_host.as_deref(),
                &mut show_human,
                &mut stderr
            ),
            0
        );
        let show_human = String::from_utf8(show_human).unwrap();
        assert!(show_human.contains("HOST       Studio"), "{show_human}");
        assert!(show_human.contains("RESUMABLE  true"), "{show_human}");
        assert!(!show_human.contains("COMMAND"), "{show_human}");

        // Orphan chat & unknown-kind show leave unavailable location fields null.
        let (orphan, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "01S_CHAT_ORPHAN",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(orphan.value["tab_id"], Value::Null);
        assert_eq!(orphan.value["project_id"], Value::Null);
        assert_eq!(orphan.value["pinned"], Value::Null);

        let (unk, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "01S_UNKNOWN_KIND",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(unk.value["kind"], "unknown");
        assert_eq!(unk.value["status"], "unknown");

        // Implicit show, ambiguous prefix, missing session, and remote: pseudo-ID exit 2.
        for bad in [
            vec!["runner", "--node", "Studio", "session", "show"],
            vec!["runner", "--node", "Studio", "session", "show", "01S_CHAT_"],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "01S_MISSING",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "  remote:host:s1 ",
            ],
        ] {
            let err = run_argv(&caller, &bad, &BusContext::OffBus, Some("01S_CALLER"), b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
        }
        assert!(caller.write_requests().is_empty());
    }

    #[tokio::test]
    async fn remote_start_prompts_host_paths_shells_overrides_and_lagging_overview_1807() {
        let temp = tempfile::tempdir().unwrap();
        let prompt_file = temp.path().join("prompt.txt");
        let secret_file_prompt = "SECRET-FROM-CALLER-FILE-1807";
        std::fs::write(&prompt_file, secret_file_prompt).unwrap();
        let blank_file = temp.path().join("blank.txt");
        std::fs::write(&blank_file, "   \n\t ").unwrap();

        // 1. Role chat by @handle with --project + host-only Windows --cwd verbatim + caller --prompt-file.
        let mut caller = ScriptedSessionCaller::new(all_session_features());
        // Simulate a lagging overview that does NOT yet contain the newly created session.
        caller.refreshed_overview = Some(Ok(rich_overview()));
        caller.push_write(Ok(json!({
            "session": "01S_NEW_ROLE",
            "tabId": "tab-new-1",
            "paneId": "pane-new-1"
        })));
        let (out, host, cli) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "@coder",
                "--project",
                "Runner",
                "--cwd",
                r"C:\Users\dev\host-only-repo",
                "--prompt-file",
                prompt_file.to_str().unwrap(),
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(host.as_deref(), Some("Studio"));
        assert_eq!(out.value["node"], STUDIO_FP);
        assert_eq!(out.value["session_id"], "01S_NEW_ROLE");
        assert_eq!(out.value["kind"], "chat");
        assert_eq!(out.value["tab_id"], "tab-new-1");
        assert_eq!(out.value["pane_id"], "pane-new-1");
        assert_eq!(out.value["role_id"], "role-coder");
        assert_eq!(out.value["role_handle"], "coder");
        assert_eq!(out.value["runtime"], "codex");
        assert_eq!(out.value["project_id"], "proj-runner");
        assert_eq!(out.value["cwd"], r"C:\Users\dev\host-only-repo");
        assert!(
            !out.raw_json.contains(secret_file_prompt),
            "prompt must not echo in JSON output"
        );
        let mut human = Vec::new();
        let mut stderr = Vec::new();
        emit_output_for_host(&cli, out, 0, host.as_deref(), &mut human, &mut stderr);
        let human = String::from_utf8(human).unwrap();
        assert_eq!(human.trim(), "Started session 01S_NEW_ROLE on Studio");
        assert!(!human.contains(secret_file_prompt));

        let writes = caller.write_requests();
        assert_eq!(
            writes.len(),
            1,
            "lagging overview must never trigger a second launch"
        );
        assert_eq!(
            writes[0],
            ActionRequest::StartChat {
                id: 0,
                role: Some("role-coder".into()),
                runtime: None,
                model: None,
                effort: None,
                speed: None,
                project: Some("proj-runner".into()),
                cwd: Some(r"C:\Users\dev\host-only-repo".into()),
                worktree: None,
                initial_prompt: Some(secret_file_prompt.into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            }
        );

        // 2. Role by exact ID with explicit overrides + stdin prompt (`--prompt-file -`).
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(json!({
            "session": "01S_NEW_STDIN",
            "tabId": "tab-stdin",
            "paneId": "pane-stdin"
        })));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "role-coder",
                "--cwd",
                "/host/only/dir",
                "--model",
                "o3",
                "--effort",
                "medium",
                "--speed",
                "fast",
                "--worktree",
                "feat/1807",
                "--base",
                "origin/main",
                "--prompt-file",
                "-",
            ],
            &BusContext::OffBus,
            None,
            b"SECRET-STDIN-PROMPT",
        )
        .await
        .unwrap();
        assert_eq!(out.value["session_id"], "01S_NEW_STDIN");
        assert_eq!(
            out.value["project_id"],
            Value::Null,
            "cwd alone files in Recents"
        );
        assert!(!out.raw_json.contains("SECRET-STDIN-PROMPT"));
        let writes = caller.write_requests();
        assert_eq!(writes.len(), 1);
        assert_eq!(
            writes[0],
            ActionRequest::StartChat {
                id: 0,
                role: Some("role-coder".into()),
                runtime: None,
                model: Some("o3".into()),
                effort: Some("medium".into()),
                speed: Some("fast".into()),
                project: None,
                cwd: Some("/host/only/dir".into()),
                worktree: Some(WorktreeSpec {
                    branch: "feat/1807".into(),
                    base: Some("origin/main".into()),
                }),
                initial_prompt: Some("SECRET-STDIN-PROMPT".into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            }
        );

        // 3. Host-catalog-only runtime (not in local built-ins) succeeds via host catalog!
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(json!({
            "session": "01S_FUTURE_RT",
            "tabId": "tab-f",
            "paneId": "pane-f"
        })));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "--runtime",
                "future-agent",
                "--project",
                "Runner",
                "--prompt",
                "Hello future",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(out.value["runtime"], "future-agent");
        assert_eq!(caller.write_requests().len(), 1);

        // 4. `--shell` and `--runtime shell` both send StartShell with createTab: true; fast exit null placement succeeds.
        for args in [
            vec![
                "runner", "--node", "Studio", "session", "start", "--shell", "--cwd", "/host/sh",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "--runtime",
                "shell",
                "--cwd",
                "/host/sh",
            ],
        ] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(Ok(json!({
                "session": "01S_SHELL_NEW",
                "tabId": null,
                "paneId": null
            })));
            let (out, _, _) = run_argv(&caller, &args, &BusContext::OffBus, None, b"")
                .await
                .unwrap();
            assert_eq!(out.value["session_id"], "01S_SHELL_NEW");
            assert_eq!(out.value["kind"], "shell");
            assert_eq!(out.value["tab_id"], Value::Null);
            assert_eq!(out.value["pane_id"], Value::Null);
            let writes = caller.write_requests();
            assert_eq!(writes.len(), 1);
            assert_eq!(
                writes[0],
                ActionRequest::StartShell {
                    id: 0,
                    project: None,
                    cwd: Some("/host/sh".into()),
                    worktree: None,
                    create_tab: true,
                    cols: 120,
                    rows: 40,
                }
            );
        }

        // 5. Invalid start inputs all exit 2 with ZERO writes.
        let caller = ScriptedSessionCaller::new(all_session_features());
        for bad in [
            vec!["runner", "--node", "Studio", "session", "start", "coder"],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "coder",
                "--project",
                "Notes",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host/x",
                "--target", "native",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host/x",
                "--target", "wsl",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "--shell", "--cwd", "/host/x",
                "--prompt", "nope",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "--runtime",
                "shell",
                "--cwd",
                "/host/x",
                "--model",
                "gpt-5",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "--runtime",
                "unknown-rt",
                "--cwd",
                "/host/x",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "dup", "--cwd", "/host/x",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "   ",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host/x",
                "--prompt", "   ",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "coder",
                "--cwd",
                "/host/x",
                "--prompt-file",
                blank_file.to_str().unwrap(),
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "coder",
                "--cwd",
                "/host/x",
                "--prompt-file",
                "-",
            ],
        ] {
            let err = run_argv(&caller, &bad, &BusContext::OffBus, None, b"   \n")
                .await
                .unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
        }
        assert!(caller.write_requests().is_empty());
    }

    #[tokio::test]
    async fn remote_mutations_kind_checks_tab_ownership_and_outputs_1807() {
        // 1. Stop chat/member -> Stop; Stop shell -> Close.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(Value::Null));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "stop",
                "01S_CHAT_L",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(
            out.value,
            json!({"node": STUDIO_FP, "session_id": "01S_CHAT_LEFT"})
        );
        assert_eq!(
            caller.write_requests(),
            vec![ActionRequest::Stop {
                id: 0,
                session: "01S_CHAT_LEFT".into()
            }]
        );

        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(Value::Null));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "stop",
                "01S_SHELL_DR",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(
            out.value,
            json!({"node": STUDIO_FP, "session_id": "01S_SHELL_DRAWER"})
        );
        assert_eq!(
            caller.write_requests(),
            vec![ActionRequest::Close {
                id: 0,
                session: "01S_SHELL_DRAWER".into()
            }]
        );

        // 2. Resume chat -> restore_in_main: false; returns acknowledged ID.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(json!({"session": "01S_CHAT_STOPPED"})));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "resume",
                "01S_CHAT_ST",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(out.value["session_id"], "01S_CHAT_STOPPED");
        assert_eq!(
            caller.write_requests(),
            vec![ActionRequest::Resume {
                id: 0,
                session: "01S_CHAT_STOPPED".into(),
                cols: 120,
                rows: 40,
                restore_in_main: false,
            }]
        );

        // 3. Restart member only.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(json!({"session": "01S_MEMBER_LIVE"})));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "restart",
                "01S_MEMBER_L",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(out.value["session_id"], "01S_MEMBER_LIVE");
        assert_eq!(
            caller.write_requests(),
            vec![ActionRequest::Restart {
                id: 0,
                session: "01S_MEMBER_LIVE".into(),
                cols: 120,
                rows: 40,
            }]
        );

        // 4. Rename direct chat targets ActionKind::Session (leaves siblings alone), trims title.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(Value::Null));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "rename",
                "01S_CHAT_L",
                "  New Title  ",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(
            out.value,
            json!({"node": STUDIO_FP, "session_id": "01S_CHAT_LEFT", "title": "New Title"})
        );
        assert_eq!(
            caller.write_requests(),
            vec![ActionRequest::Rename {
                id: 0,
                target: ActionTarget {
                    kind: ActionKind::Session,
                    id: "01S_CHAT_LEFT".into()
                },
                name: "New Title".into(),
            }]
        );

        // 5. Pin / unpin resolves chat inside split tab and sends Pin(Tab, bool).
        for (verb, expected_pin) in [("pin", true), ("unpin", false)] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(Ok(Value::Null));
            let (out, _, _) = run_argv(
                &caller,
                &["runner", "--node", "Studio", "session", verb, "01S_CHAT_R"],
                &BusContext::OffBus,
                None,
                b"",
            )
            .await
            .unwrap();
            assert_eq!(
                out.value,
                json!({"node": STUDIO_FP, "session_id": "01S_CHAT_RIGHT", "pinned": expected_pin})
            );
            assert_eq!(
                caller.write_requests(),
                vec![ActionRequest::Pin {
                    id: 0,
                    target: ActionTarget {
                        kind: ActionKind::Tab,
                        id: "tab-split".into()
                    },
                    pinned: expected_pin,
                }]
            );
        }

        // 6. Fork sends createTab: true, returns new session ID + placement, quiet prints new ID.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(json!({
            "session": "01S_FORKED",
            "tabId": "tab-forked",
            "paneId": "pane-forked"
        })));
        let (out, host, cli) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_CHAT_L",
                "--title",
                " Forked ",
                "-q",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(
            out.value,
            json!({
                "node": STUDIO_FP,
                "session_id": "01S_FORKED",
                "tab_id": "tab-forked",
                "pane_id": "pane-forked"
            })
        );
        let mut quiet_out = Vec::new();
        let mut stderr = Vec::new();
        emit_output_for_host(&cli, out, 0, host.as_deref(), &mut quiet_out, &mut stderr);
        assert_eq!(String::from_utf8(quiet_out).unwrap().trim(), "01S_FORKED");
        assert_eq!(
            caller.write_requests(),
            vec![ActionRequest::Fork {
                id: 0,
                session: "01S_CHAT_LEFT".into(),
                title: Some("Forked".into()),
                create_tab: true,
                cols: 120,
                rows: 40,
            }]
        );

        // 7. Archive alone vs archive --with-missions.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(Value::Null));
        let (out, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_CHAT_L",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(
            out.value,
            json!({"node": STUDIO_FP, "session_id": "01S_CHAT_LEFT"})
        );
        assert!(out.value.get("archived_mission_ids").is_none());

        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(
            json!({"archivedMissions": ["01M10000000000000000000001"]}),
        ));
        let (out, host, cli) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_CHAT_L",
                "--with-missions",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(
            out.value,
            json!({
                "node": STUDIO_FP,
                "session_id": "01S_CHAT_LEFT",
                "archived_mission_ids": ["01M10000000000000000000001"]
            })
        );
        let mut arch_human = Vec::new();
        emit_output_for_host(&cli, out, 0, host.as_deref(), &mut arch_human, &mut stderr);
        assert_eq!(
            String::from_utf8(arch_human).unwrap().trim(),
            "Archived session 01S_CHAT_LEFT and 1 linked mission (01M10000000000000000000001) on Studio"
        );

        // 8. Ineligible kinds and non-unique/missing tab ownership exit 1 with ZERO writes.
        let caller = ScriptedSessionCaller::new(all_session_features());
        for bad in [
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "stop",
                "01S_UNKNOWN_KIND",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "resume",
                "01S_SHELL_PANE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "resume",
                "01S_UNKNOWN_KIND",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "restart",
                "01S_CHAT_LEFT",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "restart",
                "01S_SHELL_PANE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "restart",
                "01S_UNKNOWN_KIND",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "rename",
                "01S_MEMBER_LIVE",
                "X",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "rename",
                "01S_SHELL_PANE",
                "X",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "rename",
                "01S_UNKNOWN_KIND",
                "X",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "pin",
                "01S_MEMBER_LIVE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "pin",
                "01S_SHELL_PANE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "pin",
                "01S_UNKNOWN_KIND",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "pin",
                "01S_CHAT_ORPHAN",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "unpin",
                "01S_CHAT_DUPTAB",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_MEMBER_LIVE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_SHELL_PANE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_UNKNOWN_KIND",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_MEMBER_LIVE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_SHELL_PANE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_UNKNOWN_KIND",
            ],
        ] {
            let err = run_argv(&caller, &bad, &BusContext::OffBus, None, b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 1, "{bad:?}: {err:?}");
        }
        assert!(caller.write_requests().is_empty());

        // Missing or ambiguous prefixes exit 2 BEFORE kind checks with ZERO writes.
        for bad in [
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "restart",
                "01S_CHAT_",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_ARCHIVED_GONE",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "rename",
                "01S_CHAT_LEFT",
                "   ",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_CHAT_LEFT",
                "--title",
                "  ",
            ],
        ] {
            let err = run_argv(&caller, &bad, &BusContext::OffBus, None, b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 2, "{bad:?}: {err:?}");
        }
        assert!(caller.write_requests().is_empty());
    }

    #[tokio::test]
    async fn remote_session_write_evidence_overrides_copy_and_keeps_partial_archive_ids() {
        use runner_core::protocol::{ClientError as DaemonError, RemoteDispatch};
        let start = [
            "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host",
        ];
        let caller = ScriptedSessionCaller::new(all_session_features());
        let upgrade = runner_core::remote::CREATE_TAB_UNSUPPORTED_ERROR;
        caller.push_write(Err(RemoteRequestError::Daemon(Box::new(
            DaemonError::remote_unsent(upgrade),
        ))));
        let err = run_argv(&caller, &start, &BusContext::OffBus, None, b"")
            .await
            .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(err.message.contains("No write was sent"));
        assert!(err.message.contains(upgrade));
        assert_eq!(caller.write_requests().len(), 1);

        for (error, code, expected) in [
            (
                RemoteRequestError::BeforeSubmission(ClientError::NotRunning),
                3,
                "No write was sent",
            ),
            (
                RemoteRequestError::Daemon(Box::new(DaemonError::remote_unsent(
                    HOST_REFUSED_ERROR,
                ))),
                1,
                "No write was sent",
            ),
            (
                host_error(ErrorCode::UnknownRequest, "private-host-text"),
                1,
                HOST_UNSERVED_ERROR,
            ),
            (
                RemoteRequestError::Daemon(Box::new(DaemonError {
                    remote_dispatch: Some(Box::new(RemoteDispatch::PossiblyDispatched)),
                    ..DaemonError::msg(HOST_UNSERVED_ERROR)
                })),
                1,
                "session list --json",
            ),
            (
                RemoteRequestError::Daemon(Box::new(DaemonError::msg(
                    "private-host-text is too old for Runner. Runner needs x in Settings → Agents.",
                ))),
                1,
                "session list --json",
            ),
        ] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(Err(error));
            let err = run_argv(&caller, &start, &BusContext::OffBus, None, b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, code);
            assert!(err.message.contains(expected), "{err:?}");
            assert!(!err.message.contains("private-host-text"));
            assert_eq!(caller.write_requests().len(), 1);
        }

        let archive = [
            "runner",
            "--node",
            "Studio",
            "session",
            "archive",
            "01S_CHAT_LEFT",
            "--with-missions",
        ];
        for (outcome, expected, inspect) in [
            (
                Err(host_error(ErrorCode::Failed, HOST_UNSERVED_ERROR)),
                "partially completed",
                true,
            ),
            (
                Err(host_error(ErrorCode::UnknownRequest, HOST_REFUSED_ERROR)),
                HOST_UNSERVED_ERROR,
                false,
            ),
            (
                Err(host_error(ErrorCode::BadRequest, "private-host-text")),
                HOST_REFUSED_ERROR,
                false,
            ),
            (
                Err(RemoteRequestError::Daemon(Box::new(DaemonError::msg(
                    HOST_UNSERVED_ERROR,
                )))),
                "may already be archived",
                true,
            ),
            (
                Ok(json!({"archivedMissions":["01M_A", false, "private-host-text\n", "01M_B"]})),
                "01M_A, 01M_B",
                true,
            ),
        ] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(outcome);
            let err = run_argv(&caller, &archive, &BusContext::OffBus, None, b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(err.message.contains(expected), "{err:?}");
            assert!(!err.message.contains("private-host-text"));
            assert_eq!(err.message.contains("session list --json"), inspect);
            assert_eq!(err.message.contains("mission list --json"), inspect);
            assert_eq!(caller.write_requests().len(), 1);
        }
    }

    #[tokio::test]
    async fn remote_capability_checks_refusals_and_uncertain_write_recovery_1807() {
        // 1. Independently missing capabilities exit 1 with host upgrade hint and ZERO writes.
        let missing_cases: Vec<(&str, Vec<&str>)> = vec![
            (
                "startChat",
                vec![
                    "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host",
                ],
            ),
            (
                CREATE_TAB_FEATURE,
                vec![
                    "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host",
                ],
            ),
            (
                START_CHAT_PROMPT_FEATURE,
                vec![
                    "runner", "--node", "Studio", "session", "start", "coder", "--cwd", "/host",
                    "--prompt", "Hi",
                ],
            ),
            (
                WORKTREE_START_FEATURE,
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "start",
                    "coder",
                    "--cwd",
                    "/host",
                    "--worktree",
                    "feat/x",
                ],
            ),
            (
                "startShell",
                vec![
                    "runner", "--node", "Studio", "session", "start", "--shell", "--cwd", "/host",
                ],
            ),
            (
                CREATE_TAB_FEATURE,
                vec![
                    "runner", "--node", "Studio", "session", "start", "--shell", "--cwd", "/host",
                ],
            ),
            (
                "stop",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "stop",
                    "01S_CHAT_LEFT",
                ],
            ),
            (
                "close",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "stop",
                    "01S_SHELL_PANE",
                ],
            ),
            (
                "resume",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "resume",
                    "01S_CHAT_STOPPED",
                ],
            ),
            (
                "restart",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "restart",
                    "01S_MEMBER_LIVE",
                ],
            ),
            (
                "rename",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "rename",
                    "01S_CHAT_LEFT",
                    "New",
                ],
            ),
            (
                "pin",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "pin",
                    "01S_CHAT_LEFT",
                ],
            ),
            (
                "fork",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "fork",
                    "01S_CHAT_LEFT",
                ],
            ),
            (
                CREATE_TAB_FEATURE,
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "fork",
                    "01S_CHAT_LEFT",
                ],
            ),
            (
                "archive",
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "archive",
                    "01S_CHAT_LEFT",
                ],
            ),
            (
                ARCHIVE_WITH_MISSIONS_FEATURE,
                vec![
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "archive",
                    "01S_CHAT_LEFT",
                    "--with-missions",
                ],
            ),
        ];
        for (missing, argv) in missing_cases {
            let features: Vec<&str> = all_session_features()
                .into_iter()
                .filter(|f| *f != missing)
                .collect();
            let caller = ScriptedSessionCaller::new(features);
            let err = run_argv(&caller, &argv, &BusContext::OffBus, None, b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 1, "missing={missing} argv={argv:?}");
            assert!(
                err.message.contains("Update Runner"),
                "missing upgrade hint for {missing}: {}",
                err.message
            );
            assert!(
                caller.write_requests().is_empty(),
                "missing {missing} must send zero writes"
            );
        }

        // Unneeded extra capabilities being absent do NOT block ordinary actions.
        let minimal_archive = ScriptedSessionCaller::new(vec!["overview", "archive"]);
        minimal_archive.push_write(Ok(Value::Null));
        run_argv(
            &minimal_archive,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "archive",
                "01S_CHAT_LEFT",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(minimal_archive.write_requests().len(), 1);

        // 2. Definite host refusals preserve the message verbatim and exit 1 with 1 write.
        use runner_core::protocol::{ClientError as DaemonError, RuntimeVersionGate};
        let gate = RuntimeVersionGate {
            runtime: runner_core::protocol::Runtime::Codex,
            installed_version: "0.1.0".into(),
            min_version: "0.5.0".into(),
        };
        let tree = runner_core::protocol::WorktreeError::branch_gone();
        for (error, refusal) in [
            (
                host_error(ErrorCode::BadRequest, "changed copy"),
                HOST_REFUSED_ERROR.to_owned(),
            ),
            (
                host_error(ErrorCode::UnknownRequest, "changed copy"),
                HOST_UNSERVED_ERROR.to_owned(),
            ),
            (
                host_error(ErrorCode::BadRequest, ACCESSIBLE_FOLDER_ERROR),
                ACCESSIBLE_FOLDER_ERROR.to_owned(),
            ),
            (
                RemoteRequestError::Daemon(Box::new(DaemonError {
                    worktree_error: Some(Box::new(tree.clone())),
                    ..DaemonError::msg("legacy copy")
                })),
                tree.safe_message(),
            ),
            (
                RemoteRequestError::Daemon(Box::new(DaemonError {
                    version_gate: Some(gate.clone()),
                    ..DaemonError::msg("legacy copy")
                })),
                gate.to_string(),
            ),
        ] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(Err(error));
            let err = run_argv(
                &caller,
                &[
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "resume",
                    "01S_CHAT_STOPPED",
                ],
                &BusContext::OffBus,
                None,
                b"",
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert_eq!(err.message, refusal);
            assert_eq!(caller.write_requests().len(), 1);
        }

        // 3. Uncertain write failures (timeout, route closed, local disconnect) exit 1,
        //    suppress generic retry advice, include node + inspect command, never echo prompt, 1 write.
        for transport_err in [
            CliError {
                code: 1,
                message: "Remote request timed out".into(),
            },
            CliError {
                code: 1,
                message: "Remote route closed".into(),
            },
            CliError {
                code: 3,
                message: runner_cli::client::NOT_RUNNING_MESSAGE.into(),
            },
        ] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(Err(RemoteRequestError::NoReply(ClientError::Protocol(
                transport_err.message,
            ))));
            let err = run_argv(
                &caller,
                &[
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "start",
                    "coder",
                    "--cwd",
                    "/host",
                    "--prompt",
                    "TOP-SECRET-PROMPT-999",
                ],
                &BusContext::OffBus,
                None,
                b"",
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message.contains("may have succeeded"),
                "{}",
                err.message
            );
            assert!(err.message.contains("Studio"), "{}", err.message);
            assert!(
                err.message.contains("session list --json"),
                "{}",
                err.message
            );
            assert!(!err.message.contains("Open Runner"), "{}", err.message);
            assert!(
                !err.message.contains("TOP-SECRET-PROMPT-999"),
                "{}",
                err.message
            );
            assert_eq!(caller.write_requests().len(), 1);
        }

        // 4. Malformed acknowledgments (missing tabId on createTab, null on resume) exit 1 with inspect hint, 1 write.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(json!({"session": "01S_PARTIAL_REPLY"})));
        let err = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_CHAT_LEFT",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 1);
        assert!(err.message.contains("01S_PARTIAL_REPLY"), "{}", err.message);
        assert!(
            err.message
                .contains("session show 01S_PARTIAL_REPLY --json"),
            "{}",
            err.message
        );
        assert_eq!(caller.write_requests().len(), 1);

        // 5. Combined `archive --with-missions`: missing/invalid receipt, timeout, or host failure
        //    reports partial completion and suggests BOTH session list and mission list with 1 write.
        for outcome in [
            Ok(Value::Null),
            Ok(json!({"archivedMissions": [""]})),
            Err(RemoteRequestError::NoReply(ClientError::Protocol(
                "Remote request timed out".into(),
            ))),
            Err(RemoteRequestError::Daemon(Box::new(DaemonError::msg(
                HOST_REFUSED_ERROR,
            )))),
            Err(host_error(ErrorCode::Failed, "entirely different message")),
        ] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(outcome);
            let err = run_argv(
                &caller,
                &[
                    "runner",
                    "--node",
                    "Studio",
                    "session",
                    "archive",
                    "01S_CHAT_LEFT",
                    "--with-missions",
                ],
                &BusContext::OffBus,
                None,
                b"",
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1);
            assert!(err.message.contains("01S_CHAT_LEFT"), "{}", err.message);
            assert!(
                err.message.contains("session list --json"),
                "{}",
                err.message
            );
            assert!(
                err.message.contains("mission list --json"),
                "{}",
                err.message
            );
            assert_eq!(
                caller.write_requests().len(),
                1,
                "combined archive must never send follow-up archive actions"
            );
        }
    }

    #[tokio::test]
    async fn review_fixes_local_daemon_gate_placement_error_prompt_sanitization_checkout_and_paths_1807(
    ) {
        // 1. Legacy local daemon (`supports_remote_session_launch == false`) with ALL peer features
        //    must refuse start/shell/fork before dispatch with a local upgrade hint and ZERO writes.
        let mut legacy_local = ScriptedSessionCaller::new(all_session_features());
        legacy_local.local_session_launch = false;
        for argv in [
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "coder",
                "--cwd",
                "/host",
                "--prompt",
                "MUST-NOT-LEAK-LEGACY",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "--shell", "--cwd", "/host",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_CHAT_LEFT",
            ],
        ] {
            let err = run_argv(&legacy_local, &argv, &BusContext::OffBus, None, b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 1, "{argv:?}: {err:?}");
            assert!(
                err.message.contains("local Runner daemon")
                    && err.message.contains("Restart or update Runner"),
                "{}",
                err.message
            );
            assert!(
                !err.message.contains("MUST-NOT-LEAK-LEGACY"),
                "{}",
                err.message
            );
        }
        assert!(
            legacy_local.write_requests().is_empty(),
            "legacy local daemon must never receive stripped launch writes"
        );
        // Non-launch actions (e.g. stop) still work against an older local daemon.
        legacy_local.push_write(Ok(Value::Null));
        run_argv(
            &legacy_local,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "stop",
                "01S_CHAT_LEFT",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(legacy_local.write_requests().len(), 1);

        // 2. Host partial receipt (`placementError: true`) after spawn exits 1 with node + created ID
        //    + `session show <id>`, zero prompt echo, and 1 write (no replay).
        for argv in [
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "coder",
                "--cwd",
                "/host",
                "--prompt",
                "SECRET-RUNNING-PROMPT",
            ],
            vec![
                "runner", "--node", "Studio", "session", "start", "--shell", "--cwd", "/host",
            ],
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "fork",
                "01S_CHAT_LEFT",
            ],
        ] {
            let caller = ScriptedSessionCaller::new(all_session_features());
            caller.push_write(Ok(json!({
                "session": "01S_CREATED_NO_TAB",
                "tabId": null,
                "paneId": null,
                "placementError": true
            })));
            let err = run_argv(&caller, &argv, &BusContext::OffBus, None, b"")
                .await
                .unwrap_err();
            assert_eq!(err.code, 1, "{argv:?}: {err:?}");
            assert!(err.message.contains("Studio"), "{}", err.message);
            assert!(
                err.message.contains("01S_CREATED_NO_TAB"),
                "{}",
                err.message
            );
            assert!(
                err.message
                    .contains("session show 01S_CREATED_NO_TAB --json"),
                "{}",
                err.message
            );
            assert!(
                !err.message.contains("SECRET-RUNNING-PROMPT"),
                "{}",
                err.message
            );
            assert_eq!(
                caller.write_requests().len(),
                1,
                "placement failure must never trigger replay"
            );
        }

        // 3. Sanitize prompt-bearing `session start` clap parse failures for both `--node` positions
        //    while preserving `--help`.
        for argv in [
            vec![
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "--runtime",
                "codex",
                "--cwd",
                "/repo",
                "--prompt",
                "--PRIVATE-FIRST-TURN",
            ],
            vec![
                "runner",
                "session",
                "start",
                "--runtime",
                "codex",
                "--cwd",
                "/repo",
                "--prompt",
                "--PRIVATE-FIRST-TURN",
                "--node",
                "Studio",
            ],
            vec![
                "runner",
                "--node=Studio",
                "session",
                "start",
                "--runtime",
                "codex",
                "--cwd",
                "/repo",
                "--prompt=--PRIVATE-FIRST-TURN",
                "--unknown-flag",
            ],
        ] {
            let os_args: Vec<std::ffi::OsString> =
                argv.iter().map(std::ffi::OsString::from).collect();
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let code = parse_cli_with_writers(&os_args, &mut stdout, &mut stderr).unwrap_err();
            assert_eq!(code, 2, "{argv:?}");
            let out_s = String::from_utf8(stdout).unwrap();
            let err_s = String::from_utf8(stderr).unwrap();
            assert!(!out_s.contains("PRIVATE-FIRST-TURN"), "stdout: {out_s}");
            assert!(!err_s.contains("PRIVATE-FIRST-TURN"), "stderr: {err_s}");
            assert!(err_s.contains("runner session start:"), "stderr: {err_s}");
        }
        {
            let help_args: Vec<std::ffi::OsString> =
                ["runner", "--node", "Studio", "session", "start", "--help"]
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect();
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let code = parse_cli_with_writers(&help_args, &mut stdout, &mut stderr).unwrap_err();
            assert_eq!(code, 0);
            let out_s = String::from_utf8(stdout).unwrap();
            assert!(out_s.contains("Start a role-backed chat"), "{out_s}");
            assert!(stderr.is_empty());
        }

        // 4. Checkout normalization maps known Git fields to snake_case, maps Unknown checkout to null
        //    (never leaking private sentinel fields), and formats native/WSL2 execution targets cleanly.
        let mut caller = ScriptedSessionCaller::new(all_session_features());
        if let Some(chat) = caller.overview.sessions.get_mut("01S_CHAT_LEFT") {
            chat.checkout = Some(Checkout::Git {
                top: "/host/repos/runner/.worktrees/feat-1807".into(),
                main_checkout: "/host/repos/runner".into(),
                kind: CheckoutKind::Linked,
                managed: true,
                branch: Some("feat/1807".into()),
                commit: Some("deadbeef".into()),
                missing: true,
                missing_branch: Some(companion::MissingBranchState::Surviving),
                candidate_branches: vec!["feat/1807".into(), "backup/1807".into()],
                auto_base: Some("origin/main".into()),
            });
            chat.cwd = Some(" /host/dir with trailing space ".into());
        }
        if let Some(chat) = caller.overview.sessions.get_mut("01S_CHAT_RIGHT") {
            chat.execution_target = runner_core::wsl_paths::ExecutionTarget::Wsl2 {
                distro: "Ubuntu-24.04".into(),
                user: "dev".into(),
            };
            chat.checkout = Some(Checkout::Unknown(json!({
                "status": "future-vcs",
                "privateToken": "UNKNOWN-CHECKOUT-SENTINEL-1807"
            })));
        }

        let (shown_git, host, cli_git) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "01S_CHAT_LEFT",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        let co = &shown_git.value["checkout"];
        assert_eq!(co["status"], "git");
        assert_eq!(co["main_checkout"], "/host/repos/runner");
        assert_eq!(co["kind"], "linked");
        assert_eq!(co["missing"], true);
        assert_eq!(co["missing_branch"], "surviving");
        assert_eq!(
            co["candidate_branches"],
            json!(["feat/1807", "backup/1807"])
        );
        assert_eq!(co["auto_base"], "origin/main");
        assert!(co.get("mainCheckout").is_none());
        assert!(co.get("missingBranch").is_none());
        assert!(co.get("candidateBranches").is_none());
        assert!(co.get("autoBase").is_none());
        assert_eq!(
            shown_git.value["cwd"], " /host/dir with trailing space ",
            "significant whitespace in host cwd must be preserved verbatim"
        );

        let mut git_human = Vec::new();
        let mut stderr = Vec::new();
        emit_output_for_host(
            &cli_git,
            shown_git,
            0,
            host.as_deref(),
            &mut git_human,
            &mut stderr,
        );
        let git_human = String::from_utf8(git_human).unwrap();
        assert!(git_human.contains("TARGET     native"), "{git_human}");
        assert!(!git_human.contains(r#"{"type":"native"}"#), "{git_human}");
        assert!(
            git_human.contains("CHECKOUT   git (linked, feat/1807), missing"),
            "{git_human}"
        );

        let (shown_unk, host, cli_unk) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "show",
                "01S_CHAT_RIGHT",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(shown_unk.value["checkout"], Value::Null);
        assert!(
            !shown_unk
                .raw_json
                .contains("UNKNOWN-CHECKOUT-SENTINEL-1807"),
            "{}",
            shown_unk.raw_json
        );
        let mut unk_human = Vec::new();
        emit_output_for_host(
            &cli_unk,
            shown_unk,
            0,
            host.as_deref(),
            &mut unk_human,
            &mut stderr,
        );
        let unk_human = String::from_utf8(unk_human).unwrap();
        assert!(
            unk_human.contains("TARGET   wsl2 (Ubuntu-24.04)"),
            "{unk_human}"
        );
        assert!(
            !unk_human.contains("UNKNOWN-CHECKOUT-SENTINEL-1807"),
            "{unk_human}"
        );
        assert!(!unk_human.contains("CHECKOUT"), "{unk_human}");

        // 5. Preserve significant whitespace in `--cwd` and reject non-UTF-8 `--cwd` with exit 2.
        let caller = ScriptedSessionCaller::new(all_session_features());
        caller.push_write(Ok(json!({
            "session": "01S_SPACED_CWD",
            "tabId": "tab-sp",
            "paneId": "pane-sp"
        })));
        let (spaced, _, _) = run_argv(
            &caller,
            &[
                "runner",
                "--node",
                "Studio",
                "session",
                "start",
                "coder",
                "--cwd",
                " /host/spaced path ",
            ],
            &BusContext::OffBus,
            None,
            b"",
        )
        .await
        .unwrap();
        assert_eq!(spaced.value["cwd"], " /host/spaced path ");
        let writes = caller.write_requests();
        assert_eq!(writes.len(), 1);
        match &writes[0] {
            ActionRequest::StartChat { cwd, .. } => {
                assert_eq!(cwd.as_deref(), Some(" /host/spaced path "));
            }
            other => panic!("unexpected action {other:?}"),
        }

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bad_cwd =
                std::ffi::OsString::from_vec(vec![b'/', b'h', b'o', b's', b't', b'/', 0xff]);
            let os_args = vec![
                std::ffi::OsString::from("runner"),
                std::ffi::OsString::from("--node"),
                std::ffi::OsString::from("Studio"),
                std::ffi::OsString::from("session"),
                std::ffi::OsString::from("start"),
                std::ffi::OsString::from("coder"),
                std::ffi::OsString::from("--cwd"),
                bad_cwd,
            ];
            let cli = Cli::try_parse_from(&os_args).unwrap();
            let err = run_connected_with_stdin_and_host(
                &caller,
                &cli,
                &BusContext::OffBus,
                None,
                &b""[..],
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 2);
            assert!(err.message.contains("UTF-8"), "{}", err.message);
            assert_eq!(
                caller.write_requests().len(),
                1,
                "non-UTF-8 cwd sends zero writes"
            );
        }
    }
}
