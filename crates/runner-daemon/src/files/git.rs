//! `git` as a subprocess, resolved through the login-shell PATH, and the
//! parsers for its porcelain output.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use runner_core::protocol::files::{
    FileStatus, GitStatus, IndexBudget, StatusEntry, WorktreeEntry, WorktreeKind,
    MAX_STATUS_ENTRY_BYTES, MAX_STATUS_IGNORED_BYTES, MAX_STATUS_PATHS,
};

use crate::error::{Error, Result};
use crate::session::process::{
    run_command_with_stdin_timeout, run_command_with_timeout, run_streaming_with_timeout,
    BoundedCommandError, BoundedOutput,
};

/// Default deadline for a standalone `git` command in `files/`. Stays inside
/// the 10 s local connection slot deadline (`REQUEST_TIMEOUT`) while leaving
/// ample time for large repositories.
pub const GIT_COMMAND_DEADLINE: Duration = Duration::from_secs(8);

/// The most of `git status`'s output read before stopping git: paths past the
/// limits are only counted, as the ignored paths come last.
const MAX_STATUS_READ_BYTES: usize = 256 * 1024 * 1024;

#[cfg(test)]
#[derive(Debug, Clone)]
pub(super) struct RecordedGitCommand {
    pub(super) args: Vec<String>,
    pub(super) stdin: Option<Vec<u8>>,
}

#[cfg(test)]
pub(super) type SharedGitRecorder = Arc<std::sync::Mutex<Vec<RecordedGitCommand>>>;

#[cfg(test)]
thread_local! {
    static GIT_COMMAND_RECORDER: std::cell::RefCell<Option<SharedGitRecorder>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn current_git_recorder() -> Option<SharedGitRecorder> {
    GIT_COMMAND_RECORDER.with(|slot| slot.borrow().clone())
}

#[cfg(test)]
pub(super) fn with_git_recorder<T>(
    recorder: Option<SharedGitRecorder>,
    run: impl FnOnce() -> T,
) -> T {
    struct Reset(Option<SharedGitRecorder>);
    impl Drop for Reset {
        fn drop(&mut self) {
            GIT_COMMAND_RECORDER.with(|slot| {
                *slot.borrow_mut() = self.0.take();
            });
        }
    }

    let previous =
        GIT_COMMAND_RECORDER.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), recorder));
    let _reset = Reset(previous);
    run()
}

#[cfg(test)]
fn record_git_command(command: &Command, stdin: Option<&[u8]>) {
    GIT_COMMAND_RECORDER.with(|slot| {
        if let Some(entries) = slot.borrow().as_ref() {
            entries.lock().unwrap().push(RecordedGitCommand {
                args: command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect(),
                stdin: stdin.map(ToOwned::to_owned),
            });
        }
    });
}

#[cfg(test)]
pub(super) fn record_git_commands<T>(run: impl FnOnce() -> T) -> (T, Vec<RecordedGitCommand>) {
    let recorder = Arc::new(std::sync::Mutex::new(Vec::new()));
    let value = with_git_recorder(Some(Arc::clone(&recorder)), run);
    let recorded = recorder.lock().unwrap().clone();
    (value, recorded)
}

#[cfg(test)]
type SharedStatCounter = Arc<std::sync::atomic::AtomicUsize>;

#[cfg(test)]
thread_local! {
    static FILE_ON_DISK_STAT_COUNTER: std::cell::RefCell<Option<SharedStatCounter>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn current_file_stat_counter() -> Option<SharedStatCounter> {
    FILE_ON_DISK_STAT_COUNTER.with(|slot| slot.borrow().clone())
}

#[cfg(test)]
pub(super) fn count_file_on_disk_stats<T>(run: impl FnOnce() -> T) -> (T, usize) {
    struct Reset(Option<SharedStatCounter>);
    impl Drop for Reset {
        fn drop(&mut self) {
            FILE_ON_DISK_STAT_COUNTER.with(|slot| {
                *slot.borrow_mut() = self.0.take();
            });
        }
    }

    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let previous =
        FILE_ON_DISK_STAT_COUNTER.with(|slot| slot.borrow_mut().replace(Arc::clone(&counter)));
    let _reset = Reset(previous);
    let value = run();
    let stats = counter.load(Ordering::Relaxed);
    (value, stats)
}

#[derive(Debug, Clone)]
enum GitBackend {
    Host {
        exe: PathBuf,
        path_env: String,
    },
    Wsl {
        distro: String,
        /// Host UNC directory (`\\wsl.localhost\<distro>\<wsl_home>\.cache\runner[-dev]\diff-tmp`)
        /// used by `changes/working.rs` to stage `--no-index` diff files locally inside ext4.
        diff_tmp_unc: Option<PathBuf>,
        diff_tmp_linux: Option<String>,
        app_dir: &'static str,
    },
}

#[derive(Debug, Clone)]
pub struct Git {
    backend: GitBackend,
    timeout: Duration,
    /// Set once this git has refused `git worktree list -z`, as gits before
    /// 2.36 do; shared by every `Git` a [`super::FilesService`] hands out.
    pub(super) worktree_list_without_z: Arc<AtomicBool>,
    /// Set once this git has refused `git ls-files --no-deduplicate`, as gits
    /// before 2.31 do (where `--deleted`/`--modified` emit in a separate pass
    /// after `--cached`); shared by every `Git` a [`super::FilesService`] hands out.
    pub(super) ls_files_without_no_dedup: Arc<AtomicBool>,
}

/// Where a folder sits in its git checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoPaths {
    pub top: PathBuf,
    /// The checkout's own git directory: `<top>/.git`, or
    /// `<main>/.git/worktrees/<name>` for a linked worktree.
    pub git_dir: PathBuf,
    /// The directory holding the branches, shared by every worktree of the
    /// repository: `<main>/.git`, the same as `git_dir` in the main checkout.
    pub common_dir: PathBuf,
    /// The folder below the top, relative and ending in `/`; empty at the top.
    pub prefix: String,
}

/// Canonicalized checkout discovery produced by [`checkout_top_details`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckoutDiscovery {
    /// Canonicalized, lexically normalized input directory.
    pub(super) dir: PathBuf,
    /// Canonicalized, lexically normalized checkout top (holding `.git`).
    pub(super) top: PathBuf,
    /// `dir` relative to `top`, ending in `/` (empty when `dir == top`).
    pub(super) prefix: String,
}

/// The checkout holding `dir`, found as git finds it: the nearest folder,
/// `dir`'s physical path included, with a `.git` folder or file. Returns the
/// normalized physical `dir`, checkout `top`, and `dir`'s prefix below it
/// without running git or re-canonicalizing `top`.
pub(super) fn checkout_top_details(dir: &Path) -> Option<CheckoutDiscovery> {
    let canon_dir = dir.canonicalize().ok()?;
    let mut parts = Vec::new();
    let mut folder = canon_dir.as_path();
    loop {
        if folder.join(".git").exists() {
            parts.reverse();
            let prefix = parts.iter().map(|part| format!("{part}/")).collect();
            return Some(CheckoutDiscovery {
                // `canon_dir` and its ancestor `folder` are already canonicalized;
                // lexical normalization strips Windows verbatim prefixes and unifies
                // drive casing/separators without extra filesystem syscalls.
                dir: runner_core::app_paths::normalize_checkout_path_lexical(&canon_dir),
                top: runner_core::app_paths::normalize_checkout_path_lexical(folder),
                prefix,
            });
        }
        parts.push(folder.file_name()?.to_string_lossy().into_owned());
        folder = folder.parent()?;
    }
}

/// The checkout holding `dir`, found as git finds it: the nearest folder,
/// `dir`'s physical path included, with a `.git` folder or file. Returns its
/// top and `dir`'s prefix below it (relative, ending in `/`, empty at the
/// top), as git names them through symlinks, without running git.
pub fn checkout_top(dir: &Path) -> Option<(PathBuf, String)> {
    checkout_top_details(dir).map(|found| (found.top, found.prefix))
}

impl Git {
    pub fn find(path_env: String) -> Option<Self> {
        let exe = runner_core::protocol::runtime_paths::find_executable("git", &path_env)?;
        Some(Self::from_exe(exe, path_env))
    }

    pub(crate) fn from_exe(exe: PathBuf, path_env: String) -> Self {
        Self {
            backend: GitBackend::Host { exe, path_env },
            timeout: GIT_COMMAND_DEADLINE,
            worktree_list_without_z: Default::default(),
            ls_files_without_no_dedup: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn exe(&self) -> Option<&Path> {
        match &self.backend {
            GitBackend::Host { exe, .. } => Some(exe.as_path()),
            GitBackend::Wsl { .. } => None,
        }
    }

    pub(crate) fn for_wsl(
        distro: String,
        diff_tmp_unc: Option<PathBuf>,
        diff_tmp_linux: Option<String>,
        app_dir: &'static str,
        worktree_list_without_z: Arc<AtomicBool>,
        ls_files_without_no_dedup: Arc<AtomicBool>,
    ) -> Self {
        Self {
            backend: GitBackend::Wsl {
                distro,
                diff_tmp_unc,
                diff_tmp_linux,
                app_dir,
            },
            timeout: GIT_COMMAND_DEADLINE,
            worktree_list_without_z,
            ls_files_without_no_dedup,
        }
    }

    pub(crate) fn wsl_distro(&self) -> Option<&str> {
        match &self.backend {
            GitBackend::Wsl { distro, .. } => Some(distro.as_str()),
            GitBackend::Host { .. } => None,
        }
    }

    pub(crate) fn wsl_diff_tmp_spec(
        &self,
    ) -> Option<(&str, Option<&Path>, Option<&str>, &'static str)> {
        match &self.backend {
            GitBackend::Wsl {
                distro,
                diff_tmp_unc,
                diff_tmp_linux,
                app_dir,
            } => Some((
                distro.as_str(),
                diff_tmp_unc.as_deref(),
                diff_tmp_linux.as_deref(),
                *app_dir,
            )),
            GitBackend::Host { .. } => None,
        }
    }

    /// Translates a host UNC path (`\\wsl.localhost\<distro>\…`) into its
    /// Linux path when running `git` inside WSL2; leaves host paths unchanged.
    pub(crate) fn path_arg_for_git(&self, path: &Path) -> String {
        if let GitBackend::Wsl { distro, .. } = &self.backend {
            let text = path.to_string_lossy();
            if let Some(unc) = runner_core::wsl_paths::parse_wsl_unc(&text) {
                if unc.distro.eq_ignore_ascii_case(distro) {
                    return unc.linux_path;
                }
            }
        }
        path.to_string_lossy().into_owned()
    }

    /// Translates a leading-`/` Linux path emitted by in-distro `git` back
    /// into a canonical `\\wsl.localhost\<distro>\…` UNC path.
    pub(crate) fn translate_git_output_path(&self, raw: &str) -> PathBuf {
        if let GitBackend::Wsl { distro, .. } = &self.backend {
            if raw.starts_with('/') {
                return PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(distro, raw));
            }
        }
        PathBuf::from(raw)
    }

    pub(crate) fn with_timeout(&self, timeout: Duration) -> Self {
        let mut git = self.clone();
        git.timeout = timeout;
        git
    }

    pub(super) fn timeout_error(&self, dir: &Path, subcommand: &str) -> Error {
        Error::GitTimeout {
            subcommand: subcommand.to_owned(),
            dir: dir.to_path_buf(),
            timeout_ms: self.timeout.as_millis().min(u64::MAX as u128) as u64,
        }
    }

    pub(super) fn command(&self, dir: &Path) -> Command {
        let mut command = match &self.backend {
            GitBackend::Host { exe, path_env } => {
                let mut command = Command::new(exe);
                command
                    .current_dir(dir)
                    .env("PATH", path_env)
                    // This setting names a program for every status to run. It is the
                    // only one turned off: a repository's own clean filters still run,
                    // as they do for any git command the user runs there.
                    .args(["-c", "core.fsmonitor=false"]);
                command
            }
            GitBackend::Wsl { distro, .. } => {
                let linux_cwd = runner_core::wsl_paths::parse_wsl_unc(&dir.to_string_lossy())
                    .map(|unc| unc.linux_path)
                    .unwrap_or_else(|| "/".to_owned());
                let mut command = Command::new("wsl.exe");
                command.env("WSL_UTF8", "1").args([
                    "-d",
                    distro.as_str(),
                    "--cd",
                    &linux_cwd,
                    "--exec",
                    "git",
                    "-c",
                    "core.fsmonitor=false",
                ]);
                command
            }
        };
        command
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::session::process::prepare_headless_fork(&mut command);
        command
    }

    pub(super) fn run_command(
        &self,
        dir: &Path,
        subcommand: &str,
        command: Command,
    ) -> Result<BoundedOutput> {
        #[cfg(test)]
        record_git_command(&command, None);
        run_command_with_timeout(command, self.timeout).map_err(|error| match error {
            BoundedCommandError::Timeout => self.timeout_error(dir, subcommand),
            other => Error::msg(format!("run git: {other}")),
        })
    }

    pub(super) fn run_command_with_stdin(
        &self,
        command: Command,
        stdin_bytes: Vec<u8>,
    ) -> std::result::Result<BoundedOutput, BoundedCommandError> {
        #[cfg(test)]
        record_git_command(&command, Some(&stdin_bytes));
        run_command_with_stdin_timeout(command, Some(stdin_bytes), self.timeout)
    }

    pub(super) fn run(&self, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
        let sub = args.first().copied().unwrap_or_default();
        let mut command = self.command(dir);
        command.args(args);
        let output = self.run_command(dir, sub, command)?;
        if !output.status.success() {
            return Err(Error::msg(format!(
                "git {sub}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(output.stdout)
    }

    /// `Ok(None)` outside a git checkout; propagates timeout errors.
    pub fn try_rev_parse(&self, dir: &Path) -> Result<Option<RepoPaths>> {
        let stdout = match self.run(
            dir,
            &[
                "rev-parse",
                "--show-toplevel",
                "--absolute-git-dir",
                "--show-prefix",
                "--git-common-dir",
            ],
        ) {
            Ok(stdout) => stdout,
            Err(error) if error.is_timeout() => return Err(error),
            Err(_) => return Ok(None),
        };
        let stdout = String::from_utf8_lossy(&stdout);
        Ok(parse_rev_parse_output(dir, &stdout, self.wsl_distro()))
    }

    /// `None` outside a git checkout.
    pub fn rev_parse(&self, dir: &Path) -> Option<RepoPaths> {
        self.try_rev_parse(dir).ok().flatten()
    }

    /// The status of the folder `dir`, which is `prefix` below its checkout's
    /// top, within the limits of [`StatusBudget::default`].
    pub fn status(&self, dir: &Path, prefix: &str) -> Result<GitStatus> {
        self.status_reading(dir, prefix, MAX_STATUS_READ_BYTES)
    }

    fn status_reading(&self, dir: &Path, prefix: &str, limit: usize) -> Result<GitStatus> {
        let mut command = self.command(dir);
        command.args([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
            "--",
            ".",
        ]);
        let prefix_owned = prefix.to_owned();
        #[cfg(test)]
        record_git_command(&command, None);
        let streamed =
            run_streaming_with_timeout(command, self.timeout, Some(64 * 1024), move |stdout| {
                read_status(stdout, &prefix_owned, StatusBudget::default(), limit)
            })
            .map_err(|error| match error {
                BoundedCommandError::Timeout => self.timeout_error(dir, "status"),
                other => Error::msg(format!("run git: {other}")),
            })?;
        let mut status = streamed.value;
        if streamed.stopped_early {
            status.truncated = true;
            status.review_count = None;
        } else if !streamed.status.success() {
            let errors = String::from_utf8_lossy(&streamed.stderr).trim().to_owned();
            return Err(Error::msg(format!("git status: {errors}")));
        }
        Ok(status)
    }

    /// Whether `dir` is, or is inside, a folder git ignores, where `ls-files`
    /// lists nothing though the tree shows everything.
    pub fn try_ignores(&self, dir: &Path) -> Result<bool> {
        let mut command = self.command(dir);
        command.args(["check-ignore", "-q", "--", "."]);
        let output = self.run_command(dir, "check-ignore", command)?;
        Ok(output.status.success())
    }

    pub fn ignores(&self, dir: &Path) -> bool {
        self.try_ignores(dir).unwrap_or(false)
    }

    /// The files under `dir` that git does not ignore, tracked or not,
    /// relative to `dir`, and whether `budget` ran out first, which stops git.
    /// Tracked files since deleted, submodules (`160000`) and nested
    /// repositories are filtered out via `git ls-files` tags/modes without
    /// stat'ing clean tracked files; only dirty/special tracked entries are
    /// checked on disk to omit directories replacing tracked files.
    ///
    /// On Git 2.31+, `--no-deduplicate` guarantees the unified single-pass
    /// loop where all tags/stages for a path are adjacent. Older gits refuse
    /// `--no-deduplicate` with exit 129 and fall back to a bounded two-step
    /// pass (dirty/deleted overlay first, then single-pass `--cached --others
    /// --stage`) remembered for subsequent calls.
    pub fn files(&self, dir: &Path, budget: &mut IndexBudget) -> Result<(Vec<String>, bool)> {
        let deadline = std::time::Instant::now() + self.timeout;
        if self.ls_files_without_no_dedup.load(Ordering::Relaxed) {
            return self.files_legacy(dir, budget, deadline);
        }

        let mut command = self.command(dir);
        command
            .args([
                "ls-files",
                "-z",
                "-v",
                "--no-deduplicate",
                "--cached",
                "--others",
                "--exclude-standard",
                "--deleted",
                "--modified",
                "--stage",
            ])
            .stderr(Stdio::null());
        let dir_owned = dir.to_path_buf();
        let mut attempt_budget = budget.clone();
        #[cfg(test)]
        let stat_counter = current_file_stat_counter();
        #[cfg(test)]
        record_git_command(&command, None);
        let streamed = run_streaming_with_timeout(command, self.timeout, None, move |stdout| {
            let (files, truncated) = read_ls_files(
                stdout,
                &dir_owned,
                &mut attempt_budget,
                None,
                #[cfg(test)]
                stat_counter.as_deref(),
            )?;
            Ok(((files, attempt_budget), truncated))
        })
        .map_err(|error| match error {
            BoundedCommandError::Timeout => self.timeout_error(dir, "ls-files"),
            other => Error::msg(format!("run git: {other}")),
        })?;
        let (mut files, returned_budget) = streamed.value;
        let truncated = streamed.stopped_early;
        if !truncated && !streamed.status.success() {
            if streamed.status.code() == Some(129) {
                let result = self.files_legacy(dir, budget, deadline)?;
                self.ls_files_without_no_dedup
                    .store(true, Ordering::Relaxed);
                return Ok(result);
            }
            return Err(Error::msg(format!("git ls-files: {}", streamed.status)));
        }
        *budget = returned_budget;
        files.sort_unstable();
        files.dedup();
        Ok((files, truncated))
    }

    fn files_legacy(
        &self,
        dir: &Path,
        budget: &mut IndexBudget,
        deadline: std::time::Instant,
    ) -> Result<(Vec<String>, bool)> {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(self.timeout_error(dir, "ls-files"));
        }
        let mut dirty_cmd = self.command(dir);
        dirty_cmd
            .args(["ls-files", "-z", "-v", "--deleted", "--modified"])
            .stderr(Stdio::null());
        #[cfg(test)]
        record_git_command(&dirty_cmd, None);
        let dirty_streamed = run_streaming_with_timeout(dirty_cmd, remaining, None, |stdout| {
            let overlay = read_legacy_dirty_overlay(stdout)?;
            let stopped = overlay.incomplete;
            Ok((overlay, stopped))
        })
        .map_err(|error| match error {
            BoundedCommandError::Timeout => self.timeout_error(dir, "ls-files"),
            other => Error::msg(format!("run git: {other}")),
        })?;
        let overlay = dirty_streamed.value;
        if !dirty_streamed.stopped_early && !dirty_streamed.status.success() {
            return Err(Error::msg(format!(
                "git ls-files: {}",
                dirty_streamed.status
            )));
        }

        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(self.timeout_error(dir, "ls-files"));
        }
        let mut list_cmd = self.command(dir);
        list_cmd
            .args([
                "ls-files",
                "-z",
                "-v",
                "--cached",
                "--others",
                "--exclude-standard",
                "--stage",
            ])
            .stderr(Stdio::null());
        let dir_owned = dir.to_path_buf();
        let mut moved_budget = std::mem::take(budget);
        #[cfg(test)]
        let stat_counter = current_file_stat_counter();
        #[cfg(test)]
        record_git_command(&list_cmd, None);
        let streamed = run_streaming_with_timeout(list_cmd, remaining, None, move |stdout| {
            let (files, truncated) = read_ls_files(
                stdout,
                &dir_owned,
                &mut moved_budget,
                Some(&overlay),
                #[cfg(test)]
                stat_counter.as_deref(),
            )?;
            Ok(((files, moved_budget), truncated))
        })
        .map_err(|error| match error {
            BoundedCommandError::Timeout => self.timeout_error(dir, "ls-files"),
            other => Error::msg(format!("run git: {other}")),
        })?;
        let (mut files, returned_budget) = streamed.value;
        *budget = returned_budget;
        let truncated = streamed.stopped_early;
        if !truncated && !streamed.status.success() {
            return Err(Error::msg(format!("git ls-files: {}", streamed.status)));
        }
        files.sort_unstable();
        files.dedup();
        Ok((files, truncated))
    }

    /// One run, except on a git before 2.36, which lacks `-z`: there the
    /// first list is refused and retried without it, and later lists run
    /// without it once (Jason, 2026-11-04).
    pub fn worktrees(&self, dir: &Path) -> Result<Vec<WorktreeEntry>> {
        self.worktrees_with_full_commits(dir)
            .map(|entries| entries.into_iter().map(|(entry, _)| entry).collect())
    }

    pub fn worktrees_with_full_commits(
        &self,
        dir: &Path,
    ) -> Result<Vec<(WorktreeEntry, Option<String>)>> {
        let normalize = |mut entries: Vec<(WorktreeEntry, Option<String>)>| {
            for (entry, _) in &mut entries {
                let mapped = self.translate_git_output_path(&entry.path.to_string_lossy());
                entry.path = runner_core::app_paths::normalize_checkout_path(&mapped);
            }
            entries
        };
        let lines = |git: &Self| {
            git.run(dir, &["worktree", "list", "--porcelain"])
                .map(|stdout| normalize(parse_worktrees_with_full_commits(&stdout, b'\n')))
        };
        if self.worktree_list_without_z.load(Ordering::Relaxed) {
            return lines(self);
        }
        match self.run(dir, &["worktree", "list", "--porcelain", "-z"]) {
            Ok(stdout) => Ok(normalize(parse_worktrees_with_full_commits(&stdout, b'\0'))),
            Err(error) if error.is_timeout() => Err(error),
            Err(error) => {
                let worktrees = lines(self).map_err(|_| error)?;
                self.worktree_list_without_z.store(true, Ordering::Relaxed);
                Ok(worktrees)
            }
        }
    }

    /// Counts uncommitted files in `dir` via `git status --porcelain=v2 -z`.
    pub fn worktree_uncommitted_count(&self, dir: &Path) -> Option<usize> {
        if !runner_core::app_paths::is_existing_dir(dir) {
            return None;
        }
        let stdout = self
            .run(
                dir,
                &[
                    "--no-optional-locks",
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--untracked-files=all",
                    "--ignored=no",
                    "--ignore-submodules=dirty",
                ],
            )
            .ok()?;
        Some(count_uncommitted_porcelain(&stdout))
    }

    /// Populates `uncommitted` on non-prunable worktrees in parallel.
    pub fn populate_worktree_uncommitted(&self, entries: &mut [WorktreeEntry]) {
        let targets: Vec<(usize, PathBuf)> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                !entry.prunable && runner_core::app_paths::is_existing_dir(&entry.path)
            })
            .map(|(idx, entry)| (idx, entry.path.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        if targets.len() == 1 {
            let (idx, path) = &targets[0];
            entries[*idx].uncommitted = self.worktree_uncommitted_count(path);
            return;
        }
        let counts: Vec<std::sync::Mutex<Option<usize>>> = (0..targets.len())
            .map(|_| std::sync::Mutex::new(None))
            .collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = targets.len().min(8);
        #[cfg(test)]
        let git_recorder = current_git_recorder();
        let (next, targets_ref, counts_ref) = (&next, &targets, &counts);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                #[cfg(test)]
                let git_recorder = git_recorder.clone();
                scope.spawn(move || {
                    let work = || loop {
                        let slot = next.fetch_add(1, Ordering::Relaxed);
                        let Some((_, path)) = targets_ref.get(slot) else {
                            break;
                        };
                        *counts_ref[slot].lock().unwrap() = self.worktree_uncommitted_count(path);
                    };
                    #[cfg(test)]
                    with_git_recorder(git_recorder, work);
                    #[cfg(not(test))]
                    work();
                });
            }
        });
        for ((idx, _), count) in targets.into_iter().zip(counts) {
            entries[idx].uncommitted = count.into_inner().unwrap();
        }
    }
}

/// Parses the 4 lines emitted by `git rev-parse --show-toplevel
/// --absolute-git-dir --show-prefix --git-common-dir`. When `wsl_distro` is
/// `Some`, leading-`/` Linux paths (including `--git-common-dir` for linked
/// worktrees) are mapped to `\\wsl.localhost\<distro>\…` **before** joining
/// relative paths against `dir` (#988).
pub(crate) fn parse_rev_parse_output(
    dir: &Path,
    stdout: &str,
    wsl_distro: Option<&str>,
) -> Option<RepoPaths> {
    let mut lines = stdout.split('\n');
    let (Some(top), Some(git_dir)) = (
        lines
            .next()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty()),
        lines
            .next()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty()),
    ) else {
        return None;
    };
    let prefix = lines
        .next()
        .map(|l| l.trim_end_matches('\r'))
        .unwrap_or_default();
    let common_dir = lines
        .next()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())?;
    let map_output = |raw: &str| -> PathBuf {
        if let Some(distro) = wsl_distro {
            if raw.starts_with('/') {
                return PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(distro, raw));
            }
        }
        PathBuf::from(raw)
    };
    let top_path = map_output(top);
    let git_dir_path = map_output(git_dir);
    let common_dir_path = if let Some(distro) = wsl_distro {
        if common_dir.starts_with('/') {
            PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(distro, common_dir))
        } else if top.starts_with('/') {
            // Resolve relative `common_dir` (e.g. `.git` or `../../.git`)
            // against git's physical `top/prefix` in POSIX space so symlinks,
            // `\\wsl$\` inputs, and `..` segments normalize cleanly (#988).
            let physical_cwd = if prefix.is_empty() {
                top.trim_end_matches('/').to_owned()
            } else {
                format!(
                    "{}/{}",
                    top.trim_end_matches('/'),
                    prefix.trim_end_matches('/')
                )
            };
            let resolved = runner_core::wsl_paths::normalize_linux_path(&format!(
                "{physical_cwd}/{common_dir}"
            ));
            PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(distro, &resolved))
        } else if let Some(dir_unc) = runner_core::wsl_paths::parse_wsl_unc(&dir.to_string_lossy())
        {
            let resolved = runner_core::wsl_paths::normalize_linux_path(&format!(
                "{}/{}",
                dir_unc.linux_path.trim_end_matches('/'),
                common_dir
            ));
            PathBuf::from(runner_core::wsl_paths::linux_to_wsl_unc(distro, &resolved))
        } else {
            dir.join(common_dir)
        }
    } else {
        dir.join(common_dir)
    };
    Some(RepoPaths {
        top: runner_core::app_paths::normalize_checkout_path(&top_path),
        git_dir: git_dir_path,
        common_dir: common_dir_path,
        prefix: prefix.to_owned(),
    })
}

/// Upper bound on the `<tag> <mode> <oid> <stage>\t` prefix (76 bytes even for
/// SHA-256 object IDs), leaving headroom without letting an unterminated stream
/// allocate unbounded memory.
const MAX_LS_FILES_HEADER_BYTES: usize = 128;

/// Upper bound on contiguous records git can emit for one index path (at most
/// 3 stages × 3 tags in real git); extra records beyond this still consume
/// budget so malformed duplicate streams terminate cleanly.
const MAX_RECORDS_PER_INDEX_PATH: usize = 16;

enum ReadRecord {
    Eof,
    Record,
    LimitExceeded,
}

fn read_nul_record_bounded(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<ReadRecord> {
    buf.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                ReadRecord::Eof
            } else {
                ReadRecord::LimitExceeded
            });
        }
        if let Some(pos) = available.iter().position(|&b| b == 0) {
            if buf.len().saturating_add(pos) > max_bytes {
                reader.consume(pos + 1);
                return Ok(ReadRecord::LimitExceeded);
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            return Ok(ReadRecord::Record);
        }
        if buf.len().saturating_add(available.len()) > max_bytes {
            let take = max_bytes.saturating_sub(buf.len());
            reader.consume(take);
            return Ok(ReadRecord::LimitExceeded);
        }
        buf.extend_from_slice(available);
        let n = available.len();
        reader.consume(n);
    }
}

enum LsFilesRecord<'a> {
    Untracked(&'a [u8]),
    Index {
        tag: u8,
        is_file_mode: bool,
        path: &'a [u8],
    },
    Malformed,
}

fn parse_ls_files_record(record: &[u8]) -> LsFilesRecord<'_> {
    if record.len() < 2 || record[1] != b' ' {
        return LsFilesRecord::Malformed;
    }
    let tag = record[0];
    let rest = &record[2..];
    if tag == b'?' {
        return LsFilesRecord::Untracked(rest);
    }
    if !matches!(
        tag,
        b'H' | b'h' | b'S' | b's' | b'M' | b'm' | b'R' | b'r' | b'C' | b'c'
    ) {
        return LsFilesRecord::Malformed;
    }
    let Some(tab) = rest.iter().position(|&b| b == b'\t') else {
        return LsFilesRecord::Malformed;
    };
    let meta = &rest[..tab];
    let path = &rest[tab + 1..];
    let mut parts = meta.split(|&b| b == b' ');
    let (Some(mode), Some(oid), Some(stage), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return LsFilesRecord::Malformed;
    };
    if mode.is_empty() || oid.is_empty() || stage.is_empty() {
        return LsFilesRecord::Malformed;
    }
    LsFilesRecord::Index {
        tag,
        is_file_mode: !matches!(mode, b"160000" | b"040000"),
        path,
    }
}

struct PendingIndexPath {
    path: Vec<u8>,
    has_file_mode: bool,
    deleted: bool,
    needs_disk_check: bool,
    record_count: usize,
}

impl PendingIndexPath {
    fn new(path: &[u8], tag: u8, is_file_mode: bool) -> Self {
        let mut pending = Self {
            path: path.to_vec(),
            has_file_mode: false,
            deleted: false,
            needs_disk_check: false,
            record_count: 0,
        };
        pending.merge(tag, is_file_mode);
        pending
    }

    fn merge(&mut self, tag: u8, is_file_mode: bool) {
        if is_file_mode {
            self.has_file_mode = true;
        }
        match tag {
            b'H' => {}
            b'R' | b'r' => self.deleted = true,
            b'C' | b'c' | b'M' | b'm' | b'S' | b's' | b'h' => self.needs_disk_check = true,
            _ => {}
        }
        self.record_count += 1;
    }
}

/// Upper bound on a single legacy `git ls-files -z -v --deleted --modified`
/// record (far beyond OS path limits, stopping runaway streams quickly).
const MAX_LEGACY_DIRTY_RECORD_BYTES: usize = 64 * 1024 + MAX_LS_FILES_HEADER_BYTES;

#[derive(Default)]
struct LegacyDirtyOverlay {
    deleted: std::collections::HashSet<Vec<u8>>,
    modified: std::collections::HashSet<Vec<u8>>,
    incomplete: bool,
}

fn read_legacy_dirty_overlay(stdout: impl Read) -> std::io::Result<LegacyDirtyOverlay> {
    read_legacy_dirty_overlay_bounded(
        stdout,
        runner_core::protocol::files::MAX_INDEX_FILES,
        runner_core::protocol::files::MAX_INDEX_BYTES,
    )
}

fn read_legacy_dirty_overlay_bounded(
    stdout: impl Read,
    max_entries: usize,
    max_bytes: usize,
) -> std::io::Result<LegacyDirtyOverlay> {
    let mut reader = BufReader::new(stdout);
    let mut record = Vec::new();
    let mut overlay = LegacyDirtyOverlay::default();
    let mut stored_bytes = 0usize;

    loop {
        match read_nul_record_bounded(&mut reader, &mut record, MAX_LEGACY_DIRTY_RECORD_BYTES)? {
            ReadRecord::Eof => break,
            ReadRecord::LimitExceeded => {
                overlay.incomplete = true;
                break;
            }
            ReadRecord::Record => {}
        }
        if record.len() < 2 || record[1] != b' ' {
            overlay.incomplete = true;
            break;
        }
        let tag = record[0];
        let path = &record[2..];
        let (target_deleted, target_modified) = match tag {
            b'R' | b'r' => (true, false),
            b'C' | b'c' => (false, true),
            _ => continue,
        };
        if target_deleted {
            if !overlay.deleted.contains(path) {
                let removed_mod = overlay.modified.remove(path);
                if !removed_mod {
                    if overlay.deleted.len() + overlay.modified.len() >= max_entries
                        || stored_bytes.saturating_add(path.len()) > max_bytes
                    {
                        overlay.incomplete = true;
                        break;
                    }
                    stored_bytes = stored_bytes.saturating_add(path.len());
                }
                overlay.deleted.insert(path.to_vec());
            }
        } else if target_modified
            && !overlay.deleted.contains(path)
            && !overlay.modified.contains(path)
        {
            if overlay.deleted.len() + overlay.modified.len() >= max_entries
                || stored_bytes.saturating_add(path.len()) > max_bytes
            {
                overlay.incomplete = true;
                break;
            }
            stored_bytes = stored_bytes.saturating_add(path.len());
            overlay.modified.insert(path.to_vec());
        }
    }

    Ok(overlay)
}

fn read_ls_files(
    stdout: impl Read,
    dir: &Path,
    budget: &mut IndexBudget,
    legacy: Option<&LegacyDirtyOverlay>,
    #[cfg(test)] stat_counter: Option<&std::sync::atomic::AtomicUsize>,
) -> std::io::Result<(Vec<String>, bool)> {
    let mut reader = BufReader::new(stdout);
    let mut files = Vec::new();
    let mut record = Vec::new();
    let mut pending: Option<PendingIndexPath> = None;
    let mut truncated = false;

    let flush_pending = |pending: &mut Option<PendingIndexPath>,
                         budget: &mut IndexBudget,
                         files: &mut Vec<String>|
     -> bool {
        let Some(entry) = pending.take() else {
            return true;
        };
        if !budget.take(&entry.path) {
            return false;
        }
        let deleted =
            entry.deleted || legacy.is_some_and(|overlay| overlay.deleted.contains(&entry.path));
        if deleted || !entry.has_file_mode {
            return true;
        }
        let needs_disk_check = entry.needs_disk_check
            || legacy.is_some_and(|overlay| {
                overlay.incomplete || overlay.modified.contains(&entry.path)
            });
        let kept = if needs_disk_check {
            file_on_disk(
                dir,
                &entry.path,
                #[cfg(test)]
                stat_counter,
            )
        } else {
            valid_index_path(&entry.path)
        };
        if let Some(path) = kept {
            files.push(path);
        }
        true
    };

    loop {
        let max_bytes = budget.bytes().saturating_add(MAX_LS_FILES_HEADER_BYTES);
        match read_nul_record_bounded(&mut reader, &mut record, max_bytes)? {
            ReadRecord::Eof => {
                if !flush_pending(&mut pending, budget, &mut files) {
                    truncated = true;
                }
                break;
            }
            ReadRecord::LimitExceeded => {
                let _ = flush_pending(&mut pending, budget, &mut files);
                truncated = true;
                break;
            }
            ReadRecord::Record => {}
        }

        match parse_ls_files_record(&record) {
            LsFilesRecord::Untracked(path) => {
                if !flush_pending(&mut pending, budget, &mut files) {
                    truncated = true;
                    break;
                }
                if !budget.take(path) {
                    truncated = true;
                    break;
                }
                if let Some(path) = valid_index_path(path) {
                    files.push(path);
                }
            }
            LsFilesRecord::Index {
                tag,
                is_file_mode,
                path,
            } => {
                let same_path = pending
                    .as_ref()
                    .is_some_and(|current| current.path.as_slice() == path);
                if same_path {
                    let current = pending.as_mut().unwrap();
                    if current.record_count >= MAX_RECORDS_PER_INDEX_PATH && !budget.take(path) {
                        truncated = true;
                        break;
                    }
                    current.merge(tag, is_file_mode);
                } else {
                    if !flush_pending(&mut pending, budget, &mut files) {
                        truncated = true;
                        break;
                    }
                    pending = Some(PendingIndexPath::new(path, tag, is_file_mode));
                }
            }
            LsFilesRecord::Malformed => {
                if !flush_pending(&mut pending, budget, &mut files) {
                    truncated = true;
                    break;
                }
                if !budget.take(&record) {
                    truncated = true;
                    break;
                }
            }
        }
    }

    Ok((files, truncated))
}

fn valid_index_path(record: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(record).ok()?;
    (!path.is_empty() && !path.ends_with('/')).then(|| path.to_owned())
}

/// A record of `git ls-files` as a path, if it names a non-directory entry on disk.
fn file_on_disk(
    dir: &Path,
    record: &[u8],
    #[cfg(test)] stat_counter: Option<&std::sync::atomic::AtomicUsize>,
) -> Option<String> {
    let path = valid_index_path(record)?;
    #[cfg(test)]
    if let Some(counter) = stat_counter {
        counter.fetch_add(1, Ordering::Relaxed);
    }
    let kind = dir.join(&path).symlink_metadata().ok()?.file_type();
    (!kind.is_dir()).then_some(path)
}

/// Parses `git status` as it comes, up to `limit` bytes of it, and whether
/// there was more. One byte past the limit is read to tell.
fn read_status(
    stdout: impl Read,
    prefix: &str,
    budget: StatusBudget,
    limit: usize,
) -> std::io::Result<(GitStatus, bool)> {
    let mut read = 0;
    let mut overflowed = false;
    let mut failed = None;
    let fields = BufReader::new(stdout.take(limit as u64 + 1))
        .split(0)
        .map_while(|field| {
            let field = field.map_err(|error| failed = Some(error)).ok()?;
            read += field.len() + 1;
            overflowed = read > limit;
            (!overflowed).then_some(field)
        });
    let mut status = parse_status_fields(fields, prefix, budget);
    if overflowed {
        status.truncated = true;
        status.review_count = None;
    }
    match failed {
        Some(error) => Err(error),
        None => Ok((status, overflowed)),
    }
}

/// What a [`GitStatus`] may still list. Past it, paths are only counted.
pub struct StatusBudget {
    entries: usize,
    entry_bytes: usize,
    ignored: usize,
    ignored_bytes: usize,
}

impl Default for StatusBudget {
    fn default() -> Self {
        Self::new(
            MAX_STATUS_PATHS,
            MAX_STATUS_ENTRY_BYTES,
            MAX_STATUS_IGNORED_BYTES,
        )
    }
}

impl StatusBudget {
    pub fn new(paths: usize, entry_bytes: usize, ignored_bytes: usize) -> Self {
        Self {
            entries: paths,
            entry_bytes,
            ignored: paths,
            ignored_bytes,
        }
    }

    /// Spends `value`'s size in encoded JSON, with a comma, from `bytes`, and
    /// one path from `paths`; false, spending nothing, when it does not fit.
    fn take(paths: &mut usize, bytes: &mut usize, value: &impl serde::Serialize) -> bool {
        let size =
            serde_json::to_vec(value).map_or(usize::MAX, |json| json.len().saturating_add(1));
        if *paths == 0 || size > *bytes {
            return false;
        }
        *paths -= 1;
        *bytes -= size;
        true
    }
}

fn is_dirty_only_submodule(x: char, y: char, sub: &str) -> bool {
    sub.starts_with('S') && x == '.' && y == 'M' && sub.as_bytes().get(1) != Some(&b'C')
}

/// Parses `git status --porcelain=v2 -z`, split at its NULs. Paths are relative
/// to the checkout's top; `prefix` is the root's folder below it, and paths
/// outside that folder are dropped. Every field is read whatever `budget`
/// allows, so the count stays right and the ignored paths, which come last,
/// are kept when the changes alone run out of it.
pub fn parse_status_fields(
    mut fields: impl Iterator<Item = impl AsRef<[u8]>>,
    prefix: &str,
    mut budget: StatusBudget,
) -> GitStatus {
    let mut entries = Vec::new();
    let mut changed = 0;
    let mut review_paths = std::collections::HashSet::new();
    let mut ignored = Vec::new();
    let mut root_ignored = false;
    let mut entries_full = false;
    let mut ignored_full = false;
    let relative = |path: &str| path.strip_prefix(prefix).map(str::to_owned);
    let mut add = |entry: StatusEntry| {
        changed += usize::from(entry.is_changed_file());
        entries_full = entries_full
            || !StatusBudget::take(&mut budget.entries, &mut budget.entry_bytes, &entry);
        if !entries_full {
            entries.push(entry);
        }
    };
    while let Some(field) = fields.next() {
        let field = String::from_utf8_lossy(field.as_ref()).into_owned();
        let Some((kind, rest)) = field.split_once(' ') else {
            continue;
        };
        let (xy, sub, path, from) = match kind {
            "1" => match rest.splitn(8, ' ').collect::<Vec<_>>()[..] {
                [xy, sub, _, _, _, _, _, path] => (xy, sub, path, None),
                _ => continue,
            },
            "2" => {
                let from = fields
                    .next()
                    .map(|from| String::from_utf8_lossy(from.as_ref()).into_owned());
                match rest.splitn(9, ' ').collect::<Vec<_>>()[..] {
                    [xy, sub, _, _, _, _, _, _, path] => (xy, sub, path, from),
                    _ => continue,
                }
            }
            "u" => {
                if let [_, _, _, _, _, _, _, _, _, path] =
                    rest.splitn(10, ' ').collect::<Vec<_>>()[..]
                {
                    if let Some(path) = relative(path) {
                        if !path.ends_with('/') {
                            review_paths.insert(path.clone());
                        }
                        add(StatusEntry {
                            path,
                            status: FileStatus::Unmerged,
                        });
                    }
                }
                continue;
            }
            "?" => {
                if let Some(path) = relative(rest) {
                    if !path.ends_with('/') {
                        review_paths.insert(path.clone());
                    }
                    add(StatusEntry {
                        path,
                        status: FileStatus::Untracked,
                    });
                }
                continue;
            }
            "!" => {
                // Inside an ignored folder, git names that folder, an
                // ancestor of the root or the root itself.
                if !prefix.is_empty() && rest.ends_with('/') && prefix.starts_with(rest) {
                    root_ignored = true;
                } else if let Some(path) = relative(rest) {
                    ignored_full = ignored_full
                        || !StatusBudget::take(
                            &mut budget.ignored,
                            &mut budget.ignored_bytes,
                            &path,
                        );
                    if !ignored_full {
                        ignored.push(path);
                    }
                }
                continue;
            }
            _ => continue,
        };
        let Some(mut path) = relative(path) else {
            continue;
        };
        let mut codes = xy.chars();
        let (x, y) = (codes.next().unwrap_or('.'), codes.next().unwrap_or('.'));
        if !path.ends_with('/') && !is_dirty_only_submodule(x, y, sub) {
            review_paths.insert(path.clone());
        }
        if sub.starts_with('S') {
            path.push('/');
        }
        let status = if y == 'D' {
            FileStatus::Deleted
        } else if x == 'R' {
            let from = from.unwrap_or_default();
            FileStatus::Renamed {
                from: relative(&from).unwrap_or(from),
            }
        } else if x == 'A' || x == 'C' {
            FileStatus::Added
        } else if x == 'D' {
            FileStatus::Deleted
        } else {
            FileStatus::Modified
        };
        add(StatusEntry { path, status });
    }
    GitStatus {
        entries,
        changed,
        review_count: Some(review_paths.len()),
        ignored,
        root_ignored,
        truncated: entries_full || ignored_full,
        ignored_index: Default::default(),
    }
}

/// Parses `git worktree list --porcelain`, whose fields end with `separator`
/// (NUL under `-z`, a newline otherwise) and whose records end with an empty
/// field. The first record is the main checkout.
pub fn parse_worktrees(bytes: &[u8], separator: u8) -> Vec<WorktreeEntry> {
    parse_worktrees_with_full_commits(bytes, separator)
        .into_iter()
        .map(|(entry, _)| entry)
        .collect()
}

pub fn parse_worktrees_with_full_commits(
    bytes: &[u8],
    separator: u8,
) -> Vec<(WorktreeEntry, Option<String>)> {
    let mut worktrees = Vec::new();
    let mut current: Option<(WorktreeEntry, Option<String>)> = None;
    for field in bytes.split(|byte| *byte == separator) {
        let field = String::from_utf8_lossy(field);
        if field.is_empty() {
            worktrees.extend(current.take());
            continue;
        }
        let (key, value) = field.split_once(' ').unwrap_or((&field, ""));
        if key == "worktree" {
            worktrees.extend(current.take());
            current = Some((
                WorktreeEntry {
                    path: PathBuf::from(value),
                    branch: None,
                    commit: None,
                    kind: if worktrees.is_empty() {
                        WorktreeKind::Main
                    } else {
                        WorktreeKind::Linked
                    },
                    locked: false,
                    prunable: false,
                    uncommitted: None,
                },
                None,
            ));
            continue;
        }
        let Some((entry, full_head)) = current.as_mut() else {
            continue;
        };
        match key {
            "HEAD" => {
                entry.commit = short_commit(value);
                *full_head = full_commit(value);
            }
            "branch" => {
                entry.branch = Some(
                    value
                        .strip_prefix("refs/heads/")
                        .unwrap_or(value)
                        .to_owned(),
                )
            }
            "locked" => entry.locked = true,
            "prunable" => entry.prunable = true,
            _ => {}
        }
    }
    worktrees.extend(current);
    worktrees
}

fn full_commit(sha: &str) -> Option<String> {
    (!sha.is_empty() && sha.bytes().any(|byte| byte != b'0')).then(|| sha.to_owned())
}

fn short_commit(sha: &str) -> Option<String> {
    (!sha.is_empty() && sha.bytes().any(|byte| byte != b'0')).then(|| sha.chars().take(7).collect())
}

pub fn count_uncommitted_porcelain(bytes: &[u8]) -> usize {
    let mut fields = bytes.split(|&b| b == 0).filter(|part| !part.is_empty());
    let mut paths = std::collections::HashSet::new();
    while let Some(field) = fields.next() {
        let field = String::from_utf8_lossy(field);
        let Some((kind, rest)) = field.split_once(' ') else {
            continue;
        };
        match kind {
            "1" => {
                if let [_, _, _, _, _, _, _, path] = rest.splitn(8, ' ').collect::<Vec<_>>()[..] {
                    paths.insert(path.to_owned());
                }
            }
            "2" => {
                let _ = fields.next();
                if let [_, _, _, _, _, _, _, _, path] = rest.splitn(9, ' ').collect::<Vec<_>>()[..]
                {
                    paths.insert(path.to_owned());
                }
            }
            "u" => {
                if let [_, _, _, _, _, _, _, _, _, path] =
                    rest.splitn(10, ' ').collect::<Vec<_>>()[..]
                {
                    if !path.ends_with('/') {
                        paths.insert(path.to_owned());
                    }
                }
            }
            "?" if !rest.ends_with('/') => {
                paths.insert(rest.to_owned());
            }
            _ => {}
        }
    }
    paths.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_git_passes_paths_literally_after_exec() {
        let git = Git::for_wsl(
            "Ubuntu".into(),
            None,
            None,
            "runner",
            Default::default(),
            Default::default(),
        );
        let mut cmd = git.command(Path::new(r"\\wsl.localhost\Ubuntu\home\alice"));
        cmd.args(["diff", "--", "src/O'Brien $HOME.txt"]);
        let args: Vec<_> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();
        assert_eq!(&args[4..6], &["--exec", "git"]);
        assert_eq!(&args[8..], &["diff", "--", "src/O'Brien $HOME.txt"]);
    }

    #[test]
    fn read_ls_files_handles_tags_modes_non_utf8_sha256_tabs_and_budgets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("dirty_file.txt"), "dirty").unwrap();
        std::fs::create_dir(dir.path().join("dirty_dir")).unwrap();
        std::fs::write(dir.path().join("assume_file.txt"), "ok").unwrap();
        std::fs::create_dir(dir.path().join("assume_dir")).unwrap();
        std::fs::write(dir.path().join("skip_present.txt"), "ok").unwrap();
        std::fs::write(dir.path().join("conflict.txt"), "merged?").unwrap();
        std::fs::create_dir(dir.path().join("conflict_dir")).unwrap();

        let sha256 = "a".repeat(64);
        let mut stream = Vec::new();
        let mut push = |bytes: &[u8]| {
            stream.extend_from_slice(bytes);
            stream.push(0);
        };
        // Untracked entries: regular, nested repo with trailing `/`, tab in name, non-UTF-8.
        push(b"? untracked.txt");
        push(b"? nested_repo/");
        push(b"? tab\tuntracked.txt");
        push(b"? bad_\xff_untracked.txt");
        // Clean tracked regular, executable, symlink, SHA-256 oid, tab in name, non-UTF-8.
        push(format!("H 100644 {H} 0\tclean.txt").as_bytes());
        push(format!("H 100755 {H} 0\tbin/run.sh").as_bytes());
        push(format!("H 120000 {H} 0\tbroken_link").as_bytes());
        push(format!("H 100644 {sha256} 0\tsha256.txt").as_bytes());
        push(format!("H 100644 {H} 0\ttab\ttracked.txt").as_bytes());
        let mut non_utf8_tracked = format!("H 100644 {H} 0\t").into_bytes();
        non_utf8_tracked.extend_from_slice(b"bad_\xff_tracked.txt");
        push(&non_utf8_tracked);
        // Deleted tracked file (`H` + `R` + `C`): omitted without stating.
        push(format!("H 100644 {H} 0\tdeleted.txt").as_bytes());
        push(format!("R 100644 {H} 0\tdeleted.txt").as_bytes());
        push(format!("C 100644 {H} 0\tdeleted.txt").as_bytes());
        // Submodule (`160000`) and sparse tree (`040000`): omitted without stating.
        push(format!("H 160000 {H} 0\tvendor/sub").as_bytes());
        push(format!("C 160000 {H} 0\tvendor/sub").as_bytes());
        push(format!("H 040000 {H} 0\tsparse/").as_bytes());
        // Dirty modified file vs dirty tracked file replaced by directory.
        push(format!("H 100644 {H} 0\tdirty_file.txt").as_bytes());
        push(format!("C 100644 {H} 0\tdirty_file.txt").as_bytes());
        push(format!("H 100644 {H} 0\tdirty_dir").as_bytes());
        push(format!("C 100644 {H} 0\tdirty_dir").as_bytes());
        // assume-unchanged (`h`) and skip-worktree (`S`) checked on disk.
        push(format!("h 100644 {H} 0\tassume_file.txt").as_bytes());
        push(format!("h 100644 {H} 0\tassume_dir").as_bytes());
        push(format!("S 100644 {H} 0\tskip_present.txt").as_bytes());
        push(format!("S 100644 {H} 0\tskip_missing.txt").as_bytes());
        // Unmerged multi-stage conflicts (git sorts the index by `(path, stage)`):
        // present file, deleted file, dir replacement, gitlink-only.
        for stage in 1..=3 {
            push(format!("M 100644 {H} {stage}\tconflict.txt").as_bytes());
            push(format!("C 100644 {H} {stage}\tconflict.txt").as_bytes());
        }
        for stage in 1..=3 {
            push(format!("M 100644 {H} {stage}\tconflict_deleted.txt").as_bytes());
            push(format!("R 100644 {H} {stage}\tconflict_deleted.txt").as_bytes());
        }
        for stage in 1..=3 {
            push(format!("M 100644 {H} {stage}\tconflict_dir").as_bytes());
        }
        for stage in 1..=3 {
            push(format!("M 160000 {H} {stage}\tconflict_submod").as_bytes());
        }

        let stats = std::sync::atomic::AtomicUsize::new(0);
        let mut budget = IndexBudget::default();
        let (mut files, truncated) =
            read_ls_files(&stream[..], dir.path(), &mut budget, None, Some(&stats)).unwrap();
        files.sort_unstable();
        assert!(!truncated);
        assert_eq!(
            files,
            vec![
                "assume_file.txt",
                "bin/run.sh",
                "broken_link",
                "clean.txt",
                "conflict.txt",
                "dirty_file.txt",
                "sha256.txt",
                "skip_present.txt",
                "tab\ttracked.txt",
                "tab\tuntracked.txt",
                "untracked.txt",
            ]
        );
        // Only the 8 dirty/special non-deleted entries were stat'd (dirty_file, dirty_dir,
        // assume_file, assume_dir, skip_present, skip_missing, conflict, conflict_dir).
        assert_eq!(stats.load(Ordering::Relaxed), 8);

        // Adversarial infinite duplicate stream for one path still truncates at IndexBudget.
        let mut dup_stream = Vec::new();
        for _ in 0..100 {
            dup_stream.extend_from_slice(format!("H 100644 {H} 0\tsame.txt\0").as_bytes());
        }
        let mut small_budget = IndexBudget::new(3, 1024);
        let (_, truncated) =
            read_ls_files(&dup_stream[..], dir.path(), &mut small_budget, None, None).unwrap();
        assert!(truncated);

        // Exact JSON byte budget counts path bytes, NOT `--stage` SHA header bytes.
        // `"a.txt",` = 8 bytes, `"b.txt",` = 8 bytes -> 16 bytes exact fit for 2 files.
        let two_files =
            format!("H 100644 {H} 0\ta.txt\0C 100644 {H} 0\ta.txt\0H 100644 {H} 0\tb.txt\0");
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        let mut exact = IndexBudget::new(2, 16);
        let (paths, truncated) =
            read_ls_files(two_files.as_bytes(), dir.path(), &mut exact, None, None).unwrap();
        assert!(!truncated);
        assert_eq!(paths, vec!["a.txt", "b.txt"]);
        let mut short = IndexBudget::new(2, 15);
        let (paths, truncated) =
            read_ls_files(two_files.as_bytes(), dir.path(), &mut short, None, None).unwrap();
        assert!(truncated);
        assert_eq!(paths, vec!["a.txt"]);
    }

    #[test]
    fn legacy_two_pass_ls_files_overlay_omits_deleted_and_replaced_dirs_under_exact_and_truncated_budgets(
    ) {
        let dir = tempfile::tempdir().unwrap();
        // `a.txt` is deleted on disk, `b.txt` is replaced by a directory,
        // `c.txt` is modified on disk, and `d.txt` is a clean tracked file.
        std::fs::create_dir(dir.path().join("b.txt")).unwrap();
        std::fs::write(dir.path().join("c.txt"), "modified\n").unwrap();
        std::fs::write(dir.path().join("d.txt"), "clean\n").unwrap();

        // Git < 2.31 step 1 (`ls-files -z -v --deleted --modified`):
        // deliberately puts `C` before `R` for `a.txt` to test order independence.
        let dirty_stream = b"C a.txt\0R a.txt\0C b.txt\0C c.txt\0";
        let overlay = read_legacy_dirty_overlay(&dirty_stream[..]).unwrap();
        assert!(!overlay.incomplete);
        assert!(overlay.deleted.contains(b"a.txt".as_slice()));
        assert!(!overlay.modified.contains(b"a.txt".as_slice()));
        assert!(overlay.modified.contains(b"b.txt".as_slice()));
        assert!(overlay.modified.contains(b"c.txt".as_slice()));

        // Git < 2.31 step 2 (`ls-files -z -v --cached --others --exclude-standard --stage`):
        // single index pass with no interleaved `R`/`C` records.
        let list_stream = format!(
            "H 100644 {H} 0\ta.txt\0\
             H 100644 {H} 0\tb.txt\0\
             H 100644 {H} 0\tc.txt\0\
             H 100644 {H} 0\td.txt\0"
        );

        // Full read: omits deleted `a.txt` (0 stats), omits dir `b.txt` (1 stat),
        // keeps modified `c.txt` (1 stat) and clean `d.txt` (0 stats).
        let stats = std::sync::atomic::AtomicUsize::new(0);
        let mut exact_budget = IndexBudget::new(4, 32); // 4 × (`"x.txt",` = 8 bytes)
        let (files, truncated) = read_ls_files(
            list_stream.as_bytes(),
            dir.path(),
            &mut exact_budget,
            Some(&overlay),
            Some(&stats),
        )
        .unwrap();
        assert!(!truncated);
        assert_eq!(files, vec!["c.txt", "d.txt"]);
        assert_eq!(
            stats.load(Ordering::Relaxed),
            2,
            "only dirty non-deleted paths (`b.txt`, `c.txt`) should be stat'd"
        );

        // Exact byte boundary minus 1 truncates before `d.txt`.
        let mut short_bytes = IndexBudget::new(4, 31);
        let (files, truncated) = read_ls_files(
            list_stream.as_bytes(),
            dir.path(),
            &mut short_bytes,
            Some(&overlay),
            None,
        )
        .unwrap();
        assert!(truncated);
        assert_eq!(files, vec!["c.txt"]);

        // Truncated prefix (`IndexBudget::new(2, 1024)`) stops after `a.txt` and `b.txt`
        // and leaks NEITHER the deleted file nor the directory replacement.
        let mut prefix_budget = IndexBudget::new(2, 1024);
        let (files, truncated) = read_ls_files(
            list_stream.as_bytes(),
            dir.path(),
            &mut prefix_budget,
            Some(&overlay),
            None,
        )
        .unwrap();
        assert!(truncated);
        assert!(
            files.is_empty(),
            "truncated prefix leaked entries: {files:?}"
        );

        // Bounded dirty overlay cap: hitting max entries sets `incomplete = true`,
        // causing Step 2 to safely fall back to `file_on_disk` without leaking.
        let capped = read_legacy_dirty_overlay_bounded(&dirty_stream[..], 1, 1024).unwrap();
        assert!(capped.incomplete);
        let mut budget = IndexBudget::default();
        let (files, truncated) = read_ls_files(
            list_stream.as_bytes(),
            dir.path(),
            &mut budget,
            Some(&capped),
            None,
        )
        .unwrap();
        assert!(!truncated);
        assert_eq!(files, vec!["c.txt", "d.txt"]);
    }

    fn parse_status(bytes: &[u8], prefix: &str) -> GitStatus {
        let fields = bytes.split(|byte| *byte == 0);
        parse_status_fields(fields, prefix, StatusBudget::default())
    }

    fn entry(path: &str, status: FileStatus) -> StatusEntry {
        StatusEntry {
            path: path.into(),
            status,
        }
    }

    const H: &str = "1111111111111111111111111111111111111111";

    fn porcelain(records: &[&str]) -> Vec<u8> {
        let mut bytes = records.join("\0").into_bytes();
        bytes.push(0);
        bytes
    }

    #[test]
    fn status_parses_every_record_kind() {
        let bytes = porcelain(&[
            &format!("1 .M N... 100644 100644 100644 {H} {H} src/a.rs"),
            &format!("1 A. N... 000000 100644 100644 {H} {H} added.txt"),
            &format!("1 AM N... 000000 100644 100644 {H} {H} added then edited.txt"),
            &format!("1 .D N... 100644 100644 000000 {H} {H} gone.txt"),
            &format!("1 D. N... 100644 000000 000000 {H} {H} staged gone.txt"),
            &format!("1 MM N... 100644 100644 100644 {H} {H} both.txt"),
            &format!("2 R. N... 100644 100644 100644 {H} {H} R100 new name.txt"),
            "old name.txt",
            &format!("2 C. N... 100644 100644 100644 {H} {H} C75 copy.txt"),
            "copied from.txt",
            &format!("u UU N... 100644 100644 100644 100644 {H} {H} {H} conflict.rs"),
            "? untracked dir/file with spaces.txt",
            "? new\nline.txt",
            "! target/",
            "! z.log",
        ]);
        let status = parse_status(&bytes, "");
        assert_eq!(
            status.entries,
            vec![
                entry("src/a.rs", FileStatus::Modified),
                entry("added.txt", FileStatus::Added),
                entry("added then edited.txt", FileStatus::Added),
                entry("gone.txt", FileStatus::Deleted),
                entry("staged gone.txt", FileStatus::Deleted),
                entry("both.txt", FileStatus::Modified),
                entry(
                    "new name.txt",
                    FileStatus::Renamed {
                        from: "old name.txt".into()
                    }
                ),
                entry("copy.txt", FileStatus::Added),
                entry("conflict.rs", FileStatus::Unmerged),
                entry("untracked dir/file with spaces.txt", FileStatus::Untracked),
                entry("new\nline.txt", FileStatus::Untracked),
            ]
        );
        assert_eq!(status.ignored, ["target/", "z.log"]);
        assert_eq!(status.changed, 9);
    }

    #[test]
    fn status_paths_are_made_relative_to_the_root_folder() {
        let bytes = porcelain(&[
            &format!("1 .M N... 100644 100644 100644 {H} {H} src/deep/x.rs"),
            &format!("2 R. N... 100644 100644 100644 {H} {H} R100 src/b.rs"),
            "src/a.rs",
            &format!("1 .M N... 100644 100644 100644 {H} {H} other/y.rs"),
            "? src/new.rs",
            "! src/gen/",
        ]);
        let status = parse_status(&bytes, "src/");
        assert_eq!(
            status.entries,
            vec![
                entry("deep/x.rs", FileStatus::Modified),
                entry(
                    "b.rs",
                    FileStatus::Renamed {
                        from: "a.rs".into()
                    }
                ),
                entry("new.rs", FileStatus::Untracked),
            ]
        );
        assert_eq!(status.ignored, ["gen/"]);
    }

    #[test]
    fn a_root_inside_an_ignored_folder_is_ignored() {
        for prefix in ["target/", "target/debug/"] {
            let status = parse_status(&porcelain(&["! target/"]), prefix);
            assert!(status.root_ignored, "{prefix}");
            assert!(status.ignored.is_empty());
        }
        let status = parse_status(&porcelain(&["! target/", "! src/gen/"]), "src/");
        assert!(!status.root_ignored);
        assert_eq!(status.ignored, ["gen/"]);
    }

    #[test]
    fn nested_repositories_and_submodules_are_folders() {
        let bytes = porcelain(&[
            &format!("1 .M S..U 160000 160000 160000 {H} {H} vendor/sub"),
            "? nested/",
            &format!("1 .M N... 100644 100644 100644 {H} {H} a.rs"),
        ]);
        let status = parse_status(&bytes, "");
        assert_eq!(
            status.entries,
            vec![
                entry("vendor/sub/", FileStatus::Modified),
                entry("nested/", FileStatus::Untracked),
                entry("a.rs", FileStatus::Modified),
            ]
        );
        assert_eq!(status.changed, 1);
    }

    #[test]
    fn a_status_past_its_limits_lists_what_fits_and_counts_the_rest() {
        let bytes = porcelain(&[
            &format!("1 .M N... 100644 100644 100644 {H} {H} a.rs"),
            "? b.rs",
            "? c.rs",
            "! target/",
            "! z.log",
        ]);
        let parse = |budget| parse_status_fields(bytes.split(|byte| *byte == 0), "", budget);

        let status = parse(StatusBudget::new(2, 1024, 1024));
        assert_eq!(
            status.entries,
            vec![
                entry("a.rs", FileStatus::Modified),
                entry("b.rs", FileStatus::Untracked),
            ]
        );
        assert_eq!(status.changed, 3);
        assert_eq!(status.ignored, ["target/", "z.log"], "their own budget");
        assert!(status.truncated);

        let status = parse(StatusBudget::new(1, 1024, 1024));
        assert_eq!(status.ignored, ["target/"]);
        assert!(status.truncated);

        let fits = parse(StatusBudget::new(3, 1024, 1024));
        assert_eq!(fits.entries.len(), 3);
        assert!(!parse(StatusBudget::new(9, 1024, 1024)).truncated);

        // The byte budget is the entry's size as JSON, comma included.
        let one = serde_json::to_vec(&entry("a.rs", FileStatus::Modified))
            .unwrap()
            .len()
            + 1;
        assert_eq!(parse(StatusBudget::new(9, one, 1024)).entries.len(), 1);
        assert_eq!(parse(StatusBudget::new(9, one - 1, 1024)).entries.len(), 0);
    }

    #[test]
    fn reading_stops_at_the_limit_wherever_it_falls() {
        // Each record is 6 bytes with its NUL.
        let bytes = porcelain(&["? a.r", "? b.r", "? c.r"]);
        let read = |limit| {
            let (status, overflowed) =
                read_status(&bytes[..], "", StatusBudget::default(), limit).unwrap();
            let paths = status.entries.into_iter().map(|entry| entry.path);
            (paths.collect::<Vec<_>>(), overflowed)
        };
        assert_eq!(
            read(100),
            (vec!["a.r".into(), "b.r".into(), "c.r".into()], false)
        );
        assert_eq!(
            read(bytes.len()),
            (vec!["a.r".into(), "b.r".into(), "c.r".into()], false),
            "output ending exactly at the limit is complete"
        );
        assert_eq!(
            read(bytes.len() - 6),
            (vec!["a.r".into(), "b.r".into()], true),
            "the limit on a NUL, with more to come"
        );
        assert_eq!(
            read(bytes.len() - 7),
            (vec!["a.r".into()], true),
            "the limit inside a record, which is not half read"
        );
        assert_eq!(read(0), (vec![], true));
    }

    #[test]
    fn a_status_cut_off_at_the_limit_is_truncated_rather_than_failed() {
        let fixture = crate::files::fixture::repo();
        let path = fixture.path();
        for index in 0..2_000 {
            std::fs::write(path.join(format!("new-{index}.txt")), "n").unwrap();
        }
        let whole = fixture.git.status(path, "").unwrap();
        assert!(!whole.truncated);
        assert_eq!(whole.changed, 2_000);
        for limit in [0, 64, 4_096] {
            let status = fixture.git.status_reading(path, "", limit).unwrap();
            assert!(status.truncated, "{limit}");
            assert!(status.changed < 2_000, "{limit}");
        }
    }

    #[test]
    fn a_status_at_its_limits_fits_a_wire_frame() {
        // The longest record per entry byte: every byte a control character,
        // which JSON writes as six.
        let path = "\u{1}".repeat(4096);
        let mut bytes = Vec::new();
        for index in 0..2_000 {
            bytes.extend_from_slice(format!("? {index}{path}\0").as_bytes());
        }
        for index in 0..1_000 {
            bytes.extend_from_slice(format!("! {index}{path}\0").as_bytes());
        }
        let status = parse_status(&bytes, "");
        assert!(status.truncated);
        assert_eq!(status.changed, 2_000);
        let event = runner_core::protocol::files::FilesStatusChanged {
            root: "/repo".into(),
            status,
            watch_id: 0,
            flush_seq: None,
            initial: false,
        };
        let frame =
            runner_core::protocol::wire::Frame::json(runner_core::protocol::wire::EVENT, &event)
                .unwrap();
        frame.check_size().unwrap();
    }

    #[test]
    fn empty_status_is_clean() {
        assert_eq!(
            parse_status(b"", ""),
            GitStatus {
                review_count: Some(0),
                ..GitStatus::default()
            }
        );
    }

    #[test]
    fn review_count_handles_deletions_renames_submodules_nested_repos_budget_and_cutoff() {
        // 1. Deletion-only: tree `changed` stays 0, badge `review_count` is Some(1).
        let del_only = porcelain(&[&format!("1 .D N... 100644 100644 000000 {H} {H} gone.rs")]);
        let del_status = parse_status(&del_only, "");
        assert_eq!(del_status.changed, 0);
        assert_eq!(del_status.review_count, Some(1));

        // 2. Mixed index + worktree, rename, conflict, untracked, ignored, nested repo,
        //    dirty-only submodules vs commit-changed submodules.
        let mixed = porcelain(&[
            &format!("1 MM N... 100644 100644 100644 {H} {H} both.rs"),
            &format!("1 AM N... 000000 100644 100644 {H} {H} added_edited.rs"),
            &format!("1 .D N... 100644 100644 000000 {H} {H} deleted.rs"),
            &format!("2 R. N... 100644 100644 100644 {H} {H} R100 renamed_dst.rs"),
            "renamed_src.rs",
            &format!("u UU N... 100644 100644 100644 100644 {H} {H} {H} conflict.rs"),
            "? untracked.rs",
            "? nested_repo/",
            "! target/",
            "! ignored.log",
            &format!("1 .M S..U 160000 160000 160000 {H} {H} vendor/dirty-untracked"),
            &format!("1 .M S.M. 160000 160000 160000 {H} {H} vendor/dirty-modified"),
            &format!("1 .M SC.. 160000 160000 160000 {H} {H} vendor/commit-unstaged"),
            &format!("1 M. SC.. 160000 160000 160000 {H} {H} vendor/commit-staged"),
        ]);
        let mixed_status = parse_status(&mixed, "");
        // Counted: both.rs, added_edited.rs, deleted.rs, renamed_dst.rs, conflict.rs,
        // untracked.rs, vendor/commit-unstaged, vendor/commit-staged = 8.
        // Excluded: nested_repo/, target/, ignored.log, vendor/dirty-untracked, vendor/dirty-modified.
        assert_eq!(mixed_status.review_count, Some(8));

        // 3. Pre-budget exact count when `StatusBudget` truncates transmitted entries.
        let tight = parse_status_fields(
            mixed.split(|b| *b == 0),
            "",
            StatusBudget::new(2, 1024, 1024),
        );
        assert!(tight.truncated);
        assert_eq!(tight.entries.len(), 2);
        assert_eq!(tight.review_count, Some(8));

        // 4. Cut-off stream (simulating 256 MB limit with a reduced byte cap) yields `None`.
        let (cut_off, overflowed) =
            read_status(&mixed[..], "", StatusBudget::default(), 64).unwrap();
        assert!(overflowed);
        assert_eq!(cut_off.review_count, None);

        // 5. Real git status cut-off sets `truncated: true` and `review_count: None`.
        let fixture = crate::files::fixture::repo();
        let path = fixture.path();
        for index in 0..40 {
            std::fs::write(path.join(format!("cut-{index}.txt")), "x").unwrap();
        }
        let full = fixture.git.status(path, "").unwrap();
        assert!(!full.truncated);
        assert_eq!(full.review_count, Some(40));
        let limited = fixture.git.status_reading(path, "", 64).unwrap();
        assert!(limited.truncated);
        assert_eq!(limited.review_count, None);
    }

    #[test]
    fn worktrees_parse_main_linked_detached_locked_and_prunable() {
        let records = [
            "worktree /repo/main",
            "HEAD 0123456789abcdef0123456789abcdef01234567",
            "branch refs/heads/main",
            "",
            "worktree /repo/.worktrees/feat with space",
            "HEAD 89abcdef0123456789abcdef0123456789abcdef",
            "branch refs/heads/feat/634-x",
            "",
            "worktree /repo/det",
            "HEAD 89abcdef0123456789abcdef0123456789abcdef",
            "detached",
            "",
            "worktree /repo/lk",
            "HEAD 89abcdef0123456789abcdef0123456789abcdef",
            "branch refs/heads/lk",
            "locked busy now",
            "",
            "worktree /repo/gone",
            "HEAD 89abcdef0123456789abcdef0123456789abcdef",
            "branch refs/heads/gone",
            "prunable gitdir file points to non-existent location",
            "",
        ];
        let expected = vec![
            WorktreeEntry {
                path: "/repo/main".into(),
                branch: Some("main".into()),
                commit: Some("0123456".into()),
                kind: WorktreeKind::Main,
                locked: false,
                prunable: false,
                uncommitted: None,
            },
            WorktreeEntry {
                path: "/repo/.worktrees/feat with space".into(),
                branch: Some("feat/634-x".into()),
                commit: Some("89abcde".into()),
                kind: WorktreeKind::Linked,
                locked: false,
                prunable: false,
                uncommitted: None,
            },
            WorktreeEntry {
                path: "/repo/det".into(),
                branch: None,
                commit: Some("89abcde".into()),
                kind: WorktreeKind::Linked,
                locked: false,
                prunable: false,
                uncommitted: None,
            },
            WorktreeEntry {
                path: "/repo/lk".into(),
                branch: Some("lk".into()),
                commit: Some("89abcde".into()),
                kind: WorktreeKind::Linked,
                locked: true,
                prunable: false,
                uncommitted: None,
            },
            WorktreeEntry {
                path: "/repo/gone".into(),
                branch: Some("gone".into()),
                commit: Some("89abcde".into()),
                kind: WorktreeKind::Linked,
                locked: false,
                prunable: true,
                uncommitted: None,
            },
        ];
        let mut nul = records.join("\0").into_bytes();
        nul.push(0);
        assert_eq!(parse_worktrees(&nul, b'\0'), expected);
        let mut lines = records.join("\n").into_bytes();
        lines.push(b'\n');
        assert_eq!(parse_worktrees(&lines, b'\n'), expected);
    }

    #[test]
    fn a_worktree_before_its_first_commit_has_no_commit() {
        let bytes = b"worktree /new\0HEAD 0000000000000000000000000000000000000000\0branch refs/heads/main\0\0";
        let worktrees = parse_worktrees(bytes, b'\0');
        assert_eq!(worktrees.len(), 1);
        assert_eq!(worktrees[0].commit, None);
        assert_eq!(worktrees[0].branch.as_deref(), Some("main"));
    }

    #[cfg(test)]
    fn wait_for_file(path: &Path, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while !path.exists() {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    #[cfg(unix)]
    fn wait_reaped(pid: i32, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            // `kill(pid, 0)` still returns 0 for a zombie, so `ESRCH`
            // proves the child exited AND was reaped.
            let res = unsafe { libc::kill(pid, 0) };
            if res == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn hanging_git_child_is_killed_with_tree_and_reaped_at_deadline_1511() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let pid_file = dir.path().join("pids.txt");
        let tmp_pid_file = dir.path().join("pids.tmp");
        let sep_ready = dir.path().join("sep.ready");
        let sep_tmp = dir.path().join("sep.tmp");
        let script_path = bin_dir.join("git");
        // Spawn both a same-group child and a separate-session/group helper
        // (`POSIX::setsid`) that keeps stdout/stderr open while the git parent
        // stays alive at timeout.
        let script = format!(
            "#!/bin/sh\nsleep 600 &\nsame_grp=$!\nperl -MPOSIX -e 'POSIX::setsid() > 0 or die $!; open my $f, \">\", $ARGV[0] or die $!; print $f $$; close $f; rename $ARGV[0], $ARGV[1] or die $!; sleep 600;' \"{}\" \"{}\" &\nsep_grp=$!\ntries=0\nwhile [ ! -f \"{}\" ]; do\n  kill -0 \"$sep_grp\" 2>/dev/null || {{ kill \"$same_grp\" 2>/dev/null; exit 1; }}\n  tries=$((tries + 1))\n  [ \"$tries\" -ge 100 ] && {{ kill \"$same_grp\" \"$sep_grp\" 2>/dev/null; exit 1; }}\n  sleep 0.05\ndone\nprintf '%s %s %s\\n' \"$$\" \"$same_grp\" \"$sep_grp\" > \"{}\"\nmv \"{}\" \"{}\"\nwait\n",
            sep_tmp.display(),
            sep_ready.display(),
            sep_ready.display(),
            tmp_pid_file.display(),
            tmp_pid_file.display(),
            pid_file.display(),
        );
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let git = Git::find(path_env)
            .unwrap()
            .with_timeout(Duration::from_millis(100));
        let gate = crate::files::PathLookupGate::new(Duration::from_secs(5));

        for mode in ["rev-parse", "status", "ls-files"] {
            struct DetachedHelperGuard(std::sync::Arc<std::sync::atomic::AtomicI32>);
            impl Drop for DetachedHelperGuard {
                fn drop(&mut self) {
                    let pid = self.0.load(std::sync::atomic::Ordering::Acquire);
                    if pid > 1 {
                        let _ = crate::session::process::kill_process(pid);
                        let _ = crate::session::process::wait_for_process_exit_until(
                            pid,
                            Instant::now() + Duration::from_secs(5),
                        );
                    }
                }
            }

            let _ = std::fs::remove_file(&pid_file);
            let _ = std::fs::remove_file(&tmp_pid_file);
            let _ = std::fs::remove_file(&sep_ready);
            let _ = std::fs::remove_file(&sep_tmp);
            let ready = pid_file.clone();
            let sep_pgid_diff = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let sep_pgid_flag = sep_pgid_diff.clone();
            let detached_pid_slot = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0));
            let detached_guard = DetachedHelperGuard(detached_pid_slot.clone());
            crate::session::process::bounded::test_hooks::on_next_before_deadline(
                dir.path(),
                move |parent_pid| {
                    assert!(
                        wait_for_file(&ready, Duration::from_secs(10)),
                        "{mode}: fake git did not reach ready state before deadline"
                    );
                    let raw = std::fs::read_to_string(&ready).unwrap();
                    let sep_pid: i32 = raw.split_whitespace().nth(2).unwrap().parse().unwrap();
                    detached_pid_slot.store(sep_pid, std::sync::atomic::Ordering::Release);
                    let sep_pgid = unsafe { libc::getpgid(sep_pid) };
                    if sep_pgid > 0 && sep_pgid != parent_pid as i32 {
                        sep_pgid_flag.store(true, std::sync::atomic::Ordering::Release);
                    }
                },
            );
            let git_run = git.clone();
            let dir_run = dir.path().to_path_buf();
            let err = gate
                .run(dir.path(), move |_| match mode {
                    "rev-parse" => git_run.try_rev_parse(&dir_run).map(|_| ()),
                    "status" => git_run.status(&dir_run, "").map(|_| ()),
                    "ls-files" => git_run
                        .files(&dir_run, &mut IndexBudget::default())
                        .map(|_| ()),
                    _ => unreachable!(),
                })
                .unwrap_err();
            assert!(err.is_timeout(), "{mode}: {err}");
            assert!(
                err.to_string().contains(&dir.path().display().to_string()),
                "{mode}: {err}"
            );
            assert!(
                sep_pgid_diff.load(std::sync::atomic::Ordering::Acquire),
                "{mode}: separate-group helper did not move to its own process group before timeout"
            );

            let raw = std::fs::read_to_string(&pid_file)
                .unwrap_or_else(|e| panic!("{mode}: fake git did not record pids: {e}"));
            let mut parts = raw.split_whitespace();
            let child_pid: i32 = parts.next().expect("child pid").parse().unwrap();
            let grandchild_pid: i32 = parts.next().expect("grandchild pid").parse().unwrap();
            let separate_group_pid: i32 =
                parts.next().expect("separate-group pid").parse().unwrap();

            assert!(
                wait_reaped(child_pid, Duration::from_secs(5)),
                "{mode}: git child {child_pid} was not killed and reaped"
            );
            assert!(
                crate::session::process::wait_for_process_exit_until(
                    grandchild_pid,
                    Instant::now() + Duration::from_secs(5),
                ),
                "{mode}: git grandchild {grandchild_pid} survived timeout"
            );
            // PathHold must release and the path must recover once the root is
            // reaped, even while the detached `setsid` helper still lives and
            // holds the inherited stdout/stderr pipes open.
            assert!(
                gate.wait_until_clear(dir.path(), Duration::from_secs(5)),
                "{mode}: path hold did not clear while detached helper still held stdout/stderr"
            );
            assert_eq!(
                gate.run(dir.path(), |_| Ok("recovered")).unwrap(),
                "recovered"
            );
            assert_eq!(
                unsafe { libc::kill(separate_group_pid, 0) },
                0,
                "{mode}: detached setsid helper {separate_group_pid} should remain alive across group kill and path recovery"
            );
            drop(detached_guard);
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_readiness_hook_cleans_up_spawned_tree_1511() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let pid_file = dir.path().join("pids.txt");
        let tmp_pid_file = dir.path().join("pids.tmp");
        let script_path = bin_dir.join("git");
        let script = format!(
            "#!/bin/sh\nsleep 600 &\nsame_grp=$!\nprintf '%s %s\\n' \"$$\" \"$same_grp\" > \"{}\"\nmv \"{}\" \"{}\"\nwait\n",
            tmp_pid_file.display(),
            tmp_pid_file.display(),
            pid_file.display(),
        );
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let git = Git::find(path_env)
            .unwrap()
            .with_timeout(Duration::from_secs(5));
        let gate = crate::files::PathLookupGate::new(Duration::from_secs(5));
        let ready = pid_file.clone();
        crate::session::process::bounded::test_hooks::on_next_before_deadline(
            dir.path(),
            move |_| {
                assert!(
                    wait_for_file(&ready, Duration::from_secs(10)),
                    "fake git did not record pids"
                );
                panic!("simulated readiness hook failure");
            },
        );

        let dir_owned = dir.path().to_path_buf();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            gate.run(dir.path(), move |_| git.try_rev_parse(&dir_owned))
        }));
        assert!(
            res.is_err() || matches!(res, Ok(Err(_))),
            "readiness panic must fail the lookup"
        );

        let raw = std::fs::read_to_string(&pid_file).expect("pids were recorded before panic");
        let mut parts = raw.split_whitespace();
        let child_pid: i32 = parts.next().unwrap().parse().unwrap();
        let same_grp_pid: i32 = parts.next().unwrap().parse().unwrap();

        assert!(
            wait_reaped(child_pid, Duration::from_secs(5)),
            "readiness failure must kill and reap git child {child_pid}"
        );
        assert!(
            crate::session::process::wait_for_process_exit_until(
                same_grp_pid,
                Instant::now() + Duration::from_secs(5),
            ),
            "readiness failure must kill same-group child {same_grp_pid}"
        );
        assert!(
            gate.wait_until_clear(dir.path(), Duration::from_secs(5)),
            "path hold must clear after failed readiness cleanup"
        );
    }

    #[cfg(windows)]
    #[test]
    fn hanging_git_child_is_killed_with_tree_and_reaped_at_deadline_1511() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let pid_file = dir.path().join("pids.txt");
        let tmp_pid_file = dir.path().join("pids.tmp");
        let script_path = bin_dir.join("git.cmd");
        let script = format!(
            "@echo off\r\npowershell -NoProfile -NonInteractive -Command \"$child = Start-Process -FilePath $env:ComSpec -ArgumentList '/d /c ping -n 60 127.0.0.1 >nul' -NoNewWindow -PassThru; Set-Content -Path '{}' -Value ($PID.ToString() + ' ' + $child.Id); Move-Item -Force '{}' '{}'; $child.WaitForExit()\"\r\n",
            tmp_pid_file.display(),
            tmp_pid_file.display(),
            pid_file.display()
        );
        std::fs::write(&script_path, script).unwrap();

        let path_env = format!(
            "{};{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let git = Git::find(path_env)
            .unwrap()
            .with_timeout(Duration::from_millis(150));

        let ready = pid_file.clone();
        crate::session::process::bounded::test_hooks::on_next_before_deadline(
            dir.path(),
            move |_| {
                assert!(
                    wait_for_file(&ready, Duration::from_secs(20)),
                    "fake git did not record child and grandchild PIDs before deadline"
                );
            },
        );
        let err = git.try_rev_parse(dir.path()).unwrap_err();
        assert!(err.is_timeout(), "{err}");
        let raw = std::fs::read_to_string(&pid_file).expect("pid file must exist");
        let pids: Vec<i32> = raw
            .split_whitespace()
            .map(|p| p.parse::<i32>().expect("numeric pid"))
            .collect();
        assert_eq!(pids.len(), 2, "expected parent and grandchild pids: {raw}");
        for pid in pids {
            assert!(
                crate::session::process::wait_for_process_exit_until(
                    pid,
                    Instant::now() + Duration::from_secs(5),
                ),
                "git process tree member {pid} survived timeout"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn delayed_reaper_retains_path_hold_until_cleanup_finishes_1511() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let script_path = bin_dir.join("git");
        std::fs::write(&script_path, "#!/bin/sh\nexec sleep 600\n").unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let git = Git::find(path_env)
            .unwrap()
            .with_timeout(Duration::from_millis(80));
        let gate = crate::files::PathLookupGate::new(Duration::from_secs(5));
        let (reap_entered, reap_release) =
            crate::session::process::bounded::test_hooks::hold_next_reap(dir.path());

        let git_probe = git.clone();
        let dir_owned = dir.path().to_path_buf();
        let err1 = gate
            .run(dir.path(), move |_| git_probe.try_rev_parse(&dir_owned))
            .expect_err("timed out git must return error");
        assert!(err1.is_timeout(), "{err1}");
        reap_entered
            .recv_timeout(Duration::from_secs(5))
            .expect("background reaper entered while holding path entry");

        // Immediate retry MUST fast-fail without spawning a new thread/child while
        // the detached reaper is still holding cleanup.
        let spawns_before = gate.spawn_count();
        let started = Instant::now();
        let err2 = gate
            .run(dir.path(), |_| Ok("should-not-run"))
            .expect_err("retry during delayed cleanup must fast-fail");
        assert!(err2.is_path_unavailable(), "{err2}");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(
            gate.spawn_count(),
            spawns_before,
            "retry during delayed cleanup must not spawn new work"
        );

        reap_release.send(()).unwrap();
        assert!(gate.wait_until_clear(dir.path(), Duration::from_secs(5)));
        assert_eq!(
            gate.run(dir.path(), |_| Ok("recovered")).unwrap(),
            "recovered"
        );
    }

    #[cfg(unix)]
    #[test]
    fn successful_command_leaves_detached_background_helper_alive_1511() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("helper.pid");
        let script_path = dir.path().join("ok-with-helper.sh");
        let script = format!(
            "#!/bin/sh\nsleep 60 </dev/null >/dev/null 2>&1 &\nprintf '%s' \"$!\" > \"{}\"\nprintf 'ok'\n",
            pid_file.display()
        );
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let mut cmd = Command::new(&script_path);
        cmd.current_dir(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::session::process::prepare_headless_fork(&mut cmd);
        let out = run_command_with_timeout(cmd, Duration::from_secs(5)).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"ok");

        let helper_pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = unsafe { libc::kill(helper_pid, 0) } == 0;
        let _ = crate::session::process::kill_process(helper_pid);
        assert!(
            alive,
            "ordinary successful command must not kill detached background helpers"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_spawn_worker_skips_os_spawn_and_releases_path_hold_1511() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let marker = dir.path().join("os-spawn-ran.marker");
        let script_path = bin_dir.join("git");
        let script = format!(
            "#!/bin/sh\nprintf 'ran' > \"{}\"\nexec sleep 600\n",
            marker.display()
        );
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let git = Git::find(path_env)
            .unwrap()
            .with_timeout(Duration::from_millis(80));
        let gate = crate::files::PathLookupGate::new(Duration::from_secs(5));
        let (spawn_entered, spawn_release) =
            crate::session::process::bounded::test_hooks::hold_next_spawn(dir.path());

        let git_probe = git.clone();
        let dir_owned = dir.path().to_path_buf();
        let started = Instant::now();
        let err = gate
            .run(dir.path(), move |_| git_probe.try_rev_parse(&dir_owned))
            .expect_err("delayed spawn worker must time out at command deadline");
        assert!(err.is_timeout(), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
        spawn_entered
            .recv_timeout(Duration::from_secs(5))
            .expect("spawn worker reached pre-spawn hold");

        let spawns_before = gate.spawn_count();
        let retry = gate
            .run(dir.path(), |_| Ok("should-not-run"))
            .expect_err("retry while delayed spawn worker is held must fast-fail");
        assert!(retry.is_path_unavailable(), "{retry}");
        assert_eq!(gate.spawn_count(), spawns_before);

        // Once released after cancellation, the worker must skip OS spawn and
        // drop its PathHold so the path clears immediately.
        spawn_release.send(()).unwrap();
        assert!(gate.wait_until_clear(dir.path(), Duration::from_secs(5)));
        assert!(
            !marker.exists(),
            "cancelled spawn worker must not launch OS process"
        );
        assert_eq!(
            gate.run(dir.path(), |_| Ok("recovered")).unwrap(),
            "recovered"
        );
    }

    #[cfg(unix)]
    #[test]
    fn in_progress_spawn_killed_and_reaped_while_retaining_path_hold_1511() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let pid_file = dir.path().join("late-child.pid");
        let tmp_pid_file = dir.path().join("late-child.pid.tmp");
        let script_path = bin_dir.join("git");
        let script = format!(
            "#!/bin/sh\nprintf '%s' \"$$\" > \"{}\"\nmv \"{}\" \"{}\"\nexec sleep 600\n",
            tmp_pid_file.display(),
            tmp_pid_file.display(),
            pid_file.display()
        );
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let git = Git::find(path_env)
            .unwrap()
            .with_timeout(Duration::from_millis(80));
        let gate = crate::files::PathLookupGate::new(Duration::from_secs(5));
        let (in_progress_entered, in_progress_release) =
            crate::session::process::bounded::test_hooks::hold_next_in_progress_spawn(dir.path());
        let (reap_entered, reap_release) =
            crate::session::process::bounded::test_hooks::hold_next_reap(dir.path());

        let git_probe = git.clone();
        let dir_owned = dir.path().to_path_buf();
        let started = Instant::now();
        let err = gate
            .run(dir.path(), move |_| git_probe.try_rev_parse(&dir_owned))
            .expect_err("in-progress spawn past deadline must time out");
        assert!(err.is_timeout(), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
        in_progress_entered
            .recv_timeout(Duration::from_secs(5))
            .expect("OS spawn finished and entered post-spawn hold");
        assert!(
            wait_for_file(&pid_file, Duration::from_secs(5)),
            "in-progress child should have launched and recorded its PID"
        );
        let child_pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // Release in-progress spawn: worker must terminate and reap the late
        // child while keeping PathHold until `child.wait()` completes.
        in_progress_release.send(()).unwrap();
        reap_entered
            .recv_timeout(Duration::from_secs(5))
            .expect("late-spawned child entered cleanup reaper");
        let spawns_before = gate.spawn_count();
        let retry_during_reap = gate
            .run(dir.path(), |_| Ok("should-not-run"))
            .expect_err("retry during late-spawn cleanup must still fast-fail");
        assert!(
            retry_during_reap.is_path_unavailable(),
            "{retry_during_reap}"
        );
        assert_eq!(gate.spawn_count(), spawns_before);

        reap_release.send(()).unwrap();
        assert!(
            wait_reaped(child_pid, Duration::from_secs(5)),
            "late-spawned child {child_pid} must be killed and reaped"
        );
        assert!(gate.wait_until_clear(dir.path(), Duration::from_secs(5)));
        assert_eq!(
            gate.run(dir.path(), |_| Ok("recovered")).unwrap(),
            "recovered"
        );
    }

    #[cfg(unix)]
    #[test]
    fn reaper_spawn_failure_reaps_inline_and_retains_path_hold_until_done_1511() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir(&bin_dir).unwrap();
        let pid_file = dir.path().join("child.pid");
        let tmp_pid_file = dir.path().join("child.pid.tmp");
        let script_path = bin_dir.join("git");
        let script = format!(
            "#!/bin/sh\nprintf '%s' \"$$\" > \"{}\"\nmv \"{}\" \"{}\"\nexec sleep 600\n",
            tmp_pid_file.display(),
            tmp_pid_file.display(),
            pid_file.display()
        );
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let git = Git::find(path_env)
            .unwrap()
            .with_timeout(Duration::from_millis(80));
        let gate = crate::files::PathLookupGate::new(Duration::from_secs(5));
        let ready = pid_file.clone();
        crate::session::process::bounded::test_hooks::on_next_before_deadline(
            dir.path(),
            move |_| {
                assert!(
                    wait_for_file(&ready, Duration::from_secs(5)),
                    "fake git did not record pid"
                );
            },
        );
        crate::session::process::bounded::test_hooks::fail_next_reaper_spawn(dir.path());
        let (reap_entered, reap_release) =
            crate::session::process::bounded::test_hooks::hold_next_reap(dir.path());

        let gate_worker = gate.clone();
        let dir_owned = dir.path().to_path_buf();
        let caller = std::thread::spawn(move || {
            let dir_inner = dir_owned.clone();
            gate_worker.run(&dir_owned, move |_| git.try_rev_parse(&dir_inner))
        });

        // Inline cleanup starts while the path is marked stuck and retains PathHold.
        reap_entered
            .recv_timeout(Duration::from_secs(5))
            .expect("inline cleanup must run when reaper thread spawn fails");
        let spawns_before = gate.spawn_count();
        let retry = gate
            .run(dir.path(), |_| Ok("should-not-run"))
            .expect_err("retry during inline cleanup must fast-fail");
        assert!(retry.is_path_unavailable(), "{retry}");
        assert_eq!(gate.spawn_count(), spawns_before);

        reap_release.send(()).unwrap();
        let err = caller
            .join()
            .unwrap()
            .expect_err("timed-out git must return error");
        assert!(err.is_timeout(), "{err}");
        let child_pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            wait_reaped(child_pid, Duration::from_secs(5)),
            "inline cleanup must kill and reap child {child_pid}"
        );
        assert!(gate.wait_until_clear(dir.path(), Duration::from_secs(5)));
        assert_eq!(
            gate.run(dir.path(), |_| Ok("recovered")).unwrap(),
            "recovered"
        );
    }

    #[cfg(windows)]
    #[allow(clippy::zombie_processes)]
    #[test]
    fn windows_helper_spawner_probe() {
        if std::env::var_os("RUNNER_TEST_WINDOWS_HELPER_PROBE").is_none() {
            return;
        }
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};

        // Clear `HANDLE_FLAG_INHERIT` on the probe's stdout/stderr pipe handles
        // before spawning `ping.exe`: Rust's `Command::spawn` inherits handles
        // without `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, so leaving these flags
        // set would copy the pipe writers into `ping.exe` and block EOF after
        // the probe exits.
        for handle in [
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            let ok = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
            assert_ne!(
                ok,
                0,
                "SetHandleInformation failed: {}",
                std::io::Error::last_os_error()
            );
        }

        let pid_tmp = std::env::var_os("RUNNER_TEST_HELPER_PID_TMP").unwrap();
        let pid_file = std::env::var_os("RUNNER_TEST_HELPER_PID_FILE").unwrap();
        let go_file = PathBuf::from(std::env::var_os("RUNNER_TEST_HELPER_GO_FILE").unwrap());
        let mut child = Command::new("ping.exe")
            .args(["-n", "60", "127.0.0.1"])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        std::fs::write(&pid_tmp, child.id().to_string()).unwrap();
        std::fs::rename(&pid_tmp, &pid_file).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !go_file.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !go_file.exists() {
            let _ = child.kill();
            let _ = child.wait();
            std::process::exit(1);
        }
        println!("runner-helper-ok");
    }

    #[cfg(windows)]
    #[test]
    fn successful_command_preserves_helper_while_cleanup_terminates_it_1511() {
        let dir = tempfile::tempdir().unwrap();
        let run_helper_probe =
            |name: &'static str, cleanup: bool| -> crate::session::process::RetainedProcessHandle {
                let pid_file = dir.path().join(format!("{name}.pid"));
                let pid_tmp = dir.path().join(format!("{name}.pid.tmp"));
                let go_file = dir.path().join(format!("{name}.go"));

                let (handle_tx, handle_rx) = std::sync::mpsc::channel();
                let pid_watch = pid_file.clone();
                let go_signal = go_file.clone();
                crate::session::process::bounded::test_hooks::on_next_before_deadline(
                    dir.path(),
                    move |_| {
                        assert!(
                            wait_for_file(&pid_watch, Duration::from_secs(15)),
                            "{name}: helper did not publish its PID"
                        );
                        let pid: u32 = std::fs::read_to_string(&pid_watch)
                            .unwrap()
                            .trim()
                            .parse()
                            .unwrap();
                        let handle = crate::session::process::RetainedProcessHandle::open(pid)
                            .expect("helper handle must open while process is still alive");
                        let _ = handle_tx.send(handle);
                        std::fs::write(&go_signal, "go").unwrap();
                    },
                );

                let mut cmd = Command::new(std::env::current_exe().unwrap());
                cmd.args([
                    "--exact",
                    "files::git::tests::windows_helper_spawner_probe",
                    "--nocapture",
                ])
                .env("RUNNER_TEST_WINDOWS_HELPER_PROBE", "1")
                .env("RUNNER_TEST_HELPER_PID_TMP", &pid_tmp)
                .env("RUNNER_TEST_HELPER_PID_FILE", &pid_file)
                .env("RUNNER_TEST_HELPER_GO_FILE", &go_file)
                .current_dir(dir.path())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
                let out = if cleanup {
                    crate::session::process::bounded::run_command_with_timeout_cleanup(
                        cmd,
                        Duration::from_secs(15),
                    )
                    .unwrap()
                } else {
                    run_command_with_timeout(cmd, Duration::from_secs(15)).unwrap()
                };
                assert!(out.status.success());
                assert!(
                    String::from_utf8_lossy(&out.stdout).contains("runner-helper-ok"),
                    "stdout: {}",
                    String::from_utf8_lossy(&out.stdout)
                );
                handle_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("retained helper handle must arrive")
            };

        // 1. Ordinary Git mode (`kill_tree_on_exit = false`): helper survives,
        //    then is cleaned up through the retained handle.
        let kept_handle = run_helper_probe("keep-helper", false);
        let kept_exited = kept_handle
            .wait_exit(Duration::from_millis(200))
            .expect("wait on retained helper handle");
        let _ = kept_handle.terminate();
        let _ = kept_handle.wait_exit(Duration::from_secs(5));
        assert!(
            !kept_exited,
            "ordinary successful command must preserve detached background helper on Windows"
        );

        // 2. Cleanup mode (`kill_tree_on_exit = true`): helper exits on parent
        //    completion, verified directly on the retained handle without
        //    reopening or signaling a dead PID.
        let killed_handle = run_helper_probe("kill-helper", true);
        let exited = killed_handle
            .wait_exit(Duration::from_secs(5))
            .expect("wait on retained cleanup helper handle");
        if !exited {
            let _ = killed_handle.terminate();
            let _ = killed_handle.wait_exit(Duration::from_secs(5));
        }
        assert!(
            exited,
            "cleanup-mode command must terminate detached background helper on Windows"
        );
    }

    #[cfg(windows)]
    #[test]
    fn failed_readiness_hook_cleans_up_spawned_tree_1511() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("fail-ready.pid");
        let pid_tmp = dir.path().join("fail-ready.pid.tmp");
        let go_file = dir.path().join("fail-ready.go");
        let out_file = dir.path().join("fail-ready.out");
        let err_file = dir.path().join("fail-ready.err");
        let script_path = dir.path().join("fail-ready.ps1");
        let script = format!(
            "$child = Start-Process -FilePath ping.exe -ArgumentList '-n','60','127.0.0.1' -RedirectStandardOutput '{}' -RedirectStandardError '{}' -NoNewWindow -PassThru\r\nSet-Content -Path '{}' -Value $child.Id\r\nMove-Item -Force '{}' '{}'\r\n$tries = 0\r\nwhile (-not (Test-Path '{}') -and $tries -lt 500) {{ Start-Sleep -Milliseconds 10; $tries++ }}\r\nif (-not (Test-Path '{}')) {{ Stop-Process -Id $child.Id -Force -ErrorAction SilentlyContinue; exit 1 }}\r\n",
            out_file.display(),
            err_file.display(),
            pid_tmp.display(),
            pid_tmp.display(),
            pid_file.display(),
            go_file.display(),
            go_file.display()
        );
        std::fs::write(&script_path, script).unwrap();

        let (handle_tx, handle_rx) = std::sync::mpsc::channel();
        let pid_watch = pid_file.clone();
        crate::session::process::bounded::test_hooks::on_next_before_deadline(
            dir.path(),
            move |_| {
                assert!(
                    wait_for_file(&pid_watch, Duration::from_secs(15)),
                    "helper did not publish its PID"
                );
                let pid: u32 = std::fs::read_to_string(&pid_watch)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                let handle = crate::session::process::RetainedProcessHandle::open(pid)
                    .expect("helper handle must open while alive");
                let _ = handle_tx.send(handle);
                panic!("simulated readiness hook failure");
            },
        );

        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            run_command_with_timeout(cmd, Duration::from_secs(15))
        }));
        assert!(res.is_err(), "readiness panic must surface");

        let handle = handle_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("retained helper handle must arrive before panic");
        let exited = handle
            .wait_exit(Duration::from_secs(5))
            .expect("wait on retained handle");
        if !exited {
            let _ = handle.terminate();
            let _ = handle.wait_exit(Duration::from_secs(5));
        }
        assert!(
            exited,
            "readiness panic cleanup must terminate Job Object helper without leaving a process behind"
        );
    }
}
