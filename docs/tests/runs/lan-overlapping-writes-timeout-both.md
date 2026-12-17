# Eight flaky Runner tests

Local validation ran on macOS 26.6.2 arm64 on 2026-12-17 with Rust 1.100.1 and nextest 0.9.148. Jason expanded the original LAN fix to the [eight cases in the audit](../../impls/briefs/lan-overlapping-writes-timeout.md). All seven additional tests passed once unchanged locally. Only test code changed, so no live app QA was needed.

## Overlapping writes and LAN upgrades

The [mission brief](../../impls/briefs/lan-overlapping-writes-timeout.md) lists the Windows shard 3 and Linux arm64 and x86_64 timeouts. Each first attempt hit 300 seconds and its retry passed in 56–57 ms. Those logs do not identify the stalled line.

The original test at `924e433d` passed 100/100 local iterations. In ten further traced passes, the last write had expired and the LAN dial had begun at 30 seconds. The test then advanced another two seconds, the entire LAN handshake budget. Holding the existing direct-open gate across that step and releasing it at 32 seconds reproduced the hang. The route reported `timed_out`, then the test waited for LAN before releasing the scripted host. The host's `spawn_blocking` worker was waiting on that release and inhibited Tokio's automatic time advance. Neither the five-second connection wait nor the probe retry could fire. A temporary local nextest cutoff terminated that run at 5.003 seconds.

The fixed test holds the dial until it observes the last write's timeout, stops advancing at 30 seconds and lets the connection wait run on real time. In the two-write case, a serialized Catalog response confirms the late reply passed through the client before the test checks that Fork still prevents the upgrade.

### Failure paths

Temporary fault injections exercised teardown on the patched test. Each run failed as intended and exited without nextest termination. The test owns the release senders, so unwinding disconnects the blocked receivers even when a request task fails before it reaches the host.

| Injected condition | Observed result |
| --- | --- |
| Cancel the second write while the first host worker is held | The entry wait reported `JoinError::Cancelled` in 0.079 s. |
| Keep the dial gate closed after the final write expires | The existing five-second connection wait failed in 5.114 s. |
| Unwind with both Catalog and Feed held | The injected assertion failed in 0.126 s with no secondary worker panic. |

### Local checks

The scoped run passed all 55 tests. It covered all 52 LAN route tests, the other Feed gate user, request expiry and unmatched replies, and the classification of pending writes. After removing the fault injections, the test source matched the scoped run byte for byte.

Both affected tests passed 100/100 stress iterations each, with no retries. Formatting, daemon Clippy and `git diff --check` passed.

```sh
cargo test --locked -p runner-daemon --lib -- remote::client::tests::lan_route_tests:: unfollow_under_feed_saturation_releases_the_client_route_for_idle_close a_request_timeout_fails_alone_and_late_or_unmatched_overviews_are_dropped pending_write_classification_and_enqueue_rules_guard_route_upgrades
cargo nextest run --locked -p runner-daemon --lib --stress-count 100 -E 'test(overlapping_writes_block_upgrade_until_last_settles_while_reads_allow_upgrade) | test(unfollow_under_feed_saturation_releases_the_client_route_for_idle_close)'
cargo fmt --all --check
cargo clippy --locked -p runner-daemon --all-targets -- -D warnings
git diff --check
```

## Terminal mirrors

The Kitty owner test saw `inner-title` after image delivery and output on a second socket. Neither ensures that the owner's metadata RPC has finished. The shell test flushed the model and its own mirror while a separate bridge still showed an empty title. The update dialog drained GPUI before the terminal actor had applied its cursor setting.

The owner now waits for its restored title alongside the image and second socket text. The shell test waits for the bridge title and wake before checking the exact count and persistence. The dialog flushes the mirror's command queue before each cursor check. All three passed 20/20 filtered nextest iterations each. The macOS linker warned about compact unwind table size when building the app tests.

Windows and Linux were not run locally. The pull request checks cover those platforms.

## Deferred upgrade backoff

A controlled run held the direct dial open after the 120-second backoff expired. The third dial had started at 120 seconds. Advancing to 122 before releasing the dial consumed the entire handshake budget and reproduced the connection timeout in 0.094 s. The hosted failure did not identify the subcase.

The test now advances to 118 seconds and lets the paused timer reach the probe naturally during the existing connection wait. It checks that the full 120 seconds elapsed and retains the exact dial counts before and after the upgrade. The deferred-upgrade test passed 30/30 filtered nextest stress iterations without a retry.

## Telemetry retry

The loopback server can finish writing its second response while the scheduler is still handling it. An extra wake during cooldown reproduced the Windows assertion in 0.458 s. Both requests arrived in full, but the skipped cycle had already raised the completed cycle count to two, so the test read SQLite before the retry committed.

The test now waits for the cycle handling that response to finish, still requiring at least two completed cycles, then verifies the stored timestamp. The server uses the same request-body reader as the other telemetry tests to handle split TCP writes and propagates write and worker failures. The extra wake passed with the fix. After removing the injected wake, all 21 telemetry tests passed 20/20 stress iterations each, including the shared mock server cases.

## Large Kitty uploads

The macOS log records a 20-second marker timeout after 24.171 s overall. It does not identify the missing marker. A local trace showed the 50,309,850-byte inline command reached the daemon in 164 ms while the owner's output sequence was still 8 of 56. The marker appeared at 4.93 s. The fixture rebuilt the visible lines 1,830 times during that upload, spending 264 ms on those reads alone.

The test now uses the live viewer's wake notification and checks the output sequence before looking for the marker. It encodes inline data directly into the command and releases the command after submission, avoiding a duplicate base64 string and retaining less memory while decoding. Failure output includes the missing marker and sequence. The 20-second upload and five-second over-limit bounds, payloads, chunk boundaries, pixel checks and original-image checks are unchanged. The trace identifies avoidable work under load, but cannot establish the exact source of delay on that hosted machine.

The upload case passed 20/20 filtered nextest stress iterations in 177.883 s total, with no retries.

## Narrow side panel

The Windows run timed out after 300.087 s. Its last message was Git's line-ending warning for `lib.rs`. A passing macOS trace printed the same two window-layout messages before setup and no further layout messages. The hosted log cannot distinguish a blocked Git command from a later stall.

The trace did show the old tab predicate passing at 465 ms while the file read was still pending and there was no code view. The old wait checked its deadline only between full GPUI scheduler drains. A drain could keep consuming new work from the live services, and the action dispatcher also performed an unbounded drain.

The fixture now bounds each Git command and checks its exit status. It waits for the dirty repository and loaded code view before resizing. It dispatches through the same window action path and advances GPUI one task at a time while checking the layout, selection, visible bounds, tabs and focus. The original 15-second wait budget remains in place.

An exploratory extra check for a specific virtualized file row at 500 px timed out in 16.34 s. The passing original trace also lacked that row selector in the narrow layout. The final fixture checks the row in the initial wide layout and keeps all original narrow-tree bounds and focus assertions. A temporary Git shim stalled the fixture commit. The test failed at the expected command in 15.81 s and the child process exited. The unmodified Git run passed in 1.40 s.

The narrow-sheet test passed 20/20 filtered nextest stress iterations in 29.111 s, with no retries.

## Combined validation

The first two counts below summarize the December 17 CI audit by workflow attempt and platform. The last count is local macOS arm64 stress passes after each fix. All 250 affected-test executions passed on the first try. The same runs also exercised the other Feed gate user 100 times and the other 20 telemetry tests 20 times each.

| Test | Prior CI incidents that passed on retry | Prior CI incidents that failed twice | Local passes |
| --- | ---: | ---: | ---: |
| `overlapping_writes_block_upgrade_until_last_settles_while_reads_allow_upgrade` | 3 | 0 | 100 |
| `kitty_socket_owner_hidden_media_and_fresh_reattach` | 8 | 1 | 20 |
| `an_open_update_terminal_follows_terminal_settings_changes` | 6 | 1 | 20 |
| `deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline` | 6 | 0 | 30 |
| `shell_titles_keep_braille_without_persistence` | 3 | 1 | 20 |
| `scheduler_retries_after_failure_cooldown_without_relaunch` | 2 | 0 | 20 |
| `kitty_socket_large_inline_and_chunked_uploads_keep_prior_images` | 1 | 0 | 20 |
| `narrow_sheet_show_commands_reveal_visible_tool_bounds_and_preserve_open_tabs` | 1 | 0 | 20 |

```sh
cargo nextest run --locked -p runner-daemon --lib --stress-count 20 -E 'test(kitty_socket_owner_hidden_media_and_fresh_reattach) | test(shell_titles_keep_braille_without_persistence)'
cargo nextest run --locked -p runner-app --lib --stress-count 20 -E 'test(an_open_update_terminal_follows_terminal_settings_changes)'
cargo nextest run --locked -p runner-daemon --lib --stress-count 30 -E 'test(deferred_upgrade_rechecks_policy_cooldown_backoff_isolation_and_future_deadline)'
cargo nextest run --locked -p runner-daemon --lib --stress-count 20 -E 'test(telemetry::tests::)'
cargo nextest run --locked -p runner-daemon --lib --stress-count 20 -E 'test(kitty_socket_large_inline_and_chunked_uploads_keep_prior_images)'
cargo nextest run --locked -p runner-app --lib --stress-count 20 -E 'test(narrow_sheet_show_commands_reveal_visible_tool_bounds_and_preserve_open_tabs)'
```

The 100-iteration command appears in the overlapping writes section. The final combined run passed 79 daemon tests and both affected app tests. It covered the entire LAN route and telemetry modules, every changed helper's callers and both socket fixtures. Local suites ran sequentially. Scoped Clippy with warnings denied, formatting and the diff check all passed. See the PR for hosted platform results on the reviewed head. The two Unix socket tests compile only on Unix.

```sh
cargo test --locked -p runner-daemon --lib -- remote::client::tests::lan_route_tests:: unfollow_under_feed_saturation_releases_the_client_route_for_idle_close a_request_timeout_fails_alone_and_late_or_unmatched_overviews_are_dropped pending_write_classification_and_enqueue_rules_guard_route_upgrades telemetry::tests:: kitty_socket_owner_hidden_media_and_fresh_reattach shell_titles_keep_braille_without_persistence kitty_socket_large_inline_and_chunked_uploads_keep_prior_images
cargo test --locked -p runner-app --lib -- an_open_update_terminal_follows_terminal_settings_changes narrow_sheet_show_commands_reveal_visible_tool_bounds_and_preserve_open_tabs
cargo clippy --locked -p runner-daemon -p runner-app --all-targets -- -D warnings
cargo fmt --all --check
git diff --check 924e433d
```
