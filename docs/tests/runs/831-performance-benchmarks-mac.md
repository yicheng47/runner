# #831 performance benchmarks, macOS QA

The [reviewed retry](#reviewed-retry-on-5cfb7b79) passed the 25-terminal workload twice and met the limits on all 20 comparable metrics. The v0.13.3 comparison, native visual checks and Windows run remain open.

**Initial candidate failed.** Both macOS runs timed out in the 25-terminal case and wrote no result files. Native interactive checks were blocked. Both Cargo echo and burst benchmarks passed.

Candidate `0655c362c17c513d6407bfa66f3afec6a85ad432` on `feat/831-performance-benchmarks`, reviewed locally for [PR #1775](https://github.com/yicheng47/runner/pull/1775). The checkout was clean at the start. Runner and CLI version 0.22.1. Cargo benchmarks used the optimized bench profile, native interactive setup used debug, and the live comparisons used the optimized release profile or the historical release DMG.

Mac Studio `Mac15,14`, Apple M3 Ultra, 28 logical cores, 96 GiB RAM, macOS 26.6.2 (25G83). AC power, Low Power Mode off, no thermal or performance warning recorded. Main Dell U2725QE displayed 5120 × 2880 pixels at 2× scale (logical 2560 × 1440, 120 Hz). A matching 120 Hz secondary and a 60 Hz portrait display were also connected. Rust 1.100.1 (`20ddd0171`, LLVM 23.1.5, aarch64-apple-darwin), Cargo 1.100.1, Zig 0.17.1 and Xcode 26.3 (17C529). Background processes and builds contributed to the initial load (26.28 / 16.50 / 11.32 at 22:08 CST). Treat the benchmark timings as local observations.

Raw evidence and ownership inventories are under [the QA scratch directory](/private/tmp/qa831.UniOgh). The candidate binaries and DMG were hashed with `shasum -a 256`.

| Artifact | SHA-256 |
| --- | --- |
| Debug Runner | `d5aaf63fafdd48629603a7e895e10f34c3cda52e135f319478db9fdb2a6b494b` |
| Debug runner-agent-cli | `fd8e898115666b1b31e8abac8218b4ca07e2acc803a6d7e378bfe3095e2ba657` |
| Release Runner | `36703879590df94e0cc28c88d2e56fb56a2b55b7ba2400b15d11d2d11687dcea` |
| Release runner-agent-cli | `8526d4bf965109395a9d1a9cfe50139cd5e21406a33f468d54a87f7d3075b270` |
| v0.13.3 arm64 DMG | `8ba52666406a358f02817bcde9ef81a852b6180c6a258e785e504f23f6393e32` |

## TERM-PERF-01

```sh
cargo bench --locked -p runner-app --bench terminal
cargo bench --locked -p runner-cli --bench socket_terminal
```

Both commands passed on arm64 macOS. Each used an 80 × 24 PTY, asserted the expected character in each of 10,000 individual raw `cat` echoes, and observed the completion marker after streaming 52,428,800 bytes (50 MiB). The payload was ASCII with 79 `x` bytes and a newline per complete line. The echo endpoints were terminal mirrors. The burst rows below time the PTY/terminal path.

| Path | Echo samples | Errors | Echo p50 (ms) | Echo p99 (ms) | Burst (s) | Burst (MiB/s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| In-process daemon | 10,000 | 0 | 14.024292 | 29.304084 | 0.894618 | 55.889763 |
| Separate runnerd over Unix socket | 10,000 | 0 | 13.974667 | 31.110875 | 0.501374 | 99.726011 |

## TERM-PERF-02 interactive spinner checks

**Blocked.** Ran the development `make run` under the QA lock with `NO_COLOR` and mission identity variables unset and `HOME` set to `/private/tmp/qa831.UniOgh/h` to protect an existing development daemon. The app reported one restored 1440 × 900 window. Stopped the bare process and launched a byte-identical app and CLI wrapper with a dedicated bundle ID. The private CLI returned the expected `/private/tmp/qa831.UniOgh/h/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock` endpoint. The native computer-use service returned `Sky Computer Use native pipe startup failed` for both the wrapper path and bundle ID. A fresh REPL and an independent app-discovery request returned the same error.

| Interactive check | Result |
| --- | --- |
| Visible idle chat and `top -l 5 -s 2 -pid <pid> -stats pid,cpu,command` | Blocked on native control |
| Single shell spinner and application CPU threshold | Blocked on native control |
| Working agent spinner, CPU against #840, and idle draw behavior | Blocked on native control. No model turns submitted. |
| Shell spinner next to an idle split and Dark/Light spinner rotation at normal and narrow sidebar widths | Blocked on native control |

No native screenshots were captured. The run stopped and unregistered the debug wrapper, shut down the private daemon through its verified CLI, and launched no debug chats. It did not operate the installed app or the pre-existing development daemon.

## Isolated release runs

```sh
make perf PERF_ARGS="--output /tmp/perf-831-run-1.json"
make perf PERF_ARGS="--skip-build --output /tmp/perf-831-run-2.json"
python3 script/perf-mac.py --compare /tmp/perf-831-run-1.json /tmp/perf-831-run-2.json
gh release download v0.13.3 -p Runner-0.13.3-arm64.dmg -D /tmp/qa831.UniOgh
make perf PERF_ARGS="--dmg /tmp/qa831.UniOgh/Runner-0.13.3-arm64.dmg --artifact-commit 14e96704 --output /tmp/perf-831-v0.13.3.json"
python3 script/perf-mac.py --compare-baseline /tmp/perf-831-v0.13.3.json /tmp/perf-831-run-1.json
```

The harness uses private app, daemon and HOME paths. Target geometry is one foreground 1440 × 900 logical-pixel window with the sidebar visible at 240 px, side panel closed, Carbon theme, 1.0 zoom, 13 pt JetBrains Mono, steady block cursor, and update and usage polling disabled. The local shells start at 120 × 36 cells. Steady cases use 5 s warmup and 15 s sample windows. For spinner and split, `python3 spinner.py <stop> 45 <ready>` rewrites a carriage-return line at 10 Hz. Split leaves a unique sentinel in its idle pane. Many opens 25 shells with 24 background tabs. Burst prebuilds 52,428,800 ASCII bytes and arms `python3 burst.py <ready> <go> <payload> <marker> 30`, which streams 64 KiB chunks followed by a unique marker. The marker text is read from a file so it is absent from the shell's echoed command.

The harness derives CPU and peak sampled RSS from `proc_pidinfo` at nominal 250 ms cadence for steady cases and 50 ms for burst. macOS Instruments captures the app PID via `xcrun xctrace record --instrument "Metal Application" --attach <pid>`. Presented frame counts and present-to-present intervals use `ca-client-presented-handler`. Paired CoreAnimation `ClientDrawable` signpost Begin and End events provide render durations. Burst timing starts at writer release and uses the first post-marker-confirmation presentation as a visibility proxy when available. The planned on-screen marker observation is a separate native check.

### Candidate run 1

**Failed at 25 open terminals.** The harness reached Idle, Spinner, Split and Burst before starting the Many case. At `script/perf-mac.py:2912`, it timed out waiting for the first shell to appear in `window_snapshot` after creating the background tabs. It expected `01MA7ANGGJYF0P5H183TZJP0EJ`. The main window reported a different direct chat as both its visible subject and viewed session, `01MA7ANGKBWH5VMJ7702JCT1N8`. The normal output file was absent on exit, so the four earlier case summaries and the split sentinel verdict were unavailable. The on-screen burst marker check was blocked by the native computer-use error. The 50 MiB producer did reach its file gate as confirmed by the harness-created ready and go files.

Runner PID 77628 and private runnerd PID 77927 used `/private/tmp/rpqbhzer34`. The post-run inventory confirmed the private root and processes were gone. The shell-command load averages at entry were 14.76 / 15.43 / 12.42, and at exit 6.74 / 12.99 / 12.37. A sibling build was still active during the early part of the run. Evidence is in `perf-run-1.log`, `perf-run-1-owned.txt`, `perf-run-1-cleanup.txt` and `perf-run-1-{before,after}.txt`.

### Candidate run 2

**Failed at 25 open terminals.** The fresh private instance reached the same timeout. It expected `01MA7AW08HB0RZCSG73TMK1NT8` and reported `01MA7AW09EBV5SE5P0QRMTNMM2` as the visible and viewed direct chat. No native computer-use action ran during this attempt. Both runs advanced beyond Burst, which required the daemon mirror to confirm the exact completion marker first. The native marker observation was blocked and the numerical burst timing was unavailable.

Runner PID 42294 and private runnerd PID 42506 used `/private/tmp/rp4fkkyod6`. The post-run inventory confirmed the private root and processes were gone. Load averages were 10.72 / 13.56 / 12.58 at entry and 7.58 / 11.94 / 12.20 at exit. Evidence is in `perf-run-2.log`, `perf-run-2-cleanup.txt`, `perf-run-2-{before,after}.txt` and the copies of the four earlier traces under `evidence/perf-run-2-traces/`.

**Repeatability blocked.** Neither default run wrote its JSON file. The comparator returned `FileNotFoundError` for `/tmp/perf-831-run-1.json` (see `repeatability.log`). There were no comparable pairs for the specified `abs(a - b) <= max(0.15 × mean(a, b), floor)` limits of 2 percentage points for CPU, 10 MiB for RSS and 1 ms for frame percentiles.

### Historical release v0.13.3

**Blocked at startup on both attempts.** The official `Runner-0.13.3-arm64.dmg` came from [v0.13.3](https://github.com/yicheng47/runner/releases/tag/v0.13.3), commit `14e967047856419b23a6ed9d329c3d84581083d9`. The harness mounted the image read-only and staged the app into its private root. It reached the foreground check after verifying the isolated daemon. System Events reported that the owned Runner window was not frontmost. The second attempt repeated the same error. Native computer-use was unavailable for an independent check, so both invocations retained the foreground verification gate.

Load averages were 6.49 / 11.48 / 12.04 to 7.95 / 11.62 / 12.08 on the first attempt and 7.29 / 11.29 / 11.95 to 7.27 / 11.22 / 11.92 on retry. Both attempts exited without a baseline JSON file. The baseline comparator returned `FileNotFoundError` for `/tmp/perf-831-v0.13.3.json`. Evidence is in `perf-v0.13.3.log`, `perf-v0.13.3-retry.log`, `baseline-comparison.log` and the corresponding before, after and cleanup inventories.

### Recovered frame diagnostics

Exported the copied run 2 traces after the runs ended, using the frozen harness's PID and duration validation and frame parsers. The recorded PID was 42294. CPU and RSS were unavailable after the JSON write was skipped. The burst trace lacked persisted writer-release and PTY-confirmation timestamps, so its frame interval could not be reconstructed. Many timed out before measurement. These diagnostics are excluded from the baseline and repeatability comparisons. Raw exports and parser output are in `evidence/perf-run-2-traces/` and `frame-diagnostics.jsonl`.

| Case | Result | Trace (s) | Visible frames | Present p50/p95 (ms) | Render p50/p95 (ms) |
| --- | --- | ---: | ---: | --- | --- |
| Idle | Blocked. The copied trace export reported `Document Missing Template Error`. | — | — | — | — |
| Spinner | Frame data recovered | 15.772503 | 154 | 100.005 / 108.347 | 0.257 / 0.310 |
| Split | Frame data recovered | 15.771201 | 153 | 100.002 / 108.320 | 0.212 / 0.268 |
| Burst | Blocked. Timing endpoints were unavailable. | — | — | — | — |
| Many | Failed. The intended shell never became the reported visible subject. | — | — | — | — |

## Windows

The manual Windows performance matrix was unrun on this macOS host. The [Windows procedure](../performance-benchmarks.md#manual-windows-procedure) still needs native validation.

## Cleanup

The post-run inventory matched the original installed app and daemon PIDs and the original development daemon PID. No owned Runner, `runnerd`, `xctrace` process, perf temp root, or DMG mount survived. The QA scratch directory retains commands, artifacts and evidence. Released the shared QA lock after the final inventory.

## Reviewed retry on 5cfb7b79

Retested the reviewed candidate `5cfb7b799535121141dd82d77cb97a9a17f23c12`. The source checkout matched that commit, with the previous QA document edits present. The delta from `0655c362` changed only the macOS harness and its tests. The release Runner and CLI binaries matched the SHA-256 values above. The previous Cargo benchmark results apply to this candidate. Host, build profile, display and default five-case workload settings remained as above. The revised harness allows up to 30 s for xctrace startup, a 45 s burst gate deadline and 65 s maximum for the spinner producers (5 s warmup + 15 s sample + 45 s slack).

```sh
qa_retry=/private/tmp/qa831.UniOgh/delta-5cfb.O5Tnqm
make perf PERF_ARGS="--skip-build --output $qa_retry/candidate-a.json"
make perf PERF_ARGS="--skip-build --output $qa_retry/candidate-b.json"
python3 script/perf-mac.py --compare "$qa_retry/candidate-a.json" "$qa_retry/candidate-b.json" --output "$qa_retry/repeatability.json"
make perf PERF_ARGS="--dmg /private/tmp/qa831.UniOgh/Runner-0.13.3-arm64.dmg --artifact-commit 14e96704 --output $qa_retry/baseline.json"
make perf PERF_ARGS="--dmg /private/tmp/qa831.UniOgh/Runner-0.13.3-arm64.dmg --artifact-commit 14e96704 --output $qa_retry/baseline-retry.json"
python3 script/perf-mac.py --compare-baseline "$qa_retry/baseline.json" "$qa_retry/candidate-a.json" --output "$qa_retry/baseline-comparison.json"
```

A fresh Computer Use app-discovery request returned `Sky Computer Use native pipe startup failed`. The visual burst marker and native TERM-PERF-02 checks remained blocked. The automated runs used xctrace independently. The Windows manual run remained outstanding.

### Candidate retry A

Measured Runner v0.22.1 at `5cfb7b799535121141dd82d77cb97a9a17f23c12` (`release`). Runner SHA-256 `36703879590df94e0cc28c88d2e56fb56a2b55b7ba2400b15d11d2d11687dcea`, CLI SHA-256 `8526d4bf965109395a9d1a9cfe50139cd5e21406a33f468d54a87f7d3075b270`. UTC start `2026-12-19T14:43:21.443363+00:00`.

Verified a 1440 × 900 logical-pixel foreground window. Host load averages were [12.16162109375, 12.50537109375, 11.01025390625] before and [6.01953125, 9.646484375, 10.13330078125] after. Main display metadata: `{"display_id": 2, "logical_width": 2560, "logical_height": 1440, "pixel_width": 5120, "pixel_height": 2880, "scale": 2.0, "refresh_hz": 120.0}`.

| Case | Workload | Runner CPU % / RSS MiB | runnerd CPU % / RSS MiB | Runner / runnerd samples | Visible frames | Present p50/p95 ms | Render p50/p95 ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| idle | ok | 0.03 / 209.77 | 0.03 / 32.45 | 61 / 61 | 0 | — | — |
| spinner | ok | 2.3 / 204.64 | 0.41 / 32.64 | 61 / 61 | 154 | 100.002 / 100.035 | 0.228 / 0.262 |
| split | ok | 2.85 / 207.0 | 0.44 / 34.59 | 61 / 61 | 154 | 100.001 / 100.118 | 0.255 / 0.541 |
| burst | ok | 125.09 / 234.41 | 174.53 / 50.34 | 8 / 8 | 12 | 33.336 / 41.668 | 0.257 / 3.342 |
| many | ok | 0.02 / 232.77 | 0.6 / 52.48 | 61 / 61 | Blocked | — | — |

- Split idle pane sentinel `PERF_IDLE_SENTINEL=eee474bb855a` remained intact.
- Burst streamed 52428800 bytes. PTY marker `PERF_BURST_DONE_dcfe69e04079` arrived in 412.896 ms at 121.1 MiB/s. The post-marker frame proxy measured 436.539 ms and 114.54 MiB/s. CPU/RSS interval `release_to_visible_frame`.
- Many frame capture blocked: `xctrace failed (-11): Starting recording with the Blank template and Metal Application Instrument. Attaching to: Runner (84343). Time limit: 15.0 s | Ctrl-C to stop the recording | Reached specified time limit, ending recording...`.
- Many opened 25 local shells. The harness verified the first shell as the visible window subject after creating the other tabs.

### Candidate retry B

Measured Runner v0.22.1 at `5cfb7b799535121141dd82d77cb97a9a17f23c12` (`release`). Runner SHA-256 `36703879590df94e0cc28c88d2e56fb56a2b55b7ba2400b15d11d2d11687dcea`, CLI SHA-256 `8526d4bf965109395a9d1a9cfe50139cd5e21406a33f468d54a87f7d3075b270`. UTC start `2026-12-19T14:46:56.414099+00:00`.

Verified a 1440 × 900 logical-pixel foreground window. Host load averages were [5.857421875, 9.552734375, 10.09716796875] before and [6.572265625, 8.56298828125, 9.5908203125] after. Main display metadata: `{"display_id": 2, "logical_width": 2560, "logical_height": 1440, "pixel_width": 5120, "pixel_height": 2880, "scale": 2.0, "refresh_hz": 120.0}`.

| Case | Workload | Runner CPU % / RSS MiB | runnerd CPU % / RSS MiB | Runner / runnerd samples | Visible frames | Present p50/p95 ms | Render p50/p95 ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| idle | ok | 0.02 / 209.97 | 0.04 / 32.73 | 61 / 61 | Blocked | — | — |
| spinner | ok | 3.27 / 206.75 | 0.64 / 33.78 | 61 / 61 | Blocked | — | — |
| split | ok | 3.34 / 208.02 | 0.52 / 34.86 | 60 / 60 | 154 | 99.998 / 108.363 | 0.392 / 0.527 |
| burst | blocked | 125.27 / 224.81 | 182.66 / 49.48 | 6 / 6 | Blocked | — | — |
| many | ok | 0.02 / 224.75 | 0.75 / 51.69 | 60 / 60 | 0 | — | — |

- Idle frame capture blocked: `xctrace failed (-11): Starting recording with the Blank template and Metal Application Instrument. Attaching to: Runner (96670). Time limit: 15.0 s | Ctrl-C to stop the recording | Reached specified time limit, ending recording...`.
- Spinner frame capture blocked: `xctrace failed (-10): Starting recording with the Blank template and Metal Application Instrument. Attaching to: Runner (96670). Time limit: 15.0 s | Ctrl-C to stop the recording | Reached specified time limit, ending recording...`.
- Split idle pane sentinel `PERF_IDLE_SENTINEL=d8c0b1b488eb` remained intact.
- Burst frame capture blocked: `xctrace failed (-11): Starting recording with the Blank template and Metal Application Instrument. Attaching to: Runner (96670). Time limit: 20.0 s | Ctrl-C to stop the recording | Reached specified time limit, ending recording...`.
- Burst streamed 52428800 bytes. PTY marker `PERF_BURST_DONE_70636fe2547f` arrived in 362.807 ms at 137.81 MiB/s. The post-marker frame proxy was unavailable. CPU/RSS interval `release_to_pty_marker (visibility blocked)`.
- Many opened 25 local shells. The harness verified the first shell as the visible window subject after creating the other tabs.

### Retry repeatability

**Passed for all 20 comparable metrics.** The comparator excluded 20 metrics. It compared CPU and peak RSS for Idle, Spinner, Split and Many, plus the two present-to-present and two render-duration percentiles for Split. Retry B's burst presentation was blocked, so the comparator excluded the whole burst interval because its stop event was a PTY marker rather than a presented frame. The frame capture for Many succeeded in retry B, reporting a verified zero frames.

| Case | Metric | Run A | Run B | Diff | Limit | Status |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| idle | runner_cpu_pct | 0.03 | 0.02 | 0.01 | 2.0 | pass |
| idle | runner_peak_rss_mib | 209.77 | 209.97 | 0.2 | 31.48 | pass |
| idle | runnerd_cpu_pct | 0.03 | 0.04 | 0.01 | 2.0 | pass |
| idle | runnerd_peak_rss_mib | 32.45 | 32.73 | 0.28 | 10.0 | pass |
| idle | present_p50_ms | n/a | n/a | n/a | n/a | excluded |
| idle | present_p95_ms | n/a | n/a | n/a | n/a | excluded |
| idle | render_p50_ms | n/a | n/a | n/a | n/a | excluded |
| idle | render_p95_ms | n/a | n/a | n/a | n/a | excluded |
| spinner | runner_cpu_pct | 2.3 | 3.27 | 0.97 | 2.0 | pass |
| spinner | runner_peak_rss_mib | 204.64 | 206.75 | 2.11 | 30.854 | pass |
| spinner | runnerd_cpu_pct | 0.41 | 0.64 | 0.23 | 2.0 | pass |
| spinner | runnerd_peak_rss_mib | 32.64 | 33.78 | 1.14 | 10.0 | pass |
| spinner | present_p50_ms | 100.002 | n/a | n/a | n/a | excluded |
| spinner | present_p95_ms | 100.035 | n/a | n/a | n/a | excluded |
| spinner | render_p50_ms | 0.228 | n/a | n/a | n/a | excluded |
| spinner | render_p95_ms | 0.262 | n/a | n/a | n/a | excluded |
| split | runner_cpu_pct | 2.85 | 3.34 | 0.49 | 2.0 | pass |
| split | runner_peak_rss_mib | 207.0 | 208.02 | 1.02 | 31.126 | pass |
| split | runnerd_cpu_pct | 0.44 | 0.52 | 0.08 | 2.0 | pass |
| split | runnerd_peak_rss_mib | 34.59 | 34.86 | 0.27 | 10.0 | pass |
| split | present_p50_ms | 100.001 | 99.998 | 0.003 | 15.0 | pass |
| split | present_p95_ms | 100.118 | 108.363 | 8.245 | 15.636 | pass |
| split | render_p50_ms | 0.255 | 0.392 | 0.137 | 1.0 | pass |
| split | render_p95_ms | 0.541 | 0.527 | 0.014 | 1.0 | pass |
| burst | runner_cpu_pct | 125.09 | n/a | n/a | n/a | excluded |
| burst | runner_peak_rss_mib | 234.41 | n/a | n/a | n/a | excluded |
| burst | runnerd_cpu_pct | 174.53 | n/a | n/a | n/a | excluded |
| burst | runnerd_peak_rss_mib | 50.34 | n/a | n/a | n/a | excluded |
| burst | present_p50_ms | 33.336 | n/a | n/a | n/a | excluded |
| burst | present_p95_ms | 41.668 | n/a | n/a | n/a | excluded |
| burst | render_p50_ms | 0.257 | n/a | n/a | n/a | excluded |
| burst | render_p95_ms | 3.342 | n/a | n/a | n/a | excluded |
| many | runner_cpu_pct | 0.02 | 0.02 | 0.0 | 2.0 | pass |
| many | runner_peak_rss_mib | 232.77 | 224.75 | 8.02 | 34.314 | pass |
| many | runnerd_cpu_pct | 0.6 | 0.75 | 0.15 | 2.0 | pass |
| many | runnerd_peak_rss_mib | 52.48 | 51.69 | 0.79 | 10.0 | pass |
| many | present_p50_ms | n/a | n/a | n/a | n/a | excluded |
| many | present_p95_ms | n/a | n/a | n/a | n/a | excluded |
| many | render_p50_ms | n/a | n/a | n/a | n/a | excluded |
| many | render_p95_ms | n/a | n/a | n/a | n/a | excluded |

### v0.13.3 retry

**Blocked on equivalent workload setup.** Both isolated DMG runs passed the startup window check with PID-scoped activation and reached Idle. Both halted at `script/perf-mac.py:2802` after the new local shell failed to appear as a visible subject. The first attempt expected `01MA7CFPHS59CTSRTSFQAH8GV1` and the second expected `01MA7CGQMRWW8T67801G42CM2M`. On both attempts the main window reported `subjects: []` and `viewed_session_id: null` throughout the 15 s check. The repeat used a fresh private home. No comparable Idle sample or later cases ran, and the comparator had no historical JSON to read. The first attempt's load averages were 6.72 / 8.53 / 9.57 before and 6.32 / 8.35 / 9.49 after. The second attempt's were 5.92 / 8.17 / 9.40 before and 5.28 / 7.88 / 9.27 after.

In the second private bundle, the Runner executable SHA-256 was `b16954380b4098374739e0eb3d24272dfbeebe5c6bcdd0abea5309c246be8596` and the CLI SHA-256 was `2196d765e3a7a184d57425fd1b6b9877f58bf83c9448b8b6eee2078716a16bcc`. Evidence is in `baseline.log`, `baseline-retry.log`, `baseline-executable-shas.txt` and `baseline-comparison.log` under the retry evidence directory.

### Retry cleanup and limitations

Both candidate runs verified the first of 25 local shells as the sampled window's visible subject and preserved the split idle sentinel. Runner averaged 2.30–3.27% of one core for Spinner and 2.85–3.34% for Split in the release workloads. The native debug `top` checks remained blocked. Retry A's burst frame proxy measured 436.539 ms. Retry B's trace recorder crashed after reaching its time limit. Native marker visibility remained unverified.

After each run, process and mount inventories matched the pre-run inventory. All owned Runner and runnerd processes, xctrace children, private perf roots and both DMG mounts were gone. The shared QA lock was released. Raw JSON, logs and ownership inventories are in [the retry evidence directory](/private/tmp/qa831.UniOgh/delta-5cfb.O5Tnqm).
