# #1954 — Group UI state with its existing owners

Use the prepared branch `refactor/1954-owned-ui-state` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1954-owned-ui-state` from `origin/main` commit `b23e947f246f6b9a116b266154c04ce3be765478`. Read [#1954](https://github.com/yicheng47/runner/issues/1954), section 5 and the verification table of the [approved #1949 spec](../../features/1949-architecture-boundaries.md). Limit changes to this child issue. The operator coordinates the other four crews.

## Outcome

Use this one mission for a series of separate PRs in the order below, one domain at a time. Start now on item 1. After each green PR, report the covered domain and the next one and yield for the operator to merge and send the next handoff. Keep this mission, worktree and local branch in place until the series is complete. Do not stack unmerged changes. Avoid parallel changes to overlapping files. Retain existing entities, render and hit-test trees, notifications, observers, focus, subscriptions, task lifetimes and timer semantics. Use plain Rust within existing owners. No new global state or change to current behavior.

1. Place worktree desired keys, in-flight jobs, reruns and watch state with the existing scheduler. Keep four jobs total and one per storage domain. Distinguish watches pinned to the connection from Checkout desired-key checks and AutoBase path caching. Characterize delayed completions with deterministic gates across removal and re-addition or branch change, including intermediate and final state. #1960 tracks suspected baseline defects.
2. Keep remote-device generations and shared epoch, clear-sequence and minimum-revision atomics with their transitions. Preserve sharing with background tasks and separation from persisted settings. Check a result arriving after revoke, clear and reconnect.
3. Scope NativeRoot changes to per-window navigation and restore state. Preserve existing PaneState, TabSet, LauncherState and cross-window coordination in AppStore. Test host, tab and route changes with a pending result.
4. Keep ChatLauncher project, cwd, checkout and new-worktree decisions near their validation generations. Test host/project switches during validation. Preserve GPUI inputs and pending-tab reservations.
5. Preserve local `rails_by_mission` and remote `RemoteMission::presentations` restoration, including host drawer state. Test A → B → A for rail selection, focus, pending shell starts and resize state. Leave feed ownership with #1951. Keep pane controls and drop handling with #1952.

## Checks

Run affected tests, `cargo test -p runner-app`, workspace Clippy and formatting. Review ownership and reset rules per change. For affected wiring, use WS-WT-05 for watch identity, REMOTE-PAIR-07 for device revocation, WS-WINDOW-01 and REMOTE-WIN-01 for isolation, WS-CREATE-09 for launcher scope and MIS-LIFE-02 and REMOTE-MIS-03 for mission state. Keep product work #1839, #1840 and #1895 separate.

## Coordination and delivery

Before testing, name the affected behavior, selected checks and reasons. Follow [Test Scope](../../../AGENTS.md#test-scope), including 20 filtered nextest stress runs for qualifying tests. Keep assertions and goldens intact. Report failures and any blocked cases accurately.

Five crews share this Mac. Keep Cargo targets local to this worktree and use `CARGO_BUILD_JOBS=4` for local builds to limit concurrent load. Prefix heavy test suites and stress runs with `/usr/bin/lockf -k /tmp/runner-1949-tests.lock` so only one runs at a time. Release between commands and before live QA.

QA waits for the reviewed candidate and takes `script/qa-lock` before app setup through cleanup. Use only owned development fixtures. Use the [isolated two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for remote checks. Record selected live checks under `docs/tests/runs/` as `1954-owned-ui-state-mac.md`. Append results for subsequent domains. For mechanical slices the reviewer can explicitly document why no live checks are needed. No full smoke.

Jason approved the neon trio for #1954. Coder may commit and push this branch and open a non-draft PR for each domain against `main` after clean independent review and required live QA. Follow the crew handoffs, fold the preparation commit into implementation and drive CI green. Use `Refs #1954` in intermediate PRs and `Fixes #1954` only on the final one. Include `Refs #1949`. Have the reviewer verify the final head and record review on GitHub. Report the PR, reviewed SHA, checks, evidence and any concerns via Runner. Stop before merge. The operator handles merge gates and cleanup.
