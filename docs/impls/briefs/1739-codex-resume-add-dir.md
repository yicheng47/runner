# #1739 — Resume codex mission sessions on codex 0.178.0

The **astra-trio** fixes [#1739](https://github.com/yicheng47/runner/issues/1739) in `.worktrees/fix-1739-codex-resume-add-dir`, on branch `fix/1739-codex-resume-add-dir`, starting from `origin/main` at `f1dc8d09`. Jason approved implementation, independent review, live QA, commits, pushes, opening a pull request against `main` and CI. Jason handles the merge. Do not add agents. An earlier mission on this branch stopped before any commit, so start from this brief.

## Problem

Codex 0.178.0 shuts down `codex resume <id>` when the launch includes an `--add-dir` it cannot match against the thread's saved workspace roots. It prints `Error: Cannot confirm --add-dir in the current workspace before resuming.` and exits with code 1. The check is in `codex-rs/tui/src/app/startup.rs` at `rust-v0.178.0`, from openai/codex#67511 and related PRs. Runner passes `--add-dir <mission data dir>` on every codex mission launch, so every stop and resume crashes the member, as does the automatic resume after a Runner restart. Fresh starts and direct chats work.

The flag grants nothing. Every codex mission slot already runs with `--ask-for-approval never --sandbox danger-full-access`: `PERMISSIONS.mission_bypass` in `runner-core/src/protocol/runtime_metadata.rs` sets it, and `strip_flags` removes the role's own `--ask-for-approval` and `--sandbox`. The fix is to stop passing `--add-dir` for codex. Do not substitute `writable_roots` or any other grant.

## Read first

- `crates/runner-daemon/src/runtimes/codex/mod.rs`: `mission_dir_args`, `launch_args`, plus `codex/tests.rs`.
- `crates/runner-daemon/src/runtimes/helpers.rs`: `add_dir`; check its other users.
- `crates/runner-daemon/src/session/manager/spawn_spec.rs`: `compose_args` and the launch preview tests.
- `crates/runner-daemon/src/session/manager/output.rs`: the `resume of … exited after … with exit code …` warning.

## Deliverable

1. **Drop codex's `--add-dir`.** Codex's `mission_dir_args` returns nothing, for fresh launches and resumes alike.
   - Remove code only codex used.
   - Leave other runtimes' mission folder arguments unchanged.
   - Update launch previews and goldens that show `--add-dir` for codex.
2. **Make an early resume exit diagnosable.** When a resumed session exits during startup, log a bounded tail of its terminal output with the existing warning, so the next failure like this shows its error in `runnerd.log`. This touches `session/manager/`, so expect `core-review`.
3. **Tests.**
   - Codex mission argv for a fresh start and a resume has no `--add-dir`, and keeps the bypass flags and `resume <uuid>`.
   - Direct-chat argv is unchanged.
   - The early-exit log carries the output tail.
   - Follow the stress rule only where a test waits on real background work.

Out of scope: other runtimes' resume, and codex trust seeding.

## Checks and handoff

- **Coder.** Run the affected `runner-daemon` tests, workspace Clippy and formatting. Coder and reviewer do not launch the app.
- **Reviewer.** Review the full diff. Check that no codex mission path still adds `--add-dir`, that the mission bypass still applies on resume, and the bounds of the logged output tail. Pass a reviewed candidate to qa, then review the final pushed head again.
- **qa.** Run these in the development app on codex 0.178.0 (`codex --version`). Use tiny prompts, an inexpensive model with low effort, and fresh `/tmp` folders. Take the QA lock first.
  - Jason may be using the development app for #1733. If another development app is connected, report that to the operator through Runner and wait. Never quit it.
  - Do not restart or touch the installed Runner: this crew's codex sessions run there.

  | Check | Why |
  |---|---|
  | **MIS-LIFE-01** with a codex member | Stop and resume one member, then the whole mission. The resumed member recalls a marker from its earlier turn and can still `runner msg post`. |
  | **DAE-STOP-01** with a codex mission slot | Stop the development daemon and relaunch with resume on launch. The codex slot comes back with the same conversation. |
  | **MIS-LIFE-04** for its codex member | The path reaches the mission folder through a symbolic link. |
  | Direct codex chat stop and resume | Regression check: direct chats never had `--add-dir` and must still resume. |
  | A codex slot that crashed before the fix | If the development app has one, it resumes once the fixed build is running. |
  | Early-exit log | Force a codex resume to exit at startup in a disposable session. `runnerd.log` shows the bounded output tail. |

  Record the results in `docs/tests/runs/1739-codex-resume-add-dir-mac.md`. Windows and Linux are gaps unless available.
- **Labels.** `risk-medium`, `needs-live-test` until qa passes, and `Fixes #1739`.
- **Final report through Runner.** Give the reviewed commit, CI on all platforms, the results per check and any gaps.
