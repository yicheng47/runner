# #1855 · Phase 5 — File subscriptions and target identity

Neon trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1855-files-target-identity` on `refactor/1855-files-target-identity` from `origin/main` at `94a657c7`. Implement [#1855](https://github.com/yicheng47/runner/issues/1855) following the scope and verification table in the [reviewed spec](../../features/1850-architecture-consolidation.md).

Start from the merged #1859 WatchRegistration and the phase 2A root resolution changes. Check the existing guarantees and tests first. Keep this change limited to subscription lifetimes, root identity and target-qualified FilesEvent routing. Phase 2B owns write reservations, placement persistence and focus. Keep your work separate.

Inspect `app_store/worktrees.rs`, `files/hub.rs`, the pinned `WatchRegistration` in `files/watch.rs`, the remaining `is_existing_dir` call sites in `changes/root.rs` and normalization in `files/badges.rs`. Distinguish foreground calls from those already on background workers. Reuse 2A’s pre-resolved identities for local paths where correct.

The concurrent Phase 2B crew owns layout persistence and root-selection completion callbacks. Avoid changing their contract outside your event-routing work. PR #1868 separately isolates the delayed baseline test from real initial watch events. Preserve that test and its proof that the held callback ran when integrating. Keep the session header count removed as in #1864. Continue to support the existing Split menu and launcher counts.

## Outcome

Equal paths on different targets must never share state, and ending one subscription must leave other views current. Treat the logical root as (target, backend root key). Use connection generation to scope a registration. Keep the requested subfolder, watched directory and Git checkout top distinct. Treat non-local keys as opaque. Move any remaining local existence probes in Changes and checkout badge normalization off GPUI. Never wake a dormant WSL distribution in background work.

Preserve consumer visibility policies, pinned acquisition and release on the same connection, daemon watch sharing, watch IDs, flush order and worktree per-volume admission. Refresh after lag without registering again. Reconnect once per remaining demand. Stale events or late initial status cannot override newer snapshots. Preserve current WSL behavior. Leave remote file RPCs, a general service abstraction and delivery choices to #1839 and #1840.

## Validation

- Combine two windows, tree, viewer, Changes and badges on one checkout. Assert balanced final release, failure recovery, hidden views, root replacement, stale results, lag, reconnect, no duplicate Git status pass per flush and scheduler fairness with slow lookups. Use a fake second target with the same path solely to prove event and registration isolation.
- Exercise WS-FILES-02, WS-CHANGES-05/11 and switching navigators in multiple windows. Verify live edits keep reaching the surviving consumer and reconnect restores current subscriptions. If Windows WSL paths change, test that background work leaves the distro stopped and explicit wake still works on Windows. Name unavailable prerequisites precisely.

## Delivery

Jason authorized neon trio to implement, commit, push its branch and open a non-draft PR against main. Include `Fixes #1855` and `Refs #1850`. Follow AGENTS.md. Fold this brief into the implementation history. Use the worktree's own target. Document contract changes, any observable corrections and how to revert this phase independently. Keep the guide translations current if affected.

Coder owns implementation, scoped crate tests including runner-app, workspace Clippy, formatting, diff checks, PR and CI. Follow the 20-run nextest rule for real background work and flaky fixes. Reviewer independently reviews the full diff, names the required live checks, and verifies and signs off the final published head. QA alone runs the reviewed candidate through computer use with script/qa-lock and isolated dev data. Record selected results, evidence, corrected attempts and missing platform coverage in `docs/tests/runs/1855-files-target-identity-mac.md`. Follow repository runtime rules.

Resolve failures through correction, review and retest. Keep all applicable labels, including needs-live-test for required checks that have not passed. Report PR, reviewed commit, tests, live coverage and gaps, and CI outcomes through Runner to the linked chat. Drive both required CI platforms green. Leave merge to the operator. Do not launch additional missions.
