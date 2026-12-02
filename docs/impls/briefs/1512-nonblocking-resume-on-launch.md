# #1512 — Non-blocking launch resume and clean daemon shutdown

## Starting point

- **Issue:** [#1512](https://github.com/yicheng47/runner/issues/1512) (`bug: sequential resume-on-launch blocks other sessions and clean daemon shutdown when one workspace path stalls`)
- **Branch:** `fix/1512-nonblocking-resume-on-launch`
- **Worktree:** `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1512-nonblocking-resume-on-launch`
- **Base revision:** `origin/main` at `db880a85`
- **Isolation:** keep the root checkout on `main`; use this worktree's own `target/` (no shared `CARGO_TARGET_DIR`). Sibling worktree `.worktrees/preview` exists on disk; do not touch it.

## Problem and outcome

Three defects in `runnerd`'s launch-resume and shutdown paths were exposed when one workspace sat on a stalled external volume:

1. **Serialized launch-resume blocks healthy sessions:** `consume_launch_claims_until` (`daemon/resume.rs`) holds `ResumeConsumer::active` across each `session_resume_on_launch` call (including `is_missing_worktree_path` and `seed_runtime_project_trust` -> `std::fs::canonicalize(cwd)`). One stalled path blocks every later session and stalls `daemon/launch-resumed` indefinitely.
2. **Shutdown teardown blocks behind a wedged resume:** `serve_with_listener` (`daemon/server.rs`) calls `resume_consumer.stop()` — blocking on `self.active.lock()` — *before* `begin_shutdown()`, `stamp_shutdown_sessions`, and `kill_many`. Any resume wedged in disk I/O exhausts the 8 s `SHUTDOWN_TIMEOUT` before stamping active sessions or cleanly killing PTYs.
3. **Mission slot resume skips the missing-`cwd` guard:** `SessionManager::resume` (`session/manager/resume.rs`) only enforces `!Path::new(cwd).is_dir()` when `mission_ctx.is_none()`. When a mission slot's directory is missing/unmounted, trust seeding logs `ENOENT` and Runner spawns the agent into a nonexistent directory anyway.

Intended outcome:

- A stalled or slow session resume never serializes or blocks resuming unrelated sessions on healthy disks.
- Shutdown teardown stops new launch-resume claims immediately without blocking on wedged I/O, runs `begin_shutdown()`, `stamp_shutdown_sessions`, `cancel_all_pending_spawns`, and `kill_many` promptly, and stays race-free against concurrently finishing resumes (pending/in-flight claims are preserved for next launch and no late PTY spawn escapes shutdown).
- Resuming a non-shell mission slot whose `cwd` does not exist fails cleanly with `"working directory does not exist: <cwd>"` (on both `resume_on_launch` and manual `resume`), while shells keep their fallback-directory behavior.

## Read first

- `crates/runner-daemon/src/daemon/resume.rs` (`ResumeConsumer`, `consume_resume_on_launch_until`, `consume_launch_claims_until`)
- `crates/runner-daemon/src/daemon/server.rs` (`serve_with_listener`, `stamp_shutdown_sessions`, `SHUTDOWN_TIMEOUT`, `RESUME_SHUTDOWN_TIMEOUT`)
- `crates/runner-daemon/src/ops/session.rs` (`session_resume_on_launch`, `is_missing_worktree_path`)
- `crates/runner-daemon/src/session/manager/resume.rs` (`SessionManager::resume`, `resume_on_launch`, `self.shutdown`, mission-slot `cwd` check)
- `crates/runner-daemon/src/session/manager/spawn_spec.rs` (`seed_runtime_project_trust`) and `crates/runner-daemon/src/repo/session.rs` (`take_resume_on_launch_excluding`, `finish_resume_on_launch`, `mark_running_for_resume_on_launch`)
- `crates/runner-daemon/src/session/manager/tests/resume.rs` (`launch_resume_keeps_missing_cwd_as_a_chat_error`, `codex_mission_resume_grants_event_log_dir_to_sandbox`)

## Deliverables and boundaries

1. **Non-blocking launch-resume (`daemon/resume.rs`):** decouple individual `session_resume_on_launch` calls with bounded concurrency so a stalled path cannot starve healthy sessions, preserve `AUTO_RESUME_STAGGER_MS` pacing for healthy non-shell agent launches where appropriate, and publish `daemon/launch-resumed` cleanly without blocking shutdown or leaking claims.
2. **Non-blocking shutdown teardown (`daemon/resume.rs`, `daemon/server.rs`):** make `ResumeConsumer::stop()` stop claiming new sessions without blocking teardown on wedged I/O, run `begin_shutdown()` ahead of `stamp_shutdown_sessions` and `kill_many` so late-unblocking resumes cannot spawn stray PTYs, and verify `mark_running_for_resume_on_launch` / `finish_resume_on_launch` preserve in-flight claims for next launch.
3. **Mission slot missing-`cwd` guard (`session/manager/resume.rs`):** remove the `mission_ctx.is_none()` bypass on `!Path::new(cwd).is_dir()` for non-shell sessions. Update `codex_mission_resume_grants_event_log_dir_to_sandbox` in `tests/resume.rs` to create an existing temp dir, and add tests covering missing mission-slot `cwd` on both `resume` and `resume_on_launch`.
4. **Automated tests:** add non-racy unit and daemon tests proving (a) a stalled launch-resume does not block healthy sessions, (b) teardown stamps active sessions and kills live PTYs promptly while a launch-resume worker is blocked, with zero stray spawns if it unblocks after shutdown starts, and (c) missing mission-slot `cwd` fails cleanly while shell fallback still works.
5. **Non-goals:** no per-connection RPC worker redesign or general `git`/FS timeouts (`#1511`), no companion remote-host changes (`#1507`), and no UI, protocol, SQLite schema, or `docs/guide/` changes.

## Validation and handoffs

- **`@coder`:** run `cargo test -p runner-daemon`, stress-loop new/affected concurrency, shutdown, and resume tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`, plus `make clippy`, `cargo fmt --all -- --check`, and `git diff --check`. Do not launch the dev app. Hand off candidate SHA and stress-loop counts to `@reviewer`.
- **`@reviewer`:** review `core-review` paths (`daemon/resume.rs`, `daemon/server.rs`, `session/manager/resume.rs`) for shutdown/spawn races, `RESUME_ON_LAUNCH_CLAIMED -> PENDING` requeue safety, bounded concurrency/stagger semantics, missing-`cwd` edge cases, and non-racy tests. Name candidate SHA and QA checks on clean review; add `reviewed` and post the reviewed SHA once the PR opens.
- **`@qa`:** after clean review, acquire `script/qa-lock` (`script/qa-lock acquire --timeout 540`) and verify reproduction + fix on isolated private-`HOME` dev daemons under `/tmp` (never touching installed Runner or pre-existing user `runner-dev` sessions):
  1. **Repro & verify missing mission-slot `cwd`:** compare base `db880a85` vs candidate with a resumable mission slot whose `/tmp` `cwd` is deleted before relaunch (`resume_on_launch` on) alongside a healthy session; verify base spawns into the missing dir while candidate rejects it cleanly with no spawned agent and still resumes the healthy sibling.
  2. **Verify launch-resume & clean shutdown:** verify healthy multi-session launch-resume completes and emits `daemon/launch-resumed`, and verify `runner daemon stop` logs `runnerd resume stamp committed` and terminates live PTYs cleanly within `SHUTDOWN_TIMEOUT` (including with an active/slow launch-resume in flight where reproducible, disclosing honestly any kernel-stall limit).
  3. Record commands, before/after repro evidence, `runnerd.log` excerpts, and scope disclosures in `docs/tests/runs/1512-nonblocking-resume-on-launch-mac.md`. Stop all private-`HOME` daemons cleanly (no orphan `runnerd`), delete `/tmp` fixtures, and release `script/qa-lock`.

## Authorization

Approved crew: **neon trio** (3 agents: Antigravity coder, Codex reviewer, Codex qa). After clean review and clean macOS QA, the crew may commit and push `fix/1512-nonblocking-resume-on-launch` (folding this brief into the implementation commit), open a PR against `main` (`Fixes #1512`, labels `risk-medium`, `reviewed`; keep `core-review` when added; omit `frontend-only`; keep `needs-live-test` only if a selected check fails/blocks, otherwise omit and disclose macOS QA + Windows/Linux CI coverage in the PR body), and drive CI green. Do not merge.
