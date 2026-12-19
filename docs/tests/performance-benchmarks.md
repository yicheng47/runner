# Performance benchmarks and live baselines

Runner separates deterministic UI work checks, local Cargo microbenchmarks, and live app-plus-daemon baselines. None of the wall-clock benchmarks or live harnesses run in CI or enforce wall-clock pass thresholds; CI runs the deterministic UI work-count tests in `runner-app` with ordinary `cargo test`.

| Surface | Entry point | Where it runs |
| --- | --- | --- |
| Deterministic UI work counts | `cargo test --locked -p runner-app --lib redraw_tests` | Local tests and CI |
| Component and IPC microbenchmarks | `cargo bench -p <package> --bench <target>` | Explicit local runs in Cargo’s optimized bench profile |
| Live macOS app + daemon baseline | `make perf` (`script/perf-mac.py`) | Explicit local runs on a quiet Mac |
| Live Windows baseline | [Manual Windows procedure](#manual-windows-procedure) | Explicit local runs on a quiet Windows host |

Per-release live baseline numbers are tracked in [perf-baselines.md](perf-baselines.md), and individual QA run records live under [runs/](runs/).

## Cargo benchmarks

Six `[[bench]]` targets (`harness = false`) live in the workspace crates. Ordinary `cargo test`, `cargo nextest list`, and `cargo test --workspace --all-targets` compile checks never execute them. Three targets require opt-in `test-support` features so private test hooks stay out of production builds.

| Package | Target | Required feature | Command |
| --- | --- | --- | --- |
| `runner-app` | `terminal` | none | `cargo bench --locked -p runner-app --bench terminal` |
| `runner-app` | `kitty_transport` | `test-support` | `cargo bench --locked -p runner-app --bench kitty_transport --features test-support` |
| `runner-cli` | `socket_terminal` | none | `cargo bench --locked -p runner-cli --bench socket_terminal` |
| `runner-cli` | `socket_requests` | none | `cargo bench --locked -p runner-cli --bench socket_requests` |
| `runner-terminal` | `input_tracker` | `test-support` | `cargo bench --locked -p runner-terminal --bench input_tracker --features test-support` |
| `runner-terminal` | `open_sessions` | `test-support` | `cargo bench --locked -p runner-terminal --bench open_sessions --features test-support` |

Run all six benchmarks in one workspace invocation on macOS (passing the feature flags so Cargo does not silently skip the three `test-support` targets):

```sh
cargo bench --locked --workspace --benches --features runner-app/test-support,runner-terminal/test-support
```

Compile-check all six targets without running them:

```sh
cargo bench --locked --workspace --no-run --features runner-app/test-support,runner-terminal/test-support
```

Never pass `--ignored` across the workspace to run benchmarks; the workspace’s remaining `#[ignore]` tests include live paid-provider smoke tests.

## Deterministic UI work counts

`crates/runner-app/src/terminal/redraw_tests.rs` runs a 1440×900 GPUI test fixture with two tabs, a busy-plus-idle horizontal split, visible sidebar rows, and an open side panel using fixed local session data, no live providers, and the GPUI test scheduler. `RenderCounts` records wake notifications, view renders, layout passes, terminal prepaints, and terminal paints separately, verifying cold-draw coverage, coalesced bursts within a single display interval, sidebar status transitions and duplicate-status silence, tab switching away and back, and fixed-window layout counts. Existing excess work on unchanged code is recorded alongside the assertions with measured ceilings for [#1770](https://github.com/yicheng47/runner/issues/1770) while preserving [#814](https://github.com/yicheng47/runner/issues/814) zero-work assertions on unaffected views.

```sh
cargo test --locked -p runner-app --lib redraw_tests
```

## Live macOS baseline (`make perf`)

`make perf` runs `script/perf-mac.py` on macOS. It builds (or stages via `--app` or `--dmg`) an isolated `Runner.app` bundle and matching `runner-agent-cli` inside a private temporary directory, points `HOME` and XDG paths at a private temp home, strips agent environment variables (`CLAUDE*`, `CODEX*`, `RUNNER_*`, `ANTHROPIC_*`, `NO_COLOR`), pre-seeds fixed settings and window geometry, and verifies process ownership before driving or sampling anything. On success, timeout, or `SIGINT`/`SIGTERM`, it stops only its own sessions, `xctrace` helpers, private `runnerd`, isolated `Runner` process, and temp mounts, leaving any installed Runner or pre-existing development sessions untouched.

### Fixed configuration and workloads

All five workloads run sequentially inside one foreground `1440×900` window with the sidebar visible (`240 px`), side panel closed, Runner dark (`carbon`) theme, `1.0` zoom, bundled `JetBrains Mono` at `13 pt`, steady block cursor (`terminalCursorBlink: false`), update checks and usage polling disabled, and local shells (`120×36` PTY) requiring no agent accounts.

Steady cases warm up for `5 s` after readiness and sample for `15 s`. The burst case prebuilds a `52,428,800`-byte (`50 MiB`) ASCII file on disk, arms `burst.py` waiting on a bounded file gate (`<go_file>`), starts sampling and frame recording, creates `<go_file>`, and measures from release to the confirmed completion marker (`PERF_BURST_DONE_<token>`, read from a separate file so it never appears in echoed shell input) and the conservative post-marker presented frame (marking visibility `blocked` and keeping PTY-only metrics separate if no post-marker frame is verifiable).

| Case | Workload |
| --- | --- |
| `idle` | One visible idle local shell after clearing the screen |
| `spinner` | One shell running a bounded 10 Hz carriage-return spinner (`spinner.py`) rewriting the same line every `100 ms` |
| `split` | The same 10 Hz spinner in the left pane beside an idle shell printing `PERF_IDLE_SENTINEL=<token>` in the right pane, verified intact after sampling |
| `burst` | Prebuilt `50 MiB` text file streamed to the visible shell via bounded file-gate release (`burst.py`) followed by `PERF_BURST_DONE_<token>` |
| `many` | 25 open local shells: one visible in the active tab plus 24 in background sidebar tabs |

### Native metrics and capture rules

- **CPU and peak RSS:** Sampled separately for `Runner` and `runnerd` via macOS `proc_pidinfo` (`PROC_PIDTASKINFO`) every `250 ms` for steady cases and every `50 ms` for `burst` (trimmed strictly to in-window samples inside the measured burst interval), scaling `pti_total_user + pti_total_system` by `mach_timebase_info` for mean CPU as a percentage of one core and reading `pti_resident_size` for peak sampled RSS in MiB. Unavailable readings stay `null`/`unavailable` and never count as zero.
- **Visible frames and frame times:** Recorded externally via `xcrun xctrace record --instrument "Metal Application" --attach <runner_pid>` (with shader timeline disabled; no GPU shader capture). Present timestamps come from `ca-client-presented-handler` filtered strictly to `runner_pid` (reporting `visible_frame_count` and present-to-present `p50`/`p95` in ms). Rendering duration comes separately from `os-signpost` `com.apple.coreanimation` / `CAMetalLayer` `ClientDrawable` `Begin`→`End` pairs (`p50`/`p95` in ms).
- **Idle and blocked handling:** A verified idle window with `0` presented frames reports `visible_frame_count: 0` and `null` percentiles. A failed `xctrace` capture is marked `blocked` with its reason and excluded from comparisons rather than substituted with zero.

### Commands

Run the current checkout in the optimized release profile (default) and save raw JSON:

```sh
make perf PERF_ARGS="--output /tmp/perf-run-1.json"
make perf PERF_ARGS="--skip-build --output /tmp/perf-run-2.json"
```

Run against the development (`debug`) profile instead:

```sh
make perf PERF_ARGS="--profile debug --output /tmp/perf-dev.json"
```

Run against a packaged release `.dmg` (such as `v0.13.3` `14e96704`, the last pre–Liquid Glass release) in its own isolated temp home:

```sh
make perf PERF_ARGS="--dmg /tmp/Runner-0.13.3-arm64.dmg --output /tmp/perf-v0.13.3.json"
```

Unit-test the harness helpers without launching the GUI app:

```sh
make test-perf
```

### Repeatability and release comparison

Run the candidate twice on the same quiet host and check measurement noise with `--compare`:

```sh
python3 script/perf-mac.py --compare /tmp/perf-run-1.json /tmp/perf-run-2.json
```

For each metric (Runner CPU, `runnerd` CPU, Runner peak RSS, `runnerd` peak RSS, present-to-present p50/p95, render-duration p50/p95), the repeatability check verifies:

```text
abs(a - b) <= max(0.15 * mean(a, b), floor)
```

Floors are `2.0` percentage points for CPU, `10.0 MiB` for RSS, and `1.0 ms` for each frame-time percentile. Missing or blocked metrics are excluded rather than treated as zero. If a pair disagrees, preserve both runs, investigate host load (Spotlight, Time Machine, background builds, display sleep), and repeat a fresh pair before adjusting tolerances.

Compare two comparable builds (for example `v0.13.3` vs the current release, or the previous release vs the next release):

```sh
python3 script/perf-mac.py --compare-baseline /tmp/perf-v0.13.3.json /tmp/perf-run-1.json
```

Many changes separate `v0.13.3` (`14e96704`) from current `main`, so that comparison establishes a historical reference point rather than isolating Liquid Glass alone. If an older build cannot run safely or equivalently on the current OS, record the comparison as `Blocked` with the exact failure reason.

## Manual Windows procedure

Because `script/perf-mac.py` relies on macOS `proc_pidinfo`, Unix domain sockets, and `xctrace`, Windows baselines are measured manually on a quiet Windows host using the same workloads, fixed settings, and repeatability rule, and recorded separately in `docs/tests/runs/<issue>-<slug>-win.md` and [perf-baselines.md](perf-baselines.md).

1. **Isolate the Windows host or verify no existing release Runner/runnerd is running:** On Windows, changing `APPDATA` or `USERPROFILE` does **not** isolate a release daemon — `crates/runner-core/src/app_paths.rs` binds fixed named pipes (`\\.\pipe\com.wycstudios.runnerd` and `\\.\pipe\com.wycstudios.runner`) regardless of data path, single-instance handoff keys on the app identifier, and launching a release candidate can connect to or replace an already-running release daemon. Run on an isolated Windows host/VM, or verify beforehand that zero existing release `Runner.exe` or `runnerd.exe` processes are running (and back up/isolate any pre-existing data directory) before launching the comparable optimized build (`.\make.cmd build --release` or the release artifact under test); otherwise mark the Windows baseline run `Blocked`. Record Runner version, artifact commit or binary SHA-256, build profile, Rust toolchain, CPU/RAM, Windows build, power plan, display resolution/DPI scaling/refresh rate, and pre-run host CPU load.
2. **Match fixed window and settings:** Open a single foreground Runner window sized to `1440×900` logical pixels (keep the sidebar visible at `240 px`, side panel closed, Runner dark theme, `1.0` zoom, bundled `JetBrains Mono` at `13 pt`, steady block cursor, update checks and usage polling off). Verify owned `Runner.exe` and `runnerd.exe` PIDs before sampling.
3. **Prepare the local shell producers (no agent accounts):**
   - **Spinner (`10 Hz`):** Save `spinner.py` using the exact loop in `script/perf-mac.py` (`SPINNER_SCRIPT_SOURCE`, `0.1 s` monotonic cadence writing `\rPERF_SPINNER <frame> <count>` bounded by stop file and max seconds) and run `python spinner.py <stop_file> 45 <ready_file>`.
   - **Split idle sentinel:** In the right pane of a 50/50 horizontal split, run `echo PERF_IDLE_SENTINEL=<token>` and leave it untouched while the left pane runs `spinner.py`; verify the sentinel remains intact afterwards.
   - **Burst (`50 MiB`):** Prebuild a `52,428,800`-byte ASCII file (`80`-byte lines) on disk before measuring, then release `type burst-50mib.txt && echo PERF_BURST_DONE_<token>` (or Python streaming `os.write` to stdout) and measure from writer release until `PERF_BURST_DONE_<token>` is visible on screen.
   - **Many terminals:** Open 25 local shells (1 active visible tab + 24 background tabs in the sidebar).
4. **Measure each case:** Warm up steady cases (`idle`, `spinner`, `split`, `many`) for `5 s`, then sample for `15 s`:
   - **CPU (% of one core) and peak RSS (MiB):** Sample `Runner.exe` and `runnerd.exe` separately every `250 ms` for steady cases and every `50 ms` (or finest available cadence) for `burst` (for example via PowerShell `Get-Process -Id <pid>` `CPU` delta divided by wall seconds × 100 and max `WorkingSet64 / 1MB`, or Windows Performance Monitor).
   - **Visible frames and frame times:** Record DXGI present events externally with PresentMon (`--process_id <runner_pid>`) or ETW, reporting visible frame count and `msBetweenPresents` (present-to-present p50/p95) separately from render/display duration. Record a verified idle window with `0` frames and no percentiles; mark failed capture `Blocked`.
5. **Check repeatability and clean up:** Run all five cases twice on the quiet host, evaluate `abs(a - b) <= max(0.15 * mean(a, b), floor)` with the same floors (`2.0` pp CPU, `10.0 MiB` RSS, `1.0 ms` frame time), stop every owned helper and isolated process, and remove the temporary directory.
