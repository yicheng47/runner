# #1329 — `runner mission wait` and `runner mission feed --watch`

## 1. Starting point

- **Issue:** [yicheng47/runner#1329](https://github.com/yicheng47/runner/issues/1329) (`feature`, `P2`, `agent-ready`, `backlog`)
- **Spec:** `docs/features/1329-mission-wait.md` (authoritative contract on this branch)
- **Branch / Worktree:** `feat/1329-mission-wait` at `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1329-mission-wait`
- **Base:** `origin/main` at `00b9eac5`

Work only in this worktree with its own Cargo `target/` (never share `CARGO_TARGET_DIR`); the root checkout stays on `main`. Active sibling worktrees exist for `#1330`, `#1590`, and `#1154` — treat them as separate machines and do not touch or assume unmerged peer work.

## 2. Problem and outcome

External coordinators running outside Runner have no `linked_chat` and receive no `#748` mission reports. `runner mission feed --follow` only exits when a mission terminates or all sessions exit, so it hangs when agents settle idle or pause on a user question (`Needs you`).

**Outcome:**

1. Add `runner mission wait <id> [--json] [--timeout <duration>]` blocking silently on daemon push events until the mission reaches a `#748` reportable state (Settled `0`, Needs you `10`, Failed `11`, Interrupted/stopped/archived `12`, or `--timeout` `13`), printing one final `mission show` snapshot to stdout and exiting cleanly.
2. Rename `runner mission feed --follow` to `runner mission feed --watch`, keeping `--follow` as a hidden compatibility alias, and update CLI help, diagnostics, goldens, skill text, and EN/`zh-CN` guide docs.
3. Zero daemon protocol, storage, or `runner-app` UI changes.

## 3. Read first

- `docs/features/1329-mission-wait.md` (full contract, exit codes, duration grammar, doc list)
- `crates/runner-cli/src/command.rs` and `crates/runner-cli/src/command/cli.rs` (`Command`, `MissionCommand`, `run_remote`, exit-code handling)
- `crates/runner-cli/src/command/feed.rs` (`follow_feed`, `follow_call`, `feed_end_reason`, event subscription loop)
- `crates/runner-cli/src/command/shared.rs` and `crates/runner-cli/src/output.rs` (`output_view`, `View::MissionShow`, `render_mission_show`)
- `crates/runner-daemon/src/ops/mission/feed.rs` (L226–330) and `crates/runner-daemon/src/ops/mission/report.rs` (L70–160, L441–543) — confirms `mission_status` already returns `phase` and `report.rs` already emits `mission/changed` for every unarchived mission's phase transition
- `crates/runner-cli/src/help.rs`, `crates/runner-core/src/protocol/agent_skill.rs`, and `crates/runner-daemon/src/agent_skill.rs`

## 4. Deliverables and boundaries

1. **`runner mission wait <id> [--json] [--timeout <duration>]`:**
   - Add `MissionCommand::Wait { mission: String, timeout: Option<String> }` (or parsed `Duration` via hand-rolled `parse_duration` with no new crate dep: supports positive `ms`, `s`, `m`, `h` and compound forms like `1h30m`; rejects empty/zero/bare-number/duplicate/unknown/overflow with exit code `2` before connecting).
   - Subscribe (`client.subscribe()`) **before** calling `mission_status` so no transition is missed. Resolve mission ID/prefix via `resolve_mission_id`.
   - Map `mission_status` snapshot to exit code: `phase == "settled"` → `0`; `phase == "needs_you"` → `10`; `phase == "failed"` → `11`; `phase == "interrupted"` → `12`; `phase == "ended"` or non-null `mission.archived_at` → `11` if `crashed_session_count > 0` or any session has `status == "crashed"` (matches `report.rs:466`), else `12`; `phase == "working"` (or absent while still running) → keep waiting.
   - Return immediately if already reportable/ended on first check.
   - On push loop: wake and re-check `mission_status` on `mission/changed` (matching `mission_id` or unscoped), `session/exit` / `session/updated` / `session/spawned` / `session/archived` (matching `mission_id` or unscoped), or `EventError::Lagged(_)`. Ignore events scoped to other missions. Exit `3` on `daemon/disconnected` or `EventError::Closed`. Exit `130` with a stderr message on Ctrl-C so scripts never confuse Ctrl-C with `0` Settled.
   - On `--timeout` expiry: print the latest `mission_status` snapshot to stdout and exit `13` (no stderr error).
   - On any structured outcome (`0`/`10`/`11`/`12`/`13`): print exactly one snapshot to stdout via `View::MissionShow` (plain, single valid JSON object with `--json`, or mission ID with `-q`) and emit no error line to stderr. Keep existing error codes `1`/`2`/`3`/`5`.
2. **Rename `mission feed --follow` → `--watch`:**
   - Change `MissionCommand::Feed`'s flag to `--watch` with hidden `alias = "follow"` (not `visible_alias`, so `--help` and CLI docs show `--watch` only while `--follow` still parses).
   - Update `validate_remote_with` (`--watch requires a positive --limit`), `feed.rs` recovery/resume stderr hints, `command/shared.rs` (`postprocess_response`), unit/golden tests, and `crates/runner-cli/tests/goldens/cli.txt`.
3. **Help, skill, and guide docs:**
   - Update `crates/runner-cli/src/help.rs` and `crates/runner-core/src/protocol/agent_skill.rs` (add one line under external usage for `runner mission wait <id>`; keep existing inside-chat and inside-mission no-watcher tests green and update `--follow` assertions cleanly).
   - Regenerate `docs/guide/reference/cli.md` and `docs/guide/zh-CN/reference/cli.md` with `make guide-cli` (CI checks this).
   - Update both English and `zh-CN` pages: `docs/guide/concepts/missions.md`, `docs/guide/guides/drive-runner-from-agents.md`, and `docs/guide/guides/troubleshooting.md` (plus `zh-CN/` mirrors).
4. **Non-goals:** No callbacks/webhooks, no daemon/protocol/SQLite changes, no `runner-app` UI changes, no new Cargo dependencies.

## 5. Validation and handoffs

- **`@coder`:**
  - Add thorough unit tests in `crates/runner-cli/src/command/tests.rs` (duration parser matrix, every `mission wait` exit code including `ended` + crashed → `11`, immediate return when already settled/needs-you/failed/ended, single-object `--json`, `--timeout` → `13` with snapshot, cross-mission event filtering, lag recovery, daemon disconnect → `3`, `--watch` + hidden `--follow` alias).
  - Add real-daemon process/roundtrip tests in `crates/runner-cli/tests/` (two concurrent waits on separate missions do not cross; `runnerd` exit returns code `3`; `--watch` and hidden `--follow` alias work end-to-end).
  - Loop any new async/daemon timing tests with `cargo nextest run -p runner-cli --stress-count 20 -E '<filter>'` and state the exact filter and count in the handoff.
  - Run `make guide-cli`, `make verify`, and `git diff --check`. Do not launch the desktop app.
  - Review runs on the working-tree diff first (no PR before clean review). Before final push, fold this brief into the implementation commit so no standalone brief commit remains in PR history (keep `docs/features/1329-mission-wait.md` and `docs/features/README.md` in the PR).
- **`@reviewer`:**
  - Audit the subscribe-before-snapshot race window, exit-code edge cases (`ended` + crashed, `archived_at`, Ctrl-C, `--timeout` printing latest snapshot without stderr noise, `--json` single-object validity), duration parser overflow/invalid-input handling, hidden `--follow` backwards compatibility, `agent_skill.rs` / `help.rs` anti-watcher boundaries, EN + `zh-CN` doc parity, and race-free tests.
  - Confirm in the clean review that no live UI QA is required (pure CLI + docs, no app-UI surface). Once the PR is opened, add the `reviewed` label naming the exact head SHA in a PR comment.

## 6. Authorization

Jason approved a `neon duo` (`coder`, `reviewer`, 2 agents) for `#1329`. Authorized to commit and push `feat/1329-mission-wait` (folding this brief into the implementation commit before final push), open a non-draft PR against `main` with `Fixes #1329` and `risk-medium` (plus `reviewed` by `@reviewer` on the final head SHA), and drive CI green on all platforms. Do not merge.
