//! Files panel state, initialization, focus, and right-rail tree surface (#1421).

mod roots;
mod tree;
mod watch;

pub(crate) use roots::compact_missing_path;

use std::cell::Cell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    canvas, div, img, px, rems, svg, AnyElement, App, Bounds, ClipboardItem, Context, Entity,
    FocusHandle, FontWeight, ImageSource, KeyDownEvent, MouseButton, MouseDownEvent,
    PathPromptOptions, Pixels, Resource, ScrollHandle, ScrollStrategy, SharedString, Subscription,
    Task, UniformListScrollHandle, Window,
};
use runner_app::ui::{
    menu::{popup_layer_sized, ContextMenu, MenuItem, PopupWidth},
    Button, ButtonVariant, IconButton, Scrollbar, TextField,
};
use runner_core::protocol::files::{
    DirEntry, FilesRoot, FilesRootOutcome, FilesSubject, WorktreeEntry, WorktreeKind,
};
use runner_core::protocol::{ClientError, DaemonClient};

use super::identity::{
    FilesTarget, LogicalRootKey, ResolvedRootIdentity, WatchEventCursor, WatchTargetRoot,
};
use super::links::{LinkRoot, Links};
#[cfg(not(windows))]
use super::open_file::reveal;
#[cfg(windows)]
use super::open_file::reveal_in_explorer;
use super::open_file::{reveal_label, UnifiedViewer};
use super::picker::{self, PickerItem, PickerKind, PickerSources};
use super::tree::{FileTree, Letter, Moved, PreparedStatus, Row};
use super::{FilesEvent, FilesHub};
use crate::file_icons::{self, IconSet};
use crate::surfaces::side_panel::{PanelContext, PanelSubject, PanelSurface, Widened};
use crate::text_util::{abbreviate_home, HomePath};
use crate::theme;

/// A drag of the inner divider between the unified viewer and the right rail.
#[derive(Clone)]
pub(crate) struct FileTreeResizeDrag;

impl Render for FileTreeResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(1.)).h(px(1.))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TreeFilter {
    #[default]
    All,
    Changed,
}

enum Body {
    Loading,
    Remote,
    Choose,
    Missing {
        path: PathBuf,
    },
    WslStopped {
        path: PathBuf,
        distro: String,
        waking: bool,
        error: Option<SharedString>,
    },
    Root(Box<RootState>),
    Failed(SharedString),
}

struct RootState {
    root: FilesRoot,
    tree: FileTree,
    /// The newest listing request applied per folder, so an older reply
    /// arriving late never replaces a newer one.
    listed: std::collections::HashMap<String, u64>,
    next_listing: u64,
}

pub(super) struct Picker {
    field: Entity<TextField>,
    query: String,
    worktrees: Vec<WorktreeEntry>,
    pub(super) items: Vec<PickerItem>,
    pub(super) highlighted: usize,
    /// The arrows moved the highlight, so a list that grows leaves it there.
    moved: bool,
    scroll: ScrollHandle,
    /// Scroll the highlighted item into view on the next frame.
    reveal: Cell<bool>,
    _observe: Subscription,
}

#[derive(Clone, Debug)]
pub(crate) struct PeerRootRequest {
    pub(crate) token: (u64, u64),
    pub(crate) batch: crate::surfaces::panes::PathResolutionBatch,
}

#[derive(Clone, Debug)]
pub(crate) struct PeerRootCommit {
    pub(crate) origin: gpui::EntityId,
    pub(crate) token: (u64, u64),
    pub(crate) outcome: FilesRootOutcome,
    pub(crate) resolved_root: Option<PathBuf>,
    pub(crate) resolved_batch: crate::surfaces::panes::ResolvedPathBatch,
}

pub(crate) type PeerRootBeginFn = Rc<dyn Fn(&mut App) -> Option<PeerRootRequest>>;
pub(crate) type PeerRootCommitFn = Rc<dyn Fn(&PeerRootCommit, &mut App) -> gpui::Task<bool>>;

#[derive(Clone)]
pub(crate) struct PeerRootSelectCallback {
    pub(crate) begin: PeerRootBeginFn,
    pub(crate) commit: PeerRootCommitFn,
}
impl PeerRootSelectCallback {
    pub(crate) fn accept<T: 'static>(
        callback: Option<&Self>,
        token: Option<(u64, u64)>,
        outcome: &FilesRootOutcome,
        resolved_root: &Option<PathBuf>,
        resolved_batch: crate::surfaces::panes::ResolvedPathBatch,
        cx: &mut Context<T>,
    ) -> gpui::Task<bool> {
        match (callback, token) {
            (Some(cb), Some(token)) => (cb.commit)(
                &PeerRootCommit {
                    origin: cx.entity_id(),
                    token,
                    outcome: outcome.clone(),
                    resolved_root: resolved_root.clone(),
                    resolved_batch,
                },
                cx,
            ),
            (None, None) => gpui::Task::ready(true),
            _ => gpui::Task::ready(false),
        }
    }
}

pub(crate) type PeerTreeFilterCallback = Rc<dyn Fn(Option<String>, &mut App)>;
pub(crate) type PeerFinderReturnCallback = Rc<dyn Fn(FocusHandle, &mut Window, &mut App)>;

#[derive(Clone, Debug)]
pub(crate) struct SavedFilesState {
    pub(crate) root_key: LogicalRootKey,
    pub(crate) filter: TreeFilter,
}

pub(crate) struct FilesView {
    context: PanelContext,
    client: DaemonClient,
    target: FilesTarget,
    pub(crate) viewer: Entity<UnifiedViewer>,
    pub(super) focus: FocusHandle,
    /// The whole view, so focus lost inside it can be told from elsewhere.
    pub(crate) root_focus: FocusHandle,
    _focus_lost: Option<Subscription>,
    body: Body,
    root_identity: Option<ResolvedRootIdentity>,
    /// Bumped whenever the root changes, so a reply for an earlier root is dropped.
    generation: u64,
    /// Bumped per root change sent, so only the latest one's reply applies.
    root_change: u64,
    pub(super) shown: bool,
    pub(super) watch: super::watch::WatchRegistration,
    watched_wsl_stopped: bool,
    /// Monotonic counter bumped on watch subscription/unwatch and every applied
    /// status so a late baseline `files_watched_status` reply cannot overwrite a
    /// newer status event or manual/lag `files_status` reply.
    watch_status_seq: u64,
    watch_status_in_flight: Option<u64>,
    event_cursor: WatchEventCursor,
    /// The last root sent; each waits for the one before, so the daemon saves
    /// the roots in the order they were chosen.
    root_chain: Option<Task<()>>,
    /// Holds the next root write until the test lets it go.
    #[cfg(test)]
    pub(super) root_gate: Option<futures::channel::oneshot::Receiver<()>>,
    /// Holds the initial root resolve until the test lets it go.
    #[cfg(test)]
    pub(super) resolve_gate: Option<futures::channel::oneshot::Receiver<()>>,
    #[cfg(test)]
    pub(super) delivered_watched_status: Option<Arc<PreparedStatus>>,
    #[cfg(test)]
    pub(super) hold_watched_status: bool,
    #[cfg(test)]
    pub(super) held_watched_status: Vec<(
        futures::channel::oneshot::Sender<()>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    )>,
    #[cfg(test)]
    pub(super) delivered_fresh_status: Option<Arc<PreparedStatus>>,
    #[cfg(test)]
    pub(super) hold_fresh_status: bool,
    #[cfg(test)]
    pub(super) held_fresh_status: Vec<(
        futures::channel::oneshot::Sender<()>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    )>,
    error: Option<SharedString>,
    /// Why the last asked-for status failed, until a status arrives.
    pub(super) status_error: Option<SharedString>,
    recent: Vec<PathBuf>,
    pub(super) choose_field: Entity<TextField>,
    pub(super) picker: Option<Picker>,
    picker_anchor: Rc<Cell<Bounds<Pixels>>>,
    pub(super) finder: Option<super::finder::Finder>,
    /// This rail's bounds; used as fallback when centering the finder.
    pub(super) view_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Full composed side-panel bounds, so the finder centers over viewer + rail.
    pub(crate) panel_bounds: Option<Rc<Cell<Bounds<Pixels>>>>,
    pub(super) menu: Option<Entity<ContextMenu>>,
    pub(super) scroll: UniformListScrollHandle,
    scrollbar: Entity<Scrollbar>,
    pub(super) links: Links,
    pub(super) filter: TreeFilter,
    /// Path waiting to scroll into view in the tree once its folder lists.
    pub(super) reveal: Option<String>,
    widened: Option<Widened>,
    /// Redrawn when dirty-changes state changes.
    owner: Option<gpui::EntityId>,
    reported_dirty: bool,
    /// Set when the view hides (watch stopped) and cleared when fresh status lands.
    pub(super) status_stale: bool,
    /// Filter preserved across LRU view eviction.
    pub(super) pending_restore: Option<SavedFilesState>,
    /// Settings → Side panel → Files as last drawn.
    pub(super) look: Option<super::Look>,
    pub(super) peer_root_callback: Option<PeerRootSelectCallback>,
    pub(super) peer_tree_filter_callback: Option<PeerTreeFilterCallback>,
    pub(super) peer_close_callback: Option<crate::surfaces::side_panel::PanelCallback>,
    pub(super) peer_finder_return_callback: Option<PeerFinderReturnCallback>,
    #[cfg(test)]
    pub(super) root_change_gate: Option<crate::surfaces::panes::files_pane::PendingPeerGate>,
    _hub: Subscription,
    _settings: Subscription,
}

/// `relative` (`/`-separated) inside `root`, as a path on this computer,
/// with its own separators even where git gave the root as `C:/…`.
pub(crate) fn absolute(root: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .filter(|part| !part.is_empty())
        .fold(root.components().collect(), |path, part| path.join(part))
}

pub(super) fn letter_color(letter: Letter) -> gpui::Hsla {
    match letter {
        Letter::Modified => theme::warning(),
        Letter::Added | Letter::Untracked => theme::accent(),
        Letter::Renamed => theme::info(),
        Letter::Unmerged => theme::danger(),
    }
}

impl FilesView {
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) fn new(
        context: PanelContext,
        viewer: Entity<UnifiedViewer>,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(test)]
        {
            Self::new_with_resolve_gate(context, viewer, None, cx)
        }
        #[cfg(not(test))]
        {
            Self::new_inner(context, viewer, cx)
        }
    }

    #[cfg(test)]
    pub(crate) fn new_with_resolve_gate(
        context: PanelContext,
        viewer: Entity<UnifiedViewer>,
        resolve_gate: Option<futures::channel::oneshot::Receiver<()>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(context, viewer, resolve_gate, cx)
    }

    fn new_inner(
        context: PanelContext,
        viewer: Entity<UnifiedViewer>,
        #[cfg(test)] resolve_gate: Option<futures::channel::oneshot::Receiver<()>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (client, connection_pin) = {
            let store = crate::app_store::global_app_store(cx).read(cx);
            (store.client.clone(), store.watch_connection_pin())
        };
        let watch = super::watch::WatchRegistration::new(
            super::watch::WatchConnection::new(client.clone(), connection_pin),
            cx.background_executor().clone(),
        );
        let hub = super::hub(&client, cx);
        let hub_subscription = cx.subscribe(&hub, |this, _: Entity<FilesHub>, event, cx| {
            this.on_files_event(event, cx)
        });
        let store = crate::app_store::global_app_store(cx);
        let settings_subscription = cx.observe(&store, |this, _, cx| this.settings_changed(cx));
        // Weak: the view owns this field, so a strong handle would keep the
        // view, and its watch, alive forever.
        let root = cx.weak_entity();
        let choose_field = cx.new(move |field_cx| {
            TextField::new(
                field_cx.focus_handle(),
                "",
                crate::i18n::message("ui.type_a_path"),
                true,
            )
            .text_size(theme::text_ui())
            .right_padding(32.)
            .key_interceptor(Rc::new(move |event, window, cx| {
                if event.keystroke.key != "enter" {
                    return false;
                }
                // The field is mid-update here, so read it once it is done.
                let root = root.clone();
                window.defer(cx, move |window, cx| {
                    let _ = root.update(cx, |this, cx| this.apply_typed_path(window, cx));
                });
                true
            }))
        });
        let scroll = UniformListScrollHandle::new();
        let owner = cx.entity_id();
        let base = scroll.0.borrow().base_handle.clone();
        let scrollbar = cx.new(|_| Scrollbar::app(base, owner));
        let mut view = Self {
            body: if context.remote {
                Body::Remote
            } else {
                Body::Loading
            },
            context,
            client,
            target: FilesTarget::Local,
            viewer,
            focus: cx.focus_handle(),
            root_focus: cx.focus_handle(),
            _focus_lost: None,
            root_identity: None,
            generation: 0,
            root_change: 0,
            shown: false,
            watch,
            watched_wsl_stopped: false,
            watch_status_seq: 0,
            watch_status_in_flight: None,
            event_cursor: WatchEventCursor::default(),
            root_chain: None,
            #[cfg(test)]
            root_gate: None,
            #[cfg(test)]
            resolve_gate,
            #[cfg(test)]
            delivered_watched_status: None,
            #[cfg(test)]
            hold_watched_status: false,
            #[cfg(test)]
            held_watched_status: Vec::new(),
            #[cfg(test)]
            delivered_fresh_status: None,
            #[cfg(test)]
            hold_fresh_status: false,
            #[cfg(test)]
            held_fresh_status: Vec::new(),
            error: None,
            status_error: None,
            recent: Vec::new(),
            choose_field,
            picker: None,
            picker_anchor: Rc::default(),
            finder: None,
            view_bounds: Rc::default(),
            panel_bounds: None,
            menu: None,
            scroll,
            scrollbar,
            links: Links::default(),
            filter: TreeFilter::All,
            reveal: None,
            widened: None,
            owner: None,
            reported_dirty: false,
            status_stale: false,
            pending_restore: None,
            look: super::Look::current(cx),
            peer_root_callback: None,
            peer_tree_filter_callback: None,
            peer_close_callback: None,
            peer_finder_return_callback: None,
            #[cfg(test)]
            root_change_gate: None,
            _hub: hub_subscription,
            _settings: settings_subscription,
        };
        view.resolve(cx);
        cx.on_release(|this: &mut Self, _| {
            if let Some(chain) = this.root_chain.take() {
                chain.detach();
            }
            this.watch.release();
        })
        .detach();
        view
    }

    pub(crate) fn stamp_peer_root_normalized(&mut self, raw_root: &Path, normalized_root: &Path) {
        if let Some(peer_root) = &mut self.context.peer_root {
            peer_root.stamp_normalized_root(raw_root, normalized_root);
        }
    }

    pub(crate) fn set_context(&mut self, context: PanelContext, cx: &mut Context<Self>) {
        if self.context == context {
            return;
        }
        let peer_root_changed = match (self.context.peer_root.as_ref(), context.peer_root.as_ref())
        {
            (Some(a), Some(b)) => !a.same_root(b),
            (None, None) => false,
            _ => true,
        };
        let peer_filter_changed = self.context.peer_tree_filter() != context.peer_tree_filter();
        let moved = self.context.remote != context.remote
            || self.context.project != context.project
            || peer_root_changed;
        self.context = context;
        if moved {
            self.resolve(cx);
        } else if peer_filter_changed && self.context.is_peer_pane() {
            let next_filter = self.context.peer_tree_filter().map(str::to_owned);
            let loads = self
                .tree_mut()
                .map(|tree| tree.set_scope_prefix(next_filter))
                .unwrap_or_default();
            self.load(loads, cx);
        }
        cx.notify();
    }

    pub(crate) fn set_peer_callbacks(
        &mut self,
        on_root: Option<PeerRootSelectCallback>,
        on_tree_filter: Option<PeerTreeFilterCallback>,
        on_close: Option<crate::surfaces::side_panel::PanelCallback>,
    ) {
        self.peer_root_callback = on_root;
        self.peer_tree_filter_callback = on_tree_filter;
        self.peer_close_callback = on_close;
    }

    pub(crate) fn set_peer_finder_return_callback(
        &mut self,
        on_return: Option<PeerFinderReturnCallback>,
    ) {
        self.peer_finder_return_callback = on_return;
    }

    #[cfg(test)]
    pub(crate) fn stage_root_change_gate(
        &mut self,
    ) -> crate::surfaces::panes::files_pane::PeerOpenGateHandle {
        let (handle, pending) = crate::surfaces::panes::files_pane::PeerOpenGateHandle::new_pair();
        self.root_change_gate = Some(pending);
        handle
    }

    pub(crate) fn apply_peer_tree_filter(
        &mut self,
        filter: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let normalized = filter
            .map(|s| s.trim_matches('/').to_owned())
            .filter(|s| !s.is_empty());
        if let Some(peer_root) = &mut self.context.peer_root {
            peer_root.tree_filter = normalized.clone();
        }
        if let Some(loads) = self
            .tree_mut()
            .map(|tree| tree.set_scope_prefix(normalized.clone()))
        {
            self.load(loads, cx);
        }
        if let Some(cb) = self.peer_tree_filter_callback.clone() {
            cb(normalized, cx);
        }
        cx.notify();
    }

    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let look = super::Look::current(cx);
        if look != self.look {
            self.look = look;
            cx.notify();
        }
    }

    fn on_focus_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ours = window
            .focus_lost_restore_target(cx)
            .is_some_and(|target| target == self.root_focus);
        if ours {
            self.focus_tree(window, cx);
        }
    }

    pub(crate) fn set_widened(&mut self, widened: Option<Widened>, cx: &mut Context<Self>) {
        if self.widened != widened {
            self.widened = widened;
            cx.notify();
        }
    }

    pub(crate) fn set_panel_bounds(&mut self, bounds: Option<Rc<Cell<Bounds<Pixels>>>>) {
        self.panel_bounds = bounds;
    }

    pub(crate) fn focus_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.body, Body::Root(_)) {
            self.focus.focus(window, cx);
        } else {
            self.root_focus.focus(window, cx);
        }
    }

    pub(crate) fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.root_focus.contains_focused(window, cx)
            || self.root_focus.is_focused(window)
            || self.focus.is_focused(window)
    }

    pub(crate) fn focus_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.root_focus.contains_focused(window, cx) {
            return;
        }
        self.focus_tree(window, cx);
    }

    pub(crate) fn set_owner(&mut self, owner: Option<gpui::EntityId>) {
        self.owner = owner;
    }

    pub(super) fn notify_owner(&self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner {
            cx.defer(move |cx| cx.notify(owner));
        }
    }

    /// Whether a root is shown or loading, for the finder to search.
    pub(super) fn searchable(&self) -> bool {
        matches!(self.body, Body::Root(_) | Body::Loading)
    }

    pub(crate) fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.viewer
            .update(cx, |viewer, cx| viewer.open_pinned_file(path, None, cx));
    }

    pub(crate) fn open_cited(&mut self, path: String, line: Option<u32>, cx: &mut Context<Self>) {
        self.viewer
            .update(cx, |viewer, cx| viewer.open_pinned_file(path, line, cx));
    }

    pub(crate) fn open_outside(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        self.viewer
            .update(cx, |viewer, cx| viewer.open_pinned_outside(path, line, cx));
    }

    pub(crate) fn clear_tree_selection(&mut self, cx: &mut Context<Self>) {
        self.reveal = None;
        if self.tree_mut().is_some_and(FileTree::clear_selection) {
            cx.notify();
        }
    }

    pub(crate) fn reveal_in_tree(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(tree) = self.tree_mut() else {
            return;
        };
        let moved = tree.reveal(path);
        self.reveal = Some(path.to_owned());
        self.after_move(moved, cx);
        self.after_listing(cx);
    }

    pub(super) fn after_listing(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.reveal.clone() else {
            return;
        };
        let Some(index) = self
            .tree_ref()
            .and_then(|tree| tree.rows().iter().position(|row| row.path == path))
        else {
            return;
        };
        self.reveal = None;
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub(crate) fn has_dirty_changes(&self) -> bool {
        self.tree_ref().is_some_and(FileTree::is_dirty)
    }

    /// Authoritative live git-status dirty flag while this view is watching.
    pub(crate) fn fresh_dirty_changes(&self) -> Option<bool> {
        if !self.shown {
            return None;
        }
        if matches!(self.body, Body::WslStopped { .. }) {
            return Some(false);
        }
        if self.status_stale {
            return None;
        }
        match &self.body {
            Body::Root(state) if state.root.git.is_some() => {
                state.tree.status().map(|status| status.changed > 0)
            }
            Body::Root(_)
            | Body::Choose
            | Body::Missing { .. }
            | Body::WslStopped { .. }
            | Body::Remote => Some(false),
            Body::Loading | Body::Failed(_) => None,
        }
    }

    pub(crate) fn is_unavailable(&self) -> bool {
        !matches!(self.body, Body::Root(_) | Body::Loading)
    }

    #[cfg(test)]
    pub(crate) fn tree_scroll_offset_y(&self) -> f32 {
        f32::from(self.scroll.0.borrow().base_handle.offset().y)
    }

    #[cfg(test)]
    pub(crate) fn set_tree_scroll_offset_y(&self, y: f32) {
        self.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(gpui::point(px(0.), px(y)));
    }

    #[cfg(test)]
    pub(crate) fn error_message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn set_wsl_stopped_for_test(
        &mut self,
        path: PathBuf,
        distro: &str,
        cx: &mut Context<Self>,
    ) {
        self.body = Body::WslStopped {
            path,
            distro: distro.to_owned(),
            waking: false,
            error: None,
        };
        self.notify_owner(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn wsl_stopped_waking(&self) -> Option<bool> {
        match &self.body {
            Body::WslStopped { waking, .. } => Some(*waking),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn trigger_wake_wsl_for_test(&mut self, cx: &mut Context<Self>) {
        self.wake_wsl_root(cx);
    }

    pub(crate) fn fresh_review_count(&self) -> Option<usize> {
        if !self.shown || self.status_stale {
            return None;
        }
        match &self.body {
            Body::Root(state) if state.root.git.is_some() => {
                state.tree.status().and_then(|status| status.review_count)
            }
            _ => None,
        }
    }

    pub(crate) fn saved_state(&self) -> Option<SavedFilesState> {
        match &self.body {
            Body::Root(state) => {
                if self.filter == TreeFilter::All {
                    return None;
                }
                Some(SavedFilesState {
                    root_key: self.watch_key().unwrap_or_else(|| {
                        LogicalRootKey::for_target_lexical(self.target.clone(), &state.root.path)
                    }),
                    filter: self.filter,
                })
            }
            Body::Loading => self.pending_restore.clone(),
            _ => None,
        }
    }

    pub(crate) fn restore_saved_state(&mut self, saved: SavedFilesState, cx: &mut Context<Self>) {
        if matches!(self.body, Body::Root(_)) {
            self.apply_saved_files(saved, cx);
        } else {
            self.pending_restore = Some(saved);
        }
    }

    pub(super) fn apply_saved_files(&mut self, saved: SavedFilesState, cx: &mut Context<Self>) {
        let same_root =
            matches!(&self.body, Body::Root(_)) && self.matches_event_root(&saved.root_key);
        if !same_root {
            cx.notify();
            return;
        }
        self.filter = saved.filter;
        cx.notify();
    }

    pub(super) fn collapse_all_folders(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = self.tree_mut()
            && tree.collapse_all()
        {
            cx.notify();
        }
    }

    pub(super) fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root_path().map(Path::to_path_buf) else {
            return;
        };
        if let Some(tree) = self.tree_ref() {
            let folders = tree.loaded_folders();
            self.load(folders, cx);
            self.viewer
                .update(cx, |viewer, cx| viewer.reload_changed(None, cx));
        }
        self.fetch_fresh_status(root, true, cx);
    }

    /// Runs `call` against the daemon off the UI thread and hands its result
    /// to `then`, unless the root changed meanwhile.
    pub(super) fn request<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        call: impl FnOnce(&DaemonClient) -> Result<T, ClientError> + Send + 'static,
        then: impl FnOnce(&mut Self, Result<T, ClientError>, &mut Context<Self>) + 'static,
    ) {
        let client = self.client.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move { call(&client) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    then(this, result, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
impl FilesView {
    /// A `files/*` event arriving from the daemon; forwarded to both the rail
    /// and the shared viewer for unit tests that inject events directly.
    pub(crate) fn receive(&mut self, event: FilesEvent, cx: &mut Context<Self>) {
        self.on_files_event(&event, cx);
        self.viewer
            .update(cx, |viewer, cx| viewer.on_files_event(&event, cx));
    }

    pub(crate) fn git_status(&self) -> Option<runner_core::protocol::files::GitStatus> {
        self.tree_ref()?.status().cloned()
    }

    pub(crate) fn watched(&self) -> Option<PathBuf> {
        self.watch.confirmed_root()
    }

    pub(crate) fn watch_registration(&self) -> &super::watch::WatchRegistration {
        &self.watch
    }

    pub(crate) fn is_watch_settled(&self) -> bool {
        (!self.shown || !matches!(self.body, Body::Loading)) && self.watch.is_idle()
    }

    pub(crate) fn set_hold_watched_status(&mut self, hold: bool) {
        self.hold_watched_status = hold;
    }

    pub(crate) fn held_watched_status_ready_len(&self) -> usize {
        self.held_watched_status
            .iter()
            .filter(|(_, ready)| ready.load(std::sync::atomic::Ordering::Acquire))
            .count()
    }

    pub(crate) fn release_held_watched_status(&mut self) -> usize {
        let mut released = 0;
        for (tx, _) in self.held_watched_status.drain(..) {
            let _ = tx.send(());
            released += 1;
        }
        released
    }

    #[cfg(test)]
    pub(crate) fn set_hold_fresh_status(&mut self, hold: bool) {
        self.hold_fresh_status = hold;
    }

    #[cfg(test)]
    pub(crate) fn held_fresh_status_ready_len(&self) -> usize {
        self.held_fresh_status
            .iter()
            .filter(|(_, ready)| ready.load(std::sync::atomic::Ordering::Acquire))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn release_held_fresh_status(&mut self) -> usize {
        let mut released = 0;
        for (tx, _) in self.held_fresh_status.drain(..) {
            let _ = tx.send(());
            released += 1;
        }
        released
    }

    pub(crate) fn root(&self) -> Option<&FilesRoot> {
        match &self.body {
            Body::Root(state) => Some(&state.root),
            _ => None,
        }
    }

    pub(crate) fn state(&self) -> &'static str {
        match &self.body {
            Body::Loading => "loading",
            Body::Remote => "remote",
            Body::Choose => "choose",
            Body::Missing { .. } => "missing",
            Body::WslStopped { .. } => "wsl_stopped",
            Body::Root(_) => "root",
            Body::Failed(_) => "failed",
        }
    }

    pub(crate) fn selected(&self) -> Option<String> {
        self.tree_ref()
            .and_then(|tree| tree.selected())
            .map(str::to_owned)
    }

    pub(crate) fn has_tabs(&self, cx: &App) -> bool {
        self.viewer.read(cx).has_tabs()
    }

    pub(crate) fn widening(&self, cx: &App) -> Option<bool> {
        self.viewer.read(cx).widening()
    }

    pub(crate) fn has_uncommitted_diff(&self, path: &str, cx: &App) -> Option<bool> {
        self.viewer.read(cx).has_uncommitted_diff(path)
    }

    pub(crate) fn open_tabs(&self, cx: &App) -> Vec<String> {
        self.viewer.read(cx).open_tabs()
    }

    pub(crate) fn active_tab(&self, cx: &App) -> Option<String> {
        self.viewer.read(cx).active_tab()
    }

    pub(crate) fn code_view(&self, cx: &App) -> Option<Entity<super::code::CodeView>> {
        self.viewer.read(cx).code_view()
    }

    pub(crate) fn image_canvas(&self, cx: &App) -> Option<Entity<super::image::ImageCanvas>> {
        self.viewer.read(cx).image_canvas()
    }

    pub(crate) fn active_is_image_tab(&self, cx: &App) -> bool {
        self.viewer.read(cx).active_is_image_tab()
    }

    pub(crate) fn showing_diff(&self, cx: &App) -> bool {
        self.viewer.read(cx).showing_diff()
    }

    pub(crate) fn tab_diff_view(
        &self,
        cx: &App,
    ) -> Option<Entity<crate::surfaces::changes::UnifiedDiffView>> {
        self.viewer.read(cx).tab_diff_view()
    }

    pub(crate) fn read_seq(&self, path: &str, cx: &App) -> Option<u64> {
        self.viewer.read(cx).read_seq(path)
    }

    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.viewer
            .update(cx, |v, cx| v.close_tab(index, window, cx));
    }

    pub(crate) fn reply_text(&mut self, path: &str, read: u64, text: &str, cx: &mut Context<Self>) {
        self.viewer
            .update(cx, |v, cx| v.reply_text(path, read, text, cx));
    }

    pub(crate) fn reading(&self, path: &str, cx: &App) -> bool {
        self.viewer.read(cx).reading(path)
    }

    pub(crate) fn last_search(&self, cx: &App) -> Option<u64> {
        self.viewer.read(cx).last_search()
    }

    pub(crate) fn reply_search(&mut self, search: u64, count: usize, cx: &mut Context<Self>) {
        self.viewer
            .update(cx, |v, cx| v.reply_search(search, count, cx));
    }

    pub(crate) fn reply_binary(
        &mut self,
        path: &str,
        read: u64,
        size: u64,
        cx: &mut Context<Self>,
    ) {
        self.viewer
            .update(cx, |v, cx| v.reply_binary(path, read, size, cx));
    }

    pub(crate) fn hold_search(&mut self, hold: bool, cx: &mut Context<Self>) {
        self.viewer.update(cx, |v, cx| v.hold_search(hold, cx));
    }

    pub(crate) fn step(&mut self, next: bool, cx: &mut Context<Self>) {
        self.viewer.update(cx, |v, cx| v.step(next, cx));
    }

    pub(crate) fn launched(
        &self,
        cx: &App,
    ) -> Vec<(
        Option<crate::app_settings::FileLinkEditor>,
        PathBuf,
        Option<u32>,
    )> {
        self.viewer.read(cx).launched()
    }

    pub(crate) fn rendered_view(
        &self,
        cx: &App,
    ) -> Option<Entity<crate::ui::markdown::MarkdownView>> {
        self.viewer.read(cx).rendered_view()
    }

    pub(crate) fn opened_urls(&self, cx: &App) -> Vec<String> {
        self.viewer.read(cx).opened_urls()
    }

    pub(crate) fn follow_link(&mut self, href: &str, cx: &mut Context<Self>) {
        self.viewer.update(cx, |v, cx| v.follow_link(href, cx));
    }

    pub(crate) fn find_state(&self, cx: &App) -> Option<(Option<String>, Option<usize>)> {
        self.viewer.read(cx).find_state()
    }
}

impl Render for FilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dirty = self.has_dirty_changes();
        if dirty != self.reported_dirty {
            self.reported_dirty = dirty;
            self.notify_owner(cx);
        }
        let context = self.context.clone();
        let body = match &self.body {
            Body::Loading => div().flex_1().into_any_element(),
            Body::Remote => self.render_message(
                "FILES_REMOTE",
                "laptop.svg",
                crate::i18n::text("ui.files_arent_available_here"),
                crate::i18n::tf(
                    "format.files_on_another_computer",
                    &[("subject", self.noun())],
                ),
                None,
            ),
            Body::Choose => self.render_choose(cx),
            Body::Missing { path } => {
                let path = path.clone();
                self.render_missing(&path, cx)
            }
            Body::WslStopped {
                path,
                distro,
                waking,
                error,
            } => {
                let path = path.clone();
                let distro = distro.clone();
                let waking = *waking;
                let error = error.clone();
                self.render_wsl_stopped(&path, &distro, waking, error.as_ref(), cx)
            }
            Body::Root(_) => self.render_tree(window, cx),
            Body::Failed(error) => {
                let retry = cx.weak_entity();
                div()
                    .when(cfg!(test), |element| {
                        element.debug_selector(|| "FILES_FAILED".into())
                    })
                    .p_4()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .text_size(theme::text_ui())
                            .text_color(theme::danger())
                            .child(error.clone()),
                    )
                    .child(
                        Button::new("files-retry", crate::i18n::text("ui.try_again"))
                            .variant(ButtonVariant::Secondary)
                            .debug_selector("FILES_RETRY")
                            .on_press(move |_, cx| {
                                let _ = retry.update(cx, |this, cx| this.resolve(cx));
                            }),
                    )
                    .into_any_element()
            }
        };
        let header = self.render_header(cx);
        let picker = self.render_picker(window, cx);
        let finder = self.render_finder(window, cx);
        let view_bounds = self.view_bounds.clone();
        let finder_open = self.finder.is_some();
        let viewing = self.viewer.read(cx).has_tabs();
        if self._focus_lost.is_none() {
            self._focus_lost = Some(cx.on_focus_lost(window, Self::on_focus_lost));
        }
        if matches!(self.body, Body::Root(_)) && self.root_focus.is_focused(window) {
            self.focus.focus(window, cx);
        }
        div()
            .when(cfg!(test), |view| {
                view.debug_selector(|| format!("FILES_VIEW {context:?}"))
            })
            .key_context("FileViewer")
            .track_focus(&self.root_focus)
            .on_action(cx.listener(|this, _: &crate::CloseFileTab, window, cx| {
                let active = this.viewer.read(cx).tabs.active_index();
                match active {
                    Some(index) => {
                        this.viewer
                            .update(cx, |viewer, cx| viewer.close_tab(index, window, cx));
                    }
                    None => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &crate::NextFileTab, window, cx| {
                if this.viewer.read(cx).has_tabs() {
                    this.viewer
                        .update(cx, |viewer, cx| viewer.cycle_tab(false, window, cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &crate::PreviousFileTab, window, cx| {
                if this.viewer.read(cx).has_tabs() {
                    this.viewer
                        .update(cx, |viewer, cx| viewer.cycle_tab(true, window, cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &crate::FindInFile, window, cx| {
                if this.viewer.read(cx).has_tabs() {
                    this.viewer
                        .update(cx, |viewer, cx| viewer.open_find(window, cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|_, _: &crate::ZoomFileIn, window, cx| {
                window.dispatch_action(Box::new(crate::ZoomIn), cx);
            }))
            .on_action(cx.listener(|_, _: &crate::ZoomFileOut, window, cx| {
                window.dispatch_action(Box::new(crate::ZoomOut), cx);
            }))
            .relative()
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .when(viewing, |column| column.bg(theme::panel()))
                    .map(|element| {
                        #[cfg(test)]
                        let element =
                            crate::theme_snapshot::record_fill("FILES_TREE_COLUMN", element);
                        element
                    })
                    .child(header)
                    .children(
                        self.error
                            .clone()
                            .or(self.status_error.clone())
                            .map(|error| {
                                div()
                                    .when(cfg!(test), |element| {
                                        element.debug_selector(|| "FILES_ERROR".into())
                                    })
                                    .px_4()
                                    .py_2()
                                    .text_size(theme::text_meta())
                                    .text_color(theme::danger())
                                    .child(error)
                            }),
                    )
                    .child(body),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        // The finder is placed from these, a frame behind.
                        if finder_open && view_bounds.get() != bounds {
                            window.request_animation_frame();
                        }
                        view_bounds.set(bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(picker)
            .children(finder)
            .children(self.menu.clone())
    }
}
