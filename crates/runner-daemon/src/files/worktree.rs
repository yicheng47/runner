use super::{FilesService, Git};
use crate::error::{Error, Result};
use crate::repo;
use crate::AppCore;
use runner_core::app_paths::{
    checkout_path_lookup_key, is_existing_dir, normalize_checkout_path,
    normalize_checkout_path_lexical, normalized_checkout_starts_with, path_contains_parent_dir,
    same_checkout_path, same_normalized_checkout_path,
};
use runner_core::protocol::files::{WorktreeEntry, WorktreeKind};
use runner_core::protocol::worktree::{
    MissingWorktreeBranchState, WorktreeCheckout, WorktreeCreated, WorktreeDefaultBase,
    WorktreeError, WorktreeItem, WorktreeList, WorktreeNameCheck, WorktreeRemoved,
};
use rusqlite::Connection;
use std::path::{Component, Path, PathBuf};

const WORKTREES_DIR: &str = ".worktrees";
const EXCLUDE_PATTERN: &str = "/.worktrees/";

pub(crate) fn flatten_branch_name(branch: &str) -> String {
    branch.replace('/', "-")
}

pub(crate) fn managed_worktrees_root(main_checkout: &Path) -> PathBuf {
    normalize_checkout_path(main_checkout).join(WORKTREES_DIR)
}

pub(crate) fn is_managed_worktree(main_checkout: &Path, entry_path: &Path) -> bool {
    let norm_entry = normalize_checkout_path(entry_path);
    let Some(parent) = norm_entry.parent() else {
        return false;
    };
    same_normalized_checkout_path(parent, &managed_worktrees_root(main_checkout))
}

fn require_git(files: &FilesService, dir: &Path) -> Result<Git> {
    files
        .git_for(dir)
        .ok_or_else(|| Error::msg("git executable was not found"))
}

fn git_error_message(output: &std::process::Output, fallback: &str) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !stderr.is_empty() {
        return stderr;
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !stdout.is_empty() {
        return stdout;
    }
    fallback.to_owned()
}

fn run_git_status(git: &Git, dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let sub = args.first().copied().unwrap_or("");
    let mut command = git.command(dir);
    command.args(args);
    let output = git.run_command(dir, sub, command)?;
    Ok(std::process::Output {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn run_git_checked(git: &Git, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = run_git_status(git, dir, args)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(Error::msg(git_error_message(&output, "git command failed")))
    }
}

fn validate_branch_name(git: &Git, dir: &Path, branch: &str) -> Result<()> {
    if branch.is_empty() {
        return Err(Error::worktree(
            WorktreeError::invalid_input(),
            "branch name cannot be empty",
        ));
    }
    let output = run_git_status(git, dir, &["check-ref-format", "--branch", branch])?;
    if !output.status.success() {
        return Err(Error::worktree(
            WorktreeError::invalid_input(),
            git_error_message(&output, "invalid branch name"),
        ));
    }
    let normalized = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if normalized != branch || normalized == "HEAD" {
        return Err(Error::worktree(
            WorktreeError::invalid_input(),
            format!("'{branch}' is not a valid branch name"),
        ));
    }
    Ok(())
}

struct RepoContext {
    main_checkout: PathBuf,
    common_dir: PathBuf,
    entries: Vec<WorktreeEntry>,
    full_commits: Vec<Option<String>>,
}

fn repo_context(git: &Git, dir: &Path) -> Result<RepoContext> {
    if !is_existing_dir(dir) {
        return Err(Error::worktree(
            WorktreeError::invalid_input(),
            format!("directory does not exist: {}", dir.display()),
        ));
    }
    let Some(repo) = git.try_rev_parse(dir)? else {
        return Err(Error::worktree(
            WorktreeError::invalid_input(),
            format!("{} is not inside a git repository", dir.display()),
        ));
    };
    let paired = git.worktrees_with_full_commits(&repo.top)?;
    let (entries, full_commits): (Vec<WorktreeEntry>, Vec<Option<String>>) =
        paired.into_iter().unzip();
    let main = entries
        .iter()
        .find(|entry| entry.kind == WorktreeKind::Main)
        .ok_or_else(|| {
            Error::worktree(
                WorktreeError::invalid_input(),
                "bare git repositories are not supported for worktrees",
            )
        })?;
    Ok(RepoContext {
        main_checkout: normalize_checkout_path(&main.path),
        common_dir: normalize_checkout_path(&repo.common_dir),
        entries,
        full_commits,
    })
}

fn ignore_non_timeout<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.is_timeout() => Err(error),
        Err(_) => Ok(None),
    }
}

/// If `dir` is inside a linked worktree, return the repository's main checkout path.
pub(crate) fn linked_main_checkout_checked(git: &Git, dir: &Path) -> Result<Option<PathBuf>> {
    if !is_existing_dir(dir) {
        return Ok(None);
    }
    let Some(repo) = git.try_rev_parse(dir)? else {
        return Ok(None);
    };
    let Some(entries) = ignore_non_timeout(git.worktrees(&repo.top))? else {
        return Ok(None);
    };
    let Some(main) = entries.iter().find(|e| e.kind == WorktreeKind::Main) else {
        return Ok(None);
    };
    let main_path = normalize_checkout_path(&main.path);
    Ok((!same_normalized_checkout_path(&main_path, &repo.top)).then_some(main_path))
}

fn commit_exists(git: &Git, dir: &Path, rev: &str) -> bool {
    if rev.starts_with('-') {
        return false;
    }
    let spec = format!("{rev}^{{commit}}");
    run_git_status(
        git,
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ],
    )
    .is_ok_and(|out| out.status.success())
}

fn short_commit(git: &Git, dir: &Path, rev: &str) -> Result<Option<String>> {
    if rev.starts_with('-') {
        return Err(Error::msg(format!("invalid ref: {rev}")));
    }
    let spec = format!("{rev}^{{commit}}");
    let output = run_git_status(
        git,
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--short",
            "--end-of-options",
            &spec,
        ],
    )?;
    if output.status.success() {
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        ))
    } else {
        Ok(None)
    }
}

fn local_branch_commit(git: &Git, main_checkout: &Path, branch: &str) -> Result<Option<String>> {
    let full_ref = format!("refs/heads/{branch}");
    short_commit(git, main_checkout, &full_ref)
}

fn resolve_default_base_in_main(git: &Git, main_checkout: &Path) -> Result<Option<String>> {
    if commit_exists(git, main_checkout, "refs/remotes/origin/HEAD") {
        let sym = run_git_status(
            git,
            main_checkout,
            &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        )?;
        if sym.status.success() {
            let full = String::from_utf8_lossy(&sym.stdout).trim().to_owned();
            if let Some(short) = full.strip_prefix("refs/remotes/") {
                return Ok(Some(short.to_owned()));
            }
        }
        return Ok(Some("origin/HEAD".to_owned()));
    }

    if !commit_exists(git, main_checkout, "HEAD") {
        return Ok(None);
    }

    let head_branch = run_git_status(
        git,
        main_checkout,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )?;
    if head_branch.status.success() {
        let name = String::from_utf8_lossy(&head_branch.stdout)
            .trim()
            .to_owned();
        if !name.is_empty() {
            return Ok(Some(name));
        }
    }

    if let Some(sha) = short_commit(git, main_checkout, "HEAD")? {
        return Ok(Some(sha));
    }
    Ok(Some("HEAD".to_owned()))
}

fn verify_explicit_base(git: &Git, main_checkout: &Path, base: &str) -> Result<String> {
    let trimmed = base.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(Error::worktree(
            WorktreeError::invalid_input(),
            format!("invalid base ref: '{base}'"),
        ));
    }
    let spec = format!("{trimmed}^{{commit}}");
    if let Err(error) = run_git_checked(
        git,
        main_checkout,
        &["rev-parse", "--verify", "--end-of-options", &spec],
    ) {
        if error.is_timeout() {
            return Err(error);
        }
        return Err(Error::worktree(
            WorktreeError::invalid_input(),
            error.to_string(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn ensure_worktrees_excluded(git: &Git, main_checkout: &Path, common_dir: &Path) -> Result<()> {
    let ignored = run_git_status(
        git,
        main_checkout,
        &["check-ignore", "-q", "--", ".worktrees/"],
    )?;
    if ignored.status.success() {
        return Ok(());
    }
    if ignored.status.code() != Some(1) {
        return Err(Error::msg(git_error_message(
            &ignored,
            "failed to check git ignore rules for .worktrees/",
        )));
    }

    let exclude_path = common_dir.join("info").join("exclude");
    if let Some(parent) = exclude_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = match std::fs::read_to_string(&exclude_path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    if existing.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == EXCLUDE_PATTERN || trimmed == ".worktrees/" || trimmed == ".worktrees"
    }) {
        return Ok(());
    }

    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(EXCLUDE_PATTERN);
    updated.push('\n');
    std::fs::write(&exclude_path, updated)?;
    Ok(())
}

fn remove_prunable_registration(git: &Git, main_checkout: &Path, path: &Path) -> Result<()> {
    let path_str = git.path_arg_for_git(path);
    run_git_checked(git, main_checkout, &["worktree", "remove", "--", &path_str])?;
    Ok(())
}

fn clear_prunable_conflicts(
    git: &Git,
    main_checkout: &Path,
    entries: &[WorktreeEntry],
    target_path: &Path,
    branch: &str,
) -> Result<()> {
    for entry in entries {
        if entry.prunable
            && (same_normalized_checkout_path(&entry.path, target_path)
                || entry.branch.as_deref() == Some(branch))
        {
            remove_prunable_registration(git, main_checkout, &entry.path)?;
        }
    }
    Ok(())
}

fn find_live_branch_worktree<'a>(
    entries: &'a [WorktreeEntry],
    branch: &str,
) -> Option<&'a WorktreeEntry> {
    entries.iter().find(|entry| {
        !entry.prunable && entry.branch.as_deref() == Some(branch) && is_existing_dir(&entry.path)
    })
}

fn find_unavailable_branch_worktree<'a>(
    entries: &'a [WorktreeEntry],
    branch: &str,
) -> Option<&'a WorktreeEntry> {
    entries.iter().find(|entry| {
        !entry.prunable && entry.branch.as_deref() == Some(branch) && !is_existing_dir(&entry.path)
    })
}

fn unavailable_registration_reason(entry: &WorktreeEntry) -> String {
    let branch_label = entry.branch.as_deref().unwrap_or("detached HEAD");
    if entry.locked {
        format!(
            "branch '{branch_label}' is registered to a locked missing worktree at {}; unlock or prune it first",
            entry.path.display()
        )
    } else {
        format!(
            "branch '{branch_label}' is registered to a missing worktree at {}; prune it first",
            entry.path.display()
        )
    }
}

fn safe_unavailable_registration_reason(entry: &WorktreeEntry) -> String {
    if entry.locked {
        "That branch is registered to a locked missing worktree; unlock or prune it first."
            .to_owned()
    } else {
        "That branch is registered to a missing worktree; prune it first.".to_owned()
    }
}

fn path_has_non_prunable_collision_safe(
    entries: &[WorktreeEntry],
    target_path: &Path,
) -> Option<String> {
    if let Some(existing) = entries
        .iter()
        .find(|entry| !entry.prunable && same_normalized_checkout_path(&entry.path, target_path))
    {
        if !is_existing_dir(&existing.path) {
            return Some(safe_unavailable_registration_reason(existing));
        }
        return Some(
            "The target worktree path is already checked out by another branch.".to_owned(),
        );
    }
    let has_prunable = entries
        .iter()
        .any(|entry| entry.prunable && same_normalized_checkout_path(&entry.path, target_path));
    if !has_prunable && target_path.exists() {
        return Some("A folder or file already exists at the target worktree path.".to_owned());
    }
    None
}

fn path_has_non_prunable_collision(
    entries: &[WorktreeEntry],
    target_path: &Path,
) -> Option<String> {
    if let Some(existing) = entries
        .iter()
        .find(|entry| !entry.prunable && same_normalized_checkout_path(&entry.path, target_path))
    {
        if !is_existing_dir(&existing.path) {
            return Some(unavailable_registration_reason(existing));
        }
        let label = existing.branch.as_deref().unwrap_or("detached HEAD");
        return Some(format!(
            "{} is already checked out for '{label}'",
            target_path.display()
        ));
    }
    let has_prunable = entries
        .iter()
        .any(|entry| entry.prunable && same_normalized_checkout_path(&entry.path, target_path));
    if !has_prunable && target_path.exists() {
        return Some(format!("{} already exists", target_path.display()));
    }
    None
}

fn list_local_branches(git: &Git, main_checkout: &Path) -> Result<Vec<String>> {
    let raw = run_git_checked(
        git,
        main_checkout,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )?;
    Ok(String::from_utf8_lossy(&raw)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

fn head_branch_and_commit(git: &Git, checkout: &Path) -> Result<(Option<String>, Option<String>)> {
    let branch = ignore_non_timeout(run_git_status(
        git,
        checkout,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    ))?
    .filter(|out| out.status.success())
    .and_then(|out| {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!name.is_empty()).then_some(name)
    });
    let commit = ignore_non_timeout(short_commit(git, checkout, "HEAD"))?.flatten();
    Ok((branch, commit))
}

#[derive(Debug, Clone)]
struct MissingWorktreeInfo {
    worktree_root: PathBuf,
    main_checkout: PathBuf,
    common_dir: PathBuf,
    managed: bool,
    resolution: MissingBranchResolution,
}

#[derive(Debug, Clone)]
enum MissingBranchResolution {
    Surviving(String),
    Ambiguous(Vec<String>),
    Gone,
}

fn find_worktrees_under_main_prefixes(cwd: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut matches = Vec::new();
    let mut prefix = PathBuf::new();
    let mut saw_worktrees_parent: Option<PathBuf> = None;
    for component in cwd.components() {
        prefix.push(component);
        if let Some(main_candidate) = saw_worktrees_parent.take() {
            if matches!(component, Component::Normal(_)) {
                matches.push((main_candidate, normalize_checkout_path(&prefix)));
            }
        }
        if matches!(component, Component::Normal(name) if name == WORKTREES_DIR) {
            if let Some(parent) = prefix.parent() {
                saw_worktrees_parent = Some(parent.to_path_buf());
            }
        }
    }
    matches
}

fn resolve_missing_branch(
    git: &Git,
    main_checkout: &Path,
    entries: &[WorktreeEntry],
    worktree_root: &Path,
) -> Result<MissingBranchResolution> {
    if let Some(registered) = entries.iter().find(|entry| {
        (entry.prunable || !is_existing_dir(&entry.path))
            && same_normalized_checkout_path(&entry.path, worktree_root)
    }) {
        return Ok(match registered.branch.as_deref() {
            Some(branch) if local_branch_commit(git, main_checkout, branch)?.is_some() => {
                MissingBranchResolution::Surviving(branch.to_owned())
            }
            _ => MissingBranchResolution::Gone,
        });
    }

    let Some(folder_name) = worktree_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
    else {
        return Ok(MissingBranchResolution::Gone);
    };
    let matches: Vec<String> = list_local_branches(git, main_checkout)?
        .into_iter()
        .filter(|branch| flatten_branch_name(branch) == folder_name)
        .collect();
    match matches.len() {
        0 => Ok(MissingBranchResolution::Gone),
        1 => Ok(MissingBranchResolution::Surviving(
            matches.into_iter().next().unwrap(),
        )),
        _ => Ok(MissingBranchResolution::Ambiguous(matches)),
    }
}

fn detect_missing_external_by_branch(
    git: &Git,
    ctx: &RepoContext,
    norm_cwd: &Path,
) -> Result<Option<MissingWorktreeInfo>> {
    if normalized_checkout_starts_with(norm_cwd, &ctx.main_checkout)
        || normalized_checkout_starts_with(&ctx.main_checkout, norm_cwd)
    {
        return Ok(None);
    }

    // Deleted subfolders inside an existing checkout of the same repo are not external worktrees.
    if let Some(existing_ancestor) = norm_cwd
        .ancestors()
        .find(|ancestor| is_existing_dir(ancestor))
    {
        if git
            .try_rev_parse(existing_ancestor)?
            .is_some_and(|repo| same_checkout_path(&repo.common_dir, &ctx.common_dir))
        {
            return Ok(None);
        }
    }

    let missing_ancestors: Vec<PathBuf> = norm_cwd
        .ancestors()
        .take_while(|ancestor| !is_existing_dir(ancestor))
        .filter(|ancestor| {
            ancestor.file_name().is_some()
                && !normalized_checkout_starts_with(ancestor, &ctx.main_checkout)
                && !normalized_checkout_starts_with(&ctx.main_checkout, ancestor)
        })
        .map(Path::to_path_buf)
        .collect();
    if missing_ancestors.is_empty() {
        return Ok(None);
    }

    let local_branches = list_local_branches(git, &ctx.main_checkout)?;
    let mut matched_roots: Vec<(PathBuf, Vec<String>)> = Vec::new();
    // Walk outermost -> innermost so any parent worktree root is ordered before nested paths.
    for ancestor in missing_ancestors.into_iter().rev() {
        let Some(folder_name) = ancestor
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let branches: Vec<String> = local_branches
            .iter()
            .filter(|branch| flatten_branch_name(branch) == folder_name)
            .cloned()
            .collect();
        if !branches.is_empty() {
            matched_roots.push((ancestor, branches));
        }
    }

    match matched_roots.len() {
        // With no prunable registration and no matching branch, preserve Plain checkout state.
        0 => Ok(None),
        1 => {
            let (worktree_root, mut branches) = matched_roots.into_iter().next().unwrap();
            let resolution = if branches.len() == 1 {
                MissingBranchResolution::Surviving(branches.remove(0))
            } else {
                MissingBranchResolution::Ambiguous(branches)
            };
            Ok(Some(MissingWorktreeInfo {
                worktree_root,
                main_checkout: ctx.main_checkout.clone(),
                common_dir: ctx.common_dir.clone(),
                managed: false,
                resolution,
            }))
        }
        _ => {
            let worktree_root = matched_roots[0].0.clone();
            let mut candidates: Vec<String> = matched_roots
                .into_iter()
                .flat_map(|(_, branches)| branches)
                .collect();
            candidates.sort();
            candidates.dedup();
            Ok(Some(MissingWorktreeInfo {
                worktree_root,
                main_checkout: ctx.main_checkout.clone(),
                common_dir: ctx.common_dir.clone(),
                managed: false,
                resolution: MissingBranchResolution::Ambiguous(candidates),
            }))
        }
    }
}

fn detect_missing_worktree(
    git: &Git,
    cwd: &Path,
    project_cwd_hint: Option<&Path>,
) -> Result<Option<MissingWorktreeInfo>> {
    detect_missing_worktree_with_hint(git, cwd, || Ok(project_cwd_hint.map(Path::to_path_buf)))
}

fn same_wsl_scope(a: &Path, b: &Path) -> bool {
    match (
        runner_core::wsl_paths::parse_wsl_unc(&a.to_string_lossy()),
        runner_core::wsl_paths::parse_wsl_unc(&b.to_string_lossy()),
    ) {
        (None, None) => true,
        (Some(ua), Some(ub)) => ua.distro.eq_ignore_ascii_case(&ub.distro),
        _ => false,
    }
}

fn detect_missing_worktree_with_hint(
    git: &Git,
    cwd: &Path,
    resolve_hint: impl FnOnce() -> Result<Option<PathBuf>>,
) -> Result<Option<MissingWorktreeInfo>> {
    if is_existing_dir(cwd) {
        return Ok(None);
    }

    for (main_candidate, wt_root) in find_worktrees_under_main_prefixes(cwd).into_iter().rev() {
        if is_existing_dir(&wt_root) {
            continue;
        }
        if let Some(ctx) = ignore_non_timeout(repo_context(git, &main_candidate))? {
            if same_checkout_path(&ctx.main_checkout, &main_candidate) {
                let resolution =
                    resolve_missing_branch(git, &ctx.main_checkout, &ctx.entries, &wt_root)?;
                return Ok(Some(MissingWorktreeInfo {
                    managed: is_managed_worktree(&ctx.main_checkout, &wt_root),
                    worktree_root: wt_root,
                    main_checkout: ctx.main_checkout,
                    common_dir: ctx.common_dir,
                    resolution,
                }));
            }
        }
    }

    if let Some(hint) = resolve_hint()? {
        // Never stat or pass a hint on a different filesystem/distro through `cwd`'s Git backend (#988 SF-14).
        if !same_wsl_scope(cwd, &hint) {
            return Ok(None);
        }
        let norm_cwd = normalize_checkout_path(cwd);
        if let Some(ctx) = ignore_non_timeout(repo_context(git, &hint))? {
            if let Some(entry) = ctx.entries.iter().find(|entry| {
                !is_existing_dir(&entry.path)
                    && normalized_checkout_starts_with(&norm_cwd, &entry.path)
            }) {
                let wt_root = normalize_checkout_path(&entry.path);
                let resolution =
                    resolve_missing_branch(git, &ctx.main_checkout, &ctx.entries, &wt_root)?;
                return Ok(Some(MissingWorktreeInfo {
                    managed: is_managed_worktree(&ctx.main_checkout, &wt_root),
                    worktree_root: wt_root,
                    main_checkout: ctx.main_checkout,
                    common_dir: ctx.common_dir,
                    resolution,
                }));
            }
            if let Some(info) = detect_missing_external_by_branch(git, &ctx, &norm_cwd)? {
                return Ok(Some(info));
            }
        }
    }

    Ok(None)
}

fn resolve_worktree_target<'a>(
    entries: &'a [WorktreeEntry],
    main_checkout: &Path,
    dir: &Path,
    target: &str,
) -> Option<&'a WorktreeEntry> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(by_branch) = entries
        .iter()
        .find(|entry| entry.branch.as_deref() == Some(trimmed))
    {
        return Some(by_branch);
    }
    let raw = Path::new(trimmed);
    if raw.is_absolute() || runner_core::wsl_paths::parse_wsl_unc(trimmed).is_some() {
        let candidate = normalize_checkout_path(raw);
        return entries
            .iter()
            .find(|entry| same_normalized_checkout_path(&entry.path, &candidate));
    }
    for base in [dir, main_checkout] {
        let candidate = normalize_checkout_path(&base.join(raw));
        if let Some(entry) = entries
            .iter()
            .find(|entry| same_normalized_checkout_path(&entry.path, &candidate))
        {
            return Some(entry);
        }
    }
    None
}

fn find_blocking_worktree_occupant(
    conn: &Connection,
    worktree_path: &Path,
) -> Result<Option<String>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, s.title, s.cwd
         FROM sessions s
         WHERE s.cwd IS NOT NULL
           AND s.archived_at IS NULL
           AND (
             s.mission_id IS NULL
             OR EXISTS (SELECT 1 FROM missions m WHERE m.id = s.mission_id AND m.archived_at IS NULL)
           )",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let title: Option<String> = row.get(1)?;
        let cwd: String = row.get(2)?;
        if normalized_checkout_starts_with(&normalize_checkout_path(Path::new(&cwd)), worktree_path)
        {
            let label = title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| id.clone());
            return Ok(Some(format!("active session '{label}' ({id})")));
        }
    }

    let mut m_stmt = conn.prepare(
        "SELECT id, title, cwd FROM missions WHERE archived_at IS NULL AND cwd IS NOT NULL",
    )?;
    let mut m_rows = m_stmt.query([])?;
    while let Some(row) = m_rows.next()? {
        let id: String = row.get(0)?;
        let title: String = row.get(1)?;
        let cwd: String = row.get(2)?;
        if normalized_checkout_starts_with(&normalize_checkout_path(Path::new(&cwd)), worktree_path)
        {
            return Ok(Some(format!("active mission '{title}' ({id})")));
        }
    }

    Ok(None)
}

#[derive(Default)]
pub(crate) struct WorktreeGate {
    lock: std::sync::RwLock<()>,
    #[cfg(test)]
    before_registration:
        std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    #[cfg(test)]
    before_git_remove:
        std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    #[cfg(test)]
    during_restore_resolution:
        std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    #[cfg(test)]
    read_contended: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    #[cfg(test)]
    write_contended: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

impl WorktreeGate {
    pub(crate) fn read(&self) -> std::sync::RwLockReadGuard<'_, ()> {
        #[cfg(test)]
        match self.lock.try_read() {
            Ok(guard) => return guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                if let Some(tx) = self.read_contended.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
            Err(std::sync::TryLockError::Poisoned(poison)) => return poison.into_inner(),
        }
        self.lock
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn write(&self) -> std::sync::RwLockWriteGuard<'_, ()> {
        #[cfg(test)]
        match self.lock.try_write() {
            Ok(guard) => return guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                if let Some(tx) = self.write_contended.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
            Err(std::sync::TryLockError::Poisoned(poison)) => return poison.into_inner(),
        }
        self.lock
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn pause_next_registration(
        &self,
        ready: std::sync::mpsc::Sender<()>,
        proceed: std::sync::mpsc::Receiver<()>,
    ) {
        *self.before_registration.lock().unwrap() = Some((ready, proceed));
    }

    #[cfg(test)]
    pub(crate) fn pause_next_git_remove(
        &self,
        ready: std::sync::mpsc::Sender<()>,
        proceed: std::sync::mpsc::Receiver<()>,
    ) {
        *self.before_git_remove.lock().unwrap() = Some((ready, proceed));
    }

    #[cfg(test)]
    pub(crate) fn pause_next_restore_resolution(
        &self,
        ready: std::sync::mpsc::Sender<()>,
        proceed: std::sync::mpsc::Receiver<()>,
    ) {
        *self.during_restore_resolution.lock().unwrap() = Some((ready, proceed));
    }

    #[cfg(test)]
    pub(crate) fn notify_write_contended(&self, tx: std::sync::mpsc::Sender<()>) {
        *self.write_contended.lock().unwrap() = Some(tx);
    }

    #[cfg(test)]
    pub(crate) fn notify_read_contended(&self, tx: std::sync::mpsc::Sender<()>) {
        *self.read_contended.lock().unwrap() = Some(tx);
    }

    #[cfg(test)]
    pub(crate) fn fire_before_registration(&self) {
        if let Some((ready, proceed)) = self.before_registration.lock().unwrap().take() {
            let _ = ready.send(());
            let _ = proceed.recv();
        }
    }

    #[cfg(test)]
    fn fire_before_git_remove(&self) {
        if let Some((ready, proceed)) = self.before_git_remove.lock().unwrap().take() {
            let _ = ready.send(());
            let _ = proceed.recv();
        }
    }

    #[cfg(test)]
    fn fire_during_restore_resolution(&self) {
        if let Some((ready, proceed)) = self.during_restore_resolution.lock().unwrap().take() {
            let _ = ready.send(());
            let _ = proceed.recv();
        }
    }
}

pub(crate) struct DetailedWorktreeEntry {
    pub(crate) path: PathBuf,
    pub(crate) kind: WorktreeKind,
    pub(crate) managed: bool,
    pub(crate) branch: Option<String>,
    pub(crate) commit: Option<String>,
    pub(crate) locked: bool,
    pub(crate) prunable: bool,
    pub(crate) uncommitted: Option<usize>,
    pub(crate) launch_cwd: PathBuf,
}

pub(crate) struct DetailedWorktreeList {
    pub(crate) main_checkout: PathBuf,
    pub(crate) entries: Vec<DetailedWorktreeEntry>,
}

fn worktree_check_inner(
    git: &Git,
    dir: &Path,
    branch: &str,
    base: Option<&str>,
    safe_reasons: bool,
) -> Result<WorktreeNameCheck> {
    let ctx = repo_context(git, dir)?;
    if let Err(error) = validate_branch_name(git, &ctx.main_checkout, branch) {
        if error.is_timeout() {
            return Err(error);
        }
        let reason = if safe_reasons {
            if branch.is_empty() {
                "Branch name cannot be empty.".to_owned()
            } else {
                "Invalid branch name.".to_owned()
            }
        } else {
            error.to_string()
        };
        return Ok(WorktreeNameCheck::Invalid { reason });
    }
    if let Some(existing) = find_live_branch_worktree(&ctx.entries, branch) {
        return Ok(WorktreeNameCheck::AlreadyCheckedOut {
            path: normalize_checkout_path(&existing.path),
        });
    }
    if let Some(unavailable) = find_unavailable_branch_worktree(&ctx.entries, branch) {
        return Ok(WorktreeNameCheck::Invalid {
            reason: if safe_reasons {
                safe_unavailable_registration_reason(unavailable)
            } else {
                unavailable_registration_reason(unavailable)
            },
        });
    }

    let target_path = managed_worktrees_root(&ctx.main_checkout).join(flatten_branch_name(branch));
    let collision = if safe_reasons {
        path_has_non_prunable_collision_safe(&ctx.entries, &target_path)
    } else {
        path_has_non_prunable_collision(&ctx.entries, &target_path)
    };
    if let Some(reason) = collision {
        return Ok(WorktreeNameCheck::Invalid { reason });
    }

    if let Some(commit) = local_branch_commit(git, &ctx.main_checkout, branch)? {
        return Ok(WorktreeNameCheck::ExistingBranch {
            commit,
            path: target_path,
        });
    }

    let resolved_base = match base {
        Some(raw) => match verify_explicit_base(git, &ctx.main_checkout, raw) {
            Ok(b) => b,
            Err(error) => {
                if error.is_timeout() {
                    return Err(error);
                }
                return Ok(WorktreeNameCheck::Invalid {
                    reason: if safe_reasons {
                        "That base ref could not be resolved on the host.".to_owned()
                    } else {
                        error.to_string()
                    },
                });
            }
        },
        None => match resolve_default_base_in_main(git, &ctx.main_checkout)? {
            Some(b) => b,
            None => {
                return Ok(WorktreeNameCheck::Invalid {
                    reason: if safe_reasons {
                        "This repository has no commits yet.".to_owned()
                    } else {
                        "repository has no commits yet".to_owned()
                    },
                });
            }
        },
    };
    Ok(WorktreeNameCheck::NewBranch {
        base: resolved_base,
        path: target_path,
    })
}

impl FilesService {
    pub(crate) fn worktree_gate(&self) -> &WorktreeGate {
        &self.worktree_gate
    }

    fn repo_lock(&self, main_checkout: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
        let key = checkout_path_lookup_key(main_checkout);
        let mut locks = self
            .worktree_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks
            .entry(key)
            .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(())))
            .clone()
    }

    pub fn worktree_default_base(&self, dir: &Path) -> Result<Option<WorktreeDefaultBase>> {
        if let Some(distro) = self.stopped_wsl_distro(dir) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to inspect worktrees."
            )));
        }
        let git = require_git(self, dir)?;
        let ctx = repo_context(&git, dir)?;
        Ok(
            resolve_default_base_in_main(&git, &ctx.main_checkout)?.map(|branch| {
                WorktreeDefaultBase {
                    branch,
                    main_checkout: ctx.main_checkout,
                }
            }),
        )
    }

    pub(crate) fn worktree_default_base_bounded(
        &self,
        dir: &Path,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<WorktreeDefaultBase>> {
        if let Some(distro) = self.stopped_wsl_distro(dir) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to inspect worktrees."
            )));
        }
        let git_lookup = self.git_lookup();
        let dir_owned = dir.to_path_buf();
        self.path_lookup
            .run_with_deadline(dir, deadline, move |budget| {
                let op_deadline = std::time::Instant::now() + budget;
                let git = git_lookup
                    .find_for(&dir_owned)
                    .ok_or_else(|| Error::msg("git executable was not found"))?
                    .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
                let ctx = repo_context(&git, &dir_owned)?;
                Ok(
                    resolve_default_base_in_main(&git, &ctx.main_checkout)?.map(|branch| {
                        WorktreeDefaultBase {
                            branch,
                            main_checkout: ctx.main_checkout,
                        }
                    }),
                )
            })
    }

    pub fn worktree_check(
        &self,
        dir: &Path,
        branch: &str,
        base: Option<&str>,
    ) -> Result<WorktreeNameCheck> {
        if let Some(distro) = self.stopped_wsl_distro(dir) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to check worktree branches."
            )));
        }
        let git = require_git(self, dir)?;
        worktree_check_inner(&git, dir, branch, base, false)
    }

    pub(crate) fn worktree_check_bounded_safe(
        &self,
        dir: &Path,
        branch: &str,
        base: Option<&str>,
        deadline: Option<std::time::Instant>,
    ) -> Result<WorktreeNameCheck> {
        if let Some(distro) = self.stopped_wsl_distro(dir) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to check worktree branches."
            )));
        }
        let git_lookup = self.git_lookup();
        let dir_owned = dir.to_path_buf();
        let branch_owned = branch.to_owned();
        let base_owned = base.map(str::to_owned);
        self.path_lookup
            .run_with_deadline(dir, deadline, move |budget| {
                let op_deadline = std::time::Instant::now() + budget;
                let git = git_lookup
                    .find_for(&dir_owned)
                    .ok_or_else(|| Error::msg("git executable was not found"))?
                    .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
                worktree_check_inner(&git, &dir_owned, &branch_owned, base_owned.as_deref(), true)
            })
    }

    pub(crate) fn worktree_list_detailed(
        &self,
        dir: &Path,
        deadline: Option<std::time::Instant>,
    ) -> Result<DetailedWorktreeList> {
        if let Some(distro) = self.stopped_wsl_distro(dir) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to inspect worktrees."
            )));
        }
        let git_lookup = self.git_lookup();
        let dir_owned = dir.to_path_buf();
        self.path_lookup
            .run_with_deadline(dir, deadline, move |budget| {
                let op_deadline = std::time::Instant::now() + budget;
                let git = git_lookup
                    .find_for(&dir_owned)
                    .ok_or_else(|| Error::msg("git executable was not found"))?
                    .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
                if !is_existing_dir(&dir_owned) {
                    return Err(Error::worktree(
                        WorktreeError::invalid_input(),
                        format!("directory does not exist: {}", dir_owned.display()),
                    ));
                }
                let Some(repo) = git.try_rev_parse(&dir_owned)? else {
                    return Err(Error::worktree(
                        WorktreeError::invalid_input(),
                        format!("{} is not inside a git repository", dir_owned.display()),
                    ));
                };
                let norm_dir = normalize_checkout_path(&dir_owned);
                let norm_top = normalize_checkout_path(&repo.top);
                let rel_sub = norm_dir
                    .strip_prefix(&norm_top)
                    .ok()
                    .filter(|rel| !rel.as_os_str().is_empty())
                    .map(Path::to_path_buf);

                let mut entries = git.worktrees(&repo.top)?;
                let main = entries
                    .iter()
                    .find(|entry| entry.kind == WorktreeKind::Main)
                    .ok_or_else(|| {
                        Error::worktree(
                            WorktreeError::invalid_input(),
                            "bare git repositories are not supported for worktrees",
                        )
                    })?;
                let main_checkout = normalize_checkout_path(&main.path);

                let remaining = op_deadline.saturating_duration_since(std::time::Instant::now());
                if !remaining.is_zero() {
                    git.with_timeout(remaining)
                        .populate_worktree_uncommitted(&mut entries);
                }

                let live_roots: Vec<PathBuf> = entries
                    .iter()
                    .filter(|entry| !entry.prunable)
                    .map(|entry| normalize_checkout_path(&entry.path))
                    .collect();

                let detailed = entries
                    .into_iter()
                    .map(|entry| {
                        let norm_path = normalize_checkout_path(&entry.path);
                        let launch_cwd = if !entry.prunable
                            && let Some(rel) = rel_sub.as_deref()
                        {
                            let candidate = norm_path.join(rel);
                            if is_existing_dir(&candidate) {
                                let resolved = normalize_checkout_path(&candidate);
                                if resolved_belongs_to_checkout(&resolved, &norm_path, &live_roots)
                                {
                                    resolved
                                } else {
                                    norm_path.clone()
                                }
                            } else {
                                norm_path.clone()
                            }
                        } else {
                            norm_path.clone()
                        };
                        DetailedWorktreeEntry {
                            managed: entry.kind == WorktreeKind::Linked
                                && is_managed_worktree(&main_checkout, &norm_path),
                            path: norm_path,
                            kind: entry.kind,
                            branch: entry.branch,
                            commit: entry.commit,
                            locked: entry.locked,
                            prunable: entry.prunable,
                            uncommitted: entry.uncommitted,
                            launch_cwd,
                        }
                    })
                    .collect();

                Ok(DetailedWorktreeList {
                    main_checkout,
                    entries: detailed,
                })
            })
    }

    pub fn worktree_create(
        &self,
        dir: &Path,
        branch: &str,
        base: Option<&str>,
    ) -> Result<WorktreeCreated> {
        if let Some(distro) = self.stopped_wsl_distro(dir) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to create worktrees."
            )));
        }
        let git = require_git(self, dir)?;
        let initial_ctx = repo_context(&git, dir)?;
        validate_branch_name(&git, &initial_ctx.main_checkout, branch)?;

        let lock = self.repo_lock(&initial_ctx.main_checkout);
        let _guard = lock.lock().unwrap_or_else(|poison| poison.into_inner());

        let ctx = repo_context(&git, &initial_ctx.main_checkout)?;
        let target_path =
            managed_worktrees_root(&ctx.main_checkout).join(flatten_branch_name(branch));
        if let Err(error) =
            clear_prunable_conflicts(&git, &ctx.main_checkout, &ctx.entries, &target_path, branch)
        {
            if error.is_timeout() {
                return Err(error);
            }
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                error.to_string(),
            ));
        }

        let refreshed_entries = git.worktrees(&ctx.main_checkout)?;
        if let Some(existing) = find_live_branch_worktree(&refreshed_entries, branch) {
            return Ok(WorktreeCreated {
                path: normalize_checkout_path(&existing.path),
                branch: branch.to_owned(),
                main_checkout: ctx.main_checkout,
                created: false,
            });
        }
        if let Some(unavailable) = find_unavailable_branch_worktree(&refreshed_entries, branch) {
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                unavailable_registration_reason(unavailable),
            ));
        }
        if let Some(reason) = path_has_non_prunable_collision(&refreshed_entries, &target_path) {
            return Err(Error::worktree(WorktreeError::stale_target(), reason));
        }

        let target_str = git.path_arg_for_git(&target_path);
        if local_branch_commit(&git, &ctx.main_checkout, branch)?.is_some() {
            if let Err(error) = run_git_checked(
                &git,
                &ctx.main_checkout,
                &["worktree", "add", "--", &target_str, branch],
            ) {
                if error.is_timeout() {
                    return Err(error);
                }
                return Err(Error::worktree(
                    WorktreeError::stale_target(),
                    error.to_string(),
                ));
            }
        } else {
            let base_ref = match base {
                Some(raw) => verify_explicit_base(&git, &ctx.main_checkout, raw)?,
                None => resolve_default_base_in_main(&git, &ctx.main_checkout)?.ok_or_else(|| {
                    Error::worktree(
                        WorktreeError::invalid_input(),
                        "repository has no commits yet; pass --base or create an initial commit first",
                    )
                })?,
            };
            if let Err(error) = run_git_checked(
                &git,
                &ctx.main_checkout,
                &[
                    "worktree",
                    "add",
                    "-b",
                    branch,
                    "--",
                    &target_str,
                    &base_ref,
                ],
            ) {
                if error.is_timeout() {
                    return Err(error);
                }
                return Err(Error::worktree(
                    WorktreeError::stale_target(),
                    error.to_string(),
                ));
            }
        }

        ensure_worktrees_excluded(&git, &ctx.main_checkout, &ctx.common_dir)?;
        Ok(WorktreeCreated {
            path: normalize_checkout_path(&target_path),
            branch: branch.to_owned(),
            main_checkout: ctx.main_checkout,
            created: true,
        })
    }

    pub fn worktree_list(&self, dir: &Path) -> Result<WorktreeList> {
        if let Some(distro) = self.stopped_wsl_distro(dir) {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to list worktrees."
            )));
        }
        let git = require_git(self, dir)?;
        let ctx = repo_context(&git, dir)?;
        let worktrees = ctx
            .entries
            .into_iter()
            .map(|entry| WorktreeItem {
                managed: entry.kind == WorktreeKind::Linked
                    && is_managed_worktree(&ctx.main_checkout, &entry.path),
                path: normalize_checkout_path(&entry.path),
                branch: entry.branch,
                commit: entry.commit,
                kind: entry.kind,
                locked: entry.locked,
                prunable: entry.prunable,
            })
            .collect();
        Ok(WorktreeList {
            main_checkout: ctx.main_checkout,
            worktrees,
        })
    }

    #[cfg(test)]
    pub(crate) fn worktree_remove_checked(
        &self,
        conn: &Connection,
        dir: &Path,
        target: &str,
    ) -> Result<WorktreeRemoved> {
        if let Some(distro) = self
            .stopped_wsl_distro(dir)
            .or_else(|| self.stopped_wsl_distro(Path::new(target)))
        {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to remove worktrees."
            )));
        }
        let _gate = self.worktree_gate.write();
        let git = require_git(self, dir)?;
        let initial_ctx = repo_context(&git, dir)?;
        let lock = self.repo_lock(&initial_ctx.main_checkout);
        let _guard = lock.lock().unwrap_or_else(|poison| poison.into_inner());

        self.remove_checked_with_conn(&git, conn, &initial_ctx.main_checkout, dir, target)
    }

    pub(crate) fn worktree_remove_from_pool(
        &self,
        pool: &crate::db::DbPool,
        dir: &Path,
        target: &str,
    ) -> Result<WorktreeRemoved> {
        if let Some(distro) = self
            .stopped_wsl_distro(dir)
            .or_else(|| self.stopped_wsl_distro(Path::new(target)))
        {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to remove worktrees."
            )));
        }
        // Lock order: worktree_gate -> repo_lock -> db pool, matching start/unarchive paths.
        let _gate = self.worktree_gate.write();
        let git = require_git(self, dir)?;
        let initial_ctx = repo_context(&git, dir)?;
        let lock = self.repo_lock(&initial_ctx.main_checkout);
        let _guard = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        let conn = pool.get()?;

        self.remove_checked_with_conn(&git, &conn, &initial_ctx.main_checkout, dir, target)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn worktree_remove_verified_from_pool(
        &self,
        pool: &crate::db::DbPool,
        expected_main_checkout: &Path,
        expected_path: &Path,
        expected_branch: Option<&str>,
        expected_commit: Option<&str>,
        live_shell_cwd: impl Fn(&str) -> Option<PathBuf>,
    ) -> Result<WorktreeRemoved> {
        let expected_branch = expected_branch.filter(|b| !b.is_empty());
        let expected_commit = expected_commit.filter(|c| !c.is_empty());
        if expected_branch.is_none() && expected_commit.is_none() {
            return Err(Error::worktree(
                WorktreeError::invalid_input(),
                "expected branch or detached commit is required",
            ));
        }
        if let Some(distro) = self
            .stopped_wsl_distro(expected_main_checkout)
            .or_else(|| self.stopped_wsl_distro(expected_path))
        {
            return Err(Error::wsl(format!(
                "WSL2 distribution `{distro}` is stopped. Wake WSL2 to remove worktrees."
            )));
        }
        let is_abs_or_wsl = |p: &Path| {
            p.is_absolute() || runner_core::wsl_paths::parse_wsl_unc(&p.to_string_lossy()).is_some()
        };
        if !is_abs_or_wsl(expected_main_checkout)
            || path_contains_parent_dir(expected_main_checkout)
            || !is_abs_or_wsl(expected_path)
            || path_contains_parent_dir(expected_path)
        {
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                "expected worktree path is not canonical",
            ));
        }
        // Preview already emitted canonical host paths; compare lexically so a moved
        // checkout replaced by a symlink alias can never redirect removal to another checkout.
        let lexical_expected_main = normalize_checkout_path_lexical(expected_main_checkout);
        let lexical_expected_path = normalize_checkout_path_lexical(expected_path);

        // Lock order: worktree_gate -> repo_lock -> db pool, matching start/unarchive paths.
        let _gate = self.worktree_gate.write();
        let git = require_git(self, expected_main_checkout)?;
        let initial_ctx = match repo_context(&git, expected_main_checkout) {
            Ok(ctx) => ctx,
            Err(error) if error.is_timeout() => return Err(error),
            Err(error) => {
                return Err(Error::worktree(
                    WorktreeError::stale_target(),
                    error.to_string(),
                ));
            }
        };
        if !same_normalized_checkout_path(&initial_ctx.main_checkout, &lexical_expected_main) {
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                "target repository main checkout changed",
            ));
        }

        let lock = self.repo_lock(&initial_ctx.main_checkout);
        let _guard = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        let ctx = match repo_context(&git, &initial_ctx.main_checkout) {
            Ok(ctx) => ctx,
            Err(error) if error.is_timeout() => return Err(error),
            Err(error) => {
                return Err(Error::worktree(
                    WorktreeError::stale_target(),
                    error.to_string(),
                ));
            }
        };
        if !same_normalized_checkout_path(&ctx.main_checkout, &lexical_expected_main) {
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                "target repository main checkout changed",
            ));
        }

        let (entry, full_commit, norm_path) = ctx
            .entries
            .iter()
            .zip(ctx.full_commits.iter())
            .filter_map(|(entry, full)| {
                let norm = normalize_checkout_path(&entry.path);
                same_normalized_checkout_path(&norm, &lexical_expected_path)
                    .then(|| (entry.clone(), full.clone(), norm))
            })
            .next()
            .ok_or_else(|| {
                Error::worktree(
                    WorktreeError::stale_target(),
                    format!("worktree not found: {}", lexical_expected_path.display()),
                )
            })?;

        if entry.kind == WorktreeKind::Main
            || !is_managed_worktree(&ctx.main_checkout, &norm_path)
            || entry.prunable
            || entry.locked
            || !is_existing_dir(&norm_path)
        {
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                format!(
                    "worktree {} is locked, unmanaged, or no longer eligible for removal",
                    norm_path.display()
                ),
            ));
        }

        let identity_matches = match (expected_branch, expected_commit) {
            (Some(branch), Some(commit)) => {
                entry.branch.as_deref() == Some(branch) && full_commit.as_deref() == Some(commit)
            }
            (Some(branch), None) => entry.branch.as_deref() == Some(branch),
            (None, Some(commit)) => {
                entry.branch.is_none() && full_commit.as_deref() == Some(commit)
            }
            (None, None) => false,
        };
        if !identity_matches {
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                format!(
                    "worktree {} changed branch or commit since preview",
                    norm_path.display()
                ),
            ));
        }

        let mut occupant_probes: Vec<(String, PathBuf)> = Vec::new();
        {
            let conn = pool.get()?;
            let mut stmt = conn.prepare(
                "SELECT s.id, s.title,
                        CASE
                            WHEN s.cwd IS NOT NULL AND TRIM(s.cwd) != '' THEN s.cwd
                            WHEN p.cwd IS NOT NULL AND TRIM(p.cwd) != '' THEN p.cwd
                            ELSE NULL
                        END,
                        s.status
                 FROM sessions s
                 LEFT JOIN projects p ON p.id = s.project_id
                 WHERE s.archived_at IS NULL
                   AND (
                     s.mission_id IS NULL
                     OR EXISTS (SELECT 1 FROM missions m WHERE m.id = s.mission_id AND m.archived_at IS NULL)
                   )",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let title: Option<String> = row.get(1)?;
                let cwd: Option<String> = row.get(2)?;
                let status: String = row.get(3)?;
                let label = title
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| id.clone());
                let desc = format!("active session '{label}' ({id})");
                if let Some(cwd) = cwd.filter(|c| !c.trim().is_empty()) {
                    occupant_probes.push((desc.clone(), PathBuf::from(cwd)));
                }
                if status == "running"
                    && let Some(live) = live_shell_cwd(&id)
                {
                    occupant_probes.push((desc, live));
                }
            }

            let mut m_stmt = conn.prepare(
                "SELECT id, title, cwd FROM missions WHERE archived_at IS NULL AND cwd IS NOT NULL",
            )?;
            let mut m_rows = m_stmt.query([])?;
            while let Some(row) = m_rows.next()? {
                let id: String = row.get(0)?;
                let title: String = row.get(1)?;
                let cwd: String = row.get(2)?;
                if !cwd.trim().is_empty() {
                    occupant_probes.push((
                        format!("active mission '{title}' ({id})"),
                        PathBuf::from(cwd),
                    ));
                }
            }
        }
        if !occupant_probes.is_empty() {
            let deadline = std::time::Instant::now() + self.overview_deadline();
            let paths: Vec<PathBuf> = occupant_probes
                .iter()
                .map(|(_, path)| path.clone())
                .collect();
            let resolved = self
                .path_lookup
                .run_many(&paths, Some(deadline), 16, |p, _| {
                    Ok(normalize_checkout_path(p))
                });
            for ((desc, _), outcome) in occupant_probes.into_iter().zip(resolved) {
                match outcome {
                    Ok(norm_occ) if normalized_checkout_starts_with(&norm_occ, &norm_path) => {
                        return Err(Error::worktree(
                            WorktreeError::occupied(),
                            format!(
                                "worktree {} is in use by {desc}; archive or close it first",
                                norm_path.display()
                            ),
                        ));
                    }
                    Ok(_) => {}
                    Err(_) => {
                        return Err(Error::worktree(
                            WorktreeError::occupied(),
                            format!(
                                "cannot verify whether worktree {} is in use by {desc}",
                                norm_path.display()
                            ),
                        ));
                    }
                }
            }
        }

        match git.worktree_uncommitted_count(&norm_path) {
            Some(0) => {}
            Some(count) => {
                return Err(Error::worktree(
                    WorktreeError::dirty(),
                    format!(
                        "worktree {} has {count} uncommitted change(s)",
                        norm_path.display()
                    ),
                ));
            }
            None => {
                return Err(Error::worktree(
                    WorktreeError::stale_target(),
                    format!(
                        "could not verify cleanliness of worktree {}",
                        norm_path.display()
                    ),
                ));
            }
        }

        #[cfg(test)]
        self.worktree_gate.fire_before_git_remove();

        let path_str = git.path_arg_for_git(&norm_path);
        if let Err(error) = run_git_checked(
            &git,
            &ctx.main_checkout,
            &["worktree", "remove", "--", &path_str],
        ) {
            if error.is_timeout() {
                return Err(error);
            }
            if git
                .worktree_uncommitted_count(&norm_path)
                .is_some_and(|count| count > 0)
            {
                return Err(Error::worktree(WorktreeError::dirty(), error.to_string()));
            }
            return Err(Error::worktree(
                WorktreeError::stale_target(),
                error.to_string(),
            ));
        }

        Ok(WorktreeRemoved {
            path: norm_path,
            branch: entry.branch,
        })
    }

    fn remove_checked_with_conn(
        &self,
        git: &Git,
        conn: &Connection,
        main_checkout: &Path,
        dir: &Path,
        target: &str,
    ) -> Result<WorktreeRemoved> {
        let ctx = repo_context(git, main_checkout)?;
        let entry = resolve_worktree_target(&ctx.entries, &ctx.main_checkout, dir, target)
            .cloned()
            .ok_or_else(|| Error::msg(format!("worktree not found: {target}")))?;

        if entry.kind == WorktreeKind::Main {
            return Err(Error::msg("cannot remove the main checkout"));
        }
        if !is_managed_worktree(&ctx.main_checkout, &entry.path) {
            return Err(Error::msg(format!(
                "only linked worktrees under {} can be removed",
                managed_worktrees_root(&ctx.main_checkout).display()
            )));
        }
        let norm_path = normalize_checkout_path(&entry.path);
        if let Some(occupant) = find_blocking_worktree_occupant(conn, &norm_path)? {
            return Err(Error::msg(format!(
                "worktree {} is in use by {occupant}; archive or close it first",
                norm_path.display()
            )));
        }
        #[cfg(test)]
        self.worktree_gate.fire_before_git_remove();

        let path_str = git.path_arg_for_git(&norm_path);
        run_git_checked(
            git,
            &ctx.main_checkout,
            &["worktree", "remove", "--", &path_str],
        )?;
        Ok(WorktreeRemoved {
            path: norm_path,
            branch: entry.branch,
        })
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn worktree_checkout_state(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> Result<WorktreeCheckout> {
        let hint = project_cwd_hint.map(Path::to_path_buf);
        self.worktree_checkout_state_with_hint(cwd, None, move || Ok(hint))
    }

    pub(crate) fn worktree_checkout_state_with_hint(
        &self,
        cwd: &Path,
        deadline: Option<std::time::Instant>,
        resolve_hint: impl FnOnce() -> Result<Option<PathBuf>> + Send + 'static,
    ) -> Result<WorktreeCheckout> {
        // Pre-P9NP non-waking guard: passive sidebar/tab checkout probes must
        // never wake a stopped WSL2 distribution (#988).
        if self.stopped_wsl_distro(cwd).is_some() {
            return Ok(WorktreeCheckout::Plain { missing: false });
        }
        let git_lookup = self.git_lookup();
        let wsl = self.wsl();
        let cwd_owned = cwd.to_path_buf();
        self.path_lookup
            .run_with_deadline(cwd, deadline, move |budget| {
                let op_deadline = std::time::Instant::now() + budget;
                let git = git_lookup.find_for(&cwd_owned).map(|git| {
                    git.with_timeout(
                        op_deadline.saturating_duration_since(std::time::Instant::now()),
                    )
                });
                Self::worktree_checkout_state_inner(git.as_ref(), &cwd_owned, || {
                    let Some(hint) = resolve_hint()? else {
                        return Ok(None);
                    };
                    if !same_wsl_scope(&cwd_owned, &hint)
                        || runner_core::wsl_paths::parse_wsl_unc(&hint.to_string_lossy())
                            .is_some_and(|unc| !wsl.is_distro_running(&unc.distro))
                    {
                        return Ok(None);
                    }
                    Ok(Some(hint))
                })
            })
    }

    fn worktree_checkout_state_inner(
        git: Option<&Git>,
        cwd: &Path,
        resolve_hint: impl FnOnce() -> Result<Option<PathBuf>>,
    ) -> Result<WorktreeCheckout> {
        let Some(git) = git else {
            return Ok(WorktreeCheckout::Plain {
                missing: !is_existing_dir(cwd),
            });
        };

        if is_existing_dir(cwd) {
            if let Some(repo) = git.try_rev_parse(cwd)? {
                match git.worktrees(&repo.top) {
                    Ok(entries) => {
                        let Some(main) = entries.iter().find(|e| e.kind == WorktreeKind::Main)
                        else {
                            return Ok(WorktreeCheckout::Plain {
                                missing: !is_existing_dir(cwd),
                            });
                        };
                        let main_checkout = normalize_checkout_path(&main.path);
                        let current = entries
                            .iter()
                            .find(|entry| same_normalized_checkout_path(&entry.path, &repo.top));
                        let kind = current.map(|e| e.kind).unwrap_or_else(|| {
                            if same_normalized_checkout_path(&main_checkout, &repo.top) {
                                WorktreeKind::Main
                            } else {
                                WorktreeKind::Linked
                            }
                        });
                        let (head_branch, head_commit) = head_branch_and_commit(git, &repo.top)?;
                        let branch = head_branch.or_else(|| current.and_then(|e| e.branch.clone()));
                        let commit = head_commit.or_else(|| current.and_then(|e| e.commit.clone()));
                        let managed = kind == WorktreeKind::Linked
                            && is_managed_worktree(&main_checkout, &repo.top);
                        return Ok(WorktreeCheckout::Git {
                            top: normalize_checkout_path(&repo.top),
                            main_checkout,
                            kind,
                            managed,
                            branch,
                            commit,
                            missing: false,
                            missing_branch: None,
                            candidate_branches: Vec::new(),
                        });
                    }
                    Err(error) => {
                        if error.is_timeout()
                            || (is_existing_dir(cwd) && is_existing_dir(&repo.top))
                        {
                            return Err(error);
                        }
                    }
                }
            } else if is_existing_dir(cwd) {
                return Ok(WorktreeCheckout::Plain { missing: false });
            }
        }

        if let Some(info) = detect_missing_worktree_with_hint(git, cwd, resolve_hint)? {
            let (branch, missing_branch, candidate_branches) = match info.resolution {
                MissingBranchResolution::Surviving(branch) => (
                    Some(branch),
                    Some(MissingWorktreeBranchState::Surviving),
                    Vec::new(),
                ),
                MissingBranchResolution::Ambiguous(candidates) => (
                    None,
                    Some(MissingWorktreeBranchState::Ambiguous),
                    candidates,
                ),
                MissingBranchResolution::Gone => {
                    (None, Some(MissingWorktreeBranchState::Gone), Vec::new())
                }
            };
            return Ok(WorktreeCheckout::Git {
                top: normalize_checkout_path(&info.worktree_root),
                main_checkout: normalize_checkout_path(&info.main_checkout),
                kind: WorktreeKind::Linked,
                managed: info.managed,
                branch,
                commit: None,
                missing: true,
                missing_branch,
                candidate_branches,
            });
        }

        Ok(WorktreeCheckout::Plain { missing: true })
    }

    pub(crate) fn linked_main_checkout(&self, dir: &Path) -> Result<Option<PathBuf>> {
        if self.stopped_wsl_distro(dir).is_some() {
            return Ok(None);
        }
        let git_lookup = self.git_lookup();
        let dir_owned = dir.to_path_buf();
        self.path_lookup.run(dir, move |budget| {
            let op_deadline = std::time::Instant::now() + budget;
            let Some(git) = git_lookup.find_for(&dir_owned) else {
                return Ok(None);
            };
            let git =
                git.with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
            linked_main_checkout_checked(&git, &dir_owned)
        })
    }

    fn probe_missing_worktree(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> Result<Option<MissingWorktreeInfo>> {
        self.probe_missing_worktree_with_deadline(cwd, project_cwd_hint, None)
    }

    fn probe_missing_worktree_with_deadline(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<MissingWorktreeInfo>> {
        if self.stopped_wsl_distro(cwd).is_some() {
            return Ok(None);
        }
        let hint_owned = project_cwd_hint
            .filter(|hint| same_wsl_scope(cwd, hint) && self.stopped_wsl_distro(hint).is_none())
            .map(Path::to_path_buf);
        let git_lookup = self.git_lookup();
        let cwd_owned = cwd.to_path_buf();
        self.path_lookup
            .run_with_deadline(cwd, deadline, move |budget| {
                let op_deadline = std::time::Instant::now() + budget;
                if is_existing_dir(&cwd_owned) {
                    return Ok(None);
                }
                let Some(git) = git_lookup.find_for(&cwd_owned) else {
                    return Ok(None);
                };
                let git = git
                    .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
                detect_missing_worktree(&git, &cwd_owned, hint_owned.as_deref())
            })
    }

    #[cfg(test)]
    pub(crate) fn check_missing_worktree_path(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> Result<bool> {
        self.check_missing_worktree_path_with_deadline(cwd, project_cwd_hint, None)
    }

    pub(crate) fn check_missing_worktree_path_with_deadline(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool> {
        #[cfg(test)]
        self.run_missing_worktree_hook(cwd);
        Ok(self
            .probe_missing_worktree_with_deadline(cwd, project_cwd_hint, deadline)?
            .is_some())
    }

    #[cfg(test)]
    pub(crate) fn is_missing_worktree_path(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> bool {
        self.check_missing_worktree_path(cwd, project_cwd_hint)
            .unwrap_or(false)
    }

    pub(crate) fn restore_if_missing(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        let Some(initial) = self.probe_missing_worktree(cwd, project_cwd_hint)? else {
            return Ok(None);
        };

        let lock = self.repo_lock(&initial.main_checkout);
        let _guard = lock.lock().unwrap_or_else(|poison| poison.into_inner());

        let Some(info) = self.probe_missing_worktree(cwd, project_cwd_hint)? else {
            return Ok(None);
        };
        let Some(git) = self.git_for(&info.main_checkout) else {
            return Ok(None);
        };

        let branch = match info.resolution {
            MissingBranchResolution::Surviving(branch) => branch,
            MissingBranchResolution::Ambiguous(candidates) => {
                return Err(Error::worktree(
                    WorktreeError::branch_ambiguous(candidates.clone()),
                    format!(
                        "cannot recreate missing worktree {} automatically: multiple local branches ({}) match folder name; restore in main checkout {}",
                        info.worktree_root.display(),
                        candidates.join(", "),
                        info.main_checkout.display()
                    ),
                ));
            }
            MissingBranchResolution::Gone => {
                return Err(Error::worktree(
                    WorktreeError::branch_gone(),
                    format!(
                        "cannot recreate missing worktree {}: branch no longer exists; restore in main checkout {}",
                        info.worktree_root.display(),
                        info.main_checkout.display()
                    ),
                ));
            }
        };

        let entries = git.worktrees(&info.main_checkout)?;
        if let Err(error) = clear_prunable_conflicts(
            &git,
            &info.main_checkout,
            &entries,
            &info.worktree_root,
            &branch,
        ) {
            if error.is_timeout() {
                return Err(error);
            }
            return Err(Error::worktree(
                WorktreeError::recreate_failed(),
                format!(
                    "cannot recreate missing worktree {}: {error}; restore in main checkout {}",
                    info.worktree_root.display(),
                    info.main_checkout.display()
                ),
            ));
        }

        let target_str = git.path_arg_for_git(&info.worktree_root);
        if let Err(error) = run_git_checked(
            &git,
            &info.main_checkout,
            &["worktree", "add", "--", &target_str, &branch],
        ) {
            if error.is_timeout() {
                return Err(error);
            }
            return Err(Error::worktree(
                WorktreeError::recreate_failed(),
                format!(
                    "cannot recreate missing worktree {}: {error}; restore in main checkout {}",
                    info.worktree_root.display(),
                    info.main_checkout.display()
                ),
            ));
        }
        ensure_worktrees_excluded(&git, &info.main_checkout, &info.common_dir)?;
        Ok(Some(info.worktree_root))
    }

    pub(crate) fn worktree_checkout_exists_again(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> Result<bool> {
        if self.stopped_wsl_distro(cwd).is_some() {
            return Ok(false);
        }
        let Some(git) = self.git_for(cwd) else {
            return Ok(false);
        };
        if is_existing_dir(cwd) {
            let Some(repo) = git.try_rev_parse(cwd)? else {
                return Ok(false);
            };
            let entries = git.worktrees(&repo.top)?;
            let Some(main) = entries.iter().find(|e| e.kind == WorktreeKind::Main) else {
                return Ok(false);
            };
            let main_checkout = normalize_checkout_path(&main.path);
            let repo_top = normalize_checkout_path(&repo.top);
            return Ok(!same_normalized_checkout_path(&main_checkout, &repo_top));
        }
        for (main_candidate, wt_root) in find_worktrees_under_main_prefixes(cwd).into_iter().rev() {
            if is_existing_dir(&wt_root)
                && let Some(ctx) = ignore_non_timeout(repo_context(&git, &main_candidate))?
                && same_checkout_path(&ctx.main_checkout, &main_candidate)
            {
                return Ok(true);
            }
        }
        if let Some(hint) = project_cwd_hint
            .filter(|hint| same_wsl_scope(cwd, hint) && self.stopped_wsl_distro(hint).is_none())
            && let Some(ctx) = ignore_non_timeout(repo_context(&git, hint))?
        {
            let norm_cwd = normalize_checkout_path(cwd);
            if ctx.entries.iter().any(|entry| {
                entry.kind == WorktreeKind::Linked
                    && is_existing_dir(&entry.path)
                    && normalized_checkout_starts_with(
                        &norm_cwd,
                        &normalize_checkout_path(&entry.path),
                    )
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn resolve_main_checkout_fallback_if_missing(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        if self.stopped_wsl_distro(cwd).is_some() {
            return Ok(None);
        }
        let scoped_hint = project_cwd_hint
            .filter(|hint| same_wsl_scope(cwd, hint) && self.stopped_wsl_distro(hint).is_none());
        if self.worktree_checkout_exists_again(cwd, scoped_hint)? {
            return Err(Error::worktree(
                WorktreeError::checkout_reappeared(),
                "worktree checkout exists again; resume normally",
            ));
        }
        if is_existing_dir(cwd) {
            return Ok(None);
        }
        let Some(git) = self.git_for(cwd) else {
            return Ok(None);
        };

        let (target, missing_root) = if let Some(info) =
            detect_missing_worktree(&git, cwd, scoped_hint)?
        {
            let live_roots: Vec<PathBuf> = git
                .worktrees(&info.main_checkout)?
                .into_iter()
                .filter(|entry| !entry.prunable)
                .map(|entry| normalize_checkout_path(&entry.path))
                .collect();
            (
                Some(main_checkout_with_safe_subfolder(
                    &info.main_checkout,
                    cwd,
                    &info.worktree_root,
                    &live_roots,
                )),
                Some(info.worktree_root),
            )
        } else if let Some(hint) = scoped_hint {
            match repo_context(&git, hint) {
                Ok(ctx) => {
                    let live_roots: Vec<PathBuf> = ctx
                        .entries
                        .iter()
                        .filter(|entry| !entry.prunable)
                        .map(|entry| normalize_checkout_path(&entry.path))
                        .collect();
                    let norm_cwd = normalize_checkout_path(cwd);
                    let mut resolved = ctx.main_checkout.clone();
                    if !normalized_checkout_starts_with(&norm_cwd, &ctx.main_checkout) {
                        let missing_ancestors: Vec<PathBuf> = norm_cwd
                            .ancestors()
                            .take_while(|ancestor| !is_existing_dir(ancestor))
                            .map(Path::to_path_buf)
                            .collect();
                        for ancestor in missing_ancestors.into_iter().rev() {
                            if let Ok(rel) = norm_cwd.strip_prefix(&ancestor) {
                                if !rel.as_os_str().is_empty() {
                                    let candidate = ctx.main_checkout.join(rel);
                                    if is_existing_dir(&candidate) {
                                        let norm_candidate = normalize_checkout_path(&candidate);
                                        if resolved_belongs_to_checkout(
                                            &norm_candidate,
                                            &ctx.main_checkout,
                                            &live_roots,
                                        ) {
                                            resolved = norm_candidate;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    (Some(resolved), None)
                }
                Err(error) if error.is_timeout() => return Err(error),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };

        #[cfg(test)]
        self.worktree_gate.fire_during_restore_resolution();

        if target.is_some()
            && (is_existing_dir(cwd)
                || missing_root.as_deref().is_some_and(is_existing_dir)
                || self.worktree_checkout_exists_again(cwd, scoped_hint)?)
        {
            return Err(Error::worktree(
                WorktreeError::checkout_reappeared(),
                "worktree checkout exists again; resume normally",
            ));
        }

        Ok(target)
    }

    pub(crate) fn resolve_main_checkout_fallback(
        &self,
        cwd: &Path,
        project_cwd_hint: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        if self.stopped_wsl_distro(cwd).is_some() {
            return Ok(None);
        }
        let scoped_hint = project_cwd_hint
            .filter(|hint| same_wsl_scope(cwd, hint) && self.stopped_wsl_distro(hint).is_none());
        let Some(git) = self.git_for(cwd) else {
            return Ok(None);
        };

        if is_existing_dir(cwd) {
            let Some(repo) = git.rev_parse(cwd) else {
                return Ok(None);
            };
            let entries = git.worktrees(&repo.top)?;
            let Some(main) = entries.iter().find(|e| e.kind == WorktreeKind::Main) else {
                return Ok(None);
            };
            let main_checkout = normalize_checkout_path(&main.path);
            if same_normalized_checkout_path(&main_checkout, &repo.top) {
                return Ok(None);
            }
            return Ok(Some(main_checkout_with_subfolder(
                &main_checkout,
                cwd,
                &repo.top,
            )));
        }

        if let Some(info) = detect_missing_worktree(&git, cwd, scoped_hint)? {
            return Ok(Some(main_checkout_with_subfolder(
                &info.main_checkout,
                cwd,
                &info.worktree_root,
            )));
        }

        if let Some(hint) = scoped_hint {
            if let Ok(ctx) = repo_context(&git, hint) {
                let norm_cwd = normalize_checkout_path(cwd);
                if !normalized_checkout_starts_with(&norm_cwd, &ctx.main_checkout) {
                    let missing_ancestors: Vec<PathBuf> = norm_cwd
                        .ancestors()
                        .take_while(|ancestor| !is_existing_dir(ancestor))
                        .map(Path::to_path_buf)
                        .collect();
                    for ancestor in missing_ancestors.into_iter().rev() {
                        if let Ok(rel) = norm_cwd.strip_prefix(&ancestor) {
                            if !rel.as_os_str().is_empty() {
                                let candidate = ctx.main_checkout.join(rel);
                                if is_existing_dir(&candidate) {
                                    return Ok(Some(candidate));
                                }
                            }
                        }
                    }
                }
                return Ok(Some(ctx.main_checkout));
            }
        }

        Ok(None)
    }
}

fn resolved_belongs_to_checkout(
    resolved: &Path,
    target_root: &Path,
    live_roots: &[PathBuf],
) -> bool {
    live_roots
        .iter()
        .filter(|root| normalized_checkout_starts_with(resolved, root))
        .max_by_key(|root| root.components().count())
        .is_some_and(|deepest| same_normalized_checkout_path(deepest, target_root))
}

fn main_checkout_with_safe_subfolder(
    main_checkout: &Path,
    cwd: &Path,
    worktree_root: &Path,
    live_roots: &[PathBuf],
) -> PathBuf {
    let norm_cwd = normalize_checkout_path(cwd);
    let norm_root = normalize_checkout_path(worktree_root);
    if let Ok(rel) = norm_cwd.strip_prefix(&norm_root) {
        if !rel.as_os_str().is_empty() {
            let candidate = main_checkout.join(rel);
            if is_existing_dir(&candidate) {
                let resolved = normalize_checkout_path(&candidate);
                if resolved_belongs_to_checkout(&resolved, main_checkout, live_roots) {
                    return resolved;
                }
            }
        }
    }
    main_checkout.to_path_buf()
}

fn main_checkout_with_subfolder(main_checkout: &Path, cwd: &Path, worktree_root: &Path) -> PathBuf {
    let norm_cwd = normalize_checkout_path(cwd);
    let norm_root = normalize_checkout_path(worktree_root);
    if let Ok(rel) = norm_cwd.strip_prefix(&norm_root) {
        if !rel.as_os_str().is_empty() {
            let candidate = main_checkout.join(rel);
            if is_existing_dir(&candidate) {
                let resolved = normalize_checkout_path(&candidate);
                if normalized_checkout_starts_with(&resolved, main_checkout) {
                    return resolved;
                }
            }
        }
    }
    main_checkout.to_path_buf()
}

pub(crate) fn worktree_remove(core: &AppCore, dir: &Path, target: &str) -> Result<WorktreeRemoved> {
    core.files.worktree_remove_from_pool(&core.db, dir, target)
}

pub(crate) fn worktree_checkout(
    core: &AppCore,
    cwd: &Path,
    project_id: Option<&str>,
) -> Result<WorktreeCheckout> {
    worktree_checkout_with_deadline(core, cwd, project_id, None)
}

pub(crate) fn worktree_checkout_with_deadline(
    core: &AppCore,
    cwd: &Path,
    project_id: Option<&str>,
    deadline: Option<std::time::Instant>,
) -> Result<WorktreeCheckout> {
    let db = core.db.clone();
    let project_id = project_id.map(str::to_owned);
    let cwd_owned = cwd.to_path_buf();
    core.files
        .worktree_checkout_state_with_hint(cwd, deadline, move || {
            if let Some(id) = project_id.as_deref() {
                let conn = db.get()?;
                return Ok(repo::project::get(&conn, id)?
                    .and_then(|p| p.cwd)
                    .map(PathBuf::from));
            }
            let bound: Vec<String> = {
                let conn = db.get()?;
                repo::project::list(&conn)?
                    .into_iter()
                    .filter_map(|project| project.cwd)
                    .collect()
            };
            if bound.is_empty() {
                return Ok(None);
            }
            let raw_cwd = cwd_owned.to_string_lossy();
            if let Some(index) = runner_core::protocol::project::deepest_folder_of(
                bound.iter().map(String::as_str),
                &raw_cwd,
                false,
            ) {
                return Ok(Some(PathBuf::from(&bound[index])));
            }
            let norm_cwd = normalize_checkout_path(&cwd_owned);
            let norm_cwd_str = norm_cwd.to_string_lossy();
            Ok(runner_core::protocol::project::deepest_folder_of(
                bound.iter().map(String::as_str),
                &norm_cwd_str,
                false,
            )
            .map(|index| PathBuf::from(&bound[index])))
        })
}

pub(crate) fn resolve_worktree_base_dir<'a>(
    explicit_cwd: Option<&'a str>,
    project_cwd: Option<&'a str>,
    role_working_dir: Option<&'a str>,
) -> Result<&'a Path> {
    explicit_cwd
        .or(project_cwd)
        .or(role_working_dir)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(Path::new)
        .ok_or_else(|| {
            Error::worktree(
                WorktreeError::invalid_input(),
                "cannot create a worktree without a folder or project repository",
            )
        })
}

#[cfg(test)]
mod wsl_worktree_tests {
    use super::*;

    #[test]
    fn resolve_worktree_target_keeps_wsl_linux_suffix_case_sensitive() {
        let main = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo");
        let upper = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\Foo");
        let lower = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\foo");
        let entries = vec![
            WorktreeEntry {
                path: main.clone(),
                kind: WorktreeKind::Main,
                branch: Some("main".into()),
                commit: Some("aaaaaaa".into()),
                locked: false,
                prunable: false,
                uncommitted: None,
            },
            WorktreeEntry {
                path: upper.clone(),
                kind: WorktreeKind::Linked,
                branch: Some("feat/Foo".into()),
                commit: Some("bbbbbbb".into()),
                locked: false,
                prunable: false,
                uncommitted: None,
            },
            WorktreeEntry {
                path: lower.clone(),
                kind: WorktreeKind::Linked,
                branch: Some("feat/foo".into()),
                commit: Some("ccccccc".into()),
                locked: false,
                prunable: false,
                uncommitted: None,
            },
        ];

        // Removing lowercase `.worktrees/foo` by absolute WSL UNC path must not match `Foo`.
        let matched_lower = resolve_worktree_target(
            &entries,
            &main,
            &main,
            r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\foo",
        )
        .expect("matches lowercase foo");
        assert_eq!(matched_lower.path, lower);

        // Legacy `\\wsl$\UBUNTU` server/distro casing folds while Linux suffix stays exact.
        let matched_lower_alias = resolve_worktree_target(
            &entries,
            &main,
            &main,
            r"\\wsl$\UBUNTU\home\alice\repo\.worktrees\foo",
        )
        .expect("matches lowercase foo via legacy alias");
        assert_eq!(matched_lower_alias.path, lower);

        let matched_upper = resolve_worktree_target(
            &entries,
            &main,
            &main,
            r"\\wsl$\ubuntu\home\alice\repo\.worktrees\Foo",
        )
        .expect("matches uppercase Foo");
        assert_eq!(matched_upper.path, upper);

        // Relative target also distinguishes `Foo` from `foo`.
        let matched_rel_lower =
            resolve_worktree_target(&entries, &main, &main, ".worktrees/foo").unwrap();
        assert_eq!(matched_rel_lower.path, lower);
    }

    #[test]
    fn worktree_checkout_state_with_hint_skips_stopped_wsl_hint_without_fs_syscalls() {
        let core = crate::test_support::test_core();
        core.wsl.set_test_running_distros(Some(&[]));
        let temp = tempfile::tempdir().unwrap();
        let missing_native = temp.path().join("missing-worktree");
        let stopped_wsl_hint = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo");

        let checkout = runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(
            Path::new(r"\\wsl.localhost\Ubuntu"),
            || {
                core.files
                    .worktree_checkout_state(&missing_native, Some(&stopped_wsl_hint))
                    .expect("missing native cwd with stopped WSL hint must succeed")
            },
        );
        assert_eq!(checkout, WorktreeCheckout::Plain { missing: true });

        let fallback = runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under(
            Path::new(r"\\wsl.localhost\Ubuntu"),
            || {
                core.files
                    .resolve_main_checkout_fallback(&missing_native, Some(&stopped_wsl_hint))
                    .expect("resolve_main_checkout_fallback must ignore stopped WSL hint")
            },
        );
        assert_eq!(fallback, None);
    }

    #[test]
    fn worktree_create_and_remove_guard_stopped_wsl_distro_before_worktree_gate() {
        let core = crate::test_support::test_core();
        core.wsl.set_test_running_distros(Some(&[]));
        let stopped_repo = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo");

        let create_err = core
            .files
            .worktree_create(&stopped_repo, "feat/test", None)
            .unwrap_err()
            .to_string();
        assert!(
            create_err.contains("Ubuntu") && create_err.contains("stopped"),
            "{create_err}"
        );

        // Hold `worktree_gate.read()` to prove `worktree_remove_from_pool` and
        // `worktree_remove_verified_from_pool` reject a stopped WSL distro BEFORE
        // attempting to acquire `worktree_gate.write()`.
        let _read_guard = core.files.worktree_gate().read();

        let remove_err = core
            .files
            .worktree_remove_from_pool(&core.db, &stopped_repo, "feat/test")
            .unwrap_err()
            .to_string();
        assert!(
            remove_err.contains("Ubuntu") && remove_err.contains("stopped"),
            "{remove_err}"
        );

        let verified_err = core
            .files
            .worktree_remove_verified_from_pool(
                &core.db,
                &stopped_repo,
                &PathBuf::from(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\feat-test"),
                Some("feat/test"),
                None,
                |_| None,
            )
            .unwrap_err()
            .to_string();
        assert!(
            verified_err.contains("Ubuntu") && verified_err.contains("stopped"),
            "{verified_err}"
        );
    }
}
