use super::*;

pub(super) fn git_cmd(git: &Git, dir: &Path) -> Command {
    let mut cmd = git.command(dir);
    cmd.args([
        "--no-optional-locks",
        "--no-pager",
        "--literal-pathspecs",
        "-c",
        "core.quotePath=false",
        "-c",
        "diff.relative=false",
    ]);
    cmd
}

pub(super) fn run_git(git: &Git, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let sub = args.first().copied().unwrap_or_default();
    let mut cmd = git_cmd(git, dir);
    cmd.args(args);
    let output = git.run_command(dir, sub, cmd)?;
    if !output.status.success() {
        return Err(Error::msg(format!(
            "git {sub}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

pub(super) fn try_run_git(git: &Git, dir: &Path, args: &[&str]) -> Result<Option<Vec<u8>>> {
    let sub = args.first().copied().unwrap_or_default();
    let mut cmd = git_cmd(git, dir);
    cmd.args(args);
    let output = git.run_command(dir, sub, cmd)?;
    if output.status.success() {
        Ok(Some(output.stdout))
    } else {
        Ok(None)
    }
}

pub(super) fn run_git_diff_allow_changes(git: &Git, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let sub = args.first().copied().unwrap_or_default();
    let mut cmd = git_cmd(git, dir);
    cmd.args(args);
    let output = git.run_command(dir, sub, cmd)?;
    if matches!(output.status.code(), Some(0 | 1)) {
        Ok(output.stdout)
    } else {
        Err(Error::msg(format!(
            "git {sub}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

pub(super) fn write_blob_to_temp(
    git: &Git,
    top: &Path,
    oid: &str,
    tmp: &mut tempfile::NamedTempFile,
) -> Result<()> {
    let out_file = tmp
        .as_file()
        .try_clone()
        .map_err(|error| Error::msg(format!("clone temp file: {error}")))?;
    let mut cmd = git_cmd(git, top);
    cmd.args(["cat-file", "blob", oid])
        .stdout(Stdio::from(out_file));
    let output = git.run_command(top, "cat-file", cmd)?;
    if !output.status.success() {
        return Err(Error::msg(format!(
            "git cat-file blob {oid}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

pub(super) fn trimmed_utf8(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

pub(super) fn short_sha(full: &str) -> String {
    full.chars().take(7).collect()
}

/// Runs two read-only tasks in parallel using `std::thread::scope` while
/// propagating `#[cfg(test)]` `GIT_COMMAND_RECORDER` to the worker thread.
pub(super) fn run_parallel_2<A, B, F1, F2>(f1: F1, f2: F2) -> (A, B)
where
    A: Send,
    B: Send,
    F1: FnOnce() -> A + Send,
    F2: FnOnce() -> B + Send,
{
    #[cfg(test)]
    let recorder = crate::files::git::current_git_recorder();
    std::thread::scope(|scope| {
        let t2 = scope.spawn(move || {
            #[cfg(test)]
            {
                crate::files::git::with_git_recorder(recorder, f2)
            }
            #[cfg(not(test))]
            {
                f2()
            }
        });
        let a = f1();
        let b = t2.join().expect("parallel git task panicked");
        (a, b)
    })
}

/// Runs three read-only tasks in parallel using `std::thread::scope` while
/// propagating `#[cfg(test)]` `GIT_COMMAND_RECORDER` to worker threads.
pub(super) fn run_parallel_3<A, B, C, F1, F2, F3>(f1: F1, f2: F2, f3: F3) -> (A, B, C)
where
    A: Send,
    B: Send,
    C: Send,
    F1: FnOnce() -> A + Send,
    F2: FnOnce() -> B + Send,
    F3: FnOnce() -> C + Send,
{
    #[cfg(test)]
    let recorder = crate::files::git::current_git_recorder();
    std::thread::scope(|scope| {
        #[cfg(test)]
        let rec2 = recorder.clone();
        let t2 = scope.spawn(move || {
            #[cfg(test)]
            {
                crate::files::git::with_git_recorder(rec2, f2)
            }
            #[cfg(not(test))]
            {
                f2()
            }
        });
        let t3 = scope.spawn(move || {
            #[cfg(test)]
            {
                crate::files::git::with_git_recorder(recorder, f3)
            }
            #[cfg(not(test))]
            {
                f3()
            }
        });
        let a = f1();
        let b = t2.join().expect("parallel git task 2 panicked");
        let c = t3.join().expect("parallel git task 3 panicked");
        (a, b, c)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedRef {
    pub(super) name: String,
    #[allow(dead_code)]
    pub(super) full_ref: String,
    pub(super) commit_sha: String,
    pub(super) commit_short_sha: String,
    #[allow(dead_code)]
    pub(super) symref: String,
}

#[derive(Debug, Clone)]
pub(super) struct ProbedBaseRefs {
    pub(super) auto: Option<ResolvedRef>,
    pub(super) requested: Option<ResolvedRef>,
    /// All valid commit/peeled-tag refs returned by `git for-each-ref`, used to
    /// abbreviate `head_full` without an extra `git rev-parse --short` spawn.
    pub(super) all_refs: Vec<ResolvedRef>,
}

const AUTO_BASE_PATTERNS: [&str; 5] = [
    "refs/remotes/origin/HEAD",
    "refs/remotes/origin/main",
    "refs/remotes/origin/master",
    "refs/heads/main",
    "refs/heads/master",
];

enum RequestedProbe {
    None,
    Invalid,
    GlobFallback(String),
    Single {
        short_name: String,
        full_ref: String,
    },
    AmbiguousSlash {
        short_name: String,
        local_ref: String,
        remote_ref: String,
    },
}

fn classify_requested_base(requested: Option<&str>) -> RequestedProbe {
    let Some(requested) = requested else {
        return RequestedProbe::None;
    };
    if requested.is_empty()
        || requested.starts_with('-')
        || requested == "HEAD"
        || requested.ends_with("/HEAD")
        || requested.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return RequestedProbe::Invalid;
    }
    if requested.contains(['*', '?', '[', ']', '\\']) {
        return RequestedProbe::GlobFallback(requested.to_owned());
    }
    if let Some(short) = requested.strip_prefix("refs/heads/") {
        if short.is_empty() {
            RequestedProbe::Invalid
        } else {
            RequestedProbe::Single {
                short_name: short.to_owned(),
                full_ref: requested.to_owned(),
            }
        }
    } else if let Some(short) = requested.strip_prefix("refs/remotes/") {
        if short.contains('/') && !short.ends_with("/HEAD") {
            RequestedProbe::Single {
                short_name: short.to_owned(),
                full_ref: requested.to_owned(),
            }
        } else {
            RequestedProbe::Invalid
        }
    } else if requested.starts_with("refs/") {
        RequestedProbe::Invalid
    } else if requested.contains('/') && !requested.ends_with("/HEAD") {
        RequestedProbe::AmbiguousSlash {
            short_name: requested.to_owned(),
            local_ref: format!("refs/heads/{requested}"),
            remote_ref: format!("refs/remotes/{requested}"),
        }
    } else if !requested.contains('/') {
        RequestedProbe::Single {
            short_name: requested.to_owned(),
            full_ref: format!("refs/heads/{requested}"),
        }
    } else {
        RequestedProbe::Invalid
    }
}

/// Resolves auto-base candidates and (when non-glob) an optional explicit base
/// ref in a single `git for-each-ref` call, lazily calling `git remote` only
/// when auto-base must check whether `origin` exists or when an unqualified
/// slashed requested ref collides across `refs/heads/` and `refs/remotes/`.
pub(super) fn probe_base_refs(
    git: &Git,
    top: &Path,
    requested: Option<&str>,
) -> Result<ProbedBaseRefs> {
    let probe = classify_requested_base(requested);
    let mut patterns: Vec<String> = AUTO_BASE_PATTERNS.iter().map(|&s| s.to_owned()).collect();
    let mut push_unique = |pattern: &str| {
        if !patterns.iter().any(|existing| existing == pattern) {
            patterns.push(pattern.to_owned());
        }
    };
    match &probe {
        RequestedProbe::Single { full_ref, .. } => push_unique(full_ref),
        RequestedProbe::AmbiguousSlash {
            local_ref,
            remote_ref,
            ..
        } => {
            push_unique(local_ref);
            push_unique(remote_ref);
        }
        RequestedProbe::None | RequestedProbe::Invalid | RequestedProbe::GlobFallback(_) => {}
    }

    let mut args: Vec<&str> = Vec::with_capacity(2 + patterns.len());
    args.push("for-each-ref");
    args.push(
        "--format=%(refname)%00%(objecttype)%00%(*objecttype)%00%(objectname)%00%(*objectname)%00%(objectname:short)%00%(*objectname:short)%00%(symref)",
    );
    for pattern in &patterns {
        args.push(pattern.as_str());
    }

    let stdout = run_git(git, top, &args)?;
    let mut by_refname: HashMap<String, ResolvedRef> = HashMap::new();
    let mut all_refs: Vec<ResolvedRef> = Vec::new();
    for line in stdout
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let parts: Vec<&[u8]> = line.split(|&b| b == 0).collect();
        let [refname, objecttype, peeled_objecttype, objectname, peeled_objectname, short_name, peeled_short_name, symref] =
            parts.as_slice()
        else {
            continue;
        };
        let refname = String::from_utf8_lossy(refname).into_owned();
        let objecttype = String::from_utf8_lossy(objecttype);
        let peeled_objecttype = String::from_utf8_lossy(peeled_objecttype);
        let (commit_sha, commit_short_sha) = if objecttype == "commit" {
            let oid = String::from_utf8_lossy(objectname).trim().to_owned();
            if oid.is_empty() {
                continue;
            }
            let short = String::from_utf8_lossy(short_name).trim().to_owned();
            let short = if short.is_empty() {
                short_sha(&oid)
            } else {
                short
            };
            (oid, short)
        } else if objecttype == "tag" && peeled_objecttype == "commit" {
            let oid = String::from_utf8_lossy(peeled_objectname).trim().to_owned();
            if oid.is_empty() {
                continue;
            }
            let short = String::from_utf8_lossy(peeled_short_name).trim().to_owned();
            let short = if short.is_empty() {
                short_sha(&oid)
            } else {
                short
            };
            (oid, short)
        } else {
            continue;
        };
        let symref = String::from_utf8_lossy(symref).trim().to_owned();
        let resolved = ResolvedRef {
            name: refname.clone(),
            full_ref: refname.clone(),
            commit_sha,
            commit_short_sha,
            symref,
        };
        all_refs.push(resolved.clone());
        by_refname.insert(refname, resolved);
    }

    let auto = if let Some(origin_head) = by_refname.get("refs/remotes/origin/HEAD") {
        let name = if origin_head.symref.is_empty() {
            "origin/HEAD".to_owned()
        } else {
            origin_head
                .symref
                .strip_prefix("refs/remotes/")
                .unwrap_or(&origin_head.symref)
                .to_owned()
        };
        Some(ResolvedRef {
            name,
            ..origin_head.clone()
        })
    } else if let Some(origin_main) = by_refname.get("refs/remotes/origin/main") {
        Some(ResolvedRef {
            name: "origin/main".to_owned(),
            ..origin_main.clone()
        })
    } else if let Some(origin_master) = by_refname.get("refs/remotes/origin/master") {
        Some(ResolvedRef {
            name: "origin/master".to_owned(),
            ..origin_master.clone()
        })
    } else if by_refname.contains_key("refs/heads/main")
        || by_refname.contains_key("refs/heads/master")
    {
        if !has_origin_remote(git, top)? {
            if let Some(main) = by_refname.get("refs/heads/main") {
                Some(ResolvedRef {
                    name: "main".to_owned(),
                    ..main.clone()
                })
            } else {
                by_refname
                    .get("refs/heads/master")
                    .map(|master| ResolvedRef {
                        name: "master".to_owned(),
                        ..master.clone()
                    })
            }
        } else {
            None
        }
    } else {
        None
    };

    let requested = match probe {
        RequestedProbe::None | RequestedProbe::Invalid => None,
        RequestedProbe::Single {
            short_name,
            full_ref,
        } => by_refname
            .get(&full_ref)
            .filter(|r| r.symref.is_empty())
            .map(|r| ResolvedRef {
                name: short_name,
                ..r.clone()
            }),
        RequestedProbe::AmbiguousSlash {
            short_name,
            local_ref,
            remote_ref,
        } => {
            let local = by_refname.get(&local_ref).filter(|r| r.symref.is_empty());
            let remote = by_refname.get(&remote_ref).filter(|r| r.symref.is_empty());
            match (local, remote) {
                (Some(local), None) => Some(ResolvedRef {
                    name: short_name,
                    ..local.clone()
                }),
                (None, Some(remote)) => Some(ResolvedRef {
                    name: short_name,
                    ..remote.clone()
                }),
                (None, None) => None,
                (Some(local), Some(remote)) => {
                    let remotes = list_remotes(git, top)?;
                    let starts_with_remote = remotes.iter().any(|remote_name| {
                        short_name
                            .strip_prefix(remote_name.as_str())
                            .is_some_and(|rest| rest.starts_with('/'))
                    });
                    let chosen = if starts_with_remote { remote } else { local };
                    Some(ResolvedRef {
                        name: short_name,
                        ..chosen.clone()
                    })
                }
            }
        }
        RequestedProbe::GlobFallback(req) => verify_branch_ref_exact(git, top, &req)?,
    };

    Ok(ProbedBaseRefs {
        auto,
        requested,
        all_refs,
    })
}

/// Computes the merge base between two pinned commit SHAs, short-circuiting
/// with zero `git` spawns when both point to the same commit.
pub(super) fn resolve_merge_base(
    git: &Git,
    top: &Path,
    head_full: &str,
    target_sha: &str,
) -> Result<Option<String>> {
    if head_full == target_sha {
        return Ok(Some(head_full.to_owned()));
    }
    Ok(
        try_run_git(git, top, &["merge-base", head_full, target_sha])?
            .map(trimmed_utf8)
            .filter(|s| !s.is_empty()),
    )
}

pub(super) fn resolve_auto_base(git: &Git, top: &Path) -> Result<Option<(String, String)>> {
    let probed = probe_base_refs(git, top, None)?;
    let Some(chosen) = probed.auto else {
        return Ok(None);
    };
    let Some(merge_base) = try_run_git(git, top, &["merge-base", "HEAD", &chosen.commit_sha])?
    else {
        return Ok(None);
    };
    let merge_base = trimmed_utf8(merge_base);
    if merge_base.is_empty() {
        return Ok(None);
    }
    Ok(Some((chosen.name, merge_base)))
}

pub(crate) fn worktree_auto_base_with_deadline(
    files: &super::FilesService,
    top: &Path,
    deadline: Option<std::time::Instant>,
) -> Result<Option<String>> {
    if files.stopped_wsl_distro(top).is_some() {
        return Ok(None);
    }
    let git_lookup = files.git_lookup();
    let top_owned = top.to_path_buf();
    files
        .path_lookup
        .run_with_deadline(top, deadline, move |budget| {
            let op_deadline = std::time::Instant::now() + budget;
            let Some(git) = git_lookup.find_for(&top_owned) else {
                return Ok(None);
            };
            let git =
                git.with_timeout(op_deadline.saturating_duration_since(std::time::Instant::now()));
            Ok(resolve_auto_base(&git, &top_owned)?.map(|(name, _)| name))
        })
}

#[cfg(test)]
pub(crate) fn worktree_auto_base(files: &super::FilesService, top: &Path) -> Option<String> {
    worktree_auto_base_with_deadline(files, top, None)
        .ok()
        .flatten()
}

/// Exact fallback verifier used when `requested` contains `for-each-ref` glob
/// metacharacters (`*`, `?`, `[`, `]`, `\`). Refuses tags, commit ids, revision
/// suffixes, symbolic branch aliases, and `HEAD` symrefs.
fn verify_branch_ref_exact(git: &Git, top: &Path, requested: &str) -> Result<Option<ResolvedRef>> {
    if requested.is_empty()
        || requested.starts_with('-')
        || requested == "HEAD"
        || requested.ends_with("/HEAD")
        || requested.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return Ok(None);
    }

    let mut candidates: Vec<(String, String)> = Vec::new();
    if let Some(short) = requested.strip_prefix("refs/heads/") {
        if !short.is_empty() {
            candidates.push((short.to_owned(), requested.to_owned()));
        }
    } else if let Some(short) = requested.strip_prefix("refs/remotes/") {
        if short.contains('/') && !short.ends_with("/HEAD") {
            candidates.push((short.to_owned(), requested.to_owned()));
        }
    } else if requested.starts_with("refs/") {
        return Ok(None);
    } else if requested.contains('/') && !requested.ends_with("/HEAD") {
        let remotes = list_remotes(git, top)?;
        let starts_with_remote = remotes.iter().any(|remote| {
            requested
                .strip_prefix(remote.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        });
        let local_candidate = (requested.to_owned(), format!("refs/heads/{requested}"));
        let remote_candidate = (requested.to_owned(), format!("refs/remotes/{requested}"));
        if starts_with_remote {
            candidates.push(remote_candidate);
            candidates.push(local_candidate);
        } else {
            candidates.push(local_candidate);
            candidates.push(remote_candidate);
        }
    } else if !requested.contains('/') {
        candidates.push((requested.to_owned(), format!("refs/heads/{requested}")));
    }

    for (short_name, full_ref) in candidates {
        let Some(sym) = try_run_git(
            git,
            top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--symbolic-full-name",
                &full_ref,
            ],
        )?
        else {
            continue;
        };
        if trimmed_utf8(sym) != full_ref {
            continue;
        }
        let commit_query = format!("{full_ref}^{{commit}}");
        let Some(sha) = try_run_git(
            git,
            top,
            &["rev-parse", "--verify", "--quiet", &commit_query],
        )?
        else {
            continue;
        };
        let commit_sha = trimmed_utf8(sha);
        if !commit_sha.is_empty() {
            let commit_short_sha = short_sha(&commit_sha);
            return Ok(Some(ResolvedRef {
                name: short_name,
                full_ref,
                commit_sha,
                commit_short_sha,
                symref: String::new(),
            }));
        }
    }
    Ok(None)
}

pub(super) fn list_remotes(git: &Git, top: &Path) -> Result<Vec<String>> {
    let remotes = run_git(git, top, &["remote"])?;
    let text = String::from_utf8_lossy(&remotes);
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

fn has_origin_remote(git: &Git, top: &Path) -> Result<bool> {
    Ok(list_remotes(git, top)?
        .iter()
        .any(|remote| remote == "origin"))
}

pub(super) fn git_blob_size(git: &Git, top: &Path, oid: &str) -> Result<u64> {
    let raw = run_git(git, top, &["cat-file", "-s", oid])?;
    trimmed_utf8(raw)
        .parse::<u64>()
        .map_err(|error| Error::msg(format!("parse blob size for {oid}: {error}")))
}

pub(super) fn git_cat_blob(git: &Git, top: &Path, oid: &str) -> Result<Vec<u8>> {
    run_git(git, top, &["cat-file", "blob", oid])
}
