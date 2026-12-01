# #1404 — Fix wrapped pasted prompt draft hold in Claude Code

## Starting point

- **Issue:** [#1404](https://github.com/yicheng47/runner/issues/1404) (`bug: wrapped pasted prompt leaves Claude Code's empty composer read as a draft, holding crew delivery`)
- **Branch:** `fix/1404-wrapped-paste-draft-hold`
- **Worktree:** `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1404-wrapped-paste-draft-hold`
- **Base revision:** `origin/main` at `8d101a15`
- **Isolation:** keep root checkout on `main`; use this worktree's own `target/` (no shared `CARGO_TARGET_DIR`). Sibling worktrees `.worktrees/fix-1365-windows-npm-shim-unwrap`, `.worktrees/fix-818-terminal-round-trips`, and `.worktrees/preview` exist on disk; do not touch them or assume unmerged changes landed.

## Problem and outcome

After a wrapped prompt is pasted and submitted in a Claude Code mission member, `InputTracker` keeps reading Claude's empty composer as `Drafting`. Crew delivery stays held under `"Inbox waiting — a draft in the composer is holding delivery"` for up to the 10-minute `OBSERVED_DRAFT_HOLD_CAP`, through the active turn and past completion. Typed prompts work, and `pi` is unaffected.

Root cause on `origin/main`:

1. `ScreenView::row_to_string` (`crates/runner-terminal/src/screen.rs`, wrapped by `replay.rs`) trims trailing whitespace (`trim_end()`), stripping `\u{a0}` from Claude's empty composer row (`"❯\u{a0}"` -> `"❯"`).
2. When pasted text wraps across multiple visual rows (e.g. a 207-char single-line prompt wrapping across 3 rows at 78 cols), the first visual row is shorter than `typed`, so `after.match_indices(typed)` in `match_prompt_prefix` (`crates/runner-terminal/src/input_state.rs`) misses and falls into the `Weak` (`common_prefix`) branch. Unlike `row_matches_prefix`, `common_prefix("❯", "❯\u{a0}Run...")` yields `"❯"`, which lacks trailing whitespace and fails `looks_like_prompt_prefix`, leaving the real composer unmatched.
3. Expanding the multi-row composer scrolls transcript rows up, so `locate_echo_with_cursors` latches onto a shifted transcript pair sharing a non-alphanumeric prefix (`"- "` or `"✻ "` from `"✻ Churned..."`). Pressing Return keeps `current == submitted_form` (`Drafting`), and `recheck_delivery` cannot clear it because `cursor_at_empty_composer` compares `"❯"` against that wrong prefix.

Intended outcome:

- `InputTracker` recognizes trimmed empty prompts (Claude `"❯"` -> `"❯\u{a0}..."` and ASCII-space prompts `">"` / `"›"` / `"$"`) on wrapped or collapsed pastes, and prevents shifted transcript rows (`"- "`, `"✻ "`, etc.) from hijacking the echo match.
- Once a wrapped pasted prompt is submitted and Claude's composer returns to empty (blank `"❯\u{a0}"` or dim placeholder), `InputTracker` returns to `Idle`/`Submitted` so mid-turn crew notices deliver during the active turn.
- Genuine drafts (typed, wrapped pasted, or collapsed multiline pastes) still hold delivery until cleared or submitted, and existing Claude/Codex/pi/zsh input-state tests and replay goldens stay green.

## Read first

- `crates/runner-terminal/src/input_state.rs` (`match_prompt_prefix`, `locate_echo_with_cursors`, `row_matches_prefix`, `looks_like_prompt_prefix`, `cursor_at_empty_composer`, `recheck_delivery`, `observe_composer`, `submitted_transcript_matches`)
- `crates/runner-terminal/src/input_state/tests.rs`
- `crates/runner-terminal/src/screen.rs` (`row_to_string`, `visible_lines`) and `crates/runner-terminal/src/replay.rs`
- `crates/runner-terminal/tests/input_state_replay.rs` and `crates/runner-terminal/tests/delivery_probe_replay.rs`
- `crates/runner-daemon/src/session/state/mod.rs` (`draft_hold`, `report_draft_hold`)
- `docs/tests/runs/1051-claude-pi-osc7501-mac.md` (2026-11-20 retry) and `docs/tests/runs/1409-claude-drafting-hold-mac.md`

## Deliverables and boundaries

1. Fix prompt/echo matching in `crates/runner-terminal/src/input_state.rs` so wrapped pastes into trimmed empty prompts match the live composer prefix (NBSP and ASCII space) and scrolled transcript rows with non-alphanumeric prefixes cannot steal the match. Audit related paths (Enter before/after echo, collapsed `[Pasted text ...]` echoes, cursor anchoring, `submitted_transcript_matches`) while keeping `row_to_string` fixture snapshot compatibility.
2. Add unit tests in `crates/runner-terminal/src/input_state/tests.rs` and replay coverage in `crates/runner-terminal/tests/input_state_replay.rs` (plus a replay fixture matching existing `input-*.ndjson` conventions if helpful) covering the #1404 Claude turn: empty `"❯\u{a0}"` composer with `"- "` / `"✻ Churned..."` transcript rows, a ~207-char single-line paste wrapping across 3 rows at 78 cols, Return submission, empty-composer recovery, and `recheck_delivery` clearance, plus an assertion that an unsubmitted wrapped paste still holds as `Drafting` until cleared.
3. Non-goals: do not relax `OBSERVED_DRAFT_HOLD_CAP`, weaken real draft protection, change UI banner copy or `docs/guide/`, or edit `crates/runner-daemon/src/session/state/*` or `router/*` unless strictly required (touching those adds `core-review`).

## Validation and handoffs

- **`@coder`:** run `cargo test -p runner-terminal`, `cargo test -p runner-daemon session::state`, `cargo test -p runner-app --lib terminal`, `make clippy`, `cargo fmt --all -- --check`, and `git diff --check`. Do not launch the dev app. Hand off the candidate commit SHA to `@reviewer`.
- **`@reviewer`:** review trimmed-empty-prompt matching (NBSP and ASCII space), weak-match/wrapped-paste validation, transcript-shift hijack resistance (`"- "` / `"✻ "`), genuine draft retention, replay coverage, and Claude/Codex/pi/zsh regressions. Name the candidate SHA and live checks in the clean review; after PR creation, add `reviewed` and post the reviewed SHA on the PR.
- **`@qa`:** after clean review, acquire `script/qa-lock` (`script/qa-lock acquire --timeout 540`) and run targeted macOS live checks in the dev app built from this worktree (`make run`, worktree-local `target/`). Check `runner-dev session list --json` first and preserve pre-existing user dev sessions untouched (if unrelated user sessions stay running after QA archives its own sessions and closes its QA window, release `script/qa-lock` without stopping the user's daemon):
  1. **#1404 wrapped-paste mid-turn delivery:** in a scratch mission under `/tmp` with a Claude Code member (inexpensive model such as Haiku, low effort, ~78-col pane, after a tiny seed turn so `"✻ ..."` / `"- ..."` lines sit above an empty `"❯"` composer), paste a ~207-char single-line prompt (no newline, wrapping across 3 rows) asking Claude to run `/bin/sleep 25` and acknowledge any inbox notice, then press Return. While `/bin/sleep 25` runs with `Working`, empty composer, and zero interactions, post one addressed notice. Verify no draft-hold banner appears and the notice delivers once mid-turn.
  2. **Genuine wrapped-paste draft still holds:** paste a wrapped (>1 row) prompt without pressing Return, post an addressed notice, verify the draft banner holds delivery without clobbering the draft, then clear the composer and verify delivery succeeds.
  3. Record results, `runnerd.log` excerpts, and screenshots in `docs/tests/runs/1404-wrapped-paste-draft-hold-mac.md`, disclosing macOS-only live scope. Clean up only QA-created sessions, missions, trust entries, and `/tmp` fixtures, and release `script/qa-lock`.

## Authorization

Approved crew: **neon trio** (3 agents: Antigravity coder, Codex reviewer, Codex qa). After clean review and clean macOS live QA, the crew may commit and push `fix/1404-wrapped-paste-draft-hold` (folding this brief into the implementation commit), open a PR against `main` (`Fixes #1404`, labels `risk-medium` and `reviewed`; omit `frontend-only` since `InputTracker` drives `runnerd` delivery; keep `core-review` if GitHub adds it; keep `needs-live-test` only if a selected macOS check fails or is blocked, otherwise omit it and disclose macOS-only live QA and Windows/Linux CI coverage in the PR body), and drive CI green across all required targets. Do not merge.
