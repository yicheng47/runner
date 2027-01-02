use runner_cli::client::ToolResponse;
use serde_json::Value;

const MAX_TABLE_CELL_WIDTH: usize = 48;
const MAX_KEY_VALUE_WIDTH: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Generic,
    Status,
    NodeList,
    NodeShow,
    ProjectList,
    Project,
    WorktreeCreate,
    WorktreeList,
    WorktreeRemove,
    RoleList,
    Role,
    RoleImport,
    CrewList,
    Crew,
    CrewShow,
    CrewImport,
    TemplateExport { to_file: bool },
    TemplateImportDryRun,
    MissionList,
    Mission,
    MissionShow,
    MissionLink,
    MissionFeed,
    AllMissionFeed,
    SessionList,
    SessionCapture,
    SessionWrite,
    SessionShow,
    SessionArchive,
    RoleChange(&'static str),
    Confirmation(&'static str),
}

#[cfg(test)]
pub(crate) fn write_output(
    writer: &mut impl std::io::Write,
    response: &ToolResponse,
    json: bool,
    quiet: bool,
    view: View,
) -> std::io::Result<()> {
    write_output_for_host(writer, response, json, quiet, view, None)
}

pub(crate) fn write_output_for_host(
    writer: &mut impl std::io::Write,
    response: &ToolResponse,
    json: bool,
    quiet: bool,
    view: View,
    host_name: Option<&str>,
) -> std::io::Result<()> {
    if let Some(lines) = machine_lines(response, json, quiet, view) {
        for line in lines {
            writeln!(writer, "{line}")?;
        }
        return writer.flush();
    }
    if matches!(view, View::SessionCapture) {
        if let Some(content) = response.value.get("content").and_then(Value::as_str) {
            writer.write_all(content.as_bytes())?;
            return writer.flush();
        }
    }
    if matches!(view, View::TemplateExport { to_file: false }) {
        if let Some(toml) = response.value.get("toml").and_then(Value::as_str) {
            writer.write_all(toml.as_bytes())?;
            return writer.flush();
        }
    }
    for line in render_default_for_host(view, &response.value, host_name) {
        writeln!(writer, "{line}")?;
    }
    writer.flush()
}

fn machine_lines(
    response: &ToolResponse,
    json: bool,
    quiet: bool,
    view: View,
) -> Option<Vec<String>> {
    if json {
        Some(vec![response.raw_json.clone()])
    } else if quiet {
        Some(match view {
            View::RoleChange(_) => vec![response.value["handle"]
                .as_str()
                .unwrap_or_default()
                .to_owned()],
            View::NodeShow => vec![response.value["node"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_owned()],
            View::WorktreeCreate | View::WorktreeRemove => vec![response.value["path"]
                .as_str()
                .unwrap_or_default()
                .to_owned()],
            View::WorktreeList => array(response.value.get("worktrees").unwrap_or(&Value::Null))
                .iter()
                .filter_map(|row| row.get("path").and_then(Value::as_str).map(str::to_owned))
                .collect(),
            View::TemplateExport { to_file: true } => vec![response.value["path"]
                .as_str()
                .unwrap_or_default()
                .to_owned()],
            View::TemplateExport { to_file: false } => vec![response.value["filename"]
                .as_str()
                .unwrap_or_default()
                .to_owned()],
            View::CrewImport => ids(response.value.get("crew").unwrap_or(&Value::Null)),
            View::RoleImport => ids(response.value.get("roles").unwrap_or(&Value::Null)),
            View::TemplateImportDryRun => {
                array(response.value.get("roles").unwrap_or(&Value::Null))
                    .iter()
                    .filter_map(|row| row.get("handle").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            }
            View::MissionFeed | View::AllMissionFeed if is_remote_mission_feed(&response.value) => {
                sorted_feed_entries(&response.value)
                    .into_iter()
                    .filter_map(|entry| {
                        let event = entry.get("event").unwrap_or(entry);
                        event.get("id").and_then(Value::as_str).map(str::to_owned)
                    })
                    .collect()
            }
            _ => ids(&response.value),
        })
    } else {
        None
    }
}

fn ids(value: &Value) -> Vec<String> {
    match value {
        Value::Array(values) => values.iter().flat_map(ids).collect(),
        Value::Object(map) => {
            for key in ["id", "question_id", "session_id", "mission_id", "slot_id"] {
                if let Some(id) = map.get(key).and_then(Value::as_str) {
                    return vec![id.to_owned()];
                }
            }
            if let Some(value) = map.get("mission") {
                return ids(value);
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
fn render_default(view: View, value: &Value) -> Vec<String> {
    render_default_for_host(view, value, None)
}

fn render_default_for_host(view: View, value: &Value, host_name: Option<&str>) -> Vec<String> {
    match view {
        View::Generic => render_generic(value),
        View::Status => render_status(value),
        View::NodeList => render_node_list(value),
        View::NodeShow => render_node_show(value),
        View::ProjectList => render_project_list(value),
        View::Project => render_project(value),
        View::WorktreeCreate => vec![text(value.get("path"))],
        View::WorktreeList => render_worktree_list(value),
        View::WorktreeRemove => vec![format!("Removed worktree {}", text(value.get("path")))],
        View::RoleList => render_role_list(value),
        View::Role => render_role(value),
        View::RoleImport => render_role_import(value),
        View::CrewList => render_crew_list(value),
        View::Crew => render_crew(value),
        View::CrewShow | View::CrewImport => render_crew_show(value),
        View::TemplateExport { to_file: true } => {
            vec![format!("Exported template to {}", text(value.get("path")))]
        }
        View::TemplateExport { to_file: false } => vec![text(value.get("toml"))],
        View::TemplateImportDryRun => render_template_import_dry_run(value),
        View::MissionList => render_mission_list(value),
        View::Mission => render_mission(value),
        View::MissionShow => render_mission_show(value),
        View::MissionLink => render_mission_link(value),
        View::MissionFeed | View::AllMissionFeed => {
            render_mission_feed(value, view == View::AllMissionFeed)
        }
        View::SessionList => render_session_list(value, host_name),
        View::SessionCapture => vec![text(value.get("content"))],
        View::SessionWrite => render_session_write(value),
        View::SessionShow => render_session_show_for_host(value, host_name),
        View::SessionArchive => render_session_archive(value, host_name),
        View::RoleChange(action) => vec![format!("{action} {}", cell(value.get("handle")))],
        View::Confirmation(action) => render_confirmation(action, value, host_name),
    }
}

fn short_node_route_label(route: &str) -> Option<&'static str> {
    match route {
        "lan" => Some("LAN"),
        "tailscale" => Some("Tailscale"),
        "relay" => Some("Relay"),
        _ => None,
    }
}

fn format_node_platform(node: &Value) -> String {
    let platform = node
        .get("platform")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let arch = node
        .get("arch")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (platform, arch) {
        (Some(p), Some(a)) => format!("{p}/{a}"),
        (Some(p), None) => p.to_owned(),
        _ => "-".to_owned(),
    }
}

fn format_node_status(node: &Value) -> &'static str {
    if node
        .get("turned_off")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "off"
    } else if node.get("online").and_then(Value::as_bool).unwrap_or(false) {
        "online"
    } else {
        "offline"
    }
}

fn format_node_route(node: &Value) -> String {
    if node
        .get("current")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return "local".to_owned();
    }
    if node
        .get("turned_off")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return "-".to_owned();
    }
    if let Some(active) = node
        .get("active_route")
        .and_then(Value::as_str)
        .and_then(short_node_route_label)
    {
        if let Some(rtt) = node.get("active_rtt_ms").and_then(Value::as_u64) {
            return format!("{active} · {rtt} ms");
        }
        return active.to_owned();
    }
    let available: Vec<&str> = node
        .get("available_routes")
        .and_then(Value::as_array)
        .map(|routes| {
            routes
                .iter()
                .filter_map(Value::as_str)
                .filter_map(short_node_route_label)
                .collect()
        })
        .unwrap_or_default();
    if available.is_empty() {
        "-".to_owned()
    } else {
        available.join(" / ")
    }
}

fn format_node_list_name(row: &Value) -> String {
    let current = row.get("current").and_then(Value::as_bool).unwrap_or(false);
    if !current {
        return cell(row.get("name"));
    }
    const SUFFIX: &str = " (current)";
    let max_name_width = MAX_TABLE_CELL_WIDTH.saturating_sub(SUFFIX.chars().count());
    format!("{}{SUFFIX}", cell_width(row.get("name"), max_name_width))
}

fn render_node_list(value: &Value) -> Vec<String> {
    let rows = array(value)
        .iter()
        .map(|row| {
            vec![
                format_node_list_name(row),
                cell(row.get("id")),
                format_node_platform(row),
                format_node_status(row).to_owned(),
                format_node_route(row),
            ]
        })
        .collect();
    table(&["NAME", "ID", "PLATFORM", "STATUS", "ROUTE"], rows)
}

fn render_node_show(value: &Value) -> Vec<String> {
    let node = value.get("node").unwrap_or(&Value::Null);
    let current = Value::String(
        if node
            .get("current")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "yes"
        } else {
            "no"
        }
        .to_owned(),
    );
    let platform = Value::String(format_node_platform(node));
    let status = Value::String(format_node_status(node).to_owned());
    let route = Value::String(format_node_route(node));

    let mut lines = key_values(&[
        ("NAME", node.get("name")),
        ("ID", node.get("id")),
        ("CURRENT", Some(&current)),
        ("PLATFORM", Some(&platform)),
        ("VERSION", node.get("runner_version")),
        ("STATUS", Some(&status)),
        ("ROUTE", Some(&route)),
    ]);

    let projects = array(value.get("projects").unwrap_or(&Value::Null))
        .iter()
        .map(|row| {
            let path = project_path_value(row.get("path"));
            vec![
                cell(row.get("name")),
                cell(row.get("id")),
                cell(Some(&path)),
            ]
        })
        .collect::<Vec<_>>();
    if !projects.is_empty() {
        lines.push(String::new());
        lines.push("PROJECTS".to_owned());
        lines.extend(table(&["NAME", "ID", "PATH"], projects));
    }

    let crews = array(value.get("crews").unwrap_or(&Value::Null))
        .iter()
        .map(|row| {
            let slots = row
                .get("slots")
                .and_then(Value::as_array)
                .map(|slots| {
                    slots
                        .iter()
                        .map(|slot| text(slot.get("handle")))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|slots| !slots.is_empty())
                .unwrap_or_else(|| "-".to_owned());
            vec![cell(row.get("name")), cell(row.get("id")), slots]
        })
        .collect::<Vec<_>>();
    if !crews.is_empty() {
        lines.push(String::new());
        lines.push("CREWS".to_owned());
        lines.extend(table(&["NAME", "ID", "SLOTS"], crews));
    }

    let roles = array(value.get("roles").unwrap_or(&Value::Null))
        .iter()
        .map(|row| {
            vec![
                cell(row.get("handle")),
                cell(row.get("name")),
                cell(row.get("runtime")),
                cell(row.get("model")),
                cell(row.get("effort")),
            ]
        })
        .collect::<Vec<_>>();
    if !roles.is_empty() {
        lines.push(String::new());
        lines.push("ROLES".to_owned());
        lines.extend(table(
            &["HANDLE", "NAME", "RUNTIME", "MODEL", "EFFORT"],
            roles,
        ));
    }

    let runtimes = array(value.get("runtimes").unwrap_or(&Value::Null))
        .iter()
        .map(|row| {
            let available = if row
                .get("available")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "yes"
            } else {
                "no"
            };
            vec![
                cell(row.get("name")),
                available.to_owned(),
                cell(row.get("default_model")),
            ]
        })
        .collect::<Vec<_>>();
    if !runtimes.is_empty() {
        lines.push(String::new());
        lines.push("RUNTIMES".to_owned());
        lines.extend(table(&["NAME", "AVAILABLE", "DEFAULT MODEL"], runtimes));
    }

    lines
}

fn project_path_value(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(path)) if !path.trim().is_empty() => Value::String(path.clone()),
        _ => Value::String("—".to_owned()),
    }
}

fn render_project_list(value: &Value) -> Vec<String> {
    let rows = array(value)
        .iter()
        .map(|row| {
            let path = project_path_value(row.get("cwd"));
            vec![
                cell(row.get("name")),
                cell(row.get("id")),
                cell(Some(&path)),
            ]
        })
        .collect();
    table(&["NAME", "ID", "PATH"], rows)
}

fn render_project(value: &Value) -> Vec<String> {
    let path = project_path_value(value.get("cwd"));
    key_values(&[
        ("NAME", value.get("name")),
        ("ID", value.get("id")),
        ("PATH", Some(&path)),
    ])
}

fn render_worktree_list(value: &Value) -> Vec<String> {
    let rows = array(value.get("worktrees").unwrap_or(&Value::Null))
        .iter()
        .map(|row| {
            let branch = row
                .get("branch")
                .and_then(Value::as_str)
                .unwrap_or("(detached)");
            let managed = if row.get("managed").and_then(Value::as_bool).unwrap_or(false) {
                "managed"
            } else {
                "-"
            };
            let locked = row.get("locked").and_then(Value::as_bool).unwrap_or(false);
            let prunable = row
                .get("prunable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let state = match (locked, prunable) {
                (true, true) => "locked, prunable",
                (true, false) => "locked",
                (false, true) => "prunable",
                (false, false) => "ok",
            };
            vec![
                branch.to_owned(),
                cell(row.get("kind")),
                managed.to_owned(),
                state.to_owned(),
                text(row.get("path")),
            ]
        })
        .collect();
    table(&["BRANCH", "KIND", "RUNNER", "STATE", "PATH"], rows)
}

fn render_role_list(value: &Value) -> Vec<String> {
    let rows = array(value)
        .iter()
        .map(|row| {
            vec![
                cell(row.get("handle")),
                cell(row.get("display_name")),
                cell(row.get("runtime")),
                cell(row.get("model")),
                cell(row.get("effort")),
                cell(row.get("id")),
            ]
        })
        .collect();
    table(
        &["HANDLE", "NAME", "RUNTIME", "MODEL", "EFFORT", "ID"],
        rows,
    )
}

fn render_role(value: &Value) -> Vec<String> {
    let speed = Value::String(match value.get("codex_speed").and_then(Value::as_str) {
        Some(speed) => speed.to_owned(),
        None => "inherit (Codex config)".to_owned(),
    });
    let mut fields = vec![
        ("HANDLE", value.get("handle")),
        ("NAME", value.get("display_name")),
        ("RUNTIME", value.get("runtime")),
        ("MODEL", value.get("model")),
        ("EFFORT", value.get("effort")),
    ];
    if value
        .get("runtime")
        .and_then(Value::as_str)
        .is_some_and(|key| {
            runner_daemon::runtimes::for_key(key)
                .capabilities()
                .codex_speed
        })
    {
        fields.push(("SPEED", Some(&speed)));
    }
    fields.push(("ID", value.get("id")));
    let mut lines = key_values(&fields);
    lines.push(String::new());
    lines.push("PROMPT".to_owned());
    match value.get("system_prompt").and_then(Value::as_str) {
        Some(prompt) if !prompt.is_empty() => lines.extend(prompt.lines().map(str::to_owned)),
        _ => lines.push("-".to_owned()),
    }
    lines
}

fn render_role_import(value: &Value) -> Vec<String> {
    value
        .get("roles")
        .and_then(Value::as_array)
        .and_then(|roles| roles.first())
        .map(render_role)
        .unwrap_or_default()
}

fn render_template_import_dry_run(value: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("template");
    if kind == "crew" {
        lines.extend(key_values(&[
            ("DRY RUN", Some(&Value::String("crew".into()))),
            ("CREW", value.get("crew_name")),
        ]));
    } else {
        lines.extend(key_values(&[(
            "DRY RUN",
            Some(&Value::String("role".into())),
        )]));
    }
    let role_rows = array(value.get("roles").unwrap_or(&Value::Null))
        .iter()
        .map(|row| {
            vec![
                cell(row.get("handle")),
                cell(row.get("display_name")),
                cell(row.get("runtime")),
                cell(row.get("model")),
                cell(row.get("effort")),
            ]
        })
        .collect::<Vec<_>>();
    if !role_rows.is_empty() {
        lines.push(String::new());
        lines.extend(table(
            &["ROLE HANDLE", "NAME", "RUNTIME", "MODEL", "EFFORT"],
            role_rows,
        ));
    }
    let slot_rows = array(value.get("slots").unwrap_or(&Value::Null))
        .iter()
        .map(|row| {
            vec![
                cell(row.get("slot_handle")),
                cell(row.get("role_handle")),
                cell(row.get("runtime")),
                cell(row.get("model_override")),
                cell(row.get("effort_override")),
            ]
        })
        .collect::<Vec<_>>();
    if !slot_rows.is_empty() {
        lines.push(String::new());
        lines.extend(table(
            &[
                "SLOT",
                "ROLE",
                "RUNTIME",
                "MODEL OVERRIDE",
                "EFFORT OVERRIDE",
            ],
            slot_rows,
        ));
    }
    lines
}

fn render_crew_list(value: &Value) -> Vec<String> {
    let rows = array(value)
        .iter()
        .map(|row| {
            let slots = row
                .get("members")
                .and_then(Value::as_array)
                .map(|members| {
                    members
                        .iter()
                        .map(|member| {
                            let handle = text(member.get("slot_handle"));
                            let runtime = text(member.get("runtime"));
                            format!("{handle} ({runtime})")
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|slots| !slots.is_empty())
                .unwrap_or_else(|| "-".to_owned());
            vec![cell(row.get("name")), cell(row.get("id")), slots]
        })
        .collect();
    table(&["NAME", "ID", "SLOTS"], rows)
}

fn render_crew(value: &Value) -> Vec<String> {
    key_values(&[("NAME", value.get("name")), ("ID", value.get("id"))])
}

fn render_crew_show(value: &Value) -> Vec<String> {
    let crew = value.get("crew").unwrap_or(&Value::Null);
    let mut lines = render_crew(crew);
    let roles_by_id: std::collections::HashMap<&str, &Value> = value
        .get("roles")
        .and_then(Value::as_array)
        .map(|roles| {
            roles
                .iter()
                .filter_map(|role| role.get("id").and_then(Value::as_str).map(|id| (id, role)))
                .collect()
        })
        .unwrap_or_default();
    let rows = value
        .get("slots")
        .and_then(Value::as_array)
        .map(|slots| {
            slots
                .iter()
                .map(|slot| {
                    let role = slot
                        .get("role")
                        .or_else(|| {
                            slot.get("role_id")
                                .and_then(Value::as_str)
                                .and_then(|id| roles_by_id.get(id).copied())
                        })
                        .unwrap_or(&Value::Null);
                    let runtime = effective_slot_value(slot, role, "runtime_override", "runtime");
                    let runtime_changed = slot
                        .get("runtime_override")
                        .and_then(Value::as_str)
                        .zip(role.get("runtime").and_then(Value::as_str))
                        .is_some_and(|(slot_runtime, role_runtime)| slot_runtime != role_runtime);
                    let model = if runtime_changed {
                        cell(slot.get("model_override"))
                    } else {
                        effective_slot_value(slot, role, "model_override", "model")
                    };
                    let effort = if runtime_changed {
                        cell(slot.get("effort_override"))
                    } else {
                        effective_slot_value(slot, role, "effort_override", "effort")
                    };
                    let speed = if runner_daemon::runtimes::for_key(&runtime)
                        .capabilities()
                        .codex_speed
                    {
                        match slot.get("codex_speed_override").and_then(Value::as_str) {
                            Some(speed) => format!("{speed} (slot)"),
                            None if !runtime_changed => {
                                match role.get("codex_speed").and_then(Value::as_str) {
                                    Some(speed) => format!("{speed} (role)"),
                                    None => "inherit (Codex config)".to_owned(),
                                }
                            }
                            None => "inherit (Codex config)".to_owned(),
                        }
                    } else {
                        "-".to_owned()
                    };
                    vec![
                        cell(slot.get("slot_handle")),
                        cell(role.get("handle")),
                        runtime,
                        model,
                        effort,
                        speed,
                    ]
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !rows.is_empty() {
        lines.push(String::new());
        lines.extend(table(
            &["HANDLE", "ROLE", "RUNTIME", "MODEL", "EFFORT", "SPEED"],
            rows,
        ));
    }
    lines
}

fn effective_slot_value(slot: &Value, role: &Value, override_key: &str, role_key: &str) -> String {
    match slot.get(override_key) {
        Some(value) if !value.is_null() => cell(Some(value)),
        _ => cell(role.get(role_key)),
    }
}

fn render_mission_list(value: &Value) -> Vec<String> {
    let rows = array(value)
        .iter()
        .map(|row| {
            let statuses = row
                .get("session_statuses")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            fn lifecycle(entry: &Value) -> Option<&str> {
                entry
                    .as_array()
                    .and_then(|pair| pair.get(1))
                    .and_then(|status| status.get("lifecycle"))
                    .and_then(Value::as_str)
            }
            let running = statuses
                .iter()
                .filter(|entry| lifecycle(entry) == Some("running"))
                .count();
            let unknown = statuses
                .iter()
                .filter(|entry| lifecycle(entry) == Some("unknown"))
                .count();
            let status =
                displayed_mission_status(row.get("status"), running, unknown, statuses.len());
            vec![
                cell(row.get("id")),
                cell(row.get("title")),
                cell(row.get("crew_name")),
                status,
                format!("{running}/{}", statuses.len()),
                cell(row.get("pending_ask_count")),
                cell(row.get("project_id")),
            ]
        })
        .collect();
    table(
        &["ID", "TITLE", "CREW", "STATUS", "LIVE", "ASKS", "PROJECT"],
        rows,
    )
}

fn mission_value(value: &Value) -> &Value {
    value.get("mission").unwrap_or(value)
}

fn render_mission(value: &Value) -> Vec<String> {
    let mission = mission_value(value);
    key_values(&[
        ("ID", mission.get("id")),
        ("TITLE", mission.get("title")),
        ("STATUS", mission.get("status")),
        (
            "CREW",
            mission.get("crew_name").or_else(|| mission.get("crew_id")),
        ),
        ("PROJECT", mission.get("project_id")),
        ("CWD", mission.get("cwd")),
        ("STARTED", mission.get("started_at")),
    ])
}

/// "Frontman (01S…), reports on": a mission's linked chat, or none.
fn linked_chat(mission: &Value) -> Value {
    let Some(chat) = mission.get("linked_chat").filter(|chat| !chat.is_null()) else {
        return Value::Null;
    };
    let archived = if chat.get("archived").and_then(Value::as_bool) == Some(true) {
        ", archived"
    } else {
        ""
    };
    let reports = if chat.get("reports").and_then(Value::as_bool) == Some(false) {
        "reports off"
    } else {
        "reports on"
    };
    Value::String(format!(
        "{} ({}{archived}), {reports}",
        text(chat.get("title")),
        text(chat.get("session_id")),
    ))
}

fn render_mission_link(value: &Value) -> Vec<String> {
    let mission = mission_value(value);
    let linked = linked_chat(mission);
    key_values(&[
        ("ID", mission.get("id")),
        ("TITLE", mission.get("title")),
        ("LINKED TO", Some(&linked)),
    ])
}

fn render_mission_show(value: &Value) -> Vec<String> {
    let mission = mission_value(value);
    let crew = value.get("crew").unwrap_or(&Value::Null);
    let session_rows = value
        .get("sessions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let unknown_sessions = session_rows
        .iter()
        .filter(|session| session.get("status").and_then(Value::as_str) == Some("unknown"))
        .count();
    let live_sessions = value
        .get("live_session_count")
        .and_then(Value::as_u64)
        .map(|count| count as usize)
        .unwrap_or_else(|| {
            session_rows
                .iter()
                .filter(|session| session.get("status").and_then(Value::as_str) == Some("running"))
                .count()
        });
    let status = Value::String(displayed_mission_status(
        mission.get("status"),
        live_sessions,
        unknown_sessions,
        session_rows.len(),
    ));
    let started_by = value
        .get("started_by")
        .filter(|starter| !starter.is_null())
        .map_or(Value::Null, |starter| {
            Value::String(format!(
                "{} ({})",
                text(starter.get("title")),
                text(starter.get("session_id"))
            ))
        });
    let linked = linked_chat(mission);
    // The state a report names, beside the lifecycle STATUS (#748).
    let state = value
        .get("phase")
        .and_then(Value::as_str)
        .map_or(Value::Null, |phase| {
            let restarted = value
                .get("interrupted_at")
                .and_then(Value::as_str)
                .filter(|_| phase == "interrupted")
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .map(|at| format!(" (Runner restarted at {})", restart_time(at)))
                .unwrap_or_default();
            Value::String(format!("{}{restarted}", phase.replace('_', " ")))
        });
    let mut lines = key_values(&[
        ("ID", mission.get("id")),
        ("TITLE", mission.get("title")),
        ("STATUS", Some(&status)),
        ("STATE", Some(&state)),
        ("CREW", crew.get("name")),
        ("PROJECT", mission.get("project_id")),
        ("CWD", mission.get("cwd")),
        ("STARTED", mission.get("started_at")),
        ("STARTED BY", Some(&started_by)),
        ("LINKED TO", Some(&linked)),
    ]);

    if let Some(goal) = mission["goal_override"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    {
        lines.push(String::new());
        lines.push("GOAL".to_owned());
        lines.extend(goal.lines().map(str::to_owned));
    }
    let latest = value
        .get("latest_session_status_by_handle")
        .and_then(Value::as_object);
    let sessions = value
        .get("sessions")
        .and_then(Value::as_array)
        .map(|sessions| {
            sessions
                .iter()
                .map(|session| {
                    let handle = session.get("handle").and_then(Value::as_str).unwrap_or("");
                    let state = latest
                        .and_then(|latest| latest.get(handle))
                        .and_then(|status| status.get("state"));
                    vec![
                        cell(session.get("handle")),
                        cell(session.get("role_handle")),
                        cell(session.get("runtime")),
                        cell(session.get("status")),
                        cell(state),
                        cell(session.get("id")),
                    ]
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !sessions.is_empty() {
        lines.push(String::new());
        lines.extend(table(
            &["HANDLE", "ROLE", "RUNTIME", "STATUS", "STATE", "SESSION ID"],
            sessions,
        ));
    }

    for key in ["pending_asks", "dismissed_asks"] {
        let asks = value
            .get(key)
            .and_then(Value::as_array)
            .map(|asks| {
                asks.iter()
                    .map(|ask| {
                        vec![
                            cell(ask.get("question_id")),
                            cell(ask.get("asker")),
                            cell(ask.get("prompt")),
                            choices(ask.get("choices")),
                        ]
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !asks.is_empty() {
            lines.push(String::new());
            if key == "dismissed_asks" {
                lines.push("DISMISSED QUESTIONS".to_owned());
            }
            lines.extend(table(&["QUESTION ID", "ASKER", "PROMPT", "CHOICES"], asks));
        }
    }
    let warnings = value
        .get("recent_warnings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if !warnings.is_empty() {
        lines.push(String::new());
        lines.push("RECENT WARNINGS".to_owned());
        for warning in warnings {
            lines.push(format!(
                "{}  {}  {}",
                clock(warning.get("ts")),
                cell_width(warning.get("from"), 20),
                cell_width(warning.get("message"), 72),
            ));
        }
    }
    lines
}

/// `7:57 PM`, in the viewer's time zone.
fn restart_time(at: chrono::DateTime<chrono::FixedOffset>) -> String {
    at.with_timezone(&chrono::Local)
        .format("%-I:%M %p")
        .to_string()
}

fn displayed_mission_status(
    status: Option<&Value>,
    live_sessions: usize,
    unknown_sessions: usize,
    total_sessions: usize,
) -> String {
    if status.and_then(Value::as_str) == Some("running")
        && live_sessions == 0
        && unknown_sessions == 0
        && total_sessions > 0
    {
        "stopped".into()
    } else {
        cell(status)
    }
}

fn render_mission_feed(value: &Value, all: bool) -> Vec<String> {
    let mut lines = feed_event_lines(value, all);
    let skipped = value
        .get("skipped")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if skipped > 0 {
        lines.push(format!("skipped      {skipped}"));
    }
    if value.get("next_offset").is_some() {
        lines.push(format!("next_offset  {}", cell(value.get("next_offset"))));
    }
    lines
}

fn is_remote_mission_feed(value: &Value) -> bool {
    value.get("node").is_some()
}

fn sorted_feed_entries(value: &Value) -> Vec<&Value> {
    let mut events = value
        .get("events")
        .and_then(Value::as_array)
        .map(|events| events.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    events.sort_by(|left, right| {
        let left = left.get("event").unwrap_or(left);
        let right = right.get("event").unwrap_or(right);
        text(left.get("ts"))
            .cmp(&text(right.get("ts")))
            .then_with(|| text(left.get("id")).cmp(&text(right.get("id"))))
    });
    events
}

fn feed_event_lines(value: &Value, all: bool) -> Vec<String> {
    let remote = is_remote_mission_feed(value);
    let sender_width = if remote { 32 } else { 20 };
    sorted_feed_entries(value)
        .into_iter()
        .map(|entry| {
            let event = entry.get("event").unwrap_or(entry);
            let kind = event.get("type").or_else(|| event.get("kind"));
            format!(
                "{}  {} -> {}  {}  {}",
                clock(event.get("ts")),
                cell_width(event.get("from"), sender_width),
                event
                    .get("to")
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        match serde_json::from_value::<runner_core::Recipients>(value.clone()) {
                            Ok(recipients) if !recipients.is_empty() => cell_width(
                                Some(&Value::String(recipients.as_slice().join(", "))),
                                20,
                            ),
                            Ok(_) => "all".to_owned(),
                            Err(_) => cell_width(Some(value), 20),
                        }
                    })
                    .unwrap_or_else(|| "all".to_owned()),
                cell_width(kind, 24),
                event_text(event, all, remote),
            )
        })
        .collect()
}

pub fn write_feed_events(
    value: &Value,
    all: bool,
    json: bool,
    quiet: bool,
    writer: &mut impl std::io::Write,
) -> std::io::Result<()> {
    let mut events = value
        .get("events")
        .and_then(Value::as_array)
        .map(|events| events.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    events.sort_by(|left, right| {
        let left = left.get("event").unwrap_or(left);
        let right = right.get("event").unwrap_or(right);
        text(left.get("ts"))
            .cmp(&text(right.get("ts")))
            .then_with(|| text(left.get("id")).cmp(&text(right.get("id"))))
    });
    let human = feed_event_lines(value, all);
    for (index, entry) in events.into_iter().enumerate() {
        let event = entry.get("event").unwrap_or(entry);
        if json {
            // The line's own cursor lets a watcher killed by its host resume without a replay.
            let mut line = event.clone();
            if let (Some(object), Some(offset)) = (line.as_object_mut(), entry.get("next_offset")) {
                object.insert("next_offset".to_owned(), offset.clone());
            }
            writeln!(writer, "{}", serde_json::to_string(&line).unwrap())?;
        } else if quiet {
            writeln!(writer, "{}", text(event.get("id")))?;
        } else {
            writeln!(writer, "{}", human[index])?;
        }
        writer.flush()?;
    }
    Ok(())
}

pub fn attachment_summary(payload: &Value) -> String {
    let count = payload["attachments"]
        .as_array()
        .map(Vec::len)
        .or_else(|| payload["attachment_count"].as_u64().map(|n| n as usize))
        .unwrap_or(0);
    match count {
        0 => String::new(),
        1 => " [1 attachment]".into(),
        count => format!(" [{count} attachments]"),
    }
}

fn remote_ask_text(event: &Value, payload: &Value) -> String {
    let qid = payload["question_id"]
        .as_str()
        .or_else(|| event["id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let prompt = payload
        .get("prompt")
        .or_else(|| payload.get("question"))
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "-".to_owned());
    let mut out = match qid {
        Some(id) => format!("question {id}: {prompt}"),
        None => prompt,
    };
    if let Some(items) = payload["choices"].as_array() {
        let joined = items
            .iter()
            .filter_map(Value::as_str)
            .map(clean_single_line)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.is_empty() {
            out.push_str(&format!(" [{joined}]"));
        }
    }
    if let Some(old_id) = payload["replaces"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let why = payload["reason"]
            .as_str()
            .map(clean_single_line)
            .filter(|s| !s.is_empty());
        match why {
            Some(why) => out.push_str(&format!(" (replaces {old_id} — {why})")),
            None => out.push_str(&format!(" (replaces {old_id})")),
        }
    }
    out
}

fn remote_respond_text(payload: &Value) -> String {
    let qid = payload["question_id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let choice = clean_single_line(payload["choice"].as_str().unwrap_or_default());
    let note = payload["note"]
        .as_str()
        .map(clean_single_line)
        .filter(|s| !s.is_empty());
    let body = runner_core::model::format_respond_text(&choice, note.as_deref());
    let body = if body.is_empty() {
        "-".to_owned()
    } else {
        body
    };
    match qid {
        Some(id) => format!("question {id}: {body}"),
        None => body,
    }
}

fn event_text(event: &Value, all: bool, remote: bool) -> String {
    let payload = event.get("payload").unwrap_or(&Value::Null);
    if event["kind"] == "signal" {
        use runner_core::SignalKind::*;
        let signal_kind = event["type"]
            .as_str()
            .and_then(runner_core::SignalKind::from_name);
        if remote {
            if signal_kind == Some(Ask) {
                return remote_ask_text(event, payload);
            }
            if signal_kind == Some(Respond) {
                return remote_respond_text(payload);
            }
        }
        if all
            && signal_kind.is_some_and(|kind| {
                matches!(kind, DismissQuestion | ReopenQuestion | WithdrawQuestion)
                    || (kind == Ask && payload.get("replaces").is_some())
            })
        {
            return payload.to_string();
        }
        let reason = payload["reason"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match signal_kind {
            Some(DismissQuestion | ReopenQuestion) if event["from"] == "human" => {
                if let Some(id) = payload["question_id"].as_str() {
                    return format!("question {id}");
                }
            }
            Some(WithdrawQuestion) => {
                if let (Some(id), Some(why)) = (payload["question_id"].as_str(), reason) {
                    return format!("question {id} — {}", clean_and_truncate(why, 72));
                }
            }
            Some(Ask) => {
                if let (Some(id), Some(why)) = (payload["replaces"].as_str(), reason) {
                    return format!(
                        "{} (replaces {id} — {})",
                        cell_width(payload.get("prompt"), 72),
                        clean_and_truncate(why, 72)
                    );
                }
            }
            _ => {}
        }
    }
    if event["kind"] == "message"
        && (payload["attachments"].is_array()
            || payload["attachment_count"]
                .as_u64()
                .is_some_and(|count| count > 0))
    {
        let body = payload["text"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .map(|text| clean_and_truncate(text, 72))
            .unwrap_or_default();
        return format!("{body}{}", attachment_summary(payload))
            .trim()
            .to_owned();
    }
    if event["kind"] == "signal"
        && event["from"] == "human"
        && event["type"]
            .as_str()
            .and_then(runner_core::SignalKind::from_name)
            == Some(runner_core::SignalKind::Respond)
    {
        let text = runner_core::model::format_respond_text(
            payload["choice"].as_str().unwrap_or_default(),
            payload["note"].as_str(),
        );
        return clean_and_truncate(&text, 72);
    }
    for key in ["text", "message", "prompt", "question", "choice", "note"] {
        if let Some(value) = payload.get(key) {
            return cell_width(Some(value), 72);
        }
    }
    cell_width(Some(payload), 72)
}

fn render_session_list(value: &Value, host_name: Option<&str>) -> Vec<String> {
    let rows = array(value)
        .iter()
        .map(|row| {
            let title = row
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let handle = row
                .get("handle")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let label = match (handle, title) {
                (Some(h), Some(t)) => Value::String(format!("{h} — {t}")),
                (None, Some(t)) => Value::String(t.to_owned()),
                (Some(h), None) => Value::String(h.to_owned()),
                (None, None) => Value::Null,
            };
            let scope = row
                .get("tab_id")
                .filter(|value| !value.is_null())
                .or_else(|| row.get("mission_id").filter(|value| !value.is_null()));
            vec![
                cell(row.get("session_id")),
                cell(row.get("status")),
                cell(row.get("kind")),
                cell(Some(&label)),
                cell(row.get("runtime")),
                cell(row.get("project_id")),
                cell(scope),
            ]
        })
        .collect();
    let table_lines = table(
        &[
            "ID",
            "STATUS",
            "KIND",
            "TITLE",
            "RUNTIME",
            "PROJECT",
            "TAB / MISSION",
        ],
        rows,
    );
    let Some(host) = host_name else {
        return table_lines;
    };
    let mut lines = key_values(&[("HOST", Some(&Value::String(host.to_owned())))]);
    if !table_lines.is_empty() {
        lines.push(String::new());
        lines.extend(table_lines);
    }
    lines
}

fn format_session_show_status(value: &Value) -> Value {
    let kind = value.get("kind").and_then(Value::as_str);
    let status = value.get("status").and_then(Value::as_str);
    let lifecycle = value.get("lifecycle").and_then(Value::as_str).or_else(|| {
        value
            .get("agent_status")
            .and_then(|s| s.get("lifecycle"))
            .and_then(Value::as_str)
    });
    let activity = value.get("activity").and_then(Value::as_str);

    if status == Some("crashed") {
        return Value::String("crashed".into());
    }
    if lifecycle == Some("stopped") || status == Some("stopped") {
        return Value::String("stopped".into());
    }
    if lifecycle == Some("error") {
        return Value::String("error".into());
    }
    let base = lifecycle.or(status).unwrap_or("-");
    if kind == Some("shell") {
        return Value::String(base.to_owned());
    }
    match activity {
        Some(act) if act != "unavailable" => Value::String(format!("{base} ({act})")),
        _ => Value::String(base.to_owned()),
    }
}

fn format_remote_execution_target(value: Option<&Value>) -> Option<Value> {
    let value = value.filter(|v| !v.is_null())?;
    if let Some(s) = value.as_str() {
        return Some(Value::String(s.to_owned()));
    }
    match value.get("type").and_then(Value::as_str) {
        Some("native") => Some(Value::String("native".into())),
        Some("wsl2") => {
            let distro = value
                .get("distro")
                .and_then(Value::as_str)
                .filter(|d| !d.trim().is_empty());
            let label = match distro {
                Some(distro) => format!("wsl2 ({distro})"),
                None => "wsl2".into(),
            };
            Some(Value::String(label))
        }
        _ => None,
    }
}

fn format_remote_checkout(value: Option<&Value>) -> Option<Value> {
    let value = value.filter(|v| !v.is_null())?;
    let status = value.get("status").and_then(Value::as_str);
    match status {
        Some("git") => {
            let kind = value.get("kind").and_then(Value::as_str).unwrap_or("git");
            let branch = value
                .get("branch")
                .and_then(Value::as_str)
                .filter(|b| !b.trim().is_empty());
            let missing = value
                .get("missing")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut summary = match branch {
                Some(branch) => format!("git ({kind}, {branch})"),
                None => format!("git ({kind})"),
            };
            if missing {
                summary.push_str(", missing");
            }
            Some(Value::String(summary))
        }
        Some("plain") => {
            let missing = value
                .get("missing")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(Value::String(if missing {
                "plain (missing)".into()
            } else {
                "plain".into()
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
fn render_session_show(value: &Value) -> Vec<String> {
    render_session_show_for_host(value, None)
}

fn render_session_show_for_host(value: &Value, host_name: Option<&str>) -> Vec<String> {
    let kind = value.get("kind").and_then(Value::as_str);
    let is_shell = kind == Some("shell");
    let status_summary = format_session_show_status(value);
    let runtime = value.get("runtime").or_else(|| value.get("agent_runtime"));
    let title = value
        .get("title")
        .filter(|v| !v.is_null())
        .or_else(|| value.get("live_title").filter(|v| !v.is_null()));

    if let Some(host) = host_name {
        let host_val = Value::String(host.to_owned());
        let project = value
            .get("project_name")
            .filter(|v| !v.is_null())
            .or_else(|| value.get("project_id").filter(|v| !v.is_null()));
        let target_val = format_remote_execution_target(value.get("execution_target"));
        let checkout_val = format_remote_checkout(value.get("checkout"));
        let mut fields: Vec<(&str, Option<&Value>)> = vec![
            ("HOST", Some(&host_val)),
            ("ID", value.get("session_id").or_else(|| value.get("id"))),
            ("KIND", value.get("kind")),
            ("TITLE", title),
            ("MISSION", value.get("mission_id")),
            ("PROJECT", project),
            ("TAB", value.get("tab_id")),
            ("RUNTIME", runtime),
        ];
        if !is_shell {
            if kind == Some("member") {
                fields.push(("HANDLE", value.get("handle")));
            }
            fields.push((
                "ROLE",
                value.get("role_handle").or_else(|| value.get("handle")),
            ));
            fields.push(("MODEL", value.get("model")));
            fields.push(("EFFORT", value.get("effort")));
        }
        fields.push(("STATUS", Some(&status_summary)));
        if let Some(resumable) = value.get("resumable").filter(|v| !v.is_null()) {
            fields.push(("RESUMABLE", Some(resumable)));
        }
        if let Some(target) = target_val.as_ref() {
            fields.push(("TARGET", Some(target)));
        }
        if let Some(checkout) = checkout_val.as_ref() {
            fields.push(("CHECKOUT", Some(checkout)));
        }
        fields.push(("CWD", value.get("cwd")));
        return key_values(&fields);
    }

    let command = value.get("command").or_else(|| value.get("agent_command"));
    let mut fields: Vec<(&str, Option<&Value>)> = vec![
        ("ID", value.get("session_id").or_else(|| value.get("id"))),
        ("KIND", value.get("kind")),
        ("TITLE", title),
        ("MISSION", value.get("mission_id")),
        ("PROJECT", value.get("project_name")),
        ("TAB", value.get("tab_id")),
        ("RUNTIME", runtime),
    ];

    let speed_val;
    let waits_val;
    if !is_shell {
        if kind == Some("member") {
            fields.push(("HANDLE", value.get("handle")));
        }
        fields.push((
            "ROLE",
            value
                .get("role_handle")
                .or_else(|| value.get("handle"))
                .or_else(|| value.get("role_id")),
        ));
        fields.push(("COMMAND", command));
        fields.push((
            "MODEL",
            value.get("model").or_else(|| value.get("agent_model")),
        ));
        fields.push((
            "EFFORT",
            value.get("effort").or_else(|| value.get("agent_effort")),
        ));
        if runtime.and_then(Value::as_str).is_some_and(|key| {
            runner_daemon::runtimes::for_key(key)
                .capabilities()
                .codex_speed
        }) {
            speed_val = Value::String(
                match value
                    .get("speed")
                    .or_else(|| value.get("agent_speed"))
                    .and_then(Value::as_str)
                {
                    Some(speed) => speed.to_owned(),
                    None => "default (Codex config)".to_owned(),
                },
            );
            fields.push(("SPEED", Some(&speed_val)));
        }
        let agent_status = value.get("agent_status").unwrap_or(&Value::Null);
        let observation = agent_status.get("observation").unwrap_or(&Value::Null);
        waits_val = Value::String(
            observation
                .get("interactions")
                .and_then(Value::as_array)
                .map(|values| values.len().to_string())
                .unwrap_or_else(|| "0".into()),
        );
        fields.extend([
            ("STATUS", Some(&status_summary)),
            ("SOURCE", observation.get("source")),
            ("OUTCOME", observation.get("outcome")),
            ("DETAIL", observation.get("detail")),
            ("WAITS", Some(&waits_val)),
            ("CWD", value.get("cwd")),
        ]);
    } else {
        fields.push(("COMMAND", command));
        fields.push(("STATUS", Some(&status_summary)));
        fields.push(("CWD", value.get("cwd")));
        if value.get("status").and_then(Value::as_str) == Some("running")
            || value.get("live_cwd").is_some_and(|v| !v.is_null())
            || value
                .get("has_foreground_process")
                .is_some_and(|v| !v.is_null())
        {
            fields.push(("LIVE CWD", value.get("live_cwd")));
            fields.push(("FOREGROUND", value.get("has_foreground_process")));
        }
    }
    key_values(&fields)
}

fn render_session_write(value: &Value) -> Vec<String> {
    let bytes = value
        .get("bytes_written")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let noun = if bytes == 1 { "byte" } else { "bytes" };
    vec![format!(
        "Wrote {bytes} {noun} to {}",
        text(value.get("session_id"))
    )]
}

fn render_confirmation(action: &str, value: &Value, host_name: Option<&str>) -> Vec<String> {
    let ids = ids(value);
    let base = if ids.is_empty() {
        action.to_owned()
    } else {
        format!("{action} {}", ids.join(", "))
    };
    match host_name {
        Some(host) => vec![format!("{base} on {host}")],
        None => vec![base],
    }
}

fn render_session_archive(value: &Value, host_name: Option<&str>) -> Vec<String> {
    let ids = ids(value);
    let base = if ids.is_empty() {
        "Archived session".to_owned()
    } else if let Some(archived_missions) = value
        .get("archived_mission_ids")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .filter(|items| !items.is_empty())
    {
        let noun = if archived_missions.len() == 1 {
            "linked mission"
        } else {
            "linked missions"
        };
        format!(
            "Archived session {} and {} {noun} ({})",
            ids.join(", "),
            archived_missions.len(),
            archived_missions.join(", ")
        )
    } else {
        format!("Archived session {}", ids.join(", "))
    };
    match host_name {
        Some(host) => vec![format!("{base} on {host}")],
        None => vec![base],
    }
}

fn render_generic(value: &Value) -> Vec<String> {
    match value {
        Value::Array(rows) => generic_table(rows),
        Value::Object(map) => {
            let pairs = map
                .iter()
                .map(|(key, value)| (key.as_str(), Some(value)))
                .collect::<Vec<_>>();
            key_values(&pairs)
        }
        Value::Null => Vec::new(),
        value => vec![cell(Some(value))],
    }
}

fn render_status(value: &Value) -> Vec<String> {
    let mut lines = key_values(&[
        ("CLI VERSION", value.get("cli_version")),
        ("APP VERSION", value.get("app_version")),
        ("SOCKET", value.get("socket")),
        ("SIDECAR", value.get("sidecar")),
        ("SIDECAR PRESENT", value.get("sidecar_present")),
        ("MODE", value.get("mode")),
    ]);
    if let Some(command) = value.get("command") {
        lines.push(String::new());
        lines.push("COMMAND".into());
        lines.push(format!(
            "{}  {}",
            cell_width(command.get("state"), 12),
            cell_width(
                command.get("path").or_else(|| command.get("shadowed_by")),
                MAX_KEY_VALUE_WIDTH,
            ),
        ));
        if let Some(shadowed_by) = command.get("shadowed_by") {
            lines.push(format!(
                "shadowed by  {}",
                cell_width(Some(shadowed_by), MAX_KEY_VALUE_WIDTH)
            ));
        }
    }
    if let Some(skills) = value.get("skills").and_then(Value::as_array) {
        lines.push(String::new());
        lines.push("SKILLS".into());
        lines.extend(skills.iter().map(|skill| {
            format!(
                "{}  {}",
                cell_width(skill.get("state"), 12),
                cell_width(skill.get("folder"), MAX_KEY_VALUE_WIDTH),
            )
        }));
    }
    lines
}

fn generic_table(rows: &[Value]) -> Vec<String> {
    let mut columns = Vec::new();
    for row in rows {
        if let Some(object) = row.as_object() {
            for key in object.keys() {
                if !columns.contains(key) {
                    columns.push(key.clone());
                }
            }
        }
    }
    if columns.is_empty() {
        return rows.iter().map(|row| cell(Some(row))).collect();
    }
    let values = rows
        .iter()
        .map(|row| {
            columns
                .iter()
                .map(|column| cell(row.get(column)))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let headers = columns.iter().map(String::as_str).collect::<Vec<_>>();
    table(&headers, values)
}

fn key_values(pairs: &[(&str, Option<&Value>)]) -> Vec<String> {
    let width = pairs.iter().map(|(key, _)| key.len()).max().unwrap_or(0);
    pairs
        .iter()
        .map(|(key, value)| {
            format!(
                "{key:width$}  {}",
                cell_width(*value, MAX_KEY_VALUE_WIDTH),
                width = width
            )
        })
        .collect()
}

fn table(headers: &[&str], rows: Vec<Vec<String>>) -> Vec<String> {
    if rows.is_empty() {
        return Vec::new();
    }
    let rows = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|value| clean_and_truncate(&value, MAX_TABLE_CELL_WIDTH))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let widths = headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            rows.iter()
                .filter_map(|row| row.get(index))
                .map(|value| value.chars().count())
                .fold(header.chars().count(), usize::max)
                .min(MAX_TABLE_CELL_WIDTH)
        })
        .collect::<Vec<_>>();
    let mut lines = vec![table_line(
        &headers
            .iter()
            .map(|header| (*header).to_owned())
            .collect::<Vec<_>>(),
        &widths,
    )];
    lines.extend(rows.iter().map(|row| table_line(row, &widths)));
    lines
}

fn table_line(values: &[String], widths: &[usize]) -> String {
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            if index + 1 == values.len() {
                value.clone()
            } else {
                format!("{value:width$}", width = widths[index])
            }
        })
        .collect::<Vec<_>>()
        .join("  ")
}

fn choices(value: Option<&Value>) -> String {
    match value {
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| text(Some(value)))
            .collect::<Vec<_>>()
            .join(", "),
        value => cell(value),
    }
}

fn clock(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .and_then(|value| value.get(11..19))
        .unwrap_or("--:--:--")
        .to_owned()
}

fn cell(value: Option<&Value>) -> String {
    cell_width(value, MAX_TABLE_CELL_WIDTH)
}

fn cell_width(value: Option<&Value>, width: usize) -> String {
    clean_and_truncate(&text(value), width)
}

fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "-".to_owned(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::String(value)) => value.clone(),
        Some(value) => serde_json::to_string(value).unwrap_or_else(|_| "?".to_owned()),
    }
}

fn clean_single_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_and_truncate(value: &str, width: usize) -> String {
    let clean = clean_single_line(value);
    let clean = if clean.is_empty() { "-" } else { &clean };
    if clean.chars().count() <= width {
        return clean.to_owned();
    }
    let mut truncated = clean
        .chars()
        .take(width.saturating_sub(1))
        .collect::<String>();
    truncated.push('…');
    truncated
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct FlushTrackingWriter {
        bytes: Vec<u8>,
        flushes: usize,
    }

    impl std::io::Write for FlushTrackingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn question_feed_shows_target_and_reason_and_preserves_raw_payloads() {
        for (kind, payload, expected) in [
            (
                "dismiss_question",
                serde_json::json!({"question_id":"A"}),
                "question A",
            ),
            (
                "reopen_question",
                serde_json::json!({"question_id":"A"}),
                "question A",
            ),
            (
                "withdraw_question",
                serde_json::json!({"question_id":"A","reason":" done "}),
                "question A — done",
            ),
            (
                "ask",
                serde_json::json!({"prompt":"B?","replaces":"A","reason":" new "}),
                "B? (replaces A — new)",
            ),
        ] {
            let event = serde_json::json!({
                "kind": "signal", "type": kind, "payload": payload,
                "from": if matches!(kind, "ask" | "withdraw_question") { "qa" } else { "human" },
            });
            assert_eq!(event_text(&event, false, false), expected);
            assert_eq!(event_text(&event, true, false), payload.to_string());
        }
        let status = serde_json::json!({"dismissed_asks":[{"question_id":"ABC","asker":"qa","prompt":"Old?"}]});
        let lines = render_default(View::MissionShow, &status).join("\n");
        assert!(lines.contains("DISMISSED QUESTIONS") && lines.contains("ABC"));
    }

    #[test]
    fn quiet_ids_cover_nested_mission_lists_and_augmented_deletes() {
        assert_eq!(ids(&json!({"mission": {"id": "mission"}})), ["mission"]);
        assert_eq!(ids(&json!([{"id": "a"}, {"session_id": "b"}])), ["a", "b"]);
        assert_eq!(
            ids(&json!({"archived_session_ids": [], "id": "project"})),
            ["project"]
        );
    }

    #[test]
    fn machine_output_is_exact() {
        let response = ToolResponse {
            value: json!({"id": "01", "name": "Runner"}),
            raw_json: r#"{"id":"01","name":"Runner"}"#.into(),
        };
        assert_eq!(
            machine_lines(&response, true, false, View::Generic).unwrap(),
            [r#"{"id":"01","name":"Runner"}"#]
        );
        assert_eq!(
            machine_lines(&response, false, true, View::Generic).unwrap(),
            ["01"]
        );
        assert!(machine_lines(&response, false, false, View::Generic).is_none());
    }

    #[test]
    fn project_and_role_views_are_curated() {
        let project = json!({"id": "project-id", "name": "Runner", "cwd": "/repo", "nested": {"ignored": true}});
        assert_eq!(
            render_default(View::ProjectList, &json!([project.clone()])),
            ["NAME    ID          PATH", "Runner  project-id  /repo"]
        );
        assert_eq!(
            render_default(View::Project, &project),
            ["NAME  Runner", "ID    project-id", "PATH  /repo"]
        );

        let role = json!({
            "id": "role-id", "handle": "coder", "display_name": "Coder", "runtime": "codex",
            "model": null, "effort": "high", "system_prompt": "first line\nsecond line",
            "activity": {"nested": true}
        });
        assert_eq!(
            render_default(View::RoleList, &json!([role.clone()])),
            [
                "HANDLE  NAME   RUNTIME  MODEL  EFFORT  ID",
                "coder   Coder  codex    -      high    role-id",
            ]
        );
        assert_eq!(
            render_default(View::Role, &role),
            [
                "HANDLE   coder",
                "NAME     Coder",
                "RUNTIME  codex",
                "MODEL    -",
                "EFFORT   high",
                "SPEED    inherit (Codex config)",
                "ID       role-id",
                "",
                "PROMPT",
                "first line",
                "second line",
            ]
        );
    }

    #[test]
    fn crew_views_hide_conventions_and_render_slots() {
        let crew = json!({
            "id": "crew-id", "name": "Peer",
            "system_prompt_addendum": "multi\nline",
            "members": [
                {"slot_handle": "coder", "runtime": "codex", "lead": true},
                {"slot_handle": "reviewer", "runtime": "claude-code", "lead": false}
            ]
        });
        assert_eq!(
            render_default(View::CrewList, &json!([crew.clone()])),
            [
                "NAME  ID       SLOTS",
                "Peer  crew-id  coder (codex), reviewer (claude-code)",
            ]
        );
        assert_eq!(
            render_default(View::Crew, &crew),
            ["NAME  Peer", "ID    crew-id"]
        );
        let show = json!({
            "crew": crew,
            "slots": [{
                "slot_handle": "coder", "lead": true, "runtime_override": null,
                "model_override": "gpt", "effort_override": null,
                "role": {"handle": "coder", "runtime": "codex", "model": null, "effort": "high"}
            }]
        });
        assert_eq!(
            render_default(View::CrewShow, &show),
            [
                "NAME  Peer",
                "ID    crew-id",
                "",
                "HANDLE  ROLE   RUNTIME  MODEL  EFFORT  SPEED",
                "coder   coder  codex    gpt    high    inherit (Codex config)",
            ]
        );
    }

    #[test]
    fn speed_readback_distinguishes_role_slot_and_session_choices() {
        let role = json!({"handle": "coder", "display_name": "Coder", "runtime": "codex", "codex_speed": "fast"});
        assert!(render_role(&role).contains(&"SPEED    fast".to_owned()));

        let show = json!({
            "crew": {"name": "Peer"},
            "slots": [
                {"slot_handle": "a", "role": role, "codex_speed_override": null},
                {"slot_handle": "b", "runtime_override": "codex", "codex_speed_override": "standard", "role": {"handle": "peer", "runtime": "claude-code"}},
                {"slot_handle": "c", "runtime_override": "codex", "codex_speed_override": null, "role": {"handle": "peer", "runtime": "claude-code", "codex_speed": "fast"}}
            ]
        });
        let lines = render_crew_show(&show).join("\n");
        assert!(lines.contains("fast (role)"));
        assert!(lines.contains("standard (slot)"));
        assert!(lines.contains("inherit (Codex config)"));

        let session = json!({"session_id": "s1", "kind": "chat", "runtime": "codex", "speed": "fast", "role_handle": "coder", "project_name": "Research", "status": "running", "lifecycle": "running", "activity": "idle"});
        let rendered = render_session_show(&session);
        assert!(
            rendered.contains(&"PROJECT  Research".to_owned()),
            "{rendered:?}"
        );
        assert!(
            rendered.contains(&"SPEED    fast".to_owned()),
            "{rendered:?}"
        );
        assert!(
            rendered.contains(&"STATUS   running (idle)".to_owned()),
            "{rendered:?}"
        );
        let inherited = json!({"session_id": "s2", "kind": "member", "mission_id": "mission", "handle": "coder", "runtime": "codex", "speed": null, "role_handle": "coder", "project_name": null, "status": "stopped", "lifecycle": "stopped", "activity": null});
        let rendered_inherited = render_session_show(&inherited);
        assert!(
            rendered_inherited.contains(&"PROJECT  -".to_owned()),
            "{rendered_inherited:?}"
        );
        assert!(
            rendered_inherited.contains(&"HANDLE   coder".to_owned()),
            "{rendered_inherited:?}"
        );
        assert!(
            rendered_inherited.contains(&"STATUS   stopped".to_owned()),
            "{rendered_inherited:?}"
        );
        assert!(rendered_inherited
            .iter()
            .any(|line| line.contains("default (Codex config)")));

        let live_shell = json!({
            "session_id": "s3",
            "kind": "shell",
            "title": "zsh",
            "runtime": "shell",
            "command": "/bin/zsh",
            "status": "running",
            "lifecycle": "running",
            "cwd": "/repo",
            "live_cwd": "/repo/sub",
            "has_foreground_process": true
        });
        let rendered_shell = render_session_show(&live_shell);
        assert!(rendered_shell
            .iter()
            .any(|l| l.starts_with("COMMAND") && l.contains("/bin/zsh")));
        assert!(rendered_shell
            .iter()
            .any(|l| l.starts_with("STATUS") && l.ends_with("running")));
        assert!(rendered_shell
            .iter()
            .any(|l| l.starts_with("LIVE CWD") && l.contains("/repo/sub")));
        assert!(rendered_shell
            .iter()
            .any(|l| l.starts_with("FOREGROUND") && l.contains("true")));
        for omitted in [
            "ROLE", "MODEL", "EFFORT", "SPEED", "WAITS", "SOURCE", "OUTCOME", "DETAIL",
        ] {
            assert!(
                !rendered_shell.iter().any(|l| l.starts_with(omitted)),
                "shell show should omit {omitted}: {rendered_shell:?}"
            );
        }

        let response = ToolResponse {
            value: session.clone(),
            raw_json: serde_json::to_string(&session).unwrap(),
        };
        assert_eq!(
            machine_lines(&response, true, false, View::Generic).unwrap(),
            [serde_json::to_string(&session).unwrap()]
        );
    }

    #[test]
    fn mission_views_render_live_counts_sessions_asks_and_warnings() {
        let summary = json!({
            "id": "mission-id", "title": "CLI", "crew_name": "Peer", "status": "running",
            "project_id": null, "pending_ask_count": 1,
            "session_statuses": [
                ["s1", {"lifecycle": "running"}], ["s2", {"lifecycle": "stopped"}]
            ]
        });
        assert_eq!(
            render_default(View::MissionList, &json!([summary])),
            [
                "ID          TITLE  CREW  STATUS   LIVE  ASKS  PROJECT",
                "mission-id  CLI    Peer  running  1/2   1     -",
            ]
        );
        let show = json!({
            "mission": {"id": "mission-id", "title": "CLI", "status": "running", "crew_id": "crew-id", "project_id": null, "cwd": "/repo", "started_at": "2026-09-18T10:20:30Z",
                "linked_chat": {"session_id": "chat-id", "title": "Frontman", "archived": true, "reports": false}},
            "started_by": {"session_id": "chat-id", "title": "Frontman"},
            "phase": "needs_you",
            "crew": {"name": "Peer"},
            "live_session_count": 1,
            "sessions": [{"id": "session-id", "handle": "coder", "role_handle": "implementer", "lead": true, "runtime": "codex", "status": "running"}],
            "latest_session_status_by_handle": {"coder": {"state": "busy"}},
            "pending_asks": [{"question_id": "question-id", "asker": "coder", "prompt": "Ship\nnow?", "choices": ["yes", "no"]}],
            "recent_warnings": [{"ts": "2026-09-18T10:21:31Z", "from": "router", "message": "retry\nlater", "payload": {"nested": true}}]
        });
        assert_eq!(
            render_default(View::MissionShow, &show),
            [
                "ID          mission-id",
                "TITLE       CLI",
                "STATUS      running",
                "STATE       needs you",
                "CREW        Peer",
                "PROJECT     -",
                "CWD         /repo",
                "STARTED     2026-09-18T10:20:30Z",
                "STARTED BY  Frontman (chat-id)",
                "LINKED TO   Frontman (chat-id, archived), reports off",
                "",
                "HANDLE  ROLE         RUNTIME  STATUS   STATE  SESSION ID",
                "coder   implementer  codex    running  busy   session-id",
                "",
                "QUESTION ID  ASKER  PROMPT     CHOICES",
                "question-id  coder  Ship now?  yes, no",
                "",
                "RECENT WARNINGS",
                "10:21:31  router  retry later",
            ]
        );

        let interrupted = json!({
            "mission": {"id": "mission-id", "title": "CLI", "status": "running"},
            "phase": "interrupted",
            "interrupted_at": "2026-11-05T07:50:17.123456Z",
            "live_session_count": 1,
            "sessions": [{"id": "session-id", "handle": "coder", "role_handle": "implementer", "runtime": "codex", "status": "running"}],
            "latest_session_status_by_handle": {"coder": {"state": "interrupted"}}
        });
        let lines = render_default(View::MissionShow, &interrupted);
        assert_eq!(
            lines[3],
            format!(
                "STATE       interrupted (Runner restarted at {})",
                restart_time("2026-11-05T07:50:17.123456Z".parse().unwrap())
            )
        );
        assert!(restart_time("2026-11-05T19:57:00+00:00".parse().unwrap()).ends_with('M'));
        assert_eq!(
            lines[12],
            "coder   implementer  codex    running  interrupted  session-id"
        );
    }

    #[test]
    fn mission_list_and_show_distinguish_empty_and_stopped_sessions() {
        let cases: [(&str, &[&str], &str); 6] = [
            ("running", &[], "running"),
            ("running", &["stopped"], "stopped"),
            ("running", &["error"], "stopped"),
            ("running", &["running", "stopped"], "running"),
            ("completed", &[], "completed"),
            ("aborted", &[], "aborted"),
        ];
        for (status, lifecycles, expected) in cases {
            let session_statuses: Vec<_> = lifecycles
                .iter()
                .map(|lifecycle| json!(["session", {"lifecycle": lifecycle}]))
                .collect();
            let sessions: Vec<_> = lifecycles
                .iter()
                .map(|lifecycle| json!({"id": "session", "status": lifecycle}))
                .collect();
            let summary = json!({
                "id": "mission", "title": "CLI", "crew_name": null,
                "status": status, "session_statuses": session_statuses
            });
            let list = render_default(View::MissionList, &json!([summary]));
            assert_eq!(list[1].split_whitespace().nth(3), Some(expected));

            let show = json!({
                "mission": {"id": "mission", "status": status}, "crew": null,
                "live_session_count": lifecycles.iter().filter(|&&state| state == "running").count(),
                "sessions": sessions
            });
            assert!(render_default(View::MissionShow, &show)
                .iter()
                .any(|line| line
                    .strip_prefix("STATUS")
                    .is_some_and(|value| value.trim() == expected)));
        }
    }

    #[test]
    fn mission_list_and_show_preserve_running_for_unknown_members_with_or_without_counts() {
        struct Case<'a> {
            mission_status: &'a str,
            list_lifecycles: &'a [&'a str],
            show_statuses: &'a [&'a str],
            expected_status: &'a str,
            expected_live: &'a str,
        }
        let cases = [
            Case {
                mission_status: "running",
                list_lifecycles: &[],
                show_statuses: &[],
                expected_status: "running",
                expected_live: "0/0",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["running"],
                show_statuses: &["running"],
                expected_status: "running",
                expected_live: "1/1",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["stopped"],
                show_statuses: &["stopped"],
                expected_status: "stopped",
                expected_live: "0/1",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["error"],
                show_statuses: &["crashed"],
                expected_status: "stopped",
                expected_live: "0/1",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["stopped", "error"],
                show_statuses: &["stopped", "crashed"],
                expected_status: "stopped",
                expected_live: "0/2",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["unknown"],
                show_statuses: &["unknown"],
                expected_status: "running",
                expected_live: "0/1",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["running", "unknown"],
                show_statuses: &["running", "unknown"],
                expected_status: "running",
                expected_live: "1/2",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["stopped", "unknown"],
                show_statuses: &["stopped", "unknown"],
                expected_status: "running",
                expected_live: "0/2",
            },
            Case {
                mission_status: "running",
                list_lifecycles: &["error", "unknown"],
                show_statuses: &["crashed", "unknown"],
                expected_status: "running",
                expected_live: "0/2",
            },
            Case {
                mission_status: "stopped",
                list_lifecycles: &["unknown"],
                show_statuses: &["unknown"],
                expected_status: "stopped",
                expected_live: "0/1",
            },
        ];

        for case in cases {
            let session_statuses: Vec<_> = case
                .list_lifecycles
                .iter()
                .enumerate()
                .map(|(i, lifecycle)| json!([format!("s{i}"), {"lifecycle": lifecycle}]))
                .collect();
            let list = render_default(
                View::MissionList,
                &json!([{
                    "id": "mission",
                    "title": "CLI",
                    "crew_name": null,
                    "status": case.mission_status,
                    "session_statuses": session_statuses,
                }]),
            );
            let cols: Vec<&str> = list[1].split_whitespace().collect();
            assert_eq!(cols[3], case.expected_status, "list row: {}", list[1]);
            assert_eq!(cols[4], case.expected_live, "list row: {}", list[1]);

            let sessions: Vec<_> = case
                .show_statuses
                .iter()
                .enumerate()
                .map(|(i, status)| json!({"id": format!("s{i}"), "handle": format!("h{i}"), "status": status}))
                .collect();
            let live_count = case
                .show_statuses
                .iter()
                .filter(|&&status| status == "running")
                .count();
            let stopped_count = case
                .show_statuses
                .iter()
                .filter(|&&status| status == "stopped")
                .count();
            let crashed_count = case
                .show_statuses
                .iter()
                .filter(|&&status| status == "crashed")
                .count();

            // Check show with full counts, without stopped/crashed counts, and without any counts.
            for show in [
                json!({
                    "mission": {"id": "mission", "status": case.mission_status},
                    "crew": null,
                    "live_session_count": live_count,
                    "stopped_session_count": stopped_count,
                    "crashed_session_count": crashed_count,
                    "sessions": sessions,
                }),
                json!({
                    "mission": {"id": "mission", "status": case.mission_status},
                    "crew": null,
                    "live_session_count": live_count,
                    "sessions": sessions,
                }),
                json!({
                    "mission": {"id": "mission", "status": case.mission_status},
                    "crew": null,
                    "sessions": sessions,
                }),
            ] {
                let rendered = render_default(View::MissionShow, &show);
                assert!(
                    rendered.iter().any(|line| line
                        .strip_prefix("STATUS")
                        .is_some_and(|value| value.trim() == case.expected_status)),
                    "show payload={show} expected STATUS {}, got {rendered:?}",
                    case.expected_status
                );
            }
        }
    }

    #[test]
    fn stopped_mission_and_command_status_are_rendered_for_humans() {
        let show = json!({
            "mission": {"id": "mission-id", "title": "CLI", "status": "running", "crew_id": "crew-id", "project_id": null, "cwd": "/repo", "started_at": "2026-09-18T10:20:30Z"},
            "crew": {"name": "Peer"},
            "live_session_count": 0,
            "sessions": [{"id": "session", "handle": "coder", "status": "stopped"}],
            "pending_asks": [],
            "recent_warnings": []
        });
        assert!(render_default(View::MissionShow, &show)
            .iter()
            .any(|line| line == "STATUS      stopped"));

        let status = json!({
            "cli_version": "0.10.0",
            "app_version": "0.10.0",
            "socket": "/tmp/runner.sock",
            "sidecar": "/Applications/Runner.app/Contents/MacOS/runner",
            "sidecar_present": true,
            "mode": "ipc",
            "command": {
                "state": "shadowed",
                "path": "/Applications/Runner.app/Contents/MacOS/runner",
                "shadowed_by": "/opt/homebrew/bin/runner"
            }
        });
        assert_eq!(
            render_default(View::Status, &status),
            [
                "CLI VERSION      0.10.0",
                "APP VERSION      0.10.0",
                "SOCKET           /tmp/runner.sock",
                "SIDECAR          /Applications/Runner.app/Contents/MacOS/runner",
                "SIDECAR PRESENT  true",
                "MODE             ipc",
                "",
                "COMMAND",
                "shadowed  /Applications/Runner.app/Contents/MacOS/runner",
                "shadowed by  /opt/homebrew/bin/runner",
            ]
        );
    }

    #[test]
    fn mutation_and_fallback_views_are_pinned() {
        let mission = json!({
            "mission": {
                "id": "mission-id", "title": "CLI", "status": "running", "crew_id": "crew-id",
                "crew_name": "Peer",
                "project_id": null, "cwd": "/repo", "started_at": "2026-09-18T10:20:30Z"
            },
            "goal": "multi\nline"
        });
        assert_eq!(
            render_default(View::Mission, &mission),
            [
                "ID       mission-id",
                "TITLE    CLI",
                "STATUS   running",
                "CREW     Peer",
                "PROJECT  -",
                "CWD      /repo",
                "STARTED  2026-09-18T10:20:30Z",
            ]
        );
        assert_eq!(
            render_default(
                View::Confirmation("Deleted project"),
                &json!({"id": "project-id", "nested": {"ignored": true}}),
            ),
            ["Deleted project project-id"]
        );
        assert_eq!(
            render_default(View::Generic, &json!({"nested": {"a": "one\ntwo"}})),
            [r#"nested  {"a":"one\ntwo"}"#]
        );
    }

    #[test]
    fn a_noted_answer_shows_choice_and_note_in_plain_and_watch_feeds() {
        let feed = json!({
            "events": [
                {"next_offset":42, "event": {"id": "1", "ts": "2026-09-18T10:20:30Z", "kind": "signal", "from": "human", "to": null, "type": "respond", "payload": {"question_id": "q", "choice": "yes", "note": "Only on Friday"}}}
            ],
            "skipped": [], "next_offset": 42
        });
        assert_eq!(
            render_default(View::MissionFeed, &feed),
            [
                "10:20:30  human -> all  respond  yes — Only on Friday",
                "next_offset  42",
            ]
        );
        let mut output = Vec::new();
        write_feed_events(&feed, false, false, false, &mut output).unwrap();
        assert!(String::from_utf8(output)
            .unwrap()
            .contains("yes — Only on Friday"));
        let mut output = Vec::new();
        write_feed_events(&feed, false, true, false, &mut output).unwrap();
        let row: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(row["payload"]["choice"], "yes");
        assert_eq!(row["payload"]["note"], "Only on Friday");
        assert_eq!(row["next_offset"], 42);
    }

    #[test]
    fn feed_and_session_views_are_one_line_per_row() {
        let feed = json!({
            "events": [
                {"event": {"id": "2", "ts": "2026-09-18T10:20:31Z", "kind": "signal", "from": "coder", "to": null, "type": "ask", "payload": {"question": "Ship\nnow?"}}},
                {"event": {"id": "1", "ts": "2026-09-18T10:20:30Z", "kind": "message", "from": "human", "to": "coder", "payload": {"text": "go\nnow"}}}
            ],
            "skipped": [], "next_offset": 42
        });
        assert_eq!(
            render_default(View::MissionFeed, &feed),
            [
                "10:20:30  human -> coder  message  go now",
                "10:20:31  coder -> all  ask  Ship now?",
                "next_offset  42",
            ]
        );
        let sessions = json!([{
            "session_id": "session-id",
            "status": "running",
            "activity": "working",
            "kind": "chat",
            "title": "Fix\nCLI",
            "runtime": "codex",
            "role_handle": "coder",
            "cwd": "/repo",
            "project_id": "proj-1",
            "tab_id": "tab-1",
            "pane_id": "p1",
            "mission_id": null,
            "handle": null,
            "pinned": false
        }]);
        assert_eq!(
            render_default(View::SessionList, &sessions),
            [
                "ID          STATUS   KIND  TITLE    RUNTIME  PROJECT  TAB / MISSION",
                "session-id  running  chat  Fix CLI  codex    proj-1   tab-1",
            ]
        );
    }

    #[test]
    fn mission_feed_text_names_single_multiple_and_broadcast_recipients() {
        for (targets, label) in [
            (json!("coder"), "coder"),
            (json!(["coder", "reviewer"]), "coder, reviewer"),
            (json!(null), "all"),
            (json!([]), "all"),
        ] {
            let feed = json!({
                "events": [{"event": {"id": "1", "ts": "2026-09-18T10:20:30Z", "kind": "message", "from": "human", "to": targets, "payload": {"text": "check"}}}],
                "next_offset": 42
            });
            let line = format!("10:20:30  human -> {label}  message  check");
            assert_eq!(
                render_default(View::MissionFeed, &feed),
                [line.clone(), "next_offset  42".into()]
            );
            let mut output = Vec::new();
            write_feed_events(&feed, false, false, false, &mut output).unwrap();
            assert_eq!(String::from_utf8(output).unwrap(), format!("{line}\n"));
        }
    }

    #[test]
    fn mission_attachment_summaries_keep_paths_in_json_only() {
        let file = json!({"kind":"file", "name":"report.log", "path":"/private/report.log"});
        let feed = json!({"events":[
            {"kind":"message","id":"1","payload":{"text":"","attachments":[file]}},
            {"kind":"message","id":"2","payload":{"text":"Screens","attachments":[file,file]}}
        ]});
        let lines = feed_event_lines(&feed, false);
        assert!(lines[0].ends_with("message  [1 attachment]"));
        assert!(lines[1].ends_with("message  Screens [2 attachments]"));
        assert!(!lines.join("").contains("report.log"));
        let mut output = Vec::new();
        write_feed_events(&feed, false, true, false, &mut output).unwrap();
        let line = output.split(|b| *b == b'\n').next().unwrap();
        let parsed: Value = serde_json::from_slice(line).unwrap();
        assert_eq!(parsed["payload"]["attachments"][0], file);
    }

    #[test]
    fn follow_json_lines_carry_their_own_resume_offset() {
        let feed = json!({
            "events": [
                {"next_offset": 20, "event": {"id": "2", "ts": "2026-09-18T10:20:31Z", "kind": "signal", "from": "coder", "type": "ask", "payload": {}}},
                {"next_offset": 10, "event": {"id": "1", "ts": "2026-09-18T10:20:30Z", "kind": "message", "from": "human", "payload": {"text": "go"}}}
            ],
            "next_offset": 20
        });
        let mut writer = FlushTrackingWriter::default();
        write_feed_events(&feed, false, true, false, &mut writer).unwrap();
        assert_eq!(writer.flushes, 2);
        let lines = String::from_utf8(writer.bytes).unwrap();
        let parsed = lines
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0]["id"], "1");
        assert_eq!(parsed[0]["next_offset"], 10);
        assert_eq!(parsed[1]["id"], "2");
        assert_eq!(parsed[1]["next_offset"], 20);
    }

    #[test]
    fn every_table_collapses_whitespace_truncates_and_prints_null_as_dash() {
        let long = "x".repeat(60);
        let rendered = table(
            &["A", "B", "C"],
            vec![vec!["one\ntwo".into(), long, "-".into()]],
        );
        assert_eq!(rendered[1].lines().count(), 1);
        assert!(rendered[1].contains("one two"));
        assert!(rendered[1].contains('…'));
        assert!(rendered[1].ends_with('-'));
    }

    #[test]
    fn session_archive_confirmation_lists_archived_linked_missions_when_present() {
        assert_eq!(
            render_default(View::SessionArchive, &json!({"session_id": "01S"})),
            vec!["Archived session 01S"]
        );
        assert_eq!(
            render_default(
                View::SessionArchive,
                &json!({"session_id": "01S", "archived_mission_ids": []})
            ),
            vec!["Archived session 01S"]
        );
        assert_eq!(
            render_default(
                View::SessionArchive,
                &json!({"session_id": "01S", "archived_mission_ids": ["01M1"]})
            ),
            vec!["Archived session 01S and 1 linked mission (01M1)"]
        );
        assert_eq!(
            render_default(
                View::SessionArchive,
                &json!({"session_id": "01S", "archived_mission_ids": ["01M1", "01M2"]})
            ),
            vec!["Archived session 01S and 2 linked missions (01M1, 01M2)"]
        );
        assert_eq!(
            render_default(
                View::Confirmation("Deleted project"),
                &json!({
                    "id": "project-fixture",
                    "archived_mission_ids": ["mission-fixture"],
                    "archived_session_ids": ["session-fixture"]
                })
            ),
            vec!["Deleted project project-fixture"]
        );
    }

    #[test]
    fn filtered_session_list_and_capture_views_match_spec() {
        let rows = json!([
            {
                "session_id": "01CHAT",
                "status": "running",
                "kind": "chat",
                "title": "Fix parser",
                "runtime": "codex",
                "project_id": "proj-1",
                "tab_id": "tab-1",
                "pane_id": "p1",
                "mission_id": null,
                "handle": null
            },
            {
                "session_id": "01MEM",
                "status": "running",
                "kind": "member",
                "title": null,
                "runtime": "claude-code",
                "project_id": "proj-1",
                "tab_id": null,
                "pane_id": null,
                "mission_id": "m-1",
                "handle": "reviewer"
            },
            {
                "session_id": "01SHELL",
                "status": "running",
                "kind": "shell",
                "title": "zsh",
                "runtime": "shell",
                "project_id": null,
                "tab_id": null,
                "pane_id": null,
                "mission_id": "m-1",
                "handle": null
            }
        ]);
        let table_lines = render_default(View::SessionList, &rows);
        assert_eq!(
            table_lines,
            vec![
                "ID       STATUS   KIND    TITLE       RUNTIME      PROJECT  TAB / MISSION",
                "01CHAT   running  chat    Fix parser  codex        proj-1   tab-1",
                "01MEM    running  member  reviewer    claude-code  proj-1   m-1",
                "01SHELL  running  shell   zsh         shell        -        m-1",
            ]
        );
        let list_response = ToolResponse {
            raw_json: rows.to_string(),
            value: rows,
        };
        assert_eq!(
            machine_lines(&list_response, false, true, View::SessionList).unwrap(),
            vec!["01CHAT", "01MEM", "01SHELL"]
        );
        assert!(render_default(View::SessionList, &json!([])).is_empty());

        // Plain capture writes raw bytes directly with no added newline.
        let cap_val = json!({
            "session_id": "01CHAT",
            "screen": "primary",
            "cols": 80,
            "rows": 24,
            "history_rows": 0,
            "format": "plain",
            "content": "line 1\nline 2"
        });
        let cap_resp = ToolResponse {
            raw_json: cap_val.to_string(),
            value: cap_val,
        };
        let mut plain_out = FlushTrackingWriter::default();
        write_output(
            &mut plain_out,
            &cap_resp,
            false,
            false,
            View::SessionCapture,
        )
        .unwrap();
        assert_eq!(plain_out.bytes, b"line 1\nline 2");
        assert_eq!(plain_out.flushes, 1);

        // Empty screen writes zero bytes.
        let empty_val = json!({
            "session_id": "01CHAT",
            "screen": "primary",
            "cols": 80,
            "rows": 24,
            "history_rows": 0,
            "format": "plain",
            "content": ""
        });
        let empty_resp = ToolResponse {
            raw_json: empty_val.to_string(),
            value: empty_val,
        };
        let mut empty_out = FlushTrackingWriter::default();
        write_output(
            &mut empty_out,
            &empty_resp,
            false,
            false,
            View::SessionCapture,
        )
        .unwrap();
        assert!(empty_out.bytes.is_empty());

        // --json writes one JSON line.
        let mut json_out = FlushTrackingWriter::default();
        write_output(&mut json_out, &cap_resp, true, false, View::SessionCapture).unwrap();
        let parsed: Value = serde_json::from_slice(&json_out.bytes).unwrap();
        assert_eq!(parsed["content"], "line 1\nline 2");
        assert_eq!(parsed["screen"], "primary");

        // Failing writer and failing flush both propagate io::Error without leaking content.
        struct FailingWriter {
            fail_on_write: bool,
            fail_on_flush: bool,
        }
        impl std::io::Write for FailingWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.fail_on_write {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "disk full",
                    ))
                } else {
                    Ok(buf.len())
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                if self.fail_on_flush {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "broken pipe",
                    ))
                } else {
                    Ok(())
                }
            }
        }

        for (json_mode, view) in [
            (false, View::SessionCapture),
            (true, View::SessionCapture),
            (false, View::SessionList),
        ] {
            let payload = if matches!(view, View::SessionCapture) {
                &cap_resp
            } else {
                &list_response
            };
            let mut fail_write = FailingWriter {
                fail_on_write: true,
                fail_on_flush: false,
            };
            let write_err =
                write_output(&mut fail_write, payload, json_mode, false, view).unwrap_err();
            assert_eq!(write_err.kind(), std::io::ErrorKind::WriteZero);
            assert!(!write_err.to_string().contains("line 1"));

            let mut fail_flush = FailingWriter {
                fail_on_write: false,
                fail_on_flush: true,
            };
            let flush_err =
                write_output(&mut fail_flush, payload, json_mode, false, view).unwrap_err();
            assert_eq!(flush_err.kind(), std::io::ErrorKind::BrokenPipe);
            assert!(!flush_err.to_string().contains("line 1"));
        }
    }
}

#[cfg(test)]
mod role_change_tests {
    use super::*;
    #[test]
    fn quiet_role_change_prints_the_handle_without_changing_session_ids() {
        let value = serde_json::json!({"mission_id":"mission", "session_id":"session", "handle":"worker-2"});
        let response = ToolResponse {
            raw_json: value.to_string(),
            value,
        };
        assert_eq!(
            machine_lines(&response, false, true, View::RoleChange("Added role")).unwrap(),
            vec!["worker-2"]
        );
        assert_eq!(
            render_default(View::RoleChange("Added role"), &response.value),
            vec!["Added role worker-2"]
        );
        assert_eq!(
            machine_lines(&response, false, true, View::SessionShow).unwrap(),
            vec!["session"]
        );
    }

    #[test]
    fn worktree_views_print_path_table_and_removal() {
        let created = serde_json::json!({
            "path": "/repo/.worktrees/feat-x",
            "branch": "feat/x",
            "main_checkout": "/repo",
            "created": true,
        });
        assert_eq!(
            render_default(View::WorktreeCreate, &created),
            vec!["/repo/.worktrees/feat-x"]
        );
        assert_eq!(
            machine_lines(
                &ToolResponse {
                    raw_json: created.to_string(),
                    value: created.clone()
                },
                false,
                true,
                View::WorktreeCreate
            )
            .unwrap(),
            vec!["/repo/.worktrees/feat-x"]
        );

        let listed = serde_json::json!({
            "main_checkout": "/repo",
            "worktrees": [
                {
                    "path": "/repo",
                    "branch": "main",
                    "commit": "abc1234",
                    "kind": "main",
                    "locked": false,
                    "prunable": false,
                    "managed": false
                },
                {
                    "path": "/repo/.worktrees/feat-x",
                    "branch": "feat/x",
                    "commit": "abc1234",
                    "kind": "linked",
                    "locked": false,
                    "prunable": false,
                    "managed": true
                },
                {
                    "path": "/outside/wt",
                    "branch": null,
                    "commit": "abc1234",
                    "kind": "linked",
                    "locked": true,
                    "prunable": true,
                    "managed": false
                }
            ]
        });
        assert_eq!(
            render_default(View::WorktreeList, &listed),
            vec![
                "BRANCH      KIND    RUNNER   STATE             PATH",
                "main        main    -        ok                /repo",
                "feat/x      linked  managed  ok                /repo/.worktrees/feat-x",
                "(detached)  linked  -        locked, prunable  /outside/wt",
            ]
        );

        let removed = serde_json::json!({
            "path": "/repo/.worktrees/feat-x",
            "branch": "feat/x"
        });
        assert_eq!(
            render_default(View::WorktreeRemove, &removed),
            vec!["Removed worktree /repo/.worktrees/feat-x"]
        );
    }

    #[test]
    fn project_list_and_show_render_em_dash_when_cwd_is_unset() {
        let projects = serde_json::json!([
            {"id": "p1", "name": "Runner", "cwd": "/repo/runner"},
            {"id": "p2", "name": "Research", "cwd": null},
        ]);
        assert_eq!(
            render_default(View::ProjectList, &projects),
            vec![
                "NAME      ID  PATH",
                "Runner    p1  /repo/runner",
                "Research  p2  —",
            ]
        );
        let unbound = serde_json::json!({
            "id": "p2",
            "name": "Research",
            "cwd": null,
            "position": 1,
            "created_at": "2026-12-04T00:00:00Z",
        });
        let shown = render_default(View::Project, &unbound);
        assert!(shown.iter().any(|line| line == "PATH  —"), "{shown:?}");
    }

    #[test]
    fn session_write_view_renders_human_json_and_quiet_formats() {
        let single = serde_json::json!({
            "session_id": "01S1",
            "outcome": "written",
            "bytes_written": 1
        });
        assert_eq!(
            render_default(View::SessionWrite, &single),
            vec!["Wrote 1 byte to 01S1"]
        );

        let multi = serde_json::json!({
            "session_id": "01S2",
            "outcome": "written",
            "bytes_written": 12
        });
        let resp = ToolResponse {
            raw_json: multi.to_string(),
            value: multi,
        };
        assert_eq!(
            render_default(View::SessionWrite, &resp.value),
            vec!["Wrote 12 bytes to 01S2"]
        );
        assert_eq!(
            machine_lines(&resp, false, true, View::SessionWrite).unwrap(),
            vec!["01S2"]
        );
        let json_lines = machine_lines(&resp, true, false, View::SessionWrite).unwrap();
        assert_eq!(json_lines.len(), 1);
        let parsed: serde_json::Value = serde_json::from_str(&json_lines[0]).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "session_id": "01S2",
                "outcome": "written",
                "bytes_written": 12
            })
        );
    }
    #[test]
    fn mission_show_and_wait_only_print_nonblank_goals() {
        for goal in [None, Some(" \n "), Some("one\ntwo")] {
            let lines = render_mission_show(&serde_json::json!({"mission":{"goal_override":goal}}));
            assert_eq!(
                lines.join("\n").contains("\nGOAL\none\ntwo"),
                goal == Some("one\ntwo")
            );
            assert_eq!(
                lines.iter().any(|line| line == "GOAL"),
                goal == Some("one\ntwo")
            );
        }
    }

    #[test]
    fn node_list_and_show_render_human_json_and_quiet_formats() {
        let nodes = serde_json::json!([
            {
                "id": "1111 2222 3333 4444 5555",
                "name": "MacBook",
                "current": true,
                "online": true,
                "turned_off": false,
                "platform": "macos",
                "arch": "arm64",
                "runner_version": "0.22.2",
                "active_route": null,
                "active_rtt_ms": null,
                "available_routes": []
            },
            {
                "id": "a1b2 c3d4 e5f6 7890 abcd",
                "name": "Mac Studio",
                "current": false,
                "online": true,
                "turned_off": false,
                "platform": "macos",
                "arch": "arm64",
                "runner_version": "0.22.2",
                "active_route": "lan",
                "active_rtt_ms": 2,
                "available_routes": ["lan", "tailscale", "relay"]
            },
            {
                "id": "dead beef 0000 1111 2222",
                "name": "Linux Box",
                "current": false,
                "online": false,
                "turned_off": true,
                "platform": "linux",
                "arch": "x86_64",
                "runner_version": "0.22.2",
                "active_route": null,
                "active_rtt_ms": null,
                "available_routes": ["tailscale"]
            }
        ]);
        let list_lines = render_default(View::NodeList, &nodes);
        assert!(list_lines[0].contains("NAME") && list_lines[0].contains("ROUTE"));
        assert!(list_lines[1].contains("MacBook (current)"));
        assert!(list_lines[1].contains("local"));
        assert!(list_lines[2].contains("Mac Studio"));
        assert!(list_lines[2].contains("LAN · 2 ms"));
        assert!(list_lines[3].contains("off"));

        let list_resp = ToolResponse {
            raw_json: nodes.to_string(),
            value: nodes,
        };
        assert_eq!(
            machine_lines(&list_resp, false, true, View::NodeList).unwrap(),
            vec![
                "1111 2222 3333 4444 5555",
                "a1b2 c3d4 e5f6 7890 abcd",
                "dead beef 0000 1111 2222",
            ]
        );

        let show = serde_json::json!({
            "node": {
                "id": "a1b2 c3d4 e5f6 7890 abcd",
                "name": "Mac Studio",
                "current": false,
                "online": true,
                "turned_off": false,
                "platform": "macos",
                "arch": "arm64",
                "runner_version": "0.22.2",
                "active_route": "tailscale",
                "active_rtt_ms": 18,
                "available_routes": ["tailscale"]
            },
            "projects": [{"id": "p1", "name": "Runner", "path": "/Users/me/runner"}],
            "crews": [{"id": "c1", "name": "Duo", "slots": [{"handle": "coder", "role": "r1", "lead": true}]}],
            "roles": [{"id": "r1", "handle": "coder", "name": "Coder", "runtime": "codex", "model": "gpt-5", "effort": "high", "speed": null}],
            "runtimes": [{"name": "codex", "label": "Codex", "available": true, "default_model": "gpt-5", "default_effort": "high", "models": [], "efforts": [], "speeds": ["standard", "fast"]}],
            "recent_folders": []
        });
        let show_lines = render_default(View::NodeShow, &show).join("\n");
        assert!(show_lines.contains("NAME      Mac Studio"), "{show_lines}");
        assert!(show_lines.contains("CURRENT   no"), "{show_lines}");
        assert!(
            show_lines.contains("ROUTE     Tailscale · 18 ms"),
            "{show_lines}"
        );
        assert!(show_lines.contains("PROJECTS"), "{show_lines}");
        assert!(show_lines.contains("CREWS"), "{show_lines}");
        assert!(show_lines.contains("Duo   c1  coder"), "{show_lines}");
        assert!(!show_lines.contains("coder (codex)"), "{show_lines}");
        assert!(show_lines.contains("ROLES"), "{show_lines}");
        assert!(show_lines.contains("RUNTIMES"), "{show_lines}");

        let show_resp = ToolResponse {
            raw_json: show.to_string(),
            value: show,
        };
        assert_eq!(
            machine_lines(&show_resp, false, true, View::NodeShow).unwrap(),
            vec!["a1b2 c3d4 e5f6 7890 abcd"]
        );
    }

    #[test]
    fn node_list_preserves_current_suffix_for_long_hostnames() {
        let long_name = "a-very-long-mac-studio-workstation-hostname-in-engineering-lab";
        assert!(long_name.chars().count() > MAX_TABLE_CELL_WIDTH);
        let nodes = serde_json::json!([
            {
                "id": "1111 2222 3333 4444 5555",
                "name": long_name,
                "current": true,
                "online": true,
                "turned_off": false,
                "platform": "macos",
                "arch": "arm64",
                "runner_version": "0.22.2",
                "active_route": null,
                "active_rtt_ms": null,
                "available_routes": []
            }
        ]);
        let lines = render_default(View::NodeList, &nodes);
        let name_col = lines[1].split("  ").next().unwrap();
        assert!(
            name_col.ends_with("… (current)"),
            "expected truncated hostname keeping current suffix, got {name_col:?}"
        );
        assert_eq!(name_col.chars().count(), MAX_TABLE_CELL_WIDTH);
    }

    #[test]
    fn remote_feed_omits_next_offset_supports_count_only_attachments_and_quiet_event_ids() {
        let feed = serde_json::json!({
            "node": "a1b2 c3d4 e5f6 7890 abcd",
            "mission_id": "01M1",
            "events": [
                {"event": {"id": "01E2", "ts": "2026-09-18T10:20:31Z", "kind": "message", "from": "qa", "to": "coder", "payload": {"text": "Screens", "attachment_count": 2}}},
                {"event": {"id": "01E1", "ts": "2026-09-18T10:20:30Z", "kind": "message", "from": "coder", "to": null, "payload": {"text": "", "attachment_count": 1}}}
            ]
        });
        let lines = render_default(View::MissionFeed, &feed);
        assert_eq!(
            lines,
            [
                "10:20:30  coder -> all  message  [1 attachment]",
                "10:20:31  qa -> coder  message  Screens [2 attachments]",
            ]
        );
        let resp = ToolResponse {
            raw_json: feed.to_string(),
            value: feed,
        };
        assert_eq!(
            machine_lines(&resp, false, true, View::MissionFeed).unwrap(),
            vec!["01E1", "01E2"]
        );

        let empty = serde_json::json!({"node": "a1b2", "mission_id": "01M1", "events": []});
        assert!(render_default(View::MissionFeed, &empty).is_empty());
        let empty_resp = ToolResponse {
            raw_json: empty.to_string(),
            value: empty,
        };
        assert!(machine_lines(&empty_resp, false, true, View::MissionFeed)
            .unwrap()
            .is_empty());

        // Local one-shot MissionFeed keeps returning `mission_id` for `-q` on both populated and empty feeds.
        for local_feed in [
            serde_json::json!({
                "mission_id": "01M_LOCAL",
                "events": [{"next_offset": 10, "event": {"id": "01E1", "ts": "2026-09-18T10:20:30Z", "kind": "message", "from": "coder", "to": null, "payload": {"text": "hi"}}}],
                "next_offset": 10,
                "skipped": []
            }),
            serde_json::json!({
                "mission_id": "01M_LOCAL",
                "events": [],
                "next_offset": null,
                "skipped": []
            }),
        ] {
            let local_resp = ToolResponse {
                raw_json: local_feed.to_string(),
                value: local_feed,
            };
            assert_eq!(
                machine_lines(&local_resp, false, true, View::MissionFeed).unwrap(),
                vec!["01M_LOCAL"]
            );
            assert_eq!(
                machine_lines(&local_resp, false, true, View::AllMissionFeed).unwrap(),
                vec!["01M_LOCAL"]
            );
        }
    }

    #[test]
    fn remote_feed_renders_actionable_ask_ids_choices_and_untruncated_conditions_without_changing_local_text(
    ) {
        let long_choice =
            "Approve the release candidate after verifying the macOS and Windows bundles";
        let long_note =
            "Use the development profile only and hold merge until QA finishes all checks";
        let long_sender_mac = "desktop-release-reviewer-mac";
        let long_sender_win = "desktop-release-reviewer-win";
        let events = serde_json::json!([
            {
                "event": {
                    "id": "01Q2",
                    "ts": "2026-09-18T10:20:31Z",
                    "kind": "signal",
                    "from": long_sender_mac,
                    "to": null,
                    "type": "ask",
                    "payload": {
                        "prompt": "Ship?",
                        "choices": ["yes", "no"],
                        "replaces": "01Q1",
                        "reason": "Updated candidate"
                    }
                }
            },
            {
                "event": {
                    "id": "01M9",
                    "ts": "2026-09-18T10:20:32Z",
                    "kind": "message",
                    "from": long_sender_win,
                    "to": null,
                    "payload": {
                        "text": "Windows check green"
                    }
                }
            },
            {
                "event": {
                    "id": "01R1",
                    "ts": "2026-09-18T10:20:33Z",
                    "kind": "signal",
                    "from": "human",
                    "to": null,
                    "type": "respond",
                    "payload": {
                        "question_id": "01Q2",
                        "choice": long_choice,
                        "note": long_note
                    }
                }
            }
        ]);

        let remote_feed = serde_json::json!({
            "node": "a1b2 c3d4 e5f6 7890 abcd",
            "mission_id": "01M1",
            "events": events,
        });
        for view in [View::MissionFeed, View::AllMissionFeed] {
            let lines = render_default(view, &remote_feed);
            assert_eq!(
                lines,
                [
                    "10:20:31  desktop-release-reviewer-mac -> all  ask  question 01Q2: Ship? [yes, no] (replaces 01Q1 — Updated candidate)",
                    "10:20:32  desktop-release-reviewer-win -> all  message  Windows check green",
                    &format!("10:20:33  human -> all  respond  question 01Q2: {long_choice} — {long_note}"),
                ],
                "view={view:?}"
            );
        }

        // Local feed preserves existing plain and `--all` formatting verbatim (including 20-char sender width).
        let local_feed = serde_json::json!({
            "mission_id": "01M1",
            "events": events,
            "next_offset": 42,
            "skipped": []
        });
        let local_plain = render_default(View::MissionFeed, &local_feed);
        assert_eq!(
            local_plain[0],
            "10:20:31  desktop-release-rev… -> all  ask  Ship? (replaces 01Q1 — Updated candidate)"
        );
        assert_eq!(
            local_plain[1],
            "10:20:32  desktop-release-rev… -> all  message  Windows check green"
        );
        assert!(local_plain[2].ends_with('…'), "{}", local_plain[2]);
        assert_eq!(local_plain[3], "next_offset  42");
        let local_all = render_default(View::AllMissionFeed, &local_feed);
        assert!(
            local_all[0].contains("\"replaces\":\"01Q1\""),
            "{}",
            local_all[0]
        );
    }

    #[test]
    fn question_confirmations_prefer_event_id_locally_and_question_id_remotely() {
        assert_eq!(
            render_default(
                View::Confirmation("Answered question"),
                &serde_json::json!({"id": "01EV_LOCAL", "payload": {"question_id": "01Q1"}}),
            ),
            ["Answered question 01EV_LOCAL"]
        );
        let remote = serde_json::json!({
            "node": "a1b2",
            "mission_id": "01M1",
            "question_id": "01Q1",
            "choice": "yes",
            "note": "Only dev"
        });
        assert_eq!(
            render_default(View::Confirmation("Answered question"), &remote),
            ["Answered question 01Q1"]
        );
        assert_eq!(ids(&remote), ["01Q1"]);
    }
}
