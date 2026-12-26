# #795 · Phase 6 — Terminal shell launch and restore

Astra trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-795-shell-lifecycle` on `refactor/795-shell-lifecycle` from `origin/main` at `c0cbce92`. Implement [#795](https://github.com/yicheng47/runner/issues/795) using phase 6 and the verification table of [the approved architecture spec](../../features/1850-architecture-consolidation.md). The issue uses old crate names. Inspect today's runner-daemon paths, existing session state and #791 history. This phase stands on its own.

## Outcome

Plain terminal panes and drawer shells should start and restore without being turned into synthetic agent roles. Preserve observable behavior. Keep a single session manager, process runtime and PTY path.

- Characterize login shell, environment, command and working directory, existing saved rows, resume claims, shell integration and unknown key behavior first. Trace ops/session.rs, session/manager/direct_spawn.rs, resume.rs, shell.rs and runtimes/mod.rs. Share process inputs and lifecycle where appropriate. Give terminal shells explicit preparation that skips agent prompt, permission, trust, model, adapter and conversation preparation. Bound state cleanup to the dependencies and no-ops this removes.
- Preserve the distinction between direct terminal rows and role-backed shell chats or mission slots, including the direct and crew test fixtures. Preserve terminal-only OSC 7 integration. An unknown runtime retains existing fallback behavior and must never identify a terminal. Retain existing SQLite fields and launch_definition compatibility. No schema or protocol migration.
- Preserve worktree gating, ResumeClaim, LaunchResumePermit, deferred hidden drawer restoration, the visible missing-cwd notice, foreground process handling, ordered input, resize, generation checks, exit and cleanup. Keep actual agent launch, hook authority, status, resume and completion semantics intact. No unrelated app or runtime redesign.

## Validation

- Build on shell_runtime_spawns_and_resumes_as_plain_login_shell and only_terminal_shells_get_the_osc7_integration. Demonstrate that terminal start and restore skip conversation and prompt policy. Test role-backed and unknown cases, current and saved sessions, login arguments, failed or racing resume, missing cwd, exit, and affected agent and mission flows. Run relevant daemon tests and other affected crate tests, lint and formatting. Preserve existing assertions. Reviewer checks process and launch boundaries, old rows, worktree gates, hook isolation, test reliability and exact live scope.
- QA uses isolated development state with only owned sessions. Run affected WS-SHELL-01/02/04/05 on macOS and bounded agent chat and mission launch and resume. Include a terminal beside a working agent, normal and nonzero exits, planned Stop and relaunch with agent resume disabled and a hidden drawer, and fallback from an owned empty scratch directory. Avoid interrupting existing sessions. Use the prescribed two-host fixture for affected remote checks. Report concrete coverage gaps and any extra platform-specific risks. Follow the repository's test runtime rules.

## Delivery

Jason authorized astra-trio to implement, commit, push this branch and open a ready PR against `main`. Include `Fixes #795` and `Refs #1850`. Fold the local handoff into implementation history before pushing. Follow AGENTS.md, including the separate worktree target, test selection, 20-run nextest rule for tests with real background work and flaky fixes, and risk, review and live-test labels.

Coder owns the change, automated checks, PR and CI. Reviewer independently reviews the full candidate, names affected live checks, and verifies and signs off the published head. QA alone runs the development app under `script/qa-lock` on the reviewed candidate. Record selected results and evidence in `docs/tests/runs/795-shell-lifecycle-mac.md`. Resolve failures through correction, review and retest. Explicitly identify any blocked coverage.

Drive CI green on both required platforms. Report the PR URL, reviewed commit, regression evidence, actual QA and CI results and any gaps to the linked chat through Runner. Leave the merge to the operator. Stay on this phase and do not launch additional missions.
