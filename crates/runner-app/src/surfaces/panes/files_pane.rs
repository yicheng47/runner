//! Peer Files and Changes pane (#1817): per-(tab, pane) viewer/navigator
//! bundles, single opening path, hide/restore cache, standalone fallback tabs,
//! narrow single-column adaptation, and 34 px aligned pane rendering (`RTaEA`).

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    canvas, div, px, quad, rems, svg, AnyElement, App, BorderStyle, Bounds, Context, CursorStyle,
    DragMoveEvent, Entity, EntityId, FontWeight, MouseButton, PathPromptOptions, Pixels, Size,
    Window, WindowId,
};
use runner_app::ui::resize::{resize_strip, resize_strip_inset, ResizeAxis};
use runner_app::ui::{Button, ButtonVariant, IconButton, IconButtonSize};
use runner_core::app_paths::{
    normalize_checkout_path, normalize_checkout_path_lexical, normalized_checkout_starts_with,
    same_checkout_path, same_lexical_checkout_path, same_normalized_checkout_path,
};
use runner_core::pane_layout::{
    DropSide, FilesPaneNavigator, FilesPaneState, PaneApp, PaneLayout, PaneLeaf, PaneNode,
    SplitOrientation,
};
use runner_core::protocol::files::FilesRootOutcome;

use super::*;
use crate::app_settings::{clamp_file_tree_width, FILE_VIEWER_MIN};
use crate::file_links::{
    classify_file_link, decide_file_link, open_local_non_preview, open_local_terminal_decision,
    sniff_file_content, FileLinkContent, FileLinkDecision, FileLinkKind, FileLinkPanelState,
    FileLinkTarget,
};
use crate::surfaces::changes::ChangesView;
use crate::surfaces::files::badges::{checkout_badges, try_checkout_badges, BadgeConsumerKey};
use crate::surfaces::files::{
    picker, relative_in, FilesView, PeerFinderReturnCallback, PeerRootSelectCallback,
    PeerTreeFilterCallback, ShowPreview, TabActivatedCallback, UnifiedViewer, ViewedErrorCallback,
    ViewedToggledCallback, ViewerChrome,
};
use crate::surfaces::side_panel::{
    PanelCallback, PanelContext, PanelMaximizeCallback, PanelSubject, PanelSurface, PeerRootSpec,
};
use crate::theme;

/// Scoped drag payload for a peer Files pane's inner divider so side-by-side
/// Files panes never interfere with each other's resize handlers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PeerFileTreeResizeDrag {
    viewer_id: gpui::EntityId,
}

impl Render for PeerFileTreeResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(1.)).h(px(1.))
    }
}

pub(crate) struct PeerFilesBundle {
    pub(crate) viewer: Entity<UnifiedViewer>,
    pub(crate) files: Option<Entity<FilesView>>,
    pub(crate) changes: Option<Entity<ChangesView>>,
    pub(crate) narrow_show_navigator: bool,
    pub(crate) pane_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl PeerFilesBundle {
    fn new(context: PanelContext, cx: &mut App) -> Self {
        let viewer = cx.new(|cx| UnifiedViewer::new(context, cx));
        Self {
            viewer,
            files: None,
            changes: None,
            narrow_show_navigator: false,
            pane_bounds: Rc::default(),
        }
    }

    fn deactivate(&self, cx: &mut App) {
        if let Some(files) = &self.files {
            files.update(cx, |v, cx| v.set_shown(false, cx));
        }
        if let Some(changes) = &self.changes {
            changes.update(cx, |v, cx| v.set_shown(false, cx));
        }
        self.viewer
            .update(cx, |v, cx| v.set_shown(false, false, false, cx));
    }

    fn ensure_files(&mut self, context: &PanelContext, cx: &mut App) -> Entity<FilesView> {
        if let Some(files) = &self.files {
            return files.clone();
        }
        let viewer = self.viewer.clone();
        let ctx_clone = context.clone();
        let files = cx.new(|cx| FilesView::new(ctx_clone, viewer, cx));
        self.files = Some(files.clone());
        files
    }

    fn ensure_changes(&mut self, context: &PanelContext, cx: &mut App) -> Entity<ChangesView> {
        if let Some(changes) = &self.changes {
            return changes.clone();
        }
        let viewer = self.viewer.clone();
        let ctx_clone = context.clone();
        let changes = cx.new(|cx| ChangesView::new(ctx_clone, viewer, cx));
        self.changes = Some(changes.clone());
        changes
    }

    fn update_context(&self, context: &PanelContext, cx: &mut App) {
        self.viewer
            .update(cx, |v, cx| v.set_context(context.clone(), cx));
        if let Some(files) = &self.files {
            files.update(cx, |v, cx| v.set_context(context.clone(), cx));
        }
        if let Some(changes) = &self.changes {
            changes.update(cx, |v, cx| v.set_context(context.clone(), cx));
        }
    }

    fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.viewer.read(cx).contains_focus(window, cx)
            || self
                .files
                .as_ref()
                .is_some_and(|f| f.read(cx).contains_focus(window, cx))
            || self
                .changes
                .as_ref()
                .is_some_and(|c| c.read(cx).contains_focus(window, cx))
    }

    /// True only when the requested navigator column is visible (not hidden
    /// behind `tree_hidden` or narrow document-only mode) AND holds GPUI focus.
    fn navigator_contains_focus(
        &self,
        navigator: FilesPaneNavigator,
        window: &Window,
        cx: &App,
    ) -> bool {
        let viewer = self.viewer.read(cx);
        if viewer.tree_hidden && viewer.has_tabs() {
            return false;
        }
        match navigator {
            FilesPaneNavigator::Files => self
                .files
                .as_ref()
                .is_some_and(|f| f.read(cx).contains_focus(window, cx)),
            FilesPaneNavigator::Changes => self
                .changes
                .as_ref()
                .is_some_and(|c| c.read(cx).contains_focus(window, cx)),
        }
    }

    fn review_count(&self, cx: &App) -> Option<usize> {
        self.files
            .as_ref()
            .and_then(|f| f.read(cx).fresh_review_count())
            .or_else(|| self.viewer.read(cx).fresh_review_count())
    }

    fn is_git(&self, cx: &App) -> Option<bool> {
        self.changes
            .as_ref()
            .and_then(|c| c.read(cx).changes_root_is_git())
            .or_else(|| {
                self.files
                    .as_ref()
                    .and_then(|f| f.read(cx).changes_root_is_git())
            })
            .or_else(|| self.viewer.read(cx).changes_root_is_git())
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.changes
            .as_ref()
            .and_then(|c| c.read(cx).fresh_dirty_changes())
            .or_else(|| {
                self.files
                    .as_ref()
                    .and_then(|f| f.read(cx).fresh_dirty_changes())
            })
            .or_else(|| self.viewer.read(cx).fresh_dirty_changes())
            .unwrap_or_else(|| {
                self.files
                    .as_ref()
                    .is_some_and(|f| f.read(cx).has_dirty_changes())
                    || self
                        .changes
                        .as_ref()
                        .is_some_and(|c| c.read(cx).has_dirty_changes())
                    || self.viewer.read(cx).has_dirty_changes()
            })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HiddenSiblingAnchor {
    pub(crate) sibling_pane_id: String,
    pub(crate) side: DropSide,
    pub(crate) sizes: [f32; 2],
}

pub(crate) struct HiddenPeerFiles {
    pub(crate) tree_filter: Option<String>,
    pub(crate) navigator: FilesPaneNavigator,
    pub(crate) bundle: PeerFilesBundle,
    pub(crate) anchor: Option<HiddenSiblingAnchor>,
}

#[derive(Clone, Debug)]
struct PeerLinkProbe {
    canonical: Option<PathBuf>,
    size: Option<u64>,
    content: FileLinkContent,
}

struct PeerLinkHover {
    path: PathBuf,
    since: Instant,
    probe: Option<PeerLinkProbe>,
}

#[cfg(test)]
pub(crate) struct PeerOpenGateHandle {
    release: Option<futures::channel::oneshot::Sender<()>>,
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    completed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
impl PeerOpenGateHandle {
    pub(crate) fn new_pair() -> (Self, PendingPeerGate) {
        let (tx, rx) = futures::channel::oneshot::channel();
        let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handle = Self {
            release: Some(tx),
            entered: std::sync::Arc::clone(&entered),
            completed: std::sync::Arc::clone(&completed),
        };
        let pending = PendingPeerGate {
            rx,
            entered,
            completed,
        };
        (handle, pending)
    }

    pub(crate) fn is_entered(&self) -> bool {
        self.entered.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn is_completed(&self) -> bool {
        self.completed.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn release(&mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(());
        }
    }
}

#[cfg(test)]
pub(crate) struct PendingPeerGate {
    pub(crate) rx: futures::channel::oneshot::Receiver<()>,
    pub(crate) entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) completed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Default)]
pub(crate) struct PeerFilesManager {
    pub(crate) window_handle: Option<gpui::AnyWindowHandle>,
    pub(crate) bundles: HashMap<PaneKey, PeerFilesBundle>,
    pub(crate) hidden: HashMap<(String, PathBuf), HiddenPeerFiles>,
    pub(crate) fallback_tabs: HashMap<(String, PathBuf), String>,
    pub(crate) last_active_session_by_tab: HashMap<String, String>,
    pub(crate) invoking_session_by_pane: HashMap<PaneKey, String>,
    pub(crate) open_seq: u64,
    link_hover: Option<PeerLinkHover>,
    link_waiter: Option<ShowPreview>,
    #[cfg(test)]
    pub(crate) next_choose_folder: Option<Option<PathBuf>>,
    #[cfg(test)]
    next_open_resolve_gate: Option<PendingPeerGate>,
    #[cfg(test)]
    next_link_probe_gate: Option<PendingPeerGate>,
}

impl PeerFilesManager {
    pub(crate) fn with_window(handle: gpui::AnyWindowHandle) -> Self {
        Self {
            window_handle: Some(handle),
            ..Self::default()
        }
    }

    pub(crate) fn bump_open_seq(&mut self) -> u64 {
        self.open_seq = self.open_seq.wrapping_add(1);
        self.open_seq
    }

    #[cfg(test)]
    pub(crate) fn stage_open_resolve_gate(&mut self) -> PeerOpenGateHandle {
        let (tx, rx) = futures::channel::oneshot::channel();
        let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.next_open_resolve_gate = Some(PendingPeerGate {
            rx,
            entered: std::sync::Arc::clone(&entered),
            completed: std::sync::Arc::clone(&completed),
        });
        PeerOpenGateHandle {
            release: Some(tx),
            entered,
            completed,
        }
    }

    #[cfg(test)]
    pub(crate) fn stage_link_probe_gate(&mut self) -> PeerOpenGateHandle {
        let (tx, rx) = futures::channel::oneshot::channel();
        let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.next_link_probe_gate = Some(PendingPeerGate {
            rx,
            entered: std::sync::Arc::clone(&entered),
            completed: std::sync::Arc::clone(&completed),
        });
        PeerOpenGateHandle {
            release: Some(tx),
            entered,
            completed,
        }
    }

    #[cfg(test)]
    pub(crate) fn view(&self, tab_id: &str, pane_id: &str) -> Option<Entity<FilesView>> {
        self.bundles
            .get(&PaneKey::new(tab_id, pane_id))
            .and_then(|b| b.files.clone())
    }

    #[cfg(test)]
    pub(crate) fn changes_view(&self, tab_id: &str, pane_id: &str) -> Option<Entity<ChangesView>> {
        self.bundles
            .get(&PaneKey::new(tab_id, pane_id))
            .and_then(|b| b.changes.clone())
    }

    #[cfg(test)]
    pub(crate) fn viewer(&self, tab_id: &str, pane_id: &str) -> Option<Entity<UnifiedViewer>> {
        self.bundles
            .get(&PaneKey::new(tab_id, pane_id))
            .map(|b| b.viewer.clone())
    }

    pub(crate) fn deactivate_except(
        &mut self,
        active_tab: Option<&str>,
        active_maximized_pane: Option<&str>,
        cx: &mut App,
    ) {
        for (key, bundle) in &self.bundles {
            let visible = active_tab == Some(key.tab_id.as_str())
                && active_maximized_pane.is_none_or(|max| max == key.pane_id.as_str());
            if !visible {
                bundle.deactivate(cx);
            }
        }
    }

    pub(crate) fn prune_for_tabs(&mut self, tabs: &[PaneLayout], cx: &mut App) {
        let mut live_files_keys = std::collections::HashSet::new();
        let mut live_tabs = std::collections::HashSet::new();
        for tab in tabs {
            live_tabs.insert(tab.id.as_str());
            for leaf in tab.root.leaves() {
                if leaf.files_app().is_some() {
                    live_files_keys.insert(PaneKey::new(&tab.id, &leaf.id));
                }
            }
        }
        let stale_keys: Vec<PaneKey> = self
            .bundles
            .keys()
            .filter(|key| !live_files_keys.contains(*key))
            .cloned()
            .collect();
        for key in stale_keys {
            if let Some(bundle) = self.bundles.remove(&key) {
                bundle.deactivate(cx);
            }
        }
        let stale_hidden: Vec<(String, PathBuf)> = self
            .hidden
            .keys()
            .filter(|(tab_id, _)| !live_tabs.contains(tab_id.as_str()))
            .cloned()
            .collect();
        for key in stale_hidden {
            if let Some(hidden) = self.hidden.remove(&key) {
                hidden.bundle.deactivate(cx);
            }
        }
        self.fallback_tabs.retain(|(source_tab, _), fallback_tab| {
            live_tabs.contains(source_tab.as_str()) && live_tabs.contains(fallback_tab.as_str())
        });
        self.last_active_session_by_tab
            .retain(|tab_id, _| live_tabs.contains(tab_id.as_str()));
        self.invoking_session_by_pane
            .retain(|key, _| live_files_keys.contains(key));
    }

    pub(crate) fn release_all(&mut self, window_id: WindowId, cx: &mut App) {
        for (_, bundle) in self.bundles.drain() {
            bundle.deactivate(cx);
        }
        for (_, hidden) in self.hidden.drain() {
            hidden.bundle.deactivate(cx);
        }
        self.fallback_tabs.clear();
        self.last_active_session_by_tab.clear();
        self.invoking_session_by_pane.clear();
        if let Some(badges) = try_checkout_badges(cx) {
            badges.update(cx, |service, cx| service.release_window(window_id, cx));
        }
    }

    pub(crate) fn record_active_session(&mut self, tab_id: &str, session_id: &str) {
        self.last_active_session_by_tab
            .insert(tab_id.to_owned(), session_id.to_owned());
    }

    pub(crate) fn forget_hidden(&mut self, tab_id: &str, root: &Path, cx: &mut App) {
        let norm = normalize_checkout_path(root);
        let matches: Vec<(String, PathBuf)> = self
            .hidden
            .keys()
            .filter(|(t, r)| t == tab_id && same_checkout_path(r, &norm))
            .cloned()
            .collect();
        for key in matches {
            if let Some(hidden) = self.hidden.remove(&key) {
                hidden.bundle.deactivate(cx);
            }
        }
    }

    pub(crate) fn take_hidden(&mut self, tab_id: &str, root: &Path) -> Option<HiddenPeerFiles> {
        let norm = normalize_checkout_path(root);
        let key = self
            .hidden
            .keys()
            .find(|(t, r)| t == tab_id && same_checkout_path(r, &norm))
            .cloned()?;
        self.hidden.remove(&key)
    }

    pub(crate) fn contains_focus(
        &self,
        tab_id: &str,
        pane_id: &str,
        window: &Window,
        cx: &App,
    ) -> bool {
        self.bundles
            .get(&PaneKey::new(tab_id, pane_id))
            .is_some_and(|bundle| bundle.contains_focus(window, cx))
    }

    pub(crate) fn navigator_contains_focus(
        &self,
        tab_id: &str,
        pane_id: &str,
        navigator: FilesPaneNavigator,
        window: &Window,
        cx: &App,
    ) -> bool {
        self.bundles
            .get(&PaneKey::new(tab_id, pane_id))
            .is_some_and(|bundle| bundle.navigator_contains_focus(navigator, window, cx))
    }

    pub(crate) fn close_active_document_tab(
        &self,
        tab_id: &str,
        pane_id: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(bundle) = self.bundles.get(&PaneKey::new(tab_id, pane_id)) else {
            return false;
        };
        let active = bundle.viewer.read(cx).tabs.active_index();
        if let Some(index) = active {
            bundle
                .viewer
                .update(cx, |viewer, cx| viewer.close_tab(index, window, cx));
            true
        } else {
            false
        }
    }

    pub(crate) fn focus_pane_contents(
        &self,
        tab_id: &str,
        pane_id: &str,
        navigator: FilesPaneNavigator,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(bundle) = self.bundles.get(&PaneKey::new(tab_id, pane_id)) else {
            return false;
        };
        match navigator {
            FilesPaneNavigator::Files => {
                if let Some(files) = &bundle.files {
                    files.update(cx, |view, cx| view.focus_tree(window, cx));
                    return true;
                }
            }
            FilesPaneNavigator::Changes => {
                if let Some(changes) = &bundle.changes {
                    changes.update(cx, |view, cx| view.focus_default(window, cx));
                    return true;
                }
            }
        }
        if bundle.viewer.read(cx).has_tabs() {
            bundle
                .viewer
                .update(cx, |viewer, cx| viewer.focus_active(window, cx));
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum PeerFilesOrigin {
    /// New Tab launcher (`⌘N` or single-pane empty tab).
    NewTabLauncher {
        empty_tab_id: Option<String>,
        project_id: Option<String>,
        cwd: Option<PathBuf>,
    },
    /// Split launcher inside an existing multi-pane tab.
    SplitLauncher {
        tab_id: String,
        pane_id: String,
        cwd: Option<PathBuf>,
    },
    /// Session pane chip, Split menu, terminal link, or keyboard/palette command.
    TabPane {
        tab_id: String,
        source_pane_id: String,
        from_click: bool,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum PeerFilesIntent {
    ShowFiles,
    ShowChanges {
        force_uncommitted: bool,
    },
    SearchFiles,
    Toggle,
    OpenLink {
        target: FileLinkTarget,
        canonical: PathBuf,
    },
}

#[derive(Clone, Debug)]
struct ResolvedDestination {
    root: PathBuf,
    tree_filter: Option<String>,
    is_git: bool,
    outcome: Option<FilesRootOutcome>,
}

fn find_sibling_anchor(root: &PaneNode, target_pane_id: &str) -> Option<HiddenSiblingAnchor> {
    match root {
        PaneNode::Leaf(_) => None,
        PaneNode::Split(split) => {
            if let PaneNode::Leaf(a) = &*split.a
                && a.id == target_pane_id
            {
                if let PaneNode::Leaf(b) = &*split.b {
                    let side = match split.orientation {
                        SplitOrientation::Row => DropSide::Left,
                        SplitOrientation::Column => DropSide::Up,
                    };
                    return Some(HiddenSiblingAnchor {
                        sibling_pane_id: b.id.clone(),
                        side,
                        sizes: split.sizes,
                    });
                }
                return None;
            }
            if let PaneNode::Leaf(b) = &*split.b
                && b.id == target_pane_id
            {
                if let PaneNode::Leaf(a) = &*split.a {
                    let side = match split.orientation {
                        SplitOrientation::Row => DropSide::Right,
                        SplitOrientation::Column => DropSide::Down,
                    };
                    return Some(HiddenSiblingAnchor {
                        sibling_pane_id: a.id.clone(),
                        side,
                        sizes: split.sizes,
                    });
                }
                return None;
            }
            find_sibling_anchor(&split.a, target_pane_id)
                .or_else(|| find_sibling_anchor(&split.b, target_pane_id))
        }
    }
}

fn anchor_fits(
    sibling_bounds: Option<Size<Pixels>>,
    anchor: &HiddenSiblingAnchor,
    zoom: f32,
) -> bool {
    let orientation = anchor.side.orientation();
    if !matches!(
        split_decision(sibling_bounds, orientation, zoom),
        SplitDecision::Allowed
    ) {
        return false;
    }
    let Some(bounds) = sibling_bounds else {
        return true;
    };
    let total = anchor.sizes[0] + anchor.sizes[1];
    if !total.is_finite() || total <= 0. {
        return false;
    }
    let first = anchor.sizes[0] / total;
    let second = anchor.sizes[1] / total;
    match orientation {
        SplitOrientation::Row => {
            let w = f32::from(bounds.width);
            let floor = MIN_SPLIT_PANE_WIDTH * zoom;
            w * first >= floor && w * second >= floor
        }
        SplitOrientation::Column => {
            let h = f32::from(bounds.height);
            let floor = MIN_SPLIT_PANE_HEIGHT * zoom;
            h * first >= floor && h * second >= floor
        }
    }
}

fn probe_peer_link(path: &Path, sniff_unknown: bool) -> PeerLinkProbe {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.is_file());
    let size = meta.as_ref().map(|meta| meta.len());
    let canonical = meta.as_ref().and_then(|_| {
        path.canonicalize()
            .ok()
            .filter(|resolved| resolved.is_file())
            .map(|resolved| normalize_checkout_path(&resolved))
    });
    let content = if sniff_unknown
        && meta.is_some()
        && matches!(classify_file_link(path), FileLinkKind::Unknown)
    {
        sniff_file_content(path)
    } else {
        FileLinkContent::Unknown
    };
    PeerLinkProbe {
        canonical,
        size,
        content,
    }
}

fn effective_navigator_for_settings(
    preferred: FilesPaneNavigator,
    files_enabled: bool,
    changes_enabled: bool,
    is_git: Option<bool>,
) -> Option<FilesPaneNavigator> {
    let changes_avail = changes_enabled && is_git != Some(false);
    match preferred {
        FilesPaneNavigator::Files => {
            if files_enabled {
                Some(FilesPaneNavigator::Files)
            } else if changes_avail {
                Some(FilesPaneNavigator::Changes)
            } else {
                None
            }
        }
        FilesPaneNavigator::Changes => {
            if changes_avail {
                Some(FilesPaneNavigator::Changes)
            } else if files_enabled {
                Some(FilesPaneNavigator::Files)
            } else {
                None
            }
        }
    }
}

#[derive(Clone, Debug)]
enum OpenOriginCheck {
    NewTabLauncher {
        empty_tab_id: Option<String>,
        launcher_entity_id: Option<EntityId>,
        expected_nav_gen: Option<u64>,
        expected_project_id: Option<String>,
        expected_cwd: Option<PathBuf>,
    },
    SplitLauncher {
        tab_id: String,
        pane_id: String,
        launcher_entity_id: Option<EntityId>,
        expected_nav_gen: Option<u64>,
        expected_cwd: Option<PathBuf>,
    },
    TabPane {
        tab_id: String,
        source_pane_id: String,
        expected_session_id: Option<String>,
        is_drawer_shell: bool,
        expected_files_root: Option<PathBuf>,
        expected_source_path: Option<PathBuf>,
    },
}

#[derive(Clone, Debug)]
struct OpenPeerGuard {
    seq: u64,
    host_epoch: u64,
    check: OpenOriginCheck,
}

impl NativeRoot {
    pub(crate) fn files_pane_selected_folder(state: &FilesPaneState) -> PathBuf {
        match state.tree_filter.as_deref().filter(|s| !s.is_empty()) {
            Some(rel) => state.root.join(rel),
            None => state.root.clone(),
        }
    }

    pub(crate) fn tab_project_id(&self, layout: &PaneLayout, cx: &App) -> Option<String> {
        if self.remote_client.is_active() {
            return layout.parent_id.clone();
        }
        let nodes = &self.app_store.read(cx).nodes;
        if let Some(node) = nodes.iter().find(|node| node.id == layout.id) {
            return crate::surfaces::sidebar::node_project_id(nodes, node);
        }
        let parent_id = layout.parent_id.as_deref()?;
        if let Some(parent_node) = nodes.iter().find(|node| node.id == parent_id) {
            return crate::surfaces::sidebar::node_project_id(nodes, parent_node);
        }
        None
    }

    /// Zero-filesystem-I/O cached session cwd (reads `AppStore::terminal_labels`,
    /// updated off paint in the terminal wake loop, falling back to launch cwd).
    pub(crate) fn cached_session_cwd(&self, session_id: &str, cx: &App) -> Option<String> {
        let live = self
            .app_store
            .read(cx)
            .live_terminal_cwd(session_id)
            .map(Path::to_path_buf);
        crate::surfaces::start_chat::shell_start_cwd(
            live,
            self.session_entry(session_id, cx)
                .and_then(|entry| entry.cwd.as_deref()),
        )
    }

    pub(crate) fn is_passive_local_tab(&self, layout: &PaneLayout, cx: &App) -> bool {
        self.remote_client.is_local()
            && (self.tab_control_bar_spec(layout, cx).is_some()
                || self.tab_any_secondary(layout).is_some())
    }

    pub(crate) fn peer_files_context(
        &self,
        tab_id: &str,
        pane_id: &str,
        project_id: Option<String>,
        state: &FilesPaneState,
    ) -> PanelContext {
        PanelContext {
            subject: PanelSubject::PeerPane {
                tab_id: tab_id.to_owned(),
                pane_id: pane_id.to_owned(),
            },
            surface: PanelSurface::Chat,
            cwd: Some(state.root.to_string_lossy().into_owned()),
            project: project_id,
            remote: false,
            following: None,
            peer_root: Some(PeerRootSpec {
                root: state.root.clone(),
                tree_filter: state.tree_filter.clone(),
            }),
        }
    }

    pub(crate) fn project_node_id_for(&self, project_id: Option<&str>, cx: &App) -> Option<String> {
        let project_id = project_id?;
        self.app_store
            .read(cx)
            .nodes
            .iter()
            .find(|node| {
                node.node_type == runner_core::protocol::node::NodeType::Project
                    && node.ref_id.as_deref() == Some(project_id)
            })
            .map(|node| node.id.clone())
    }

    pub(crate) fn project_cwd_for(&self, project_id: Option<&str>, cx: &App) -> Option<PathBuf> {
        let project_id = project_id?;
        self.app_store
            .read(cx)
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .and_then(|project| project.cwd.as_deref())
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
            .map(PathBuf::from)
    }

    fn pane_source_path_inner(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        cached_only: bool,
        cx: &App,
    ) -> Option<PathBuf> {
        let leaf = layout.leaf(pane_id)?;
        if let Some(files) = leaf.files_app() {
            return Some(Self::files_pane_selected_folder(files));
        }
        let read_session_cwd = |session_id: &str| {
            if cached_only {
                self.cached_session_cwd(session_id, cx)
            } else {
                self.session_start_cwd(session_id, cx)
            }
            .filter(|s| !s.trim().is_empty())
        };
        let tab_project = self.tab_project_id(layout, cx);
        if let Some(session_id) = leaf.session_id.as_deref() {
            if let Some(cwd) = read_session_cwd(session_id) {
                return Some(PathBuf::from(cwd));
            }
            let project_id = self
                .session_entry(session_id, cx)
                .and_then(|entry| entry.project_id.as_deref())
                .or(tab_project.as_deref());
            return self.project_cwd_for(project_id, cx);
        }
        let pane_key = PaneKey::new(&layout.id, pane_id);
        if let Some(cwd) = self.launcher_files_cwd(Some(&pane_key), cx) {
            return Some(cwd);
        }
        if let Some(cwd) = self.panes.split_source_cwd.get(&pane_key) {
            return Some(cwd.clone());
        }
        // Fallback for an unmounted split launcher: inherit from a sibling session or Files pane.
        for sibling in layout.root.leaves() {
            if sibling.id == pane_id {
                continue;
            }
            if let Some(session_id) = sibling.session_id.as_deref() {
                if let Some(cwd) = read_session_cwd(session_id) {
                    return Some(PathBuf::from(cwd));
                }
            }
            if let Some(files) = sibling.files_app() {
                return Some(Self::files_pane_selected_folder(files));
            }
        }
        self.project_cwd_for(tab_project.as_deref(), cx)
    }

    /// Resolves the raw folder path for a pane in `layout` (action/command path).
    pub(crate) fn pane_source_path(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        cx: &App,
    ) -> Option<PathBuf> {
        self.pane_source_path_inner(layout, pane_id, false, cx)
    }

    /// Zero-filesystem-I/O source path lookup for render/paint paths.
    pub(crate) fn pane_source_path_cached(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        cx: &App,
    ) -> Option<PathBuf> {
        self.pane_source_path_inner(layout, pane_id, true, cx)
    }

    pub(crate) fn find_open_files_pane_for_checkout<'a>(
        layout: &'a PaneLayout,
        checkout_top: &Path,
    ) -> Option<&'a PaneLeaf> {
        layout.root.leaves().into_iter().find(|leaf| {
            leaf.files_app()
                .is_some_and(|state| same_checkout_path(&state.root, checkout_top))
        })
    }

    /// Zero-filesystem-I/O paint-time lookup against a normalized checkout top.
    pub(crate) fn find_open_files_pane_for_checkout_normalized<'a>(
        layout: &'a PaneLayout,
        normalized_checkout_top: &Path,
    ) -> Option<&'a PaneLeaf> {
        layout.root.leaves().into_iter().find(|leaf| {
            leaf.files_app().is_some_and(|state| {
                same_lexical_checkout_path(&state.root, normalized_checkout_top)
            })
        })
    }

    /// Synchronizes all visible local badge consumers (visible session & Files
    /// panes on active tab + visible launchers, respecting maximized siblings)
    /// with the shared per-app `CheckoutBadgeService`, with zero FS I/O in paint.
    pub(crate) fn sync_window_badge_consumers(&self, window: &Window, cx: &mut App) {
        let window_id = window.window_handle().window_id();
        let settings = self.settings(cx);
        let changes_enabled = self.remote_client.is_local() && settings.changes_view;
        let mut active = Vec::new();
        let owner = self.composition.entity_id();
        if changes_enabled {
            if self.route == AppRoute::Chat
                && let Some(layout) = self.tabs.active()
            {
                let maximized_pane_id = self
                    .panes
                    .maximized_leaf(layout)
                    .map(|leaf| leaf.id.as_str());
                for leaf in layout.root.leaves() {
                    if maximized_pane_id.is_some_and(|max| max != leaf.id.as_str()) {
                        continue;
                    }
                    let is_source = leaf.session_id.is_some() || leaf.files_app().is_some();
                    if is_source
                        && let Some(path) = self.pane_source_path_cached(layout, &leaf.id, cx)
                    {
                        active.push((
                            BadgeConsumerKey::Pane {
                                window_id,
                                tab_id: layout.id.clone(),
                                pane_id: leaf.id.clone(),
                            },
                            owner,
                            path,
                        ));
                    }
                }
            }
            self.collect_visible_launcher_badge_consumers(window_id, owner, &mut active, cx);
        }
        if active.is_empty() {
            let Some(badges) = try_checkout_badges(cx) else {
                return;
            };
            if !badges.read(cx).has_consumers_for_window(window_id) {
                return;
            }
            badges.update(cx, |service, cx| {
                service.release_window(window_id, cx);
            });
            return;
        }
        let client = self.app_store.read(cx).client.clone();
        let badges = checkout_badges(&client, cx);
        badges.update(cx, |service, cx| {
            service.sync_window_consumers(window_id, changes_enabled, active, cx);
        });
    }

    /// Pure memory lookup during paint for a session pane's amber dirty chip:
    /// returns `Some((count, checkout_top))` only when Changes is enabled,
    /// `count > 0`, and no open Files pane for that checkout exists in `layout`.
    pub(crate) fn session_pane_dirty_chip(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        window: &Window,
        cx: &App,
    ) -> Option<(usize, PathBuf)> {
        if !self.remote_client.is_local() || !self.settings(cx).changes_view {
            return None;
        }
        let badges = try_checkout_badges(cx)?;
        let service = badges.read(cx);
        let key = BadgeConsumerKey::Pane {
            window_id: window.window_handle().window_id(),
            tab_id: layout.id.clone(),
            pane_id: pane_id.to_owned(),
        };
        let checkout_top = service.checkout_top(&key)?;
        if Self::find_open_files_pane_for_checkout_normalized(layout, checkout_top).is_some() {
            return None;
        }
        let count = service.review_count(&key).filter(|&n| n > 0)?;
        Some((count, checkout_top.to_path_buf()))
    }

    /// Pure memory lookup for a pane's known dirty review count (used by the
    /// Split menu's Files/Changes badge regardless of whether a Files pane is open).
    pub(crate) fn pane_review_count(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        window: &Window,
        cx: &App,
    ) -> Option<usize> {
        if !self.remote_client.is_local() || !self.settings(cx).changes_view {
            return None;
        }
        let key = BadgeConsumerKey::Pane {
            window_id: window.window_handle().window_id(),
            tab_id: layout.id.clone(),
            pane_id: pane_id.to_owned(),
        };
        if let Some(badges) = try_checkout_badges(cx) {
            let service = badges.read(cx);
            if let Some(count) = service.review_count(&key) {
                return (count > 0).then_some(count);
            }
            if let Some(files) = layout.leaf(pane_id).and_then(PaneLeaf::files_app)
                && let Some(count) = service.review_count_for_checkout(&files.root)
            {
                return (count > 0).then_some(count);
            }
        }
        self.peer_files
            .bundles
            .get(&PaneKey::new(&layout.id, pane_id))
            .and_then(|bundle| bundle.review_count(cx))
            .filter(|&n| n > 0)
    }

    /// Pure memory lookup for whether a pane's source location is known Git.
    pub(crate) fn pane_source_is_git(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        window: Option<&Window>,
        cx: &App,
    ) -> Option<bool> {
        if let Some(bundle) = self
            .peer_files
            .bundles
            .get(&PaneKey::new(&layout.id, pane_id))
            && let Some(is_git) = bundle.is_git(cx)
        {
            return Some(is_git);
        }
        let badges = try_checkout_badges(cx)?;
        let service = badges.read(cx);
        let window_id = window
            .map(|w| w.window_handle().window_id())
            .or_else(|| self.peer_files.window_handle.map(|h| h.window_id()));
        if let Some(window_id) = window_id {
            let key = BadgeConsumerKey::Pane {
                window_id,
                tab_id: layout.id.clone(),
                pane_id: pane_id.to_owned(),
            };
            if let Some(is_git) = service.is_git(&key) {
                return Some(is_git);
            }
        }
        None
    }

    /// Unified availability for palette and keyboard shortcuts on live chat &
    /// terminal tabs (and New Tab / Split launchers). Remote chat/terminal tabs
    /// return all `false`.
    pub(crate) fn live_chat_files_availability(
        &self,
        window: Option<&Window>,
        cx: &App,
    ) -> side_panel::RightSidebarAvailability {
        if !self.remote_client.is_local() {
            return Default::default();
        }
        let settings = self.settings(cx);
        if !settings.files_view && !settings.changes_view {
            return Default::default();
        }
        // New Tab launcher page (`AppRoute::Launcher` or single-pane empty tab)
        if !self.setup_visible(cx)
            && (self.launcher_page_visible()
                || (self.route == AppRoute::Chat
                    && start_surface_visible(self.front_page_layout())))
        {
            let pane_key = self
                .front_page_layout()
                .filter(|layout| start_surface_visible(Some(layout)))
                .map(|layout| PaneKey::new(&layout.id, &layout.focused_pane_id));
            let (files_avail, changes_avail) =
                self.launcher_files_availability(pane_key.as_ref(), cx);
            return side_panel::RightSidebarAvailability {
                toggle: false,
                toggle_is_files_pane: false,
                show_files: files_avail,
                show_changes: changes_avail,
                show_sessions: false,
                search_files: false,
            };
        }
        if self.route != AppRoute::Chat {
            return Default::default();
        }
        let Some(layout) = self.tabs.active() else {
            return Default::default();
        };
        let focused_pane_id = &layout.focused_pane_id;
        // Split launcher focused inside a multi-pane tab
        if layout.focused_leaf().is_some_and(PaneLeaf::is_empty) {
            let pane_key = PaneKey::new(&layout.id, focused_pane_id);
            let (files_avail, changes_avail) =
                self.launcher_files_availability(Some(&pane_key), cx);
            let toggle = !layout.is_app_only() && (files_avail || changes_avail);
            return side_panel::RightSidebarAvailability {
                toggle,
                toggle_is_files_pane: toggle,
                show_files: files_avail,
                show_changes: changes_avail,
                show_sessions: false,
                search_files: files_avail,
            };
        }
        let known_git = self.pane_source_is_git(layout, focused_pane_id, window, cx);
        let show_files = settings.files_view;
        let show_changes = settings.changes_view && known_git != Some(false);
        let toggle = !layout.is_app_only() && (show_files || show_changes);
        side_panel::RightSidebarAvailability {
            toggle,
            toggle_is_files_pane: toggle,
            show_files,
            show_changes,
            show_sessions: false,
            search_files: show_files,
        }
    }

    // ── Single Opening Path ────────────────────────────────────────────

    pub(crate) fn open_peer_files_from_command(
        &mut self,
        intent: PeerFilesIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_client.is_local() || self.route == AppRoute::Settings {
            return;
        }
        // Check focused launcher first (New Tab or Split launcher).
        if !self.setup_visible(cx)
            && (self.launcher_page_visible()
                || (self.route == AppRoute::Chat
                    && start_surface_visible(self.front_page_layout())))
        {
            if matches!(
                intent,
                PeerFilesIntent::Toggle | PeerFilesIntent::SearchFiles
            ) {
                return;
            }
            let empty_tab_id = self
                .front_page_layout()
                .filter(|layout| start_surface_visible(Some(layout)))
                .map(|layout| layout.id.clone());
            let pane_key = self
                .front_page_layout()
                .filter(|layout| start_surface_visible(Some(layout)))
                .map(|layout| PaneKey::new(&layout.id, &layout.focused_pane_id));
            let (files_avail, changes_avail) =
                self.launcher_files_availability(pane_key.as_ref(), cx);
            let allowed = match &intent {
                PeerFilesIntent::ShowFiles => files_avail,
                PeerFilesIntent::ShowChanges { .. } => changes_avail,
                _ => false,
            };
            if !allowed {
                return;
            }
            let (project_id, cwd) = self.launcher_files_target(pane_key.as_ref(), cx);
            self.open_peer_files(
                PeerFilesOrigin::NewTabLauncher {
                    empty_tab_id,
                    project_id,
                    cwd,
                },
                intent,
                window,
                cx,
            );
            return;
        }
        if self.route != AppRoute::Chat {
            return;
        }
        let Some(layout) = self.tabs.active().cloned() else {
            return;
        };
        let focused_pane_id = layout.focused_pane_id.clone();
        if layout.focused_leaf().is_some_and(PaneLeaf::is_empty) {
            let pane_key = PaneKey::new(&layout.id, &focused_pane_id);
            let (files_avail, changes_avail) =
                self.launcher_files_availability(Some(&pane_key), cx);
            let allowed = match &intent {
                PeerFilesIntent::ShowFiles | PeerFilesIntent::SearchFiles => files_avail,
                PeerFilesIntent::ShowChanges { .. } => changes_avail,
                PeerFilesIntent::Toggle => files_avail || changes_avail,
                PeerFilesIntent::OpenLink { .. } => files_avail,
            };
            if !allowed {
                return;
            }
            let (_, cwd) = self.launcher_files_target(Some(&pane_key), cx);
            self.open_peer_files(
                PeerFilesOrigin::SplitLauncher {
                    tab_id: layout.id,
                    pane_id: focused_pane_id,
                    cwd,
                },
                intent,
                window,
                cx,
            );
            return;
        }
        self.open_peer_files(
            PeerFilesOrigin::TabPane {
                tab_id: layout.id,
                source_pane_id: focused_pane_id,
                from_click: false,
            },
            intent,
            window,
            cx,
        );
    }

    fn capture_open_peer_guard(
        &self,
        origin: &PeerFilesOrigin,
        seq: u64,
        is_drawer_shell: bool,
        drawer_session_id: Option<String>,
        cx: &App,
    ) -> OpenPeerGuard {
        let check = match origin {
            PeerFilesOrigin::NewTabLauncher {
                empty_tab_id,
                project_id,
                cwd,
            } => {
                let pane_key = empty_tab_id.as_ref().and_then(|tid| {
                    self.tabs
                        .tabs()
                        .iter()
                        .find(|t| &t.id == tid)
                        .map(|t| PaneKey::new(&t.id, &t.focused_pane_id))
                });
                let snap = self.launcher_guard_snapshot(pane_key.as_ref(), cx);
                OpenOriginCheck::NewTabLauncher {
                    empty_tab_id: empty_tab_id.clone(),
                    launcher_entity_id: snap.as_ref().map(|s| s.entity_id),
                    expected_nav_gen: snap.as_ref().map(|s| s.nav_gen),
                    expected_project_id: snap
                        .as_ref()
                        .map(|s| s.project_id.clone())
                        .unwrap_or_else(|| project_id.clone()),
                    expected_cwd: snap
                        .as_ref()
                        .map(|s| s.cwd.clone())
                        .unwrap_or_else(|| cwd.clone()),
                }
            }
            PeerFilesOrigin::SplitLauncher {
                tab_id,
                pane_id,
                cwd,
            } => {
                let pane_key = PaneKey::new(tab_id, pane_id);
                let snap = self.launcher_guard_snapshot(Some(&pane_key), cx);
                OpenOriginCheck::SplitLauncher {
                    tab_id: tab_id.clone(),
                    pane_id: pane_id.clone(),
                    launcher_entity_id: snap.as_ref().map(|s| s.entity_id),
                    expected_nav_gen: snap.as_ref().map(|s| s.nav_gen),
                    expected_cwd: snap
                        .as_ref()
                        .map(|s| s.cwd.clone())
                        .unwrap_or_else(|| cwd.clone()),
                }
            }
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                ..
            } => {
                let layout = self.tabs.tabs().iter().find(|t| &t.id == tab_id);
                let leaf = layout.and_then(|t| t.leaf(source_pane_id));
                let expected_session_id = if is_drawer_shell {
                    drawer_session_id
                } else {
                    leaf.and_then(|l| l.session_id.clone())
                };
                let expected_files_root = leaf.and_then(|l| l.files_app().map(|s| s.root.clone()));
                let expected_source_path =
                    layout.and_then(|t| self.pane_source_path(t, source_pane_id, cx));
                OpenOriginCheck::TabPane {
                    tab_id: tab_id.clone(),
                    source_pane_id: source_pane_id.clone(),
                    expected_session_id,
                    is_drawer_shell,
                    expected_files_root,
                    expected_source_path,
                }
            }
        };
        OpenPeerGuard {
            seq,
            host_epoch: self.remote_client.ui.epoch,
            check,
        }
    }

    fn open_peer_guard_valid(&self, guard: &OpenPeerGuard, cx: &App) -> bool {
        if self.peer_files.open_seq != guard.seq
            || self.remote_client.ui.epoch != guard.host_epoch
            || !self.remote_client.is_local()
            || self.route == AppRoute::Settings
        {
            return false;
        }
        match &guard.check {
            OpenOriginCheck::NewTabLauncher {
                empty_tab_id,
                launcher_entity_id,
                expected_nav_gen,
                expected_project_id,
                expected_cwd,
            } => {
                if self.setup_visible(cx) {
                    return false;
                }
                let pane_key = if let Some(tid) = empty_tab_id {
                    if self.route != AppRoute::Chat || self.launcher_tab_pending(tid, cx) {
                        return false;
                    }
                    let Some(active) = self.tabs.active() else {
                        return false;
                    };
                    if &active.id != tid || !start_surface_visible(Some(active)) {
                        return false;
                    }
                    Some(PaneKey::new(&active.id, &active.focused_pane_id))
                } else {
                    if !self.launcher_page_visible() {
                        return false;
                    }
                    None
                };
                if let Some(expected_eid) = launcher_entity_id {
                    let Some(snap) = self.launcher_guard_snapshot(pane_key.as_ref(), cx) else {
                        return false;
                    };
                    if snap.entity_id != *expected_eid
                        || snap.blocked
                        || expected_nav_gen.is_some_and(|expected| snap.nav_gen != expected)
                        || &snap.project_id != expected_project_id
                        || &snap.cwd != expected_cwd
                    {
                        return false;
                    }
                }
                true
            }
            OpenOriginCheck::SplitLauncher {
                tab_id,
                pane_id,
                launcher_entity_id,
                expected_nav_gen,
                expected_cwd,
            } => {
                if self.route != AppRoute::Chat || self.launcher_tab_pending(tab_id, cx) {
                    return false;
                }
                let Some(active) = self.tabs.active() else {
                    return false;
                };
                if &active.id != tab_id || !active.leaf(pane_id).is_some_and(PaneLeaf::is_empty) {
                    return false;
                }
                if let Some(expected_eid) = launcher_entity_id {
                    let pane_key = PaneKey::new(tab_id, pane_id);
                    let Some(snap) = self.launcher_guard_snapshot(Some(&pane_key), cx) else {
                        return false;
                    };
                    if snap.entity_id != *expected_eid
                        || snap.blocked
                        || expected_nav_gen.is_some_and(|expected| snap.nav_gen != expected)
                        || &snap.cwd != expected_cwd
                    {
                        return false;
                    }
                }
                true
            }
            OpenOriginCheck::TabPane {
                tab_id,
                source_pane_id,
                expected_session_id,
                is_drawer_shell,
                expected_files_root,
                expected_source_path,
            } => {
                if self.route != AppRoute::Chat || self.launcher_tab_pending(tab_id, cx) {
                    return false;
                }
                let Some(active) = self.tabs.active() else {
                    return false;
                };
                if &active.id != tab_id {
                    return false;
                }
                if *is_drawer_shell {
                    let Some(sid) = expected_session_id.as_deref() else {
                        return false;
                    };
                    if !active.drawer_shells().iter().any(|id| id == sid) {
                        return false;
                    }
                } else {
                    let Some(leaf) = active.leaf(source_pane_id) else {
                        return false;
                    };
                    if let Some(sid) = expected_session_id.as_deref() {
                        if leaf.session_id.as_deref() != Some(sid) {
                            return false;
                        }
                    } else if let Some(root) = expected_files_root.as_deref() {
                        if !leaf
                            .files_app()
                            .is_some_and(|s| same_lexical_checkout_path(&s.root, root))
                        {
                            return false;
                        }
                    } else if !leaf.is_empty() {
                        return false;
                    }
                }
                if let Some(expected_path) = expected_source_path {
                    if self.pane_source_path(active, source_pane_id, cx).as_ref()
                        != Some(expected_path)
                    {
                        return false;
                    }
                }
                true
            }
        }
    }

    pub(crate) fn open_peer_files(
        &mut self,
        origin: PeerFilesOrigin,
        intent: PeerFilesIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seq = self.peer_files.bump_open_seq();
        let guard = self.capture_open_peer_guard(&origin, seq, false, None, cx);
        self.open_peer_files_with_guard(origin, intent, guard, window, cx);
    }

    fn open_peer_files_with_guard(
        &mut self,
        origin: PeerFilesOrigin,
        intent: PeerFilesIntent,
        guard: OpenPeerGuard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open_peer_guard_valid(&guard, cx) {
            return;
        }
        let settings = self.settings(cx);
        let files_enabled = settings.files_view;
        let changes_enabled = settings.changes_view;
        match &intent {
            PeerFilesIntent::ShowFiles
            | PeerFilesIntent::SearchFiles
            | PeerFilesIntent::OpenLink { .. } => {
                if !files_enabled {
                    return;
                }
            }
            PeerFilesIntent::ShowChanges { .. } => {
                if !changes_enabled {
                    return;
                }
            }
            PeerFilesIntent::Toggle => {
                if !files_enabled && !changes_enabled {
                    return;
                }
            }
        }

        // Fast synchronous paths when invoking directly on an active non-passive Files pane.
        if let PeerFilesOrigin::TabPane {
            tab_id,
            source_pane_id,
            from_click,
        } = &origin
        {
            if let Some(layout) = self
                .tabs
                .tabs()
                .iter()
                .find(|tab| &tab.id == tab_id)
                .cloned()
            {
                let passive = self.is_passive_local_tab(&layout, cx);
                if !passive {
                    if matches!(intent, PeerFilesIntent::Toggle) && layout.is_app_only() {
                        return;
                    }
                    if let Some(files_state) = layout
                        .leaf(source_pane_id)
                        .and_then(PaneLeaf::files_app)
                        .cloned()
                    {
                        let known_git =
                            self.pane_source_is_git(&layout, source_pane_id, Some(window), cx);
                        let effective_nav = effective_navigator_for_settings(
                            files_state.navigator,
                            files_enabled,
                            changes_enabled,
                            known_git,
                        );
                        match &intent {
                            PeerFilesIntent::Toggle => {
                                if effective_nav.is_none() {
                                    return;
                                }
                                self.hide_peer_files_pane(tab_id, source_pane_id, true, window, cx);
                                return;
                            }
                            PeerFilesIntent::ShowFiles => {
                                if !from_click
                                    && effective_nav == Some(FilesPaneNavigator::Files)
                                    && self.peer_files.navigator_contains_focus(
                                        tab_id,
                                        source_pane_id,
                                        FilesPaneNavigator::Files,
                                        window,
                                        cx,
                                    )
                                {
                                    if !self.focus_last_active_session_in_tab(tab_id, window, cx) {
                                        self.focus_peer_files_pane(
                                            tab_id,
                                            source_pane_id,
                                            FilesPaneNavigator::Files,
                                            window,
                                            cx,
                                        );
                                    }
                                    return;
                                }
                                self.switch_peer_files_navigator(
                                    tab_id,
                                    source_pane_id,
                                    FilesPaneNavigator::Files,
                                    false,
                                    true,
                                    window,
                                    cx,
                                );
                                return;
                            }
                            PeerFilesIntent::ShowChanges { force_uncommitted } => {
                                if known_git == Some(false) {
                                    return;
                                }
                                if !from_click
                                    && !force_uncommitted
                                    && effective_nav == Some(FilesPaneNavigator::Changes)
                                    && self.peer_files.navigator_contains_focus(
                                        tab_id,
                                        source_pane_id,
                                        FilesPaneNavigator::Changes,
                                        window,
                                        cx,
                                    )
                                {
                                    if !self.focus_last_active_session_in_tab(tab_id, window, cx) {
                                        self.focus_peer_files_pane(
                                            tab_id,
                                            source_pane_id,
                                            FilesPaneNavigator::Changes,
                                            window,
                                            cx,
                                        );
                                    }
                                    return;
                                }
                                self.switch_peer_files_navigator(
                                    tab_id,
                                    source_pane_id,
                                    FilesPaneNavigator::Changes,
                                    *force_uncommitted,
                                    true,
                                    window,
                                    cx,
                                );
                                return;
                            }
                            PeerFilesIntent::SearchFiles => {
                                self.switch_peer_files_navigator(
                                    tab_id,
                                    source_pane_id,
                                    FilesPaneNavigator::Files,
                                    false,
                                    true,
                                    window,
                                    cx,
                                );
                                self.toggle_peer_files_finder(tab_id, source_pane_id, window, cx);
                                return;
                            }
                            PeerFilesIntent::OpenLink { .. } => {}
                        }
                    }
                }
            }
        }

        let preserve_subfolder_filter = match &origin {
            PeerFilesOrigin::NewTabLauncher { .. } | PeerFilesOrigin::SplitLauncher { .. } => true,
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                ..
            } => self
                .tabs
                .tabs()
                .iter()
                .find(|t| &t.id == tab_id)
                .and_then(|layout| layout.leaf(source_pane_id))
                .is_some_and(|leaf| leaf.files_app().is_some()),
        };

        let candidate_path = match &origin {
            PeerFilesOrigin::NewTabLauncher {
                project_id, cwd, ..
            } => cwd
                .clone()
                .or_else(|| self.project_cwd_for(project_id.as_deref(), cx)),
            PeerFilesOrigin::SplitLauncher {
                tab_id,
                pane_id,
                cwd,
            } => cwd.clone().or_else(|| {
                self.tabs
                    .tabs()
                    .iter()
                    .find(|t| &t.id == tab_id)
                    .and_then(|layout| self.pane_source_path(layout, pane_id, cx))
            }),
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                ..
            } => self
                .tabs
                .tabs()
                .iter()
                .find(|t| &t.id == tab_id)
                .and_then(|layout| self.pane_source_path(layout, source_pane_id, cx)),
        };

        // For terminal link previews from a session without a usable folder,
        // fall back to the previewed file's parent directory so the preview still opens.
        let candidate_path = candidate_path.or_else(|| match &intent {
            PeerFilesIntent::OpenLink { canonical, .. } => {
                canonical.parent().map(Path::to_path_buf)
            }
            _ => None,
        });

        let Some(raw_path) = candidate_path else {
            if matches!(intent, PeerFilesIntent::ShowChanges { .. }) || !files_enabled {
                return;
            }
            self.prompt_folder_and_open_peer_files(guard, origin, intent, window, cx);
            return;
        };

        #[cfg(test)]
        let gate = self.peer_files.next_open_resolve_gate.take();
        #[cfg(test)]
        let gate_completed = gate.as_ref().map(|g| std::sync::Arc::clone(&g.completed));

        let client = self.app_store.read(cx).client.clone();
        let path_for_task = raw_path.clone();
        let resolve_task = cx.background_spawn(async move {
            #[cfg(test)]
            if let Some(gate) = gate {
                gate.entered
                    .store(true, std::sync::atomic::Ordering::Release);
                let _ = gate.rx.await;
            }
            client.files_root_path(&path_for_task, false)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let outcome = resolve_task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.open_peer_guard_valid(&guard, cx) {
                    match outcome {
                        Ok(FilesRootOutcome::Root(root)) => {
                            let tree_filter = preserve_subfolder_filter
                                .then(|| root.cwd.clone().filter(|s| !s.is_empty()))
                                .flatten();
                            let dest = ResolvedDestination {
                                root: normalize_checkout_path(&root.path),
                                tree_filter,
                                is_git: root.git.is_some(),
                                outcome: Some(FilesRootOutcome::Root(root)),
                            };
                            this.apply_resolved_peer_files(
                                &guard, origin, intent, dest, window, cx,
                            );
                        }
                        Ok(FilesRootOutcome::WslStopped { path, distro }) => {
                            let dest = ResolvedDestination {
                                root: normalize_checkout_path(&path),
                                tree_filter: None,
                                is_git: true,
                                outcome: Some(FilesRootOutcome::WslStopped { path, distro }),
                            };
                            this.apply_resolved_peer_files(
                                &guard, origin, intent, dest, window, cx,
                            );
                        }
                        Ok(FilesRootOutcome::ChooseFolder | FilesRootOutcome::Missing { .. }) => {
                            if !matches!(intent, PeerFilesIntent::ShowChanges { .. })
                                && this.settings(cx).files_view
                            {
                                this.prompt_folder_and_open_peer_files(
                                    guard, origin, intent, window, cx,
                                );
                            }
                        }
                        Err(_) => {}
                    }
                }
                #[cfg(test)]
                if let Some(done) = gate_completed {
                    done.store(true, std::sync::atomic::Ordering::Release);
                }
            });
        })
        .detach();
    }

    fn prompt_folder_and_open_peer_files(
        &mut self,
        guard: OpenPeerGuard,
        origin: PeerFilesOrigin,
        intent: PeerFilesIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open_peer_guard_valid(&guard, cx) {
            return;
        }
        #[cfg(test)]
        if let Some(chosen_opt) = self.peer_files.next_choose_folder.take() {
            let Some(chosen) = chosen_opt else {
                return;
            };
            let client = self.app_store.read(cx).client.clone();
            let task = cx.background_spawn(async move { client.files_root_path(&chosen, true) });
            cx.spawn_in(window, async move |weak, cx| {
                let outcome = task.await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    if !this.open_peer_guard_valid(&guard, cx) {
                        return;
                    }
                    if let Ok(FilesRootOutcome::Root(root)) = outcome {
                        let dest = ResolvedDestination {
                            root: normalize_checkout_path(&root.path),
                            tree_filter: root.cwd.clone().filter(|s| !s.is_empty()),
                            is_git: root.git.is_some(),
                            outcome: Some(FilesRootOutcome::Root(root)),
                        };
                        this.apply_resolved_peer_files(&guard, origin, intent, dest, window, cx);
                    }
                });
            })
            .detach();
            return;
        }

        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::text("ui.choose_folder").into()),
        });
        let client = self.app_store.read(cx).client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(Ok(Some(paths))) = selected.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let outcome = cx
                .background_spawn(async move { client.files_root_path(&chosen, true) })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.open_peer_guard_valid(&guard, cx) {
                    return;
                }
                match outcome {
                    Ok(FilesRootOutcome::Root(root)) => {
                        let dest = ResolvedDestination {
                            root: normalize_checkout_path(&root.path),
                            tree_filter: root.cwd.clone().filter(|s| !s.is_empty()),
                            is_git: root.git.is_some(),
                            outcome: Some(FilesRootOutcome::Root(root)),
                        };
                        this.apply_resolved_peer_files(&guard, origin, intent, dest, window, cx);
                    }
                    Ok(FilesRootOutcome::WslStopped { path, distro }) => {
                        let dest = ResolvedDestination {
                            root: normalize_checkout_path(&path),
                            tree_filter: None,
                            is_git: true,
                            outcome: Some(FilesRootOutcome::WslStopped { path, distro }),
                        };
                        this.apply_resolved_peer_files(&guard, origin, intent, dest, window, cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn apply_resolved_peer_files(
        &mut self,
        guard: &OpenPeerGuard,
        origin: PeerFilesOrigin,
        intent: PeerFilesIntent,
        dest: ResolvedDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open_peer_guard_valid(guard, cx) {
            return;
        }
        let settings = self.settings(cx);
        let files_enabled = settings.files_view;
        let changes_enabled = settings.changes_view;
        let wanted_nav = match &intent {
            PeerFilesIntent::ShowFiles
            | PeerFilesIntent::SearchFiles
            | PeerFilesIntent::OpenLink { .. } => {
                if !files_enabled {
                    return;
                }
                Some(FilesPaneNavigator::Files)
            }
            PeerFilesIntent::ShowChanges { .. } => {
                if !changes_enabled || !dest.is_git {
                    return;
                }
                Some(FilesPaneNavigator::Changes)
            }
            PeerFilesIntent::Toggle => {
                if files_enabled {
                    None // resolved below: hidden nav or Files
                } else if changes_enabled && dest.is_git {
                    Some(FilesPaneNavigator::Changes)
                } else {
                    return;
                }
            }
        };

        match origin {
            PeerFilesOrigin::NewTabLauncher {
                empty_tab_id,
                project_id,
                ..
            } => {
                let parent_node_id = self.project_node_id_for(project_id.as_deref(), cx);
                let navigator = wanted_nav.unwrap_or(FilesPaneNavigator::Files);
                let state = FilesPaneState {
                    root: dest.root.clone(),
                    tree_filter: dest.tree_filter.clone(),
                    navigator,
                };
                if let Some(tab_id) = empty_tab_id {
                    let Some(mut draft) = self
                        .tabs
                        .active()
                        .filter(|tab| tab.id == tab_id && start_surface_visible(Some(tab)))
                        .cloned()
                    else {
                        return;
                    };
                    let pane_id = draft.focused_pane_id.clone();
                    if draft.assign_app(&pane_id, PaneApp::Files(state)).is_err() {
                        return;
                    }
                    if let Err(error) = self
                        .front_page_client(cx)
                        .place_launch(&draft, project_id, None)
                        .map_err(anyhow::Error::from)
                        .and_then(|_| self.reload_tabs(cx))
                    {
                        self.show_chat_error(error.to_string(), cx);
                        return;
                    }
                    self.tabs.activate(&tab_id);
                    self.set_route(AppRoute::Chat, cx);
                    self.sync_active_project_from_active_tab(cx);
                    self.apply_post_open_intent(
                        &tab_id, &pane_id, navigator, &dest, &intent, window, cx,
                    );
                    cx.notify();
                    return;
                }
                self.create_standalone_files_tab(parent_node_id, state, &dest, &intent, window, cx);
            }
            PeerFilesOrigin::SplitLauncher {
                tab_id, pane_id, ..
            } => {
                let Some(layout) = self
                    .tabs
                    .tabs()
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .cloned()
                else {
                    return;
                };
                if self.is_passive_local_tab(&layout, cx) {
                    let navigator = wanted_nav.unwrap_or(FilesPaneNavigator::Files);
                    self.open_or_reuse_fallback_files_tab(
                        &tab_id,
                        layout.parent_id.clone(),
                        navigator,
                        &dest,
                        &intent,
                        window,
                        cx,
                    );
                    return;
                }
                // Recheck that the invoking split launcher leaf still exists and is empty.
                if !layout.leaf(&pane_id).is_some_and(PaneLeaf::is_empty) {
                    return;
                }
                if let Some(existing) = Self::find_open_files_pane_for_checkout(&layout, &dest.root)
                {
                    let match_id = existing.id.clone();
                    if matches!(intent, PeerFilesIntent::Toggle) {
                        self.hide_peer_files_pane(&tab_id, &match_id, false, window, cx);
                        return;
                    }
                    // Collapse ONLY the invoking empty launcher leaf and focus the existing match.
                    let mut draft = layout.clone();
                    if !draft.close_pane(&pane_id) {
                        return;
                    }
                    let next_nav = wanted_nav.unwrap_or_else(|| {
                        existing
                            .files_app()
                            .map_or(FilesPaneNavigator::Files, |s| s.navigator)
                    });
                    if let Some(mut updated) =
                        draft.leaf(&match_id).and_then(PaneLeaf::files_app).cloned()
                    {
                        updated.navigator = next_nav;
                        let _ = draft.update_app(&match_id, PaneApp::Files(updated));
                    }
                    if let Some(sid) = layout.focused_session_id() {
                        self.peer_files.record_active_session(&tab_id, sid);
                    }
                    draft.focus_pane(&match_id);
                    if self.panes.is_maximized(&layout)
                        && !self.panes.is_pane_maximized(&layout, &match_id)
                    {
                        self.panes.clear_maximized_tab(&tab_id);
                    }
                    if let Err(error) = self
                        .save_workspace_layout(draft, false, cx)
                        .and_then(|_| self.reload_tabs(cx))
                    {
                        self.show_chat_error(error.to_string(), cx);
                        return;
                    }
                    self.tabs.activate(&tab_id);
                    self.set_route(AppRoute::Chat, cx);
                    self.apply_post_open_intent(
                        &tab_id, &match_id, next_nav, &dest, &intent, window, cx,
                    );
                    cx.notify();
                    return;
                }
                // Fill the invoking split launcher leaf in place; restore hidden cache if any.
                let hidden = self.peer_files.take_hidden(&tab_id, &dest.root);
                let navigator = wanted_nav
                    .or_else(|| {
                        hidden.as_ref().and_then(|h| {
                            effective_navigator_for_settings(
                                h.navigator,
                                files_enabled,
                                changes_enabled,
                                Some(dest.is_git),
                            )
                        })
                    })
                    .unwrap_or(FilesPaneNavigator::Files);
                let tree_filter = hidden
                    .as_ref()
                    .and_then(|h| h.tree_filter.clone())
                    .or_else(|| dest.tree_filter.clone());
                let state = FilesPaneState {
                    root: dest.root.clone(),
                    tree_filter,
                    navigator,
                };
                let mut draft = layout.clone();
                if draft
                    .assign_app(&pane_id, PaneApp::Files(state.clone()))
                    .is_err()
                {
                    return;
                }
                if let Err(error) = self
                    .save_workspace_layout(draft, false, cx)
                    .and_then(|_| self.reload_tabs(cx))
                {
                    self.show_chat_error(error.to_string(), cx);
                    return;
                }
                if let Some(hidden) = hidden {
                    let project_id = self.tab_project_id(&layout, cx);
                    self.restore_hidden_bundle(&tab_id, &pane_id, project_id, &state, hidden, cx);
                }
                self.tabs.activate(&tab_id);
                self.set_route(AppRoute::Chat, cx);
                self.apply_post_open_intent(
                    &tab_id, &pane_id, navigator, &dest, &intent, window, cx,
                );
                cx.notify();
            }
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                ..
            } => {
                let Some(layout) = self
                    .tabs
                    .tabs()
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .cloned()
                else {
                    return;
                };
                // Passive local window: ALWAYS use standalone fallback without mutating source tab.
                if self.is_passive_local_tab(&layout, cx) {
                    let navigator = wanted_nav.unwrap_or(FilesPaneNavigator::Files);
                    self.open_or_reuse_fallback_files_tab(
                        &tab_id,
                        layout.parent_id.clone(),
                        navigator,
                        &dest,
                        &intent,
                        window,
                        cx,
                    );
                    return;
                }
                // Recheck that the source pane still exists in `layout`.
                let Some(source_leaf) = layout.leaf(&source_pane_id).cloned() else {
                    return;
                };
                let invoking_session_id = source_leaf.session_id.clone();

                // 1. Existing open review for this checkout in this tab.
                if let Some(existing) = Self::find_open_files_pane_for_checkout(&layout, &dest.root)
                {
                    let match_id = existing.id.clone();
                    if matches!(intent, PeerFilesIntent::Toggle) {
                        let focused_was_files = layout.focused_pane_id == match_id;
                        self.hide_peer_files_pane(
                            &tab_id,
                            &match_id,
                            focused_was_files,
                            window,
                            cx,
                        );
                        return;
                    }
                    let existing_state = existing.files_app().cloned();
                    let next_nav = wanted_nav.unwrap_or_else(|| {
                        existing_state
                            .as_ref()
                            .map_or(FilesPaneNavigator::Files, |s| s.navigator)
                    });
                    if self.panes.is_maximized(&layout)
                        && !self.panes.is_pane_maximized(&layout, &match_id)
                    {
                        self.panes.clear_maximized_tab(&tab_id);
                    }
                    let mut draft = layout.clone();
                    let mut need_save = false;
                    if let Some(mut state) = existing_state
                        && state.navigator != next_nav
                    {
                        state.navigator = next_nav;
                        let _ = draft.update_app(&match_id, PaneApp::Files(state));
                        need_save = true;
                    }
                    if let Some(sid) = layout.focused_session_id() {
                        self.peer_files.record_active_session(&tab_id, sid);
                    }
                    draft.focus_pane(&match_id);
                    if need_save {
                        if let Err(error) = self
                            .save_workspace_layout(draft, false, cx)
                            .and_then(|_| self.reload_tabs(cx))
                        {
                            self.show_chat_error(error.to_string(), cx);
                            return;
                        }
                    } else if let Some(active) = self.tabs.active_mut()
                        && active.id == tab_id
                    {
                        active.focus_pane(&match_id);
                    }
                    self.tabs.activate(&tab_id);
                    self.set_route(AppRoute::Chat, cx);
                    self.apply_post_open_intent(
                        &tab_id, &match_id, next_nav, &dest, &intent, window, cx,
                    );
                    cx.notify();
                    return;
                }

                // 2. Hidden review or fresh split right of `source_pane_id`.
                let hidden = self.peer_files.take_hidden(&tab_id, &dest.root);
                let navigator = wanted_nav
                    .or_else(|| {
                        hidden.as_ref().and_then(|h| {
                            effective_navigator_for_settings(
                                h.navigator,
                                files_enabled,
                                changes_enabled,
                                Some(dest.is_git),
                            )
                        })
                    })
                    .unwrap_or(FilesPaneNavigator::Files);
                let tree_filter = hidden
                    .as_ref()
                    .and_then(|h| h.tree_filter.clone())
                    .or_else(|| dest.tree_filter.clone());
                let state = FilesPaneState {
                    root: dest.root.clone(),
                    tree_filter,
                    navigator,
                };
                let zoom = self.settings(cx).app_zoom;

                // Try restoring at remembered single-leaf sibling anchor first.
                let anchor_target = hidden
                    .as_ref()
                    .and_then(|h| h.anchor.as_ref())
                    .filter(|anchor| layout.leaf(&anchor.sibling_pane_id).is_some())
                    .filter(|anchor| {
                        let bounds =
                            self.split_pane_bounds(&tab_id, &anchor.sibling_pane_id, window, cx);
                        anchor_fits(bounds, anchor, zoom)
                    })
                    .cloned();

                let (split_target_id, split_side, split_sizes) = if let Some(anchor) = anchor_target
                {
                    (anchor.sibling_pane_id, anchor.side, anchor.sizes)
                } else {
                    let bounds = self.split_pane_bounds(&tab_id, &source_pane_id, window, cx);
                    if !matches!(
                        split_decision(bounds, SplitOrientation::Row, zoom),
                        SplitDecision::Allowed
                    ) {
                        // Put hidden state back? No — move hidden contents into standalone fallback!
                        self.open_or_reuse_fallback_files_tab_with_hidden(
                            &tab_id,
                            layout.parent_id.clone(),
                            state,
                            hidden,
                            &dest,
                            &intent,
                            window,
                            cx,
                        );
                        return;
                    }
                    (source_pane_id.clone(), DropSide::Right, [50., 50.])
                };

                // Restore any maximized pane before splitting so the new peer pane is visible.
                let was_maximized = self.panes.is_pane_maximized(&layout, &split_target_id);
                if self.panes.clear_maximized_tab(&tab_id) && was_maximized {
                    crate::surfaces::panes::restore_maximized_pane_bounds(
                        self.front_page_pane_bounds_mut(),
                        &layout,
                        &split_target_id,
                        zoom,
                        runner_app::ui::work_card::island_hairline(window),
                    );
                }

                let mut draft = layout.clone();
                let new_pane_id = match draft.split_with_app(
                    &split_target_id,
                    split_side,
                    split_sizes,
                    PaneApp::Files(state.clone()),
                ) {
                    Ok(id) => id,
                    Err(error) => {
                        self.show_chat_error(error.to_string(), cx);
                        return;
                    }
                };
                self.panes.clear_transition();
                if let Err(error) = self
                    .save_workspace_layout(draft, false, cx)
                    .and_then(|_| self.reload_tabs(cx))
                {
                    self.show_chat_error(error.to_string(), cx);
                    return;
                }
                if let Some(session_id) = invoking_session_id {
                    self.peer_files
                        .invoking_session_by_pane
                        .insert(PaneKey::new(&tab_id, &new_pane_id), session_id);
                }
                if let Some(hidden) = hidden {
                    let project_id = self.tab_project_id(&layout, cx);
                    self.restore_hidden_bundle(
                        &tab_id,
                        &new_pane_id,
                        project_id,
                        &state,
                        hidden,
                        cx,
                    );
                }
                self.tabs.activate(&tab_id);
                self.set_route(AppRoute::Chat, cx);
                self.apply_post_open_intent(
                    &tab_id,
                    &new_pane_id,
                    navigator,
                    &dest,
                    &intent,
                    window,
                    cx,
                );
                cx.notify();
            }
        }
    }

    fn restore_hidden_bundle(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        parent_id: Option<String>,
        state: &FilesPaneState,
        hidden: HiddenPeerFiles,
        cx: &mut App,
    ) {
        let context = self.peer_files_context(tab_id, pane_id, parent_id, state);
        hidden.bundle.update_context(&context, cx);
        self.peer_files
            .bundles
            .insert(PaneKey::new(tab_id, pane_id), hidden.bundle);
    }

    fn create_standalone_files_tab(
        &mut self,
        project_id: Option<String>,
        state: FilesPaneState,
        dest: &ResolvedDestination,
        intent: &PeerFilesIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let mut draft = PaneLayout::single_app(PaneApp::Files(state));
        draft.id = runner_core::event_log::UlidGen::new()
            .next()
            .expect("new files tab ULID");
        draft.parent_id = project_id;
        let tab_id = draft.id.clone();
        let pane_id = draft.focused_pane_id.clone();
        let navigator = draft
            .focused_leaf()
            .and_then(PaneLeaf::files_app)
            .map_or(FilesPaneNavigator::Files, |s| s.navigator);
        if let Err(error) = self
            .save_workspace_layout(draft, false, cx)
            .and_then(|_| self.reload_tabs(cx))
        {
            self.show_chat_error(error.to_string(), cx);
            return None;
        }
        self.tabs.activate(&tab_id);
        self.set_route(AppRoute::Chat, cx);
        self.sync_active_project_from_active_tab(cx);
        self.apply_post_open_intent(&tab_id, &pane_id, navigator, dest, intent, window, cx);
        cx.notify();
        Some(tab_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn open_or_reuse_fallback_files_tab(
        &mut self,
        source_tab_id: &str,
        project_id: Option<String>,
        navigator: FilesPaneNavigator,
        dest: &ResolvedDestination,
        intent: &PeerFilesIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = FilesPaneState {
            root: dest.root.clone(),
            tree_filter: dest.tree_filter.clone(),
            navigator,
        };
        self.open_or_reuse_fallback_files_tab_with_hidden(
            source_tab_id,
            project_id,
            state,
            None,
            dest,
            intent,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn open_or_reuse_fallback_files_tab_with_hidden(
        &mut self,
        source_tab_id: &str,
        project_id: Option<String>,
        state: FilesPaneState,
        hidden: Option<HiddenPeerFiles>,
        dest: &ResolvedDestination,
        intent: &PeerFilesIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let norm = normalize_checkout_path(&dest.root);
        let cache_key = (source_tab_id.to_owned(), norm.clone());
        if let Some(existing_tab_id) = self.peer_files.fallback_tabs.get(&cache_key).cloned()
            && let Some(tab) = self
                .tabs
                .tabs()
                .iter()
                .find(|t| t.id == existing_tab_id)
                .cloned()
        {
            let leaves = tab.root.leaves();
            if leaves.len() == 1
                && let Some(existing_state) = leaves[0].files_app()
                && same_checkout_path(&existing_state.root, &norm)
            {
                let pane_id = leaves[0].id.clone();
                if existing_state.navigator != state.navigator {
                    let mut draft = tab.clone();
                    let mut updated = existing_state.clone();
                    updated.navigator = state.navigator;
                    let _ = draft.update_app(&pane_id, PaneApp::Files(updated));
                    let _ = self
                        .save_workspace_layout(draft, false, cx)
                        .and_then(|_| self.reload_tabs(cx));
                }
                self.tabs.activate(&existing_tab_id);
                self.set_route(AppRoute::Chat, cx);
                self.sync_active_project_from_active_tab(cx);
                self.apply_post_open_intent(
                    &existing_tab_id,
                    &pane_id,
                    state.navigator,
                    dest,
                    intent,
                    window,
                    cx,
                );
                cx.notify();
                return;
            }
        }
        let navigator = state.navigator;
        let state_for_restore = state.clone();
        if let Some(new_tab_id) =
            self.create_standalone_files_tab(project_id.clone(), state, dest, intent, window, cx)
        {
            if let Some(hidden) = hidden {
                let resolved_project_id = self
                    .tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id == new_tab_id)
                    .and_then(|t| self.tab_project_id(t, cx));
                self.restore_hidden_bundle(
                    &new_tab_id,
                    "p1",
                    resolved_project_id,
                    &state_for_restore,
                    hidden,
                    cx,
                );
                self.apply_post_open_intent(&new_tab_id, "p1", navigator, dest, intent, window, cx);
            }
            self.peer_files.fallback_tabs.insert(cache_key, new_tab_id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_post_open_intent(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        navigator: FilesPaneNavigator,
        dest: &ResolvedDestination,
        intent: &PeerFilesIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.tabs.active_mut()
            && active.id == tab_id
        {
            active.focus_pane(pane_id);
        }
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        let Some(state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        self.retire_first_time_tip(crate::first_time_tips::TipId::SplitFiles, cx);
        let project_id = self.tab_project_id(&layout, cx);
        let context = self.peer_files_context(tab_id, pane_id, project_id, &state);
        let key = PaneKey::new(tab_id, pane_id);
        let bundle = self
            .peer_files
            .bundles
            .entry(key)
            .or_insert_with(|| PeerFilesBundle::new(context.clone(), cx));
        if let Some(outcome) = &dest.outcome {
            bundle
                .viewer
                .update(cx, |v, cx| v.sync_root(outcome.clone(), cx));
        }
        match intent {
            PeerFilesIntent::ShowFiles => {
                bundle.viewer.update(cx, |v, cx| {
                    if v.tree_hidden {
                        v.tree_hidden = false;
                        cx.notify();
                    }
                });
                let files = bundle.ensure_files(&context, cx);
                bundle.narrow_show_navigator = true;
                files.update(cx, |v, cx| v.focus_tree(window, cx));
            }
            PeerFilesIntent::ShowChanges { force_uncommitted } => {
                bundle.viewer.update(cx, |v, cx| {
                    if v.tree_hidden {
                        v.tree_hidden = false;
                        cx.notify();
                    }
                });
                let changes = bundle.ensure_changes(&context, cx);
                bundle.narrow_show_navigator = true;
                changes.update(cx, |v, cx| {
                    if *force_uncommitted {
                        v.select_uncommitted_target(cx);
                    }
                    v.focus_default(window, cx);
                });
            }
            PeerFilesIntent::SearchFiles => {
                let files = bundle.ensure_files(&context, cx);
                files.update(cx, |v, cx| {
                    v.set_panel_bounds(Some(bundle.pane_bounds.clone()));
                    v.toggle_finder(window, cx);
                });
            }
            PeerFilesIntent::Toggle => {
                let viewer_only = {
                    let viewer = bundle.viewer.read(cx);
                    viewer.tree_hidden && viewer.has_tabs()
                };
                if viewer_only {
                    bundle.viewer.update(cx, |v, cx| v.focus_active(window, cx));
                } else if navigator == FilesPaneNavigator::Changes {
                    let changes = bundle.ensure_changes(&context, cx);
                    changes.update(cx, |v, cx| v.focus_default(window, cx));
                } else {
                    let files = bundle.ensure_files(&context, cx);
                    files.update(cx, |v, cx| v.focus_tree(window, cx));
                }
            }
            PeerFilesIntent::OpenLink { target, canonical } => {
                let _ = bundle.ensure_files(&context, cx);
                bundle.narrow_show_navigator = false;
                let hide_explorer = !bundle.viewer.read(cx).has_tabs();
                bundle.viewer.update(cx, |v, cx| {
                    if hide_explorer {
                        v.tree_hidden = true;
                    }
                    if let Some(relative) = relative_in(&state.root, canonical) {
                        v.open_pinned_file(relative, target.line, cx);
                    } else {
                        v.open_pinned_outside(canonical.clone(), target.line, cx);
                    }
                    v.focus_active(window, cx);
                });
            }
        }
    }

    // ── Hide, Close, Navigator Switch & Focus Return ───────────────────

    pub(crate) fn hide_peer_files_pane(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        return_focus_to_session: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.peer_files.bump_open_seq();
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        if self.is_passive_local_tab(&layout, cx)
            || layout.is_app_only()
            || layout.root.leaves().len() <= 1
        {
            return;
        }
        let Some(state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        let anchor = find_sibling_anchor(&layout.root, pane_id);
        let key = PaneKey::new(tab_id, pane_id);
        if let Some(bundle) = self.peer_files.bundles.remove(&key) {
            bundle.deactivate(cx);
            let norm = normalize_checkout_path(&state.root);
            self.peer_files.hidden.insert(
                (tab_id.to_owned(), norm),
                HiddenPeerFiles {
                    tree_filter: state.tree_filter.clone(),
                    navigator: state.navigator,
                    bundle,
                    anchor,
                },
            );
        }
        self.peer_files.invoking_session_by_pane.remove(&key);
        let mut draft = layout.clone();
        if !draft.close_pane(pane_id) {
            return;
        }
        if !return_focus_to_session {
            // Preserve the invoking session focus when hiding from a session pane.
            if draft.leaf(&layout.focused_pane_id).is_some() {
                draft.focus_pane(&layout.focused_pane_id);
            }
        }
        self.panes.clear_transition();
        if self.panes.is_pane_maximized(&layout, pane_id) {
            self.panes.clear_maximized_tab(tab_id);
        }
        if let Err(error) = self
            .save_workspace_layout(draft, false, cx)
            .and_then(|_| self.reload_tabs(cx))
        {
            self.show_chat_error(error.to_string(), cx);
            return;
        }
        if return_focus_to_session {
            if !self.focus_last_active_session_in_tab(tab_id, window, cx) {
                self.focus_active_terminal(window, cx);
            }
        }
        cx.notify();
    }

    /// Closes a standalone Files-only tab (or the Files remainder of an
    /// explicitly closed mixed tab), forgetting cached state and landing on
    /// the usual recent tab or launcher.
    pub(crate) fn close_files_tab(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.peer_files.bump_open_seq();
        if !self.remote_client.is_local() {
            return;
        }
        let Some(layout) = self
            .tabs
            .tabs()
            .iter()
            .find(|layout| layout.id == tab_id)
            .cloned()
        else {
            return;
        };
        if self.is_passive_local_tab(&layout, cx) {
            return;
        }
        for leaf in layout.root.leaves() {
            if let Some(files) = leaf.files_app() {
                self.peer_files.forget_hidden(tab_id, &files.root, cx);
            }
            if let Some(bundle) = self
                .peer_files
                .bundles
                .remove(&PaneKey::new(tab_id, &leaf.id))
            {
                bundle.deactivate(cx);
            }
        }
        self.panes.set_pending_tab_close(tab_id.to_owned());
        let result = self
            .front_page_client(cx)
            .archive(runner_core::companion::ActionTarget {
                kind: runner_core::companion::ActionKind::Tab,
                id: tab_id.to_owned(),
            })
            .map_err(anyhow::Error::from)
            .and_then(|_| self.reload_tabs(cx))
            .and_then(|_| self.ensure_active_tab_attached(window, cx));
        self.panes.clear_pending_tab_close();
        if let Err(error) = result {
            self.show_chat_error(error.to_string(), cx);
        } else {
            self.settle_active_tab(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_peer_files_pane(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.peer_files.bump_open_seq();
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        if self.is_passive_local_tab(&layout, cx) {
            return;
        }
        let Some(state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        // Forget hidden state cache and release live watches immediately.
        self.peer_files.forget_hidden(tab_id, &state.root, cx);
        let key = PaneKey::new(tab_id, pane_id);
        if let Some(bundle) = self.peer_files.bundles.remove(&key) {
            bundle.deactivate(cx);
        }
        let invoking_session = self.peer_files.invoking_session_by_pane.remove(&key);

        let other_occupied_remains = layout
            .root
            .leaves()
            .into_iter()
            .any(|leaf| leaf.id != pane_id && leaf.is_occupied())
            || !layout.drawer_shells().is_empty();

        if !other_occupied_remains {
            // Closing Files when no other occupied pane would remain deletes the tab.
            self.panes.set_pending_tab_close(tab_id.to_owned());
            let result = self
                .front_page_client(cx)
                .archive(runner_core::companion::ActionTarget {
                    kind: runner_core::companion::ActionKind::Tab,
                    id: tab_id.to_owned(),
                })
                .map_err(anyhow::Error::from)
                .and_then(|_| self.reload_tabs(cx))
                .and_then(|_| self.ensure_active_tab_attached(window, cx));
            self.panes.clear_pending_tab_close();
            if let Err(error) = result {
                self.show_chat_error(error.to_string(), cx);
            } else {
                self.settle_active_tab(window, cx);
            }
            cx.notify();
            return;
        }

        let leaves_before: Vec<String> = layout
            .root
            .leaves()
            .into_iter()
            .map(|l| l.id.clone())
            .collect();
        let closing_idx = leaves_before
            .iter()
            .position(|id| id == pane_id)
            .unwrap_or(0);
        let adjacent_pane_id = if closing_idx > 0 {
            leaves_before.get(closing_idx - 1).cloned()
        } else {
            leaves_before.get(closing_idx + 1).cloned()
        };

        let mut draft = layout.clone();
        if !draft.close_pane(pane_id) {
            return;
        }
        let target_pane_id = invoking_session
            .as_deref()
            .and_then(|sid| {
                draft
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.session_id.as_deref() == Some(sid))
                    .map(|leaf| leaf.id.clone())
            })
            .or_else(|| adjacent_pane_id.filter(|id| draft.leaf(id).is_some()))
            .unwrap_or_else(|| draft.focused_pane_id.clone());
        draft.focus_pane(&target_pane_id);
        self.panes.clear_transition();
        if self.panes.is_pane_maximized(&layout, pane_id) {
            self.panes.clear_maximized_tab(tab_id);
        }
        if let Err(error) = self
            .save_workspace_layout(draft, false, cx)
            .and_then(|_| self.reload_tabs(cx))
        {
            self.show_chat_error(error.to_string(), cx);
            return;
        }
        self.focus_pane_by_kind(tab_id, &target_pane_id, window, cx);
        cx.notify();
    }

    pub(crate) fn focus_pane_by_kind(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let leaf = self
            .tabs
            .tabs()
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.leaf(pane_id))
            .cloned();
        let Some(leaf) = leaf else {
            self.focus_active_terminal(window, cx);
            return;
        };
        if let Some(session_id) = leaf.session_id.as_deref() {
            self.focus_terminal(pane_id, session_id, window, cx);
        } else if let Some(files) = leaf.files_app() {
            self.focus_peer_files_pane(tab_id, pane_id, files.navigator, window, cx);
        } else {
            self.focus_pane(pane_id, cx);
            self.focus_active_terminal(window, cx);
        }
    }

    pub(crate) fn focus_last_active_session_in_tab(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return false;
        };
        let target = self
            .peer_files
            .last_active_session_by_tab
            .get(tab_id)
            .and_then(|sid| {
                layout
                    .root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.session_id.as_deref() == Some(sid.as_str()))
                    .map(|leaf| (leaf.id.clone(), sid.clone()))
            })
            .or_else(|| {
                layout.root.leaves().into_iter().find_map(|leaf| {
                    leaf.session_id
                        .as_ref()
                        .map(|sid| (leaf.id.clone(), sid.clone()))
                })
            });
        let Some((pane_id, session_id)) = target else {
            return false;
        };
        self.focus_terminal(&pane_id, &session_id, window, cx);
        true
    }

    pub(crate) fn focus_peer_files_pane(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        navigator: FilesPaneNavigator,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane(pane_id, cx);
        if !self
            .peer_files
            .focus_pane_contents(tab_id, pane_id, navigator, window, cx)
        {
            self.chat_focus.focus(window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn switch_peer_files_navigator(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        navigator: FilesPaneNavigator,
        force_uncommitted: bool,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.peer_files.bump_open_seq();
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        if self.is_passive_local_tab(&layout, cx) {
            let intent = match navigator {
                FilesPaneNavigator::Files => PeerFilesIntent::ShowFiles,
                FilesPaneNavigator::Changes => PeerFilesIntent::ShowChanges { force_uncommitted },
            };
            self.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_id.to_owned(),
                    source_pane_id: pane_id.to_owned(),
                    from_click: true,
                },
                intent,
                window,
                cx,
            );
            return;
        }
        let Some(mut state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        let changed = state.navigator != navigator;
        state.navigator = navigator;
        if changed {
            let mut draft = layout.clone();
            let _ = draft.update_app(pane_id, PaneApp::Files(state.clone()));
            if let Some(active) = self.tabs.active_mut()
                && active.id == tab_id
            {
                let _ = active.update_app(pane_id, PaneApp::Files(state.clone()));
            }
            if let Err(error) = self.save_workspace_layout(draft, false, cx) {
                self.show_chat_error(error.to_string(), cx);
            }
        }
        let project_id = self.tab_project_id(&layout, cx);
        let context = self.peer_files_context(tab_id, pane_id, project_id, &state);
        let key = PaneKey::new(tab_id, pane_id);
        let bundle = self
            .peer_files
            .bundles
            .entry(key)
            .or_insert_with(|| PeerFilesBundle::new(context.clone(), cx));
        bundle.narrow_show_navigator = true;
        bundle.viewer.update(cx, |v, cx| {
            if v.tree_hidden {
                v.tree_hidden = false;
                cx.notify();
            }
        });
        match navigator {
            FilesPaneNavigator::Files => {
                let files = bundle.ensure_files(&context, cx);
                if focus {
                    files.update(cx, |v, cx| v.focus_tree(window, cx));
                }
            }
            FilesPaneNavigator::Changes => {
                let changes = bundle.ensure_changes(&context, cx);
                changes.update(cx, |v, cx| {
                    if force_uncommitted {
                        v.select_uncommitted_target(cx);
                    }
                    if focus {
                        v.focus_default(window, cx);
                    }
                });
            }
        }
        if focus {
            self.focus_pane(pane_id, cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_peer_files_finder(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.peer_files.bump_open_seq();
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        if self.is_passive_local_tab(&layout, cx) {
            self.open_peer_files(
                PeerFilesOrigin::TabPane {
                    tab_id: tab_id.to_owned(),
                    source_pane_id: pane_id.to_owned(),
                    from_click: true,
                },
                PeerFilesIntent::SearchFiles,
                window,
                cx,
            );
            return;
        }
        let Some(state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        let project_id = self.tab_project_id(&layout, cx);
        let context = self.peer_files_context(tab_id, pane_id, project_id, &state);
        let key = PaneKey::new(tab_id, pane_id);
        let bundle = self
            .peer_files
            .bundles
            .entry(key)
            .or_insert_with(|| PeerFilesBundle::new(context.clone(), cx));
        let files = bundle.ensure_files(&context, cx);
        let bounds = bundle.pane_bounds.clone();
        files.update(cx, |v, cx| {
            v.set_panel_bounds(Some(bounds));
            v.toggle_finder(window, cx);
        });
    }

    fn sync_pane_for_finder_return(
        &mut self,
        tab_id: &str,
        source_pane_id: &str,
        focus: &gpui::FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_client.is_local() || self.route != AppRoute::Chat {
            return;
        }
        let Some(layout) = self.tabs.active().cloned() else {
            return;
        };
        if layout.id != tab_id
            || layout.focused_pane_id != source_pane_id
            || window.focused(cx).as_ref() != Some(focus)
        {
            return;
        }
        let matched = layout
            .root
            .leaves()
            .into_iter()
            .find_map(|leaf| {
                if let Some(sid) = leaf.session_id.as_deref() {
                    return self
                        .attached
                        .get(sid)
                        .is_some_and(|chat| {
                            chat.terminal_focus == *focus
                                || chat.terminal_find.read(cx).field_focus_handle(cx) == *focus
                        })
                        .then(|| leaf.id.clone());
                }
                leaf.files_app()
                    .is_some()
                    .then(|| {
                        self.peer_files
                            .contains_focus(tab_id, &leaf.id, window, cx)
                            .then(|| leaf.id.clone())
                    })
                    .flatten()
            })
            .or_else(|| {
                (*focus == self.chat_focus).then(|| {
                    self.peer_files
                        .last_active_session_by_tab
                        .get(tab_id)
                        .and_then(|sid| {
                            layout
                                .root
                                .leaves()
                                .into_iter()
                                .find(|leaf| {
                                    leaf.id != source_pane_id
                                        && leaf.session_id.as_deref() == Some(sid.as_str())
                                })
                                .map(|leaf| leaf.id.clone())
                        })
                })?
            });
        if let Some(target_pane_id) = matched
            && target_pane_id != source_pane_id
        {
            self.focus_pane(&target_pane_id, cx);
        }
    }

    fn begin_peer_files_root_request(&mut self, tab_id: &str, pane_id: &str) -> Option<(u64, u64)> {
        if !self.remote_client.is_local() || self.route != AppRoute::Chat {
            return None;
        }
        let active = self.tabs.active()?;
        if active.id != tab_id || active.leaf(pane_id).and_then(PaneLeaf::files_app).is_none() {
            return None;
        }
        let seq = self.peer_files.bump_open_seq();
        Some((seq, self.remote_client.ui.epoch))
    }

    fn peer_files_root_token_valid(&self, tab_id: &str, pane_id: &str, token: (u64, u64)) -> bool {
        self.remote_client.is_local()
            && self.remote_client.ui.epoch == token.1
            && self.peer_files.open_seq == token.0
            && self.route == AppRoute::Chat
            && self.tabs.active().is_some_and(|active| {
                active.id == tab_id && active.leaf(pane_id).and_then(PaneLeaf::files_app).is_some()
            })
    }

    fn handle_peer_files_root_selected(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        token: (u64, u64),
        outcome: &FilesRootOutcome,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.peer_files_root_token_valid(tab_id, pane_id, token) {
            return false;
        }
        let (resolved_root, tree_filter, is_git) = match outcome {
            FilesRootOutcome::Root(root) => (
                normalize_checkout_path(&root.path),
                root.cwd.clone().filter(|s| !s.is_empty()),
                root.git.is_some(),
            ),
            FilesRootOutcome::WslStopped { path, .. } => {
                (normalize_checkout_path(path), None, true)
            }
            // Failed/missing selection preserves the current valid root intact.
            FilesRootOutcome::Missing { .. } | FilesRootOutcome::ChooseFolder => return false,
        };
        let Some(layout) = self.tabs.active().filter(|t| t.id == tab_id).cloned() else {
            return false;
        };
        let Some(mut state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return false;
        };
        // Passive mirror window must NEVER mutate the shared layout; open the
        // selected destination in a standalone fallback tab in this window instead.
        if self.is_passive_local_tab(&layout, cx) {
            if let Some(window_handle) = self.peer_files.window_handle {
                let source_tab = tab_id.to_owned();
                let source_pane = pane_id.to_owned();
                let parent_id = layout.parent_id.clone();
                let navigator = state.navigator;
                let dest = ResolvedDestination {
                    root: resolved_root,
                    tree_filter,
                    is_git,
                    outcome: Some(outcome.clone()),
                };
                let intent = if navigator == FilesPaneNavigator::Changes && is_git {
                    PeerFilesIntent::ShowChanges {
                        force_uncommitted: false,
                    }
                } else {
                    PeerFilesIntent::ShowFiles
                };
                let weak = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if !this.peer_files_root_token_valid(&source_tab, &source_pane, token) {
                                return;
                            }
                            this.open_or_reuse_fallback_files_tab(
                                &source_tab,
                                parent_id,
                                if is_git {
                                    navigator
                                } else {
                                    FilesPaneNavigator::Files
                                },
                                &dest,
                                &intent,
                                window,
                                cx,
                            );
                        });
                    });
                });
            }
            return false;
        }
        // Check for duplicate checkout in ANOTHER Files pane of the same tab.
        if let Some(other) = layout.root.leaves().into_iter().find(|leaf| {
            leaf.id != pane_id
                && leaf
                    .files_app()
                    .is_some_and(|s| same_checkout_path(&s.root, &resolved_root))
        }) {
            let other_id = other.id.clone();
            let other_nav = other
                .files_app()
                .map_or(FilesPaneNavigator::Files, |s| s.navigator);
            if self.panes.is_maximized(&layout) && !self.panes.is_pane_maximized(&layout, &other_id)
            {
                self.panes.clear_maximized_tab(tab_id);
            }
            self.focus_pane(&other_id, cx);
            if let Some(window_handle) = self.peer_files.window_handle {
                let focus_tab = tab_id.to_owned();
                let source_pane = pane_id.to_owned();
                let focus_pane = other_id;
                let weak = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if !this.peer_files_root_token_valid(&focus_tab, &source_pane, token) {
                                return;
                            }
                            if this
                                .tabs
                                .active()
                                .and_then(|l| l.leaf(&focus_pane))
                                .and_then(PaneLeaf::files_app)
                                .is_none()
                            {
                                return;
                            }
                            this.focus_peer_files_pane(
                                &focus_tab,
                                &focus_pane,
                                other_nav,
                                window,
                                cx,
                            );
                        });
                    });
                });
            }
            cx.notify();
            return false;
        }
        state.root = resolved_root;
        state.tree_filter = tree_filter;
        let mut draft = layout.clone();
        let _ = draft.update_app(pane_id, PaneApp::Files(state.clone()));
        if let Some(active) = self.tabs.active_mut()
            && active.id == tab_id
        {
            let _ = active.update_app(pane_id, PaneApp::Files(state.clone()));
        }
        if let Err(error) = self.save_workspace_layout(draft, false, cx) {
            self.show_chat_error(error.to_string(), cx);
            return false;
        }
        // Defer bundle context sync so we never re-entrantly lease the calling
        // `FilesView` or `ChangesView` while it is already inside `this.update`.
        let project_id = self.tab_project_id(&layout, cx);
        let context = self.peer_files_context(tab_id, pane_id, project_id, &state);
        let key = PaneKey::new(tab_id, pane_id);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(bundle) = this.peer_files.bundles.get(&key) {
                    bundle.update_context(&context, cx);
                }
                cx.notify();
            });
        });
        cx.notify();
        true
    }

    fn handle_peer_files_tree_filter(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        tree_filter: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_client.is_local() || self.route != AppRoute::Chat {
            return;
        }
        let Some(layout) = self.tabs.active().filter(|t| t.id == tab_id).cloned() else {
            return;
        };
        if self.is_passive_local_tab(&layout, cx) {
            return;
        }
        let Some(mut state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        if state.tree_filter == tree_filter {
            return;
        }
        state.tree_filter = tree_filter;
        let mut draft = layout.clone();
        let _ = draft.update_app(pane_id, PaneApp::Files(state.clone()));
        if let Some(active) = self.tabs.active_mut()
            && active.id == tab_id
        {
            let _ = active.update_app(pane_id, PaneApp::Files(state.clone()));
        }
        if let Err(error) = self.save_workspace_layout(draft, false, cx) {
            self.show_chat_error(error.to_string(), cx);
        }
        cx.notify();
    }

    pub(crate) fn set_pane_maximized(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        maximize: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        let currently = self.panes.is_pane_maximized(&layout, pane_id);
        if currently != maximize {
            self.toggle_maximize_pane(pane_id, window, cx);
        }
    }

    // ── Terminal File Links (Probe Before Creating Pane/Viewer) ────────

    pub(crate) fn peer_link_decision(
        &mut self,
        path: &Path,
        since: Instant,
        redraw: ShowPreview,
        cx: &mut Context<Self>,
    ) -> Option<FileLinkDecision> {
        let settings = self.settings(cx);
        let panel = FileLinkPanelState::for_peer_pane(settings);
        let preliminary = decide_file_link(
            path,
            None,
            FileLinkContent::Unknown,
            true,
            settings.file_link_open_in,
            panel,
        );
        if preliminary != FileLinkDecision::Preview {
            return Some(preliminary);
        }
        if let Some(hover) = self
            .peer_files
            .link_hover
            .as_ref()
            .filter(|h| h.path == path && h.since == since)
        {
            if let Some(probe) = &hover.probe {
                let decision = decide_file_link(
                    path,
                    probe.size,
                    FileLinkContent::Unknown,
                    true,
                    settings.file_link_open_in,
                    panel,
                );
                return Some(
                    if decision == FileLinkDecision::Preview && probe.canonical.is_none() {
                        FileLinkDecision::Editor
                    } else {
                        decision
                    },
                );
            }
            self.peer_files.link_waiter = Some(redraw);
            return None;
        }
        self.peer_files.link_hover = Some(PeerLinkHover {
            path: path.to_path_buf(),
            since,
            probe: None,
        });
        self.peer_files.link_waiter = Some(redraw);
        let checked = path.to_path_buf();
        let task = cx.background_spawn(async move { probe_peer_link(&checked, false) });
        cx.spawn(async move |weak, cx| {
            let probe = task.await;
            let _ = weak.update(cx, |this, cx| {
                let hover = this
                    .peer_files
                    .link_hover
                    .as_mut()
                    .filter(|h| h.since == since && h.probe.is_none());
                if let Some(hover) = hover {
                    hover.probe = Some(probe);
                    if let Some(waiter) = this.peer_files.link_waiter.take() {
                        cx.defer(move |cx| waiter(cx));
                    }
                }
            });
        })
        .detach();
        None
    }

    /// Reads an already-known checkout root for `session_id` synchronously
    /// without fetching or creating any Files pane or viewer.
    pub(crate) fn existing_peer_link_root(&self, session_id: &str, cx: &App) -> Option<PathBuf> {
        if !self.remote_client.is_local() || !self.settings(cx).files_view {
            return None;
        }
        let tab = self
            .tabs
            .tabs()
            .iter()
            .find(|tab| tab.contains_session(session_id))?;
        let pane_id = tab
            .root
            .leaves()
            .into_iter()
            .find(|leaf| leaf.session_id.as_deref() == Some(session_id))
            .map(|leaf| leaf.id.as_str());
        if let Some(pane_id) = pane_id
            && let Some(badges) = try_checkout_badges(cx)
            && let Some(handle) = self.peer_files.window_handle
        {
            let key = BadgeConsumerKey::Pane {
                window_id: handle.window_id(),
                tab_id: tab.id.clone(),
                pane_id: pane_id.to_owned(),
            };
            if let Some(top) = badges.read(cx).checkout_top(&key) {
                return Some(top.to_path_buf());
            }
        }
        let source_path = pane_id
            .and_then(|pane_id| self.pane_source_path_cached(tab, pane_id, cx))
            .map(|path| normalize_checkout_path_lexical(&path));
        if let Some(source) = source_path.as_deref() {
            if let Some(leaf) = tab.root.leaves().into_iter().find(|leaf| {
                leaf.files_app().is_some_and(|state| {
                    let root = normalize_checkout_path_lexical(&state.root);
                    same_normalized_checkout_path(&root, source)
                        || normalized_checkout_starts_with(source, &root)
                })
            }) {
                return leaf.files_app().map(|state| state.root.clone());
            }
        }
        None
    }

    pub(crate) fn open_peer_file_link(
        &mut self,
        session_id: String,
        target: FileLinkTarget,
        cx: &mut Context<Self>,
    ) {
        let settings = self.settings(cx).clone();
        let panel = FileLinkPanelState::for_peer_pane(&settings);
        let preliminary = decide_file_link(
            &target.path,
            None,
            FileLinkContent::Unknown,
            true,
            settings.file_link_open_in,
            panel,
        );
        if preliminary != FileLinkDecision::Preview {
            open_local_non_preview(target, settings.file_link_open_in, panel, cx);
            return;
        }
        let seq = self.peer_files.bump_open_seq();
        // Capture source tab/pane identity at click time so a switched tab,
        // replaced session, or newer shortcut invalidates the link probe cleanly.
        let source = self
            .tabs
            .active()
            .filter(|tab| tab.contains_session(&session_id))
            .and_then(|tab| {
                tab.root
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.session_id.as_deref() == Some(session_id.as_str()))
                    .map(|leaf| (tab.id.clone(), leaf.id.clone(), false))
                    .or_else(|| {
                        tab.drawer_shells()
                            .iter()
                            .any(|id| id == &session_id)
                            .then(|| (tab.id.clone(), tab.focused_pane_id.clone(), true))
                    })
            });
        let Some((tab_id, source_pane_id, is_drawer_shell)) = source else {
            open_local_non_preview(target, settings.file_link_open_in, panel, cx);
            return;
        };
        let origin = PeerFilesOrigin::TabPane {
            tab_id,
            source_pane_id,
            from_click: true,
        };
        let guard = self.capture_open_peer_guard(
            &origin,
            seq,
            is_drawer_shell,
            is_drawer_shell.then_some(session_id),
            cx,
        );
        #[cfg(test)]
        let gate = self.peer_files.next_link_probe_gate.take();
        #[cfg(test)]
        let gate_completed = gate.as_ref().map(|g| std::sync::Arc::clone(&g.completed));
        let path = target.path.clone();
        let task = cx.background_spawn(async move {
            #[cfg(test)]
            if let Some(gate) = gate {
                gate.entered
                    .store(true, std::sync::atomic::Ordering::Release);
                let _ = gate.rx.await;
            }
            probe_peer_link(&path, true)
        });
        cx.spawn(async move |weak, cx| {
            let probe = task.await;
            let _ = weak.update(cx, |this, cx| {
                if !this.open_peer_guard_valid(&guard, cx) {
                    #[cfg(test)]
                    if let Some(done) = gate_completed {
                        done.store(true, std::sync::atomic::Ordering::Release);
                    }
                    return;
                }
                let settings = this.settings(cx).clone();
                let panel = FileLinkPanelState::for_peer_pane(&settings);
                let decision = decide_file_link(
                    &target.path,
                    probe.size,
                    probe.content,
                    true,
                    settings.file_link_open_in,
                    panel,
                );
                if decision != FileLinkDecision::Preview {
                    open_local_terminal_decision(decision, target, probe.content, cx);
                    #[cfg(test)]
                    if let Some(done) = gate_completed {
                        done.store(true, std::sync::atomic::Ordering::Release);
                    }
                    return;
                }
                let Some(canonical) = probe.canonical else {
                    open_local_terminal_decision(
                        FileLinkDecision::Editor,
                        target,
                        probe.content,
                        cx,
                    );
                    #[cfg(test)]
                    if let Some(done) = gate_completed {
                        done.store(true, std::sync::atomic::Ordering::Release);
                    }
                    return;
                };
                let Some(window_handle) = this.peer_files.window_handle else {
                    open_local_terminal_decision(
                        FileLinkDecision::Editor,
                        target,
                        probe.content,
                        cx,
                    );
                    #[cfg(test)]
                    if let Some(done) = gate_completed {
                        done.store(true, std::sync::atomic::Ordering::Release);
                    }
                    return;
                };
                let weak_open = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = weak_open.update(cx, |root, cx| {
                            root.open_peer_files_with_guard(
                                origin,
                                PeerFilesIntent::OpenLink { target, canonical },
                                guard,
                                window,
                                cx,
                            );
                        });
                    });
                    #[cfg(test)]
                    if let Some(done) = gate_completed {
                        done.store(true, std::sync::atomic::Ordering::Release);
                    }
                });
            });
        })
        .detach();
    }

    // ── Rendering (`RTaEA` 34 px Aligned Peer Pane) ────────────────────

    pub(crate) fn render_peer_files_pane(
        &mut self,
        leaf: &PaneLeaf,
        layout: &PaneLayout,
        allow_resize: bool,
        incoming_target_size: Option<Size<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = leaf
            .files_app()
            .expect("render_peer_files_pane requires Files leaf")
            .clone();
        let tab_id = layout.id.clone();
        let pane_id = leaf.id.clone();
        let focused = layout.focused_pane_id == pane_id;
        let grouped = layout.root.leaves().len() > 1;
        let maximized = self.panes.is_pane_maximized(layout, &pane_id);
        let settings = self.settings(cx).clone();
        let files_enabled = settings.files_view;
        let changes_enabled = settings.changes_view;
        let zoom = settings.app_zoom;
        let passive = self.is_passive_local_tab(layout, cx);
        let key = PaneKey::new(&tab_id, &pane_id);
        let project_id = self.tab_project_id(layout, cx);
        let context = self.peer_files_context(&tab_id, &pane_id, project_id, &state);

        // Ensure bundle exists and has current context.
        let bundle = self
            .peer_files
            .bundles
            .entry(key.clone())
            .or_insert_with(|| PeerFilesBundle::new(context.clone(), cx));
        bundle.update_context(&context, cx);
        let pane_bounds = bundle.pane_bounds.clone();

        let mut grip_element: Option<AnyElement> = grouped.then(|| {
            let drag_pane = pane_id.clone();
            let label = picker::folder_name(&state.root);
            div()
                .id(SharedString::from(format!("pane-grip-{pane_id}")))
                .debug_selector({
                    let pane_id = pane_id.clone();
                    move || format!("PANE_DRAG_GRIP:{pane_id}")
                })
                .flex_none()
                .mr(rems(4. / 16.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.focus_pane(&drag_pane, cx);
                    }),
                )
                .child(
                    svg()
                        .path("grip-vertical.svg")
                        .size(rems(14. / 16.))
                        .text_color(theme::faint())
                        .group_hover("pane-header", |grip| grip.text_color(theme::muted()))
                        .hover(|grip| grip.text_color(theme::text())),
                )
                .when(
                    !passive && self.front_page_client(cx).supports(&["layout"]),
                    |grip| {
                        grip.cursor(CursorStyle::OpenHand).on_drag(
                            PaneDrag {
                                tab_id: tab_id.clone(),
                                pane_id: pane_id.clone(),
                                label,
                                icon: ChatIcon::generic("files.svg"),
                                live: false,
                            },
                            |drag: &PaneDrag, _, _, cx: &mut App| cx.new(|_| drag.clone()),
                        )
                    },
                )
                .into_any_element()
        });

        let split_menu = self
            .front_page_client(cx)
            .supports(&["layout"])
            .then(|| self.split_menu(SplitMenuSurface::Pane, &tab_id, &pane_id, window, cx));

        let maximize_btn = grouped.then(|| {
            let root = cx.entity();
            let target = pane_id.clone();
            let label = crate::i18n::text(if maximized {
                "ui.restore_split"
            } else {
                "ui.maximize_pane"
            });
            let tooltip =
                keymap::effective_binding("toggle-maximize-pane", &settings.keymap_overrides)
                    .map_or_else(
                        || label.to_owned(),
                        |combo| format!("{label} · {}", keymap::format_combo(&combo)),
                    );
            div()
                .flex_none()
                .debug_selector({
                    let pane_id = pane_id.clone();
                    move || format!("PANE_MAXIMIZE:{pane_id}")
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    IconButton::new(
                        SharedString::from(format!("maximize-pane-{pane_id}")),
                        if maximized {
                            "minimize-2.svg"
                        } else {
                            "maximize-2.svg"
                        },
                    )
                    .size(IconButtonSize::Sm)
                    .when(maximized, |button| button.variant(ButtonVariant::Secondary))
                    .tooltip(tooltip)
                    .on_press(move |window, cx| {
                        root.update(cx, |this, cx| {
                            this.toggle_maximize_pane(&target, window, cx)
                        });
                    }),
                )
        });

        let close_btn = {
            let close_root = cx.entity();
            let close_tab = tab_id.clone();
            let close_pane = pane_id.clone();
            let selector_pane = pane_id.clone();
            div()
                .debug_selector(move || format!("PANE_CLOSE:{selector_pane}"))
                .flex_none()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    IconButton::new(
                        SharedString::from(format!("close-pane-{pane_id}")),
                        "close.svg",
                    )
                    .size(IconButtonSize::Sm)
                    .tooltip(crate::i18n::text("ui.close_pane"))
                    .on_press(move |window, cx| {
                        let tab_id = close_tab.clone();
                        let pane_id = close_pane.clone();
                        close_root.update(cx, |this, cx| {
                            if this.tab_close_guarded() {
                                return;
                            }
                            this.close_peer_files_pane(&tab_id, &pane_id, window, cx);
                        });
                    }),
                )
        };

        let mut trailing_controls = Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .when(grouped && !focused, |controls| {
                    controls
                        .opacity(UNFOCUSED_HEADER_ACTIONS_OPACITY)
                        .group_hover("pane-header", |controls| controls.opacity(1.))
                })
                .children(split_menu)
                .children(maximize_btn)
                .child(close_btn),
        );

        let needs_macos_inset = (maximized || layout.root.leaves()[0].id == pane_id)
            && self.front_page_sidebar_collapsed()
            && cfg!(target_os = "macos");

        // Disabled state when neither navigator is available (both settings off,
        // or Files off on a confirmed non-Git plain folder).
        let known_git = self
            .peer_files
            .bundles
            .get(&key)
            .and_then(|b| b.is_git(cx))
            .or_else(|| self.pane_source_is_git(layout, &pane_id, Some(window), cx));
        let Some(active_nav) = effective_navigator_for_settings(
            state.navigator,
            files_enabled,
            changes_enabled,
            known_git,
        ) else {
            if let Some(bundle) = self.peer_files.bundles.get(&key) {
                bundle.deactivate(cx);
            }
            let disabled_close_root = cx.entity();
            let disabled_close_tab = tab_id.clone();
            let disabled_close_pane = pane_id.clone();
            let header = div()
                .flex_none()
                .h(rems(PANE_HEADER_HEIGHT / 16.))
                .pl(rems(if grouped { 8. } else { 14. } / 16.))
                .pr(rems(8. / 16.))
                .group("pane-header")
                .border_b_1()
                .border_color(theme::border())
                .flex()
                .items_center()
                .when(needs_macos_inset, |h| {
                    h.pl(px(self.workspace_titlebar_padding(window, cx)))
                        .children(self.render_collapsed_titlebar_spacer())
                })
                .children(grip_element.take())
                .child(
                    svg()
                        .flex_none()
                        .size(rems(14. / 16.))
                        .path("files.svg")
                        .text_color(theme::faint()),
                )
                .child(
                    div()
                        .ml_2()
                        .text_size(theme::text_ui())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::faint())
                        .child(crate::i18n::text("ui.files")),
                )
                .child(div().flex_1())
                .children(trailing_controls.take());
            let header = self.render_titlebar_drag_area("peer-files-header-drag", header, cx);
            let disabled_body = div()
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "FILES_PANE_DISABLED".into())
                })
                .flex_1()
                .min_h(px(0.))
                .px(px(28.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_center()
                .child(
                    svg()
                        .size(px(28.))
                        .path("files.svg")
                        .text_color(theme::faint()),
                )
                .child(
                    div()
                        .text_size(theme::text_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(crate::i18n::text("ui.files_pane_disabled_title")),
                )
                .child(
                    div()
                        .text_size(theme::text_ui())
                        .text_color(theme::muted())
                        .child(crate::i18n::text(if !files_enabled && !changes_enabled {
                            "ui.files_pane_disabled_body"
                        } else {
                            "ui.files_pane_file_tree_disabled_body"
                        })),
                )
                .child(
                    div().pt(px(8.)).child(
                        Button::new("files-disabled-close", crate::i18n::text("ui.close"))
                            .variant(ButtonVariant::Outline)
                            .debug_selector("FILES_DISABLED_CLOSE")
                            .on_press(move |window, cx| {
                                let t = disabled_close_tab.clone();
                                let p = disabled_close_pane.clone();
                                disabled_close_root.update(cx, |this, cx| {
                                    this.close_peer_files_pane(&t, &p, window, cx);
                                });
                            }),
                    ),
                )
                .into_any_element();
            return self.wrap_peer_files_card(
                &tab_id,
                &pane_id,
                focused,
                grouped,
                allow_resize,
                incoming_target_size,
                pane_bounds,
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(disabled_body)
                    .into_any_element(),
                window,
                cx,
            );
        };

        // At least one navigator is enabled and available for this root.
        let owner_id = self.composition.entity_id();

        // Callbacks bridging FilesView / ChangesView / UnifiedViewer back into NativeRoot.
        let begin_weak = cx.weak_entity();
        let begin_tab = tab_id.clone();
        let begin_pane = pane_id.clone();
        let commit_weak = cx.weak_entity();
        let commit_tab = tab_id.clone();
        let commit_pane = pane_id.clone();
        let on_root_selected = PeerRootSelectCallback {
            begin: Rc::new(move |cx| {
                let t = begin_tab.clone();
                let p = begin_pane.clone();
                begin_weak
                    .update(cx, |this, _| this.begin_peer_files_root_request(&t, &p))
                    .ok()
                    .flatten()
            }),
            commit: Rc::new(move |token, outcome, cx| {
                let t = commit_tab.clone();
                let p = commit_pane.clone();
                commit_weak
                    .update(cx, |this, cx| {
                        this.handle_peer_files_root_selected(&t, &p, token, outcome, cx)
                    })
                    .unwrap_or(false)
            }),
        };
        let filter_weak = cx.weak_entity();
        let ft_tab = tab_id.clone();
        let ft_pane = pane_id.clone();
        let on_tree_filter: PeerTreeFilterCallback = Rc::new(move |filter, cx| {
            let t = ft_tab.clone();
            let p = ft_pane.clone();
            let _ = filter_weak.update(cx, |this, cx| {
                this.handle_peer_files_tree_filter(&t, &p, filter, cx);
            });
        });
        let close_weak = cx.weak_entity();
        let cl_tab = tab_id.clone();
        let cl_pane = pane_id.clone();
        let on_peer_close: PanelCallback = Rc::new(move |window, cx| {
            let t = cl_tab.clone();
            let p = cl_pane.clone();
            let _ = close_weak.update(cx, |this, cx| {
                this.close_peer_files_pane(&t, &p, window, cx);
            });
        });

        let nav_width = clamp_file_tree_width(settings.file_tree_width);
        let measured_w = {
            let w = f32::from(pane_bounds.get().size.width) / zoom;
            if w > 0. {
                w
            } else {
                // Fallback to pane_bounds from `front_page_pane_bounds` on first frame.
                self.front_page_pane_bounds()
                    .get(&key)
                    .map_or(640., |s| f32::from(s.width) / zoom)
            }
        };
        let narrow = measured_w < FILE_VIEWER_MIN + nav_width + 1.;

        let (viewer, files_opt, changes_opt, narrow_show_nav) = {
            let bundle = self
                .peer_files
                .bundles
                .get_mut(&key)
                .expect("bundle inserted above");
            if !narrow && bundle.narrow_show_navigator {
                bundle.narrow_show_navigator = false;
            }
            match active_nav {
                FilesPaneNavigator::Files => {
                    let _ = bundle.ensure_files(&context, cx);
                }
                FilesPaneNavigator::Changes => {
                    let _ = bundle.ensure_changes(&context, cx);
                }
            }
            (
                bundle.viewer.clone(),
                bundle.files.clone(),
                bundle.changes.clone(),
                bundle.narrow_show_navigator,
            )
        };

        let has_tabs = viewer.read(cx).has_tabs();
        let tree_hidden = has_tabs && viewer.read(cx).tree_hidden;
        let show_doc_viewer = has_tabs && !(narrow && narrow_show_nav);
        let show_nav = !show_doc_viewer || (!narrow && !tree_hidden);
        let viewer_maximized = !grouped || maximized;

        let mut rail_watches = false;
        let mut changes_rail_shown = false;
        if let Some(files) = &files_opt {
            let show_files = show_nav && active_nav == FilesPaneNavigator::Files;
            let keep_finder = show_doc_viewer && !show_nav;
            let finder_return_root = cx.weak_entity();
            let finder_return_tab = tab_id.clone();
            let finder_return_pane = pane_id.clone();
            let on_finder_return: PeerFinderReturnCallback = Rc::new(move |focus, window, cx| {
                let root = finder_return_root.clone();
                let tab_id = finder_return_tab.clone();
                let pane_id = finder_return_pane.clone();
                window.defer(cx, move |window, cx| {
                    let _ = root.update(cx, |this, cx| {
                        this.sync_pane_for_finder_return(&tab_id, &pane_id, &focus, window, cx);
                    });
                });
            });
            files.update(cx, |v, cx| {
                v.set_context(context.clone(), cx);
                v.set_owner(Some(owner_id));
                v.set_panel_bounds(Some(pane_bounds.clone()));
                v.set_peer_callbacks(
                    Some(on_root_selected.clone()),
                    Some(on_tree_filter.clone()),
                    Some(on_peer_close.clone()),
                );
                v.set_peer_finder_return_callback(Some(on_finder_return));
                v.set_shown_keeping_finder(show_files, keep_finder, cx);
            });
            if show_files {
                rail_watches = true;
            }
        }
        if let Some(changes) = &changes_opt {
            let show_changes = show_nav && active_nav == FilesPaneNavigator::Changes;
            let mut not_in_git = false;
            changes.update(cx, |v, cx| {
                v.set_context(context.clone(), cx);
                v.set_owner(Some(owner_id));
                v.set_peer_callbacks(Some(on_root_selected.clone()), Some(on_peer_close.clone()));
                v.set_shown(show_changes, cx);
                not_in_git = v.is_not_in_git();
            });
            if show_changes && !not_in_git {
                rail_watches = true;
                changes_rail_shown = true;
            }
        }

        let nav_unavailable = match active_nav {
            FilesPaneNavigator::Files => files_opt
                .as_ref()
                .is_some_and(|f| f.read(cx).is_unavailable()),
            FilesPaneNavigator::Changes => changes_opt
                .as_ref()
                .is_some_and(|c| c.read(cx).is_unavailable()),
        };
        let show_empty_viewer = !has_tabs && !narrow && !nav_unavailable;
        let show_two_col = show_empty_viewer || (show_doc_viewer && show_nav);
        let doc_width = if show_two_col {
            (measured_w - nav_width - 1.).max(0.)
        } else {
            measured_w
        };

        let dirty = self
            .peer_files
            .bundles
            .get(&key)
            .is_some_and(|b| b.is_dirty(cx))
            || self
                .pane_review_count(layout, &pane_id, window, cx)
                .is_some();

        // Build segmented Files | Changes switch (`RTaEA`). Condenses to compact
        // icon-only pills on tight headers so Files, Changes, Split, Maximize and ×
        // never clip out of narrow panes.
        let switch_is_git = self.peer_files.bundles.get(&key).and_then(|b| b.is_git(cx));
        let build_nav_switch = |root_entity: Entity<NativeRoot>, compact: bool| -> AnyElement {
            let mut buttons = Vec::new();
            if files_enabled {
                let is_active = show_nav && active_nav == FilesPaneNavigator::Files;
                let r = root_entity.clone();
                let t = tab_id.clone();
                let p = pane_id.clone();
                let tip = keymap::effective_binding("show-files", &settings.keymap_overrides)
                    .map_or_else(
                        || crate::i18n::text("ui.files").to_owned(),
                        |combo| {
                            format!(
                                "{} · {}",
                                crate::i18n::text("ui.files"),
                                keymap::format_combo(&combo)
                            )
                        },
                    );
                buttons.push(
                    div()
                        .id(SharedString::from(format!("peer-nav-files-{pane_id}")))
                        .when(cfg!(test), move |el| {
                            el.debug_selector(move || {
                                if is_active {
                                    "PEER_FILES_TAB_FILES active".into()
                                } else {
                                    "PEER_FILES_TAB_FILES".into()
                                }
                            })
                        })
                        .h(px(22.))
                        .px(px(if compact { 5. } else { 8. }))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(if compact { 4. } else { 5. }))
                        .cursor_pointer()
                        .text_size(theme::text_meta())
                        .when(is_active, |el| {
                            el.bg(theme::raised())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                        })
                        .when(!is_active, |el| {
                            el.text_color(theme::muted())
                                .hover(|h| h.text_color(theme::text()))
                        })
                        .tooltip(move |_, cx| {
                            runner_app::ui::tooltip::tooltip_view(tip.clone(), cx)
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            let t = t.clone();
                            let p = p.clone();
                            r.update(cx, |this, cx| {
                                this.switch_peer_files_navigator(
                                    &t,
                                    &p,
                                    FilesPaneNavigator::Files,
                                    false,
                                    true,
                                    window,
                                    cx,
                                );
                            });
                        })
                        .child(
                            svg()
                                .flex_none()
                                .size(px(12.))
                                .path("files.svg")
                                .text_color(if is_active {
                                    theme::text()
                                } else {
                                    theme::muted()
                                }),
                        )
                        .when(!compact, |el| el.child(crate::i18n::text("ui.files")))
                        .into_any_element(),
                );
            }
            if changes_enabled {
                let disabled = switch_is_git == Some(false) && files_enabled;
                let is_active = !disabled && show_nav && active_nav == FilesPaneNavigator::Changes;
                let r = root_entity.clone();
                let t = tab_id.clone();
                let p = pane_id.clone();
                let tip = if disabled {
                    crate::i18n::text("changes.not_a_git_repo").to_owned()
                } else {
                    keymap::effective_binding("show-changes", &settings.keymap_overrides)
                        .map_or_else(
                            || crate::i18n::text("ui.changes").to_owned(),
                            |combo| {
                                format!(
                                    "{} · {}",
                                    crate::i18n::text("ui.changes"),
                                    keymap::format_combo(&combo)
                                )
                            },
                        )
                };
                buttons.push(
                    div()
                        .id(SharedString::from(format!("peer-nav-changes-{pane_id}")))
                        .when(cfg!(test), move |el| {
                            el.debug_selector(move || {
                                if disabled {
                                    "PEER_FILES_TAB_CHANGES disabled".into()
                                } else if is_active {
                                    "PEER_FILES_TAB_CHANGES active".into()
                                } else {
                                    "PEER_FILES_TAB_CHANGES".into()
                                }
                            })
                        })
                        .h(px(22.))
                        .px(px(if compact { 5. } else { 8. }))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(if compact { 4. } else { 5. }))
                        .text_size(theme::text_meta())
                        .when(disabled, |el| el.opacity(0.4).text_color(theme::faint()))
                        .when(!disabled, |el| el.cursor_pointer())
                        .when(is_active, |el| {
                            el.bg(theme::raised())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                        })
                        .when(!disabled && !is_active, |el| {
                            el.text_color(theme::muted())
                                .hover(|h| h.text_color(theme::text()))
                        })
                        .tooltip(move |_, cx| {
                            runner_app::ui::tooltip::tooltip_view(tip.clone(), cx)
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .when(!disabled, |el| {
                            el.on_click(move |_, window, cx| {
                                let t = t.clone();
                                let p = p.clone();
                                r.update(cx, |this, cx| {
                                    this.switch_peer_files_navigator(
                                        &t,
                                        &p,
                                        FilesPaneNavigator::Changes,
                                        false,
                                        true,
                                        window,
                                        cx,
                                    );
                                });
                            })
                        })
                        .child(
                            svg()
                                .flex_none()
                                .size(px(12.))
                                .path("git-compare.svg")
                                .text_color(if is_active {
                                    theme::text()
                                } else {
                                    theme::muted()
                                }),
                        )
                        .when(!compact, |el| el.child(crate::i18n::text("ui.changes")))
                        .when(dirty && !disabled, |el| {
                            el.child(
                                div()
                                    .when(cfg!(test), |d| {
                                        d.debug_selector(|| "PEER_FILES_CHANGES_DOT".into())
                                    })
                                    .flex_none()
                                    .size(px(5.))
                                    .rounded_full()
                                    .bg(theme::warning()),
                            )
                        })
                        .into_any_element(),
                );
            }
            div()
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "PEER_FILES_SWITCH".into())
                })
                .flex_none()
                .h(px(26.))
                .p(px(2.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .flex()
                .items_center()
                .gap(px(2.))
                .children(buttons)
                .into_any_element()
        };

        let root_entity = cx.entity();

        // Wire ViewerChrome for `UnifiedViewer`.
        let files_weak = files_opt.as_ref().map(Entity::downgrade);
        let changes_weak = changes_opt.as_ref().map(Entity::downgrade);
        let hidden_rail_focus = (!show_nav)
            .then(|| match active_nav {
                FilesPaneNavigator::Files => {
                    files_opt.as_ref().map(|f| f.read(cx).root_focus.clone())
                }
                FilesPaneNavigator::Changes => {
                    changes_opt.as_ref().map(|c| c.read(cx).root_focus.clone())
                }
            })
            .flatten();
        let finder_host = (!show_nav).then(|| files_weak.clone()).flatten();
        let esc_root = cx.weak_entity();
        let esc_tab = tab_id.clone();
        let esc_pane = pane_id.clone();
        let esc_files = files_weak.clone();
        let esc_changes = changes_weak.clone();
        let on_escape_to_rail: PanelCallback = Rc::new(move |window, cx| {
            let esc_root = esc_root.clone();
            let esc_tab = esc_tab.clone();
            let esc_pane = esc_pane.clone();
            let esc_files = esc_files.clone();
            let esc_changes = esc_changes.clone();
            window.defer(cx, move |window, cx| {
                let is_active = esc_root
                    .update(cx, |this, _| {
                        this.front_page_layout()
                            .is_some_and(|l| l.id == esc_tab && l.focused_pane_id == esc_pane)
                    })
                    .unwrap_or(false);
                if !is_active {
                    return;
                }
                match active_nav {
                    FilesPaneNavigator::Files => {
                        if let Some(files) = &esc_files {
                            let _ = files.update(cx, |v, cx| v.focus_tree(window, cx));
                        }
                    }
                    FilesPaneNavigator::Changes => {
                        if let Some(changes) = &esc_changes {
                            let _ = changes.update(cx, |v, cx| v.focus_default(window, cx));
                        }
                    }
                }
            });
        });
        let focus_changes = changes_weak.clone();
        let on_diff_focus_in: PanelCallback = Rc::new(move |_, cx| {
            if let Some(changes) = focus_changes.clone() {
                cx.defer(move |cx| {
                    let _ = changes.update(cx, |v, cx| v.on_viewer_diff_focused(cx));
                });
            }
        });
        let tab_files = files_weak;
        let tab_changes = changes_weak.clone();
        let on_tab_activated: TabActivatedCallback = Rc::new(move |key, cx| {
            let key = key.cloned();
            let tab_files = tab_files.clone();
            let tab_changes = tab_changes.clone();
            cx.defer(move |cx| {
                if let Some(files) = &tab_files
                    && let Some(key) = &key
                {
                    if let Some(path) = key.root_path().map(str::to_owned) {
                        let _ = files.update(cx, |v, cx| v.reveal_in_tree(&path, cx));
                    } else {
                        let _ = files.update(cx, |v, cx| v.clear_tree_selection(cx));
                    }
                }
                if let Some(changes) = &tab_changes {
                    let _ = changes.update(cx, |v, cx| v.sync_active_tab(key.as_ref(), cx));
                }
            });
        });
        let viewed_changes = changes_weak.clone();
        let on_viewed_toggled: ViewedToggledCallback =
            Rc::new(move |root, target, path, old_blob, new_blob, viewed, cx| {
                if let Some(changes) = viewed_changes.clone() {
                    let root = root.to_path_buf();
                    let target = target.clone();
                    let path = path.to_owned();
                    let old_blob = old_blob.map(str::to_owned);
                    let new_blob = new_blob.map(str::to_owned);
                    cx.defer(move |cx| {
                        let _ = changes.update(cx, |v, cx| {
                            v.apply_viewer_viewed_optimistic(
                                &root,
                                &target,
                                &path,
                                old_blob.as_deref(),
                                new_blob.as_deref(),
                                viewed,
                                cx,
                            );
                        });
                    });
                }
            });
        let viewed_err_changes = changes_weak;
        let on_viewed_error: ViewedErrorCallback = Rc::new(move |msg, cx| {
            if let Some(changes) = viewed_err_changes.clone() {
                cx.defer(move |cx| {
                    let _ = changes.update(cx, |v, cx| v.on_viewer_viewed_error(msg, cx));
                });
            }
        });

        let doc_open_weak = cx.weak_entity();
        let doc_open_key = key.clone();
        let on_document_opened: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let k = doc_open_key.clone();
            let _ = doc_open_weak.update(cx, |this, cx| {
                if let Some(bundle) = this.peer_files.bundles.get_mut(&k)
                    && bundle.narrow_show_navigator
                {
                    bundle.narrow_show_navigator = false;
                    cx.notify();
                }
            });
        });

        let toggle_nav_weak = cx.weak_entity();
        let toggle_nav_key = key.clone();
        let peer_toggle_navigator: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let k = toggle_nav_key.clone();
            let _ = toggle_nav_weak.update(cx, |this, cx| {
                if let Some(bundle) = this.peer_files.bundles.get_mut(&k) {
                    if narrow {
                        bundle.narrow_show_navigator = true;
                    } else {
                        bundle.viewer.update(cx, |v, cx| {
                            if v.has_tabs() {
                                v.tree_hidden = !v.tree_hidden;
                                cx.notify();
                            }
                        });
                    }
                    cx.notify();
                }
            });
        });

        let on_request_maximize: Option<PanelMaximizeCallback> = grouped.then(|| {
            let max_weak = cx.weak_entity();
            let max_tab = tab_id.clone();
            let max_pane = pane_id.clone();
            Rc::new(move |maximize: bool, window: &mut Window, cx: &mut App| {
                let t = max_tab.clone();
                let p = max_pane.clone();
                let _ = max_weak.update(cx, |this, cx| {
                    this.set_pane_maximized(&t, &p, maximize, window, cx);
                });
            }) as PanelMaximizeCallback
        });

        // In narrow single-column document mode (or when a macOS collapsed-sidebar
        // titlebar reserve leaves too little room on a merged header), keep the 34 px
        // peer pane header above the document tab strip so Files/Changes, Split,
        // Maximize and Close never clip beside Code/Diff and preview controls.
        let macos_reserve = if needs_macos_inset {
            // `workspace_titlebar_padding` (~89 pt) + `WINDOW_NAVIGATION_SPACE` (92 pt) + gap (4 pt).
            self.workspace_titlebar_padding(window, cx) / zoom + 96.
        } else {
            0.
        };
        let separate_pane_header =
            show_doc_viewer && !show_nav && (narrow || measured_w - macos_reserve < 360.);
        let macos_inset_for_viewer =
            (show_doc_viewer && !separate_pane_header && needs_macos_inset).then(|| {
                (
                    self.workspace_titlebar_padding(window, cx),
                    self.render_collapsed_titlebar_spacer(),
                )
            });
        let viewer_leading = (show_doc_viewer && !separate_pane_header)
            .then(|| grip_element.take())
            .flatten();
        let viewer_trailing = (show_doc_viewer && !show_nav && !separate_pane_header).then(|| {
            let compact = measured_w - macos_reserve < 580.;
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(build_nav_switch(root_entity.clone(), compact))
                .children(trailing_controls.take())
                .into_any_element()
        });

        let chrome = ViewerChrome {
            show_rail_column: show_nav,
            hidden_rail_focus,
            finder_host,
            maximize_control: None,
            collapse_when_rail_hidden: None,
            macos_titlebar_inset: macos_inset_for_viewer,
            wrap_titlebar: None,
            peer_leading: viewer_leading,
            peer_trailing: viewer_trailing,
            hide_rail_toggle: separate_pane_header,
            peer_toggle_navigator: Some(peer_toggle_navigator),
            on_document_opened: Some(on_document_opened),
            on_escape_to_rail: Some(on_escape_to_rail),
            on_diff_focus_in: Some(on_diff_focus_in),
            on_tab_activated: Some(on_tab_activated),
            on_viewed_toggled: Some(on_viewed_toggled),
            on_viewed_error: Some(on_viewed_error),
        };
        viewer.update(cx, |v, cx| {
            v.set_context(context.clone(), cx);
            v.set_owner(Some(owner_id));
            v.set_peer_doc_width(Some(doc_width), cx);
            v.set_maximized(viewer_maximized, cx);
            v.set_on_request_maximize(on_request_maximize);
            v.set_chrome(chrome);
            v.set_shown(show_doc_viewer, rail_watches, changes_rail_shown, cx);
        });
        if changes_rail_shown && let Some(changes) = &changes_opt {
            changes.update(cx, |v, cx| v.sync_viewer_watch_status(cx));
        }

        // Compose a single-pane peer header (for narrow/tight document mode or
        // navigator-only mode). Accounts for the full macOS collapsed-sidebar
        // reserve (`workspace_titlebar_padding` + 92 pt nav spacer) and drops
        // controls onto a full-width row below the titlebar reserve if the
        // remaining space is too tight even for compact icon pills.
        let mut build_peer_top_header = |back_to_doc_btn: Option<AnyElement>| -> AnyElement {
            let back_extra = if back_to_doc_btn.is_some() { 28. } else { 0. };
            let full_min = if grouped { 288. } else { 248. } + back_extra;
            let compact_min = if grouped { 192. } else { 152. } + back_extra;
            let avail = measured_w - macos_reserve;
            if needs_macos_inset && avail < compact_min {
                let titlebar_row = div()
                    .flex_none()
                    .h(rems(PANE_HEADER_HEIGHT / 16.))
                    .pl(px(self.workspace_titlebar_padding(window, cx)))
                    .pr(rems(8. / 16.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(self.render_collapsed_titlebar_spacer());
                let titlebar_row =
                    self.render_titlebar_drag_area("peer-files-header-drag", titlebar_row, cx);
                let compact = measured_w < full_min;
                let controls_row = div()
                    .flex_none()
                    .h(rems(PANE_HEADER_HEIGHT / 16.))
                    .pl(rems(if grouped { 8. } else { 14. } / 16.))
                    .pr(rems(8. / 16.))
                    .group("pane-header")
                    .border_b_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(grip_element.take())
                    .child(build_nav_switch(root_entity.clone(), compact))
                    .children(back_to_doc_btn)
                    .child(div().flex_1().min_w(px(0.)))
                    .children(trailing_controls.take());
                return div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(titlebar_row)
                    .child(controls_row)
                    .into_any_element();
            }
            let compact = avail < full_min;
            let header = div()
                .flex_none()
                .h(rems(PANE_HEADER_HEIGHT / 16.))
                .pl(rems(if grouped { 8. } else { 14. } / 16.))
                .pr(rems(8. / 16.))
                .group("pane-header")
                .border_b_1()
                .border_color(theme::border())
                .flex()
                .items_center()
                .gap_1()
                .when(needs_macos_inset, |h| {
                    h.pl(px(self.workspace_titlebar_padding(window, cx)))
                        .children(self.render_collapsed_titlebar_spacer())
                })
                .children(grip_element.take())
                .child(build_nav_switch(root_entity.clone(), compact))
                .children(back_to_doc_btn)
                .child(div().flex_1().min_w(px(0.)))
                .children(trailing_controls.take());
            self.render_titlebar_drag_area("peer-files-header-drag", header, cx)
                .into_any_element()
        };

        let focus_peer_on_capture = {
            let root = root_entity.clone();
            let tab_id = tab_id.clone();
            let pane_id = pane_id.clone();
            move |el: gpui::Div| {
                let root = root.clone();
                let tab_id = tab_id.clone();
                let pane_id = pane_id.clone();
                el.capture_any_mouse_down(move |event, _, cx| {
                    if !matches!(event.button, MouseButton::Left | MouseButton::Right) {
                        return;
                    }
                    root.update(cx, |this, cx| {
                        let focused_session = this.front_page_layout().and_then(|layout| {
                            (layout.id == tab_id && layout.focused_pane_id != pane_id)
                                .then(|| layout.focused_session_id().map(str::to_owned))
                        });
                        if let Some(session_id) = focused_session {
                            if let Some(sid) = session_id {
                                this.peer_files.record_active_session(&tab_id, &sid);
                            }
                            this.focus_pane(&pane_id, cx);
                        }
                    });
                })
            }
        };

        // Compose inner pane content:
        // 1. Two-column (`[UnifiedViewer | Navigator]` or `[EmptyViewer | Navigator]`, `UdrRU`)
        //    when `show_two_col`
        // 2. Document-only (`[UnifiedViewer]`, with dedicated 34 px pane header above when narrow/tight)
        // 3. Navigator-only (`[34 px Peer Header / Navigator]`) when narrow or unavailable
        let inner_content = if show_two_col {
            let nav_compact = nav_width < if grouped { 270. } else { 248. };
            let nav_switch = build_nav_switch(root_entity.clone(), nav_compact);
            let nav_header = div()
                .flex_none()
                .h(rems(PANE_HEADER_HEIGHT / 16.))
                .px(rems(if nav_compact { 6. } else { 8. } / 16.))
                .group("pane-header")
                .border_b_1()
                .border_color(theme::border())
                .flex()
                .items_center()
                .gap(px(if nav_compact { 2. } else { 4. }))
                .child(nav_switch)
                .child(div().flex_1().min_w(px(0.)))
                .children(trailing_controls.take());
            let nav_header =
                self.render_titlebar_drag_area("peer-files-nav-header-drag", nav_header, cx);
            let nav_body = match active_nav {
                FilesPaneNavigator::Files => files_opt
                    .map(IntoElement::into_any_element)
                    .unwrap_or_else(|| div().flex_1().into_any_element()),
                FilesPaneNavigator::Changes => changes_opt
                    .map(IntoElement::into_any_element)
                    .unwrap_or_else(|| div().flex_1().into_any_element()),
            };
            let viewer_id = viewer.entity_id();
            let tree_resizing = viewer.read(cx).tree_resizing;
            let gutter_pane = pane_id.clone();
            let resize = resize_strip(
                "peer-file-tree-resize",
                ResizeAxis::Columns,
                tree_resizing,
                runner_app::ui::resize::RESIZE_GRAB,
                zoom,
                Some(theme::border()),
                false,
            )
            .id(SharedString::from(format!(
                "peer-file-tree-resize-{pane_id}"
            )))
            .when(cfg!(test), move |handle| {
                let p = gutter_pane.clone();
                handle.debug_selector(move || format!("PEER_FILE_TREE_GUTTER:{p}"))
            })
            .absolute()
            .top_0()
            .right(px(nav_width * zoom - resize_strip_inset(zoom)))
            .on_drag(
                PeerFileTreeResizeDrag { viewer_id },
                |drag: &PeerFileTreeResizeDrag, _, _, cx: &mut App| cx.new(|_| *drag),
            );
            let left_column = if show_doc_viewer {
                focus_peer_on_capture(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(viewer.clone()),
                )
            } else {
                let empty_click_root = root_entity.clone();
                let empty_click_tab = tab_id.clone();
                let empty_click_pane = pane_id.clone();
                let empty_prompt = div()
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "PEER_FILES_EMPTY_VIEWER".into())
                    })
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .bg(theme::bg())
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(rems(12. / 16.))
                    .px(rems(1.))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        let t = empty_click_tab.clone();
                        let p = empty_click_pane.clone();
                        empty_click_root.update(cx, |this, cx| {
                            this.focus_peer_files_pane(&t, &p, active_nav, window, cx);
                        });
                    })
                    .child(
                        svg()
                            .flex_none()
                            .size(rems(25. / 16.))
                            .path("file-text.svg")
                            .text_color(theme::faint()),
                    )
                    .child(
                        div()
                            .text_size(theme::text_body())
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme::muted())
                            .text_center()
                            .child(crate::i18n::text("files.select_file_to_preview")),
                    );
                let top_strip = div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(rems(PANE_HEADER_HEIGHT / 16.))
                    .pl(px(8.))
                    .pr(px(8.))
                    .group("pane-header")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(needs_macos_inset, |header| {
                        header
                            .pl(px(self.workspace_titlebar_padding(window, cx)))
                            .children(self.render_collapsed_titlebar_spacer())
                    })
                    .children(grip_element.take());
                let top_strip =
                    self.render_titlebar_drag_area("peer-files-empty-header-drag", top_strip, cx);
                focus_peer_on_capture(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(empty_prompt)
                        .child(top_strip),
                )
            };
            let nav_pane = pane_id.clone();
            let drag_viewer = viewer.clone();
            let drop_viewer = viewer.clone();
            let up_viewer = viewer.clone();
            let up_out_viewer = viewer;
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .flex()
                .flex_row()
                .child(left_column)
                .child(
                    div()
                        .when(cfg!(test), move |el| {
                            let p = nav_pane.clone();
                            el.debug_selector(move || format!("PEER_FILES_NAV_COLUMN:{p}"))
                        })
                        .flex_none()
                        .w(rems(nav_width / 16.))
                        .h_full()
                        .min_h(px(0.))
                        .bg(theme::panel())
                        .flex()
                        .flex_col()
                        .child(nav_header)
                        .child(focus_peer_on_capture(
                            div()
                                .flex_1()
                                .min_h(px(0.))
                                .min_w(px(0.))
                                .pb(rems(8. / 16.))
                                .flex()
                                .flex_col()
                                .child(nav_body),
                        )),
                )
                .child(resize)
                .on_drag_move::<PeerFileTreeResizeDrag>(
                    move |event: &DragMoveEvent<PeerFileTreeResizeDrag>, _, cx| {
                        if event.drag(cx).viewer_id != viewer_id {
                            return;
                        }
                        let tree = f32::from(event.bounds.right() - event.event.position.x) / zoom;
                        let total = f32::from(event.bounds.size.width) / zoom;
                        drag_viewer.update(cx, |v, cx| v.resize_peer_tree(tree, total, cx));
                    },
                )
                .on_drop(move |drag: &PeerFileTreeResizeDrag, _, cx| {
                    if drag.viewer_id != viewer_id {
                        return;
                    }
                    drop_viewer.update(cx, |v, cx| v.finish_tree_resize(cx));
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    up_viewer.update(cx, |v, cx| v.finish_tree_resize(cx));
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    up_out_viewer.update(cx, |v, cx| v.finish_tree_resize(cx));
                })
                .into_any_element()
        } else if show_doc_viewer {
            let pane_header = separate_pane_header.then(|| build_peer_top_header(None));
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .flex()
                .flex_col()
                .children(pane_header)
                .child(focus_peer_on_capture(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(viewer),
                ))
                .into_any_element()
        } else {
            // Navigator-only (either no open tabs, or narrow single-column showing navigator).
            let back_to_doc_btn = (narrow && has_tabs).then(|| {
                let back_root = root_entity.clone();
                let back_key = key.clone();
                div()
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        IconButton::new(
                            SharedString::from(format!("peer-back-to-doc-{pane_id}")),
                            "file-text.svg",
                        )
                        .size(IconButtonSize::Sm)
                        .tooltip(crate::i18n::text("viewer.code"))
                        .on_press(move |_, cx| {
                            let k = back_key.clone();
                            back_root.update(cx, |this, cx| {
                                if let Some(bundle) = this.peer_files.bundles.get_mut(&k) {
                                    bundle.narrow_show_navigator = false;
                                    cx.notify();
                                }
                            });
                        }),
                    )
                    .into_any_element()
            });
            let header = build_peer_top_header(back_to_doc_btn);
            let nav_body = match active_nav {
                FilesPaneNavigator::Files => files_opt
                    .map(IntoElement::into_any_element)
                    .unwrap_or_else(|| div().flex_1().into_any_element()),
                FilesPaneNavigator::Changes => changes_opt
                    .map(IntoElement::into_any_element)
                    .unwrap_or_else(|| div().flex_1().into_any_element()),
            };
            div()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(header)
                .child(focus_peer_on_capture(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .min_w(px(0.))
                        .pb(rems(8. / 16.))
                        .flex()
                        .flex_col()
                        .child(nav_body),
                ))
                .into_any_element()
        };

        self.wrap_peer_files_card(
            &tab_id,
            &pane_id,
            focused,
            grouped,
            allow_resize,
            incoming_target_size,
            pane_bounds,
            inner_content,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_peer_files_card(
        &self,
        tab_id: &str,
        pane_id: &str,
        focused: bool,
        grouped: bool,
        allow_resize: bool,
        incoming_target_size: Option<Size<Pixels>>,
        pane_bounds: Rc<Cell<Bounds<Pixels>>>,
        content: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let measure_root = cx.entity();
        let measured = PaneKey::new(tab_id, pane_id);
        let drop_key = measured.clone();
        let preview = self.panes.drop_preview_for(&drop_key);
        let bounds_cell = pane_bounds;
        let measure_canvas = allow_resize.then(|| {
            canvas(
                |_, _, _| {},
                move |bounds, _, _, cx| {
                    let prev_bounds = bounds_cell.get();
                    bounds_cell.set(bounds);
                    measure_root.update(cx, |this, this_cx| {
                        let size_changed =
                            this.front_page_pane_bounds().get(&measured) != Some(&bounds.size);
                        let width_changed = (f32::from(prev_bounds.size.width)
                            - f32::from(bounds.size.width))
                        .abs()
                            > 0.5;
                        if !size_changed && !width_changed {
                            return;
                        }
                        this.front_page_pane_bounds_mut()
                            .insert(measured.clone(), bounds.size);
                        this_cx.notify();
                    });
                },
            )
            .absolute()
            .inset_0()
        });
        let pane_id_for_focus = pane_id.to_owned();
        let selector_pane = pane_id.to_owned();
        let card = div()
            .id(SharedString::from(format!("pane-{pane_id}")))
            .debug_selector(move || format!("PANE_ISLAND:{selector_pane}"))
            .when(cfg!(test), |el| {
                let p = pane_id.to_owned();
                el.debug_selector(move || format!("PEER_FILES_PANE:{p}"))
            })
            .relative()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(rems(runner_app::ui::work_card::ISLAND_CORNER_RADIUS / 16.))
            .border(runner_app::ui::work_card::island_hairline(window))
            .border_color(runner_app::ui::work_card::island_border_color(
                focused, window,
            ))
            .bg(theme::bg())
            .children(measure_canvas);
        let wrapped_content = div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .opacity(pane_body_opacity(grouped, focused))
            .child(content);
        let card = match incoming_target_size {
            Some(target_size) => card.items_center().justify_center().child(
                div()
                    .flex_none()
                    .w(target_size.width)
                    .h(target_size.height)
                    .flex()
                    .flex_col()
                    .child(wrapped_content),
            ),
            None => card.child(wrapped_content),
        };
        card.children(preview.map(|side| {
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    window.paint_quad(quad(
                        drop_preview(bounds, side),
                        px(0.),
                        theme::with_alpha(theme::accent(), 0.12),
                        px(1.),
                        theme::accent(),
                        BorderStyle::Solid,
                    ));
                },
            )
            .absolute()
            .inset_0()
        }))
        .on_drag_move::<PaneDrag>(cx.listener(
            move |this, event: &DragMoveEvent<PaneDrag>, _, cx| {
                let drag = event.drag(cx);
                let next = if event.bounds.contains(&event.event.position) {
                    let side = drop_side(event.bounds, event.event.position);
                    (drag.tab_id == drop_key.tab_id
                        && drag.pane_id != drop_key.pane_id
                        && drop_allowed(Some(event.bounds.size), side, this.settings(cx).app_zoom))
                    .then(|| (drop_key.clone(), side))
                } else if this.panes.is_drop_target(&drop_key) {
                    None
                } else {
                    return;
                };
                if this.panes.update_drop_target(next) {
                    cx.notify();
                }
            },
        ))
        .on_drop(cx.listener(|this, drag: &PaneDrag, window, cx| {
            this.apply_pane_drop(drag, window, cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.focus_pane(&pane_id_for_focus, cx);
            }),
        )
        .into_any_element()
    }
}
