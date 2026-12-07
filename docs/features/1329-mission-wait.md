# 1329 — `runner mission wait` and `runner mission feed --watch`

Tracking issue: [yicheng47/runner#1329](https://github.com/yicheng47/runner/issues/1329)

## Motivation

A coordinator outside Runner — such as an agent session hosted in another terminal or tool — can start a mission with `runner mission start` and `runner mission add-role`, but it has no `linked_chat` and receives no `#748` automatic reports. Runner cannot safely type into sessions it does not own because it cannot observe whether that session is idle or has an unsent draft.

Today's `runner mission feed --follow` does not fill this gap: it streams live events until the mission is aborted, completed, archived, or all sessions exit. Because mission sessions stay alive and idle when they settle or wait on a person question, `feed --follow` hangs indefinitely instead of handing control back to an external coordinator.

Giving the CLI a dedicated blocking wait command (`runner mission wait`) lets any external host run it in the background and wake its coordinator on exit, branching directly on the exit code. At the same time, renaming `mission feed --follow` to `mission feed --watch` (with `--follow` kept as a hidden alias) replaces the awkward `follow` wording with standard `--watch` semantics for live streaming while keeping `wait` unmistakably distinct as a state gate.

## Scope

### 1. `runner mission wait`

```sh
runner mission wait <id> [--json] [--timeout <duration>]
```

- **Target:** accepts a mission ID or unique prefix (same resolution rules as `mission link` / `mission show`). Required outside a mission; validate cleanly with exit code `2` when missing or invalid.
- **Blocking contract:** subscribes to daemon events first (before reading the initial snapshot, preventing missed transitions), calls `mission_status`, and blocks until the mission reaches a reportable state from the `#748` state machine (`phase` in `MissionStatusSnapshot`), or until `--timeout` elapses.
- **Immediate return:** if the mission is already in a reportable or ended state when `mission wait` starts, it prints the snapshot and exits immediately with the corresponding exit code so a late wait never misses a transition.
- **Single final snapshot on stdout:** stays silent while waiting, then prints the resulting mission snapshot once on exit using `View::MissionShow` (plain key/value + member table by default, a single valid JSON object matching `mission show --json` with `--json`, or the mission ID with `-q`). Structured outcome exit codes (`0`, `10`, `11`, `12`, `13`) do not print error lines to stderr.
- **Exit codes:**
  - `0` — **Settled** (`phase == "settled"`).
  - `10` — **Needs you** (`phase == "needs_you"`).
  - `11` — **Failed** (`phase == "failed"`, or `phase == "ended"` / archived when `crashed_session_count > 0` or any session has `status == "crashed"`, matching `report.rs`'s rule that a sole/last member crash still reports as failure even when `derive()` yields `Ended`).
  - `12` — **Interrupted, stopped, or archived** (`phase == "interrupted"`, or `phase == "ended"` / non-null `archived_at` without crashed sessions).
  - `13` — **`--timeout` elapsed** while still working (still prints the latest `mission show` snapshot to stdout).
  - `130` — interrupted by Ctrl-C (`SIGINT`), so scripts never mistake a manual interrupt for `0` Settled.
  - Existing error codes keep their meaning: `1` general error (including missing mission or per-request timeout), `2` usage / invalid `--timeout`, `3` Runner / `runnerd` not running or disconnected mid-wait, `5` blocked by a sandbox.
- **`--timeout <duration>`:** hand-rolled positive duration parser (no new crate dependency) supporting `ms`, `s`, `m`, `h` and compound forms such as `500ms`, `30s`, `5m`, `1h30m`, `2m30s`. Rejects empty strings, zero durations (`0s`), bare numbers without units, duplicate/unknown units, or overflow with usage exit code `2` before connecting to `runnerd`.
- **Event push & isolation:** reuses `SocketClient::subscribe()` and `mission_status` with no new daemon endpoints, transport, auth, callback registration, or storage. Wakes and re-reads `mission_status` on `mission/changed` (matching `mission_id` or unscoped), `session/exit` / `session/updated` / `session/spawned` / `session/archived` (matching `mission_id` or unscoped), or `EventError::Lagged(_)`; ignores events belonging to other missions. Exits `3` on `daemon/disconnected` or `EventError::Closed`. Survives the desktop app window closing while `runnerd` continues running.

### 2. `runner mission feed --watch` (alias `--follow`)

```sh
runner mission feed [<id>] --watch ...
```

- Rename the `--follow` flag on `MissionCommand::Feed` to `--watch`, keeping `--follow` as a hidden compatibility alias (`#[arg(long, alias = "follow")]`, or `visible_alias` omitted so `--follow` stays hidden in `--help` and generated CLI docs while still accepted at runtime).
- Update `mission feed` help text, validation errors (e.g., `--watch requires a positive --limit`), recovery/resume stderr diagnostics in `crates/runner-cli/src/command/feed.rs`, CLI goldens (`crates/runner-cli/tests/goldens/cli.txt`), and unit/golden tests to advertise `--watch` while verifying the hidden `--follow` alias remains accepted.

### 3. Help, skill, and guide docs

- **`runner help agents` (`crates/runner-cli/src/help.rs`):** mention `runner mission wait <id>` for external coordinators (and keep mission-internal members forbidden from starting watchers/waits on their own mission).
- **Installed Runner skill (`crates/runner-core/src/protocol/agent_skill.rs` and `crates/runner-daemon/src/agent_skill.rs` tests):** add one concise sentence to rule 7 (outside a Runner chat) noting that an external host or coordinator can block on `runner mission wait <id>` (exits `0` settled, `10` needs you, `11` failed, `12` interrupted/stopped/archived, `13` timeout) instead of polling, while preserving the inside-a-chat and inside-a-mission anti-watcher rules.
- **Guide docs (both English and `zh-CN`):**
  - Regenerate `docs/guide/reference/cli.md` and `docs/guide/zh-CN/reference/cli.md` via `make guide-cli`.
  - Update `docs/guide/concepts/missions.md` and `docs/guide/zh-CN/concepts/missions.md` (`Linked chat and reports` section) to document `runner mission wait <id>` alongside `#748` reports.
  - Update `docs/guide/guides/drive-runner-from-agents.md` and `docs/guide/zh-CN/guides/drive-runner-from-agents.md` to show `runner mission wait` for external coordinators and `--watch` instead of `--follow` for `mission feed`.
  - Update `docs/guide/guides/troubleshooting.md` and `docs/guide/zh-CN/guides/troubleshooting.md` if they reference `feed --follow` / recovery hints.

### Non-goals

- Callback targets, webhooks, or adapters that push into external sessions.
- Waking an external model directly or executing user-supplied callback commands.
- Reporting per-feed-message or heartbeat traffic from `mission wait`.
- Any desktop UI (`runner-app`) or daemon protocol (`runner-daemon` / SQLite) changes.

## Implementation Phases

1. **CLI wait command & duration parser (`crates/runner-cli/`):** add `MissionCommand::Wait`, hand-rolled duration parser, exit-code mapping (including `ended` + crashed → `11`), subscribe-before-snapshot loop with `--timeout` and Ctrl-C handling, and clean `CommandOutcome` exit-code plumbing in `command.rs`.
2. **Rename `mission feed --follow` to `--watch` (`crates/runner-cli/`):** switch the primary flag to `--watch` with hidden `--follow` alias and update validation messages, recovery diagnostics, and tests/goldens.
3. **Help, skill, and guides:** update `help.rs`, `agent_skill.rs`, regenerate `docs/guide/reference/cli.md` (`make guide-cli`), and update EN + `zh-CN` guides.

## Verification

- **Unit tests (`crates/runner-cli`):**
  - Duration parser matrix (valid `ms`/`s`/`m`/`h`/compound forms; invalid empty/zero/bare-number/duplicate/unknown/overflow returning exit code `2`).
  - `mission wait` exit-code mapping across every state (`settled` → `0`, `needs_you` → `10`, `failed` → `11`, `ended` with crashed session → `11`, `interrupted` → `12`, `ended` stopped/archived without crash → `12`, `--timeout` → `13`), single-object `--json` output, immediate return when already reportable, cross-mission event isolation, `EventError::Lagged` recovery, and `daemon/disconnected` / `EventError::Closed` → exit `3`.
  - `mission feed --watch` plus hidden `--follow` alias parsing and recovery-hint diagnostics.
  - `agent_skill.rs` and `help.rs` tests verifying the external `mission wait` guidance and preserved anti-watcher rules.
- **Process / integration tests (`crates/runner-cli/tests/`):**
  - Real `runnerd` roundtrip/process test verifying two concurrent waits on distinct missions do not cross, a wait exits `3` when `runnerd` stops, and `--watch` / `--follow` both work end-to-end.
  - Stress-loop any new async/daemon timing tests with `cargo nextest run -p runner-cli --stress-count 20 -E '<filter>'`.
- **Workspace validation:** `make guide-cli` clean diff, `make verify`, and `git diff --check`.
- **Live QA:** not required — pure CLI and documentation change with no `runner-app` UI surface or daemon/core wiring changes.
