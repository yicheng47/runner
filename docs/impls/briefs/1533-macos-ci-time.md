# #1533 — Cut macOS CI time

Jason asked on 2026-11-30 for the neon duo to take [#1533](https://github.com/yicheng47/runner/issues/1533). The issue is the spec: read it in full, including why most of #1498's Windows gain came from sharding and the macOS step timings. No separate `docs/features/` spec is needed.

## Starting point

- Branch `feat/1533-macos-ci-time`, worktree `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1533-macos-ci-time`, cut from `origin/main` at `05c59890`. Use this worktree's own `target/`.
- Scratch files go under `/tmp/1533-*` only.
- #1509 (libghostty-vt) has landed since the issue was filed. The macOS job now also installs Zig, fetches the libghostty-vt Zig deps and runs `Build and test ghostty-vt-sys` before Clippy. The issue's step 4 is therefore this mission's baseline, not a later re-measure.
- The only post-#1509 `main` runs so far were cold, because #1509 changed the cache key: macOS took 38.7 min in [run 46260471460](https://github.com/yicheng47/runner/actions/runs/46260471460). The last warm figures, 17m31s and 19m09s, are from before #1509.

## Outcome

`Rust / macOS` finishes at or below the Windows test shards on warm-cache runs, without dropping any check. The issue estimates about 12–13 min for steps 1 and 2.

## Direction

Mirror the structure #1525 gave Windows in `.github/workflows/ci.yaml` (`rust-windows` matrix and `rust-windows-summary`). Keep the existing step list and add `if:` conditions, as #1525 did, rather than rewriting the job.

1. **Measure the baseline first.** Open the draft PR with only this brief committed, and re-run its CI once, so there are two warm post-#1509 macOS runs to compare against.
2. **Parallel checks job.** A `checks` matrix entry runs formatting, both Clippy passes and the lockfile check. Every macOS job keeps the Metal toolchain, Zig and Zig-deps steps, since every job builds `ghostty-vt-sys` through its build script.
3. **Two test shards** with `--partition hash:<shard>/2`. Shard 1 keeps `Build and test ghostty-vt-sys`, the CLI reference check and the lockfile check; the other jobs skip them. A third shard needs a measured reason.
4. **A summary job named `Rust / macOS`** on `ubuntu-latest`, `if: always()`, which fails unless every macOS job succeeded, like `rust-windows-summary`. It must not take a macOS runner.
5. **Caches.** The shards share one key, saved by shard 1 on `main`. The repo's Actions cache is already over 10 GB, so the checks job saves its own key only if, when cold, it would finish after the shards. Otherwise it restores without saving. Record which you chose and why.
6. **The `runner-app` sweeps (issue step 3)** only if steps 2–3 leave macOS above the Windows shards. Stop and report through Runner before excluding any test.

Update the CI description in `AGENTS.md` (Development Commands) and anything in `docs/arch/` that describes the macOS job. Split the long CI sentence in `AGENTS.md` if it needs more, rather than lengthening it.

## Budget and boundaries

Expect about 100 changed lines in the workflow and docs, plus this brief, with no product or test code changes. If a step seems to need product or test code, stop and ask through Runner first. The issue's non-goals hold. Do not change branch protection or other repository settings. Leave the Windows and Linux jobs and the other workflows unchanged.

## Validation and handoff

This is CI-only work with no app-UI surface, so no live checks are expected; the reviewer's clean review confirms that.

- A table in the PR description, with run links: the warm baseline and two warm-cache runs after the change. It shows the macOS wall time (earliest macOS job start to `Rust / macOS` completion) and each macOS job's duration, plus the Windows and Linux times confirming they are unchanged.
- The number of macOS jobs per PR run before and after, and any queueing seen on those runs (job created versus started).
- `Rust / macOS` and `Rust / Windows` report on the final head, and every job is green.

The coder implements and measures. The reviewer reviews the workflow diff and the measurements, checks that every original macOS check still runs on some job, and checks that a failure in any macOS job fails `Rust / macOS`. The final handoff names the PR, its head commit and the timing table. The PR closes the issue with `Fixes #1533`.

## Authorization

The neon duo (coder and reviewer) may commit, push this branch and open one PR against `main`. CI runs only on pull requests, so the coder may open it as a draft early and re-run its CI (`gh run rerun`) to collect measurements. Measurement-only commits are folded out or into the final commits before the PR is marked ready.
