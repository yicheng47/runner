# #1951 — Incremental local mission feed projections

Work in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/perf-1951-mission-feed-projections` on `perf/1951-mission-feed-projections`, prepared from `origin/main` at `1be9ae61eb466ec751c3af27c3dda6130c818115`. The PR fixes [#1951](https://github.com/yicheng47/runner/issues/1951) and references [#1949](https://github.com/yicheng47/runner/issues/1949). This brief carries the approved Revision 2 section 2 requirements. The independent #1950 PR carries the shared spec and index. Do not duplicate them or depend on its branch.

## Outcome

In `crates/runner-app/src/surfaces/mission_workspace/state.rs`, local `append_event` extends rows then scans all prior events and blocks for status and asks. Keep a fresh batch computation as the reference. Move the derived data and reset/update rules into plain Rust alongside `feed_model.rs` without changing GPUI ownership or rendering. Keep scroll anchors, follow-tail, selection, Markdown, unrelated drafts and list splices stable.

- Only fast-path local in-order appends. Ignore duplicate local log IDs before mutation. Preserve grouping and visibility of ordinary messages and receipts. Keep mission stop and reopen as dividers. A tail session status updates only its sender. Parse activity and observation independently, retaining prior valid values if either field is missing or malformed.
- Fully rebuild on question lifecycle, mission start, membership change, earlier insertion, replay and replacement. Clear both activity and observations on mission switch. Keep synthetic goal IDs for Markdown and selection separate from incoming log identity. Compare old and new outcome values across their key union, including dismissal followed by reopen. Preserve choices except for resolved questions.
- Keep remote merge and rebuild behavior in `remote.rs` and `surfaces/remote_client/feed.rs`. Preserve host order, same-ID edits, generic signals, overview asks and trailing pending cards. The local dedup rule must never discard remote edits. [#1959](https://github.com/yicheng47/runner/issues/1959) tracks suspected baseline problems separately. Preserve parity and prevent new leaks. Report any reproduced existing defect without broadening this PR to unrelated fixes.

## Verification

List behaviors and selected checks with reasons first. Extend `assert_feed_projection` in `mission_workspace/tests.rs`. Compare against independent fresh batch results after each operation for real IDs in order, blocks, row keys, activity, observations, askers and outcomes. Cover duplicates, malformed fields, dismissal/reopen, two missions sharing a handle, roster changes, remote answers before older pages arrive, same-ID edits, reconnect and two groupable messages before a trailing pending card.

Instrument test-only counts for historical events and blocks examined by status and ask calculations for one additional local message, receipt and status after 100, 1,000 and 10,000 events. Require zero for these tail paths with a nonzero batch control. Report counts. Avoid wall-time assertions or unsupported latency claims. Run focused tests, `cargo test -p runner-app`, workspace Clippy and formatting. Apply the repo's stress rule to any qualifying test.

QA exercises MIS-FEED-03 long feed appends at bottom and while reading history with selection and draft preserved, affected MIS-ASK-01 answer flows plus dismiss/reopen and card remeasurement, and switching two owned missions sharing a handle to verify current status. Use affected REMOTE-MIS-02 paging, pending questions and reconnect checks for remote parity. Create the QA record under `docs/tests/runs/` as `1951-mission-feed-projections-mac.md`. Preserve current user-visible behavior.

## Delivery

Jason approved a local Neon trio on this existing branch. Coder may commit, push this branch and open a non-draft PR to `main` after clean independent review and targeted live QA. Drive required CI green and stop before merge. Follow AGENTS.md and the crew's handoffs. Reviewer and QA wait for their respective handoffs. Fold the preparation commit into the implementation history. Keep the reviewed code and QA evidence traceable to the final PR head. Report the PR, checks and any blockers via Runner.

The two #1949 trios share a Mac. Use only this worktree's Cargo target. Serialize heavy test suites across both by prefixing those commands with `/usr/bin/lockf -k /tmp/runner-1949-tests.lock`. Release it between commands. QA alone takes `script/qa-lock` before app setup and holds it through cleanup. Use only run-owned data in the development environment. Follow the [same-Mac two-host procedure](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for remote checks. Record which checks ran, evidence and any gaps. No full smoke, other issue implementation, merge or release.
