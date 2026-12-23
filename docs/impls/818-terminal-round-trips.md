# Implementation plan for non-blocking terminal input and metadata

[Issue #818](https://github.com/yicheng47/runner/issues/818) · [PR #1795](https://github.com/yicheng47/runner/pull/1795) · [Spec](../features/818-terminal-round-trips.md) · Source baseline `082ba2be`

The [spec](../features/818-terminal-round-trips.md) owns the motivation, behavioral contract, benchmark criteria and live QA checks. This plan specifies exact entry points, wire formats, locking and ordering invariants, test reconciliations, conditional Phase 3 mechanics and the two-PR delivery split so implementation can proceed cleanly across macOS and Windows.

## Delivery split and PR shape

The work lands in **two sequential pull requests** (matching `#1530`'s split) so the cross-platform benchmark and zero-metadata-polling win ship independently ahead of the higher-risk wire-protocol, IME and `#1530` input-ordering changes. Each PR uses independently building commits per phase:

| PR / Mission | Phases | Branch | Core-review surface | Issue link & Risk | Live QA |
| --- | --- | --- | --- | --- | --- |
| **PR A (M1)** | Phase 0 (cross-platform `socket_terminal` bench + baselines) and Phase 1 (OSC 7 `live_cwd_changed`, `MirrorActor` `max_failed_seq` retries, `"daemon/lagged"` reconciliation, removal of output/resize metadata polling, 4 test fixture fixes, metadata arch docs) | `fix/818-non-blocking-terminal` (updates PR `#1795`, rebased onto `origin/main` `082ba2be`) | `session/manager/terminal.rs` (`Host::live_cwd_changed`) | `Refs #818` · `core-review` · `risk-medium` · `needs-live-test` | Live cwd, Shell title |
| **PR B (M2)** | Phase 2 (skip idle `set_composing(false)` in `ime.rs`, unified `wire::TYPED_INPUT`, `Transport::typed_input`, `TerminalMirror::send_typed`, atomic `SessionManager::desktop_typed_input`, single-guard `PendingDesktopInput`, `Composing` input-FIFO barrier, typing arch docs, `#1530` / ordering tests, before/after benchmarks) and conditional Phase 3 (only if W3/W4 + wait attribution proves `model.observe_input` stalls cross-session typing) | `fix/818-typed-input` (cut from `origin/main` after PR A merges) | `protocol/wire.rs`, `protocol/client.rs`, `protocol/socket.rs`, `protocol/managed.rs`, `daemon/server.rs`, `session/manager/mod.rs`, `session/manager/terminal.rs` (plus `output.rs` / `bookkeeping.rs` if Phase 3 triggers) | `Fixes #818` · `core-review` · `risk-high` · `needs-live-test` | `TERM-INPUT-01`, `TERM-IME-01`, `TERM-INPUT-03`, `MIS-DRAFT-01`, `CLI-IO-01` (typing/IME slice), Typing under load (plus `REMOTE-TERM-03` if Phase 3 lands) |

Both PRs record benchmark numbers in `docs/tests/runs/818-terminal-round-trips-both.md` and live QA results in `docs/tests/runs/818-terminal-round-trips-<platform>.md`, keeping `needs-live-test` while any required check on any platform remains open. Fold each mission's brief into its implementation commits rather than landing standalone fixup commits.

Note on baseline drift from PR `#1795`'s earlier base (`c8f83a63` → `082ba2be`): `#1373` removed Antigravity OSC title plumbing in `crates/runner-terminal/src/terminal/model.rs` and `crates/runner-daemon/src/session/manager/terminal.rs`, and `#1797` added scoped session timeouts in `crates/runner-core/src/protocol/socket.rs` and expanded `crates/runner-daemon/src/ops/session/pane_io.rs`. All line references in this plan and the refreshed spec target `082ba2be`.

## Phase 0. Cross-platform benchmark and deterministic RPC counters

**Entry points.** [socket_terminal bench](../../crates/runner-cli/benches/socket_terminal.rs), [runner-cli manifest](../../crates/runner-cli/Cargo.toml), [daemon test fixture](../../crates/runner-cli/tests/common/daemon.rs) and [benchmark run record](../tests/runs/818-terminal-round-trips-both.md).

### Instrumentation, event delivery and counter scoping

Keep `socket_terminal` runnable with `cargo bench --locked -p runner-cli --bench socket_terminal` (no extra feature flags, matching [performance-benchmarks.md](../tests/performance-benchmarks.md)). Do not add benchmark counters to production structs. Add a benchmark-local `CountingTransport` wrapper around `Arc<SocketTransport>` implementing `Transport`:

- **Forward every `Transport` method faithfully:** delegate `call`, `subscribe`, `reconnect`, `attach`, `attach_with_graphics`, `attach_remote`, `input`, `observe_terminals`, `resize`, `graphics_ack` (and `typed_input` once added in Phase 2).
- **Single event delivery path (never double-deliver):** `TerminalBridge::new` already calls `client.observe_terminals(...)` (`terminal.rs:6232`), which registers the bridge on `SocketTransport`'s lifecycle thread (`socket.rs:491-517`). Do **not** also call `bridge.handle_event` from a `client.subscribe()` loop. Because raw `SocketTransport`'s lifecycle observer drops lag notifications, run a small cancellable `client.subscribe()` health watcher solely to record `lagged`, `session/input-error` and unexpected `session/exit` flags; reject/invalidate any benchmark run where any of those fire.
- **Settle startup before measuring:** `session/spawned` evicts an existing mirror and starts a fresh attach (`terminal.rs:6630-6673`), and `session_start_shell_in` emits `session/updated` (`ops/session.rs:2366`), which can arrive before the attach job inserts its entry (`terminal.rs:6644-6650`, `:6687-6697`). Settle on the current bridge mirror (`bridge.session(&id)` matching the spawned session), helper `<ready_file>`, and completed startup refresh work (no in-flight metadata fetch) — never require a distinct second metadata RPC.
- **Scope counters by `(session_id, window)` and separate lifecycle/recovery RPCs from output-caused RPCs:**
  - Record `metadata_rpcs` per session and per workload window. If any lifecycle or recovery event (`session/updated`, `Resync`, post-setup reattach) overlaps a timed steady-state window, invalidate `output_metadata_rpcs` attribution for that window rather than guessing from RPC order; clean steady-state windows without overlap must record `output_metadata_rpcs == 0` after Phase 1.
  - Record `observe_input_rpcs` on `Request::terminal_observe_input { .. }` in `call()` and verify positively on the Phase 0 baseline (`10,000` in W1, `2,000` in W3). Because forwarding `CountingTransport::typed_input` directly to `SocketTransport::typed_input` cannot observe RPCs made internally inside `SocketTransport`, Phase 2's automated wire/server tests (`server_tests.rs` and `daemon_process.rs`) separately prove `0` outbound `Request::terminal_observe_input` frames via a recording peer and `dispatch_observer`.
  - **Catch internal `PushMailbox` resyncs:** `PushMailbox` synthesizes `TerminalFrame::Resync` internally on mailbox overflow (`terminal.rs:520-529`), which never crosses the transport sink. Wrap every returned `TerminalAttachment.frames` (`Box<dyn TerminalSubscription>`) so `recv()`, `cancellation()` and `install_sink(sink)` (preserving `sink`'s `bool` return value) count transport-level `TerminalFrame::Resync` frames, **and** count every post-setup `attach` / `attach_with_graphics` call as a reattach/resync event in `resync_count`.

### Cross-platform self-invoked helper modes

Remove the `#[cfg(unix)]` gate in `crates/runner-cli/benches/socket_terminal.rs` and replace Unix-only `stty` / `cat` / `printf` shell scripts with self-invoked helper modes checked at the top of `main()` before `should_run_bench(WORKLOAD)`:

- Add `"Win32_System_Console"` to `[target.'cfg(windows)'.dev-dependencies]` `windows-sys` features in `crates/runner-cli/Cargo.toml` (`libc = "0.2"` is already in Unix dev-dependencies).
- Implement raw stdin setup in the helper: `libc::tcgetattr` + `cfmakeraw` + `tcsetattr` on Unix; `GetStdHandle(STD_INPUT_HANDLE)` + `GetConsoleMode` / `SetConsoleMode` clearing `ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT` on Windows.
- Launch helper modes inside `daemon.shell(&client)` (whose cwd is `daemon.root.path()`):
  - Unix: `exec '<current_exe>' --bench-helper <args>\n`.
  - Windows: `tests/common/daemon.rs:101-106` sets `SHELL=ComSpec` (`cmd.exe`). Copy (or hard-link) the current bench binary to a short local ASCII path inside `daemon.root.path()` (e.g. `bh.exe`) and invoke `bh.exe --bench-helper <short-relative-ascii-args>\r\n` (avoiding `.cmd` batch `%`-expansion, quoting and non-ASCII path encoding pitfalls).
- Support four helper submodes dispatched via `--bench-helper <mode>`:
  - `echo <ready_file>`: enters raw stdin, writes `BENCH_READY\r\n`, creates `<ready_file>`, then loops reading 1-byte chunks and echoing them immediately (flushing each byte) until EOF or `0x04` (EOT).
  - `burst <ready_file> <burst_file>`: enters raw stdin, writes `BENCH_READY\r\n`, creates `<ready_file>`, blocks until it reads the distinct printable trigger byte `b'G'` (so leftover `\r`/`\n` from the shell command can never trigger early), streams `<burst_file>` (exactly `50 * 1024 * 1024` payload bytes) in 64 KiB chunks to stdout, writes `\r\nBENCH_DONE\r\n`, flushes, and waits for EOF or `0x04`.
  - `stream <ready_file> <go_file> <stop_file> <stats_file>`: creates `<ready_file>`, waits for `<go_file>` (gating streaming until every session's raw mode and readiness are confirmed, so streamers cannot scroll `BENCH_READY` off-screen or trigger hidden-mirror wake blind spots), then streams bounded 80-column ASCII lines in ~4–8 KiB chunks until `<stop_file>` exists or a hard 60-second safety deadline expires, writing total bytes emitted and a `timed_out=0|1` flag to `<stats_file>`.
  - `stream-echo <ready_file> <go_file> <stop_file> <stats_file>`: enters raw stdin, creates `<ready_file>`, waits for `<go_file>`, runs the bounded streaming loop on stdout while a second helper thread reads and counts stdin bytes (ignoring EOF until `<stop_file>` or `0x04`), and writes `streamed_bytes`, `inputs_consumed` and `timed_out=0|1` to `<stats_file>`.

### Workloads, cell verification, attribution and teardown

Run four sequential workloads against one isolated `Daemon` and single `CountingTransport` connection (mirroring the desktop app), using **distinct `<ready_file>` / `<go_file>` / `<stop_file>` / `<stats_file>` paths per streamer and per workload**. Hard-invalidate the run if any helper reports `timed_out=1`, `lagged > 0`, `input_errors > 0` or unexpected early session exit. If a lifecycle or recovery event (`Resync`, post-setup reattach) overlaps a timed window, preserve the window's latency and `resync_count` numbers and invalidate only its `output_metadata_rpcs` attribution (requiring a clean window for the `output_metadata_rpcs == 0` gate):

1. **Quiet echo (`10,000` samples):** attach one `echo` session, wait for `<ready_file>` and settled mirror, reset counters, and time `send_text()` return (`call_*_ms`, measuring caller latency with no daemon reply wait) separately from full PTY echo arrival (`echo_*_ms`). Reset the cursor to column 0 outside timed samples via raw `client.input(&id, b"\r")` (not `send_text`, keeping baseline `observe_input_rpcs` counts exact at `10,000`) and guard column-0 wrap before subtracting from `usize`; wait for the expected echoed cell itself (not merely `last_seq > before`, since ConPTY can split sequences). Report `call_p50_ms`, `call_p99_ms`, `call_max_ms`, `echo_p50_ms`, `echo_p99_ms`, `echo_max_ms`, `output_metadata_rpcs`, `lifecycle_metadata_rpcs`, `observe_input_rpcs`, `resync_count`.
2. **50 MiB burst:** prebuild the `50 MiB` file in `daemon.root.path()`, start `burst`, wait for `<ready_file>` and settled mirror, reset counters, send trigger `b"G"`, wait for `BENCH_DONE`, and report `burst_bytes` (helper payload bytes), `burst_seconds`, `burst_mib_per_second`, `output_metadata_rpcs`, `lifecycle_metadata_rpcs`, `resync_count`. Keep existing summary key names intact.
3. **Contended quiet typing (W3 control, `2,000` samples):** start four `stream` sessions (each with its own `<ready_file>` and `<stats_file>`) plus one quiet `echo` session, attach mirrors to all five via `TerminalBridge`, wait for all `<ready_file>`s and settled mirrors, create `<go_file>`, verify all four streamers' `output_activity().last_seq` advance, reset counters, run `2,000` single-character `send_text()` echoes on the fifth quiet session (using raw `client.input` for any cursor resets), verify all four streamers advanced during the timed window, write `<stop_file>`, read each `<stats_file>` streamed byte total, and report all latency, RPC, streamed-volume and resync metrics.
4. **Matched contended busy-session probe (W4, `2,000` samples, Phase 3 discriminator):** identical setup to W3 (`2,000` samples for direct comparability against W3 on the same build), replacing one `stream` session with `stream-echo`; while timing echoes on the fifth quiet session, drive concurrent `send_text()` inputs into the `stream-echo` session on the **same** `DaemonClient` at a cadence fast enough to overlap the entire timed window (e.g. every 1 ms or interleaved every N quiet samples). At the end of the timed window, stop and join the busy-input sender first, send EOT (`0x04`) and verify the helper drained the sent inputs before finalizing `<stats_file>` (so a blocked stdin thread cannot hold up stats while the parent waits to send EOT), recording `busy_inputs_sent` and `busy_inputs_consumed`. Because `SessionManager::handle_output` (`output.rs:2184-2227`) holds the session mutex across synchronous `model.feed_output`, even Phase 3 still waits on `session.lock()` when touching a busy session; before triggering Phase 3 on a W4 delta, pair W4 with scoped timings or a controlled blocked-actor test that isolates `model.observe_input` wait time from `session.lock()` / `feed_output` wait time.

**Teardown hygiene:** before shutdown, always write active `<stop_file>`s, stop and join the busy-input sender thread and event health-watcher thread, send `0x04` and close all sessions (unblocking any blocked stdin reads in helpers), then call `socket.shutdown(true)` and `daemon.stopped()` on the normal path. On panic/unwind, do **not** call panicking `daemon.stopped()` inside `Drop`; write `<stop_file>`s and let `Daemon`'s own `Drop` perform best-effort kill/reap.

Record two back-to-back baseline runs on unchanged `main` on macOS (and on Windows PC when executing the Windows pass) in `docs/tests/runs/818-terminal-round-trips-both.md`, noting host hardware, OS build and commit SHA.

## Phase 1. Event-driven `live_cwd`, loss recovery and zero output-driven metadata RPCs

**Entry points.** [TerminalModel](../../crates/runner-terminal/src/terminal/model.rs), [session manager terminal host](../../crates/runner-daemon/src/session/manager/terminal.rs), [TerminalMirror and TerminalBridge](../../crates/runner-terminal/src/terminal.rs), [mirror tests](../../crates/runner-terminal/src/terminal/tests.rs), [control test fixture](../../crates/runner-app/src/terminal/control/tests.rs) and [remote client tests](../../crates/runner-app/src/surfaces/remote_client/tests.rs).

### 1.1 Emit `terminal/metadata-changed` on deduplicated OSC 7 changes

1. In `crates/runner-terminal/src/terminal/model.rs`:
   - Add `fn live_cwd_changed(&self, _session_id: &str) {}` to `TerminalHost` with an empty default implementation so all test hosts compile unchanged.
   - Add `HostEffect::LiveCwdChanged` and handle it on the `native-term-events` thread by calling `fx_host.live_cwd_changed(&fx_session)`.
   - In `TerminalEffect::PwdChanged(raw_pwd)`: keep the `if self.is_shell` and `parse_cwd_report(&raw_pwd, &|host| self.host.is_local_host(host))` guards. Lock `self.shared.live_cwd`, check `let changed = slot.as_ref() != Some(&cwd);`, and only when `changed` store `*slot = Some(cwd)`, drop the lock guard, and send `HostEffect::LiveCwdChanged` to `self.effects_tx`. Storing `self.shared.live_cwd` before enqueueing `HostEffect::LiveCwdChanged` guarantees any triggered `terminal_metadata` RPC reads the updated `live_cwd`.
2. In `crates/runner-daemon/src/session/manager/terminal.rs`:
   - Implement `Host::live_cwd_changed(&self, id: &str)` to call `self.events.terminal_metadata_changed(id)`.
   - Side-effect check: `self.is_shell` is true only for plain shells (`!self.agent`), matching `Host::set_live_title` for shells. `companion/mod.rs` already exempts `"terminal/metadata-changed"` from dirtying agent status while scheduling an overview push, and `TerminalBridge::handle_event` routes `"terminal/metadata-changed"` to `mirror.shared.request_metadata_refresh(true)`. Because `TerminalMirrorShared::metadata_changed` already compares `current.live_cwd != metadata.live_cwd`, `wake_always` fires `(shared.waker)()` even for hidden tabs, keeping the checkout picker’s cached directory in `AppStore` current. Split shells, pane launchers and projects without a default folder read the live directory directly from the mirror.

### 1.2 Drop output- and resize-driven metadata polling and prevent persistent loss

In `crates/runner-terminal/src/terminal.rs`:

- In `MirrorActor::drain_mailbox_slice`, remove `self.shared.request_metadata_refresh(false);` from the `if changed` branch while keeping `self.shared.wake_viewers();`.
- In pull-fallback `start_frames`, remove `mirror.refresh_metadata();` from both the `TerminalFrame::Output` and `TerminalFrame::Resized` arms while keeping `mirror.wake_viewers();`.
- **Bounded retry for failed change-driven and lifecycle metadata fetches:** once output polling is gone, a single transient `terminal_metadata` failure — whether on an async change fetch (`spawn_metadata_refresh_step`, `terminal.rs:1072-1113`), `connect` (`:4778`), `reattach` (`:4544`), pull `Resync` (`:4476`), or push `Resync` (`start_resync` / `complete_resync`, `:2894-2899`, `:2953-2958`) — would otherwise leave `live_cwd` / `title` / `delivery_hold` stale indefinitely (even if the shell re-emits the same OSC 7, since `TerminalModel` deduplicates it). Reuse `MirrorActor`'s existing deadline loop (`next_deadline` / `service_deadlines`, `terminal.rs:1707-1755`) instead of adding a new thread or heap:
  - Track `consecutive_failures: u8`, `max_failed_seq: Option<u64>`, and `retry_deadline: Option<Instant>` (`MAX_METADATA_RETRIES = 3`, backoff `50 ms`, `150 ms`, `500 ms`). Clear `max_failed_seq`, reset `consecutive_failures = 0`, and cancel any pending retry deadline **only when an accepted reply covers the highest failed sequence (`rpc_seq >= failed_seq`)** — checked in both `apply_metadata_if_current` and `spawn_metadata_refresh_step` (`:1078-1084`). An older delayed reply (`rpc_seq < failed_seq`) may still be accepted if `rpc_seq >= applied_seq`, but MUST NOT clear the retry armed for a newer failed fetch (e.g. delayed resync fetch 10 returning old cwd `A` after change fetch 11 for cwd `B` failed).
  - Preserve `meta_seq` on push `Resync` failure too (return `(meta_seq, Option<TerminalMetadata>)` rather than discarding `meta_seq` via `.ok()` at `:570-574`, `:2894-2899`).
  - When an async change fetch fails (`Err`), or `refresh_metadata()` fails on `connect` / `reattach` / pull `Resync`, update `max_failed_seq = Some(max(prev, failed_seq))` and arm `MirrorCommand::ScheduleMetadataRetry { deadline, failed_seq }` on `MirrorActor` (without advancing `applied_seq` past a newer in-flight/accepted fetch). When `service_deadlines()` reaches `deadline`, it clears the deadline and schedules `self.shared.request_metadata_refresh(true)` on `BoundedRpcPool` only if `!shutting_down` and `applied_seq < max_failed_seq`.
  - On push `Resync` (`start_resync` / `complete_resync`) and pull `Resync` (`start_frames`, `:4476-4477`):
    - When `metadata` succeeds (`Ok`), apply it and if metadata changed (using `shared.refresh_metadata()`'s `bool` return on the pull path at `:1022` instead of discarding it in `:4817`), call `(self.shared.waker)()` (not only `wake_viewers()`) so a hidden mirror (`viewers == 0`) whose resync applied a new `live_cwd`/`title` first never causes a racing lifecycle refresh to see unchanged metadata and drop the tab wake.
    - When push `Resync` metadata fetch fails (`None`), do **not** call `advance_metadata_barrier()` (which would cancel an armed retry or supersede a successful concurrent change fetch still in flight); instead record `meta_seq` in `max_failed_seq` and arm the same bounded `wake_always = true` retry deadline on `MirrorActor`.
- **Coalesced reconciliation on `"daemon/lagged"`:** in `TerminalBridge::handle_event`, handle `event.name == "daemon/lagged"` before `session_id` extraction (alongside `"daemon/reconnected"`): mark all in-flight `sessions.attaching` entries `metadata_changed = true` and call `mirror.shared.request_metadata_refresh(true)` on every attached mirror. This recovers any dropped `"terminal/metadata-changed"`, `"session/updated"` or `"router/delivery-blocked"` event with one coalesced pass per mirror and zero steady-state output polling.
- Preserve metadata refreshes on initial `TerminalMirror::connect`, `TerminalMirror::reattach`, `Resync` recovery (push and pull), `TerminalBridge::attach_inner` attach-race reconciliation, `"daemon/lagged"`, and `"session/updated"`, `"terminal/metadata-changed"` and `"router/delivery-blocked"` events.

### 1.3 Phase 1 tests and existing test reconciliations

Reconcile four existing test fixtures/cases that previously relied on `Output` or `Resized` triggering `terminal_metadata`, without weakening any assertion:

1. **`crates/runner-app/src/terminal/control/tests.rs` (`RecordingHost` + `change()`):** currently uses `Request::terminal_metadata` as the sole processed-frame ack after `TerminalFrame::Resized` (including stale frames), which would hang `control/tests.rs`, `mission_workspace/tests.rs:4991`, `terminal/find.rs:1274,1852,1893` (unbounded `recv()`), `app_shell/tests.rs:3398` and `panes/tests.rs:7990,8660,8712`. Update `Frames::recv()` in `control/tests.rs` to acknowledge the previous `Resized` frame when the pull loop re-enters `recv()` (which runs strictly after `MirrorActor` has processed `MirrorCommand::ResizedFrame` and `wake_viewers()` has run, including for stale frames), keeping explicit `Resync` / metadata-refresh acks separate.
2. **`crates/runner-app/src/surfaces/remote_client/tests.rs:15515-15561`:** currently mutates synthetic `title` / `live_cwd` via `transport.set_test_metadata(...)` and sends `TerminalFrame::Output` expecting output to fetch it. Keep production `RemoteTransport` unchanged; trigger an explicit metadata refresh for the injected test metadata before the wake so the test still verifies root notification on title/cwd change and silence on unchanged follow-up output.
3. **`crates/runner-terminal/src/terminal/tests.rs` (`recv-self-drop`, pull-fallback reader self-drop test):** trigger `on_metadata` via `TerminalFrame::Resync` (returning a fresh replacement subscription from `RecvTransport::attach`) and assert on the **replacement** subscription's `exited` and `cancels` flags (since replacing the old subscription already marks the old one exited).
4. **`crates/runner-terminal/src/terminal/tests.rs` (`Subcase B`, non-blocking mirror UI/drop during blocked `terminal_metadata`):** wait for `after_drain_slice` (`terminal.rs:3054-3057`) after sending `TerminalFrame::Output` (do not rely on `mirror.flush()`, which can run ahead of mailbox drain and does not fence `BoundedRpcPool`), assert `mirror.shared.metadata_state.lock().unwrap().requested_seq` did not change (proving `Output` scheduled `0` refreshes) while `"LIVE_OUTPUT"` is visible, then explicitly schedule `mirror.shared.request_metadata_refresh(true)` to enter the blocked metadata gate and verify UI operations and `drop(mirror)` remain non-blocking.

Add new unit tests:

- `runner-terminal`: verify both push (`MirrorActor`) and pull (`start_frames`) paths issue `0` `terminal_metadata` RPCs across multiple `Output` and `Resized` frames while `Resync`, `reattach`, `"daemon/lagged"`, and `"terminal/metadata-changed"` / `"session/updated"` / `"router/delivery-blocked"` refresh metadata.
- `runner-terminal`: hidden-mirror (`viewers == 0`) tests verifying: (a) bounded `MirrorActor` deadline retry recovers transient `terminal_metadata` failures on change fetches, `connect`, `reattach`, and push/pull `Resync` and fires `(shared.waker)()`, stops after `MAX_METADATA_RETRIES`, and cancels cleanly on `drop(mirror)`; (b) a failed push `Resync` racing a successful concurrent change fetch never supersedes the change fetch and recovers cleanly without further output; (c) the inverse ordering — a delayed earlier resync fetch (`seq 10`, cwd `A`) arriving *after* a newer change fetch (`seq 11`, cwd `B`) failed and armed a retry does **not** clear the retry, which still fires and delivers `B` + `(shared.waker)()` without further output; (d) successful push **and** pull `Resync` with changed metadata wake hidden mirrors via `(shared.waker)()`; and (e) `"daemon/lagged"` reconciles metadata with zero output polling.
- `runner-terminal`: verify OSC 7 `PwdChanged` on `TerminalModel` (using `model.flush_events()` for exact deterministic callback counts) calls `live_cwd_changed` once per distinct local directory, `0` times on repeated identical directories, `0` times when `is_shell == false`, and `0` times when `is_local_host` returns `false`.
- `runner-daemon`: verify shell OSC 7 emits `"terminal/metadata-changed"` and updates `terminal::metadata().live_cwd` across **both** routing branches in `session/manager/events.rs:329-339` (installed in-process observer route and event-bus route).

Rerun Phase 0 benchmarks after Phase 1 and record `output_metadata_rpcs == 0` and before/after numbers in `docs/tests/runs/818-terminal-round-trips-both.md`.

## Phase 2. Non-blocking typing: idle-clear removal in IME, unified `wire::TYPED_INPUT` and `Composing` barrier

**Entry points.** [GPUI IME input](../../crates/runner-app/src/terminal/ime.rs), [wire protocol](../../crates/runner-core/src/protocol/wire.rs), [Transport and DaemonClient](../../crates/runner-core/src/protocol/client.rs), [SocketTransport](../../crates/runner-core/src/protocol/socket.rs), [ManagedTransport](../../crates/runner-core/src/protocol/managed.rs), [TerminalMirror](../../crates/runner-terminal/src/terminal.rs), [daemon connection server](../../crates/runner-daemon/src/daemon/server.rs), [PendingDesktopInput](../../crates/runner-daemon/src/session/manager/mod.rs), [session manager terminal](../../crates/runner-daemon/src/session/manager/terminal.rs), [server tests](../../crates/runner-daemon/src/daemon/server_tests.rs), [daemon process tests](../../crates/runner-cli/tests/daemon_process.rs) and [socket_terminal bench](../../crates/runner-cli/benches/socket_terminal.rs).

### 2.1 Skip idle `set_composing(false)` RPCs on ordinary printable typing (`runner-app`)

In `crates/runner-app/src/terminal/ime.rs`:

- In `TerminalInput::commit_text(&mut self, text: &str)`: capture `let was_composing = self.is_composing();` before `self.composition.clear();`, and call `self.session.set_composing(false)` **only** when `was_composing` is true. Ordinary printable keys routed through `replace_text_in_range` → `commit_text` (and idle `unmark_text` calls) now issue `0` synchronous `terminal_observe_input` RPCs before `send_text`.
- In `TerminalInput::replace_and_mark_text`: capture `let was_composing = self.is_composing();` before `self.composition.replace_and_mark(...)`, compute `let is_composing = self.is_composing();`, and skip `set_composing(false)` only when `!was_composing && !is_composing`. **Retain `self.session.set_composing(true)` on genuine preedit updates (`is_composing == true`)** — `TerminalMirror::set_composing` returns `()` and only retries failed clears, so retaining `set_composing(true)` during active preedit ensures recovery if an initial preedit-start RPC was refused (`server.rs:2170-2180`) or cleared by a reconnect, and keeps typing activity refreshed (`input_state.rs:201-210`, `session/state/mod.rs:1412-1414`).
- Leave `cancel_composition` (which already checks `if !self.is_composing() { return false; }`) and `TerminalMirror`'s `composition_clear` pending-clear retry loop (`terminal.rs:1218-1295`, `:5238-5270`) intact so handover and transient clear failures still retry cleanly.
- Note on latency promise: typing makes **no daemon reply wait**; `TerminalMirror::clear_selection()` still synchronizes with the local `MirrorActor` (`terminal.rs:5491`) and `SocketTransport::one_way` is a local mutex.

### 2.2 Unified `wire::TYPED_INPUT` frame (`runner-core`)

1. In `crates/runner-core/src/protocol/wire.rs`, reserve `pub const TYPED_INPUT: u8 = 20;` between `REQUEST_ERROR = 19` and `SNAPSHOT_ERROR = 21`.
2. Wire payload layout:
   - `wire::session_payload(session_id)` (`u16` LE length + UTF-8 session ID bytes)
   - `u32` LE `event_len` + `event_len` bytes of JSON-encoded `InputEvent` (`InputEvent::Key` or `InputEvent::Paste` only)
   - Remaining payload (`binary.0`) = exact encoded PTY bytes (may be 0 bytes, e.g. empty or ESC-only unbracketed paste at `mappings.rs:843`).
3. Add encode/decode helpers and unit tests in `wire::tests` covering non-empty bytes, 0-byte encoded pastes, `MAX_FRAME` enforcement (including the 1-byte `kind` header) and truncated-payload rejection.

### 2.3 `Transport::typed_input`, `SocketTransport` and `ManagedTransport` (`runner-core`)

1. In `crates/runner-core/src/protocol/client.rs`:
   - Add `typed_input` to `Transport` with a compatibility default:
     ```rust
     fn typed_input(
         &self,
         session_id: &str,
         input: super::terminal::InputEvent,
         bytes: &[u8],
     ) -> Result<(), ClientError> {
         let _ = self.call(Request::terminal_observe_input {
             session_id: session_id.to_owned(),
             input,
         });
         self.input(session_id, bytes)
     }
     ```
   - Forward `DaemonClient::typed_input(&self, session_id: &str, input: InputEvent, bytes: &[u8]) -> Result<(), ClientError>`.
   - This default keeps `RemoteTransport` (`crates/runner-app/src/surfaces/remote_client/transport.rs`, which answers `terminal_observe_input` locally and forwards plain `wire::INPUT`) and all mock transports in `runner-app` and `runner-terminal` tests working unchanged.
2. In `crates/runner-core/src/protocol/socket.rs`:
   - In `SocketTransport::input`: validate positive chunk capacity (`let chunk_cap = wire::TERMINAL_CHUNK.checked_sub(prefix.len()).filter(|&n| n > 0).ok_or_else(|| ClientError::msg("session id exceeds terminal chunk size"))?;`) before calling `bytes.chunks(chunk_cap)` (preventing underflow/panic if a near-64 KiB `u16` session ID is passed).
   - In `SocketTransport::typed_input`:
     - Reject `InputEvent::Composing { .. }` with `Err(ClientError::msg("composition events must use terminal_observe_input"))` in both debug and release builds (no `debug_assert!` panic), guaranteeing `Composing` never leaves the `owners`-serialized RPC path.
     - Build `prefix = wire::session_payload(session_id).map_err(client_error)?`, `event_json = serde_json::to_vec(&input).map_err(client_error)?`, `event_len = u32::try_from(event_json.len()).map_err(|_| ClientError::msg("input event too large"))?`, assemble `Frame { kind: wire::TYPED_INPUT, payload }`, and validate `frame.check_size().map_err(client_error)?` **before** acquiring `self.one_way`.
     - **Explicit oversize & writer-queue policy:** `wire::MAX_FRAME` (64 MiB including the 1-byte `kind` header) bounds one logical frame (not global daemon connection memory, as `server.rs:1789`'s `input_tx` is unbounded). If the combined logical frame exceeds `wire::MAX_FRAME`, fail closed with `Err(ClientError)` before enqueuing anything — zero partial write and zero orphaned observation (note that the 256-slot writer queue and 1 MiB `INPUT_QUEUE_LIMIT` already preclude promising >64 MiB pastes succeed). Otherwise acquire `let _ordered = self.one_way.lock().unwrap();` and enqueue the **single** `wire::TYPED_INPUT` frame via `self.send(frame)?` (one `try_send` admission: atomic all-or-nothing, no daemon reply wait, ordered with `input()` and `resize()`).
3. In `crates/runner-core/src/protocol/managed.rs`:
   - Implement `ManagedTransport::typed_input` as `self.connected()?.typed_input(session_id, input, bytes)` (matching `ManagedTransport::input`, preserving `IN_USE_NOTICE` / `TRANSPORT_LIMIT_NOTICE` / `RESTART_LIMIT_NOTICE` when recovery is paused).
4. In `crates/runner-cli/benches/socket_terminal.rs`:
   - Forward `CountingTransport::typed_input` to `self.inner.typed_input(session_id, input, bytes)`.

### 2.4 `TerminalMirror::send_typed` (`runner-terminal`)

In `crates/runner-terminal/src/terminal.rs`:

- Add private helper `send_typed(&self, input: InputEvent, bytes: &[u8]) -> std::result::Result<(), ClientError>`:
  1. If `!self.control().desktop()`, return `Ok(())` without clearing selection or incrementing `self.typed`.
  2. Call `self.clear_selection()`.
  3. Call `self.shared.client.typed_input(&self.shared.session_id, input, bytes)?`.
  4. Increment `self.typed.fetch_add(1, Ordering::Relaxed)` and call `(self.shared.waker)()`.
  5. Return `Ok(())`.
- Route `send_key_bytes`, `send_text` and `paste` through `send_typed`.
- Remove the dead private `observe_input` and `write_typed_bytes` helpers. Leave `write_user_bytes` (mouse/raw/image-paste paths) and `set_composing` (synchronous `Request::terminal_observe_input`) untouched.

### 2.5 `runnerd` reader, `InputWork` barrier, input worker and atomic `desktop_typed_input` (`runner-daemon`)

In `crates/runner-daemon/src/daemon/server.rs`, `crates/runner-daemon/src/session/manager/mod.rs` and `crates/runner-daemon/src/session/manager/terminal.rs`:

1. **`InputWork` channel & `Composing` ordering barrier (`server.rs`):**
   - Change `input_tx` / `input_rx` from `(Frame, Option<PendingDesktopInput>)` to:
     ```rust
     enum InputWork {
         Frame(Frame, Option<crate::session::manager::PendingDesktopInput>),
         Barrier(tokio::sync::oneshot::Sender<()>),
     }
     ```
   - When `wire::REQUEST` arrives in the connection select loop and `matches!(call.request, Request::terminal_observe_input { .. })`, enqueue `InputWork::Barrier(tx)` onto `input_tx` **at request arrival order in the select loop** (before `spawn_connection_request`) and store `Some(rx)` on `QueuedCall`.
   - Inside `spawn_connection_request` (completely **outside `ConnectionWindows::owners`**), if `QueuedCall` carries a barrier receiver, await it in `tokio::select!` alongside `local.cancelled()` and the request `deadline` before calling `windows.dispatch(call.request)`. If `local` cancels, exit cleanly; if the deadline expires, emit the standard timeout reply. Deadlock-free because the input worker never acquires `owners` or `request_workers`, and exact wire order is preserved so a later `Composing(true)` RPC can never overtake an earlier queued `Enter` (`InputKind::Submit`).
2. **Connection reader (`server.rs`):**
   - Acquire **one** `PendingDesktopInput` guard whenever `matches!(frame.kind, wire::INPUT | wire::TYPED_INPUT)` and `runner_core::remote::terminal_target(&session).is_none()`.
   - Update `PendingDesktopInput`'s doc comment (`session/manager/mod.rs:822-823`) to cover both `wire::INPUT` and `wire::TYPED_INPUT`.
3. **Connection select loop (`server.rs`):**
   - Route `wire::INPUT | wire::TYPED_INPUT | wire::RESIZE => { input_tx.send(InputWork::Frame(frame, pending_input))?; }`.
4. **Connection input worker (`server.rs`):**
   - On `InputWork::Barrier(tx)`: `let _ = tx.send(()); continue;`.
   - Note: `input_cancel.is_cancelled()` stops the worker at loop entry and test gates (it cannot interrupt an already-running synchronous `apply()`).
   - Extend `#[cfg(test)] input_handoff_gate` to `matches!(frame.kind, wire::INPUT | wire::TYPED_INPUT)`.
   - Replace the `if frame.kind == wire::INPUT { ... } else { ... }` branch with an explicit `match frame.kind`:
     - `wire::TYPED_INPUT`:
       1. Decode `event_len = binary.u32()? as usize`, `event_bytes = binary.take(event_len)?`, `pty_bytes = binary.0`.
       2. If `let Some((computer, target)) = runner_core::remote::terminal_target(&session)`: skip local observation cleanly and, if `!pty_bytes.is_empty()`, forward `pty_bytes` via `remote_input` (matching `wire::INPUT`, with no spurious observation errors).
       3. Otherwise (local session): decode `obs = match serde_json::from_slice::<InputEvent>(event_bytes)`:
          - `Ok(InputEvent::Composing { .. })`: log at `debug`, set `obs = None` (composition mutations stay exclusively on `owners`-serialized `Request::terminal_observe_input`).
          - `Ok(other)`: `obs = Some(other)`.
          - `Err(err)`: log at `debug`, set `obs = None` (never emit spurious `session/input-error` for observation decode failure).
          Call `input_core.sessions.desktop_typed_input(&session, obs, pty_bytes)` (only non-empty `pty_bytes` write/control failures return `Err` and emit `session/input-error`).
     - `wire::INPUT`: unchanged.
     - `wire::RESIZE`: explicit arm, unchanged.
     - `_`: defensive `break`.
5. **Atomic admission in `SessionManager::desktop_typed_input(&self, id: &str, input: Option<InputEvent>, bytes: &[u8]) -> Result<()>` (`session/manager/terminal.rs`):**
   - Acquire `let _control = self.terminal_control.lock().unwrap();` **once**.
   - Lock `session_state(id)`:
     - If session is missing or `state.controller != Controller::Desktop`: when `bytes.is_empty()`, log at `debug` and return `Ok(())` (matching today where empty unbracketed pastes send no `wire::INPUT` and emit no `session/input-error`); when `!bytes.is_empty()`, return `Err(Error::msg("terminal is controlled elsewhere"))` (or `"session not found"`, matching `desktop_input`).
     - **Check `TerminalInput` availability and capacity BEFORE mutating `InputTracker`:** when `!bytes.is_empty()`, verify `state.terminal_input` is present and can accept `bytes.len()` (`queued == 0 || queued + bytes.len() <= INPUT_QUEUE_LIMIT`, matching `TerminalInput::send`, `manager/terminal.rs:278-289`). Because `terminal_control` serializes all `TerminalInput` senders, queued bytes can only drain (improve) until enqueue; failing here rejects a busy-queue `Enter` behind a >1 MiB paste *before* calling `note_local_input_observed` or `model.observe_input`, preventing `InputTracker` from marking a draft submitted without bytes reaching `TerminalInput`. (Later PTY write failures after admission remain on the existing `session/input-error` path at `output.rs:1638-1691`.)
     - If `state.handle.is_some()` and `matches!(input, Some(InputEvent::Key { .. } | InputEvent::Paste { .. }))`, call `state.model.note_local_input_observed(crate::session::clock::now())`.
     - Clone `model = state.terminal.clone()` and release `state` mutex before calling `model.observe_input` (preserving canonical lock order `terminal_control -> session -> ModelActor`).
   - If `let (Some(model), Some(input)) = (model.as_ref(), input.as_ref())`, call `model.observe_input(input)`.
   - Still under the **same `terminal_control` lock** (so desktop control cannot flip between observation and queueing bytes), if `!bytes.is_empty()`, call `self.queue_terminal_input(id, bytes)?` **once** with the full `bytes` slice. Passing `bytes` as one `TerminalInput::send` call preserves `input_writer.rs`'s single-large-write admission rule (`queued == 0` accepts a >1 MiB paste atomically without mid-paste partial-write rejection).
   - Release `terminal_control`; only after `desktop_typed_input` returns (so non-empty `bytes` have been queued on `TerminalInput` or already completed by `native-term-input-<id>`) does the input worker drop `_pending_input` (`PendingDesktopInput`).

### 2.6 Concurrency, disconnect and `#1530` invariants

- **Zero `#1530` admission gap:** one `wire::TYPED_INPUT` frame carries both observation and bytes under one `PendingDesktopInput` guard from connection-reader acceptance through `observe_input` and `queue_terminal_input`, handing off cleanly to `TerminalInput::has_pending()` (until `native-term-input-<id>` finishes writing). There is no inter-frame gap for either shells (which skip `has_recent_local_input`) or idle agents (even if `model.observe_input` blocks longer than the 2 s `RECENT_LOCAL_INPUT_WINDOW`!), and 0-byte encoded pastes hold the guard through `observe_input` and cleanly release afterward.
- **Socket admission vs. daemon queue admission:** `SocketTransport::typed_input` makes one `try_send` call per logical typed input (eliminating torn client-side queue admission), and `desktop_typed_input` verifies `TerminalInput` capacity under `terminal_control` before mutating `InputTracker` (eliminating daemon-side tracker mutations when `TerminalInput` is full). Later PTY write failures after enqueue stay on the existing `session/input-error` path (`output.rs:1638-1691`).
- **Exact `Composing` vs. `Enter` ordering & disconnect safety:** `InputEvent::Key` and `InputEvent::Paste` never mutate `control.compositions`; `wire::TYPED_INPUT` strips `Composing`; genuine `Composing` RPCs wait on `InputWork::Barrier` outside `owners` and then execute under `owners`, staying serialized with `clear_connection_compositions` on disconnect.
- **Canonical lock order preserved:** `terminal_control -> delivery_gate.state -> session -> ModelActor -> pending_desktop_input -> InputWriter.state` (`session/manager/output.rs:1160`) is unchanged.

### 2.7 Phase 2 tests

- `crates/runner-app/src/terminal/ime.rs` (or `control/tests.rs`): test repeated ordinary `replace_text_in_range` / `commit_text` calls through `TerminalInput` with a transport recording `typed_input` separately from `call(Request::terminal_observe_input)` — asserting `0` `terminal_observe_input` RPCs for ordinary printable typing; test failed `set_composing(true)` start followed by another `replace_and_mark_text` preedit update re-sending `Composing(true)` on the app recording transport; test `Composing(false)` on commit/cancel and preserved pending-clear retries on transient failure and handover.
- `crates/runner-daemon/src/daemon/server_tests.rs`:
  - Recording-peer / `dispatch_observer` test proving `SocketTransport::typed_input` and `ManagedTransport::typed_input` (for keys and pastes) emit `wire::TYPED_INPUT` and `0` `Request::terminal_observe_input` RPCs, plus daemon-side test confirming recovered `Request::terminal_observe_input(Composing { composing: true })` populates `control.compositions` and triggers actual CLI refusal (`"active input composition"`, `manager/output.rs:1206-1210`).
  - Deterministic fake PTY writer test proving `InputTracker` observes key/paste input before PTY echo reaches `TerminalModel`.
  - `#1530` admission tests for **both** `session_send` and `session_send_key` on **both** a shell and an idle agent (never pausing a concurrent CLI call inside `terminal_control`, which would deadlock `write_admission_snapshot` / `output.rs:1161`!):
    1. Gate at pre-handoff `input_handoff_gate` (outside `terminal_control`): assert both CLI verbs refuse with `"desktop input"` on shell and idle agent, including after advancing the clock past the 2 s `RECENT_LOCAL_INPUT_WINDOW` via `clock::at` on the CLI caller thread (`session/clock.rs:19-34`).
    2. Inside `desktop_typed_input` (under `terminal_control`): assert `core.sessions.has_pending_desktop_input(&id)` is directly true across `observe_input` and until `queue_terminal_input` returns.
    3. Second CLI refusal point after `terminal_control` is released and the connection `PendingDesktopInput` guard is gone: pause the session's `native-term-input-<id>` worker after enqueue and before `model.write_input`, and assert both `session_send` and `session_send_key` refuse via `TerminalInput::has_pending()`.
  - Busy-queue rejection test: saturate `TerminalInput` past `INPUT_QUEUE_LIMIT`, send `wire::TYPED_INPUT` (`Enter`), assert rejection with `"input queue ... is full"` and **unchanged `model.input_reset_guard()` / `InputTracker` revision**.
  - `Composing` ordering barrier test: gate `input_tx` on an `Enter` (`wire::TYPED_INPUT`), dispatch `Request::terminal_observe_input(Composing { composing: true })`, verify it waits behind the barrier without holding `owners` (and aborts cleanly on connection cancellation/disconnect), then release and assert `Submit` is observed before `Composing(true)`.
  - Edge cases: saturated/closed writer queue (no orphaned observation), oversize `> MAX_FRAME` paste rejected atomically before enqueue, multi-chunk (>64 KiB) paste delivered atomically in one `wire::TYPED_INPUT` frame, 0-byte encoded paste (empty / ESC-only unbracketed) observed with no `session/input-error`, controller change to browser returning error cleanly without applying observation, `Composing` rejected by `SocketTransport::typed_input` in debug and release builds and ignored if smuggled on raw `wire::TYPED_INPUT` while `Request::terminal_observe_input(Composing)` still clears on disconnect, remote target on `wire::TYPED_INPUT` skipping observation without `session/input-error`, and connection disconnect while gated releasing `PendingDesktopInput` cleanly.
- `crates/runner-cli/tests/daemon_process.rs`: real isolated daemon socket/pipe end-to-end echo and draft-hold test over `SocketTransport` and `ManagedTransport` (both keys and pastes).
- `crates/runner-app`: existing `terminal::control::tests` and `terminal::input::tests` pass unchanged via `Transport::typed_input`'s default implementation.

Rerun Phase 0 benchmarks after Phase 2 and compare against Phase 0 and Phase 1 numbers in `docs/tests/runs/818-terminal-round-trips-both.md`.

## Phase 3 (conditional). Session-local observation on `start_terminal_input`

**Trigger.** Implement Phase 3 **only if** Phase 2's matched W3 vs. W4 benchmark **plus** scoped wait attribution (or a controlled blocked-actor test separating `model.observe_input` wait from `session.lock()` across `feed_output` at `output.rs:2184-2227`) shows `model.observe_input` holding `terminal_control` still causes meaningful cross-session stalls. Otherwise skip Phase 3 and record the measured numbers and skip rationale in `docs/tests/runs/818-terminal-round-trips-both.md`.

### Required invariants if Phase 3 is triggered

1. **Dedicated actor-serialized `observe_epoch` bound to the installed `TerminalModel` (never `model.input_reset_guard()`):**
   - `InputTracker::reset_guard()` (`input_state.rs:171-175,558`) increments on every `Key`/`Paste`, so capturing it would drop back-to-back queued keystrokes.
   - Bind `observe_epoch` to the **installed `TerminalModel`** (starting at `0` on each newly created `TerminalModel`, with an `AtomicU64` mirror updated under `terminal_control` and pushed to the actor via `ModelCommand::AdvanceObserveEpoch { epoch }`). Do **not** store an unbound epoch on `SessionState`: `attach.rs:107-108` and `manager/terminal.rs:691-692` call `set_session_controller` *before* installing the `TerminalModel`, so an inherited `Browser` controller would otherwise desynchronize a session-level epoch from the freshly installed model and break typing after Take back.
   - **Invalidate at BOTH confirmed handover sites, only on the currently installed `TerminalModel`:**
     - `ControlState::set_session_controller` (sibling panes when transitioning away from `Controller::Desktop` and `state.terminal` is installed);
     - `SessionManager::resize_controlled` (`output.rs:1929`, primary pane in `browser_resize`, on the confirmed `if controller_changed` branch — after `self.runtime.resize(...)` succeeds **and** on valid paths that skip `runtime.resize` such as Windows cell-only at `:1908-1927`, never on a rolled-back resize failure).
   - **Serialize `reset_input_state` without races or lock inversions:**
     - Route `Request::terminal_reset_input_state` (whose wire reply remains `()`, `protocol/api.rs:116`) through `SessionManager::reset_terminal_input_state(id, guard)` under `terminal_control`: if `state.terminal_input.as_ref().is_some_and(TerminalInput::has_pending)` is true, return `Ok(())` immediately without touching the actor (newer desktop input is already queued, so `guard` is stale and tracker revision/state must stay unchanged). Otherwise clone `model`, drop `state` mutex, call `model.reset_input_state_checked(guard)` (returning `ResetOutcome::Applied(Option<InputObservation>) | StaleGuard` internally on `TerminalModel` to distinguish an idle reset returning `None` from a stale guard), release `terminal_control`, and ONLY THEN call `model.publish_input(observation)` — never holding the `session` mutex across `publish_input` (`model.rs:761`, `bookkeeping.rs:441`).
2. **Unified queue item, byte+frame bounds, `Composing` session barrier and stale paired byte policy:**
   - Change `TerminalInput`'s channel item in `crates/runner-daemon/src/session/manager/terminal.rs` to:
     ```rust
     enum QueuedTerminalInput {
         Typed {
             input: Option<InputEvent>,
             expected_epoch: u64,
             bytes: Vec<u8>,
         },
         RawBytes(Vec<u8>),
         Barrier(tokio::sync::oneshot::Sender<()>),
     }
     ```
   - **Extend the `Composing` ordering barrier through `TerminalInput`:** in Phase 3, `InputWork::Barrier` on the connection input worker only proves `desktop_typed_input` enqueued onto `TerminalInput`, not that `native-term-input-<id>` has observed a queued `Enter`. When `Request::terminal_observe_input` arrives for `session_id`, after `InputWork::Barrier` fires (or by having `InputWork::Barrier` forward `QueuedTerminalInput::Barrier(tx)` onto that session's `TerminalInput` FIFO), await completion of the session barrier **outside `owners` and `terminal_control`** (cancellable on `local.cancelled()` / request deadline) so `Composing(true)` never overtakes a queued `Enter` on `native-term-input-<id>`.
   - Account for **both** retained event payload bytes (estimated/actual text length of `input`) and `bytes.len()` in `queued`, alongside a bounded `queued_frames` cap, so memory behind a wedged actor stays strictly bounded.
   - On `native-term-input-<id>`, for `QueuedTerminalInput::Typed { input, expected_epoch, bytes }`:
     - Send `ModelCommand::ObserveInputAtEpoch { input, expected_epoch, reply }` to `TerminalModel`, which checks `self.observe_epoch == expected_epoch` **atomically inside the actor turn** before mutating `InputTracker` and returns `ObserveOutcome::Applied(Option<InputObservation>) | StaleEpoch`.
     - Define `ObserveOutcome::Applied` as the acceptance point for the pair: if `Applied(obs)`, call `model.publish_input(obs)` (holding no session lock) and, **only when `!bytes.is_empty()`**, write `bytes` via `model.write_input(&bytes)` (preserving the empty-paste guard since `model.rs:871-875` forwards even empty slices to the host, which takes a delivery ticket and applies an input event at `output.rs:1592-1601,1658`; a later handover between `Applied` and `write_input` does not retract already-accepted bytes).
     - If `ObserveOutcome::StaleEpoch` (desktop lost control via handover before actor acceptance): skip **both** the stale observation and its paired `bytes`.
     - Decrement `queued` and `queued_frames` after processing finishes.
3. **Full router delivery-gate coverage (`has_pending()`):**
   - Update `manager/terminal.rs:1107` (`queue.queued.load(...) != 0`) to `queue.has_pending()`.
   - Also check `session.terminal_input.as_ref().is_some_and(TerminalInput::has_pending)` in `delivery_readiness`, `report_readiness` (covering `reserve_report` and `reserve_delivery`), and `resubmit` (`bookkeeping.rs:302,400-425`, `session/manager/mod.rs:399-439`), returning `DeliveryReadiness::RecentlyTyping(Duration::from_millis(100))` / `Ok(false)` on `resubmit`, because those paths bypass the draft-offer check and `note_local_input_observed` deliberately does not extend router holds.
4. **Synchronous caller stability, test-helper adaptation & Phase 3 tests:**
   - Keep `observe_terminal_input` synchronous for direct RPC callers (`Request::terminal_observe_input`, `pane_io/tests.rs:3561-3607`) while routing `desktop_typed_input` onto `TerminalInput`. Adapt `record_terminal_input` (`manager/terminal.rs:1021-1028`, which returns `Receiver<Vec<u8>>`) and `session/manager/terminal/tests.rs:2449,2486` (which asserts raw bytes) to handle the `QueuedTerminalInput` enum.
   - Add regression tests for: back-to-back queued typed inputs sharing the same epoch, newly installed covered pane inheriting `Browser` then Take back + typing, paused stale apply after primary handover (`browser_resize` including skipped-ioctl controller change) and sibling handover (`set_session_controller`), rolled-back `browser_resize` preserving the epoch, `Request::terminal_reset_input_state` returning `Ok(())` with **unchanged `input_reset_guard()` / tracker state** while `TerminalInput::has_pending()` is true (plus direct `TerminalModel` unit test for `ResetOutcome::StaleGuard` and idle `Applied(None)`), stale paired bytes dropped on handover vs. accepted bytes preserved after `Applied`, gated `native-term-input-<id>` `Enter` → `Composing(true)` session-barrier ordering, and router `reserve_report` / `reserve_delivery` / `resubmit` waiting on `has_pending()`. Rerun Phase 0 benchmarks after Phase 3.

## Documentation updates

Update two architecture documents as each PR ships its behavior (no `docs/guide/` changes):

- **PR A (Phase 1):** update [docs/arch/arch.md](../arch/arch.md) §5 (`5.1 Topology at a glance`) and [docs/arch/process-model.md](../arch/process-model.md) (`Per-session workers and output`) to record that terminal metadata (`live_cwd`, shell title, delivery hold) updates via `terminal/metadata-changed` (including OSC 7 `live_cwd_changed`), `session/updated` and `router/delivery-blocked` events plus `"daemon/lagged"` reconciliation and bounded fetch retries rather than per-output polling.
- **PR B (Phase 2):** update [docs/arch/arch.md](../arch/arch.md) §5 and [docs/arch/process-model.md](../arch/process-model.md) (`Input and resize`) to document idle `set_composing(false)` removal on ordinary printable keys, unified `wire::TYPED_INPUT` frames alongside `wire::INPUT` and `wire::RESIZE` on the connection input worker, single-guard `PendingDesktopInput` coverage across `wire::TYPED_INPUT` and `wire::INPUT`, and the `Composing` input-FIFO barrier outside `owners`.

## Verification and delivery

### Automated gates

- Compile-check all benchmarks without running: `cargo bench --locked --workspace --no-run --features runner-app/test-support,runner-terminal/test-support`.
- Formatting and Clippy: `make fmt` / `make clippy` (workspace `--all-targets -- -D warnings`).
- Scoped crate tests: `cargo test -p runner-core -p runner-terminal -p runner-daemon -p runner-cli -p runner-app` (or `make verify` before each PR handoff).
- Stress loop (`>= 20` runs, stated in handoff) via nextest on every new or modified test waiting on real threads, sockets, timers or daemon services:
  - **PR A:** `runner-terminal` (mirror, retry, lag, OSC 7 model tests), `runner-daemon` (OSC 7 host/event tests) and `runner-app` (reconciled `control`, `remote_client` tests).
  - **PR B:** `runner-daemon` (server, barrier, `#1530`, busy-queue and Phase 3 tests), `runner-cli` (`daemon_process` tests) and `runner-app` (`ime` tests).
- CI green on both `Rust / macOS` and `Rust / Windows` (plus `Core review` label check).

### Benchmark gates (macOS and Windows)

Record numbers progressively in `docs/tests/runs/818-terminal-round-trips-both.md`:

- **PR A (Phase 0 baseline vs. after Phase 1):** `output_metadata_rpcs == 0` in clean steady-state windows (no lifecycle/recovery overlap) during quiet echo, 50 MiB burst and contended streaming (with zero lag/input-error/timeout/early-exit; windows with recovery overlap still retain latency and `resync_count` metrics), and `resync_count` does not regress.
- **PR B (after Phase 2, and Phase 3 if triggered):** `observe_input_rpcs == 0` during typing and paste (verified positively against Phase 0 baseline and at wire level in Phase 2 tests), `send_text()` caller-side `call_p99_ms` and `call_max_ms` drop to enqueue-only latency (no daemon reply wait), quiet `echo_p99_ms` stays within `0.1 ms` of baseline (or improves), contended W3/W4 `echo_p99_ms` / `echo_max_ms` improve or remain within host noise, and `resync_count` (transport `Resync` + post-setup reattaches) does not regress.

### Live QA

Run each PR's scoped checks from [818-terminal-round-trips.md](../features/818-terminal-round-trips.md#live-checks) in the development app via its `neon trio` `qa` slot on macOS, appending both PRs to `docs/tests/runs/818-terminal-round-trips-mac.md` (and on Windows as a follow-up pass on the Windows PC; note Windows lacks built-in Unix shell integration in `shell_integration.rs:30-35`, so Windows Live cwd and Shell title checks use explicit OSC 7 / OSC 0 emitters or record the platform gap explicitly; keep `needs-live-test` on a PR while any required check on any platform remains open):

- **PR A:** Live `cwd` and Shell title.
- **PR B:** `TERM-INPUT-01`, `TERM-IME-01`, `TERM-INPUT-03`, `MIS-DRAFT-01`, `CLI-IO-01` (typing/IME refusal slice), Typing under load with 4 streaming shells, plus targeted `REMOTE-TERM-03` takeover if Phase 3 lands.
