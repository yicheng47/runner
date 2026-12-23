# Brief: #818 M2 — Non-blocking terminal typing and `wire::TYPED_INPUT` (PR B)

## Starting point

- **Issue & prior PR:** [#818](https://github.com/yicheng47/runner/issues/818) · PR A ([#1795](https://github.com/yicheng47/runner/pull/1795)) merged on `main`
- **Branch:** `fix/818-typed-input`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/fix-818-typed-input` (root checkout stays on `main`; own `target/`, never shared `CARGO_TARGET_DIR`)
- **Base commit:** `ff2d2f182dbdca99f55c5dda5bf46aa29e42f87e` (`origin/main`)
- **Sibling worktrees (do not touch):** `feat-1537-remote-cli`, `feat-1545-devin-cli-runtime`, `feat-1687-yaml-front-matter`, `feat-1741-ci-time`, `feat-wsl`, `fix-1563-terminal-control-handoff`, `fix-1705-island-rim-density`, `fix-1736-workspace-scans`, `preview`

## Problem & outcome

Even after PR A removed output metadata polling, every printable key, raw key, and paste still blocks the GPUI UI thread on synchronous `runnerd` round trips: `TerminalInput::commit_text` unconditionally calls `set_composing(false)` before every printable key, and `TerminalMirror` sends `Request::terminal_observe_input` through the shared request pool ahead of `wire::INPUT`.

This mission delivers **PR B (Phase 2, plus conditional Phase 3 only if justified by Phase 2 measurements and attribution)** to close `#818`: eliminate idle `set_composing(false)` RPCs on ordinary printable typing, move key/paste observations and exact encoded bytes onto unified one-way `wire::TYPED_INPUT` on `runnerd`'s input thread under one `PendingDesktopInput` guard and atomic `SessionManager::desktop_typed_input`, order genuine IME `Composing` RPCs via `InputWork::Barrier` outside `owners`, verify zero `observe_input_rpcs` and enqueue-only `send_text()` latency on macOS, and evaluate the Phase 3 trigger.

**Authoritative docs:** `docs/features/818-terminal-round-trips.md` (contract, benchmark criteria, live checks) and `docs/impls/818-terminal-round-trips.md` (tactical Phase 2/3 mechanics; wins on implementation detail).

## Read first

- `docs/features/818-terminal-round-trips.md` and `docs/impls/818-terminal-round-trips.md` (§Phase 2 and §Phase 3)
- `crates/runner-app/src/terminal/ime.rs` (`commit_text`, `replace_and_mark_text`, `cancel_composition`)
- `crates/runner-core/src/protocol/{wire,client,socket,managed}.rs`
- `crates/runner-terminal/src/terminal.rs` (`send_key_bytes`, `send_text`, `paste`, `set_composing`, `composition_clear`)
- `crates/runner-daemon/src/daemon/server.rs` (`dispatch_inner`, `spawn_connection_request_with_timer`, reader, select loop, input worker) and `crates/runner-daemon/src/session/manager/terminal.rs` (`TerminalInput`, `desktop_input`, `observe_terminal_input`)
- `crates/runner-cli/benches/socket_terminal/transport.rs` (`CountingTransport`) and `docs/tests/runs/818-terminal-round-trips-both.md`

## Deliverables & boundaries

1. **Phase 2 commit — non-blocking typing, `wire::TYPED_INPUT`, `Composing` barrier, and arch docs:**
   - **IME (`ime.rs`):** skip `set_composing(false)` in `commit_text` when `!was_composing`, and in `replace_and_mark_text` when `!was_composing && !is_composing`; retain `set_composing(true)` on genuine preedit updates, `cancel_composition`, and `TerminalMirror`'s pending-clear retry loop.
   - **Protocol & transports (`wire.rs`, `client.rs`, `socket.rs`, `managed.rs`, `benches/socket_terminal/transport.rs`):** reserve `wire::TYPED_INPUT = 20` (`session_payload` + `u32` LE `event_len` + JSON `Key`/`Paste` `InputEvent` + exact encoded PTY bytes, allowing 0-byte pastes); check `MAX_FRAME` before locking `one_way` and validate positive chunk capacity in `SocketTransport::input`; reject `Composing` in `SocketTransport::typed_input` (debug & release); enqueue one atomic `self.send(frame)?` under `one_way`; add `Transport::typed_input` with the two-step default keeping `RemoteTransport` and mocks unchanged; forward in `DaemonClient`, `ManagedTransport`, and `CountingTransport`.
   - **Mirror (`terminal.rs`):** route `send_key_bytes`, `send_text`, and `paste` through `send_typed`; remove dead private `observe_input` / `write_typed_bytes`; keep `set_composing` on `Request::terminal_observe_input`.
   - **Daemon (`server.rs`, `session/manager/mod.rs`, `session/manager/terminal.rs`):** cover `wire::INPUT | wire::TYPED_INPUT` with one `PendingDesktopInput` guard and `input_handoff_gate`; route `wire::TYPED_INPUT` on `input_tx` via `InputWork::Frame`; enqueue `InputWork::Barrier` at arrival order for `Request::terminal_observe_input`, awaited in `spawn_connection_request_with_timer` outside `owners` (cancellable on `cancel`/`deadline`; if `barrier_rx` returns `Err` while `!cancel.is_cancelled()`, still dispatch so a closed worker never hangs an RPC); implement atomic `desktop_typed_input` under one `terminal_control` lock checking `Controller::Desktop` and `TerminalInput` capacity before mutating `InputTracker` or calling `note_local_input_observed` / `model.observe_input`, then enqueuing full `bytes` atomically before dropping `PendingDesktopInput` (handling remote targets, 0-byte pastes, malformed JSON, and smuggled `Composing` per §2.5). Preserve canonical lock order.
   - **Tests, benchmarks & docs:** add all §2.7 tests (`ime.rs`, `wire::tests`, `server_tests.rs`, `daemon_process.rs`), update `docs/arch/arch.md` §5 and `docs/arch/process-model.md` (`Input and resize`), run `socket_terminal` on macOS (`observe_input_rpcs == 0`, enqueue-only `call_*_ms`, quiet `echo_p99_ms` within `0.1 ms` of baseline or better, `resync_count == 0`), and append numbers to `docs/tests/runs/818-terminal-round-trips-both.md`.
2. **Conditional Phase 3 (separate commit only if triggered):** evaluate Phase 2 W3 vs. W4 plus scoped wait attribution separating `model.observe_input` wait under `terminal_control` from `session.lock()` across `feed_output`. Implement §Phase 3 only if `model.observe_input` still causes meaningful cross-session stalls (`QueuedTerminalInput::Barrier` must bypass `INPUT_QUEUE_LIMIT` and not increment `queued_frames`, preserving `"terminal not found"` if a session exits during a barrier); otherwise skip Phase 3 and record measurements and skip rationale in `docs/tests/runs/818-terminal-round-trips-both.md`.
3. **Explicit non-goals:** Do NOT touch `RemoteTransport` typing, `#1639`/`#1641` relay data path, or `docs/guide/`.

## Validation & handoffs

- **Automated (`coder`):** Run `cargo bench --locked --workspace --no-run --features runner-app/test-support,runner-terminal/test-support`, `socket_terminal` after Phase 2 (and Phase 3 if triggered), `make verify` (or scoped `cargo test -p runner-core -p runner-terminal -p runner-daemon -p runner-cli -p runner-app` + `make clippy` + fmt check), `git diff --check`, and `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on every new/modified threaded/async test.
- **Code review (`reviewer`):** Verify lock ordering, `#1530` zero-gap admission, busy-queue rollback safety, `Composing` barrier safety, Phase 3 decision (or invariants), and tests; apply `reviewed` on the final pushed head SHA with a PR comment naming the commit.
- **Live QA (`qa`):** Take `script/qa-lock acquire --timeout 540`, run PR B macOS checks (`TERM-INPUT-01`, `TERM-IME-01`, `TERM-INPUT-03`, `MIS-DRAFT-01`, `CLI-IO-01` typing/IME slice, Typing under load with 4 streaming shells, plus `REMOTE-TERM-03` if Phase 3 lands), append results + evidence to `docs/tests/runs/818-terminal-round-trips-mac.md`, clean up only QA-created sessions/missions/`/tmp` folders, and release `script/qa-lock release`.
- **PR handoff:** Fold this brief into the Phase 2 commit, push `fix/818-typed-input`, open a non-draft PR against `main` (`Fixes #818`, macOS benchmark table, Phase 3 decision, macOS QA verdict, explicit Windows gap), apply `risk-high` and `needs-live-test` (keeping `core-review` and `reviewed`), and drive CI green on `Rust / macOS` and `Rust / Windows`.

## Authorization

Approved crew: `astra-trio` (`coder`, `reviewer`, `qa`, 3 agents). Authorized to commit on `fix/818-typed-input`, push, open the PR against `main`, and drive CI green. Do not merge; Jason reviews and merges.
