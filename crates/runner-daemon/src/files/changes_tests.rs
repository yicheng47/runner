use super::*;
use crate::files::fixture::{git, repo};
use crate::test_support::test_core;
use runner_core::protocol::changes::{
    ChangedFile, ChangesDiff, ChangesTarget, ChangesViewed, DiffBody, DiffCounts, DiffOp,
    CHANGES_VIEWED_EVENT,
};
use runner_core::protocol::files::FileStatus;
use std::path::Path;

fn commit_all(dir: &Path, message: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn changes_commits(core: &AppCore, root: &Path) -> Result<ChangesCommits> {
    super::changes_commits(core, root, None)
}

fn changes_files(core: &AppCore, root: &Path, target: &ChangesTarget) -> Result<ChangesFiles> {
    super::changes_files(core, root, target, None)
}

fn changes_diff(
    core: &AppCore,
    root: &Path,
    target: &ChangesTarget,
    path: &str,
) -> Result<ChangesDiff> {
    super::changes_diff(core, root, target, path, None, false)
}

fn hash_object(dir: &Path, path: &Path) -> String {
    git(dir, &["hash-object", path.to_str().unwrap()])
        .trim()
        .to_owned()
}

#[test]
fn parses_numstat_z_with_renames_copies_binary_and_newlines() {
    let raw = b"12\t3\tsrc/main.rs\x00-\t-\tassets/logo.bin\x004\t2\t\x00old dir/a b.txt\x00new dir/c d.txt\x001\t0\t\x00tmpl.txt\x00copied\nwith space.txt\x00";
    let parsed = parse_numstat_z(raw).unwrap();
    assert_eq!(
        parsed,
        vec![
            NumstatEntry {
                path: "src/main.rs".into(),
                old_path: None,
                counts: DiffCounts::Lines {
                    added: 12,
                    removed: 3
                },
            },
            NumstatEntry {
                path: "assets/logo.bin".into(),
                old_path: None,
                counts: DiffCounts::Binary,
            },
            NumstatEntry {
                path: "new dir/c d.txt".into(),
                old_path: Some("old dir/a b.txt".into()),
                counts: DiffCounts::Lines {
                    added: 4,
                    removed: 2
                },
            },
            NumstatEntry {
                path: "copied\nwith space.txt".into(),
                old_path: Some("tmpl.txt".into()),
                counts: DiffCounts::Lines {
                    added: 1,
                    removed: 0
                },
            },
        ]
    );
}

#[test]
fn parses_raw_and_numstat_z_including_copies_and_mode_changes() {
    let raw = b":100644 100644 1111111111111111111111111111111111111111 2222222222222222222222222222222222222222 C090\x00src/a.rs\x00src/a copy.rs\x00:100644 100755 3333333333333333333333333333333333333333 3333333333333333333333333333333333333333 M\x00script.sh\x001\t0\t\x00src/a.rs\x00src/a copy.rs\x000\t0\tscript.sh\x00";
    let entries = parse_raw_and_numstat_z(raw).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].status, "C090");
    assert_eq!(entries[0].old_path.as_deref(), Some("src/a.rs"));
    assert_eq!(entries[0].path, "src/a copy.rs");
    assert_eq!(
        entries[0].counts,
        DiffCounts::Lines {
            added: 1,
            removed: 0
        }
    );
    assert_eq!(entries[1].old_mode, "100644");
    assert_eq!(entries[1].new_mode, "100755");
    assert_eq!(
        entries[1].counts,
        DiffCounts::Lines {
            added: 0,
            removed: 0
        }
    );
}

#[test]
fn parses_hunks_with_no_newline_at_end_of_file() {
    let diff = b"\
diff --git a/f.txt b/f.txt
index 1234567..89abcde 100644
--- a/f.txt
+++ b/f.txt
@@ -1,2 +1,3 @@ fn top()
 first
-last
\\ No newline at end of file
+last
+added
\\ No newline at end of file
@@ -10 +11,2 @@
-old
\\ No newline at end of file
+new1
+new2
";
    let hunks = parse_hunks(diff).unwrap();
    assert_eq!(hunks.len(), 2);
    assert_eq!(hunks[0].header, "@@ -1,2 +1,3 @@ fn top()");
    assert_eq!(
        (
            hunks[0].old_start,
            hunks[0].old_lines,
            hunks[0].new_start,
            hunks[0].new_lines
        ),
        (1, 2, 1, 3)
    );
    assert_eq!(
        hunks[0].ops,
        vec![
            DiffOp::Context { count: 1 },
            DiffOp::Removed { count: 1 },
            DiffOp::Added { count: 2 },
        ]
    );
    assert_eq!(hunks[1].header, "@@ -10 +11,2 @@");
    assert_eq!(
        (
            hunks[1].old_start,
            hunks[1].old_lines,
            hunks[1].new_start,
            hunks[1].new_lines
        ),
        (10, 1, 11, 2)
    );
    assert_eq!(
        hunks[1].ops,
        vec![DiffOp::Removed { count: 1 }, DiffOp::Added { count: 2 }]
    );
}

#[test]
fn parses_hunks_omitted_counts_and_trailing_no_newline() {
    let diff = b"\
@@ -1 +1,2 @@
-old
\\ No newline at end of file
+new1
+new2
@@ -9,2 +10 @@ fn end()
-b
-c
+d
";
    let hunks = parse_hunks(diff).unwrap();
    assert_eq!(hunks.len(), 2);
    assert_eq!(
        hunks[0].ops,
        vec![DiffOp::Removed { count: 1 }, DiffOp::Added { count: 2 }]
    );
    assert_eq!(
        hunks[1].ops,
        vec![DiffOp::Removed { count: 2 }, DiffOp::Added { count: 1 }]
    );
}

#[test]
fn parses_commits_z_with_root_normal_and_merge_parent_counts() {
    let payload = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\x1faaaaaaa\x1fmerge base\x1fAlice\x1f2026-11-13T10:00:00+08:00\x1f1111 2222\x00\
                    bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\x1fbbbbbbb\x1fsingle\x1fBob\x1f2026-11-12T09:00:00Z\x1f0000\x00\
                    cccccccccccccccccccccccccccccccccccccccc\x1fccccccc\x1froot commit\x1fCarol\x1f2026-11-11T08:00:00Z\x1f";
    let commits = parse_commits_z(payload).unwrap();
    assert_eq!(commits.len(), 3);
    assert_eq!(commits[0].parent_count, 2);
    assert_eq!(commits[0].short_id, "aaaaaaa");
    assert_eq!(commits[1].parent_count, 1);
    assert_eq!(commits[1].author, "Bob");
    assert_eq!(commits[2].parent_count, 0);
    assert_eq!(commits[2].subject, "root commit");
}

#[test]
fn sha1_matches_git_hash_object() {
    let fixture = repo();
    let p = fixture.path().join("hello.txt");
    std::fs::write(&p, "hello\r\nworld\n").unwrap();
    assert_eq!(
        git_blob_hash(b"hello\r\nworld\n"),
        hash_object(fixture.path(), &p)
    );
    assert_eq!(
        git_blob_hash(b""),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
}

#[test]
fn base_resolution_covers_origin_head_fallbacks_merged_detached_unborn_and_limit() {
    let core = test_core();

    // 1. Repository with no commits yet (unborn HEAD).
    let unborn_dir = tempfile::tempdir().unwrap();
    let unborn = unborn_dir.path();
    git(unborn, &["init", "-q", "-b", "main"]);
    git(unborn, &["config", "core.autocrlf", "false"]);
    std::fs::write(unborn.join("first.txt"), "one\ntwo\n").unwrap();
    let commits = changes_commits(&core, unborn).unwrap();
    assert_eq!(commits.branch.as_deref(), Some("main"));
    assert_eq!(commits.head_commit, None);
    assert_eq!(commits.base, None);
    assert!(commits.commits.is_empty());
    assert_eq!(commits.total, 0);
    let unborn_files = changes_files(&core, unborn, &ChangesTarget::Uncommitted).unwrap();
    assert_eq!(unborn_files.files.len(), 1);
    assert_eq!(unborn_files.files[0].status, FileStatus::Added);
    assert_eq!(
        unborn_files.files[0].counts,
        DiffCounts::Lines {
            added: 2,
            removed: 0
        }
    );

    // 2. Priority order: local main/master when no origin -> level with base lists 0, ahead lists 2.
    let fixture = repo();
    let path = fixture.path();
    let level = changes_commits(&core, path).unwrap();
    assert_eq!(level.branch.as_deref(), Some("main"));
    assert!(level.head_commit.is_some());
    assert_eq!(level.base.as_deref(), Some("main"));
    assert!(level.commits.is_empty());
    assert_eq!(level.total, 0);

    git(path, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(path.join("a.txt"), "c1\n").unwrap();
    commit_all(path, "first feat");
    std::fs::write(path.join("a.txt"), "c2\n").unwrap();
    commit_all(path, "second feat");
    let local_base = changes_commits(&core, path).unwrap();
    assert_eq!(local_base.base.as_deref(), Some("main"));
    assert_eq!(local_base.commits.len(), 2);
    assert_eq!(local_base.commits[0].subject, "second feat");
    assert_eq!(local_base.commits[1].subject, "first feat");

    // 3. With origin remote whose refs are absent (`origin/trunk` only), do NOT fall back to local main.
    git(
        path,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/repo.git",
        ],
    );
    let trunk_sha = git(path, &["rev-parse", "main"]).trim().to_owned();
    git(
        path,
        &["update-ref", "refs/remotes/origin/trunk", &trunk_sha],
    );
    let no_match = changes_commits(&core, path).unwrap();
    assert_eq!(no_match.base, None);
    assert!(no_match.commits.is_empty());

    // 4. origin/master -> origin/main -> origin/HEAD priority order + merge of base into branch.
    git(
        path,
        &["update-ref", "refs/remotes/origin/master", &trunk_sha],
    );
    assert_eq!(
        changes_commits(&core, path).unwrap().base.as_deref(),
        Some("origin/master")
    );

    // Advance main, point origin/main to advanced main, merge origin/main into feat.
    git(path, &["checkout", "-q", "main"]);
    std::fs::write(path.join("old.txt"), "base moved\n").unwrap();
    let main2 = commit_all(path, "upstream main commit");
    git(path, &["update-ref", "refs/remotes/origin/main", &main2]);
    git(path, &["checkout", "-q", "feat"]);
    git(path, &["merge", "-q", "--no-edit", "origin/main"]);

    let after_merge = changes_commits(&core, path).unwrap();
    assert_eq!(after_merge.base.as_deref(), Some("origin/main"));
    assert_eq!(after_merge.commits.len(), 3);
    assert_eq!(after_merge.commits[0].parent_count, 2);
    assert!(
        after_merge
            .commits
            .iter()
            .all(|c| c.subject != "upstream main commit"),
        "base's own commits stay excluded"
    );

    // origin/HEAD symbolic ref takes top precedence.
    git(
        path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    let sym = changes_commits(&core, path).unwrap();
    assert_eq!(sym.base.as_deref(), Some("origin/trunk"));

    // 5. Detached HEAD keeps commits reachable since base.
    git(path, &["checkout", "-q", "--detach", "HEAD"]);
    let detached = changes_commits(&core, path).unwrap();
    assert_eq!(detached.branch, None);
    assert!(detached.head_commit.is_some());
    assert!(!detached.commits.is_empty());

    // 6. No base at all on an isolated topic branch; falling back to local master when added.
    let no_base_dir = tempfile::tempdir().unwrap();
    let nb = no_base_dir.path();
    git(nb, &["init", "-q", "-b", "topic"]);
    git(nb, &["config", "core.autocrlf", "false"]);
    std::fs::write(nb.join("f.txt"), "1\n").unwrap();
    commit_all(nb, "only commit");
    let res = changes_commits(&core, nb).unwrap();
    assert_eq!(res.branch.as_deref(), Some("topic"));
    assert_eq!(res.base, None);
    assert!(res.commits.is_empty());
    assert_eq!(res.total, 0);

    git(nb, &["branch", "master", "HEAD"]);
    std::fs::write(nb.join("f.txt"), "2\n").unwrap();
    commit_all(nb, "topic ahead");
    let master_base = changes_commits(&core, nb).unwrap();
    assert_eq!(master_base.base.as_deref(), Some("master"));
    assert_eq!(master_base.commits.len(), 1);

    // 7. 205 commits caps list at 200 while reporting total = 205.
    let big_dir = tempfile::tempdir().unwrap();
    let big = big_dir.path();
    git(big, &["init", "-q", "-b", "main"]);
    git(big, &["config", "core.autocrlf", "false"]);
    std::fs::write(big.join("n.txt"), "0\n").unwrap();
    commit_all(big, "base");
    git(big, &["checkout", "-q", "-b", "many"]);
    let mut fast_import = String::new();
    for i in 1..=205 {
        let content = format!("{i}\n");
        let msg = format!("c{i}\n");
        let parent = if i == 1 {
            "from refs/heads/many^0\n"
        } else {
            ""
        };
        fast_import.push_str(&format!(
            "commit refs/heads/many\ncommitter Runner <runner@example.com> {} +0000\ndata {}\n{msg}{parent}M 100644 inline n.txt\ndata {}\n{content}\n",
            1_700_000_000 + i,
            msg.len(),
            content.len()
        ));
    }
    let mut child = std::process::Command::new("git")
        .current_dir(big)
        .args(["fast-import", "--quiet"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(fast_import.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    git(big, &["reset", "-q", "--hard", "many"]);
    let capped = changes_commits(&core, big).unwrap();
    assert_eq!(capped.commits.len(), 200);
    assert_eq!(capped.total, 205);
    assert_eq!(capped.commits[0].subject, "c205");
}

#[cfg(unix)]
#[test]
fn file_kinds_and_edge_cases_match_git() {
    use runner_core::protocol::files::MAX_READ_BYTES;
    use std::os::unix::fs::{symlink, PermissionsExt};

    let core = test_core();
    let sub_src_dir = tempfile::tempdir().unwrap();
    let sub_src = sub_src_dir.path();
    git(sub_src, &["init", "-q", "-b", "main"]);
    std::fs::write(sub_src.join("s.txt"), "s1\n").unwrap();
    let sub1 = commit_all(sub_src, "s1");
    std::fs::write(sub_src.join("s.txt"), "s2\n").unwrap();
    let sub2 = commit_all(sub_src, "s2");

    let fixture = repo();
    let root = fixture.path();

    // Seed initial committed files for each special case.
    std::fs::write(root.join("lf_crlf.txt"), "one\ntwo\n").unwrap();
    std::fs::write(root.join("mode_only.sh"), "#!/bin/sh\necho hi\n").unwrap();
    std::fs::write(root.join("mode_and_edit.sh"), "#!/bin/sh\necho a\n").unwrap();
    std::fs::write(root.join("to_delete.txt"), "bye1\nbye2\n").unwrap();
    std::fs::write(root.join("to_rename.txt"), "rename body\nline 2\n").unwrap();
    std::fs::write(root.join("conflict.txt"), "base\n").unwrap();
    symlink("old_target", root.join("link")).unwrap();
    git(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub_src.to_str().unwrap(),
            "mysub",
        ],
    );
    git(root, &["-C", "mysub", "checkout", "-q", &sub1]);
    git(root, &["add", "mysub"]);
    let base_commit = commit_all(root, "seed cases");

    // Branch + conflict setup.
    git(root, &["checkout", "-q", "-b", "side"]);
    std::fs::write(root.join("conflict.txt"), "theirs\n").unwrap();
    let side_commit = commit_all(root, "theirs");
    git(root, &["checkout", "-q", "main"]);
    std::fs::write(root.join("conflict.txt"), "ours\n").unwrap();
    let ours_commit = commit_all(root, "ours");
    let merge = std::process::Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Runner",
            "-c",
            "user.email=runner@example.com",
            "-c",
            "commit.gpgsign=false",
            "merge",
            "--no-edit",
            &side_commit,
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    let merge_stdout = String::from_utf8_lossy(&merge.stdout);
    let merge_stderr = String::from_utf8_lossy(&merge.stderr);
    assert!(
        !merge.status.success()
            && (merge_stdout.contains("CONFLICT") || merge_stderr.contains("CONFLICT")),
        "expected merge conflict, got stdout={merge_stdout:?} stderr={merge_stderr:?}"
    );

    // Untracked nested non-submodule git repo (must NOT be listed).
    let nested = root.join("nested_repo");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "main"]);
    std::fs::write(nested.join("inner.txt"), "x\n").unwrap();
    commit_all(&nested, "nested");

    // Uncommitted edits covering every edge case:
    std::fs::write(root.join("a.txt"), "a edited\nadded\n").unwrap();
    std::fs::write(root.join("added.txt"), "new tracked\n").unwrap();
    git(root, &["add", "added.txt"]);
    git(root, &["rm", "-q", "to_delete.txt"]);
    git(root, &["mv", "to_rename.txt", "src/deep/renamed.txt"]);
    std::fs::write(root.join("untracked.txt"), "u1\nu2\nu3").unwrap();
    std::fs::write(root.join("bin_untracked.dat"), [0u8, 159, 146, 150]).unwrap();
    std::fs::write(root.join("bin.dat"), [9u8, 0, 8, 7, 6]).unwrap();
    std::fs::write(root.join("lf_crlf.txt"), "one\r\ntwo\r\n").unwrap();
    std::fs::set_permissions(
        root.join("mode_only.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::set_permissions(
        root.join("mode_and_edit.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(root.join("mode_and_edit.sh"), "#!/bin/sh\necho b\n").unwrap();
    std::fs::remove_file(root.join("link")).unwrap();
    symlink("../outside_target", root.join("link")).unwrap();
    git(root, &["-C", "mysub", "checkout", "-q", &sub2]);

    // Too large (> 10 MB) untracked text file.
    let large = vec![b'a'; (MAX_READ_BYTES as usize) + 128];
    std::fs::write(root.join("huge.txt"), &large).unwrap();

    let files = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    let by_path: std::collections::HashMap<&str, &ChangedFile> =
        files.files.iter().map(|f| (f.path.as_str(), f)).collect();

    assert!(!by_path.contains_key("nested_repo"));
    assert!(!by_path.contains_key("nested_repo/"));

    assert_eq!(by_path["a.txt"].status, FileStatus::Modified);
    assert_eq!(by_path["added.txt"].status, FileStatus::Added);
    assert_eq!(by_path["to_delete.txt"].status, FileStatus::Deleted);
    assert_eq!(by_path["to_delete.txt"].new_blob_id, None);
    assert_eq!(
        by_path["to_delete.txt"].counts,
        DiffCounts::Lines {
            added: 0,
            removed: 2
        }
    );
    assert_eq!(
        by_path["src/deep/renamed.txt"].status,
        FileStatus::Renamed {
            from: "to_rename.txt".into()
        }
    );
    assert_eq!(by_path["untracked.txt"].status, FileStatus::Untracked);
    assert_eq!(
        by_path["untracked.txt"].new_blob_id.as_deref(),
        Some(hash_object(root, &root.join("untracked.txt")).as_str())
    );
    assert_eq!(
        by_path["untracked.txt"].counts,
        DiffCounts::Lines {
            added: 3,
            removed: 0
        }
    );
    assert_eq!(by_path["bin_untracked.dat"].counts, DiffCounts::Binary);
    assert_eq!(by_path["bin.dat"].counts, DiffCounts::Binary);
    assert_eq!(by_path["conflict.txt"].status, FileStatus::Unmerged);

    // Check diffs for each kind:
    let bin_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "bin.dat").unwrap();
    assert_eq!(
        bin_diff.body,
        DiffBody::Binary {
            old_size: Some(4),
            new_size: Some(5),
            old: None,
            new: None,
        }
    );

    let huge_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "huge.txt").unwrap();
    assert_eq!(
        huge_diff.body,
        DiffBody::TooLarge {
            old_size: None,
            new_size: Some(MAX_READ_BYTES + 128)
        }
    );

    let crlf_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "lf_crlf.txt").unwrap();
    let DiffBody::Text { old, new, hunks } = crlf_diff.body else {
        panic!("expected Text for crlf");
    };
    assert_eq!(old.0, b"one\ntwo\n");
    assert_eq!(new.0, b"one\r\ntwo\r\n");
    assert_eq!(hunks.len(), 1);

    let mode_only = changes_diff(&core, root, &ChangesTarget::Uncommitted, "mode_only.sh").unwrap();
    assert_eq!(
        mode_only.body,
        DiffBody::ModeOnly {
            old_mode: "100644".into(),
            new_mode: "100755".into()
        }
    );

    let mode_edit =
        changes_diff(&core, root, &ChangesTarget::Uncommitted, "mode_and_edit.sh").unwrap();
    assert_eq!(
        mode_edit.mode_change,
        Some(ModeChange {
            old: "100644".into(),
            new: "100755".into()
        })
    );
    assert!(matches!(mode_edit.body, DiffBody::Text { .. }));

    let conflict_diff =
        changes_diff(&core, root, &ChangesTarget::Uncommitted, "conflict.txt").unwrap();
    assert!(conflict_diff.conflicted);
    let DiffBody::Text { old, new, hunks } = conflict_diff.body else {
        panic!("expected Text for conflict");
    };
    assert_eq!(old.0, b"ours\n");
    assert!(String::from_utf8_lossy(&new.0).contains("<<<<<<<"));
    assert!(!hunks.is_empty());

    let symlink_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "link").unwrap();
    let DiffBody::Text { old, new, .. } = symlink_diff.body else {
        panic!("expected Text for symlink");
    };
    assert_eq!(old.0, b"old_target");
    assert_eq!(new.0, b"../outside_target");

    let sub_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "mysub").unwrap();
    assert_eq!(
        sub_diff.body,
        DiffBody::Submodule {
            old_commit: Some(sub1),
            new_commit: Some(sub2)
        }
    );

    // Commit diff (ours_commit vs parent, and root commit vs empty tree).
    let ours_files =
        changes_files(&core, root, &ChangesTarget::Commit(ours_commit.clone())).unwrap();
    assert_eq!(ours_files.files.len(), 1);
    assert_eq!(ours_files.files[0].path, "conflict.txt");

    let root_commit_sha = git(root, &["rev-list", "--max-parents=0", "HEAD"])
        .trim()
        .to_owned();
    let root_files =
        changes_files(&core, root, &ChangesTarget::Commit(root_commit_sha.clone())).unwrap();
    assert!(root_files
        .files
        .iter()
        .all(|f| f.status == FileStatus::Added));
    let _ = base_commit;

    // Subfolder root limits paths cleanly and refuses escapes.
    let sub_root = root.join("src");
    std::fs::write(sub_root.join("deep/x.rs"), "fn x() { 1 }\n").unwrap();
    let sub_files = changes_files(&core, &sub_root, &ChangesTarget::Uncommitted).unwrap();
    let sub_paths: Vec<&str> = sub_files.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(sub_paths, vec!["deep/renamed.txt", "deep/x.rs"]);
    assert!(changes_diff(&core, &sub_root, &ChangesTarget::Uncommitted, "../a.txt").is_err());
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), sub_root.join("escape")).unwrap();
    assert!(changes_diff(
        &core,
        &sub_root,
        &ChangesTarget::Uncommitted,
        "escape/secret.txt"
    )
    .is_err());
    assert!(changes_commits(&core, outside.path()).is_err());
    assert!(changes_diff(&core, root, &ChangesTarget::Commit("-bad".into()), "a.txt").is_err());

    // Old side > 10 MB committed then deleted reports TooLarge without reading full old blob.
    let big_commit_dir = tempfile::tempdir().unwrap();
    let bc = big_commit_dir.path();
    git(bc, &["init", "-q", "-b", "main"]);
    git(bc, &["config", "core.autocrlf", "false"]);
    std::fs::write(
        bc.join("giant.txt"),
        vec![b'z'; (MAX_READ_BYTES as usize) + 64],
    )
    .unwrap();
    commit_all(bc, "giant");
    git(bc, &["rm", "-q", "giant.txt"]);
    let giant_diff = changes_diff(&core, bc, &ChangesTarget::Uncommitted, "giant.txt").unwrap();
    assert_eq!(
        giant_diff.body,
        DiffBody::TooLarge {
            old_size: Some(MAX_READ_BYTES + 64),
            new_size: None
        }
    );
}

#[test]
fn viewed_marks_carry_over_detect_edits_and_emit_events() {
    let core = test_core();
    let fixture = repo();
    let root = fixture.path();
    let mut rx_client1 = core.events.subscribe();
    let mut rx_client2 = core.events.subscribe();

    std::fs::write(root.join("a.txt"), "edited v1\n").unwrap();
    let before = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    assert_eq!(before.totals.viewed, 0);
    let a = before.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(!a.viewed);
    assert!(!a.changed_since_viewed);

    // Mark viewed in Uncommitted via a subfolder root to verify shared checkout-relative key.
    changes_set_viewed(
        &core,
        &root.join("src"),
        &ChangesTarget::Uncommitted,
        "../not-allowed",
        None,
        None,
        true,
    )
    .unwrap_err();
    changes_set_viewed(
        &core,
        root,
        &ChangesTarget::Uncommitted,
        "a.txt",
        a.old_blob_id.as_deref(),
        a.new_blob_id.as_deref(),
        true,
    )
    .unwrap();

    // Both subscribers receive `changes/viewed`.
    for rx in [&mut rx_client1, &mut rx_client2] {
        let ev = rx.try_recv().unwrap();
        assert_eq!(ev.name, CHANGES_VIEWED_EVENT);
        let decoded: ChangesViewed = serde_json::from_value(ev.payload).unwrap();
        assert_eq!(decoded.path, "a.txt");
        assert!(decoded.viewed);
        assert_eq!(decoded.old_blob_id, a.old_blob_id);
        assert_eq!(decoded.new_blob_id, a.new_blob_id);
    }

    let marked = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    assert_eq!(marked.totals.viewed, 1);
    let a_marked = marked.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(a_marked.viewed);
    assert!(!a_marked.changed_since_viewed);

    // Edit the file further in Uncommitted: clears `viewed` and marks `changed_since_viewed`.
    std::fs::write(root.join("a.txt"), "edited v2\n").unwrap();
    let changed = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    assert_eq!(changed.totals.viewed, 0);
    let a_changed = changed.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(!a_changed.viewed);
    assert!(a_changed.changed_since_viewed);

    // Mark v2 viewed and commit unchanged: viewed mark carries over to the commit.
    changes_set_viewed(
        &core,
        root,
        &ChangesTarget::Uncommitted,
        "a.txt",
        a_changed.old_blob_id.as_deref(),
        a_changed.new_blob_id.as_deref(),
        true,
    )
    .unwrap();
    let commit_sha = commit_all(root, "commit a v2");
    let committed = changes_files(&core, root, &ChangesTarget::Commit(commit_sha.clone())).unwrap();
    assert_eq!(committed.files.len(), 1);
    assert!(committed.files[0].viewed);
    assert!(!committed.files[0].changed_since_viewed);

    // Clearing the mark removes it and broadcasts `viewed: false`.
    let _ = rx_client2.try_recv();
    changes_set_viewed(
        &core,
        root,
        &ChangesTarget::Commit(commit_sha.clone()),
        "a.txt",
        a_changed.old_blob_id.as_deref(),
        a_changed.new_blob_id.as_deref(),
        false,
    )
    .unwrap();
    let cleared_ev: ChangesViewed =
        serde_json::from_value(rx_client2.try_recv().unwrap().payload).unwrap();
    assert!(!cleared_ev.viewed);

    let after_clear = changes_files(&core, root, &ChangesTarget::Commit(commit_sha)).unwrap();
    assert!(!after_clear.files[0].viewed);
    assert!(!after_clear.files[0].changed_since_viewed);
}

#[test]
fn protocol_dispatch_serves_all_four_changes_requests() {
    use runner_core::protocol::{Request, Response};

    let core = test_core();
    let fixture = repo();
    let root = fixture.path().to_path_buf();
    std::fs::write(root.join("a.txt"), "edited via dispatch\n").unwrap();

    let Response::changes_commits(Ok(commits)) = crate::daemon::dispatch(
        &core,
        Request::changes_commits {
            root: root.clone(),
            base: None,
        },
    ) else {
        panic!("expected changes_commits Ok");
    };
    assert_eq!(commits.branch.as_deref(), Some("main"));

    let Response::changes_files(Ok(files)) = crate::daemon::dispatch(
        &core,
        Request::changes_files {
            root: root.clone(),
            target: ChangesTarget::Uncommitted,
            base: None,
        },
    ) else {
        panic!("expected changes_files Ok");
    };
    let a = files.files.iter().find(|f| f.path == "a.txt").unwrap();

    let Response::changes_diff(Ok(diff)) = crate::daemon::dispatch(
        &core,
        Request::changes_diff {
            root: root.clone(),
            target: ChangesTarget::Uncommitted,
            path: "a.txt".into(),
            base: None,
            want_bytes: None,
        },
    ) else {
        panic!("expected changes_diff Ok");
    };
    assert!(matches!(diff.body, DiffBody::Text { .. }));

    let Response::changes_set_viewed(Ok(())) = crate::daemon::dispatch(
        &core,
        Request::changes_set_viewed {
            root: root.clone(),
            target: ChangesTarget::Uncommitted,
            path: "a.txt".into(),
            old_blob_id: a.old_blob_id.clone(),
            new_blob_id: a.new_blob_id.clone(),
            viewed: true,
        },
    ) else {
        panic!("expected changes_set_viewed Ok");
    };

    let Response::changes_files(Ok(after)) = crate::daemon::dispatch(
        &core,
        Request::changes_files {
            root,
            target: ChangesTarget::Uncommitted,
            base: None,
        },
    ) else {
        panic!("expected changes_files Ok after mark");
    };
    assert_eq!(after.totals.viewed, 1);
}

#[test]
fn autocrlf_and_clean_filter_carry_viewed_marks_while_preserving_working_bytes() {
    let core = test_core();

    // Case 1: core.autocrlf = true (tracked edits + untracked file)
    let crlf_repo = tempfile::tempdir().unwrap();
    let root = crlf_repo.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("crlf.txt"), b"one\ntwo\n").unwrap();
    std::fs::write(root.join("edited.txt"), b"l1\nl2\nl3\nl4\nl5\n").unwrap();
    commit_all(root, "initial lf");

    git(root, &["config", "core.autocrlf", "true"]);
    std::fs::write(root.join("crlf.txt"), b"one\r\ntwo\r\nthree\r\n").unwrap();
    std::fs::write(
        root.join("edited.txt"),
        b"l1\r\nl2\r\nEDITED\r\nl4\r\nl5\r\n",
    )
    .unwrap();
    std::fs::write(root.join("new_crlf.txt"), b"u1\r\nu2\r\n").unwrap();

    let uncommitted = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    let crlf_entry = uncommitted
        .files
        .iter()
        .find(|f| f.path == "crlf.txt")
        .unwrap();
    let edited_entry = uncommitted
        .files
        .iter()
        .find(|f| f.path == "edited.txt")
        .unwrap();
    let new_entry = uncommitted
        .files
        .iter()
        .find(|f| f.path == "new_crlf.txt")
        .unwrap();

    // Counts under core.autocrlf=true must match `git diff HEAD --numstat` (ignoring CR at EOL),
    // not report every unchanged CRLF line as replaced.
    for (path, entry) in [("crlf.txt", crlf_entry), ("edited.txt", edited_entry)] {
        let numstat = git(root, &["diff", "HEAD", "--numstat", "--", path]);
        let mut cols = numstat.split_whitespace();
        let expected_added: u64 = cols.next().unwrap().parse().unwrap();
        let expected_removed: u64 = cols.next().unwrap().parse().unwrap();
        assert_eq!(
            entry.counts,
            DiffCounts::Lines {
                added: expected_added,
                removed: expected_removed,
            },
            "counts for {path} diverged from git diff HEAD --numstat"
        );
    }
    assert_eq!(
        edited_entry.counts,
        DiffCounts::Lines {
            added: 1,
            removed: 1,
        }
    );

    // Working bytes sent to the app must still keep CRLF intact, and the hunk covers only the edit.
    let diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "crlf.txt").unwrap();
    assert_diff_consistent_with_eol(Some(crlf_entry), &diff, true);
    let DiffBody::Text { new, .. } = diff.body else {
        panic!("expected Text for crlf.txt");
    };
    assert_eq!(new.0, b"one\r\ntwo\r\nthree\r\n");

    let edited_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "edited.txt").unwrap();
    assert_diff_consistent_with_eol(Some(edited_entry), &edited_diff, true);
    let DiffBody::Text {
        new: edited_new,
        hunks: edited_hunks,
        ..
    } = edited_diff.body
    else {
        panic!("expected Text for edited.txt");
    };
    assert_eq!(edited_new.0, b"l1\r\nl2\r\nEDITED\r\nl4\r\nl5\r\n");
    assert_eq!(edited_hunks.len(), 1);
    assert_eq!(
        edited_hunks[0].ops,
        vec![
            DiffOp::Context { count: 2 },
            DiffOp::Removed { count: 1 },
            DiffOp::Added { count: 1 },
            DiffOp::Context { count: 2 },
        ]
    );

    for entry in [crlf_entry, edited_entry, new_entry] {
        changes_set_viewed(
            &core,
            root,
            &ChangesTarget::Uncommitted,
            &entry.path,
            entry.old_blob_id.as_deref(),
            entry.new_blob_id.as_deref(),
            true,
        )
        .unwrap();
    }

    let commit_sha = commit_all(root, "commit crlf files");
    let committed = changes_files(&core, root, &ChangesTarget::Commit(commit_sha)).unwrap();
    assert_eq!(committed.files.len(), 3);
    assert!(committed.files.iter().all(|f| f.viewed));

    // Case 2: .gitattributes clean filter normalizes blobs at commit time.
    let filter_repo = tempfile::tempdir().unwrap();
    let froot = filter_repo.path();
    git(froot, &["init", "-q", "-b", "main"]);
    git(froot, &["config", "filter.mask.clean", "tr X Y"]);
    std::fs::write(froot.join(".gitattributes"), "*.filtered filter=mask\n").unwrap();
    std::fs::write(froot.join("secret.filtered"), b"keep\n").unwrap();
    commit_all(froot, "base");

    std::fs::write(froot.join("secret.filtered"), b"keep\nX\n").unwrap();
    let before_commit = changes_files(&core, froot, &ChangesTarget::Uncommitted).unwrap();
    let filtered_file = before_commit
        .files
        .iter()
        .find(|f| f.path == "secret.filtered")
        .unwrap();
    let filtered_diff =
        changes_diff(&core, froot, &ChangesTarget::Uncommitted, "secret.filtered").unwrap();
    assert_diff_consistent(Some(filtered_file), &filtered_diff);
    changes_set_viewed(
        &core,
        froot,
        &ChangesTarget::Uncommitted,
        "secret.filtered",
        filtered_file.old_blob_id.as_deref(),
        filtered_file.new_blob_id.as_deref(),
        true,
    )
    .unwrap();
    let sha = commit_all(froot, "commit cleaned blob");
    let after_commit = changes_files(&core, froot, &ChangesTarget::Commit(sha)).unwrap();
    assert_eq!(after_commit.files.len(), 1);
    assert!(after_commit.files[0].viewed);
}

#[test]
fn literal_pathspecs_textconv_disabled_and_diff_relative_ignored() {
    let core = test_core();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    git(root, &["config", "diff.relative", "true"]);
    git(root, &["config", "diff.masktail.textconv", "sed -n 2p"]);

    std::fs::create_dir_all(root.join("src/deep")).unwrap();
    std::fs::write(root.join(".gitattributes"), "*.conv diff=masktail\n").unwrap();
    std::fs::write(root.join("a.txt"), "a1\na2\n").unwrap();
    std::fs::write(root.join("[a].txt"), "bracket-old\n").unwrap();
    #[cfg(unix)]
    std::fs::write(root.join(":(exclude)a.txt"), "magic-old\n").unwrap();
    std::fs::write(root.join("note.conv"), "header-v1\nbody\n").unwrap();
    std::fs::write(root.join("src/deep/rel.txt"), "rel-old\n").unwrap();
    commit_all(root, "initial");

    std::fs::write(root.join("a.txt"), "A1\nA2\nA3\n").unwrap();
    std::fs::write(root.join("[a].txt"), "bracket-new\n").unwrap();
    #[cfg(unix)]
    std::fs::write(root.join(":(exclude)a.txt"), "magic-new\n").unwrap();
    std::fs::write(root.join("note.conv"), "header-v2\nbody\n").unwrap();
    std::fs::write(root.join("src/deep/rel.txt"), "rel-new\n").unwrap();

    // Subfolder works even when `diff.relative = true` is configured.
    let sub_root = root.join("src");
    let sub_uncommitted = changes_files(&core, &sub_root, &ChangesTarget::Uncommitted).unwrap();
    assert_eq!(sub_uncommitted.files.len(), 1);
    assert_eq!(sub_uncommitted.files[0].path, "deep/rel.txt");
    let sub_diff = changes_diff(
        &core,
        &sub_root,
        &ChangesTarget::Uncommitted,
        "deep/rel.txt",
    )
    .unwrap();
    let DiffBody::Text { old, new, hunks } = sub_diff.body else {
        panic!("expected Text for src/deep/rel.txt");
    };
    assert_eq!(old.0, b"rel-old\n");
    assert_eq!(new.0, b"rel-new\n");
    assert_eq!(hunks.len(), 1);

    // Literal pathspec prevents `[a].txt` from matching `a.txt`.
    let bracket_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "[a].txt").unwrap();
    let DiffBody::Text { old, new, hunks } = bracket_diff.body else {
        panic!("expected Text for [a].txt");
    };
    assert_eq!(old.0, b"bracket-old\n");
    assert_eq!(new.0, b"bracket-new\n");
    assert_eq!(hunks.len(), 1);

    #[cfg(unix)]
    {
        let magic_diff =
            changes_diff(&core, root, &ChangesTarget::Uncommitted, ":(exclude)a.txt").unwrap();
        let DiffBody::Text { old, new, hunks } = magic_diff.body else {
            panic!("expected Text for :(exclude)a.txt");
        };
        assert_eq!(old.0, b"magic-old\n");
        assert_eq!(new.0, b"magic-new\n");
        assert_eq!(hunks.len(), 1);
    }

    // `--no-textconv` preserves actual diff counts and hunks even when textconv matches identical lines.
    let uncommitted = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    let conv_file = uncommitted
        .files
        .iter()
        .find(|f| f.path == "note.conv")
        .unwrap();
    assert_eq!(
        conv_file.counts,
        DiffCounts::Lines {
            added: 1,
            removed: 1
        }
    );
    let conv_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "note.conv").unwrap();
    let DiffBody::Text { old, new, hunks } = conv_diff.body else {
        panic!("expected Text for note.conv");
    };
    assert_eq!(old.0, b"header-v1\nbody\n");
    assert_eq!(new.0, b"header-v2\nbody\n");
    assert_eq!(hunks.len(), 1);

    // Same guarantees hold for Commit targets.
    let commit_sha = commit_all(root, "committed edits");
    let bracket_commit = changes_diff(
        &core,
        root,
        &ChangesTarget::Commit(commit_sha.clone()),
        "[a].txt",
    )
    .unwrap();
    let DiffBody::Text { old, new, .. } = bracket_commit.body else {
        panic!("expected Text for committed [a].txt");
    };
    assert_eq!(old.0, b"bracket-old\n");
    assert_eq!(new.0, b"bracket-new\n");

    let sub_commit = changes_files(&core, &sub_root, &ChangesTarget::Commit(commit_sha)).unwrap();
    assert_eq!(sub_commit.files.len(), 1);
    assert_eq!(sub_commit.files[0].path, "deep/rel.txt");
}

#[test]
fn staged_deletion_recreated_on_disk_reconciles_against_head() {
    let core = test_core();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("gone.txt"), b"old1\nold2\n").unwrap();
    std::fs::write(root.join("cached.txt"), b"same\n").unwrap();
    commit_all(root, "initial");

    // Case 1: `git rm` then recreate modified file on disk.
    git(root, &["rm", "-q", "gone.txt"]);
    std::fs::write(root.join("gone.txt"), b"new1\nnew2\nnew3\n").unwrap();
    // Case 2: `git rm --cached` leaving identical bytes on disk matches HEAD (0 changes).
    git(root, &["rm", "--cached", "-q", "cached.txt"]);

    let files = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    let paths: Vec<&str> = files.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["gone.txt"]);
    let gone = &files.files[0];
    assert_eq!(gone.status, FileStatus::Modified);
    assert!(gone.old_blob_id.is_some());
    assert!(gone.new_blob_id.is_some());
    assert_ne!(gone.old_blob_id, gone.new_blob_id);
    assert_eq!(
        gone.counts,
        DiffCounts::Lines {
            added: 3,
            removed: 2
        }
    );

    let diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "gone.txt").unwrap();
    assert_diff_consistent(Some(gone), &diff);
    let DiffBody::Text { old, new, hunks } = diff.body else {
        panic!("expected Text for recreated gone.txt");
    };
    assert_eq!(old.0, b"old1\nold2\n");
    assert_eq!(new.0, b"new1\nnew2\nnew3\n");
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].old_lines, 2);
    assert_eq!(hunks[0].new_lines, 3);

    // Modifying the `--cached`-removed file on disk surfaces it as Modified against HEAD.
    std::fs::write(root.join("cached.txt"), b"same\nextra\n").unwrap();
    let files2 = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    let cached = files2
        .files
        .iter()
        .find(|f| f.path == "cached.txt")
        .unwrap();
    assert_eq!(cached.status, FileStatus::Modified);
    assert_eq!(
        cached.counts,
        DiffCounts::Lines {
            added: 1,
            removed: 0
        }
    );
    let cached_diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "cached.txt").unwrap();
    assert_diff_consistent(Some(cached), &cached_diff);
    let DiffBody::Text { old, new, hunks } = cached_diff.body else {
        panic!("expected Text for cached.txt");
    };
    assert_eq!(old.0, b"same\n");
    assert_eq!(new.0, b"same\nextra\n");
    assert_eq!(hunks.len(), 1);
}

fn split_diff_lines(bytes: &[u8]) -> Vec<&[u8]> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0;
    for (idx, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            lines.push(&bytes[start..=idx]);
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        lines.push(&bytes[start..]);
    }
    lines
}

fn hunk_span_bounds(
    start: u32,
    count: u32,
    total_lines: usize,
    prev_end: usize,
    side: &str,
) -> (usize, usize) {
    if count == 0 {
        let anchor = start as usize;
        assert!(
            anchor >= prev_end && anchor <= total_lines,
            "{side} zero-count hunk anchor {anchor} out of bounds [{prev_end}..={total_lines}]"
        );
        return (anchor, anchor);
    }
    assert!(
        start >= 1,
        "{side} non-empty hunk must have 1-based start, got {start}"
    );
    let begin = start as usize - 1;
    let end = begin + count as usize;
    assert!(
        begin >= prev_end && end <= total_lines,
        "{side} hunk range [{begin}..{end}) outside [{prev_end}..={total_lines}]"
    );
    (begin, end)
}

fn split_eol(line: &[u8]) -> (&[u8], bool) {
    if let Some(body) = line.strip_suffix(b"\r\n") {
        (body, true)
    } else if let Some(body) = line.strip_suffix(b"\n") {
        (body, true)
    } else {
        (line, false)
    }
}

fn assert_diff_consistent(file_entry: Option<&ChangedFile>, diff: &ChangesDiff) {
    assert_diff_consistent_with_eol(file_entry, diff, false);
}

fn assert_diff_consistent_with_eol(
    file_entry: Option<&ChangedFile>,
    diff: &ChangesDiff,
    ignore_cr_at_eol: bool,
) {
    if let Some(entry) = file_entry {
        assert_eq!(
            diff.counts, entry.counts,
            "diff counts disagree with changes_files for {}",
            diff.path
        );
    }
    let DiffBody::Text { old, new, hunks } = &diff.body else {
        return;
    };
    let old_lines = split_diff_lines(&old.0);
    let new_lines = split_diff_lines(&new.0);
    let mut prev_old_end = 0usize;
    let mut prev_new_end = 0usize;
    let mut total_removed = 0u64;
    let mut total_added = 0u64;

    for hunk in hunks {
        let (mut old_cursor, old_end) = hunk_span_bounds(
            hunk.old_start,
            hunk.old_lines,
            old_lines.len(),
            prev_old_end,
            "old",
        );
        let (mut new_cursor, new_end) = hunk_span_bounds(
            hunk.new_start,
            hunk.new_lines,
            new_lines.len(),
            prev_new_end,
            "new",
        );
        let mut hunk_old_seen = 0u32;
        let mut hunk_new_seen = 0u32;

        for op in &hunk.ops {
            match *op {
                DiffOp::Context { count } => {
                    let c = count as usize;
                    assert!(
                        old_cursor + c <= old_end && new_cursor + c <= new_end,
                        "context op ({count}) exceeds hunk bounds for {} ({})",
                        diff.path,
                        hunk.header
                    );
                    for offset in 0..c {
                        let old_line = old_lines[old_cursor + offset];
                        let new_line = new_lines[new_cursor + offset];
                        let matches = if ignore_cr_at_eol {
                            split_eol(old_line) == split_eol(new_line)
                        } else {
                            old_line == new_line
                        };
                        assert!(
                            matches,
                            "context line mismatch in {} hunk {}: old={:?} new={:?}",
                            diff.path,
                            hunk.header,
                            String::from_utf8_lossy(old_line),
                            String::from_utf8_lossy(new_line)
                        );
                    }
                    old_cursor += c;
                    new_cursor += c;
                    hunk_old_seen += count;
                    hunk_new_seen += count;
                }
                DiffOp::Removed { count } => {
                    old_cursor += count as usize;
                    hunk_old_seen += count;
                    total_removed += u64::from(count);
                }
                DiffOp::Added { count } => {
                    new_cursor += count as usize;
                    hunk_new_seen += count;
                    total_added += u64::from(count);
                }
            }
        }

        assert_eq!(
            hunk_old_seen, hunk.old_lines,
            "hunk old count mismatch in {} ({})",
            diff.path, hunk.header
        );
        assert_eq!(
            hunk_new_seen, hunk.new_lines,
            "hunk new count mismatch in {} ({})",
            diff.path, hunk.header
        );
        assert_eq!(old_cursor, old_end);
        assert_eq!(new_cursor, new_end);
        prev_old_end = old_end;
        prev_new_end = new_end;
    }

    assert_eq!(
        diff.counts,
        DiffCounts::Lines {
            added: total_added,
            removed: total_removed,
        },
        "sum of hunk Added/Removed disagrees with counts for {}",
        diff.path
    );
}

#[test]
fn clean_filter_and_eol_attributes_keep_diff_consistent_across_targets() {
    let core = test_core();

    // Case 1: line-inserting clean filter (`filter.prefix.clean`) across unstaged, staged, and `git rm --cached`.
    let filter_repo = tempfile::tempdir().unwrap();
    let froot = filter_repo.path();
    git(froot, &["init", "-q", "-b", "main"]);
    git(froot, &["config", "core.autocrlf", "false"]);
    git(
        froot,
        &["config", "filter.prefix.clean", "printf 'header\\n'; cat"],
    );
    std::fs::write(froot.join(".gitattributes"), "*.txt filter=prefix\n").unwrap();
    std::fs::write(
        froot.join("context.txt"),
        b"line1\nline2\nline3\nline4\nold\n",
    )
    .unwrap();
    std::fs::write(froot.join("short.txt"), b"old\n").unwrap();
    commit_all(froot, "initial filtered commit");

    std::fs::write(
        froot.join("context.txt"),
        b"header\nline1\nline2\nline3\nline4\nnew\n",
    )
    .unwrap();
    std::fs::write(froot.join("short.txt"), b"new\n").unwrap();

    for stage in ["unstaged", "staged", "cached_rm"] {
        match stage {
            "unstaged" => {}
            "staged" => {
                git(froot, &["add", "context.txt", "short.txt"]);
            }
            "cached_rm" => {
                git(froot, &["rm", "--cached", "-q", "context.txt", "short.txt"]);
            }
            _ => unreachable!(),
        }

        let files = changes_files(&core, froot, &ChangesTarget::Uncommitted).unwrap();
        let ctx_entry = files
            .files
            .iter()
            .find(|f| f.path == "context.txt")
            .unwrap();
        let short_entry = files.files.iter().find(|f| f.path == "short.txt").unwrap();
        assert_eq!(ctx_entry.status, FileStatus::Modified);
        assert_eq!(short_entry.status, FileStatus::Modified);
        assert_eq!(
            ctx_entry.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 1,
            }
        );
        assert_eq!(
            short_entry.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 2,
            }
        );

        let ctx_diff =
            changes_diff(&core, froot, &ChangesTarget::Uncommitted, "context.txt").unwrap();
        assert_diff_consistent(Some(ctx_entry), &ctx_diff);
        let DiffBody::Text {
            old: ctx_old,
            new: ctx_new,
            hunks: ctx_hunks,
        } = ctx_diff.body
        else {
            panic!("expected Text for context.txt ({stage})");
        };
        assert_eq!(ctx_old.0, b"header\nline1\nline2\nline3\nline4\nold\n");
        assert_eq!(ctx_new.0, b"header\nline1\nline2\nline3\nline4\nnew\n");
        assert_eq!(ctx_hunks.len(), 1);
        assert_eq!(
            ctx_hunks[0].ops,
            vec![
                DiffOp::Context { count: 3 },
                DiffOp::Removed { count: 1 },
                DiffOp::Added { count: 1 },
            ]
        );

        let short_diff =
            changes_diff(&core, froot, &ChangesTarget::Uncommitted, "short.txt").unwrap();
        assert_diff_consistent(Some(short_entry), &short_diff);
        let DiffBody::Text {
            old: short_old,
            new: short_new,
            hunks: short_hunks,
        } = short_diff.body
        else {
            panic!("expected Text for short.txt ({stage})");
        };
        assert_eq!(short_old.0, b"header\nold\n");
        assert_eq!(short_new.0, b"new\n");
        assert_eq!(short_hunks.len(), 1);
        assert_eq!(
            short_hunks[0].ops,
            vec![DiffOp::Removed { count: 2 }, DiffOp::Added { count: 1 }]
        );
    }

    // Viewed mark still uses Git's normalized blob id and carries over once committed.
    let files_before_commit = changes_files(&core, froot, &ChangesTarget::Uncommitted).unwrap();
    let short_entry = files_before_commit
        .files
        .iter()
        .find(|f| f.path == "short.txt")
        .unwrap();
    changes_set_viewed(
        &core,
        froot,
        &ChangesTarget::Uncommitted,
        "short.txt",
        short_entry.old_blob_id.as_deref(),
        short_entry.new_blob_id.as_deref(),
        true,
    )
    .unwrap();
    let sha = commit_all(froot, "commit cleaned edits");
    let committed = changes_files(&core, froot, &ChangesTarget::Commit(sha)).unwrap();
    let committed_short = committed
        .files
        .iter()
        .find(|f| f.path == "short.txt")
        .unwrap();
    assert!(committed_short.viewed);

    // Case 2: `.gitattributes` `*.txt text eol=crlf` for both normal edits and `git rm` + recreate.
    let eol_repo = tempfile::tempdir().unwrap();
    let eroot = eol_repo.path();
    git(eroot, &["init", "-q", "-b", "main"]);
    git(eroot, &["config", "core.autocrlf", "false"]);
    std::fs::write(eroot.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    std::fs::write(eroot.join("eol_edit.txt"), b"one\ntwo\n").unwrap();
    std::fs::write(eroot.join("eol_rm.txt"), b"one\ntwo\n").unwrap();
    commit_all(eroot, "initial eol commit");

    std::fs::write(eroot.join("eol_edit.txt"), b"one\r\ntwo\r\nthree\r\n").unwrap();
    git(eroot, &["rm", "-q", "eol_rm.txt"]);
    std::fs::write(eroot.join("eol_rm.txt"), b"one\r\ntwo\r\nthree\r\n").unwrap();

    let eol_files = changes_files(&core, eroot, &ChangesTarget::Uncommitted).unwrap();
    for path in ["eol_edit.txt", "eol_rm.txt"] {
        let entry = eol_files.files.iter().find(|f| f.path == path).unwrap();
        assert_eq!(entry.status, FileStatus::Modified);
        assert_eq!(
            entry.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 0,
            }
        );
        let diff = changes_diff(&core, eroot, &ChangesTarget::Uncommitted, path).unwrap();
        assert_diff_consistent_with_eol(Some(entry), &diff, true);
        let DiffBody::Text { old, new, hunks } = diff.body else {
            panic!("expected Text for {path}");
        };
        assert_eq!(old.0, b"one\ntwo\n");
        assert_eq!(new.0, b"one\r\ntwo\r\nthree\r\n");
        assert_eq!(hunks.len(), 1);
        assert_eq!(
            hunks[0].ops,
            vec![DiffOp::Context { count: 2 }, DiffOp::Added { count: 1 }]
        );

        changes_set_viewed(
            &core,
            eroot,
            &ChangesTarget::Uncommitted,
            path,
            entry.old_blob_id.as_deref(),
            entry.new_blob_id.as_deref(),
            true,
        )
        .unwrap();
    }

    let eol_sha = commit_all(eroot, "commit eol edits");
    let eol_committed = changes_files(&core, eroot, &ChangesTarget::Commit(eol_sha)).unwrap();
    assert_eq!(eol_committed.files.len(), 2);
    assert!(eol_committed.files.iter().all(|f| f.viewed));
}

#[test]
fn single_file_hash_fallback_handles_raw_and_special_filenames() {
    let core = test_core();
    let git_bin = core.files.git().unwrap();

    // Part 1 (all platforms, including Windows): exercise both hash_single_working_path branches directly.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    git(
        root,
        &["config", "filter.prefix.clean", "printf 'header\\n'; cat"],
    );
    std::fs::write(root.join(".gitattributes"), "*.txt filter=prefix\n").unwrap();
    std::fs::write(root.join("plain.txt"), b"body\n").unwrap();

    let normalized = hash_single_working_path(&git_bin, root, "plain.txt", false)
        .unwrap()
        .expect("normalized hash");
    let raw = hash_single_working_path(&git_bin, root, "plain.txt", true)
        .unwrap()
        .expect("raw hash");
    assert_eq!(normalized, git_blob_hash(b"header\nbody\n"));
    assert_eq!(raw, git_blob_hash(b"body\n"));

    // Part 2 (Unix): real filenames routed through the single-file fallback (`\n`, `"`, `\`).
    #[cfg(unix)]
    {
        let udir = tempfile::tempdir().unwrap();
        let uroot = udir.path();
        git(uroot, &["init", "-q", "-b", "main"]);
        git(uroot, &["config", "core.autocrlf", "false"]);
        git(
            uroot,
            &["config", "filter.prefix.clean", "printf 'header\\n'; cat"],
        );
        std::fs::write(uroot.join(".gitattributes"), "*.txt filter=prefix\n").unwrap();

        let special_names = ["with\nnewline.txt", "\"quoted\".txt", "back\\slash.txt"];
        for name in special_names {
            std::fs::write(uroot.join(name), b"old\n").unwrap();
        }
        commit_all(uroot, "initial special filenames");

        for name in special_names {
            std::fs::write(uroot.join(name), b"new\n").unwrap();
        }

        let files = changes_files(&core, uroot, &ChangesTarget::Uncommitted).unwrap();
        for name in special_names {
            let entry = files
                .files
                .iter()
                .find(|f| f.path == name)
                .unwrap_or_else(|| panic!("missing special file {name:?}"));
            assert_eq!(entry.status, FileStatus::Modified);
            assert_eq!(
                entry.counts,
                DiffCounts::Lines {
                    added: 1,
                    removed: 2,
                }
            );
            assert_eq!(
                entry.new_blob_id.as_deref(),
                Some(git_blob_hash(b"header\nnew\n").as_str())
            );

            let diff = changes_diff(&core, uroot, &ChangesTarget::Uncommitted, name).unwrap();
            assert_diff_consistent(Some(entry), &diff);
            let DiffBody::Text { old, new, hunks } = diff.body else {
                panic!("expected Text for {name:?}");
            };
            assert_eq!(old.0, b"header\nold\n");
            assert_eq!(new.0, b"new\n");
            assert_eq!(
                hunks[0].ops,
                vec![DiffOp::Removed { count: 2 }, DiffOp::Added { count: 1 }]
            );

            changes_set_viewed(
                &core,
                uroot,
                &ChangesTarget::Uncommitted,
                name,
                entry.old_blob_id.as_deref(),
                entry.new_blob_id.as_deref(),
                true,
            )
            .unwrap();
        }

        let sha = commit_all(uroot, "commit special filenames");
        let committed = changes_files(&core, uroot, &ChangesTarget::Commit(sha)).unwrap();
        for name in special_names {
            let entry = committed.files.iter().find(|f| f.path == name).unwrap();
            assert!(entry.viewed, "viewed mark did not carry over for {name:?}");
        }
    }
}

#[test]
fn in_memory_viewed_marks_cover_set_clear_sticky_uncommitted_carry_over_and_changed_since_viewed() {
    let marks = ViewedMarks::default();
    let repo_a = Path::new("/work/repo-a");
    let repo_b = Path::new("/work/repo-b");

    // Empty store reports all false.
    assert_eq!(
        marks.flags_for(repo_a, [("a.rs", Some("old1"), Some("new1"))], true),
        vec![(false, false)]
    );

    // Setting a mark on Uncommitted matches both Uncommitted and Commit carry-over for identical blobs.
    marks.set(repo_a, "a.rs", Some("old1"), Some("new1"), true);
    assert_eq!(
        marks.flags_for(repo_a, [("a.rs", Some("old1"), Some("new1"))], true),
        vec![(true, false)]
    );
    assert_eq!(
        marks.flags_for(repo_a, [("a.rs", Some("old1"), Some("new1"))], false),
        vec![(true, false)]
    );

    // Checkouts are isolated from each other.
    assert_eq!(
        marks.flags_for(repo_b, [("a.rs", Some("old1"), Some("new1"))], true),
        vec![(false, false)]
    );

    // Sticky `uncommitted` flag: re-marking the same `(path, old, new)` on a commit keeps `uncommitted = true`,
    // so newer working-tree edits on that path still report `changed_since_viewed`.
    marks.set(repo_a, "a.rs", Some("old1"), Some("new1"), false);
    assert_eq!(
        marks.flags_for(repo_a, [("a.rs", Some("old1"), Some("new2"))], true),
        vec![(false, true)]
    );
    // In commit view (`is_uncommitted = false`), different blobs do not show `changed_since_viewed`.
    assert_eq!(
        marks.flags_for(repo_a, [("a.rs", Some("old1"), Some("new2"))], false),
        vec![(false, false)]
    );

    // `None` blob slots unify with `Some("")`.
    marks.set(repo_a, "added.rs", None, Some("b1"), true);
    assert_eq!(
        marks.flags_for(repo_a, [("added.rs", Some(""), Some("b1"))], true),
        vec![(true, false)]
    );
    assert_eq!(
        marks.flags_for(repo_a, [("added.rs", None, Some("b2"))], true),
        vec![(false, true)]
    );

    // Commit-only marks do not flag uncommitted edits as `changed_since_viewed` until set on uncommitted.
    marks.set(repo_a, "commit_only.rs", Some("c0"), Some("c1"), false);
    assert_eq!(
        marks.flags_for(repo_a, [("commit_only.rs", Some("c0"), Some("c2"))], true),
        vec![(false, false)]
    );
    marks.set(repo_a, "commit_only.rs", Some("c0"), Some("c1"), true);
    assert_eq!(
        marks.flags_for(repo_a, [("commit_only.rs", Some("c0"), Some("c2"))], true),
        vec![(false, true)]
    );

    // Clearing removes exact and changed_since_viewed state.
    marks.clear(repo_a, "a.rs", Some("old1"), Some("new1"));
    assert_eq!(
        marks.flags_for(
            repo_a,
            [
                ("a.rs", Some("old1"), Some("new1")),
                ("a.rs", Some("old1"), Some("new2")),
            ],
            true,
        ),
        vec![(false, false), (false, false)]
    );
    marks.clear(repo_a, "added.rs", Some(""), Some("b1"));
    marks.clear(repo_a, "commit_only.rs", Some("c0"), Some("c1"));
    assert!(marks.by_checkout.lock().unwrap().is_empty());
}

#[test]
fn branch_target_matches_git_diff_and_tracks_viewed_marks() {
    let core = test_core();

    // 1. Unborn HEAD and isolated branch with no base return empty for Branch.
    let unborn_dir = tempfile::tempdir().unwrap();
    git(unborn_dir.path(), &["init", "-q", "-b", "main"]);
    git(unborn_dir.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(unborn_dir.path().join("u.txt"), "unborn\n").unwrap();
    assert!(
        changes_files(&core, unborn_dir.path(), &ChangesTarget::Branch)
            .unwrap()
            .files
            .is_empty()
    );

    let no_base_dir = tempfile::tempdir().unwrap();
    git(no_base_dir.path(), &["init", "-q", "-b", "topic"]);
    git(no_base_dir.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(no_base_dir.path().join("t.txt"), "topic\n").unwrap();
    commit_all(no_base_dir.path(), "only commit");
    assert!(
        changes_files(&core, no_base_dir.path(), &ChangesTarget::Branch)
            .unwrap()
            .files
            .is_empty()
    );

    // 2. Repository with origin/main and a linked branch worktree two commits ahead.
    let main_dir = tempfile::tempdir().unwrap();
    let main_root = main_dir.path();
    git(main_root, &["init", "-q", "-b", "main"]);
    git(main_root, &["config", "core.autocrlf", "false"]);
    std::fs::create_dir_all(main_root.join("sub")).unwrap();
    std::fs::write(main_root.join("keep.txt"), "keep\n").unwrap();
    std::fs::write(main_root.join("mod.txt"), "line1\nline2\n").unwrap();
    std::fs::write(main_root.join("del.txt"), "gone1\ngone2\n").unwrap();
    std::fs::write(
        main_root.join("old_name.txt"),
        "same1\nsame2\nsame3\nsame4\n",
    )
    .unwrap();
    std::fs::write(main_root.join("sub/nested.txt"), "n1\n").unwrap();
    let base_sha = commit_all(main_root, "initial main");
    git(
        main_root,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/repo.git",
        ],
    );
    git(
        main_root,
        &["update-ref", "refs/remotes/origin/main", &base_sha],
    );

    // Main checkout level with origin/main has 0 commits since base and empty Branch files.
    assert_eq!(changes_commits(&core, main_root).unwrap().total, 0);
    assert!(changes_files(&core, main_root, &ChangesTarget::Branch)
        .unwrap()
        .files
        .is_empty());

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_raw = wt_parent.path().join("feat-wt");
    git(
        main_root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/1141-m2",
            wt_raw.to_str().unwrap(),
            "origin/main",
        ],
    );
    let wt = wt_raw.canonicalize().unwrap();

    // Commit 1 on worktree: modify mod.txt, delete del.txt, add sub/added.txt.
    std::fs::write(wt.join("mod.txt"), "line1\nline2-c1\n").unwrap();
    git(&wt, &["rm", "-q", "del.txt"]);
    std::fs::write(wt.join("sub/added.txt"), "a1\na2\n").unwrap();
    commit_all(&wt, "feat commit 1");

    // Commit 2 on worktree: rename old_name.txt -> new_name.txt, modify sub/nested.txt.
    git(&wt, &["mv", "old_name.txt", "new_name.txt"]);
    std::fs::write(wt.join("sub/nested.txt"), "n1\nn2\n").unwrap();
    commit_all(&wt, "feat commit 2");

    // Add uncommitted working-tree edits (staged + unstaged + untracked) that must stay out of Branch.
    std::fs::write(wt.join("mod.txt"), "UNCOMMITTED OVERRIDE\n").unwrap();
    std::fs::write(wt.join("staged_only.txt"), "staged\n").unwrap();
    git(&wt, &["add", "staged_only.txt"]);
    std::fs::write(wt.join("untracked_only.txt"), "untracked\n").unwrap();

    let commits = changes_commits(&core, &wt).unwrap();
    assert_eq!(commits.branch.as_deref(), Some("feat/1141-m2"));
    assert_eq!(commits.base.as_deref(), Some("origin/main"));
    assert_eq!(commits.total, 2);

    let merge_base = git(&wt, &["merge-base", "HEAD", "origin/main"])
        .trim()
        .to_owned();
    let expected_numstat = parse_numstat_z(
        git(&wt, &["diff", "--numstat", "-M", "-z", &merge_base, "HEAD"]).as_bytes(),
    )
    .unwrap();

    let branch_files = changes_files(&core, &wt, &ChangesTarget::Branch).unwrap();
    assert_eq!(branch_files.files.len(), expected_numstat.len());
    for exp in &expected_numstat {
        let got = branch_files
            .files
            .iter()
            .find(|f| f.path == exp.path)
            .unwrap_or_else(|| panic!("missing {} in Branch target", exp.path));
        assert_eq!(got.counts, exp.counts);
        if let Some(old_path) = &exp.old_path {
            assert_eq!(
                got.status,
                FileStatus::Renamed {
                    from: old_path.clone()
                }
            );
        }
    }
    assert!(
        branch_files
            .files
            .iter()
            .all(|f| f.path != "staged_only.txt" && f.path != "untracked_only.txt"),
        "uncommitted files must stay out of Branch"
    );

    // Branch diff reads HEAD's committed bytes, ignoring uncommitted working-tree edits.
    let mod_diff = changes_diff(&core, &wt, &ChangesTarget::Branch, "mod.txt").unwrap();
    let mod_entry = branch_files
        .files
        .iter()
        .find(|f| f.path == "mod.txt")
        .unwrap();
    assert_diff_consistent(Some(mod_entry), &mod_diff);
    let DiffBody::Text { old, new, .. } = mod_diff.body else {
        panic!("expected Text for mod.txt");
    };
    assert_eq!(old.0, b"line1\nline2\n");
    assert_eq!(new.0, b"line1\nline2-c1\n");

    // Subfolder root lists only paths under sub/.
    let sub_branch = changes_files(&core, &wt.join("sub"), &ChangesTarget::Branch).unwrap();
    let sub_paths: Vec<&str> = sub_branch.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(sub_paths, vec!["added.txt", "nested.txt"]);

    // Clean up uncommitted working-tree scratch before viewed-mark commit/merge transitions.
    git(&wt, &["reset", "-q", "--hard", "HEAD"]);
    std::fs::remove_file(wt.join("untracked_only.txt")).unwrap();

    // 3. Viewed marks on Branch: watch client gets `changes/viewed`, new commit turns it changed_since_viewed.
    let mut rx_watch = core.events.subscribe();
    core.files.watch(77, wt.clone()).unwrap();

    let nested_entry = branch_files
        .files
        .iter()
        .find(|f| f.path == "sub/nested.txt")
        .unwrap();
    changes_set_viewed(
        &core,
        &wt,
        &ChangesTarget::Branch,
        "mod.txt",
        mod_entry.old_blob_id.as_deref(),
        mod_entry.new_blob_id.as_deref(),
        true,
    )
    .unwrap();
    changes_set_viewed(
        &core,
        &wt,
        &ChangesTarget::Branch,
        "sub/nested.txt",
        nested_entry.old_blob_id.as_deref(),
        nested_entry.new_blob_id.as_deref(),
        true,
    )
    .unwrap();

    let mut viewed_events = Vec::new();
    while let Ok(ev) = rx_watch.try_recv() {
        if ev.name == CHANGES_VIEWED_EVENT {
            viewed_events.push(serde_json::from_value::<ChangesViewed>(ev.payload).unwrap());
        }
    }
    assert_eq!(viewed_events.len(), 2);
    assert_eq!(viewed_events[0].path, "mod.txt");
    assert!(viewed_events[0].viewed);
    assert_eq!(viewed_events[1].path, "sub/nested.txt");
    assert!(viewed_events[1].viewed);

    let after_mark = changes_files(&core, &wt, &ChangesTarget::Branch).unwrap();
    assert_eq!(after_mark.totals.viewed, 2);
    let mod_marked = after_mark
        .files
        .iter()
        .find(|f| f.path == "mod.txt")
        .unwrap();
    assert!(mod_marked.viewed);
    assert!(!mod_marked.changed_since_viewed);

    // Commit 3 touches mod.txt -> mod.txt clears `viewed` and turns `changed_since_viewed = true`.
    std::fs::write(wt.join("mod.txt"), "line1\nline2-c3\n").unwrap();
    commit_all(&wt, "feat commit 3");

    let after_c3 = changes_files(&core, &wt, &ChangesTarget::Branch).unwrap();
    let mod_c3 = after_c3.files.iter().find(|f| f.path == "mod.txt").unwrap();
    assert!(!mod_c3.viewed);
    assert!(mod_c3.changed_since_viewed);
    let nested_c3 = after_c3
        .files
        .iter()
        .find(|f| f.path == "sub/nested.txt")
        .unwrap();
    assert!(nested_c3.viewed, "untouched file keeps its Branch mark");

    // 4. Merging advanced origin/main that touches sub/nested.txt moves the merge base,
    // clearing sub/nested.txt's viewed mark and marking it changed_since_viewed.
    std::fs::write(main_root.join("sub/nested.txt"), "n0-upstream\nn1\n").unwrap();
    std::fs::write(main_root.join("upstream_only.txt"), "upstream\n").unwrap();
    let main2 = commit_all(main_root, "upstream advance");
    git(
        main_root,
        &["update-ref", "refs/remotes/origin/main", &main2],
    );

    git(&wt, &["merge", "-q", "--no-edit", "origin/main"]);
    let merge_base_after = git(&wt, &["merge-base", "HEAD", "origin/main"])
        .trim()
        .to_owned();
    assert_eq!(merge_base_after, main2);

    let after_merge = changes_files(&core, &wt, &ChangesTarget::Branch).unwrap();
    assert!(
        after_merge
            .files
            .iter()
            .all(|f| f.path != "upstream_only.txt"),
        "base's own changes must not appear in Branch after merging base in"
    );
    let nested_after_merge = after_merge
        .files
        .iter()
        .find(|f| f.path == "sub/nested.txt")
        .unwrap();
    assert!(!nested_after_merge.viewed);
    assert!(nested_after_merge.changed_since_viewed);

    // 5. Detached HEAD keeps the same Branch diff against merge base.
    git(&wt, &["checkout", "-q", "--detach", "HEAD"]);
    let detached_branch = changes_files(&core, &wt, &ChangesTarget::Branch).unwrap();
    assert_eq!(detached_branch.files.len(), after_merge.files.len());

    core.files.client_gone(77);
}

#[test]
fn base_resolution_with_chosen_ref_handles_local_remote_upstream_deleted_tag_and_sha() {
    let core = test_core();
    let origin_bare = tempfile::tempdir().unwrap();
    let upstream_bare = tempfile::tempdir().unwrap();
    git(origin_bare.path(), &["init", "-q", "--bare", "-b", "main"]);
    git(
        upstream_bare.path(),
        &["init", "-q", "--bare", "-b", "main"],
    );

    let fixture = repo();
    let root = fixture.path();
    git(
        root,
        &[
            "remote",
            "add",
            "origin",
            origin_bare.path().to_str().unwrap(),
        ],
    );
    git(
        root,
        &[
            "remote",
            "add",
            "upstream",
            upstream_bare.path().to_str().unwrap(),
        ],
    );
    git(root, &["push", "-q", "-u", "origin", "main"]);
    git(root, &["push", "-q", "upstream", "main"]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/upstream/HEAD",
            "refs/remotes/upstream/main",
        ],
    );

    git(root, &["checkout", "-q", "-b", "feat/umbrella"]);
    std::fs::write(root.join("umbrella1.txt"), "u1\n").unwrap();
    commit_all(root, "umbrella 1");
    std::fs::write(root.join("umbrella2.txt"), "u2\n").unwrap();
    let umbrella_sha = commit_all(root, "umbrella 2");
    git(root, &["tag", "v1.0-umbrella"]);
    git(root, &["push", "-q", "origin", "feat/umbrella"]);
    git(root, &["push", "-q", "upstream", "feat/umbrella"]);

    git(root, &["checkout", "-q", "-b", "feat/child"]);
    git(root, &["push", "-q", "-u", "origin", "feat/child"]);
    for i in 1..=3 {
        std::fs::write(root.join(format!("child{i}.txt")), format!("c{i}\n")).unwrap();
        commit_all(root, &format!("child {i}"));
    }

    // None -> Auto (origin/main), 5 commits total.
    let auto = super::changes_commits(&core, root, None).unwrap();
    assert_eq!(auto.base.as_deref(), Some("origin/main"));
    assert_eq!(auto.auto_base.as_deref(), Some("origin/main"));
    assert!(!auto.base_missing);
    assert_eq!(auto.total, 5);

    // Local branch -> 3 commits, auto_base still reported as origin/main.
    let local = super::changes_commits(&core, root, Some("feat/umbrella")).unwrap();
    assert_eq!(local.base.as_deref(), Some("feat/umbrella"));
    assert_eq!(local.auto_base.as_deref(), Some("origin/main"));
    assert!(!local.base_missing);
    assert_eq!(local.total, 3);

    // Remote-tracking branch on origin.
    let origin_ref = super::changes_commits(&core, root, Some("origin/feat/umbrella")).unwrap();
    assert_eq!(origin_ref.base.as_deref(), Some("origin/feat/umbrella"));
    assert_eq!(origin_ref.auto_base.as_deref(), Some("origin/main"));
    assert!(!origin_ref.base_missing);
    assert_eq!(origin_ref.total, 3);

    // Remote-tracking branch on upstream remote.
    let upstream_ref = super::changes_commits(&core, root, Some("upstream/feat/umbrella")).unwrap();
    assert_eq!(upstream_ref.base.as_deref(), Some("upstream/feat/umbrella"));
    assert_eq!(upstream_ref.auto_base.as_deref(), Some("origin/main"));
    assert!(!upstream_ref.base_missing);
    assert_eq!(upstream_ref.total, 3);

    // Tag, commit SHA, revision suffix, and symref are all refused -> Auto with base_missing.
    for invalid in [
        "v1.0-umbrella",
        "refs/tags/v1.0-umbrella",
        umbrella_sha.as_str(),
        "feat/umbrella~1",
        "origin/HEAD",
        "refs/remotes/origin/HEAD",
    ] {
        let fallback = super::changes_commits(&core, root, Some(invalid)).unwrap();
        assert_eq!(fallback.base.as_deref(), Some("origin/main"), "{invalid}");
        assert_eq!(
            fallback.auto_base.as_deref(),
            Some("origin/main"),
            "{invalid}"
        );
        assert!(fallback.base_missing, "{invalid}");
        assert_eq!(fallback.total, 5, "{invalid}");
    }

    // `changes_branches` groups local and both remotes without `origin/HEAD` or `upstream/HEAD`,
    // and reports the checked-out branch's full canonical upstream ref.
    let branches = super::changes_branches(&core, root).unwrap();
    assert_eq!(branches.local, vec!["feat/child", "feat/umbrella", "main"]);
    assert_eq!(
        branches.upstream.as_deref(),
        Some("refs/remotes/origin/feat/child")
    );
    assert_eq!(branches.remotes.len(), 2);
    assert_eq!(branches.remotes[0].remote, "origin");
    assert_eq!(
        branches.remotes[0].branches,
        vec!["origin/feat/child", "origin/feat/umbrella", "origin/main"]
    );
    assert_eq!(branches.remotes[1].remote, "upstream");
    assert_eq!(
        branches.remotes[1].branches,
        vec!["upstream/feat/umbrella", "upstream/main"]
    );

    // Local upstream (`branch.<name>.remote = .`) reports `refs/heads/feat/umbrella`.
    git(root, &["branch", "--set-upstream-to=feat/umbrella"]);
    let local_up = super::changes_branches(&core, root).unwrap();
    assert_eq!(
        local_up.upstream.as_deref(),
        Some("refs/heads/feat/umbrella")
    );

    // Colliding short name: a local branch literally named `origin/main` at `feat/umbrella`
    // (3 commits behind HEAD) vs remote-tracking `refs/remotes/origin/main` (5 commits behind HEAD).
    git(root, &["branch", "origin/main", &umbrella_sha]);
    let local_colliding =
        super::changes_commits(&core, root, Some("refs/heads/origin/main")).unwrap();
    assert_eq!(local_colliding.base.as_deref(), Some("origin/main"));
    assert!(!local_colliding.base_missing);
    assert_eq!(local_colliding.total, 3);
    let local_colliding_files = super::changes_files(
        &core,
        root,
        &ChangesTarget::Branch,
        Some("refs/heads/origin/main"),
    )
    .unwrap();
    assert!(local_colliding_files
        .files
        .iter()
        .all(|f| !f.path.starts_with("umbrella")));

    let remote_colliding =
        super::changes_commits(&core, root, Some("refs/remotes/origin/main")).unwrap();
    assert_eq!(remote_colliding.base.as_deref(), Some("origin/main"));
    assert!(!remote_colliding.base_missing);
    assert_eq!(remote_colliding.total, 5);
    let remote_colliding_files = super::changes_files(
        &core,
        root,
        &ChangesTarget::Branch,
        Some("refs/remotes/origin/main"),
    )
    .unwrap();
    assert!(remote_colliding_files
        .files
        .iter()
        .any(|f| f.path == "umbrella1.txt"));

    // Deleting the selected local `refs/heads/origin/main` reports `base_missing = true`
    // instead of silently switching to the surviving `refs/remotes/origin/main` without notice.
    git(root, &["branch", "-D", "origin/main"]);
    let deleted_local_colliding =
        super::changes_commits(&core, root, Some("refs/heads/origin/main")).unwrap();
    assert!(deleted_local_colliding.base_missing);
    assert_eq!(deleted_local_colliding.base.as_deref(), Some("origin/main"));
    assert_eq!(deleted_local_colliding.total, 5);

    // Deleted local branch falls back to Auto with `base_missing = true`.
    git(root, &["branch", "-D", "feat/umbrella"]);
    let deleted = super::changes_commits(&core, root, Some("refs/heads/feat/umbrella")).unwrap();
    assert_eq!(deleted.base.as_deref(), Some("origin/main"));
    assert_eq!(deleted.auto_base.as_deref(), Some("origin/main"));
    assert!(deleted.base_missing);
    assert_eq!(deleted.total, 5);
}

#[test]
fn all_changes_against_chosen_base_in_umbrella_worktree_matches_git_diff_numstat() {
    use runner_core::protocol::api::{Request, Response};

    let core = test_core();
    let origin_bare = tempfile::tempdir().unwrap();
    git(origin_bare.path(), &["init", "-q", "--bare", "-b", "main"]);

    let fixture = repo();
    let root = fixture.path();
    git(
        root,
        &[
            "remote",
            "add",
            "origin",
            origin_bare.path().to_str().unwrap(),
        ],
    );
    git(root, &["push", "-q", "-u", "origin", "main"]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );

    // Umbrella two commits ahead of main.
    git(root, &["checkout", "-q", "-b", "feat/umbrella"]);
    std::fs::write(root.join("umbrella_only.txt"), "u1\nu2\n").unwrap();
    commit_all(root, "umbrella 1");
    std::fs::write(root.join("a.txt"), "a\numbrella edit\n").unwrap();
    commit_all(root, "umbrella 2");
    git(root, &["checkout", "-q", "main"]);

    // Worktree cut from the umbrella with three commits of its own.
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            ".worktrees/feat-child",
            "-b",
            "feat/child",
            "feat/umbrella",
        ],
    );
    let wt = root.join(".worktrees/feat-child");
    std::fs::write(wt.join("child1.txt"), "one\n").unwrap();
    commit_all(&wt, "child 1");
    std::fs::write(wt.join("a.txt"), "a\numbrella edit\nchild line\n").unwrap();
    commit_all(&wt, "child 2");
    std::fs::write(wt.join("child3.txt"), "three\nfour\n").unwrap();
    commit_all(&wt, "child 3");

    let commits = super::changes_commits(&core, &wt, Some("feat/umbrella")).unwrap();
    assert_eq!(commits.total, 3);
    assert_eq!(
        commits
            .commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        vec!["child 3", "child 2", "child 1"]
    );
    assert_eq!(commits.worktrees.len(), 2);

    let branch_files =
        super::changes_files(&core, &wt, &ChangesTarget::Branch, Some("feat/umbrella")).unwrap();
    let merge_base = git(&wt, &["merge-base", "HEAD", "feat/umbrella"])
        .trim()
        .to_owned();
    let numstat = git(&wt, &["diff", "--numstat", &merge_base, "HEAD"]);
    let expected: Vec<(String, u64, u64)> = numstat
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let mut parts = line.split('\t');
            let added = parts.next().unwrap().parse::<u64>().unwrap();
            let removed = parts.next().unwrap().parse::<u64>().unwrap();
            let path = parts.next().unwrap().to_owned();
            (path, added, removed)
        })
        .collect();
    let actual: Vec<(String, u64, u64)> = branch_files
        .files
        .iter()
        .map(|f| match f.counts {
            DiffCounts::Lines { added, removed } => (f.path.clone(), added, removed),
            DiffCounts::Binary => panic!("unexpected binary"),
        })
        .collect();
    assert_eq!(actual, expected);
    assert!(
        branch_files
            .files
            .iter()
            .all(|f| f.path != "umbrella_only.txt"),
        "umbrella-only file must not appear when comparing against umbrella"
    );

    // `changes_diff` against `feat/umbrella` sees only child's addition on `a.txt`.
    let diff = super::changes_diff(
        &core,
        &wt,
        &ChangesTarget::Branch,
        "a.txt",
        Some("feat/umbrella"),
        false,
    )
    .unwrap();
    assert_eq!(
        diff.counts,
        DiffCounts::Lines {
            added: 1,
            removed: 0
        }
    );

    // Protocol dispatch for `changes_branches`.
    let Response::changes_branches(Ok(dispatched_branches)) =
        crate::daemon::dispatch(&core, Request::changes_branches { root: wt.clone() })
    else {
        panic!("expected changes_branches Ok");
    };
    assert!(dispatched_branches
        .local
        .contains(&"feat/umbrella".to_owned()));
}

#[test]
fn image_diff_bytes_travel_only_when_asked_for_images_within_limit_across_targets() {
    let fixture = repo();
    let root = fixture.path();
    let core = test_core();

    let old_png = b"\x89PNG\r\n\x1a\n\x00old-png-bytes";
    let new_png = b"\x89PNG\r\n\x1a\n\x00new-png-bytes-v2";
    let deleted_png = b"\x89PNG\r\n\x1a\n\x00deleted-png";
    let mut renamed_png = b"\x89PNG\r\n\x1a\n\x00".to_vec();
    renamed_png.extend((0u8..240).cycle().take(240));
    let mut renamed_png_v2 = renamed_png.clone();
    renamed_png_v2.extend_from_slice(b"tail");
    let added_png = b"\x89PNG\r\n\x1a\n\x00added-png";
    let untracked_png = b"\x89PNG\r\n\x1a\n\x00untracked-png";
    let bin_old = b"\x00bin-old";
    let bin_new = b"\x00bin-new-v2";

    std::fs::write(root.join("shot.png"), old_png).unwrap();
    std::fs::write(root.join("gone.png"), deleted_png).unwrap();
    std::fs::write(root.join("before.png"), &renamed_png).unwrap();
    std::fs::write(root.join("data.bin"), bin_old).unwrap();
    commit_all(root, "add initial binaries");

    // Branch commit: modify shot.png, delete gone.png, rename before.png -> after.png, add added.png.
    git(root, &["checkout", "-q", "-b", "feat/images"]);
    std::fs::write(root.join("shot.png"), new_png).unwrap();
    std::fs::remove_file(root.join("gone.png")).unwrap();
    git(root, &["mv", "before.png", "after.png"]);
    std::fs::write(root.join("after.png"), &renamed_png_v2).unwrap();
    std::fs::write(root.join("added.png"), added_png).unwrap();
    std::fs::write(root.join("data.bin"), bin_new).unwrap();
    let commit_sha = commit_all(root, "update images");

    // Branch & Commit targets: bytes returned ONLY when want_bytes=true and ONLY for image extensions.
    for target in [ChangesTarget::Branch, ChangesTarget::Commit(commit_sha)] {
        let without =
            super::changes_diff(&core, root, &target, "shot.png", Some("main"), false).unwrap();
        assert_eq!(
            without.body,
            DiffBody::Binary {
                old_size: Some(old_png.len() as u64),
                new_size: Some(new_png.len() as u64),
                old: None,
                new: None,
            }
        );

        let with =
            super::changes_diff(&core, root, &target, "shot.png", Some("main"), true).unwrap();
        assert_eq!(
            with.body,
            DiffBody::Binary {
                old_size: Some(old_png.len() as u64),
                new_size: Some(new_png.len() as u64),
                old: Some(TerminalBytes(old_png.to_vec())),
                new: Some(TerminalBytes(new_png.to_vec())),
            }
        );

        // Non-image binary never returns bytes even when want_bytes=true.
        let non_image =
            super::changes_diff(&core, root, &target, "data.bin", Some("main"), true).unwrap();
        assert_eq!(
            non_image.body,
            DiffBody::Binary {
                old_size: Some(bin_old.len() as u64),
                new_size: Some(bin_new.len() as u64),
                old: None,
                new: None,
            }
        );

        // Added image: only `new` populated.
        let added =
            super::changes_diff(&core, root, &target, "added.png", Some("main"), true).unwrap();
        assert_eq!(
            added.body,
            DiffBody::Binary {
                old_size: None,
                new_size: Some(added_png.len() as u64),
                old: None,
                new: Some(TerminalBytes(added_png.to_vec())),
            }
        );

        // Deleted image: only `old` populated.
        let deleted =
            super::changes_diff(&core, root, &target, "gone.png", Some("main"), true).unwrap();
        assert_eq!(
            deleted.body,
            DiffBody::Binary {
                old_size: Some(deleted_png.len() as u64),
                new_size: None,
                old: Some(TerminalBytes(deleted_png.to_vec())),
                new: None,
            }
        );

        // Renamed image: both sides populated.
        let renamed =
            super::changes_diff(&core, root, &target, "after.png", Some("main"), true).unwrap();
        assert_eq!(
            renamed.status,
            FileStatus::Renamed {
                from: "before.png".into()
            }
        );
        assert_eq!(
            renamed.body,
            DiffBody::Binary {
                old_size: Some(renamed_png.len() as u64),
                new_size: Some(renamed_png_v2.len() as u64),
                old: Some(TerminalBytes(renamed_png.to_vec())),
                new: Some(TerminalBytes(renamed_png_v2.to_vec())),
            }
        );
    }

    // Uncommitted: modified, untracked, and over-10-MB image.
    let v3_png = b"\x89PNG\r\n\x1a\n\x00working-tree-v3";
    std::fs::write(root.join("shot.png"), v3_png).unwrap();
    std::fs::write(root.join("untracked.png"), untracked_png).unwrap();
    let mut huge_png = b"\x89PNG\r\n\x1a\n\x00".to_vec();
    huge_png.resize((MAX_READ_BYTES as usize) + 64, 0x55);
    std::fs::write(root.join("huge.png"), &huge_png).unwrap();

    let mod_uncommitted = super::changes_diff(
        &core,
        root,
        &ChangesTarget::Uncommitted,
        "shot.png",
        None,
        true,
    )
    .unwrap();
    assert_eq!(
        mod_uncommitted.body,
        DiffBody::Binary {
            old_size: Some(new_png.len() as u64),
            new_size: Some(v3_png.len() as u64),
            old: Some(TerminalBytes(new_png.to_vec())),
            new: Some(TerminalBytes(v3_png.to_vec())),
        }
    );

    let untracked = super::changes_diff(
        &core,
        root,
        &ChangesTarget::Uncommitted,
        "untracked.png",
        None,
        true,
    )
    .unwrap();
    assert_eq!(
        untracked.body,
        DiffBody::Binary {
            old_size: None,
            new_size: Some(untracked_png.len() as u64),
            old: None,
            new: Some(TerminalBytes(untracked_png.to_vec())),
        }
    );

    let over_limit = super::changes_diff(
        &core,
        root,
        &ChangesTarget::Uncommitted,
        "huge.png",
        None,
        true,
    )
    .unwrap();
    assert_eq!(
        over_limit.body,
        DiffBody::TooLarge {
            old_size: None,
            new_size: Some(huge_png.len() as u64),
        }
    );
}

use crate::files::git::{record_git_commands, RecordedGitCommand};

fn git_subcommand(cmd: &RecordedGitCommand) -> Option<&str> {
    let mut i = 0;
    while i < cmd.args.len() {
        let arg = cmd.args[i].as_str();
        if arg == "-c" || arg == "-C" {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(arg);
    }
    None
}

fn git_pathspecs(cmd: &RecordedGitCommand) -> Vec<&str> {
    let Some(pos) = cmd.args.iter().position(|arg| arg == "--") else {
        return Vec::new();
    };
    cmd.args[pos + 1..].iter().map(String::as_str).collect()
}

fn no_index_count(cmds: &[RecordedGitCommand]) -> usize {
    cmds.iter()
        .filter(|cmd| cmd.args.iter().any(|arg| arg == "--no-index"))
        .count()
}

fn hash_stdin_lines(cmd: &RecordedGitCommand) -> Vec<String> {
    let Some(stdin) = cmd.stdin.as_deref() else {
        return Vec::new();
    };
    String::from_utf8_lossy(stdin)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn uncommitted_crlf_list_and_preview_launch_counts_stay_constant_from_1_to_20_edits() {
    let core = test_core();

    for staged in [false, true] {
        let mode = if staged { "staged" } else { "unstaged" };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        for i in 0..20 {
            std::fs::write(
                root.join(format!("file_{i:02}.txt")),
                b"l1\nl2\nl3\nl4\nl5\n",
            )
            .unwrap();
        }
        commit_all(root, "initial lf files");

        git(root, &["config", "core.autocrlf", "true"]);
        std::fs::write(root.join("untracked_sibling.txt"), b"u1\r\nu2\r\n").unwrap();

        // 1 tracked CRLF edit + 1 untracked sibling.
        std::fs::write(
            root.join("file_00.txt"),
            b"l1\r\nl2\r\nEDITED 0\r\nl4\r\nl5\r\n",
        )
        .unwrap();
        if staged {
            git(root, &["add", "file_00.txt"]);
        }

        let (list_1, list_1_cmds) =
            record_git_commands(|| changes_files(&core, root, &ChangesTarget::Uncommitted));
        let list_1 = list_1.unwrap();
        let (diff_1, diff_1_cmds) = record_git_commands(|| {
            changes_diff(&core, root, &ChangesTarget::Uncommitted, "file_00.txt")
        });
        let diff_1 = diff_1.unwrap();

        // 20 tracked CRLF edits + 1 untracked sibling.
        for i in 1..20 {
            let name = format!("file_{i:02}.txt");
            std::fs::write(
                root.join(&name),
                format!("l1\r\nl2\r\nEDITED {i}\r\nl4\r\nl5\r\n"),
            )
            .unwrap();
            if staged {
                git(root, &["add", &name]);
            }
        }

        let (list_20, list_20_cmds) =
            record_git_commands(|| changes_files(&core, root, &ChangesTarget::Uncommitted));
        let list_20 = list_20.unwrap();
        let (diff_20, diff_20_cmds) = record_git_commands(|| {
            changes_diff(&core, root, &ChangesTarget::Uncommitted, "file_00.txt")
        });
        let diff_20 = diff_20.unwrap();

        assert_eq!(list_1.files.len(), 2, "{mode} list_1 len");
        assert_eq!(list_20.files.len(), 21, "{mode} list_20 len");
        let entry_1 = list_1
            .files
            .iter()
            .find(|f| f.path == "file_00.txt")
            .unwrap();
        let entry_20 = list_20
            .files
            .iter()
            .find(|f| f.path == "file_00.txt")
            .unwrap();
        assert_diff_consistent_with_eol(Some(entry_1), &diff_1, true);
        assert_diff_consistent_with_eol(Some(entry_20), &diff_20, true);

        assert_eq!(
            no_index_count(&list_1_cmds),
            0,
            "{mode} list_1 ran --no-index (total launches={})",
            list_1_cmds.len()
        );
        assert_eq!(
            no_index_count(&list_20_cmds),
            0,
            "{mode} list_20 ran --no-index (total launches={})",
            list_20_cmds.len()
        );
        assert_eq!(
            no_index_count(&diff_1_cmds),
            0,
            "{mode} diff_1 ran --no-index (total launches={})",
            diff_1_cmds.len()
        );
        assert_eq!(
            no_index_count(&diff_20_cmds),
            0,
            "{mode} diff_20 ran --no-index (total launches={})",
            diff_20_cmds.len()
        );
        assert_eq!(
            list_1_cmds.len(),
            list_20_cmds.len(),
            "{mode} list launches grew with edit count"
        );
        assert_eq!(
            diff_1_cmds.len(),
            diff_20_cmds.len(),
            "{mode} preview launches grew with edit count"
        );

        for (label, cmds) in [("diff_1", &diff_1_cmds), ("diff_20", &diff_20_cmds)] {
            let mut saw_diff = false;
            let mut saw_status = false;
            let mut saw_hash_batch = false;
            for cmd in cmds {
                match git_subcommand(cmd) {
                    Some("diff") => {
                        saw_diff = true;
                        assert_eq!(
                            git_pathspecs(cmd),
                            vec!["file_00.txt"],
                            "{mode} {label} git diff pathspecs: {:?}",
                            cmd.args
                        );
                    }
                    Some("status") => {
                        saw_status = true;
                        assert_eq!(
                            git_pathspecs(cmd),
                            vec!["file_00.txt"],
                            "{mode} {label} git status pathspecs: {:?}",
                            cmd.args
                        );
                    }
                    Some("hash-object") if cmd.args.iter().any(|a| a == "--stdin-paths") => {
                        saw_hash_batch = true;
                        assert_eq!(
                            hash_stdin_lines(cmd),
                            vec!["file_00.txt".to_owned()],
                            "{mode} {label} hash-object batch input: {:?}",
                            cmd.args
                        );
                    }
                    _ => {}
                }
            }
            assert!(saw_diff, "{mode} {label} should invoke git diff");
            assert!(saw_status, "{mode} {label} should invoke git status");
            assert!(
                saw_hash_batch,
                "{mode} {label} should invoke hash-object --stdin-paths"
            );
        }
    }
}

#[test]
fn crlf_five_line_edit_autocrlf_and_gitattributes_and_byte_normalization_edges() {
    let core = test_core();

    // Part 1: Five-line edit under both `core.autocrlf=true` and `.gitattributes` `text eol=crlf`
    // (with `core.autocrlf=false`).
    for use_gitattributes in [false, true] {
        let mode = if use_gitattributes {
            "text eol=crlf"
        } else {
            "autocrlf=true"
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        if use_gitattributes {
            std::fs::write(root.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
        }
        std::fs::write(root.join("five.txt"), b"l1\nl2\nl3\nl4\nl5\n").unwrap();
        commit_all(root, "initial five lines");

        if !use_gitattributes {
            git(root, &["config", "core.autocrlf", "true"]);
        }
        let working = b"l1\r\nl2\r\nTHREE\r\nl4\r\nl5\r\n";
        std::fs::write(root.join("five.txt"), working).unwrap();

        let (list, list_cmds) =
            record_git_commands(|| changes_files(&core, root, &ChangesTarget::Uncommitted));
        let list = list.unwrap();
        let (diff, diff_cmds) = record_git_commands(|| {
            changes_diff(&core, root, &ChangesTarget::Uncommitted, "five.txt")
        });
        let diff = diff.unwrap();

        assert_eq!(no_index_count(&list_cmds), 0, "{mode} list used --no-index");
        assert_eq!(
            no_index_count(&diff_cmds),
            0,
            "{mode} preview used --no-index"
        );

        let entry = list.files.iter().find(|f| f.path == "five.txt").unwrap();
        assert_eq!(
            entry.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 1,
            },
            "{mode} list counts"
        );
        assert_eq!(diff.counts, entry.counts, "{mode} preview counts");
        assert_diff_consistent_with_eol(Some(entry), &diff, true);

        let expected_hunks =
            parse_hunks(git(root, &["diff", "-U3", "HEAD", "--", "five.txt"]).as_bytes()).unwrap();
        let DiffBody::Text { old, new, hunks } = diff.body else {
            panic!("expected Text for five.txt ({mode})");
        };
        assert_eq!(old.0, b"l1\nl2\nl3\nl4\nl5\n");
        assert_eq!(new.0, working, "{mode} must preserve working CRLF bytes");
        assert_eq!(hunks, expected_hunks, "{mode} hunks must agree with git");

        changes_set_viewed(
            &core,
            root,
            &ChangesTarget::Uncommitted,
            "five.txt",
            entry.old_blob_id.as_deref(),
            entry.new_blob_id.as_deref(),
            true,
        )
        .unwrap();
        let commit_sha = commit_all(root, "commit five lines");
        let committed = changes_files(&core, root, &ChangesTarget::Commit(commit_sha)).unwrap();
        assert_eq!(committed.files.len(), 1);
        assert!(
            committed.files[0].viewed,
            "{mode} viewed mark must carry through commit"
        );
    }

    // Part 2: Byte normalization edge cases (unit + Git `text` attribute parity).
    let edge_cases: [(&str, &[u8], &[u8]); 5] = [
        ("mixed.txt", b"a\r\nb\nc\r\n", b"a\nb\nc\n"),
        ("lone_cr.txt", b"a\rb\r\nc\n", b"a\rb\nc\n"),
        ("double_cr.txt", b"a\r\r\nb\r\n", b"a\r\nb\n"),
        ("no_final_nl.txt", b"a\r\nb", b"a\nb"),
        ("trailing_cr.txt", b"a\r\nb\r", b"a\nb\r"),
    ];
    for (name, raw, expected) in edge_cases {
        let normalized = normalize_crlf_to_lf(raw);
        assert_eq!(
            normalized, expected,
            "normalize_crlf_to_lf failed for {name}"
        );
    }
    assert_ne!(
        normalize_crlf_to_lf(b"a\r\r\nb\r\n"),
        b"a\nb\n",
        "\\r\\r\\n must collapse only once to \\r\\n"
    );

    let edge_dir = tempfile::tempdir().unwrap();
    let eroot = edge_dir.path();
    git(eroot, &["init", "-q", "-b", "main"]);
    git(eroot, &["config", "core.autocrlf", "false"]);
    std::fs::write(eroot.join(".gitattributes"), "*.txt text\n").unwrap();
    for (name, _, _) in edge_cases {
        std::fs::write(eroot.join(name), b"seed\n").unwrap();
    }
    commit_all(eroot, "seed edge cases");

    let git_bin = core.files.git().unwrap();
    for (name, raw, expected) in edge_cases {
        let path = eroot.join(name);
        std::fs::write(&path, raw).unwrap();
        let filtered_oid = hash_single_working_path(&git_bin, eroot, name, false)
            .unwrap()
            .unwrap();
        let raw_oid = hash_single_working_path(&git_bin, eroot, name, true)
            .unwrap()
            .unwrap();
        assert_ne!(
            filtered_oid, raw_oid,
            "{name} raw vs filtered should differ"
        );
        assert_eq!(
            filtered_oid,
            git_blob_hash(expected),
            "{name} git filtered oid must match normalized blob hash"
        );
        assert!(
            working_file_matches_crlf_git_oid(&path, &filtered_oid),
            "{name} should match after CRLF normalization"
        );
    }

    // Non-40-hex-digit OIDs must be rejected before reading the file.
    let sample_path = eroot.join("mixed.txt");
    assert!(!working_file_matches_crlf_git_oid(
        &sample_path,
        &"a".repeat(64)
    ));
    assert!(!working_file_matches_crlf_git_oid(
        &sample_path,
        &"a".repeat(39)
    ));
    assert!(!working_file_matches_crlf_git_oid(
        &sample_path,
        &format!("{}g", "a".repeat(39))
    ));

    let (edge_list, edge_list_cmds) =
        record_git_commands(|| changes_files(&core, eroot, &ChangesTarget::Uncommitted));
    let edge_list = edge_list.unwrap();
    assert_eq!(no_index_count(&edge_list_cmds), 0);
    for (name, raw, _) in edge_cases {
        let entry = edge_list.files.iter().find(|f| f.path == name).unwrap();
        let (diff, diff_cmds) =
            record_git_commands(|| changes_diff(&core, eroot, &ChangesTarget::Uncommitted, name));
        let diff = diff.unwrap();
        assert_eq!(
            no_index_count(&diff_cmds),
            0,
            "{name} preview used --no-index"
        );
        assert_diff_consistent_with_eol(Some(entry), &diff, true);
        let DiffBody::Text { new, .. } = &diff.body else {
            panic!("expected Text for {name}");
        };
        assert_eq!(new.0, raw);
    }
}

#[test]
fn clean_filter_falls_back_while_unrelated_crlf_preview_never_invokes_filter() {
    let core = test_core();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    git(
        root,
        &[
            "config",
            "filter.countprefix.clean",
            "printf 'x\\n' >> .git/filter-count.log; printf 'header\\n'; cat",
        ],
    );
    std::fs::write(
        root.join(".gitattributes"),
        "*.filtered filter=countprefix\n",
    )
    .unwrap();
    std::fs::write(
        root.join("secret.filtered"),
        b"line1\nline2\nline3\nline4\nold\n",
    )
    .unwrap();
    std::fs::write(root.join("plain.txt"), b"l1\nl2\nl3\nl4\nl5\n").unwrap();
    commit_all(root, "initial filtered and plain");

    let counter_file = root.join(".git/filter-count.log");
    let read_filter_count = || -> usize {
        std::fs::read_to_string(&counter_file)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    };
    let clear_filter_count = || {
        let _ = std::fs::remove_file(&counter_file);
    };

    git(root, &["config", "core.autocrlf", "true"]);
    std::fs::write(
        root.join("secret.filtered"),
        b"line1\r\nline2\r\nline3\r\nline4\r\nnew\r\n",
    )
    .unwrap();
    std::fs::write(
        root.join("plain.txt"),
        b"l1\r\nl2\r\nEDITED\r\nl4\r\nl5\r\n",
    )
    .unwrap();

    clear_filter_count();
    let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
    let filtered_entry = list
        .files
        .iter()
        .find(|f| f.path == "secret.filtered")
        .unwrap();
    let plain_entry = list.files.iter().find(|f| f.path == "plain.txt").unwrap();

    clear_filter_count();
    let (filtered_diff, filtered_cmds) = record_git_commands(|| {
        changes_diff(&core, root, &ChangesTarget::Uncommitted, "secret.filtered")
    });
    let filtered_diff = filtered_diff.unwrap();
    assert!(
        read_filter_count() > 0,
        "clean filter must run when previewing secret.filtered"
    );
    assert!(
        no_index_count(&filtered_cmds) > 0,
        "clean-filtered preview must keep the neutral raw comparison fallback"
    );
    assert_eq!(
        filtered_entry.counts,
        DiffCounts::Lines {
            added: 1,
            removed: 2,
        }
    );
    assert_diff_consistent_with_eol(Some(filtered_entry), &filtered_diff, true);
    let DiffBody::Text {
        old: f_old,
        new: f_new,
        ..
    } = filtered_diff.body
    else {
        panic!("expected Text for secret.filtered");
    };
    assert_eq!(f_old.0, b"header\nline1\nline2\nline3\nline4\nold\n");
    assert_eq!(f_new.0, b"line1\r\nline2\r\nline3\r\nline4\r\nnew\r\n");

    // Clear the invocation counter, then preview the ordinary CRLF edit.
    clear_filter_count();
    let (plain_diff, plain_cmds) =
        record_git_commands(|| changes_diff(&core, root, &ChangesTarget::Uncommitted, "plain.txt"));
    let plain_diff = plain_diff.unwrap();

    assert_eq!(
        read_filter_count(),
        0,
        "previewing plain.txt must never invoke the unrelated clean filter"
    );
    assert_eq!(
        no_index_count(&plain_cmds),
        0,
        "previewing plain.txt must not run --no-index"
    );
    for cmd in &plain_cmds {
        assert!(
            cmd.args.iter().all(|a| !a.contains("secret.filtered")),
            "filtered path appeared in git args: {:?}",
            cmd.args
        );
        if let Some(stdin) = cmd.stdin.as_deref() {
            let stdin_text = String::from_utf8_lossy(stdin);
            assert!(
                !stdin_text.contains("secret.filtered"),
                "filtered path appeared in git stdin: {stdin_text:?}"
            );
        }
    }
    assert_eq!(
        plain_diff.counts,
        DiffCounts::Lines {
            added: 1,
            removed: 1,
        }
    );
    assert_diff_consistent_with_eol(Some(plain_entry), &plain_diff, true);
}

#[test]
fn oversized_crlf_edit_falls_back_without_failing_list_and_returns_too_large() {
    use runner_core::protocol::files::MAX_READ_BYTES;

    let core = test_core();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("big.txt"), b"seed1\nseed2\n").unwrap();
    commit_all(root, "seed small lf");

    git(root, &["config", "core.autocrlf", "true"]);
    let line = format!("{}\r\n", "x".repeat(254));
    let line_count = (MAX_READ_BYTES as usize / line.len()) + 8;
    let mut big = Vec::with_capacity(line_count * line.len() + 16);
    big.extend_from_slice(b"seed1\r\n");
    for _ in 0..line_count {
        big.extend_from_slice(line.as_bytes());
    }
    assert!(big.len() as u64 > MAX_READ_BYTES);
    std::fs::write(root.join("big.txt"), &big).unwrap();

    let git_bin = core.files.git().unwrap();
    let filtered_oid = hash_single_working_path(&git_bin, root, "big.txt", false)
        .unwrap()
        .unwrap();
    let raw_oid = hash_single_working_path(&git_bin, root, "big.txt", true)
        .unwrap()
        .unwrap();
    assert_ne!(filtered_oid, raw_oid);
    assert!(!working_file_matches_crlf_git_oid(
        &root.join("big.txt"),
        &filtered_oid
    ));

    let (list, list_cmds) =
        record_git_commands(|| changes_files(&core, root, &ChangesTarget::Uncommitted));
    let list = list.unwrap();
    assert_eq!(
        no_index_count(&list_cmds),
        1,
        "oversized CRLF edit should fall back to neutral raw comparison"
    );
    let entry = list.files.iter().find(|f| f.path == "big.txt").unwrap();
    assert_eq!(entry.status, FileStatus::Modified);
    assert_eq!(
        entry.counts,
        DiffCounts::Lines {
            added: line_count as u64,
            removed: 1,
        }
    );

    let diff = changes_diff(&core, root, &ChangesTarget::Uncommitted, "big.txt").unwrap();
    assert_eq!(diff.status, entry.status);
    assert_eq!(diff.old_blob_id, entry.old_blob_id);
    assert_eq!(diff.new_blob_id, entry.new_blob_id);
    assert_eq!(diff.counts, entry.counts);
    assert_eq!(
        diff.body,
        DiffBody::TooLarge {
            old_size: Some(12),
            new_size: Some(big.len() as u64),
        }
    );
}

fn assert_preview_matches_list(
    core: &AppCore,
    root: &Path,
    list: &ChangesFiles,
    path: &str,
) -> Option<ChangesDiff> {
    match list.files.iter().find(|f| f.path == path) {
        Some(entry) => {
            let diff = changes_diff(core, root, &ChangesTarget::Uncommitted, path)
                .unwrap_or_else(|e| panic!("expected preview for listed {path:?}: {e}"));
            assert_eq!(diff.path, entry.path, "path mismatch for {path:?}");
            assert_eq!(diff.status, entry.status, "status mismatch for {path:?}");
            assert_eq!(
                diff.old_blob_id, entry.old_blob_id,
                "old_blob_id mismatch for {path:?}"
            );
            assert_eq!(
                diff.new_blob_id, entry.new_blob_id,
                "new_blob_id mismatch for {path:?}"
            );
            assert_eq!(diff.counts, entry.counts, "counts mismatch for {path:?}");
            Some(diff)
        }
        None => {
            let err = changes_diff(core, root, &ChangesTarget::Uncommitted, path)
                .expect_err(&format!("expected no-changes error for unlisted {path:?}"));
            let msg = err.to_string();
            assert!(
                msg.contains(&format!("{path:?} has no changes in target")),
                "unexpected error for {path:?}: {msg}"
            );
            None
        }
    }
}

#[test]
fn uncommitted_preview_matches_list_across_renames_deletions_conflicts_subfolders_and_literals() {
    let core = test_core();

    // 1. Verbatim rename, edited rename, and recreating the rename source as untracked.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        let original = (1..=20).map(|i| format!("line {i}\n")).collect::<String>();
        std::fs::write(root.join("a.txt"), &original).unwrap();
        std::fs::write(root.join("unchanged.txt"), "still same\n").unwrap();
        commit_all(root, "initial");

        // Verbatim rename: a.txt -> b.txt.
        git(root, &["mv", "a.txt", "b.txt"]);
        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let dest = assert_preview_matches_list(&core, root, &list, "b.txt").unwrap();
        assert_eq!(
            dest.status,
            FileStatus::Renamed {
                from: "a.txt".into()
            }
        );
        assert_eq!(
            dest.counts,
            DiffCounts::Lines {
                added: 0,
                removed: 0
            }
        );
        assert_diff_consistent(None, &dest);
        let DiffBody::Text { hunks, .. } = &dest.body else {
            panic!("expected Text for verbatim rename");
        };
        assert!(hunks.is_empty());
        assert!(assert_preview_matches_list(&core, root, &list, "a.txt").is_none());
        assert!(assert_preview_matches_list(&core, root, &list, "unchanged.txt").is_none());
        assert!(assert_preview_matches_list(&core, root, &list, "missing.txt").is_none());

        // Edited rename that retains rename detection.
        let edited = original.replace("line 10\n", "line TEN\n");
        std::fs::write(root.join("b.txt"), &edited).unwrap();
        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let dest = assert_preview_matches_list(&core, root, &list, "b.txt").unwrap();
        assert_eq!(
            dest.status,
            FileStatus::Renamed {
                from: "a.txt".into()
            }
        );
        assert_eq!(
            dest.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 1
            }
        );
        assert_diff_consistent(None, &dest);
        let DiffBody::Text { hunks, .. } = &dest.body else {
            panic!("expected Text for edited rename");
        };
        assert_eq!(hunks.len(), 1);
        assert!(assert_preview_matches_list(&core, root, &list, "a.txt").is_none());

        // Recreate source a.txt as untracked with different bytes.
        std::fs::write(root.join("a.txt"), "brand new\ncontent\n").unwrap();
        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let src = assert_preview_matches_list(&core, root, &list, "a.txt").unwrap();
        assert_eq!(src.status, FileStatus::Untracked);
        assert_eq!(src.old_blob_id, None);
        assert!(src.new_blob_id.is_some());
        assert_diff_consistent(None, &src);
        let dest = assert_preview_matches_list(&core, root, &list, "b.txt").unwrap();
        assert_eq!(
            dest.status,
            FileStatus::Renamed {
                from: "a.txt".into()
            }
        );

        // Recreate source a.txt as untracked with the original contents.
        std::fs::write(root.join("a.txt"), &original).unwrap();
        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let src = assert_preview_matches_list(&core, root, &list, "a.txt").unwrap();
        assert_eq!(src.status, FileStatus::Untracked);
        assert_eq!(src.old_blob_id, None);
        assert!(src.new_blob_id.is_some());
        assert_diff_consistent(None, &src);
    }

    // 2. Staged deletion + edited replacement; `git rm --cached` with CRLF content matching HEAD.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("gone.txt"), b"old1\nold2\n").unwrap();
        std::fs::write(root.join("cached_crlf.txt"), b"same1\nsame2\n").unwrap();
        commit_all(root, "initial");

        git(root, &["config", "core.autocrlf", "true"]);
        git(root, &["rm", "-q", "gone.txt"]);
        std::fs::write(root.join("gone.txt"), b"old1\r\nnew2\r\nnew3\r\n").unwrap();

        std::fs::write(root.join("cached_crlf.txt"), b"same1\r\nsame2\r\n").unwrap();
        git(root, &["rm", "--cached", "-q", "cached_crlf.txt"]);

        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let gone = assert_preview_matches_list(&core, root, &list, "gone.txt").unwrap();
        assert_eq!(gone.status, FileStatus::Modified);
        assert_eq!(
            gone.counts,
            DiffCounts::Lines {
                added: 2,
                removed: 1
            }
        );
        assert_diff_consistent_with_eol(None, &gone, true);
        assert!(assert_preview_matches_list(&core, root, &list, "cached_crlf.txt").is_none());
    }

    // 3. Subfolder `sub/` as root: move in, move out (+ recreate with edits), move within.
    {
        let body = (1..=16).map(|i| format!("row {i}\n")).collect::<String>();

        // 3a. Move into `sub/`.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("outside.txt"), &body).unwrap();
        std::fs::write(root.join("sub/keep.txt"), "keep\n").unwrap();
        commit_all(root, "init");

        git(root, &["mv", "outside.txt", "sub/moved_in.txt"]);
        let sub = root.join("sub");
        let list = changes_files(&core, &sub, &ChangesTarget::Uncommitted).unwrap();
        let moved_in = assert_preview_matches_list(&core, &sub, &list, "moved_in.txt").unwrap();
        assert_eq!(moved_in.status, FileStatus::Added);
        assert_diff_consistent(None, &moved_in);

        // 3b. Move out of `sub/`, then recreate with edits.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/leaving.txt"), &body).unwrap();
        std::fs::write(root.join("sub/keep.txt"), "keep\n").unwrap();
        commit_all(root, "init");

        git(root, &["mv", "sub/leaving.txt", "outside_dest.txt"]);
        let sub = root.join("sub");
        let list = changes_files(&core, &sub, &ChangesTarget::Uncommitted).unwrap();
        let leaving = assert_preview_matches_list(&core, &sub, &list, "leaving.txt").unwrap();
        assert_eq!(leaving.status, FileStatus::Deleted);
        assert_eq!(leaving.new_blob_id, None);

        std::fs::write(
            root.join("sub/leaving.txt"),
            body.replace("row 8\n", "row EIGHT\n"),
        )
        .unwrap();
        let list = changes_files(&core, &sub, &ChangesTarget::Uncommitted).unwrap();
        let recreated = assert_preview_matches_list(&core, &sub, &list, "leaving.txt").unwrap();
        assert_eq!(recreated.status, FileStatus::Modified);
        assert_eq!(
            recreated.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 1
            }
        );
        assert_diff_consistent(None, &recreated);

        // 3c. Move within `sub/` (`sub/a.txt` -> `sub/b.txt`), plus scoped preview check from `sub/`.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), &body).unwrap();
        std::fs::write(root.join("sub/plain.txt"), "p1\np2\n").unwrap();
        commit_all(root, "init");

        git(root, &["mv", "sub/a.txt", "sub/b.txt"]);
        std::fs::write(
            root.join("sub/b.txt"),
            body.replace("row 5\n", "row FIVE\n"),
        )
        .unwrap();
        std::fs::write(root.join("sub/plain.txt"), "p1\np2-edit\n").unwrap();

        let sub = root.join("sub");
        let list = changes_files(&core, &sub, &ChangesTarget::Uncommitted).unwrap();
        let renamed = assert_preview_matches_list(&core, &sub, &list, "b.txt").unwrap();
        assert_eq!(
            renamed.status,
            FileStatus::Renamed {
                from: "a.txt".into()
            }
        );
        assert_eq!(
            renamed.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 1
            }
        );
        assert_diff_consistent(None, &renamed);
        assert!(assert_preview_matches_list(&core, &sub, &list, "a.txt").is_none());

        let (plain_diff, plain_cmds) = record_git_commands(|| {
            changes_diff(&core, &sub, &ChangesTarget::Uncommitted, "plain.txt")
        });
        let plain_diff = plain_diff.unwrap();
        assert_eq!(plain_diff.status, FileStatus::Modified);
        for cmd in &plain_cmds {
            if git_subcommand(cmd) == Some("hash-object")
                && cmd.args.iter().any(|a| a == "--stdin-paths")
            {
                assert_eq!(hash_stdin_lines(cmd), vec!["sub/plain.txt".to_owned()]);
            }
            if git_subcommand(cmd) == Some("status") {
                assert_eq!(git_pathspecs(cmd), vec!["plain.txt"]);
            }
        }
    }

    // 4. Untracked, conflicted (unmerged), literal `[a].txt` alongside `a.txt`, and directory name.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("conflict.txt"), "base\n").unwrap();
        std::fs::write(root.join("a.txt"), "a-old\n").unwrap();
        std::fs::write(root.join("[a].txt"), "lit-old\n").unwrap();
        std::fs::write(root.join("sub/nested.txt"), "n1\n").unwrap();
        commit_all(root, "base");

        git(root, &["checkout", "-q", "-b", "side"]);
        std::fs::write(root.join("conflict.txt"), "theirs\n").unwrap();
        let side_sha = commit_all(root, "side");
        git(root, &["checkout", "-q", "main"]);
        std::fs::write(root.join("conflict.txt"), "ours\n").unwrap();
        commit_all(root, "ours");
        let merge = std::process::Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Runner",
                "-c",
                "user.email=runner@example.com",
                "-c",
                "commit.gpgsign=false",
                "merge",
                "--no-edit",
                &side_sha,
            ])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(!merge.status.success());

        std::fs::write(root.join("a.txt"), "a-new-1\na-new-2\n").unwrap();
        std::fs::write(root.join("[a].txt"), "lit-new\n").unwrap();
        std::fs::write(root.join("sub/nested.txt"), "n1\nn2\n").unwrap();
        std::fs::create_dir_all(root.join("newdir")).unwrap();
        std::fs::write(root.join("newdir/untracked.txt"), "u1\nu2\n").unwrap();

        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();

        let conflict = assert_preview_matches_list(&core, root, &list, "conflict.txt").unwrap();
        assert_eq!(conflict.status, FileStatus::Unmerged);
        assert!(conflict.conflicted);
        assert_diff_consistent(None, &conflict);

        let untracked =
            assert_preview_matches_list(&core, root, &list, "newdir/untracked.txt").unwrap();
        assert_eq!(untracked.status, FileStatus::Untracked);
        assert_eq!(untracked.old_blob_id, None);
        assert_diff_consistent(None, &untracked);

        let (literal, literal_cmds) = record_git_commands(|| {
            changes_diff(&core, root, &ChangesTarget::Uncommitted, "[a].txt")
        });
        let literal = literal.unwrap();
        let literal_entry = list.files.iter().find(|f| f.path == "[a].txt").unwrap();
        assert_eq!(literal.status, literal_entry.status);
        assert_eq!(literal.old_blob_id, literal_entry.old_blob_id);
        assert_eq!(literal.new_blob_id, literal_entry.new_blob_id);
        assert_eq!(literal.counts, literal_entry.counts);
        assert_diff_consistent(Some(literal_entry), &literal);
        let DiffBody::Text { old, new, .. } = literal.body else {
            panic!("expected Text for [a].txt");
        };
        assert_eq!(old.0, b"lit-old\n");
        assert_eq!(new.0, b"lit-new\n");
        for cmd in &literal_cmds {
            match git_subcommand(cmd) {
                Some("diff") | Some("status") => {
                    assert_eq!(git_pathspecs(cmd), vec!["[a].txt"]);
                }
                Some("hash-object") if cmd.args.iter().any(|a| a == "--stdin-paths") => {
                    assert_eq!(hash_stdin_lines(cmd), vec!["[a].txt".to_owned()]);
                }
                _ => {}
            }
        }

        // Passing a directory path that has modified children inside must still return no-changes.
        assert!(assert_preview_matches_list(&core, root, &list, "sub").is_none());
        assert!(assert_preview_matches_list(&core, root, &list, "newdir").is_none());
    }

    // 5. Unborn repository: staged Added and untracked files match list with zero rename lookups.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("staged.txt"), "s1\ns2\n").unwrap();
        git(root, &["add", "staged.txt"]);
        std::fs::write(root.join("untracked.txt"), "u1\n").unwrap();

        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let (staged_diff, staged_cmds) = record_git_commands(|| {
            changes_diff(&core, root, &ChangesTarget::Uncommitted, "staged.txt")
        });
        let staged_diff = staged_diff.unwrap();
        let staged_entry = list.files.iter().find(|f| f.path == "staged.txt").unwrap();
        assert_eq!(staged_diff.status, FileStatus::Added);
        assert_eq!(staged_diff.old_blob_id, staged_entry.old_blob_id);
        assert_eq!(staged_diff.new_blob_id, staged_entry.new_blob_id);
        assert_eq!(staged_diff.counts, staged_entry.counts);
        assert_diff_consistent(Some(staged_entry), &staged_diff);
        assert!(
            staged_cmds
                .iter()
                .all(|cmd| !cmd.args.iter().any(|a| a == "--diff-filter=R")),
            "unborn repo must not run rename lookup"
        );

        let untracked_diff =
            assert_preview_matches_list(&core, root, &list, "untracked.txt").unwrap();
        assert_eq!(untracked_diff.status, FileStatus::Added);
        assert_diff_consistent(None, &untracked_diff);
    }
}

#[test]
fn uncommitted_preview_rename_over_deleted_directory_matches_list_and_hunks() {
    let core = test_core();
    let lines: Vec<String> = (0..50).map(|i| format!("line {i}\n")).collect();
    let example_body: String = lines.concat();
    let mut base_lines = lines.clone();
    base_lines[1] = "different\n".to_owned();
    let config_base_body: String = base_lines.concat();

    // 1. Verbatim and edited rename of `example` -> `config` while `config/base` (97% similar) is deleted.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::write(root.join("example"), &example_body).unwrap();
        std::fs::write(root.join("config/base"), &config_base_body).unwrap();
        commit_all(root, "initial");

        git(root, &["rm", "-q", "config/base"]);
        git(root, &["mv", "example", "config"]);

        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let config_entry = list.files.iter().find(|f| f.path == "config").unwrap();
        assert_eq!(
            config_entry.status,
            FileStatus::Renamed {
                from: "example".into()
            }
        );
        assert_eq!(
            config_entry.counts,
            DiffCounts::Lines {
                added: 0,
                removed: 0
            }
        );

        let config_diff = assert_preview_matches_list(&core, root, &list, "config").unwrap();
        assert_diff_consistent(Some(config_entry), &config_diff);
        let DiffBody::Text { hunks, .. } = &config_diff.body else {
            panic!("expected Text for renamed config");
        };
        assert!(
            hunks.is_empty(),
            "verbatim rename hunks must exclude deleted child config/base: {hunks:?}"
        );

        let deleted_child = assert_preview_matches_list(&core, root, &list, "config/base").unwrap();
        assert_eq!(deleted_child.status, FileStatus::Deleted);
        assert_eq!(
            deleted_child.counts,
            DiffCounts::Lines {
                added: 0,
                removed: 50
            }
        );
        assert_diff_consistent(None, &deleted_child);
        assert!(assert_preview_matches_list(&core, root, &list, "example").is_none());

        // Edit line 33 in `config`: list and preview must both report +1/-1 against `example`
        // with a single edit hunk (not +2/-2 against `config/base` and no 50-line deletion hunk).
        let mut edited_lines = lines.clone();
        edited_lines[33] = "line 33 edited\n".to_owned();
        std::fs::write(root.join("config"), edited_lines.concat()).unwrap();

        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();
        let config_entry = list.files.iter().find(|f| f.path == "config").unwrap();
        assert_eq!(
            config_entry.status,
            FileStatus::Renamed {
                from: "example".into()
            }
        );
        assert_eq!(
            config_entry.counts,
            DiffCounts::Lines {
                added: 1,
                removed: 1
            }
        );

        let config_diff = assert_preview_matches_list(&core, root, &list, "config").unwrap();
        assert_diff_consistent(Some(config_entry), &config_diff);
        let DiffBody::Text { old, new, hunks } = &config_diff.body else {
            panic!("expected Text for edited renamed config");
        };
        assert_eq!(old.0, example_body.as_bytes());
        assert_eq!(new.0, edited_lines.concat().as_bytes());
        assert_eq!(hunks.len(), 1);
        assert_eq!(
            hunks[0].ops,
            vec![
                DiffOp::Context { count: 3 },
                DiffOp::Removed { count: 1 },
                DiffOp::Added { count: 1 },
                DiffOp::Context { count: 3 },
            ]
        );
    }

    // 2. Non-rename file replacing deleted directory (`Added config` + `Deleted config/base`),
    // and directory replacing deleted file (`Deleted example` + `Added example/bar`).
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::write(root.join("config/base"), &config_base_body).unwrap();
        std::fs::write(root.join("example"), &example_body).unwrap();
        commit_all(root, "initial");

        git(root, &["rm", "-q", "config/base"]);
        std::fs::write(root.join("config"), "brand new\nfile\n").unwrap();
        git(root, &["add", "config"]);

        git(root, &["rm", "-q", "example"]);
        std::fs::create_dir_all(root.join("example")).unwrap();
        std::fs::write(root.join("example/bar"), "new child\n").unwrap();
        git(root, &["add", "example/bar"]);

        let list = changes_files(&core, root, &ChangesTarget::Uncommitted).unwrap();

        let added = assert_preview_matches_list(&core, root, &list, "config").unwrap();
        assert_eq!(added.status, FileStatus::Added);
        assert_eq!(
            added.counts,
            DiffCounts::Lines {
                added: 2,
                removed: 0
            }
        );
        assert_diff_consistent(None, &added);

        let deleted = assert_preview_matches_list(&core, root, &list, "example").unwrap();
        assert_eq!(deleted.status, FileStatus::Deleted);
        assert_eq!(
            deleted.counts,
            DiffCounts::Lines {
                added: 0,
                removed: 50
            }
        );
        assert_diff_consistent(None, &deleted);
    }
}

fn repo_with_origin(branch_name: &str) -> (tempfile::TempDir, tempfile::TempDir) {
    let bare = tempfile::tempdir().unwrap();
    git(bare.path(), &["init", "--bare", "-q", "-b", branch_name]);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", branch_name]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "user.name", "Test User"]);
    git(root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("base.txt"), "base\n").unwrap();
    commit_all(root, "initial");
    git(
        root,
        &["remote", "add", "origin", bare.path().to_str().unwrap()],
    );
    git(root, &["push", "-q", "-u", "origin", branch_name]);
    (bare, dir)
}

fn fast_import_commits(root: &Path, branch: &str, parent_sha: &str, count: usize) -> String {
    use std::io::Write;
    let mut script = String::new();
    for i in 1..=count {
        let mark = i;
        let msg = format!("commit {i}");
        script.push_str(&format!(
            "commit refs/heads/{branch}\n\
             mark :{mark}\n\
             author Test User <test@example.com> {} +0000\n\
             committer Test User <test@example.com> {} +0000\n\
             data {}\n{msg}\n",
            1700000000 + i,
            1700000000 + i,
            msg.len(),
        ));
        if i == 1 {
            script.push_str(&format!("from {parent_sha}\n"));
        } else {
            script.push_str(&format!("from :{}\n", i - 1));
        }
        let body = format!("v{i}\n");
        script.push_str(&format!(
            "M 100644 inline counter.txt\ndata {}\n{body}\n",
            body.len()
        ));
    }
    let mut child = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["fast-import", "--quiet"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git fast-import failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    git(root, &["reset", "--hard", "-q", branch]);
    git(root, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn subcommand_count(cmds: &[RecordedGitCommand], sub: &str) -> usize {
    cmds.iter()
        .filter(|cmd| git_subcommand(cmd) == Some(sub))
        .count()
}

/// Older Git (< 2.36, such as Linux CI containers) rejects `worktree list --porcelain -z`
/// once on a fresh `FilesService` before caching the `--porcelain` fallback.
fn worktree_z_fallback_spawns(cmds: &[RecordedGitCommand]) -> usize {
    let tried_z = cmds.iter().any(|cmd| {
        let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        args.ends_with(&["worktree", "list", "--porcelain", "-z"])
    });
    let fell_back = cmds.iter().any(|cmd| {
        let args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        args.ends_with(&["worktree", "list", "--porcelain"])
    });
    usize::from(tried_z && fell_back)
}

#[test]
fn changes_commits_on_main_level_with_origin_main_bounds_git_spawns() {
    let core = test_core();
    let (_bare, dir) = repo_with_origin("main");
    let root = dir.path();
    let expected_short = git(root, &["rev-parse", "--short", "HEAD"])
        .trim()
        .to_owned();

    let (result, cmds) = record_git_commands(|| changes_commits(&core, root));
    let commits = result.unwrap();

    assert_eq!(commits.branch.as_deref(), Some("main"));
    assert_eq!(
        commits.head_commit.as_deref(),
        Some(expected_short.as_str())
    );
    assert_eq!(commits.base.as_deref(), Some("origin/main"));
    assert_eq!(commits.auto_base.as_deref(), Some("origin/main"));
    assert!(!commits.base_missing);
    assert!(commits.commits.is_empty());
    assert_eq!(commits.total, 0);

    let z_fallback = worktree_z_fallback_spawns(&cmds);
    assert!(
        cmds.len() <= 3 + z_fallback,
        "expected <= {} git spawns on level main, got {}: {cmds:#?}",
        3 + z_fallback,
        cmds.len()
    );
    if z_fallback > 0 {
        let (repeat_res, repeat_cmds) = record_git_commands(|| changes_commits(&core, root));
        assert_eq!(repeat_res.unwrap().total, 0);
        assert_eq!(worktree_z_fallback_spawns(&repeat_cmds), 0);
        assert!(
            repeat_cmds.len() <= 3,
            "expected <= 3 git spawns after worktree -z fallback cached, got {}: {repeat_cmds:#?}",
            repeat_cmds.len()
        );
    }
    assert_eq!(subcommand_count(&cmds, "symbolic-ref"), 0, "{cmds:#?}");
    assert_eq!(subcommand_count(&cmds, "merge-base"), 0, "{cmds:#?}");
    assert_eq!(subcommand_count(&cmds, "rev-list"), 0, "{cmds:#?}");
    assert_eq!(subcommand_count(&cmds, "log"), 0, "{cmds:#?}");
    assert_eq!(subcommand_count(&cmds, "remote"), 0, "{cmds:#?}");
    assert!(
        !cmds.iter().any(|c| {
            c.args
                .iter()
                .any(|a| a == "HEAD^{commit}" || a == "--short")
        }),
        "must not spawn HEAD^{{commit}} or --short on level main: {cmds:#?}"
    );
}

#[test]
fn changes_commits_on_feature_branch_bounds_spawns_and_handles_max_commits_boundary() {
    let core = test_core();
    let (_bare, dir) = repo_with_origin("main");
    let root = dir.path();
    let base_sha = git(root, &["rev-parse", "HEAD"]).trim().to_owned();
    git(root, &["checkout", "-q", "-b", "feat/ahead"]);

    // 3 commits ahead of origin/main -> <= 5 git spawns, 0 rev-list, 0 remote, 0 --short.
    for i in 1..=3 {
        std::fs::write(root.join(format!("f{i}.txt")), format!("line {i}\n")).unwrap();
        commit_all(root, &format!("feat {i}"));
    }
    let (res, cmds) = record_git_commands(|| changes_commits(&core, root));
    let commits = res.unwrap();
    assert_eq!(commits.branch.as_deref(), Some("feat/ahead"));
    assert_eq!(commits.base.as_deref(), Some("origin/main"));
    assert_eq!(commits.commits.len(), 3);
    assert_eq!(commits.total, 3);
    assert_eq!(
        commits.head_commit,
        Some(commits.commits[0].short_id.clone())
    );
    let z_fallback = worktree_z_fallback_spawns(&cmds);
    assert!(
        cmds.len() <= 5 + z_fallback,
        "expected <= {} git spawns on feature branch, got {}: {cmds:#?}",
        5 + z_fallback,
        cmds.len()
    );
    if z_fallback > 0 {
        let (repeat_res, repeat_cmds) = record_git_commands(|| changes_commits(&core, root));
        assert_eq!(repeat_res.unwrap().total, 3);
        assert_eq!(worktree_z_fallback_spawns(&repeat_cmds), 0);
        assert!(
            repeat_cmds.len() <= 5,
            "expected <= 5 git spawns after worktree -z fallback cached, got {}: {repeat_cmds:#?}",
            repeat_cmds.len()
        );
    }
    assert_eq!(subcommand_count(&cmds, "rev-list"), 0, "{cmds:#?}");
    assert_eq!(subcommand_count(&cmds, "remote"), 0, "{cmds:#?}");
    assert!(
        !cmds.iter().any(|c| c.args.iter().any(|a| a == "--short")),
        "head_short must come from commits[0]: {cmds:#?}"
    );

    // Exactly MAX_COMMITS (200) commits -> 0 rev-list --count spawns.
    git(root, &["checkout", "-q", "-b", "feat/exact-200", &base_sha]);
    fast_import_commits(root, "feat/exact-200", &base_sha, MAX_COMMITS);
    let (res_200, cmds_200) = record_git_commands(|| changes_commits(&core, root));
    let commits_200 = res_200.unwrap();
    assert_eq!(commits_200.commits.len(), MAX_COMMITS);
    assert_eq!(commits_200.total, MAX_COMMITS);
    assert_eq!(subcommand_count(&cmds_200, "rev-list"), 0, "{cmds_200:#?}");

    // MAX_COMMITS + 1 (201) commits -> rev-list --count runs once, commits capped at 200, total == 201.
    std::fs::write(root.join("overflow.txt"), "201\n").unwrap();
    commit_all(root, "commit 201");
    let (res_201, cmds_201) = record_git_commands(|| changes_commits(&core, root));
    let commits_201 = res_201.unwrap();
    assert_eq!(commits_201.commits.len(), MAX_COMMITS);
    assert_eq!(commits_201.total, MAX_COMMITS + 1);
    assert_eq!(subcommand_count(&cmds_201, "rev-list"), 1, "{cmds_201:#?}");
}

#[test]
fn changes_snapshot_shares_resolution_reuses_log_parents_pins_shas_and_bounds_commit_workers() {
    let core = test_core();
    let (_bare, dir) = repo_with_origin("main");
    let root = dir.path();
    let base_sha = git(root, &["rev-parse", "HEAD"]).trim().to_owned();
    git(root, &["checkout", "-q", "-b", "feat/snap"]);

    let mut commit_ids = Vec::new();
    for i in 1..=6 {
        std::fs::write(root.join(format!("c{i}.txt")), format!("commit {i}\n")).unwrap();
        commit_ids.push(commit_all(root, &format!("c{i}")));
    }
    let head_sha = commit_ids.last().unwrap().clone();
    // Uncommitted tracked edit + untracked file.
    std::fs::write(root.join("base.txt"), "base\nmodified\n").unwrap();
    std::fs::write(root.join("fresh.txt"), "untracked\n").unwrap();

    // Request all 6 commits (plus a duplicate and an unknown SHA).
    let mut requested = commit_ids.clone();
    requested.push(commit_ids[0].clone());
    requested.push("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into());

    let (res, cmds) =
        record_git_commands(|| super::changes_snapshot(&core, root, None, true, true, &requested));
    let snap = res.unwrap();

    // Exactly one rev-parse --show-toplevel.
    let toplevel_spawns = cmds
        .iter()
        .filter(|c| {
            git_subcommand(c) == Some("rev-parse") && c.args.iter().any(|a| a == "--show-toplevel")
        })
        .count();
    assert_eq!(toplevel_spawns, 1, "cmds={cmds:#?}");

    // Zero rev-list --parents for the 6 log commits (unknown SHA fails in rev-parse before rev-list).
    let rev_list_parents = cmds
        .iter()
        .filter(|c| {
            git_subcommand(c) == Some("rev-list") && c.args.iter().any(|a| a == "--parents")
        })
        .count();
    assert_eq!(rev_list_parents, 0, "cmds={cmds:#?}");

    // Stage 4 worker concurrency is bounded to <= 4 even with 6+ unique commits.
    let (workers, peak) = last_snapshot_commit_stats().expect("stage 4 stats recorded");
    assert_eq!(workers, 4);
    assert!((1..=4).contains(&peak), "peak={peak}");

    // Commit queries are SHA-pinned rather than re-reading moving HEAD or origin/main.
    let merge_base_cmd = cmds
        .iter()
        .find(|c| git_subcommand(c) == Some("merge-base"))
        .expect("merge-base command");
    assert!(
        merge_base_cmd.args.iter().any(|a| a == &head_sha)
            && merge_base_cmd.args.iter().any(|a| a == &base_sha),
        "merge-base must pin full SHAs: {merge_base_cmd:?}"
    );
    let log_cmd = cmds
        .iter()
        .find(|c| git_subcommand(c) == Some("log"))
        .expect("log command");
    assert!(
        log_cmd
            .args
            .iter()
            .any(|a| a == &format!("{base_sha}..{head_sha}")),
        "log must pin full SHA range: {log_cmd:?}"
    );

    // Contents match directly verified expectations.
    assert_eq!(snap.commits.commits.len(), 6);
    assert_eq!(snap.commits.total, 6);
    let uncommitted = snap.uncommitted.expect("uncommitted list");
    let mut uncommitted_paths: Vec<_> = uncommitted.files.iter().map(|f| f.path.as_str()).collect();
    uncommitted_paths.sort();
    assert_eq!(uncommitted_paths, ["base.txt", "fresh.txt"]);

    let branch = snap.branch.expect("branch list");
    assert_eq!(branch.files.len(), 6);

    assert_eq!(
        snap.commit_files.len(),
        6,
        "duplicates deduplicated, unknown skipped"
    );
    for (idx, (id, files)) in snap.commit_files.iter().enumerate() {
        assert_eq!(id, &commit_ids[idx]);
        assert_eq!(files.files.len(), 1);
        assert_eq!(files.files[0].path, format!("c{}.txt", idx + 1));
    }

    // Fallback: requesting a commit outside the log (base_sha on main) still works.
    let snap_outside = super::changes_snapshot(
        &core,
        root,
        None,
        false,
        false,
        std::slice::from_ref(&base_sha),
    )
    .unwrap();
    assert_eq!(snap_outside.commit_files.len(), 1);
    assert_eq!(snap_outside.commit_files[0].0, base_sha);
    assert_eq!(snap_outside.commit_files[0].1.files[0].path, "base.txt");
}

#[test]
fn changes_snapshot_direct_verification_across_repo_edge_cases() {
    let core = test_core();

    // 1. Unborn repository.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("u.txt"), "hi\n").unwrap();
        let snap = super::changes_snapshot(&core, root, None, true, true, &[]).unwrap();
        assert_eq!(snap.commits.branch.as_deref(), Some("main"));
        assert_eq!(snap.commits.head_commit, None);
        assert_eq!(snap.commits.base, None);
        assert_eq!(snap.commits.auto_base, None);
        assert!(!snap.commits.base_missing);
        assert!(snap.commits.commits.is_empty());
        assert_eq!(snap.uncommitted.unwrap().files[0].path, "u.txt");
        assert!(snap.branch.unwrap().files.is_empty());
    }

    // 2. Local-only repo (!has_origin_remote) + detached HEAD + subfolder root.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "test@example.com"]);
        git(root, &["config", "user.name", "Test User"]);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("top.txt"), "top\n").unwrap();
        std::fs::write(root.join("sub/a.txt"), "a\n").unwrap();
        commit_all(root, "initial");

        git(root, &["checkout", "-q", "-b", "feat/local"]);
        std::fs::write(root.join("top.txt"), "top-2\n").unwrap();
        std::fs::write(root.join("sub/b.txt"), "b\n").unwrap();
        let feat_sha = commit_all(root, "feat commit");
        let feat_short = git(root, &["rev-parse", "--short", &feat_sha])
            .trim()
            .to_owned();

        // Local-only auto-base resolves to `main`.
        let snap = super::changes_snapshot(&core, root, None, false, true, &[]).unwrap();
        assert_eq!(snap.commits.base.as_deref(), Some("main"));
        assert_eq!(snap.commits.auto_base.as_deref(), Some("main"));
        assert_eq!(snap.commits.commits.len(), 1);
        assert_eq!(snap.branch.unwrap().files.len(), 2);

        // Subfolder root filters branch/uncommitted/commit files to sub/ with relative paths.
        std::fs::write(root.join("sub/u.txt"), "untracked\n").unwrap();
        std::fs::write(root.join("outside.txt"), "outside\n").unwrap();
        let sub_snap = super::changes_snapshot(
            &core,
            &root.join("sub"),
            None,
            true,
            true,
            std::slice::from_ref(&feat_sha),
        )
        .unwrap();
        assert_eq!(
            sub_snap.commits.checkout_top.canonicalize().unwrap(),
            root.canonicalize().unwrap()
        );
        assert_eq!(
            sub_snap
                .uncommitted
                .unwrap()
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["u.txt"]
        );
        assert_eq!(
            sub_snap
                .branch
                .unwrap()
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            ["b.txt"]
        );
        assert_eq!(sub_snap.commit_files[0].1.files[0].path, "b.txt");

        // Detached HEAD.
        git(root, &["checkout", "-q", "--detach", &feat_sha]);
        let detached = super::changes_snapshot(&core, root, None, false, true, &[]).unwrap();
        assert_eq!(detached.commits.branch, None);
        assert_eq!(
            detached.commits.head_commit.as_deref(),
            Some(feat_short.as_str())
        );
        assert_eq!(detached.commits.base.as_deref(), Some("main"));
        assert_eq!(detached.commits.commits.len(), 1);
    }

    // 3. Configured `origin` with no usable tracking refs -> base = None + topic branch `--short` fallback.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "test@example.com"]);
        git(root, &["config", "user.name", "Test User"]);
        std::fs::write(root.join("a.txt"), "a\n").unwrap();
        commit_all(root, "initial");
        git(root, &["checkout", "-q", "-b", "topic/no-probe-match"]);
        std::fs::write(root.join("b.txt"), "b\n").unwrap();
        let topic_sha = commit_all(root, "topic commit");
        let topic_short = git(root, &["rev-parse", "--short", &topic_sha])
            .trim()
            .to_owned();
        let empty_bare = tempfile::tempdir().unwrap();
        git(empty_bare.path(), &["init", "--bare", "-q"]);
        git(
            root,
            &[
                "remote",
                "add",
                "origin",
                empty_bare.path().to_str().unwrap(),
            ],
        );

        let (res, cmds) =
            record_git_commands(|| super::changes_snapshot(&core, root, None, false, true, &[]));
        let snap = res.unwrap();
        assert_eq!(snap.commits.branch.as_deref(), Some("topic/no-probe-match"));
        assert_eq!(snap.commits.base, None);
        assert_eq!(snap.commits.auto_base, None);
        assert!(snap.commits.commits.is_empty());
        assert_eq!(
            snap.commits.head_commit.as_deref(),
            Some(topic_short.as_str())
        );
        assert!(snap.branch.unwrap().files.is_empty());
        // Must have fallen back to `rev-parse --short <topic_sha>` since commits is empty
        // and no probed ref pointed at topic_sha.
        assert!(
            cmds.iter().any(|c| {
                git_subcommand(c) == Some("rev-parse")
                    && c.args.iter().any(|a| a == "--short")
                    && c.args.iter().any(|a| a == &topic_sha)
            }),
            "expected SHA-pinned --short fallback: {cmds:#?}"
        );
    }

    // 4. Valid & dangling origin/HEAD, annotated tag behind allowed ref, non-/HEAD symref
    //    rejection, tag namespace rejection, refs/heads/origin/main vs refs/remotes/origin/main
    //    collision, invalid glob `feat/[a]`, and valid bracket branch `feat/a]`.
    {
        let (_bare, dir) = repo_with_origin("main");
        let root = dir.path();
        let main_sha = git(root, &["rev-parse", "HEAD"]).trim().to_owned();

        // Create origin/develop one commit ahead of main.
        git(root, &["checkout", "-q", "-b", "develop"]);
        std::fs::write(root.join("dev.txt"), "dev\n").unwrap();
        let dev_sha = commit_all(root, "develop commit");
        git(root, &["push", "-q", "origin", "develop"]);

        // Create feature branch ahead of develop.
        git(root, &["checkout", "-q", "-b", "feat/test"]);
        std::fs::write(root.join("feat.txt"), "feat\n").unwrap();
        let _feat_sha = commit_all(root, "feat commit");

        // 4a. Valid origin/HEAD -> refs/remotes/origin/develop beats origin/main.
        git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/develop",
            ],
        );
        let snap = super::changes_snapshot(&core, root, None, false, true, &[]).unwrap();
        assert_eq!(snap.commits.base.as_deref(), Some("origin/develop"));
        assert_eq!(snap.commits.auto_base.as_deref(), Some("origin/develop"));
        assert_eq!(snap.commits.commits.len(), 1);
        assert_eq!(snap.branch.unwrap().files[0].path, "feat.txt");

        // 4b. Dangling origin/HEAD skips to origin/main (2 commits: dev + feat).
        git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/deleted-default",
            ],
        );
        let snap = super::changes_snapshot(&core, root, None, false, false, &[]).unwrap();
        assert_eq!(snap.commits.base.as_deref(), Some("origin/main"));
        assert_eq!(snap.commits.auto_base.as_deref(), Some("origin/main"));
        assert_eq!(snap.commits.commits.len(), 2);
        git(
            root,
            &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"],
        );

        // 4c. Annotated tag object stored directly behind an allowed remote ref.
        git(
            root,
            &["tag", "-a", "v1.0", "-m", "annotated tag", &dev_sha],
        );
        let tag_oid = git(root, &["rev-parse", "refs/tags/v1.0"])
            .trim()
            .to_owned();
        assert_ne!(tag_oid, dev_sha, "must be a real annotated tag object");
        git(
            root,
            &[
                "update-ref",
                "--no-deref",
                "refs/remotes/origin/tagged-base",
                &tag_oid,
            ],
        );
        let snap =
            super::changes_snapshot(&core, root, Some("origin/tagged-base"), false, true, &[])
                .unwrap();
        assert!(!snap.commits.base_missing);
        assert_eq!(snap.commits.base.as_deref(), Some("origin/tagged-base"));
        assert_eq!(snap.commits.commits.len(), 1);
        assert_eq!(snap.branch.unwrap().files[0].path, "feat.txt");

        // 4d. Tag namespace rejected (`refs/tags/v1.0` and unqualified `v1.0`).
        for bad_tag in ["refs/tags/v1.0", "v1.0"] {
            let snap =
                super::changes_snapshot(&core, root, Some(bad_tag), false, false, &[]).unwrap();
            assert!(snap.commits.base_missing, "must reject tag {bad_tag}");
            assert_eq!(snap.commits.base.as_deref(), Some("origin/main"));
        }

        // 4e. Non-/HEAD symbolic branch alias rejected as explicit base.
        git(
            root,
            &["symbolic-ref", "refs/heads/alias-dev", "refs/heads/develop"],
        );
        let snap =
            super::changes_snapshot(&core, root, Some("alias-dev"), false, false, &[]).unwrap();
        assert!(
            snap.commits.base_missing,
            "symbolic branch alias must be rejected"
        );
        assert_eq!(snap.commits.base.as_deref(), Some("origin/main"));

        // 4f. Colliding `refs/heads/origin/main` (pointing at dev_sha) vs
        //     `refs/remotes/origin/main` (pointing at main_sha):
        //     unqualified `origin/main` chooses remote (2 commits), while explicit
        //     `refs/heads/origin/main` chooses local (1 commit).
        git(root, &["update-ref", "refs/heads/origin/main", &dev_sha]);
        let unqualified =
            super::changes_snapshot(&core, root, Some("origin/main"), false, false, &[]).unwrap();
        assert!(!unqualified.commits.base_missing);
        assert_eq!(unqualified.commits.base.as_deref(), Some("origin/main"));
        assert_eq!(
            unqualified.commits.commits.len(),
            2,
            "unqualified origin/main must pick remote origin/main (main_sha)"
        );
        let explicit_local = super::changes_snapshot(
            &core,
            root,
            Some("refs/heads/origin/main"),
            false,
            false,
            &[],
        )
        .unwrap();
        assert!(!explicit_local.commits.base_missing);
        assert_eq!(explicit_local.commits.base.as_deref(), Some("origin/main"));
        assert_eq!(
            explicit_local.commits.commits.len(),
            1,
            "explicit refs/heads/origin/main must pick local branch (dev_sha)"
        );
        git(root, &["update-ref", "-d", "refs/heads/origin/main"]);

        // 4g. Invalid glob name `feat/[a]` -> base_missing = true (fallback to Auto).
        let bad_glob =
            super::changes_snapshot(&core, root, Some("feat/[a]"), false, false, &[]).unwrap();
        assert!(bad_glob.commits.base_missing);
        assert_eq!(bad_glob.commits.base.as_deref(), Some("origin/main"));

        // 4h. Valid bracket branch name `feat/a]` -> accepted via exact fallback!
        git(root, &["update-ref", "refs/heads/feat/a]", &dev_sha]);
        let good_bracket =
            super::changes_snapshot(&core, root, Some("feat/a]"), false, true, &[]).unwrap();
        assert!(!good_bracket.commits.base_missing);
        assert_eq!(good_bracket.commits.base.as_deref(), Some("feat/a]"));
        assert_eq!(good_bracket.commits.commits.len(), 1);
        assert_eq!(good_bracket.branch.unwrap().files[0].path, "feat.txt");

        // 4i. Explicit `*/HEAD` refs (including qualified local branches and glob-like
        //     `refs/heads/a]/HEAD`) are rejected as explicit bases while Auto `origin/HEAD` works.
        git(root, &["update-ref", "refs/heads/feature/HEAD", &dev_sha]);
        git(root, &["update-ref", "refs/heads/a]/HEAD", &dev_sha]);
        for bad_head in [
            "refs/heads/feature/HEAD",
            "refs/heads/a]/HEAD",
            "feature/HEAD",
            "a]/HEAD",
        ] {
            let snap =
                super::changes_snapshot(&core, root, Some(bad_head), false, false, &[]).unwrap();
            assert!(
                snap.commits.base_missing,
                "explicit */HEAD ref {bad_head} must be rejected"
            );
            assert_eq!(snap.commits.base.as_deref(), Some("origin/main"));
        }

        // 4j. Failed `git for-each-ref` (e.g. corrupt packed-refs / unreadable object)
        //     propagates as an Err rather than silently reporting `base_missing = true`.
        {
            let corrupt_dir = tempfile::tempdir().unwrap();
            let croot = corrupt_dir.path();
            git(croot, &["init", "-q", "-b", "main"]);
            git(croot, &["config", "user.email", "test@example.com"]);
            git(croot, &["config", "user.name", "Test User"]);
            std::fs::write(croot.join("a.txt"), "a\n").unwrap();
            commit_all(croot, "initial");
            git(croot, &["branch", "good-base"]);
            // Corrupt a loose ref object pointed to by `refs/heads/main` so `for-each-ref` exits nonzero.
            std::fs::write(
                croot.join(".git/refs/heads/main"),
                "ffffffffffffffffffffffffffffffffffffffff\n",
            )
            .unwrap();
            let err = super::changes_snapshot(&core, croot, Some("good-base"), false, false, &[])
                .expect_err("nonzero for-each-ref must propagate error instead of base_missing");
            assert!(!err.to_string().is_empty());
        }
        let _ = main_sha;
    }
}

#[test]
fn changes_diff_populates_viewed_and_branch_metadata_across_all_targets() {
    let core = test_core();

    // 1. Unborn repo: has_head == false, viewed reflects ViewedMarks without extra RPCs.
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("new.txt"), "hello\n").unwrap();

        let (diff_res, cmds) = record_git_commands(|| {
            changes_diff(&core, root, &ChangesTarget::Uncommitted, "new.txt")
        });
        let diff = diff_res.unwrap();
        assert!(!diff.has_head);
        assert!(!diff.viewed);
        assert!(!diff.changed_since_viewed);
        assert_eq!(diff.branch, None);
        assert_eq!(diff.resolved_base, None);
        assert_eq!(subcommand_count(&cmds, "worktree"), 0);
        assert_eq!(subcommand_count(&cmds, "log"), 0);
    }

    // 2. Normal repo with origin/main: Uncommitted, Branch, and Commit metadata + ViewedMarks.
    let (_bare, dir) = repo_with_origin("main");
    let root = dir.path();
    git(root, &["checkout", "-q", "-b", "feat/meta"]);
    std::fs::write(root.join("branch.txt"), "branch line\n").unwrap();
    let commit_sha = commit_all(root, "branch commit");
    std::fs::write(root.join("base.txt"), "base\nedited\n").unwrap();

    // Uncommitted before & after viewed mark, then after further edit (changed_since_viewed).
    let d1 = changes_diff(&core, root, &ChangesTarget::Uncommitted, "base.txt").unwrap();
    assert!(d1.has_head);
    assert!(!d1.viewed);
    assert!(!d1.changed_since_viewed);
    assert_eq!(d1.branch, None);
    assert_eq!(d1.resolved_base, None);

    super::changes_set_viewed(
        &core,
        root,
        &ChangesTarget::Uncommitted,
        "base.txt",
        d1.old_blob_id.as_deref(),
        d1.new_blob_id.as_deref(),
        true,
    )
    .unwrap();
    let d2 = changes_diff(&core, root, &ChangesTarget::Uncommitted, "base.txt").unwrap();
    assert!(d2.viewed);
    assert!(!d2.changed_since_viewed);

    std::fs::write(root.join("base.txt"), "base\nedited again\n").unwrap();
    let d3 = changes_diff(&core, root, &ChangesTarget::Uncommitted, "base.txt").unwrap();
    assert!(!d3.viewed);
    assert!(d3.changed_since_viewed);

    // Branch target populates has_head, branch, resolved_base, viewed, changed_since_viewed.
    let (branch_diff_res, branch_cmds) = record_git_commands(|| {
        super::changes_diff(
            &core,
            root,
            &ChangesTarget::Branch,
            "branch.txt",
            None,
            false,
        )
    });
    let b1 = branch_diff_res.unwrap();
    assert!(b1.has_head);
    assert_eq!(b1.branch.as_deref(), Some("feat/meta"));
    assert_eq!(b1.resolved_base.as_deref(), Some("origin/main"));
    assert!(!b1.viewed);
    assert!(!b1.changed_since_viewed);
    assert_eq!(subcommand_count(&branch_cmds, "worktree"), 0);
    assert_eq!(subcommand_count(&branch_cmds, "log"), 0);

    super::changes_set_viewed(
        &core,
        root,
        &ChangesTarget::Branch,
        "branch.txt",
        b1.old_blob_id.as_deref(),
        b1.new_blob_id.as_deref(),
        true,
    )
    .unwrap();
    let b2 = super::changes_diff(
        &core,
        root,
        &ChangesTarget::Branch,
        "branch.txt",
        None,
        false,
    )
    .unwrap();
    assert!(b2.viewed);
    assert!(!b2.changed_since_viewed);

    // Explicit base shows in resolved_base.
    git(root, &["branch", "alt-base", "origin/main"]);
    let b3 = super::changes_diff(
        &core,
        root,
        &ChangesTarget::Branch,
        "branch.txt",
        Some("alt-base"),
        false,
    )
    .unwrap();
    assert_eq!(b3.resolved_base.as_deref(), Some("alt-base"));

    // Commit target populates has_head == true, viewed == true (from same blobs), changed_since_viewed == false.
    let (commit_diff_res, commit_cmds) = record_git_commands(|| {
        changes_diff(
            &core,
            root,
            &ChangesTarget::Commit(commit_sha.clone()),
            "branch.txt",
        )
    });
    let c1 = commit_diff_res.unwrap();
    assert!(c1.has_head);
    assert!(c1.viewed);
    assert!(!c1.changed_since_viewed);
    assert_eq!(c1.branch, None);
    assert_eq!(c1.resolved_base, None);
    assert_eq!(subcommand_count(&commit_cmds, "worktree"), 0);
    assert_eq!(subcommand_count(&commit_cmds, "log"), 0);
}
