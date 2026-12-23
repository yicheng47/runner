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

## Windows

Pending a Windows host for named-pipe benchmarks and live checks. Windows CI compilation alone cannot establish latency or RPC counts.
