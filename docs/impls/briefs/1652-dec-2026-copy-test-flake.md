# #1652 — Deflake the DEC 2026 Copy test

## 1. Starting point

- **Issue:** [yicheng47/runner#1652](https://github.com/yicheng47/runner/issues/1652) (`bug`, `P2`, `agent-ready`).
- **Branch / worktree:** `fix/1652-dec-2026-copy-test-flake` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1652-dec-2026-copy-test-flake`, from `origin/main` at `2fce49dc`.

Work only in this worktree, with its own Cargo `target/`.

## 2. Problem and outcome

`runner-app`'s `terminal::input::tests::copy_during_dec_2026_reopens_returns_live_text_synchronously_and_preserves_paste_and_ctrl_c_order` failed both nextest tries on a macOS CI shard of PR #1645 and passed on re-run. The failing assertion was "published display must stay frozen after synchronous Copy" (`left: "LIVE! 1234"`, `right: "hello 1234"`).

Cause: the mirror's DEC 2026 render hold expires at a wall-clock deadline, `MIRROR_SYNC_HOLD_TIMEOUT` (150 ms), which each `?2026h` reopen resets to `now + 150 ms`. The test keeps the hold open from a thread that reopens it every 65 ms with real `thread::sleep`, then runs Copy and reads the snapshot. On a loaded runner more than 150 ms passes after the last reopen, the hold expires and the live frame is published. The test's wall-clock latency bounds on Copy (median under 1 ms, under 5 ms during the hold) can fail the same way.

Outcome: the test asserts the same behaviour (Copy during an active hold returns the live grid text, keeps the hold, leaves the published frame frozen, and keeps Paste and Ctrl+C order), with no dependence on real time.

## 3. Read first

- The test in `crates/runner-app/src/terminal/input.rs`.
- `crates/runner-terminal/src/terminal.rs`: `MIRROR_SYNC_HOLD_TIMEOUT`, `render_hold_deadline`, and the `#[cfg(test)]` hook `TerminalMirror::test_feed_at(seq, bytes, now)`.
- `crates/runner-terminal/src/terminal/tests.rs`: the existing deadline test that feeds at a controlled clock with a future epoch (`let t0 = Instant::now() + Duration::from_secs(10)`), so the OS clock cannot reach the deadline. Follow that pattern.

## 4. Deliverables and boundaries

- Drive the hold with a controlled clock instead of real sleeps, for example by making `test_feed_at` available to `runner-app` tests under `#[cfg(any(test, feature = "test-support"))]` (its dev-dependency already enables `runner-terminal/test-support`) and feeding the reopens at a future epoch. Drop the 65 ms feeder thread if it is no longer needed.
- Remove the wall-clock latency assertions, or replace them with a check that does not depend on machine speed. Keep every behavioural assertion.
- Check the other tests in `terminal/input.rs` that use the same feeder pattern, and fix any with the same race in this pull request. Leave unrelated tests alone.
- Non-goals: any change to the 150 ms product behaviour or to non-test code paths. A test-support visibility change is fine.

## 5. Validation and handoffs

- **`@coder`:** run the fixed test (and any other changed test) 20 times with `cargo nextest run -p runner-app --stress-count 20 -E 'test(<name>)'` and state the count, and run it once more under CPU load (for example alongside a `cargo build` in another shell) to show it no longer depends on timing. Then run `cargo test -p runner-app terminal::input`, `cargo test -p runner-terminal`, `make clippy`, `make fmt-check` and `git diff --check`. Hand the candidate SHA to `@reviewer` before pushing.
- **`@reviewer`:** check that every behavioural assertion is kept, that no real sleep or wall-clock bound remains in the changed tests, and that product code is unchanged apart from test-support visibility. No live checks: this is a test-only fix.

## 6. Authorization

Jason approved one `neon duo` (`coder`, `reviewer`) mission for #1652 (2026-12-10). Commit and push `fix/1652-dec-2026-copy-test-flake` and open a non-draft PR against `main` with `Fixes #1652`, labelled `risk-low` and `no-behavior-change`.
