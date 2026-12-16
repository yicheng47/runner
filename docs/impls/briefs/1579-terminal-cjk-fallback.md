# #1579 — Ordered terminal fallback fonts

Continue the existing **neon trio** on [#1730](https://github.com/yicheng47/runner/pull/1730) in `.worktrees/feat-1579-terminal-cjk-fallback`, branch `feat/1579-terminal-cjk-fallback`. Jason approved implementation, independent review, live QA, commits, pushes to our PR and CI. Jason handles the merge. No new agents.

## Starting point

Start from `b1503ea0`. The first commit `f6087696` preserves @feifeiadmim's original patch from [#1685](https://github.com/yicheng47/runner/pull/1685/commits/f85b0d251432a12bec317e612492e7a725dc5b8e) with the author's GitHub noreply address. Keep that commit, the existing history and the contributor credit. Use an ordinary push to our branch. Leave #1685 and the fork untouched.

## Deliverable

Follow the revised [spec](../../features/1579-terminal-cjk-fallback.md) and the approved A + A2 frames in `runner/desktop/specs/1579-terminal-cjk-fallback.pen` at design revision `b110802`. Frame `XXsG3` defines the behavior and bilingual copy. Replace the single fallback with numbered draggable chips and a searchable **Add font** action. Show six by default, support expansion and allow eight. Preserve primary priority, platform defaults, icon and emoji handling. Verify actual glyph selection and repaint after a reorder. Keep the work terminal-only. Update both Appearance guides, the PR title, description and evidence.

## Checks and handoff

- Coder runs focused tests, the runner-app suite, workspace Clippy and formatting per AGENTS.md. Follow the stress rule for tests involving real background work. No app launches by coder or reviewer.
- Reviewer checks the full PR diff including list handling, platform-specific fallback, style invalidation and multi-window interactions. Pass a reviewed candidate to QA. Re-review the final pushed head.
- QA runs the selected checks in the spec under the development-app lock. Append fresh evidence to `docs/tests/runs/1579-terminal-cjk-fallback-<platform>.md`. Earlier runs cover the Chinese-only or single-font implementation. Preserve those as history. Restore settings, record blockers by platform and keep `needs-live-test` until all required checks pass.
- Keep `Fixes #1579` and contributor attribution on the existing PR. Report the reviewed commit, current macOS, Windows and Linux CI, live test results and precise gaps through Runner.
