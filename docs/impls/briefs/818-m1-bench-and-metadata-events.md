# Brief: #818 M1 — Cross-platform terminal benchmark and event-driven metadata (PR A)

## Starting point

- **Issue & draft PR:** [#818](https://github.com/yicheng47/runner/issues/818) · [PR #1795](https://github.com/yicheng47/runner/pull/1795) (draft)
- **Branch:** `fix/818-non-blocking-terminal`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/fix-818-non-blocking-terminal` (root checkout stays on `main`; use this worktree's own `target/`, never a shared `CARGO_TARGET_DIR`)
- **Base commit:** `573dde2fc5b8a05a8d896de8e3a289392f1829eb` (on `origin/main` `082ba2be`)
- **Sibling worktrees (do not touch):** `feat-1545-devin-cli-runtime`, `feat-1741-ci-time`, `feat-wsl`, `fix-1679-remote-auto-take-recovery`, `fix-1705-island-rim-density`, `fix-1736-workspace-scans`, `preview`

## Problem & outcome

Streaming mirrors currently fire `terminal_metadata` RPCs on every output/resize slice solely because OSC 7 `live_cwd` has no change event, and `socket_terminal` only benchmarks one quiet Unix session without RPC work counts, caller-side `send_text()` timings, contended streaming, or Windows named pipes.

This mission delivers **PR A (Phases 0 and 1)** of the two-PR `#818` split: the cross-platform `socket_terminal` benchmark with macOS baselines, then event-driven OSC 7 `live_cwd_changed`, bounded failed-fetch retries, `"daemon/lagged"` reconciliation, zero output/resize metadata polling, and post-Phase-1 benchmark verification.

**Authoritative docs:** `docs/features/818-terminal-round-trips.md` (contract, benchmark criteria, live checks) and `docs/impls/818-terminal-round-trips.md` (tactical Phase 0/1 mechanics; wins on implementation detail).

## Read first

- `docs/features/818-terminal-round-trips.md` and `docs/impls/818-terminal-round-trips.md`
- `crates/runner-cli/benches/socket_terminal.rs`, `crates/runner-cli/Cargo.toml`, and `crates/runner-cli/tests/common/daemon.rs`
- `crates/runner-terminal/src/terminal/model.rs` (`TerminalHost`, `HostEffect`, `TerminalEffect::PwdChanged`)
- `crates/runner-daemon/src/session/manager/terminal.rs` (`Host`) and `crates/runner-daemon/src/session/manager/events.rs` (`terminal_metadata_changed`)
- `crates/runner-terminal/src/terminal.rs` (`MirrorShared`, `MetadataState`, `MirrorActor` deadlines/resync/drain, pull `start_frames`, `connect`, `reattach`, `TerminalBridge::handle_event`)

## Deliverables & boundaries

1. **Phase 0 commit — cross-platform `socket_terminal` bench + unchanged-`main` macOS baselines:**
   - Remove `#[cfg(unix)]`, add `"Win32_System_Console"` to Windows dev-dependencies in `crates/runner-cli/Cargo.toml`, and keep `cargo bench --locked -p runner-cli --bench socket_terminal` runnable with no extra features or production counters.
   - Add benchmark-local `CountingTransport` (single event path via `observe_terminals`, separate cancellable `subscribe()` health watcher flagging lag/input-error/early-exit, scoped `(session_id, window)` lifecycle vs. output `metadata_rpcs`, baseline `observe_input_rpcs`, and `resync_count` catching transport `Resync` frames plus post-setup reattaches).
   - Implement the four cross-platform `--bench-helper` modes (`echo`, `burst`, `stream`, `stream-echo`), all four workloads (quiet 10k echo with `call_*_ms` and `echo_*_ms`, 50 MiB burst, W3 contended 4-stream + quiet typing, W4 matched busy-session probe), and clean normal/panic teardown.
   - Run two back-to-back baseline passes on unchanged production code on macOS and record them in `docs/tests/runs/818-terminal-round-trips-both.md` (with host specs, OS build, commit SHA, and explicit pending-Windows note).
2. **Phase 1 commit — event-driven `live_cwd`, loss recovery, zero output/resize polling, and arch docs:**
   - Add `TerminalHost::live_cwd_changed(&self, _session_id: &str) {}` and `HostEffect::LiveCwdChanged` in `model.rs`; deduplicate `live_cwd` before sending `HostEffect::LiveCwdChanged`, and implement `Host::live_cwd_changed` in `session/manager/terminal.rs` calling `self.events.terminal_metadata_changed(id)`.
   - Remove `request_metadata_refresh(false)` from `MirrorActor::drain_mailbox_slice` and `mirror.refresh_metadata()` from `Output`/`Resized` in pull-fallback `start_frames`.
   - Reuse `MirrorActor` deadlines (`MAX_METADATA_RETRIES = 3`, backoff `50 ms`/`150 ms`/`500 ms`) with `max_failed_seq` across failed change fetches, `connect`, `reattach`, and push/pull `Resync`: preserve `meta_seq` on push `Resync` failure without calling `advance_metadata_barrier()`, clear retry only when `rpc_seq >= failed_seq`, reset `consecutive_failures = 0` on fresh non-retry triggers so later episodes still get 3 retries, and wake hidden mirrors via `(shared.waker)()` when push or pull `Resync` applies changed metadata.
   - Handle `"daemon/lagged"` in `TerminalBridge::handle_event` before `session_id` extraction: mark in-flight `attaching` entries `metadata_changed = true`, clone attached mirrors, drop `sessions`, and call `request_metadata_refresh(true)` on each.
   - Reconcile the four affected test fixtures (`control/tests.rs`, `remote_client/tests.rs`, `terminal/tests.rs` `recv-self-drop` and `Subcase B`) without weakening assertions, and add all Phase 1 unit tests in `docs/impls/818-terminal-round-trips.md` §1.3.
   - Update `docs/arch/arch.md` §5 (`5.1 Topology at a glance`), `docs/arch/process-model.md` (`Per-session workers and output`), and Active index in `docs/impls/README.md`.
   - Rerun `socket_terminal` on macOS after Phase 1 (`output_metadata_rpcs == 0` in clean steady-state windows, no `resync_count` regression) and append post-Phase-1 numbers to `docs/tests/runs/818-terminal-round-trips-both.md`.
3. **Explicit non-goals (M2 / PR B):** Do NOT touch Phase 2/3 typing, IME, or wire code (`ime.rs`, `wire.rs`, `Transport::typed_input`, `SocketTransport`, `ManagedTransport`, `daemon/server.rs`, `TerminalMirror::send_typed`), and do NOT edit `docs/guide/`.

## Validation & handoffs

- **Automated (`coder`):** Compile-check all benches (`cargo bench --locked --workspace --no-run --features runner-app/test-support,runner-terminal/test-support`), run before/after `socket_terminal`, `make verify` (or scoped `cargo test -p runner-core -p runner-terminal -p runner-daemon -p runner-cli -p runner-app` + `make clippy` + fmt check), `git diff --check`, and `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on every new/modified test waiting on real threads/timers/sockets/daemon services (report filters and counts).
- **Code review (`reviewer`):** Review commits before PR ready; confirm M1 scope, `max_failed_seq`/`consecutive_failures`/hidden-mirror wake/`"daemon/lagged"` locking, and benchmark attribution/teardown; apply `reviewed` on the final pushed head SHA with a PR comment naming the commit.
- **Live QA (`qa`):** After clean review, take `script/qa-lock acquire --timeout 540`, run PR A's two live checks (**Live cwd** and **Shell title**) in the dev app on macOS, record results + screenshot evidence in `docs/tests/runs/818-terminal-round-trips-mac.md`, clean up only QA-created sessions and `/tmp` folders (preserving pre-existing dev sessions), and release `script/qa-lock release`.
- **PR handoff:** Fold this brief into the implementation commits (keep independently building commits for spec/plan, Phase 0, and Phase 1), push with `--force-with-lease` to `fix/818-non-blocking-terminal`, mark PR `#1795` ready for review (`Refs #818`, before/after macOS benchmark table, macOS QA verdict, explicit Windows pending gap), set labels `risk-medium` + `needs-live-test` (drop `no-behavior-change` and `risk-low`; keep `core-review` and `reviewed`), and drive CI green on `Rust / macOS` and `Rust / Windows`.

## Authorization

Approved crew: `astra-trio` (`coder`, `reviewer`, `qa`, 3 agents). Authorized to commit on `fix/818-non-blocking-terminal`, push with `--force-with-lease`, mark PR `#1795` ready for review with updated description/labels, and drive CI green. Do not merge; Jason reviews and merges.
