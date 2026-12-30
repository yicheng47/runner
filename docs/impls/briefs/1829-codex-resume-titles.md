# #1829 — Preserve manual Codex names across resume

Work on `fix/1829-codex-resume-titles` at `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1829-codex-resume-titles` on Mac Studio. Base is `origin/main` at `dfe18c86d1c0d7fd78fb9bac671a44eec4f0464c`. Read `AGENTS.md`, [#1829](https://github.com/yicheng47/runner/issues/1829) and the [approved scope and checks](../../features/1829-codex-resume-titles.md) before editing.

## Deliverables

The coder changes the Codex title setting to `tui.terminal_title=["activity","thread-title"]` while keeping TRAE's existing setting. Handle the first resume of older chats whose stored topic still has the project suffix. The temporary project name and the removal of that suffix must never erase a manual name on unchanged topic replay. Keep latest-name-wins for genuine changes, including `/rename` immediately after resume. Avoid timers, guessing intent from typed input or ignoring the first title. Keep the fix scoped to Codex and update the two guide pages named in the spec.

Start with `crates/runner-daemon/src/runtimes/{codex,trae}/mod.rs`, the launch and resume expectations, `crates/runner-core/src/protocol/session_title.rs`, `crates/runner-terminal/src/terminal/model.rs` and the daemon's `session/manager/terminal.rs` and `repo/session.rs`. Normal resume leaves the manual field intact. A changed topic accepted by `set_live_title` clears it. The issue's SQL-only example skips the existing filter for `Starting`. Use the nested and long project cases in the spec.

## Verification and handoff

- Coder covers the parser, persistence on repeated resume and legacy replay, real changes, Codex activity fallback and launch arguments including TRAE. Run the relevant crate tests and update affected goldens. Apply the repo's stress rule for tests involving real background work.
- Reviewer checks the candidate for accidental loss of older names, swallowed real renames, overbroad suffix matching, stale generation writes and cross-runtime regressions. Pass the clean candidate SHA and selected checks to QA.
- QA uses the development app on Mac Studio under the QA lock. Run the spec's live checks for two same-topic chats, automatic naming, stop/resume, an immediate native rename and persistence. Compare labels with stored names and thread keys. Record the candidate, results and screenshot evidence in `docs/tests/runs/1829-codex-resume-titles-mac.md` and report the verdict to the coder.

## Authorization

Jason approved the neon trio (coder, reviewer and QA) for #1829 on Mac Studio, including committing on this branch, pushing and opening a non-draft PR against `main` with `Fixes #1829` after clean review and passing QA.
