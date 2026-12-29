use std::collections::HashMap;

use runner_core::companion::{ActionRequest, Catalog, ClientMessage};
use runner_core::remote::{Computer, HostInfo, RemoteStatus, RemoteTrust, RouteKind};
use serde::Serialize;

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeSummary {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) current: bool,
    pub(super) online: bool,
    pub(super) turned_off: bool,
    pub(super) platform: Option<String>,
    pub(super) arch: Option<String>,
    pub(super) runner_version: Option<String>,
    pub(super) active_route: Option<RouteKind>,
    pub(super) active_rtt_ms: Option<u32>,
    pub(super) available_routes: Vec<RouteKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeCatalogProject {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeCatalogSlot {
    pub(super) handle: String,
    pub(super) role: String,
    pub(super) lead: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeCatalogCrew {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) slots: Vec<NodeCatalogSlot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeCatalogRole {
    pub(super) id: String,
    pub(super) handle: String,
    pub(super) name: String,
    pub(super) runtime: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) speed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeCatalogOption {
    pub(super) value: String,
    pub(super) label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) supported_efforts: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeCatalogRuntime {
    pub(super) name: String,
    pub(super) label: String,
    pub(super) available: bool,
    pub(super) default_model: Option<String>,
    pub(super) default_effort: Option<String>,
    pub(super) models: Vec<NodeCatalogOption>,
    pub(super) efforts: Vec<NodeCatalogOption>,
    pub(super) speeds: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct NodeShowOutput {
    pub(super) node: NodeSummary,
    pub(super) projects: Vec<NodeCatalogProject>,
    pub(super) crews: Vec<NodeCatalogCrew>,
    pub(super) roles: Vec<NodeCatalogRole>,
    pub(super) runtimes: Vec<NodeCatalogRuntime>,
    pub(super) recent_folders: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NodeInventory {
    pub(super) current: NodeSummary,
    pub(super) paired: Vec<NodeSummary>,
    pub(super) unpaired: Vec<NodeSummary>,
    pub(super) peers_error: Option<String>,
}

impl NodeInventory {
    pub(super) fn accessible(&self) -> Vec<NodeSummary> {
        let mut nodes = Vec::with_capacity(1 + self.paired.len());
        nodes.push(self.current.clone());
        nodes.extend(self.paired.iter().cloned());
        nodes
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResolvedNode {
    Local(NodeSummary),
    Remote(NodeSummary),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResolvedTarget {
    Local,
    Remote(NodeSummary),
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn non_empty_str(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn normalize_hex(raw: &str) -> Option<String> {
    let normalized: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if normalized.is_empty() || !normalized.bytes().all(|b| b.is_ascii_hexdigit()) {
        None
    } else {
        Some(normalized)
    }
}

fn remote_summary(computer: &Computer) -> NodeSummary {
    let id = non_empty(&computer.fingerprint)
        .or_else(|| non_empty(&computer.id))
        .unwrap_or_default();
    let name = non_empty(&computer.name).unwrap_or_else(|| id.clone());
    let turned_off = computer.is_turned_off();
    let online = computer.online && !turned_off;
    NodeSummary {
        id,
        name,
        current: false,
        online,
        turned_off,
        platform: non_empty(&computer.info.platform),
        arch: non_empty(&computer.info.arch),
        runner_version: non_empty(&computer.info.runner_version),
        active_route: (!turned_off).then_some(computer.active_route).flatten(),
        active_rtt_ms: (!turned_off).then_some(computer.active_rtt_ms).flatten(),
        available_routes: computer.available_routes.clone(),
    }
}

fn sort_remote_nodes(nodes: &mut [NodeSummary]) {
    nodes.sort_by(|left, right| {
        let bucket = |node: &NodeSummary| -> u8 {
            if node.turned_off {
                2
            } else if node.online {
                0
            } else {
                1
            }
        };
        bucket(left)
            .cmp(&bucket(right))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.id.cmp(&right.id))
    });
}

pub(super) fn build_node_inventory(
    status: &RemoteStatus,
    trust: &RemoteTrust,
    computers: &[Computer],
    host_info: &HostInfo,
) -> NodeInventory {
    let self_computer = computers.iter().find(|c| c.is_self);
    let id = trust
        .fingerprint
        .as_deref()
        .and_then(non_empty_str)
        .or_else(|| status.fingerprint.as_deref().and_then(non_empty_str))
        .or_else(|| self_computer.and_then(|c| non_empty_str(&c.fingerprint)))
        .or_else(|| self_computer.and_then(|c| non_empty_str(&c.id)))
        .unwrap_or("local")
        .to_owned();
    let name = status
        .host_name
        .as_deref()
        .and_then(non_empty_str)
        .or_else(|| self_computer.and_then(|c| non_empty_str(&c.name)))
        .or_else(|| non_empty_str(&host_info.hostname).filter(|h| *h != "unknown"))
        .unwrap_or("This computer")
        .to_owned();
    let platform = self_computer
        .and_then(|c| non_empty(&c.info.platform))
        .or_else(|| non_empty(&host_info.platform));
    let arch = self_computer
        .and_then(|c| non_empty(&c.info.arch))
        .or_else(|| non_empty(&host_info.arch));
    let runner_version = self_computer
        .and_then(|c| non_empty(&c.info.runner_version))
        .or_else(|| non_empty(&host_info.runner_version));

    let current = NodeSummary {
        id,
        name,
        current: true,
        online: true,
        turned_off: false,
        platform,
        arch,
        runner_version,
        active_route: None,
        active_rtt_ms: None,
        available_routes: Vec::new(),
    };

    let mut paired = Vec::new();
    let mut unpaired = Vec::new();
    for computer in computers.iter().filter(|c| !c.is_self) {
        let summary = remote_summary(computer);
        if computer.paired {
            paired.push(summary);
        } else {
            unpaired.push(summary);
        }
    }
    sort_remote_nodes(&mut paired);
    sort_remote_nodes(&mut unpaired);

    NodeInventory {
        current,
        paired,
        unpaired,
        peers_error: None,
    }
}

fn format_node_candidates(nodes: &[&NodeSummary]) -> String {
    nodes
        .iter()
        .map(|node| format!("{} ({})", node.name, node.id))
        .collect::<Vec<_>>()
        .join(", ")
}

fn match_nodes<'a>(
    nodes: &'a [NodeSummary],
    trimmed: &str,
    query_hex: Option<&str>,
) -> Result<Option<&'a NodeSummary>, CliError> {
    if let Some(hex) = query_hex.filter(|hex| hex.len() == 20) {
        let exact_fp: Vec<&NodeSummary> = nodes
            .iter()
            .filter(|node| normalize_hex(&node.id).as_deref() == Some(hex))
            .collect();
        match exact_fp.as_slice() {
            [node] => return Ok(Some(*node)),
            [] => {}
            many => {
                return Err(CliError::usage(format!(
                    "ambiguous node fingerprint {trimmed:?}: {}",
                    format_node_candidates(many)
                )));
            }
        }
    }

    let exact_name: Vec<&NodeSummary> = nodes.iter().filter(|node| node.name == trimmed).collect();
    match exact_name.as_slice() {
        [node] => return Ok(Some(*node)),
        [] => {}
        many => {
            return Err(CliError::usage(format!(
                "ambiguous node name {trimmed:?}: {}",
                format_node_candidates(many)
            )));
        }
    }

    if let Some(hex) = query_hex {
        let prefix_matches: Vec<&NodeSummary> = nodes
            .iter()
            .filter(|node| {
                normalize_hex(&node.id).is_some_and(|candidate| candidate.starts_with(hex))
            })
            .collect();
        match prefix_matches.as_slice() {
            [node] => return Ok(Some(*node)),
            [] => {}
            many => {
                return Err(CliError::usage(format!(
                    "ambiguous node fingerprint prefix {trimmed:?}: {}",
                    format_node_candidates(many)
                )));
            }
        }
    }

    Ok(None)
}

pub(super) fn match_node_inventory(
    inventory: &NodeInventory,
    raw: &str,
) -> Result<ResolvedNode, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("node reference must not be empty"));
    }
    if trimmed.eq_ignore_ascii_case("local") {
        return Ok(ResolvedNode::Local(inventory.current.clone()));
    }

    let query_hex = normalize_hex(trimmed);
    if let Some(peers_error) = &inventory.peers_error {
        if let Some(hex) = query_hex.as_deref().filter(|hex| hex.len() == 20) {
            if normalize_hex(&inventory.current.id).as_deref() == Some(hex) {
                return Ok(ResolvedNode::Local(inventory.current.clone()));
            }
        }
        return Err(CliError {
            code: 1,
            message: format!("could not load remote nodes to resolve {trimmed:?}: {peers_error}"),
        });
    }

    let accessible = inventory.accessible();
    if let Some(matched) = match_nodes(&accessible, trimmed, query_hex.as_deref())? {
        return Ok(if matched.current {
            ResolvedNode::Local(matched.clone())
        } else {
            ResolvedNode::Remote(matched.clone())
        });
    }

    let unpaired_match = match_nodes(&inventory.unpaired, trimmed, query_hex.as_deref());
    match unpaired_match {
        Ok(Some(node)) => {
            return Err(CliError::usage(format!(
                "node {} ({}) is not paired; pair it first with `runner remote pair` or Settings → Remote access",
                node.name, node.id
            )));
        }
        Err(_) => {
            let matching_unpaired: Vec<&NodeSummary> = inventory
                .unpaired
                .iter()
                .filter(|node| {
                    node.name == trimmed
                        || query_hex.as_deref().is_some_and(|hex| {
                            normalize_hex(&node.id)
                                .is_some_and(|candidate| candidate.starts_with(hex))
                        })
                })
                .collect();
            return Err(CliError::usage(format!(
                "matching node(s) are not paired ({}); pair first with `runner remote pair` or Settings → Remote access",
                format_node_candidates(&matching_unpaired)
            )));
        }
        Ok(None) => {}
    }

    Err(CliError::usage(format!(
        "node not found: {trimmed}; run `runner node list` to see accessible nodes"
    )))
}

async fn load_node_inventory(client: &impl Caller) -> Result<NodeInventory, CliError> {
    let status = client.remote_status().await?;
    let trust = client.remote_trust().await?;
    let (computers, peers_error) = match client.remote_computers().await {
        Ok(computers) => (computers, None),
        Err(error) => (Vec::new(), Some(error.message)),
    };
    let host_info = HostInfo::current();
    let mut inventory = build_node_inventory(&status, &trust, &computers, &host_info);
    inventory.peers_error = peers_error;
    Ok(inventory)
}

fn check_remote_node_access(
    node: &NodeSummary,
    context: &BusContext,
    writing: bool,
) -> Result<(), CliError> {
    if matches!(context, BusContext::Mission(_)) {
        return Err(CliError::usage(
            "targeting remote nodes is not allowed inside a mission; ask the person or an external operator",
        ));
    }
    if node.turned_off {
        let outcome = if writing { ". No write was sent." } else { "" };
        return Err(CliError {
            code: 1,
            message: format!(
                "remote access to {} is turned off in Settings → Remote access{outcome}",
                node.name
            ),
        });
    }
    Ok(())
}

pub(super) async fn resolve_target_node(
    client: &impl Caller,
    raw: &str,
    context: &BusContext,
    writing: bool,
) -> Result<ResolvedTarget, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::usage("runner: --node must not be empty"));
    }
    if trimmed.eq_ignore_ascii_case("local") {
        return Ok(ResolvedTarget::Local);
    }
    let inventory = load_node_inventory(client).await?;
    match match_node_inventory(&inventory, trimmed)? {
        ResolvedNode::Local(_) => Ok(ResolvedTarget::Local),
        ResolvedNode::Remote(node) => {
            check_remote_node_access(&node, context, writing)?;
            Ok(ResolvedTarget::Remote(node))
        }
    }
}

fn catalog_to_show(node: NodeSummary, catalog: Catalog) -> NodeShowOutput {
    NodeShowOutput {
        node,
        projects: catalog
            .projects
            .into_iter()
            .map(|project| NodeCatalogProject {
                id: project.id,
                name: project.name,
                path: project.path,
            })
            .collect(),
        crews: catalog
            .crews
            .into_iter()
            .map(|crew| NodeCatalogCrew {
                id: crew.id,
                name: crew.name,
                slots: crew
                    .slots
                    .into_iter()
                    .map(|slot| NodeCatalogSlot {
                        handle: slot.handle,
                        role: slot.role,
                        lead: slot.lead,
                    })
                    .collect(),
            })
            .collect(),
        roles: catalog
            .roles
            .into_iter()
            .map(|role| NodeCatalogRole {
                id: role.id,
                handle: role.handle,
                name: role.name,
                runtime: role.runtime,
                model: role.model,
                effort: role.effort,
                speed: role.speed,
            })
            .collect(),
        runtimes: catalog
            .runtimes
            .into_iter()
            .map(|runtime| NodeCatalogRuntime {
                name: runtime.name,
                label: runtime.label,
                available: runtime.available,
                default_model: runtime.default_model,
                default_effort: runtime.default_effort,
                models: runtime
                    .models
                    .into_iter()
                    .map(|opt| NodeCatalogOption {
                        value: opt.value,
                        label: opt.label,
                        supported_efforts: opt.supported_efforts,
                    })
                    .collect(),
                efforts: runtime
                    .efforts
                    .into_iter()
                    .map(|opt| NodeCatalogOption {
                        value: opt.value,
                        label: opt.label,
                        supported_efforts: opt.supported_efforts,
                    })
                    .collect(),
                speeds: runtime.speeds,
            })
            .collect(),
        recent_folders: catalog.recent_folders,
    }
}

async fn local_node_show(
    client: &impl Caller,
    node: NodeSummary,
) -> Result<NodeShowOutput, CliError> {
    let projects = list(client, "project_list", json!({}))
        .await?
        .into_iter()
        .map(|row| NodeCatalogProject {
            id: field(&row, "id").unwrap_or_default().to_owned(),
            name: field(&row, "name").unwrap_or_default().to_owned(),
            path: field(&row, "cwd").and_then(non_empty),
        })
        .collect::<Vec<_>>();

    let role_rows = list(client, "role_list", json!({})).await?;
    let mut role_id_by_handle = HashMap::new();
    let roles = role_rows
        .into_iter()
        .map(|row| {
            let id = field(&row, "id").unwrap_or_default().to_owned();
            let handle = field(&row, "handle").unwrap_or_default().to_owned();
            if !handle.is_empty() && !id.is_empty() {
                role_id_by_handle.insert(handle.clone(), id.clone());
            }
            NodeCatalogRole {
                id,
                handle,
                name: field(&row, "display_name")
                    .or_else(|| field(&row, "name"))
                    .unwrap_or_default()
                    .to_owned(),
                runtime: field(&row, "runtime").unwrap_or_default().to_owned(),
                model: field(&row, "model").map(str::to_owned),
                effort: field(&row, "effort").map(str::to_owned),
                speed: field(&row, "codex_speed")
                    .or_else(|| field(&row, "speed"))
                    .map(str::to_owned),
            }
        })
        .collect::<Vec<_>>();

    let crews = list(client, "crew_list", json!({}))
        .await?
        .into_iter()
        .map(|row| {
            let slots = row
                .get("members")
                .and_then(Value::as_array)
                .map(|members| {
                    members
                        .iter()
                        .map(|member| {
                            let handle =
                                field(member, "slot_handle").unwrap_or_default().to_owned();
                            let role_handle = field(member, "role_handle").unwrap_or_default();
                            let role = role_id_by_handle
                                .get(role_handle)
                                .cloned()
                                .unwrap_or_else(|| role_handle.to_owned());
                            let lead = member.get("lead").and_then(Value::as_bool).unwrap_or(false);
                            NodeCatalogSlot { handle, role, lead }
                        })
                        .collect()
                })
                .unwrap_or_default();
            NodeCatalogCrew {
                id: field(&row, "id").unwrap_or_default().to_owned(),
                name: field(&row, "name").unwrap_or_default().to_owned(),
                slots,
            }
        })
        .collect::<Vec<_>>();

    let runtimes = client
        .runtime_catalog()
        .await?
        .into_iter()
        .map(|entry| {
            let key = entry.name.key().to_owned();
            let speeds = if runner_daemon::runtimes::for_key(&key)
                .capabilities()
                .codex_speed
            {
                vec!["standard".to_owned(), "fast".to_owned()]
            } else {
                Vec::new()
            };
            NodeCatalogRuntime {
                name: key,
                label: entry.display_name,
                available: entry.available,
                default_model: entry.default_model,
                default_effort: entry.default_effort,
                models: entry
                    .models
                    .into_iter()
                    .map(|opt| NodeCatalogOption {
                        value: opt.value,
                        label: opt.label,
                        supported_efforts: opt.supported_efforts,
                    })
                    .collect(),
                efforts: entry
                    .efforts
                    .into_iter()
                    .map(|opt| NodeCatalogOption {
                        value: opt.value,
                        label: opt.label,
                        supported_efforts: opt.supported_efforts,
                    })
                    .collect(),
                speeds,
            }
        })
        .collect::<Vec<_>>();

    Ok(NodeShowOutput {
        node,
        projects,
        crews,
        roles,
        runtimes,
        recent_folders: Vec::new(),
    })
}

pub(super) async fn fetch_remote_catalog(
    client: &impl Caller,
    node: &NodeSummary,
) -> Result<(Catalog, Vec<String>), CliError> {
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
    Ok((catalog, remote.features))
}

pub(super) async fn run_node(
    client: &impl Caller,
    command: Option<&NodeCommand>,
    context: &BusContext,
) -> Result<ToolResponse, CliError> {
    let mut stderr = std::io::stderr();
    run_node_with_stderr(client, command, context, &mut stderr).await
}

async fn run_node_with_stderr(
    client: &impl Caller,
    command: Option<&NodeCommand>,
    context: &BusContext,
    stderr: &mut impl std::io::Write,
) -> Result<ToolResponse, CliError> {
    match command.unwrap_or(&NodeCommand::List) {
        NodeCommand::List => {
            let inventory = load_node_inventory(client).await?;
            if let Some(error) = &inventory.peers_error {
                let _ = writeln!(
                    stderr,
                    "warning: could not load remote nodes (showing current computer only): {error}"
                );
            }
            let value = serde_json::to_value(inventory.accessible()).map_err(|error| CliError {
                code: 1,
                message: error.to_string(),
            })?;
            response(value)
        }
        NodeCommand::Show { target } => {
            let inventory = load_node_inventory(client).await?;
            let output = match match_node_inventory(&inventory, target)? {
                ResolvedNode::Local(current) => local_node_show(client, current).await?,
                ResolvedNode::Remote(remote) => {
                    check_remote_node_access(&remote, context, false)?;
                    let (catalog, _) = fetch_remote_catalog(client, &remote).await?;
                    catalog_to_show(remote, catalog)
                }
            };
            let value = serde_json::to_value(output).map_err(|error| CliError {
                code: 1,
                message: error.to_string(),
            })?;
            response(value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner_core::remote::{ComputerRoutePolicy, RemoteResult};
    use std::sync::Mutex;

    fn sample_host_info() -> HostInfo {
        HostInfo::normalized("MacBook-Pro", "macos", "aarch64", "macOS 15", "0.22.2")
    }

    fn sample_computer(fp: &str, name: &str, paired: bool, online: bool) -> Computer {
        Computer {
            id: fp.into(),
            fingerprint: fp.into(),
            name: name.into(),
            info: HostInfo::normalized(name, "macos", "aarch64", "macOS 15", "0.22.2"),
            online,
            paired,
            available_routes: vec![RouteKind::Lan, RouteKind::Tailscale],
            active_route: online.then_some(RouteKind::Lan),
            active_rtt_ms: online.then_some(2),
            ..Default::default()
        }
    }

    #[test]
    fn build_inventory_synthesizes_current_node_sorts_online_first_and_hides_unpaired() {
        let status = RemoteStatus::default();
        let trust = RemoteTrust {
            fingerprint: Some("1111 2222 3333 4444 5555".into()),
            ..Default::default()
        };
        let mut turned_off = sample_computer("aaaa 0000 0000 0000 0001", "Alpha", true, true);
        turned_off.route_override = Some(ComputerRoutePolicy {
            turned_off: true,
            ..Default::default()
        });
        let offline = sample_computer("bbbb 0000 0000 0000 0002", "Beta", true, false);
        let online_z = sample_computer("cccc 0000 0000 0000 0003", "Zeta", true, true);
        let online_a = sample_computer("dddd 0000 0000 0000 0004", "Arc", true, true);
        let unpaired = sample_computer("eeee 0000 0000 0000 0005", "Unpaired", false, true);

        let inv = build_node_inventory(
            &status,
            &trust,
            &[turned_off, offline, online_z, online_a, unpaired],
            &sample_host_info(),
        );
        let accessible = inv.accessible();
        assert_eq!(accessible.len(), 5);
        assert!(accessible[0].current);
        assert_eq!(accessible[0].name, "MacBook-Pro");
        assert_eq!(accessible[0].id, "1111 2222 3333 4444 5555");
        assert_eq!(accessible[0].platform.as_deref(), Some("macos"));
        assert_eq!(accessible[0].arch.as_deref(), Some("arm64"));
        assert!(accessible[0].online);

        let remote_names: Vec<&str> = accessible[1..].iter().map(|n| n.name.as_str()).collect();
        assert_eq!(remote_names, vec!["Arc", "Zeta", "Beta", "Alpha"]);
        assert!(accessible[4].turned_off);
        assert!(!accessible[4].online);
        assert_eq!(accessible[4].active_route, None);
        assert_eq!(inv.unpaired.len(), 1);
        assert_eq!(inv.unpaired[0].name, "Unpaired");
    }

    #[test]
    fn build_inventory_uses_local_id_when_host_identity_not_initialized() {
        let inv = build_node_inventory(
            &RemoteStatus::default(),
            &RemoteTrust::default(),
            &[],
            &sample_host_info(),
        );
        assert_eq!(inv.current.id, "local");
        assert_eq!(inv.current.name, "MacBook-Pro");
        assert!(inv.current.current);
        assert!(inv.current.online);
    }

    #[test]
    fn build_inventory_merges_is_self_entry_with_current_host_info() {
        let mut self_entry = sample_computer("9999 8888 7777 6666 5555", "My Mac", false, false);
        self_entry.is_self = true;
        self_entry.info = HostInfo::default();
        let inv = build_node_inventory(
            &RemoteStatus {
                host_name: Some("Studio Host".into()),
                ..Default::default()
            },
            &RemoteTrust::default(),
            &[self_entry],
            &sample_host_info(),
        );
        assert_eq!(inv.accessible().len(), 1);
        assert_eq!(inv.current.id, "9999 8888 7777 6666 5555");
        assert_eq!(inv.current.name, "Studio Host");
        assert!(inv.current.online);
        assert_eq!(inv.current.platform.as_deref(), Some("macos"));
        assert_eq!(inv.current.arch.as_deref(), Some("arm64"));
    }

    #[test]
    fn resolution_handles_local_exact_fp_exact_name_prefix_ambiguity_unpaired_and_turned_off() {
        let status = RemoteStatus {
            host_name: Some("Laptop".into()),
            ..Default::default()
        };
        let trust = RemoteTrust {
            fingerprint: Some("1000 0000 0000 0000 0001".into()),
            ..Default::default()
        };
        let studio_a = sample_computer("a1b2 c3d4 e5f6 7890 0001", "Studio", true, true);
        let studio_b = sample_computer("a1b2 c3d4 e5f6 7890 0002", "Studio", true, true);
        let linux = sample_computer("f00d cafe babe 1234 5678", "Linux Box", true, true);
        let mut off = sample_computer("dead beef 0000 1111 2222", "Off Box", true, false);
        off.route_override = Some(ComputerRoutePolicy {
            turned_off: true,
            ..Default::default()
        });
        let unpaired = sample_computer("cafe 1111 2222 3333 4444", "New Mac", false, true);

        let inv = build_node_inventory(
            &status,
            &trust,
            &[studio_a, studio_b, linux, off, unpaired],
            &sample_host_info(),
        );

        assert!(matches!(
            match_node_inventory(&inv, "LOCAL").unwrap(),
            ResolvedNode::Local(n) if n.name == "Laptop"
        ));
        assert!(matches!(
            match_node_inventory(&inv, "Laptop").unwrap(),
            ResolvedNode::Local(n) if n.id == "1000 0000 0000 0000 0001"
        ));
        assert!(matches!(
            match_node_inventory(&inv, "10000000").unwrap(),
            ResolvedNode::Local(_)
        ));
        assert!(matches!(
            match_node_inventory(&inv, "A1B2C3D4E5F678900002").unwrap(),
            ResolvedNode::Remote(n) if n.id == "a1b2 c3d4 e5f6 7890 0002"
        ));
        assert!(matches!(
            match_node_inventory(&inv, "Linux Box").unwrap(),
            ResolvedNode::Remote(n) if n.id == "f00d cafe babe 1234 5678"
        ));
        assert!(matches!(
            match_node_inventory(&inv, "f00d ca").unwrap(),
            ResolvedNode::Remote(n) if n.name == "Linux Box"
        ));

        let blank = match_node_inventory(&inv, "   ").unwrap_err();
        assert_eq!(blank.code, 2);

        let ambig_name = match_node_inventory(&inv, "Studio").unwrap_err();
        assert_eq!(ambig_name.code, 2);
        assert!(ambig_name.message.contains("a1b2 c3d4 e5f6 7890 0001"));
        assert!(ambig_name.message.contains("a1b2 c3d4 e5f6 7890 0002"));

        let ambig_prefix = match_node_inventory(&inv, "a1b2").unwrap_err();
        assert_eq!(ambig_prefix.code, 2);
        assert!(ambig_prefix.message.contains("a1b2 c3d4 e5f6 7890 0001"));
        assert!(ambig_prefix.message.contains("a1b2 c3d4 e5f6 7890 0002"));

        let unpaired_err = match_node_inventory(&inv, "New Mac").unwrap_err();
        assert_eq!(unpaired_err.code, 2);
        assert!(unpaired_err.message.contains("not paired"));

        let unpaired_prefix_err = match_node_inventory(&inv, "cafe11").unwrap_err();
        assert_eq!(unpaired_prefix_err.code, 2);
        assert!(unpaired_prefix_err.message.contains("not paired"));

        let missing = match_node_inventory(&inv, "ghost").unwrap_err();
        assert_eq!(missing.code, 2);
        assert!(missing.message.contains("runner node list"));

        let ResolvedNode::Remote(off_node) = match_node_inventory(&inv, "Off Box").unwrap() else {
            panic!("expected remote node");
        };
        let off_err = check_remote_node_access(&off_node, &BusContext::OffBus, false).unwrap_err();
        assert_eq!(off_err.code, 1);
        assert!(off_err.message.contains("turned off"));
    }

    struct FakeNodeCaller {
        status: RemoteStatus,
        trust: RemoteTrust,
        computers: Vec<Computer>,
        computers_error: Option<String>,
        remote_requests: Mutex<Vec<String>>,
        catalog_result: Option<Value>,
    }

    impl Caller for FakeNodeCaller {
        async fn call(&self, name: &str, _arguments: Value) -> Result<ToolResponse, CliError> {
            match name {
                "project_list" => response(json!([
                    {"id": "p-local", "name": "Runner", "cwd": "/tmp/runner"}
                ])),
                "role_list" => response(json!([
                    {"id": "r-local", "handle": "coder", "display_name": "Coder", "runtime": "codex", "model": "gpt-5", "effort": "high", "codex_speed": "fast"}
                ])),
                "crew_list" => response(json!([
                    {"id": "c-local", "name": "Duo", "members": [{"slot_handle": "coder", "role_handle": "coder", "runtime": "codex", "lead": true}]}
                ])),
                other => Err(CliError {
                    code: 1,
                    message: format!("unexpected call {other}"),
                }),
            }
        }
        async fn remote_status(&self) -> Result<RemoteStatus, CliError> {
            Ok(self.status.clone())
        }
        async fn remote_trust(&self) -> Result<RemoteTrust, CliError> {
            Ok(self.trust.clone())
        }
        async fn remote_computers(&self) -> Result<Vec<Computer>, CliError> {
            if let Some(message) = &self.computers_error {
                return Err(CliError {
                    code: 1,
                    message: message.clone(),
                });
            }
            Ok(self.computers.clone())
        }
        async fn remote_request(
            &self,
            computer: &str,
            _request: ClientMessage,
        ) -> Result<RemoteResult, RemoteRequestError> {
            self.remote_requests
                .lock()
                .unwrap()
                .push(computer.to_owned());
            Ok(RemoteResult {
                result: self.catalog_result.clone().unwrap_or(Value::Null),
                features: vec!["catalog".into()],
                supports_remote_session_launch: true,
                supports_remote_mission_extensions: true,
            })
        }
        async fn runtime_catalog(
            &self,
        ) -> Result<Vec<runner_core::protocol::RuntimeCatalogEntry>, CliError> {
            Ok(vec![])
        }
    }

    #[tokio::test]
    async fn disabled_remote_route_reports_unsent_only_for_mutations() {
        let mut off = sample_computer("dead beef 0000 1111 2222", "Studio", true, false);
        off.route_override = Some(ComputerRoutePolicy {
            turned_off: true,
            ..Default::default()
        });
        let caller = FakeNodeCaller {
            status: RemoteStatus::default(),
            trust: RemoteTrust::default(),
            computers: vec![off],
            computers_error: None,
            remote_requests: Mutex::new(Vec::new()),
            catalog_result: None,
        };
        for (args, writing) in [
            (
                vec!["mission", "start", "--title", "Probe", "--cwd", "/host"],
                true,
            ),
            (vec!["session", "start", "--shell", "--cwd", "/host"], true),
            (vec!["mission", "list"], false),
            (vec!["session", "show", "chat"], false),
        ] {
            let cli = Cli::try_parse_from(
                ["runner", "--node", "Studio", "--json"]
                    .into_iter()
                    .chain(args),
            )
            .unwrap();
            validate_remote(&cli, &BusContext::OffBus).unwrap();
            let error = run_connected(&caller, &cli, &BusContext::OffBus, None)
                .await
                .unwrap_err();
            assert_eq!(error.code, 1);
            assert!(error
                .message
                .contains("turned off in Settings → Remote access"));
            assert_eq!(error.message.contains("No write was sent"), writing);
        }
        assert!(caller.remote_requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn node_show_remote_is_refused_inside_mission_without_contacting_remote() {
        let caller = FakeNodeCaller {
            status: RemoteStatus {
                host_name: Some("Laptop".into()),
                ..Default::default()
            },
            trust: RemoteTrust {
                fingerprint: Some("1111 2222 3333 4444 5555".into()),
                ..Default::default()
            },
            computers: vec![sample_computer(
                "a1b2 c3d4 e5f6 7890 abcd",
                "Studio",
                true,
                true,
            )],
            computers_error: None,
            remote_requests: Mutex::new(Vec::new()),
            catalog_result: None,
        };
        let mission_ctx = BusContext::Mission(MissionEnv {
            crew_id: Some("c1".into()),
            mission_id: "m1".into(),
            handle: "coder".into(),
            event_log: PathBuf::from("/tmp/events.ndjson"),
        });

        // `runner node list` stays read-only and allowed inside a mission.
        let list_out = run_node(&caller, Some(&NodeCommand::List), &mission_ctx)
            .await
            .unwrap();
        assert_eq!(list_out.value.as_array().unwrap().len(), 2);

        // `runner node show local` is allowed inside a mission.
        let local_out = run_node(
            &caller,
            Some(&NodeCommand::Show {
                target: "local".into(),
            }),
            &mission_ctx,
        )
        .await
        .unwrap();
        assert_eq!(local_out.value["node"]["current"], true);
        assert_eq!(local_out.value["projects"][0]["path"], "/tmp/runner");
        assert_eq!(local_out.value["crews"][0]["slots"][0]["role"], "r-local");

        // `runner node show <remote>` is refused inside a mission with exit 2 and 0 remote requests.
        let err = run_node(
            &caller,
            Some(&NodeCommand::Show {
                target: "Studio".into(),
            }),
            &mission_ctx,
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 2);
        assert!(caller.remote_requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn remote_computers_failure_keeps_current_node_and_fails_closed_on_name_and_prefix() {
        let caller = FakeNodeCaller {
            status: RemoteStatus {
                host_name: Some("Laptop".into()),
                ..Default::default()
            },
            trust: RemoteTrust {
                fingerprint: Some("1111 2222 3333 4444 5555".into()),
                ..Default::default()
            },
            computers: vec![],
            computers_error: Some("relay unreachable".into()),
            remote_requests: Mutex::new(Vec::new()),
            catalog_result: None,
        };

        let mut stderr = Vec::new();
        let list_out = run_node_with_stderr(
            &caller,
            Some(&NodeCommand::List),
            &BusContext::OffBus,
            &mut stderr,
        )
        .await
        .unwrap();
        let rows = list_out.value.as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["current"], true);
        assert_eq!(rows[0]["name"], "Laptop");
        assert_eq!(rows[0]["id"], "1111 2222 3333 4444 5555");
        let warning = String::from_utf8(stderr).unwrap();
        assert!(
            warning.contains("warning: could not load remote nodes")
                && warning.contains("relay unreachable"),
            "{warning}"
        );

        let mut local_stderr = Vec::new();
        let local_show = run_node_with_stderr(
            &caller,
            Some(&NodeCommand::Show {
                target: "local".into(),
            }),
            &BusContext::OffBus,
            &mut local_stderr,
        )
        .await
        .unwrap();
        assert_eq!(local_show.value["node"]["current"], true);
        assert_eq!(local_show.value["node"]["name"], "Laptop");
        assert!(local_stderr.is_empty());

        let exact_fp = run_node_with_stderr(
            &caller,
            Some(&NodeCommand::Show {
                target: "1111 2222 3333 4444 5555".into(),
            }),
            &BusContext::OffBus,
            &mut local_stderr,
        )
        .await
        .unwrap();
        assert_eq!(exact_fp.value["node"]["current"], true);

        for ambiguous_when_incomplete in ["Laptop", "11112222", "Studio"] {
            let err = run_node_with_stderr(
                &caller,
                Some(&NodeCommand::Show {
                    target: ambiguous_when_incomplete.into(),
                }),
                &BusContext::OffBus,
                &mut local_stderr,
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, 1, "target={ambiguous_when_incomplete}");
            assert!(
                err.message.contains("relay unreachable"),
                "target={ambiguous_when_incomplete}: {}",
                err.message
            );
        }

        assert_eq!(
            resolve_target_node(&caller, "local", &BusContext::OffBus, false)
                .await
                .unwrap(),
            ResolvedTarget::Local
        );
        for target in ["Laptop", "1111", "Studio"] {
            let err = resolve_target_node(&caller, target, &BusContext::OffBus, false)
                .await
                .unwrap_err();
            assert_eq!(err.code, 1, "target={target}");
            assert!(err.message.contains("relay unreachable"), "{}", err.message);
        }
    }
}
