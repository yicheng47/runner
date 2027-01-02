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
    checkout_alias_lookup_key, is_existing_dir, is_wsl_unc_lexical, normalize_checkout_path,
    normalize_checkout_path_lexical, normalized_checkout_starts_with,
    same_normalized_checkout_path,
};
use runner_core::pane_layout::{FilesPaneNavigator, FilesPaneState, PaneApp, PaneLayout, PaneLeaf};
use runner_core::protocol::files::FilesRootOutcome;

use super::files_placement::{
    decide_direct_files_pane_action, decide_files_placement, decide_peer_root_selection,
    effective_navigator_for_settings, find_sibling_anchor, DirectFilesPaneDecision,
    DirectFilesPaneInput, FallbackTabCandidate, FilesPlacementDecision, FilesPlacementInput,
    HiddenCheckoutKey, HiddenRestoreInfo, HiddenSiblingAnchor, PathResolutionBatch,
    PeerRootSelectionDecision, PeerRootSelectionInput, PlacementDestination, PlacementIntent,
    PlacementOrigin, ResolvedCheckoutKey, ResolvedPathBatch, SourcePathEntry, SourcePathSpec,
};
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
    picker, relative_in, relative_in_canonical, FilesView, PeerFinderReturnCallback,
    PeerRootCommit, PeerRootRequest, PeerRootSelectCallback, PeerTreeFilterCallback, ShowPreview,
    TabActivatedCallback, UnifiedViewer, ViewedErrorCallback, ViewedToggledCallback, ViewerChrome,
};
use crate::surfaces::front_page::tab_write::{TabEdit, TabWrite};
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
    nav_visible: bool,
    pub(crate) nav_width: f32,
    pub(crate) pane_bounds: Rc<Cell<Bounds<Pixels>>>,
    pane_focus: gpui::FocusHandle,
    focus_subscription: Option<(PaneKey, gpui::Subscription)>,
    resolved_root: Option<(PathBuf, PathBuf, ResolvedCheckoutKey)>,
    #[cfg(test)]
    assert_no_foreground_fs: bool,
}

impl PeerFilesBundle {
    pub(super) fn new(context: PanelContext, cx: &mut App) -> Self {
        let nav_width = clamp_file_tree_width(
            crate::app_store::global_app_store(cx)
                .read(cx)
                .settings
                .file_tree_width,
        );
        let resolved_root = context.peer_root.as_ref().and_then(|spec| {
            spec.normalized_root.as_ref().map(|norm| {
                (
                    spec.root.clone(),
                    norm.clone(),
                    ResolvedCheckoutKey::from_normalized(norm),
                )
            })
        });
        let pane_focus = cx.focus_handle();
        let viewer = cx.new(|cx| UnifiedViewer::new(context, cx));
        Self {
            viewer,
            files: None,
            changes: None,
            narrow_show_navigator: false,
            nav_visible: true,
            nav_width,
            pane_bounds: Rc::default(),
            pane_focus,
            focus_subscription: None,
            resolved_root,
            #[cfg(test)]
            assert_no_foreground_fs: false,
        }
    }

    fn set_resolved_root(
        &mut self,
        raw_root: PathBuf,
        normalized_root: PathBuf,
        key: ResolvedCheckoutKey,
    ) {
        self.resolved_root = Some((raw_root, normalized_root, key));
    }

    fn resolved_identity_for(
        &self,
        raw_root: &Path,
        cx: &App,
    ) -> Option<(PathBuf, ResolvedCheckoutKey)> {
        let wanted = checkout_alias_lookup_key(raw_root);
        if let Some((recorded, normalized, key)) = &self.resolved_root
            && checkout_alias_lookup_key(recorded) == wanted
        {
            return Some((normalized.clone(), key.clone()));
        }
        self.viewer
            .read(cx)
            .normalized_root_for(raw_root)
            .map(|norm| {
                let key = ResolvedCheckoutKey::from_normalized(&norm);
                (norm, key)
            })
    }

    fn resolved_key_for(&self, raw_root: &Path, cx: &App) -> Option<ResolvedCheckoutKey> {
        self.resolved_identity_for(raw_root, cx).map(|(_, key)| key)
    }

    fn resolved_normalized_for(&self, raw_root: &Path, cx: &App) -> Option<PathBuf> {
        self.resolved_identity_for(raw_root, cx)
            .map(|(norm, _)| norm)
    }

    fn stamp_normalized_root(&self, raw_root: &Path, normalized_root: &Path, cx: &mut App) {
        self.viewer.update(cx, |v, _| {
            v.stamp_peer_root_normalized(raw_root, normalized_root)
        });
        if let Some(files) = &self.files {
            files.update(cx, |v, _| {
                v.stamp_peer_root_normalized(raw_root, normalized_root)
            });
        }
        if let Some(changes) = &self.changes {
            changes.update(cx, |v, _| {
                v.stamp_peer_root_normalized(raw_root, normalized_root)
            });
        }
    }

    pub(super) fn deactivate(&self, cx: &mut App) {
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
        #[cfg(test)]
        let assert_no_fs = self.assert_no_foreground_fs;
        let changes = cx.new(|cx| {
            #[cfg_attr(not(test), allow(unused_mut))]
            let mut view = ChangesView::new(ctx_clone, viewer, cx);
            #[cfg(test)]
            {
                view.assert_no_foreground_canon = assert_no_fs;
            }
            view
        });
        self.changes = Some(changes.clone());
        changes
    }

    fn update_context(&self, context: &PanelContext, accepting: Option<EntityId>, cx: &mut App) {
        self.viewer
            .update(cx, |v, cx| v.set_context(context.clone(), cx));
        if let Some(files) = &self.files
            && Some(files.entity_id()) != accepting
        {
            files.update(cx, |v, cx| v.set_context(context.clone(), cx));
        }
        if let Some(changes) = &self.changes
            && Some(changes.entity_id()) != accepting
        {
            changes.update(cx, |v, cx| v.set_context(context.clone(), cx));
        }
    }

    fn is_viewer_only(&self, cx: &App) -> bool {
        let viewer = self.viewer.read(cx);
        viewer.has_tabs() && (viewer.tree_hidden || !self.nav_visible)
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

pub(super) struct HiddenPeerFiles {
    pub(super) root: PathBuf,
    pub(super) tree_filter: Option<String>,
    pub(super) navigator: FilesPaneNavigator,
    pub(super) bundle: PeerFilesBundle,
    pub(super) anchor: Option<HiddenSiblingAnchor>,
    pub(super) hidden_seq: u64,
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
    pub(super) hidden: HashMap<(String, HiddenCheckoutKey), Vec<HiddenPeerFiles>>,
    hidden_seq: u64,
    pub(super) fallback_tabs: HashMap<(String, ResolvedCheckoutKey), String>,
    pub(crate) last_active_session_by_tab: HashMap<String, String>,
    pub(crate) files_focus_recency_by_tab: HashMap<String, Vec<String>>,
    pub(crate) invoking_session_by_pane: HashMap<PaneKey, String>,
    pub(crate) open_seq: u64,
    pub(crate) committing_tab: Option<String>,
    pending_root_focus_pane: Option<(
        u64,
        String,
        crate::surfaces::front_page::client::LocalPlacement,
    )>,
    link_hover: Option<PeerLinkHover>,
    link_waiter: Option<ShowPreview>,
    #[cfg(test)]
    pub(crate) next_choose_folder: Option<Option<PathBuf>>,
    #[cfg(test)]
    next_open_resolve_gate: Option<PendingPeerGate>,
    #[cfg(test)]
    next_link_probe_gate: Option<PendingPeerGate>,
    #[cfg(test)]
    pub(crate) assert_no_foreground_fs: bool,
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
        self.pending_root_focus_pane = None;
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
            .filter(|key| {
                self.committing_tab.as_ref() != Some(&key.tab_id) && !live_files_keys.contains(*key)
            })
            .cloned()
            .collect();
        for key in stale_keys {
            if let Some(bundle) = self.bundles.remove(&key) {
                bundle.deactivate(cx);
            }
        }
        let stale_hidden: Vec<(String, HiddenCheckoutKey)> = self
            .hidden
            .keys()
            .filter(|(tab_id, _)| !live_tabs.contains(tab_id.as_str()))
            .cloned()
            .collect();
        for key in stale_hidden {
            if let Some(stack) = self.hidden.remove(&key) {
                for hidden in stack {
                    hidden.bundle.deactivate(cx);
                }
            }
        }
        self.fallback_tabs.retain(|(source_tab, _), fallback_tab| {
            live_tabs.contains(source_tab.as_str()) && live_tabs.contains(fallback_tab.as_str())
        });
        self.last_active_session_by_tab
            .retain(|tab_id, _| live_tabs.contains(tab_id.as_str()));
        self.files_focus_recency_by_tab.retain(|tab_id, pane_ids| {
            if !live_tabs.contains(tab_id.as_str()) {
                return false;
            }
            if self.committing_tab.as_ref() == Some(tab_id) {
                return true;
            }
            pane_ids.retain(|pane_id| live_files_keys.contains(&PaneKey::new(tab_id, pane_id)));
            !pane_ids.is_empty()
        });
        self.invoking_session_by_pane
            .retain(|key, _| live_files_keys.contains(key));
    }

    pub(crate) fn release_all(&mut self, window_id: WindowId, cx: &mut App) {
        for (_, bundle) in self.bundles.drain() {
            bundle.deactivate(cx);
        }
        for (_, stack) in self.hidden.drain() {
            for hidden in stack {
                hidden.bundle.deactivate(cx);
            }
        }
        self.fallback_tabs.clear();
        self.last_active_session_by_tab.clear();
        self.files_focus_recency_by_tab.clear();
        self.invoking_session_by_pane.clear();
        if let Some(badges) = try_checkout_badges(cx) {
            badges.update(cx, |service, cx| service.release_window(window_id, cx));
        }
    }

    pub(crate) fn record_active_session(&mut self, tab_id: &str, session_id: &str) {
        self.last_active_session_by_tab
            .insert(tab_id.to_owned(), session_id.to_owned());
    }

    pub(crate) fn record_files_pane_focus(&mut self, tab_id: &str, pane_id: &str) {
        let list = self
            .files_focus_recency_by_tab
            .entry(tab_id.to_owned())
            .or_default();
        if list.first().map(String::as_str) == Some(pane_id) {
            return;
        }
        list.retain(|id| id != pane_id);
        list.insert(0, pane_id.to_owned());
    }

    pub(crate) fn remove_files_pane_focus(&mut self, tab_id: &str, pane_id: &str) {
        if let Some(list) = self.files_focus_recency_by_tab.get_mut(tab_id) {
            list.retain(|id| id != pane_id);
            if list.is_empty() {
                self.files_focus_recency_by_tab.remove(tab_id);
            }
        }
    }

    pub(crate) fn files_focus_recency(&self, tab_id: &str) -> &[String] {
        self.files_focus_recency_by_tab
            .get(tab_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(super) fn next_hidden_seq(&mut self) -> u64 {
        self.hidden_seq = self.hidden_seq.wrapping_add(1);
        self.hidden_seq
    }

    pub(super) fn push_hidden(
        &mut self,
        tab_id: String,
        key: HiddenCheckoutKey,
        entry: HiddenPeerFiles,
    ) {
        self.hidden.entry((tab_id, key)).or_default().push(entry);
    }

    pub(super) fn resolved_key_for_pane(
        &self,
        tab_id: &str,
        pane_id: &str,
        raw_root: &Path,
        cx: &App,
    ) -> Option<ResolvedCheckoutKey> {
        self.bundles
            .get(&PaneKey::new(tab_id, pane_id))
            .and_then(|bundle| bundle.resolved_key_for(raw_root, cx))
    }

    pub(crate) fn resolved_normalized_for_pane(
        &self,
        tab_id: &str,
        pane_id: &str,
        raw_root: &Path,
        cx: &App,
    ) -> Option<PathBuf> {
        self.bundles
            .get(&PaneKey::new(tab_id, pane_id))
            .and_then(|bundle| bundle.resolved_normalized_for(raw_root, cx))
    }

    pub(super) fn peek_hidden(
        &self,
        tab_id: &str,
        key: &ResolvedCheckoutKey,
    ) -> Option<HiddenRestoreInfo> {
        let hidden = self
            .hidden
            .get(&(tab_id.to_owned(), HiddenCheckoutKey::Resolved(key.clone())))?
            .last()?;
        Some(HiddenRestoreInfo {
            tree_filter: hidden.tree_filter.clone(),
            navigator: hidden.navigator,
            anchor: hidden.anchor.clone(),
        })
    }

    pub(super) fn take_hidden(
        &mut self,
        tab_id: &str,
        key: &ResolvedCheckoutKey,
    ) -> Option<HiddenPeerFiles> {
        let map_key = (tab_id.to_owned(), HiddenCheckoutKey::Resolved(key.clone()));
        let entry = self.hidden.get_mut(&map_key)?.pop();
        if self.hidden.get(&map_key).is_some_and(Vec::is_empty) {
            self.hidden.remove(&map_key);
        }
        entry
    }

    pub(crate) fn collect_resolution_batch(
        &self,
        tabs: &[PaneLayout],
        target_tab_id: Option<&str>,
        cx: &App,
    ) -> PathResolutionBatch {
        let mut batch = PathResolutionBatch::default();
        let Some(tab_id) = target_tab_id else {
            return batch;
        };
        if let Some(tab) = tabs.iter().find(|t| t.id == tab_id) {
            for leaf in tab.root.leaves() {
                if let Some(files) = leaf.files_app()
                    && self
                        .resolved_key_for_pane(tab_id, &leaf.id, &files.root, cx)
                        .is_none()
                {
                    batch
                        .open_panes
                        .push((tab_id.to_owned(), leaf.id.clone(), files.root.clone()));
                }
            }
        }
        for ((tid, stored_key), entries) in &self.hidden {
            if tid == tab_id
                && let HiddenCheckoutKey::Provisional(alias_key) = stored_key
                && let Some(first) = entries.first()
            {
                batch
                    .hidden_entries
                    .push((tid.clone(), alias_key.clone(), first.root.clone()));
            }
        }
        for ((source_tid, _), fallback_tid) in &self.fallback_tabs {
            if source_tid == tab_id
                && let Some(tab) = tabs.iter().find(|t| &t.id == fallback_tid)
            {
                let leaves = tab.root.leaves();
                if leaves.len() == 1
                    && let Some(files) = leaves[0].files_app()
                    && self
                        .resolved_key_for_pane(fallback_tid, &leaves[0].id, &files.root, cx)
                        .is_none()
                {
                    batch
                        .fallback_tabs
                        .push((fallback_tid.clone(), files.root.clone()));
                }
            }
        }
        batch
    }

    pub(crate) fn apply_resolved_batch(
        &mut self,
        resolved: &ResolvedPathBatch,
        skip_entity_stamp: Option<&PaneKey>,
        cx: &mut App,
    ) {
        for (tab_id, pane_id, raw_root, normalized_root, key) in &resolved.open_panes {
            let pane_key = PaneKey::new(tab_id, pane_id);
            if let Some(bundle) = self.bundles.get_mut(&pane_key) {
                bundle.set_resolved_root(raw_root.clone(), normalized_root.clone(), key.clone());
                if skip_entity_stamp != Some(&pane_key) {
                    bundle.stamp_normalized_root(raw_root, normalized_root, cx);
                }
            }
        }
        for (tab_id, provisional_alias_key, raw_root, normalized_root, resolved_key) in
            &resolved.hidden_entries
        {
            let old_map_key = (
                tab_id.clone(),
                HiddenCheckoutKey::Provisional(provisional_alias_key.clone()),
            );
            let matches_raw = self
                .hidden
                .get(&old_map_key)
                .and_then(|stack| stack.first())
                .is_some_and(|entry| {
                    checkout_alias_lookup_key(&entry.root) == checkout_alias_lookup_key(raw_root)
                });
            if !matches_raw {
                continue;
            }
            if let Some(mut promoted) = self.hidden.remove(&old_map_key) {
                for entry in &mut promoted {
                    entry.bundle.set_resolved_root(
                        entry.root.clone(),
                        normalized_root.clone(),
                        resolved_key.clone(),
                    );
                    entry
                        .bundle
                        .stamp_normalized_root(&entry.root, normalized_root, cx);
                }
                let new_map_key = (
                    tab_id.clone(),
                    HiddenCheckoutKey::Resolved(resolved_key.clone()),
                );
                let target = self.hidden.entry(new_map_key).or_default();
                target.extend(promoted);
                target.sort_by_key(|entry| entry.hidden_seq);
            }
        }
        for (fallback_tid, raw_root, normalized_root, key) in &resolved.fallback_tabs {
            for (pane_key, bundle) in &mut self.bundles {
                if &pane_key.tab_id == fallback_tid {
                    bundle.set_resolved_root(
                        raw_root.clone(),
                        normalized_root.clone(),
                        key.clone(),
                    );
                    if skip_entity_stamp != Some(pane_key) {
                        bundle.stamp_normalized_root(raw_root, normalized_root, cx);
                    }
                }
            }
        }
    }

    pub(super) fn open_files_keys_for_tab(
        &self,
        tab: &PaneLayout,
        resolved: &ResolvedPathBatch,
        cx: &App,
    ) -> HashMap<String, ResolvedCheckoutKey> {
        let mut keys = HashMap::new();
        for leaf in tab.root.leaves() {
            let Some(files) = leaf.files_app() else {
                continue;
            };
            let key = self
                .resolved_key_for_pane(&tab.id, &leaf.id, &files.root, cx)
                .or_else(|| resolved.pane_key(&tab.id, &leaf.id, &files.root).cloned())
                .unwrap_or_else(|| ResolvedCheckoutKey::from_alias(&files.root));
            keys.insert(leaf.id.clone(), key);
        }
        keys
    }

    pub(super) fn fallback_candidate_for<'a>(
        &self,
        tabs: &'a [PaneLayout],
        source_tab_id: &str,
        dest_key: &ResolvedCheckoutKey,
        resolved: &ResolvedPathBatch,
        cx: &App,
    ) -> Option<FallbackTabCandidate<'a>> {
        let existing_tab_id = self
            .fallback_tabs
            .get(&(source_tab_id.to_owned(), dest_key.clone()))?;
        let tab = tabs.iter().find(|t| &t.id == existing_tab_id)?;
        let leaves = tab.root.leaves();
        let sole_files_key = if leaves.len() == 1
            && let Some(files) = leaves[0].files_app()
        {
            Some(
                self.resolved_key_for_pane(&tab.id, &leaves[0].id, &files.root, cx)
                    .or_else(|| resolved.fallback_key(&tab.id, &files.root).cloned())
                    .unwrap_or_else(|| ResolvedCheckoutKey::from_alias(&files.root)),
            )
        } else {
            None
        };
        Some(FallbackTabCandidate {
            tab,
            sole_files_key,
        })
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

    fn focus_pane_contents(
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
        if bundle.is_viewer_only(cx) {
            bundle
                .viewer
                .update(cx, |viewer, cx| viewer.focus_active(window, cx));
            return true;
        }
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
        from_split_menu: bool,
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

impl PeerFilesIntent {
    fn placement_intent(&self) -> PlacementIntent {
        match self {
            Self::ShowFiles => PlacementIntent::ShowFiles,
            Self::ShowChanges { force_uncommitted } => PlacementIntent::ShowChanges {
                force_uncommitted: *force_uncommitted,
            },
            Self::SearchFiles => PlacementIntent::SearchFiles,
            Self::Toggle => PlacementIntent::Toggle,
            Self::OpenLink { .. } => PlacementIntent::OpenLink,
        }
    }

    fn link_canonical(&self) -> Option<&Path> {
        match self {
            Self::OpenLink { canonical, .. } => Some(canonical.as_path()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct ResolvedDestination {
    root: PathBuf,
    key: ResolvedCheckoutKey,
    tree_filter: Option<String>,
    is_git: bool,
    outcome: Option<FilesRootOutcome>,
    link_relative: Option<String>,
}

impl ResolvedDestination {
    fn placement_destination(&self) -> PlacementDestination {
        PlacementDestination {
            root: self.root.clone(),
            key: self.key.clone(),
            tree_filter: self.tree_filter.clone(),
            is_git: self.is_git,
        }
    }
}

enum BackgroundOpenOutcome {
    Resolved {
        dest: Box<ResolvedDestination>,
        resolved_batch: ResolvedPathBatch,
    },
    ChooseFolder,
    Failed,
}

pub(super) fn compute_link_relative_off_thread(
    dest_root: &Path,
    link_canonical: &Path,
) -> Option<String> {
    if is_wsl_unc_lexical(&dest_root.to_string_lossy())
        || is_wsl_unc_lexical(&link_canonical.to_string_lossy())
    {
        relative_in_canonical(dest_root, link_canonical)
    } else {
        relative_in(dest_root, link_canonical)
    }
}

pub(super) fn resolve_source_candidates_off_thread(
    client: &runner_core::protocol::DaemonClient,
    spec: &SourcePathSpec,
    record_recent: bool,
) -> Result<FilesRootOutcome, runner_core::protocol::ClientError> {
    for (idx, entry) in spec.entries.iter().enumerate() {
        match entry {
            SourcePathEntry::LiveDir(dir) => {
                if is_wsl_unc_lexical(&dir.to_string_lossy()) {
                    let outcome = client.files_root_path(dir, record_recent)?;
                    if matches!(outcome, FilesRootOutcome::Missing { .. })
                        && idx + 1 < spec.entries.len()
                    {
                        continue;
                    }
                    return Ok(outcome);
                }
                if is_existing_dir(dir) {
                    return client.files_root_path(dir, record_recent);
                }
            }
            SourcePathEntry::Direct(path) => {
                return client.files_root_path(path, record_recent);
            }
        }
    }
    Ok(FilesRootOutcome::ChooseFolder)
}

fn resolve_peer_files_outcome_off_thread(
    outcome: Result<FilesRootOutcome, runner_core::protocol::ClientError>,
    preserve_subfolder_filter: bool,
    link_canonical: Option<&Path>,
    batch: PathResolutionBatch,
) -> BackgroundOpenOutcome {
    match outcome {
        Ok(FilesRootOutcome::Root(root)) => {
            let (norm_root, key) = ResolvedCheckoutKey::resolve_path(&root.path);
            let link_relative = link_canonical
                .and_then(|canonical| compute_link_relative_off_thread(&norm_root, canonical));
            let resolved_batch = batch.resolve();
            let tree_filter = preserve_subfolder_filter
                .then(|| root.cwd.clone().filter(|s| !s.is_empty()))
                .flatten();
            BackgroundOpenOutcome::Resolved {
                dest: Box::new(ResolvedDestination {
                    root: norm_root,
                    key,
                    tree_filter,
                    is_git: root.git.is_some(),
                    outcome: Some(FilesRootOutcome::Root(root)),
                    link_relative,
                }),
                resolved_batch,
            }
        }
        Ok(FilesRootOutcome::WslStopped { path, distro }) => {
            let (norm_root, key) = ResolvedCheckoutKey::resolve_path(&path);
            let resolved_batch = batch.resolve();
            BackgroundOpenOutcome::Resolved {
                dest: Box::new(ResolvedDestination {
                    root: norm_root,
                    key,
                    tree_filter: None,
                    is_git: true,
                    outcome: Some(FilesRootOutcome::WslStopped { path, distro }),
                    link_relative: None,
                }),
                resolved_batch,
            }
        }
        Ok(FilesRootOutcome::ChooseFolder | FilesRootOutcome::Missing { .. }) => {
            BackgroundOpenOutcome::ChooseFolder
        }
        Err(_) => BackgroundOpenOutcome::Failed,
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
        expected_focused_pane_id: Option<String>,
        launcher_entity_id: Option<EntityId>,
        expected_nav_gen: Option<u64>,
        expected_cwd: Option<PathBuf>,
    },
    TabPane {
        tab_id: String,
        source_pane_id: String,
        expected_focused_pane_id: Option<String>,
        expected_session_id: Option<String>,
        is_drawer_shell: bool,
        expected_files_root: Option<PathBuf>,
        expected_source: SourcePathSpec,
    },
}

#[derive(Clone)]
struct OpenPeerGuard {
    seq: u64,
    host_epoch: u64,
    connection: crate::surfaces::front_page::client::LocalPlacement,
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
        normalized_root: Option<PathBuf>,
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
                normalized_root,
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

    /// Zero-filesystem-I/O ordered source path candidates for async Files opens
    /// and stale-guard checks: reads OSC 7 `reported_live_cwd()` without calling
    /// `Path::is_dir()` on the GPUI foreground thread.
    fn pane_source_spec(&self, layout: &PaneLayout, pane_id: &str, cx: &App) -> SourcePathSpec {
        let mut spec = SourcePathSpec::default();
        let Some(leaf) = layout.leaf(pane_id) else {
            return spec;
        };
        if let Some(files) = leaf.files_app() {
            spec.push_direct(Self::files_pane_selected_folder(files));
            return spec;
        }
        let push_session_candidates = |spec: &mut SourcePathSpec, session_id: &str| -> bool {
            if let Some(live) = self
                .app_store
                .read(cx)
                .bridge
                .session(session_id)
                .and_then(|terminal| terminal.reported_live_cwd())
                .filter(|p| !p.to_string_lossy().trim().is_empty())
            {
                spec.push_live_dir(live);
            }
            if let Some(spawn) = self
                .session_entry(session_id, cx)
                .and_then(|entry| entry.cwd.as_deref())
                .filter(|s| !s.trim().is_empty())
            {
                spec.push_direct(PathBuf::from(spawn));
                return true;
            }
            false
        };
        let tab_project = self.tab_project_id(layout, cx);
        if let Some(session_id) = leaf.session_id.as_deref() {
            if push_session_candidates(&mut spec, session_id) {
                return spec;
            }
            let project_id = self
                .session_entry(session_id, cx)
                .and_then(|entry| entry.project_id.as_deref())
                .or(tab_project.as_deref());
            if let Some(proj) = self.project_cwd_for(project_id, cx) {
                spec.push_direct(proj);
            }
            return spec;
        }
        let pane_key = PaneKey::new(&layout.id, pane_id);
        if let Some(cwd) = self.launcher_files_cwd(Some(&pane_key), cx) {
            spec.push_direct(cwd);
            return spec;
        }
        if let Some(cwd) = self.panes.split_source_cwd.get(&pane_key) {
            spec.push_direct(cwd.clone());
            return spec;
        }
        for sibling in layout.root.leaves() {
            if sibling.id == pane_id {
                continue;
            }
            if let Some(session_id) = sibling.session_id.as_deref()
                && push_session_candidates(&mut spec, session_id)
            {
                return spec;
            }
            if let Some(files) = sibling.files_app() {
                spec.push_direct(Self::files_pane_selected_folder(files));
                return spec;
            }
        }
        if let Some(proj) = self.project_cwd_for(tab_project.as_deref(), cx) {
            spec.push_direct(proj);
        }
        spec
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
                from_split_menu: false,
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
                let layout = self.tabs.tabs().iter().find(|t| &t.id == tab_id);
                let expected_focused_pane_id = layout.map(|t| t.focused_pane_id.clone());
                let pane_key = PaneKey::new(tab_id, pane_id);
                let snap = self.launcher_guard_snapshot(Some(&pane_key), cx);
                OpenOriginCheck::SplitLauncher {
                    tab_id: tab_id.clone(),
                    pane_id: pane_id.clone(),
                    expected_focused_pane_id,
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
                let expected_focused_pane_id = layout.map(|t| t.focused_pane_id.clone());
                let leaf = layout.and_then(|t| t.leaf(source_pane_id));
                let expected_session_id = if is_drawer_shell {
                    drawer_session_id
                } else {
                    leaf.and_then(|l| l.session_id.clone())
                };
                let expected_files_root = leaf.and_then(|l| l.files_app().map(|s| s.root.clone()));
                let expected_source = layout
                    .map(|t| self.pane_source_spec(t, source_pane_id, cx))
                    .unwrap_or_default();
                OpenOriginCheck::TabPane {
                    tab_id: tab_id.clone(),
                    source_pane_id: source_pane_id.clone(),
                    expected_focused_pane_id,
                    expected_session_id,
                    is_drawer_shell,
                    expected_files_root,
                    expected_source,
                }
            }
        };
        OpenPeerGuard {
            seq,
            host_epoch: self.remote_client.ui.epoch,
            connection: crate::surfaces::front_page::client::LocalPlacement::capture(
                self.app_store.read(cx),
                None,
            ),
            check,
        }
    }

    fn open_peer_guard_valid(&self, guard: &OpenPeerGuard, cx: &App) -> bool {
        if self.closing
            || guard.connection.check_connection().is_err()
            || self.app_store.read(cx).daemon_disconnected
            || self.peer_files.open_seq != guard.seq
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
                    if self.route != AppRoute::Chat {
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
                expected_focused_pane_id,
                launcher_entity_id,
                expected_nav_gen,
                expected_cwd,
            } => {
                if self.route != AppRoute::Chat {
                    return false;
                }
                let Some(active) = self.tabs.active() else {
                    return false;
                };
                if &active.id != tab_id
                    || expected_focused_pane_id.as_deref() != Some(active.focused_pane_id.as_str())
                    || !active.leaf(pane_id).is_some_and(PaneLeaf::is_empty)
                {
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
                expected_focused_pane_id,
                expected_session_id,
                is_drawer_shell,
                expected_files_root,
                expected_source,
            } => {
                if self.route != AppRoute::Chat {
                    return false;
                }
                let Some(active) = self.tabs.active() else {
                    return false;
                };
                if &active.id != tab_id
                    || expected_focused_pane_id.as_deref() != Some(active.focused_pane_id.as_str())
                {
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
                        if !leaf.files_app().is_some_and(|s| {
                            checkout_alias_lookup_key(&s.root) == checkout_alias_lookup_key(root)
                        }) {
                            return false;
                        }
                    } else if !leaf.is_empty() {
                        return false;
                    }
                }
                expected_source.is_empty()
                    || self.pane_source_spec(active, source_pane_id, cx) == *expected_source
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
        let tab = match &origin {
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                from_split_menu,
                ..
            } if !from_split_menu
                && !matches!(intent, PeerFilesIntent::Toggle)
                && self.tabs.active().is_some_and(|tab| {
                    tab.id == *tab_id
                        && tab
                            .leaf(source_pane_id)
                            .and_then(PaneLeaf::files_app)
                            .is_some()
                }) =>
            {
                None
            }
            PeerFilesOrigin::TabPane { tab_id, .. }
            | PeerFilesOrigin::SplitLauncher { tab_id, .. } => Some(tab_id),
            PeerFilesOrigin::NewTabLauncher { empty_tab_id, .. } => {
                if empty_tab_id.is_none() && self.reject_pending_files_launch(cx) {
                    return;
                }
                empty_tab_id.as_ref()
            }
        };
        if tab.is_some_and(|tab| self.reject_pending_tab(tab, cx)) {
            return;
        }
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
            from_split_menu,
        } = &origin
            && let Some(layout) = self
                .tabs
                .tabs()
                .iter()
                .find(|tab| &tab.id == tab_id)
                .cloned()
        {
            let passive = self.is_passive_local_tab(&layout, cx);
            let source_files_navigator = layout
                .leaf(source_pane_id)
                .and_then(PaneLeaf::files_app)
                .map(|state| state.navigator);
            let known_git = source_files_navigator
                .and_then(|_| self.pane_source_is_git(&layout, source_pane_id, Some(window), cx));
            let focused_navigator = source_files_navigator.and_then(|_| {
                if self.peer_files.navigator_contains_focus(
                    tab_id,
                    source_pane_id,
                    FilesPaneNavigator::Files,
                    window,
                    cx,
                ) {
                    Some(FilesPaneNavigator::Files)
                } else if self.peer_files.navigator_contains_focus(
                    tab_id,
                    source_pane_id,
                    FilesPaneNavigator::Changes,
                    window,
                    cx,
                ) {
                    Some(FilesPaneNavigator::Changes)
                } else {
                    None
                }
            });
            match decide_direct_files_pane_action(DirectFilesPaneInput {
                intent: intent.placement_intent(),
                from_click: *from_click,
                from_split_menu: *from_split_menu,
                tab_is_passive: passive,
                tab_is_app_only: layout.is_app_only(),
                source_files_navigator,
                files_enabled,
                changes_enabled,
                known_git,
                focused_navigator,
            }) {
                DirectFilesPaneDecision::Noop => return,
                DirectFilesPaneDecision::HidePane {
                    return_focus_to_session,
                } => {
                    self.hide_peer_files_pane(
                        tab_id,
                        source_pane_id,
                        return_focus_to_session,
                        window,
                        cx,
                    );
                    return;
                }
                DirectFilesPaneDecision::ReturnFocusToSessionOrPane { navigator } => {
                    if !self.focus_last_active_session_in_tab(tab_id, window, cx) {
                        self.focus_peer_files_pane(tab_id, source_pane_id, navigator, window, cx);
                    }
                    return;
                }
                DirectFilesPaneDecision::SwitchNavigator {
                    navigator,
                    force_uncommitted,
                    open_finder,
                } => {
                    self.switch_peer_files_navigator(
                        tab_id,
                        source_pane_id,
                        navigator,
                        force_uncommitted,
                        !open_finder || focused_navigator.is_some(),
                        window,
                        cx,
                    );
                    if open_finder {
                        self.toggle_peer_files_finder(tab_id, source_pane_id, window, cx);
                    }
                    return;
                }
                DirectFilesPaneDecision::ProceedAsync => {}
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

        let source_files_split_root = match &origin {
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                from_split_menu: true,
                ..
            } => self
                .tabs
                .tabs()
                .iter()
                .find(|t| &t.id == tab_id)
                .and_then(|layout| layout.leaf(source_pane_id))
                .and_then(PaneLeaf::files_app)
                .map(|state| (state.root.clone(), state.tree_filter.clone())),
            _ => None,
        };

        let mut source_spec = match &origin {
            PeerFilesOrigin::NewTabLauncher {
                project_id, cwd, ..
            } => {
                let mut spec = SourcePathSpec::default();
                if let Some(path) = cwd
                    .clone()
                    .or_else(|| self.project_cwd_for(project_id.as_deref(), cx))
                {
                    spec.push_direct(path);
                }
                spec
            }
            PeerFilesOrigin::SplitLauncher {
                tab_id,
                pane_id,
                cwd,
            } => {
                if let Some(path) = cwd.clone() {
                    let mut spec = SourcePathSpec::default();
                    spec.push_direct(path);
                    spec
                } else {
                    self.tabs
                        .tabs()
                        .iter()
                        .find(|t| &t.id == tab_id)
                        .map(|layout| self.pane_source_spec(layout, pane_id, cx))
                        .unwrap_or_default()
                }
            }
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                ..
            } => {
                if let Some((root, _)) = &source_files_split_root {
                    let mut spec = SourcePathSpec::default();
                    spec.push_direct(root.clone());
                    spec
                } else {
                    self.tabs
                        .tabs()
                        .iter()
                        .find(|t| &t.id == tab_id)
                        .map(|layout| self.pane_source_spec(layout, source_pane_id, cx))
                        .unwrap_or_default()
                }
            }
        };

        // For terminal link previews from a session without a usable folder,
        // fall back to the previewed file's parent directory so the preview still opens.
        if let Some(parent) = intent.link_canonical().and_then(Path::parent) {
            source_spec = source_spec.with_fallback_direct(parent.to_path_buf());
        }

        if source_spec.is_empty() {
            if matches!(intent, PeerFilesIntent::ShowChanges { .. }) || !files_enabled {
                return;
            }
            self.prompt_folder_and_open_peer_files(guard, origin, intent, window, cx);
            return;
        }

        let target_tab_id = match &origin {
            PeerFilesOrigin::NewTabLauncher { .. } => None,
            PeerFilesOrigin::SplitLauncher { tab_id, .. }
            | PeerFilesOrigin::TabPane { tab_id, .. } => Some(tab_id.as_str()),
        };
        let batch = self
            .peer_files
            .collect_resolution_batch(self.tabs.tabs(), target_tab_id, cx);
        let link_canonical = intent.link_canonical().map(Path::to_path_buf);

        #[cfg(test)]
        let gate = self.peer_files.next_open_resolve_gate.take();
        #[cfg(test)]
        let gate_completed = gate.as_ref().map(|g| std::sync::Arc::clone(&g.completed));

        let client = self.app_store.read(cx).client.clone();
        let resolve_task = cx.background_spawn(async move {
            #[cfg(test)]
            if let Some(gate) = gate {
                gate.entered
                    .store(true, std::sync::atomic::Ordering::Release);
                let _ = gate.rx.await;
            }
            let outcome = resolve_source_candidates_off_thread(&client, &source_spec, false);
            let mut resolved = resolve_peer_files_outcome_off_thread(
                outcome,
                preserve_subfolder_filter,
                link_canonical.as_deref(),
                batch,
            );
            if let Some((_, Some(rel_filter))) = source_files_split_root
                && let BackgroundOpenOutcome::Resolved { dest, .. } = &mut resolved
                && dest.tree_filter.is_none()
                && !rel_filter.is_empty()
                && (is_wsl_unc_lexical(&dest.root.to_string_lossy())
                    || is_existing_dir(&dest.root.join(&rel_filter)))
            {
                dest.tree_filter = Some(rel_filter);
            }
            resolved
        });
        cx.spawn_in(window, async move |weak, cx| {
            let outcome = resolve_task.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if this.open_peer_guard_valid(&guard, cx) {
                    match outcome {
                        BackgroundOpenOutcome::Resolved {
                            dest,
                            resolved_batch,
                        } => {
                            this.apply_resolved_peer_files(
                                &guard,
                                origin,
                                intent,
                                *dest,
                                resolved_batch,
                                window,
                                cx,
                            );
                        }
                        BackgroundOpenOutcome::ChooseFolder => {
                            if !matches!(intent, PeerFilesIntent::ShowChanges { .. })
                                && this.settings(cx).files_view
                            {
                                this.prompt_folder_and_open_peer_files(
                                    guard, origin, intent, window, cx,
                                );
                            }
                        }
                        BackgroundOpenOutcome::Failed => {}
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
        let target_tab_id = match &origin {
            PeerFilesOrigin::NewTabLauncher { .. } => None,
            PeerFilesOrigin::SplitLauncher { tab_id, .. }
            | PeerFilesOrigin::TabPane { tab_id, .. } => Some(tab_id.as_str()),
        };
        let link_canonical = intent.link_canonical().map(Path::to_path_buf);

        #[cfg(test)]
        if let Some(chosen_opt) = self.peer_files.next_choose_folder.take() {
            let Some(chosen) = chosen_opt else {
                return;
            };
            let batch =
                self.peer_files
                    .collect_resolution_batch(self.tabs.tabs(), target_tab_id, cx);
            let client = self.app_store.read(cx).client.clone();
            let task = cx.background_spawn(async move {
                let outcome = client.files_root_path(&chosen, true);
                resolve_peer_files_outcome_off_thread(
                    outcome,
                    true,
                    link_canonical.as_deref(),
                    batch,
                )
            });
            cx.spawn_in(window, async move |weak, cx| {
                let outcome = task.await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    if !this.open_peer_guard_valid(&guard, cx) {
                        return;
                    }
                    if let BackgroundOpenOutcome::Resolved {
                        dest,
                        resolved_batch,
                    } = outcome
                    {
                        this.apply_resolved_peer_files(
                            &guard,
                            origin,
                            intent,
                            *dest,
                            resolved_batch,
                            window,
                            cx,
                        );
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
        let target_tab_owned = target_tab_id.map(str::to_owned);
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(Ok(Some(paths))) = selected.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let Some(batch) = weak
                .update(cx, |this, cx| {
                    this.open_peer_guard_valid(&guard, cx).then(|| {
                        this.peer_files.collect_resolution_batch(
                            this.tabs.tabs(),
                            target_tab_owned.as_deref(),
                            cx,
                        )
                    })
                })
                .ok()
                .flatten()
            else {
                return;
            };
            let outcome = cx
                .background_spawn(async move {
                    let res = client.files_root_path(&chosen, true);
                    resolve_peer_files_outcome_off_thread(
                        res,
                        true,
                        link_canonical.as_deref(),
                        batch,
                    )
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.open_peer_guard_valid(&guard, cx) {
                    return;
                }
                if let BackgroundOpenOutcome::Resolved {
                    dest,
                    resolved_batch,
                } = outcome
                {
                    this.apply_resolved_peer_files(
                        &guard,
                        origin,
                        intent,
                        *dest,
                        resolved_batch,
                        window,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_resolved_peer_files(
        &mut self,
        guard: &OpenPeerGuard,
        origin: PeerFilesOrigin,
        intent: PeerFilesIntent,
        dest: ResolvedDestination,
        resolved_batch: ResolvedPathBatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        if self.peer_files.assert_no_foreground_fs {
            runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
                self.apply_resolved_peer_files_inner(
                    guard,
                    origin,
                    intent,
                    dest,
                    resolved_batch,
                    window,
                    cx,
                );
            });
            return;
        }
        self.apply_resolved_peer_files_inner(
            guard,
            origin,
            intent,
            dest,
            resolved_batch,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_resolved_peer_files_inner(
        &mut self,
        guard: &OpenPeerGuard,
        origin: PeerFilesOrigin,
        intent: PeerFilesIntent,
        dest: ResolvedDestination,
        resolved_batch: ResolvedPathBatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open_peer_guard_valid(guard, cx) {
            return;
        }
        self.peer_files
            .apply_resolved_batch(&resolved_batch, None, cx);
        let settings = self.settings(cx);
        let files_enabled = settings.files_view;
        let changes_enabled = settings.changes_view;
        let zoom = settings.app_zoom;

        let decision = match origin {
            PeerFilesOrigin::NewTabLauncher {
                empty_tab_id,
                project_id,
                ..
            } => {
                let parent_node_id = self.project_node_id_for(project_id.as_deref(), cx);
                let empty_tab = match empty_tab_id {
                    Some(tab_id) => {
                        let Some(tab) = self
                            .tabs
                            .active()
                            .filter(|tab| tab.id == tab_id && start_surface_visible(Some(tab)))
                            .cloned()
                        else {
                            return;
                        };
                        Some(tab)
                    }
                    None => None,
                };
                decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::NewTabLauncher {
                        empty_tab: empty_tab.as_ref(),
                        project_id,
                        parent_node_id,
                    },
                    intent: intent.placement_intent(),
                    dest: dest.placement_destination(),
                    files_enabled,
                    changes_enabled,
                })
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
                let passive = self.is_passive_local_tab(&layout, cx);
                let open_files_keys =
                    self.peer_files
                        .open_files_keys_for_tab(&layout, &resolved_batch, cx);
                let preferred_pane_ids = self.peer_files.files_focus_recency(&tab_id);
                let hidden = (!passive)
                    .then(|| self.peer_files.peek_hidden(&tab_id, &dest.key))
                    .flatten();
                let fallback_tab = passive
                    .then(|| {
                        self.peer_files.fallback_candidate_for(
                            self.tabs.tabs(),
                            &tab_id,
                            &dest.key,
                            &resolved_batch,
                            cx,
                        )
                    })
                    .flatten();
                decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::SplitLauncher {
                        tab: &layout,
                        pane_id: &pane_id,
                        passive,
                        open_files_keys: &open_files_keys,
                        preferred_pane_ids,
                        hidden,
                        fallback_tab,
                    },
                    intent: intent.placement_intent(),
                    dest: dest.placement_destination(),
                    files_enabled,
                    changes_enabled,
                })
            }
            PeerFilesOrigin::TabPane {
                tab_id,
                source_pane_id,
                from_split_menu,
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
                let passive = self.is_passive_local_tab(&layout, cx);
                let maximized_pane_id = self
                    .panes
                    .maximized_leaf(&layout)
                    .map(|leaf| leaf.id.clone());
                let open_files_keys =
                    self.peer_files
                        .open_files_keys_for_tab(&layout, &resolved_batch, cx);
                let preferred_pane_ids = self.peer_files.files_focus_recency(&tab_id);
                let hidden = (!passive)
                    .then(|| self.peer_files.peek_hidden(&tab_id, &dest.key))
                    .flatten();
                let anchor_sibling_bounds = hidden
                    .as_ref()
                    .and_then(|h| h.anchor.as_ref())
                    .filter(|anchor| layout.leaf(&anchor.sibling_pane_id).is_some())
                    .and_then(|anchor| {
                        self.split_pane_bounds(&tab_id, &anchor.sibling_pane_id, window, cx)
                    });
                let source_pane_bounds = (!passive)
                    .then(|| self.split_pane_bounds(&tab_id, &source_pane_id, window, cx))
                    .flatten();
                let fallback_tab = self.peer_files.fallback_candidate_for(
                    self.tabs.tabs(),
                    &tab_id,
                    &dest.key,
                    &resolved_batch,
                    cx,
                );
                decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::TabPane {
                        tab: &layout,
                        source_pane_id: &source_pane_id,
                        from_split_menu,
                        passive,
                        maximized_pane_id: maximized_pane_id.as_deref(),
                        open_files_keys: &open_files_keys,
                        preferred_pane_ids,
                        hidden,
                        anchor_sibling_bounds,
                        source_pane_bounds,
                        zoom,
                        fallback_tab,
                    },
                    intent: intent.placement_intent(),
                    dest: dest.placement_destination(),
                    files_enabled,
                    changes_enabled,
                })
            }
        };

        self.apply_placement_decision(decision, &dest, &intent, Some(guard.clone()), window, cx);
    }

    fn apply_placement_decision(
        &mut self,
        decision: FilesPlacementDecision,
        dest: &ResolvedDestination,
        intent: &PeerFilesIntent,
        guard: Option<OpenPeerGuard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use FilesPlacementDecision::*;
        let mut decision = decision;
        let (write, source) = match &mut decision {
            Noop => return,
            HideExistingPane {
                tab_id,
                pane_id,
                return_focus_to_session,
            } => {
                self.hide_peer_files_pane(tab_id, pane_id, *return_focus_to_session, window, cx);
                return;
            }
            FillEmptyNewTab {
                draft, project_id, ..
            } => (TabWrite::Place(draft.clone(), project_id.clone()), None),
            CreateStandaloneTab { draft, .. } | CreateFallbackTab { draft, .. } => {
                draft.id = runner_core::event_log::UlidGen::new()
                    .next()
                    .expect("new files tab ULID");
                let write = TabWrite::Create(draft.clone());
                let source = match &decision {
                    CreateFallbackTab { source_tab_id, .. } => Some(source_tab_id.clone()),
                    _ => None,
                };
                (write, source)
            }
            ReuseExistingPane { draft_to_save, .. } | ReuseFallbackTab { draft_to_save, .. } => {
                let Some(draft) = draft_to_save.take() else {
                    self.finish_files_placement(decision, dest, intent, true, window, cx);
                    return;
                };
                let source = match &decision {
                    ReuseFallbackTab { source_tab_id, .. } => Some(source_tab_id.clone()),
                    _ => None,
                };
                (TabWrite::Save(draft), source)
            }
            FillEmptySplitLeaf { draft, .. } | SplitTabPane { draft, .. } => {
                (TabWrite::Save(draft.clone()), None)
            }
        };
        let dest = dest.clone();
        let intent = intent.clone();
        let seq = self.peer_files.open_seq;
        self.write_checked_tab(
            write,
            source,
            Some(window),
            move |root, cx| {
                root.peer_files.open_seq == seq
                    && guard
                        .as_ref()
                        .is_none_or(|guard| root.open_peer_guard_valid(guard, cx))
            },
            move |root, window, focus, cx| {
                root.finish_files_placement(decision, &dest, &intent, focus, window, cx);
            },
            cx,
        );
    }

    fn finish_files_placement(
        &mut self,
        decision: FilesPlacementDecision,
        dest: &ResolvedDestination,
        intent: &PeerFilesIntent,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use FilesPlacementDecision::*;
        let mut restore_from = None;
        let created_or_restored = matches!(
            decision,
            FillEmptyNewTab { .. }
                | CreateStandaloneTab { .. }
                | FillEmptySplitLeaf { .. }
                | SplitTabPane { .. }
                | CreateFallbackTab { .. }
        );
        let (tab_id, pane_id, navigator) = match decision {
            Noop | HideExistingPane { .. } => return,
            FillEmptyNewTab {
                tab_id,
                pane_id,
                navigator,
                ..
            }
            | ReuseFallbackTab {
                tab_id,
                pane_id,
                navigator,
                ..
            } => (tab_id, pane_id, navigator),
            CreateStandaloneTab { draft, navigator } => {
                (draft.id, draft.focused_pane_id, navigator)
            }
            ReuseExistingPane {
                tab_id,
                pane_id,
                navigator,
                clear_maximized,
                record_active_session_id,
                ..
            } => {
                if focus {
                    if let Some(sid) = record_active_session_id {
                        self.peer_files.record_active_session(&tab_id, &sid);
                    }
                    if clear_maximized {
                        self.panes.clear_maximized_tab(&tab_id);
                    }
                }
                (tab_id, pane_id, navigator)
            }
            FillEmptySplitLeaf {
                tab_id,
                pane_id,
                state,
                restore_hidden,
                ..
            } => {
                restore_from = restore_hidden.then(|| tab_id.clone());
                (tab_id, pane_id, state.navigator)
            }
            SplitTabPane {
                tab_id,
                new_pane_id,
                state,
                restore_hidden,
                invoking_session_id,
                clear_maximized,
                restore_maximized_target_bounds,
                split_target_id,
                ..
            } => {
                let cleared = clear_maximized && self.panes.clear_maximized_tab(&tab_id);
                if focus {
                    if cleared
                        && restore_maximized_target_bounds
                        && let Some(layout) = self.tabs.active().cloned()
                    {
                        let zoom = self.settings(cx).app_zoom;
                        crate::surfaces::panes::restore_maximized_pane_bounds(
                            self.front_page_pane_bounds_mut(),
                            &layout,
                            &split_target_id,
                            zoom,
                            runner_app::ui::work_card::island_hairline(window),
                        );
                    }
                    self.panes.clear_transition();
                }
                if let Some(session_id) = invoking_session_id {
                    self.peer_files
                        .invoking_session_by_pane
                        .insert(PaneKey::new(&tab_id, &new_pane_id), session_id);
                }
                restore_from = restore_hidden.then(|| tab_id.clone());
                (tab_id, new_pane_id, state.navigator)
            }
            CreateFallbackTab {
                source_tab_id,
                state,
                draft,
                restore_hidden,
            } => {
                restore_from = restore_hidden.then(|| source_tab_id.clone());
                self.peer_files
                    .fallback_tabs
                    .insert((source_tab_id, dest.key.clone()), draft.id.clone());
                (draft.id, draft.focused_pane_id, state.navigator)
            }
        };
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id) else {
            return;
        };
        let Some(state) = layout.leaf(&pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        if let Some(source) = restore_from
            && let Some(hidden) = self.peer_files.take_hidden(&source, &dest.key)
        {
            let project = self.tab_project_id(layout, cx);
            self.restore_hidden_bundle(&tab_id, &pane_id, project, &state, dest, hidden, cx);
        }
        if created_or_restored {
            self.peer_files.record_files_pane_focus(&tab_id, &pane_id);
        }
        if focus {
            self.tabs.activate(&tab_id);
            self.set_route(AppRoute::Chat, cx);
            self.sync_active_project_from_active_tab(cx);
            self.apply_post_open_intent(&tab_id, &pane_id, navigator, dest, intent, window, cx);
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn restore_hidden_bundle(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        parent_id: Option<String>,
        state: &FilesPaneState,
        dest: &ResolvedDestination,
        mut hidden: HiddenPeerFiles,
        cx: &mut App,
    ) {
        hidden
            .bundle
            .stamp_normalized_root(&hidden.root, &dest.root, cx);
        hidden
            .bundle
            .set_resolved_root(state.root.clone(), dest.root.clone(), dest.key.clone());
        let context =
            self.peer_files_context(tab_id, pane_id, parent_id, state, Some(dest.root.clone()));
        hidden.bundle.update_context(&context, None, cx);
        self.peer_files
            .bundles
            .insert(PaneKey::new(tab_id, pane_id), hidden.bundle);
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
            if active.focused_pane_id != pane_id
                && let Some(sid) = active.focused_session_id().map(str::to_owned)
            {
                self.peer_files.record_active_session(tab_id, &sid);
            }
            active.focus_pane(pane_id);
        }
        self.peer_files.record_files_pane_focus(tab_id, pane_id);
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        let Some(state) = layout.leaf(pane_id).and_then(PaneLeaf::files_app).cloned() else {
            return;
        };
        self.retire_first_time_tip(crate::first_time_tips::TipId::SplitFiles, cx);
        let project_id = self.tab_project_id(&layout, cx);
        let context =
            self.peer_files_context(tab_id, pane_id, project_id, &state, Some(dest.root.clone()));
        let key = PaneKey::new(tab_id, pane_id);
        #[cfg(test)]
        let assert_no_fs = self.peer_files.assert_no_foreground_fs;
        let bundle = self.peer_files.bundles.entry(key).or_insert_with(|| {
            #[cfg_attr(not(test), allow(unused_mut))]
            let mut b = PeerFilesBundle::new(context.clone(), cx);
            #[cfg(test)]
            {
                b.assert_no_foreground_fs = assert_no_fs;
            }
            b
        });
        #[cfg(test)]
        {
            bundle.assert_no_foreground_fs = assert_no_fs;
        }
        bundle.set_resolved_root(state.root.clone(), dest.root.clone(), dest.key.clone());
        if let Some(outcome) = &dest.outcome {
            bundle.viewer.update(cx, |v, cx| {
                v.sync_root_resolved(outcome.clone(), Some(dest.root.clone()), cx)
            });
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
                if bundle.is_viewer_only(cx) {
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
                    if let Some(relative) = dest.link_relative.as_ref() {
                        v.open_pinned_file(relative.clone(), target.line, cx);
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
        if self.reject_pending_tab(tab_id, cx) {
            return;
        }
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
        let tab_id = tab_id.to_owned();
        self.write_local_tab(
            TabWrite::Save(draft),
            Some(window),
            move |root, window, current, cx| {
                if let Some(mut bundle) = root.peer_files.bundles.remove(&key) {
                    let hidden_key = match bundle.resolved_key_for(&state.root, cx) {
                        Some(key) => HiddenCheckoutKey::Resolved(key),
                        None => {
                            HiddenCheckoutKey::Provisional(checkout_alias_lookup_key(&state.root))
                        }
                    };
                    bundle.focus_subscription = None;
                    bundle.deactivate(cx);
                    let hidden_seq = root.peer_files.next_hidden_seq();
                    root.peer_files.push_hidden(
                        tab_id.to_owned(),
                        hidden_key,
                        HiddenPeerFiles {
                            root: state.root.clone(),
                            tree_filter: state.tree_filter.clone(),
                            navigator: state.navigator,
                            bundle,
                            anchor,
                            hidden_seq,
                        },
                    );
                }
                root.peer_files
                    .remove_files_pane_focus(&tab_id, &key.pane_id);
                root.peer_files.invoking_session_by_pane.remove(&key);

                if root.panes.is_pane_maximized(&layout, &key.pane_id) {
                    root.panes.clear_maximized_tab(&tab_id);
                }
                if !current {
                    return;
                }
                root.panes.clear_transition();
                if return_focus_to_session
                    && !root.focus_last_active_session_in_tab(&tab_id, window, cx)
                {
                    if let Some(surviving_pane_id) = root
                        .tabs
                        .tabs()
                        .iter()
                        .find(|tab| tab.id == tab_id)
                        .map(|tab| tab.focused_pane_id.clone())
                    {
                        root.focus_pane_by_kind(&tab_id, &surviving_pane_id, window, cx);
                    } else {
                        root.focus_active_terminal(window, cx);
                    }
                }
            },
            cx,
        );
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
        if self.reject_pending_tab(tab_id, cx) {
            return;
        }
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
        self.archive_local_tab(tab_id, window, cx);
    }

    pub(crate) fn archive_local_tab(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.write_local_tab(
            TabWrite::Archive(tab_id.to_owned()),
            Some(window),
            move |root, window, current, cx| {
                root.land_on_recent_tab(cx);
                root.sync_active_project_from_active_tab(cx);
                if let Err(error) = root.ensure_active_tab_attached(window, cx) {
                    root.show_chat_error(error.to_string(), cx);
                } else if current {
                    root.settle_active_tab(window, cx);
                }
            },
            cx,
        );
    }

    pub(crate) fn close_peer_files_pane(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reject_pending_tab(tab_id, cx) {
            return;
        }
        self.peer_files.bump_open_seq();
        let Some(layout) = self.tabs.tabs().iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        if self.is_passive_local_tab(&layout, cx) {
            return;
        }
        if layout.leaf(pane_id).and_then(PaneLeaf::files_app).is_none() {
            return;
        }
        let key = PaneKey::new(tab_id, pane_id);
        let invoking_session = self.peer_files.invoking_session_by_pane.get(&key).cloned();

        let other_occupied_remains = layout
            .root
            .leaves()
            .into_iter()
            .any(|leaf| leaf.id != pane_id && leaf.is_occupied())
            || !layout.drawer_shells().is_empty();

        if !other_occupied_remains {
            self.archive_local_tab(tab_id, window, cx);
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
        self.write_local_tab(
            TabWrite::Save(draft),
            Some(window),
            move |root, window, current, cx| {
                let tab_id = key.tab_id.as_str();
                if let Some(bundle) = root.peer_files.bundles.remove(&key) {
                    bundle.deactivate(cx);
                }
                root.peer_files
                    .remove_files_pane_focus(tab_id, &key.pane_id);
                root.peer_files.invoking_session_by_pane.remove(&key);
                if root.panes.is_pane_maximized(&layout, &key.pane_id) {
                    root.panes.clear_maximized_tab(tab_id);
                }
                if !current {
                    return;
                }
                root.panes.clear_transition();
                root.focus_pane_by_kind(tab_id, &target_pane_id, window, cx);
            },
            cx,
        );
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
        self.peer_files.record_files_pane_focus(tab_id, pane_id);
        self.focus_peer_files_contents(tab_id, pane_id, navigator, window, cx);
    }

    pub(crate) fn focus_peer_files_contents(
        &self,
        tab_id: &str,
        pane_id: &str,
        preferred: FilesPaneNavigator,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(layout) = self.tabs.active().filter(|tab| tab.id == tab_id)
            && let Some(nav) = self.peer_files_navigator(layout, pane_id, preferred, window, cx)
            && self
                .peer_files
                .focus_pane_contents(tab_id, pane_id, nav, window, cx)
        {
            return;
        }
        self.chat_focus.focus(window, cx);
    }

    fn peer_files_navigator(
        &self,
        layout: &PaneLayout,
        pane_id: &str,
        preferred: FilesPaneNavigator,
        window: &Window,
        cx: &App,
    ) -> Option<FilesPaneNavigator> {
        let settings = self.settings(cx);
        effective_navigator_for_settings(
            preferred,
            settings.files_view,
            settings.changes_view,
            self.pane_source_is_git(layout, pane_id, Some(window), cx),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn switch_peer_files_navigator(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        navigator: FilesPaneNavigator,
        force_uncommitted: bool,
        reveal_and_focus: bool,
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
                    from_split_menu: false,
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
        if changed || self.launcher_tab_pending(tab_id, cx) {
            if let Some(active) = self.tabs.active_mut()
                && active.id == tab_id
            {
                let _ = active.update_app(pane_id, PaneApp::Files(state.clone()));
            }
            self.edit_local_tab(
                tab_id,
                TabEdit::Navigator(pane_id.into(), state.root.clone(), navigator),
                cx,
            );
        }
        if reveal_and_focus {
            if let Some(sid) = self
                .tabs
                .active()
                .filter(|active| active.id == tab_id && active.focused_pane_id != pane_id)
                .and_then(|active| active.focused_session_id())
                .map(str::to_owned)
            {
                self.peer_files.record_active_session(tab_id, &sid);
            }
            self.focus_pane(pane_id, cx);
            self.peer_files.record_files_pane_focus(tab_id, pane_id);
        }
        let project_id = self.tab_project_id(&layout, cx);
        let normalized_root =
            self.peer_files
                .resolved_normalized_for_pane(tab_id, pane_id, &state.root, cx);
        let context = self.peer_files_context(tab_id, pane_id, project_id, &state, normalized_root);
        let key = PaneKey::new(tab_id, pane_id);
        #[cfg(test)]
        let assert_no_fs = self.peer_files.assert_no_foreground_fs;
        let bundle = self.peer_files.bundles.entry(key).or_insert_with(|| {
            #[cfg_attr(not(test), allow(unused_mut))]
            let mut b = PeerFilesBundle::new(context.clone(), cx);
            #[cfg(test)]
            {
                b.assert_no_foreground_fs = assert_no_fs;
            }
            b
        });
        #[cfg(test)]
        {
            bundle.assert_no_foreground_fs = assert_no_fs;
        }
        if reveal_and_focus {
            bundle.narrow_show_navigator = true;
            bundle.viewer.update(cx, |v, cx| {
                if v.tree_hidden {
                    v.tree_hidden = false;
                    cx.notify();
                }
            });
        }
        match navigator {
            FilesPaneNavigator::Files => {
                let files = bundle.ensure_files(&context, cx);
                if reveal_and_focus {
                    files.update(cx, |v, cx| v.focus_tree(window, cx));
                }
            }
            FilesPaneNavigator::Changes => {
                let changes = bundle.ensure_changes(&context, cx);
                changes.update(cx, |v, cx| {
                    if force_uncommitted {
                        v.select_uncommitted_target(cx);
                    }
                    if reveal_and_focus {
                        v.focus_default(window, cx);
                    }
                });
            }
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
                    from_split_menu: false,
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
        let normalized_root =
            self.peer_files
                .resolved_normalized_for_pane(tab_id, pane_id, &state.root, cx);
        let context = self.peer_files_context(tab_id, pane_id, project_id, &state, normalized_root);
        let key = PaneKey::new(tab_id, pane_id);
        #[cfg(test)]
        let assert_no_fs = self.peer_files.assert_no_foreground_fs;
        let bundle = self.peer_files.bundles.entry(key).or_insert_with(|| {
            #[cfg_attr(not(test), allow(unused_mut))]
            let mut b = PeerFilesBundle::new(context.clone(), cx);
            #[cfg(test)]
            {
                b.assert_no_foreground_fs = assert_no_fs;
            }
            b
        });
        #[cfg(test)]
        {
            bundle.assert_no_foreground_fs = assert_no_fs;
        }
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

    fn begin_peer_files_root_request(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<PeerRootRequest> {
        if !self.remote_client.is_local()
            || self.route != AppRoute::Chat
            || self.reject_pending_tab(tab_id, cx)
        {
            return None;
        }
        let active = self.tabs.active()?;
        if active.id != tab_id || active.leaf(pane_id).and_then(PaneLeaf::files_app).is_none() {
            return None;
        }
        let focused_pane_id = active.focused_pane_id.clone();
        let seq = self.peer_files.bump_open_seq();
        self.peer_files.pending_root_focus_pane = Some((
            seq,
            focused_pane_id,
            crate::surfaces::front_page::client::LocalPlacement::capture(
                self.app_store.read(cx),
                Some(tab_id),
            ),
        ));
        let batch = self
            .peer_files
            .collect_resolution_batch(self.tabs.tabs(), Some(tab_id), cx);
        Some(PeerRootRequest {
            token: (seq, self.remote_client.ui.epoch),
            batch,
        })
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

    fn peer_files_root_focus_unchanged(&self, tab_id: &str, token: (u64, u64)) -> bool {
        self.peer_files
            .pending_root_focus_pane
            .as_ref()
            .is_some_and(|(seq, expected_focused, _)| {
                *seq == token.0
                    && self.tabs.active().is_some_and(|active| {
                        active.id == tab_id && active.focused_pane_id == *expected_focused
                    })
            })
    }

    fn handle_peer_files_root_selected(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        commit: &PeerRootCommit,
        cx: &mut Context<Self>,
    ) -> gpui::Task<bool> {
        #[cfg(test)]
        if self.peer_files.assert_no_foreground_fs {
            return runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
                self.handle_peer_files_root_selected_inner(tab_id, pane_id, commit, cx)
            });
        }
        self.handle_peer_files_root_selected_inner(tab_id, pane_id, commit, cx)
    }

    fn handle_peer_files_root_selected_inner(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        commit: &PeerRootCommit,
        cx: &mut Context<Self>,
    ) -> gpui::Task<bool> {
        if !self.peer_files_root_token_valid(tab_id, pane_id, commit.token)
            || !self
                .peer_files
                .pending_root_focus_pane
                .as_ref()
                .is_some_and(|(_, _, expected)| {
                    expected
                        .check(
                            self.app_store
                                .read(cx)
                                .nodes
                                .iter()
                                .find(|row| row.id == tab_id),
                        )
                        .is_ok()
                })
        {
            return gpui::Task::ready(false);
        }
        let (resolved_root, resolved_key, tree_filter, is_git) = match &commit.outcome {
            FilesRootOutcome::Root(root) => {
                let norm_root = commit
                    .resolved_root
                    .clone()
                    .unwrap_or_else(|| normalize_checkout_path_lexical(&root.path));
                let key = ResolvedCheckoutKey::from_normalized(&norm_root);
                (
                    norm_root,
                    key,
                    root.cwd.clone().filter(|s| !s.is_empty()),
                    root.git.is_some(),
                )
            }
            FilesRootOutcome::WslStopped { path, .. } => {
                let norm_root = commit
                    .resolved_root
                    .clone()
                    .unwrap_or_else(|| normalize_checkout_path_lexical(path));
                let key = ResolvedCheckoutKey::from_normalized(&norm_root);
                (norm_root, key, None, true)
            }
            // Failed/missing selection preserves the current valid root intact.
            FilesRootOutcome::Missing { .. } | FilesRootOutcome::ChooseFolder => {
                return gpui::Task::ready(false)
            }
        };
        let Some(layout) = self.tabs.active().filter(|t| t.id == tab_id).cloned() else {
            return gpui::Task::ready(false);
        };
        let calling_pane = PaneKey::new(tab_id, pane_id);
        self.peer_files
            .apply_resolved_batch(&commit.resolved_batch, Some(&calling_pane), cx);
        let passive = self.is_passive_local_tab(&layout, cx);
        let fallback_tab = passive
            .then(|| {
                self.peer_files.fallback_candidate_for(
                    self.tabs.tabs(),
                    tab_id,
                    &resolved_key,
                    &commit.resolved_batch,
                    cx,
                )
            })
            .flatten();
        let dest = ResolvedDestination {
            root: resolved_root,
            key: resolved_key.clone(),
            tree_filter,
            is_git,
            outcome: Some(commit.outcome.clone()),
            link_relative: None,
        };
        let decision = decide_peer_root_selection(PeerRootSelectionInput {
            tab: &layout,
            pane_id,
            passive,
            dest: dest.placement_destination(),
            fallback_tab,
        });
        match decision {
            PeerRootSelectionDecision::Noop => gpui::Task::ready(false),
            PeerRootSelectionDecision::Fallback {
                decision: fallback_decision,
                navigator,
            } => {
                if !self.peer_files_root_focus_unchanged(tab_id, commit.token) {
                    return gpui::Task::ready(false);
                }
                // Passive mirror window must NEVER mutate the shared layout; open the
                // selected destination in a standalone fallback tab in this window instead.
                if let Some(window_handle) = self.peer_files.window_handle {
                    let source_tab = tab_id.to_owned();
                    let source_pane = pane_id.to_owned();
                    let token = commit.token;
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
                                if !this.peer_files_root_token_valid(
                                    &source_tab,
                                    &source_pane,
                                    token,
                                ) || !this.peer_files_root_focus_unchanged(&source_tab, token)
                                {
                                    return;
                                }
                                this.apply_placement_decision(
                                    fallback_decision,
                                    &dest,
                                    &intent,
                                    None,
                                    window,
                                    cx,
                                );
                            });
                        });
                    });
                }
                gpui::Task::ready(false)
            }
            PeerRootSelectionDecision::UpdatePaneRoot { state, draft, .. } => {
                let key = PaneKey::new(tab_id, pane_id);
                let project_id = self.tab_project_id(&layout, cx);
                let context = self.peer_files_context(
                    tab_id,
                    pane_id,
                    project_id,
                    &state,
                    Some(dest.root.clone()),
                );
                let token = commit.token;
                let origin = commit.origin;
                let (send, receive) = futures::channel::oneshot::channel();
                let source = key.clone();
                self.write_checked_tab(
                    TabWrite::Save(draft),
                    None,
                    None,
                    move |root, _| {
                        root.peer_files_root_token_valid(&source.tab_id, &source.pane_id, token)
                    },
                    move |root, _, _, cx| {
                        let saved = root
                            .tabs
                            .tabs()
                            .iter()
                            .find(|tab| tab.id == key.tab_id)
                            .and_then(|tab| tab.leaf(&key.pane_id))
                            .and_then(PaneLeaf::files_app);
                        if !saved.is_some_and(|app| app.root == state.root) {
                            return;
                        }
                        // The requesting navigator already has the resolved outcome.
                        let accepting = send.send(true).is_ok().then_some(origin);
                        if let Some(bundle) = root.peer_files.bundles.get_mut(&key) {
                            bundle.set_resolved_root(state.root, dest.root, resolved_key);
                            bundle.update_context(&context, accepting, cx);
                        }
                    },
                    cx,
                );
                cx.spawn(async move |_, _| receive.await.unwrap_or(false))
            }
        }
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
        if state.tree_filter == tree_filter && !self.launcher_tab_pending(tab_id, cx) {
            return;
        }
        state.tree_filter = tree_filter;

        if let Some(active) = self.tabs.active_mut()
            && active.id == tab_id
        {
            let _ = active.update_app(pane_id, PaneApp::Files(state.clone()));
        }
        self.edit_local_tab(
            tab_id,
            TabEdit::Filter(pane_id.into(), state.root, state.tree_filter),
            cx,
        );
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
        let Some(layout) = self.front_page_layout().filter(|t| t.id == tab_id) else {
            return;
        };
        let currently = self.panes.is_pane_maximized(layout, pane_id);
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
        if self.reject_pending_tab(&tab_id, cx) {
            return;
        }
        let seq = self.peer_files.bump_open_seq();
        let origin = PeerFilesOrigin::TabPane {
            tab_id,
            source_pane_id,
            from_click: true,
            from_split_menu: false,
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
        let normalized_root =
            self.peer_files
                .resolved_normalized_for_pane(&tab_id, &pane_id, &state.root, cx);
        let context =
            self.peer_files_context(&tab_id, &pane_id, project_id, &state, normalized_root);

        // Ensure bundle exists and has current context.
        let (pane_bounds, pane_focus, needs_focus_sub) = {
            let bundle = self
                .peer_files
                .bundles
                .entry(key.clone())
                .or_insert_with(|| PeerFilesBundle::new(context.clone(), cx));
            bundle.update_context(&context, None, cx);
            let needs_focus_sub = bundle
                .focus_subscription
                .as_ref()
                .is_none_or(|(sub_key, _)| sub_key != &key);
            (
                bundle.pane_bounds.clone(),
                bundle.pane_focus.clone(),
                needs_focus_sub,
            )
        };
        if needs_focus_sub {
            let sub_tab_id = tab_id.clone();
            let sub_pane_id = pane_id.clone();
            let sub = cx.on_focus_in(&pane_focus, window, move |this, window, cx| {
                if !this.remote_client.is_local() || this.route != AppRoute::Chat {
                    return;
                }
                if !this
                    .peer_files
                    .contains_focus(&sub_tab_id, &sub_pane_id, window, cx)
                {
                    return;
                }
                let Some((changed_pane, session_id)) = this.tabs.active().and_then(|layout| {
                    (layout.id == sub_tab_id
                        && layout
                            .leaf(&sub_pane_id)
                            .and_then(PaneLeaf::files_app)
                            .is_some())
                    .then(|| {
                        (
                            layout.focused_pane_id != sub_pane_id,
                            layout.focused_session_id().map(str::to_owned),
                        )
                    })
                }) else {
                    return;
                };
                if changed_pane {
                    if let Some(sid) = session_id {
                        this.peer_files.record_active_session(&sub_tab_id, &sid);
                    }
                    this.focus_pane(&sub_pane_id, cx);
                } else {
                    this.peer_files
                        .record_files_pane_focus(&sub_tab_id, &sub_pane_id);
                }
            });
            if let Some(bundle) = self.peer_files.bundles.get_mut(&key) {
                bundle.focus_subscription = Some((key.clone(), sub));
            }
        }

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

        let show_layout_actions = !grouped || focused;
        let split_supported = self.front_page_client(cx).supports(&["layout"]);
        let layout_action_count = usize::from(split_supported) + usize::from(grouped) + 1;
        let mut trailing_controls: Option<AnyElement> = if show_layout_actions {
            let split_menu = split_supported.then(|| {
                let selector_pane = pane_id.clone();
                let menu = self.split_menu(SplitMenuSurface::Pane, &tab_id, &pane_id, window, cx);
                div()
                    .flex_none()
                    .when(cfg!(test), |el| {
                        el.debug_selector(move || format!("PANE_SPLIT:{selector_pane}"))
                    })
                    .child(menu)
            });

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

            Some(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(cfg!(test), |actions| {
                        actions.debug_selector(|| "PANE_HEADER_ACTIONS".into())
                    })
                    .children(split_menu)
                    .children(maximize_btn)
                    .child(close_btn)
                    .into_any_element(),
            )
        } else {
            self.close_and_drop_split_menu(&tab_id, &pane_id, cx);
            let reserved = trailing_actions_width(layout_action_count);
            (reserved > 0.).then(|| div().flex_none().w(rems(reserved / 16.)).into_any_element())
        };

        let needs_macos_inset = (maximized || layout.root.leaves()[0].id == pane_id)
            && self.front_page_sidebar_collapsed()
            && cfg!(target_os = "macos");

        // Disabled state when neither navigator is available (both settings off,
        // or Files off on a confirmed non-Git plain folder).
        let Some(active_nav) =
            self.peer_files_navigator(layout, &pane_id, state.navigator, window, cx)
        else {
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
                &pane_focus,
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
                    .update(cx, |this, cx| {
                        this.begin_peer_files_root_request(&t, &p, cx)
                    })
                    .ok()
                    .flatten()
            }),
            commit: Rc::new(move |commit, cx| {
                let t = commit_tab.clone();
                let p = commit_pane.clone();
                commit_weak
                    .update(cx, |this, cx| {
                        this.handle_peer_files_root_selected(&t, &p, commit, cx)
                    })
                    .unwrap_or_else(|_| gpui::Task::ready(false))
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

        let nav_width = clamp_file_tree_width(
            self.peer_files
                .bundles
                .get(&key)
                .map_or(settings.file_tree_width, |b| b.nav_width),
        );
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
        if let Some(bundle) = self.peer_files.bundles.get_mut(&key) {
            bundle.nav_visible = show_nav;
        }
        if !show_nav
            && show_doc_viewer
            && focused
            && (files_opt
                .as_ref()
                .is_some_and(|f| f.read(cx).contains_focus(window, cx))
                || changes_opt
                    .as_ref()
                    .is_some_and(|c| c.read(cx).contains_focus(window, cx)))
        {
            viewer.update(cx, |v, cx| v.focus_active(window, cx));
        }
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
                let max_weak = max_weak.clone();
                let t = max_tab.clone();
                let p = max_pane.clone();
                window.defer(cx, move |window, cx| {
                    let _ = max_weak.update(cx, |this, cx| {
                        this.set_pane_maximized(&t, &p, maximize, window, cx);
                    });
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
                        let focused_state = this.front_page_layout().and_then(|layout| {
                            (layout.id == tab_id).then(|| {
                                (
                                    layout.focused_pane_id != pane_id,
                                    layout.focused_session_id().map(str::to_owned),
                                )
                            })
                        });
                        if let Some((changed_pane, session_id)) = focused_state {
                            if changed_pane {
                                if let Some(sid) = session_id {
                                    this.peer_files.record_active_session(&tab_id, &sid);
                                }
                                this.focus_pane(&pane_id, cx);
                            } else {
                                this.peer_files.record_files_pane_focus(&tab_id, &pane_id);
                            }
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
            let drag_root = root_entity.clone();
            let drag_key = key.clone();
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
                        let clamped =
                            drag_viewer.update(cx, |v, cx| v.resize_peer_tree(tree, total, cx));
                        drag_root.update(cx, |this, cx| {
                            if let Some(bundle) = this.peer_files.bundles.get_mut(&drag_key) {
                                bundle.nav_width = clamped;
                            }
                            cx.notify();
                        });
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
                                    this.focus_pane(&k.pane_id, cx);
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
            &pane_focus,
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
        pane_focus: &gpui::FocusHandle,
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
            .track_focus(pane_focus)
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
