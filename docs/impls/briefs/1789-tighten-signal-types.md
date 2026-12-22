# Tighten signal types, validation, and feed handling (#1789)

## Starting point

- **Issue / PR:** [#1789](https://github.com/yicheng47/runner/issues/1789), draft [PR #1791](https://github.com/yicheng47/runner/pull/1791) (`feat/1789-tighten-signal-types`)
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1789-tighten-signal-types` (keep root on `main`; use this worktree's own `target/`, never share `CARGO_TARGET_DIR`)
- **Base commit:** `4e856de0` (`docs(spec): tighten signal types, validation, and feed handling (#1789)` on `origin/main` `b84931f0`)
- **Sibling worktrees in flight:** `.worktrees/fix-1715-mission-settlement` (#1788), `.worktrees/feat-988-wsl` (#1774), `.worktrees/refactor-1773-app-store-updates` (#1792), `.worktrees/feat-1545-devin-cli-runtime` (#1783), and other peer worktrees. Never touch another worktree or assume unmerged peer work has landed.

## Problem and authoritative spec

Read [`docs/features/1789-tighten-signal-types.md`](../../features/1789-tighten-signal-types.md) (converged and spec-reviewed clean at `4e856de0`) and [`AGENTS.md`](../../../AGENTS.md) first. The spec is authoritative on every design detail, edge case, doc update, automated test assertion, and live QA check.

## Read first

- `crates/runner-core/src/model.rs`, `companion/messages.rs` (`SignalType`, `KnownSignalType`, `FeedContent::Answer`, `FeedPage`)
- `crates/runner-daemon/src/ops/mission.rs`, `ops/mission/feed.rs`, `ops/mission/roles.rs` (`register_mission_in_db`, `mission_signal_impl`, `resolve_pending_question`, `count_pending_asks_from_log`, `EventProjection`, `MissionLogCache`)
- `crates/runner-daemon/src/router/{mod,handlers,prompt}.rs` (`RouterState`, `pending_asks`, `reconstruct_from_log`, `append_human_question`, `latest_mission_goal_text`, `TEAM_COORDINATION_PREAMBLE`)
- `crates/runner-daemon/src/companion/feed.rs`, `session/manager/resume.rs` (`entry`, `updates`, `feed_page`, `select_page`, `answer_question`, `MissionCtx`)
- `crates/runner-cli/src/{command.rs,command/{cli,ask,mission,feed}.rs,signal.rs,output.rs,help.rs}`
- `crates/runner-app/src/surfaces/{mission_workspace/{feed_model,feed,state,remote,rail}.rs,remote_client/feed.rs,front_page/client.rs}`, `notifications.rs`

## Deliverables and boundaries

Execute all 4 phases in [`docs/features/1789-tighten-signal-types.md`](../../features/1789-tighten-signal-types.md):

1. **`runner-core`:** Replace `KnownSignalType` with the 12-variant `SignalKind` enum (no `MissionGoal`), keep `SignalType(pub String)` open on the wire, remove `LEGACY_SESSION_STATUS` and `ASK_LEAD_REMOVED_HINT`, add `is_reserved_signal_sender`, `format_respond_text`, shared chronological membership helper, additive optional `FeedContent::Answer.note`, and additive optional `FeedPage.goal`; refresh `protocol/mission.rs` comments.
2. **`runner-daemon`:** Stop appending `mission_goal` (`mission_start` is the sole opening event); read SQLite `missions.goal_override` at launch, `add_role`, and `resume`/`restart` (`MissionCtx.mission_goal`, preserving genuine-resume Turn-1 skipping); emit `FeedPage.goal` on initial pages reserving its JSON-encoded byte cost in the 64 KiB budget; tighten `mission_signal_impl` to `Ask` (`from: Some`) and `Respond` (`from: None`) rejecting reserved names even if rostered; hard-cut `ask_human`/`human_question`/`human_response` to `ask`/`respond`; delete legacy signal branches and two-hop maps; share chronological membership across cursor-aligned `RouterState.active_askers`, single-pass `reconstruct_from_log`, `resolve_pending_question`, `count_pending_asks_from_log`, `ops::mission::feed` (preserving `roster::load` recovery + `roster.json` cache key), and `companion/feed.rs` (`feed_page` + full-log `updates` on ask batches); require `from == "human"` on `respond`; sweep `event_bus/mod.rs` and `resume.rs` to `SignalKind`; update `TEAM_COORDINATION_PREAMBLE` to `runner ask` and `runner mission show`; refresh `spawns.json` and tests.
3. **`runner-cli`:** Remove `Command::Signal`; validate `env.handle` against reserved names and `roster.json` pre-append in local `runner ask`; emit `ask`/`respond`; block in-mission `runner mission answer` (exit 2); sweep `msg.rs` to `SignalKind`; add `GOAL` to plain `render_mission_show` (shared with `mission wait`); align `FeedFilter` default hiding and plain note rendering while keeping `--watch --json` structured; refresh `goldens/cli.txt` and run `make guide-cli`.
4. **`runner-app` and docs:** Adopt `SignalKind`; emit `Respond` from `front_page/client.rs`; wire `MissionFeed.goal` / `MissionWorkspace::goal()` (normalizing local whitespace-only `goal_override` to `""`); render non-blank goals via `FeedBlock::Goal` below `mission_start` (with synthetic markdown key eviction/retention); validate local `Ask` chronologically against `self.roster` (strict `event.id`, never `payload.question_id`); verify `NotificationController` asks off-thread via `mission_status.pending_asks`; preserve host `FeedContent` classification in `remote.rs` (keeping rejected `ask`/`respond` generic, dividers intact, typed `Ask` honoring wire `question`, typed `Answer` requiring `from == "human"`); keep bounded one-hop `askers_by_question` (+ `mission.asks` fallback over older-host `"router"` and neutral fallback) and first-wins `resolved_asks`; guard `respond` on `from == "human"`; render `respond.payload.note`; update every doc/guide/regression row in spec §6.

**Non-goals:** No DB migration, legacy read/hide aliases, global role-handle migration, OS-level `events.ndjson` sandboxing, `runner call` restriction, or full concurrent-answer action serialization. Leave `0001_init.sql`, `0002_persona_only_seeds.sql`, `result_feed.json`, and `feed_appended.json` untouched.

## Validation and role boundaries

- **`coder`:** Clean, buildable commits on `feat/1789-tighten-signal-types` (fold this brief out of standalone history before final push). Run `make verify`, `python3 script/check-guide-translations.py`, and `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on all new/changed async/background tests, reporting filter + count in handoff. Never launch the app.
- **`reviewer`:** Review frozen local SHAs before QA and before push against every spec Verification assertion. Never launch the app. After clean code review, QA, and push to PR #1791, add the `reviewed` label and a PR comment naming that exact head SHA.
- **`qa`:** Only `qa` launches the dev app. Acquire `script/qa-lock acquire --timeout 540` first and release after cleanup; preserve pre-existing dev sessions/chats (never wipe dev state or issue blanket `daemon stop` while unrelated user sessions exist; archive only QA-created sessions/missions and `/tmp` folders). Run all 5 live checks in the spec (`MIS-ASK-01` with `--note` + goal display/delivery on launch, `add-role`, and one `Restart`; two-ask `SET-NOTIF-07` with backed-up/restored settings; `CLI-IDENT-01`/`02`; `CLI-FEED-02`; `REMOTE-MIS-02` subset on the same-Mac two-host fixture). Record results and screenshots in `docs/tests/runs/1789-tighten-signal-types-mac.md` and update PR #1791's description, keeping `needs-live-test` on until Windows passes.

## Authorization

Jason approved **`astra-trio`** (`coder`, `reviewer`, `qa`) for #1789 / PR #1791. After clean review and live QA, the crew may fold this brief into implementation commits, force-push `feat/1789-tighten-signal-types` (`--force-with-lease`), mark PR #1791 ready, keep labels accurate (`risk-high`, `needs-live-test`, system `core-review`, plus `reviewed` from `reviewer` on the pushed head), and drive macOS/Windows CI green. **Do NOT merge PR #1791** — stop once CI is green and report final handoff through Runner.
