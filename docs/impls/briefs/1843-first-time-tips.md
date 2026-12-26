# #1843 — Implement the one-time Split → Files tip

Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1843-first-time-tips` on `feat/1843-first-time-tips`, with its own target. The starting parent is `dbf2d02c` from [#1831](https://github.com/yicheng47/runner/pull/1831). The local handoff commit contains the [approved spec](../../features/1843-first-time-tips.md) and this brief. Read the full spec and AGENTS.md. Fold the brief into the implementation history before first push.

## Outcome

Implement approved A for [#1843](https://github.com/yicheng47/runner/issues/1843) including the final zh-Hans copy 在右侧打开文件窗格. Match `runner/desktop/specs/1843-first-time-tips.pen` at `5e80286` in YeelinksCo/yeelinks_design. Local exports are /tmp/runner-1843-pe23Jq/NHKYP.png, /tmp/runner-1843-pe23Jq/tSHKt.png and /tmp/runner-1843-pe23Jq/YCevj.png. Keep the one-time state local and shared across windows. Avoid adding other onboarding features or changing the behavior of Split or Files.

## Handoff

- Coder implements, tests and updates bilingual guide, regression coverage and locales. Run relevant runner-app tests, workspace Clippy, fmt and guide checks. Stress real-background tests per AGENTS.md. Coordinate heavy checks with other active worktrees. Hand the unpushed candidate to reviewer.
- Reviewer independently check the delta against the dependency, especially presentation versus scheduling, prior opening, window ownership, input pass-through, hover timing and teardown. Name the targeted live checks for QA.
- QA runs the spec's targeted macOS checks on the reviewed candidate under the shared lock, using isolated development state. Append results and screenshots to the issue run record. Return failures for fixes, review and affected retests. Keep any blocked checks explicit.

## Authorization and base

Jason approved this Neon trio to commit, push its own branch and open a separate ready PR with `Fixes #1843`, after clean review and QA. Depend on #1831. Use `git push -u origin HEAD` from this branch. Never write to the parent branch or modify or merge #1831. While #1831 remains open, target `feat/1817-peer-files-pane` and identify the dependency in the PR. If #1831 has already merged and its reviewed base is in main, target main. Check the diff contains only #1843. Stop and report if the parent is rewritten or closes unmerged.

Refresh labels and independent review for the published head. CI in this repo is filtered to PRs targeting main. Run all available gates. If a stacked base prevents CI, explicitly report pending main-target CI and the need to verify retargeting after the parent merges. Do not wait on a human merge. Stop before merging.
