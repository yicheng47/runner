# Brief: #1273 — Dismiss, withdraw and replace mission questions

## Starting point

- **Issue / PR:** [#1273](https://github.com/yicheng47/runner/issues/1273), existing draft PR [#1790](https://github.com/yicheng47/runner/pull/1790) (`fix/1273-mission-questions`). Update PR #1790 instead of opening a duplicate PR.
- **Branch & worktree:** `fix/1273-mission-questions` at `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1273-mission-questions` (root checkout stays on `main`).
- **Base revision:** `origin/main` @ `c8f83a63` (post-#1789 `SignalKind::Ask`/`Respond`).
- **Parallel isolation:** Sibling worktrees exist under `.worktrees/` (`feat-1545-devin-cli-runtime`, `feat-1741-ci-time`, `feat-wsl`, `fix-1705-island-rim-density`, `fix-1736-workspace-scans`, `fix-818-non-blocking-terminal`, `preview`). Do not touch them or assume unmerged peer work landed. Use this worktree's own `target/`; never share `CARGO_TARGET_DIR`.

## Problem and outcome

A mission can stay stuck in **Needs you** when an earlier `runner ask` becomes obsolete, and answered cards still keep amber **Needs your input** chrome. Implement explicit person-owned **Dismiss** / **Reopen** and asker-owned **Withdraw** / **Replace** lifecycles so only an explicit answer conveys a decision, pending counts and linked reports stay accurate across restarts and remote views, and resolved questions collapse in place into compact history rows.

- **Authoritative spec:** `docs/features/1273-mission-questions.md` (wins on schema, state machine, serialization, CLI, Companion wire contract, and verification).
- **Approved design:** `runner/desktop/specs/1273-mission-questions.pen` @ `c80b936` in `~/repos/yeelinks/yeelinks_design`, board `Mission questions · #1273` (`wAGZA`), approved option **A · Header action** (`zERZF`), history examples `nGSON` and `q20CG` (wins on visual layout, hierarchy, and spacing).

## Read first

- `docs/features/1273-mission-questions.md`
- `crates/runner-core/src/model.rs` (`SignalKind`, `ActiveAskers`, `format_respond_text`)
- `crates/runner-daemon/src/ops/mission.rs`, `ops/mission/feed.rs`, `ops/mission/report.rs`, `router/mod.rs`, `lib.rs`
- `crates/runner-core/src/companion/{messages,actions}.rs`, `crates/runner-daemon/src/companion/{mod,feed}.rs`
- `crates/runner-app/src/surfaces/mission_workspace/{feed_model,feed,remote}.rs`, `app_store.rs`, `notifications.rs`
- `crates/runner-cli/src/command/{cli,ask,mission,feed}.rs`, `signal.rs`, `output.rs`, `crates/runner-daemon/src/router/prompt.rs`

## Deliverables and boundaries

1. **Core, daemon, CLI (Spec Phase 1):** Extend `SignalKind` to 15 variants (`DismissQuestion`/`dismiss_question`, `ReopenQuestion`/`reopen_question`, `WithdrawQuestion`/`withdraw_question`) plus optional `replaces`/`reason` on `Ask`. Share one chronological question-lifecycle state machine with `ActiveAskers` across core, router live/replay, mission ops/snapshots/reports, Companion, and local `feed_model.rs` (atomic rejection of invalid replacing `Ask`, person dismiss/reopen allowed after `role_removed`, crash-safe `delivery: "inbox"` recovery preserved). Guard read-validate-append with a per-mission question lock in `AppCore` across `mission_signal_impl` and Companion handlers. Add additive `dismissed_asks` to `MissionStatusSnapshot` and `DISMISSED QUESTIONS` to plain `runner mission show`. Add `runner mission dismiss-question`, `runner mission reopen-question`, `runner ask --withdraw <id> --reason <text>`, and `runner ask ... --replaces <id> --reason <text>` (routing `--withdraw`/`--replaces` through the daemon; in-mission uses `env.handle` and rejects `--as`/cross-mission with exit 2; plain in-mission `runner ask` prints `Posted question <id>` / `--json` / `-q` matching off-bus). Format lifecycle signals in plain `mission feed` / `--watch`; update `TEAM_COORDINATION_PREAMBLE`, help, and goldens.
2. **Desktop UI, notifications, Remote Companion (Spec Phase 2):** Implement header **Dismiss** (close icon + localized `Dismiss` label, tooltip, no confirmation dialog, narrow-width & keyboard accessible) and in-place compact history rows (`Answered` folding choice + note with no duplicate bubble, `Dismissed by you` + `Reopen`, `Withdrawn`, `Replaced` + `View new question`); disable actions in stopped/archived/secondary views and while submitting. Fold valid lifecycle signals in place; keep invalid/spoofed ones as generic `FeedBlock::Signal`. Update `StoreRefreshKind` and `NotificationController` (withdraw on dismiss/withdraw/replace, re-notify once on reopen when backgrounded). Add Companion `ActionRequest::DismissQuestion`/`ReopenQuestion`, `Welcome.features` (`"dismissQuestion"`, `"reopenQuestion"`), additive `FeedContent::Ask` (`replaces`, `reason`, `outcome`), and `FeedContent::QuestionUpdate` with full-log validation, paginated folding, `remote.generic_signals` isolation for all 5 question signals, and older-host `answer`-only fallback.
3. **Guides & reference (Spec Phase 3):** Update `docs/guide/concepts/missions.md`, `docs/guide/getting-started/first-mission.md`, `docs/guide/guides/drive-runner-from-agents.md`, and `docs/guide/guides/remote-access.md` in EN and `zh-CN`; regenerate both CLI references with `make guide-cli`.
4. **Non-goals:** No inferring dismissal/answers from chat text, progress, inactivity, or unrelated answers; no mobile UI changes; no legacy pre-#1789 signal aliases; no database migration.

## Validation and handoffs

- **Coder:** Run `make verify`, `python3 script/check-guide-translations.py`, and `cargo nextest run --stress-count 20` on any new/changed tests waiting on background daemon/watcher work (state filters and counts). Never launch the dev app. Hand frozen local commit SHAs to `reviewer`.
- **Reviewer:** Stay idle until `coder` requests review. Code review only; once clean, hand off to `coder`/`qa`, and after push apply `reviewed` with a PR comment naming the reviewed head commit.
- **QA:** Stay idle until a reviewed candidate arrives. Acquire `script/qa-lock acquire --timeout 540` before launching the dev app, preserve pre-existing dev sessions/missions, run all 4 focused live checks from `docs/features/1273-mission-questions.md` (`Dismiss and reopen`, `Withdraw and replace`, `Linked chat and restart`, `Remote desktop` on the same-Mac two-host fixture), record results and screenshots in `docs/tests/runs/1273-mission-questions-mac.md`, archive only QA-created objects, and release `script/qa-lock`. After push, record the macOS live QA summary in PR #1790's description and retain `needs-live-test` (native Windows live QA pending).

## Authorization

Approved crew: `astra-trio` (3 slots: `coder`, `reviewer`, `qa`). Once code review and macOS live QA are both clean, `coder` is authorized to fold this brief out of standalone history into clean commits, push `fix/1273-mission-questions` (updating existing draft PR #1790, using `--force-with-lease` if squashed/amended), mark PR #1790 ready for review, update the description to `Fixes #1273`, remove `no-behavior-change`, set `risk-high`, keep `core-review` intact, and drive CI green on both platforms. **Do not merge PR #1790.**
