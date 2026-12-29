# #1910 — Archive remote sessions from All Hosts

Work in `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1910-all-hosts-archive` on the existing branch `feat/1910-all-hosts-archive`, created from `origin/main` at `4e4839f3fd18790d356a1f607e1c5276ea4c06a3`. Read `AGENTS.md` and [the #1910 spec](../../features/1910-all-hosts-archive.md).

Remote chat rows in All Hosts lack the existing single-host Archive and Archive all actions. Reuse those actions and confirmations from the row menu, target the row’s host even when another host has focus, and keep All Hosts selected. The spec covers the exact scope, code entry points and EN/zh-CN guide updates.

Coder implements and tests the change. Cover host selection, capability gating, cancellation and split targets. Run the runner-app tests, workspace Clippy, formatting and guide checks. Reviewer checks the unpushed candidate, especially that preview and confirmation cannot target a different computer.

QA runs the spec’s three live cases on the reviewed candidate with the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) under the QA lock. Check cancellation, successful archive with local focus and Archive all on a remote split. Record the candidate, results and screenshot evidence in `docs/tests/runs/1910-all-hosts-archive-mac.md` and report to the coder.

Jason authorized the neon trio (coder, reviewer, QA) to implement [#1910](https://github.com/yicheng47/runner/issues/1910), commit on this branch, push and open a non-draft PR against `main` with `Fixes #1910` after clean review and live QA.
