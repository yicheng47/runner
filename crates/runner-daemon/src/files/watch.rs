//! One watcher per watched root, on its own thread.
//!
//! Events under a folder the last status reported ignored (`target/`,
//! `.worktrees/`, `node_modules/`) are dropped as they arrive, so a build
//! never reaches the debounce. The rest collect until the root has been quiet
//! for [`DEBOUNCE`], or for at most [`MAX_WAIT`] while changes keep coming;
//! then one `files/changed` goes out and, when the files, the git directory's
//! `index` or `HEAD` or a branch changed, one `git status` runs. Status runs on
//! this thread, so changes during it coalesce into the next, and through the
//! root's [`StatusRuns`], so it waits out one that a view asked for.
//!
//! macOS and Windows watch the root recursively. Linux's inotify needs a
//! watch per folder, so it watches each folder that is not ignored, adding
//! folders as they appear; when the watch limit is reached it falls back to a
//! status every [`POLL`] while the root is watched. Windows always runs that
//! status as a safety net: notify 6 drops a `ReadDirectoryChangesW` buffer
//! overflow without a word, and a build's churn in ignored folders fills the
//! same buffer as an agent's edits.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use runner_core::protocol::files::{
    FilesChanged, FilesStatusChanged, GitStatus, FILES_CHANGED_EVENT, FILES_STATUS_EVENT,
};

use super::git::{Git, RepoPaths};
use super::{PreparedWatch, StatusRuns, StatusSince};
use crate::error::{Error, Result};
use crate::events::EventChannel;

pub const DEBOUNCE: Duration = Duration::from_millis(200);
pub const MAX_WAIT: Duration = Duration::from_secs(2);
pub const POLL: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(60);

enum Message {
    Fs(notify::Result<Event>),
    Stop,
}

/// Keeps a root's watcher thread running; dropping it stops the thread.
pub struct RootWatch {
    tx: Sender<Message>,
    #[cfg_attr(not(test), allow(dead_code))]
    status_runs: Arc<AtomicUsize>,
}

impl RootWatch {
    pub(crate) fn spawn(
        root: PathBuf,
        prepared: PreparedWatch,
        checkout_top: Arc<Mutex<Option<PathBuf>>>,
        events: EventChannel,
        runs: Arc<StatusRuns>,
        wsl: Arc<crate::wsl::WslService>,
        wsl_lru: super::WslWatchedLru,
    ) -> Result<Self> {
        let (tx, rx) = channel();
        let status_runs = Arc::new(AtomicUsize::new(0));
        let is_wsl = prepared.wsl_distro.is_some();
        let watch = Watch {
            root,
            root_canonical: prepared.root_canonical,
            checkout_top,
            git: prepared.git,
            repo: None,
            git_dir_canonical: None,
            common_dir_canonical: None,
            status: GitStatus::default(),
            events,
            runs,
            status_runs: status_runs.clone(),
            pending: Pending::default(),
            watching_worktrees: false,
            worktree_dirs: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            watched: BTreeSet::new(),
            polling: cfg!(windows) || is_wsl,
            root_missing: false,
            wsl,
            wsl_distro: prepared.wsl_distro,
            wsl_dormant: prepared.wsl_dormant,
            wsl_active_initialized: false,
            wsl_lru,
            wsl_stamps: BTreeMap::new(),
        };
        let notify_tx = tx.clone();
        std::thread::Builder::new()
            .name("files-watch".into())
            .spawn(move || watch.run(notify_tx, rx))
            .map_err(|error| Error::msg(format!("spawn files watcher: {error}")))?;
        Ok(Self { tx, status_runs })
    }

    #[cfg(test)]
    pub fn status_runs(&self) -> usize {
        self.status_runs.load(Ordering::SeqCst)
    }
}

impl Drop for RootWatch {
    fn drop(&mut self) {
        let _ = self.tx.send(Message::Stop);
    }
}

#[derive(Default)]
struct Pending {
    paths: BTreeSet<String>,
    rescan: bool,
    git: bool,
    git_meta: bool,
    first: Option<Instant>,
    last: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitFileChange {
    Ignored,
    StatusOnly,
    Metadata,
}

impl Pending {
    fn touch(&mut self) {
        let now = Instant::now();
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    fn due(&self) -> Option<Instant> {
        Some((self.last? + DEBOUNCE).min(self.first? + MAX_WAIT))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EntryStamp {
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    file_id: (u64, u64),
}

fn entry_stamp(path: &Path, include_modified: bool) -> Option<EntryStamp> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let file_id = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    Some(EntryStamp {
        created: meta.created().ok(),
        modified: include_modified.then(|| meta.modified().ok()).flatten(),
        #[cfg(unix)]
        file_id,
    })
}

struct Watch {
    root: PathBuf,
    root_canonical: PathBuf,
    checkout_top: Arc<Mutex<Option<PathBuf>>>,
    git: Option<Git>,
    repo: Option<RepoPaths>,
    git_dir_canonical: Option<PathBuf>,
    common_dir_canonical: Option<PathBuf>,
    status: GitStatus,
    events: EventChannel,
    runs: Arc<StatusRuns>,
    status_runs: Arc<AtomicUsize>,
    pending: Pending,
    watching_worktrees: bool,
    worktree_dirs: BTreeMap<OsString, (Option<EntryStamp>, Option<EntryStamp>)>,
    #[cfg(target_os = "linux")]
    watched: BTreeSet<PathBuf>,
    /// Run a status every [`POLL`], reporting it and the root as changed
    /// when it differs.
    polling: bool,
    root_missing: bool,
    wsl: Arc<crate::wsl::WslService>,
    wsl_distro: Option<String>,
    wsl_dormant: bool,
    wsl_active_initialized: bool,
    wsl_lru: super::WslWatchedLru,
    wsl_stamps: BTreeMap<String, Option<super::WslPathStamp>>,
}

fn wsl_head_ref(head: &str) -> Option<&str> {
    let reference = head.trim().strip_prefix("ref:")?.trim();
    // Never let a malformed HEAD redirect polling to a different UNC share.
    (reference.starts_with("refs/")
        && !reference.contains(['\\', ':'])
        && reference
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..")))
    .then_some(reference)
}

impl Watch {
    fn run(mut self, notify_tx: Sender<Message>, rx: Receiver<Message>) {
        if self.wsl_distro.is_some() {
            drop(notify_tx);
            self.run_wsl_poll_loop(rx);
            return;
        }
        let mut watcher = match notify::recommended_watcher(move |event| {
            let _ = notify_tx.send(Message::Fs(event));
        }) {
            Ok(watcher) => watcher,
            Err(error) => {
                log::warn!("files watcher for {}: {error}", self.root.display());
                return;
            }
        };
        self.repo = self.git.as_ref().and_then(|git| git.rev_parse(&self.root));
        if let Some(repo) = &self.repo {
            self.git_dir_canonical = repo.git_dir.canonicalize().ok();
            self.common_dir_canonical = repo.common_dir.canonicalize().ok();
            // What moves a branch, remote ref or worktree set without touching
            // `index` or `HEAD`, such as `git reset --soft`, `git branch -D`,
            // `git fetch` or `git worktree add`/`remove`: refs, `packed-refs`,
            // reftable and `worktrees/` in the common directory.
            let common = &repo.common_dir;
            let mut watches = vec![(repo.git_dir.clone(), RecursiveMode::NonRecursive)];
            if common.join("refs").is_dir() {
                watches.push((common.join("refs"), RecursiveMode::Recursive));
            } else if common.join("refs/heads").is_dir() {
                watches.push((common.join("refs/heads"), RecursiveMode::Recursive));
            }
            if self.common_dir_canonical != self.git_dir_canonical {
                watches.push((common.clone(), RecursiveMode::NonRecursive));
            }
            if common.join("reftable").is_dir() {
                watches.push((common.join("reftable"), RecursiveMode::NonRecursive));
            }
            for (path, mode) in watches {
                if let Err(error) = watcher.watch(&path, mode) {
                    log::warn!("files watcher on {}: {error}", path.display());
                }
            }
            self.sync_worktree_watch(&mut watcher);
        }
        // Every watch is in place before the first status is taken, so a
        // change while it runs arrives as an event and refreshes it. Linux
        // reads the ignored folders first, to leave them unwatched; any status
        // serves for that, since the one after the watches corrects it.
        #[cfg(target_os = "linux")]
        if let Some(status) = self.run_status(StatusSince::Running) {
            self.status = status;
        }
        self.watch_root(&mut watcher);
        if self.repo.is_some() {
            self.refresh_status(&mut watcher, true);
        }
        let mut next_poll = Instant::now() + POLL;
        loop {
            let now = Instant::now();
            let mut wake = self.pending.due().unwrap_or(now + IDLE);
            if self.polling {
                wake = wake.min(next_poll);
            }
            match rx.recv_timeout(wake.saturating_duration_since(now)) {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Message::Fs(Ok(event))) => self.take(&mut watcher, event),
                Ok(Message::Fs(Err(error))) => {
                    log::debug!("files watcher on {}: {error}", self.root.display());
                    self.pending.rescan = true;
                    self.pending.touch();
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.pending.due().is_some_and(|due| due <= Instant::now()) {
                self.flush(&mut watcher);
            }
            if self.polling && next_poll <= Instant::now() {
                next_poll = Instant::now() + POLL;
                if self.repo.is_some()
                    && !self.root_missing
                    && self.refresh_status(&mut watcher, false)
                {
                    self.emit_changed(vec![String::new()], Vec::new(), false);
                }
            }
        }
    }

    /// Bounded poll-driven watch loop for `\\wsl.localhost\<distro>\…` roots
    /// (#988): skips `RecommendedWatcher`, never wakes a stopped distro, lifts
    /// the `repo.is_some()` gate for non-git folders, and checks `(mtime, size)`
    /// strictly on `.git/{HEAD,index,packed-refs}`, root, and the bounded
    /// 128-path daemon LRU set (never walking the repo over 9P).
    fn run_wsl_poll_loop(mut self, rx: Receiver<Message>) {
        let Some(distro) = self.wsl_distro.clone() else {
            return;
        };
        if !self.wsl_dormant && self.wsl.is_distro_running(&distro) {
            self.wsl_active_initialized = self.init_wsl_active(true);
        } else {
            self.wsl_dormant = true;
            self.wsl_active_initialized = false;
        }
        let mut next_poll = Instant::now() + POLL;
        loop {
            let now = Instant::now();
            match rx.recv_timeout(next_poll.saturating_duration_since(now)) {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Message::Fs(_)) | Err(RecvTimeoutError::Timeout) => {}
            }
            if next_poll > Instant::now() {
                continue;
            }
            next_poll = Instant::now() + POLL;
            if !self.wsl.is_distro_running(&distro) {
                if !self.wsl_dormant {
                    self.wsl_dormant = true;
                    self.reset_wsl_active_state();
                    // Notify open views so Files/Changes can re-check root state cleanly.
                    self.emit_changed(vec![String::new()], Vec::new(), false);
                }
                continue;
            }
            if self.wsl_dormant || !self.wsl_active_initialized {
                let was_dormant = self.wsl_dormant;
                self.wsl_dormant = false;
                let initialized = self.init_wsl_active(true);
                self.wsl_active_initialized = initialized;
                if initialized || was_dormant {
                    self.emit_changed(vec![String::new()], Vec::new(), false);
                }
                continue;
            }
            if !runner_core::app_paths::is_existing_dir(&self.root) {
                if !self.root_missing {
                    self.root_missing = true;
                    self.reset_wsl_active_state();
                    self.emit_changed(vec![String::new()], Vec::new(), true);
                }
                continue;
            }
            self.root_missing = false;
            let status_changed = self.repo.is_some() && self.refresh_wsl_status(false);
            let (changed_folders, changed_paths, git_meta_changed) = self.poll_wsl_stamps();
            if status_changed {
                // Pass empty `paths` on status changes so `FilesView` rescans
                // all expanded folders and `UnifiedViewer` reloads open tabs,
                // matching host polling (`watch.rs:288`).
                self.emit_changed(vec![String::new()], Vec::new(), false);
            } else if !changed_folders.is_empty() || !changed_paths.is_empty() {
                self.emit_changed(changed_folders, changed_paths, false);
            }
            if git_meta_changed && !status_changed && self.repo.is_some() {
                self.events.emit(
                    FILES_STATUS_EVENT,
                    &FilesStatusChanged {
                        root: self.root.clone(),
                        status: self.status.clone(),
                    },
                );
            }
        }
    }

    fn reset_wsl_active_state(&mut self) {
        self.wsl_active_initialized = false;
        self.repo = None;
        if let Ok(mut top) = self.checkout_top.lock() {
            *top = None;
        }
        self.status = GitStatus::default();
        self.wsl_stamps.clear();
    }

    fn init_wsl_active(&mut self, emit_first_status: bool) -> bool {
        if !runner_core::app_paths::is_existing_dir(&self.root) {
            return false;
        }
        self.root_missing = false;
        self.root_canonical = self
            .root
            .canonicalize()
            .unwrap_or_else(|_| self.root.clone());
        self.repo = self.git.as_ref().and_then(|git| git.rev_parse(&self.root));
        if let Ok(mut top) = self.checkout_top.lock() {
            *top = self.repo.as_ref().map(|repo| repo.top.clone());
        }
        if self.repo.is_some() {
            self.refresh_wsl_status(emit_first_status);
        }
        self.wsl_stamps = self.snapshot_wsl_stamps().0;
        true
    }

    fn refresh_wsl_status(&mut self, first: bool) -> bool {
        let Some(status) = self.run_status(StatusSince::Now) else {
            return false;
        };
        let changed = status != self.status;
        self.status = status;
        if first || changed {
            self.events.emit(
                FILES_STATUS_EVENT,
                &FilesStatusChanged {
                    root: self.root.clone(),
                    status: self.status.clone(),
                },
            );
        }
        changed
    }

    fn snapshot_wsl_stamps(
        &self,
    ) -> (
        BTreeMap<String, Option<super::WslPathStamp>>,
        BTreeMap<String, Option<super::WslPathStamp>>,
    ) {
        self.snapshot_wsl_stamps_with_lru_key(super::wsl_lru_key(&self.root).as_deref())
    }

    fn snapshot_wsl_stamps_with_lru_key(
        &self,
        lru_key: Option<&Path>,
    ) -> (
        BTreeMap<String, Option<super::WslPathStamp>>,
        BTreeMap<String, Option<super::WslPathStamp>>,
    ) {
        let mut stamps = BTreeMap::new();
        let mut lru_baselines = BTreeMap::new();
        stamps.insert(String::new(), super::wsl_path_stamp(&self.root));
        if let Some(repo) = &self.repo {
            // Watched paths are relative, so a leading slash reserves metadata keys.
            let head_path = repo.git_dir.join("HEAD");
            stamps.insert("/git/head".into(), super::wsl_path_stamp(&head_path));
            // Stamp the active symref target (e.g. `refs/heads/feat/foo`) so
            // commits on slashed branch names trigger refreshes even though
            // `refs/heads` top-level mtime does not change (#988).
            if let Ok(head_text) = std::fs::read_to_string(&head_path) {
                if let Some(symref) = wsl_head_ref(&head_text) {
                    stamps.insert(
                        "/git/head_ref".into(),
                        super::wsl_path_stamp(&repo.common_dir.join(symref)),
                    );
                }
            }
            stamps.insert(
                "/git/index".into(),
                super::wsl_path_stamp(&repo.git_dir.join("index")),
            );
            stamps.insert(
                "/git/packed_refs".into(),
                super::wsl_path_stamp(&repo.common_dir.join("packed-refs")),
            );
            stamps.insert(
                "/git/refs".into(),
                super::wsl_path_stamp(&repo.common_dir.join("refs/heads")),
            );
            stamps.insert(
                "/git/fetch_head".into(),
                super::wsl_path_stamp(&repo.git_dir.join("FETCH_HEAD")),
            );
            stamps.insert(
                "/git/worktrees".into(),
                super::wsl_path_stamp(&repo.common_dir.join("worktrees")),
            );
            stamps.insert(
                "/git/reftable".into(),
                super::wsl_path_stamp(&repo.common_dir.join("reftable/tables.list")),
            );
        }
        let lru_entries: Vec<(String, Option<super::WslPathStamp>)> = lru_key
            .and_then(|lru_key| {
                self.wsl_lru
                    .lock()
                    .unwrap()
                    .get(lru_key)
                    .map(|queue| queue.iter().cloned().collect())
            })
            .unwrap_or_default();
        for (rel, baseline) in lru_entries {
            if rel.is_empty() {
                continue;
            }
            stamps.insert(rel.clone(), super::wsl_path_stamp(&self.root.join(&rel)));
            lru_baselines.insert(rel, baseline);
        }
        (stamps, lru_baselines)
    }

    fn poll_wsl_stamps(&mut self) -> (Vec<String>, Vec<String>, bool) {
        self.poll_wsl_stamps_with_lru_key(super::wsl_lru_key(&self.root).as_deref())
    }

    fn poll_wsl_stamps_with_lru_key(
        &mut self,
        lru_key: Option<&Path>,
    ) -> (Vec<String>, Vec<String>, bool) {
        let (next, lru_baselines) = self.snapshot_wsl_stamps_with_lru_key(lru_key);
        let mut folders = BTreeSet::new();
        let mut paths = BTreeSet::new();
        let mut git_meta_changed = false;
        for (key, stamp) in &next {
            let prev = self.wsl_stamps.get(key).or_else(|| lru_baselines.get(key));
            if prev == Some(stamp) || prev.is_none() {
                continue;
            }
            if key.starts_with("/git/") {
                if key != "/git/index" {
                    git_meta_changed = true;
                }
            } else if key.is_empty() {
                folders.insert(String::new());
            } else {
                let parent = key.rsplit_once('/').map_or("", |(p, _)| p).to_owned();
                folders.insert(parent);
                if stamp.as_ref().is_some_and(|s| s.is_dir) {
                    folders.insert(key.clone());
                } else {
                    paths.insert(key.clone());
                }
            }
        }
        self.wsl_stamps = next;
        (
            folders.into_iter().collect(),
            paths.into_iter().collect(),
            git_meta_changed,
        )
    }

    fn relative(&self, path: &Path) -> Option<String> {
        let relative = path
            .strip_prefix(&self.root)
            .or_else(|_| path.strip_prefix(&self.root_canonical))
            .ok()?;
        Some(
            relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
        )
    }

    fn read_worktree_dirs(
        common_dir: &Path,
    ) -> BTreeMap<OsString, (Option<EntryStamp>, Option<EntryStamp>)> {
        std::fs::read_dir(common_dir.join("worktrees"))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                if !entry.file_type().ok()?.is_dir() {
                    return None;
                }
                let path = entry.path();
                // Ignore the directory mtime (index.lock churn updates it on unrelated git ops),
                // but keep creation/inode identity and `gitdir` mtime so remove+add cycles
                // within one debounce window still trigger a refresh.
                let dir_stamp = entry_stamp(&path, false);
                let gitdir_stamp = entry_stamp(&path.join("gitdir"), true);
                Some((entry.file_name(), (dir_stamp, gitdir_stamp)))
            })
            .collect()
    }

    fn sync_worktree_watch(&mut self, watcher: &mut RecommendedWatcher) -> bool {
        let Some(repo) = &self.repo else {
            return false;
        };
        let wt_dir = repo.common_dir.join("worktrees");
        let wt_dir_live = runner_core::app_paths::is_existing_dir(&wt_dir);
        if wt_dir_live && !self.watching_worktrees {
            if let Err(error) = watcher.watch(&wt_dir, RecursiveMode::NonRecursive) {
                log::warn!("files watcher on {}: {error}", wt_dir.display());
            } else {
                self.watching_worktrees = true;
            }
        } else if !wt_dir_live && self.watching_worktrees {
            let _ = watcher.unwatch(&wt_dir);
            self.watching_worktrees = false;
        }
        let next = Self::read_worktree_dirs(&repo.common_dir);
        let changed = next != self.worktree_dirs;
        self.worktree_dirs = next;
        changed
    }

    /// Classifies `path` when it lies inside the checkout's git or common
    /// directory (`None` when it is in neither): `StatusOnly` for `index`,
    /// `Metadata` for `HEAD`, local/remote refs, `packed-refs`, reftable,
    /// `config` or worktree additions/removals, and `Ignored` otherwise.
    fn git_file(&mut self, watcher: &mut RecommendedWatcher, path: &Path) -> Option<GitFileChange> {
        let (own, common) = {
            let repo = self.repo.as_ref()?;
            let inside = |dir: &Path, canonical: &Option<PathBuf>| {
                path.strip_prefix(dir)
                    .ok()
                    .or_else(|| path.strip_prefix(canonical.as_ref()?).ok())
                    .map(Path::to_path_buf)
            };
            (
                inside(&repo.git_dir, &self.git_dir_canonical),
                inside(&repo.common_dir, &self.common_dir_canonical),
            )
        };
        if own.is_none() && common.is_none() {
            return None;
        }
        if own.as_deref() == Some(Path::new("HEAD")) {
            return Some(GitFileChange::Metadata);
        }
        if own.as_deref() == Some(Path::new("index")) {
            return Some(GitFileChange::StatusOnly);
        }
        if let Some(common) = common {
            let not_lock = common
                .extension()
                .is_none_or(|extension| extension != "lock");
            if common == Path::new("packed-refs")
                || common == Path::new("reftable/tables.list")
                || common == Path::new("config")
                || ((common.starts_with("refs/heads") || common.starts_with("refs/remotes"))
                    && not_lock)
            {
                return Some(GitFileChange::Metadata);
            }
            if common == Path::new("worktrees")
                || (common.starts_with("worktrees")
                    && (common.components().count() <= 2
                        || common.file_name() == Some(std::ffi::OsStr::new("gitdir"))))
            {
                if self.sync_worktree_watch(watcher) {
                    return Some(GitFileChange::Metadata);
                }
                return Some(GitFileChange::Ignored);
            }
        }
        Some(GitFileChange::Ignored)
    }

    fn ignored(&self, relative: &str) -> bool {
        relative.split('/').any(|part| part == ".git") || self.status.is_ignored(relative)
    }

    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    fn take(&mut self, watcher: &mut RecommendedWatcher, event: Event) {
        let mut relevant = false;
        let mut dropped = false;
        for path in &event.paths {
            if let Some(git_change) = self.git_file(watcher, path) {
                match git_change {
                    GitFileChange::Metadata => {
                        self.pending.git = true;
                        self.pending.git_meta = true;
                        relevant = true;
                    }
                    GitFileChange::StatusOnly => {
                        self.pending.git = true;
                        relevant = true;
                    }
                    GitFileChange::Ignored => {
                        dropped = true;
                    }
                }
                continue;
            }
            let Some(relative) = self.relative(path) else {
                dropped = true;
                continue;
            };
            if self.ignored(&relative) {
                dropped = true;
                continue;
            }
            // The root itself changed, as when it is moved: rescan it.
            if relative.is_empty() {
                self.pending.rescan = true;
                relevant = true;
                continue;
            }
            #[cfg(target_os = "linux")]
            self.follow_folders(watcher, &event, path);
            self.pending.paths.insert(relative);
            relevant = true;
        }
        if event.need_rescan() && (relevant || !dropped) {
            self.pending.rescan = true;
            relevant = true;
        }
        if relevant {
            self.pending.touch();
        }
    }

    fn unwatch_missing_root(&mut self, watcher: &mut RecommendedWatcher) {
        let _ = watcher.unwatch(&self.root);
        #[cfg(target_os = "linux")]
        for folder in std::mem::take(&mut self.watched) {
            let _ = watcher.unwatch(&folder);
        }
        if let Some(repo) = &self.repo {
            let common = &repo.common_dir;
            for path in [
                repo.git_dir.clone(),
                common.clone(),
                common.join("refs"),
                common.join("refs/heads"),
                common.join("reftable"),
                common.join("worktrees"),
            ] {
                let _ = watcher.unwatch(&path);
            }
        }
        self.watching_worktrees = false;
    }

    fn mark_root_missing(&mut self, watcher: &mut RecommendedWatcher, emit: bool) {
        let first_notice = !self.root_missing;
        if first_notice {
            // Release OS watch handles right away so a deleted directory does
            // not linger in Windows STATUS_DELETE_PENDING until unsubscribe.
            self.unwatch_missing_root(watcher);
            self.root_missing = true;
        }
        if first_notice || emit {
            self.emit_changed(vec![String::new()], Vec::new(), true);
        }
    }

    fn flush(&mut self, watcher: &mut RecommendedWatcher) {
        let pending = std::mem::take(&mut self.pending);
        let files_changed = pending.rescan || !pending.paths.is_empty();
        if !runner_core::app_paths::is_existing_dir(&self.root) {
            self.mark_root_missing(watcher, files_changed);
            return;
        }
        self.root_missing = false;
        if pending.rescan {
            self.emit_changed(vec![String::new()], Vec::new(), false);
        } else if !pending.paths.is_empty() {
            let mut folders = BTreeSet::new();
            for path in &pending.paths {
                folders.insert(
                    path.rsplit_once('/')
                        .map_or("", |(parent, _)| parent)
                        .to_owned(),
                );
                if runner_core::app_paths::is_existing_dir(&self.root.join(path)) {
                    folders.insert(path.clone());
                }
            }
            self.emit_changed(
                folders.into_iter().collect(),
                pending.paths.into_iter().collect(),
                false,
            );
        }
        if self.repo.is_some() && (files_changed || pending.git) {
            let status_changed = self.refresh_status(watcher, false);
            if pending.git_meta
                && !status_changed
                && runner_core::app_paths::is_existing_dir(&self.root)
            {
                self.events.emit(
                    FILES_STATUS_EVENT,
                    &FilesStatusChanged {
                        root: self.root.clone(),
                        status: self.status.clone(),
                    },
                );
            }
        }
    }

    fn emit_changed(&self, folders: Vec<String>, paths: Vec<String>, root_missing: bool) {
        self.events.emit(
            FILES_CHANGED_EVENT,
            &FilesChanged {
                root: self.root.clone(),
                folders,
                paths,
                root_missing,
            },
        );
    }

    fn run_status(&self, since: StatusSince) -> Option<GitStatus> {
        let (Some(git), Some(repo)) = (&self.git, &self.repo) else {
            return None;
        };
        self.status_runs.fetch_add(1, Ordering::SeqCst);
        self.runs
            .run(&self.root, since, || git.status(&self.root, &repo.prefix))
            .inspect_err(|error| log::warn!("files status of {}: {error}", self.root.display()))
            .ok()
    }

    /// Runs `git status` and reports it when it changed, or always on the
    /// first run. Returns whether it changed.
    fn refresh_status(&mut self, watcher: &mut RecommendedWatcher, first: bool) -> bool {
        // An event brought this here, so a run that began before it won't do.
        let Some(status) = self.run_status(StatusSince::Now) else {
            if !runner_core::app_paths::is_existing_dir(&self.root) {
                self.mark_root_missing(watcher, false);
            }
            return false;
        };
        let changed = status != self.status;
        #[cfg(target_os = "linux")]
        let ignored_changed = (&status.ignored, status.root_ignored)
            != (&self.status.ignored, self.status.root_ignored);
        self.status = status;
        if first || changed {
            self.events.emit(
                FILES_STATUS_EVENT,
                &FilesStatusChanged {
                    root: self.root.clone(),
                    status: self.status.clone(),
                },
            );
        }
        #[cfg(target_os = "linux")]
        if ignored_changed {
            self.watch_root(watcher);
        }
        changed
    }

    #[cfg(not(target_os = "linux"))]
    fn watch_root(&mut self, watcher: &mut RecommendedWatcher) {
        if let Err(error) = watcher.watch(&self.root, RecursiveMode::Recursive) {
            log::warn!("files watcher on {}: {error}", self.root.display());
        }
    }

    /// Watches every folder that is not ignored, and drops the watches of
    /// folders that became ignored.
    #[cfg(target_os = "linux")]
    fn watch_root(&mut self, watcher: &mut RecommendedWatcher) {
        if self.polling {
            return;
        }
        let wanted = self.folders_under(&self.root.clone());
        for gone in self
            .watched
            .difference(&wanted)
            .cloned()
            .collect::<Vec<_>>()
        {
            let _ = watcher.unwatch(&gone);
            self.watched.remove(&gone);
        }
        self.add_watches(watcher, wanted);
    }

    #[cfg(target_os = "linux")]
    fn folders_under(&self, start: &Path) -> BTreeSet<PathBuf> {
        let mut folders = BTreeSet::new();
        let mut stack = vec![start.to_path_buf()];
        while let Some(folder) = stack.pop() {
            match self.relative(&folder) {
                Some(relative) if !self.ignored(&relative) => {}
                _ => continue,
            }
            if let Ok(entries) = std::fs::read_dir(&folder) {
                for entry in entries.flatten() {
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        stack.push(entry.path());
                    }
                }
            }
            folders.insert(folder);
        }
        folders
    }

    #[cfg(target_os = "linux")]
    fn add_watches(&mut self, watcher: &mut RecommendedWatcher, folders: BTreeSet<PathBuf>) {
        for folder in folders {
            if self.watched.contains(&folder) {
                continue;
            }
            match watcher.watch(&folder, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.watched.insert(folder);
                }
                Err(error) if matches!(error.kind, notify::ErrorKind::MaxFilesWatch) => {
                    log::warn!(
                        "inotify watch limit reached under {}; polling its git status every {} s",
                        self.root.display(),
                        POLL.as_secs()
                    );
                    for folder in std::mem::take(&mut self.watched) {
                        let _ = watcher.unwatch(&folder);
                    }
                    self.polling = true;
                    return;
                }
                Err(error) => log::debug!("files watcher on {}: {error}", folder.display()),
            }
        }
    }

    /// Adds watches for a folder that appeared and forgets those of one
    /// that went away.
    #[cfg(target_os = "linux")]
    fn follow_folders(&mut self, watcher: &mut RecommendedWatcher, event: &Event, path: &Path) {
        if self.polling {
            return;
        }
        match event.kind {
            notify::EventKind::Create(_)
            | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                if std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) =>
            {
                let folders = self.folders_under(path);
                self.add_watches(watcher, folders);
            }
            notify::EventKind::Remove(_)
            | notify::EventKind::Modify(notify::event::ModifyKind::Name(_)) => {
                let gone = self
                    .watched
                    .iter()
                    .filter(|folder| folder.starts_with(path))
                    .cloned()
                    .collect::<Vec<_>>();
                for folder in gone {
                    let _ = watcher.unwatch(&folder);
                    self.watched.remove(&folder);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_watch(root: &Path) -> Watch {
        Watch {
            root_canonical: root.to_owned(),
            root: root.to_owned(),
            checkout_top: Default::default(),
            git: None,
            repo: None,
            git_dir_canonical: None,
            common_dir_canonical: None,
            status: GitStatus::default(),
            events: EventChannel::new(),
            runs: Default::default(),
            status_runs: Default::default(),
            pending: Pending::default(),
            watching_worktrees: false,
            worktree_dirs: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            watched: BTreeSet::new(),
            polling: false,
            root_missing: false,
            wsl: Default::default(),
            wsl_distro: None,
            wsl_dormant: false,
            wsl_active_initialized: false,
            wsl_lru: Default::default(),
            wsl_stamps: BTreeMap::new(),
        }
    }

    #[test]
    fn wsl_head_ref_requires_a_relative_git_ref() {
        assert_eq!(
            wsl_head_ref("ref: refs/heads/feat/wsl\n"),
            Some("refs/heads/feat/wsl")
        );
        for invalid in [
            "deadbeef",
            "ref: refs/../../other",
            r"ref: \\wsl$\Other\HEAD",
            r"ref: refs/heads/..\other",
        ] {
            assert_eq!(wsl_head_ref(invalid), None);
        }
    }

    #[test]
    fn wsl_git_metadata_keys_cannot_hide_real_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut watch = test_watch(dir.path());
        let name = "__git_index";
        // Native roots never populate the WSL LRU (MF-1).
        super::super::record_wsl_lru_entry(&watch.wsl_lru, dir.path(), name, None);
        assert!(watch.wsl_lru.lock().unwrap().is_empty());

        // Supply a WSL lexical key for the LRU while stamping the tempdir on disk.
        let wsl_root = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo");
        super::super::record_wsl_lru_entry(&watch.wsl_lru, wsl_root, name, None);
        let lru_key = super::super::wsl_lru_key(wsl_root).expect("WSL UNC root yields LRU key");
        std::fs::write(dir.path().join(name), "content").unwrap();
        let (folders, paths, git_changed) = watch.poll_wsl_stamps_with_lru_key(Some(&lru_key));
        assert_eq!(folders, [""]);
        assert_eq!(paths, [name]);
        assert!(!git_changed);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_link_to_a_folder_is_not_followed_out_of_the_root() {
        use notify::{event::CreateKind, EventKind};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(root.join("real/nested")).unwrap();
        std::fs::create_dir_all(outside.join("dataset/deep")).unwrap();
        let link = root.join("data");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        let mut watch = test_watch(&root);
        let mut watcher = notify::recommended_watcher(|_| {}).unwrap();
        let created = |path: &Path| {
            Event::new(EventKind::Create(CreateKind::Folder)).add_path(path.to_path_buf())
        };

        watch.follow_folders(&mut watcher, &created(&link), &link);
        assert!(watch.watched.is_empty(), "{:?}", watch.watched);

        let real = root.join("real");
        watch.follow_folders(&mut watcher, &created(&real), &real);
        assert_eq!(
            watch.watched,
            BTreeSet::from([real.clone(), real.join("nested")]),
            "a real folder is still followed"
        );
    }
}
