# Settle idle missions after five seconds (#1715)

## Mission and authorization

Jason selected `neon trio` (coder, reviewer, qa) for [#1715](https://github.com/yicheng47/runner/issues/1715) on existing draft PR [#1788](https://github.com/yicheng47/runner/pull/1788). Implement, independently review and live-test the change. The crew is authorized to commit, push to `fix/1715-mission-settlement` (PR #1788), update PR #1788's description, labels and ready-for-review state, and drive CI green on both platforms. Stop at the open PR for Jason's `core-review` and final merge; do not merge.

Use the existing branch `fix/1715-mission-settlement` (base `b59d91f4`, with this brief committed on top) in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1715-mission-settlement` with its own `target/`. Read `AGENTS.md` and [docs/features/1715-mission-settlement.md](../../features/1715-mission-settlement.md), which is the signed-off authoritative spec for every behavior and boundary detail.

## Read first

- [docs/features/1715-mission-settlement.md](../../features/1715-mission-settlement.md) — signed-off spec (reviewed clean at `b59d91f4`).
- `crates/runner-daemon/src/router/dispatch.rs` and `crates/runner-daemon/src/router/mod.rs` — `Dispatcher`, `Subscriber.attempt`, `start_notice`, `resubmit`, `Input::Stop`, `Router`, `RouterRegistry`.
- `crates/runner-daemon/src/ops/mission/report.rs`, `crates/runner-daemon/src/ops/mission/interrupt.rs`, `crates/runner-daemon/src/ops/mission.rs` and `crates/runner-daemon/src/ops/mission/feed.rs` — `SETTLE_WINDOW`, `PhaseInput`, `derive`, `read_states`, `Reports::apply`, `mount_mission_router`, `mark_on_boot`.
- `crates/runner-daemon/src/ops/mission/report/tests.rs` and `crates/runner-daemon/src/router/tests/mod.rs` — controlled-time test harnesses.

## Coder

Implement all three phases of [docs/features/1715-mission-settlement.md](../../features/1715-mission-settlement.md):

1. Expose atomic `(active, seq)` delivery state from `Dispatcher` / `Router`, published before blocking `inject_reserved` / `resubmit` writes and before waking `Reports`, kept continuously active across `attempt.take()` / Enter / retry / confirmation, and cleared (advancing `seq`) on completion, refusal, failure, member removal and `Input::Stop` early return without holding router locks across I/O or callbacks.
2. Wire that state into `ops/mission/report.rs` and lower `SETTLE_WINDOW` to 5 seconds (shared with `interrupt.rs`). Hold non-settled missions in `Working` while delivery is active, keep delivery separate from `spawning` for `Ended`, preserve an otherwise quiet already-`Settled` mission's phase and `quiet_since` while member observations stay unchanged, wake `Reports` directly on active-delivery transitions (preserving `delivery` → `tracking` lock order; never broadcast `mission/changed` when the phase did not change), reset `quiet_since` on active delivery or a moved sequence without `Restart::Settled` backdating that post-delivery window, and re-check `(active, seq)` before committing a new `Settled` transition in `Reports::apply`. When that final delivery check vetoes settlement, also discard any tentative `mission/changed` emission, queued report and `restarts` consumption for that transition.
3. Update `docs/guide/concepts/missions.md`, `docs/guide/zh-CN/concepts/missions.md`, `docs/arch/arch.md` and `MIS-LINK-07` in `docs/tests/regression/missions.md`. No second timer, new phase, protocol field or UI work.

Cover every automated test case in the spec's Verification section using controlled time, including delayed blocking writes/resubmits across the 5 s boundary, pre-commit race veto, actual wake scheduling without forcing refresh, short/cancelled attempts between throttled refreshes, the +5 s post-confirmation hook boundary, drained/counted report assertions for retries on `Settled`, held drafts, confirmed unread mail, priority, background work, stale report cancellation and `Restart::Settled`. Run `cargo test --locked -p runner-daemon`, `make clippy`, `make fmt-check` and `python3 script/check-guide-translations.py`, plus the 20-iteration nextest stress loop for any new or changed test that waits on real background work. Fold the spec and this brief cleanly into the PR's commits, update PR #1788's labels (drop `no-behavior-change`, set the right risk label, keep `needs-live-test` until QA passes, never remove `core-review`) and hand the reviewed candidate commit to reviewer.

## Review and QA

Reviewer inspects the candidate commit against the spec, checking blocking-write publication, pre-commit veto rollback (phase, `mission/changed`, report queue and `restarts`), lock ordering, `Settled` retry preservation, `Restart::Settled` handling, test determinism and doc parity. Once clean, reviewer adds `reviewed` naming the reviewed commit, and coder hands that commit to QA. Fixes route back through reviewer before QA retests affected cases.

QA runs the two live scenarios in [docs/features/1715-mission-settlement.md](../../features/1715-mission-settlement.md) in the development app under `script/qa-lock` and project isolation rules: (1) linked two-member handoff with an idle receiving chat and an external `runner mission wait` started while `Working`, checking Projects and Active (expanded and collapsed) against `mission show` and confirming the 5 s settle delay, unread dot, exit code 0 and single chat report; (2) `MIS-LINK-07` with and without Claude Code background work. Record evidence, timestamps, failures/retries and cleanup in `docs/tests/runs/1715-mission-settlement-mac.md`, commit/push the run log (or hand back to coder if a bug is found), update PR #1788's description with the results and remove `needs-live-test` once all selected checks pass.
