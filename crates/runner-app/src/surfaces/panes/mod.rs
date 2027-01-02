//! Chat-surface rendering: the active tab, its split menus, and the pane tree.
mod dialogs;
mod drawer;
pub(crate) mod files_pane;
pub(crate) mod files_placement;
mod header;
mod pane;
mod panel;
mod start;
mod state;
mod tab;
mod tips;
mod transition;
mod tree;

#[cfg(test)]
pub(crate) use dialogs::{single_chat_with_missions_confirm_copy, tab_with_missions_confirm_copy};
pub(crate) use drawer::*;
pub(crate) use files_pane::{PeerFilesIntent, PeerFilesManager, PeerFilesOrigin};
pub(crate) use files_placement::{PathResolutionBatch, ResolvedPathBatch};
use panel::*;
pub(crate) use panel::{
    ensure_info_branch_row, info_worktree_marker, remote_info_branch_row,
    resolve_info_location_rows,
};
use start::*;
pub(crate) use state::*;
pub(crate) use transition::*;

use super::*;

use crate::*;

use gpui::{canvas, quad, svg, BorderStyle, Div, FontWeight, Pixels, Point, Size};

use runner_app::ui::resize::{resize_strip, ResizeAxis};

use runner_app::ui::{ButtonVariant, SessionOverlay, SessionOverlayKind};

use runner_core::protocol::model::Runtime;

use crate::chat_icon::runtime_mark;

use crate::surfaces::chat_lifecycle::{
    ended_subtitle, resolve_pane_overlay, PaneOverlayState, TransitionKind,
};

use crate::surfaces::front_page::model::SessionDisplay;

use crate::surfaces::profile_page::{prompt_meta, ClickHandler};

use crate::surfaces::roles::logic::{role_setting_label, runtime_display_name};

use runner_app::ui::RoleAvatar;

use crate::surfaces::side_panel::{self, PanelContext, PanelSubject, PanelSurface};

const CHAT_PANEL_TRANSITION_MS: u64 = 200;

pub(crate) const UNFOCUSED_PANE_OPACITY: f32 = 0.85;

/// Width in logical pt reserved for `action_count` 24 pt Sm layout buttons
/// separated by 4 pt gaps, so hiding unfocused layout actions never shifts
/// sibling header elements.
pub(super) fn trailing_actions_width(action_count: usize) -> f32 {
    if action_count == 0 {
        0.
    } else {
        action_count as f32 * 24. + (action_count - 1) as f32 * 4.
    }
}

/// The smallest pane a split may leave behind, at 1× zoom.
pub(crate) const MIN_SPLIT_PANE_WIDTH: f32 = 240.;

pub(crate) const MIN_SPLIT_PANE_HEIGHT: f32 = 160.;

const TOO_SMALL_TO_SPLIT: &str = "ui.too_small_to_split";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum SplitMenuSurface {
    Pane,
}

impl SplitMenuSurface {
    fn key(self) -> &'static str {
        match self {
            Self::Pane => "pane",
        }
    }
}

/// One pane, named the only way a pane id is unique: inside its tab.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct PaneKey {
    pub(crate) tab_id: String,
    pub(crate) pane_id: String,
}

impl PaneKey {
    pub(crate) fn new(tab_id: &str, pane_id: &str) -> Self {
        Self {
            tab_id: tab_id.to_owned(),
            pane_id: pane_id.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct SplitMenuKey {
    pub(crate) surface: SplitMenuSurface,
    pub(crate) tab_id: String,
    pub(crate) pane_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PaneCloseBehavior {
    LayoutOnly,
    CloseTerminal,
    ArchiveChat,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PaneRenameKey {
    Submit,
    Cancel,
}

fn pane_rename_key(key: &str) -> Option<PaneRenameKey> {
    match key {
        "enter" => Some(PaneRenameKey::Submit),
        "escape" => Some(PaneRenameKey::Cancel),
        _ => None,
    }
}

fn split_tab_archiving(layout: &PaneLayout, archiving: impl Fn(&str) -> bool) -> bool {
    let session_ids = layout.session_ids();
    layout.root.leaves().len() > 1
        && !session_ids.is_empty()
        && session_ids.iter().all(|session_id| archiving(session_id))
}

pub(crate) fn start_surface_visible(layout: Option<&PaneLayout>) -> bool {
    layout.is_none_or(|layout| {
        let leaves = layout.root.leaves();
        leaves.len() == 1 && leaves[0].is_empty()
    })
}

pub(crate) fn terminal_drawer_tooltip(open: bool, overrides: &keymap::KeymapOverrides) -> String {
    let label = if open {
        crate::i18n::text("ui.hide_terminal_drawer")
    } else {
        crate::i18n::text("ui.show_terminal_drawer")
    };
    keymap::effective_binding("toggle-terminal-drawer", overrides).map_or_else(
        || label.to_owned(),
        |combo| format!("{label} · {}", keymap::format_combo(&combo)),
    )
}

/// A split leaves two panes where one stood, so each side needs half of the
/// floor. `None` bounds mean the pane has not been laid out yet — allow it
/// rather than refuse on a measurement we do not have.
fn split_allowed(pane: Option<Size<Pixels>>, orientation: SplitOrientation, zoom: f32) -> bool {
    let Some(pane) = pane else {
        return true;
    };
    match orientation {
        SplitOrientation::Row => f32::from(pane.width) >= 2. * MIN_SPLIT_PANE_WIDTH * zoom,
        SplitOrientation::Column => f32::from(pane.height) >= 2. * MIN_SPLIT_PANE_HEIGHT * zoom,
    }
}

fn drop_side(pane: Bounds<Pixels>, pointer: Point<Pixels>) -> DropSide {
    [
        (DropSide::Left, (pointer.x - pane.left()) / pane.size.width),
        (DropSide::Up, (pointer.y - pane.top()) / pane.size.height),
        (
            DropSide::Right,
            (pane.right() - pointer.x) / pane.size.width,
        ),
        (
            DropSide::Down,
            (pane.bottom() - pointer.y) / pane.size.height,
        ),
    ]
    .into_iter()
    .min_by(|(_, a), (_, b)| a.total_cmp(b))
    .expect("the four sides are a non-empty array")
    .0
}

fn drop_preview(mut pane: Bounds<Pixels>, side: DropSide) -> Bounds<Pixels> {
    match side {
        DropSide::Left | DropSide::Right => {
            pane.size.width /= 2.;
            if side == DropSide::Right {
                pane.origin.x += pane.size.width;
            }
        }
        DropSide::Up | DropSide::Down => {
            pane.size.height /= 2.;
            if side == DropSide::Down {
                pane.origin.y += pane.size.height;
            }
        }
    }
    pane
}

pub(crate) fn drop_allowed(pane: Option<Size<Pixels>>, side: DropSide, zoom: f32) -> bool {
    split_allowed(pane, side.orientation(), zoom)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SplitDecision {
    Allowed,
    /// Why the split cannot happen — menu tooltip and error-banner copy alike.
    Blocked(&'static str),
}

/// The one place a split request is judged. Both routes — the menu item and
/// `⌘D` / `⇧⌘D` — go through it, so the size floor cannot be walked around
/// by reaching for the keyboard.
pub(crate) fn split_decision(
    pane: Option<Size<Pixels>>,
    orientation: SplitOrientation,
    zoom: f32,
) -> SplitDecision {
    if split_allowed(pane, orientation, zoom) {
        SplitDecision::Allowed
    } else {
        SplitDecision::Blocked(crate::i18n::text(TOO_SMALL_TO_SPLIT))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SplitMenuAction {
    SplitRight,
    SplitDown,
    Files,
    Changes,
    Terminal,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct SplitMenuOptions {
    pub(crate) remote: bool,
    pub(crate) remote_layout_locked: bool,
    pub(crate) supports_start_shell: bool,
    pub(crate) files_enabled: bool,
    pub(crate) changes_enabled: bool,
    pub(crate) source_is_files: bool,
    pub(crate) known_is_git: Option<bool>,
    pub(crate) review_count: Option<usize>,
}

pub(crate) fn split_menu_items_and_actions(
    pane: Option<Size<Pixels>>,
    zoom: f32,
    overrides: &keymap::KeymapOverrides,
    opts: SplitMenuOptions,
) -> (Vec<UiMenuItem>, Vec<SplitMenuAction>) {
    let mut items = Vec::with_capacity(4);
    let mut actions = Vec::with_capacity(4);

    for (label_key, binding, orientation, action) in [
        (
            "ui.split_right",
            "split-pane-right",
            SplitOrientation::Row,
            SplitMenuAction::SplitRight,
        ),
        (
            "ui.split_down",
            "split-pane-down",
            SplitOrientation::Column,
            SplitMenuAction::SplitDown,
        ),
    ] {
        let locked_reason = opts
            .remote_layout_locked
            .then_some("ui.remote_mixed_tab_layout_locked");
        let size_reason = match split_decision(pane, orientation, zoom) {
            SplitDecision::Allowed => None,
            SplitDecision::Blocked(_) => Some(TOO_SMALL_TO_SPLIT),
        };
        let reason = locked_reason.or(size_reason);
        let mut item = UiMenuItem::new(crate::i18n::message(label_key)).disabled(reason.is_some());
        if let Some(combo) = keymap::effective_binding(binding, overrides) {
            item = item.shortcut(keymap::format_combo(&combo));
        }
        if let Some(reason_key) = reason {
            item = item.tooltip(crate::i18n::message(reason_key));
        }
        items.push(item);
        actions.push(action);
    }

    let mut added_separator = false;
    if !opts.remote {
        if opts.files_enabled {
            let mut item = UiMenuItem::new(crate::i18n::message("ui.files"))
                .icon("files.svg")
                .separator_before(true);
            if opts.changes_enabled
                && let Some(count) = opts.review_count.filter(|&n| n > 0)
            {
                item = item.badge(count.to_string());
            }
            if !opts.source_is_files
                && let Some(combo) = keymap::effective_binding("show-files", overrides)
            {
                item = item.shortcut(keymap::format_combo(&combo));
            }
            items.push(item);
            actions.push(SplitMenuAction::Files);
            added_separator = true;
        } else if opts.changes_enabled && opts.known_is_git != Some(false) {
            let mut item = UiMenuItem::new(crate::i18n::message("ui.changes"))
                .icon("git-compare.svg")
                .separator_before(true);
            if let Some(count) = opts.review_count.filter(|&n| n > 0) {
                item = item.badge(count.to_string());
            }
            if !opts.source_is_files
                && let Some(combo) = keymap::effective_binding("show-changes", overrides)
            {
                item = item.shortcut(keymap::format_combo(&combo));
            }
            items.push(item);
            actions.push(SplitMenuAction::Changes);
            added_separator = true;
        }
    }

    if !opts.remote || opts.supports_start_shell {
        let locked_reason = opts
            .remote_layout_locked
            .then_some("ui.remote_mixed_tab_layout_locked");
        let size_reason = match split_decision(pane, SplitOrientation::Row, zoom) {
            SplitDecision::Allowed => None,
            SplitDecision::Blocked(_) => Some(TOO_SMALL_TO_SPLIT),
        };
        let reason = locked_reason.or(size_reason);
        // Spec refinement (#1817): Split -> Terminal omits the standalone ⌘T hint.
        let mut item = UiMenuItem::new(crate::i18n::message("launcher.terminal"))
            .icon("square-terminal.svg")
            .separator_before(!added_separator)
            .disabled(reason.is_some());
        if let Some(reason_key) = reason {
            item = item.tooltip(crate::i18n::message(reason_key));
        }
        items.push(item);
        actions.push(SplitMenuAction::Terminal);
    }

    (items, actions)
}

#[cfg(test)]
fn split_menu_items(
    pane: Option<Size<Pixels>>,
    zoom: f32,
    overrides: &keymap::KeymapOverrides,
) -> Vec<UiMenuItem> {
    split_menu_items_and_actions(
        pane,
        zoom,
        overrides,
        SplitMenuOptions {
            remote: false,
            remote_layout_locked: false,
            supports_start_shell: true,
            files_enabled: true,
            changes_enabled: true,
            source_is_files: false,
            known_is_git: None,
            review_count: None,
        },
    )
    .0
}

fn pane_body_opacity(grouped: bool, focused: bool) -> f32 {
    if grouped && !focused {
        UNFOCUSED_PANE_OPACITY
    } else {
        1.
    }
}

/// Session panes paint their island ground with the terminal background when the
/// terminal palette shares the app theme's light/dark polarity, eliminating the
/// cool/warm header seam in Runner Light while falling back to `theme::bg()` on
/// cross-polarity pairings so header controls stay legible.
pub(crate) fn pane_island_background(
    is_session_pane: bool,
    palette: &runner_terminal::palette::TerminalPalette,
    variant: theme::ThemeVariant,
) -> gpui::Hsla {
    if is_session_pane && palette.is_light() == variant.is_light() {
        crate::terminal::element::to_hsla(palette.background, 1.)
    } else {
        gpui::rgb(theme::colors_for(variant).bg).into()
    }
}

fn pane_identity_icon(identity: Option<&ChatIdentity>) -> ChatIcon {
    identity.map_or_else(|| ChatIcon::generic("plus.svg"), ChatIdentity::icon)
}

fn starting_overlay_label(runtime: &str, fork_materializing: bool) -> Option<&'static str> {
    if Runtime::parse(runtime).is_some_and(Runtime::is_shell) {
        Some(crate::i18n::text("ui.starting_terminal"))
    } else if fork_materializing {
        Some(crate::i18n::text("ui.forking_chat"))
    } else {
        None
    }
}

pub(crate) fn side_panel_surface(terminal_tab: bool) -> PanelSurface {
    if terminal_tab {
        PanelSurface::Terminal
    } else {
        PanelSurface::Chat
    }
}

/// Whether `surface`'s panel can show at all: at least one of its views is
/// enabled (missions always keep Sessions).
pub(crate) fn side_panel_available(settings: &AppSettings, surface: PanelSurface) -> bool {
    side_panel::views(surface, settings).next().is_some()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HeaderForkState {
    Enabled,
    Disabled(Option<&'static str>),
    Hidden,
}

fn header_fork_state(
    focused: Option<&DirectSessionEntry>,
    focused_secondary: bool,
) -> HeaderForkState {
    let Some(entry) = focused
        .filter(|entry| !Runtime::parse(&entry.agent_runtime).is_some_and(Runtime::is_shell))
    else {
        return HeaderForkState::Hidden;
    };
    if focused_secondary {
        return HeaderForkState::Hidden;
    }
    if !entry.native_fork {
        HeaderForkState::Disabled(None)
    } else if !entry.forkable {
        HeaderForkState::Disabled(Some(crate::i18n::text("ui.no_session_key_captured_yet")))
    } else {
        HeaderForkState::Enabled
    }
}

pub(crate) fn pane_close_behavior(runtime: Option<&str>) -> PaneCloseBehavior {
    match runtime {
        None => PaneCloseBehavior::LayoutOnly,
        Some(runtime) if Runtime::parse(runtime).is_some_and(Runtime::is_shell) => {
            PaneCloseBehavior::CloseTerminal
        }
        Some(_) => PaneCloseBehavior::ArchiveChat,
    }
}

fn archive_chat_confirm_body(label: &str, running: bool) -> String {
    if running {
        crate::i18n::tf(
            "format.is_still_running_archiving_stops_it_you_can_restore_the_chat_from_settings_arc",
            &[("label", (label).to_string())],
        )
    } else {
        crate::i18n::tf(
            "format.you_can_restore_from_settings_archived",
            &[("label", (label).to_string())],
        )
    }
}

fn pane_lifecycle_action(
    runtime: &str,
    running: bool,
    status: runner_app::ui::agent_status::StatusKind,
    disabled: bool,
    secondary: bool,
) -> Option<SessionControlKind> {
    use runner_app::ui::agent_status::StatusKind;
    if runtime == "shell"
        || disabled
        || secondary
        || matches!(status, StatusKind::Starting | StatusKind::Resuming)
    {
        None
    } else if running {
        Some(SessionControlKind::Stop)
    } else {
        Some(SessionControlKind::Resume)
    }
}

#[cfg(test)]
fn top_right_pane(node: &PaneNode) -> &PaneLeaf {
    match node {
        PaneNode::Leaf(leaf) => leaf,
        PaneNode::Split(split) => top_right_pane(match split.orientation {
            SplitOrientation::Row => &split.b,
            SplitOrientation::Column => &split.a,
        }),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PaneMenuAction {
    Rename,
    Fork,
    Pin,
    Archive,
}

/// The title menu's actions: chat panes offer Rename, Fork, Pin, and Archive
/// below the S2 Info card (#1403); terminals cannot be forked or archived.
/// A secondary pane leaves forking to the window that controls it.
fn pane_menu_actions(
    runtime: &str,
    secondary: bool,
    pinnable: bool,
    supports: impl Fn(&[&str]) -> bool,
) -> Vec<PaneMenuAction> {
    let mut actions = Vec::new();
    if supports(&["rename"]) {
        actions.push(PaneMenuAction::Rename);
    }
    if runtime != "shell" && !secondary && supports(&["catalog", "fork"]) {
        actions.push(PaneMenuAction::Fork);
    }
    if pinnable && supports(&["pin"]) {
        actions.push(PaneMenuAction::Pin);
    }
    if runtime != "shell" && supports(&["archive", "layout"]) {
        actions.push(PaneMenuAction::Archive);
    }
    actions
}

fn pane_menu_items(
    actions: &[PaneMenuAction],
    pinned: bool,
    disabled: bool,
    fork_disabled: bool,
    fork_reason: Option<&'static str>,
) -> Vec<UiMenuItem> {
    actions
        .iter()
        .enumerate()
        .map(|(index, action)| match action {
            PaneMenuAction::Rename => {
                UiMenuItem::new(crate::i18n::message("ui.rename_chat_action"))
                    .icon("pencil.svg")
                    .disabled(disabled)
            }
            PaneMenuAction::Fork => {
                let item = UiMenuItem::new(crate::i18n::message("ui.fork_chat_action"))
                    .icon("git-fork.svg")
                    .disabled(disabled || fork_disabled);
                match fork_reason {
                    Some(reason) => item.tooltip(reason),
                    None => item,
                }
            }
            PaneMenuAction::Pin => UiMenuItem::new(if pinned {
                crate::i18n::message("ui.unpin")
            } else {
                crate::i18n::message("ui.pin")
            })
            .icon(if pinned { "pin-off.svg" } else { "pin.svg" })
            .disabled(disabled),
            PaneMenuAction::Archive => UiMenuItem::new(crate::i18n::message("ui.archive"))
                .icon("archive.svg")
                .separator_before(index > 0)
                .destructive(true)
                .disabled(disabled),
        })
        .collect()
}

/// A maximized pane's measured size once its split is restored, from the
/// size measured while it fills the tab. Like the pane tree, each split first
/// gives its resize strip a fixed width and shares the rest by its sizes. The
/// measurement excludes the island's hairline border, which every pane keeps.
fn restored_pane_size(
    filled: Size<Pixels>,
    layout: &PaneLayout,
    pane_id: &str,
    zoom: f32,
    hairline: Pixels,
) -> Size<Pixels> {
    fn descend(
        node: &PaneNode,
        size: Size<Pixels>,
        pane_id: &str,
        grab: Pixels,
    ) -> Option<Size<Pixels>> {
        match node {
            PaneNode::Leaf(leaf) => (leaf.id == pane_id).then_some(size),
            PaneNode::Split(split) => {
                let total = split.sizes[0] + split.sizes[1];
                let share = |weight: f32| match split.orientation {
                    SplitOrientation::Row => Size {
                        width: (size.width - grab).max(px(0.)) * (weight / total),
                        height: size.height,
                    },
                    SplitOrientation::Column => Size {
                        width: size.width,
                        height: (size.height - grab).max(px(0.)) * (weight / total),
                    },
                };
                descend(&split.a, share(split.sizes[0]), pane_id, grab)
                    .or_else(|| descend(&split.b, share(split.sizes[1]), pane_id, grab))
            }
        }
    }
    let border = hairline * 2.;
    let outer = Size {
        width: filled.width + border,
        height: filled.height + border,
    };
    descend(
        &layout.root,
        outer,
        pane_id,
        px(runner_app::ui::work_card::ISLAND_GAP * zoom),
    )
    .map_or(filled, |restored| Size {
        width: (restored.width - border).max(px(0.)),
        height: (restored.height - border).max(px(0.)),
    })
}

pub(crate) fn pane_fractions(node: &PaneNode, pane_id: &str) -> Option<(f32, f32)> {
    match node {
        PaneNode::Leaf(leaf) => (leaf.id == pane_id).then_some((1., 1.)),
        PaneNode::Split(split) => {
            let orientation = split.orientation;
            let first = split.sizes[0] / 100.;
            let second = split.sizes[1] / 100.;
            pane_fractions(&split.a, pane_id)
                .map(|(width, height)| match orientation {
                    SplitOrientation::Row => (width * first, height),
                    SplitOrientation::Column => (width, height * first),
                })
                .or_else(|| {
                    pane_fractions(&split.b, pane_id).map(|(width, height)| match orientation {
                        SplitOrientation::Row => (width * second, height),
                        SplitOrientation::Column => (width, height * second),
                    })
                })
        }
    }
}

pub(crate) fn adjacent_pane_index(
    current: usize,
    pane_count: usize,
    direction: isize,
) -> Option<usize> {
    if pane_count < 2 || current >= pane_count {
        return None;
    }
    Some((current as isize + direction).rem_euclid(pane_count as isize) as usize)
}

#[cfg(test)]
mod files_pane_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tips_tests;
