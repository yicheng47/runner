# #1436 — Filter models and show runtime logos

Jason approved Neon Trio on Mac Studio for [#1436](https://github.com/yicheng47/runner/issues/1436). All slots work in `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1436-model-suggestions` on `feat/1436-model-suggestions`. Start with AGENTS.md and [the approved spec](../../features/1436-model-suggestions.md). This crew may commit, push, open a non-draft PR against main after clean review and QA, and drive CI green. Stop for Jason before merge.

## Deliverables

Implement live filtering by model value or label across shared ModelField users. Keep free-form IDs, defaults, inheritance, effort updates and keyboard/mouse selection working. Render real descriptions only when supplied and compact single-line rows otherwise. Show the existing harness mark once in runtime triggers and menu rows, with the separate selection check. Keep model rows text-only. Update relevant English and Chinese guide pages. Exclude #1931 and unrelated work.

Use `runner/desktop/specs/1436-model-suggestions.pen` in YeelinksCo/yeelinks_design at `89fc7b2`. The right columns of `sH2xf` and `OU6RP` show filtering and runtime logos. `W1PxD8` and `StQD9` show pi without subtitles. Preserve existing user changes in the design checkout. The spec records the decisions, including why the sample model copy must not be hardcoded.

## Validation and handoff

Before testing, list the changed behaviors and corresponding checks. Coder covers the shared field and runtime options with regression tests and runner-app tests, workspace Clippy, formatting and guide checks. Coordinate heavy runs with other active work, including #1931. Reviewer independently checks the candidate, especially filtered indices, selection after refresh, draft preservation and optional descriptions. QA alone takes the QA lock and exercises the reviewed build through computer use. Follow the spec's scoped macOS checks, including both themes and the relevant parts of WS-CREATE-02 and SET-AGENT-05. Record screenshots, results and retries in `docs/tests/runs/1436-model-suggestions-mac.md`. Use disposable data and obey AGENTS.md runtime restrictions. Any pi or other third-party multi-provider turn must use verified DeepSeek only.

Fold the spec and brief into the implementation history. The PR should say `Fixes #1436`, include review and QA evidence, and follow the repository's labeling rules. Report the PR URL, head, CI and remaining gaps to the linked operator. No merge or release.
