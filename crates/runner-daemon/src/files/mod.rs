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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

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

/// What watching a root needs from the disk, read before any lock is taken.
pub struct PreparedWatch {
    git: Option<Git>,
    root_canonical: PathBuf,
    checkout_top: Option<PathBuf>,
}

struct Watched {
    /// Subscriptions per client connection; one client can watch a root twice.
    subscribers: HashMap<u64, usize>,
    checkout_top: Option<PathBuf>,
    _watch: watch::RootWatch,
}

#[cfg(test)]
type TestGate = Arc<Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>>;

#[derive(Clone)]
pub(crate) struct GitLookup {
    shell_env: SharedShellEnv,
    git_missing_logged: Arc<AtomicBool>,
    worktree_list_without_z: Arc<AtomicBool>,
    #[cfg(test)]
    find_gate: TestGate,
}

impl GitLookup {
    pub(crate) fn find(&self) -> Option<Git> {
        #[cfg(test)]
        if let Some((entered, release)) = self.find_gate.lock().unwrap().take() {
            let _ = entered.send(());
            let _ = release.recv();
        }
        let path = crate::runtime_status::direct_chat_path(&self.shell_env.read().unwrap());
        let git = Git::find(path).map(|mut git| {
            git.worktree_list_without_z = self.worktree_list_without_z.clone();
            git
        });
        if git.is_none() && !self.git_missing_logged.swap(true, Ordering::Relaxed) {
            log::warn!("git is not on PATH; the Files view shows every root as a plain folder");
        }
        git
    }
}

pub struct FilesService {
    shell_env: SharedShellEnv,
    events: EventChannel,
    git_missing_logged: Arc<AtomicBool>,
    worktree_list_without_z: Arc<AtomicBool>,
    status_runs: Arc<StatusRuns>,
    watches: Mutex<HashMap<PathBuf, Watched>>,
    worktree_locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    pub(crate) worktree_gate: worktree::WorktreeGate,
    pub(crate) changes_viewed: changes::ViewedMarks,
    pub(crate) path_lookup: PathLookupGate,
    #[cfg(test)]
    overview_deadline_ms: std::sync::atomic::AtomicU64,
    /// Holds the next [`Self::prepare_watch`]: it reports on the first and
    /// waits on the second.
    #[cfg(test)]
    watch_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    #[cfg(test)]
    git_find_gate: TestGate,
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
            git_missing_logged: Arc::new(AtomicBool::new(false)),
            worktree_list_without_z: Default::default(),
            status_runs: Default::default(),
            watches: Default::default(),
            worktree_locks: Default::default(),
            worktree_gate: Default::default(),
            changes_viewed: Default::default(),
            path_lookup: PathLookupGate::default(),
            #[cfg(test)]
            overview_deadline_ms: std::sync::atomic::AtomicU64::new(
                crate::companion::core::OVERVIEW_DEADLINE.as_millis() as u64,
            ),
            #[cfg(test)]
            watch_gate: Default::default(),
            #[cfg(test)]
            git_find_gate: Default::default(),
            #[cfg(test)]
            missing_worktree_hooks: Default::default(),
        }
    }

    pub(crate) fn git_lookup(&self) -> GitLookup {
        GitLookup {
            shell_env: self.shell_env.clone(),
            git_missing_logged: self.git_missing_logged.clone(),
            worktree_list_without_z: self.worktree_list_without_z.clone(),
            #[cfg(test)]
            find_gate: self.git_find_gate.clone(),
        }
    }

    /// `git` from the login-shell PATH. Without it every root is plain.
    pub fn git(&self) -> Option<Git> {
        self.git_lookup().find()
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
        fs::check_root(root)?;
        match (git::checkout_top(root), self.git()) {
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

    /// Lists a folder without running git: ignored entries are marked from
    /// the root's last status, and unmarked before its first.
    pub fn list(&self, root: &Path, folder: &str) -> Result<Vec<DirEntry>> {
        let cached = self.status_runs.cached(root);
        fs::list(root, folder, cached.as_deref())
    }

    pub fn worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>> {
        fs::check_root(root)?;
        match (git::checkout_top(root), self.git()) {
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
        fs::check_root(root)?;
        let listed = match (git::checkout_top(root), self.git()) {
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
        self.subscribe(client, root, prepared)
    }

    /// The part of watching that touches the disk, which can hang on a network
    /// drive: run it holding no lock that anything else waits on.
    pub fn prepare_watch(&self, root: &Path) -> Result<PreparedWatch> {
        #[cfg(test)]
        let gate = self.watch_gate.lock().unwrap().take();
        let git_lookup = self.git_lookup();
        let root_owned = root.to_path_buf();
        self.path_lookup.run(root, move |budget| {
            let op_deadline = std::time::Instant::now() + budget;
            #[cfg(test)]
            if let Some((entered, release)) = gate {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            fs::check_root(&root_owned)?;
            let root_canonical = root_owned
                .canonicalize()
                .unwrap_or_else(|_| root_owned.clone());
            let git = git_lookup.find();
            let checkout_top = match git.as_ref() {
                Some(git) => git
                    .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()))
                    .try_rev_parse(&root_owned)?
                    .map(|repo| repo.top),
                None => None,
            }
            .or_else(|| {
                git::checkout_top(&root_canonical)
                    .map(|(top, _)| runner_core::app_paths::normalize_checkout_path(&top))
            });
            Ok(PreparedWatch {
                git,
                root_canonical,
                checkout_top,
            })
        })
    }

    /// Subscribes `client` to `root`'s `files/changed` and `files/status`.
    /// The first subscriber starts the root's watcher, which reports its
    /// first status as soon as it has run.
    pub fn subscribe(&self, client: u64, root: PathBuf, prepared: PreparedWatch) -> Result<()> {
        let mut watches = self.watches.lock().unwrap();
        if let Some(watched) = watches.get_mut(&root) {
            *watched.subscribers.entry(client).or_default() += 1;
            return Ok(());
        }
        let checkout_top = prepared.checkout_top.clone();
        let watch = watch::RootWatch::spawn(
            root.clone(),
            prepared,
            self.events.clone(),
            self.status_runs.clone(),
        )?;
        watches.insert(
            root,
            Watched {
                subscribers: HashMap::from([(client, 1)]),
                checkout_top,
                _watch: watch,
            },
        );
        Ok(())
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
        }
    }

    /// Releases every watch a disconnected client held.
    pub fn client_gone(&self, client: u64) {
        self.watches.lock().unwrap().retain(|_, watched| {
            watched.subscribers.remove(&client);
            !watched.subscribers.is_empty()
        });
    }

    /// Whether `client` holds an active watch on any folder inside `checkout_top`.
    /// Both sides are normalized off-thread when prepared, so routing performs
    /// no filesystem syscalls on the IPC loop.
    pub fn is_client_watching_checkout(&self, client: u64, checkout_top: &Path) -> bool {
        self.watches.lock().unwrap().values().any(|watched| {
            watched.subscribers.contains_key(&client)
                && watched.checkout_top.as_deref().is_some_and(|top| {
                    runner_core::app_paths::same_lexical_checkout_path(top, checkout_top)
                })
        })
    }

    /// Holds the next watch's preparation until the returned sender is used;
    /// the receiver reports that it has begun.
    #[cfg(test)]
    pub(crate) fn hold_next_watch(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.watch_gate.lock().unwrap() = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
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
    pub fn watched_roots(&self) -> Vec<PathBuf> {
        self.watches.lock().unwrap().keys().cloned().collect()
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
        let files = Arc::clone(&core.files);
        let saved_owned = saved_dir.clone();
        let resolved = core.files.path_lookup().run(&saved_dir, move |_| {
            if require_saved_root {
                fs::check_root(&saved_owned)?;
            }
            let git = files.git();
            root::resolve(git.as_ref(), Some(&saved_owned), None)
        })?;
        if let FilesRootOutcome::Root(mut root) = resolved.outcome {
            if let Some(own_dir) = own {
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
            let files = Arc::clone(&core.files);
            let own_owned = own_dir.clone();
            core.files.path_lookup().run(&own_dir, move |_| {
                let git = files.git();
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

/// The recent folders that still exist, newest first.
pub fn recent_folders(core: &crate::AppCore) -> Result<Vec<PathBuf>> {
    let mut folders = crate::db::files_recent_folders(&core.db)?;
    folders.retain(|folder| runner_core::app_paths::is_existing_dir(folder));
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
