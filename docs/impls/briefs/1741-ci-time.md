# 1741 — Reduce CI time and macOS queue pressure

Implement [#1741](https://github.com/yicheng47/runner/issues/1741) on the existing branch `feat/1741-ci-time` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1741-ci-time`, based on `0937bd6b`. The [spec](../../features/1741-ci-time.md) governs scope and verification. Read it and `AGENTS.md` first.

## Outcome

Keep GitHub-hosted runners. Skip Rust jobs only for verified documentation changes, reuse the compiled Ghostty static library safely across CI, nightly and release builds, remove the redundant separate Windows `ghostty-vt-sys` pass, consolidate macOS to one complete nextest workspace test job alongside parallel checks, and keep three hash-partitioned Windows workspace test shards alongside parallel checks (prioritizing elapsed time to green after hosted single-job measurements confirmed a material Windows wall-time regression). Start with `.github/workflows/{ci.yaml,nightly.yml,release.yml}`, `crates/ghostty-vt-sys/build.rs` and `.config/nextest.toml`. Keep both Linux architectures, the exact-commit release gate, required summaries and existing coverage. Update the CI instructions in `AGENTS.md` and `docs/arch/windows.md` to match the final layout. Expensive test fixture optimization is separate follow-up work outside this PR. No guide or UI change is intended.

Retain the unsharded Windows single-job comparison alongside the final sharded Windows runs, compare cold and warm builds, verify combined test identities, cache hits and gate timings per platform against the matched base run, and distinguish measured savings from estimates.

## Validation and handoff

The coder implements and records the spec's checks and comparable CI runs in `docs/tests/runs/1741-ci-time-both.md`. Use the PR's own runs and reruns for hosted evidence. Identify any limits on cache comparisons before merge. The reviewer checks cache invalidation and trust across target architectures and workflows, failure propagation for required checks, test identity coverage and the timing conclusions. No live app QA is needed for CI-only behavior. Report the PR, reviewed head, CI results, timing comparison and any remaining gaps through Runner.

## Authorization

Jason approved the neon duo, one coder and one reviewer, to commit, push and open a PR against `main`. Leave the PR open. No release, nightly, paid infrastructure or branch protection changes are authorized.
