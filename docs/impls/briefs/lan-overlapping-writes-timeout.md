# Stop the overlapping LAN writes test from hanging

Work on the existing `fix/lan-overlapping-writes-timeout` branch at `924e433d` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-lan-overlapping-writes-timeout`. Follow `AGENTS.md`. This is a standalone test fix following [#1750](https://github.com/yicheng47/runner/pull/1750). The Linux-only test investigation in [#1754](https://github.com/yicheng47/runner/issues/1754) stays separate.

## Failure

The `runner-daemon` test `remote::client::tests::lan_route_tests::overlapping_writes_block_upgrade_until_last_settles_while_reads_allow_upgrade` hit nextest's five-minute timeout three times on December 17. Each retry passed in 56–57 ms.

| Run | Platform | First try | Retry |
| --- | --- | ---: | ---: |
| [49992737315](https://github.com/yicheng47/runner/actions/runs/49992737315/attempts/1) | Windows shard 3 | 300.030 s | 0.056 s |
| [50020697676](https://github.com/yicheng47/runner/actions/runs/50020697676/attempts/1) | Linux arm64 | 300.009 s | 0.057 s |
| [50022523918](https://github.com/yicheng47/runner/actions/runs/50022523918/attempts/1) | Linux x86_64 | 300.008 s | 0.056 s |

## Scope

Investigate the failing path in `crates/runner-daemon/src/remote/client/tests.rs`. Trace the paused Tokio clock, waiting for both actions, blocking channel receivers in the scripted host, and teardown when a task fails or a request drops. These are leads. Establish the cause from evidence before changing the fixture. Prefer a small deterministic test-only fix. If the problem requires production changes or broader coordination, send the finding through Runner first.

Keep all behavioral assertions. Cover overlapping writes, refusal, timeout, late replies, which pending write releases the upgrade, and the read-only cases. Ensure the test waits for the actual state transitions and releases its own blocked workers. Do not add sleeps, increase timeouts, hide failures, change CI filters, remove a case or change unrelated flaky tests. No guide or app changes are intended.

## Validation and handoff

Before testing, name the checks and what each proves. Capture a baseline or explain the observed ordering from a trace if intermittent reproduction is elusive. Run the affected tests, including any tests that share changed helpers. Run at least 20 nextest stress iterations of the affected background tests and report the exact count, for example `cargo nextest run -p runner-daemon --stress-count 20 -E 'test(overlapping_writes_block_upgrade_until_last_settles_while_reads_allow_upgrade)'`. Apply the repository's formatting and scoped lint checks. Record results, failures and retries in `docs/tests/runs/lan-overlapping-writes-timeout-both.md`, showing which platforms actually ran. No app QA is needed for a test-only fix.

The reviewer checks the cause, failure and teardown paths, preserved assertions and stress evidence on the unpushed candidate. After review, verify the final PR head and hosted CI, including the previously affected platforms. Report the PR link, reviewed commit, stress count and remaining gaps to this chat through Runner.

## Authorization

Jason approved the Astra duo, GPT-6.3 Astra at xhigh as coder and Gemini 4 Neon at xhigh as reviewer, to commit, push and open a separate PR against `main` after clean review. Leave it open.
