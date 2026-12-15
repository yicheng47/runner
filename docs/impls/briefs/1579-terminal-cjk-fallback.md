# #1579 — Integrate the terminal fallback from #1685

Jason approved the **neon trio** (coder, reviewer, QA) to complete this change, commit, push our branch and open a replacement PR against `main`, including driving CI green. Leave #1685 and the contributor's fork untouched. Jason handles the merge. No further agents.

## Starting point

Use the existing branch `feat/1579-terminal-cjk-fallback` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1579-terminal-cjk-fallback`, based on `origin/main` at `98434cfe`. The first commit `174d6034` is already cherry-picked with the original author and the same patch ID as @feifeiadmim's `f85b0d25` from [#1685](https://github.com/yicheng47/runner/pull/1685). Do not cherry-pick it again. Preserve the contributor's author and provenance. Keep our guide, validation, spec, brief and integration fixes in a focused follow-up commit. Credit @feifeiadmim and link the original PR and commit in the replacement description.

## Deliverable

Follow [the spec](../../features/1579-terminal-cjk-fallback.md) for [#1579](https://github.com/yicheng47/runner/issues/1579). The two Pencil frames document the first commit's existing row. Keep that scope, with no interface font customization, GPUI fork, unrelated font changes or new design work. Read the full diff from `origin/main`, including the imported code. Check `app_settings.rs`, `app_store.rs`, Settings → Terminal and `terminal/element.rs` in runner-app. Verify the integration on current main, fix issues, fill test gaps and update `docs/guide/guides/appearance.md`.

## Checks and handoff

- Coder runs the relevant tests, runner-app suite, workspace Clippy and formatting per AGENTS.md. Cover the new settings, live invalidation and routing before handing off. Use the repo's stress rule where applicable. No app launches by coder or reviewer.
- Reviewer checks the entire replacement diff, including fallback precedence, missing fonts, Windows icon routing, kana and emoji, grid stability and multi-window behavior. Handoff to QA follows clean review.
- QA runs the spec's selected live checks on the reviewed candidate under the development-app lock. Use the available native development environments, record evidence and exact gaps by platform in `docs/tests/runs/1579-terminal-cjk-fallback-<platform>.md`, and restore settings. Report blockers promptly. Do not substitute CI or old #1685 results for live evidence. Keep `needs-live-test` while any required check is outstanding.
- Open the terminal-only PR with `Fixes #1579`, the link to #1685, attribution, check results, screenshots and outstanding validation. Verify macOS, Windows and Linux CI on our PR. Report the URL, reviewed head, results and remaining gaps through Runner.
