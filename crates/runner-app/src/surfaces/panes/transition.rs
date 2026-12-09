use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{px, size, Hsla, Pixels, Size};
use runner_core::pane_layout::{PaneLayout, PaneNode, SplitOrientation};

use super::{restored_pane_size, PaneKey};
use crate::chat_icon::ChatIcon;

pub(crate) const PANE_SPLIT_TRANSITION_MS: u64 = 250;
pub(crate) const SPLIT_BLOOM_START_SCALE: f32 = 0.62;
pub(crate) const CLOSE_BLOOM_END_SCALE: f32 = 0.65;
pub(crate) const SPLIT_OPACITY_RAMP_FRACTION: f32 = 0.44;

/// Quartic ease-out (`1 - (1 - t)^4`) for layered pane split/close transitions.
pub(crate) fn ease_out_quart(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t).powi(4)
}

/// Symmetrical 2-axis scale (`0.62 → 1.00`) for an incoming split pane card.
pub(crate) fn split_bloom_scale(progress: f32) -> f32 {
    let p = progress.clamp(0., 1.);
    SPLIT_BLOOM_START_SCALE + (1. - SPLIT_BLOOM_START_SCALE) * p
}

/// Fast opacity ramp (`0.00 → 1.00` over the first ~110 ms) for an incoming split pane card.
pub(crate) fn split_bloom_opacity(raw_progress: f32) -> f32 {
    (raw_progress / SPLIT_OPACITY_RAMP_FRACTION).clamp(0., 1.)
}

/// Symmetrical 2-axis scale (`1.00 → 0.65`) for a closing pane ghost card.
pub(crate) fn close_ghost_scale(progress: f32) -> f32 {
    let p = progress.clamp(0., 1.);
    1. - (1. - CLOSE_BLOOM_END_SCALE) * p
}

/// Opacity (`1.00 → 0.00`) for a closing pane ghost card.
pub(crate) fn close_ghost_opacity(progress: f32) -> f32 {
    (1. - progress).clamp(0., 1.)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SplitChildSide {
    First,
    Second,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum AnchorNodeId {
    Leaf(String),
    Split(String),
}

impl AnchorNodeId {
    pub(crate) fn from_node(node: &PaneNode) -> Self {
        match node {
            PaneNode::Leaf(leaf) => Self::Leaf(leaf.id.clone()),
            PaneNode::Split(split) => Self::Split(split.id.clone()),
        }
    }

    pub(crate) fn matches(&self, node: &PaneNode) -> bool {
        match (self, node) {
            (Self::Leaf(id), PaneNode::Leaf(leaf)) => leaf.id == *id,
            (Self::Split(id), PaneNode::Split(split)) => split.id == *id,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LeafParent {
    pub(crate) split_id: String,
    pub(crate) orientation: SplitOrientation,
    pub(crate) sizes: [f32; 2],
    pub(crate) side: SplitChildSide,
    pub(crate) sibling_node_id: AnchorNodeId,
}

pub(crate) fn find_leaf_parent(node: &PaneNode, pane_id: &str) -> Option<LeafParent> {
    let PaneNode::Split(split) = node else {
        return None;
    };
    if matches!(split.a.as_ref(), PaneNode::Leaf(leaf) if leaf.id == pane_id) {
        return Some(LeafParent {
            split_id: split.id.clone(),
            orientation: split.orientation,
            sizes: split.sizes,
            side: SplitChildSide::First,
            sibling_node_id: AnchorNodeId::from_node(&split.b),
        });
    }
    if matches!(split.b.as_ref(), PaneNode::Leaf(leaf) if leaf.id == pane_id) {
        return Some(LeafParent {
            split_id: split.id.clone(),
            orientation: split.orientation,
            sizes: split.sizes,
            side: SplitChildSide::Second,
            sibling_node_id: AnchorNodeId::from_node(&split.a),
        });
    }
    find_leaf_parent(&split.a, pane_id).or_else(|| find_leaf_parent(&split.b, pane_id))
}

pub(crate) fn tree_contains_split(node: &PaneNode, split_id: &str) -> bool {
    match node {
        PaneNode::Leaf(_) => false,
        PaneNode::Split(split) => {
            split.id == split_id
                || tree_contains_split(&split.a, split_id)
                || tree_contains_split(&split.b, split_id)
        }
    }
}

pub(crate) fn tree_contains_leaf(node: &PaneNode, pane_id: &str) -> bool {
    match node {
        PaneNode::Leaf(leaf) => leaf.id == pane_id,
        PaneNode::Split(split) => {
            tree_contains_leaf(&split.a, pane_id) || tree_contains_leaf(&split.b, pane_id)
        }
    }
}

pub(crate) fn tree_contains_anchor(node: &PaneNode, anchor: &AnchorNodeId) -> bool {
    if anchor.matches(node) {
        return true;
    }
    match node {
        PaneNode::Leaf(_) => false,
        PaneNode::Split(split) => {
            tree_contains_anchor(&split.a, anchor) || tree_contains_anchor(&split.b, anchor)
        }
    }
}

pub(crate) fn same_node_topology(a: &PaneNode, b: &PaneNode) -> bool {
    match (a, b) {
        (PaneNode::Leaf(_), PaneNode::Leaf(_)) => true,
        (PaneNode::Split(sa), PaneNode::Split(sb)) => {
            sa.orientation == sb.orientation
                && same_node_topology(&sa.a, &sb.a)
                && same_node_topology(&sa.b, &sb.b)
        }
        _ => false,
    }
}

pub(crate) fn same_branch_sessions(a: &PaneNode, b: &PaneNode) -> bool {
    match (a, b) {
        (PaneNode::Leaf(la), PaneNode::Leaf(lb)) => la.session_id == lb.session_id,
        (PaneNode::Split(sa), PaneNode::Split(sb)) => {
            sa.orientation == sb.orientation
                && same_branch_sessions(&sa.a, &sb.a)
                && same_branch_sessions(&sa.b, &sb.b)
        }
        _ => false,
    }
}

/// Finds the newly created `PaneSplit` when `after` differs from `before` solely
/// by splitting `source_pane_id` along `orientation`, leaving all untouched
/// sibling subtrees structurally identical.
pub(crate) fn find_matching_split(
    before: &PaneNode,
    after: &PaneNode,
    source_pane_id: &str,
    source_session_id: Option<&str>,
    orientation: SplitOrientation,
) -> Option<(String, String, [f32; 2])> {
    match (before, after) {
        (PaneNode::Leaf(prev_leaf), PaneNode::Split(split)) => {
            if prev_leaf.id != source_pane_id || split.orientation != orientation {
                return None;
            }
            if source_session_id.is_some() && prev_leaf.session_id.as_deref() != source_session_id {
                return None;
            }
            let (PaneNode::Leaf(first), PaneNode::Leaf(second)) =
                (split.a.as_ref(), split.b.as_ref())
            else {
                return None;
            };
            if first.session_id != prev_leaf.session_id {
                return None;
            }
            Some((split.id.clone(), second.id.clone(), split.sizes))
        }
        (PaneNode::Split(sb), PaneNode::Split(sa)) if sb.orientation == sa.orientation => {
            let a_same = same_branch_sessions(&sb.a, &sa.a);
            let b_same = same_branch_sessions(&sb.b, &sa.b);
            if a_same && !b_same {
                find_matching_split(&sb.b, &sa.b, source_pane_id, source_session_id, orientation)
            } else if b_same && !a_same {
                find_matching_split(&sb.a, &sa.a, source_pane_id, source_session_id, orientation)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Returns the surviving subtree's anchor node ID in `after` when `after`
/// differs from `before` solely by collapsing `closing_pane_id` into its sibling.
pub(crate) fn find_matching_close_anchor(
    before: &PaneNode,
    after: &PaneNode,
    closing_pane_id: &str,
) -> Option<AnchorNodeId> {
    let PaneNode::Split(sb) = before else {
        return None;
    };
    if matches!(sb.a.as_ref(), PaneNode::Leaf(leaf) if leaf.id == closing_pane_id) {
        return same_branch_sessions(&sb.b, after).then(|| AnchorNodeId::from_node(after));
    }
    if matches!(sb.b.as_ref(), PaneNode::Leaf(leaf) if leaf.id == closing_pane_id) {
        return same_branch_sessions(&sb.a, after).then(|| AnchorNodeId::from_node(after));
    }
    let PaneNode::Split(sa) = after else {
        return None;
    };
    if sb.orientation != sa.orientation {
        return None;
    }
    let a_same = same_branch_sessions(&sb.a, &sa.a);
    let b_same = same_branch_sessions(&sb.b, &sa.b);
    if a_same && !b_same {
        find_matching_close_anchor(&sb.b, &sa.b, closing_pane_id)
    } else if b_same && !a_same {
        find_matching_close_anchor(&sb.a, &sa.a, closing_pane_id)
    } else {
        None
    }
}

pub(crate) fn split_settled_sizes(
    source: Size<Pixels>,
    orientation: SplitOrientation,
    target_sizes: [f32; 2],
    zoom: f32,
    hairline: Pixels,
) -> (Size<Pixels>, Size<Pixels>) {
    let border = f32::from(hairline) * 2.;
    let gap = runner_app::ui::work_card::ISLAND_GAP * zoom;
    let total = target_sizes[0] + target_sizes[1];
    let share_a = normalized_share(target_sizes[0], total) / 100.;
    let share_b = normalized_share(target_sizes[1], total) / 100.;
    match orientation {
        SplitOrientation::Row => {
            let available = (f32::from(source.width) + border - gap).max(0.);
            let width_a = px((available * share_a - border).max(0.));
            let width_b = px((available * share_b - border).max(0.));
            (size(width_a, source.height), size(width_b, source.height))
        }
        SplitOrientation::Column => {
            let available = (f32::from(source.height) + border - gap).max(0.);
            let height_a = px((available * share_a - border).max(0.));
            let height_b = px((available * share_b - border).max(0.));
            (size(source.width, height_a), size(source.width, height_b))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn project_split_pane_bounds(
    bounds: &mut HashMap<PaneKey, Size<Pixels>>,
    tab_id: &str,
    source_pane_id: &str,
    incoming_pane_id: &str,
    orientation: SplitOrientation,
    target_sizes: [f32; 2],
    zoom: f32,
    hairline: Pixels,
) {
    let source_key = PaneKey::new(tab_id, source_pane_id);
    let Some(&source) = bounds.get(&source_key) else {
        return;
    };
    let (size_a, size_b) = split_settled_sizes(source, orientation, target_sizes, zoom, hairline);
    bounds.insert(source_key, size_a);
    bounds.insert(PaneKey::new(tab_id, incoming_pane_id), size_b);
}

pub(crate) fn restore_maximized_pane_bounds(
    bounds: &mut HashMap<PaneKey, Size<Pixels>>,
    layout: &PaneLayout,
    maximized_pane_id: &str,
    zoom: f32,
    hairline: Pixels,
) {
    let Some(&filled) = bounds.get(&PaneKey::new(&layout.id, maximized_pane_id)) else {
        return;
    };
    for leaf in layout.root.leaves() {
        let restored = restored_pane_size(filled, layout, &leaf.id, zoom, hairline);
        bounds.insert(PaneKey::new(&layout.id, &leaf.id), restored);
    }
}

fn subtree_outer_extent(
    node: &PaneNode,
    tab_id: &str,
    axis: SplitOrientation,
    bounds: &HashMap<PaneKey, Size<Pixels>>,
    gap: f32,
    border: f32,
) -> Option<f32> {
    match node {
        PaneNode::Leaf(leaf) => {
            let inner = bounds.get(&PaneKey::new(tab_id, &leaf.id))?;
            Some(
                match axis {
                    SplitOrientation::Row => f32::from(inner.width),
                    SplitOrientation::Column => f32::from(inner.height),
                } + border,
            )
        }
        PaneNode::Split(split) => {
            let a = subtree_outer_extent(&split.a, tab_id, axis, bounds, gap, border);
            let b = subtree_outer_extent(&split.b, tab_id, axis, bounds, gap, border);
            if split.orientation == axis {
                Some(a? + b? + gap)
            } else {
                a.or(b)
            }
        }
    }
}

fn assign_subtree_axis_outer(
    node: &PaneNode,
    tab_id: &str,
    axis: SplitOrientation,
    outer_extent: f32,
    bounds: &mut HashMap<PaneKey, Size<Pixels>>,
    gap: f32,
    border: f32,
) {
    match node {
        PaneNode::Leaf(leaf) => {
            let key = PaneKey::new(tab_id, &leaf.id);
            if let Some(existing) = bounds.get_mut(&key) {
                let inner = px((outer_extent - border).max(0.));
                match axis {
                    SplitOrientation::Row => existing.width = inner,
                    SplitOrientation::Column => existing.height = inner,
                }
            }
        }
        PaneNode::Split(split) => {
            if split.orientation == axis {
                let total = split.sizes[0] + split.sizes[1];
                let share_a = normalized_share(split.sizes[0], total) / 100.;
                let share_b = normalized_share(split.sizes[1], total) / 100.;
                let available = (outer_extent - gap).max(0.);
                assign_subtree_axis_outer(
                    &split.a,
                    tab_id,
                    axis,
                    available * share_a,
                    bounds,
                    gap,
                    border,
                );
                assign_subtree_axis_outer(
                    &split.b,
                    tab_id,
                    axis,
                    available * share_b,
                    bounds,
                    gap,
                    border,
                );
            } else {
                assign_subtree_axis_outer(
                    &split.a,
                    tab_id,
                    axis,
                    outer_extent,
                    bounds,
                    gap,
                    border,
                );
                assign_subtree_axis_outer(
                    &split.b,
                    tab_id,
                    axis,
                    outer_extent,
                    bounds,
                    gap,
                    border,
                );
            }
        }
    }
}

fn find_parent_split_node<'a>(
    node: &'a PaneNode,
    closing_pane_id: &str,
) -> Option<(
    &'a runner_core::pane_layout::PaneSplit,
    &'a PaneNode,
    SplitChildSide,
)> {
    let PaneNode::Split(split) = node else {
        return None;
    };
    if matches!(split.a.as_ref(), PaneNode::Leaf(leaf) if leaf.id == closing_pane_id) {
        return Some((split, split.b.as_ref(), SplitChildSide::First));
    }
    if matches!(split.b.as_ref(), PaneNode::Leaf(leaf) if leaf.id == closing_pane_id) {
        return Some((split, split.a.as_ref(), SplitChildSide::Second));
    }
    find_parent_split_node(&split.a, closing_pane_id)
        .or_else(|| find_parent_split_node(&split.b, closing_pane_id))
}

pub(crate) fn project_close_pane_bounds(
    bounds: &mut HashMap<PaneKey, Size<Pixels>>,
    before_layout: &PaneLayout,
    closing_pane_id: &str,
    zoom: f32,
    hairline: Pixels,
) {
    let Some((parent, surviving, side)) =
        find_parent_split_node(&before_layout.root, closing_pane_id)
    else {
        return;
    };
    let border = f32::from(hairline) * 2.;
    let gap = runner_app::ui::work_card::ISLAND_GAP * zoom;
    let closing_outer = bounds
        .remove(&PaneKey::new(&before_layout.id, closing_pane_id))
        .map(|inner| {
            let extent = match parent.orientation {
                SplitOrientation::Row => f32::from(inner.width),
                SplitOrientation::Column => f32::from(inner.height),
            };
            extent + border
        });
    let surviving_outer = subtree_outer_extent(
        surviving,
        &before_layout.id,
        parent.orientation,
        bounds,
        gap,
        border,
    );
    let surviving_share = (100. - close_initial_share(parent.sizes, side)) / 100.;
    let parent_outer = match (closing_outer, surviving_outer) {
        (Some(closing), Some(surviving)) => Some(closing + surviving + gap),
        (None, Some(surviving)) if surviving_share > 0. => Some(surviving / surviving_share + gap),
        _ => None,
    };
    if let Some(parent_outer) = parent_outer {
        assign_subtree_axis_outer(
            surviving,
            &before_layout.id,
            parent.orientation,
            parent_outer,
            bounds,
            gap,
            border,
        );
    }
}

fn normalized_share(raw: f32, total: f32) -> f32 {
    if total.is_finite() && total > 0. && raw.is_finite() {
        (raw * 100. / total).clamp(0., 100.)
    } else {
        50.
    }
}

/// Returns `[existing_share, incoming_share]` summing to `100.`, parting from
/// `[100., 0.]` to the normalized `target_sizes`.
pub(crate) fn split_animated_shares(target_sizes: [f32; 2], progress: f32) -> [f32; 2] {
    let p = progress.clamp(0., 1.);
    let target_b = normalized_share(target_sizes[1], target_sizes[0] + target_sizes[1]);
    let second = target_b * p;
    [100. - second, second]
}

/// Unzoomed gutter width/height in logical pixels for `resize_strip` during split.
pub(crate) fn split_animated_gutter(progress: f32) -> f32 {
    runner_app::ui::work_card::ISLAND_GAP * progress.clamp(0., 1.)
}

pub(crate) fn close_initial_share(sizes: [f32; 2], side: SplitChildSide) -> f32 {
    let raw = match side {
        SplitChildSide::First => sizes[0],
        SplitChildSide::Second => sizes[1],
    };
    normalized_share(raw, sizes[0] + sizes[1])
}

/// Returns `(surviving_share, closing_share)` summing to `100.`.
pub(crate) fn close_animated_shares(initial_closing_size: f32, progress: f32) -> (f32, f32) {
    let p = progress.clamp(0., 1.);
    let closing = initial_closing_size.clamp(0., 100.) * (1. - p);
    (100. - closing, closing)
}

/// Zoomed gutter width/height in logical pixels for the Layer 0 close container.
pub(crate) fn close_animated_gutter(progress: f32, zoom: f32) -> f32 {
    runner_app::ui::work_card::ISLAND_GAP * (1. - progress.clamp(0., 1.)) * zoom
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ClosingPaneGhost {
    pub(crate) icon: ChatIcon,
    pub(crate) live: bool,
    pub(crate) label: String,
    pub(crate) shell_bg: Hsla,
    pub(crate) body_bg: Hsla,
    pub(crate) target_size: Option<Size<Pixels>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaneTransitionKind {
    Split {
        split_id: String,
        incoming_pane_id: String,
        orientation: SplitOrientation,
        target_sizes: [f32; 2],
        incoming_target_size: Option<Size<Pixels>>,
    },
    Close {
        anchor_node_id: AnchorNodeId,
        orientation: SplitOrientation,
        closing_side: SplitChildSide,
        initial_closing_size: f32,
        ghost: ClosingPaneGhost,
    },
}

impl PaneTransitionKind {
    pub(crate) fn is_valid_for(&self, root: &PaneNode) -> bool {
        match self {
            Self::Split {
                split_id,
                incoming_pane_id,
                ..
            } => tree_contains_split(root, split_id) && tree_contains_leaf(root, incoming_pane_id),
            Self::Close { anchor_node_id, .. } => tree_contains_anchor(root, anchor_node_id),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaneTransition {
    pub(crate) tab_id: String,
    pub(crate) started_at: Instant,
    pub(crate) kind: PaneTransitionKind,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActivePaneTransition {
    pub(crate) raw_progress: f32,
    pub(crate) progress: f32,
    pub(crate) kind: PaneTransitionKind,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PendingPaneTransition {
    Split {
        tab_id: String,
        source_pane_id: String,
        source_session_id: Option<String>,
        orientation: SplitOrientation,
        kind: PaneTransitionKind,
    },
    Close {
        tab_id: String,
        closing_pane_id: String,
        kind: PaneTransitionKind,
    },
}

impl PendingPaneTransition {
    pub(crate) fn tab_id(&self) -> &str {
        match self {
            Self::Split { tab_id, .. } | Self::Close { tab_id, .. } => tab_id,
        }
    }
}

impl PaneTransition {
    pub(crate) fn duration() -> Duration {
        Duration::from_millis(PANE_SPLIT_TRANSITION_MS)
    }

    pub(crate) fn evaluate(
        &self,
        layout: &PaneLayout,
        now: Instant,
        reduce_motion: bool,
    ) -> Option<ActivePaneTransition> {
        if reduce_motion || self.tab_id != layout.id || !self.kind.is_valid_for(&layout.root) {
            return None;
        }
        let duration = Self::duration();
        let elapsed = now.saturating_duration_since(self.started_at);
        if elapsed >= duration {
            return None;
        }
        let delta = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
        Some(ActivePaneTransition {
            raw_progress: delta,
            progress: ease_out_quart(delta),
            kind: self.kind.clone(),
        })
    }
}

pub(crate) fn split_transition_from_layout(
    layout: &PaneLayout,
    incoming_pane_id: &str,
    source_bounds: Option<Size<Pixels>>,
    zoom: f32,
    hairline: Pixels,
) -> Option<PaneTransitionKind> {
    let parent = find_leaf_parent(&layout.root, incoming_pane_id)?;
    let incoming_target_size = source_bounds.map(|bounds| {
        let (size_a, size_b) =
            split_settled_sizes(bounds, parent.orientation, parent.sizes, zoom, hairline);
        match parent.side {
            SplitChildSide::First => size_a,
            SplitChildSide::Second => size_b,
        }
    });
    Some(PaneTransitionKind::Split {
        split_id: parent.split_id,
        incoming_pane_id: incoming_pane_id.to_owned(),
        orientation: parent.orientation,
        target_sizes: parent.sizes,
        incoming_target_size,
    })
}

pub(crate) fn close_transition_from_layout(
    layout: &PaneLayout,
    closing_pane_id: &str,
    ghost: ClosingPaneGhost,
) -> Option<PaneTransitionKind> {
    if layout.root.leaves().len() <= 1 {
        return None;
    }
    let parent = find_leaf_parent(&layout.root, closing_pane_id)?;
    Some(PaneTransitionKind::Close {
        anchor_node_id: parent.sibling_node_id,
        orientation: parent.orientation,
        closing_side: parent.side,
        initial_closing_size: close_initial_share(parent.sizes, parent.side),
        ghost,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;
    use runner_app::ui::work_card::ISLAND_GAP;

    fn sample_ghost() -> ClosingPaneGhost {
        ClosingPaneGhost {
            icon: ChatIcon::generic("terminal.svg"),
            live: true,
            label: "Shell".into(),
            shell_bg: gpui::hsla(0., 0., 0.1, 1.),
            body_bg: gpui::hsla(0., 0., 0.1, 1.),
            target_size: Some(size(px(400.), px(600.))),
        }
    }

    #[test]
    fn ease_out_quart_and_layered_bloom_helpers_cover_endpoints_and_midpoint() {
        assert_eq!(ease_out_quart(-0.5), 0.);
        assert_eq!(ease_out_quart(0.), 0.);
        assert!((ease_out_quart(0.5) - 0.9375).abs() < 1e-6);
        assert_eq!(ease_out_quart(1.), 1.);
        assert_eq!(ease_out_quart(1.5), 1.);

        assert_eq!(split_animated_shares([50., 50.], 0.), [100., 0.]);
        assert_eq!(split_animated_shares([50., 50.], 0.5), [75., 25.]);
        assert_eq!(split_animated_shares([50., 50.], 1.), [50., 50.]);
        assert_eq!(split_animated_gutter(0.), 0.);
        assert_eq!(split_animated_gutter(0.5), ISLAND_GAP * 0.5);
        assert_eq!(split_animated_gutter(1.), ISLAND_GAP);

        assert!((split_bloom_scale(0.) - 0.62).abs() < 1e-6);
        assert!((split_bloom_scale(0.5) - 0.81).abs() < 1e-6);
        assert!((split_bloom_scale(1.) - 1.0).abs() < 1e-6);

        assert_eq!(split_bloom_opacity(0.), 0.);
        assert!((split_bloom_opacity(0.22) - 0.5).abs() < 1e-6);
        assert_eq!(split_bloom_opacity(0.44), 1.);
        assert_eq!(split_bloom_opacity(1.), 1.);

        assert!((close_ghost_scale(0.) - 1.0).abs() < 1e-6);
        assert!((close_ghost_scale(0.5) - 0.825).abs() < 1e-6);
        assert!((close_ghost_scale(1.) - 0.65).abs() < 1e-6);
        assert_eq!(close_ghost_opacity(0.), 1.);
        assert_eq!(close_ghost_opacity(0.5), 0.5);
        assert_eq!(close_ghost_opacity(1.), 0.);
    }

    #[test]
    fn close_shares_and_gutter_preserve_custom_ratios_for_both_sides() {
        assert_eq!(close_initial_share([30., 70.], SplitChildSide::First), 30.);
        assert_eq!(close_initial_share([30., 70.], SplitChildSide::Second), 70.);

        assert_eq!(close_animated_shares(30., 0.), (70., 30.));
        assert_eq!(close_animated_shares(30., 0.5), (85., 15.));
        assert_eq!(close_animated_shares(30., 1.), (100., 0.));

        assert_eq!(close_animated_shares(70., 0.), (30., 70.));
        assert_eq!(close_animated_shares(70., 0.5), (65., 35.));
        assert_eq!(close_animated_shares(70., 1.), (100., 0.));

        assert_eq!(close_animated_gutter(0., 1.), ISLAND_GAP);
        assert_eq!(close_animated_gutter(0.5, 1.5), ISLAND_GAP * 0.5 * 1.5);
        assert_eq!(close_animated_gutter(1., 1.5), 0.);
    }

    #[test]
    fn split_transition_computes_two_axis_settled_size_across_orientations_and_zoom() {
        for (hairline, border) in [(px(1.), 2.), (px(0.5), 1.)] {
            let bounds = size(px(960. - border), px(700. - border));

            let mut row_layout = PaneLayout::single(Some("a"), &[]);
            row_layout.id = "tab-1".into();
            let row_incoming = row_layout.split("p1", SplitOrientation::Row).unwrap();
            let row_kind = split_transition_from_layout(
                &row_layout,
                &row_incoming,
                Some(bounds),
                1.,
                hairline,
            )
            .unwrap();
            assert!(matches!(
                row_kind,
                PaneTransitionKind::Split {
                    incoming_target_size: Some(target),
                    ..
                } if target == size(px((960. - ISLAND_GAP) / 2. - border), px(700. - border))
            ));

            let mut col_layout = PaneLayout::single(Some("a"), &[]);
            col_layout.id = "tab-1".into();
            let col_incoming = col_layout.split("p1", SplitOrientation::Column).unwrap();
            let col_kind = split_transition_from_layout(
                &col_layout,
                &col_incoming,
                Some(bounds),
                1.5,
                hairline,
            )
            .unwrap();
            assert!(matches!(
                col_kind,
                PaneTransitionKind::Split {
                    incoming_target_size: Some(target),
                    ..
                } if target == size(px(960. - border), px((700. - ISLAND_GAP * 1.5) / 2. - border))
            ));

            let unmeasured =
                split_transition_from_layout(&row_layout, &row_incoming, None, 1., hairline)
                    .unwrap();
            assert!(matches!(
                unmeasured,
                PaneTransitionKind::Split {
                    incoming_target_size: None,
                    ..
                }
            ));
        }
    }

    #[test]
    fn nested_split_lookup_isolates_affected_branch_and_anchors_leaf_or_split() {
        // Split(s1, Row, [35, 65], Leaf(p1), Split(s2, Column, [60, 40], Leaf(p2), Leaf(p3)))
        let mut layout = PaneLayout::single(Some("a"), &[]);
        layout.id = "tab-1".into();
        let p2 = layout.split("p1", SplitOrientation::Row).unwrap();
        let outer_split_id = find_leaf_parent(&layout.root, &p2).unwrap().split_id;
        assert!(layout.set_split_sizes(&outer_split_id, [35., 65.]));
        let p3 = layout.split(&p2, SplitOrientation::Column).unwrap();
        let inner_split_id = find_leaf_parent(&layout.root, &p3).unwrap().split_id;
        assert!(layout.set_split_sizes(&inner_split_id, [60., 40.]));

        // Closing C (p3): parent is inner Column split [60, 40], anchor is Leaf(p2).
        let close_c = close_transition_from_layout(&layout, &p3, sample_ghost()).unwrap();
        assert_eq!(
            close_c,
            PaneTransitionKind::Close {
                anchor_node_id: AnchorNodeId::Leaf(p2.clone()),
                orientation: SplitOrientation::Column,
                closing_side: SplitChildSide::Second,
                initial_closing_size: 40.,
                ghost: sample_ghost(),
            }
        );
        let mut after_close_c = layout.clone();
        assert!(after_close_c.close_pane(&p3));
        assert!(close_c.is_valid_for(&after_close_c.root));

        // Closing A (p1): parent is outer Row split [35, 65], anchor is Split(inner_split_id).
        let close_a = close_transition_from_layout(&layout, "p1", sample_ghost()).unwrap();
        assert_eq!(
            close_a,
            PaneTransitionKind::Close {
                anchor_node_id: AnchorNodeId::Split(inner_split_id.clone()),
                orientation: SplitOrientation::Row,
                closing_side: SplitChildSide::First,
                initial_closing_size: 35.,
                ghost: sample_ghost(),
            }
        );
        let mut after_close_a = layout.clone();
        assert!(after_close_a.close_pane("p1"));
        assert!(close_a.is_valid_for(&after_close_a.root));
    }

    #[test]
    fn transition_evaluation_respects_clock_reduce_motion_and_layout_validity() {
        let mut layout = PaneLayout::single(Some("a"), &[]);
        layout.id = "tab-1".into();
        let incoming = layout.split("p1", SplitOrientation::Row).unwrap();
        let kind = split_transition_from_layout(&layout, &incoming, None, 1., px(1.)).unwrap();
        let t0 = Instant::now();
        let transition = PaneTransition {
            tab_id: "tab-1".into(),
            started_at: t0,
            kind,
        };

        let at_0 = transition.evaluate(&layout, t0, false).unwrap();
        assert_eq!(at_0.raw_progress, 0.);
        assert_eq!(at_0.progress, 0.);

        let at_mid = transition
            .evaluate(
                &layout,
                t0 + Duration::from_millis(PANE_SPLIT_TRANSITION_MS / 2),
                false,
            )
            .unwrap();
        assert!((at_mid.raw_progress - 0.5).abs() < 1e-4);
        assert!((at_mid.progress - 0.9375).abs() < 1e-4);

        // Settles at PANE_SPLIT_TRANSITION_MS.
        assert!(transition
            .evaluate(
                &layout,
                t0 + Duration::from_millis(PANE_SPLIT_TRANSITION_MS),
                false
            )
            .is_none());

        // Skips under reduce_motion.
        assert!(transition.evaluate(&layout, t0, true).is_none());

        // Cancels on wrong tab ID.
        let mut other_tab = layout.clone();
        other_tab.id = "tab-2".into();
        assert!(transition.evaluate(&other_tab, t0, false).is_none());

        // Cancels if split node disappears from active layout.
        let mut collapsed = layout.clone();
        assert!(collapsed.close_pane(&incoming));
        assert!(transition.evaluate(&collapsed, t0, false).is_none());
    }

    #[test]
    fn find_matching_split_and_close_reject_wrong_branch_or_axis() {
        let mut before = PaneLayout::single(Some("s1"), &[]);
        before.id = "tab-1".into();
        let p2 = before.split("p1", SplitOrientation::Row).unwrap();
        before.assign_session(&p2, "s2").unwrap();

        // Matching split on p1 along Column.
        let mut right_branch = before.clone();
        let p3 = right_branch.split("p1", SplitOrientation::Column).unwrap();
        let matched = find_matching_split(
            &before.root,
            &right_branch.root,
            "p1",
            Some("s1"),
            SplitOrientation::Column,
        );
        assert!(matched.is_some());
        assert_eq!(matched.unwrap().1, p3);

        // Rejects wrong axis on the same source pane.
        assert!(find_matching_split(
            &before.root,
            &right_branch.root,
            "p1",
            Some("s1"),
            SplitOrientation::Row,
        )
        .is_none());

        // Rejects another client splitting p2 instead of p1.
        let mut other_branch = before.clone();
        other_branch.split(&p2, SplitOrientation::Column).unwrap();
        assert!(find_matching_split(
            &before.root,
            &other_branch.root,
            "p1",
            Some("s1"),
            SplitOrientation::Column,
        )
        .is_none());

        // Close matcher accepts collapsing the target leaf and rejects collapsing the sibling.
        let mut closed_p3 = right_branch.clone();
        assert!(closed_p3.close_pane(&p3));
        assert_eq!(
            find_matching_close_anchor(&right_branch.root, &closed_p3.root, &p3),
            Some(AnchorNodeId::Leaf("p1".into()))
        );
        assert!(find_matching_close_anchor(&right_branch.root, &closed_p3.root, &p2).is_none());
    }

    #[test]
    fn projected_split_and_close_bounds_stay_exact_across_nested_and_custom_ratios() {
        for (hairline, border) in [(px(1.), 2.), (px(0.5), 1.)] {
            let mut bounds = HashMap::new();
            let mut layout = PaneLayout::single(Some("a"), &[]);
            layout.id = "tab-1".into();
            bounds.insert(PaneKey::new("tab-1", "p1"), size(px(800.), px(800.)));

            let p2 = layout.split("p1", SplitOrientation::Row).unwrap();
            project_split_pane_bounds(
                &mut bounds,
                "tab-1",
                "p1",
                &p2,
                SplitOrientation::Row,
                [50., 50.],
                1.,
                hairline,
            );
            let expected_half = px((800. + border - ISLAND_GAP) * 0.5 - border);
            assert_eq!(
                bounds[&PaneKey::new("tab-1", "p1")],
                size(expected_half, px(800.))
            );
            assert_eq!(
                bounds[&PaneKey::new("tab-1", &p2)],
                size(expected_half, px(800.))
            );

            // Custom 30/70 nested split then close restores exact outer extent.
            let split_id = find_leaf_parent(&layout.root, &p2).unwrap().split_id;
            assert!(layout.set_split_sizes(&split_id, [30., 70.]));
            let mut custom_bounds = HashMap::new();
            custom_bounds.insert(PaneKey::new("tab-1", "p1"), size(px(298.), px(800.)));
            let p3 = layout.split(&p2, SplitOrientation::Row).unwrap();
            custom_bounds.insert(PaneKey::new("tab-1", &p2), size(px(346.), px(800.)));
            custom_bounds.insert(PaneKey::new("tab-1", &p3), size(px(346.), px(800.)));
            project_close_pane_bounds(&mut custom_bounds, &layout, "p1", 1., hairline);
            assert!(!custom_bounds.contains_key(&PaneKey::new("tab-1", "p1")));
            let expected_expanded =
                px(
                    ((298. + border + 346. + border + 346. + border + ISLAND_GAP + ISLAND_GAP)
                        - ISLAND_GAP)
                        * 0.5
                        - border,
                );
            assert!(
                (custom_bounds[&PaneKey::new("tab-1", &p2)].width - expected_expanded).abs()
                    < px(0.01)
            );
            assert!(
                (custom_bounds[&PaneKey::new("tab-1", &p3)].width - expected_expanded).abs()
                    < px(0.01)
            );
        }
    }
}
