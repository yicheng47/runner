# #1535 — Coalesce remote terminal wakes and stop redundant latency re-renders

## Starting point

- **Issue:** [#1535](https://github.com/yicheng47/runner/issues/1535) (`bug(remote): remote terminal wakes and 5 s latency pings trigger full NativeRoot re-renders and Overview clones`)
- **Branch:** `fix/1535-remote-wake-latency-churn`
- **Worktree:** `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1535-remote-wake-latency-churn`
- **Base revision:** `origin/main` at `db880a85`
- **Isolation:** keep the root checkout on `main`; use this worktree's own `target/` (no shared `CARGO_TARGET_DIR`). Sibling worktrees `.worktrees/fix-1512-nonblocking-resume-on-launch` (active mission `01M8T9HVXDQ0XTNBYZEPW39RB2`) and `.worktrees/preview` exist on disk; do not touch them or assume unmerged changes landed. Serialize heavy tests and live QA through `script/qa-lock`.

## Problem and outcome

Two hot paths in `crates/runner-app/src/surfaces/remote_client/` over-notify `NativeRoot`, defeating `CachedRegion<NativeRoot>` caching:

1. **Per-chunk remote wakes bust caches and clone `Overview`:** unlike local terminals (`AppStore::new` in `app_store.rs`, which coalesce wakes over 4 ms, emit `terminal_updates`, and only call `cx.notify()` when `(title, live_cwd, control)` changes), `RemoteClient::visit_computer` (`workspace/mod.rs`) has no wake coalescing and unconditionally calls `reconcile_auto_take(cx)` (cloning the full `Overview` in `workspace/sync.rs`) and `NativeRoot::cx.notify()` on every chunk.
2. **5 s `remote/latency` pings run full `sync_remote_state` across windows:** `ClientState::new`'s `response_task` (`model.rs`) notifies unconditionally on every `Update`, including steady-state `remote/latency` ticks (every ~2.5 s across two online hosts via `attention_follows`). That wakes `RemoteClient`'s observer (`mod.rs`) in every window and rebuilds sidebar/workspace/palette state even when nothing displayed changed or the ping belongs to another host.

Intended outcome:

- Remote terminal wakes coalesce over 4 ms matching `AppStore::new`, emit `terminal_updates` for affected panes so `TerminalViewport`/`Find` stay live, avoid cloning `Overview` in `reconcile_auto_take`, and only notify `NativeRoot` when `(title, live_cwd, control)` or auto-take/control state changes.
- Steady-state `remote/latency` ticks do not trigger `sync_remote_state` or `NativeRoot`/`CachedRegion` invalidation in unaffected windows, while preserving live latency display in `picker.rs`, `slow_links` flips (`>= 200` / `< 180` ms), and all non-`apply()` `ClientState` notifications (`reconcile_session_overview`, `front_page_access` discovery, `poll_usage`, `refresh`).

## Read first

- `crates/runner-app/src/app_store.rs` (`AppStore::new` 4 ms `wake_task`, `terminal_labels`, `terminal_updates`)
- `crates/runner-app/src/surfaces/remote_client/workspace/mod.rs` (`RemotePane`, `visit_computer` `wakes`, `visible_sessions`)
- `crates/runner-app/src/surfaces/remote_client/workspace/sync.rs` (`sync_remote_state`, `reconcile_auto_take`)
- `crates/runner-app/src/surfaces/remote_client/model.rs` (`ClientState::new` `response_task`, `apply`, `"remote/latency"`, `latency`, `slow`)
- `crates/runner-app/src/surfaces/remote_client/mod.rs` (`RemoteClient::new` observer) and `picker.rs` (only UI reader of `clients.latency`)
- `crates/runner-app/src/surfaces/render_cache.rs` and `crates/runner-app/src/surfaces/remote_client/tests.rs` (latency + `free_remote_terminal_auto_takes_…`)

## Deliverables and boundaries

1. **Coalesced remote wakes + zero-clone `reconcile_auto_take` (`workspace/mod.rs`, `workspace/sync.rs`):** batch `wakes` over 4 ms (`BTreeSet`), emit `terminal_updates` per pane, borrow `overviews.get(&remote.computer.id)` instead of cloning `Overview` in `reconcile_auto_take`, and notify `NativeRoot` only when `(title, live_cwd, control)` or control/auto-take state changes (keep initial uncontrolled panes and controller-release auto-take working reliably).
2. **Scoped `remote/latency` updates (`model.rs`, `mod.rs`, `picker.rs` as needed):** stop steady-state `remote/latency` pings from running `sync_remote_state` / `NativeRoot` invalidation across windows. Keep all non-`apply()` `ClientState` notifications intact, keep `slow_links` threshold flips updating the viewed host, and keep `picker.rs` latency readings fresh when open.
3. **Automated tests:** add non-racy tests verifying (a) burst remote terminal output with unchanged `(title, live_cwd, control)` emits `terminal_updates` without notifying `NativeRoot`, while title/cwd/control changes and auto-take still update/notify, and (b) steady-state `remote/latency` ticks (same-host and other-host) skip `sync_remote_state` / `NativeRoot` notification when `slow_links` is unchanged, while `slow_links` transitions and open-picker updates still fire. Stress-loop new/modified async tests 20× via `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'`.
4. **Non-goals:** no daemon, relay, protocol, or UI design/copy changes; keep this strictly `frontend-only` inside `crates/runner-app/`.

## Validation and handoffs

- **`@coder`:** run `cargo test -p runner-app --lib remote_client`, `cargo test -p runner-app --lib mission_workspace::remote_tests`, `cargo test -p runner-app --lib sidebar::tests`, 20× nextest stress loop on new/modified async remote tests, `make clippy`, `cargo fmt --all -- --check`, and `git diff --check`. Do not launch the dev app. Hand off candidate SHA and stress-loop counts to `@reviewer`.
- **`@reviewer`:** check GPUI `Entity` notification/observer boundaries, `CachedRegion<NativeRoot>` invariants, auto-take edge cases (initial attach, release/reclaim, held-elsewhere), `remote/latency` vs `slow_links`/picker, non-`apply()` notifications, and non-racy `h.wait(...)` tests. Name candidate SHA and live checks on clean review; add `reviewed` and post the reviewed SHA on the PR.
- **`@qa`:** after clean review, acquire `script/qa-lock` (`script/qa-lock acquire --timeout 540`) and run targeted macOS live checks on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) built from this worktree (never touch installed Runner or pre-existing user `runner-dev` sessions):
  1. **Remote streaming & chrome updates:** open a remote terminal pane on the host, stream continuous output, verify smooth rendering, title/cwd updates, and interactive typing/auto-take without dropped control or stale chrome.
  2. **Latency & picker liveness:** keep the remote window open past multiple 5 s latency ticks (>15 s), open the computer picker and verify latency ms displays cleanly, and verify reconnect/switch back to local works cleanly.
  3. Record commands, observations, screenshots, and macOS-only live scope in `docs/tests/runs/1535-remote-wake-latency-churn-mac.md`. Stop both private-`HOME` daemons cleanly, remove `/tmp` fixtures, and release `script/qa-lock`.

## Authorization

Approved crew: **neon trio** (3 agents: Antigravity coder, Codex reviewer, Codex qa). After clean review and clean macOS live QA, the crew may commit and push `fix/1535-remote-wake-latency-churn` (folding this brief into the implementation commit), open a PR against `main` (`Fixes #1535`, labels `frontend-only`, `risk-medium`, `reviewed`; keep `needs-live-test` only if a selected macOS check fails/blocks, otherwise omit and disclose macOS live QA + Windows/Linux CI coverage in the PR body), and drive CI green. Do not merge.
