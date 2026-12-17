# Overlapping writes and LAN upgrades

Local validation ran on macOS 26.6.2 arm64 on 2026-12-17 with Rust 1.100.1 and nextest 0.9.148. The change is confined to the daemon test fixture. No app QA was needed.

## Reproduction

The [mission brief](../../impls/briefs/lan-overlapping-writes-timeout.md) lists the Windows shard 3 and Linux arm64 and x86_64 timeouts. Each first attempt hit 300 seconds and its retry passed in 56–57 ms. Those logs do not identify the stalled line.

The original test at `924e433d` passed 100/100 local iterations. In ten further traced passes, the last write had expired and the LAN dial had begun at 30 seconds. The test then advanced another two seconds, the entire LAN handshake budget. Holding the existing direct-open gate across that step and releasing it at 32 seconds reproduced the hang. The route reported `timed_out`, then the test waited for LAN before releasing the scripted host. The host's `spawn_blocking` worker was waiting on that release and inhibited Tokio's automatic time advance. Neither the five-second connection wait nor the probe retry could fire. A temporary local nextest cutoff terminated that run at 5.003 seconds.

The fixed test holds the dial until it observes the last write's timeout, stops advancing at 30 seconds and lets the connection wait run on real time. In the two-write case, a serialized Catalog response confirms the late reply passed through the client before the test checks that Fork still prevents the upgrade.

## Failure paths

Temporary fault injections exercised teardown on the patched test. Each run failed as intended and exited without nextest termination. The test owns the release senders, so unwinding disconnects the blocked receivers even when a request task fails before it reaches the host.

| Injected condition | Observed result |
| --- | --- |
| Cancel the second write while the first host worker is held | The entry wait reported `JoinError::Cancelled` in 0.079 s. |
| Keep the dial gate closed after the final write expires | The existing five-second connection wait failed in 5.114 s. |
| Unwind with both Catalog and Feed held | The injected assertion failed in 0.126 s with no secondary worker panic. |

## Local checks

The scoped run passed all 55 tests. It covered all 52 LAN route tests, the other Feed gate user, request expiry and unmatched replies, and the classification of pending writes. After removing the fault injections, the test source matched the scoped run byte for byte.

Both affected tests passed 100/100 stress iterations each, with no retries. Formatting, daemon Clippy and `git diff --check` passed.

```sh
cargo test --locked -p runner-daemon --lib -- remote::client::tests::lan_route_tests:: unfollow_under_feed_saturation_releases_the_client_route_for_idle_close a_request_timeout_fails_alone_and_late_or_unmatched_overviews_are_dropped pending_write_classification_and_enqueue_rules_guard_route_upgrades
cargo nextest run --locked -p runner-daemon --lib --stress-count 100 -E 'test(overlapping_writes_block_upgrade_until_last_settles_while_reads_allow_upgrade) | test(unfollow_under_feed_saturation_releases_the_client_route_for_idle_close)'
cargo fmt --all --check
cargo clippy --locked -p runner-daemon --all-targets -- -D warnings
git diff --check
```

Windows and Linux were not run locally. The pull request checks cover those platforms.
