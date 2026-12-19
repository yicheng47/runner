# Standardize benchmarks and measure UI work

[Tracking issue #831](https://github.com/yicheng47/runner/issues/831) · Draft for implementation · [Source inventory at f8c25e8a](https://github.com/yicheng47/runner/tree/f8c25e8a2e59109032579942485b352315ea1ee6)

## Motivation

In [#814](https://github.com/yicheng47/runner/issues/814), one busy chat consumed 37–49% of a CPU core because terminal output redrew the whole window. Runner now has [redraw tests](../../crates/runner-app/src/terminal/redraw_tests.rs) for split panes, spinners and title changes. Six other measurements are scattered among ignored tests, and none of the workspace packages declares a Cargo benchmark target.

Establish a reproducible baseline before [the GPUI responsiveness work in #1770](https://github.com/yicheng47/runner/issues/1770). The request inventory gives #1771 a cost per call. The sidebar and tab fixtures let #1772 and #1773 extend the same tests with scan and observer counts. Each follow-up still needs its own before-and-after comparison.

## Scope

| Question | Entry point after implementation | Where it runs |
| --- | --- | --- |
| Which views, frames and layouts did this action touch? | Ordinary `runner-app` tests | Local tests and CI, with deterministic work limits |
| How expensive is one operation or workload on this machine? | `cargo bench -p <package> --bench <target>` | Explicit local runs in Cargo’s optimized bench profile |
| What does a visible workload cost the app and daemon together? | `make perf` | Live macOS runs for release comparisons, with a manual Windows procedure |

Keep the current UI, GPUI ownership, daemon protocol and terminal behavior unchanged. No product UI, user guide changes, always-on instrumentation, GPU capture or wall-clock pass thresholds in CI. Keep benchmark instructions under `docs/tests/` and link them from the developer commands in `AGENTS.md` when the commands exist.

[Terminal comparison #1716](https://github.com/yicheng47/runner/issues/1716) owns the native comparison with Ghostty, Kitty and Alacritty. Start that follow-up with a pinned [vtebench workload set](https://github.com/alacritty/vtebench/tree/ead80032e57dee2e75f0b51f2ea67528647d9944/benchmarks) covering `dense_cells`, `unicode`, `scrolling` and `cursor_motion`. [Upstream measures PTY read throughput](https://github.com/alacritty/vtebench#disclaimer). Frame timing and input-to-pixel latency need independent measurements. Leave external terminals, importing payloads and screen capture out of #831.

## Implementation phases

### 1. Move the six measurements into Cargo benchmarks

Give each participating package one `benches/` directory beside `src/`. Use one target per independently runnable workload. For example, `cargo bench -p runner-cli --bench socket_terminal` runs just the socket workload. The table gives paths relative to `crates/` and links to the original implementations.

| Package and target | Existing function | What must survive the move |
| --- | --- | --- |
| `runner-app/benches/terminal.rs` | [`terminal_benchmark`](https://github.com/yicheng47/runner/blob/f8c25e8a2e59109032579942485b352315ea1ee6/crates/runner-app/tests/terminal_benchmark.rs#L96) | In-process daemon, real PTY and mirror on Unix. Check 10,000 individual echoes, p50/p99 in ms and a 50 MiB burst in MiB/s. |
| `runner-cli/benches/socket_terminal.rs` | [`socket_terminal_benchmark`](https://github.com/yicheng47/runner/blob/f8c25e8a2e59109032579942485b352315ea1ee6/crates/runner-cli/tests/daemon_process.rs#L1763) | Run the same checks through a separate `runnerd` and Unix socket. Keep this path distinct from the in-process measurement. |
| `runner-cli/benches/socket_requests.rs` | [`socket_request_latencies`](https://github.com/yicheng47/runner/blob/f8c25e8a2e59109032579942485b352315ea1ee6/crates/runner-cli/tests/daemon_process.rs#L1867) | Run 100 calls per request across the existing 54 fixtures. Retain per-request p50/p99 and error counts. Identify expected error replies and close successful shell launches. |
| `runner-terminal/benches/input_tracker.rs` | [`measure_tracker_cost_on_a_200_by_60_grid`](https://github.com/yicheng47/runner/blob/f8c25e8a2e59109032579942485b352315ea1ee6/crates/runner-terminal/src/input_state/tests.rs#L3075) | Preserve the 200 × 60 grid, 20,000 iterations per case and µs per chunk for idle, drafting and both relocation paths. |
| `runner-terminal/benches/open_sessions.rs` | [`benchmark_25_open_sessions_memory_threads_and_latency`](https://github.com/yicheng47/runner/blob/f8c25e8a2e59109032579942485b352315ea1ee6/crates/runner-terminal/src/terminal/tests.rs#L3725) | Keep 25 model/mirror pairs, 120 × 40 cells and 2,000 history lines each. Retain memory, threads, hidden and visible feeds, snapshot reads, encoding and decoding, and worker shutdown. |
| `runner-app/benches/kitty_transport.rs` | [`kitty_transport_end_to_end_benchmark`](https://github.com/yicheng47/runner/blob/f8c25e8a2e59109032579942485b352315ea1ee6/crates/runner-app/src/terminal/element.rs#L7691) | Keep the Unix two-process harness, file transport with one and two subscribers at 30 Hz, shared memory at 60 and 120 Hz, per-stage timings and both processes’ resource counts. Preserve zero blank or fallback frames and 90 distinct paints in each 30 Hz control. |

Use stable Rust and [Cargo benchmark targets](https://doc.rust-lang.org/cargo/commands/cargo-bench.html). The existing workloads own their sampling loops. A small `[[bench]]` target with `harness = false` can keep those loops and run only when Cargo passes `--bench`. Listing or testing all targets must be harmless. Dispatch the Kitty child roles explicitly in the benchmark executable, replacing the old recursive ignored-test invocation. Never run the entire ignored suite, which includes paid provider smoke tests.

Reuse the CLI’s isolated daemon fixture. Keep private helpers private, especially input relocation and Kitty paint tracing. Where a separate benchmark crate needs access, expose only the operation through opt-in test support. Document any required feature flags in both the scoped and workspace commands and verify that the full invocation includes all six on a supported Mac. Avoid duplicating production modules or introducing a benchmark framework solely to launch these workloads.

Print the workload, platform, parameters, units, sample and error counts alongside each result. Preserve existing metrics and assertions. Bound every child process and clean up on failure. Make unsupported platforms and missing counters explicit. A missing RSS reading cannot count as zero. Update the live command references in [#818](818-terminal-round-trips.md) and [#1548](1548-kitty-streaming.md) when the targets move. Preserve historical commands in dated reports.

### 2. Count UI work in ordinary tests

Extend [`RenderCounts`](../../crates/runner-app/src/render_counts.rs) and the existing 1440 × 900 GPUI fixture. Seed two tabs, a split with a busy and an idle terminal, visible sidebar rows and an open side panel. Use fixed session data, no live providers, and the test scheduler. Prove every relevant counter fires on a cold draw, wait for the expected starting state, then reset counters before each action.

| Action | Required evidence |
| --- | --- |
| Feed a single terminal wake, then a burst within one simulated display interval | The busy terminal paints the final marker. Its idle sibling, the sidebar and the side panel do not re-render for plain output. Count actual draws separately from wake notifications. Allow at most one draw per interval and prove that a later burst still draws. |
| Change one session’s sidebar status, then repeat the same status | The changed indicator updates, unrelated terminals remain idle and the duplicate causes no further redraw. Count the affected row and unaffected rows separately. |
| Switch tabs and switch back | The selected row and the newly visible content update. The hidden terminal receives no paint. Verify the displayed session after each switch. |
| Lay out a fixed window | Measure layout requests or passes for rows, panes and splits separately from view renders and terminal prepaints. Record fixture size, observed counts and justified upper bounds for first layout and steady-state updates next to the assertions. |

Derive limits from repeated runs on the unchanged implementation before optimizing. Failures should identify the action, view, observed count and budget. If the current app already does excess work, record it for #1770 with a measured ceiling. Keep #814’s zero-work assertions for unaffected views. A count of observer callbacks, a terminal prepaint and a presented frame describe different events.

### 3. Record a live release baseline

Provide a bounded `make perf` run on macOS using an isolated development app, matching CLI and daemon. Use a private temporary home and data directory per build, and verify process ownership before driving or sampling anything. Stop only owned sessions, helpers and processes on success, timeout or interruption. Use local shell workloads so the run requires no agent accounts.

Run each case in the same foreground window at fixed size, theme, zoom, font and refresh rate. Keep the sidebar visible. For steady cases, start sampling after readiness and five seconds of warm-up, then sample for 15 seconds. For the burst, prebuild the payload and measure from release of the writer until the final marker is visible. Record the exact producer command and geometry so the Windows operator can reproduce them.

| Case | Workload |
| --- | --- |
| Idle | One visible idle shell |
| Spinner | One shell rewriting the same line ten times per second |
| Split | The same spinner beside an idle shell, with the idle pane’s content checked afterwards |
| Burst | A 50 MiB text stream with a unique completion marker |
| Many terminals | 25 open shells with one visible and 24 in background tabs |

For each case, report mean CPU as a percentage of one core and peak sampled RSS in MiB separately for Runner and `runnerd`. For the visible app, record frame count and p50/p95 frame time in ms with the native measurement source and start/end events. Use the same external method across builds. Report present-to-present intervals separately from rendering duration. Record a verified idle window with zero frames and no percentiles. Mark a failed capture as blocked and exclude missing values from comparisons.

Run the candidate twice on the same quiet host. For CPU, RSS and frame-time percentiles in each case, the proposed check is `abs(a - b) <= max(0.15 × mean(a, b), floor)`. Use a floor of 2 percentage points for CPU, 10 MiB for RSS and 1 ms for each frame-time percentile. Record the two values and difference. Preserve both runs if they disagree, investigate host load and repeat the pair. These limits assess measurement noise only. Any adjustment needs a recorded reason and a fresh pair.

For the first baseline, include [v0.13.3](https://github.com/yicheng47/runner/releases/tag/v0.13.3) (`14e96704`), the last pre–Liquid Glass release. Use comparable optimized builds, isolated data and the same workload on the same host. Run each build separately. Keep the current release as the reference for the next release. Many changes separate v0.13.3 from today, so the difference cannot isolate the cost of Liquid Glass. Record a blocked comparison if the older build cannot run safely or equivalently.

## Verification

- **Benchmark discovery and isolation.** Check Cargo metadata, compile with `cargo bench --workspace --no-run`, then exercise the six targets individually and with `cargo bench --workspace` on a supported Mac. Include any documented feature flags and check the output for silently skipped targets. Confirm ordinary `cargo test`, nextest discovery and all-target test invocations never launch performance workloads. Retain all unrelated ignored tests. Compare old and new fixture sizes, assertions and reported metrics on the same host and profile.
- **Regression sensitivity.** Run the scoped redraw and layout tests. Temporarily reintroduce the whole-window invalidation from #814, show that the unaffected-view assertion fails, then remove the change and rerun. Follow the [test stability rules](../../AGENTS.md#engineering-conventions) for tests involving real background workers.
- **Live evidence.** QA runs [TERM-PERF-01 and TERM-PERF-02](../tests/regression/terminal.md#queries-history-and-reattach) for echo integrity, throughput and spinner behavior, plus the five cases above twice. Preserve the existing native checks and thresholds. A headless mirror echo ends before pixels reach the display. Record Windows results separately using the manual procedure, with gaps explicit.
- **Handoff.** Record both initial macOS runs in `docs/tests/runs/831-performance-benchmarks-mac.md`. Include version, commit, build profile, toolchain, hardware, OS, power mode, host load, display settings, workload parameters, commands, raw results and deviations. Link both regression rows to the maintained procedure and the per-release records under `docs/tests/`. Compare subsequent releases against the previous comparable run.
