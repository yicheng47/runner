# #1955 — Share successful PTY publication

Use the prepared branch `refactor/1955-pty-publication` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1955-pty-publication` from `origin/main` commit `b23e947f246f6b9a116b266154c04ce3be765478`. Read [#1955](https://github.com/yicheng47/runner/issues/1955), section 6 and the verification table of the [approved #1949 spec](../../features/1949-architecture-boundaries.md). Limit changes to this child issue. The operator coordinates the other four crews.

## Outcome

In `crates/runner-daemon/src/session/manager`, characterize direct, resume, mission, fork and shell publication first. Reuse the successful process publication steps after existing launch gates without merging failure handling. Preserve optional geometry, stop and timestamp ownership, prompt-file lifetime, first-turn delivery, arm completion, role activity, forwarder lifecycle, runtime-specific materialization, rollout capture and WSL deadlines. Leave unlisted PTYs alone.

Pass initial activity explicitly. Fresh mission launch publishes mission busy with Spawn after handle installation and any required completion arming. Mission slot resume emits no initial mission activity. Direct launch, shell, direct resume and direct fork retain their existing direct sources. Materialized forks still go through resume. Keep runtime capture and shutdown guards and lock release in their callers. Fresh mission and direct capture can start before publication. Resume releases `ResumePublication` before capture. Never add a runtime capture start to a direct fork.

## Checks

Assert one handle and forwarder on success and none live on failure. Exercise early cancellation, late stop failure retained privately for retry, immediate exit, stop during startup and deadline expiry. Preserve retained asynchronous mission rows for crash handling, synchronous wrapper deletion and direct/fork rollback. Assert no new slot-resume session status is published by the helper. Run session lifecycle tests, relevant daemon suite, Clippy and formatting. QA covers owned direct launch, MIS-CREW-01, MIS-LIFE-01 start/stop/resume, RT-NAV-02 separately on direct and materialized fork runtimes, TERM-RESIZE-03 for inherited geometry and absence of duplicate sessions. Expect core-review. Do not merge.

## Coordination and delivery

Before testing, name the affected behavior, selected checks and reasons. Follow [Test Scope](../../../AGENTS.md#test-scope), including 20 filtered nextest stress runs for qualifying tests. Keep assertions and goldens intact. Report failures and any blocked cases accurately.

Five crews share this Mac. Keep Cargo targets local to this worktree and use `CARGO_BUILD_JOBS=4` for local builds to limit concurrent load. Prefix heavy test suites and stress runs with `/usr/bin/lockf -k /tmp/runner-1949-tests.lock` so only one runs at a time. Release between commands and before live QA.

QA waits for the reviewed candidate and takes `script/qa-lock` before app setup through cleanup. Use only owned development fixtures. Record selected live checks under `docs/tests/runs/` as `1955-pty-publication-mac.md`. No full smoke.

Jason approved the neon trio for #1955. Coder may commit and push this branch and open a non-draft PR against `main` after clean independent review and required live QA. Follow the crew handoffs, fold the preparation commit into implementation and drive CI green. Use `Fixes #1955` when complete. Include `Refs #1949`. Have the reviewer verify the final head and record review on GitHub. Report the PR, reviewed SHA, checks, evidence and any concerns via Runner. Stop before merge. The operator handles merge gates and cleanup. Jason personally reviews this core PR before merge.
