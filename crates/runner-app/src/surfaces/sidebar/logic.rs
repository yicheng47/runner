use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use runner_core::companion::{Overview, SidebarNode, SidebarNodeKind};
#[cfg(test)]
use runner_core::protocol::node::NodeRow;
use runner_core::protocol::node::NodeType;

use super::projection_index::SidebarNodeRef;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SidebarTree {
    pub(crate) pinned: Vec<SidebarNode>,
    pub(crate) projects: Vec<SidebarNode>,
    leaves: Vec<SidebarNode>,
    root_leaf_indices: Vec<usize>,
    project_leaf_indices: HashMap<String, Vec<usize>>,
}

impl SidebarTree {
    #[cfg(test)]
    pub(crate) fn from_local(nodes: &[impl SidebarNodeRef]) -> Self {
        Self::from_local_with_pinned(nodes, true)
    }

    pub(crate) fn from_local_with_pinned(
        nodes: &[impl SidebarNodeRef],
        pinned_section: bool,
    ) -> Self {
        Self::new_with_pinned(
            nodes
                .iter()
                .map(|node| SidebarNode {
                    kind: match node.sidebar_node_type() {
                        NodeType::Project => SidebarNodeKind::Project,
                        NodeType::Tab => SidebarNodeKind::Tab,
                        NodeType::Mission => SidebarNodeKind::Mission,
                    },
                    id: node.sidebar_node_id().to_owned(),
                    parent: node.sidebar_parent_id().map(str::to_owned),
                    position: node.sidebar_position(),
                    pinned_position: node.sidebar_pinned_position(),
                })
                .collect(),
            pinned_section,
        )
    }

    pub(crate) fn from_remote_overview_with_pinned(
        overview: &Overview,
        pinned_section: bool,
    ) -> Self {
        Self::new_with_pinned(
            crate::surfaces::remote_client::sidebar_nodes(overview),
            pinned_section,
        )
    }

    #[cfg(test)]
    pub(crate) fn new(nodes: Vec<SidebarNode>) -> Self {
        Self::new_with_pinned(nodes, true)
    }

    pub(crate) fn new_with_pinned(nodes: Vec<SidebarNode>, pinned_section: bool) -> Self {
        let mut tree = Self {
            pinned: Vec::new(),
            projects: Vec::new(),
            leaves: Vec::new(),
            root_leaf_indices: Vec::new(),
            project_leaf_indices: HashMap::new(),
        };
        for mut node in nodes {
            node.kind = node.kind.effective();
            match &node.kind {
                SidebarNodeKind::Project if node.parent.is_none() => tree.projects.push(node),
                SidebarNodeKind::Tab | SidebarNodeKind::Mission => {
                    if pinned_section && node.pinned_position.is_some() {
                        tree.pinned.push(node);
                    } else {
                        tree.leaves.push(node);
                    }
                }
                _ => {}
            }
        }
        tree.pinned.sort_by_key(|node| node.pinned_position);
        tree.projects.sort_by_key(|node| node.position);
        if pinned_section {
            tree.leaves.sort_by_key(|node| node.position);
        } else {
            tree.leaves.sort_by_key(|node| {
                (
                    node.pinned_position.is_none(),
                    node.pinned_position,
                    node.position,
                )
            });
        }
        for (index, leaf) in tree.leaves.iter().enumerate() {
            match leaf.parent.as_ref() {
                Some(parent) => tree
                    .project_leaf_indices
                    .entry(parent.clone())
                    .or_default()
                    .push(index),
                None => tree.root_leaf_indices.push(index),
            }
        }
        tree
    }

    pub(crate) fn children<'a>(
        &'a self,
        parent: Option<&'a str>,
    ) -> impl Iterator<Item = &'a SidebarNode> {
        let indices: &'a [usize] = match parent {
            Some(parent) => self
                .project_leaf_indices
                .get(parent)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            None => self.root_leaf_indices.as_slice(),
        };
        indices.iter().map(|&index| {
            #[cfg(test)]
            super::projection_index::metrics::record_lookup_visit();
            &self.leaves[index]
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum AttentionState {
    #[default]
    None,
    Unavailable,
    Unread,
    Working,
    /// A mission whose member lost its turn to a Runner restart (#1187).
    Interrupted,
    NeedsYou,
    Error,
}

/// Whether a row matches a view's `Status` filter. Unresolved errors and
/// pending approvals always pass regardless of `statuses`.
pub(crate) fn row_matches_status(
    live: bool,
    attention: AttentionState,
    interrupted: bool,
    archiving: bool,
    statuses: crate::app_settings::StatusFlags,
) -> bool {
    if matches!(attention, AttentionState::Error | AttentionState::NeedsYou) {
        return true;
    }
    let running = live || archiving || attention == AttentionState::Working;
    let needs_attention = matches!(
        attention,
        AttentionState::Unread
            | AttentionState::Interrupted
            | AttentionState::NeedsYou
            | AttentionState::Error
    ) || interrupted;
    (statuses.running && running)
        || (statuses.attention && needs_attention)
        || (statuses.stopped && !running)
}

pub(crate) const SHORTCUT_PILL_REVEAL_DELAY: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum ShortcutPillState {
    #[default]
    Idle,
    Pending {
        started_at: Instant,
    },
    Shown,
    Suppressed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ShortcutPillUpdate {
    pub(crate) arm_timer: Option<Instant>,
    pub(crate) visibility_changed: bool,
}

impl ShortcutPillState {
    pub(crate) fn is_shown(self) -> bool {
        matches!(self, Self::Shown)
    }

    pub(crate) fn on_modifiers_changed(
        &mut self,
        primary_held: bool,
        other_modifiers: bool,
        window_active: bool,
        now: Instant,
    ) -> ShortcutPillUpdate {
        let was_shown = self.is_shown();
        if !window_active || !primary_held {
            *self = Self::Idle;
            return ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: was_shown,
            };
        }
        if other_modifiers {
            *self = Self::Suppressed;
            return ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: was_shown,
            };
        }
        match *self {
            Self::Idle => {
                *self = Self::Pending { started_at: now };
                ShortcutPillUpdate {
                    arm_timer: Some(now),
                    visibility_changed: false,
                }
            }
            Self::Pending { .. } | Self::Shown | Self::Suppressed => ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: false,
            },
        }
    }

    pub(crate) fn on_interaction(&mut self) -> bool {
        match *self {
            Self::Idle | Self::Suppressed => false,
            Self::Pending { .. } => {
                *self = Self::Suppressed;
                false
            }
            Self::Shown => {
                *self = Self::Suppressed;
                true
            }
        }
    }

    pub(crate) fn clear(&mut self) -> bool {
        let was_shown = self.is_shown();
        *self = Self::Idle;
        was_shown
    }

    pub(crate) fn on_timer_expired(
        &mut self,
        started_at: Instant,
        now: Instant,
        primary_held: bool,
        other_modifiers: bool,
        window_active: bool,
    ) -> bool {
        if !window_active || !primary_held {
            let was_shown = self.is_shown();
            *self = Self::Idle;
            return was_shown;
        }
        if other_modifiers {
            let was_shown = self.is_shown();
            *self = Self::Suppressed;
            return was_shown;
        }
        if matches!(*self, Self::Pending { started_at: pending } if pending == started_at)
            && now.saturating_duration_since(started_at) >= SHORTCUT_PILL_REVEAL_DELAY
        {
            *self = Self::Shown;
            return true;
        }
        false
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SidebarActivationTarget {
    Tab {
        tab_id: String,
        session_id: String,
    },
    Mission {
        mission_id: String,
        project_id: Option<String>,
    },
    RemoteTab {
        computer_id: String,
        tab_id: String,
        session_id: String,
    },
    RemoteMission {
        computer_id: String,
        mission_id: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SidebarShortcutRow {
    pub(crate) node_id: String,
    pub(crate) target: SidebarActivationTarget,
}

#[cfg(test)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SidebarShortcutProject {
    pub(crate) node_id: String,
    pub(crate) expanded: bool,
    pub(crate) children: Vec<SidebarShortcutRow>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum VisibleSidebarRow {
    #[cfg_attr(not(test), allow(dead_code))]
    Header(String),
    Activatable(SidebarShortcutRow),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NumberedSidebarRow {
    pub(crate) index: u8,
    pub(crate) node_id: String,
    pub(crate) target: SidebarActivationTarget,
}

#[cfg(test)]
pub(crate) fn visible_sidebar_walk(
    pinned: Vec<SidebarShortcutRow>,
    projects_open: bool,
    projects: Vec<SidebarShortcutProject>,
    recent_open: bool,
    recent: Vec<SidebarShortcutRow>,
) -> Vec<VisibleSidebarRow> {
    let mut rows = Vec::new();
    if !pinned.is_empty() {
        rows.push(VisibleSidebarRow::Header("pinned".into()));
        rows.extend(pinned.into_iter().map(VisibleSidebarRow::Activatable));
    }
    rows.push(VisibleSidebarRow::Header("projects".into()));
    if projects_open {
        for project in projects {
            rows.push(VisibleSidebarRow::Header(project.node_id));
            if project.expanded {
                rows.extend(
                    project
                        .children
                        .into_iter()
                        .map(VisibleSidebarRow::Activatable),
                );
            }
        }
    }
    rows.push(VisibleSidebarRow::Header("recent".into()));
    if recent_open {
        rows.extend(recent.into_iter().map(VisibleSidebarRow::Activatable));
    }
    rows.push(VisibleSidebarRow::Header("workspace".into()));
    rows
}

pub(crate) fn numbered_sidebar_rows(
    rows: impl IntoIterator<Item = VisibleSidebarRow>,
) -> Vec<NumberedSidebarRow> {
    rows.into_iter()
        .filter_map(|row| match row {
            VisibleSidebarRow::Header(_) => None,
            VisibleSidebarRow::Activatable(row) => Some(row),
        })
        .take(9)
        .enumerate()
        .map(|(index, row)| NumberedSidebarRow {
            index: index as u8 + 1,
            node_id: row.node_id,
            target: row.target,
        })
        .collect()
}

pub(crate) fn activation_target_for_index(
    rows: &[NumberedSidebarRow],
    index: u8,
) -> Option<SidebarActivationTarget> {
    rows.iter()
        .find(|row| row.index == index)
        .map(|row| row.target.clone())
}

pub(crate) fn attention_rollups(
    rows: impl IntoIterator<Item = (Option<String>, AttentionState)>,
) -> BTreeMap<Option<String>, AttentionState> {
    let mut rollups: BTreeMap<Option<String>, AttentionState> = BTreeMap::new();
    for (parent_id, attention) in rows {
        let current = rollups.entry(parent_id).or_default();
        *current = (*current).max(attention);
    }
    rollups
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DropKind {
    Pinned,
    Project,
    Leaf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DropTarget {
    pub kind: DropKind,
    pub parent_id: Option<String>,
    pub index: usize,
    /// The tab heading the linked group the drop lands in, ordering among
    /// that group's missions (#748).
    pub group: Option<String>,
}

pub(crate) fn indicator_visible(drop_marker: Option<&str>, has_active_drag: bool) -> bool {
    drop_marker.is_some() && has_active_drag
}

pub(crate) fn take_drag_state(
    dragged_id: &mut Option<String>,
    drop_target: &mut Option<DropTarget>,
    drop_marker: &mut Option<String>,
) -> bool {
    let had_id = dragged_id.take().is_some();
    let had_target = drop_target.take().is_some();
    let had_marker = drop_marker.take().is_some();
    had_id || had_target || had_marker
}

pub(crate) fn can_drop_in_scope_with_pinned(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    dragged_id: &str,
    parent_id: Option<&str>,
    pinned_section: bool,
) -> bool {
    let nodes = nodes
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>();
    let Some(dragged) = node(&nodes, dragged_id) else {
        return false;
    };
    if (pinned_section && dragged.pinned_position.is_some())
        || dragged.node_type == NodeType::Project
    {
        return false;
    }
    let Some(parent_id) = parent_id else {
        return true;
    };
    node(&nodes, parent_id).is_some_and(|parent| {
        parent.node_type == NodeType::Project
            && matches!(dragged.node_type, NodeType::Tab | NodeType::Mission)
    })
}

#[cfg(test)]
pub(crate) fn list_drop_target(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    kind: DropKind,
    parent_id: Option<&str>,
    visible_ids: &[String],
    dragged_id: &str,
    hovered_id: &str,
    after: bool,
) -> Option<DropTarget> {
    list_drop_target_with_pinned(
        nodes,
        kind,
        parent_id,
        visible_ids,
        dragged_id,
        hovered_id,
        after,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn list_drop_target_with_pinned(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    kind: DropKind,
    parent_id: Option<&str>,
    visible_ids: &[String],
    dragged_id: &str,
    hovered_id: &str,
    after: bool,
    pinned_section: bool,
) -> Option<DropTarget> {
    let nodes = nodes
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>();
    let dragged = node(&nodes, dragged_id)?;
    match kind {
        DropKind::Pinned if dragged.pinned_position.is_none() => return None,
        DropKind::Project if dragged.node_type != NodeType::Project => return None,
        DropKind::Leaf
            if !can_drop_in_scope_with_pinned(&nodes, dragged_id, parent_id, pinned_section) =>
        {
            return None;
        }
        _ => {}
    }
    let hovered = visible_ids.iter().position(|id| id == hovered_id)?;
    let original_index = hovered + usize::from(after);
    if kind == DropKind::Leaf && !pinned_section {
        let is_pinned =
            |id: &str| node(&nodes, id).is_some_and(|item| item.pinned_position.is_some());
        let hovered_pinned = is_pinned(hovered_id);
        let index = if dragged.pinned_position.is_some() {
            if dragged.parent_id.as_deref() == parent_id && hovered_pinned {
                visible_ids[..original_index]
                    .iter()
                    .filter(|id| id.as_str() != dragged_id && is_pinned(id))
                    .count()
            } else {
                return None;
            }
        } else if hovered_pinned {
            let has_later_pinned = visible_ids[hovered + 1..].iter().any(|id| is_pinned(id));
            if !after || has_later_pinned {
                return None;
            }
            0
        } else {
            visible_ids[..original_index]
                .iter()
                .filter(|id| id.as_str() != dragged_id && !is_pinned(id))
                .count()
        };
        return Some(DropTarget {
            kind,
            parent_id: parent_id.map(str::to_owned),
            index,
            group: None,
        });
    }
    let index = visible_ids[..original_index]
        .iter()
        .filter(|id| id.as_str() != dragged_id)
        .count();
    Some(DropTarget {
        kind,
        parent_id: parent_id.map(str::to_owned),
        index,
        group: None,
    })
}

/// Between-row drop into another chat's linked mission group (#748, #1588).
/// Eligible for any mission (pinned or unpinned, with `PINNED` on or off)
/// because linking removes the mission's standalone pin and places it in the
/// group's unpinned mission list at the requested slot.
pub(crate) fn group_link_drop_target(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    parent_id: Option<&str>,
    visible_ids: &[String],
    dragged_id: &str,
    hovered_id: &str,
    after: bool,
    group: String,
) -> Option<DropTarget> {
    let nodes = nodes
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>();
    let dragged = node(&nodes, dragged_id)?;
    if dragged.node_type != NodeType::Mission {
        return None;
    }
    if let Some(parent_id) = parent_id {
        if !node(&nodes, parent_id).is_some_and(|parent| parent.node_type == NodeType::Project) {
            return None;
        }
    }
    let hovered = visible_ids.iter().position(|id| id == hovered_id)?;
    let original_index = hovered + usize::from(after);
    let index = visible_ids[..original_index]
        .iter()
        .filter(|id| id.as_str() != dragged_id)
        .count();
    Some(DropTarget {
        kind: DropKind::Leaf,
        parent_id: parent_id.map(str::to_owned),
        index,
        group: Some(group),
    })
}

#[cfg(test)]
pub(crate) fn container_drop_target(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    visible_child_ids: &[String],
    dragged_id: &str,
    container_id: &str,
) -> Option<DropTarget> {
    container_drop_target_with_pinned(nodes, visible_child_ids, dragged_id, container_id, true)
}

pub(crate) fn container_drop_target_with_pinned(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    visible_child_ids: &[String],
    dragged_id: &str,
    container_id: &str,
    pinned_section: bool,
) -> Option<DropTarget> {
    scope_container_drop_target_with_pinned(
        nodes,
        visible_child_ids,
        dragged_id,
        Some(container_id),
        pinned_section,
    )
}

pub(crate) fn scope_container_drop_target_with_pinned(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    visible_child_ids: &[String],
    dragged_id: &str,
    parent_id: Option<&str>,
    pinned_section: bool,
) -> Option<DropTarget> {
    let nodes = nodes
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>();
    if !can_drop_in_scope_with_pinned(&nodes, dragged_id, parent_id, pinned_section) {
        return None;
    }
    let dragged = node(&nodes, dragged_id)?;
    let is_pinned = |id: &str| node(&nodes, id).is_some_and(|item| item.pinned_position.is_some());
    let index = if dragged.pinned_position.is_some() {
        if dragged.parent_id.as_deref() == parent_id {
            return None;
        }
        visible_child_ids
            .iter()
            .filter(|id| id.as_str() != dragged_id && is_pinned(id))
            .count()
    } else {
        visible_child_ids
            .iter()
            .filter(|id| id.as_str() != dragged_id && !is_pinned(id))
            .count()
    };
    Some(DropTarget {
        kind: DropKind::Leaf,
        parent_id: parent_id.map(str::to_owned),
        index,
        group: None,
    })
}

pub(crate) fn ordered_visible_node_ids_after_drop(
    target_ids: &[String],
    dragged_id: &str,
    requested_index: usize,
) -> Vec<String> {
    let mut remaining = target_ids
        .iter()
        .filter(|id| id.as_str() != dragged_id)
        .cloned()
        .collect::<Vec<_>>();
    let index = requested_index.min(remaining.len());
    remaining.insert(index, dragged_id.to_owned());
    remaining
}

pub(crate) fn complete_unpinned_scope_order(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    parent_id: Option<&str>,
    dragged_id: &str,
    ordered_visible_ids: &[String],
) -> Vec<String> {
    let nodes = nodes
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>();
    let pinned = nodes
        .iter()
        .filter(|node| node.pinned_position.is_some())
        .map(|node| node.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    let mut scope_nodes = nodes
        .iter()
        .filter(|node| node.parent_id.as_deref() == parent_id && node.pinned_position.is_none())
        .collect::<Vec<_>>();
    scope_nodes.sort_by_key(|node| node.position);
    let projects_first = if parent_id.is_none() {
        scope_nodes
            .iter()
            .filter(|node| node.node_type == NodeType::Project)
            .map(|node| node.id.clone())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let all_leaves = scope_nodes
        .into_iter()
        .filter(|node| !(parent_id.is_none() && node.node_type == NodeType::Project))
        .map(|node| node.id.clone())
        .collect::<Vec<_>>();
    let leaf_set = all_leaves
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let mut seen = std::collections::HashSet::new();
    let visible = ordered_visible_ids
        .iter()
        .filter(|id| {
            !pinned.contains(id.as_str())
                && (id.as_str() == dragged_id || leaf_set.contains(id.as_str()))
                && seen.insert(id.as_str())
        })
        .cloned()
        .collect::<Vec<_>>();
    let leaves = if leaf_set.contains(dragged_id) && visible.iter().any(|id| id == dragged_id) {
        let visible_set = visible
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        let mut replacement = visible.iter().cloned();
        all_leaves
            .into_iter()
            .map(|id| {
                if visible_set.contains(id.as_str()) {
                    replacement.next().expect("visible leaf replacement")
                } else {
                    id
                }
            })
            .collect::<Vec<_>>()
    } else if let Some(drag_pos) = visible.iter().position(|id| id == dragged_id) {
        let mut leaves = all_leaves;
        let insert_at = visible[drag_pos + 1..]
            .iter()
            .find_map(|next_id| leaves.iter().position(|id| id == next_id))
            .or_else(|| {
                visible[..drag_pos]
                    .iter()
                    .rev()
                    .find_map(|prev_id| leaves.iter().position(|id| id == prev_id).map(|i| i + 1))
            })
            .unwrap_or(leaves.len());
        leaves.insert(insert_at, dragged_id.to_owned());
        leaves
    } else {
        all_leaves
    };
    projects_first.into_iter().chain(leaves).collect()
}

pub(crate) fn ordered_pinned_node_ids_after_drop(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    visible_pinned_ids: &[String],
    dragged_id: &str,
    requested_index: usize,
) -> Vec<String> {
    let nodes = nodes
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>();
    let mut pinned = nodes
        .iter()
        .filter_map(|node| {
            node.pinned_position
                .map(|position| (position, node.id.clone()))
        })
        .collect::<Vec<_>>();
    pinned.sort_by_key(|(position, _)| *position);
    let all_ids = pinned.into_iter().map(|(_, id)| id).collect::<Vec<_>>();
    let pinned_set = all_ids
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let mut seen = std::collections::HashSet::new();
    let visible = visible_pinned_ids
        .iter()
        .filter(|id| pinned_set.contains(id.as_str()) && seen.insert(id.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    if !visible.iter().any(|id| id == dragged_id) {
        return all_ids;
    }
    let reordered = ordered_visible_node_ids_after_drop(&visible, dragged_id, requested_index);
    let visible_set = visible
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let mut reordered = reordered.into_iter();
    all_ids
        .into_iter()
        .map(|id| {
            if visible_set.contains(id.as_str()) {
                reordered.next().expect("visible pinned replacement")
            } else {
                id
            }
        })
        .collect()
}

pub(crate) fn ordered_root_node_ids_after_project_drop(
    nodes: &[impl Clone + Into<crate::surfaces::front_page::model::SidebarNodeDisplay>],
    dragged_id: &str,
    requested_index: usize,
) -> Vec<String> {
    let nodes = nodes
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<Vec<crate::surfaces::front_page::model::SidebarNodeDisplay>>();
    let root = nodes
        .iter()
        .filter(|node| node.parent_id.is_none() && node.pinned_position.is_none())
        .collect::<Vec<_>>();
    let mut projects = root
        .iter()
        .filter(|node| node.node_type == NodeType::Project && node.id != dragged_id)
        .map(|node| node.id.clone())
        .collect::<Vec<_>>();
    let index = requested_index.min(projects.len());
    projects.insert(index, dragged_id.to_owned());
    let mut projects = projects.into_iter();
    root.into_iter()
        .map(|node| {
            if node.node_type == NodeType::Project {
                projects.next().expect("project replacement")
            } else {
                node.id.clone()
            }
        })
        .collect()
}

fn node<'a>(
    nodes: &'a [crate::surfaces::front_page::model::SidebarNodeDisplay],
    id: &str,
) -> Option<&'a crate::surfaces::front_page::model::SidebarNodeDisplay> {
    nodes.iter().find(|node| node.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut_tab(id: &str) -> SidebarShortcutRow {
        SidebarShortcutRow {
            node_id: id.into(),
            target: SidebarActivationTarget::Tab {
                tab_id: id.into(),
                session_id: format!("{id}-session"),
            },
        }
    }

    fn shortcut_mission(id: &str, project_id: Option<&str>) -> SidebarShortcutRow {
        SidebarShortcutRow {
            node_id: id.into(),
            target: SidebarActivationTarget::Mission {
                mission_id: id.into(),
                project_id: project_id.map(str::to_owned),
            },
        }
    }

    fn row(
        id: &str,
        node_type: NodeType,
        parent_id: Option<&str>,
        position: i64,
        pinned_position: Option<i64>,
    ) -> NodeRow {
        NodeRow {
            id: id.into(),
            parent_id: parent_id.map(str::to_owned),
            position,
            node_type,
            name: None,
            ref_id: None,
            layout: None,
            pinned_position,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: format!("2026-08-19T00:00:0{position}Z"),
        }
    }

    #[test]
    fn local_nodes_and_remote_metadata_use_the_same_sidebar_tree() {
        let local = vec![
            row("project", NodeType::Project, None, 0, None),
            row("tab", NodeType::Tab, Some("project"), 2, None),
            row("mission", NodeType::Mission, Some("project"), 1, None),
            row("pinned-tab", NodeType::Tab, Some("project"), 3, Some(1)),
            row("pinned-mission", NodeType::Mission, None, 0, Some(0)),
        ];
        let remote = serde_json::from_value(serde_json::json!([
            {"kind":"project","id":"project","parent":null,"position":0,"pinnedPosition":null},
            {"kind":"tab","id":"tab","parent":"project","position":2,"pinnedPosition":null},
            {"kind":"mission","id":"mission","parent":"project","position":1,"pinnedPosition":null},
            {"kind":"tab","id":"pinned-tab","parent":"project","position":3,"pinnedPosition":1},
            {"kind":"mission","id":"pinned-mission","parent":null,"position":0,"pinnedPosition":0}
        ]))
        .unwrap();
        let local = SidebarTree::from_local(&local);
        assert_eq!(local, SidebarTree::new(remote));
        assert_eq!(
            local
                .pinned
                .iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            ["pinned-mission", "pinned-tab"]
        );
        assert_eq!(
            local
                .children(Some("project"))
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            ["mission", "tab"]
        );
        assert!(local.children(None).next().is_none());
    }

    #[test]
    fn visible_row_numbering_skips_headers_and_collapsed_projects_then_caps_at_nine() {
        let pinned = vec![
            shortcut_tab("pin-tab"),
            shortcut_mission("pin-mission", None),
        ];
        let projects = vec![
            SidebarShortcutProject {
                node_id: "expanded-project".into(),
                expanded: true,
                children: vec![
                    shortcut_tab("project-tab"),
                    shortcut_mission("project-mission", Some("project-a")),
                ],
            },
            SidebarShortcutProject {
                node_id: "collapsed-project".into(),
                expanded: false,
                children: vec![shortcut_tab("hidden-tab")],
            },
        ];
        let recent = (1..=8)
            .map(|index| shortcut_tab(&format!("recent-{index}")))
            .collect();
        let walk = visible_sidebar_walk(pinned, true, projects, true, recent);
        assert!(walk
            .iter()
            .any(|row| matches!(row, VisibleSidebarRow::Header(id) if id == "expanded-project")));
        assert!(walk
            .iter()
            .any(|row| matches!(row, VisibleSidebarRow::Header(id) if id == "collapsed-project")));
        assert!(!walk.iter().any(|row| matches!(
            row,
            VisibleSidebarRow::Activatable(row) if row.node_id == "hidden-tab"
        )));

        let numbered = numbered_sidebar_rows(walk);
        assert_eq!(numbered.len(), 9);
        assert_eq!(
            numbered
                .iter()
                .map(|row| (row.index, row.node_id.as_str()))
                .collect::<Vec<_>>(),
            [
                (1, "pin-tab"),
                (2, "pin-mission"),
                (3, "project-tab"),
                (4, "project-mission"),
                (5, "recent-1"),
                (6, "recent-2"),
                (7, "recent-3"),
                (8, "recent-4"),
                (9, "recent-5"),
            ]
        );
    }

    #[test]
    fn shortcut_reveal_latch_enforces_delay_and_suppression_edges() {
        let t0 = Instant::now();
        let mut state = ShortcutPillState::default();
        assert_eq!(state, ShortcutPillState::Idle);
        assert!(!state.is_shown());

        // Ordinary typing/clicking while Idle must not poison a later bare primary hold.
        assert!(!state.on_interaction());
        assert_eq!(state, ShortcutPillState::Idle);

        // Bare primary press from Idle arms timer at t0.
        let armed = state.on_modifiers_changed(true, false, true, t0);
        assert_eq!(
            armed,
            ShortcutPillUpdate {
                arm_timer: Some(t0),
                visibility_changed: false,
            }
        );
        assert_eq!(state, ShortcutPillState::Pending { started_at: t0 });

        // Spurious ModifiersChanged while Pending does not re-arm or reset started_at.
        let repeat = state.on_modifiers_changed(true, false, true, t0 + Duration::from_millis(100));
        assert_eq!(
            repeat,
            ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: false,
            }
        );
        assert_eq!(state, ShortcutPillState::Pending { started_at: t0 });

        // 149 ms stays hidden; 150 ms transitions Pending -> Shown.
        assert!(!state.on_timer_expired(t0, t0 + Duration::from_millis(149), true, false, true,));
        assert_eq!(state, ShortcutPillState::Pending { started_at: t0 });
        assert!(state.on_timer_expired(t0, t0 + Duration::from_millis(150), true, false, true,));
        assert_eq!(state, ShortcutPillState::Shown);
        assert!(state.is_shown());

        // Key or pointer interaction while Shown hides pills and latches Suppressed.
        assert!(state.on_interaction());
        assert_eq!(state, ShortcutPillState::Suppressed);
        assert!(!state.is_shown());

        // Repeated ModifiersChanged while primary stays held remains Suppressed.
        let still_suppressed =
            state.on_modifiers_changed(true, false, true, t0 + Duration::from_millis(600));
        assert_eq!(
            still_suppressed,
            ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: false,
            }
        );
        assert_eq!(state, ShortcutPillState::Suppressed);

        // Primary release resets Suppressed -> Idle.
        let released =
            state.on_modifiers_changed(false, false, true, t0 + Duration::from_millis(650));
        assert_eq!(
            released,
            ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: false,
            }
        );
        assert_eq!(state, ShortcutPillState::Idle);

        // Pressing Shift then Cmd (primary + other) goes directly to Suppressed,
        // and releasing Shift before Cmd stays Suppressed until Cmd releases.
        let chord = state.on_modifiers_changed(true, true, true, t0 + Duration::from_millis(700));
        assert_eq!(
            chord,
            ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: false,
            }
        );
        assert_eq!(state, ShortcutPillState::Suppressed);
        let shift_up_first =
            state.on_modifiers_changed(true, false, true, t0 + Duration::from_millis(750));
        assert_eq!(
            shift_up_first,
            ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: false,
            }
        );
        assert_eq!(state, ShortcutPillState::Suppressed);
        state.on_modifiers_changed(false, false, true, t0 + Duration::from_millis(800));
        assert_eq!(state, ShortcutPillState::Idle);

        // Pending + second modifier (Cmd then Shift) latches Suppressed and stays Suppressed
        // when Shift releases while Cmd stays down; stale timer cannot show pills.
        let t1 = t0 + Duration::from_millis(900);
        assert_eq!(
            state.on_modifiers_changed(true, false, true, t1).arm_timer,
            Some(t1)
        );
        state.on_modifiers_changed(true, true, true, t1 + Duration::from_millis(50));
        assert_eq!(state, ShortcutPillState::Suppressed);
        state.on_modifiers_changed(true, false, true, t1 + Duration::from_millis(100));
        assert_eq!(state, ShortcutPillState::Suppressed);
        assert!(!state.on_timer_expired(t1, t1 + SHORTCUT_PILL_REVEAL_DELAY, true, false, true));
        assert_eq!(state, ShortcutPillState::Suppressed);

        // Pending + mouse/key down suppresses and prevents timer expiry.
        state.clear();
        let t2 = t1 + Duration::from_millis(700);
        assert_eq!(
            state.on_modifiers_changed(true, false, true, t2).arm_timer,
            Some(t2)
        );
        assert!(!state.on_interaction());
        assert_eq!(state, ShortcutPillState::Suppressed);
        assert!(!state.on_timer_expired(t2, t2 + SHORTCUT_PILL_REVEAL_DELAY, true, false, true));
        assert_eq!(state, ShortcutPillState::Suppressed);

        // Window blur resets Shown -> Idle and reports visibility change.
        state.clear();
        let t3 = t2 + Duration::from_millis(700);
        state.on_modifiers_changed(true, false, true, t3);
        assert!(state.on_timer_expired(t3, t3 + SHORTCUT_PILL_REVEAL_DELAY, true, false, true));
        assert!(state.is_shown());
        let blurred = state.on_modifiers_changed(true, false, false, t3 + Duration::from_secs(1));
        assert_eq!(
            blurred,
            ShortcutPillUpdate {
                arm_timer: None,
                visibility_changed: true,
            }
        );
        assert_eq!(state, ShortcutPillState::Idle);

        // Stale timer with mismatched started_at does not prematurely reveal a newer Pending hold.
        let t4 = t3 + Duration::from_secs(2);
        let t5 = t4 + Duration::from_millis(200);
        state.on_modifiers_changed(true, false, true, t4);
        state.clear();
        state.on_modifiers_changed(true, false, true, t5);
        assert!(!state.on_timer_expired(t4, t4 + SHORTCUT_PILL_REVEAL_DELAY, true, false, true));
        assert_eq!(state, ShortcutPillState::Pending { started_at: t5 });
    }

    #[test]
    fn shortcut_index_resolves_the_numbered_tab_or_mission_target() {
        let numbered = numbered_sidebar_rows(visible_sidebar_walk(
            vec![shortcut_tab("tab-a")],
            true,
            vec![SidebarShortcutProject {
                node_id: "project".into(),
                expanded: true,
                children: vec![shortcut_mission("mission-a", Some("project-a"))],
            }],
            true,
            vec![],
        ));
        assert_eq!(
            activation_target_for_index(&numbered, 1),
            Some(SidebarActivationTarget::Tab {
                tab_id: "tab-a".into(),
                session_id: "tab-a-session".into(),
            })
        );
        assert_eq!(
            activation_target_for_index(&numbered, 2),
            Some(SidebarActivationTarget::Mission {
                mission_id: "mission-a".into(),
                project_id: Some("project-a".into()),
            })
        );
        assert_eq!(activation_target_for_index(&numbered, 3), None);
    }

    #[test]
    fn collapsed_container_rollups_keep_the_highest_child_priority() {
        let rollups = attention_rollups([
            (Some("project-a".into()), AttentionState::Unread),
            (Some("project-a".into()), AttentionState::Working),
            (Some("project-b".into()), AttentionState::Unread),
            (None, AttentionState::None),
        ]);
        assert_eq!(rollups[&Some("project-a".into())], AttentionState::Working);
        assert_eq!(rollups[&Some("project-b".into())], AttentionState::Unread);
        assert_eq!(rollups[&None], AttentionState::None);
        assert_eq!(
            rollups.values().copied().max().unwrap_or_default(),
            AttentionState::Working
        );
    }

    #[test]
    fn drag_targets_cross_project_boundaries_and_compute_reparent_index() {
        let nodes = vec![
            row("project-a", NodeType::Project, None, 0, None),
            row("project-b", NodeType::Project, None, 1, None),
            row("root-tab", NodeType::Tab, None, 2, None),
            row("inside-a", NodeType::Tab, Some("project-a"), 0, None),
            row("inside-b", NodeType::Mission, Some("project-b"), 0, None),
            row("pinned", NodeType::Tab, None, 3, Some(0)),
        ];
        assert_eq!(
            container_drop_target(&nodes, &["inside-b".into()], "root-tab", "project-b"),
            Some(DropTarget {
                kind: DropKind::Leaf,
                parent_id: Some("project-b".into()),
                index: 1,
                group: None,
            })
        );
        let root_target = list_drop_target(
            &nodes,
            DropKind::Leaf,
            None,
            &["root-tab".into()],
            "inside-a",
            "root-tab",
            false,
        )
        .unwrap();
        assert_eq!(
            root_target,
            DropTarget {
                kind: DropKind::Leaf,
                parent_id: None,
                index: 0,
                group: None,
            }
        );
        let visible = ordered_visible_node_ids_after_drop(
            &["root-tab".into()],
            "inside-a",
            root_target.index,
        );
        assert_eq!(
            complete_unpinned_scope_order(&nodes, None, "inside-a", &visible),
            ["project-a", "project-b", "inside-a", "root-tab"]
        );
        assert!(list_drop_target(
            &nodes,
            DropKind::Leaf,
            None,
            &["root-tab".into()],
            "pinned",
            "root-tab",
            false,
        )
        .is_none());
        assert_eq!(
            list_drop_target(
                &nodes,
                DropKind::Leaf,
                Some("project-b"),
                &["inside-b".into()],
                "inside-a",
                "inside-b",
                false,
            )
            .unwrap()
            .index,
            0
        );
    }

    #[test]
    fn drop_indicator_requires_an_active_drag() {
        assert!(indicator_visible(Some("leaf:tab:true"), true));
        assert!(!indicator_visible(Some("leaf:tab:true"), false));
        assert!(!indicator_visible(None, true));
        assert!(!indicator_visible(None, false));
    }

    #[test]
    fn taking_drag_state_clears_every_field() {
        let mut dragged_id = Some("tab-a".into());
        let mut drop_target = Some(DropTarget {
            kind: DropKind::Leaf,
            parent_id: None,
            index: 1,
            group: None,
        });
        let mut drop_marker = Some("leaf:tab-b:true".into());

        assert!(take_drag_state(
            &mut dragged_id,
            &mut drop_target,
            &mut drop_marker
        ));
        assert_eq!(dragged_id, None);
        assert_eq!(drop_target, None);
        assert_eq!(drop_marker, None);
        assert!(!take_drag_state(
            &mut dragged_id,
            &mut drop_target,
            &mut drop_marker
        ));
    }

    #[test]
    fn tree_ordering_is_scoped_and_preserves_hidden_and_interleaved_rows() {
        let nodes = vec![
            row("project-a", NodeType::Project, None, 0, None),
            row("root-a", NodeType::Tab, None, 1, None),
            row("project-b", NodeType::Project, None, 2, None),
            row("hidden", NodeType::Mission, None, 3, None),
            row("root-b", NodeType::Tab, None, 4, None),
            row("pin-hidden", NodeType::Mission, None, 5, Some(0)),
            row("pin-a", NodeType::Tab, None, 6, Some(1)),
            row("pin-b", NodeType::Tab, None, 7, Some(2)),
            row("child-a", NodeType::Tab, Some("project-a"), 0, None),
            row(
                "child-hidden",
                NodeType::Mission,
                Some("project-a"),
                1,
                None,
            ),
            row("child-b", NodeType::Tab, Some("project-a"), 2, None),
        ];
        let visible =
            ordered_visible_node_ids_after_drop(&["root-a".into(), "root-b".into()], "root-b", 0);
        assert_eq!(visible, ["root-b", "root-a"]);
        assert_eq!(
            complete_unpinned_scope_order(&nodes, None, "root-b", &visible),
            ["project-a", "project-b", "root-b", "hidden", "root-a"]
        );
        assert_eq!(
            ordered_root_node_ids_after_project_drop(&nodes, "project-b", 0),
            ["project-b", "root-a", "project-a", "hidden", "root-b"]
        );
        assert_eq!(
            ordered_pinned_node_ids_after_drop(
                &nodes,
                &["pin-a".into(), "pin-b".into()],
                "pin-b",
                0,
            ),
            ["pin-hidden", "pin-b", "pin-a"]
        );
        let nested = ordered_visible_node_ids_after_drop(
            &["child-a".into(), "child-b".into()],
            "child-b",
            0,
        );
        assert_eq!(
            complete_unpinned_scope_order(&nodes, Some("project-a"), "child-b", &nested),
            ["child-b", "child-hidden", "child-a"]
        );
    }

    #[test]
    fn filtered_scope_order_preserves_hidden_slots_no_ops_and_pinned_drops() {
        let nodes = vec![
            row("project-a", NodeType::Project, None, 0, None),
            row("project-b", NodeType::Project, None, 1, None),
            row("a", NodeType::Tab, Some("project-a"), 0, None),
            row("hidden", NodeType::Tab, Some("project-a"), 1, None),
            row("b", NodeType::Tab, Some("project-a"), 2, None),
            row("pin-a", NodeType::Tab, Some("project-a"), 3, Some(0)),
            row("pin-b", NodeType::Tab, Some("project-a"), 4, Some(1)),
            row("other", NodeType::Tab, Some("project-b"), 0, None),
        ];

        // Visible [a, b] over full [a, hidden, b]: dropping a immediately before b is a no-op.
        let noop_visible = ordered_visible_node_ids_after_drop(&["a".into(), "b".into()], "a", 0);
        assert_eq!(noop_visible, ["a", "b"]);
        assert_eq!(
            complete_unpinned_scope_order(&nodes, Some("project-a"), "a", &noop_visible),
            ["a", "hidden", "b"]
        );

        // Moving a across hidden sibling after b replaces only visible slots -> [b, hidden, a].
        let moved_visible = ordered_visible_node_ids_after_drop(&["a".into(), "b".into()], "a", 1);
        assert_eq!(moved_visible, ["b", "a"]);
        assert_eq!(
            complete_unpinned_scope_order(&nodes, Some("project-a"), "a", &moved_visible),
            ["b", "hidden", "a"]
        );

        // With Pinned section off, pinned rows sort before unpinned rows in their folder.
        let tree = SidebarTree::from_local_with_pinned(&nodes, false);
        let ordered_in_a: Vec<&str> = tree
            .children(Some("project-a"))
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(ordered_in_a, ["pin-a", "pin-b", "a", "hidden", "b"]);

        // Pinned row can drop onto another folder container or reorder with pinned siblings,
        // while unpinned drags stay below pinned rows and never mutate pinned rows.
        assert!(!can_drop_in_scope_with_pinned(
            &nodes,
            "pin-a",
            Some("project-b"),
            true
        ));
        assert!(can_drop_in_scope_with_pinned(
            &nodes,
            "pin-a",
            Some("project-b"),
            false
        ));
        assert!(container_drop_target_with_pinned(
            &nodes,
            &["other".into()],
            "pin-a",
            "project-b",
            false
        )
        .is_some());
        assert!(container_drop_target_with_pinned(
            &nodes,
            &["pin-a".into(), "pin-b".into(), "a".into(), "b".into()],
            "pin-a",
            "project-a",
            false
        )
        .is_none());
        let visible_a = vec!["pin-a".into(), "pin-b".into(), "a".into(), "b".into()];
        // Unpinned row cannot drop above a pinned row, but can drop right below the last pin.
        assert!(list_drop_target_with_pinned(
            &nodes,
            DropKind::Leaf,
            Some("project-a"),
            &visible_a,
            "b",
            "pin-a",
            false,
            false
        )
        .is_none());
        assert_eq!(
            list_drop_target_with_pinned(
                &nodes,
                DropKind::Leaf,
                Some("project-a"),
                &visible_a,
                "b",
                "pin-b",
                true,
                false
            )
            .unwrap()
            .index,
            0
        );
        // Pinned row can reorder among pinned siblings in the same folder.
        assert_eq!(
            list_drop_target_with_pinned(
                &nodes,
                DropKind::Leaf,
                Some("project-a"),
                &visible_a,
                "pin-b",
                "pin-a",
                false,
                false
            )
            .unwrap()
            .index,
            0
        );
        // Pinned row cannot drop among unpinned rows in its own folder.
        assert!(list_drop_target_with_pinned(
            &nodes,
            DropKind::Leaf,
            Some("project-a"),
            &visible_a,
            "pin-a",
            "b",
            true,
            false
        )
        .is_none());
        // Reparenting a pinned row into project-b keeps project-b's unpinned order unchanged.
        assert_eq!(
            complete_unpinned_scope_order(&nodes, Some("project-b"), "pin-a", &[]),
            ["other"]
        );
    }
}
