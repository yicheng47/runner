# #1365 — Unwrap Windows npm/pnpm `.cmd` shims to direct argv delivery

## Starting point

- **Issue:** [#1365](https://github.com/yicheng47/runner/issues/1365) (read issue + 2026-11-28 postmortem on closed PR [#1526](https://github.com/yicheng47/runner/pull/1526)).
- **Spec (authoritative):** `docs/features/1365-windows-npm-shim-unwrap.md`.
- **Branch & PR:** `fix/1365-windows-npm-shim-unwrap` (base `origin/main` `65e08edf`, draft PR [#1552](https://github.com/yicheng47/runner/pull/1552)).
- **Worktree:** `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1365-windows-npm-shim-unwrap`. Keep root on `main`, use this worktree's `target\` (never share `CARGO_TARGET_DIR`), scratch under `%TEMP%\runner-1365-*`.
- **Host notes:** `node.exe`, `npm.cmd`, and a real `npm` `cmd-shim` (`pi.cmd`) are in `C:\Users\ROG\AppData\Local\pi-node\node-v22.23.2-win-x64\`; `cargo-nextest.exe` is in `C:\Users\ROG\.cargo\bin\`. Invoke npm via `cmd /c "npm ..."` (PowerShell blocks `npm.ps1`). `codex` on `PATH` is native `codex.exe`, not `codex.cmd`.

## Problem and outcome

On Windows, npm/pnpm/yarn installs resolve Codex (and other Node CLIs) to `.cmd` shims (`codex.cmd`). Because `cmd.exe` rejects `\r`/`\n`, `apply_runtime_args` strips `first_turn` and `deliver_windows_batch_first_turn` pastes it on `\x1b[?2004h`, sleeps `120 ms` in `inject_paste`, and sends one `\r` with no confirmation. ConPTY delivers that paste as `KEY_EVENT_RECORD`s during Codex's `StartupDraft` bootstrap, splitting it into `[Pasted Content N chars]` and swallowing Enter.

PR #1526 was closed unmerged (+3,156/−139) for over-engineering a 1,345-line screen-heuristic state machine. Stay within **~200–350 lines of production Rust** (plus focused tests):

1. **Unwrap recognized npm/pnpm/yarn `.cmd` shims** to direct `node` + `<script>` + `argv` via `CreateProcessW` (zero-timing `argv` path).
2. **Closed-loop `.cmd`/`.bat` fallback** on `session.turn_started` (`300 ms` + `1.5 s` Enter retry up to `30 s`, stop on turn start/human input/exit/respawn, skip while `needs_you()`), zero screen scraping.

## Read first

- `docs/features/1365-windows-npm-shim-unwrap.md`
- `crates/runner-daemon/src/session/launch.rs` (`is_windows_batch`, `adapt_windows_batch_command`, `compose_path`)
- `crates/runner-daemon/src/session/manager/spawn_spec.rs` (`apply_runtime_args`, `compose_args`)
- `crates/runner-daemon/src/session/manager/capture.rs` (`queue_windows_batch_first_turn`)
- `crates/runner-daemon/src/session/manager/{direct_spawn,mission_spawn,resume,fork}.rs`
- `crates/runner-daemon/src/session/manager/output.rs` (`deliver_windows_batch_first_turn`, `inject_paste`)
- `crates/runner-daemon/src/session/manager/bookkeeping.rs` (`delivery.generation`, `delivery.next_ticket`, `session.turn_started`, `needs_you()`)
- `crates/runner-daemon/src/session/manager/tests/{windows_batch,codex}.rs` and `docs/arch/windows.md`

## Deliverables and boundaries

1. **Shim parser & Windows unwrapper (`launch.rs`):** implement cross-platform `parse_windows_node_shim` for `npm` (`cmd-shim`), `pnpm` (`@pnpm/cmd-shim`, including `NODE_PATH` and `%~dp0`), and `yarn` `.cmd` templates (verify against real `npm`/`pnpm` shims on the Windows host). Fail closed on anything unrecognized, verify target script and `node.exe` exist, and enforce `WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT = 30_000` UTF-16 code units via `ArgvQuote` sizing matching `portable-pty`.
2. **Spawn integration (`spawn_spec.rs`, `capture.rs`, `direct_spawn.rs`, `mission_spawn.rs`, `resume.rs`, `fork.rs`):** unwrap inside `apply_runtime_args` after `source_with_main` catalog lookup without mutating `role.command`. Keep `first_turn` in `argv` when unwrapped and gate `queue_windows_batch_first_turn` on `!first_turn_delivered_via_argv` so no duplicate paste can happen.
3. **Closed-loop `.cmd` fallback (`output.rs`):** replace the one-shot `inject_paste` call in `deliver_windows_batch_first_turn` with a ~60–90 line Windows helper (`300 ms` delay, Enter #1 with `ArmCompletion` + `capture_codex_session_key`, `1.5 s` retry up to `30 s` until `session.turn_started` advances; stop on `stop`, missing handle, `delivery.generation` change, or `delivery.next_ticket` change; skip Enter while `needs_you()` is true). Leave `inject_paste` untouched.
4. **Tests & arch doc:** add cross-platform parser/quoting unit tests in `launch.rs`, Windows PTY/spawn tests in `windows_batch.rs` (unwrapped npm/pnpm shims with multiline `first_turn` + `NODE_PATH`, >30,000 UTF-16 fallback, swallowed-Enter retry, human-input stop, `needs_you` skip, exit/respawn stop), and update the batch-shim note in `docs/arch/windows.md`.
5. **Non-goals:** no `InputProbe` or screen heuristics, no `StartupDelivery` changes, no `first_turn.rs` state-machine sprawl, and no changes to `router::SUBMIT_DELAY`, `crates/runner-terminal`, `crates/runner-app`, or `docs/guide/`.

## Validation and handoffs

- **`@coder` (Windows host):** run `cargo test -p runner-daemon`, stress-loop new PTY/background-thread tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'`, and run `cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings`, `cargo clippy --locked --workspace --all-targets --features updater --profile ci -- -D warnings`, `cargo fmt --all -- --check`, and `git diff --check`. Do not launch the dev app. Hand off candidate SHA and stress-loop count to `@reviewer`.
- **`@reviewer`:** verify fail-closed shim matching, `NODE_PATH` merging, `CreateProcessW` UTF-16 ceiling, single-delivery gating across all spawn/restart paths, fallback stop/skip guards, non-racy tests, and the 200–350 production-line budget. On clean review, name the SHA and Windows live checks; after final push, add `reviewed` and post the reviewed SHA on the PR.
- **`@qa` (Windows host):** after clean review, acquire `python script\qa-lock acquire --timeout 540`, launch the worktree dev app (`.\make.cmd run`), and run the three `npm`-installed Codex (`codex.cmd`) checks in fresh `%TEMP%` folders. Because `codex` on `PATH` on this host is currently native `codex.exe`, install `@openai/codex` into a disposable prefix (e.g. `cmd /c "npm install --prefix %TEMP%\runner-1365-npm-codex @openai/codex"`) and point a disposable dev-app Codex role at `%TEMP%\runner-1365-npm-codex\node_modules\.bin\codex.cmd` so live checks actually exercise `.cmd` shim unwrapping (never alter global installs or existing roles):
  1. Mission start with a multiline first turn — submits automatically with zero manual Enter, no `[Pasted Content N chars]` leftover, and one user turn.
  2. Fresh slot restart — submits automatically with no manual Enter or duplicate submit.
  3. Direct Codex chat from a role with a multiline system prompt — submits cleanly once without manual Enter.
  Record evidence in `docs/tests/runs/1365-windows-npm-shim-unwrap-win.md`, clean up only QA-created sessions, disposable dev-app role(s), and `%TEMP%` fixtures, and release `python script\qa-lock release`.

## Authorization

Approved by Jason on the Windows host for **neon trio** (`coder`, `reviewer`, `qa`). The crew is authorized to commit on `fix/1365-windows-npm-shim-unwrap` (folding this brief and its update into the implementation commit per `AGENTS.md`), push to `origin/fix/1365-windows-npm-shim-unwrap` (`--force-with-lease` when folding/amending), mark draft PR #1552 ready for review (`Fixes #1365`, `risk-medium`, `core-review` auto-applied, `reviewed` from reviewer with reviewed SHA comment, dropping `needs-live-test` once all Windows live checks pass and are recorded in the PR body), and drive CI green on both platforms. Do not merge.
