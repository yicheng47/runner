# CI time and Windows test stability

This follow-up to [#1750](https://github.com/yicheng47/runner/pull/1750) and [#1755](https://github.com/yicheng47/runner/pull/1755) covers test fixtures and build scheduling. The [brief](../../impls/briefs/ci-test-time.md) keeps production behavior, the test selection, all three Windows shards, both Linux architectures and the two macOS jobs in scope for regression checks. No live app QA, nightly or release dispatch was needed.

## Worktree timeout

[Windows shard 2](https://github.com/yicheng47/runner/actions/runs/50056899895/job/154317893178) terminated `create_and_start_idempotent_failed_add_and_spawn_failure_retention` after 300.041 s. Its retry took 6.350 s. The log contains no stack or stage markers, so the precise blocked call on Windows remains unknown.

The Git commands used by `init_repo` waited indefinitely in `Command::output`. The worktree tests now run their fixture commands through the same headless `Git::command` and bounded `Git::run_command` as the worktree service, disable prompts and retain the existing eight-second deadline. Other Git fixtures, including large-file tests, keep their own setup. With a temporary executable on the test process’s PATH that deliberately blocked on an open pipe, the test failed as expected in 8.01 s with `git init timed out after 8000 ms` and the fixture directory. This fault injection was separate from stress testing with real Git.

A temporary trace on macOS showed the two chat kills and the shell kill returning in under 2 ms each. The test called mission stop while its slot was still pending with no live handle. Stop returned in 0.6 ms with that spawn still pending. The router and event bus were both mounted at fixture teardown. Dropping the cores took 0.9 ms and removing the temporary directory took 46 ms on that run.

Mission start returns after registration. Stop sets a cancellation flag and enumerates installed handles, so it can miss a spawn between the last cancellation check and handle installation. It also intentionally keeps the watcher and dispatcher alive. I flagged the possible production race through Runner. The test now waits for the spawn batch to finish, checks that exactly one slot is live, stops it, checks no live handles remain, then unmounts the bus, unregisters the router and drains terminal workers before the failure cases. The real worktrees, invalid adds, chat retry and retained checkouts after failures remain covered.

All eight daemon worktree tests passed locally on macOS arm64. The original sequencing fix’s filtered nextest stress run passed 20/20 iterations without retries (1.914–3.789 s, median 2.264 s). Two sibling single-slot missions now use the same shutdown helper, and the boot-resume case waits for startup and role addition to complete before stopping.

After bounding fixture Git, all eight tests passed again under Cargo and in 20 nextest stress iterations (160 passes in 99.041 s, three test threads, no retries). The original timeout case took 1.775–2.031 s with a median of 1.832 s.

## Fixture cost

I timed 20 paired setup runs on macOS arm64 with Git 2.50.1. Each sample used a fresh temporary repository, native Git subprocesses and small files matching the Changes layout. The Files estimate compares the initial checkout with and without a linked worktree. These medians exclude the app store, UI, watcher and teardown.

| Setup | Git commands before → after | Median before | Median after |
| --- | ---: | ---: | ---: |
| Main checkout only for Files | 5 → 3 | 95.27 ms | 54.74 ms |
| Changes with linked checkout and two feature commits | 9 → 7 | 167.13 ms | 145.14 ms |

The separate Git config call alone took 11.65 ms and adding a linked checkout took 29.00 ms. Both fixtures seed the private repository config before initialization. Changes commits tracked edits directly. Files keeps the ignored directory in the main tree and creates a real linked worktree when a test visits it. The clipboard case uses one viewer for six paths, waiting for the active tab and exact text before each select-all and copy.

On macOS arm64, `cargo test --locked -p runner-app --lib -- surfaces::files::tests:: surfaces::changes::tests:: --test-threads=6` passed 167/167 tests. The same modules passed 20/20 nextest stress iterations with six test threads (3,340 passes in 1,680.504 s). Iteration 10 flagged two slow cases. `removing_root_after_load_transitions_to_missing_when_shown_or_reopened` took 83.590 s and `single_checkout_is_plain_and_multiple_checkouts_share_files_root_and_handle_removal` took 72.464 s. Both passed without a retry. The local debug linker warned about the size of the unwind table. Workspace formatting and Clippy with warnings denied for all targets of `runner-app` and `runner-daemon` passed.

## Nightly scheduling

The merge workflow runs on Ubuntu. Only a merge passing the path filter can cancel older queued and in-progress runs in this workflow. A cancellation failure logs a warning and leaves the new timer active. After 20 minutes it checks the latest eligible merge on the first-parent history, then dispatches all platforms from the latest `main`. A later direct push or docs-only merge can be included without restarting the timer. The final check and the dispatch API request are separate operations, so a merge exactly between them can still race dispatch.

Offline validation passed 22 nightly tests and 18 CI tests. The tests cover the direct-push gate, queued and in-progress cancellations, cancellation failure, a lone merge, a burst, ignored changes, stale timers and independent manual and preview dispatch. Git history was local and GitHub calls were mocked. Actionlint v1.7.9 passed on CI, nightly, nightly-on-merge, preview and release workflows.

## Hosted comparison

The [branch base](https://github.com/yicheng47/runner/actions/runs/50052190458) at `73711a41` ran 1,849 / 1,804 / 1,796 Windows tests in 365.253 / 487.685 / 350.791 s. All three shards restored Rust and Ghostty caches. Of 4,796.42 summed test seconds, the 129 Files tests took 864.90 s and 37 Changes tests took 876.55 s, together 36.3%. The clipboard case took 21.976 s and the worktree case took 8.970 s. Windows had no retry. Linux x86_64 retried `higher_dial_completing_during_pending_attach_or_resume_defers_switch_without_cold_reattach_or_error` and Linux arm64 retried `a_reload_drops_find_results_for_the_old_text_before_they_draw_or_step`.

The [next main run](https://github.com/yicheng47/runner/actions/runs/50064883280) at `8a3a5648` added 11 remote startup tests from [#1756](https://github.com/yicheng47/runner/pull/1756). Its Windows shards ran 1,853 / 1,806 / 1,801 tests in 422.073 / 556.143 / 451.191 s. The same Files and Changes tests took 920.81 s and 1,076.56 s respectively out of 5,696.05 summed seconds, and the clipboard and worktree cases took 27.971 s and 9.509 s. No retries appeared in the three Windows logs, macOS test log or either Linux log. All six used prebuilt Ghostty and restored Rust caches.

### Windows and Linux on [PR #1758](https://github.com/yicheng47/runner/pull/1758)

GitHub tested the first revision against `8a3a5648` and the second against `a84d3b02`, which added [only documentation](https://github.com/yicheng47/runner/compare/8a3a5648...a84d3b02). I compared the Windows logs by shard, test binary and test name, including passes marked leaky. All 5,460 identities and assignments matched `8a3a5648` on both runs. The same 129 Files and 37 Changes tests ran each time. Both builds restored the Rust and Ghostty caches. Shard columns give nextest elapsed seconds. The remaining columns give sums of individual durations or individual case times, in seconds.

| Run | Shard 1 | Shard 2 | Shard 3 | Files | Changes | All tests | Clipboard | Worktree |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Main](https://github.com/yicheng47/runner/actions/runs/50064883280) | 422.073 | 556.143 | 451.191 | 920.81 | 1,076.56 | 5,696.05 | 27.971 | 9.509 |
| [PR, 6fc6c4b2](https://github.com/yicheng47/runner/actions/runs/50073685477/attempts/1) | 309.238 | 518.902 | 361.245 | 731.77 | 915.81 | 4,741.15 | 4.954 | 9.826 |
| [PR, 238a0c2d](https://github.com/yicheng47/runner/actions/runs/50187358603/attempts/1) | 546.584 | 548.902 | 444.762 | 927.22 | 1,144.11 | 6,137.99 | 7.144 | 10.010 |

The clipboard case took 74–82% less time. Files and Changes together took 34.8% and 33.7% of summed durations, down from 35.1% on main. The other 5,294 tests varied from 16.4% faster to 10.0% slower than main in aggregate. The two PR runs had identical Windows code. These samples support cheaper setup and a faster clipboard case, with too much machine variation to promise a particular whole-shard speedup.

Both Windows summaries passed. None of the six Windows shard logs showed a retry or timeout. Nextest marked nine passes leaky on each PR run, compared with 13 at `8a3a5648`. Two on the second run were Files tests, `an_ignored_folder_is_read_again_when_reopened` and `whether_a_link_previews_is_worked_out_off_the_ui_thread`. Both Linux architectures passed 5,712 workspace tests each per run plus the 16-test Ghostty check. [Linux x86_64 on the first run](https://github.com/yicheng47/runner/actions/runs/50073685477/job/154375705112) retried `higher_dial_completing_during_pending_attach_or_resume_defers_switch_without_cold_reattach_or_error`, also flaky at `73711a41`. The other three Linux logs had no retries.

### macOS test compilation on the same PR

The trial changed only the macOS test command. Cargo package overrides set `debug=0` for the six workspace members. Local Cargo unit graphs showed all 30 test targets changing from `line-tables-only` to zero with external dependency profiles unchanged. Cargo still prints the top-level profile as `unoptimized + debuginfo`. A local macOS arm64 run of the trial command built all 30 test binaries and passed the worktree and clipboard tests. Actionlint and all 18 CI script tests passed on the trial.

Each measured job ran 5,684 tests on macOS 15 arm64, restored exactly the same Rust cache (`8c98addd-f4ff6e64` suffix), verified the prebuilt Ghostty archive and compiled 43 units in the Cargo timings report. No cache miss entered the comparison. Queue is job creation to assignment. Cargo and nextest supply compile and test times. Job elapsed includes queue and setup through completion. Runner minutes measure the test machine from assignment to completion, excluding queue and without billing multipliers.

| Job | Image | Queue | Compile | Test | Job elapsed | Runner minutes |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [Line tables 1](https://github.com/yicheng47/runner/actions/runs/50073685477/job/154375705046) | 20261207.0585.1 | 10m04s | 14m04s | 690.449 s | 37m13s | 27.15 |
| [Line tables 2](https://github.com/yicheng47/runner/actions/runs/50073685477/job/154760771782) | 20261207.0585.1 | 2s | 13m30s | 638.473 s | 25m32s | 25.50 |
| [Debug off 1](https://github.com/yicheng47/runner/actions/runs/50187358603/job/154775558944) | 20261215.0602.1 | 3s | 17m59s | 766.637 s | 32m36s | 32.55 |
| [Debug off 2](https://github.com/yicheng47/runner/actions/runs/50187358603/job/154793233830) | 20261207.0585.1 | 3s | 9m49s | 569.480 s | 20m36s | 20.55 |
| [Debug off 3](https://github.com/yicheng47/runner/actions/runs/50187358603/job/154804355672) | 20261215.0602.1 | 5s | 9m42s | 633.724 s | 21m46s | 21.68 |

The first run of each setting included the full matrix. The macOS summary finished 37m29s and 32m57s after the first CI job was created. Checks plus tests used 36.33 and 37.72 macOS runner minutes respectively. The other attempts reran only the test job and its dependent Ubuntu summary. [Attempt 2](https://github.com/yicheng47/runner/actions/runs/50073685477/job/154403523260) and [attempt 3](https://github.com/yicheng47/runner/actions/runs/50073685477/job/154415945384) of the baseline each spent 15 minutes queued before GitHub cancelled them for lack of hosted arm64 capacity. Neither acquired a machine or ran a step. All five measured jobs passed on the first try for every test.

Cargo reported rustc 1.100.1 and three CPUs throughout. In table order, the overlapping `runner-app` and `runner-daemon` library test builds took 704/709, 661/673, 787/798, 416/436 and 422/386 seconds respectively. The first debug-off job was slower in both compilation and testing. After the first two trials disagreed, I ran a third to check repeatability. Two debug-off runs on different image versions beat both baselines by at least 3m41s of compilation. Including the slow trial, median compile time fell from 13m47s to 9m49s and median test-machine time fell from 26.33 to 21.68 minutes. Means were closer at 13m47s versus 12m30s of compilation and 26.33 versus 24.93 runner minutes. The sample is small and hardware performance varies even on the same image.

**Decision.** Keep the overrides in the macOS test step. The repeated compile savings justify losing file and line information in workspace backtraces there. Panic messages still carry their call sites, and the default CI profile retains line tables for local diagnosis. Clippy, dependencies, Windows, Linux, development and release profiles stay unchanged.

The final local check added a regression test for the six overrides and their confinement to the macOS test step. All 19 CI tests, 22 nightly tests, actionlint on the five workflows, workspace formatting and `git diff --check` passed. The [PR checks](https://github.com/yicheng47/runner/pull/1758/checks) track the final revision separately from the benchmark runs above.
