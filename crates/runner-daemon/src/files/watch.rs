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
use super::{PreparedWatch, StatusRuns, StatusSince, WatchReadiness};
use crate::error::{Error, Result};
use crate::events::EventChannel;

pub const DEBOUNCE: Duration = Duration::from_millis(200);
pub const MAX_WAIT: Duration = Duration::from_secs(2);
pub const POLL: Duration = Duration::from_secs(5);
pub(crate) const WINDOWS_SAFETY_POLL_MIN: Duration = Duration::from_secs(10);
pub(crate) const WINDOWS_SAFETY_POLL_MAX: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RefreshOutcome {
    Changed,
    Recovered,
    Unchanged,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlushPairing {
    None,
    Paired(u64),
    OnChangedOnly(u64),
    /// Like `OnChangedOnly`, except `Recovered` defers status emission to the
    /// caller so WSL polls can pair recovery with file-stamp changes when both
    /// occur in the same poll tick (or emit `flush_seq: None` on recovery alone).
    DeferRecovered(u64),
}

/// Adaptive safety-net poll schedule for native Windows roots where
/// `ReadDirectoryChangesW` is active: starts at `10 s`, doubles up to `60 s`
/// across quiet `Unchanged` polls, stays at `10 s` on transient `Failed`
/// polls, resets to `10 s` on event-driven `flush()` status or `Changed`/
/// `Recovered` polls, and pulls in to at most `now + 10 s` when ignored-folder
/// churn is observed (the `ReadDirectoryChangesW` overflow trigger).
#[derive(Clone, Debug)]
pub(crate) struct WindowsPollBackoff {
    interval: Duration,
    next_poll: Instant,
    ignored_churn_since_poll: bool,
}

impl WindowsPollBackoff {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            interval: WINDOWS_SAFETY_POLL_MIN,
            next_poll: now + WINDOWS_SAFETY_POLL_MIN,
            ignored_churn_since_poll: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn interval(&self) -> Duration {
        self.interval
    }

    pub(crate) fn next_poll(&self) -> Instant {
        self.next_poll
    }

    pub(crate) fn on_flush_status(&mut self, now: Instant) {
        self.interval = WINDOWS_SAFETY_POLL_MIN;
        self.next_poll = now + WINDOWS_SAFETY_POLL_MIN;
        self.ignored_churn_since_poll = false;
    }

    pub(crate) fn on_ignored_churn(&mut self, now: Instant) {
        self.ignored_churn_since_poll = true;
        self.interval = WINDOWS_SAFETY_POLL_MIN;
        self.next_poll = self.next_poll.min(now + WINDOWS_SAFETY_POLL_MIN);
    }

    pub(crate) fn on_poll_outcome(&mut self, outcome: RefreshOutcome, now: Instant) {
        let had_churn = std::mem::take(&mut self.ignored_churn_since_poll);
        match outcome {
            RefreshOutcome::Changed | RefreshOutcome::Recovered | RefreshOutcome::Failed => {
                self.interval = WINDOWS_SAFETY_POLL_MIN;
            }
            RefreshOutcome::Unchanged => {
                if had_churn {
                    self.interval = WINDOWS_SAFETY_POLL_MIN;
                } else {
                    self.interval = (self.interval * 2).min(WINDOWS_SAFETY_POLL_MAX);
                }
            }
        }
        self.next_poll = now + self.interval;
    }
}

struct SettleReadiness(Arc<WatchReadiness>);

impl Drop for SettleReadiness {
    fn drop(&mut self) {
        self.0.settle_on_drop();
    }
}

enum Message {
    Fs(notify::Result<Event>),
    Stop,
}

/// Keeps a root's watcher thread running; dropping it stops the thread.
pub struct RootWatch {
    tx: Sender<Message>,
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    status_runs: Arc<AtomicUsize>,
}

impl RootWatch {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn(
        watch_id: u64,
        root: PathBuf,
        prepared: PreparedWatch,
        checkout_top: Arc<Mutex<Option<PathBuf>>>,
        readiness: Arc<WatchReadiness>,
        events: EventChannel,
        runs: Arc<StatusRuns>,
        wsl: Arc<crate::wsl::WslService>,
        wsl_lru: super::WslWatchedLru,
    ) -> Result<Self> {
        let (tx, rx) = channel();
        let status_runs = Arc::new(AtomicUsize::new(0));
        let is_wsl = prepared.wsl_distro.is_some();
        let watch = Watch {
            watch_id,
            next_flush_seq: 0,
            root,
            root_canonical: prepared.root_canonical,
            checkout_top,
            readiness,
            git: prepared.git,
            repo: prepared.repo,
            git_dir_canonical: None,
            common_dir_canonical: None,
            status: GitStatus::default(),
            last_status_failed: false,
            events,
            runs,
            status_runs: status_runs.clone(),
            pending: Pending::default(),
            watching_worktrees: false,
            worktree_dirs: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            watched: BTreeSet::new(),
            polling: is_wsl,
            windows_safety_poll: cfg!(windows) && !is_wsl,
            windows_backoff: WindowsPollBackoff::new(Instant::now()),
            root_missing: false,
            wsl,
            wsl_distro: prepared.wsl_distro,
            wsl_dormant: prepared.wsl_dormant,
            wsl_active_initialized: false,
            wsl_lru,
            wsl_stamps: BTreeMap::new(),
        };
        let notify_tx = tx.clone();
        #[cfg(test)]
        let git_recorder = super::git::current_git_recorder();
        std::thread::Builder::new()
            .name("files-watch".into())
            .spawn(move || {
                #[cfg(test)]
                super::git::with_git_recorder(git_recorder, || watch.run(notify_tx, rx));
                #[cfg(not(test))]
                watch.run(notify_tx, rx);
            })
            .map_err(|error| Error::msg(format!("spawn files watcher: {error}")))?;
        Ok(Self { tx, status_runs })
    }

    #[cfg(any(test, feature = "test-support"))]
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
    watch_id: u64,
    next_flush_seq: u64,
    root: PathBuf,
    root_canonical: PathBuf,
    checkout_top: Arc<Mutex<Option<PathBuf>>>,
    readiness: Arc<WatchReadiness>,
    git: Option<Git>,
    repo: Option<RepoPaths>,
    git_dir_canonical: Option<PathBuf>,
    common_dir_canonical: Option<PathBuf>,
    status: GitStatus,
    last_status_failed: bool,
    events: EventChannel,
    runs: Arc<StatusRuns>,
    status_runs: Arc<AtomicUsize>,
    pending: Pending,
    watching_worktrees: bool,
    worktree_dirs: BTreeMap<OsString, (Option<EntryStamp>, Option<EntryStamp>)>,
    #[cfg(target_os = "linux")]
    watched: BTreeSet<PathBuf>,
    /// Primary polling every [`POLL`] (WSL2 and Linux inotify watch-limit fallback).
    polling: bool,
    /// Native Windows safety-net polling with quiet-poll backoff.
    windows_safety_poll: bool,
    windows_backoff: WindowsPollBackoff,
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
    fn next_flush_seq(&mut self) -> u64 {
        self.next_flush_seq += 1;
        self.next_flush_seq
    }

    fn run(mut self, notify_tx: Sender<Message>, rx: Receiver<Message>) {
        let _settle = SettleReadiness(Arc::clone(&self.readiness));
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
        if let Some(Ok(status)) = self.run_status(StatusSince::Running) {
            self.status = status;
        }
        self.watch_root(&mut watcher);
        self.readiness.mark_watches_installed();
        if self.repo.is_some() {
            self.refresh_status(&mut watcher, true, FlushPairing::None);
        } else {
            self.readiness
                .settle_initial(Some(Ok(Arc::new(GitStatus::default()))));
        }
        let mut next_poll = Instant::now() + POLL;
        self.windows_backoff = WindowsPollBackoff::new(Instant::now());
        loop {
            let now = Instant::now();
            let mut wake = self.pending.due().unwrap_or(now + IDLE);
            if self.polling {
                wake = wake.min(next_poll);
            }
            if self.windows_safety_poll && self.repo.is_some() {
                wake = wake.min(self.windows_backoff.next_poll());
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
                if self.repo.is_some() && !self.root_missing {
                    let poll_seq = self.next_flush_seq();
                    if self.refresh_status(
                        &mut watcher,
                        false,
                        FlushPairing::OnChangedOnly(poll_seq),
                    ) == RefreshOutcome::Changed
                    {
                        self.emit_changed(vec![String::new()], Vec::new(), false, Some(poll_seq));
                    }
                }
            }
            if self.windows_safety_poll
                && self.repo.is_some()
                && self.windows_backoff.next_poll() <= Instant::now()
            {
                let outcome = if !self.root_missing {
                    let poll_seq = self.next_flush_seq();
                    let outcome = self.refresh_status(
                        &mut watcher,
                        false,
                        FlushPairing::OnChangedOnly(poll_seq),
                    );
                    if outcome == RefreshOutcome::Changed {
                        self.emit_changed(vec![String::new()], Vec::new(), false, Some(poll_seq));
                    }
                    outcome
                } else {
                    RefreshOutcome::Unchanged
                };
                self.windows_backoff
                    .on_poll_outcome(outcome, Instant::now());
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
            let initialized = self.init_wsl_active(true);
            self.wsl_active_initialized = initialized;
            if !initialized {
                // Root missing: settle readiness with `latest_status = None` so
                // `files_watched_status` falls back to `status()` and reports
                // the missing-folder error instead of stranding waiters.
                self.readiness.settle_initial(None);
            }
        } else {
            self.wsl_dormant = true;
            self.wsl_active_initialized = false;
            self.readiness
                .settle_initial(Some(Ok(Arc::new(GitStatus::default()))));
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
                    self.emit_changed(vec![String::new()], Vec::new(), false, None);
                }
                continue;
            }
            if self.wsl_dormant || !self.wsl_active_initialized {
                let was_dormant = self.wsl_dormant;
                self.wsl_dormant = false;
                let initialized = self.init_wsl_active(true);
                self.wsl_active_initialized = initialized;
                if initialized || was_dormant {
                    self.emit_changed(vec![String::new()], Vec::new(), false, None);
                }
                continue;
            }
            if !runner_core::app_paths::is_existing_dir(&self.root) {
                if !self.root_missing {
                    self.root_missing = true;
                    self.reset_wsl_active_state();
                    self.emit_changed(vec![String::new()], Vec::new(), true, None);
                }
                continue;
            }
            self.root_missing = false;
            let poll_seq = self.next_flush_seq();
            let status_outcome = if self.repo.is_some() {
                self.refresh_wsl_status(false, FlushPairing::DeferRecovered(poll_seq))
            } else {
                RefreshOutcome::Unchanged
            };
            let (changed_folders, changed_paths, git_meta_changed) = self.poll_wsl_stamps();
            self.emit_wsl_poll_events(
                poll_seq,
                status_outcome,
                changed_folders,
                changed_paths,
                git_meta_changed,
            );
        }
    }

    fn emit_wsl_poll_events(
        &mut self,
        poll_seq: u64,
        status_outcome: RefreshOutcome,
        changed_folders: Vec<String>,
        changed_paths: Vec<String>,
        git_meta_changed: bool,
    ) {
        match status_outcome {
            RefreshOutcome::Changed => {
                // Pass empty `paths` on status changes so `FilesView` rescans
                // all expanded folders and `UnifiedViewer` reloads open tabs,
                // matching host polling.
                self.emit_changed(vec![String::new()], Vec::new(), false, Some(poll_seq));
            }
            RefreshOutcome::Unchanged => {
                let has_file_changes = !changed_folders.is_empty() || !changed_paths.is_empty();
                let emit_git_meta = git_meta_changed && self.repo.is_some();
                let pair_seq = (has_file_changes && emit_git_meta).then(|| self.next_flush_seq());
                if has_file_changes {
                    self.emit_changed(changed_folders, changed_paths, false, pair_seq);
                }
                if emit_git_meta {
                    self.emit_status(pair_seq, false);
                }
            }
            RefreshOutcome::Recovered => {
                let has_file_changes = !changed_folders.is_empty() || !changed_paths.is_empty();
                let pair_seq = has_file_changes.then_some(poll_seq);
                self.emit_status(pair_seq, false);
                if has_file_changes {
                    self.emit_changed(changed_folders, changed_paths, false, pair_seq);
                }
            }
            RefreshOutcome::Failed => {
                if !changed_folders.is_empty() || !changed_paths.is_empty() {
                    self.emit_changed(changed_folders, changed_paths, false, None);
                }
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
        self.last_status_failed = false;
        self.readiness
            .update_latest_status(Ok(Arc::new(GitStatus::default())));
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
        if self.repo.is_none() {
            self.repo = self.git.as_ref().and_then(|git| git.rev_parse(&self.root));
        }
        if let Ok(mut top) = self.checkout_top.lock() {
            *top = self.repo.as_ref().map(|repo| repo.top.clone());
        }
        if self.repo.is_some() {
            self.refresh_wsl_status(emit_first_status, FlushPairing::None);
        } else if emit_first_status {
            self.readiness
                .settle_initial(Some(Ok(Arc::new(GitStatus::default()))));
        }
        self.wsl_stamps = self.snapshot_wsl_stamps().0;
        true
    }

    fn refresh_wsl_status(&mut self, first: bool, pairing: FlushPairing) -> RefreshOutcome {
        let Some(result) = self.run_status(StatusSince::Now) else {
            if first {
                self.readiness
                    .settle_initial(Some(Ok(Arc::new(GitStatus::default()))));
            }
            return RefreshOutcome::Unchanged;
        };
        match result {
            Ok(status) => {
                let changed = status != self.status;
                let recovered = !first && std::mem::take(&mut self.last_status_failed);
                let arc_status = Arc::new(status.clone());
                self.status = status;
                if first {
                    self.last_status_failed = false;
                    self.readiness.settle_initial(Some(Ok(arc_status)));
                    self.emit_status(None, true);
                } else {
                    self.readiness.update_latest_status(Ok(arc_status));
                    if changed {
                        let flush_seq = match pairing {
                            FlushPairing::None => None,
                            FlushPairing::Paired(seq)
                            | FlushPairing::OnChangedOnly(seq)
                            | FlushPairing::DeferRecovered(seq) => Some(seq),
                        };
                        self.emit_status(flush_seq, false);
                    } else if recovered {
                        match pairing {
                            FlushPairing::Paired(seq) => self.emit_status(Some(seq), false),
                            FlushPairing::None | FlushPairing::OnChangedOnly(_) => {
                                self.emit_status(None, false);
                            }
                            FlushPairing::DeferRecovered(_) => {}
                        }
                    }
                }
                if changed {
                    RefreshOutcome::Changed
                } else if recovered {
                    RefreshOutcome::Recovered
                } else {
                    RefreshOutcome::Unchanged
                }
            }
            Err(error) => {
                self.last_status_failed = true;
                let message = error.to_string();
                if first {
                    self.readiness.settle_initial(Some(Err(message)));
                } else {
                    self.readiness.update_latest_status(Err(message));
                }
                RefreshOutcome::Failed
            }
        }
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
    fn git_file(
        &mut self,
        watcher: &mut RecommendedWatcher,
        event: &Event,
        path: &Path,
    ) -> Option<GitFileChange> {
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
            {
                return Some(GitFileChange::Metadata);
            }
            if (common.starts_with("refs/heads") || common.starts_with("refs/remotes")) && not_lock
            {
                // Ignore non-rename Modify events on ref directories (`refs/heads`,
                // `refs/remotes`, or an existing nested namespace directory): NTFS
                // defers directory timestamp updates on ref deletes/packs until the
                // watcher's own `git status` reads refs, causing a duplicate refresh.
                // Keep `Create` (Linux inotify new-subdir race), `Remove`, renames,
                // and `need_rescan()` events.
                let non_rename_modify = !event.need_rescan()
                    && matches!(
                        event.kind,
                        notify::EventKind::Modify(kind)
                            if !matches!(kind, notify::event::ModifyKind::Name(_))
                    );
                if non_rename_modify
                    && (common == Path::new("refs/heads")
                        || common == Path::new("refs/remotes")
                        || std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()))
                {
                    return Some(GitFileChange::Ignored);
                }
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
            if let Some(git_change) = self.git_file(watcher, &event, path) {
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
        if dropped && self.windows_safety_poll {
            self.windows_backoff.on_ignored_churn(Instant::now());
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
            self.readiness.clear_latest_status();
        }
        if first_notice || emit {
            self.emit_changed(vec![String::new()], Vec::new(), true, None);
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
        let flush_seq = files_changed.then(|| self.next_flush_seq());
        if pending.rescan {
            self.emit_changed(vec![String::new()], Vec::new(), false, flush_seq);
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
                flush_seq,
            );
        }
        if self.repo.is_some() && (files_changed || pending.git) {
            let outcome = self.refresh_status(
                watcher,
                false,
                flush_seq.map_or(FlushPairing::None, FlushPairing::Paired),
            );
            if self.windows_safety_poll {
                self.windows_backoff.on_flush_status(Instant::now());
            }
            if pending.git_meta
                && outcome == RefreshOutcome::Unchanged
                && runner_core::app_paths::is_existing_dir(&self.root)
            {
                self.emit_status(flush_seq, false);
            }
        }
    }

    fn emit_changed(
        &self,
        folders: Vec<String>,
        paths: Vec<String>,
        root_missing: bool,
        flush_seq: Option<u64>,
    ) {
        self.events.emit(
            FILES_CHANGED_EVENT,
            &FilesChanged {
                root: self.root.clone(),
                folders,
                paths,
                root_missing,
                watch_id: self.watch_id,
                flush_seq,
            },
        );
    }

    fn emit_status(&self, flush_seq: Option<u64>, initial: bool) {
        self.events.emit(
            FILES_STATUS_EVENT,
            &FilesStatusChanged {
                root: self.root.clone(),
                status: self.status.clone(),
                watch_id: self.watch_id,
                flush_seq,
                initial,
            },
        );
    }

    fn run_status(&self, since: StatusSince) -> Option<Result<GitStatus>> {
        let (Some(git), Some(repo)) = (&self.git, &self.repo) else {
            return None;
        };
        self.status_runs.fetch_add(1, Ordering::SeqCst);
        Some(
            self.runs
                .run(&self.root, since, || git.status(&self.root, &repo.prefix))
                .inspect_err(|error| {
                    log::warn!("files status of {}: {error}", self.root.display())
                }),
        )
    }

    /// Runs `git status` and reports it when it changed, recovered from an
    /// earlier error, or always on the first successful run.
    fn refresh_status(
        &mut self,
        watcher: &mut RecommendedWatcher,
        first: bool,
        pairing: FlushPairing,
    ) -> RefreshOutcome {
        // An event brought this here, so a run that began before it won't do.
        let Some(result) = self.run_status(StatusSince::Now) else {
            if first {
                self.readiness
                    .settle_initial(Some(Ok(Arc::new(GitStatus::default()))));
            }
            if !runner_core::app_paths::is_existing_dir(&self.root) {
                self.mark_root_missing(watcher, false);
            }
            return RefreshOutcome::Unchanged;
        };
        match result {
            Ok(status) => {
                let changed = status != self.status;
                let recovered = !first && std::mem::take(&mut self.last_status_failed);
                #[cfg(target_os = "linux")]
                let ignored_changed = (&status.ignored, status.root_ignored)
                    != (&self.status.ignored, self.status.root_ignored);
                let arc_status = Arc::new(status.clone());
                self.status = status;
                if first {
                    self.last_status_failed = false;
                    self.readiness.settle_initial(Some(Ok(arc_status)));
                    self.emit_status(None, true);
                } else {
                    self.readiness.update_latest_status(Ok(arc_status));
                    if changed {
                        let flush_seq = match pairing {
                            FlushPairing::None => None,
                            FlushPairing::Paired(seq)
                            | FlushPairing::OnChangedOnly(seq)
                            | FlushPairing::DeferRecovered(seq) => Some(seq),
                        };
                        self.emit_status(flush_seq, false);
                    } else if recovered {
                        match pairing {
                            FlushPairing::Paired(seq) => self.emit_status(Some(seq), false),
                            FlushPairing::None | FlushPairing::OnChangedOnly(_) => {
                                self.emit_status(None, false);
                            }
                            FlushPairing::DeferRecovered(_) => {}
                        }
                    }
                }
                #[cfg(target_os = "linux")]
                if ignored_changed {
                    self.watch_root(watcher);
                }
                if changed {
                    RefreshOutcome::Changed
                } else if recovered {
                    RefreshOutcome::Recovered
                } else {
                    RefreshOutcome::Unchanged
                }
            }
            Err(error) => {
                self.last_status_failed = true;
                let message = error.to_string();
                if first {
                    self.readiness.settle_initial(Some(Err(message)));
                } else {
                    self.readiness.update_latest_status(Err(message));
                }
                if !runner_core::app_paths::is_existing_dir(&self.root) {
                    self.mark_root_missing(watcher, false);
                }
                RefreshOutcome::Failed
            }
        }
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
            watch_id: 1,
            next_flush_seq: 0,
            root_canonical: root.to_owned(),
            root: root.to_owned(),
            checkout_top: Default::default(),
            readiness: Default::default(),
            git: None,
            repo: None,
            git_dir_canonical: None,
            common_dir_canonical: None,
            status: GitStatus::default(),
            last_status_failed: false,
            events: EventChannel::new(),
            runs: Default::default(),
            status_runs: Default::default(),
            pending: Pending::default(),
            watching_worktrees: false,
            worktree_dirs: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            watched: BTreeSet::new(),
            polling: false,
            windows_safety_poll: false,
            windows_backoff: WindowsPollBackoff::new(Instant::now()),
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

    #[test]
    fn windows_poll_backoff_transitions_match_spec() {
        let t0 = Instant::now();
        let mut backoff = WindowsPollBackoff::new(t0);
        assert_eq!(backoff.interval(), Duration::from_secs(10));
        assert_eq!(backoff.next_poll(), t0 + Duration::from_secs(10));

        // Quiet Unchanged polls double 10 s -> 20 s -> 40 s -> 60 s cap and hold at 60 s.
        let t1 = t0 + Duration::from_secs(10);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t1);
        assert_eq!(backoff.interval(), Duration::from_secs(20));
        assert_eq!(backoff.next_poll(), t1 + Duration::from_secs(20));

        let t2 = t1 + Duration::from_secs(20);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t2);
        assert_eq!(backoff.interval(), Duration::from_secs(40));
        assert_eq!(backoff.next_poll(), t2 + Duration::from_secs(40));

        let t3 = t2 + Duration::from_secs(40);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t3);
        assert_eq!(backoff.interval(), Duration::from_secs(60));
        assert_eq!(backoff.next_poll(), t3 + Duration::from_secs(60));

        let t4 = t3 + Duration::from_secs(60);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t4);
        assert_eq!(backoff.interval(), Duration::from_secs(60));
        assert_eq!(backoff.next_poll(), t4 + Duration::from_secs(60));

        // Ignored-folder churn pulls a distant next_poll in to now + 10 s and
        // prevents the very next Unchanged poll from doubling back to 20 s.
        let t_churn = t4 + Duration::from_secs(5);
        backoff.on_ignored_churn(t_churn);
        assert_eq!(backoff.interval(), Duration::from_secs(10));
        assert_eq!(backoff.next_poll(), t_churn + Duration::from_secs(10));

        // A second churn right before the pulled-in deadline does not push it out.
        let t_churn2 = t_churn + Duration::from_secs(8);
        backoff.on_ignored_churn(t_churn2);
        assert_eq!(backoff.next_poll(), t_churn + Duration::from_secs(10));

        let t5 = t_churn + Duration::from_secs(10);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t5);
        assert_eq!(backoff.interval(), Duration::from_secs(10));
        assert_eq!(backoff.next_poll(), t5 + Duration::from_secs(10));

        // Subsequent quiet Unchanged resumes doubling.
        let t6 = t5 + Duration::from_secs(10);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t6);
        assert_eq!(backoff.interval(), Duration::from_secs(20));

        // Event-driven flush() resets interval and pushes next_poll to now + 10 s.
        let t_flush = t6 + Duration::from_secs(3);
        backoff.on_flush_status(t_flush);
        assert_eq!(backoff.interval(), Duration::from_secs(10));
        assert_eq!(backoff.next_poll(), t_flush + Duration::from_secs(10));

        // Back off to 20 s, then verify Changed resets to 10 s.
        let t7 = t_flush + Duration::from_secs(10);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t7);
        assert_eq!(backoff.interval(), Duration::from_secs(20));
        let t8 = t7 + Duration::from_secs(20);
        backoff.on_poll_outcome(RefreshOutcome::Changed, t8);
        assert_eq!(backoff.interval(), Duration::from_secs(10));
        assert_eq!(backoff.next_poll(), t8 + Duration::from_secs(10));

        // Failed never backs off (stays at 10 s, and resets from backed-off 20 s to 10 s).
        let t9 = t8 + Duration::from_secs(10);
        backoff.on_poll_outcome(RefreshOutcome::Failed, t9);
        assert_eq!(backoff.interval(), Duration::from_secs(10));
        assert_eq!(backoff.next_poll(), t9 + Duration::from_secs(10));

        let t10 = t9 + Duration::from_secs(10);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t10);
        assert_eq!(backoff.interval(), Duration::from_secs(20));
        let t11 = t10 + Duration::from_secs(20);
        backoff.on_poll_outcome(RefreshOutcome::Failed, t11);
        assert_eq!(backoff.interval(), Duration::from_secs(10));

        // Recovered also resets to 10 s.
        let t12 = t11 + Duration::from_secs(10);
        backoff.on_poll_outcome(RefreshOutcome::Unchanged, t12);
        assert_eq!(backoff.interval(), Duration::from_secs(20));
        let t13 = t12 + Duration::from_secs(20);
        backoff.on_poll_outcome(RefreshOutcome::Recovered, t13);
        assert_eq!(backoff.interval(), Duration::from_secs(10));
        assert_eq!(backoff.next_poll(), t13 + Duration::from_secs(10));
    }

    #[test]
    fn wsl_poll_recovery_pairs_with_stamp_changes_and_stays_unpaired_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut watch = test_watch(dir.path());
        watch.watch_id = 17;
        let mut rx = watch.events.subscribe();

        // 1. Recovery + file stamp changes share the same (watch_id, Some(poll_seq)).
        watch.emit_wsl_poll_events(
            5,
            RefreshOutcome::Recovered,
            vec![String::new()],
            vec!["a.txt".into()],
            false,
        );
        let ev1 = rx.try_recv().expect("status event");
        let ev2 = rx.try_recv().expect("changed event");
        assert_eq!(ev1.name, FILES_STATUS_EVENT);
        assert_eq!(ev2.name, FILES_CHANGED_EVENT);
        let status: FilesStatusChanged = serde_json::from_value(ev1.payload).unwrap();
        let changed: FilesChanged = serde_json::from_value(ev2.payload).unwrap();
        assert_eq!(status.watch_id, 17);
        assert_eq!(changed.watch_id, 17);
        assert_eq!(status.flush_seq, Some(5));
        assert_eq!(changed.flush_seq, Some(5));
        assert!(!status.initial);

        // 2. Recovery alone (no file stamp changes) emits flush_seq: None and no Changed event.
        watch.emit_wsl_poll_events(6, RefreshOutcome::Recovered, Vec::new(), Vec::new(), false);
        let ev3 = rx.try_recv().expect("recovery-only status event");
        assert!(rx.try_recv().is_err(), "must not emit FilesChanged");
        assert_eq!(ev3.name, FILES_STATUS_EVENT);
        let solo: FilesStatusChanged = serde_json::from_value(ev3.payload).unwrap();
        assert_eq!(solo.watch_id, 17);
        assert_eq!(solo.flush_seq, None);
    }

    #[test]
    fn git_file_ignores_ref_dir_modifies_but_keeps_ref_files_creates_and_rescans() {
        use notify::event::{
            CreateKind, DataChange, Flag, MetadataKind, ModifyKind, RemoveKind, RenameMode,
        };
        use notify::EventKind;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git_dir = root.join(".git");
        let heads = git_dir.join("refs/heads");
        let feat_dir = heads.join("feat");
        let remotes = git_dir.join("refs/remotes");
        let origin_dir = remotes.join("origin");
        std::fs::create_dir_all(&feat_dir).unwrap();
        std::fs::create_dir_all(&origin_dir).unwrap();
        let main_ref = heads.join("main");
        let feat_ref = feat_dir.join("x");
        let origin_main = origin_dir.join("main");
        std::fs::write(&main_ref, "0123456789abcdef\n").unwrap();
        std::fs::write(&feat_ref, "0123456789abcdef\n").unwrap();
        std::fs::write(&origin_main, "0123456789abcdef\n").unwrap();

        let mut watch = test_watch(root);
        watch.repo = Some(RepoPaths {
            top: root.to_path_buf(),
            git_dir: git_dir.clone(),
            common_dir: git_dir.clone(),
            prefix: String::new(),
        });
        watch.git_dir_canonical = git_dir.canonicalize().ok();
        watch.common_dir_canonical = watch.git_dir_canonical.clone();
        let mut watcher = notify::recommended_watcher(|_| {}).unwrap();

        let classify =
            |watch: &mut Watch, watcher: &mut RecommendedWatcher, event: Event, path: &Path| {
                watch.git_file(watcher, &event, path)
            };

        // Non-rename Modify events on ref container and namespace directories are ignored
        // (prevents Windows NTFS deferred `MODIFIED .git\refs\heads` duplicate refreshes).
        for dir_path in [&heads, &remotes, &feat_dir, &origin_dir] {
            for kind in [
                EventKind::Modify(ModifyKind::Any),
                EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
                EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                EventKind::Modify(ModifyKind::Other),
            ] {
                assert_eq!(
                    classify(&mut watch, &mut watcher, Event::new(kind), dir_path),
                    Some(GitFileChange::Ignored),
                    "dir={} kind={kind:?}",
                    dir_path.display()
                );
            }
        }

        // Rescan flags on ref directories are never dropped (e.g. macOS FSEvents MUST_SCAN_SUBDIRS).
        for dir_path in [&heads, &remotes, &feat_dir, &origin_dir] {
            let rescan = Event::new(EventKind::Modify(ModifyKind::Any)).set_flag(Flag::Rescan);
            assert_eq!(
                classify(&mut watch, &mut watcher, rescan, dir_path),
                Some(GitFileChange::Metadata),
                "rescan on {}",
                dir_path.display()
            );
        }

        // Create (Linux inotify new-subdir race), Remove, and Name renames on ref dirs stay Metadata.
        for dir_path in [&remotes, &feat_dir, &origin_dir] {
            for kind in [
                EventKind::Create(CreateKind::Folder),
                EventKind::Remove(RemoveKind::Folder),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ] {
                assert_eq!(
                    classify(&mut watch, &mut watcher, Event::new(kind), dir_path),
                    Some(GitFileChange::Metadata),
                    "dir={} kind={kind:?}",
                    dir_path.display()
                );
            }
        }

        // Ref files (existing or already-deleted) remain Metadata across all event kinds.
        let deleted_ref = heads.join("qa-base");
        for ref_path in [&main_ref, &feat_ref, &origin_main, &deleted_ref] {
            for kind in [
                EventKind::Create(CreateKind::File),
                EventKind::Modify(ModifyKind::Any),
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
                EventKind::Remove(RemoveKind::Any),
            ] {
                assert_eq!(
                    classify(&mut watch, &mut watcher, Event::new(kind), ref_path),
                    Some(GitFileChange::Metadata),
                    "ref={} kind={kind:?}",
                    ref_path.display()
                );
            }
        }

        // Lock files remain Ignored; HEAD/packed-refs/config remain Metadata; index remains StatusOnly.
        assert_eq!(
            classify(
                &mut watch,
                &mut watcher,
                Event::new(EventKind::Create(CreateKind::File)),
                &heads.join("qa-base.lock"),
            ),
            Some(GitFileChange::Ignored)
        );
        assert_eq!(
            classify(
                &mut watch,
                &mut watcher,
                Event::new(EventKind::Modify(ModifyKind::Any)),
                &git_dir.join("HEAD"),
            ),
            Some(GitFileChange::Metadata)
        );
        assert_eq!(
            classify(
                &mut watch,
                &mut watcher,
                Event::new(EventKind::Modify(ModifyKind::Any)),
                &git_dir.join("index"),
            ),
            Some(GitFileChange::StatusOnly)
        );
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
