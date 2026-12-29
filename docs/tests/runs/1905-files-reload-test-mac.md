# #1905 · Find results after a Files reload on macOS

## 2026-12-29 · Reproduction

The original test on `95339a9ff` passed 20 of 20 nextest stress iterations on macOS 26.6.2 arm64. To reproduce the [Linux ARM64 failure](https://github.com/yicheng47/runner/actions/runs/52320489480/job/161813896078), I temporarily kept the search paused until the real watcher delivered the change from writing the fixture.

The simulated reply put wide text starting with `汉` into read 1. The watcher triggered read 2, which restored the ASCII file containing `needle`. Releasing the search then produced `1 of 1` and failed the `No results` assertion. I removed the diagnostic before applying the fix.

## Validation

The test now stops real watches before writing the fixture. It still checks the scroll to byte 601 and verifies that stepping and drawing during the paused search leave no highlights, count or selection. It waits for the replacement search to show `No results`. The fix only changes this test, so there is no live app check.

- `cargo nextest run --locked -p runner-app --stress-count 20 -E 'test(a_reload_drops_find_results_for_the_old_text_before_they_draw_or_step)'` passed 20 of 20 iterations.
- `cargo test --locked -p runner-app` passed 2,499 tests with four ignored. The macOS linker warned that the test binary's `__eh_frame` section exceeded the compact unwind table limit.
- `cargo fmt --all --check` passed.
- `cargo clippy --locked --workspace --all-targets -- -D warnings` and `cargo clippy --locked -p runner-app --features updater --all-targets -- -D warnings` passed.
