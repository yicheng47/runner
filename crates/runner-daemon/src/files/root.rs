//! Where a subject's Files view starts.

use std::path::{Path, PathBuf};

use runner_core::protocol::files::{
    FilesRoot, FilesRootOutcome, FilesRootSource, GitCheckout, WorktreeEntry,
};

use super::git::{checkout_top, checkout_top_details, Git};
use crate::error::{Error, Result};

#[derive(Debug, PartialEq)]
pub struct Resolved {
    pub outcome: FilesRootOutcome,
    /// The saved root no longer exists and should be cleared.
    pub forget_saved: bool,
}

/// Resolution order: a saved root that still exists; otherwise the subject's
/// own checkout from `own`, its working directory (`None` for a chat or
/// terminal outside a project). A saved root that is gone is forgotten and
/// resolution continues; an own working directory that is gone is missing. A
/// saved root that cannot be examined may only be away for now, as on a
/// network drive, so it stays saved and the error is returned.
pub fn resolve(git: Option<&Git>, saved: Option<&Path>, own: Option<&Path>) -> Result<Resolved> {
    let mut forget_saved = false;
    let mut forgotten_saved: Option<&Path> = None;
    if let Some(saved) = saved {
        match runner_core::app_paths::check_existing_dir(saved) {
            Ok(true) => {
                return Ok(Resolved {
                    outcome: FilesRootOutcome::Root(describe(
                        git,
                        saved,
                        FilesRootSource::Saved,
                        own,
                        None,
                    )),
                    forget_saved,
                });
            }
            Ok(false) => {
                forget_saved = true;
                forgotten_saved = Some(saved);
            }
            Err(error) => return Err(Error::msg(format!("{}: {error}", saved.display()))),
        }
    }
    let outcome = match own {
        None => FilesRootOutcome::ChooseFolder,
        Some(cwd) if !runner_core::app_paths::is_existing_dir(cwd) => FilesRootOutcome::Missing {
            path: cwd.to_path_buf(),
        },
        Some(cwd) => FilesRootOutcome::Root(describe(
            git,
            cwd,
            FilesRootSource::Own,
            Some(cwd),
            forgotten_saved,
        )),
    };
    Ok(Resolved {
        outcome,
        forget_saved,
    })
}

#[cfg(test)]
thread_local! {
    pub(super) static MISSING_DIR_PROBE: std::cell::Cell<Option<std::sync::mpsc::Sender<PathBuf>>> =
        const { std::cell::Cell::new(None) };
}

/// Resolves an explicit selected folder without a session or mission subject.
/// Inside Git, `FilesRoot.path` is always the normalized checkout top, with
/// `cwd` carrying any subfolder relative to it. Outside Git, `FilesRoot.path`
/// is the normalized folder itself. Missing folders report `Missing` without
/// falling back to any other checkout.
pub fn resolve_path(git: Option<&Git>, selected: &Path) -> Result<FilesRootOutcome> {
    use runner_core::app_paths::check_existing_dir;
    #[cfg(test)]
    let check_existing_dir = |path: &Path| match MISSING_DIR_PROBE.take() {
        Some(probe) => {
            probe.send(path.to_path_buf()).unwrap();
            Ok(false)
        }
        None => check_existing_dir(path),
    };
    match check_existing_dir(selected) {
        Ok(true) => Ok(FilesRootOutcome::Root(describe_explicit(git, selected))),
        Ok(false) => Ok(FilesRootOutcome::Missing {
            path: selected.to_path_buf(),
        }),
        Err(error) => Err(Error::msg(format!("{}: {error}", selected.display()))),
    }
}

fn describe_explicit(git: Option<&Git>, dir: &Path) -> FilesRoot {
    let discovery = git.and_then(|_| checkout_top_details(dir));
    let worktrees = match (git, discovery.as_ref()) {
        (Some(git), Some(_)) => git.worktrees(dir).ok(),
        _ => None,
    };
    let dir_norm = discovery.as_ref().map(|found| found.dir.as_path());
    let chosen_idx = match (dir_norm, worktrees.as_deref()) {
        (Some(norm_dir), Some(entries)) => {
            ValidatedWorktrees::new(entries).containing_index(norm_dir)
        }
        _ => None,
    };
    let checkout = match (chosen_idx, worktrees) {
        (Some(idx), Some(worktrees)) => {
            let chosen = &worktrees[idx];
            Some(GitCheckout {
                top: chosen.path.clone(),
                worktree: chosen.kind,
                branch: chosen.branch.clone(),
                commit: chosen.commit.clone(),
                worktrees,
            })
        }
        _ => None,
    };
    let path = match &checkout {
        Some(checkout) => checkout.top.clone(),
        None => dir_norm
            .map(Path::to_path_buf)
            .unwrap_or_else(|| runner_core::app_paths::normalize_checkout_path(dir)),
    };
    let cwd = match (&checkout, dir_norm) {
        (Some(checkout), Some(norm_dir)) => relative_below_normalized(&checkout.top, norm_dir),
        _ => relative_below(&path, dir),
    };
    let named = checkout.as_ref().map_or(path.as_path(), |git| &git.top);
    FilesRoot {
        name: named
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| named.display().to_string()),
        cwd,
        git: checkout,
        path,
        source: FilesRootSource::Own,
        own_checkout_top: None,
        removed_checkout: None,
    }
}

/// Resolves the checkout top for `own_dir`, reusing `worktrees` whose paths
/// were already normalized by [`Git::worktrees`] so each worktree is not
/// re-canonicalized or unnecessarily probed.
pub(super) fn own_checkout_top(
    worktrees: Option<&[WorktreeEntry]>,
    own_dir: &Path,
) -> Option<PathBuf> {
    if let Some(worktrees) = worktrees
        && runner_core::app_paths::is_existing_dir(own_dir)
    {
        let norm_own = runner_core::app_paths::normalize_checkout_path(own_dir);
        let mut validated = ValidatedWorktrees::new(worktrees);
        if let Some(idx) = validated.containing_index(&norm_own) {
            return Some(worktrees[idx].path.clone());
        }
    }
    checkout_top(own_dir).map(|(top, _)| top)
}

/// A saved root is the folder chosen; an own root is the top of the checkout
/// holding `dir`, or `dir` itself outside git. One `git worktree list` names
/// the checkout, its branch and commit.
fn describe(
    git: Option<&Git>,
    dir: &Path,
    source: FilesRootSource,
    cwd: Option<&Path>,
    forgotten_saved: Option<&Path>,
) -> FilesRoot {
    let discovery = git.and_then(|_| checkout_top_details(dir));
    let worktrees = match (git, discovery.as_ref()) {
        (Some(git), Some(_)) => git.worktrees(dir).ok(),
        _ => None,
    };
    let removed_checkout =
        forgotten_saved.map(|saved| removed_checkout_name(saved, worktrees.as_deref()));
    let dir_norm = discovery.as_ref().map(|found| found.dir.as_path());
    let mut validated = worktrees.as_deref().map(ValidatedWorktrees::new);
    let chosen_idx = match (dir_norm, validated.as_mut()) {
        (Some(norm_dir), Some(validated)) => validated.containing_index(norm_dir),
        _ => None,
    };
    let same_dir_top = || {
        if let (Some(idx), Some(entries)) = (chosen_idx, worktrees.as_deref()) {
            return Some(entries[idx].path.clone());
        }
        if let Some(found) = discovery.as_ref() {
            return Some(found.top.clone());
        }
        if git.is_some() {
            None
        } else {
            checkout_top(dir).map(|(top, _)| top)
        }
    };
    let mut own_norm: Option<PathBuf> = None;
    let own_checkout_top = cwd.and_then(|own_dir| {
        if own_dir == dir {
            return same_dir_top();
        }
        if runner_core::app_paths::is_existing_dir(own_dir) {
            let norm_own = runner_core::app_paths::normalize_checkout_path(own_dir);
            if dir_norm.is_some_and(|norm_dir| {
                runner_core::app_paths::same_normalized_checkout_path(&norm_own, norm_dir)
            }) {
                own_norm = Some(norm_own);
                return same_dir_top();
            }
            if let Some(validated) = validated.as_mut()
                && let Some(idx) = validated.containing_index(&norm_own)
            {
                let top = validated.entries[idx].path.clone();
                own_norm = Some(norm_own);
                return Some(top);
            }
            own_norm = Some(norm_own);
        }
        checkout_top(own_dir).map(|(top, _)| top)
    });
    let checkout = match (chosen_idx, worktrees) {
        (Some(idx), Some(worktrees)) => {
            let chosen = &worktrees[idx];
            Some(GitCheckout {
                top: chosen.path.clone(),
                worktree: chosen.kind,
                branch: chosen.branch.clone(),
                commit: chosen.commit.clone(),
                worktrees,
            })
        }
        _ => None,
    };
    let path = match (&checkout, source) {
        (Some(checkout), FilesRootSource::Own) => checkout.top.clone(),
        _ => dir.to_path_buf(),
    };
    let path_norm = match (&checkout, source) {
        (Some(checkout), FilesRootSource::Own) => Some(checkout.top.as_path()),
        _ => dir_norm,
    };
    let relative_cwd = cwd.and_then(|own_dir| {
        if own_dir == dir {
            if let (Some(norm_root), Some(norm_cwd)) = (path_norm, dir_norm) {
                return relative_below_normalized(norm_root, norm_cwd);
            }
            if path == dir {
                return None;
            }
        } else if let (Some(norm_root), Some(norm_cwd)) = (path_norm, own_norm.as_deref()) {
            return relative_below_normalized(norm_root, norm_cwd);
        }
        relative_below(&path, own_dir)
    });
    let named = checkout.as_ref().map_or(path.as_path(), |git| &git.top);
    FilesRoot {
        name: named
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| named.display().to_string()),
        cwd: relative_cwd,
        git: checkout,
        path,
        source,
        own_checkout_top,
        removed_checkout,
    }
}

fn removed_checkout_name(saved: &Path, worktrees: Option<&[WorktreeEntry]>) -> String {
    if let Some(worktrees) = worktrees {
        let saved_norm = runner_core::app_paths::normalize_checkout_path(saved);
        if let Some(branch) = worktrees
            .iter()
            .find(|entry| {
                runner_core::app_paths::same_normalized_checkout_path(&entry.path, &saved_norm)
            })
            .and_then(|entry| entry.branch.clone())
        {
            return branch;
        }
    }
    saved
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| saved.display().to_string())
}

/// Caches per-worktree directory existence checks across `dir` and `own_dir`
/// lookups, reusing worktree paths already normalized by [`Git::worktrees`].
struct ValidatedWorktrees<'a> {
    entries: &'a [WorktreeEntry],
    existing: Vec<Option<bool>>,
}

impl<'a> ValidatedWorktrees<'a> {
    fn new(entries: &'a [WorktreeEntry]) -> Self {
        Self {
            entries,
            existing: vec![None; entries.len()],
        }
    }

    fn is_existing(&mut self, index: usize) -> bool {
        if let Some(exists) = self.existing[index] {
            return exists;
        }
        let exists = runner_core::app_paths::is_existing_dir(&self.entries[index].path);
        self.existing[index] = Some(exists);
        exists
    }

    /// Deepest existing worktree whose normalized path contains `norm_dir`.
    /// Caller has already verified the target path is an existing directory and
    /// normalized it to `norm_dir`.
    fn containing_index(&mut self, norm_dir: &Path) -> Option<usize> {
        let mut candidates: Vec<(usize, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, worktree)| {
                runner_core::app_paths::normalized_checkout_starts_with(norm_dir, &worktree.path)
            })
            .map(|(idx, worktree)| (worktree.path.components().count(), idx))
            .collect();
        // Deeper prefix wins; equal depth prefers the later entry to match `Iterator::max_by_key`.
        candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, idx) in candidates {
            if runner_core::app_paths::same_normalized_checkout_path(
                norm_dir,
                &self.entries[idx].path,
            ) {
                self.existing[idx] = Some(true);
                return Some(idx);
            }
            if self.is_existing(idx) {
                return Some(idx);
            }
        }
        None
    }
}

fn relative_below_normalized(root: &Path, dir: &Path) -> Option<String> {
    if runner_core::app_paths::same_normalized_checkout_path(root, dir)
        || !runner_core::app_paths::normalized_checkout_starts_with(dir, root)
    {
        return None;
    }
    let skip = root.components().count();
    let parts = dir
        .components()
        .skip(skip)
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// `dir` relative to `root` with `/` separators, when strictly below it.
pub fn relative_below(root: &Path, dir: &Path) -> Option<String> {
    if root == dir {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let dir = dir.canonicalize().ok()?;
    let relative: PathBuf = dir.strip_prefix(&root).ok()?.to_path_buf();
    let parts = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{git, repo};
    use super::*;
    use runner_core::protocol::files::WorktreeKind;

    fn resolve(git: Option<&Git>, saved: Option<&Path>, own: Option<&Path>) -> Resolved {
        super::resolve(git, saved, own).unwrap()
    }

    fn root(resolved: Resolved) -> FilesRoot {
        match resolved.outcome {
            FilesRootOutcome::Root(root) => root,
            other => panic!("expected a root, got {other:?}"),
        }
    }

    fn same(a: &Path, b: &Path) -> bool {
        a.canonicalize().unwrap() == b.canonicalize().unwrap()
    }

    #[test]
    fn outside_a_project_asks_for_a_folder() {
        let git = Git::find(std::env::var("PATH").unwrap_or_default());
        assert_eq!(
            resolve(git.as_ref(), None, None),
            Resolved {
                outcome: FilesRootOutcome::ChooseFolder,
                forget_saved: false
            }
        );
    }

    #[test]
    fn in_a_project_opens_the_checkout_from_the_top() {
        let fixture = repo();
        let root = root(resolve(Some(&fixture.git), None, Some(fixture.path())));
        assert!(same(&root.path, fixture.path()));
        assert_eq!(root.source, FilesRootSource::Own);
        assert_eq!(root.cwd, None);
        let checkout = root.git.unwrap();
        assert_eq!(checkout.worktree, WorktreeKind::Main);
        assert_eq!(checkout.branch.as_deref(), Some("main"));
        assert_eq!(checkout.commit.as_ref().map(String::len), Some(7));
        assert_eq!(
            root.name,
            fixture.path().file_name().unwrap().to_string_lossy()
        );
    }

    #[test]
    fn a_working_directory_below_the_top_is_tagged() {
        let fixture = repo();
        let cwd = fixture.path().join("src").join("deep");
        let root = root(resolve(Some(&fixture.git), None, Some(&cwd)));
        assert!(same(&root.path, fixture.path()));
        assert_eq!(root.cwd.as_deref(), Some("src/deep"));
    }

    #[test]
    fn a_linked_worktree_opens_on_itself() {
        let fixture = repo();
        let worktree = fixture.path().join(".worktrees").join("feat-x");
        git(
            fixture.path(),
            &["worktree", "add", "-q", ".worktrees/feat-x", "-b", "feat/x"],
        );
        let root = root(resolve(Some(&fixture.git), None, Some(&worktree)));
        assert!(same(&root.path, &worktree));
        assert_eq!(root.name, "feat-x");
        let checkout = root.git.unwrap();
        assert_eq!(checkout.worktree, WorktreeKind::Linked);
        assert_eq!(checkout.branch.as_deref(), Some("feat/x"));
    }

    #[test]
    fn a_folder_outside_git_is_plain() {
        let fixture = repo();
        let plain = tempfile::tempdir().unwrap();
        let root = root(resolve(Some(&fixture.git), None, Some(plain.path())));
        assert_eq!(root.path, plain.path());
        assert_eq!(root.git, None);
        let without_git = resolve(None, None, Some(fixture.path()));
        assert_eq!(self::root(without_git).git, None);
    }

    #[test]
    fn a_saved_root_wins_and_keeps_the_chosen_folder() {
        let fixture = repo();
        let saved = fixture.path().join("src");
        let resolved = resolve(Some(&fixture.git), Some(&saved), Some(fixture.path()));
        assert!(!resolved.forget_saved);
        let root = root(resolved);
        assert_eq!(root.path, saved);
        assert_eq!(root.source, FilesRootSource::Saved);
        assert_eq!(
            root.name,
            fixture.path().file_name().unwrap().to_string_lossy()
        );
        assert!(same(&root.git.unwrap().top, fixture.path()));
    }

    #[test]
    fn a_saved_root_that_is_gone_is_forgotten() {
        let fixture = repo();
        let gone = fixture.path().join("gone");
        let resolved = resolve(Some(&fixture.git), Some(&gone), Some(fixture.path()));
        assert!(resolved.forget_saved);
        let root = root(resolved);
        assert_eq!(root.source, FilesRootSource::Own);
        assert!(same(&root.path, fixture.path()));
    }

    #[test]
    fn a_saved_root_that_became_a_file_is_forgotten() {
        let fixture = repo();
        let file = fixture.path().join("a.txt");
        assert!(resolve(Some(&fixture.git), Some(&file), Some(fixture.path())).forget_saved);
        let below = file.join("below");
        assert!(resolve(Some(&fixture.git), Some(&below), Some(fixture.path())).forget_saved);
    }

    #[cfg(unix)]
    #[test]
    fn a_saved_root_that_cannot_be_examined_stays_saved_with_its_error() {
        let fixture = repo();
        let looping = fixture.path().join("loop");
        std::os::unix::fs::symlink(&looping, &looping).unwrap();
        let error = super::resolve(Some(&fixture.git), Some(&looping), Some(fixture.path()))
            .expect_err("neither forgotten nor replaced by the own checkout");
        assert!(error.to_string().contains("loop"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn a_saved_root_with_denied_permissions_stays_saved_with_its_error() {
        struct RestoreAcl(Vec<PathBuf>);
        impl Drop for RestoreAcl {
            fn drop(&mut self) {
                for path in &self.0 {
                    let _ = std::process::Command::new("icacls")
                        .arg(path)
                        .args(["/remove:d", "*S-1-1-0"])
                        .status();
                }
            }
        }

        let fixture = repo();
        let locked = fixture.path().join("locked");
        let saved = locked.join("saved");
        std::fs::create_dir_all(&saved).unwrap();
        let _guard = RestoreAcl(vec![locked.clone(), saved.clone()]);
        // Deny `saved` explicitly as well as `locked`: volumes with a CREATOR OWNER
        // ACE (such as GitHub Actions' D:\) give newly created directories an
        // explicit allow ACE that takes precedence over an inherited deny.
        for path in [&saved, &locked] {
            let status = std::process::Command::new("icacls")
                .arg(path)
                .args(["/deny", "*S-1-1-0:(OI)(CI)(RX)"])
                .status()
                .unwrap();
            assert!(status.success(), "icacls deny failed: {status}");
        }

        let error = super::resolve(Some(&fixture.git), Some(&saved), Some(fixture.path()))
            .expect_err("permission denied must stay saved with an error");
        let saved_str = saved.to_string_lossy();
        assert!(error.to_string().contains(saved_str.as_ref()), "{error}");
    }

    #[test]
    fn an_own_checkout_that_is_gone_is_missing() {
        let fixture = repo();
        let gone = fixture.path().join(".worktrees").join("merged");
        assert_eq!(
            resolve(Some(&fixture.git), None, Some(&gone)).outcome,
            FilesRootOutcome::Missing { path: gone }
        );
    }

    #[test]
    fn describe_validates_and_normalizes_multi_worktree_without_repeated_passes() {
        use runner_core::app_paths::{
            normalize_checkout_path, same_normalized_checkout_path, test_hooks::record_fs_syscalls,
        };

        let fixture = repo();
        let main = fixture.path();
        for (folder, branch) in [
            ("wt-a", "feat/a"),
            ("wt-b", "feat/b"),
            ("wt-c", "feat/c"),
            ("wt-gone", "feat/gone"),
        ] {
            git(
                main,
                &[
                    "worktree",
                    "add",
                    "-q",
                    &format!(".worktrees/{folder}"),
                    "-b",
                    branch,
                ],
            );
        }
        let wt_a = main.join(".worktrees/wt-a");
        let wt_b = main.join(".worktrees/wt-b");
        let wt_c = main.join(".worktrees/wt-c");
        let wt_gone = main.join(".worktrees/wt-gone");
        std::fs::remove_dir_all(&wt_gone).unwrap();

        let norm_main = normalize_checkout_path(main);
        let norm_wt_a = normalize_checkout_path(&wt_a);
        let norm_wt_b = normalize_checkout_path(&wt_b);
        let norm_wt_c = normalize_checkout_path(&wt_c);
        let norm_wt_gone = normalize_checkout_path(&wt_gone);

        let count_op = |log: &[(String, PathBuf)], op: &str, target: &Path| {
            log.iter()
                .filter(|(logged_op, path)| {
                    logged_op == op
                        && same_normalized_checkout_path(&normalize_checkout_path(path), target)
                })
                .count()
        };

        let all_worktrees = [
            &norm_main,
            &norm_wt_a,
            &norm_wt_b,
            &norm_wt_c,
            &norm_wt_gone,
        ];

        // 1. Own checkout at linked worktree top itself: EVERY worktree (including
        //    the selected top `wt_a` as well as siblings) is normalized once, and
        //    `describe` runs zero extra per-worktree directory probes.
        let (resolved, log) = record_fs_syscalls(|| resolve(Some(&fixture.git), None, Some(&wt_a)));
        let described = root(resolved);
        assert_eq!(described.source, FilesRootSource::Own);
        assert_eq!(described.path, norm_wt_a);
        assert_eq!(described.cwd, None);
        assert_eq!(
            described.own_checkout_top.as_deref(),
            Some(norm_wt_a.as_path())
        );
        for wt in all_worktrees {
            assert_eq!(
                count_op(&log, "normalize_checkout_path", wt),
                1,
                "worktree {} normalized more than once at top: {log:?}",
                wt.display()
            );
        }
        for sibling in [&norm_main, &norm_wt_b, &norm_wt_c, &norm_wt_gone] {
            assert_eq!(
                count_op(&log, "is_existing_dir", sibling),
                0,
                "unrelated sibling {} should not be directory-probed: {log:?}",
                sibling.display()
            );
        }
        // Only the initial `resolve` check of `own` probes `wt_a` (0 extra in `describe`).
        assert_eq!(count_op(&log, "is_existing_dir", &norm_wt_a), 1);

        // 2. Own checkout at linked worktree subfolder: every worktree (selected top
        //    and siblings) is normalized once, siblings are never directory-probed,
        //    and the containing worktree is validated once (short-circuited for `own_dir == dir`).
        let wt_a_sub = wt_a.join("src").join("deep");
        let (resolved, log) =
            record_fs_syscalls(|| resolve(Some(&fixture.git), None, Some(&wt_a_sub)));
        let described = root(resolved);
        assert_eq!(described.source, FilesRootSource::Own);
        assert_eq!(described.path, norm_wt_a);
        assert_eq!(described.cwd.as_deref(), Some("src/deep"));
        assert_eq!(
            described.own_checkout_top.as_deref(),
            Some(norm_wt_a.as_path())
        );
        let checkout = described.git.as_ref().unwrap();
        assert_eq!(checkout.worktree, WorktreeKind::Linked);
        assert_eq!(checkout.branch.as_deref(), Some("feat/a"));
        assert_eq!(checkout.worktrees.len(), 5);
        for wt in all_worktrees {
            assert_eq!(
                count_op(&log, "normalize_checkout_path", wt),
                1,
                "worktree {} normalized more than once for subfolder: {log:?}",
                wt.display()
            );
        }
        for sibling in [&norm_main, &norm_wt_b, &norm_wt_c, &norm_wt_gone] {
            assert_eq!(
                count_op(&log, "is_existing_dir", sibling),
                0,
                "unrelated sibling {} should not be directory-probed: {log:?}",
                sibling.display()
            );
        }
        assert_eq!(
            count_op(&log, "is_existing_dir", &norm_wt_a),
            1,
            "containing worktree should be validated at most once: {log:?}"
        );

        // 3. Saved root in `main/src` with own checkout in `wt-b/src/deep`:
        //    every worktree (selected and sibling) is normalized once, unrelated
        //    worktrees are not directory-probed, and each matched worktree is probed once.
        let saved_main_src = main.join("src");
        let own_wt_b_sub = wt_b.join("src").join("deep");
        let (resolved, log) = record_fs_syscalls(|| {
            resolve(
                Some(&fixture.git),
                Some(&saved_main_src),
                Some(&own_wt_b_sub),
            )
        });
        let described = root(resolved);
        assert_eq!(described.source, FilesRootSource::Saved);
        assert_eq!(described.path, saved_main_src);
        assert_eq!(described.cwd, None);
        assert_eq!(described.git.as_ref().unwrap().top, norm_main);
        assert_eq!(
            described.own_checkout_top.as_deref(),
            Some(norm_wt_b.as_path())
        );
        for wt in all_worktrees {
            assert_eq!(count_op(&log, "normalize_checkout_path", wt), 1);
        }
        for sibling in [&norm_wt_a, &norm_wt_c, &norm_wt_gone] {
            assert_eq!(count_op(&log, "is_existing_dir", sibling), 0);
        }
        assert_eq!(count_op(&log, "is_existing_dir", &norm_main), 1);
        assert_eq!(count_op(&log, "is_existing_dir", &norm_wt_b), 1);

        // 4. Saved root in `main/src` and own checkout in `main/src/deep` (both under `main`):
        //    every worktree is normalized once and `main` is validated once and reused.
        let own_main_deep = main.join("src").join("deep");
        let (resolved, log) = record_fs_syscalls(|| {
            resolve(
                Some(&fixture.git),
                Some(&saved_main_src),
                Some(&own_main_deep),
            )
        });
        let described = root(resolved);
        assert_eq!(described.cwd.as_deref(), Some("deep"));
        assert_eq!(described.git.as_ref().unwrap().top, norm_main);
        assert_eq!(
            described.own_checkout_top.as_deref(),
            Some(norm_main.as_path())
        );
        for wt in all_worktrees {
            assert_eq!(count_op(&log, "normalize_checkout_path", wt), 1);
        }
        assert_eq!(
            count_op(&log, "is_existing_dir", &norm_main),
            1,
            "shared containing worktree should be validated once and reused: {log:?}"
        );

        // 5. Deleted saved worktree (`wt-gone`) falls back to own (`main`), resolves
        //    `removed_checkout` to `feat/gone`, and still does not re-normalize live worktrees.
        let (resolved, log) =
            record_fs_syscalls(|| resolve(Some(&fixture.git), Some(&wt_gone), Some(main)));
        assert!(resolved.forget_saved);
        let described = root(resolved);
        assert_eq!(described.source, FilesRootSource::Own);
        assert_eq!(described.removed_checkout.as_deref(), Some("feat/gone"));
        assert_eq!(
            described.own_checkout_top.as_deref(),
            Some(norm_main.as_path())
        );
        for live in [&norm_main, &norm_wt_a, &norm_wt_b, &norm_wt_c] {
            assert_eq!(count_op(&log, "normalize_checkout_path", live), 1);
        }
        for sibling in [&norm_wt_a, &norm_wt_b, &norm_wt_c] {
            assert_eq!(count_op(&log, "is_existing_dir", sibling), 0);
        }

        // 6. Symlink alias pointing to `wt_a` as `own` while `saved` is `wt_a`:
        //    preserves alias equivalence (`cwd == None`) and resolves `own_checkout_top`.
        #[cfg(unix)]
        {
            let alias_dir = tempfile::tempdir().unwrap();
            let wt_a_alias = alias_dir.path().join("wt-a-link");
            std::os::unix::fs::symlink(&wt_a, &wt_a_alias).unwrap();
            let described = root(resolve(Some(&fixture.git), Some(&wt_a), Some(&wt_a_alias)));
            assert_eq!(described.cwd, None);
            assert_eq!(
                described.own_checkout_top.as_deref(),
                Some(norm_wt_a.as_path())
            );
        }

        // 7. Saved root in `main` with own checkout in a different repo still resolves
        //    `own_checkout_top` via fallback `checkout_top`.
        let other = repo();
        let norm_other = normalize_checkout_path(other.path());
        let described = root(resolve(
            Some(&fixture.git),
            Some(&saved_main_src),
            Some(other.path()),
        ));
        assert_eq!(described.git.as_ref().unwrap().top, norm_main);
        assert_eq!(
            described.own_checkout_top.as_deref(),
            Some(norm_other.as_path())
        );

        // 8. Without git binary, `own_checkout_top` still resolves via `checkout_top`.
        let without_git = root(resolve(None, None, Some(&wt_a_sub)));
        assert_eq!(without_git.git, None);
        assert_eq!(
            without_git.own_checkout_top.as_deref(),
            Some(norm_wt_a.as_path())
        );
    }
}
