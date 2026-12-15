# #1579 — Integrate the terminal fallback from #1685

Jason approved the **neon trio** (coder, reviewer, QA) to complete this change, commit, push our branch and open a replacement PR against `main`, including driving CI green. Leave #1685 and the contributor's fork untouched. Jason handles the merge. No further agents.

## Starting point

Use the existing branch `feat/1579-terminal-cjk-fallback` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1579-terminal-cjk-fallback`, based on `origin/main` at `98434cfe`. The first commit `174d6034` is already cherry-picked with the original author and the same patch ID as @feifeiadmim's `f85b0d25` from [#1685](https://github.com/yicheng47/runner/pull/1685). Do not cherry-pick it again. Preserve the contributor's author and provenance. Keep our guide, validation, spec, brief and integration fixes in a focused follow-up commit. Credit @feifeiadmim and link the original PR and commit in the replacement description.

## Deliverable

Continue [#1730](https://github.com/yicheng47/runner/pull/1730) in this worktree. The revised [spec](../../features/1579-terminal-cjk-fallback.md) supersedes the Chinese-only behavior in the imported commit. Keep one optional, searchable **Fallback font** with **System default**. Apply it to missing text across scripts. Keep JetBrains Mono as the default primary and reserve its automatic fallback role for missing terminal icons. Check the Windows workaround, the symbol path and the focused cursor as well as the normal text path.

Keep the setting terminal-only. Preserve existing platform lists, emoji handling and grid sizing. Update both Appearance guides and the PR title and description. The Pencil frames in the spec show the revised row. Keep the original contribution and its credit, and leave the interface fonts, Files viewer and GPUI alone.

## Checks and handoff

- Coder runs focused tests, the runner-app suite, workspace Clippy and formatting per AGENTS.md. Follow the stress rule for tests involving real background work. No app launches by coder or reviewer.
- Reviewer checks the whole revised diff from the base of the PR, including fallback order with an installed primary, missing fonts, Windows icon handling, kana and emoji, grid stability and multi-window behavior. Review the revised head before handing it to QA.
- QA runs the spec's selected live checks on the reviewed candidate under the development-app lock. Append evidence and exact gaps by platform in `docs/tests/runs/1579-terminal-cjk-fallback-<platform>.md`. Preserve the first run as history. It covered the earlier Chinese-only implementation. Restore settings and report blockers. Keep `needs-live-test` while any required check is outstanding.
- Update the existing PR with `Fixes #1579`, attribution, screenshots and validation for the revised candidate. Verify macOS, Windows and Linux CI. Report the URL, reviewed head, results and remaining gaps through Runner.
