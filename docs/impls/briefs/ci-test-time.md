# Reduce CI time and stabilize the Windows worktree test

Use the existing branch `ci/macos-build-nightly` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/ci-macos-build-nightly`, based on `origin/main` at `73711a41`. This is one follow-up to [#1750](https://github.com/yicheng47/runner/pull/1750) and [#1755](https://github.com/yicheng47/runner/pull/1755). Jason wants a single PR covering all three items, with independently reviewable commits. Read `AGENTS.md` and `docs/tests/runs/1741-ci-time-both.md`.

## 1. Fix the new Windows timeout

[Windows shard 2](https://github.com/yicheng47/runner/actions/runs/50056899895/job/154317893178) timed out in `runner-daemon` test `ops::worktree_tests::create_and_start_idempotent_failed_add_and_spawn_failure_retention` after 300.041 s. The retry passed in 6.350 s, over four minutes after the other tests finished. The previous 20 Windows runs took 5.3–9.7 s. Inspect `crates/runner-daemon/src/ops/worktree_tests.rs`, including setup, session shutdown and teardown, and establish which operation can stall. Preserve the negative cases, idempotency, spawn failure retention and real worktree coverage. Fix the cause in test code. If evidence points to a production defect, report it through Runner and continue the independent work. Avoid sleeps, new retries, higher timeouts, exclusions or weakened assertions.

## 2. Reduce Windows fixture cost

Changes and Files accounted for about 35% of summed Windows test durations in the earlier audit. Measure setup costs and target repeated Git subprocesses and unnecessary linked worktrees in `crates/runner-app/src/surfaces/{files,changes}/tests.rs`. The Files harness always creates a linked worktree, including for simple viewer tests. The clipboard line-ending case sets up a fresh viewer six times. Reuse setup within a case where safe, waiting for the correct file and fresh state each time. Keep independent tests isolated and retain native Git, filesystem, watcher, UI and large-file coverage. Keep all three Windows shards, the existing macOS layout and current Linux coverage. Make no changes to test selection or production behavior.

## 3. Reduce macOS queue pressure and benchmark compilation

In `.github/workflows/nightly-on-merge.yml`, dispatch one all-platform nightly from the latest `main` after 20 quiet minutes following the last eligible merge. Each newer eligible merge resets the delay. Preserve the current docs and Markdown exclusions and direct-push check. An ineligible push must neither schedule a build nor cancel a pending eligible one. Guard against stale dispatches. No macOS machine should wait on the timer. Keep ordinary CI, manual nightly dispatches, preview and release workflows immediate and independent of this delay. Update `script/test-nightly.py`, `docs/arch/arch.md` and the nightly skill's description as appropriate.

The [macOS test job](https://github.com/yicheng47/runner/actions/runs/50056899895/job/154317893065) queued for 2 s, compiled in 15m 53s and ran tests in 10m 48s. Cargo timings show overlapping runner-app and runner-daemon test builds dominating compilation. Benchmark disabling debug information for macOS CI test compilation against the existing line tables. Use comparable warm hosted runs on this same PR, retaining all other settings where possible. Distinguish cache misses, queue, compile, test, end-to-end and runner minutes. Keep a change only if a repeatable benefit justifies the lost diagnostics. If inconclusive, keep the original setting and report the measurements. Leave local dev, releases and other platforms alone.

## Validation and review

Before testing, list the changed behaviors and checks with reasons. Use scoped Rust tests including callers of modified helpers, formatting and appropriate lint checks. Run filtered nextest stress with at least 20 iterations of the flaky test and all changed tests that wait on real background work. Serialize heavy runs and record actual platforms, counts and any failures. Check workflow syntax with actionlint, run the relevant CI and nightly script tests, and cover a lone merge, a burst, ignored pushes, cancellation and manual dispatch with offline tests or mocks. Do not dispatch or publish a real nightly or release. No live app QA is expected for test and CI changes.

Review local commits and the combined candidate before publishing. Use the same PR for any reviewed benchmark variants and review the final head. Compare Windows timings and test identities with a suitable baseline, check for retries in logs even on green runs, and verify macOS, all Windows shards and Linux. Record links, validation, limits and results in `docs/tests/runs/ci-test-time-both.md` and report the PR and reviewed SHA through Runner.

## Authorization

Jason approved one two-person Astra Duo with a GPT-6.3 Astra xhigh coder and Gemini 4 Neon xhigh reviewer. He authorized commits, pushes and one PR against `main` after clean review. Leave it open.
