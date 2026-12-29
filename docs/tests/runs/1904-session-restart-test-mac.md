# #1904 · Write admission across a chat restart on macOS

## 2026-12-29 · Reproduction

On macOS 26.6.2 arm64, the original test on `95339a9ff` passed 20 of 20 nextest stress iterations. To reproduce the [Windows failure](https://github.com/yicheng47/runner/actions/runs/52320489480/job/161813896137), I temporarily made the controlled runtime's stop path join the output forwarder before removing the handle.

With that ordering, the forwarder pruned the empty session state and the original test failed with `is no longer live`. After the fixture waited for output from the first process, the same ordering retained the state. The test resolved a live replacement with a different start time, rejected both stale inputs as `restarted` and recorded zero writes.

## Validation

I removed the temporary scheduling change before running these checks. The change only affects a test fixture and its assertions, so there is no live app check.

- `cargo nextest run --locked -p runner-daemon --stress-count 20 -E 'test(write_admission_races_recheck_controller_process_paste_mode_composition_and_delivery_gate)'` passed 20 of 20 iterations.
- `cargo test --locked -p runner-daemon --lib ops::session::pane_io::tests` passed all 26 tests.
- `cargo fmt --all --check` passed.
- `cargo clippy --locked -p runner-daemon --all-targets -- -D warnings` passed.
