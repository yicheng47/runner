# #1921 — Explain Codex startup connection failures

Run as `astra-trio` on Mac-Studio in `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1921-codex-startup-error`, branch `fix/1921-codex-startup-error`. Base at dispatch is `origin/main` at `dfe18c86d1c0d7fd78fb9bac671a44eec4f0464c`. Keep the root on main and use this worktree's own target directory. Read AGENTS.md, [#1921](https://github.com/yicheng47/runner/issues/1921) and [the signed-off spec](../../features/1921-codex-startup-error.md). Reviewer and QA wait for the coder's checkout confirmation.

## Deliverable

A Codex direct chat that exits during startup with the account/read workspace routing discovery failure should explain what failed and what to check, with collapsible details and manual Resume. Preserve saved conversations. No automatic retries or changes to networking, CLI launch flags, unrelated startup failures or other agents. This is one slice of #1573.

The approved Pencil source is `runner/desktop/specs/1921-codex-startup-error.pen` in the private design repo at `d65b358999af2eeaffb1437b722a5f158894b823`, page Manual resume · Codex, frames `xF21A` and `Py5Ge`. Pull the design repo before opening it. Use the spec's exact copy, the existing stopped card, warning cloud-off icon, dimmed PTY, Show/Hide error details and wrapped diagnostic above Resume with its configured shortcut. Ignore the earlier automatic retry concepts. Include both UI locales and guide translations.

## Work and checks

- Coder implements and tests the narrow classification and presentation. Check early exits on both launch and resume, isolate the diagnostic from terminal noise and avoid routing it to the existing launch-flags/update flow. Preserve conversation keys and lifecycle behavior. Before testing, name changed behaviors and their checks. Run relevant daemon/core tests, runner-app tests, workspace Clippy, formatting and guide translation checks. Apply the AGENTS.md 20-run nextest rule where applicable. Coordinate heavy checks with other missions.
- Reviewer independently checks the candidate against the spec, especially false matches, stale error state, compatibility, manual Resume, localized rendering and existing recovery paths. Return must-fix findings to the coder. Name the live checks on a clean review and hand the reviewed SHA to QA.
- QA alone takes the shared QA lock before building or launching Runner Dev. Use the full-smoke isolation and cleanup rules with only the checks in the spec. Use a scratch Codex executable and backed-up development settings per SET-AGENT-02, never break host connectivity or modify installed Runner. Exercise the card, disclosure, repeat failure, normal stop, restored executable, supported shortcut, key/history continuity (RT-LIFE-07, Codex only) and existing config recovery (SET-UPDATE-11). Record candidate, results, screenshots and cleanup in `docs/tests/runs/1921-codex-startup-error-mac.md`. Report a failed check to the coder for repair, fresh review and retest. Restore settings and release the lock.

## Delivery

Jason authorized this Mac Studio crew to implement, review, QA, commit on this branch, push, and open a non-draft PR against main after clean review and QA. Fold the handoff docs into the implementation history. Use `Fixes #1921` and `Refs #1573`. Follow AGENTS.md for risk and review labels, evidence, CI and any required follow-up. Drive CI green and stop for Jason's review. Do not merge or release. Report the PR, reviewed SHA, live results and any blockers through Runner.
