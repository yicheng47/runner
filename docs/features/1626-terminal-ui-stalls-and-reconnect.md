# Eliminate terminal bridge/store main-thread stalls and false daemon crash disconnects

Tracking issue: [#1626](https://github.com/yicheng47/runner/issues/1626). No new screen or layout change; one existing workspace banner gains an accurate message for repeated transport drops against a still-live daemon. The change touches the client protocol transport (`runner-core/src/protocol/{socket,managed}.rs`), runnerd's connection server (`runner-daemon/src/daemon/server.rs`), `runner-terminal`, and `runner-app`, so its pull request carries `core-review` and `needs-live-test`.

Line references are to `origin/main` at `84b97140` (2026-12-08, `v0.21.2` + subsequent UI fixes).

## Motivation

During active multi-agent missions with heavy terminal output (such as a 3-slot mission running `@coder`, `@reviewer`, and `@qa`), Runner `0.21.2` has exhibited 10–40 s GPUI main-thread freezes (`main-thread turn stalled` with `breadcrumb="root.render"` and `breadcrumb="root.store_update"`), disconnects from a healthy `runnerd` (`forwarding failed: channel closed`), and immediate circuit-breaking into the danger banner `"Runner's background service keeps crashing. Sessions are stopped until it runs again."` even though `runnerd` kept the same PID and all agent sessions kept running.

Investigation of the reported logs (`attach 10089 / 3966 / 3976` and `attach 4392 / 4409 / 4398`) separated a log misreading from three genuine defects:

- **Not a 10,000-attach storm.** The `{id}` in `terminal {session} attach {id} forwarding failed: channel closed` (`crates/runner-daemon/src/daemon/server.rs:1611`) is `SocketTransport.next`, a connection-wide frame ID shared across every RPC (`crates/runner-core/src/protocol/socket.rs:844`) and every terminal attach (`socket.rs:949`). Most of that counter growth comes from [#818](https://github.com/yicheng47/runner/issues/818) (`MirrorActor::drain_mailbox_slice` polling `terminal_metadata` every 8 frames), with occasional `TerminalFrame::Resync` re-attaches when a mirror's bounded `PushMailbox` (64 frames / 4 MiB) overflows.
- **Real defect 1 — Main-thread blocking in `root.render`, `root.store_update`, `runtime_event_task`, and terminal attachment.** GPUI's main thread blocks synchronously on `TerminalBridge::sessions` locks held across network attach RPCs, on `MirrorActor` `rx.recv()` waits while the actor is blocked in RPCs, and on synchronous daemon RPCs during store updates, runtime refreshes, and terminal configuration.
- **Real defect 2 — False daemon-crash classification and sticky `manual_retry`.** `ManagedTransport` counts any socket disconnect against the 2-in-5-minute daemon crash cap before checking whether `runnerd` is still alive, never expires `manual_retry = true` after a healthy recovery, and never tells `AppStore` whether a reconnect reached the same live `runnerd` PID or a newly spawned one.
- **Real defect 3 — Missing disconnect-cause logs.** Neither `SocketTransport::disconnect` nor `runnerd`'s `connection()` logs unexpected disconnect errors at `WARN` level, so default logs hide what dropped the socket while emitting a burst of confusing `attach <frame_id> forwarding failed: channel closed` lines.

## Current behavior

### 1. `TerminalBridge` lock contention and synchronous event-thread work

1. `NativeRoot::render_app_shell` runs `self.sync_theme(window, cx)` on every GPUI render frame (`crates/runner-app/src/surfaces/app_shell/mod.rs:115`). `sync_theme` unconditionally calls `self.apply_terminal_palette(cx)` -> `bridge.set_palette(...)` (`crates/runner-app/src/surfaces/app_shell/actions.rs:60-80`).
2. `TerminalBridge::set_palette` acquires `self.sessions.lock()` **before** checking `if *current == Some(palette)` (`crates/runner-terminal/src/terminal.rs:5439-5450`). When the palette changes, it also holds `self.sessions.lock()` across `self.send_palette(palette)` (synchronous 10 s-timeout RPC) and across every mirror's `session.set_palette(palette)` (`rx.recv()`).
3. Meanwhile, `TerminalBridge::attach` holds `self.sessions.lock()` across `TerminalMirror::attach(...)` (`terminal.rs:5358-5377`), which performs a synchronous `attach_with_visibility` RPC (up to 10 s), `restore_owned`, and `refresh_metadata` (up to 10 s). `AppStore::wake_task` (`crates/runner-app/src/app_store.rs:621`) and `NativeRoot::attached_titles` (`crates/runner-app/src/surfaces/root/mod.rs:332`) acquire `self.sessions.lock()` on the GPUI main thread as well.
4. `ManagedTransport::emit` calls `observer.event(event.clone())` synchronously on the single `runnerd-reconnect` thread before forwarding the event to `self.events` (`crates/runner-core/src/protocol/managed.rs:250-261`). `TerminalBridge::handle_event` (`terminal.rs:5386-5424`) runs blocking network I/O there: `send_palette()`, serial `mirror.reattach()` for every mirror, and `attach_live_sessions()` on `daemon/reconnected`; `self.attach(id)` on `session/spawned`; and `mirror.refresh_metadata()` on every `session/updated`.

### 2. `MirrorActor` blocking on network RPCs and UI-thread `rx.recv()` / RPC waits

1. `MirrorActor::drain_mailbox_slice` calls `self.shared.refresh_metadata()` synchronously on the actor thread (`terminal.rs:2566-2569`), and `MirrorActor::attempt_resync` calls `self.shared.attach_for_sync()` (up to 10 s) followed by `self.restore(...)` and `self.shared.refresh_metadata()` (up to 10 s) synchronously on the actor thread (`terminal.rs:2481-2511`).
2. While `MirrorActor` is blocked in any RPC, it cannot drain `cmd_rx`. Any UI-thread call that waits on `rx.recv()` — `TerminalElement::prepaint` calling `viewport_snapshot()` when `viewport_dirty` (`crates/runner-app/src/terminal/element.rs:1812`, `terminal.rs:4425-4430`), `AttachedChat::for_session` calling `terminal.set_palette`, `configure_terminal`, and `terminal.view()` (`crates/runner-app/src/surfaces/terminal_attachment.rs:13-29`), or `apply_terminal_settings` (`crates/runner-app/src/surfaces/settings/page/mod.rs:1392-1399`) — stalls GPUI's main thread for the full RPC duration.
3. `TerminalMirror::configure` (`terminal.rs:4395-4421`) also invokes `self.shared.client.terminal_configure(...)` synchronously on the caller's (UI) thread, even when switching tabs onto an already-configured mirror.

### 3. Main-thread daemon RPCs in `root.store_update`, `runtime_event_task`, and mission workspace

1. `NativeRoot::handle_app_store_update` (`crates/runner-app/src/surfaces/root/store.rs:18-34`) clears `self.usage` daemon sync state whenever `store.daemon_disconnected` is true, and on recovery runs `core.usage_set_checked(...)` and `core.usage_set_enabled(...)` synchronously on the GPUI main thread (up to 10 s each, sharing the connection's `MAX_CONNECTION_IN_FLIGHT_REQUESTS = 8` cap at `server.rs:494`).
2. `runtime_event_task` (`crates/runner-app/src/surfaces/root/init.rs:129-175`) runs three sequential synchronous `runtime_status_list` RPCs (`usage_installed`, `core.runtime_status_list`, and `agents_with_updates`) inside `weak.update_in` on the GPUI main thread whenever `runtime/changed` arrives.
3. `MissionWorkspace::open_mission` (`crates/runner-app/src/surfaces/mission_workspace/attach.rs:25`), `sync_mission_grid_hint` (`attach.rs:378`), and `NativeRoot::request_model_catalog` (`crates/runner-app/src/surfaces/root/mod.rs:340`) make fire-and-forget daemon RPCs synchronously on the GPUI main thread.

### 4. False daemon-crash circuit breaker and missing disconnect-cause logs

1. On any `daemon/disconnected` event, `ManagedTransport` (`crates/runner-core/src/protocol/managed.rs:116-132`) checks `if manual_retry || restarts.len() >= 2` and pushes `now` into `restarts` **before** checking whether `runnerd` is still alive. If the socket dropped while `runnerd` stayed up on the same PID, a third drop within 5 minutes (the first two each push an entry, and the check runs before the push), or a single drop hours after an earlier Retry (because `manual_retry = true` at line 153 is never reset), pause recovery and emit `{"restart_limit": true}`, displaying `RESTART_LIMIT_NOTICE` (`"Runner's background service keeps crashing. Sessions are stopped until it runs again."`).
2. On any single disconnect that auto-reconnects to the same live `runnerd`, `AppStore` (`crates/runner-app/src/app_store.rs:760-781`) still treats `DaemonNotice::Stopped` -> `daemon/reconnected` as a daemon crash and shows `"Background service restarted · N sessions stopped"`, because `daemon/reconnected` carries no `same_daemon` indicator.
3. `SocketTransport::disconnect` (`crates/runner-core/src/protocol/socket.rs:508-534`) never logs `reason`, and `runnerd` logs client connection errors (including the 10 s `write_frame` timeout at `server.rs:1016-1019`) only at `log::debug!` (`server.rs:301`). Meanwhile `forward_terminal` logs every active stream at `WARN` as `terminal {session} attach {id} forwarding failed: channel closed` (`server.rs:1611`) even during normal teardown after `cancel` is set.

## Scope

In scope:

- Making `TerminalBridge` lock acquisition non-blocking with respect to network RPCs, fixing `set_palette` lock ordering, and moving `TerminalBridge::handle_event` network work onto a dedicated background worker with UI attach wake-up.
- Decoupling `MirrorActor`'s command loop from blocking daemon RPCs (`refresh_metadata` and `attempt_resync`'s `attach_for_sync`) and removing synchronous RPC waits from `TerminalMirror::configure` and UI render/attach paths.
- Moving synchronous daemon RPCs in `root.store_update`, `runtime_event_task`, `open_mission`, `sync_mission_grid_hint`, and `request_model_catalog` off GPUI's main thread.
- Distinguishing live-daemon socket reconnects from actual daemon crashes/restarts in `ManagedTransport` and `AppStore`, expiring `manual_retry` after the 5-minute window, and guarding tight same-daemon drop loops with backoff and an accurate transport notice.
- Logging unexpected socket disconnects at `WARN` level on both client and daemon sides and clarifying `forward_terminal` teardown logging.

Out of scope:

- Removing per-frame `terminal_metadata` polling and making keystroke observations one-way — tracked and specified in [#818](https://github.com/yicheng47/runner/issues/818). `#1626` is designed to work cleanly both before and after `#818` lands: moving `refresh_metadata` and `attempt_resync` off `MirrorActor`'s command loop stops `#818`'s metadata traffic from stalling GPUI immediately, and when `#818` Phase 1 lands it simply stops enqueuing per-frame metadata refreshes on the background worker.
- Bounded PTY output pacing / flood backpressure ([#1267](https://github.com/yicheng47/runner/issues/1267)) and remote-control route hardening ([#1263](https://github.com/yicheng47/runner/issues/1263)).
- Changing the `WorkspaceBanner` layout, visual tokens, or `Open log` / `Try again` actions ([#1529](https://github.com/yicheng47/runner/issues/1529)).

## Design

### Phase 1: Non-blocking `TerminalBridge` and async lifecycle dispatch (`crates/runner-terminal`, `crates/runner-app`)

#### 1.1 `TerminalBridge::set_palette` fast path and lock discipline

In `crates/runner-terminal/src/terminal.rs`:

- Check `self.palette` **first** in `TerminalBridge::set_palette`:
  - Lock `self.palette`; if `*current == Some(palette)`, return immediately without locking `self.sessions`, without sending an RPC, and without touching any mirror.
  - Otherwise store `*current = Some(palette)`, drop `self.palette`, clone the mirror `Arc`s under a brief `self.sessions.lock()` and drop `self.sessions`.
  - Apply the palette to each mirror via `TerminalMirror::set_palette` (non-blocking, see Phase 2.2), and enqueue the daemon `terminal_palette` update onto `TerminalBridge`'s background RPC worker using latest-wins coalescing (keeping the newest palette if multiple theme previews arrive in flight).
- Keep `self.palette` and `self.sessions` locks strictly disjoint (never hold both at the same time), eliminating any lock-order hazard between `set_palette`, `attach`, and `handle_event`.

#### 1.2 Off-lock single-flight `TerminalBridge::attach`

In `crates/runner-terminal/src/terminal.rs`:

- Never hold `self.sessions.lock()` across `TerminalMirror::attach(...)`.
- Add a per-session single-flight map (`attaching: Mutex<HashMap<String, Arc<InFlightAttach>>>`) plus a per-session monotonic epoch map (`session_epochs: HashMap<String, u64>` inside `self.sessions`'s guarded state, bumped on `session/exit`, `session/archived`, and `session/spawned` removal):
  1. Lock `self.sessions`: if `session_id` already has a mirror, return `Ok(Arc::clone(mirror))`; otherwise capture `start_epoch` and drop `self.sessions`.
  2. Claim or join the `InFlightAttach` entry for `session_id` under `self.attaching`. Waiters block only on that session's `Condvar` — never on `self.sessions` — so `bridge.session()`, `bridge.titles()`, `bridge.set_palette()`, and attaches for other sessions never contend.
  3. The single leader runs `TerminalMirror::attach(...)` completely off all `TerminalBridge` locks, installs `graphics_observer` and current `palette` from brief lock reads, and then briefly locks `self.sessions`:
     - If `current_epoch == start_epoch`, insert the mirror into `self.sessions`.
     - If `current_epoch != start_epoch` (the session exited, was archived, or respawned while attach was in flight), discard the stale mirror instead of inserting it.
  4. Remove the `InFlightAttach` entry and notify waiters.

#### 1.3 Asynchronous `TerminalBridge::handle_event` and UI attach wake-up

In `crates/runner-terminal/src/terminal.rs` and `crates/runner-app/src/`:

- Give `TerminalBridge` a dedicated background lifecycle worker (plus a small bounded worker pool — e.g. up to 4 threads or scoped per-reconnect wave — so `daemon/reconnected` reattaches mirrors concurrently rather than serially waiting 10 s × N sessions):
  - `handle_event` runs fast in-memory updates immediately and returns without blocking `ManagedTransport::emit` (`runnerd-reconnect` thread):
    - `"session/exit"` | `"session/archived"`: remove `id` from `self.sessions`, bump `session_epochs[id]`, call `(self.waker)(id)`.
    - `"session/spawned"`: remove any prior `id` from `self.sessions`, bump `session_epochs[id]`, enqueue an async `AttachSession { id, epoch }` job. Once the background attach succeeds and inserts into `self.sessions`, it calls `(self.waker)(id)`.
    - `"session/updated"`: enqueue a coalesced per-session `RefreshMetadata(id)` job (a `HashSet<String>` of pending IDs so bursts of `session/updated` collapse to one `terminal_metadata` call per session rather than queuing unboundedly). When metadata changes, call `(self.waker)(id)`.
    - `"daemon/reconnected"`: bump a `reconnect_generation: AtomicU64`, enqueue a coalesced `Reconnect { generation }` job. The worker sends the latest palette, reattaches existing mirrors concurrently (skipping stale work if `reconnect_generation` advanced), runs `attach_live_sessions()` off the `self.sessions` lock, and calls `(self.waker)(id)` for each attached/reattached session.
  - Because `TerminalBridge::attach_live_sessions` and `TerminalBridge::attach` remain public synchronous APIs used by startup (`AppStore::prepare_initial` on a background thread) and tests, keep them synchronous while only `handle_event` dispatches asynchronously.
- Wire UI attach wake-up in `runner-app` so panes never wait forever on `"Attaching terminal…"` if `session/spawned` reaches the UI before the background `TerminalBridge::attach` finishes:
  - In `NativeRoot`'s `_store_subscription` (`crates/runner-app/src/surfaces/root/init.rs:429-454`): in addition to `next_tab != prev_tab`, check whether any `Running` session in the active tab is missing from `self.attached` while now present in `store.bridge.session(id)`. If so, call `ensure_owned_active_tab_attached(window, cx)` (and restore terminal focus if the pane was waiting on attach).
  - In `MissionWorkspace`'s `_store_subscription` (`crates/runner-app/src/surfaces/mission_workspace/state.rs:389-392`): if `self.is_active(cx) && !self.secondary && !self.presentation.is_remote()` and any open member or drawer `Running` session is missing from `self.attached` while now present in `store.bridge.session(id)`, call `ensure_mission_terminals_attached(window, cx)`.
  - Ensure `AppStore::wake_task` (`crates/runner-app/src/app_store.rs:617-641`) always bumps `revisions.terminal_wake` and notifies when a newly attached `id` appears in `bridge.session(&id)` (it already inserts into `this.terminal_labels` on first sight, setting `labels_changed = true`; add an explicit unit test covering the case where a new mirror's initial title/cwd/control is empty/default so `terminal_labels.insert` still flips `labels_changed = true`).

### Phase 2: Decouple `MirrorActor` and UI terminal methods from blocking RPCs (`crates/runner-terminal`, `crates/runner-app`)

#### 2.1 Asynchronous `attempt_resync` and `refresh_metadata` off `MirrorActor`

In `crates/runner-terminal/src/terminal.rs`:

- `MirrorActor::run` must **never** perform blocking daemon RPCs on the actor thread.
- **Resync off-actor:**
  - When `MirrorActor` encounters `TerminalFrame::Resync`, `handoff_resync_needed`, or a `DecodeRetry` deadline, it increments `self.resync_generation` (unless a resync for the current epoch is already in flight), drops `self.active_subscription`, and dispatches the blocking `shared.attach_for_sync()` + `shared.client.terminal_metadata(...)` onto a lightweight background sync worker (shared across mirrors or per-bridge, bounded so resyncs don't spawn unbounded OS threads).
  - When the worker completes, it sends `MirrorCommand::CompleteResync { generation, result }` to `cmd_tx`.
  - `MirrorActor` ignores stale generations (e.g. after `StopFrames`, `reattach`, `Shutdown`, or a newer `Resync`). For the current generation, it runs `self.restore(attachment.snapshot)`, updates `controller`, calls `finish_attach_visibility`, calls `install_subscription(attachment.frames)`, updates `shared.metadata`, and calls `wake_viewers()`.
  - If `attach_for_sync()` fails (e.g. daemon disconnected), `MirrorActor` clears `resync_in_flight` and leaves `active_subscription = None`, retaining the last published viewport until `daemon/reconnected` runs `reattach()`.
  - If `restore()` fails, `MirrorActor` schedules `DecodeRetry::next(...)` as today.
  - While resync is in flight, `MirrorActor` continues servicing all UI commands (`SyncViewport`, `SetPalette`, `Configure`, `Mode`, `WithScreen`, `KittyImagePixels`, `Shutdown`) immediately against the retained prior terminal state.
- **Metadata refresh off-actor:**
  - Replace the synchronous `self.shared.refresh_metadata()` call in `MirrorActor::drain_mailbox_slice` (`terminal.rs:2567`) with a coalesced non-blocking request (`shared.request_metadata_refresh()` using an `AtomicBool` `metadata_refresh_pending` + `metadata_refresh_in_flight` pair dispatched on the background worker, which updates `shared.metadata` and calls `wake_viewers()` only when title/cwd/controller actually changed).
  - Keep `TerminalMirror::refresh_metadata()` synchronous only for explicit callers on background threads (`connect`, `reattach`) and tests. When `#818` Phase 1 lands and removes the `drain_mailbox_slice` trigger, the coalesced helper still serves `session/updated` cleanly.

#### 2.2 Non-blocking UI `set_palette` and `configure`

In `crates/runner-terminal/src/terminal.rs` and `crates/runner-app/src/surfaces/terminal_attachment.rs`:

- **`TerminalMirror::set_palette` (`terminal.rs:4376-4387`):**
  - Check `*self.palette.lock().unwrap() == PaletteState::new(palette)` first; if unchanged, return immediately without sending a command or waking viewers.
  - When changed, update `*self.palette.lock().unwrap()`, send `MirrorCommand::SetPalette { palette, reply: None }` (non-blocking), and have the actor call `self.shared.wake_viewers()` after `self.publish_live_viewport(false)`. Keep a `#[cfg(test)]` or `flush` helper if any unit test relies on synchronous completion.
- **`TerminalMirror::configure` (`terminal.rs:4395-4421`):**
  - Track the last applied `(scrollback, cursor_shape, blinking)` on `MirrorShared` (`Mutex<Option<(usize, CursorShape, bool)>>`). If unchanged, return immediately — eliminating redundant actor round-trips and redundant `terminal_configure` RPCs on every tab switch and `AttachedChat::for_session`!
  - When changed, send `MirrorCommand::Configure { ..., reply: None }` to the actor (which publishes and calls `wake_viewers()`) and dispatch `client.terminal_configure(...)` asynchronously off the calling thread (coalesced latest-wins per session).
- **`TerminalElement::prepaint` (`crates/runner-app/src/terminal/element.rs:1812`):**
  - With `MirrorActor` never blocked on network RPCs, `TerminalMirror::view()`'s `sync_viewport()` (`0 -> 1` transition) completes in microseconds. In `TerminalElement::prepaint`, also ensure `viewport_snapshot()` only blocks when `viewport_dirty` is set (which `view()` already cleared) and never blocks on any network I/O; add a watchdog-safe regression test proving `prepaint` and `AttachedChat::for_session` stay under 50 ms even while a mirror's resync RPC is stalled for 5 s on a mock transport.

### Phase 3: Remove synchronous daemon RPCs from `root.store_update` and `runtime_event_task` (`crates/runner-app`)

1. **`NativeRoot::handle_app_store_update` (`crates/runner-app/src/surfaces/root/store.rs:17-34`):**
   - Replace the two inline synchronous RPCs (`core.usage_set_checked` and `core.usage_set_enabled`) with a generation-guarded background sync on `UsageState`:
     - Add `sync_generation: u64`, `sync_in_flight: Option<(Vec<Runtime>, Vec<Runtime>)>`, and `sync_task: Option<gpui::Task<()>>` to `UsageState` (`crates/runner-app/src/surfaces/app_shell/usage.rs:5-13`).
     - In `clear_daemon_sync()`, clear `checked`, `enabled`, `sync_in_flight`, and bump `sync_generation` (cancelling any stale in-flight task).
     - In `handle_app_store_update`, when `!store.daemon_disconnected` and `(checked, enabled)` differs from confirmed `(self.usage.checked, self.usage.enabled)` and from `self.usage.sync_in_flight`, bump `sync_generation`, record `sync_in_flight`, and spawn a background task via `cx.background_spawn` that calls `core.usage_set_checked` (if needed) and `core.usage_set_enabled` (if needed).
     - On completion in `cx.spawn`, if `sync_generation` still matches, clear `sync_in_flight`, store the confirmed `checked`/`enabled` values for each call that succeeded, and call `cx.notify()` if `usage_set_enabled` returned `Ok(true)`.
2. **`runtime_event_task` (`crates/runner-app/src/surfaces/root/init.rs:72-183`):**
   - Move `runtime_status_list()` out of the foreground `weak.update_in` block into `runtime_events_task` (already on `cx.background_spawn`): when `"runtime/changed"` arrives, fetch `runtime_client.runtime_status_list().ok()` **once** on the background thread and attach the `Option<RuntimeStatusList>` to the channel item.
   - Derive `usage_installed`, `supported`, `verified_supported`, `minimums`, and `agent_updates` directly from that single fetched snapshot in memory (adding pure helpers `usage_installed_from_status` and `agents_with_updates_from_status` in `surfaces/app_shell/usage.rs`), reducing three blocking main-thread RPCs to zero.
3. **Fire-and-forget main-thread RPCs:**
   - `MissionWorkspace::open_mission` (`crates/runner-app/src/surfaces/mission_workspace/attach.rs:25`): move `core.window_set_mission(&window_label, &mission_id, active)` into the existing `cx.background_spawn` load block right before `core.mission_attach(&load_id)`.
   - `MissionWorkspace::sync_mission_grid_hint` (`attach.rs:378`): send `core.mission_grid_hint_set(cols, rows)` on `cx.background_spawn` (coalescing or allowing latest-wins).
   - `NativeRoot::request_model_catalog` (`crates/runner-app/src/surfaces/root/mod.rs:340`): send `core.runtime_request_models(&[runtime])` on `cx.background_spawn`.

### Phase 4: Accurate daemon-crash vs. live-daemon reconnect handling (`crates/runner-core`, `crates/runner-app`)

In `crates/runner-core/src/protocol/managed.rs`:

1. **Track active daemon identity:** store `(welcome.pid, welcome.started_at)` of the connected `SocketTransport` in the `runnerd-reconnect` loop (`prev_identity = (active.welcome.pid, active.welcome.started_at.clone())`).
2. **Probe live daemon before counting a crash:**
   - When `event.name == "daemon/disconnected"` arrives, emit the transient `daemon/disconnected` event (no `restart_limit` yet) and immediately attempt **one non-spawning** `SocketTransport::connect(&owner.launch.daemon_endpoint, hello)` (500 ms connect timeout):
   - **Branch A — Same live daemon (`Ok(reconnected)` with `(reconnected.welcome.pid, reconnected.welcome.started_at) == prev_identity`):**
     - `runnerd` did not crash and sessions are still running. Do **not** touch `restarts` (crash counter) and do **not** check `manual_retry_at`.
     - Track `same_daemon_drops: VecDeque<Instant>` over a 60-second window (`TRANSPORT_DROP_WINDOW = Duration::from_secs(60)`):
       - Evict entries older than 60 s and push `now`.
       - If `same_daemon_drops.len() >= 5`: drop `reconnected`, pause recovery (`recovery_paused = true`, `transport_paused = true`), and emit `daemon/disconnected` with `{"transport_limit": true}` so the UI shows an accurate banner instead of looping forever.
       - If `same_daemon_drops.len() >= 3`: sleep bounded backoff (`250 ms` on 3rd, `1 s` on 4th, waking immediately if `stopping`) before swapping in `reconnected` (or reconnecting after the backoff sleep so we don't hold a stale probe socket across sleep).
       - Swap in the new `SocketTransport`, bump generation, clear `in_use` / `recovery_paused` / `transport_paused`, and emit `daemon/reconnected` with `{"same_daemon": true}`.
   - **Branch B — Daemon died, mismatched, or unreachable (`Err(_)` or different `(pid, started_at)`):**
     - Clear `same_daemon_drops`.
     - Evict `restarts` entries older than 300 s (`RESTART_WINDOW = Duration::from_secs(300)`).
     - Replace `manual_retry: bool` with `manual_retry_at: Option<Instant>`, clearing it once `now.duration_since(at) > RESTART_WINDOW` so a long-healthy daemon after an old Retry regains normal automatic crash recovery.
     - If `manual_retry_at.is_some() || restarts.len() >= 2`: drop any unexpected replacement connection without spawning, set `recovery_paused = true`, and emit `{"restart_limit": true}` -> `RESTART_LIMIT_NOTICE`.
     - Otherwise push `now` into `restarts`, call `connect_or_spawn_with_restart` (or reuse the probe if it already reached a newly spawned matching daemon), update `prev_identity`, and emit `daemon/reconnected` with `{"same_daemon": false}`.
   - **Manual Retry (`resumes.recv()`):** clear `restarts` and `same_daemon_drops`; set `manual_retry_at = Some(Instant::now())` only when recovering from a daemon-crash pause (not `transport_paused`).
3. **Update `AppStore` and banner/toast notices (`crates/runner-app/src/app_store.rs`, `lifecycle.rs`, `surfaces/app_shell/notices.rs`, `i18n/`):**
   - Add `TRANSPORT_LIMIT_NOTICE` in `crates/runner-core/src/protocol/managed.rs`:
     `"Runner lost its connection to the background service repeatedly. Running sessions were not stopped."`
   - Add `DaemonNotice::TransportLost` in `crates/runner-app/src/lifecycle.rs`, mapped from `event.payload["transport_limit"] == true` in `AppStore` (`app_store.rs:661-670`), rendered in the exact same `WorkspaceBanner` (`daemon-crash-banner`, `Open log` + `Try again`) in `surfaces/app_shell/notices.rs:9-17`.
   - On `DaemonEvent::Reconnected { same_daemon }` (`app_store.rs:760-785`):
     - When `same_daemon == true`: clear `daemon_disconnected`, `daemon_notice`, and `error` with **no** `"Background service restarted · N sessions stopped"` toast!
     - When `same_daemon == false` (or legacy payload without `same_daemon`, preserving existing unit tests): keep the existing `crash_recovery_message(this.stopped_session_count)` behavior for `DaemonNotice::Stopped`.

### Phase 5: Disconnect-cause logging and `forward_terminal` clarity (`crates/runner-core`, `crates/runner-daemon`)

1. **`SocketTransport::disconnect` (`crates/runner-core/src/protocol/socket.rs`):**
   - Add `intentional_close: AtomicBool` on `SocketTransport`, set in `Drop` and `send_shutdown`.
   - Pass `source: &'static str` (`"reader"` or `"writer"`) to `disconnect(source, &error.to_string())`.
   - When `!self.intentional_close.load(Ordering::Acquire)`, log:
     `log::warn!("runnerd socket disconnected (source={source}, pid={}): {reason}", self.welcome.pid);`
2. **`runnerd` connection error logging (`crates/runner-daemon/src/daemon/server.rs:301`):**
   - Inspect the error returned by `connection(...)`:
     - Clean client disconnect (EOF / `UnexpectedEof` on `read_frame` with no active write failure, or shutdown cancellation) stays `log::debug!`.
     - Operational errors (`write_frame` 10 s timeout, `BrokenPipe` / `ConnectionReset` during `write_frame`, protocol/decode errors, oversized frames) log at `log::warn!("runnerd client connection={conn_id} disconnected with error: {error}")`.
3. **`forward_terminal` warning cleanup (`crates/runner-daemon/src/daemon/server.rs:1611`):**
   - Rename `attach {id}` to `stream_id={id}` in the log format so it is clearly a connection frame ID rather than a per-terminal attach count.
   - When `cancel.is_cancelled()` is already true (connection teardown is already underway and logged once at connection level), log `forwarding stopped: {err}` at `log::debug!` instead of emitting N redundant `WARN` lines per disconnect; keep `log::warn!` for unexpected per-stream forwarding failures while the connection is still live.

## Decisions

- **Repeated drops to a live daemon pause with an accurate banner (Jason, 2026-12-08).** After 5 same-daemon drops in 60 s, recovery pauses and the existing `WorkspaceBanner` (`Open log` + `Try again`) shows `TRANSPORT_LIMIT_NOTICE`: `"Runner lost its connection to the background service repeatedly. Running sessions were not stopped."`, localized in `crates/runner-app/i18n/{en,zh-hans}.toml`. Same-daemon drops do not retry indefinitely on backoff.
- **Scope is this whole spec, in one pull request (Jason, 2026-12-08).**

## Implementation Phases

1. **Disconnect diagnostics and `ManagedTransport` reconnect fix (Phases 4 & 5).** Add `WARN`-level disconnect-cause logging in `SocketTransport` and `runnerd`, clarify `forward_terminal` logs, separate live-daemon reconnects from crash restarts in `ManagedTransport`, expire `manual_retry_at` after 300 s, and suppress false stopped-session notices in `AppStore` when `same_daemon == true`.
2. **Non-blocking `TerminalBridge` and `MirrorActor` RPC decoupling (Phases 1 & 2).** Fix `TerminalBridge::set_palette` fast path and lock order, make `TerminalBridge::attach` single-flight off-lock, move `TerminalBridge::handle_event` network work to a background worker with UI attach wake-up, move `MirrorActor`'s `attempt_resync` and `refresh_metadata` RPCs off the actor loop, and make `TerminalMirror::set_palette` / `configure` non-blocking and deduplicated.
3. **Main-thread RPC removal in `runner-app` (Phase 3).** Move `usage_set_checked` / `usage_set_enabled` out of `root.store_update`, move `runtime_status_list` out of `runtime_event_task`'s foreground closure, and background `window_set_mission`, `mission_grid_hint_set`, and `runtime_request_models`.

Phases 1–3 can land as separate commits in one pull request (each building and passing its tests independently).

## Verification

Automated:

- **`runner-core` / `runner-cli` (`daemon_process.rs`):**
  - Existing `managed_connection_caps_automatic_restarts_and_allows_explicit_retry` and `failed_automatic_replacement_waits_for_explicit_retry` continue to pass unchanged.
  - New test: closing the client socket against a **still-running** `runnerd` 3 times does **not** trip `RESTART_LIMIT_NOTICE`, preserves the daemon PID and live shells, and emits `daemon/reconnected` with `same_daemon == true`; 5 tight drops in 60 s trips `transport_limit` with `TRANSPORT_LIMIT_NOTICE` and recovers cleanly on `reconnect()`.
  - New test: after a real crash cap + manual `reconnect()`, advancing past the 300 s window clears `manual_retry_at` so a later crash gets normal automatic recovery rather than immediate re-cap.
  - New test: unexpected `SocketTransport` reader/writer error emits a `WARN` log containing `source` and `reason`, while intentional `Drop` / `shutdown` does not.
- **`runner-daemon` (`server_tests.rs`):**
  - New test: a stalled client reader causing `write_frame` timeout logs a `WARN` connection error naming the connection ID and timeout, while a clean client EOF stays silent at `INFO`/`WARN` and does not emit `WARN` per-stream `channel closed` spam once cancelled.
- **`runner-terminal` (`terminal/tests.rs`):**
  - New test: while `TerminalBridge::attach("slow")` is blocked on a gated mock transport, `bridge.set_palette(same_palette)`, `bridge.session("other")`, and `bridge.titles()` return immediately without waiting.
  - New test: concurrent `bridge.attach("same")` calls send exactly one `wire::ATTACH`, and a `session/exit` arriving while `attach` is in flight prevents the stale mirror from leaking into `bridge.sessions`.
  - New test: while a mirror's `attempt_resync` (`attach_for_sync`) or `refresh_metadata` RPC is blocked on a gated mock transport, `viewport_snapshot()`, `set_palette()`, `configure()`, `mode()`, and `Shutdown` complete immediately without waiting for the RPC.
  - New test: calling `TerminalMirror::configure` or `TerminalMirror::set_palette` with unchanged values issues zero actor commands and zero daemon RPCs.
- **`runner-app` (`app_store/tests.rs`, `surfaces/app_shell/tests.rs`, `surfaces/mission_workspace/tests.rs`):**
  - New test: `daemon/reconnected` with `{"same_daemon": true}` clears `daemon_disconnected` with zero `"Background service restarted · N sessions stopped"` toast, while `{"same_daemon": false}` / omitted preserves the existing crash-recovery toast.
  - New test: `daemon/disconnected` with `{"transport_limit": true}` renders `TRANSPORT_LIMIT_NOTICE` in `DAEMON_CRASH_BANNER` with `Open log` and `Try again`, and clears on `Try again`.
  - New test: `handle_app_store_update` (`root.store_update`) and `runtime_event_task` (`runtime/changed`) complete immediately even when `usage_set_checked`, `usage_set_enabled`, and `runtime_status_list` are blocked on a gated transport, and converge once released.
  - New test: when `session/spawned` reaches `NativeRoot` / `MissionWorkspace` before `TerminalBridge`'s background attach completes, the pane transitions out of `"Attaching terminal…"` automatically as soon as the bridge finishes attaching.
- All new concurrency/timing tests wait on state barriers (never sleep) and pass 20 iterations under `cargo nextest run --stress-count 20`.

Live checks: a neon trio's `qa` in the development app (`needs-live-test`), covering UI responsiveness, terminal rendering/palette/settings, and daemon crash/reconnect flows:

| Check | Why |
| --- | --- |
| DAE-CRASH-01 | Verifies real daemon crash recovery still shows the stopped-session toast (`same_daemon: false`) and clears cleanly. |
| DAE-CRASH-02 | Verifies 3 real daemon crashes in 5 minutes still trip `RESTART_LIMIT_NOTICE` with one persistent banner per window and `Open log` targeting `runnerd.log`. |
| DAE-CRASH-03 | Verifies `Try again` from crash cap recovers and an immediate subsequent real crash returns to cap. |
| DAE-CONFIG-01 | Verifies terminal palette and enabled-runtime settings persist and replay after reconnect with async `set_palette` and `usage_set_*` sync. |
| TERM-QUERY-02 | Verifies Dark ↔ Light theme switching still updates live terminal palettes and OSC color queries with non-blocking `set_palette`. |
| TERM-SET-04 | Verifies scrollback configuration still applies live across windows with async/deduplicated `TerminalMirror::configure`. |
| TERM-HISTORY-01 | Verifies opening a previously hidden mission slot paints full ordered history immediately after async bridge attach and non-blocking prepaint. |
| Multi-terminal load & watchdog check | Start a 3-slot mission (or 3 streaming scratch shells + mission workspace) producing continuous bounded output while switching tabs, toggling theme, and resizing. Confirm zero `main-thread turn stalled` warnings in `runner.log`, zero false `"keeps crashing"` banners, and responsive UI navigation throughout. |

Docs: update `docs/arch/process-model.md` to document the distinction between live-daemon transport reconnects (`same_daemon: true`, 60 s transport-drop guard) and daemon crash restarts (2-in-300 s cap with 300 s post-Retry probation), and note the `WARN`-level disconnect logs. Guide: add the repeated-connection-loss banner (what it means, that sessions keep running, `Open log` and `Try again`) beside the existing in-use banner paragraph in `docs/guide/guides/troubleshooting.md` and `docs/guide/zh-CN/guides/troubleshooting.md`.
