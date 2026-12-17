# Keep uncommitted diffs fast in CRLF checkouts

[Bug #1630](https://github.com/yicheng47/runner/issues/1630) · Proposed fix · 2026-12-17 · Based on `77dfb87c`

## Motivation

With 15–20 edited text files and `core.autocrlf=true`, the Windows report measured 2.1–2.7 seconds to list uncommitted changes and 2.7–2.9 seconds to open one diff. Both **Files** and **Changes** use these requests. Editing another file should add no Git processes to an ordinary refresh and no work on that file to a single-file preview.

[The collector](../../crates/runner-daemon/src/files/changes/collect.rs) already batches Git’s filtered and raw hashes. It treats any mismatch as a content transformation, even when Git only removed carriage returns before line feeds. For each such edit, [the fallback](../../crates/runner-daemon/src/files/changes/working.rs) writes the old blob to a temporary file with `git cat-file` and runs `git diff --no-index --numstat`. [changes_diff](../../crates/runner-daemon/src/files/changes.rs) repeats the entire collection before selecting a path.

Git Trace2 on macOS at `39a85745` recorded 10 Git launches for the list and 13 for one preview in the existing fixture with two edited CRLF files and one untracked file. Four launches in each request recomputed counts for the two edits. The preview also used a temporary directory for its hunks. The relevant code is unchanged at the spec baseline.

## Scope

Change `runner-daemon` for `ChangesTarget::Uncommitted` on all platforms. Preserve the behavior documented for [Files](../guide/guides/chats-and-windows.md#browse-files-in-the-right-sidebar) and [Changes](../guide/guides/chats-and-windows.md#review-changes-in-the-right-sidebar), the protocol, Viewed keys, Git deadlines and connection limits. Branch and commit comparisons stay unchanged. No settings, UI, guide edits, caching or new dependencies are needed.

## Implementation phases

### 1. Reuse Git’s counts and hunks for line-ending conversion

Keep the batched hashes and the equal-ID fast path. When a regular file’s raw ID differs from its Git ID, check the Git ID is 40 hex digits before reading the file. In one pass, replace each original `\r\n` pair with `\n`. Leave other bytes intact, including lone carriage returns. Hash the result with `git_blob_hash` so the blob header uses the normalized length. Compare one file at a time within the 10 MiB read limit. This check needs no Git process and no temporary file.

| Result | Counts and hunks |
| --- | --- |
| Raw or CRLF-normalized bytes match Git | Keep the original `--raw --numstat` counts and use the ordinary path-limited `git diff -U3`. Leave `raw_diff_needed` false. |
| A clean filter changes content, or the comparison cannot establish equality within the read limit or with the existing SHA-1 helper | Keep the existing neutral raw comparison. Preserve the oversized-file placeholder and existing error handling. |
| A staged deletion has an untracked replacement at the same path | Preserve the separate reconciliation against HEAD. Git’s deletion alone cannot describe the replacement. |

Use the Git ID for Viewed so a mark carries through a commit. Return the original working-tree bytes in the diff body. Never infer the transformation from the OS, Git configuration or file extension. A filter can change line positions even with CRLF conversion enabled.

### 2. Select the requested path before collecting working-tree data

Keep one collector with a whole-list mode and a single-path mode. After `validate_relative_path`, pass the normalized root-relative path to both `git diff` and `git status` from the selected root using the existing literal pathspec flags. Match the exact checkout-relative result using the repository prefix before inspecting, hashing or reconciling entries. Preserve the current no-changes error. A normal edit must never enumerate untracked siblings or compute counts for another path.

Git can report one side of a rename as an addition or deletion when given a single path. At `98434cfe`, selecting only the destination of a verbatim rename yielded 160 added lines instead of zero. Resolve this before reconciling conflicts or untracked files.

1. If the exact raw record is `A` or `D` and HEAD exists, allow one `git diff --raw --numstat -z -M --diff-filter=R` lookup with the list’s flags and base, using `-- .` from the selected root. A repository without a first commit has no rename sources.
2. For a matching destination, use the full rename record and pass both paths to the hunk query. For a matching source, drop the deletion and let any untracked replacement stand on its own. Otherwise keep the scoped result. Never rerun the full collector.

The number of Git launches stays constant as ordinary edits accumulate. Listing still reads the changed files. Git may inspect other candidates to pair renames. Neither operation promises constant elapsed time across repository sizes.

## Verification

### Daemon tests

Extend [changes_tests.rs](../../crates/runner-daemon/src/files/changes_tests.rs). Demonstrate the regression before the fix. Record Git commands and hash inputs per request, excluding fixture setup. A small test-only recorder at [Git’s command boundary](../../crates/runner-daemon/src/files/git.rs) can cover Windows as well as Unix. Run `cargo test --locked -p runner-daemon --lib files::changes` and 20 filtered nextest stress iterations for new or changed tests that wait on real subprocesses.

| Check | Required evidence |
| --- | --- |
| Compare 1 and 20 tracked CRLF edits with `core.autocrlf=true` and an untracked sibling. Run once unstaged and once staged. | Within each run, list and preview each keep the same launch count at both sizes and issue zero `--no-index` calls. For a preview, both `git diff` and `git status` receive only the literal target. Every `hash-object --stdin-paths` batch contains only that checkout-relative path. |
| Edit one line in a five-line file. Repeat with `text eol=crlf` and autocrlf off. | Both responses show +1/−1. Hunk positions agree with Git, CRLF bytes survive and Viewed carries through commit. Test mixed endings, lone CR, `\r\r\n` becoming `\r\n` once and a missing final newline in the byte comparison. |
| Edit a file with a line-inserting clean filter alongside an ordinary edit under CRLF conversion. | Confirm the filter runs and the filtered preview’s raw counts and hunks align with its bytes. Clear the filter’s invocation counter. Preview the ordinary edit. The counter stays zero, the filtered path appears in no arguments or hash inputs and no `--no-index` runs. |
| Grow a tracked LF file into a CRLF edit larger than `MAX_READ_BYTES` with `core.autocrlf=true`. | Verify raw and filtered IDs differ. The comparison falls back without failing the list. The preview returns `DiffBody::TooLarge` with matching counts. |

For each path below, compare the preview’s status, old and new blob IDs and counts with the list for the same root. A path absent from the list must return the existing no-changes error. Include untracked and conflicted files and the literal name `[a].txt`. Keep existing binary and symlink coverage green.

| Scenario | Expected result |
| --- | --- |
| Rename `a.txt` to `b.txt`, with and without edits that retain rename detection. | The destination reports the rename and the correct hunks. The source has no changes. |
| Recreate that source as an untracked file, first with different bytes and then with the original contents. | Both versions are `Untracked` with no old blob. |
| Stage a deletion and recreate the file with edits. Separately, use `git rm --cached` leaving CRLF content and mode matching HEAD after normalization. | The edited replacement is `Modified`. The identical replacement has no changes. |
| Select `sub/` as root. Move a file into it, out of it or within it in separate cases. | Moving in reports `Added`. Moving out reports `Deleted`, then `Modified` if recreated with edits. Moving `sub/a.txt` to `sub/b.txt` reports a rename from `a.txt` and suppresses the source. |

### Live Windows checks

Use the development app and Git for Windows with `core.autocrlf=true`. Compare the same checkout with 1 and 20 tracked CRLF edits on the baseline and candidate. Record Git version, per-request process counts, elapsed times and screenshots in `docs/tests/runs/1630-crlf-diff-win.md`. Measure `changes_files` and `changes_diff` separately, including any extra list refresh the viewer issues when it lacks a current Viewed mark. A macOS trace can verify the command pattern but cannot establish Windows latency.

1. Exercise the list, preview and **Code / Diff** portions of [WS-CHANGES-13](../tests/regression/workspace.md) through both Changes and Files. Verify the selected edit appears with correct totals, refreshes after a save and loses the per-file Git launches and associated multi-second delay.
2. Exercise the line-ending portion of [WS-CHANGES-08](../tests/regression/workspace.md) and Viewed carry-over from [WS-CHANGES-04](../tests/regression/workspace.md). Confirm that unchanged CRLF context stays unhighlighted and a viewed edit retains its mark when committed.
