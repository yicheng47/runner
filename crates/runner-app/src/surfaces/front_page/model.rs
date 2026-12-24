use crate::chat_icon::ChatIdentity;
use runner_app::pane_layout::{PaneLayout, PaneLeaf, PaneNode, PaneSplit, SplitOrientation};
use runner_core::companion::{ActionPane, Pane, SplitDirection, Tab};
use runner_core::companion::{CatalogRole, Session};
use runner_core::protocol::{model::Role, session::DirectSessionEntry};
use std::collections::HashSet;

#[derive(Clone)]
pub(crate) struct SessionDisplay {
    pub(crate) session_id: String,
    pub(crate) identity: ChatIdentity,
    pub(crate) status: runner_core::protocol::model::SessionStatus,
    pub(crate) title: Option<String>,
    pub(crate) title_pinned: bool,
    pub(crate) default_title: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) resumable: bool,
    pub(crate) native_fork: bool,
    pub(crate) forkable: bool,
    pub(crate) local: Option<DirectSessionEntry>,
    pub(crate) archived_at: Option<runner_core::protocol::model::Timestamp>,
    pub(crate) project_id: Option<String>,
    pub(crate) execution_target: runner_core::wsl_paths::ExecutionTarget,
}

impl SessionDisplay {
    pub(crate) fn local(entry: &DirectSessionEntry) -> Self {
        Self {
            session_id: entry.session_id.clone(),
            identity: ChatIdentity::direct(entry),
            status: entry.status,
            title: entry.title.clone(),
            title_pinned: entry
                .title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty()),
            default_title: None,
            cwd: entry.cwd.clone(),
            resumable: entry.resumable,
            native_fork: entry.native_fork,
            forkable: entry.forkable,
            local: Some(entry.clone()),
            archived_at: entry.archived_at,
            project_id: entry.project_id.clone(),
            execution_target: entry.execution_target.clone(),
        }
    }

    pub(crate) fn remote(
        id: &str,
        session: &Session,
        _pinned: bool,
        native_fork: bool,
        resumable: bool,
    ) -> Self {
        use runner_core::companion::Status;
        Self {
            session_id: id.into(),
            identity: ChatIdentity::remote(session),
            status: match session.status.status.effective() {
                Status::Stopped => runner_core::protocol::model::SessionStatus::Stopped,
                Status::Error => runner_core::protocol::model::SessionStatus::Crashed,
                _ => runner_core::protocol::model::SessionStatus::Running,
            },
            title: (!session.title.is_empty()).then(|| session.title.clone()),
            title_pinned: session
                .title_pinned
                .unwrap_or(session.default_title.is_none()),
            default_title: session
                .default_title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned),
            cwd: session.cwd.clone(),
            resumable,
            native_fork,
            forkable: native_fork,
            local: None,
            archived_at: None,
            project_id: None,
            execution_target: session.execution_target.clone(),
        }
    }

    pub(crate) fn label(&self, live: Option<&str>) -> String {
        if let Some(local) = &self.local {
            return crate::surfaces::sidebar::session_label_live(local, live);
        }
        if self.identity.runtime == "shell" && !self.title_pinned {
            if let Some(live) = live {
                let trimmed = live.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
                if let Some(default_title) = &self.default_title {
                    return default_title.clone();
                }
            }
        }
        self.title.clone().unwrap_or_else(|| self.default_label())
    }

    pub(crate) fn default_label(&self) -> String {
        if let Some(local) = &self.local {
            return crate::surfaces::sidebar::default_session_label(local);
        }
        if let Some(default_title) = &self.default_title {
            return default_title.clone();
        }
        if self.identity.runtime == "shell" {
            crate::i18n::text("noun.terminal").into()
        } else {
            crate::surfaces::roles::logic::runtime_display_name(&self.identity.runtime)
        }
    }
}

pub(crate) fn action_pane(node: &PaneNode) -> ActionPane {
    match node {
        PaneNode::Leaf(leaf) => ActionPane::Leaf {
            id: leaf.id.clone(),
            session: leaf.session_id.clone(),
        },
        PaneNode::Split(split) => {
            let sum = split.sizes[0] as f64 + split.sizes[1] as f64;
            ActionPane::Split {
                id: split.id.clone(),
                split: match split.orientation {
                    SplitOrientation::Row => SplitDirection::Row,
                    SplitOrientation::Column => SplitDirection::Column,
                },
                sizes: [split.sizes[0] as f64 / sum, split.sizes[1] as f64 / sum],
                a: Box::new(action_pane(&split.a)),
                b: Box::new(action_pane(&split.b)),
            }
        }
    }
}

pub(crate) fn same_topology(node: &PaneNode, pane: &Pane) -> bool {
    match (node, pane) {
        (PaneNode::Leaf(leaf), Pane::Leaf { session }) => &leaf.session_id == session,
        (PaneNode::Split(node), Pane::Split { split, a, b, .. }) => {
            let orientation = if node.orientation == SplitOrientation::Row {
                SplitDirection::Row
            } else {
                SplitDirection::Column
            };
            orientation == *split && same_topology(&node.a, a) && same_topology(&node.b, b)
        }
        _ => false,
    }
}

fn matches_tree(node: &PaneNode, pane: &Pane) -> bool {
    match (node, pane) {
        (PaneNode::Leaf(leaf), Pane::Leaf { session }) => &leaf.session_id == session,
        (PaneNode::Split(node), Pane::Split { split, sizes, a, b }) => {
            let sum = sizes[0] + sizes[1];
            let own_sum = node.sizes[0] + node.sizes[1];
            let orientation = if node.orientation == SplitOrientation::Row {
                SplitDirection::Row
            } else {
                SplitDirection::Column
            };
            orientation == *split
                && ((node.sizes[0] / own_sum) as f64 - sizes[0] / sum).abs() < 0.0001
                && matches_tree(&node.a, a)
                && matches_tree(&node.b, b)
        }
        _ => false,
    }
}

pub(crate) fn matches_layout(layout: &PaneLayout, tab: &Tab) -> bool {
    matches_tree(&layout.root, &tab.panes) && layout.drawer_shells() == tab.shells
}

pub(crate) fn retain_presentation(layout: &mut PaneLayout, previous: &PaneLayout) {
    layout.focus_pane(&previous.focused_pane_id);
    layout.set_drawer_height(previous.drawer_height());
    if let Some(shell) = previous.active_drawer_shell() {
        layout.activate_drawer_shell(shell);
    }
    layout.set_drawer_open(previous.drawer_open());
}

pub(crate) fn reconcile_tab(
    tab: &Tab,
    old: Option<&PaneLayout>,
    hint: Option<&PaneLayout>,
) -> PaneLayout {
    let source = hint.filter(|hint| matches_layout(hint, tab)).or(old);
    let mut nodes = Vec::new();
    fn collect<'a>(node: &'a PaneNode, nodes: &mut Vec<&'a PaneNode>) {
        nodes.push(node);
        if let PaneNode::Split(split) = node {
            collect(&split.a, nodes);
            collect(&split.b, nodes);
        }
    }
    if let Some(source) = source {
        collect(&source.root, &mut nodes);
    }
    fn id(node: &PaneNode) -> &str {
        match node {
            PaneNode::Leaf(n) => &n.id,
            PaneNode::Split(n) => &n.id,
        }
    }
    fn id_number(node: &PaneNode) -> Option<usize> {
        match node {
            PaneNode::Leaf(n) => n.id.get(1..)?.parse().ok(),
            PaneNode::Split(n) => n.id.get(1..)?.parse().ok(),
        }
    }
    let mut used = HashSet::new();
    let mut counter = nodes
        .iter()
        .filter_map(|node| id_number(node))
        .max()
        .unwrap_or_default()
        + 1;
    fn reconcile(
        pane: &Pane,
        position: Option<&PaneNode>,
        nodes: &[&PaneNode],
        used: &mut HashSet<String>,
        counter: &mut usize,
    ) -> PaneNode {
        let exact = nodes
            .iter()
            .copied()
            .find(|node| !used.contains(id(node)) && same_topology(node, pane));
        let candidate = match pane {
            Pane::Leaf {
                session: Some(session),
            } => nodes.iter().copied().find(|node| {
                matches!(node, PaneNode::Leaf(leaf) if leaf.session_id.as_ref() == Some(session))
                    && !used.contains(id(node))
            }),
            Pane::Leaf { session: None } => position.filter(|n| {
                matches!(n, PaneNode::Leaf(leaf) if leaf.session_id.is_none())
                    && !used.contains(id(n))
            }),
            _ => None,
        };
        let empty_position = position.filter(|node| {
            matches!(node, PaneNode::Leaf(leaf) if leaf.session_id.is_none())
                && !used.contains(id(node))
        });
        let existing = exact.or(candidate).or(empty_position);
        let key = existing.map(|n| id(n).to_owned()).unwrap_or_else(|| loop {
            let key = format!(
                "{}{}",
                if matches!(pane, Pane::Split { .. }) {
                    "s"
                } else {
                    "p"
                },
                *counter
            );
            *counter += 1;
            if !nodes.iter().any(|n| id(n) == key) && !used.contains(&key) {
                break key;
            }
        });
        used.insert(key.clone());
        match pane {
            Pane::Split { split, sizes, a, b } => {
                let previous = existing.or(position).and_then(|node| {
                    if let PaneNode::Split(n) = node {
                        Some(n)
                    } else {
                        None
                    }
                });
                let total = sizes[0] + sizes[1];
                let ratio = if sizes.iter().all(|s| s.is_finite() && *s > 0.) && total.is_finite() {
                    (sizes[0] / total) as f32
                } else {
                    0.5
                };
                PaneNode::Split(PaneSplit {
                    id: key,
                    orientation: if *split == SplitDirection::Column {
                        SplitOrientation::Column
                    } else {
                        SplitOrientation::Row
                    },
                    sizes: [ratio * 100., (1. - ratio) * 100.],
                    a: Box::new(reconcile(
                        a,
                        previous.map(|n| n.a.as_ref()),
                        nodes,
                        used,
                        counter,
                    )),
                    b: Box::new(reconcile(
                        b,
                        previous.map(|n| n.b.as_ref()),
                        nodes,
                        used,
                        counter,
                    )),
                })
            }
            Pane::Leaf { session } => PaneNode::Leaf(PaneLeaf {
                id: key,
                session_id: session.clone(),
            }),
            Pane::Unknown(_) => PaneNode::Leaf(PaneLeaf {
                id: key,
                session_id: None,
            }),
        }
    }
    let mut layout = source
        .cloned()
        .unwrap_or_else(|| PaneLayout::single(None, &[]));
    layout.id = tab.id.clone();
    layout.parent_id = tab.project.clone();
    layout.name = (!tab.name.is_empty()).then(|| tab.name.clone());
    layout.root = reconcile(
        &tab.panes,
        source.map(|s| &s.root),
        &nodes,
        &mut used,
        &mut counter,
    );
    if !layout
        .root
        .leaves()
        .iter()
        .any(|leaf| leaf.id == layout.focused_pane_id)
    {
        layout.focused_pane_id = layout.root.leaves()[0].id.clone();
    }
    let selected = layout.active_drawer_shell().map(str::to_owned);
    let open = layout.drawer_open();
    for shell in layout.drawer_shells().to_vec() {
        layout.remove_drawer_shell(&shell);
    }
    for shell in &tab.shells {
        layout.add_drawer_shell(shell.clone());
    }
    if let Some(selected) = selected {
        layout.activate_drawer_shell(&selected);
    }
    layout.set_drawer_open(open);
    layout
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RoleChoice {
    pub(crate) id: String,
    pub(crate) handle: String,
    pub(crate) display_name: String,
    pub(crate) runtime: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) codex_speed: Option<runner_core::protocol::model::CodexSpeed>,
    pub(crate) working_dir: Option<String>,
}
impl From<Role> for RoleChoice {
    fn from(role: Role) -> Self {
        Self {
            id: role.id,
            handle: role.handle,
            display_name: role.display_name,
            runtime: role.runtime,
            model: role.model,
            effort: role.effort,
            codex_speed: role.codex_speed,
            working_dir: role.working_dir,
        }
    }
}
impl From<CatalogRole> for RoleChoice {
    fn from(role: CatalogRole) -> Self {
        Self {
            id: role.id,
            handle: role.handle,
            display_name: role.name,
            runtime: role.runtime,
            model: role.model,
            effort: role.effort,
            codex_speed: role.speed.as_deref().and_then(|s| match s {
                "standard" => Some(runner_core::protocol::model::CodexSpeed::Standard),
                "fast" => Some(runner_core::protocol::model::CodexSpeed::Fast),
                _ => None,
            }),
            working_dir: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct RuntimeChoice {
    pub(crate) installed_version: Option<String>,
    pub(crate) available_version: Option<String>,
    pub(crate) min_version: Option<String>,
    pub(crate) below_minimum: bool,
    pub(crate) name: runner_core::protocol::model::Runtime,
    pub(crate) display_name: String,
    pub(crate) command: Option<String>,
    pub(crate) available: bool,
    pub(crate) enabled: bool,
    pub(crate) default_model: Option<String>,
    pub(crate) default_effort: Option<String>,
    pub(crate) models: Vec<runner_core::protocol::runtime::RuntimeCatalogOption>,
    pub(crate) efforts: Vec<runner_core::protocol::runtime::RuntimeCatalogOption>,
    pub(crate) speed: bool,
    pub(crate) effort_needs_launch_model: bool,
    pub(crate) wsl_distro: Option<String>,
}
impl From<runner_core::protocol::runtime::RuntimeCatalogEntry> for RuntimeChoice {
    fn from(runtime: runner_core::protocol::runtime::RuntimeCatalogEntry) -> Self {
        Self {
            installed_version: runtime.installed_version,
            available_version: runtime.available_version,
            min_version: runtime.min_version,
            below_minimum: runtime.below_minimum,
            name: runtime.name,
            display_name: runtime.display_name,
            command: Some(runtime.command),
            available: runtime.available,
            enabled: true,
            default_model: runtime.default_model,
            default_effort: runtime.default_effort,
            models: runtime.models,
            efforts: runtime.efforts,
            speed: runtime.capabilities.codex_speed,
            effort_needs_launch_model: runtime.capabilities.effort_needs_launch_model,
            wsl_distro: runtime.wsl_distro,
        }
    }
}
impl RuntimeChoice {
    pub(crate) fn remote(runtime: &runner_core::companion::CatalogRuntime) -> Option<Self> {
        let name = runner_core::protocol::model::Runtime::parse(&runtime.name)?;
        let option = |value: &runner_core::companion::CatalogOption| {
            runner_core::protocol::runtime::RuntimeCatalogOption {
                value: value.value.clone(),
                label: value.label.clone(),
                description: None,
                supported_efforts: value.supported_efforts.clone(),
            }
        };
        Some(Self {
            installed_version: runtime.installed_version.clone(),
            available_version: runtime.available_version.clone(),
            min_version: runtime.min_version.clone(),
            below_minimum: runtime.below_minimum,
            name,
            display_name: runtime.label.clone(),
            command: None,
            available: runtime.available,
            enabled: runtime.enabled,
            default_model: runtime.default_model.clone(),
            default_effort: runtime.default_effort.clone(),
            models: runtime.models.iter().map(option).collect(),
            efforts: runtime.efforts.iter().map(option).collect(),
            speed: runtime.speeds.iter().any(|s| s == "fast"),
            effort_needs_launch_model: runtime.name == "antigravity",
            wsl_distro: None,
        })
    }

    pub(crate) fn remote_selectable(
        runtimes: &[runner_core::companion::CatalogRuntime],
    ) -> Vec<Self> {
        runtimes
            .iter()
            .filter(|runtime| runtime.enabled && runtime.available)
            .filter_map(Self::remote)
            .collect()
    }
    pub(crate) fn efforts_for_model(
        &self,
        model: &str,
    ) -> Vec<runner_core::protocol::runtime::RuntimeCatalogOption> {
        runner_core::protocol::runtime::filter_efforts_for_model(
            self.name,
            &self.models,
            &self.efforts,
            model,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SidebarNodeDisplay {
    pub(crate) id: String,
    pub(crate) parent_id: Option<String>,
    pub(crate) node_type: runner_core::protocol::node::NodeType,
    pub(crate) ref_id: Option<String>,
    pub(crate) position: i64,
    pub(crate) pinned_position: Option<i64>,
    pub(crate) created_at: Option<String>,
}
impl From<runner_core::protocol::node::NodeRow> for SidebarNodeDisplay {
    fn from(node: runner_core::protocol::node::NodeRow) -> Self {
        Self {
            id: node.id,
            parent_id: node.parent_id,
            node_type: node.node_type,
            ref_id: node.ref_id,
            position: node.position,
            pinned_position: node.pinned_position,
            created_at: Some(node.created_at),
        }
    }
}
impl From<runner_core::companion::SidebarNode> for SidebarNodeDisplay {
    fn from(node: runner_core::companion::SidebarNode) -> Self {
        use runner_core::companion::SidebarNodeKind;
        Self {
            ref_id: (!matches!(node.kind, SidebarNodeKind::Tab)).then(|| node.id.clone()),
            id: node.id,
            parent_id: node.parent,
            node_type: match node.kind {
                SidebarNodeKind::Project => runner_core::protocol::node::NodeType::Project,
                SidebarNodeKind::Mission => runner_core::protocol::node::NodeType::Mission,
                _ => runner_core::protocol::node::NodeType::Tab,
            },
            position: node.position,
            pinned_position: node.pinned_position,
            created_at: None,
        }
    }
}
#[derive(Clone)]
pub(crate) struct ProjectDisplay {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) cwd: Option<String>,
}
impl From<runner_core::protocol::project::ProjectRow> for ProjectDisplay {
    fn from(project: runner_core::protocol::project::ProjectRow) -> Self {
        Self {
            id: project.id,
            name: project.name,
            cwd: project.cwd,
        }
    }
}
#[derive(Clone)]
pub(crate) struct MissionDisplay {
    pub(crate) mission: MissionFields,
    pub(crate) any_session_live: bool,
    pub(crate) session_statuses: Vec<(String, runner_core::protocol::AgentStatus)>,
    /// The daemon's state for the mission (#748); None from an older daemon.
    pub(crate) phase: Option<runner_core::protocol::MissionPhase>,
}
#[derive(Clone)]
pub(crate) struct MissionFields {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) running: bool,
    pub(crate) project_id: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) archived_at: Option<runner_core::protocol::model::Timestamp>,
    pub(crate) linked_chat: Option<runner_core::protocol::LinkedChat>,
}
impl From<runner_core::protocol::mission::MissionSummary> for MissionDisplay {
    fn from(summary: runner_core::protocol::mission::MissionSummary) -> Self {
        let mission = summary.mission;
        Self {
            mission: MissionFields {
                id: mission.id,
                title: mission.title,
                running: mission.status == runner_core::protocol::model::MissionStatus::Running,
                project_id: mission.project_id,
                cwd: mission.cwd,
                archived_at: mission.archived_at,
                linked_chat: mission.linked_chat,
            },
            any_session_live: summary.any_session_live,
            session_statuses: summary.session_statuses,
            phase: summary.phase,
        }
    }
}

impl SidebarNodeDisplay {
    pub(crate) fn target(&self) -> runner_core::companion::ActionTarget {
        use runner_core::{companion::ActionKind, protocol::node::NodeType};
        runner_core::companion::ActionTarget {
            kind: match self.node_type {
                NodeType::Tab => ActionKind::Tab,
                NodeType::Mission => ActionKind::Mission,
                NodeType::Project => ActionKind::Project,
            },
            id: self.ref_id.clone().unwrap_or_else(|| self.id.clone()),
        }
    }
}

impl From<DirectSessionEntry> for SessionDisplay {
    fn from(entry: DirectSessionEntry) -> Self {
        Self::local(&entry)
    }
}

#[derive(Clone)]
pub(crate) struct WorkspaceMission {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) status: runner_core::protocol::model::MissionStatus,
    pub(crate) cwd: Option<String>,
    pub(crate) project_id: Option<String>,
    pub(crate) started_at: Option<runner_core::protocol::model::Timestamp>,
    pub(crate) archived: bool,
    pub(crate) pinned: bool,
    pub(crate) linked_chat: Option<runner_core::protocol::LinkedChat>,
}

impl From<&runner_core::protocol::model::Mission> for WorkspaceMission {
    fn from(mission: &runner_core::protocol::model::Mission) -> Self {
        Self {
            id: mission.id.clone(),
            title: mission.title.clone(),
            status: mission.status,
            cwd: mission.cwd.clone(),
            project_id: mission.project_id.clone(),
            started_at: Some(mission.started_at),
            archived: mission.archived_at.is_some(),
            pinned: mission.pinned_at.is_some(),
            linked_chat: mission.linked_chat.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SlotResumability {
    Saved,
    Fresh,
    Unknown,
    /// Row was persisted by a newer Runner version (`launch_definition_json.version > 2`)
    /// and cannot be resumed or restarted by this build (#988 SF-19).
    Unavailable,
}

#[derive(Clone)]
pub(crate) struct MissionMemberDisplay {
    pub(crate) session: MissionMemberSession,
    pub(crate) handle: String,
    pub(crate) runtime: String,
    pub(crate) agent_model: Option<String>,
    pub(crate) agent_effort: Option<String>,
    pub(crate) live_title: Option<String>,
    pub(crate) agent_session_key: Option<String>,
    pub(crate) resumability: SlotResumability,
    pub(crate) unsupported_launch_definition_version: Option<u32>,
}

#[derive(Clone)]
pub(crate) struct MissionMemberSession {
    pub(crate) id: String,
    pub(crate) status: runner_core::protocol::model::SessionStatus,
    pub(crate) cwd: Option<String>,
    pub(crate) execution_target: runner_core::wsl_paths::ExecutionTarget,
}

impl From<&runner_core::protocol::session::SessionRow> for MissionMemberDisplay {
    fn from(row: &runner_core::protocol::session::SessionRow) -> Self {
        Self {
            session: MissionMemberSession {
                id: row.session.id.clone(),
                status: row.session.status,
                cwd: row.session.cwd.clone(),
                execution_target: row.execution_target.clone(),
            },
            handle: row.handle.clone(),
            runtime: row.runtime.clone(),
            agent_model: row.agent_model.clone(),
            agent_effort: row.agent_effort.clone(),
            live_title: row.live_title.clone(),
            agent_session_key: row.agent_session_key.clone(),
            resumability: if row.unsupported_launch_definition_version.is_some() {
                SlotResumability::Unavailable
            } else if row.agent_session_key.is_some() {
                SlotResumability::Saved
            } else {
                SlotResumability::Fresh
            },
            unsupported_launch_definition_version: row.unsupported_launch_definition_version,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct MissionQuestionDisplay {
    pub(crate) id: String,
    pub(crate) markdown_id: String,
    pub(crate) asker: String,
    pub(crate) prompt: String,
    pub(crate) choices: Vec<String>,
    pub(crate) chain: String,
    pub(crate) time: Option<String>,
}
