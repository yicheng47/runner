//! The Changes view's service (#1141): commits since base, changed files,
//! per-file diffs, working-tree git blob hashing, and viewed marks.

mod collect;
mod git;
mod parse;
mod working;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use runner_core::companion::TerminalBytes;
use runner_core::protocol::changes::{
    ChangedFile, ChangesBranches, ChangesCommits, ChangesDiff, ChangesFiles, ChangesSnapshot,
    ChangesTarget, ChangesTotals, ChangesViewed, CommitSummary, DiffBody, DiffCounts, DiffHunk,
    DiffOp, ModeChange, RemoteBranches, CHANGES_VIEWED_EVENT, MAX_COMMITS,
};
use runner_core::protocol::files::{FileStatus, BINARY_SNIFF_BYTES, MAX_READ_BYTES};

use super::fs;
use super::git::{Git, RepoPaths};
use super::FilesService;
use crate::error::{Error, Result};
use crate::AppCore;

use collect::*;
#[cfg(test)]
pub(crate) use git::worktree_auto_base;
pub(crate) use git::worktree_auto_base_with_deadline;
use git::*;
use parse::*;
use working::*;

const EMPTY_TREE_SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ViewedMarkKey {
    path: String,
    old_blob_id: String,
    new_blob_id: String,
}

/// In-memory store of viewed file marks keyed by checkout top path.
///
/// The boolean records whether the mark was made on `ChangesTarget::Uncommitted`
/// or `ChangesTarget::Branch` (sticky once true) so subsequent edits or commits
/// show as changed since viewed.
#[derive(Default)]
pub(crate) struct ViewedMarks {
    by_checkout: Mutex<HashMap<PathBuf, HashMap<ViewedMarkKey, bool>>>,
}

fn target_tracks_changes(target: &ChangesTarget) -> bool {
    matches!(target, ChangesTarget::Uncommitted | ChangesTarget::Branch)
}

impl ViewedMarks {
    pub(crate) fn set(
        &self,
        checkout_top: &Path,
        path: &str,
        old_blob_id: Option<&str>,
        new_blob_id: Option<&str>,
        tracks_changes: bool,
    ) {
        let key = ViewedMarkKey {
            path: path.to_owned(),
            old_blob_id: old_blob_id.unwrap_or("").to_owned(),
            new_blob_id: new_blob_id.unwrap_or("").to_owned(),
        };
        let mut by_checkout = self.by_checkout.lock().unwrap();
        let entry = by_checkout
            .entry(checkout_top.to_path_buf())
            .or_default()
            .entry(key)
            .or_insert(false);
        *entry |= tracks_changes;
    }

    pub(crate) fn clear(
        &self,
        checkout_top: &Path,
        path: &str,
        old_blob_id: Option<&str>,
        new_blob_id: Option<&str>,
    ) {
        let key = ViewedMarkKey {
            path: path.to_owned(),
            old_blob_id: old_blob_id.unwrap_or("").to_owned(),
            new_blob_id: new_blob_id.unwrap_or("").to_owned(),
        };
        let mut by_checkout = self.by_checkout.lock().unwrap();
        let Some(marks) = by_checkout.get_mut(checkout_top) else {
            return;
        };
        marks.remove(&key);
        if marks.is_empty() {
            by_checkout.remove(checkout_top);
        }
    }

    /// Computes `(viewed, changed_since_viewed)` for each `(checkout_rel_path, old_blob, new_blob)`.
    pub(crate) fn flags_for<'a>(
        &self,
        checkout_top: &Path,
        items: impl IntoIterator<Item = (&'a str, Option<&'a str>, Option<&'a str>)>,
        tracks_changes: bool,
    ) -> Vec<(bool, bool)> {
        let by_checkout = self.by_checkout.lock().unwrap();
        let Some(marks) = by_checkout.get(checkout_top) else {
            return items.into_iter().map(|_| (false, false)).collect();
        };
        let exact: HashSet<(&str, &str, &str)> = marks
            .keys()
            .map(|k| {
                (
                    k.path.as_str(),
                    k.old_blob_id.as_str(),
                    k.new_blob_id.as_str(),
                )
            })
            .collect();
        let tracked_paths: HashSet<&str> = if tracks_changes {
            marks
                .iter()
                .filter_map(|(k, &tracked)| tracked.then_some(k.path.as_str()))
                .collect()
        } else {
            HashSet::new()
        };
        items
            .into_iter()
            .map(|(path, old_blob_id, new_blob_id)| {
                let viewed =
                    exact.contains(&(path, old_blob_id.unwrap_or(""), new_blob_id.unwrap_or("")));
                let changed_since_viewed =
                    tracks_changes && !viewed && tracked_paths.contains(path);
                (viewed, changed_since_viewed)
            })
            .collect()
    }
}

/// Lists branch state, resolved base, and commits reachable from `HEAD` since base.
pub fn changes_commits(core: &AppCore, root: &Path, base: Option<&str>) -> Result<ChangesCommits> {
    Ok(changes_snapshot(core, root, base, false, false, &[])?.commits)
}

/// Resolves branch state, base, commits, and requested targets in one composite
/// pass sharing `resolve_checkout`, ref probing, and `HEAD` resolution.
pub fn changes_snapshot(
    core: &AppCore,
    root: &Path,
    base: Option<&str>,
    include_uncommitted: bool,
    include_branch: bool,
    commit_ids: &[String],
) -> Result<ChangesSnapshot> {
    let (git, repo) = resolve_checkout(core, root)?;

    // Stage 1: worktree list (gives worktrees, current branch, and full HEAD SHA)
    // alongside single-pass `git for-each-ref` base ref probing.
    let (worktrees_res, probed_res) = run_parallel_2(
        || git.worktrees_with_full_commits(&repo.top),
        || probe_base_refs(&git, &repo.top, base),
    );
    let probed = probed_res?;
    let (worktrees, branch, head_full) = match worktrees_res {
        Ok(entries_with_heads) => {
            let matched = entries_with_heads
                .iter()
                .find(|(entry, _)| {
                    runner_core::app_paths::same_checkout_path(&entry.path, &repo.top)
                })
                .map(|(entry, full_head)| (entry.branch.clone(), full_head.clone()));
            let worktrees: Vec<_> = entries_with_heads
                .into_iter()
                .map(|(entry, _)| entry)
                .collect();
            match matched {
                Some((branch, full_head)) if full_head.is_some() || branch.is_some() => {
                    (worktrees, branch, full_head)
                }
                _ => {
                    let (branch, head_full) = resolve_head_fallback(&git, &repo.top)?;
                    (worktrees, branch, head_full)
                }
            }
        }
        Err(_) => {
            let (branch, head_full) = resolve_head_fallback(&git, &repo.top)?;
            (Vec::new(), branch, head_full)
        }
    };

    let Some(head_full) = head_full else {
        // Unborn repository: skip merge-base and log, still collect requested uncommitted files.
        let uncommitted = if include_uncommitted {
            let (_, entries) =
                collect_uncommitted_entries_with_head(&git, &repo, root, Some(None), None)?;
            Some(annotate_changes_files(
                core,
                &repo.top,
                &ChangesTarget::Uncommitted,
                entries,
            ))
        } else {
            None
        };
        let branch_files = include_branch.then(|| empty_changes_files(&repo.top));
        let commit_files =
            collect_snapshot_commits(core, &git, &repo, root, commit_ids, &HashMap::new())?;
        let base_missing = base.is_some() && probed.requested.is_none();
        return Ok(ChangesSnapshot {
            commits: ChangesCommits {
                checkout_top: repo.top,
                branch,
                head_commit: None,
                base: None,
                auto_base: None,
                base_missing,
                commits: Vec::new(),
                total: 0,
                worktrees,
            },
            uncommitted,
            branch: branch_files,
            commit_files,
        });
    };

    let auto_ref = probed.auto;
    let (used_ref, explicit_used, base_missing) = match base {
        None => (auto_ref.clone(), false, false),
        Some(_) => match probed.requested {
            Some(req) => (Some(req), true, false),
            None => (auto_ref.clone(), false, true),
        },
    };

    // Stage 2: resolve merge-base(s) pinned to `head_full` alongside uncommitted collection.
    let (merge_bases_res, uncommitted_res) = run_parallel_2(
        || -> Result<(Option<String>, Option<String>)> {
            match (&auto_ref, &used_ref) {
                (Some(auto), Some(used)) if auto.commit_sha == used.commit_sha => {
                    let mb = resolve_merge_base(&git, &repo.top, &head_full, &auto.commit_sha)?;
                    Ok((mb.clone(), mb))
                }
                (Some(auto), Some(used)) => {
                    let (auto_mb, used_mb) = run_parallel_2(
                        || resolve_merge_base(&git, &repo.top, &head_full, &auto.commit_sha),
                        || resolve_merge_base(&git, &repo.top, &head_full, &used.commit_sha),
                    );
                    Ok((auto_mb?, used_mb?))
                }
                (Some(auto), None) => {
                    let mb = resolve_merge_base(&git, &repo.top, &head_full, &auto.commit_sha)?;
                    Ok((mb, None))
                }
                (None, Some(used)) => {
                    let mb = resolve_merge_base(&git, &repo.top, &head_full, &used.commit_sha)?;
                    Ok((None, mb))
                }
                (None, None) => Ok((None, None)),
            }
        },
        || -> Result<Option<Vec<InternalDiffEntry>>> {
            if include_uncommitted {
                let (_, entries) = collect_uncommitted_entries_with_head(
                    &git,
                    &repo,
                    root,
                    Some(Some(head_full.as_str())),
                    None,
                )?;
                Ok(Some(entries))
            } else {
                Ok(None)
            }
        },
    );
    let (auto_merge_base, used_merge_base) = merge_bases_res?;
    let uncommitted_entries = uncommitted_res?;

    let auto_base = auto_ref
        .filter(|_| auto_merge_base.is_some())
        .map(|r| r.name);
    let used_base = if explicit_used {
        used_ref.map(|r| r.name)
    } else {
        auto_base.clone()
    };

    // Stage 3: commit log (pinned to `merge_base..head_full`) alongside branch tree diff.
    type LogWithParents = (Vec<CommitSummary>, usize, HashMap<String, Option<String>>);
    let (commits, total, first_parents, branch_entries) = match used_merge_base {
        Some(ref mb) if mb != &head_full => {
            let range = format!("{mb}..{head_full}");
            let log_limit = format!("--max-count={}", MAX_COMMITS + 1);
            let (log_res, branch_res) = run_parallel_2(
                || -> Result<LogWithParents> {
                    let log_raw = run_git(
                        &git,
                        &repo.top,
                        &[
                            "log",
                            "-z",
                            &log_limit,
                            "--format=%H%x1f%h%x1f%s%x1f%an%x1f%aI%x1f%P",
                            &range,
                        ],
                    )?;
                    let mut parsed = parse_commits_with_first_parents_z(&log_raw)?;
                    let total = if parsed.len() > MAX_COMMITS {
                        parsed.truncate(MAX_COMMITS);
                        let count_raw = run_git(&git, &repo.top, &["rev-list", "--count", &range])?;
                        trimmed_utf8(count_raw)
                            .parse::<usize>()
                            .map_err(|error| Error::msg(format!("parse commit count: {error}")))?
                    } else {
                        parsed.len()
                    };
                    let mut commits = Vec::with_capacity(parsed.len());
                    let mut first_parents = HashMap::with_capacity(parsed.len());
                    for (summary, first_parent) in parsed {
                        first_parents.insert(summary.id.clone(), first_parent);
                        commits.push(summary);
                    }
                    Ok((commits, total, first_parents))
                },
                || -> Result<Option<Vec<InternalDiffEntry>>> {
                    if include_branch {
                        let (_, entries) =
                            diff_tree_entries(&git, &repo, root, mb.clone(), head_full.clone())?;
                        Ok(Some(entries))
                    } else {
                        Ok(None)
                    }
                },
            );
            let (commits, total, first_parents) = log_res?;
            let branch_entries = branch_res?;
            (commits, total, first_parents, branch_entries)
        }
        _ => (Vec::new(), 0, HashMap::new(), include_branch.then(Vec::new)),
    };

    let head_short = commits
        .first()
        .filter(|commit| commit.id == head_full)
        .map(|commit| commit.short_id.clone())
        .or_else(|| {
            probed
                .all_refs
                .iter()
                .find(|r| r.commit_sha == head_full)
                .map(|r| r.commit_short_sha.clone())
        })
        .map(Ok)
        .unwrap_or_else(|| -> Result<String> {
            Ok(try_run_git(
                &git,
                &repo.top,
                &["rev-parse", "--verify", "--quiet", "--short", &head_full],
            )?
            .map(trimmed_utf8)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| short_sha(&head_full)))
        })?;

    // Stage 4: requested commit diffs with bounded worker concurrency.
    let commit_files =
        collect_snapshot_commits(core, &git, &repo, root, commit_ids, &first_parents)?;

    let uncommitted = uncommitted_entries.map(|entries| {
        annotate_changes_files(core, &repo.top, &ChangesTarget::Uncommitted, entries)
    });
    let branch_files = branch_entries
        .map(|entries| annotate_changes_files(core, &repo.top, &ChangesTarget::Branch, entries));

    Ok(ChangesSnapshot {
        commits: ChangesCommits {
            checkout_top: repo.top,
            branch,
            head_commit: Some(head_short),
            base: used_base,
            auto_base,
            base_missing,
            commits,
            total,
            worktrees,
        },
        uncommitted,
        branch: branch_files,
        commit_files,
    })
}

fn resolve_head_fallback(git: &Git, top: &Path) -> Result<(Option<String>, Option<String>)> {
    let (branch_res, head_res) = run_parallel_2(
        || try_run_git(git, top, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
        || {
            try_run_git(
                git,
                top,
                &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            )
        },
    );
    let branch = branch_res?.map(trimmed_utf8).filter(|s| !s.is_empty());
    let head_full = head_res?.map(trimmed_utf8).filter(|s| !s.is_empty());
    Ok((branch, head_full))
}

fn empty_changes_files(checkout_top: &Path) -> ChangesFiles {
    ChangesFiles {
        checkout_top: checkout_top.to_path_buf(),
        files: Vec::new(),
        totals: ChangesTotals::default(),
    }
}

#[cfg(test)]
thread_local! {
    static LAST_SNAPSHOT_COMMIT_STATS: std::cell::Cell<Option<(usize, usize)>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) fn last_snapshot_commit_stats() -> Option<(usize, usize)> {
    LAST_SNAPSHOT_COMMIT_STATS.with(|slot| slot.get())
}

fn collect_snapshot_commits(
    core: &AppCore,
    git: &Git,
    repo: &RepoPaths,
    root: &Path,
    commit_ids: &[String],
    first_parents: &HashMap<String, Option<String>>,
) -> Result<Vec<(String, ChangesFiles)>> {
    let mut unique: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for id in commit_ids {
        if seen.insert(id.as_str()) {
            unique.push(id.clone());
        }
    }
    if unique.is_empty() {
        return Ok(Vec::new());
    }

    let collect_one = |id: &str| -> Result<Option<Vec<InternalDiffEntry>>> {
        if let Some(first_parent) = first_parents.get(id) {
            let parent_sha = first_parent
                .clone()
                .unwrap_or_else(|| EMPTY_TREE_SHA.to_owned());
            let (_, entries) = diff_tree_entries(git, repo, root, parent_sha, id.to_owned())?;
            return Ok(Some(entries));
        }
        match collect_commit_entries(git, repo, root, id) {
            Ok((_, entries)) => Ok(Some(entries)),
            Err(error) if error.is_timeout() => Err(error),
            Err(_) => Ok(None),
        }
    };

    let raw_results: Vec<Result<Option<Vec<InternalDiffEntry>>>> = if unique.len() == 1 {
        #[cfg(test)]
        LAST_SNAPSHOT_COMMIT_STATS.with(|slot| slot.set(Some((1, 1))));
        vec![collect_one(&unique[0])]
    } else {
        type CommitSlot = Mutex<Option<Result<Option<Vec<InternalDiffEntry>>>>>;
        let slots: Vec<CommitSlot> = (0..unique.len()).map(|_| Mutex::new(None)).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = unique.len().min(4);
        #[cfg(test)]
        let active = std::sync::atomic::AtomicUsize::new(0);
        #[cfg(test)]
        let peak = std::sync::atomic::AtomicUsize::new(0);
        #[cfg(test)]
        let recorder = super::git::current_git_recorder();
        let (unique_ref, slots_ref, next_ref, collect_ref) = (&unique, &slots, &next, &collect_one);
        #[cfg(test)]
        let (active_ref, peak_ref) = (&active, &peak);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                #[cfg(test)]
                let recorder = recorder.clone();
                scope.spawn(move || {
                    let work = || loop {
                        let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(id) = unique_ref.get(idx) else {
                            break;
                        };
                        #[cfg(test)]
                        {
                            let now =
                                active_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                            peak_ref.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                        }
                        let res = collect_ref(id);
                        #[cfg(test)]
                        active_ref.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        *slots_ref[idx].lock().unwrap() = Some(res);
                    };
                    #[cfg(test)]
                    super::git::with_git_recorder(recorder, work);
                    #[cfg(not(test))]
                    work();
                });
            }
        });
        #[cfg(test)]
        LAST_SNAPSHOT_COMMIT_STATS.with(|slot| {
            slot.set(Some((
                workers,
                peak.load(std::sync::atomic::Ordering::SeqCst),
            )));
        });
        slots
            .into_iter()
            .map(|slot| slot.into_inner().unwrap().unwrap_or(Ok(None)))
            .collect()
    };

    let mut out = Vec::with_capacity(unique.len());
    for (id, res) in unique.into_iter().zip(raw_results) {
        if let Some(entries) = res? {
            let target = ChangesTarget::Commit(id.clone());
            let files = annotate_changes_files(core, &repo.top, &target, entries);
            out.push((id, files));
        }
    }
    Ok(out)
}

/// Lists local branches and remote-tracking branches grouped by remote, without `HEAD` symrefs.
pub fn changes_branches(core: &AppCore, root: &Path) -> Result<ChangesBranches> {
    let (git, repo) = resolve_checkout(core, root)?;
    changes_branches_for_repo(&git, &repo)
}

pub(crate) fn changes_branches_bounded(
    files: &FilesService,
    root: &Path,
    deadline: Option<std::time::Instant>,
) -> Result<ChangesBranches> {
    let git_lookup = files.git_lookup();
    let root_owned = root.to_path_buf();
    files
        .path_lookup
        .run_with_deadline(root, deadline, move |budget| {
            let op_deadline = std::time::Instant::now() + budget;
            if let Err(error) = fs::check_root(&root_owned) {
                return Err(Error::worktree(
                    runner_core::protocol::WorktreeError::invalid_input(),
                    error.to_string(),
                ));
            }
            let git = git_lookup
                .find()
                .ok_or_else(|| Error::msg("git is not on PATH"))?
                .with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
            let Some(repo) = git.try_rev_parse(&root_owned)? else {
                return Err(Error::worktree(
                    runner_core::protocol::WorktreeError::invalid_input(),
                    format!("{} is not inside a git checkout", root_owned.display()),
                ));
            };
            changes_branches_for_repo(&git, &repo)
        })
}

fn changes_branches_for_repo(git: &Git, repo: &RepoPaths) -> Result<ChangesBranches> {
    let configured_remotes = list_remotes(git, &repo.top)?;
    let mut remotes_by_len = configured_remotes;
    remotes_by_len.sort_by_key(|b| std::cmp::Reverse(b.len()));

    let raw = run_git(
        git,
        &repo.top,
        &[
            "for-each-ref",
            "--format=%(HEAD)%00%(refname)%00%(symref)%00%(upstream)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;

    let mut local = Vec::new();
    let mut by_remote: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut upstream: Option<String> = None;

    for line in raw.split(|&b| b == b'\n').filter(|line| !line.is_empty()) {
        let mut parts = line.split(|&b| b == 0);
        let head = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let refname = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let symref = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let up = String::from_utf8_lossy(parts.next().unwrap_or_default());

        if let Some(short) = refname.strip_prefix("refs/heads/") {
            if !short.is_empty() {
                local.push(short.to_owned());
            }
            if head.trim() == "*" && !up.is_empty() {
                upstream = Some(up.into_owned());
            }
        } else if let Some(short) = refname.strip_prefix("refs/remotes/") {
            if !symref.is_empty() {
                continue;
            }
            let matched = remotes_by_len
                .iter()
                .find_map(|remote| {
                    short
                        .strip_prefix(remote.as_str())
                        .and_then(|rest| rest.strip_prefix('/'))
                        .map(|branch| (remote.as_str(), branch))
                })
                .or_else(|| short.split_once('/'));
            let Some((remote, branch_part)) = matched else {
                continue;
            };
            if branch_part.is_empty() || branch_part == "HEAD" {
                continue;
            }
            by_remote
                .entry(remote.to_owned())
                .or_default()
                .push(short.to_owned());
        }
    }

    let mut remotes = Vec::with_capacity(by_remote.len());
    if let Some(origin_branches) = by_remote.remove("origin") {
        remotes.push(RemoteBranches {
            remote: "origin".to_owned(),
            branches: origin_branches,
        });
    }
    for (remote, branches) in by_remote {
        remotes.push(RemoteBranches { remote, branches });
    }

    Ok(ChangesBranches {
        local,
        remotes,
        upstream,
    })
}

/// Lists changed files under `root` for `target`, annotated with viewed marks and totals.
pub fn changes_files(
    core: &AppCore,
    root: &Path,
    target: &ChangesTarget,
    base: Option<&str>,
) -> Result<ChangesFiles> {
    let (git, repo) = resolve_checkout(core, root)?;
    let (_, entries) = collect_changed_entries(&git, &repo, root, target, base, None)?;
    Ok(annotate_changes_files(core, &repo.top, target, entries))
}

fn annotate_changes_files(
    core: &AppCore,
    checkout_top: &Path,
    target: &ChangesTarget,
    entries: Vec<InternalDiffEntry>,
) -> ChangesFiles {
    let tracks_changes = target_tracks_changes(target);
    let flags = core.files.changes_viewed.flags_for(
        checkout_top,
        entries.iter().map(|entry| {
            (
                entry.checkout_rel_path.as_str(),
                entry.old_blob_id.as_deref(),
                entry.new_blob_id.as_deref(),
            )
        }),
        tracks_changes,
    );

    let mut totals = ChangesTotals::default();
    let mut files = Vec::with_capacity(entries.len());
    for (entry, (viewed, changed_since_viewed)) in entries.into_iter().zip(flags) {
        totals.files += 1;
        if viewed {
            totals.viewed += 1;
        }
        if let DiffCounts::Lines { added, removed } = entry.counts {
            totals.added = totals.added.saturating_add(added);
            totals.removed = totals.removed.saturating_add(removed);
        }

        files.push(ChangedFile {
            path: entry.root_rel_path,
            status: entry.status,
            counts: entry.counts,
            old_blob_id: entry.old_blob_id,
            new_blob_id: entry.new_blob_id,
            viewed,
            changed_since_viewed,
        });
    }

    ChangesFiles {
        checkout_top: checkout_top.to_path_buf(),
        files,
        totals,
    }
}

/// Returns hunks, raw side bytes, or placeholder details for a single changed path inside `root`.
pub fn changes_diff(
    core: &AppCore,
    root: &Path,
    target: &ChangesTarget,
    path: &str,
    base: Option<&str>,
    want_bytes: bool,
) -> Result<ChangesDiff> {
    let (git, repo) = resolve_checkout(core, root)?;
    let (norm_rel, abs_path) = validate_relative_path(root, path)?;
    // Track open Changes diff files in the WSL watch LRU so subsequent edits
    // to an already-modified file still refresh open diff tabs (#988).
    core.files.record_wsl_access(root, &norm_rel);
    let (ctx, entries) = collect_changed_entries(&git, &repo, root, target, base, Some(&norm_rel))?;
    let entry = entries
        .into_iter()
        .find(|entry| entry.root_rel_path == norm_rel)
        .ok_or_else(|| Error::msg(format!("{norm_rel:?} has no changes in target")))?;
    let (has_head, branch, resolved_base) = ctx.metadata();
    let (viewed, changed_since_viewed) = core
        .files
        .changes_viewed
        .flags_for(
            &repo.top,
            [(
                entry.checkout_rel_path.as_str(),
                entry.old_blob_id.as_deref(),
                entry.new_blob_id.as_deref(),
            )],
            target_tracks_changes(target),
        )
        .into_iter()
        .next()
        .unwrap_or((false, false));

    if entry.old_mode == "160000" || entry.new_mode == "160000" {
        return Ok(ChangesDiff {
            path: entry.root_rel_path,
            status: entry.status,
            counts: entry.counts,
            old_blob_id: entry.old_blob_id.clone(),
            new_blob_id: entry.new_blob_id.clone(),
            mode_change: None,
            conflicted: entry.conflicted,
            viewed,
            changed_since_viewed,
            has_head,
            branch,
            resolved_base,
            body: DiffBody::Submodule {
                old_commit: entry.old_blob_id,
                new_commit: entry.new_blob_id,
            },
        });
    }

    let mode_change = mode_change_note(&entry.old_mode, &entry.new_mode);
    let old_size = match entry.old_blob_id.as_deref() {
        Some(oid) => Some(git_blob_size(&git, &repo.top, oid)?),
        None => None,
    };
    let new_size = if entry.new_blob_id.is_none() {
        None
    } else if matches!(target, ChangesTarget::Uncommitted) {
        if let Some(bytes) = entry.symlink_target_bytes.as_deref() {
            Some(bytes.len() as u64)
        } else {
            Some(working_path_size(&abs_path)?)
        }
    } else if let Some(oid) = entry.new_blob_id.as_deref() {
        Some(git_blob_size(&git, &repo.top, oid)?)
    } else {
        None
    };

    if old_size.is_some_and(|s| s > MAX_READ_BYTES) || new_size.is_some_and(|s| s > MAX_READ_BYTES)
    {
        return Ok(ChangesDiff {
            path: entry.root_rel_path,
            status: entry.status,
            counts: entry.counts,
            old_blob_id: entry.old_blob_id,
            new_blob_id: entry.new_blob_id,
            mode_change,
            conflicted: entry.conflicted,
            viewed,
            changed_since_viewed,
            has_head,
            branch,
            resolved_base,
            body: DiffBody::TooLarge { old_size, new_size },
        });
    }

    let old_bytes = match entry.old_blob_id.as_deref() {
        Some(oid) => git_cat_blob(&git, &repo.top, oid)?,
        None => Vec::new(),
    };
    let new_bytes = if entry.new_blob_id.is_none() {
        Vec::new()
    } else if matches!(target, ChangesTarget::Uncommitted) {
        if let Some(bytes) = entry.symlink_target_bytes {
            bytes
        } else {
            read_working_bytes(&abs_path)?
        }
    } else if let Some(oid) = entry.new_blob_id.as_deref() {
        git_cat_blob(&git, &repo.top, oid)?
    } else {
        Vec::new()
    };

    if old_bytes.len() as u64 > MAX_READ_BYTES || new_bytes.len() as u64 > MAX_READ_BYTES {
        return Ok(ChangesDiff {
            path: entry.root_rel_path,
            status: entry.status,
            counts: entry.counts,
            old_blob_id: entry.old_blob_id,
            new_blob_id: entry.new_blob_id,
            mode_change,
            conflicted: entry.conflicted,
            viewed,
            changed_since_viewed,
            has_head,
            branch,
            resolved_base,
            body: DiffBody::TooLarge {
                old_size: old_size
                    .or_else(|| (!old_bytes.is_empty()).then_some(old_bytes.len() as u64)),
                new_size: if new_bytes.len() as u64 > MAX_READ_BYTES {
                    Some(new_bytes.len() as u64)
                } else {
                    new_size
                },
            },
        });
    }

    if let Some(mc) = mode_change.as_ref() {
        if entry.old_blob_id.is_some()
            && entry.old_blob_id == entry.new_blob_id
            && !entry.conflicted
            && matches!(
                entry.counts,
                DiffCounts::Lines {
                    added: 0,
                    removed: 0
                }
            )
            && old_bytes == new_bytes
        {
            return Ok(ChangesDiff {
                path: entry.root_rel_path,
                status: entry.status,
                counts: entry.counts,
                old_blob_id: entry.old_blob_id,
                new_blob_id: entry.new_blob_id,
                mode_change: None,
                conflicted: false,
                viewed,
                changed_since_viewed,
                has_head,
                branch,
                resolved_base,
                body: DiffBody::ModeOnly {
                    old_mode: mc.old.clone(),
                    new_mode: mc.new.clone(),
                },
            });
        }
    }

    if matches!(entry.counts, DiffCounts::Binary)
        || is_binary_bytes(&old_bytes)
        || is_binary_bytes(&new_bytes)
    {
        let include_bytes =
            want_bytes && runner_core::protocol::files::is_image_path(&entry.root_rel_path);
        let old =
            (include_bytes && entry.old_blob_id.is_some()).then_some(TerminalBytes(old_bytes));
        let new =
            (include_bytes && entry.new_blob_id.is_some()).then_some(TerminalBytes(new_bytes));
        return Ok(ChangesDiff {
            path: entry.root_rel_path,
            status: entry.status,
            counts: entry.counts,
            old_blob_id: entry.old_blob_id,
            new_blob_id: entry.new_blob_id,
            mode_change,
            conflicted: entry.conflicted,
            viewed,
            changed_since_viewed,
            has_head,
            branch,
            resolved_base,
            body: DiffBody::Binary {
                old_size,
                new_size,
                old,
                new,
            },
        });
    }

    let hunks = match ctx {
        DiffContext::Uncommitted { .. } if entry.status == FileStatus::Untracked => {
            hunks_for_added_text(&new_bytes)
        }
        DiffContext::Uncommitted { .. }
            if entry.old_blob_id.is_none()
                && entry.status == FileStatus::Added
                && ctx.is_unborn()
                && !entry.in_index =>
        {
            hunks_for_added_text(&new_bytes)
        }
        DiffContext::Uncommitted { .. } if entry.raw_diff_needed => {
            diff_hunks_no_index(&git, &old_bytes, &new_bytes)?
        }
        DiffContext::Uncommitted { base_tree, .. } => {
            let mut args = vec![
                "diff",
                "-U3",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-relative",
                "--ignore-submodules=dirty",
            ];
            if let Some(old_path) = entry.checkout_old_path.as_deref() {
                args.extend(["-M", "--diff-filter=R", base_tree.as_str(), "--", old_path]);
            } else {
                args.push("--no-renames");
                match entry.status {
                    FileStatus::Added if !entry.conflicted => args.push("--diff-filter=A"),
                    FileStatus::Deleted if !entry.conflicted => args.push("--diff-filter=D"),
                    _ => {}
                }
                args.extend([base_tree.as_str(), "--"]);
            }
            args.push(&entry.checkout_rel_path);
            let raw = run_git(&git, &repo.top, &args)?;
            parse_hunks(&raw)?
        }
        DiffContext::Branch {
            parent_sha,
            commit_sha,
            ..
        }
        | DiffContext::Commit {
            parent_sha,
            commit_sha,
        } => {
            let mut args = vec![
                "diff",
                "-U3",
                "-M",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-relative",
                "--ignore-submodules=dirty",
                parent_sha.as_str(),
                commit_sha.as_str(),
                "--",
            ];
            if let Some(old_path) = entry.checkout_old_path.as_deref() {
                args.push(old_path);
            }
            args.push(&entry.checkout_rel_path);
            let raw = run_git(&git, &repo.top, &args)?;
            parse_hunks(&raw)?
        }
    };

    Ok(ChangesDiff {
        path: entry.root_rel_path,
        status: entry.status,
        counts: entry.counts,
        old_blob_id: entry.old_blob_id,
        new_blob_id: entry.new_blob_id,
        mode_change,
        conflicted: entry.conflicted,
        viewed,
        changed_since_viewed,
        has_head,
        branch,
        resolved_base,
        body: DiffBody::Text {
            old: TerminalBytes(old_bytes),
            new: TerminalBytes(new_bytes),
            hunks,
        },
    })
}

/// Sets or clears a viewed mark for a path and broadcasts [`CHANGES_VIEWED_EVENT`].
pub fn changes_set_viewed(
    core: &AppCore,
    root: &Path,
    target: &ChangesTarget,
    path: &str,
    old_blob_id: Option<&str>,
    new_blob_id: Option<&str>,
    viewed: bool,
) -> Result<()> {
    let (_git, repo) = resolve_checkout(core, root)?;
    let (norm_rel, _) = validate_relative_path(root, path)?;
    let checkout_rel_path = checkout_relative(&repo.prefix, &norm_rel);
    let tracks_changes = target_tracks_changes(target);

    if viewed {
        core.files.changes_viewed.set(
            &repo.top,
            &checkout_rel_path,
            old_blob_id,
            new_blob_id,
            tracks_changes,
        );
    } else {
        core.files
            .changes_viewed
            .clear(&repo.top, &checkout_rel_path, old_blob_id, new_blob_id);
    }

    core.events.emit(
        CHANGES_VIEWED_EVENT,
        &ChangesViewed {
            checkout_top: repo.top,
            path: checkout_rel_path,
            old_blob_id: old_blob_id.map(str::to_owned),
            new_blob_id: new_blob_id.map(str::to_owned),
            viewed,
        },
    );
    Ok(())
}

fn resolve_checkout(core: &AppCore, root: &Path) -> Result<(Git, RepoPaths)> {
    if let Some(distro) = core.files.stopped_wsl_distro(root) {
        return Err(Error::wsl(format!(
            "WSL2 distribution `{distro}` is stopped. Click Wake WSL2 to inspect changes."
        )));
    }
    fs::check_root(root)?;
    let git = core
        .files
        .git_for(root)
        .ok_or_else(|| Error::msg("git is not on PATH"))?;
    let repo = git
        .try_rev_parse(root)?
        .ok_or_else(|| Error::msg(format!("{} is not inside a git checkout", root.display())))?;
    Ok((git, repo))
}

fn checkout_relative(prefix: &str, root_rel: &str) -> String {
    if prefix.is_empty() {
        root_rel.to_owned()
    } else {
        format!("{prefix}{root_rel}")
    }
}

/// Validates a file path relative to `root` without following a leaf symlink so
/// tracked symlinks pointing outside the root remain inspectable.
pub(crate) fn validate_relative_path(root: &Path, relative: &str) -> Result<(String, PathBuf)> {
    fs::check_root(root)?;
    let refused = || Error::msg(format!("{relative:?} is outside the root"));
    if relative.is_empty() || relative.contains('\0') {
        return Err(refused());
    }
    #[cfg(windows)]
    let normalized = relative.replace('\\', "/");
    #[cfg(not(windows))]
    let normalized = relative.to_owned();
    if normalized.starts_with('/') {
        return Err(refused());
    }

    let mut path = root.to_path_buf();
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        let mut components = Path::new(part).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(name)), None) => {
                parts.push(part);
                path.push(name);
            }
            _ => return Err(refused()),
        }
    }
    if parts.is_empty() {
        return Err(refused());
    }

    let canonical_root = root
        .canonicalize()
        .map_err(|error| Error::msg(format!("{}: {error}", root.display())))?;
    let mut existing = path.parent().ok_or_else(refused)?;
    let canonical_parent = loop {
        match existing.canonicalize() {
            Ok(canonical) => break canonical,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                match existing.parent() {
                    Some(parent) if parent.starts_with(root) => existing = parent,
                    _ => return Err(refused()),
                }
            }
            Err(error) => {
                return Err(Error::msg(format!("{}: {error}", existing.display())));
            }
        }
    };
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(refused());
    }
    Ok((parts.join("/"), path))
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
