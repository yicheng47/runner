//! Pure Files pane placement decisions and off-thread checkout identity keys
//! (#1852 Phase 2A).
//!
//! Every decision function in this module operates strictly on plain layouts,
//! pre-resolved checkout keys, and measured bounds — zero GPUI runtime/window
//! ownership and zero synchronous filesystem syscalls.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{Pixels, Size};
use runner_core::app_paths::{
    checkout_alias_lookup_key, checkout_path_lookup_key, normalize_checkout_path,
};
use runner_core::pane_layout::{
    DropSide, FilesPaneNavigator, FilesPaneState, PaneApp, PaneLayout, PaneLeaf, PaneNode,
    SplitOrientation,
};

use super::{
    split_decision, start_surface_visible, SplitDecision, MIN_SPLIT_PANE_HEIGHT,
    MIN_SPLIT_PANE_WIDTH,
};

/// Canonicalized checkout identity key matching `same_normalized_checkout_path`
/// semantics with zero filesystem syscalls on comparison or hashing.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct ResolvedCheckoutKey(PathBuf);

impl ResolvedCheckoutKey {
    /// Resolves `path` through `normalize_checkout_path` (filesystem
    /// canonicalization for non-WSL local paths; pure lexical normalization for
    /// WSL UNC paths) and returns both the normalized display/storage path and
    /// its lookup key.
    ///
    /// Must only be called off the GPUI foreground thread (or in tests).
    pub(super) fn resolve_path(path: &Path) -> (PathBuf, Self) {
        let normalized = normalize_checkout_path(path);
        let key = Self::from_normalized(&normalized);
        (normalized, key)
    }

    /// Builds a key from a path that has already been normalized off-thread.
    /// Performs zero filesystem syscalls.
    pub(super) fn from_normalized(normalized: &Path) -> Self {
        Self(checkout_path_lookup_key(normalized))
    }

    /// Pure lexical lookup key used when a path has no `..` components and
    /// needs lexical matching against a canonical key. Performs zero FS syscalls.
    pub(super) fn from_lexical(path: &Path) -> Self {
        Self(checkout_path_lookup_key(path))
    }

    /// Provisional lookup key preserving `..` components so uncanonicalized
    /// symlink-parent paths (`nested/link/../target`) never conflate with
    /// `nested/target` prior to off-thread canonicalization. Zero FS syscalls.
    pub(super) fn from_alias(path: &Path) -> Self {
        Self(checkout_alias_lookup_key(path))
    }

    #[cfg(test)]
    pub(super) fn as_path(&self) -> &Path {
        &self.0
    }
}

/// Key for cached hidden peer Files bundles inside a tab.
///
/// Resolved keys are immutable once canonicalized so unlinking or retargeting a
/// legacy symlink alias never silently rekeys or displaces another checkout's
/// hidden viewer. Provisional keys preserve `..` components via
/// `checkout_alias_lookup_key` until resolved off-thread.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) enum HiddenCheckoutKey {
    Resolved(ResolvedCheckoutKey),
    Provisional(PathBuf),
}

/// Ordered candidate source path captured on foreground without probing the
/// filesystem; `LiveDir` entries are verified off-thread before fallback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SourcePathEntry {
    /// Reported OSC 7 live cwd; used only when it currently exists as a directory.
    LiveDir(PathBuf),
    /// Explicit, launch, or project path; always selected when reached.
    Direct(PathBuf),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SourcePathSpec {
    pub(crate) entries: Vec<SourcePathEntry>,
}

impl SourcePathSpec {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn push_live_dir(&mut self, path: PathBuf) {
        self.entries.push(SourcePathEntry::LiveDir(path));
    }

    pub(crate) fn push_direct(&mut self, path: PathBuf) {
        self.entries.push(SourcePathEntry::Direct(path));
    }

    pub(crate) fn with_fallback_direct(mut self, path: PathBuf) -> Self {
        if !self
            .entries
            .iter()
            .any(|entry| matches!(entry, SourcePathEntry::Direct(_)))
        {
            self.entries.push(SourcePathEntry::Direct(path));
        }
        self
    }
}

/// Existing tab/hidden/fallback paths collected before spawning background
/// resolution so foreground completion never performs a second filesystem lookup.
#[derive(Clone, Debug, Default)]
pub(crate) struct PathResolutionBatch {
    pub(super) open_panes: Vec<(String, String, PathBuf)>,
    /// Only provisional (`HiddenCheckoutKey::Provisional`) hidden entries are
    /// resolved; already-resolved hidden keys stay immutable.
    pub(super) hidden_entries: Vec<(String, PathBuf, PathBuf)>,
    pub(super) fallback_tabs: Vec<(String, PathBuf)>,
}

impl PathResolutionBatch {
    /// Resolves every collected path off the GPUI foreground thread, reusing
    /// alias-safe normalized results within the batch.
    pub(crate) fn resolve(self) -> ResolvedPathBatch {
        let mut cache: HashMap<PathBuf, (PathBuf, ResolvedCheckoutKey)> = HashMap::new();
        let mut resolve_cached = |path: &Path| -> (PathBuf, ResolvedCheckoutKey) {
            let alias_key = checkout_alias_lookup_key(path);
            if let Some(existing) = cache.get(&alias_key) {
                return existing.clone();
            }
            let resolved = ResolvedCheckoutKey::resolve_path(path);
            cache.insert(alias_key, resolved.clone());
            resolved
        };

        let open_panes = self
            .open_panes
            .into_iter()
            .map(|(tab_id, pane_id, raw)| {
                let (normalized, key) = resolve_cached(&raw);
                (tab_id, pane_id, raw, normalized, key)
            })
            .collect();
        let hidden_entries = self
            .hidden_entries
            .into_iter()
            .map(|(tab_id, provisional_alias_key, raw)| {
                let (normalized, key) = resolve_cached(&raw);
                (tab_id, provisional_alias_key, raw, normalized, key)
            })
            .collect();
        let fallback_tabs = self
            .fallback_tabs
            .into_iter()
            .map(|(tab_id, raw)| {
                let (normalized, key) = resolve_cached(&raw);
                (tab_id, raw, normalized, key)
            })
            .collect();

        ResolvedPathBatch {
            open_panes,
            hidden_entries,
            fallback_tabs,
        }
    }
}

/// Canonicalized comparison keys returned from background path resolution.
#[derive(Clone, Debug, Default)]
pub(crate) struct ResolvedPathBatch {
    pub(super) open_panes: Vec<(String, String, PathBuf, PathBuf, ResolvedCheckoutKey)>,
    pub(super) hidden_entries: Vec<(String, PathBuf, PathBuf, PathBuf, ResolvedCheckoutKey)>,
    pub(super) fallback_tabs: Vec<(String, PathBuf, PathBuf, ResolvedCheckoutKey)>,
}

impl ResolvedPathBatch {
    pub(super) fn pane_key(
        &self,
        tab_id: &str,
        pane_id: &str,
        raw_root: &Path,
    ) -> Option<&ResolvedCheckoutKey> {
        let wanted = checkout_alias_lookup_key(raw_root);
        self.open_panes.iter().find_map(|(tid, pid, raw, _, key)| {
            (tid == tab_id && pid == pane_id && checkout_alias_lookup_key(raw) == wanted)
                .then_some(key)
        })
    }

    pub(super) fn fallback_key(
        &self,
        tab_id: &str,
        raw_root: &Path,
    ) -> Option<&ResolvedCheckoutKey> {
        let wanted = checkout_alias_lookup_key(raw_root);
        self.fallback_tabs.iter().find_map(|(tid, raw, _, key)| {
            (tid == tab_id && checkout_alias_lookup_key(raw) == wanted).then_some(key)
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HiddenSiblingAnchor {
    pub(crate) sibling_pane_id: String,
    pub(crate) side: DropSide,
    pub(crate) sizes: [f32; 2],
}

pub(crate) fn find_sibling_anchor(
    root: &PaneNode,
    target_pane_id: &str,
) -> Option<HiddenSiblingAnchor> {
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

pub(crate) fn anchor_fits(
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

pub(crate) fn effective_navigator_for_settings(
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

/// Pure intent kind stripped of file-link payload for placement decisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlacementIntent {
    ShowFiles,
    ShowChanges { force_uncommitted: bool },
    SearchFiles,
    Toggle,
    OpenLink,
}

/// Input to the synchronous fast path when an action targets a pane in a local tab.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DirectFilesPaneInput {
    pub(crate) intent: PlacementIntent,
    pub(crate) from_click: bool,
    pub(crate) tab_is_passive: bool,
    pub(crate) tab_is_app_only: bool,
    pub(crate) source_files_navigator: Option<FilesPaneNavigator>,
    pub(crate) files_enabled: bool,
    pub(crate) changes_enabled: bool,
    pub(crate) known_git: Option<bool>,
    pub(crate) focused_navigator: Option<FilesPaneNavigator>,
}

/// Synchronous action decided directly on an already-open Files pane, or
/// delegation to the async path-resolution and placement pipeline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DirectFilesPaneDecision {
    Noop,
    ProceedAsync,
    HidePane {
        return_focus_to_session: bool,
    },
    ReturnFocusToSessionOrPane {
        navigator: FilesPaneNavigator,
    },
    SwitchNavigator {
        navigator: FilesPaneNavigator,
        force_uncommitted: bool,
        open_finder: bool,
    },
}

pub(crate) fn decide_direct_files_pane_action(
    input: DirectFilesPaneInput,
) -> DirectFilesPaneDecision {
    match input.intent {
        PlacementIntent::ShowFiles | PlacementIntent::SearchFiles | PlacementIntent::OpenLink => {
            if !input.files_enabled {
                return DirectFilesPaneDecision::Noop;
            }
        }
        PlacementIntent::ShowChanges { .. } => {
            if !input.changes_enabled {
                return DirectFilesPaneDecision::Noop;
            }
        }
        PlacementIntent::Toggle => {
            if !input.files_enabled && !input.changes_enabled {
                return DirectFilesPaneDecision::Noop;
            }
        }
    }

    if input.tab_is_passive {
        return DirectFilesPaneDecision::ProceedAsync;
    }
    if matches!(input.intent, PlacementIntent::Toggle) && input.tab_is_app_only {
        return DirectFilesPaneDecision::Noop;
    }
    let Some(current_nav) = input.source_files_navigator else {
        return DirectFilesPaneDecision::ProceedAsync;
    };
    let effective_nav = effective_navigator_for_settings(
        current_nav,
        input.files_enabled,
        input.changes_enabled,
        input.known_git,
    );
    match input.intent {
        PlacementIntent::Toggle => {
            if effective_nav.is_none() {
                DirectFilesPaneDecision::Noop
            } else {
                DirectFilesPaneDecision::HidePane {
                    return_focus_to_session: true,
                }
            }
        }
        PlacementIntent::ShowFiles => {
            if !input.from_click
                && effective_nav == Some(FilesPaneNavigator::Files)
                && input.focused_navigator == Some(FilesPaneNavigator::Files)
            {
                DirectFilesPaneDecision::ReturnFocusToSessionOrPane {
                    navigator: FilesPaneNavigator::Files,
                }
            } else {
                DirectFilesPaneDecision::SwitchNavigator {
                    navigator: FilesPaneNavigator::Files,
                    force_uncommitted: false,
                    open_finder: false,
                }
            }
        }
        PlacementIntent::ShowChanges { force_uncommitted } => {
            if input.known_git == Some(false) {
                return DirectFilesPaneDecision::Noop;
            }
            if !input.from_click
                && !force_uncommitted
                && effective_nav == Some(FilesPaneNavigator::Changes)
                && input.focused_navigator == Some(FilesPaneNavigator::Changes)
            {
                DirectFilesPaneDecision::ReturnFocusToSessionOrPane {
                    navigator: FilesPaneNavigator::Changes,
                }
            } else {
                DirectFilesPaneDecision::SwitchNavigator {
                    navigator: FilesPaneNavigator::Changes,
                    force_uncommitted,
                    open_finder: false,
                }
            }
        }
        PlacementIntent::SearchFiles => DirectFilesPaneDecision::SwitchNavigator {
            navigator: FilesPaneNavigator::Files,
            force_uncommitted: false,
            open_finder: true,
        },
        PlacementIntent::OpenLink => DirectFilesPaneDecision::ProceedAsync,
    }
}

/// Pure metadata projected from a hidden bundle in `PeerFilesManager`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HiddenRestoreInfo {
    pub(crate) tree_filter: Option<String>,
    pub(crate) navigator: FilesPaneNavigator,
    pub(crate) anchor: Option<HiddenSiblingAnchor>,
}

/// Pure destination facts produced off-thread before placement runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlacementDestination {
    pub(super) root: PathBuf,
    pub(super) key: ResolvedCheckoutKey,
    pub(super) tree_filter: Option<String>,
    pub(super) is_git: bool,
}

/// Candidate standalone fallback tab previously opened for `(source_tab, checkout)`.
#[derive(Clone, Debug)]
pub(super) struct FallbackTabCandidate<'a> {
    pub(super) tab: &'a PaneLayout,
    pub(super) sole_files_key: Option<ResolvedCheckoutKey>,
}

pub(super) enum PlacementOrigin<'a> {
    NewTabLauncher {
        empty_tab: Option<&'a PaneLayout>,
        project_id: Option<String>,
        parent_node_id: Option<String>,
    },
    SplitLauncher {
        tab: &'a PaneLayout,
        pane_id: &'a str,
        passive: bool,
        maximized_pane_id: Option<&'a str>,
        open_files_keys: &'a HashMap<String, ResolvedCheckoutKey>,
        hidden: Option<HiddenRestoreInfo>,
        fallback_tab: Option<FallbackTabCandidate<'a>>,
    },
    TabPane {
        tab: &'a PaneLayout,
        source_pane_id: &'a str,
        passive: bool,
        maximized_pane_id: Option<&'a str>,
        open_files_keys: &'a HashMap<String, ResolvedCheckoutKey>,
        hidden: Option<HiddenRestoreInfo>,
        anchor_sibling_bounds: Option<Size<Pixels>>,
        source_pane_bounds: Option<Size<Pixels>>,
        zoom: f32,
        fallback_tab: Option<FallbackTabCandidate<'a>>,
    },
}

pub(super) struct FilesPlacementInput<'a> {
    pub(super) origin: PlacementOrigin<'a>,
    pub(super) intent: PlacementIntent,
    pub(super) dest: PlacementDestination,
    pub(super) files_enabled: bool,
    pub(super) changes_enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FilesPlacementDecision {
    Noop,
    FillEmptyNewTab {
        tab_id: String,
        pane_id: String,
        project_id: Option<String>,
        draft: PaneLayout,
        navigator: FilesPaneNavigator,
    },
    CreateStandaloneTab {
        draft: PaneLayout,
        navigator: FilesPaneNavigator,
    },
    HideExistingPane {
        tab_id: String,
        pane_id: String,
        return_focus_to_session: bool,
    },
    ReuseExistingPane {
        tab_id: String,
        pane_id: String,
        navigator: FilesPaneNavigator,
        draft_to_save: Option<PaneLayout>,
        clear_maximized: bool,
        record_active_session_id: Option<String>,
    },
    FillEmptySplitLeaf {
        tab_id: String,
        pane_id: String,
        state: FilesPaneState,
        draft: PaneLayout,
        restore_hidden: bool,
    },
    SplitTabPane {
        tab_id: String,
        new_pane_id: String,
        split_target_id: String,
        state: FilesPaneState,
        draft: PaneLayout,
        restore_hidden: bool,
        used_hidden_anchor: bool,
        invoking_session_id: Option<String>,
        clear_maximized: bool,
        restore_maximized_target_bounds: bool,
    },
    ReuseFallbackTab {
        source_tab_id: String,
        tab_id: String,
        pane_id: String,
        navigator: FilesPaneNavigator,
        draft_to_save: Option<PaneLayout>,
    },
    CreateFallbackTab {
        source_tab_id: String,
        state: FilesPaneState,
        draft: PaneLayout,
        restore_hidden: bool,
    },
}

fn find_open_files_pane_by_key<'a>(
    layout: &'a PaneLayout,
    open_files_keys: &HashMap<String, ResolvedCheckoutKey>,
    dest_key: &ResolvedCheckoutKey,
) -> Option<&'a PaneLeaf> {
    layout
        .root
        .leaves()
        .into_iter()
        .find(|leaf| leaf.files_app().is_some() && open_files_keys.get(&leaf.id) == Some(dest_key))
}

fn decide_fallback_tab(
    source_tab_id: &str,
    parent_id: Option<String>,
    state: FilesPaneState,
    dest_key: &ResolvedCheckoutKey,
    fallback_tab: Option<FallbackTabCandidate<'_>>,
    restore_hidden: bool,
) -> FilesPlacementDecision {
    if let Some(candidate) = fallback_tab {
        let leaves = candidate.tab.root.leaves();
        if leaves.len() == 1
            && let Some(existing_state) = leaves[0].files_app()
            && candidate.sole_files_key.as_ref() == Some(dest_key)
        {
            let pane_id = leaves[0].id.clone();
            let draft_to_save = if existing_state.navigator != state.navigator {
                let mut draft = candidate.tab.clone();
                let mut updated = existing_state.clone();
                updated.navigator = state.navigator;
                let _ = draft.update_app(&pane_id, PaneApp::Files(updated));
                Some(draft)
            } else {
                None
            };
            return FilesPlacementDecision::ReuseFallbackTab {
                source_tab_id: source_tab_id.to_owned(),
                tab_id: candidate.tab.id.clone(),
                pane_id,
                navigator: state.navigator,
                draft_to_save,
            };
        }
    }
    let mut draft = PaneLayout::single_app(PaneApp::Files(state.clone()));
    draft.parent_id = parent_id;
    FilesPlacementDecision::CreateFallbackTab {
        source_tab_id: source_tab_id.to_owned(),
        state,
        draft,
        restore_hidden,
    }
}

/// Pure placement decision for opening, reusing, restoring, filling an empty
/// leaf, splitting, or creating/reusing a standalone fallback tab.
pub(super) fn decide_files_placement(input: FilesPlacementInput<'_>) -> FilesPlacementDecision {
    let wanted_nav = match input.intent {
        PlacementIntent::ShowFiles | PlacementIntent::SearchFiles | PlacementIntent::OpenLink => {
            if !input.files_enabled {
                return FilesPlacementDecision::Noop;
            }
            Some(FilesPaneNavigator::Files)
        }
        PlacementIntent::ShowChanges { .. } => {
            if !input.changes_enabled || !input.dest.is_git {
                return FilesPlacementDecision::Noop;
            }
            Some(FilesPaneNavigator::Changes)
        }
        PlacementIntent::Toggle => {
            if input.files_enabled {
                None
            } else if input.changes_enabled && input.dest.is_git {
                Some(FilesPaneNavigator::Changes)
            } else {
                return FilesPlacementDecision::Noop;
            }
        }
    };

    match input.origin {
        PlacementOrigin::NewTabLauncher {
            empty_tab,
            project_id,
            parent_node_id,
        } => {
            let navigator = wanted_nav.unwrap_or(FilesPaneNavigator::Files);
            let state = FilesPaneState {
                root: input.dest.root,
                tree_filter: input.dest.tree_filter,
                navigator,
            };
            if let Some(tab) = empty_tab {
                if !start_surface_visible(Some(tab)) {
                    return FilesPlacementDecision::Noop;
                }
                let mut draft = tab.clone();
                let pane_id = draft.focused_pane_id.clone();
                if draft.assign_app(&pane_id, PaneApp::Files(state)).is_err() {
                    return FilesPlacementDecision::Noop;
                }
                return FilesPlacementDecision::FillEmptyNewTab {
                    tab_id: tab.id.clone(),
                    pane_id,
                    project_id,
                    draft,
                    navigator,
                };
            }
            let mut draft = PaneLayout::single_app(PaneApp::Files(state));
            draft.parent_id = parent_node_id;
            FilesPlacementDecision::CreateStandaloneTab { draft, navigator }
        }
        PlacementOrigin::SplitLauncher {
            tab,
            pane_id,
            passive,
            maximized_pane_id,
            open_files_keys,
            hidden,
            fallback_tab,
        } => {
            if passive {
                let navigator = wanted_nav.unwrap_or(FilesPaneNavigator::Files);
                let state = FilesPaneState {
                    root: input.dest.root,
                    tree_filter: input.dest.tree_filter,
                    navigator,
                };
                return decide_fallback_tab(
                    &tab.id,
                    tab.parent_id.clone(),
                    state,
                    &input.dest.key,
                    fallback_tab,
                    false,
                );
            }
            if !tab.leaf(pane_id).is_some_and(PaneLeaf::is_empty) {
                return FilesPlacementDecision::Noop;
            }
            if let Some(existing) =
                find_open_files_pane_by_key(tab, open_files_keys, &input.dest.key)
            {
                let match_id = existing.id.clone();
                if matches!(input.intent, PlacementIntent::Toggle) {
                    return FilesPlacementDecision::HideExistingPane {
                        tab_id: tab.id.clone(),
                        pane_id: match_id,
                        return_focus_to_session: false,
                    };
                }
                let mut draft = tab.clone();
                if !draft.close_pane(pane_id) {
                    return FilesPlacementDecision::Noop;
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
                draft.focus_pane(&match_id);
                return FilesPlacementDecision::ReuseExistingPane {
                    tab_id: tab.id.clone(),
                    pane_id: match_id.clone(),
                    navigator: next_nav,
                    draft_to_save: Some(draft),
                    clear_maximized: maximized_pane_id.is_some_and(|max| max != match_id.as_str()),
                    record_active_session_id: tab.focused_session_id().map(str::to_owned),
                };
            }
            let navigator = wanted_nav
                .or_else(|| {
                    hidden.as_ref().and_then(|h| {
                        effective_navigator_for_settings(
                            h.navigator,
                            input.files_enabled,
                            input.changes_enabled,
                            Some(input.dest.is_git),
                        )
                    })
                })
                .unwrap_or(FilesPaneNavigator::Files);
            let tree_filter = hidden
                .as_ref()
                .and_then(|h| h.tree_filter.clone())
                .or(input.dest.tree_filter);
            let state = FilesPaneState {
                root: input.dest.root,
                tree_filter,
                navigator,
            };
            let mut draft = tab.clone();
            if draft
                .assign_app(pane_id, PaneApp::Files(state.clone()))
                .is_err()
            {
                return FilesPlacementDecision::Noop;
            }
            FilesPlacementDecision::FillEmptySplitLeaf {
                tab_id: tab.id.clone(),
                pane_id: pane_id.to_owned(),
                state,
                draft,
                restore_hidden: hidden.is_some(),
            }
        }
        PlacementOrigin::TabPane {
            tab,
            source_pane_id,
            passive,
            maximized_pane_id,
            open_files_keys,
            hidden,
            anchor_sibling_bounds,
            source_pane_bounds,
            zoom,
            fallback_tab,
        } => {
            if passive {
                let navigator = wanted_nav.unwrap_or(FilesPaneNavigator::Files);
                let state = FilesPaneState {
                    root: input.dest.root,
                    tree_filter: input.dest.tree_filter,
                    navigator,
                };
                return decide_fallback_tab(
                    &tab.id,
                    tab.parent_id.clone(),
                    state,
                    &input.dest.key,
                    fallback_tab,
                    false,
                );
            }
            let Some(source_leaf) = tab.leaf(source_pane_id) else {
                return FilesPlacementDecision::Noop;
            };
            if let Some(existing) =
                find_open_files_pane_by_key(tab, open_files_keys, &input.dest.key)
            {
                let match_id = existing.id.clone();
                if matches!(input.intent, PlacementIntent::Toggle) {
                    return FilesPlacementDecision::HideExistingPane {
                        tab_id: tab.id.clone(),
                        pane_id: match_id.clone(),
                        return_focus_to_session: tab.focused_pane_id == match_id,
                    };
                }
                let existing_state = existing.files_app().cloned();
                let next_nav = wanted_nav.unwrap_or_else(|| {
                    existing_state
                        .as_ref()
                        .map_or(FilesPaneNavigator::Files, |s| s.navigator)
                });
                let draft_to_save = if let Some(mut state) = existing_state
                    && state.navigator != next_nav
                {
                    let mut draft = tab.clone();
                    state.navigator = next_nav;
                    let _ = draft.update_app(&match_id, PaneApp::Files(state));
                    draft.focus_pane(&match_id);
                    Some(draft)
                } else {
                    None
                };
                return FilesPlacementDecision::ReuseExistingPane {
                    tab_id: tab.id.clone(),
                    pane_id: match_id.clone(),
                    navigator: next_nav,
                    draft_to_save,
                    clear_maximized: maximized_pane_id.is_some_and(|max| max != match_id.as_str()),
                    record_active_session_id: tab.focused_session_id().map(str::to_owned),
                };
            }

            let navigator = wanted_nav
                .or_else(|| {
                    hidden.as_ref().and_then(|h| {
                        effective_navigator_for_settings(
                            h.navigator,
                            input.files_enabled,
                            input.changes_enabled,
                            Some(input.dest.is_git),
                        )
                    })
                })
                .unwrap_or(FilesPaneNavigator::Files);
            let tree_filter = hidden
                .as_ref()
                .and_then(|h| h.tree_filter.clone())
                .or(input.dest.tree_filter);
            let state = FilesPaneState {
                root: input.dest.root,
                tree_filter,
                navigator,
            };

            let anchor_target = hidden
                .as_ref()
                .and_then(|h| h.anchor.as_ref())
                .filter(|anchor| tab.leaf(&anchor.sibling_pane_id).is_some())
                .filter(|anchor| anchor_fits(anchor_sibling_bounds, anchor, zoom))
                .cloned();

            let (split_target_id, split_side, split_sizes, used_hidden_anchor) =
                if let Some(anchor) = anchor_target {
                    (anchor.sibling_pane_id, anchor.side, anchor.sizes, true)
                } else {
                    if !matches!(
                        split_decision(source_pane_bounds, SplitOrientation::Row, zoom),
                        SplitDecision::Allowed
                    ) {
                        return decide_fallback_tab(
                            &tab.id,
                            tab.parent_id.clone(),
                            state,
                            &input.dest.key,
                            fallback_tab,
                            hidden.is_some(),
                        );
                    }
                    (
                        source_pane_id.to_owned(),
                        DropSide::Right,
                        [50., 50.],
                        false,
                    )
                };

            let mut draft = tab.clone();
            let Ok(new_pane_id) = draft.split_with_app(
                &split_target_id,
                split_side,
                split_sizes,
                PaneApp::Files(state.clone()),
            ) else {
                return FilesPlacementDecision::Noop;
            };
            FilesPlacementDecision::SplitTabPane {
                tab_id: tab.id.clone(),
                new_pane_id,
                split_target_id: split_target_id.clone(),
                state,
                draft,
                restore_hidden: hidden.is_some(),
                used_hidden_anchor,
                invoking_session_id: source_leaf.session_id.clone(),
                clear_maximized: maximized_pane_id.is_some(),
                restore_maximized_target_bounds: maximized_pane_id
                    == Some(split_target_id.as_str()),
            }
        }
    }
}

pub(super) struct PeerRootSelectionInput<'a> {
    pub(super) tab: &'a PaneLayout,
    pub(super) pane_id: &'a str,
    pub(super) passive: bool,
    pub(super) maximized_pane_id: Option<&'a str>,
    pub(super) open_files_keys: &'a HashMap<String, ResolvedCheckoutKey>,
    pub(super) dest: PlacementDestination,
    pub(super) fallback_tab: Option<FallbackTabCandidate<'a>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum PeerRootSelectionDecision {
    Noop,
    Fallback {
        decision: FilesPlacementDecision,
        navigator: FilesPaneNavigator,
    },
    FocusExistingPeer {
        tab_id: String,
        pane_id: String,
        navigator: FilesPaneNavigator,
        clear_maximized: bool,
    },
    UpdatePaneRoot {
        tab_id: String,
        pane_id: String,
        state: FilesPaneState,
        draft: PaneLayout,
    },
}

/// Pure decision for changing a peer Files pane's checkout through the root
/// picker or explicit WSL wake.
pub(super) fn decide_peer_root_selection(
    input: PeerRootSelectionInput<'_>,
) -> PeerRootSelectionDecision {
    let Some(mut state) = input
        .tab
        .leaf(input.pane_id)
        .and_then(PaneLeaf::files_app)
        .cloned()
    else {
        return PeerRootSelectionDecision::Noop;
    };
    if input.passive {
        let navigator = if input.dest.is_git {
            state.navigator
        } else {
            FilesPaneNavigator::Files
        };
        let fallback_state = FilesPaneState {
            root: input.dest.root,
            tree_filter: input.dest.tree_filter,
            navigator,
        };
        let decision = decide_fallback_tab(
            &input.tab.id,
            input.tab.parent_id.clone(),
            fallback_state,
            &input.dest.key,
            input.fallback_tab,
            false,
        );
        return PeerRootSelectionDecision::Fallback {
            decision,
            navigator,
        };
    }
    if let Some(other) = input.tab.root.leaves().into_iter().find(|leaf| {
        leaf.id != input.pane_id
            && leaf.files_app().is_some()
            && input.open_files_keys.get(&leaf.id) == Some(&input.dest.key)
    }) {
        let other_nav = other
            .files_app()
            .map_or(FilesPaneNavigator::Files, |s| s.navigator);
        return PeerRootSelectionDecision::FocusExistingPeer {
            tab_id: input.tab.id.clone(),
            pane_id: other.id.clone(),
            navigator: other_nav,
            clear_maximized: input
                .maximized_pane_id
                .is_some_and(|max| max != other.id.as_str()),
        };
    }
    state.root = input.dest.root;
    state.tree_filter = input.dest.tree_filter;
    let mut draft = input.tab.clone();
    if draft
        .update_app(input.pane_id, PaneApp::Files(state.clone()))
        .is_err()
    {
        return PeerRootSelectionDecision::Noop;
    }
    PeerRootSelectionDecision::UpdatePaneRoot {
        tab_id: input.tab.id.clone(),
        pane_id: input.pane_id.to_owned(),
        state,
        draft,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, size};
    use runner_core::app_paths::test_hooks::assert_no_fs_syscalls;
    use runner_core::protocol::node::{NodeRow, NodeType};

    fn key(path: &str) -> ResolvedCheckoutKey {
        ResolvedCheckoutKey::from_normalized(Path::new(path))
    }

    fn files_state(
        root: &str,
        tree_filter: Option<&str>,
        navigator: FilesPaneNavigator,
    ) -> FilesPaneState {
        FilesPaneState {
            root: PathBuf::from(root),
            tree_filter: tree_filter.map(str::to_owned),
            navigator,
        }
    }

    fn dest(root: &str, tree_filter: Option<&str>, is_git: bool) -> PlacementDestination {
        PlacementDestination {
            root: PathBuf::from(root),
            key: key(root),
            tree_filter: tree_filter.map(str::to_owned),
            is_git,
        }
    }

    fn tab_with_id(id: &str, mut layout: PaneLayout) -> PaneLayout {
        layout.id = id.to_owned();
        layout
    }

    fn tab_row(id: &str, layout: &PaneLayout) -> NodeRow {
        NodeRow {
            id: id.to_owned(),
            parent_id: layout.parent_id.clone(),
            position: 0,
            node_type: NodeType::Tab,
            name: layout.name.clone(),
            ref_id: None,
            layout: Some(layout.serialize().unwrap()),
            pinned_position: None,
            last_completed_at: None,
            last_viewed_at: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn direct_files_pane_action_table() {
        struct Case {
            name: &'static str,
            input: DirectFilesPaneInput,
            expected: DirectFilesPaneDecision,
        }

        let base = DirectFilesPaneInput {
            intent: PlacementIntent::ShowFiles,
            from_click: false,
            tab_is_passive: false,
            tab_is_app_only: false,
            source_files_navigator: Some(FilesPaneNavigator::Files),
            files_enabled: true,
            changes_enabled: true,
            known_git: Some(true),
            focused_navigator: None,
        };

        let cases = [
            Case {
                name: "repeat ShowFiles keyboard while Files focused returns focus",
                input: DirectFilesPaneInput {
                    focused_navigator: Some(FilesPaneNavigator::Files),
                    ..base
                },
                expected: DirectFilesPaneDecision::ReturnFocusToSessionOrPane {
                    navigator: FilesPaneNavigator::Files,
                },
            },
            Case {
                name: "repeat ShowFiles click keeps focus in Files",
                input: DirectFilesPaneInput {
                    from_click: true,
                    focused_navigator: Some(FilesPaneNavigator::Files),
                    ..base
                },
                expected: DirectFilesPaneDecision::SwitchNavigator {
                    navigator: FilesPaneNavigator::Files,
                    force_uncommitted: false,
                    open_finder: false,
                },
            },
            Case {
                name: "ShowFiles from Changes switches to Files",
                input: DirectFilesPaneInput {
                    source_files_navigator: Some(FilesPaneNavigator::Changes),
                    focused_navigator: Some(FilesPaneNavigator::Changes),
                    ..base
                },
                expected: DirectFilesPaneDecision::SwitchNavigator {
                    navigator: FilesPaneNavigator::Files,
                    force_uncommitted: false,
                    open_finder: false,
                },
            },
            Case {
                name: "repeat ShowChanges keyboard while Changes focused returns focus",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::ShowChanges {
                        force_uncommitted: false,
                    },
                    source_files_navigator: Some(FilesPaneNavigator::Changes),
                    focused_navigator: Some(FilesPaneNavigator::Changes),
                    ..base
                },
                expected: DirectFilesPaneDecision::ReturnFocusToSessionOrPane {
                    navigator: FilesPaneNavigator::Changes,
                },
            },
            Case {
                name: "ShowChanges force_uncommitted does not bounce focus back",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::ShowChanges {
                        force_uncommitted: true,
                    },
                    source_files_navigator: Some(FilesPaneNavigator::Changes),
                    focused_navigator: Some(FilesPaneNavigator::Changes),
                    ..base
                },
                expected: DirectFilesPaneDecision::SwitchNavigator {
                    navigator: FilesPaneNavigator::Changes,
                    force_uncommitted: true,
                    open_finder: false,
                },
            },
            Case {
                name: "ShowChanges on confirmed non-git folder is noop",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::ShowChanges {
                        force_uncommitted: false,
                    },
                    known_git: Some(false),
                    ..base
                },
                expected: DirectFilesPaneDecision::Noop,
            },
            Case {
                name: "SearchFiles switches to Files and toggles finder",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::SearchFiles,
                    source_files_navigator: Some(FilesPaneNavigator::Changes),
                    ..base
                },
                expected: DirectFilesPaneDecision::SwitchNavigator {
                    navigator: FilesPaneNavigator::Files,
                    force_uncommitted: false,
                    open_finder: true,
                },
            },
            Case {
                name: "Toggle on mixed tab hides Files pane returning focus to session",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::Toggle,
                    ..base
                },
                expected: DirectFilesPaneDecision::HidePane {
                    return_focus_to_session: true,
                },
            },
            Case {
                name: "Toggle on app-only standalone tab is noop",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::Toggle,
                    tab_is_app_only: true,
                    ..base
                },
                expected: DirectFilesPaneDecision::Noop,
            },
            Case {
                name: "Toggle when only Changes enabled on non-git folder is noop",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::Toggle,
                    files_enabled: false,
                    changes_enabled: true,
                    known_git: Some(false),
                    ..base
                },
                expected: DirectFilesPaneDecision::Noop,
            },
            Case {
                name: "ShowFiles disabled is noop",
                input: DirectFilesPaneInput {
                    files_enabled: false,
                    ..base
                },
                expected: DirectFilesPaneDecision::Noop,
            },
            Case {
                name: "ShowChanges disabled is noop",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::ShowChanges {
                        force_uncommitted: false,
                    },
                    changes_enabled: false,
                    ..base
                },
                expected: DirectFilesPaneDecision::Noop,
            },
            Case {
                name: "OpenLink on Files pane delegates to async pipeline",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::OpenLink,
                    ..base
                },
                expected: DirectFilesPaneDecision::ProceedAsync,
            },
            Case {
                name: "passive tab Toggle delegates to async fallback instead of hiding",
                input: DirectFilesPaneInput {
                    intent: PlacementIntent::Toggle,
                    tab_is_passive: true,
                    ..base
                },
                expected: DirectFilesPaneDecision::ProceedAsync,
            },
            Case {
                name: "passive tab ShowFiles delegates to async fallback",
                input: DirectFilesPaneInput {
                    tab_is_passive: true,
                    ..base
                },
                expected: DirectFilesPaneDecision::ProceedAsync,
            },
            Case {
                name: "session source leaf delegates to async pipeline",
                input: DirectFilesPaneInput {
                    source_files_navigator: None,
                    ..base
                },
                expected: DirectFilesPaneDecision::ProceedAsync,
            },
        ];

        assert_no_fs_syscalls(|| {
            for case in cases {
                assert_eq!(
                    decide_direct_files_pane_action(case.input),
                    case.expected,
                    "case failed: {}",
                    case.name
                );
            }
        });
    }

    #[test]
    fn files_placement_new_tab_and_split_launcher_table() {
        assert_no_fs_syscalls(|| {
            // 1. New Tab empty single-pane tab fills in place preserving project_id & tree_filter.
            let empty_tab = tab_with_id("tab-empty", PaneLayout::single(None, &[]));
            let decision = decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::NewTabLauncher {
                    empty_tab: Some(&empty_tab),
                    project_id: Some("proj-1".into()),
                    parent_node_id: Some("node-proj-1".into()),
                },
                intent: PlacementIntent::ShowFiles,
                dest: dest("/repo/a", Some("crates/app"), true),
                files_enabled: true,
                changes_enabled: true,
            });
            match decision {
                FilesPlacementDecision::FillEmptyNewTab {
                    tab_id,
                    pane_id,
                    project_id,
                    draft,
                    navigator,
                } => {
                    assert_eq!(tab_id, "tab-empty");
                    assert_eq!(pane_id, "p1");
                    assert_eq!(project_id.as_deref(), Some("proj-1"));
                    assert_eq!(navigator, FilesPaneNavigator::Files);
                    assert_eq!(
                        draft.leaf("p1").and_then(PaneLeaf::files_app),
                        Some(&files_state(
                            "/repo/a",
                            Some("crates/app"),
                            FilesPaneNavigator::Files
                        ))
                    );
                }
                other => panic!("expected FillEmptyNewTab, got {other:?}"),
            }

            // 2. New Tab non-empty tab is rejected as Noop.
            let occupied_tab = tab_with_id("tab-occ", PaneLayout::single(Some("s1"), &[]));
            assert_eq!(
                decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::NewTabLauncher {
                        empty_tab: Some(&occupied_tab),
                        project_id: None,
                        parent_node_id: None,
                    },
                    intent: PlacementIntent::ShowFiles,
                    dest: dest("/repo/a", None, true),
                    files_enabled: true,
                    changes_enabled: true,
                }),
                FilesPlacementDecision::Noop
            );

            // 3. New Tab standalone tab with Changes-only Toggle opens Changes under parent_node_id.
            let decision = decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::NewTabLauncher {
                    empty_tab: None,
                    project_id: Some("proj-1".into()),
                    parent_node_id: Some("node-proj-1".into()),
                },
                intent: PlacementIntent::Toggle,
                dest: dest("/repo/a", None, true),
                files_enabled: false,
                changes_enabled: true,
            });
            match decision {
                FilesPlacementDecision::CreateStandaloneTab { draft, navigator } => {
                    assert_eq!(draft.parent_id.as_deref(), Some("node-proj-1"));
                    assert_eq!(navigator, FilesPaneNavigator::Changes);
                    assert!(draft.is_app_only());
                }
                other => panic!("expected CreateStandaloneTab, got {other:?}"),
            }

            // 4. SplitLauncher fills invoking empty leaf restoring hidden filter & navigator on Toggle,
            //    while explicit ShowFiles overrides remembered Changes navigator.
            let mut split_tab = tab_with_id("tab-split", PaneLayout::single(Some("s1"), &[]));
            let empty_id = split_tab.split("p1", SplitOrientation::Column).unwrap();
            let hidden_info = HiddenRestoreInfo {
                tree_filter: Some("saved/sub".into()),
                navigator: FilesPaneNavigator::Changes,
                anchor: None,
            };
            for (intent, expected_nav) in [
                (PlacementIntent::Toggle, FilesPaneNavigator::Changes),
                (PlacementIntent::ShowFiles, FilesPaneNavigator::Files),
            ] {
                let decision = decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::SplitLauncher {
                        tab: &split_tab,
                        pane_id: &empty_id,
                        passive: false,
                        maximized_pane_id: None,
                        open_files_keys: &HashMap::new(),
                        hidden: Some(hidden_info.clone()),
                        fallback_tab: None,
                    },
                    intent,
                    dest: dest("/repo/a", Some("fresh/sub"), true),
                    files_enabled: true,
                    changes_enabled: true,
                });
                match decision {
                    FilesPlacementDecision::FillEmptySplitLeaf {
                        pane_id,
                        state,
                        draft,
                        restore_hidden,
                        ..
                    } => {
                        assert_eq!(pane_id, empty_id);
                        assert!(restore_hidden);
                        assert_eq!(state.navigator, expected_nav);
                        assert_eq!(state.tree_filter.as_deref(), Some("saved/sub"));
                        assert_eq!(draft.root.leaves().len(), 2);
                    }
                    other => panic!("expected FillEmptySplitLeaf for {intent:?}, got {other:?}"),
                }
            }

            // 5. SplitLauncher with existing matching Files pane collapses ONLY invoking empty leaf,
            //    leaving an unrelated empty leaf untouched, and clears maximized sibling.
            let mut reuse_tab = tab_with_id("tab-reuse", PaneLayout::single(Some("s1"), &[]));
            let files_id = reuse_tab
                .split_with_app(
                    "p1",
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(files_state("/repo/a", None, FilesPaneNavigator::Files)),
                )
                .unwrap();
            let invoking_empty = reuse_tab.split("p1", SplitOrientation::Column).unwrap();
            let unrelated_empty = reuse_tab
                .split(&files_id, SplitOrientation::Column)
                .unwrap();
            reuse_tab.focus_pane("p1");
            let open_keys = HashMap::from([(files_id.clone(), key("/repo/a"))]);
            let decision = decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::SplitLauncher {
                    tab: &reuse_tab,
                    pane_id: &invoking_empty,
                    passive: false,
                    maximized_pane_id: Some("p1"),
                    open_files_keys: &open_keys,
                    hidden: None,
                    fallback_tab: None,
                },
                intent: PlacementIntent::ShowChanges {
                    force_uncommitted: false,
                },
                dest: dest("/repo/a", None, true),
                files_enabled: true,
                changes_enabled: true,
            });
            match decision {
                FilesPlacementDecision::ReuseExistingPane {
                    pane_id,
                    navigator,
                    draft_to_save,
                    clear_maximized,
                    record_active_session_id,
                    ..
                } => {
                    assert_eq!(pane_id, files_id);
                    assert_eq!(navigator, FilesPaneNavigator::Changes);
                    assert!(clear_maximized);
                    assert_eq!(record_active_session_id.as_deref(), Some("s1"));
                    let draft = draft_to_save.expect("collapsing invoking empty leaf must save");
                    assert!(draft.leaf(&invoking_empty).is_none());
                    assert!(draft.leaf(&unrelated_empty).is_some_and(PaneLeaf::is_empty));
                    assert_eq!(draft.focused_pane_id, files_id);
                    assert_eq!(
                        draft
                            .leaf(&files_id)
                            .and_then(PaneLeaf::files_app)
                            .map(|s| s.navigator),
                        Some(FilesPaneNavigator::Changes)
                    );
                }
                other => panic!("expected ReuseExistingPane, got {other:?}"),
            }

            // 6. SplitLauncher Toggle with existing match hides it without stealing session focus.
            assert_eq!(
                decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::SplitLauncher {
                        tab: &reuse_tab,
                        pane_id: &invoking_empty,
                        passive: false,
                        maximized_pane_id: None,
                        open_files_keys: &open_keys,
                        hidden: None,
                        fallback_tab: None,
                    },
                    intent: PlacementIntent::Toggle,
                    dest: dest("/repo/a", None, true),
                    files_enabled: true,
                    changes_enabled: true,
                }),
                FilesPlacementDecision::HideExistingPane {
                    tab_id: "tab-reuse".into(),
                    pane_id: files_id.clone(),
                    return_focus_to_session: false,
                }
            );

            // 7. Passive SplitLauncher never mutates shared tab, even with open match.
            let passive_decision = decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::SplitLauncher {
                    tab: &reuse_tab,
                    pane_id: &invoking_empty,
                    passive: true,
                    maximized_pane_id: None,
                    open_files_keys: &open_keys,
                    hidden: None,
                    fallback_tab: None,
                },
                intent: PlacementIntent::ShowFiles,
                dest: dest("/repo/a", None, true),
                files_enabled: true,
                changes_enabled: true,
            });
            assert!(matches!(
                passive_decision,
                FilesPlacementDecision::CreateFallbackTab {
                    restore_hidden: false,
                    ..
                }
            ));
        });
    }

    #[test]
    fn files_placement_tab_pane_reuse_restore_moved_sibling_narrow_and_passive_table() {
        assert_no_fs_syscalls(|| {
            // 1. Existing open Files pane: repeat same navigator -> draft_to_save None;
            //    different navigator -> draft_to_save Some; Toggle -> HideExistingPane.
            let mut mixed = tab_with_id("tab-m", PaneLayout::single(Some("s1"), &[]));
            let files_id = mixed
                .split_with_app(
                    "p1",
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(files_state("/repo/a", None, FilesPaneNavigator::Files)),
                )
                .unwrap();
            mixed.focus_pane("p1");
            let open_keys = HashMap::from([(files_id.clone(), key("/repo/a"))]);

            match decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::TabPane {
                    tab: &mixed,
                    source_pane_id: "p1",
                    passive: false,
                    maximized_pane_id: Some("p1"),
                    open_files_keys: &open_keys,
                    hidden: None,
                    anchor_sibling_bounds: None,
                    source_pane_bounds: Some(size(px(1200.), px(800.))),
                    zoom: 1.0,
                    fallback_tab: None,
                },
                intent: PlacementIntent::ShowFiles,
                dest: dest("/repo/a", None, true),
                files_enabled: true,
                changes_enabled: true,
            }) {
                FilesPlacementDecision::ReuseExistingPane {
                    pane_id,
                    draft_to_save,
                    clear_maximized,
                    record_active_session_id,
                    ..
                } => {
                    assert_eq!(pane_id, files_id);
                    assert!(draft_to_save.is_none());
                    assert!(clear_maximized);
                    assert_eq!(record_active_session_id.as_deref(), Some("s1"));
                }
                other => panic!("expected ReuseExistingPane without save, got {other:?}"),
            }

            match decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::TabPane {
                    tab: &mixed,
                    source_pane_id: "p1",
                    passive: false,
                    maximized_pane_id: None,
                    open_files_keys: &open_keys,
                    hidden: None,
                    anchor_sibling_bounds: None,
                    source_pane_bounds: Some(size(px(1200.), px(800.))),
                    zoom: 1.0,
                    fallback_tab: None,
                },
                intent: PlacementIntent::ShowChanges {
                    force_uncommitted: true,
                },
                dest: dest("/repo/a", None, true),
                files_enabled: true,
                changes_enabled: true,
            }) {
                FilesPlacementDecision::ReuseExistingPane {
                    navigator,
                    draft_to_save,
                    ..
                } => {
                    assert_eq!(navigator, FilesPaneNavigator::Changes);
                    assert!(draft_to_save.is_some());
                }
                other => panic!("expected ReuseExistingPane with save, got {other:?}"),
            }

            assert_eq!(
                decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::TabPane {
                        tab: &mixed,
                        source_pane_id: "p1",
                        passive: false,
                        maximized_pane_id: None,
                        open_files_keys: &open_keys,
                        hidden: None,
                        anchor_sibling_bounds: None,
                        source_pane_bounds: Some(size(px(1200.), px(800.))),
                        zoom: 1.0,
                        fallback_tab: None,
                    },
                    intent: PlacementIntent::Toggle,
                    dest: dest("/repo/a", None, true),
                    files_enabled: true,
                    changes_enabled: true,
                }),
                FilesPlacementDecision::HideExistingPane {
                    tab_id: "tab-m".into(),
                    pane_id: files_id.clone(),
                    return_focus_to_session: false,
                }
            );

            // 2. Hidden restore with remembered anchor across all 4 DropSides & moved sibling.
            for (side, expected_orientation, moved_first) in [
                (DropSide::Left, SplitOrientation::Row, true),
                (DropSide::Right, SplitOrientation::Row, false),
                (DropSide::Up, SplitOrientation::Column, true),
                (DropSide::Down, SplitOrientation::Column, false),
            ] {
                let mut tab = tab_with_id("tab-moved", PaneLayout::single(Some("s1"), &[]));
                let s2 = tab.split("p1", SplitOrientation::Row).unwrap();
                tab.assign_session(&s2, "s2").unwrap();
                // Move remembered sibling p1 to the Left of s2 (sibling moved but survived).
                tab.move_to(&s2, "p1", DropSide::Left).unwrap();
                let anchor = HiddenSiblingAnchor {
                    sibling_pane_id: "p1".into(),
                    side,
                    sizes: [35., 65.],
                };
                let decision = decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::TabPane {
                        tab: &tab,
                        source_pane_id: &s2,
                        passive: false,
                        maximized_pane_id: Some("p1"),
                        open_files_keys: &HashMap::new(),
                        hidden: Some(HiddenRestoreInfo {
                            tree_filter: Some("src".into()),
                            navigator: FilesPaneNavigator::Changes,
                            anchor: Some(anchor),
                        }),
                        anchor_sibling_bounds: Some(size(px(800.), px(600.))),
                        source_pane_bounds: Some(size(px(800.), px(600.))),
                        zoom: 1.0,
                        fallback_tab: None,
                    },
                    intent: PlacementIntent::Toggle,
                    dest: dest("/repo/a", None, true),
                    files_enabled: true,
                    changes_enabled: true,
                });
                match decision {
                    FilesPlacementDecision::SplitTabPane {
                        new_pane_id,
                        split_target_id,
                        state,
                        draft,
                        restore_hidden,
                        used_hidden_anchor,
                        clear_maximized,
                        restore_maximized_target_bounds,
                        ..
                    } => {
                        assert!(restore_hidden);
                        assert!(used_hidden_anchor);
                        assert_eq!(split_target_id, "p1");
                        assert!(clear_maximized);
                        assert!(restore_maximized_target_bounds);
                        assert_eq!(state.navigator, FilesPaneNavigator::Changes);
                        assert_eq!(state.tree_filter.as_deref(), Some("src"));
                        // Confirm restored anchor matches exact side, orientation, and ratio.
                        let restored_anchor = find_sibling_anchor(&draft.root, &new_pane_id)
                            .expect("restored beside single-leaf sibling p1");
                        assert_eq!(restored_anchor.sibling_pane_id, "p1");
                        assert_eq!(restored_anchor.side, side);
                        assert_eq!(restored_anchor.side.orientation(), expected_orientation);
                        assert_eq!(restored_anchor.side.moved_first(), moved_first);
                        assert_eq!(restored_anchor.sizes, [35., 65.]);
                    }
                    other => panic!("expected anchor SplitTabPane for {side:?}, got {other:?}"),
                }
            }

            // 3. Anchor sibling gone OR ratio doesn't fit -> falls back to 50/50 right of source.
            let tab = tab_with_id("tab-fb-split", PaneLayout::single(Some("s1"), &[]));
            for (anchor_sibling_id, anchor_bounds, sizes) in [
                ("closed-sibling", Some(size(px(900.), px(600.))), [50., 50.]),
                // Width 600 >= 480 for 50/50, but 20% = 120 < 240 floor!
                ("p1", Some(size(px(600.), px(600.))), [20., 80.]),
            ] {
                let decision = decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::TabPane {
                        tab: &tab,
                        source_pane_id: "p1",
                        passive: false,
                        maximized_pane_id: None,
                        open_files_keys: &HashMap::new(),
                        hidden: Some(HiddenRestoreInfo {
                            tree_filter: None,
                            navigator: FilesPaneNavigator::Files,
                            anchor: Some(HiddenSiblingAnchor {
                                sibling_pane_id: anchor_sibling_id.into(),
                                side: DropSide::Left,
                                sizes,
                            }),
                        }),
                        anchor_sibling_bounds: anchor_bounds,
                        source_pane_bounds: Some(size(px(600.), px(600.))),
                        zoom: 1.0,
                        fallback_tab: None,
                    },
                    intent: PlacementIntent::ShowFiles,
                    dest: dest("/repo/a", None, true),
                    files_enabled: true,
                    changes_enabled: true,
                });
                match decision {
                    FilesPlacementDecision::SplitTabPane {
                        new_pane_id,
                        split_target_id,
                        draft,
                        restore_hidden,
                        used_hidden_anchor,
                        ..
                    } => {
                        assert!(restore_hidden);
                        assert!(!used_hidden_anchor);
                        assert_eq!(split_target_id, "p1");
                        let actual = find_sibling_anchor(&draft.root, &new_pane_id).unwrap();
                        assert_eq!(actual.side, DropSide::Right);
                        assert_eq!(actual.sizes, [50., 50.]);
                    }
                    other => panic!("expected 50/50 fallback SplitTabPane, got {other:?}"),
                }
            }

            // 4. Narrow fallback (including zoomed split floor): creates fallback moving hidden,
            //    reuses matching single-leaf fallback on repeat intent, and skips split/retargeted fallback.
            let narrow_decision = decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::TabPane {
                    tab: &tab,
                    source_pane_id: "p1",
                    passive: false,
                    maximized_pane_id: None,
                    open_files_keys: &HashMap::new(),
                    hidden: Some(HiddenRestoreInfo {
                        tree_filter: Some("pkg".into()),
                        navigator: FilesPaneNavigator::Changes,
                        anchor: None,
                    }),
                    anchor_sibling_bounds: None,
                    // At zoom 1.25, floor is 2 * 240 * 1.25 = 600 -> 580 is blocked!
                    source_pane_bounds: Some(size(px(580.), px(600.))),
                    zoom: 1.25,
                    fallback_tab: None,
                },
                intent: PlacementIntent::Toggle,
                dest: dest("/repo/a", None, true),
                files_enabled: true,
                changes_enabled: true,
            });
            match narrow_decision {
                FilesPlacementDecision::CreateFallbackTab {
                    source_tab_id,
                    state,
                    draft,
                    restore_hidden,
                } => {
                    assert_eq!(source_tab_id, "tab-fb-split");
                    assert!(restore_hidden);
                    assert_eq!(state.navigator, FilesPaneNavigator::Changes);
                    assert_eq!(state.tree_filter.as_deref(), Some("pkg"));
                    assert!(draft.is_app_only());
                }
                other => panic!("expected CreateFallbackTab, got {other:?}"),
            }

            let existing_fb = tab_with_id(
                "tab-fb-1",
                PaneLayout::single_app(PaneApp::Files(files_state(
                    "/repo/a",
                    None,
                    FilesPaneNavigator::Files,
                ))),
            );
            // Matching single-leaf fallback -> ReuseFallbackTab (same nav => no save; new nav => save).
            for (intent, expect_save, expected_nav) in [
                (PlacementIntent::ShowFiles, false, FilesPaneNavigator::Files),
                (
                    PlacementIntent::ShowChanges {
                        force_uncommitted: false,
                    },
                    true,
                    FilesPaneNavigator::Changes,
                ),
            ] {
                match decide_files_placement(FilesPlacementInput {
                    origin: PlacementOrigin::TabPane {
                        tab: &tab,
                        source_pane_id: "p1",
                        passive: false,
                        maximized_pane_id: None,
                        open_files_keys: &HashMap::new(),
                        hidden: None,
                        anchor_sibling_bounds: None,
                        source_pane_bounds: Some(size(px(400.), px(600.))),
                        zoom: 1.0,
                        fallback_tab: Some(FallbackTabCandidate {
                            tab: &existing_fb,
                            sole_files_key: Some(key("/repo/a")),
                        }),
                    },
                    intent,
                    dest: dest("/repo/a", None, true),
                    files_enabled: true,
                    changes_enabled: true,
                }) {
                    FilesPlacementDecision::ReuseFallbackTab {
                        tab_id,
                        navigator,
                        draft_to_save,
                        ..
                    } => {
                        assert_eq!(tab_id, "tab-fb-1");
                        assert_eq!(navigator, expected_nav);
                        assert_eq!(draft_to_save.is_some(), expect_save);
                    }
                    other => panic!("expected ReuseFallbackTab, got {other:?}"),
                }
            }

            // Fallback tab split into 2 leaves OR retargeted to /repo/b -> must create a fresh fallback tab!
            let mut split_fb = existing_fb.clone();
            split_fb.split("p1", SplitOrientation::Row).unwrap();
            for (cand_tab, cand_key) in [
                (&split_fb, Some(key("/repo/a"))),
                (&existing_fb, Some(key("/repo/b"))),
            ] {
                assert!(matches!(
                    decide_files_placement(FilesPlacementInput {
                        origin: PlacementOrigin::TabPane {
                            tab: &tab,
                            source_pane_id: "p1",
                            passive: false,
                            maximized_pane_id: None,
                            open_files_keys: &HashMap::new(),
                            hidden: None,
                            anchor_sibling_bounds: None,
                            source_pane_bounds: Some(size(px(400.), px(600.))),
                            zoom: 1.0,
                            fallback_tab: Some(FallbackTabCandidate {
                                tab: cand_tab,
                                sole_files_key: cand_key,
                            }),
                        },
                        intent: PlacementIntent::ShowFiles,
                        dest: dest("/repo/a", None, true),
                        files_enabled: true,
                        changes_enabled: true,
                    }),
                    FilesPlacementDecision::CreateFallbackTab { .. }
                ));
            }

            // 5. Passive local tab ALWAYS routes to fallback even when wide & matching open pane exists.
            for intent in [
                PlacementIntent::ShowFiles,
                PlacementIntent::ShowChanges {
                    force_uncommitted: true,
                },
                PlacementIntent::Toggle,
                PlacementIntent::SearchFiles,
                PlacementIntent::OpenLink,
            ] {
                assert!(matches!(
                    decide_files_placement(FilesPlacementInput {
                        origin: PlacementOrigin::TabPane {
                            tab: &mixed,
                            source_pane_id: "p1",
                            passive: true,
                            maximized_pane_id: None,
                            open_files_keys: &open_keys,
                            hidden: None,
                            anchor_sibling_bounds: None,
                            source_pane_bounds: Some(size(px(1600.), px(900.))),
                            zoom: 1.0,
                            fallback_tab: Some(FallbackTabCandidate {
                                tab: &existing_fb,
                                sole_files_key: Some(key("/repo/a")),
                            }),
                        },
                        intent,
                        dest: dest("/repo/a", None, true),
                        files_enabled: true,
                        changes_enabled: true,
                    }),
                    FilesPlacementDecision::ReuseFallbackTab { .. }
                ));
            }
        });
    }

    #[test]
    fn peer_root_selection_table() {
        assert_no_fs_syscalls(|| {
            let mut tab = tab_with_id("tab-root", PaneLayout::single(Some("s1"), &[]));
            let f1 = tab
                .split_with_app(
                    "p1",
                    DropSide::Right,
                    [50., 50.],
                    PaneApp::Files(files_state("/repo/a", None, FilesPaneNavigator::Files)),
                )
                .unwrap();
            let f2 = tab
                .split_with_app(
                    &f1,
                    DropSide::Down,
                    [50., 50.],
                    PaneApp::Files(files_state("/repo/b", None, FilesPaneNavigator::Changes)),
                )
                .unwrap();
            let open_keys =
                HashMap::from([(f1.clone(), key("/repo/a")), (f2.clone(), key("/repo/b"))]);

            // 1. Selecting a checkout already open in f2 focuses f2 and clears maximize on f1.
            assert_eq!(
                decide_peer_root_selection(PeerRootSelectionInput {
                    tab: &tab,
                    pane_id: &f1,
                    passive: false,
                    maximized_pane_id: Some(&f1),
                    open_files_keys: &open_keys,
                    dest: dest("/repo/b", None, true),
                    fallback_tab: None,
                }),
                PeerRootSelectionDecision::FocusExistingPeer {
                    tab_id: "tab-root".into(),
                    pane_id: f2.clone(),
                    navigator: FilesPaneNavigator::Changes,
                    clear_maximized: true,
                }
            );

            // 2. Selecting a fresh checkout updates f1 in place preserving its navigator.
            match decide_peer_root_selection(PeerRootSelectionInput {
                tab: &tab,
                pane_id: &f1,
                passive: false,
                maximized_pane_id: None,
                open_files_keys: &open_keys,
                dest: dest("/repo/c", Some("sub"), true),
                fallback_tab: None,
            }) {
                PeerRootSelectionDecision::UpdatePaneRoot {
                    pane_id,
                    state,
                    draft,
                    ..
                } => {
                    assert_eq!(pane_id, f1);
                    assert_eq!(
                        state,
                        files_state("/repo/c", Some("sub"), FilesPaneNavigator::Files)
                    );
                    assert_eq!(draft.leaf(&f1).and_then(PaneLeaf::files_app), Some(&state));
                }
                other => panic!("expected UpdatePaneRoot, got {other:?}"),
            }

            // 3. Re-selecting f1's own checkout with a subfolder updates f1 (not treated as duplicate).
            assert!(matches!(
                decide_peer_root_selection(PeerRootSelectionInput {
                    tab: &tab,
                    pane_id: &f1,
                    passive: false,
                    maximized_pane_id: None,
                    open_files_keys: &open_keys,
                    dest: dest("/repo/a", Some("pkg"), true),
                    fallback_tab: None,
                }),
                PeerRootSelectionDecision::UpdatePaneRoot { .. }
            ));

            // 4. Passive tab never mutates shared layout; non-git falls back to Files navigator.
            match decide_peer_root_selection(PeerRootSelectionInput {
                tab: &tab,
                pane_id: &f2,
                passive: true,
                maximized_pane_id: None,
                open_files_keys: &open_keys,
                dest: dest("/plain/folder", None, false),
                fallback_tab: None,
            }) {
                PeerRootSelectionDecision::Fallback {
                    decision: FilesPlacementDecision::CreateFallbackTab { state, .. },
                    navigator,
                } => {
                    assert_eq!(navigator, FilesPaneNavigator::Files);
                    assert_eq!(state.navigator, FilesPaneNavigator::Files);
                }
                other => panic!("expected passive Fallback with Files nav, got {other:?}"),
            }
        });
    }

    #[test]
    fn resolved_checkout_key_and_batch_handle_equivalent_paths_symlinks_missing_and_wsl() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real-repo");
        let other = temp.path().join("other-repo");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&other).unwrap();

        let (real_norm, real_key) = ResolvedCheckoutKey::resolve_path(&real);
        let dotted = temp.path().join(".").join("real-repo");
        let (_, dotted_key) = ResolvedCheckoutKey::resolve_path(&dotted);
        assert_eq!(real_key, dotted_key);
        assert_eq!(real_key.as_path(), checkout_path_lookup_key(&real_norm));

        // Missing leaf beneath existing parent unifies equivalent spellings.
        let missing_a = temp.path().join("gone-wt");
        let missing_b = temp.path().join(".").join("gone-wt");
        assert_eq!(
            ResolvedCheckoutKey::resolve_path(&missing_a).1,
            ResolvedCheckoutKey::resolve_path(&missing_b).1
        );

        #[cfg(unix)]
        {
            let link = temp.path().join("alias-repo");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let (link_norm, link_key) = ResolvedCheckoutKey::resolve_path(&link);
            assert_eq!(link_norm, real_norm);
            assert_eq!(link_key, real_key);

            // Symlink-parent traversal (`nested/link_to_deep/../target`) must not collide in batch
            // alias cache with `nested/target`.
            let deep = temp.path().join("deep");
            let deep_sub = deep.join("sub");
            let deep_target = deep.join("target");
            let nested = temp.path().join("nested");
            let nested_target = nested.join("target");
            std::fs::create_dir_all(&deep_sub).unwrap();
            std::fs::create_dir_all(&deep_target).unwrap();
            std::fs::create_dir_all(&nested_target).unwrap();
            let nested_link = nested.join("via-deep");
            std::os::unix::fs::symlink(&deep_sub, &nested_link).unwrap();

            let via_symlink_parent = nested_link.join("..").join("target");
            let mut batch = PathResolutionBatch::default();
            batch
                .open_panes
                .push(("t1".into(), "p1".into(), nested_target.clone()));
            batch
                .open_panes
                .push(("t1".into(), "p2".into(), via_symlink_parent.clone()));
            batch.hidden_entries.push((
                "t1".into(),
                checkout_alias_lookup_key(&link),
                link.clone(),
            ));
            batch.fallback_tabs.push(("fb-1".into(), link.clone()));
            let resolved = batch.resolve();

            assert_no_fs_syscalls(|| {
                assert_ne!(
                    resolved.pane_key("t1", "p1", &nested_target),
                    resolved.pane_key("t1", "p2", &via_symlink_parent)
                );
                assert_ne!(
                    ResolvedCheckoutKey::from_alias(&nested_target),
                    ResolvedCheckoutKey::from_alias(&via_symlink_parent)
                );
                assert_eq!(resolved.fallback_key("fb-1", &link), Some(&real_key));
                assert_eq!(resolved.hidden_entries[0].3, real_norm);
                assert_eq!(resolved.hidden_entries[0].4, real_key);
            });
        }

        // WSL UNC paths fold server & distro case while preserving case-sensitive Linux paths,
        // both for checkout keys and for link-relative preview resolution, with zero FS syscalls.
        assert_no_fs_syscalls(|| {
            use crate::surfaces::panes::files_pane::compute_link_relative_off_thread;

            let a = Path::new(r"\\wsl$\UBUNTU\home\alice\Repo\");
            let b = Path::new(r"\\wsl.localhost\ubuntu\home\alice\Repo");
            let c = Path::new(r"\\wsl.localhost\ubuntu\home\alice\repo");
            let (_, ka) = ResolvedCheckoutKey::resolve_path(a);
            let (_, kb) = ResolvedCheckoutKey::resolve_path(b);
            let (_, kc) = ResolvedCheckoutKey::resolve_path(c);
            assert_eq!(ka, kb);
            assert_ne!(ka, kc);

            // Same distro (via server/distro-case aliases) and matching Linux case -> in-root.
            assert_eq!(
                compute_link_relative_off_thread(
                    b,
                    Path::new(r"\\wsl$\UBUNTU\home\alice\Repo\src\lib.rs"),
                ),
                Some("src/lib.rs".into())
            );
            assert_eq!(
                compute_link_relative_off_thread(
                    Path::new(r"\\?\UNC\WSL.LOCALHOST\Ubuntu\home\alice\Repo"),
                    Path::new("//wsl$/ubuntu/home/alice/Repo/sub/../a.rs"),
                ),
                Some("a.rs".into())
            );
            // Case mismatch in Linux suffix on same distro MUST yield None (outside tab).
            assert_eq!(
                compute_link_relative_off_thread(
                    b,
                    Path::new(r"\\wsl.localhost\ubuntu\home\alice\repo\a.rs"),
                ),
                None
            );
            assert_eq!(
                compute_link_relative_off_thread(
                    a,
                    Path::new(r"\\wsl$\UBUNTU\home\alice\repo\a.rs"),
                ),
                None
            );
            // Escaping root via `..` or crossing distros yields None.
            assert_eq!(
                compute_link_relative_off_thread(
                    b,
                    Path::new(r"\\wsl.localhost\ubuntu\home\alice\Repo\..\other\a.rs"),
                ),
                None
            );
            assert_eq!(
                compute_link_relative_off_thread(
                    b,
                    Path::new(r"\\wsl.localhost\Debian\home\alice\Repo\a.rs"),
                ),
                None
            );
            // Exact root path itself is not a file inside root.
            assert_eq!(compute_link_relative_off_thread(b, a), None);
        });
    }

    #[test]
    fn placement_decisions_round_trip_legacy_and_mixed_layouts_with_aligned_slots() {
        assert_no_fs_syscalls(|| {
            // Decode a legacy `cols-2` preset tab, split p1 with a Files pane via pure placement,
            // then serialize and reload via `PaneLayout::from_node_row` verifying slot alignment.
            let legacy_row = NodeRow {
                id: "tab-legacy".into(),
                parent_id: None,
                position: 0,
                node_type: NodeType::Tab,
                name: None,
                ref_id: None,
                layout: Some(r#"{"preset":"cols-2","slots":["s1","s2"],"sizes":{}}"#.into()),
                pinned_position: None,
                last_completed_at: None,
                last_viewed_at: None,
                created_at: String::new(),
            };
            let legacy = PaneLayout::from_node_row(&legacy_row).unwrap();
            let mut tabs = runner_core::pane_layout::TabSet::from_rows(&[legacy_row]);
            assert!(tabs.activate_session("s2"));
            let decision = decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::TabPane {
                    tab: &legacy,
                    source_pane_id: "p1",
                    passive: false,
                    maximized_pane_id: None,
                    open_files_keys: &HashMap::new(),
                    hidden: None,
                    anchor_sibling_bounds: None,
                    source_pane_bounds: Some(size(px(1200.), px(800.))),
                    zoom: 1.0,
                    fallback_tab: None,
                },
                intent: PlacementIntent::ShowChanges {
                    force_uncommitted: false,
                },
                dest: dest("/repo/legacy", Some("crates/core"), true),
                files_enabled: true,
                changes_enabled: true,
            });
            let FilesPlacementDecision::SplitTabPane {
                new_pane_id,
                state,
                draft,
                ..
            } = decision
            else {
                panic!("expected SplitTabPane on legacy preset");
            };
            let serialized: serde_json::Value =
                serde_json::from_str(&draft.serialize().unwrap()).unwrap();
            assert_eq!(serialized["slots"], serde_json::json!(["s1", null, "s2"]));
            tabs.replace_rows(&[tab_row("tab-legacy", &draft)]);
            assert_eq!(tabs.active().unwrap().focused_session_id(), Some("s2"));
            let reloaded = PaneLayout::from_node_row(&tab_row("tab-legacy", &draft)).unwrap();
            assert_eq!(reloaded.session_ids(), ["s1", "s2"]);
            assert_eq!(
                reloaded.leaf(&new_pane_id).and_then(PaneLeaf::files_app),
                Some(&state)
            );

            // SplitLauncher collapse-and-reuse on that mixed tab keeps slots aligned (`["s1", null, "s2"]`).
            let mut with_empty = reloaded.clone();
            let empty_leaf = with_empty.split("p2", SplitOrientation::Column).unwrap();
            let open_keys = HashMap::from([(new_pane_id.clone(), key("/repo/legacy"))]);
            let FilesPlacementDecision::ReuseExistingPane {
                draft_to_save: Some(collapsed),
                ..
            } = decide_files_placement(FilesPlacementInput {
                origin: PlacementOrigin::SplitLauncher {
                    tab: &with_empty,
                    pane_id: &empty_leaf,
                    passive: false,
                    maximized_pane_id: None,
                    open_files_keys: &open_keys,
                    hidden: None,
                    fallback_tab: None,
                },
                intent: PlacementIntent::ShowFiles,
                dest: dest("/repo/legacy", None, true),
                files_enabled: true,
                changes_enabled: true,
            })
            else {
                panic!("expected ReuseExistingPane with saved draft");
            };
            let collapsed_json: serde_json::Value =
                serde_json::from_str(&collapsed.serialize().unwrap()).unwrap();
            assert_eq!(
                collapsed_json["slots"],
                serde_json::json!(["s1", null, "s2"])
            );
            tabs.replace_rows(&[tab_row("tab-legacy", &collapsed)]);
            assert_eq!(tabs.active().unwrap().focused_session_id(), Some("s2"));
            let reloaded_collapsed =
                PaneLayout::from_node_row(&tab_row("tab-legacy", &collapsed)).unwrap();
            assert_eq!(reloaded_collapsed.session_ids(), ["s1", "s2"]);
            assert_eq!(
                reloaded_collapsed
                    .leaf(&new_pane_id)
                    .and_then(PaneLeaf::files_app)
                    .map(|s| s.navigator),
                Some(FilesPaneNavigator::Files)
            );
        });
    }
}
