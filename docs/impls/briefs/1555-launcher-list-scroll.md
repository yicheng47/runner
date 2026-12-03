# 1555 — Launcher lists past four rows

Fix [#1555](https://github.com/yicheng47/runner/issues/1555): the launcher's agent, role and crew lists stop at four rows. Jason signed off the design (Option A, Scroll in place) and approved the neon trio on 2026-12-03.

Work only in this branch's worktree, `.worktrees/fix-1555-launcher-list-scroll` in the mission host's runner checkout, on branch `fix/1555-launcher-list-scroll`, based on `main` at `fe4b0104`; the spec and this brief are its first commit. Use this worktree's own `target/`. Scratch files and test folders go under the system temp directory with a `1555-` prefix.

## Read first

- **`docs/features/1555-launcher-list-scroll.md`**: it wins over this brief on any detail. Its Decisions are signed off; raise a conflict with Jason through Runner instead of working around it.
- **The design**, exported to this worktree's ignored `target/design-ref/1555/`: `board-options.png` (today and options A–C; only A applies), `option-a-crews.png` (the Crews step) and `option-a-states.png` (scrolled to the end, and the Start step drawn on #1492's future card, whose action row stands in for today's pinned Terminal and Mission rows). Match layout and spacing with existing theme tokens; the sample data is illustrative. Do not open or edit `.pen` files.
- Paths below are under `crates/runner-app/src/surfaces/start_chat/`: `launcher_model.rs` (`ranked`, `ranked_crews`, `fit_rows`, `key_result`), `launcher.rs` (`ChatLauncher::rows`, `render`, `on_key`, `Choice::pinned`), `launcher/mission.rs` (`crew_rows`, `typed_crew_rows`), and the tests in `launcher/tests.rs` and `launcher/mission/tests.rs`. The scrollbar is `crates/runner-app/src/ui/scrollbar.rs` (`ScrollbarKind::App`); `ui/list.rs` and `ui/select.rs` show how existing lists attach it.

## Deliverables

1. The spec's decisions 1–8: no cap, a six-row scroll area for ranked rows, pinned rows outside it, edge fades that never take input, the app scrollbar, selection kept in view, `1`–`9` badges and keys, and split panes that scroll instead of dropping rows.
2. Tests as the spec's Scope lists, updating assertions the change invalidates (the `fit_rows` and four-row expectations).
3. Guide pages the spec names, English and `zh-CN`.

Out of scope: the spec's Non-goals, in particular #1492's card polish and anything outside `runner-app`. Keep the diff focused; one commit is expected.

## Validation and handoffs

The coder lists the changed behaviors and the checks that cover them, then runs `cargo test -p runner-app` for the launcher tests, workspace Clippy with warnings denied, `cargo fmt --all --check` and `git diff --check`. If a new test waits on background work, follow the repo's race-free test rule and its 20-run stress loop.

The coder hands the reviewer the commit through Runner. The reviewer reviews the whole diff against the spec, the PNGs and this brief, must-fix findings first with file:line pointers, and checks in particular: no row is unreachable by keyboard or wheel; pinned rows never scroll; the selection stays fully visible after ↑/↓, including wrap; badges and digit keys agree on which rows they start; fades are paint-only; six or fewer rows render exactly as before; split-pane height math (`fit_rows`) still leaves the search field alone. Iterate until `NO REMAINING MUST-FIX ISSUES`.

After the clean review, the coder pushes, opens the PR against `main` with `Fixes #1555` and the labels `frontend-only`, `risk-medium` and `needs-live-test`, and hands qa the reviewed commit. qa runs the spec's live checks L1–L7 on macOS in the development app under the repo's qa lock, records the run in `docs/tests/runs/1555-launcher-list-scroll-mac.md` with screenshot evidence, and reports pass or fail per check. A failure goes back to the coder; the fixed commit is reviewed again before qa reruns the affected checks. When every check passes, qa removes `needs-live-test` and records the checks in the PR description.

## Authorization

Jason approved the neon trio for this mission. The crew may commit, push this branch and open one pull request against `main`; it stops at that open PR with CI green on both platforms.
