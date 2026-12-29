# #1837 — Fix native Codex CODEX_HOME trust seeding and untrusted StartupDelivery timeout

Work on `fix/1837-codex-trust-startup-gate` in `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1837-codex-trust-startup-gate`, created from `origin/main` at `776a2a0a550337684f52aac358a15172f26771c8`. Keep the root checkout on `main` and use this worktree's own `target/`. Read `AGENTS.md` and [issue #1837](https://github.com/yicheng47/runner/issues/1837).

## Problem and outcome

Live macOS QA for #1807 (`docs/tests/runs/1807-remote-sessions-mac.md`) uncovered two interacting daemon bugs in native Codex startup and direct-chat report gating:

1. **Native `Codex::seed_trust` ignores `CODEX_HOME`.** While `starts_trusted` and WSL2 `seed_trust_for_target` resolve `codex_home(env, cwd)` / `codex_home_for_target`, native `Codex::seed_trust` ignores `_env` and calls `codex_trust::seed_hook_server()` and `codex_trust::seed_project_trust(cwd)`, which unconditionally write to `$HOME/.codex/config.toml`. When a role or environment overrides `CODEX_HOME`, `projects.<root>.trust_level` and `mcp_servers.runner_hooks` are written to the wrong file, leaving Codex stuck on its folder-trust prompt and breaking background title generation.
2. **`StartupDelivery` releases queued mission reports onto an unanswered trust screen when `pending_turn` is true.** `StartupDelivery::for_reports_with_adapter` starts with `trust_cleared: false`, yet `first_turn_timed_out` and `release_stalled_first_turn` do not check `self.trust_cleared`. When an untrusted direct chat launches with an initial prompt (`pending_turn: true`) and stays at a folder-trust prompt, `release_settled_startup` fires after 60s (`FIRST_TURN_START_DEADLINE`) and types queued `[runner]` reports straight into the trust prompt.

Fix both so native `Codex::seed_trust` seeds both `mcp_servers.runner_hooks` and `projects.<root>.trust_level = "trusted"` into the resolved `codex_home(env, cwd)/config.toml`, and untrusted direct chats (`!trust_cleared`) never release reports on the first-turn timeout or stalled-first-turn fallback until trust clears.

## Read first

- `crates/runner-daemon/src/runtimes/codex/mod.rs` (`codex_home`, `starts_trusted`, `seed_trust`, `seed_trust_for_target`).
- `crates/runner-daemon/src/runtimes/codex/codex_trust.rs` (`seed_project_trust`, `seed_hook_server`, `seed_hook_server_at`, `seed_project_trust_at_with_home`).
- `crates/runner-daemon/src/session/manager/startup.rs` (`StartupDelivery::for_reports_with_adapter`, `for_trusted_reports_with_adapter`, `program_session_started`, `observation`, `first_turn_timed_out`, `release_settled_startup`, `release_stalled_first_turn`) and `crates/runner-daemon/src/session/manager/direct_spawn.rs`.
- `crates/runner-daemon/src/session/manager/tests/startup.rs` (including the existing `for_reports` timeout test around line 3483).

## Deliverables and boundaries

- **Native `Codex::seed_trust`:** Resolve the Codex config directory with `codex_home(env, cwd)` (matching `starts_trusted`) and write `mcp_servers.runner_hooks` and `projects.<root>.trust_level = "trusted"` into `<codex_home>/config.toml` via `seed_hook_server_at` and `seed_project_trust_at_with_home`. Preserve broad-root protection against the user's home directory even when `CODEX_HOME` is overridden, and preserve test-mode isolation so `SessionManager` tests never mutate `~/.codex/config.toml` or unexpectedly seed deliberately untrusted temp `CODEX_HOME` test fixtures.
- **`StartupDelivery` trust gating:** Require `self.trust_cleared` in `first_turn_timed_out` and `release_stalled_first_turn` so untrusted direct chats (`reports_only && !trust_cleared`) stay held while waiting on a folder-trust prompt, matching `pending_turn: false`. Ensure that if trust clears after >60s of sitting on a trust screen, the 60s first-turn deadline does not fire immediately against the stale trust-prompt `first_output` timestamp. Preserve the existing 60s anti-stall fallback for mission members (`new_with_adapter`) and trusted direct chats (`for_trusted_reports_with_adapter`). Check hook/program-status transitions so trust clearing and post-trust delivery remain seamless.
- Keep scope strictly to `#1837`: no UI changes, no unrelated refactors, and no guide edits unless user-visible docs are affected.

## Validation and handoffs

- **Coder:** Implement both fixes and add/update deterministic unit and integration tests in `runner-daemon` covering: native `CODEX_HOME` trust + `runner_hooks` seeding (absolute and relative `CODEX_HOME`, fallback to default `$HOME/.codex`, broad-root skip), untrusted direct chat with `pending_turn: true` staying held past 60s and through `release_stalled_first_turn`, trusted direct chat and mission member still releasing at 60s, and trust clearing after >60s without immediate timeout. Run `cargo test -p runner-daemon`, workspace `make clippy`, and `make fmt` check. Hand the frozen local commit SHA and checks to `reviewer` via Runner before any push or PR.
- **Reviewer:** Review the candidate commit for correctness across `CODEX_HOME` resolution, test-mode isolation, `trust_cleared` state transitions, and core session delivery invariants, then name the exact live checks for `qa` once clean.
- **QA:** After clean review, acquire `script/qa-lock` and run two live macOS checks on the reviewed candidate in `runner-dev` with isolated `/tmp` directories and a real Codex binary (never touching `~/.codex/config.toml` or existing dev sessions):
  1. **Custom `CODEX_HOME` seeding:** Launch a Codex direct chat whose role env sets `CODEX_HOME` to a fresh `/tmp` directory, in a fresh untrusted `/tmp` git repo with an initial prompt. Verify Runner seeds `projects.<root>.trust_level = "trusted"` and `mcp_servers.runner_hooks` into `$CODEX_HOME/config.toml` (leaving `~/.codex/config.toml` untouched), Codex starts past any folder-trust prompt, and background title generation works.
  2. **Untrusted `StartupDelivery` hold past 60s:** Launch a Codex direct chat with an initial prompt that stops at Codex's folder-trust prompt (for example, launching with `--cwd /tmp/<dir-a>` and role/extra arg `-C /tmp/<other-untrusted-git-dir>` under a fresh `/tmp` `CODEX_HOME` so `seed_trust` does not seed `<other-untrusted-git-dir>` and `overrides_trust_lookup` sets `starts_trusted = false`), link a disposable mission that emits a report while trust is unanswered, and wait past 65s. Verify `runnerd.log` does not log `startup first-turn gate timed out` and no `[runner]` report is typed into the trust screen; then accept the trust prompt and confirm the queued report delivers cleanly afterward.
  Record candidate identity, check results, `runnerd.log` evidence and redacted screenshots in `docs/tests/runs/1837-codex-trust-startup-gate-mac.md`, clean up disposable test sessions/missions/roles and `/tmp` dirs, release `script/qa-lock`, and report the verdict to `coder`.

## Authorization

Jason authorized the `neon trio` (3 slots: `coder`, `reviewer`, `qa`) to implement [#1837](https://github.com/yicheng47/runner/issues/1837), commit on `fix/1837-codex-trust-startup-gate`, push, open a non-draft PR against `main` with `Fixes #1837` (and appropriate risk/review labels) after clean review and passing live QA, and drive CI green. Stop before merge.
