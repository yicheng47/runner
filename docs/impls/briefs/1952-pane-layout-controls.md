# #1952 — Share pane controls and drop geometry

Use the prepared branch `refactor/1952-pane-layout-controls` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1952-pane-layout-controls` from `origin/main` commit `b23e947f246f6b9a116b266154c04ce3be765478`. Read [#1952](https://github.com/yicheng47/runner/issues/1952), section 3 and the verification table of the [approved #1949 spec](../../features/1949-architecture-boundaries.md). Limit changes to this child issue. The operator coordinates the other four crews.

## Outcome

Preserve the focused-pane design that landed in #1964 for #1947. Read [the current design](../../features/1947-focused-pane-actions.md), its regression cases and tests first. In a split only the focused pane renders layout actions. No hover reveal or hidden hit targets. Preserve inactive layout reservation and menu teardown, stable status geometry, Stop/Resume availability, macOS insets, chrome and keyboard focus.

In the panes module under `crates/runner-app/src/surfaces/panes`, characterize the session and Files headers, then share matching split/maximize/restore/close button construction and drop geometry. Keep capability and action differences explicit. Preserve element IDs, tooltip bindings, hit areas, close confirmation, terminal file drops, Files dirty state, split focus, passive and locked behavior, and two-column/narrow/document-only Files headers including both viewer hooks. Keep lifecycle controls with each header. Avoid a new view hierarchy or a redesign.

Exercise the real drop entry point in `crates/runner-app/src/surfaces/chat/layout.rs` with different active local and remote tab IDs. Characterize passive session versus Files drag in both directions. #1957 and #1958 are separate suspected pre-existing problems. Preserve current behavior in this refactor. If a failure appears, compare with baseline, report reproducible evidence and distinguish a regression from existing behavior before deciding scope.

## Checks

Test button availability, pane identity and focus, self/invalid/cancelled moves, preview geometry, pending writes and lock guards with existing selectors. Run affected tests, `cargo test -p runner-app`, `make clippy` and formatting. QA checks the affected portions of WS-PANE-01, WS-PANE-02, WS-PANE-03, WS-PANE-05 and WS-PANE-07 for split, focus by keyboard and pointer, actual drag, cancel, guarded close and maximize/restore. Use the [real-cursor drag procedure](../../tests/full-smoke-test.md#drags-and-resizes). Check Files header placement and state with WS-FILES-07, WS-FILES-13 and WS-CHANGES-13. Verify a passive mixed tab, REMOTE-WS-01 locks and an unlocked remote split drag separately. Compare with #1947 for inactive controls, menu dismissal, Stop/Resume and status geometry.

## Coordination and delivery

Before testing, name the affected behavior, selected checks and reasons. Follow [Test Scope](../../../AGENTS.md#test-scope), including 20 filtered nextest stress runs for qualifying tests. Keep assertions and goldens intact. Report failures and any blocked cases accurately.

Five crews share this Mac. Keep Cargo targets local to this worktree and use `CARGO_BUILD_JOBS=4` for local builds to limit concurrent load. Prefix heavy test suites and stress runs with `/usr/bin/lockf -k /tmp/runner-1949-tests.lock` so only one runs at a time. Release between commands and before live QA.

QA waits for the reviewed candidate and takes `script/qa-lock` before app setup through cleanup. Use only owned development fixtures. Use the [isolated two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for remote checks. Record selected live checks under `docs/tests/runs/` as `1952-pane-layout-controls-mac.md`. No full smoke.

Jason approved the neon trio for #1952. Coder may commit and push this branch and open a non-draft PR against `main` after clean independent review and required live QA. Follow the crew handoffs, fold the preparation commit into implementation and drive CI green. Use `Fixes #1952` when complete. Include `Refs #1949`. Have the reviewer verify the final head and record review on GitHub. Report the PR, reviewed SHA, checks, evidence and any concerns via Runner. Stop before merge. The operator handles merge gates and cleanup.
