# #1956 — Split terminal internals into private modules

Use the prepared branch `refactor/1956-terminal-modules` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1956-terminal-modules` from `origin/main` commit `b23e947f246f6b9a116b266154c04ce3be765478`. Read [#1956](https://github.com/yicheng47/runner/issues/1956), section 7 and the verification table of the [approved #1949 spec](../../features/1949-architecture-boundaries.md). Limit changes to this child issue. The operator coordinates the other four crews.

## Outcome

Keep this strictly mechanical. In `crates/runner-terminal/src/terminal.rs`, move the push mailbox and bounded RPC pool into cohesive private children first, followed by mirror actor internals and bridge attachment state. Work in small buildable steps. Use the existing `terminal/` hierarchy and keep public names, visibility and import paths stable. Preserve dependencies, the model, worker and actor ownership, single-thread VT access, FFI, queue limits, lock scope, synchronization, timers, capture and destruction order. Keep `drop_pool` declared after `sessions` and queued closures dropped outside the pool mutex. Avoid unrelated format churn, additional abstractions and behavior changes. Stop and report any slice requiring a change to concurrency, runtime behavior or ownership.

## Checks

Review the moved code against its original definitions, especially field order, module visibility and test-only paths. Verify fixture/golden coverage and attachment, resync, shutdown, drop and queue races. Run `cargo test --locked -p runner-terminal`, `cargo check --workspace --locked` for downstream import compatibility, relevant Clippy and formatting. Do not weaken tests, refresh goldens, or claim live coverage. The mechanical move requires no live QA if these boundaries hold. If it ceases to be mechanical, report the exact reason before expanding scope.

## Coordination and delivery

Before testing, name the affected behavior, selected checks and reasons. Follow [Test Scope](../../../AGENTS.md#test-scope), including 20 filtered nextest stress runs for qualifying tests. Keep assertions and goldens intact. Report failures and any blocked cases accurately.

Five crews share this Mac. Keep Cargo targets local to this worktree and use `CARGO_BUILD_JOBS=4` for local builds to limit concurrent load. Prefix heavy test suites and stress runs with `/usr/bin/lockf -k /tmp/runner-1949-tests.lock` so only one runs at a time. Release between commands and before live QA.

Jason approved the neon duo for #1956. Coder may commit and push this branch and open a non-draft PR against `main` after clean independent review. Follow the crew handoffs, fold the preparation commit into implementation and drive CI green. Use `Fixes #1956` when complete. Include `Refs #1949`. Have the reviewer verify the final head and record review on GitHub. Report the PR, reviewed SHA, checks, evidence and any concerns via Runner. Stop before merge. The operator handles merge gates and cleanup.
