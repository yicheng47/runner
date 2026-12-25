# Fix #1838 — Duplicate watcher status and snapshot on Windows when deleting the selected Changes base branch

- **Issue:** [#1838](https://github.com/yicheng47/runner/issues/1838) (follow-up to [#1631](https://github.com/yicheng47/runner/issues/1631) / PR [#1825](https://github.com/yicheng47/runner/pull/1825))
- **Branch & worktree:** `fix/1838-windows-base-delete-refresh` in `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1838-windows-base-delete-refresh` (own Cargo `target/` directory; never modify root `C:\Users\ROG\repos\yicheng47\runner` `main` checkout)
- **Mission:** `01MAPNZPVNPP5WD0F5W7Y96Y34` (`coder` Antigravity `gemini-4-neon` xhigh, `reviewer` Codex `gpt-6.3-astra` xhigh, `qa` Codex `gpt-6.2-sol` high)

## Problem

During native Windows live QA of #1631 (`docs/tests/runs/1631-side-panel-git-refreshes-win.md`, Check C3), deleting the selected local base branch via `git branch -d qa-base` while **Changes** is open correctly restored `Auto · main` and displayed the amber fallback notice, but triggered **two** identical metadata-only `files/status` events ~306 ms apart (`watch_id: 16`, `initial: false`, `flush_seq: null`) and ran **two** full `changes_snapshot` refreshes (32 Git launches, 1.81–1.86 s) on both attempts.

Local QA evidence from the reproduction is preserved under `C:\Users\ROG\AppData\Local\Temp\runner-files-perf-qa-20261225-212538\` (`C3-delete-events.jsonl`, `trace-checked.json`, `git-trace.jsonl`).

## Deliverables

1. **Root-cause fix:** Determine why `git branch -d` on Windows produces two metadata-only `files/status` events (~306 ms apart) and two full `changes_snapshot` runs, and fix the root cause cleanly without breaking:
   - Immediate fallback to `Auto · main` with the amber notice when a selected local or remote base is deleted (`WS-CHANGES-10`).
   - Immediate refresh on genuine git-metadata changes (`git switch` at same HEAD, `git commit`, `git reset --soft`, `git branch -D`, `git worktree add`/`remove`, `git fetch`) on Windows, macOS, Linux, and WSL2 (`WS-CHANGES-09`, `WS-CHANGES-04`).
   - Native Windows `WindowsPollBackoff` (`10 s → 60 s`) and `ReadDirectoryChangesW` watch semantics.
   - No fixed client-side sleeps to swallow events.
2. **Automated tests:** Add deterministic unit/integration regression tests proving the root cause is fixed (and run `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on every new/modified test waiting on real watchers, threads, subprocesses, or timers).
3. **Code review & Windows live QA:**
   - `@coder` implements, validates (`cargo test`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `git diff --check`, and 20-run nextest stress loop on real-background tests), and hands off to `@reviewer`.
   - `@reviewer` reviews the full diff, tests, and cross-platform watcher/Changes invariants; hands a clean review back to `@coder`.
   - `@qa` acquires the shared QA lock (`C:\Users\ROG\.local\bin\python.exe script\qa-lock acquire --timeout 540`), builds and launches `.\make.cmd run` strictly from `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1838-windows-base-delete-refresh`, and runs targeted native Windows live verification:
     - Re-verify #1631 C3 (`WS-CHANGES-10` deleting a selected local base branch via `git branch -d` — repeated twice — confirming **one** watcher `--ignored=matching` status, **one** `changes_snapshot`, immediate fallback to `Auto · main` with the amber notice, and zero duplicate metadata-only status storm).
     - Re-verify adjacent metadata/Changes checks (`WS-CHANGES-09` same-HEAD branch switch, `WS-CHANGES-04` Viewed carry-over on commit, and base selection + Auto restore) plus a quick open/save refresh sanity check (`WS-CHANGES-13`).
     - Record the run in `docs/tests/runs/1838-windows-base-delete-refresh-win.md` (and note the passing #1631 C3 retest).
     - Clean up owned fixtures/sessions, restore dev settings byte-for-byte, stop dev app/daemon, and release `qa-lock`.

## Authorization

Jason authorized adding `coder` and `reviewer` into mission `01MAPNZPVNPP5WD0F5W7Y96Y34` to fix `#1838` end-to-end. After clean review and passing Windows live QA, `@coder` folds this brief into a clean implementation commit (with the QA record), pushes `fix/1838-windows-base-delete-refresh`, opens a non-draft PR against `main` (`Fixes #1838`, `Refs #1631`, appropriate risk label, `needs-live-test` omitted once Windows QA passes and no macOS-specific changes require macOS live QA — or kept if `@reviewer` names a macOS check), `@reviewer` adds the `reviewed` label and comment naming the reviewed head commit, and `@coder` drives CI green on both macOS and Windows and stops before merge.
