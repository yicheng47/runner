# Focused pane controls · #1947

Implement [#1947](https://github.com/yicheng47/runner/issues/1947) on `feat/1947-focused-pane-actions` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1947-focused-pane-actions`, created from `origin/main` at `1be9ae61eb466ec751c3af27c3dda6130c818115`.

Read [the approved spec](../../features/1947-focused-pane-actions.md) for behavior, scope, guide pages and the live checks. The approved visual reference is `runner/desktop/specs/1947-focused-pane-actions.pen`, frame `A2seQ3`. A local PNG of that frame is at `/tmp/runner-pane-focus.R5oEDp/A2seQ3.png`. Use the frame for placement and the spec for interactions. Leave the design repo untouched.

In split tabs, hide inactive Split, Maximize/Restore and Close completely, even on hover. Keep status and Stop/Resume available immediately after the title group, with stable spacing across status changes. Preserve single-pane behavior and existing body opacity. Keep the change local to the desktop UI and its documentation.

Start with `crates/runner-app/src/surfaces/panes/{pane,files_pane,mod,tests}.rs` and `crates/runner-app/src/ui/agent_status.rs`. Check both consumers of `UNFOCUSED_HEADER_ACTIONS_OPACITY`, the separate layout budgets and narrow-pane tests. Watch for invisible hit targets, focus changes during a click, and status detail moving Stop. Keep the existing focused button sizes and spacing.

The coder owns implementation, guide and regression updates, `cargo test -p runner-app` and workspace Clippy. The reviewer checks the candidate against the spec and identifies any remaining risks. After clean review, QA runs the selected macOS development-app checks in the spec using the shared QA lock, records evidence in the named run file and reports each result. Include the tested candidate, review, QA evidence and CI status in the PR handoff.

Jason approved the three-member neon trio and PR mode for this issue. The crew may commit on this branch, push it and open a non-draft PR against `main` with `Fixes #1947`. Leave the PR open for Jason.
