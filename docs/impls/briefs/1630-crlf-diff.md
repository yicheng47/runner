# 1630 — Keep uncommitted diffs fast in CRLF checkouts

Implement [#1630](https://github.com/yicheng47/runner/issues/1630) in the existing worktree `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1630-crlf-diff` on `fix/1630-crlf-diff` at `77dfb87c`. Read the [reviewed spec](../../features/1630-crlf-diff.md) first. It governs scope, implementation and acceptance. The uncommitted spec (blob `f8ca4b44`), its entry in `docs/features/README.md` and this brief belong to this task. Preserve them.

## Outcome

Opening Changes or previewing one edited file currently launches two extra Git processes per tracked CRLF edit on a typical Windows checkout. Fix both causes in the uncommitted changes service. Start with `changes_diff` in `crates/runner-daemon/src/files/changes.rs`, `collect_uncommitted_entries` in `changes/collect.rs`, the helpers in `changes/working.rs` and `changes_tests.rs`.

1. Reuse Git’s counts and hunks when only line endings differ between the raw and filtered bytes. Preserve the working bytes, Viewed IDs, genuine clean-filter fallback and the oversized-file behavior.
2. Scope ordinary previews to one literal path before collecting work. Keep rename detection within the selected root and match the list for conflicts, deletions and recreated paths. Leave the UI, guide, protocol, connection limits and other comparison targets unchanged.

## Validation and handoff

The coder demonstrates the regression and covers the spec’s daemon test matrix, including 1 versus 20 staged and unstaged edits, path arguments, hash inputs and unrelated filter invocations. Report the before and after counts, relevant daemon tests, formatting checks and filtered stress runs required by the spec. Hand the reviewer a frozen patch with its digest, base revision and any new source or test files. Review the same candidate for performance and list/preview parity.

After a clean review, QA validates that candidate using the spec’s live Windows checks. Compare Files and Changes on 1 and 20 edits, verify CRLF context and Viewed carry-over, and record timings, process counts and evidence in `docs/tests/runs/1630-crlf-diff-win.md`. If native Windows is unavailable, report the specific blocker and keep those checks open. The corresponding macOS development-app checks with `core.autocrlf=true` can provide separate evidence in `docs/tests/runs/1630-crlf-diff-mac.md`.

## Authorization

Jason approved the neon trio for implementation, review and QA with an uncommitted handoff. After review and macOS QA, he requested merge and cleanup on 2026-12-17. Native Windows QA remained outstanding at handoff.
