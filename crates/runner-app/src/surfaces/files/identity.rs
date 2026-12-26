//! Target-qualified logical root identity and watch event freshness (#1855).
//!
//! Logical roots are identified by `(FilesTarget, BackendRootKey)`. Connection
//! generation lives on [`super::watch::WatchRegistration`] and scopes only the
//! physical registration on a connection, never the logical root identity.
//!
//! Requested subfolder, watched directory, and enclosing Git checkout top are
//! kept distinct in [`ResolvedRootIdentity`]. Non-local backend keys are
//! strictly opaque strings and never pass through local OS normalization or
//! filesystem probes.

use std::path::{Path, PathBuf};

use runner_core::app_paths::{
    checkout_alias_lookup_key, checkout_path_lookup_key, normalize_checkout_path,
    normalize_checkout_path_lexical, same_lexical_checkout_path,
};
use runner_core::protocol::files::{FilesRoot, FilesRootOutcome, FilesRootSource};

/// Host/backend that owns a file root, subscription, or `FilesEvent`.
///
/// Deliberately excludes connection generation: generation scopes only an
/// active registration on a physical connection.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(crate) enum FilesTarget {
    #[default]
    Local,
    /// Non-local backend target (paired remote host in #1839, native WSL in
    /// #1840, or an isolated test target). Keys under non-local targets are
    /// opaque and never probed on the local OS.
    #[cfg_attr(not(test), allow(dead_code))]
    Remote(String),
}

impl FilesTarget {
    pub(crate) fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    #[cfg(test)]
    pub(crate) fn remote(id: impl Into<String>) -> Self {
        Self::Remote(id.into())
    }
}

/// Backend-specific root key. Local keys use lexical/canonical checkout lookup
/// keys; non-local keys are strictly opaque strings.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(crate) enum BackendRootKey {
    Local(PathBuf),
    Opaque(String),
}

/// Logical root identity: `(target, backend root key)`.
///
/// Equal path strings on distinct targets never compare equal or share maps.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(crate) struct LogicalRootKey {
    target: FilesTarget,
    key: BackendRootKey,
}

impl LogicalRootKey {
    /// Builds a local key from an already-normalized path with zero FS syscalls.
    pub(crate) fn local_normalized(normalized_path: &Path) -> Self {
        Self {
            target: FilesTarget::Local,
            key: BackendRootKey::Local(checkout_path_lookup_key(normalized_path)),
        }
    }

    /// Builds a local key lexically (preserving `..` segments) with zero FS syscalls.
    pub(crate) fn local_lexical(path: &Path) -> Self {
        Self {
            target: FilesTarget::Local,
            key: BackendRootKey::Local(checkout_alias_lookup_key(path)),
        }
    }

    /// Builds an opaque non-local key without any local OS path normalization.
    pub(crate) fn opaque(target: FilesTarget, key: impl Into<String>) -> Self {
        debug_assert!(
            !target.is_local(),
            "opaque LogicalRootKey requires a non-local FilesTarget"
        );
        Self {
            target,
            key: BackendRootKey::Opaque(key.into()),
        }
    }

    /// Builds a key for `target` without touching the local filesystem.
    pub(crate) fn for_target_lexical(target: FilesTarget, path: &Path) -> Self {
        if target.is_local() {
            Self::local_lexical(path)
        } else {
            Self::opaque(target, path.to_string_lossy().into_owned())
        }
    }

    /// Resolves a key off the GPUI thread: normalizes local non-WSL paths on
    /// disk (never waking dormant WSL distros) and leaves non-local keys opaque.
    pub(crate) fn for_target_off_thread(
        target: FilesTarget,
        path: &Path,
    ) -> (Self, Option<PathBuf>) {
        if target.is_local() {
            let norm = normalize_checkout_path(path);
            (Self::local_normalized(&norm), Some(norm))
        } else {
            (
                Self::opaque(target, path.to_string_lossy().into_owned()),
                None,
            )
        }
    }

    pub(crate) fn target(&self) -> &FilesTarget {
        &self.target
    }

    pub(crate) fn is_local(&self) -> bool {
        self.target.is_local()
    }

    pub(crate) fn local_path(&self) -> Option<&Path> {
        match &self.key {
            BackendRootKey::Local(path) => Some(path.as_path()),
            BackendRootKey::Opaque(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn opaque_key(&self) -> Option<&str> {
        match &self.key {
            BackendRootKey::Opaque(key) => Some(key.as_str()),
            BackendRootKey::Local(_) => None,
        }
    }
}

/// Target-qualified watched directory passed to [`super::watch::WatchRegistration`].
///
/// Logical demand equality uses `key` (`(target, backend root key)`), while
/// `path` carries the exact backend path registered with `files_watch` so
/// `files_unwatch` always releases the exact daemon entry that was acquired.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WatchTargetRoot {
    pub(crate) key: LogicalRootKey,
    pub(crate) path: PathBuf,
}

impl WatchTargetRoot {
    /// Builds a local watch target, preferring a pre-resolved normalized path
    /// so all local consumers watching the same directory share one daemon watch.
    pub(crate) fn local(raw_path: &Path, normalized: Option<&Path>) -> Self {
        match normalized {
            Some(norm) => Self {
                key: LogicalRootKey::local_normalized(norm),
                path: norm.to_path_buf(),
            },
            None => Self {
                key: LogicalRootKey::local_lexical(raw_path),
                path: raw_path.to_path_buf(),
            },
        }
    }

    pub(crate) fn for_target_lexical(target: FilesTarget, path: &Path) -> Self {
        Self {
            key: LogicalRootKey::for_target_lexical(target, path),
            path: path.to_path_buf(),
        }
    }

    #[cfg(test)]
    pub(crate) fn opaque(target: FilesTarget, key: impl Into<String>) -> Self {
        let raw = key.into();
        Self {
            key: LogicalRootKey::opaque(target, raw.clone()),
            path: PathBuf::from(raw),
        }
    }
}

/// Pre-resolved logical identity for a `FilesRootOutcome`, computed off the
/// GPUI foreground thread (#1855).
///
/// Keeps requested subfolder, watched directory, and Git checkout top distinct.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedRootIdentity {
    pub(crate) target: FilesTarget,
    /// Logical key of the watched directory (`(target, normalized local or opaque)`).
    pub(crate) watch_key: LogicalRootKey,
    /// Lexical key of the raw `FilesRoot.path` / `WslStopped.path`, allowing
    /// zero-FS foreground matching against synthetic/alias events.
    pub(crate) raw_watch_key: LogicalRootKey,
    /// Exact backend path registered with `files_watch` / `files_unwatch`.
    pub(crate) watch_path: PathBuf,
    /// Off-thread normalized local watched directory (`None` for non-local targets).
    pub(crate) watch_normalized: Option<PathBuf>,
    /// Enclosing Git checkout top logical key (distinct from `watch_key` when
    /// watching a saved subfolder inside a Git repository).
    pub(crate) checkout_top_key: Option<LogicalRootKey>,
    /// Off-thread normalized local Git checkout top (`None` for non-local or non-Git).
    pub(crate) checkout_top_normalized: Option<PathBuf>,
    /// Logical key of the subject's own Git checkout top, for zero-FS
    /// other-checkout comparisons.
    pub(crate) own_checkout_top_key: Option<LogicalRootKey>,
    /// Requested subfolder relative to the watched directory (`root.cwd` / peer
    /// `tree_filter`), distinct from both watched directory and Git checkout top.
    pub(crate) requested_subfolder: Option<String>,
    /// When watching a saved subfolder inside an opaque non-local Git checkout,
    /// its relative `/` prefix beneath `checkout_top_key`.
    pub(crate) opaque_watch_prefix: Option<String>,
}

impl ResolvedRootIdentity {
    /// Resolves full root identity off the GPUI thread.
    ///
    /// Local WSL UNC paths normalize lexically without touching disk so a
    /// dormant distribution is never woken; non-local targets keep keys opaque.
    pub(crate) fn from_outcome_off_thread(
        target: FilesTarget,
        outcome: &FilesRootOutcome,
    ) -> Option<Self> {
        match outcome {
            FilesRootOutcome::Root(root) => Some(Self::from_root_off_thread(target, root)),
            FilesRootOutcome::WslStopped { path, .. } => {
                if target.is_local() {
                    let norm = normalize_checkout_path(path);
                    Some(Self {
                        target: FilesTarget::Local,
                        watch_key: LogicalRootKey::local_normalized(&norm),
                        raw_watch_key: LogicalRootKey::local_lexical(path),
                        watch_path: norm.clone(),
                        watch_normalized: Some(norm),
                        checkout_top_key: None,
                        checkout_top_normalized: None,
                        own_checkout_top_key: None,
                        requested_subfolder: None,
                        opaque_watch_prefix: None,
                    })
                } else {
                    let key = LogicalRootKey::opaque(target.clone(), path.to_string_lossy());
                    Some(Self {
                        target,
                        watch_key: key.clone(),
                        raw_watch_key: key,
                        watch_path: path.clone(),
                        watch_normalized: None,
                        checkout_top_key: None,
                        checkout_top_normalized: None,
                        own_checkout_top_key: None,
                        requested_subfolder: None,
                        opaque_watch_prefix: None,
                    })
                }
            }
            FilesRootOutcome::ChooseFolder | FilesRootOutcome::Missing { .. } => None,
        }
    }

    pub(crate) fn from_root_off_thread(target: FilesTarget, root: &FilesRoot) -> Self {
        let requested_subfolder = root.cwd.clone().filter(|s| !s.is_empty());
        if !target.is_local() {
            let watch_raw = root.path.to_string_lossy().into_owned();
            let watch_key = LogicalRootKey::opaque(target.clone(), watch_raw.clone());
            let opaque_watch_prefix = root
                .git
                .as_ref()
                .and_then(|git| opaque_relative_prefix(&git.top.to_string_lossy(), &watch_raw));
            let requested_subfolder = requested_subfolder.or_else(|| opaque_watch_prefix.clone());
            let checkout_top_key = root
                .git
                .as_ref()
                .map(|git| LogicalRootKey::opaque(target.clone(), git.top.to_string_lossy()));
            let own_checkout_top_key = root
                .own_checkout_top
                .as_ref()
                .map(|own| LogicalRootKey::opaque(target.clone(), own.to_string_lossy()));
            return Self {
                target,
                watch_key: watch_key.clone(),
                raw_watch_key: watch_key,
                watch_path: root.path.clone(),
                watch_normalized: None,
                checkout_top_key,
                checkout_top_normalized: None,
                own_checkout_top_key,
                requested_subfolder,
                opaque_watch_prefix,
            };
        }

        let watch_norm = normalize_checkout_path(&root.path);
        let watch_key = LogicalRootKey::local_normalized(&watch_norm);
        let raw_watch_key = LogicalRootKey::local_lexical(&root.path);

        let (checkout_top_key, checkout_top_normalized) = match &root.git {
            Some(git) => {
                let top_norm = if same_lexical_checkout_path(&git.top, &root.path) {
                    watch_norm.clone()
                } else {
                    normalize_checkout_path(&git.top)
                };
                (
                    Some(LogicalRootKey::local_normalized(&top_norm)),
                    Some(top_norm),
                )
            }
            None => (None, None),
        };

        let own_checkout_top_key = root.own_checkout_top.as_ref().map(|own| {
            if let Some(git) = &root.git
                && same_lexical_checkout_path(own, &git.top)
                && let Some(top_key) = &checkout_top_key
            {
                return top_key.clone();
            }
            let own_norm = normalize_checkout_path(own);
            LogicalRootKey::local_normalized(&own_norm)
        });
        let requested_subfolder = requested_subfolder.or_else(|| {
            checkout_top_normalized
                .as_deref()
                .and_then(|top| local_relative_subfolder(top, &watch_norm))
        });

        Self {
            target: FilesTarget::Local,
            watch_key,
            raw_watch_key,
            watch_path: watch_norm.clone(),
            watch_normalized: Some(watch_norm),
            checkout_top_key,
            checkout_top_normalized,
            own_checkout_top_key,
            requested_subfolder,
            opaque_watch_prefix: None,
        }
    }

    /// Builds a foreground-safe fallback identity with zero FS syscalls when a
    /// caller already has `root` (e.g. from a synchronous test or pre-resolved
    /// 2A path) without running canonicalization on the GPUI thread.
    pub(crate) fn from_root_lexical(
        target: FilesTarget,
        root: &FilesRoot,
        pre_resolved_watch_norm: Option<PathBuf>,
    ) -> Self {
        let requested_subfolder = root.cwd.clone().filter(|s| !s.is_empty());
        if !target.is_local() {
            let watch_raw = root.path.to_string_lossy().into_owned();
            let watch_key = LogicalRootKey::opaque(target.clone(), watch_raw.clone());
            let opaque_watch_prefix = root
                .git
                .as_ref()
                .and_then(|git| opaque_relative_prefix(&git.top.to_string_lossy(), &watch_raw));
            let requested_subfolder = requested_subfolder.or_else(|| opaque_watch_prefix.clone());
            let checkout_top_key = root
                .git
                .as_ref()
                .map(|git| LogicalRootKey::opaque(target.clone(), git.top.to_string_lossy()));
            let own_checkout_top_key = root
                .own_checkout_top
                .as_ref()
                .map(|own| LogicalRootKey::opaque(target.clone(), own.to_string_lossy()));
            return Self {
                target,
                watch_key: watch_key.clone(),
                raw_watch_key: watch_key,
                watch_path: root.path.clone(),
                watch_normalized: None,
                checkout_top_key,
                checkout_top_normalized: None,
                own_checkout_top_key,
                requested_subfolder,
                opaque_watch_prefix,
            };
        }

        let watch_norm =
            pre_resolved_watch_norm.unwrap_or_else(|| normalize_checkout_path_lexical(&root.path));
        let watch_key = LogicalRootKey::local_normalized(&watch_norm);
        let raw_watch_key = LogicalRootKey::local_lexical(&root.path);
        let (checkout_top_key, checkout_top_normalized) = match &root.git {
            Some(git) => {
                let top_norm = if same_lexical_checkout_path(&git.top, &root.path) {
                    watch_norm.clone()
                } else {
                    normalize_checkout_path_lexical(&git.top)
                };
                (
                    Some(LogicalRootKey::local_normalized(&top_norm)),
                    Some(top_norm),
                )
            }
            None => (None, None),
        };
        let own_checkout_top_key = root
            .own_checkout_top
            .as_ref()
            .map(|own| LogicalRootKey::local_normalized(&normalize_checkout_path_lexical(own)));
        let requested_subfolder = requested_subfolder.or_else(|| {
            checkout_top_normalized
                .as_deref()
                .and_then(|top| local_relative_subfolder(top, &watch_norm))
        });

        Self {
            target: FilesTarget::Local,
            watch_key,
            raw_watch_key,
            watch_path: watch_norm.clone(),
            watch_normalized: Some(watch_norm),
            checkout_top_key,
            checkout_top_normalized,
            own_checkout_top_key,
            requested_subfolder,
            opaque_watch_prefix: None,
        }
    }

    pub(crate) fn watch_target(&self) -> WatchTargetRoot {
        WatchTargetRoot {
            key: self.watch_key.clone(),
            path: self.watch_path.clone(),
        }
    }

    pub(crate) fn matches_event_root(&self, event_key: &LogicalRootKey) -> bool {
        &self.watch_key == event_key || &self.raw_watch_key == event_key
    }

    pub(crate) fn matches_checkout_top(&self, event_checkout_key: &LogicalRootKey) -> bool {
        self.checkout_top_key.as_ref() == Some(event_checkout_key)
    }

    pub(crate) fn is_viewing_other_checkout(&self, source: FilesRootSource) -> bool {
        if source != FilesRootSource::Saved {
            return false;
        }
        match (&self.checkout_top_key, &self.own_checkout_top_key) {
            (Some(top), Some(own)) => top != own,
            (Some(_), None) => true,
            _ => false,
        }
    }
}

/// Tracks watcher generation and flush ordering for one watched root on the
/// current backend connection so stale watcher generations or older flushes
/// never override newer snapshots (#1855).
///
/// Reset on root replacement, unwatch, and `Resync { rewatch: true }` (when a
/// restarted backend resets `watch_id` numbering).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct WatchEventCursor {
    last_watch_id: u64,
    last_flush_seq: Option<u64>,
    seen_live_on_watch: bool,
}

impl WatchEventCursor {
    pub(crate) fn reset(&mut self) {
        self.last_watch_id = 0;
        self.last_flush_seq = None;
        self.seen_live_on_watch = false;
    }

    /// Returns `false` when `(watch_id, flush_seq, initial)` is provably older
    /// than an already-observed watcher generation, live flush, or fresh
    /// baseline.
    ///
    /// Synthetic events (`watch_id == 0`) are accepted unless `initial` would
    /// overwrite an already-fresh snapshot. `initial: true` events never
    /// advance `last_watch_id`, so a late initial event carrying a high old
    /// `watch_id` after reconnect can never poison a freshly reset cursor.
    pub(crate) fn accept_status(
        &mut self,
        watch_id: u64,
        flush_seq: Option<u64>,
        initial: bool,
        already_has_fresh: bool,
    ) -> bool {
        if initial {
            if already_has_fresh {
                return false;
            }
            if watch_id != 0 {
                if watch_id < self.last_watch_id {
                    return false;
                }
                if watch_id == self.last_watch_id
                    && (self.last_flush_seq.is_some() || self.seen_live_on_watch)
                {
                    return false;
                }
            }
            return true;
        }
        self.accept_live(watch_id, flush_seq)
    }

    /// Returns `false` when a `Changed` event comes from a superseded watcher
    /// or an older numbered flush on the current watcher. Equal-token pairs
    /// (`Changed(w, Some(s))` and `Status(w, Some(s))`) remain accepted in
    /// either delivery order.
    pub(crate) fn accept_changed(&mut self, watch_id: u64, flush_seq: Option<u64>) -> bool {
        self.accept_live(watch_id, flush_seq)
    }

    fn accept_live(&mut self, watch_id: u64, flush_seq: Option<u64>) -> bool {
        if watch_id == 0 {
            return true;
        }
        if watch_id < self.last_watch_id {
            return false;
        }
        if watch_id == self.last_watch_id {
            if let (Some(last_seq), Some(seq)) = (self.last_flush_seq, flush_seq)
                && seq < last_seq
            {
                return false;
            }
            if let Some(seq) = flush_seq {
                self.last_flush_seq = Some(seq);
            }
            self.seen_live_on_watch = true;
            return true;
        }
        self.last_watch_id = watch_id;
        self.last_flush_seq = flush_seq;
        self.seen_live_on_watch = true;
        true
    }
}

fn local_relative_subfolder(top: &Path, sub: &Path) -> Option<String> {
    if same_lexical_checkout_path(top, sub) {
        return None;
    }
    let rel = if let Ok(rel) = sub.strip_prefix(top) {
        rel.to_path_buf()
    } else {
        let top_count = top.components().count();
        let sub_components: Vec<_> = sub.components().collect();
        if sub_components.len() <= top_count {
            return None;
        }
        let prefix: PathBuf = sub_components[..top_count].iter().collect();
        if !same_lexical_checkout_path(top, &prefix) {
            return None;
        }
        sub_components[top_count..].iter().collect()
    };
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn opaque_relative_prefix(top: &str, watch: &str) -> Option<String> {
    let top_trimmed = top.trim_end_matches('/');
    let watch_trimmed = watch.trim_end_matches('/');
    if top_trimmed == watch_trimmed {
        return None;
    }
    let rest = watch_trimmed.strip_prefix(top_trimmed)?;
    let rel = rest.strip_prefix('/')?;
    (!rel.is_empty()).then(|| rel.to_owned())
}

/// Joins a relative `/` path onto an opaque subfolder prefix without local OS
/// path parsing, for matching non-local `ChangesViewed` events.
pub(crate) fn join_opaque_relative(prefix: Option<&str>, relative: &str) -> String {
    match prefix.filter(|p| !p.is_empty()) {
        Some(prefix) => {
            let trimmed_prefix = prefix.trim_end_matches('/');
            let trimmed_rel = relative.trim_start_matches('/');
            if trimmed_rel.is_empty() {
                trimmed_prefix.to_owned()
            } else {
                format!("{trimmed_prefix}/{trimmed_rel}")
            }
        }
        None => relative.trim_start_matches('/').to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_path_strings_on_different_targets_never_collide() {
        let local = LogicalRootKey::local_lexical(Path::new("/repo"));
        let peer_a = LogicalRootKey::opaque(FilesTarget::remote("peer-a"), "/repo");
        let peer_b = LogicalRootKey::opaque(FilesTarget::remote("peer-b"), "/repo");

        assert_ne!(local, peer_a);
        assert_ne!(peer_a, peer_b);
        assert!(local.is_local());
        assert!(!peer_a.is_local());
        assert_eq!(peer_a.opaque_key(), Some("/repo"));
        assert!(peer_a.local_path().is_none());
    }

    #[test]
    fn opaque_keys_preserve_exact_spelling_and_never_touch_local_fs() {
        runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
            let target = FilesTarget::remote("linux-peer");
            let upper = LogicalRootKey::for_target_off_thread(target.clone(), Path::new("/Repo/A"));
            let lower = LogicalRootKey::for_target_off_thread(target.clone(), Path::new("/repo/a"));
            let dotted = LogicalRootKey::for_target_off_thread(target.clone(), Path::new("/a/./b"));
            let plain = LogicalRootKey::for_target_off_thread(target.clone(), Path::new("/a/b"));
            let slash = LogicalRootKey::for_target_off_thread(target, Path::new(r"C:\Repo\..\A"));

            assert_ne!(upper.0, lower.0);
            assert_ne!(dotted.0, plain.0);
            assert_eq!(upper.1, None);
            assert_eq!(lower.1, None);
            assert_eq!(dotted.0.opaque_key(), Some("/a/./b"));
            assert_eq!(slash.0.opaque_key(), Some(r"C:\Repo\..\A"));
        });
    }

    #[test]
    fn wsl_unc_identity_resolution_performs_zero_fs_syscalls() {
        let wsl_path = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\dev\Repo");
        let outcome = FilesRootOutcome::WslStopped {
            path: wsl_path.clone(),
            distro: "Ubuntu".into(),
        };
        runner_core::app_paths::test_hooks::assert_no_fs_syscalls(|| {
            let id = ResolvedRootIdentity::from_outcome_off_thread(FilesTarget::Local, &outcome)
                .expect("wsl identity");
            assert!(id.target.is_local());
            assert_eq!(id.checkout_top_key, None);
            assert_eq!(id.requested_subfolder, None);
            // Distinct Linux case stays distinct under WSL UNC.
            let other =
                LogicalRootKey::local_lexical(Path::new(r"\\wsl.localhost\Ubuntu\home\dev\repo"));
            assert!(!id.matches_event_root(&other));
            // Same Linux path via legacy `\\wsl$` matches lexically.
            let legacy = LogicalRootKey::local_lexical(Path::new(r"\\wsl$\ubuntu\home\dev\Repo"));
            assert!(id.matches_event_root(&legacy));
        });
    }

    #[test]
    fn watch_event_cursor_rejects_stale_watcher_and_out_of_order_flushes() {
        let mut cursor = WatchEventCursor::default();
        // Provisional initial status does not poison or advance last_watch_id.
        assert!(cursor.accept_status(50, None, true, false));
        // Live event from watcher 1 still accepted after provisional initial 50.
        assert!(cursor.accept_status(1, Some(1), false, false));
        assert!(cursor.accept_status(10, Some(5), false, true));

        // Stale watcher 9 (initial or live) is rejected.
        assert!(!cursor.accept_status(9, None, true, false));
        assert!(!cursor.accept_status(9, Some(99), false, false));
        assert!(!cursor.accept_changed(9, Some(99)));

        // Late initial from watcher 10 after live flush 5 is rejected.
        assert!(!cursor.accept_status(10, None, true, false));
        assert!(!cursor.accept_status(10, None, true, true));

        // Status(10, 5) -> Changed(10, 4) is rejected; equal Changed(10, 5) is accepted.
        assert!(!cursor.accept_changed(10, Some(4)));
        assert!(cursor.accept_changed(10, Some(5)));

        // Changed(10, 6) -> Status(10, 5) is rejected; equal Status(10, 6) is accepted.
        assert!(cursor.accept_changed(10, Some(6)));
        assert!(!cursor.accept_status(10, Some(5), false, true));
        assert!(cursor.accept_status(10, Some(6), false, true));

        // Unnumbered metadata event on watcher 10 is accepted without lowering flush 6.
        assert!(cursor.accept_status(10, None, false, true));
        assert!(!cursor.accept_status(10, Some(5), false, true));
        assert!(!cursor.accept_changed(10, Some(5)));

        // Synthetic watch_id 0 is accepted unless initial would overwrite fresh state.
        assert!(cursor.accept_status(0, None, false, true));
        assert!(!cursor.accept_status(0, None, true, true));
        assert!(cursor.accept_status(0, None, true, false));

        // Reset on reconnect + rejected late initial with high old watch_id 50 must NEVER
        // poison replacement daemon's watch_id 1.
        cursor.reset();
        assert!(!cursor.accept_status(50, None, true, true));
        assert!(cursor.accept_status(50, None, true, false));
        assert!(cursor.accept_status(1, Some(1), false, false));
    }
}
