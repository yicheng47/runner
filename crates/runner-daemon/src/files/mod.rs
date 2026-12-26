//! The Files view's service (#634): roots, listings, git status, worktrees,
//! reading and watching, all behind client-protocol requests so a remote
//! client can later be served the same way. Every path a client sends is a
//! root plus a path inside it, checked by [`fs::resolve`].

pub mod changes;
pub mod fs;
pub mod git;
pub mod path_lookup;
pub mod root;
pub mod watch;
pub mod worktree;
pub(crate) use path_lookup::PathLookupGate;
pub(crate) use worktree::{worktree_checkout, worktree_remove};

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};

use runner_core::protocol::files::{
    DirEntry, FileContent, FileIndex, FileStamp, FilesRootOutcome, FilesSubject, GitStatus,
    IndexBudget, WorktreeEntry,
};
use rusqlite::Connection;

use crate::error::{Error, Result};
use crate::events::EventChannel;
use crate::runtime_status::SharedShellEnv;
use git::Git;

/// The last git status per root, from `files_status` or the root's watcher,
/// which marks ignored entries in listings.
pub type StatusCache = Arc<Mutex<HashMap<PathBuf, Arc<GitStatus>>>>;
const STATUS_CACHE_LIMIT: usize = 64;

fn remember(cache: &StatusCache, root: &Path, status: &GitStatus) {
    let mut cache = cache.lock().unwrap();
    if cache.len() >= STATUS_CACHE_LIMIT && !cache.contains_key(root) {
        cache.clear();
    }
    cache.insert(root.to_path_buf(), Arc::new(status.clone()));
}

/// Which run of `git status` a caller can use.
#[derive(Clone, Copy)]
pub enum StatusSince {
    /// The one running now, if any: a view asking for the status, which the
    /// root's watcher corrects if something changes after that run began.
    Running,
    /// One that starts after this call, so it sees every change made before
    /// it, as the watcher needs.
    Now,
}

/// One `git status` at a time per root. Callers that arrive while one runs
/// wait for it or for the next, which they all share, so a slow status never
/// piles up however often a view asks, and there is at most one more to come.
#[derive(Default)]
pub struct StatusRuns {
    roots: Mutex<HashMap<PathBuf, RootRuns>>,
    finished: Condvar,
    cache: StatusCache,
}

#[derive(Default)]
struct RootRuns {
    started: u64,
    finished: u64,
    running: bool,
    waiting: usize,
    /// The latest finished run's result, kept only for those waiting.
    last: Option<std::result::Result<Arc<GitStatus>, String>>,
}

impl StatusRuns {
    fn cached(&self, root: &Path) -> Option<Arc<GitStatus>> {
        self.cache.lock().unwrap().get(root).cloned()
    }

    /// Runs `run`, or shares a run per `since`, and remembers what it finds.
    fn run(
        &self,
        root: &Path,
        since: StatusSince,
        run: impl FnOnce() -> Result<GitStatus>,
    ) -> Result<GitStatus> {
        let mut roots = self.roots.lock().unwrap();
        let state = roots.entry(root.to_path_buf()).or_default();
        let wanted = match since {
            StatusSince::Running if state.running => state.started,
            _ => state.started + 1,
        };
        state.waiting += 1;
        loop {
            let state = roots
                .get_mut(root)
                .expect("a waiter keeps its root's entry");
            if state.finished >= wanted {
                state.waiting -= 1;
                let result = state.last.clone().expect("finished while waited for");
                if state.waiting == 0 {
                    state.last = None;
                    if !state.running {
                        roots.remove(root);
                    }
                }
                return result.map(Arc::unwrap_or_clone).map_err(Error::msg);
            }
            if !state.running {
                state.running = true;
                state.started += 1;
                state.waiting -= 1;
                let mut finish = FinishRun {
                    runs: self,
                    root,
                    number: state.started,
                    result: None,
                };
                drop(roots);
                let result = run()
                    .map(|status| {
                        remember(&self.cache, root, &status);
                        Arc::new(status)
                    })
                    .map_err(|error| error.to_string());
                finish.result = Some(result.clone());
                drop(finish);
                return result.map(Arc::unwrap_or_clone).map_err(Error::msg);
            }
            roots = self.finished.wait(roots).unwrap();
        }
    }
}

/// Ends a run and wakes those waiting, however the run ended.
struct FinishRun<'a> {
    runs: &'a StatusRuns,
    root: &'a Path,
    number: u64,
    result: Option<std::result::Result<Arc<GitStatus>, String>>,
}

impl Drop for FinishRun<'_> {
    fn drop(&mut self) {
        let mut roots = self.runs.roots.lock().unwrap();
        let state = roots
            .get_mut(self.root)
            .expect("a running root keeps its entry");
        state.running = false;
        state.finished = self.number;
        if state.waiting == 0 {
            roots.remove(self.root);
        } else {
            let ended_early = || Err("git status ended early".to_owned());
            state.last = Some(self.result.take().unwrap_or_else(ended_early));
        }
        self.runs.finished.notify_all();
    }
}

/// Maximum number of recently listed/read relative paths tracked per watched
/// WSL2 root for bounded poll-driven live refresh (never walking the repo over
/// 9P, #988).
pub(crate) const WSL_WATCH_LRU_LIMIT: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WslPathStamp {
    pub(crate) modified: Option<std::time::SystemTime>,
    pub(crate) len: u64,
    pub(crate) is_dir: bool,
}

pub(crate) fn wsl_path_stamp(path: &Path) -> Option<WslPathStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(WslPathStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
        is_dir: meta.is_dir(),
    })
}

pub(crate) type WslWatchedLru =
    Arc<Mutex<HashMap<PathBuf, VecDeque<(String, Option<WslPathStamp>)>>>>;

/// Canonical lexical key for `WslWatchedLru` so trailing slashes, distro casing,
/// or legacy `\\wsl$\` vs `\\wsl.localhost\` variants all map to the same root
/// across platforms while preserving case-sensitive Linux paths.
///
/// Returns `None` for non-WSL roots without touching the filesystem (#988 MF-1).
pub(crate) fn wsl_lru_key(root: &Path) -> Option<PathBuf> {
    let unc = runner_core::wsl_paths::parse_wsl_unc(&root.to_string_lossy())?;
    Some(PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(
        &unc.distro.to_ascii_lowercase(),
        &unc.linux_path,
    )))
}

/// Records a relative path access against a watched WSL2 root along with its
/// current stamp baseline, evicting the least-recently accessed entry once the
/// root hits [`WSL_WATCH_LRU_LIMIT`].
fn record_wsl_lru_entry(
    lru: &WslWatchedLru,
    root: &Path,
    relative: &str,
    baseline: Option<WslPathStamp>,
) {
    let Some(key) = wsl_lru_key(root) else {
        return;
    };
    let trimmed = relative.trim_matches('/');
    let mut map = lru.lock().unwrap();
    let queue = map.entry(key).or_default();
    if let Some(pos) = queue.iter().position(|(existing, _)| existing == trimmed) {
        queue.remove(pos);
    }
    queue.push_back((trimmed.to_owned(), baseline));
    while queue.len() > WSL_WATCH_LRU_LIMIT {
        queue.pop_front();
    }
}

/// Tracks a root watcher's OS-watch installation and initial `git status`
/// settling so client `files_watch` can wait outside `ConnectionWindows::owners`
/// and `files_watched_status` can reuse the watcher's status without running a
/// duplicate `git status`.
#[derive(Default)]
pub struct WatchReadiness {
    state: Mutex<WatchReadinessState>,
    changed: Condvar,
}

#[derive(Default)]
struct WatchReadinessState {
    watches_installed: bool,
    initial_settled: bool,
    latest_status: Option<std::result::Result<Arc<GitStatus>, String>>,
}

impl WatchReadiness {
    pub fn wait_watches_installed(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        while !state.watches_installed {
            state = self.changed.wait(state).unwrap_or_else(|p| p.into_inner());
        }
    }

    pub(crate) fn mark_watches_installed(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if !state.watches_installed {
            state.watches_installed = true;
            self.changed.notify_all();
        }
    }

    pub(crate) fn settle_initial(
        &self,
        status: Option<std::result::Result<Arc<GitStatus>, String>>,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.watches_installed = true;
        state.initial_settled = true;
        state.latest_status = status;
        self.changed.notify_all();
    }

    pub(crate) fn update_latest_status(&self, status: std::result::Result<Arc<GitStatus>, String>) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.latest_status = Some(status);
    }

    pub(crate) fn clear_latest_status(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.latest_status = None;
    }

    pub(crate) fn settle_on_drop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut woke = false;
        if !state.watches_installed {
            state.watches_installed = true;
            woke = true;
        }
        if !state.initial_settled {
            state.initial_settled = true;
            woke = true;
        }
        if woke {
            self.changed.notify_all();
        }
    }
}

/// What watching a root needs from the disk, read before any lock is taken.
pub struct PreparedWatch {
    git: Option<Git>,
    root_canonical: PathBuf,
    repo: Option<git::RepoPaths>,
    checkout_top: Option<PathBuf>,
    wsl_distro: Option<String>,
    wsl_dormant: bool,
}

struct Watched {
    /// Subscriptions per client connection; one client can watch a root twice.
    subscribers: HashMap<u64, usize>,
    /// Shared with `RootWatch` so dormant WSL watches populate `checkout_top`
    /// once the distro boots and `init_wsl_active` runs (#988).
    checkout_top: Arc<Mutex<Option<PathBuf>>>,
    readiness: Arc<WatchReadiness>,
    _watch: watch::RootWatch,
}

#[cfg(test)]
type TestGate = Arc<Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>>;
#[cfg(test)]
type TestPathext = Arc<Mutex<Option<Option<String>>>>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct GitExeCacheKey {
    path_env: String,
    pathext: Option<String>,
}

#[derive(Clone, Debug)]
struct CachedGitExe {
    key: GitExeCacheKey,
    exe: PathBuf,
}

#[derive(Default)]
struct GitExeCacheState {
    version: u64,
    entry: Option<CachedGitExe>,
}

#[derive(Default)]
struct GitExeCache {
    state: Mutex<GitExeCacheState>,
    #[cfg(test)]
    probe_count: AtomicU64,
}

impl GitExeCache {
    fn resolve(&self, path_env: &str, pathext: Option<String>) -> Option<PathBuf> {
        let key = GitExeCacheKey {
            path_env: path_env.to_owned(),
            pathext,
        };
        let (seen_version, cached) = {
            let state = self.state.lock().unwrap();
            let cached = state
                .entry
                .as_ref()
                .filter(|entry| entry.key == key)
                .map(|entry| entry.exe.clone());
            (state.version, cached)
        };
        if let Some(exe) = cached
            && runner_core::protocol::runtime_paths::validate_executable_path(&exe).is_ok()
        {
            return Some(exe);
        }

        #[cfg(test)]
        self.probe_count.fetch_add(1, Ordering::Relaxed);
        let found = Self::probe(&key.path_env, key.pathext.as_deref());

        let mut state = self.state.lock().unwrap();
        if state.version == seen_version {
            // Never cache `None` so late `git` installation is picked up immediately.
            state.entry = found.as_ref().map(|exe| CachedGitExe {
                key,
                exe: exe.clone(),
            });
            state.version = state.version.wrapping_add(1);
        }
        found
    }

    fn probe(path_env: &str, pathext: Option<&str>) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            let extensions =
                pathext.unwrap_or(runner_core::protocol::runtime_paths::DEFAULT_PATHEXT);
            runner_core::protocol::runtime_paths::find_executable_with_pathext(
                "git", path_env, extensions,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = pathext;
            runner_core::protocol::runtime_paths::find_executable("git", path_env)
        }
    }
}

#[derive(Clone)]
pub(crate) struct GitLookup {
    shell_env: SharedShellEnv,
    wsl: Arc<crate::wsl::WslService>,
    app_data_dir: Option<PathBuf>,
    exe_cache: Arc<GitExeCache>,
    git_missing_logged: Arc<AtomicBool>,
    worktree_list_without_z: Arc<AtomicBool>,
    ls_files_without_no_dedup: Arc<AtomicBool>,
    #[cfg(test)]
    find_gate: TestGate,
    #[cfg(test)]
    test_pathext: TestPathext,
}

impl GitLookup {
    fn effective_pathext(&self) -> Option<String> {
        #[cfg(test)]
        if let Some(override_pathext) = self.test_pathext.lock().unwrap().clone() {
            return override_pathext;
        }
        #[cfg(windows)]
        {
            Some(runner_core::protocol::runtime_paths::current_pathext())
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub(crate) fn find(&self) -> Option<Git> {
        #[cfg(test)]
        if let Some((entered, release)) = self.find_gate.lock().unwrap().take() {
            let _ = entered.send(());
            let _ = release.recv();
        }
        let path = crate::runtime_status::direct_chat_path(&self.shell_env.read().unwrap());
        let pathext = self.effective_pathext();
        let git = self.exe_cache.resolve(&path, pathext).map(|exe| {
            let mut git = Git::from_exe(exe, path);
            git.worktree_list_without_z = self.worktree_list_without_z.clone();
            git.ls_files_without_no_dedup = self.ls_files_without_no_dedup.clone();
            git
        });
        if git.is_none() && !self.git_missing_logged.swap(true, Ordering::Relaxed) {
            log::warn!("git is not on PATH; the Files view shows every root as a plain folder");
        }
        git
    }

    /// Target-aware git lookup: returns an in-distro Linux `git` handle when
    /// `root` lies under `\\wsl.localhost\<distro>\…` (without requiring host
    /// `git.exe`), and delegates to [`Self::find`] for host paths (#988).
    ///
    /// Strictly zero-subprocess so callers inside the 4 s `PathLookupGate`
    /// never block on WSL login-shell probes; when `linux_home` is still cold,
    /// `changes/working.rs` resolves a per-user `0700` Linux temp directory on
    /// demand instead of falling back to a shared `/tmp` path (#988 SF-12).
    pub(crate) fn find_for(&self, root: &Path) -> Option<Git> {
        if let Some(unc) = runner_core::wsl_paths::parse_wsl_unc(&root.to_string_lossy()) {
            let app_dir = self
                .app_data_dir
                .as_deref()
                .map(crate::wsl::wsl_cache_app_dir_name)
                .unwrap_or("runner");
            let diff_tmp_linux = self
                .wsl
                .cached_linux_home_if_warm(&unc.distro)
                .map(|home| format!("{}/.cache/{app_dir}/diff-tmp", home.trim_end_matches('/')));
            let diff_tmp_unc = diff_tmp_linux.as_deref().map(|linux_tmp| {
                PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(
                    &unc.distro,
                    linux_tmp,
                ))
            });
            return Some(Git::for_wsl(
                unc.distro,
                diff_tmp_unc,
                diff_tmp_linux,
                app_dir,
                self.worktree_list_without_z.clone(),
                self.ls_files_without_no_dedup.clone(),
            ));
        }
        self.find()
    }
}

pub struct FilesService {
    shell_env: SharedShellEnv,
    events: EventChannel,
    wsl: RwLock<Arc<crate::wsl::WslService>>,
    app_data_dir: RwLock<Option<PathBuf>>,
    wsl_watched_lru: WslWatchedLru,
    git_exe_cache: Arc<GitExeCache>,
    git_missing_logged: Arc<AtomicBool>,
    worktree_list_without_z: Arc<AtomicBool>,
    ls_files_without_no_dedup: Arc<AtomicBool>,
    status_runs: Arc<StatusRuns>,
    watch_seq: AtomicU64,
    watches: Mutex<HashMap<PathBuf, Watched>>,
    worktree_locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    pub(crate) worktree_gate: worktree::WorktreeGate,
    pub(crate) changes_viewed: changes::ViewedMarks,
    pub(crate) path_lookup: PathLookupGate,
    #[cfg(test)]
    overview_deadline_ms: std::sync::atomic::AtomicU64,
    /// Holds the next [`Self::prepare_watch`]: it reports on the first and
    /// waits on the second.
    #[cfg(any(test, feature = "test-support"))]
    watch_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    #[cfg(any(test, feature = "test-support"))]
    fail_next_watch: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    git_find_gate: TestGate,
    #[cfg(test)]
    test_pathext: TestPathext,
    #[cfg(test)]
    missing_worktree_hooks: Mutex<HashMap<PathBuf, Box<dyn FnOnce() + Send>>>,
}

/// A service on its own shell environment and event channel, for cores
/// that never serve files.
impl Default for FilesService {
    fn default() -> Self {
        Self::new(Default::default(), Default::default())
    }
}

impl FilesService {
    pub fn new(shell_env: SharedShellEnv, events: EventChannel) -> Self {
        Self {
            shell_env,
            events,
            wsl: RwLock::new(Arc::new(crate::wsl::WslService::new())),
            app_data_dir: RwLock::new(None),
            wsl_watched_lru: Default::default(),
            git_exe_cache: Default::default(),
            git_missing_logged: Arc::new(AtomicBool::new(false)),
            worktree_list_without_z: Default::default(),
            ls_files_without_no_dedup: Default::default(),
            status_runs: Default::default(),
            watch_seq: AtomicU64::new(1),
            watches: Default::default(),
            worktree_locks: Default::default(),
            worktree_gate: Default::default(),
            changes_viewed: Default::default(),
            path_lookup: PathLookupGate::default(),
            #[cfg(test)]
            overview_deadline_ms: std::sync::atomic::AtomicU64::new(
                crate::companion::core::OVERVIEW_DEADLINE.as_millis() as u64,
            ),
            #[cfg(any(test, feature = "test-support"))]
            watch_gate: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            fail_next_watch: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            git_find_gate: Default::default(),
            #[cfg(test)]
            test_pathext: Default::default(),
            #[cfg(test)]
            missing_worktree_hooks: Default::default(),
        }
    }

    pub fn set_wsl(&self, wsl: Arc<crate::wsl::WslService>) {
        *self.wsl.write().unwrap() = wsl;
    }

    pub fn wsl(&self) -> Arc<crate::wsl::WslService> {
        Arc::clone(&self.wsl.read().unwrap())
    }

    pub fn set_app_data_dir(&self, app_data_dir: PathBuf) {
        *self.app_data_dir.write().unwrap() = Some(app_data_dir);
    }

    /// Non-waking check: returns `Some(distro)` iff `path` is a WSL2 UNC path
    /// whose distro is currently `Stopped` (so callers avoid waking it via P9NP).
    pub(crate) fn stopped_wsl_distro(&self, path: &Path) -> Option<String> {
        let unc = runner_core::wsl_paths::parse_wsl_unc(&path.to_string_lossy())?;
        if self.wsl().is_distro_running(&unc.distro) {
            None
        } else {
            Some(unc.distro)
        }
    }

    pub(crate) fn record_wsl_access(&self, root: &Path, relative: &str) {
        if runner_core::wsl_paths::parse_wsl_unc(&root.to_string_lossy()).is_some() {
            let relative = relative.trim_matches('/');
            if !relative.is_empty() {
                let baseline = wsl_path_stamp(&root.join(relative));
                record_wsl_lru_entry(&self.wsl_watched_lru, root, relative, baseline);
            }
        }
    }

    pub(crate) fn git_lookup(&self) -> GitLookup {
        GitLookup {
            shell_env: self.shell_env.clone(),
            wsl: self.wsl(),
            app_data_dir: self.app_data_dir.read().unwrap().clone(),
            exe_cache: Arc::clone(&self.git_exe_cache),
            git_missing_logged: self.git_missing_logged.clone(),
            worktree_list_without_z: self.worktree_list_without_z.clone(),
            ls_files_without_no_dedup: self.ls_files_without_no_dedup.clone(),
            #[cfg(test)]
            find_gate: self.git_find_gate.clone(),
            #[cfg(test)]
            test_pathext: self.test_pathext.clone(),
        }
    }

    #[cfg(test)]
    pub(crate) fn git_probe_count(&self) -> u64 {
        self.git_exe_cache.probe_count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_test_pathext(&self, pathext: Option<Option<String>>) {
        *self.test_pathext.lock().unwrap() = pathext;
    }

    /// `git` from the login-shell PATH. Without it every root is plain.
    pub fn git(&self) -> Option<Git> {
        self.git_lookup().find()
    }

    /// Target-aware `git`: in-distro Linux `git` for `\\wsl.localhost\<distro>\…`,
    /// host `git` otherwise (#988).
    pub fn git_for(&self, root: &Path) -> Option<Git> {
        self.git_lookup().find_for(root)
    }

    #[cfg(test)]
    pub(crate) fn hold_next_git_find(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.git_find_gate.lock().unwrap() = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    pub fn path_lookup(&self) -> PathLookupGate {
        self.path_lookup.clone()
    }

    pub(crate) fn overview_deadline(&self) -> std::time::Duration {
        #[cfg(test)]
        {
            std::time::Duration::from_millis(self.overview_deadline_ms.load(Ordering::Acquire))
        }
        #[cfg(not(test))]
        {
            crate::companion::core::OVERVIEW_DEADLINE
        }
    }

    #[cfg(test)]
    pub(crate) fn set_overview_deadline(&self, timeout: std::time::Duration) {
        let ms = timeout.as_millis().min(u64::MAX as u128) as u64;
        self.overview_deadline_ms.store(ms, Ordering::Release);
    }

    /// One `git status` of `root`; empty outside git.
    pub fn status(&self, root: &Path) -> Result<GitStatus> {
        if self.stopped_wsl_distro(root).is_some() {
            return Ok(self
                .status_runs
                .cached(root)
                .map(|cached| (*cached).clone())
                .unwrap_or_default());
        }
        fs::check_root(root)?;
        match (git::checkout_top(root), self.git_for(root)) {
            (Some((_, prefix)), Some(git)) => {
                self.status_runs
                    .run(root, StatusSince::Running, || git.status(root, &prefix))
            }
            _ => {
                let status = GitStatus::default();
                remember(&self.status_runs.cache, root, &status);
                Ok(status)
            }
        }
    }

    /// Returns the root's watch-backed `git status`, waiting for the watcher's
    /// initial status to settle when freshly subscribed, or returning the
    /// watcher's latest successful snapshot when already settled. Falls back to
    /// [`Self::status`] when unwatched or when recovering from a prior failure.
    pub fn watched_status(&self, root: &Path) -> Result<GitStatus> {
        if self.stopped_wsl_distro(root).is_some() {
            return Ok(self
                .status_runs
                .cached(root)
                .map(|cached| (*cached).clone())
                .unwrap_or_default());
        }
        let readiness = self
            .watches
            .lock()
            .unwrap()
            .get(root)
            .map(|watched| Arc::clone(&watched.readiness));
        let Some(readiness) = readiness else {
            return self.status(root);
        };
        let mut state = readiness.state.lock().unwrap_or_else(|p| p.into_inner());
        let waited_for_initial = !state.initial_settled;
        while !state.initial_settled {
            state = readiness
                .changed
                .wait(state)
                .unwrap_or_else(|p| p.into_inner());
        }
        let latest = state.latest_status.clone();
        drop(state);
        match latest {
            Some(Ok(status)) => Ok((*status).clone()),
            Some(Err(error)) if waited_for_initial => Err(Error::msg(error)),
            Some(Err(_)) | None => self.status(root),
        }
    }

    /// Lists a folder without running git: ignored entries are marked from
    /// the root's last status, and unmarked before its first.
    pub fn list(&self, root: &Path, folder: &str) -> Result<Vec<DirEntry>> {
        if let Some(distro) = self.stopped_wsl_distro(root) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Click Wake WSL2 to browse files."
            )));
        }
        let cached = self.status_runs.cached(root);
        let entries = fs::list(root, folder, cached.as_deref())?;
        self.record_wsl_access(root, folder);
        Ok(entries)
    }

    pub fn read_if_changed(
        &self,
        root: &Path,
        path: &str,
        want_bytes: bool,
        if_unchanged: Option<FileStamp>,
    ) -> Result<FileContent> {
        if let Some(distro) = self.stopped_wsl_distro(root) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Click Wake WSL2 to read files."
            )));
        }
        let content = fs::read_if_changed(root, path, want_bytes, if_unchanged)?;
        self.record_wsl_access(root, path);
        Ok(content)
    }

    pub fn worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>> {
        if self.stopped_wsl_distro(root).is_some() {
            return Ok(Vec::new());
        }
        fs::check_root(root)?;
        match (git::checkout_top(root), self.git_for(root)) {
            (Some(_), Some(git)) => {
                let mut entries = git.worktrees(root)?;
                git.populate_worktree_uncommitted(&mut entries);
                Ok(entries)
            }
            _ => Ok(Vec::new()),
        }
    }

    /// The files under `root` for finding one by name. A root outside git, or
    /// one git ignores whole or cannot read, is walked, as its tree still
    /// shows everything in it.
    pub fn index(&self, root: &Path) -> Result<FileIndex> {
        if let Some(distro) = self.stopped_wsl_distro(root) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Click Wake WSL2 to search files."
            )));
        }
        fs::check_root(root)?;
        let listed = match (git::checkout_top(root), self.git_for(root)) {
            (Some(_), Some(git)) if !git.try_ignores(root)? => {
                match git.files(root, &mut IndexBudget::default()) {
                    Ok(listed) => Some(listed),
                    Err(error) if error.is_timeout() => return Err(error),
                    Err(_) => None,
                }
            }
            _ => None,
        };
        let (paths, truncated) =
            listed.unwrap_or_else(|| fs::walk(root, &mut IndexBudget::default()));
        Ok(FileIndex { paths, truncated })
    }

    pub fn watch(&self, client: u64, root: PathBuf) -> Result<()> {
        let prepared = self.prepare_watch(&root)?;
        let _readiness = self.subscribe(client, root, prepared)?;
        Ok(())
    }

    /// The part of watching that touches the disk, which can hang on a network
    /// drive: run it holding no lock that anything else waits on.
    pub fn prepare_watch(&self, root: &Path) -> Result<PreparedWatch> {
        #[cfg(any(test, feature = "test-support"))]
        if self.fail_next_watch.swap(false, Ordering::AcqRel) {
            return Err(Error::msg("injected prepare_watch failure"));
        }
        #[cfg(any(test, feature = "test-support"))]
        let gate = self.watch_gate.lock().unwrap().take();
        let wsl_distro =
            runner_core::wsl_paths::parse_wsl_unc(&root.to_string_lossy()).map(|unc| unc.distro);
        if let Some(ref distro) = wsl_distro {
            if !self.wsl().is_distro_running(distro) {
                // Pre-P9NP non-waking guard: never touch \\wsl.localhost while
                // the distro is stopped; return a dormant watch that activates
                // automatically once the distro boots (#988).
                let git = self.git_for(root);
                return Ok(PreparedWatch {
                    git,
                    root_canonical: root.to_path_buf(),
                    repo: None,
                    checkout_top: None,
                    wsl_distro: Some(distro.clone()),
                    wsl_dormant: true,
                });
            }
        }
        let git_lookup = self.git_lookup();
        let root_owned = root.to_path_buf();
        self.path_lookup.run(root, move |budget| {
            let op_deadline = std::time::Instant::now() + budget;
            #[cfg(any(test, feature = "test-support"))]
            if let Some((entered, release)) = gate {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            fs::check_root(&root_owned)?;
            let root_canonical = root_owned
                .canonicalize()
                .unwrap_or_else(|_| root_owned.clone());
            let git = git_lookup.find_for(&root_owned);
            let repo = match git.as_ref() {
                Some(git) => git
                    .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()))
                    .try_rev_parse(&root_owned)?,
                None => None,
            };
            let checkout_top = repo.as_ref().map(|repo| repo.top.clone()).or_else(|| {
                git::checkout_top(&root_canonical)
                    .map(|(top, _)| runner_core::app_paths::normalize_checkout_path(&top))
            });
            Ok(PreparedWatch {
                git,
                root_canonical,
                repo,
                checkout_top,
                wsl_distro,
                wsl_dormant: false,
            })
        })
    }

    /// Subscribes `client` to `root`'s `files/changed` and `files/status`.
    /// The first subscriber starts the root's watcher, which reports its
    /// first status as soon as it has run. Returns immediately without
    /// waiting on disk, OS watch installation, or `git status`.
    pub fn subscribe(
        &self,
        client: u64,
        root: PathBuf,
        prepared: PreparedWatch,
    ) -> Result<Arc<WatchReadiness>> {
        let mut watches = self.watches.lock().unwrap();
        if let Some(watched) = watches.get_mut(&root) {
            *watched.subscribers.entry(client).or_default() += 1;
            return Ok(Arc::clone(&watched.readiness));
        }
        let watch_id = self.watch_seq.fetch_add(1, Ordering::Relaxed);
        let checkout_top = Arc::new(Mutex::new(prepared.checkout_top.clone()));
        let readiness = Arc::new(WatchReadiness::default());
        let watch = watch::RootWatch::spawn(
            watch_id,
            root.clone(),
            prepared,
            Arc::clone(&checkout_top),
            Arc::clone(&readiness),
            self.events.clone(),
            self.status_runs.clone(),
            self.wsl(),
            Arc::clone(&self.wsl_watched_lru),
        )?;
        watches.insert(
            root,
            Watched {
                subscribers: HashMap::from([(client, 1)]),
                checkout_top,
                readiness: Arc::clone(&readiness),
                _watch: watch,
            },
        );
        Ok(readiness)
    }

    pub fn unwatch(&self, client: u64, root: &Path) {
        let mut watches = self.watches.lock().unwrap();
        let Some(watched) = watches.get_mut(root) else {
            return;
        };
        if let Some(count) = watched.subscribers.get_mut(&client) {
            *count -= 1;
            if *count == 0 {
                watched.subscribers.remove(&client);
            }
        }
        if watched.subscribers.is_empty() {
            watches.remove(root);
            if let Some(key) = wsl_lru_key(root)
                && !watches
                    .keys()
                    .any(|other| wsl_lru_key(other).as_ref() == Some(&key))
            {
                self.wsl_watched_lru.lock().unwrap().remove(&key);
            }
        }
    }

    /// Releases every watch a disconnected client held.
    pub fn client_gone(&self, client: u64) {
        let mut removed = Vec::new();
        let mut watches = self.watches.lock().unwrap();
        watches.retain(|root, watched| {
            watched.subscribers.remove(&client);
            let keep = !watched.subscribers.is_empty();
            if !keep && let Some(key) = wsl_lru_key(root) {
                removed.push(key);
            }
            keep
        });
        if !removed.is_empty() {
            let active_keys: std::collections::HashSet<PathBuf> = watches
                .keys()
                .filter_map(|other| wsl_lru_key(other))
                .collect();
            drop(watches);
            let mut lru = self.wsl_watched_lru.lock().unwrap();
            for key in removed {
                if !active_keys.contains(&key) {
                    lru.remove(&key);
                }
            }
        }
    }

    /// Whether `client` holds an active watch on any folder inside `checkout_top`.
    /// Both sides are normalized off-thread when prepared, so routing performs
    /// no filesystem syscalls on the IPC loop.
    pub fn is_client_watching_checkout(&self, client: u64, checkout_top: &Path) -> bool {
        self.watches.lock().unwrap().values().any(|watched| {
            watched.subscribers.contains_key(&client)
                && watched
                    .checkout_top
                    .lock()
                    .unwrap()
                    .as_deref()
                    .is_some_and(|top| {
                        runner_core::app_paths::same_lexical_checkout_path(top, checkout_top)
                    })
        })
    }

    /// Holds the next watch's preparation until the returned sender is used;
    /// the receiver reports that it has begun.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_next_watch(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.watch_gate.lock().unwrap() = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_watch(&self) {
        self.fail_next_watch.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_missing_worktree_hook(
        &self,
        cwd: PathBuf,
        hook: impl FnOnce() + Send + 'static,
    ) {
        self.missing_worktree_hooks
            .lock()
            .unwrap()
            .insert(cwd, Box::new(hook));
    }

    #[cfg(test)]
    pub(super) fn run_missing_worktree_hook(&self, cwd: &Path) {
        let hook = self.missing_worktree_hooks.lock().unwrap().remove(cwd);
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(test)]
    fn status_runs(&self, root: &Path) -> usize {
        self.watches.lock().unwrap()[root]._watch.status_runs()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn watch_status_runs(&self, root: &Path) -> Option<usize> {
        self.watches
            .lock()
            .unwrap()
            .get(root)
            .map(|watched| watched._watch.status_runs())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn watched_roots(&self) -> Vec<PathBuf> {
        self.watches.lock().unwrap().keys().cloned().collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn watch_subscriber_count(&self, client: u64, root: &Path) -> usize {
        self.watches
            .lock()
            .unwrap()
            .get(root)
            .and_then(|watched| watched.subscribers.get(&client).copied())
            .unwrap_or(0)
    }
}

/// The subject's saved root and its own working directory (`None` for a
/// chat or terminal outside a project).
fn subject_dirs(
    conn: &Connection,
    subject: &FilesSubject,
) -> Result<(Option<PathBuf>, Option<PathBuf>)> {
    let nonempty = |cwd: Option<String>| cwd.filter(|cwd| !cwd.trim().is_empty());
    let project_cwd = |project_id: &str| -> Result<Option<String>> {
        Ok(nonempty(
            crate::repo::project::get(conn, project_id)?.and_then(|project| project.cwd),
        ))
    };
    let (saved, own) = match subject {
        FilesSubject::Session(id) => {
            let row = crate::repo::session::get_row(conn, id)?
                .ok_or_else(|| Error::msg(format!("session {id} not found")))?;
            let own = match row.project_id.as_deref() {
                None => None,
                Some(project_id) => match nonempty(row.cwd) {
                    Some(cwd) => Some(cwd),
                    None => project_cwd(project_id)?,
                },
            };
            (crate::repo::session::files_root(conn, id)?, own)
        }
        FilesSubject::Mission(id) => {
            let mission = crate::repo::mission::get(conn, id)?
                .ok_or_else(|| Error::msg(format!("mission {id} not found")))?;
            let own = match (nonempty(mission.cwd), mission.project_id.as_deref()) {
                (Some(cwd), _) => Some(cwd),
                (None, Some(project_id)) => project_cwd(project_id)?,
                (None, None) => None,
            };
            (crate::repo::mission::files_root(conn, id)?, own)
        }
    };
    Ok((saved.map(PathBuf::from), own.map(PathBuf::from)))
}

fn save_root(conn: &Connection, subject: &FilesSubject, root: Option<&str>) -> Result<()> {
    let updated = match subject {
        FilesSubject::Session(id) => crate::repo::session::set_files_root(conn, id, root)?,
        FilesSubject::Mission(id) => crate::repo::mission::set_files_root(conn, id, root)?,
    };
    if updated == 0 {
        return Err(Error::msg(format!("{subject:?} not found")));
    }
    Ok(())
}

fn resolve_root_bounded(
    core: &crate::AppCore,
    saved: Option<PathBuf>,
    own: Option<PathBuf>,
    require_saved_root: bool,
) -> Result<root::Resolved> {
    let mut forget_saved = false;
    let mut forgotten_saved: Option<PathBuf> = None;
    if let Some(saved_dir) = saved {
        if let Some(distro) = core.files.stopped_wsl_distro(&saved_dir) {
            return Ok(root::Resolved {
                outcome: FilesRootOutcome::WslStopped {
                    path: saved_dir,
                    distro,
                },
                forget_saved: false,
            });
        }
        let files = Arc::clone(&core.files);
        let saved_owned = saved_dir.clone();
        let resolved = core.files.path_lookup().run(&saved_dir, move |_| {
            if require_saved_root {
                fs::check_root(&saved_owned)?;
            }
            let git = files.git_for(&saved_owned);
            root::resolve(git.as_ref(), Some(&saved_owned), None)
        })?;
        if let FilesRootOutcome::Root(mut root) = resolved.outcome {
            if let Some(own_dir) = own {
                if core.files.stopped_wsl_distro(&own_dir).is_none() {
                    let root_path = root.path.clone();
                    let worktrees = root.git.as_ref().map(|g| g.worktrees.clone());
                    let own_owned = own_dir.clone();
                    if let Ok((cwd, own_checkout_top)) =
                        core.files.path_lookup().run(&own_dir, move |_| {
                            Ok((
                                root::relative_below(&root_path, &own_owned),
                                root::own_checkout_top(worktrees.as_deref(), &own_owned),
                            ))
                        })
                    {
                        root.cwd = cwd;
                        root.own_checkout_top = own_checkout_top;
                    }
                }
            }
            return Ok(root::Resolved {
                outcome: FilesRootOutcome::Root(root),
                forget_saved: false,
            });
        }
        forget_saved = resolved.forget_saved;
        if forget_saved {
            forgotten_saved = Some(saved_dir);
        }
    }
    match own {
        None => Ok(root::Resolved {
            outcome: FilesRootOutcome::ChooseFolder,
            forget_saved,
        }),
        Some(own_dir) => {
            if let Some(distro) = core.files.stopped_wsl_distro(&own_dir) {
                return Ok(root::Resolved {
                    outcome: FilesRootOutcome::WslStopped {
                        path: own_dir,
                        distro,
                    },
                    forget_saved,
                });
            }
            let files = Arc::clone(&core.files);
            let own_owned = own_dir.clone();
            core.files.path_lookup().run(&own_dir, move |_| {
                let git = files.git_for(&own_owned);
                root::resolve(git.as_ref(), forgotten_saved.as_deref(), Some(&own_owned))
            })
        }
    }
}

pub fn root(core: &crate::AppCore, subject: &FilesSubject) -> Result<FilesRootOutcome> {
    let (saved, own) = subject_dirs(&*core.db.get()?, subject)?;
    let resolved = resolve_root_bounded(core, saved, own, false)?;
    if resolved.forget_saved {
        save_root(&*core.db.get()?, subject, None)?;
    }
    Ok(resolved.outcome)
}

/// Explicitly wakes a stopped WSL2 distribution backing `subject`'s root and
/// resolves it (#988).
pub fn root_wake(core: &crate::AppCore, subject: &FilesSubject) -> Result<FilesRootOutcome> {
    let (saved, own) = subject_dirs(&*core.db.get()?, subject)?;
    let mut woke = false;
    let mut already_notified = false;
    for candidate in saved.iter().chain(own.iter()) {
        if let Some(unc) = runner_core::wsl_paths::parse_wsl_unc(&candidate.to_string_lossy()) {
            let (_, notified) =
                core.wsl
                    .ensure_distro_ready_reporting(&unc.distro, None, Some(&core.db))?;
            woke = true;
            already_notified = notified;
            break;
        }
    }
    if woke && !already_notified {
        core.wsl.invalidate_status_snapshot_cache();
        core.events.emit("runtime/changed", &());
    }
    root(core, subject)
}

/// Resolves an explicit selected folder without a session or mission subject,
/// through the bounded `PathLookupGate` and passive WSL2 dormancy check (#1817).
pub fn root_path(
    core: &crate::AppCore,
    path: &Path,
    record_recent: bool,
) -> Result<FilesRootOutcome> {
    if let Some(distro) = core.files.stopped_wsl_distro(path) {
        return Ok(FilesRootOutcome::WslStopped {
            path: path.to_path_buf(),
            distro,
        });
    }
    let files = Arc::clone(&core.files);
    let selected = path.to_path_buf();
    let outcome = core.files.path_lookup().run(path, move |_| {
        let git = files.git_for(&selected);
        root::resolve_path(git.as_ref(), &selected)
    })?;
    if record_recent && matches!(outcome, FilesRootOutcome::Root(_)) {
        crate::db::push_files_recent_folder(&core.db, path)?;
    }
    Ok(outcome)
}

/// Explicitly wakes a stopped WSL2 distribution backing an explicit folder path
/// and resolves it (#1817).
pub fn root_wake_path(core: &crate::AppCore, path: &Path) -> Result<FilesRootOutcome> {
    if let Some(unc) = runner_core::wsl_paths::parse_wsl_unc(&path.to_string_lossy()) {
        let (_, already_notified) =
            core.wsl
                .ensure_distro_ready_reporting(&unc.distro, None, Some(&core.db))?;
        if !already_notified {
            core.wsl.invalidate_status_snapshot_cache();
            core.events.emit("runtime/changed", &());
        }
    }
    root_path(core, path, false)
}

/// Saves `path` as the subject's root and adds it to the recent folders;
/// `None` returns the subject to its own checkout. Resolves the proposed
/// selection before mutating SQLite so a timeout leaves the prior selection
/// and recent folders intact.
pub fn set_root(
    core: &crate::AppCore,
    subject: &FilesSubject,
    path: Option<&Path>,
) -> Result<FilesRootOutcome> {
    let (_, own) = subject_dirs(&*core.db.get()?, subject)?;
    let saved_str = match path {
        Some(path) => Some(
            path.to_str()
                .ok_or_else(|| Error::msg(format!("{} is not UTF-8", path.display())))?,
        ),
        None => None,
    };
    let resolved = resolve_root_bounded(core, path.map(Path::to_path_buf), own, path.is_some())?;
    let persisted = (!resolved.forget_saved).then_some(saved_str).flatten();
    save_root(&*core.db.get()?, subject, persisted)?;
    if persisted.is_some()
        && let Some(path) = path
    {
        crate::db::push_files_recent_folder(&core.db, path)?;
    }
    Ok(resolved.outcome)
}

/// The recent folders that still exist, newest first. Stopped WSL2 roots are
/// preserved without touching `\\wsl.localhost` so opening the folder picker
/// never cold-boots a stopped distribution (#988).
pub fn recent_folders(core: &crate::AppCore) -> Result<Vec<PathBuf>> {
    let mut folders = crate::db::files_recent_folders(&core.db)?;
    folders.retain(|folder| {
        if core.files.stopped_wsl_distro(folder).is_some() {
            return true;
        }
        runner_core::app_paths::is_existing_dir(folder)
    });
    Ok(folders)
}

/// Reads a file under `root`; `want_bytes` brings a binary file's bytes
/// back too.
pub fn read(root: &Path, path: &str, want_bytes: bool) -> Result<FileContent> {
    fs::read(root, path, want_bytes)
}

pub fn read_if_changed(
    root: &Path,
    path: &str,
    want_bytes: bool,
    if_unchanged: Option<FileStamp>,
) -> Result<FileContent> {
    fs::read_if_changed(root, path, want_bytes, if_unchanged)
}

pub use changes::{
    changes_branches, changes_commits, changes_diff, changes_files, changes_set_viewed,
    changes_snapshot,
};

#[cfg(test)]
pub(crate) mod fixture {
    use std::path::Path;
    use std::process::Command;

    use super::git::Git;

    pub fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn bounded_git(dir: &Path, args: &[&str]) -> String {
        let git = Git::find(std::env::var("PATH").unwrap_or_default()).expect("git on PATH");
        let mut command = git.command(dir);
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args);
        let output = git
            .run_command(dir, args[0], command)
            .unwrap_or_else(|error| panic!("git {args:?} in {}: {error}", dir.display()));
        assert!(
            output.status.success(),
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub struct Repo {
        pub dir: tempfile::TempDir,
        pub git: Git,
    }

    impl Repo {
        pub fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    /// A committed repository on `main` with `src/deep/x.rs`, `a.txt`,
    /// `old.txt`, `bin.dat` and a `.gitignore` of `target/`, `.worktrees/`
    /// and `*.log`.
    pub fn repo() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        git(path, &["init", "-q", "-b", "main"]);
        git(path, &["config", "core.autocrlf", "false"]);
        std::fs::write(path.join(".gitignore"), "target/\n.worktrees/\n*.log\n").unwrap();
        std::fs::create_dir_all(path.join("src/deep")).unwrap();
        std::fs::write(path.join("src/deep/x.rs"), "fn x() {}\n").unwrap();
        std::fs::write(path.join("a.txt"), "a\n").unwrap();
        std::fs::write(path.join("old.txt"), "old contents\n").unwrap();
        std::fs::write(path.join("bin.dat"), [0u8, 1, 2, 3]).unwrap();
        git(path, &["add", "-A"]);
        git(path, &["commit", "-q", "-m", "init"]);
        Repo {
            dir,
            git: Git::find(std::env::var("PATH").unwrap_or_default()).expect("git on PATH"),
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod worktree_tests;
