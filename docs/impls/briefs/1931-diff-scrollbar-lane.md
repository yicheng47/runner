# #1931 — Keep Changes diff colors out of the scrollbar lane

Use the existing branch `fix/1931-diff-scrollbar-lane` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1931-diff-scrollbar-lane`, based on `origin/main` at `bad044a1a031ebe1e3e11dd352db8af137ec7b31`. Follow AGENTS.md and [#1931](https://github.com/yicheng47/runner/issues/1931), a P2 under #1889.

## Outcome

In Files → Changes, end the red and green row backgrounds at the content viewport’s right edge in Unified and Split diffs. Leave the reserved right lane clear of row color whether the vertical thumb is visible or hidden. Keep normal scrollbar styling, text, selection, the centered split divider, and scroll geometry intact. This supersedes the single detail in #1801 that let row tints reach the outer rim.

## Implementation and review

- Coder, check `UnifiedDiffElement::paint` in `crates/runner-app/src/surfaces/changes/diff/element.rs`. Both background passes use a full-width `row_area`. Prefer the existing `Metrics::viewport()` mask in `changes/diff.rs`, as in `files/code.rs`. Keep this a painting fix.
- Correct the old rim expectation in `WS-FILES-11` in `docs/tests/regression/workspace.md`. Update the Diff viewer guidance in `docs/guide/guides/chats-and-windows.md` and its zh-CN counterpart concisely. Run runner-app tests and workspace Clippy for the shared native renderer and check formatting and guide translations.
- Reviewer, check that both branches honor the zoom-scaled viewport, including the Split right column, without changing layout or scrollbar input. Hand the clean candidate SHA to QA through the coder.

## Selected live checks

QA owns the macOS development app under the QA lock. On the reviewed candidate, exercise the affected part of WS-FILES-11 in light and dark themes, in both Unified and Split.

1. In a tall diff with additions and deletions, scroll colored rows past the vertical thumb and drag it. Check that no row color appears behind the track or thumb, scrolling still works, and the split divider stays centered.
2. In a short diff with no vertical thumb, check that the same right inset stays clear. Repeat a representative case at 150% app zoom to catch a fixed-pixel cutoff.

Record the SHA, outcomes and screenshot evidence in `docs/tests/runs/1931-diff-scrollbar-lane-mac.md`. Return failures to the coder for correction, review and targeted retest.

## Authorization

Jason approved neon trio (coder, reviewer and QA) to commit on this branch, push and open a non-draft PR against main with `Fixes #1931` after clean review and QA. Drive CI green and leave the PR open for Jason.
