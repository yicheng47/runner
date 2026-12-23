# #818 terminal round trips

## macOS baseline, 2026-12-23

Mac Studio, Apple M3 Ultra, 28 CPU cores, 96 GiB RAM, macOS 26.6.2 (25G83), arm64. Two consecutive runs of `cargo bench --locked -p runner-cli --bench socket_terminal` with the Phase 0 harness and unchanged production sources from `082ba2be267d8d56930320ed394d8922d9c34dd0`.

Each run used a single isolated daemon connection and 80×24 mirrors. W1 measures 10,000 quiet echoes. W2 emits 52,428,800 payload bytes. W3 and W4 measure 2,000 quiet echoes while four other sessions stream output. W4 also sends inputs to one of the busy sessions. Call and echo latencies are p50 / p99 / max in milliseconds. Lifecycle counts include startup through helper readiness. Output attribution covers only the timed window and is invalid on lifecycle or recovery overlap. Stream totals include warmup and drain.

| Run | Window | Call (ms) | Echo (ms) | Output metadata | Lifecycle metadata | Observe input | Resyncs | Payload or streams | Busy sent / consumed |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- |
| before1 | W1 | 0.624083 / 2.838584 / 10.281583 | 0.780792 / 5.415666 / 16.375542 | 10150 | 7 | 10000 | 0 | — | — |
| before1 | W2 | — | — | 347 | 6 | 0 | 0 | 0.542516 s, 92.163117 MiB/s | — |
| before1 | W3 | 0.210416 / 0.363959 / 0.486292 | 0.416417 / 0.641875 / 0.808000 | 6395 | 38 | 2000 | 0 | 13843200 B | — |
| before1 | W4 | 0.214250 / 0.390875 / 0.522250 | 0.435750 / 0.715750 / 0.917333 | 6619 | 33 | 2537 | 0 | 14624000 B | 537 / 537 |
| before2 | W1 | 0.649500 / 1.211041 / 1.475083 | 0.848667 / 1.416333 / 1.839792 | 10150 | 8 | 10000 | 0 | — | — |
| before2 | W2 | — | — | 163 | 7 | 0 | 0 | 0.388303 s, 128.765450 MiB/s | — |
| before2 | W3 | 0.195417 / 0.380375 / 0.648833 | 0.381667 / 0.650709 / 0.970917 | 6032 | 34 | 2000 | 0 | 12761600 B | — |
| before2 | W4 | 0.207458 / 0.392959 / 0.662750 | 0.408459 / 0.720333 / 1.056000 | 6354 | 35 | 2507 | 0 | 13766400 B | 507 / 507 |

Both runs had clean attribution, no lag, input errors, early exits or helper timeouts, and all four streams advanced during W3 and W4. Quiet echo p99 varied from 1.416 to 5.416 ms. The exact input counts confirm the harness observes the existing synchronous typing path.

## macOS after Phase 1, 2026-12-23

The first two runs were consecutive. The third followed the review fix for stale retry deadlines. All three used the same command, host and harness as Phase 0 (`b8b62ea5de89074d35a72214fcfb8be8d4e5d3ba`), with the event-driven metadata changes in this commit.

| Run | Window | Call (ms) | Echo (ms) | Output metadata | Lifecycle metadata | Observe input | Resyncs | Payload or streams | Busy sent / consumed |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- |
| after1 | W1 | 0.622375 / 2.422500 / 13.531333 | 0.775667 / 3.237250 / 14.192458 | 0 | 1 | 10000 | 0 | — | — |
| after1 | W2 | — | — | 0 | 2 | 0 | 0 | 0.971688 s, 51.456822 MiB/s | — |
| after1 | W3 | 0.211291 / 0.430792 / 0.543000 | 0.428125 / 0.725083 / 0.880709 | 0 | 7 | 2000 | 0 | 14361600 B | — |
| after1 | W4 | 0.218334 / 1.435250 / 13.240333 | 0.443791 / 2.296584 / 22.645417 | 0 | 6 | 2652 | 0 | 19264000 B | 652 / 652 |
| after2 | W1 | 0.637333 / 1.187458 / 2.392417 | 0.837667 / 1.367542 / 3.318583 | 0 | 2 | 10000 | 0 | — | — |
| after2 | W2 | — | — | 0 | 1 | 0 | 0 | 0.484820 s, 103.131121 MiB/s | — |
| after2 | W3 | 0.195125 / 0.347292 / 0.406167 | 0.373917 / 0.570750 / 0.655833 | 0 | 8 | 2000 | 0 | 12396800 B | — |
| after2 | W4 | 0.193291 / 0.374667 / 3.871250 | 0.371292 / 0.706834 / 7.306458 | 0 | 10 | 2471 | 0 | 12844800 B | 471 / 471 |
| after3 | W1 | 0.623500 / 1.184709 / 1.422125 | 0.767042 / 1.340292 / 1.891292 | 0 | 2 | 10000 | 0 | — | — |
| after3 | W2 | — | — | 0 | 1 | 0 | 0 | 0.421424 s, 118.645320 MiB/s | — |
| after3 | W3 | 0.186125 / 0.368833 / 0.529291 | 0.357209 / 0.613459 / 0.868875 | 0 | 9 | 2000 | 0 | 14188800 B | — |
| after3 | W4 | 0.191000 / 0.358000 / 0.586667 | 0.371458 / 0.661875 / 1.061000 | 0 | 9 | 2543 | 0 | 14854400 B | 543 / 543 |

All twelve windows had zero output metadata requests and zero resyncs. All streamers advanced, every busy input was consumed, and no run reported lag, input errors, early exits or helper timeouts. The quiet p99 improved in each paired run. In the first two runs burst throughput was lower and the busy-session maximum rose to 22.645 and 7.306 ms. The third run recorded 118.65 MiB/s and a busy-session maximum of 1.061 ms. These measurements establish the reduction in RPC work. They do not establish a contended typing latency improvement. The synchronous input path remains in place for PR B.

## Phase 1 automated checks on macOS

All 30 selected tests passed 20 iterations each (10 terminal, 2 daemon, 18 app). The hidden Kitty graphics test also relied on polling to restore the outer title. Attaching its owner through the lifecycle bridge preserved the title and media assertions.

```sh
cargo nextest run -p runner-terminal --stress-count 20 -E 'test(terminal::tests::metadata::) | test(osc7_notifies_only_distinct_local_shell_directories) | test(recv_based_mirror_drop_cancels_idle_reader_and_avoids_self_join_deadlock) | test(mirror_async_resync_and_metadata_do_not_block_ui_or_shutdown_1626) | test(metadata_refresh_rejects_stale_yields_pool_and_preserves_hidden_wake_1626)'
cargo nextest run -p runner-daemon --stress-count 20 -E 'test(osc7_publishes_shell_metadata_to_event_bus_and_in_process_observer) | test(kitty_socket_owner_hidden_media_and_fresh_reattach)'
cargo nextest run -p runner-app --stress-count 20 -E 'test(terminal::control::tests::) | test(remote_terminal_wake_coalesces_bursts_and_only_notifies_root_on_label_or_control_change) | test(a_resize_refreshes_the_matches_through_terminal_updates) | test(find_anchors_survive_resize_reflow_and_restore_scrolled_viewport) | test(published_find_highlights_keep_soft_wrap_logical_line_context) | test(remote_control_covers_the_mission_below_tabs_then_returns_to_pane_cards) | test(feedback_too_small_to_split_emits_toast_without_shifting_or_resizing_panes) | test(split_and_close_animation_suppress_terminal_resizes_until_settle_and_preserve_immediate_typing) | test(pane_split_and_close_skip_animation_under_reduce_motion)'
```

The initial workspace benchmark build found a missing `AppCore.wsl` initializer in the existing `kitty_transport` fixture. All 14 targets built after adding it. This fixture is separate from the measured harness.

The first `make verify` stopped at CLI golden daemon startup timeouts in `crew_delete` and `mission_add_role_stopped`. Both passed in isolation. A full rerun surfaced a similar timeout in `ask_human_running`, the Kitty fixture failure and six process-related daemon failures. After correcting the fixture, `RUST_TEST_THREADS=4 cargo test --locked --workspace --no-fail-fast` passed every target except the CLI golden suite, where `session_start_shell` exceeded the CLI deadline. All 237 golden tests then passed with `cargo test --locked -p runner-cli --test golden -- --test-threads=1`. No timeouts or expected outputs were changed.

The review regression reproduced an obsolete retry deadline consuming a retry while a newer fetch was blocked. After the fix, both arrival orders passed for successful and failed fresh fetches, including the full three retries with backoff on failure. The terminal suite passed all 356 tests, and both Clippy passes and formatting passed.

## macOS after Phase 2, 2026-12-23

Same Mac Studio and workloads as Phase 0. Each run used `cargo bench --locked -p runner-cli --bench socket_terminal`. Call and echo show p50 / p99 / max in milliseconds. The harness now asserts zero observation RPCs and independently counts accepted typed inputs against the expected 10,000 in W1, 2,000 in W3 and 2,000 plus the busy sender count in W4.

| Run | Window | Call (ms) | Echo (ms) | Output metadata | Lifecycle metadata | Observe input | Resyncs | Payload or streams | Busy sent / consumed |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- |
| P2.1 | W1 | 0.012750 / 0.045083 / 2.354250 | 0.776584 / 1.357291 / 3.872750 | 0 | 1 | 0 | 0 | — | — |
| P2.1 | W2 | — | — | 0 | 1 | 0 | 0 | 0.494033 s, 101.207737 MiB/s | — |
| P2.1 | W3 | 0.014750 / 0.047084 / 0.083875 | 0.324291 / 0.525000 / 0.703042 | 0 | 9 | 0 | 0 | 10892800 B | 0 / 0 |
| P2.1 | W4 | 0.015542 / 0.051333 / 0.184833 | 0.328167 / 0.554916 / 0.735792 | 0 | 9 | 0 | 0 | 11264000 B | 471 / 471 |
| P2.2 | W1 | 0.056000 / 0.708583 / 2.886292 | 1.494333 / 4.477792 / 19.930250 | 0 | 1 | 0 | 0 | — | — |
| P2.2 | W2 | — | — | 0 | 1 | 0 | 0 | 3.540324 s, 14.123000 MiB/s | — |
| P2.2 | W3 | 0.120500 / 1.512333 / 4.956542 | 1.839292 / 11.230792 / 22.966542 | 0 | 7 | 0 | 0 | 47187200 B | 0 / 0 |
| P2.2 | W4 | 0.079791 / 0.770041 / 1.977375 | 1.438459 / 13.005417 / 29.913584 | 0 | 8 | 0 | 0 | 45446400 B | 2351 / 2351 |
| P2.3 | W1 | 0.007500 / 0.105792 / 1.053166 | 0.735083 / 3.721167 / 50.823084 | 0 | 2 | 0 | 0 | — | — |
| P2.3 | W2 | — | — | 0 | 1 | 0 | 0 | 2.339164 s, 21.375159 MiB/s | — |
| P2.3 | W3 | 0.069667 / 0.549708 / 2.699083 | 1.044417 / 2.995792 / 10.792667 | 0 | 8 | 0 | 0 | 29958400 B | 0 / 0 |
| P2.3 | W4 | 0.073333 / 0.710333 / 1.698917 | 1.230625 / 7.414084 / 20.613208 | 0 | 9 | 0 | 0 | 37235200 B | 1865 / 1865 |
| P2.4 | W1 | 0.018875 / 0.065292 / 0.287500 | 0.816875 / 1.495084 / 2.114959 | 0 | 2 | 0 | 0 | — | — |
| P2.4 | W2 | — | — | invalid | 1 | 0 | 1 | 0.731726 s, 68.331561 MiB/s | — |
| P2.4 | W3 | 0.023667 / 0.097084 / 0.201667 | 0.424208 / 0.743625 / 1.345417 | 0 | 10 | 0 | 0 | 14144000 B | 0 / 0 |
| P2.4 | W4 | 0.022333 / 0.080625 / 0.282667 | 0.398167 / 0.762375 / 1.446583 | 0 | 9 | 0 | 0 | 13542400 B | 571 / 571 |
| P2.5 | W1 | 0.019208 / 0.054834 / 0.432333 | 0.842709 / 1.544250 / 2.841583 | 0 | 1 | 0 | 0 | — | — |
| P2.5 | W2 | — | — | invalid | 1 | 0 | 1 | 0.696658 s, 71.771232 MiB/s | — |
| P2.5 | W3 | 0.022417 / 0.088583 / 0.245042 | 0.401625 / 0.702583 / 1.418291 | 0 | 9 | 0 | 0 | 13587200 B | 0 / 0 |
| P2.5 | W4 | 0.023125 / 0.082375 / 0.188041 | 0.411625 / 0.826375 / 1.408542 | 0 | 9 | 0 | 0 | 14003200 B | 581 / 581 |
| P2.6 | W1 | 0.006917 / 0.019292 / 0.128750 | 0.724959 / 1.286792 / 1.463708 | 0 | 2 | 0 | 0 | — | — |
| P2.6 | W2 | — | — | 0 | 1 | 0 | 0 | 0.382537 s, 130.706482 MiB/s | — |
| P2.6 | W3 | 0.008083 / 0.046666 / 0.147708 | 0.299459 / 0.493542 / 0.677667 | 0 | 10 | 0 | 0 | 10169600 B | 0 / 0 |
| P2.6 | W4 | 0.009042 / 0.049208 / 0.126792 | 0.308292 / 0.512833 / 0.691334 | 0 | 8 | 0 | 0 | 10598400 B | 438 / 438 |
| P2.7 | W1 | 0.007042 / 0.024542 / 0.130958 | 0.717500 / 1.280959 / 1.588584 | 0 | 2 | 0 | 0 | — | — |
| P2.7 | W2 | — | — | 0 | 1 | 0 | 0 | 0.354478 s, 141.052295 MiB/s | — |
| P2.7 | W3 | 0.007625 / 0.047041 / 0.166791 | 0.300500 / 0.516209 / 0.838750 | 0 | 9 | 0 | 0 | 10156800 B | 0 / 0 |
| P2.7 | W4 | 0.008042 / 0.046541 / 0.110625 | 0.302875 / 0.543667 / 0.798500 | 0 | 9 | 0 | 0 | 10489600 B | 430 / 430 |
| P2.8 | W1 | 0.006792 / 0.028708 / 1.245875 | 0.730500 / 1.302625 / 11.168125 | 0 | 1 | 0 | 0 | — | — |
| P2.8 | W2 | — | — | 0 | 1 | 0 | 0 | 0.460498 s, 108.578026 MiB/s | — |
| P2.8 | W3 | 0.009833 / 0.047709 / 0.107500 | 0.301333 / 0.501917 / 0.594625 | 0 | 9 | 0 | 0 | 10438400 B | 0 / 0 |
| P2.8 | W4 | 0.009209 / 0.051500 / 0.694459 | 0.298916 / 0.525875 / 5.322584 | 0 | 10 | 0 | 0 | 10483200 B | 431 / 431 |
| P2.9 | W1 | 0.006291 / 0.019791 / 0.149625 | 0.726291 / 1.286875 / 1.679792 | 0 | 1 | 0 | 0 | — | — |
| P2.9 | W2 | — | — | 0 | 1 | 0 | 0 | 0.353773 s, 141.333500 MiB/s | — |
| P2.9 | W3 | 0.007791 / 0.050042 / 0.195792 | 0.297625 / 0.530666 / 0.765000 | 0 | 9 | 0 | 0 | 10144000 B | 0 / 0 |
| P2.9 | W4 | 0.008083 / 0.050833 / 0.106417 | 0.304333 / 0.548459 / 0.807875 | 0 | 8 | 0 | 0 | 10419200 B | 431 / 431 |
| P2.10 | W1 | 0.006042 / 0.023250 / 0.159625 | 0.731959 / 1.295541 / 1.588750 | 0 | 1 | 0 | 0 | — | — |
| P2.10 | W2 | — | — | 0 | 1 | 0 | 0 | 0.388776 s, 128.608610 MiB/s | — |
| P2.10 | W3 | 0.008334 / 0.051833 / 0.164833 | 0.299333 / 0.505125 / 0.682917 | 0 | 9 | 0 | 0 | 10195200 B | 0 / 0 |
| P2.10 | W4 | 0.009584 / 0.043000 / 0.100125 | 0.307000 / 0.535875 / 0.860458 | 0 | 9 | 0 | 0 | 10566400 B | 436 / 436 |

The first five runs overlapped builds or tests on the same machine. P2.2 and P2.3 overlapped app suites and also showed sharply lower W2 throughput. P2.4 and P2.5 each had one resync in W2, invalidating output metadata attribution for those two bursts. The burst uses raw input to start output and sends no typed frames. No typing window resynced. All four streams advanced in each contended window, every busy input was consumed, and every window reported zero observation RPCs and zero errors.

P2.6 and P2.7 ran consecutively after the full suite with no other Cargo jobs active at the start. Both passed all four windows with zero resyncs, observation RPCs and output metadata RPCs. Quiet caller p99 fell from 1.211–2.839 ms in Phase 0 and 1.185–2.423 ms in Phase 1 to 0.019–0.025 ms, with a maximum of 0.131 ms. Quiet echo p99 was 1.287 and 1.281 ms, below the fastest Phase 0 run of 1.416 ms. W3 and W4 p99 and the W4 maxima were below both Phase 0 runs. W3 maxima were 0.678 and 0.839 ms against 0.808 and 0.971 ms in Phase 0. The caller still synchronizes with the local mirror for selection clearing and with the socket writer queue. It waits for no daemon reply.

P2.8–P2.10 repeated the benchmark after moving oversized frame rejection ahead of the payload copy. Another Cargo process was active on the host. All three runs had zero observation RPCs, output metadata RPCs, errors and resyncs. P2.8 had isolated high maxima in W1 and W4, including a W4 echo maximum of 5.323 ms despite p99 of 0.526 ms. P2.9 and P2.10 had W4 echo maxima of 0.808 and 0.860 ms, both below the Phase 0 range. Across the three runs, quiet call p99 was 0.020–0.029 ms and quiet echo p99 was 1.287–1.303 ms.

### Phase 3 decision

Skip Phase 3. In a separate diagnostic run, the connection reader’s frame arrival time and temporary monotonic timestamps in `desktop_typed_input` separated session lookup and locking, `model.observe_input`, and enqueue under `terminal_control`. The first interval includes the session mutex inside `session_state` for the `key_only` check, plus the subsequent explicit state lock. Enqueue includes another session lookup and lock. Either interval can wait for `handle_output` to finish `feed_output`. The observation interval includes the model actor round trip and any synchronous publication. The probe wrote the timestamps after dropping control and was removed before the final runs.

| Diagnostic workload | Frames | Session lookup and lock (µs) | Observe (µs) | Enqueue (µs) |
| --- | ---: | --- | --- | --- |
| W3 quiet | 2,000 | 44.542 / 173.750 / 213.042 | 61.667 / 103.584 / 213.791 | 1.625 / 8.125 / 80.708 |
| W4 quiet | 2,000 | 36.042 / 176.000 / 231.500 | 62.542 / 93.333 / 153.000 | 1.625 / 9.625 / 73.333 |
| W4 busy | 457 | 0.375 / 256.625 / 331.166 | 69.666 / 105.625 / 113.791 | 2.750 / 261.375 / 395.917 |

The diagnostic table shows p50 / p99 / max. Quiet echo p99 / max was 0.509208 / 0.658375 ms in W3 and 0.552834 / 0.747250 ms in W4. Of the 2,000 W4 quiet frames, 160 reached the reader before the preceding busy observation finished. The remaining overlap with that observation was at most 104.125 µs, compared with up to 275.417 µs during session lookup and locking and 288.666 µs during enqueue. The busy actor contributed a measurable short wait. Its maximum was below the quiet actor’s maximum in both windows, and the W4 echo tail remained below the Phase 0 W4 range. These results do not justify moving observation to a separate per-session queue with new handover, reset and delivery ordering rules.

### Phase 2 automated checks on macOS

All 14 workspace benchmark targets compiled. The five-crate run passed with 6,040 tests and four ignored, including all 237 CLI goldens. Both Clippy passes, formatting and `git diff --check` passed. The 17 selected tests each passed 20 nextest iterations. The socket rejection test also passed in the optimized benchmark profile.

The first isolated daemon test used a shell-only close request on an agent fixture during cleanup. After switching cleanup to the isolated daemon’s existing shutdown path, the test passed alone, throughout the stress run and in the full suite.

```sh
cargo bench --locked --workspace --no-run --features runner-app/test-support,runner-terminal/test-support
make fmt-check
make clippy
cargo nextest run --locked -p runner-core -p runner-terminal -p runner-daemon -p runner-cli -p runner-app --stress-count 20 --test-threads 4 -E 'test(typed_input) | test(only_observes_active_ime) | test(failed_composition_clear_retries_without_output) | test(composition_started_before_takeover) | test(blocking_worker_starting_after_expiry) | test(late_completed_reply_after_deadline) | test(eight_stalled_requests_time_out_free_slots)'
RUST_TEST_THREADS=4 cargo test --locked -p runner-core -p runner-terminal -p runner-daemon -p runner-cli -p runner-app --no-fail-fast
git diff --check
```

After review, all 281 core tests, three optimized typed-input tests, both Clippy passes and 20 more iterations of the 17 selected tests passed. The daemon process test now allows 20 seconds for the Windows fixture to clear the 10-second startup grace and the subsequent readiness poll. In a separate macOS check, temporarily omitting the Unix fixture’s idle OSC exercised this fallback and the test passed in 12.18 seconds. The Unix fixture retains its idle OSC.

## Windows

Pending a Windows host for named-pipe benchmarks and live checks. Windows CI compilation alone cannot establish latency or RPC counts.
