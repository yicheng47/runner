# Disconnect macOS remote relay on sleep and stay offline during DarkWake

Tracking issue: [#1518](https://github.com/yicheng47/runner/issues/1518). No new UI screen, protocol field, or persisted setting. The change is confined to `crates/runner-daemon/src/remote/`, a narrow sleep-error classification in `crates/runner-app/src/surfaces/remote_client/model.rs`, and remote-access documentation, so it does not trigger `core-review`.

Line references are to `origin/main` at `7f584980` (2026-12-04).

## Motivation

On a sleeping macOS laptop (lid closed for hours), `runnerd` leaves its relay connections open when entering sleep and repeatedly reconnects during transient macOS DarkWake / Power Nap wakes. Other machines and mobile clients see the sleeping MacBook briefly flip `online`, then drop back `offline` with a freshly bumped `last_seen_at` timestamp, and clicking that falsely-online host stalls remote requests for 20–25 seconds.

PR #1542 (`ae748327`, shipped in 0.21.0/0.21.1) amplified the problem: `Wake::Probe` (`crates/runner-daemon/src/remote/mod.rs:731-735`) now calls `client.refresh()`, which broadcasts on `HttpClient::refresh_tx` (`subscribe_refresh()`). Every reconnecting client route (`crates/runner-daemon/src/remote/client/route.rs:883`, `:948`, `:1198`) wakes immediately on `wait_for_refresh`, resets `attempt = 0`, and dials `/relay/client`. On a sleeping MacBook with a remote window open to another host, every DarkWake opens a fresh `/relay/client` channel to that peer host too, bumping the sleeping MacBook's paired-device `last_seen_at` and holding a ghost channel open until DarkWake ends plus the relay's 60-second idle timeout (observed live in Mac Studio's `runnerd.log` on 2026-12-04: 12 channel opens in ~2 hours, every 6–15 minutes, lasting 100–155 seconds each). `STORE_KEYS` (`crates/runner-daemon/src/remote/liveness.rs:156-160`) also added `State:/Network/Global/Proxies`, increasing DarkWake trigger frequency.

## Current behavior and macOS kernel mechanics

### Sleep and DarkWake in XNU (`IOPMrootDomain`)

Verified against Apple's `xnu/iokit/Kernel/IOPMrootDomain.cpp` (`f6217f89`, lines 6390–6860, 7384–7410, 9392–9415) and live `pmset -g systemstate` / `ioreg -r -n IOPMrootDomain -d 1`:

- `IORegisterForSystemPower` registers an app-level listener (`kIOAppPowerStateInterest` / `kSystemMessageClientLegacyApp`).
- When macOS leaves FullWake — either `FullWake -> DarkWake` (`CAP_LOSS(kIOPMSystemCapabilityGraphics)`) or `FullWake -> Sleep` — XNU delivers `kIOMessageSystemWillSleep` (`0xe000_0280`) to `IORegisterForSystemPower` listeners and waits up to 30 seconds for `IOAllowPowerChange`. During `kIOMessageSystemWillSleep`, the `"System Capabilities"` property still reflects the pre-transition graphics bit until transition completion.
- During transient `Sleep <-> DarkWake` cycles, `_desiredCapability` only requests `kIOPMSystemCapabilityCPU | kIOPMSystemCapabilityNetwork` (`0x09`, without `kIOPMSystemCapabilityGraphics = 0x02`). XNU does not call `willEnterFullWake()` and clears `kSystemMessageClientLegacyApp` from `_systemMessageClientMask`, so `IORegisterForSystemPower` does **not** receive `kIOMessageSystemHasPoweredOn` during DarkWake and does not receive a second `kIOMessageSystemWillSleep` on `DarkWake -> Sleep`.
- XNU delivers `kIOMessageSystemHasPoweredOn` (`0xe000_0300`) to `IORegisterForSystemPower` only when entering **FullWake** (`Sleep -> FullWake`, `DarkWake -> FullWake` via `CAP_GAIN(kIOPMSystemCapabilityGraphics)`, or a cancelled/reverted sleep from FullWake). Crucially, on `DarkWake -> FullWake` promotion, XNU sends `tellClients(kIOMessageSystemHasPoweredOn)` (line 6737) **before** calling `setProperty(kIOPMSystemCapabilitiesKey, _currentCapability, 64)` (line 6855), so a callback reading `"System Capabilities"` synchronously inside `on_power_change` can still observe `graphics = 0`.
- `kIOMessageCanSystemSleep` (`0xe000_0270`) is an abortable idle-sleep inquiry; if another app vetoes it, XNU sends `kIOMessageSystemWillNotSleep` (`0xe000_0290`) and never enters sleep.
- At steady state, `IOPMrootDomain`'s `"System Capabilities"` property exposes `kIOPMSystemCapabilityGraphics = 0x02`: set (`0x0F` = `15`) on FullWake — including headless Mac Studio / Mac mini with no display attached, active clamshell mode with an external display, and display-only sleep while the system stays awake — and clear (`0x0D` = `13` or `0x09` = `9`) during DarkWake.

### Why `runnerd` currently flaps during sleep and DarkWake

1. **No disconnect on sleep:** `on_power_change` (`liveness.rs:498-522`) immediately calls `IOAllowPowerChange` for `K_IO_MESSAGE_CAN_SYSTEM_SLEEP | K_IO_MESSAGE_SYSTEM_WILL_SLEEP` without closing `/relay/host` or `/relay/client`. The relay holds the host `online` until its 60-second idle timeout and stamps `last_seen_at` after sleep.
2. **DarkWake reconnects even without `kIOMessageSystemHasPoweredOn`:** Once user-space threads resume during DarkWake, four paths in `runnerd` reconnect immediately:
   - **Wall-vs-monotonic suspend gap detection** (`remote/mod.rs:585-590`, `:715-719`; `liveness.rs:29-64`) fires `watcher.fire()` -> `Wake::Probe`.
   - **`SCDynamicStore` callbacks** (`liveness.rs:484-496`) fire `trigger.fire()` -> `Wake::Probe` as interfaces/proxies churn during DarkWake.
   - **Host `Machine` timers and probes** (`remote/mod.rs:641`; `machine.rs:649-696`): overdue ping deadlines fail the stale socket into `Reconnecting`, and either short backoff or `Input::Probe` (which resets `attempt = 0` and immediately calls `connect()`) opens a fresh `/relay/host` socket.
   - **Client routes** (`remote/client/route.rs:883`, `:945-951`, `:1195-1201`): active client routes hit `ROUTE_TIMEOUT` (15 s) and immediately reconnect on backoff or on `wait_for_refresh(&mut network)` broadcast by `Wake::Probe -> client.refresh()`.

## Scope

In scope:

- Cleanly close `/relay/host` and all active `/relay/client` WebSockets with an explicit priority `Close(CloseCode::Away)` path when macOS delivers `kIOMessageSystemWillSleep`, before calling `IOAllowPowerChange`, under a single receipt-based close deadline (~1.2 s close budget from notification receipt, 2.0 s independent GCD fallback scheduling target) and without blocking the IOKit GCD queue.
- Suppress host relay reconnects, clock-jump probes, `SCDynamicStore` probes, and client-route dials (including `Client::pair`, `initial` sockets, cold directory lookups, and `wait_for_refresh` wakeups) while macOS is sleeping or in DarkWake, resuming cleanly on FullWake (`kIOMessageSystemHasPoweredOn`).
- Keep awake headless Macs (Mac Studio, Mac mini), display-only-sleep awake Macs, and active clamshell Macs (lid closed + external display) connected normally.
- Handle startup-in-DarkWake, fenced single-publisher sleep/wake coordination (including independent socket close during blocked persistence/key-save, host dialing barriers, and coalesced `Sleep -> Wake` reconciliation on both host and clients), centralized `Machine::connect` gating (including `Confirm(true)`, approved `Poll`, `Confirming` deadline preservation, and provisional `claim_expires_at`), unexpired server `Retry::After` preservation against `Wake` and `Input::Probe` on `/relay/host` across platforms (matching existing `/relay/client` behavior at `route.rs:948`, while leaving normal `Retry::Backoff`/`Retry::Restart` wake/resume behavior unchanged on Windows and Linux), atomic initial-follow parked route creation, priority writer shutdown under full queues, and `runner-app`'s `follow -> overview` sleep-error path (`model.rs:1142`).
- Update `docs/tech/remote-control.md`, `docs/guide/guides/remote-access.md`, and `docs/guide/zh-CN/guides/remote-access.md`.

Out of scope:

- Awake macOS `SCDynamicStore` interface filtering (e.g. ignoring `awdl0`/`llw0` link churn on awake Macs): split into a separate follow-up issue so #1518 stays strictly focused on sleep/DarkWake without BSD interface-name heuristics.
- New `RemoteState` wire/UI enum variants, Settings UI changes, i18n strings, or persisted `remote.json` schema changes.
- Windows and Linux sleep-disconnect behavior (their `PlatformWatcher`s keep existing `Probe`-on-resume semantics for normal `Retry::Backoff`/`Retry::Restart` reconnects; only the shared `/relay/host` `Retry::After` cooldown guard above applies across platforms; shared `Watcher`/`Machine`/`Client` types compile and pass cross-platform tests cleanly).
- Relay server (`runner-server`) or iOS app (`runner-ios`) changes.

## Design

### 1. Single-publisher power state and macOS IOKit plumbing (`crates/runner-daemon/src/remote/liveness.rs`)

Replace the single-signal `Trigger` with a level-aware `Signal` that separates **authoritative power state** from **debounced network/proxy probes**:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SleepOrigin {
    WillSleep,
    StartupDarkWake,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PowerSnapshot {
    pub sleeping: bool,
    pub generation: u64,
    pub last_sleep_gen: u64,
    pub origin: Option<SleepOrigin>,
    pub last_sleep_deadline: Option<tokio::time::Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseOutcome {
    Sent,
    TimedOut,
    AlreadyClosed,
}
```

#### Single publisher and `SleepAck` ownership

- `Signal` owns the sole authoritative `power_tx: watch::Sender<PowerSnapshot>` (initially `sleeping: false, generation: 0, last_sleep_gen: 0, origin: None, last_sleep_deadline: None`) and a `Mutex<Option<(u64, SleepAck)>>` holding at most one owning `SleepAck` tagged with its `generation`.
- `PowerSnapshot::close_deadline(&self) -> tokio::time::Instant` returns `self.last_sleep_deadline.unwrap_or_else(tokio::time::Instant::now)`. Preserving `(last_sleep_gen, last_sleep_deadline)` through `Wake` ensures that a delayed worker or client route first scheduled after a coalesced `Sleep -> Wake` still uses that sleep's original receipt-based deadline — and if `Instant::now() >= deadline` (the 1.2 s budget has already elapsed), it immediately aborts/disposes the stale socket without waiting and reports `CloseOutcome::TimedOut` before proceeding to Wake reconnect.
- **Single publisher invariant:** only `Signal` (driven by `on_power_change`, the startup DarkWake initializer, the startup recovery re-read, or test hooks) mutates `PowerSnapshot` and publishes to `power_tx`. Every subsystem — `power_coordinator`, the host worker (`remote/mod.rs`), `client::Client`, every `route::run`, and every `Client::pair()` — subscribes directly to `power_rx` (`power_tx.subscribe()`). Nobody else ever publishes `sleeping` or `generation`, so a delayed task can never overwrite a newer `Sleep` with an older `Wake`.
- `PowerPort` (`Arc<Mutex<PowerPortState>>`) owns `root_port: Option<u32>` and `pending_sleep: Option<(u64, isize)>` (the `(sleep_seq, notification_id)` currently awaiting `IOAllowPowerChange`), routed through a thin injectable `AckSink` so fallback, guard drop, supersession, and teardown races are deterministically unit-testable on every OS.
- `SleepAck` is **non-`Clone`** (single owner). Calling `ack.complete()` or dropping `SleepAck` calls `port.ack(sleep_seq)`, which locks `PowerPort`: if `root_port` is `Some(port)` and `pending_sleep == Some((sleep_seq, id))`, it clears `pending_sleep` and invokes `IOAllowPowerChange(port, id)`.
- The independent GCD fallback timer (`SLEEP_ACK_TIMEOUT = Duration::from_secs(2)` scheduling target) scheduled via `dispatch_after_f` on `dispatch_get_global_queue(QOS_CLASS_UTILITY, 0)` holds **only** a completion token `(Arc<PowerPort>, sleep_seq)` (reclaimed once in the C callback via `Box::from_raw`), never a duplicate `SleepAck`. Calling `port.ack(sleep_seq)` is idempotent and no-ops if already acknowledged or closed.

#### macOS IOKit message handling

- **`K_IO_MESSAGE_CAN_SYSTEM_SLEEP (0xe000_0270)`:** immediately call `IOAllowPowerChange(port, notification_id)` without changing `PowerSnapshot` or closing sockets.
- **`K_IO_MESSAGE_SYSTEM_WILL_NOT_SLEEP (0xe000_0290)`:** explicit no-op (do not call `IOAllowPowerChange`, do not touch sockets or `PowerSnapshot`).
- **`K_IO_MESSAGE_SYSTEM_WILL_SLEEP (0xe000_0280)`:**
  1. Never block the serial GCD callback queue (`com.wycstudios.runner.remote-watch`), so `PlatformWatcher::drop`'s `dispatch_sync_f(queue, noop)` can never deadlock.
  2. If `!ctx.active.load(Acquire)`, call `IOAllowPowerChange` immediately and return.
  3. Under `PowerPort` lock: if an older `pending_sleep` somehow exists, acknowledge it first; assign a new `sleep_seq`, store `pending_sleep = Some((sleep_seq, notification_id))`, and construct the single owning `SleepAck` plus the `(Arc<PowerPort>, sleep_seq)` fallback token.
  4. Schedule the 2.0 s `dispatch_after_f` fallback on `dispatch_get_global_queue(QOS_CLASS_UTILITY, 0)`.
  5. Under `Signal`'s lock: compute `last_sleep_deadline = Some(tokio::time::Instant::now() + SLEEP_CLOSE_BUDGET)` (`SLEEP_CLOSE_BUDGET = Duration::from_millis(1200)`), increment `generation`, set `sleeping = true`, `last_sleep_gen = generation`, `origin = Some(SleepOrigin::WillSleep)`, replace any older `pending_ack` (dropping it immediately acks any superseded notification), clear pending probe state, publish the new `PowerSnapshot` on `power_tx`, and notify `Watcher`.
- **`K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON (0xe000_0300)`:**
  1. If `!ctx.active.load(Acquire)`, return.
  2. **Honor legacy `HasPoweredOn` directly without gating on a synchronous `"System Capabilities"` read**, because XNU sends `kIOMessageSystemHasPoweredOn` to `kSystemMessageClientLegacyApp` only for FullWake / reverted sleep and sends it *before* updating `"System Capabilities"` (`IOPMrootDomain.cpp:6737` vs `:6855`).
  3. Under `Signal`'s lock: increment `generation`, set `sleeping = false`, `origin = None`, **preserve `last_sleep_gen` and `last_sleep_deadline`** (so any delayed task reconciling a coalesced `Sleep -> Wake` observes the original deadline or sees it already expired), drop any superseded `pending_ack` (acknowledging it immediately if sleep was reverted before close finished), publish the new `PowerSnapshot` on `power_tx`, and notify `Watcher`.
- **`PlatformWatcher::drop`:**
  1. Set `ctx.active = false`.
  2. Detach `SCDynamicStore` from `queue`, call `IODeregisterForSystemPower(&mut notifier)`, destroy `notify_port`, and drain `queue` via `dispatch_sync_f(queue, null_mut(), noop_dispatch)` so no `on_power_change` or `on_store_change` callback can run concurrently or later.
  3. Lock `PowerPort`: take `root_port` and `pending_sleep`. If both are `Some`, call `IOAllowPowerChange(port, notification_id)` **before** calling `IOServiceClose(port)` so macOS sleep is never stalled if `runnerd` exits mid-sleep, and any later fallback callback sees `root_port == None` and no-ops safely.
  4. Release `refcon`, `store`, and `queue`.

#### Startup-in-DarkWake detection and recovery

- In `PlatformWatcher::new` (macOS), register `register_power(&ctx, queue)` **first**, then sample `IOPMrootDomain`'s `"System Capabilities"` via `macos_system_is_full_wake()` (`IOServiceMatching("IOPMrootDomain")` -> `IOServiceGetMatchingService(0, matching)` -> `IORegistryEntryCreateCFProperty(service, "System Capabilities", null, 0)` -> check `CFNumberGetTypeID` -> `CFNumberGetValue(K_CF_NUMBER_SINT64_TYPE)` -> test `K_IOPM_SYSTEM_CAPABILITY_GRAPHICS = 0x02`, returning `Option<bool>`).
- Acquire `Signal`'s lock: **only if `snapshot.generation == 0`** (no `on_power_change` callback has run yet) and the sample returned `Some(false)`:
  - Publish `PowerSnapshot { sleeping: true, generation: 1, last_sleep_gen: 1, origin: Some(SleepOrigin::StartupDarkWake), last_sleep_deadline: None }` (no `SleepAck`).
  - Schedule a single generation-checked re-read 500 ms later on the global GCD queue to cover the narrow race where `runnerd` started between XNU delivering `HasPoweredOn` (line 6737) and publishing `"System Capabilities"` (line 6855): if `snapshot.generation == 1` and `macos_system_is_full_wake() == Some(true)`, publish `sleeping: false, generation: 2`.
- If `macos_system_is_full_wake()` returns `None` (unreadable) at startup, fail-open (`sleeping: false`) so awake Macs are never stranded.
- On explicit manual commands (`Command::Retry`, `Command::Start`, `Command::Pause(false)`): call `Signal::recheck_startup_dark_wake()`. It **never** clears `SleepOrigin::WillSleep` (where the old graphics bit may still be set and an unreadable read proves nothing). Only when `origin == Some(SleepOrigin::StartupDarkWake)` and `macos_system_is_full_wake() == Some(true)` does it publish a Wake generation; an unreadable read (`None`) keeps the current state.

#### `SCDynamicStore` and debouncer interaction

- In `on_store_change`: if `!ctx.active.load(Acquire)` or `ctx.signal.is_sleeping()`, return immediately without firing `Probe`.
- `Watcher::next(&mut self)` awaits network/proxy probe triggers only while `!sleeping` and clears `burst_start` / `settle_at` whenever `sleeping` becomes `true`, so a debounced pre-sleep network burst cannot fire after `Sleep`.

### 2. Fenced power coordinator and admission invariant (`crates/runner-daemon/src/remote/mod.rs`)

Instead of copying `sleeping` into secondary channels, pair the authoritative `power_rx: watch::Receiver<PowerSnapshot>` with a single monotonic post-refresh release fence `wake_released_tx: watch::Sender<u64>`:

- **Initialization:** read `initial = *power_rx.borrow()` before spawning `power_coordinator`, the host worker, or `client::Client`:
  - If `!initial.sleeping`: initialize `wake_released_tx` to `initial.generation`.
  - If `initial.sleeping` (e.g. `StartupDarkWake` or test sleep-at-startup): initialize `wake_released_tx` to `0` (strictly `< initial.generation`).
- **Universal admission & dial fence (host worker, every client route, and `Client::pair()`):**
  - A dial or new socket admission is permitted **if and only if** both agree:
    `let snap = *power_rx.borrow(); !snap.sleeping && *wake_released_rx.borrow() >= snap.generation`.
  - Because `power_rx` is updated directly by `Signal`, a delayed `power_coordinator` releasing `wake_released = g` after `Signal` already published `Sleep(g + 1)` can **never** allow a dial or admit a socket during `Sleep(g + 1)` (`snap.sleeping` is `true` and `snap.generation == g + 1 > g`).
  - Conversely, on `Wake(g)`, parked host and client dialers wait until `*wake_released_rx.borrow() >= snap.generation` (while selecting on `power_rx.changed()` in case `Sleep(g + 1)` arrives first), guaranteeing `http.refresh()` always finishes before any dial starts.

#### Independent `power_coordinator` task

Spawn `power_coordinator` once in `spawn_with_http` (`remote/mod.rs:371`), outside the restarting host worker loop. It initializes `last_processed_gen = initial.generation` (if `initial.sleeping`, runs the sleep close/ack step for `initial` first — a no-op when no sockets/ack exist yet — before entering the change loop) and processes each newer `snap.generation > last_processed_gen` **once**:

- **On `snap.sleeping == true` (generation `g`):**
  1. Read the single unified receipt-based close deadline: `deadline = snap.close_deadline()` (`SLEEP_CLOSE_BUDGET = Duration::from_millis(1200)` from `WillSleep` receipt, or immediate if `StartupDarkWake` / already expired).
  2. Immediately trigger direct close on any active host or client sockets **without waiting for blocked worker or persistence awaits**:
     - Host: call `host_gate.begin_sleep(g, deadline)` (triggers priority `Close(Away)` directly on the active `Relay` writer handle if one is registered, even if `run()` is blocked in `SaveTrust`/`Save`/`SignOut`, AND checks whether a host dial is currently in flight).
     - Client: call `client.begin_sleep(g, deadline)` (under the `routes` and `active_pairs` locks, records `sleep_requested = Some((g, deadline))` on each entry, snapshots every entry's `parked` receiver and any installed `WriterCloseHandle`, and directly triggers priority `Close(Away)` with `(g, deadline)` on every installed `WriterCloseHandle`, including pairings blocked in `update_key`).
  3. Concurrently await until `deadline`:
     - `host_gate.wait_parked(g, deadline)` (waits for the active `Relay` writer close to flush/timeout AND for any in-flight host dial to abort/dispose and mark `host_parked >= g`; completes immediately if no host socket or dial is active, e.g. during `preparation`, restart backoff, `Off`, `Paused`, or `Stopped`), AND
     - `client.wait_parked(g, deadline)` (waits for every snapshotted route and in-flight pairing to finish flushing/aborting and report transport-parked `>= g`).
  4. On timeout past `deadline`, abort any still-stalled writer handles via their `AbortHandle`s, mark their outcome `CloseOutcome::TimedOut` directly from the coordinator (never waiting for an aborted task to execute its normal parked notification), and log distinct close outcomes (`Sent` vs `TimedOut`) for host and clients. Because a blocked persistence owner (`run()` in `SaveTrust` or `Client::pair()` in `update_key`) still retains the `SplitStream` read half until persistence returns, this timeout path follows a bounded best-effort contract: the coordinator records `TimedOut` and releases the OS sleep ack promptly at `deadline`, the fenced owner disposes the remaining `SplitStream` half immediately upon resuming (without opening any new socket), and during that stalled-write + blocked-persistence window peer-visible relay presence may lag until the relay idle timeout.
  5. Take the owning `SleepAck` for generation `g` from `signal` (if still present) and call `ack.complete()`.
- **On `snap.sleeping == false` (generation `g`):**
  1. Drop any superseded `SleepAck` still stored in `signal`.
  2. Call `http.refresh()` **first** to drop cached pre-sleep pools and proxy snapshots.
  3. Re-read `current = *power_rx.borrow()`: only if `!current.sleeping && current.generation == g`, monotonically advance `wake_released_tx` to `g` (releasing parked host and client dialers). If a newer `Sleep(g + 1)` already arrived while refreshing, do **not** advance `wake_released_tx` and loop immediately to handle `g + 1`.

### 3. Host state machine (`crates/runner-daemon/src/remote/machine.rs`)

Add `Input::Sleep` and `Input::Wake`, plus non-persisted fields `sleeping: bool`, `resume_on_wake: bool`, and `retry_after_until: Option<DateTime<Utc>>` (no `RemoteState` enum change, no `Saved` schema change):

- **Central gate in `Machine::connect(&mut self, now, effects)`:**
  - Every connect entry point — `restore_with_sleep`, `Command::Confirm(true)` (`machine.rs:324`), approved `Input::Polled` (`machine.rs:533`), `Command::Pause(false)` (`machine.rs:368`), `Command::Retry` (`machine.rs:386`), and `Input::Wake` — calls `Machine::connect`.
  - When `self.sleeping == true`:
    - Do **not** emit `Effect::Connect` and do **not** enter `RemoteState::Connecting`.
    - Set `self.resume_on_wake = true`, `self.attempt = 0`, `self.awaiting_pong = false`, `self.welcome_at = None`, `self.last_frame = None`.
    - Set `self.status.state = RemoteState::Reconnecting { attempt: 0, next_retry_at: now }`.
    - Clear reconnect timers while preserving provisional claim expiry: `self.deadline = None; self.bound_claim_deadline();`.
- **Recording `Retry::After` while awake AND asleep (`machine.rs:574-598`):**
  - In `Input::Failure(f)`: whenever `f.retry == Retry::After(s)` — regardless of whether `self.sleeping` is `false` or `true` — record `self.retry_after_until = Some(at)` (using the same overflow-safe `at` calculation).
  - Clear `self.retry_after_until = None` on `Input::Welcome`, `self.stop(...)`, `self.expire(...)`, `self.off()`, explicit `Command::Retry`, or once `now >= until`.
  - In `Input::Probe` while `RemoteState::Reconnecting { .. }` (`machine.rs:663-666`): if `self.retry_after_until.is_some_and(|until| now < until)`, keep waiting until `until` (do **not** bypass the server cooldown with an immediate `connect()`!). Otherwise clear `self.retry_after_until = None`, reset `self.attempt = 0`, and call `self.connect(now, &mut effects)`.
- **`Machine::restore_with_sleep(saved, secrets, now, sleeping)`:**
  - Sets `m.sleeping = sleeping` before the existing restore branches (`machine.rs:161-185`). Active saved credentials hit `m.connect()`, which enters the sleep-suspended state with `resume_on_wake = true` and preserves `claim_expires_at` when `!s.activated`. `Paused`, `Stopped`, and expired enrollments restore identically to today.
- **`Input::Sleep`:**
  - Set `self.sleeping = true`.
  - Match `self.status.state` strictly (never matching `Confirming` as pending `Start` even though `Confirming` still has `self.enrollment.is_some()`):
    - `RemoteState::Connected { .. } | RemoteState::Connecting { .. } | RemoteState::Reconnecting { .. }`:
      - Emit `Effect::Close`, set `self.resume_on_wake = true`, reset `self.attempt = 0`, `self.awaiting_pong = false`, `self.welcome_at = None`, `self.last_frame = None`, set `self.status.state = RemoteState::Reconnecting { attempt: 0, next_retry_at: now }`, and set `self.deadline = None; self.bound_claim_deadline();` (preserving any existing `self.retry_after_until`).
    - `RemoteState::Enrolling { .. }`:
      - Set `self.resume_on_wake = false`. Pause poll retries while sleeping by setting `self.deadline = self.enrollment.as_ref().map(|e| e.recovery_end)`, so expiration fires cleanly without issuing `Effect::Poll` during DarkWake.
    - `RemoteState::Off` when `self.start_deadline().is_some()` (pending initial `Start`, where `e.device.0.is_empty()`):
      - Set `self.resume_on_wake = false`. Pause start retries while sleeping by setting `self.deadline = self.start_deadline()`.
    - `RemoteState::Confirming { .. }`:
      - Set `self.resume_on_wake = false`. Leave `self.status.state` and `self.deadline` (`Some(claim_expires_at)`) completely untouched so `Confirming` still expires at its claim deadline.
    - `RemoteState::Paused | RemoteState::Stopped { .. } | RemoteState::Off` (no pending start):
      - Set `self.resume_on_wake = false`. Leave state, `Saved`, and `deadline` (`claim_expires_at` if unactivated) untouched.
- **`Input::Wake`:**
  - Set `self.sleeping = false`.
  - If `std::mem::take(&mut self.resume_on_wake)` and `self.secrets.is_some()` and `self.saved.as_ref().is_some_and(|s| !s.paused && s.stopped.is_none())`:
    - If `self.retry_after_until.is_some_and(|until| now < until)`: stay in `RemoteState::Reconnecting { attempt: 0, next_retry_at: until }` with `self.deadline = Some(until); self.bound_claim_deadline();` so unexpired server `Retry-After` is respected (and guarded against post-wake `Input::Probe`).
    - Otherwise clear `self.retry_after_until = None`, set `self.attempt = 0`, and call `self.connect(now, &mut effects)`.
  - Else if `matches!(self.status.state, RemoteState::Enrolling { .. })`:
    - If `self.enrollment.as_ref().is_some_and(|e| now >= e.recovery_end)`, `self.stop(StopReason::Expired, &mut effects)`; otherwise immediately emit `Effect::Poll` and clear `self.deadline = None`.
  - Else if `matches!(self.status.state, RemoteState::Off)` and `self.start_deadline().is_some()`:
    - If `self.start_deadline().is_some_and(|at| now >= at)`, apply the existing start-deadline timeout to `Off`; otherwise immediately emit `Effect::Start` and clear `self.deadline = None`.
- **While `self.sleeping == true`:**
  - `Input::Probe`: no-op.
  - `Input::Deadline`:
    - Top-of-`step` checks still enforce `start_deadline` (`machine.rs:209-219`) and unactivated `claim_expires_at` (`machine.rs:220-240`).
    - `RemoteState::Enrolling`: expire if `now >= e.recovery_end`, otherwise do **not** emit `Effect::Poll`.
    - `RemoteState::Confirming`: expire cleanly (`machine.rs:684`).
    - `RemoteState::Reconnecting | Connecting | Connected`: no-op (never emits `Effect::Connect` or `Effect::Ping`).
    - `RemoteState::Off` with pending start before `start_deadline`: no-op (never emits `Effect::Start`).
  - `Input::Failure(f)`:
    - Fatal `Retry::Stop(reason)` (or `Removed` while unactivated) **always applies immediately**, clearing `self.resume_on_wake = false` and `self.retry_after_until = None`, and calling `self.stop(reason)` / `self.expire()` so wake never revives a stopped/revoked/removed host.
    - Non-fatal failures record `self.retry_after_until` if `Retry::After(s)`, emit `Effect::Close`, retain `self.resume_on_wake = true`, and stay sleep-suspended with `deadline = None; self.bound_claim_deadline();`.
  - `Input::Started(Ok(_))` / `Input::Polled(Ok(_))`: apply state updates normally (saving secrets on approval, transitioning to `Confirming` with `claim_expires_at` or hitting the central `Machine::connect()` sleep gate; if `Pending`, hold `deadline = Some(e.recovery_end)` rather than scheduling a DarkWake poll).
  - `Input::Started(Err(_))` / `Input::Polled(Err(_))`: fatal errors (`resource_exhausted` on `Start`, `invalid_argument`) apply immediately; transient errors while sleeping keep `deadline` at `start_deadline` / `recovery_end` instead of scheduling DarkWake retries.
  - `Command::Start` / `Command::Retry`: rejected with `Err(SLEEPING_ERROR)` while sleeping.
  - `Command::Pause(true)`: sets `self.resume_on_wake = false`, saves `paused = true`, enters `Paused`, `Effect::Close`.
  - `Command::Pause(false)`: saves `paused = false`, calls `Machine::connect()` (parks with `resume_on_wake = true`, no dial until Wake).
  - `Command::Cancel` / `Command::OwnerGone`: operate normally.
  - **`Command::Shutdown` (`machine.rs:430-434`):** closes any transport (`Effect::Close`), clears `self.resume_on_wake = false` and `self.deadline = None`, sets `self.shutting_down = true`, and **preserves** stored identity, credentials, `remote.json`, and trust untouched.
  - **`Command::Logout` (`machine.rs:388-390`, `mod.rs:933-934`):** clears `self.resume_on_wake = false` and `self.retry_after_until = None`, deletes local secrets and `remote.json` (`Effect::Delete`), and returns `Reply::Logout(...)`. When `self.sleeping == true` and `self.secrets.is_some()`, skips the `SignOutHost` network RPC and returns `Reply::Logout(RemoteLogout::StillListed { error })` honestly (if `self.secrets.is_none()`, returns `RemoteLogout::Removed`). If `Effect::SignOut` was already in flight before `Sleep`, allows it to finish and return its actual `RemoteLogout` result.
  - **`Command::ResetIdentity` (`machine.rs:391-396`, `mod.rs:242-246, 935-936`):** clears `self.resume_on_wake = false` and `self.retry_after_until = None`, deletes old enrollment secrets/state (`Effect::Delete`), replaces identity and clears trust (`Effect::SaveIdentity`, `Effect::SaveTrust`), and returns `Reply::Trust(machine.trust())`. When `self.sleeping == true` and an old enrollment existed, skips the best-effort `SignOutHost` RPC (recording the still-listed `status.last_error`, matching `mod.rs:1154-1155`) while still returning `Reply::Trust`.

### 4. Host remote loop, independent close handle, and priority host writer close (`crates/runner-daemon/src/remote/mod.rs` & `transport.rs`)

- **Shared `HostSleepGate` between `run()` and `power_coordinator`:**
  - Holds `Mutex<HostGateState>` containing:
    - `active_close: Option<WriterCloseHandle>` (the currently installed `Relay`'s priority close handle + `AbortHandle` + `done: watch::Receiver<Option<CloseOutcome>>`),
    - `sleep_requested: Option<(u64, tokio::time::Instant)>` (scoped to transports admitted before `req_gen`, cleared for `req_gen <= g` when `run()` finishes handling sleep `g`),
    - `dialing: bool` (true across `Effect::Connect` until dial is aborted/disposed or `Relay` is installed),
    - `parked_tx: watch::Sender<u64>` (paired with `parked_rx` read by `power_coordinator`).
  - **Lock-ordered dial admission & atomic `Relay` install:** before starting `transport::connect(...)`, lock `HostSleepGate`, check the universal fence `!power_rx.borrow().sleeping && *wake_released_rx.borrow() >= power_rx.borrow().generation`; if fenced out, do not set `dialing` and return immediately; otherwise record `admitted_sleep_gen = power_rx.borrow().last_sleep_gen`, set `dialing = true`, and release the lock. When installing the resulting `Relay`, atomically lock `HostSleepGate`, clear `dialing = false`, and check `sleep_requested.filter(|(req_gen, _)| *req_gen > admitted_sleep_gen)` plus `power_rx`: only install `active_close` if no newer sleep intervened, otherwise dispose immediately.
  - **`HostSleepGate::begin_sleep(gen, deadline)` (called by `power_coordinator` after `Signal` already published `Sleep(gen)`):** locks `HostSleepGate`, records `sleep_requested = Some((gen, deadline))`, clones `active_close`, and reads `dialing`. If `active_close` is `Some(handle)`, immediately triggers priority `Close(Away)` with `(gen, deadline)` directly on `Relay`'s writer task — **even if `run()` is blocked in `SaveTrust`, `Save`, `SaveIdentity`, `Store`, `Delete`, or `SignOut`**!
  - **`HostSleepGate::wait_parked(gen, deadline)`:**
    - If `active_close` was `Some(handle)`: awaits `handle.done` up to `deadline`; on timeout, calls `handle.abort_timeout()` directly (aborting the stalled sink task and recording `CloseOutcome::TimedOut` without waiting on the aborted task or on a blocked `SaveTrust` holding `Relay.stream`, which `run()` disposes as soon as persistence returns).
    - If `dialing` was `true`: awaits `parked_rx >= gen` up to `deadline` (wait ends as soon as `run()` cancels/disposes the dial and marks `parked_tx.send_replace(gen)`).
    - If neither `active_close` nor `dialing` was active (e.g. `preparation`, restart backoff, `Off`, `Paused`, `Stopped`), returns immediately!
- **Socket ownership outside cancellable `Hello` send (`transport.rs:550-585`):**
  - Split `transport::connect` so after `response.upgrade().await` constructs `ws: Socket`, the `Control::Hello` write (`send_hello(&mut ws, host)`) borrows `&mut ws` inside `tokio::select!` with `power_rx.changed()`! If `Sleep` interrupts between HTTP 101 upgrade and `Hello` completion, the caller still owns `ws` and closes it cleanly with `Close(Away)` under the receipt-based `deadline` (`close_raw_socket`) and calls `client.invalidate_generation(http_gen)` before releasing the `dialing` guard and signaling `parked_tx.send_replace(gen)`!
- **Reconciling power generations & coalesced `Sleep -> Wake` in `run()`:**
  - `run()` watches `power_rx` and `wake_released_rx` directly, tracking `applied_gen: u64` and `applied_sleep_gen: u64`.
  - When `snap = *power_rx.borrow_and_update()` has `snap.sleeping`:
    - Step `Machine` with `Input::Sleep`, transition channels, close `socket` (if not already closed by `power_coordinator`, using `snap.close_deadline()`), drop `socket` (disposing `Relay.stream`), unregister `active_close` and clear `sleep_requested` where `req_gen <= snap.last_sleep_gen`, update `applied_gen = snap.generation`, `applied_sleep_gen = snap.last_sleep_gen`, and signal `parked_tx.send_replace(snap.generation)`.
  - When `!snap.sleeping && snap.generation != applied_gen`:
    - First wait until `*wake_released_rx.borrow() >= snap.generation` (selecting against `power_rx.changed()` so a newer `Sleep(g + 1)` preempts waiting immediately!).
    - **If `snap.last_sleep_gen > applied_sleep_gen`** (a `Sleep` coalesced with `Wake`, e.g. during a dial or persistence): step `Input::Sleep` (closing/disposing any stale pre-sleep socket under `snap.close_deadline()` — immediately aborting/disposing if that deadline already expired — and setting `resume_on_wake`), then immediately step `Input::Wake`!
    - Else: step `Input::Wake`.
    - Reset `last_clock = None`, update `applied_gen = snap.generation`, `applied_sleep_gen = snap.last_sleep_gen`.
  - **Race between `power_coordinator` closing `Relay` and `run()` polling `power_rx`:** in `run()`'s `tokio::select!`, if `socket`'s writer task exits (or `stream.next()` observes close/EOF) after `Relay`'s `WriterCloseHandle` recorded a sleep generation (or while `power_rx.borrow().sleeping || power_rx.borrow().last_sleep_gen > applied_sleep_gen`), classify it as power reconciliation (NOT `Wake::SocketLost`) so `run()` steps `Input::Sleep` (or `Sleep` then `Wake` if coalesced) cleanly instead of scheduling a transient network retry.
  - **Disable clock-jump watching during sleep:** `watch_clock` (`mod.rs:579-582`) is `false` whenever `machine.sleeping` or `power_rx.borrow().sleeping`, clearing `last_clock = None`.
  - **Interrupted `Effect::Connect`:** if `power_rx` advances past `dial_gen` while dialing (or just as `connect` succeeds), close/dispose any upgraded socket under the receipt-based deadline, call `client.invalidate_generation(http_gen)`, clear `dialing`, mark `parked_tx.send_replace(current_gen)` if sleeping, leave `socket = None`, and return `PerformOutcome::PowerChanged` so the outer loop immediately reconciles `applied_sleep_gen` (running `Sleep`, or `Sleep` then `Wake` — never stranding `Connecting` without a socket!).
  - Persistence effects (`Store`, `Save`, `SaveIdentity`, `SaveTrust`, `Delete`) and already-started `Effect::SignOut` are never cancelled mid-flight; `active_close` ensures any open host socket is already closed independently by `power_coordinator` during a slow persistence write.
- **Priority close on Host `Relay` writer (`remote/mod.rs:1181-1263`):**
  - Give `Relay` a dedicated `close_tx: oneshot::Sender<(CloseFrame, tokio::time::Instant, Option<u64>)>` (shared via `WriterCloseHandle` behind `Mutex<Option<...>>`, along with `sleep_gen: AtomicU64`, `AbortHandle`, and `done: watch::Receiver<Option<CloseOutcome>>`, so triggering close is idempotent), checked with `biased;` in `tokio::select!` ahead of `rx.recv()` (and via `try_recv()` between batched frames).
  - On receiving `(frame, deadline, sleep_gen)`: if `Instant::now() >= deadline`, immediately publish `CloseOutcome::TimedOut` and exit (disposing the socket); otherwise feed `Message::Close(Some(frame))` and `sink.flush()` under **one** `tokio::time::timeout_at(deadline, ...)`, publish `CloseOutcome::Sent` or `CloseOutcome::TimedOut` on `done`, and **exit the writer task immediately**!
  - `close(&mut socket, deadline)` triggers the same `WriterCloseHandle` (cannot be dropped by a full 64-slot data queue!), awaits completion up to `deadline`, aborts/drops `s.task` on timeout, logs timeouts distinctly from clean sends, and returns `CloseOutcome`.

### 5. Client admission, independent pairing/route close, `Writer` priority close, and UI (`client/mod.rs`, `client/route.rs`, `remote_client/model.rs`)

#### Lock-ordered sleep registry covering routes, `initial` sockets, and `Client::pair()`

- `Client` subscribes directly to the authoritative `power_rx: watch::Receiver<PowerSnapshot>` and `wake_released_rx: watch::Receiver<u64>` (no secondary sleep channel!).
- `Client` tracks two lock-protected registries (`routes` and `active_pairs`), each storing `parked: watch::Receiver<u64>` plus a mutex-guarded handoff state:
  - For routes (`route::Handle`): `{ close_handle: Option<WriterCloseHandle>, sleep_requested: Option<(u64, tokio::time::Instant)> }`.
  - For pairings (`PairEntry`): `{ close_handle: Option<WriterCloseHandle>, transport_closed: bool, sleep_requested: Option<(u64, tokio::time::Instant)> }` plus `parked_tx: Arc<watch::Sender<u64>>`.
  - **Admission invariant:** before inserting a route into `routes` or starting a pairing in `active_pairs`, lock the map and check the universal fence `!power_rx.borrow().sleeping && *wake_released_rx.borrow() >= power_rx.borrow().generation` (except for pre-parked cached-metadata `follow(true)`, which inserts with `initial = None` and zero open sockets).
  - **`Client::begin_sleep(gen, deadline)`:** called by `power_coordinator` after `Signal` has already published `Sleep(gen)` on `power_rx`:
    1. Locks `routes` and `active_pairs`; for every entry, locks its handoff state and records `sleep_requested = Some((gen, deadline))`:
       - If a `PairEntry` already has `transport_closed == true` (its writer already closed or timed out during an earlier sleep while `update_key` is still persisting): immediately advance `entry.parked_tx.send_replace(gen)` inside `begin_sleep` so this subsequent `Sleep` observes it as transport-parked right away without waiting on a consumed one-shot!
       - Otherwise snapshot `(entry.parked, entry.close_handle, entry_state)` and if `close_handle` is already `Some(handle)` immediately trigger priority `Close(Away)` with `(gen, deadline, Some(parked_tx))` directly on the writer!
  - **`Client::wait_parked(gen, deadline)`:** awaits every snapshotted `parked` receiver reaching `>= gen` (or channel drop on exit), bounded by `tokio::time::timeout_at(deadline, ...)`. On timeout past `deadline`, aborts any still-stalled `WriterCloseHandle` directly from the coordinator (setting `CloseOutcome::TimedOut`, setting `transport_closed = true` + `close_handle = None` and advancing `parked_tx` on any still-persisting `PairEntry`, and logging `CloseOutcome::TimedOut` without waiting for the aborted task or for a blocked `update_key` holding `incoming`, which `Client::pair()` disposes when `update_key` returns).
- **`Client::pair(id, pin)` (`client/mod.rs:348-405`):**
  1. Fails fast with `Err(SLEEPING_ERROR)` if fenced by `power_rx`/`wake_released_rx` before calling `self.computer(&id)`.
  2. Registers a `PairEntry` (`parked_tx: Arc<watch::Sender<u64>>`, handoff `Mutex<PairState>` with `transport_closed = false`) in `active_pairs` under lock (re-checking the fence under lock!). Records `pair_start_sleep_gen = power_rx.borrow().last_sleep_gen`.
  3. Opens the upgraded `mut socket: transport::Socket` inside `tokio::select!` with `power_rx.changed()` (triggering whenever `snap.sleeping || snap.last_sleep_gen > pair_start_sleep_gen`). Then runs `route::pair(&mut socket, &key, &pin, label)` — keeping `socket` owned **outside** the cancellable future!
     - If sleep or coalesced `Sleep -> Wake` interrupts `route::pair`: `socket` is still owned by `Client::pair()`, which closes it cleanly via `close_raw_socket(socket, CloseCode::Away, snap.close_deadline()).await` (disposing the full socket), marks `transport_closed = true`, does **not** persist an incomplete key, signals `pair_parked_tx.send_replace(snap.last_sleep_gen)`, removes `PairEntry`, and returns `Err(SLEEPING_ERROR)`.
  4. Once `route::pair` succeeds and fingerprint matches, **before** calling `self.update_key(...)`: wrap `socket` in `Writer::new(socket)` (giving `writer`, `incoming`, `handle: WriterCloseHandle`), then **atomically lock `PairEntry.state`**:
     - Install `state.close_handle = Some(handle.clone())`.
     - Check **both** `state.sleep_requested` (filtered strictly to `req_gen > pair_start_sleep_gen`) and `snap = *power_rx.borrow()` under that same lock:
       - Resolve `trigger_target = state.sleep_requested.filter(|(req_gen, _)| *req_gen > pair_start_sleep_gen).or_else(|| (snap.sleeping || snap.last_sleep_gen > pair_start_sleep_gen).then(|| (snap.last_sleep_gen, snap.close_deadline())))`.
       - If `trigger_target` is `Some((sleep_gen, deadline))`: immediately trigger `handle.trigger_close(sleep_gen, CloseCode::Away, deadline, Some(pair_parked_tx.clone()))` right here!
     - Because installing `close_handle` and reading `sleep_requested` / `power_rx` is atomic with `Client::begin_sleep`'s snapshot, **either** `begin_sleep` or `Client::pair()` is guaranteed to initiate priority close — the handoff can never fall between the cracks!
     - **Transport-parked completion independent of `update_key`:** when a sleep-triggered `Writer` finishes flushing `Close(Away)` (or hits its internal timeout), its completion hook sets `state.transport_closed = true`, `state.close_handle = None`, and publishes `pair_parked_tx.send_replace(sleep_gen)` immediately (before `update_key(...)` returns!). If the write itself stalls until the coordinator aborts the writer at `deadline`, the coordinator sets `state.transport_closed = true`, `state.close_handle = None`, records `CloseOutcome::TimedOut`, and releases `SleepAck` promptly at `deadline`, while `Client::pair()` drops `incoming` (completing disposal of the split WebSocket) as soon as `update_key(...)` returns. Because the admission fence prevents `Client::pair()` from opening any new socket once `update_key` finishes, a writable socket gets peer-visible `Close(Away)` + timely normal ack even when `update_key` blocks past 1.2 s, and a subsequent `Sleep` while `update_key` is still running sees `transport_closed == true` immediately!
  5. After `update_key(...)` succeeds, lock `routes` and check the fence (`!snap.sleeping && wake_released >= snap.generation`), `snap.last_sleep_gen == pair_start_sleep_gen`, and `!handle.is_sleep_closed()`:
     - If sleeping/fenced, coalesced (`last_sleep_gen > pair_start_sleep_gen`), or already sleep-closed/timed-out: ensure the writer is closed under `snap.close_deadline()` (no-op if already flushed/aborted), drop `(writer, incoming)` to complete disposal of both halves without inserting an open socket, remove `PairEntry`, and return `Ok(())` (pairing succeeded and key is durably persisted!).
     - Otherwise: insert `route::spawn(..., initial = Some((writer, incoming, records, welcome, http_generation)), initial_follower = None)` into `routes` while holding the lock, then remove `PairEntry`.
- **Cold resolution, cache, atomic first `Follow`, and error behavior while sleeping (`client/mod.rs`):**
  - `SLEEPING_ERROR = "Remote access is suspended while this computer is sleeping."`
  - `Client::computers()`: while sleeping, never calls `ListAccountHosts`; returns `Err(SLEEPING_ERROR)` and leaves any cached `Directory` intact.
  - `Client::route(id)` (existing live route in `self.0.routes`): returns the existing route immediately even while sleeping (no directory I/O, preserves followers and terminal listeners).
  - **Atomic first `Follow` on parked route creation (`Client::follow(id, owner, true)`):**
    - If a live route already exists in `self.0.routes`, send `Command::Follow(owner, true)` as today.
    - If no route exists and `self.is_sleeping()`: never call `ListAccountHosts`. Check `self.0.directory` for a last-known `Ok(computers)` entry matching `(origin, host)` (ignoring the 5 s TTL for offline local metadata lookup only) and verify pairing via `self.keys()`. If found and paired, spawn the route with `initial = None` AND **`initial_follower = Some(owner)`** seeded directly into `followers` **before** `tokio::spawn(run(...))` runs (so the newly spawned task can never observe `followers.is_empty()` and exit before receiving `Follow`!), insert it into `routes`, and return `Ok(())` without sending a redundant `Command::Follow`! If not in cache, return `Err(SLEEPING_ERROR)`.
    - If the last owner later calls `follow(id, owner, false)` or `owner_gone(owner)` during sleep, the parked route removes it from `followers` and exits cleanly so Wake performs zero dials.
  - Cold `overview`, `request`, `attach`, `viewport`, `claim_control` while sleeping: fail fast with `Err(SLEEPING_ERROR)` (zero directory I/O, zero 30 s timeouts).
  - `input` and `queue_viewport`: already gated on `route.ready` (`false` while sleeping).

#### Client route lifecycle, `last_sleep_gen` reconciliation, and priority `Writer::close` (`crates/runner-daemon/src/remote/client/route.rs`)

- **Priority `Writer::close` (`route.rs:79-118`):**
  - Give `Writer` the same dedicated `close_tx: oneshot::Sender<(CloseFrame, tokio::time::Instant, Option<(u64, Arc<watch::Sender<u64>>)>)>` + `WriterCloseHandle` (`sleep_gen: AtomicU64`, `AbortHandle`, `done: watch::Receiver<Option<CloseOutcome>>`), checked with `biased;` in `tokio::select!` ahead of `rx.recv()`.
  - Make `Writer`'s task return `Result<WriterExit, RouteError>` where `enum WriterExit { ChannelClosed, SleepClosed { generation: u64, outcome: CloseOutcome } }`.
  - On receiving a priority close `(frame, deadline, sleep_notify)`: if `Instant::now() >= deadline`, immediately publish `CloseOutcome::TimedOut`, signal `parked_tx.send_replace(gen)` if provided, and exit with `Ok(WriterExit::SleepClosed { generation, outcome: CloseOutcome::TimedOut })`; otherwise feed `Message::Close(Some(frame))` and `sink.flush()` under **one** `tokio::time::timeout_at(deadline, ...)`, publish `CloseOutcome::Sent` or `CloseOutcome::TimedOut`, signal `parked_tx.send_replace(gen)` if provided, and **exit the writer task immediately** (never reading more items from `rx`, regardless of any cloned `tx` at `route.rs:964`).
  - When a replacement `Writer` is installed in `route::run` (admitted at `admitted_sleep_gen = applied_sleep_gen`), atomically lock `route::Handle`'s handoff mutex, install `state.close_handle = Some(handle.clone())`, and check **only** `state.sleep_requested.filter(|(req_gen, _)| *req_gen > admitted_sleep_gen).or_else(|| (snap.sleeping || snap.last_sleep_gen > admitted_sleep_gen).then(|| (snap.last_sleep_gen, snap.close_deadline())))` under that same lock, triggering `handle.trigger_close(sleep_gen, CloseCode::Away, deadline, Some(parked_tx.clone()))` only if a newer sleep `> admitted_sleep_gen` intervened! When clearing `state.close_handle` after handling sleep generation `g`, also clear `state.sleep_requested` whenever `req_gen <= g` (preserving any newer `req_gen > g`), so an old `Sleep(g)` request can never close a post-`Wake(g + 1)` replacement writer.
- **Socket ownership outside cancellable `route::connect` (`route.rs:624-667`):**
  - Keep the upgraded `mut socket: transport::Socket` owned outside the cancellable Noise + `welcome` future (`connect_handshake(&mut socket, ...)`). If `Sleep` interrupts mid-handshake, close `socket` with `Close(Away)` under `snap.close_deadline()`, invalidate `http_generation`, and park cleanly without dropping an unclosed socket!
- **Unexpired server `Retry-After` (`route.rs:943`):**
  - Store `retry_after_until: Option<(DateTime<Utc>, Duration)>` (wall-clock target + original cap `after` to guard against backward clock jumps) whenever `connect()` fails with `error.after == Some(after)`.
  - Clear on successful connect or once `Utc::now() >= until`. On Wake (once `!snap.sleeping && wake_released >= snap.generation`), if `Utc::now() < until`, wait for `(until - Utc::now()).min(cap)` (selectable against `cancel` and a newer `Sleep`, **not** bypassed by `wait_for_refresh`) before dialing.
- **Inside `route::run` (tracking `applied_sleep_gen: u64` directly from `power_rx`):**
  - **Initial-socket & coalesced-sleep check at loop entry:** read `snap = *power_rx.borrow_and_update()`. If `initial` is `Some((writer, ..))` and (`snap.sleeping` or `snap.last_sleep_gen > applied_sleep_gen`): immediately close `writer` with `Close(Away)` under `snap.close_deadline()`, drop `initial`, update `applied_sleep_gen = snap.last_sleep_gen`, and if `snap.sleeping` mark `parked_tx.send_replace(snap.generation)` and enter the sleeping park loop.
  - **Sleeping & wake-release park loop (when `snap.sleeping` or `*wake_released_rx.borrow() < snap.generation`):**
    1. If `snap.sleeping`: update `applied_sleep_gen = snap.last_sleep_gen` and `parked_tx.send_replace(snap.generation)`.
    2. If `followers.is_empty() && terminals.is_empty() && commands.is_empty()`, exit cleanly (`break`).
    3. Loop `tokio::select!` on:
       - `handle.cancel.cancelled()` -> `break`
       - `status.changed()` -> `break` if signed out / origin or host changed
       - `commands.recv()` -> honor `Command::Follow` and `Command::Detach`, record viewports via `terminals.viewport(&message)` on `Request`, and immediately fail `Request` / `Claim` / `Attach` with `SLEEPING_ERROR`; exit cleanly if `followers.is_empty() && terminals.is_empty() && commands.is_empty()` after a `Follow(_, false)` / `Detach`!
       - `inputs.recv()` -> discard stale input
       - `power_rx.changed()` / `wake_released_rx.changed()` -> re-evaluate `snap = *power_rx.borrow_and_update()`: if `snap.sleeping`, update `applied_sleep_gen = snap.last_sleep_gen` and `parked_tx.send_replace(snap.generation)`; if `!snap.sleeping && *wake_released_rx.borrow_and_update() >= snap.generation`, reset `attempt = 0` and exit park (respecting unexpired `retry_after_until`, then dialing immediately)
    4. Never run backoff timers or `wait_for_refresh(&mut network)` while sleeping or awaiting `wake_released`.
  - **During `connect()` (`route.rs:901-905`):** select on `power_rx.changed()` triggering whenever `snap.sleeping || snap.last_sleep_gen > applied_sleep_gen`. On trigger, close any upgraded socket under `snap.close_deadline()`, drain/fail queued `Request`/`Attach`/`Claim` with `SLEEPING_ERROR` (preserving `Follow`/`Detach`/viewports), emit `"reconnecting"` if retained, update `applied_sleep_gen = snap.last_sleep_gen`, signal `parked_tx.send_replace(snap.generation)` if sleeping, and jump to the park loop without incrementing `attempt`.
  - **During active session (`route.rs:1004-1126`) — race-safe `SessionOutcome`:**
    - Use an explicit `enum SessionOutcome { IdleExit, Lost(RouteError), Power(PowerSnapshot) }` (never overloading `Ok(())` for sleep close, since `route.rs:1178,1206` exits and destroys terminal listeners on `IdleExit`!).
    - **Regardless of which `tokio::select!` branch wins the race when `power_coordinator` triggers an independent close:**
      1. `power_rx.changed()` sees `snap.sleeping || snap.last_sleep_gen > applied_sleep_gen` -> `SessionOutcome::Power(snap)`.
      2. `&mut session.writer.task` completes with `Ok(Ok(WriterExit::SleepClosed { .. }))` (e.g. coordinator finished flushing the writer *before* `route::run` polled `power_rx`!) -> read `snap = *power_rx.borrow_and_update()` and return `SessionOutcome::Power(snap)` — **never** `IdleExit`!
      3. `incoming.next()` observes `Close`/EOF after `WriterCloseHandle` recorded a sleep generation (or while `power_rx.borrow().sleeping || power_rx.borrow().last_sleep_gen > applied_sleep_gen`) -> return `SessionOutcome::Power(*power_rx.borrow_and_update())`!
    - On `SessionOutcome::Power(snap)`:
      1. Set `handle.ready = false`, bump `handle.generation`, call `terminals.disconnected(SLEEPING_ERROR)`.
      2. Drop local `tx` clone and await `session.writer.close(snap.close_deadline()).await` (reusing the close already triggered/completed by `Client::begin_sleep`, or triggering `Close(Away)` under `snap.close_deadline()` — never starting a fresh timer!), and under `route::Handle`'s handoff mutex clear `state.close_handle` plus any `state.sleep_requested` with `req_gen <= snap.last_sleep_gen` (preserving any newer `req_gen > snap.last_sleep_gen`).
      3. Drain `session.pending` (failing with `"Remote route dropped; request was not replayed."`), drop `session` and `incoming` (completing disposal of both socket halves), drain `inputs`, clear `feeds`, drain queued `commands` (preserving `Follow`/`Detach`/viewports), and call `handle.remember_viewports(&mut terminals)`.
      4. Emit `remote/connection` `"reconnecting"` if `!followers.is_empty() || !terminals.is_empty()`, update `applied_sleep_gen = snap.last_sleep_gen`, signal `parked_tx.send_replace(snap.generation)` if `snap.sleeping`, and jump directly to the park loop (or exit cleanly only if both `followers` and `terminals` are empty).
      5. Notice that if a rapid `Sleep -> Wake` coalesced (`!snap.sleeping && snap.last_sleep_gen > applied_sleep_gen`), this still closes/disposes the stale pre-sleep socket under `snap.close_deadline()`, waits for `wake_released >= snap.generation`, and immediately reconnects cleanly while preserving every terminal attachment and follower!
  - **During backoff (`route.rs:945-951`, `:1195-1201`):** select on `power_rx.changed()` so sleeping parks immediately, records `parked_tx.send_replace(snap.generation)`, and ignores `wait_for_refresh(&mut network)` until Wake + `wake_released`.

#### Desktop UI `follow -> overview` sleep-error handling (`crates/runner-app/src/surfaces/remote_client/model.rs:1142`)

- In `load()` (`model.rs:1142-1162`), run `remote_follow(computer, true)` first, then `remote_overview(computer)`:
  - If `remote_follow` succeeds and `remote_overview` fails with the daemon's sleep-suspended error (`"suspended while this computer is sleeping"`), emit `Update::Connection(computer, generation, Connection::Reconnecting)` rather than `Connection::failure(...)` (`Unreachable`), because the follower is registered on the parked route and Wake will automatically emit `remote/connection` (`"connected"`) and `remote/overview`.
  - If `remote_follow` itself fails (truly cold with no cached route), keep `Connection::failure(...)` -> `Connection::Unreachable`.

## Implementation Phases

1. **Power watcher & macOS IOKit plumbing (`crates/runner-daemon/src/remote/liveness.rs`):**
   - Implement `PowerSnapshot`, `SleepOrigin`, `CloseOutcome`, `PowerPort` (with injectable `AckSink`), single-owner `SleepAck`, completion-token-only GCD `dispatch_after_f` fallback, legacy `HasPoweredOn` handling, startup-in-DarkWake detection with generation-checked 500 ms re-read, `recheck_startup_dark_wake`, and `SCDynamicStore` suppression while sleeping.
2. **Host state machine, fenced coordinator, independent close handle, and priority host close (`machine.rs`, `mod.rs`, `transport.rs`):**
   - Implement central `Machine::connect` sleep gate, `restore_with_sleep`, `Confirming` vs pending-`Start` deadline preservation, awake+asleep `Retry::After` tracking guarded against `Input::Probe`, distinct `Shutdown`/`Logout`/`ResetIdentity` sleep semantics, `power_coordinator` with `wake_released_tx`, `HostSleepGate` covering both `active_close` (independent of blocked persistence) and `dialing`, `send_hello(&mut ws)` socket ownership, and priority `Relay` close.
3. **Client lock-ordered barrier, independent pairing/route close, atomic first `Follow`, priority `Writer::close`, and UI `load()` (`client/mod.rs`, `client/route.rs`, `remote_client/model.rs`):**
   - Implement `Client` reading `power_rx` + `wake_released_rx`, lock-ordered `routes` + `active_pairs` barrier with direct `WriterCloseHandle` triggering during `update_key`/active sessions, `&mut socket` ownership outside cancellable `route::pair` / `route::connect` handshakes, receipt-based close deadline everywhere, `last_sleep_gen` coalescing reconciliation on clients, `initial_follower` atomic route seeding, `Retry-After` preservation, and `model.rs:1142` `follow -> overview` sleep classification.
4. **Docs (`docs/tech/remote-control.md`, `docs/guide/guides/remote-access.md`, `docs/guide/zh-CN/guides/remote-access.md`):**
   - Document macOS sleep disconnect, DarkWake suppression, close/ack budgets, client route parking, and awake headless/clamshell preservation.

## Verification

### Automated

- **`remote::liveness::tests`:**
  - Single-ack guarantee under races between GCD/timer fallback, `SleepAck::complete()`, `SleepAck::drop()`, superseding `Sleep`/`Wake`, and `PlatformWatcher::drop` (exactly one `IOAllowPowerChange` per `WillSleep`, always before `IOServiceClose`).
  - `CanSystemSleep -> WillNotSleep` leaves sockets and `PowerSnapshot` untouched.
  - Startup-in-DarkWake sample never overwrites a newer callback (`generation > 0`); generation-checked 500 ms re-read recovers if DarkWake promoted during startup; `recheck_startup_dark_wake` never clears `SleepOrigin::WillSleep` and never clears on an unreadable (`None`) sample.
  - `Sleep` clears any pending debounced `Probe` burst and suppresses subsequent `Probe` triggers until `Wake`.
  - macOS test: `macos_system_is_full_wake()` returns `Some(true)` on an awake runner; repeated `PlatformWatcher` creation/drop is leak- and deadlock-free.
- **`remote::machine::tests` and `remote::tests`:**
  - Peer observes WebSocket `Close(CloseCode::Away)` on `/relay/host` before `SleepAck` completes, including under a full 64-item writer queue AND when the host worker is blocked inside `SaveTrust`; test a stalled flush together with a blocked `SaveTrust` owner, verifying all three observables distinctly: (a) local `SleepAck` completes promptly at the 1.2 s receipt deadline with `CloseOutcome::TimedOut` (without waiting on the aborted writer or blocked `SaveTrust`), (b) full transport disposal completes as soon as `SaveTrust` finishes and `run()` drops `Relay.stream` (without opening a new socket), and (c) peer-visible `Close(Away)` is observed immediately on writable sockets and falls back to relay timeout only when the flush itself stalls.
  - Held host dial (`Effect::Connect` and post-upgrade `Hello` write) blocks `SleepAck` until cancelled/closed within the receipt-based budget, disposes any stale transport, and never completes into `Connected` during sleep.
  - Delayed coordinator `Wake(g)` release arriving after `Signal` published `Sleep(g + 1)` never admits a host or client dial.
  - Zero dial attempts on `/relay/host` during sleep despite `Probe`, clock jumps, timer advances, or repeated `HttpClient::refresh()`.
  - Coalesced `Sleep -> Wake` and `Sleep -> Wake -> Sleep` during an in-flight `Effect::Connect` (and with a delayed worker first scheduled *after* both notifications AND after the 1.2 s `last_sleep_deadline` has already elapsed) never strand `Connecting` without a socket, immediately dispose stale pre-sleep transports without extending the budget, refresh `HttpClient` before re-dialing, and reconnect cleanly.
  - Expiring `Confirming` enrollment keeps its claim deadline across sleep; pre-sleep `Retry::After` is preserved on Wake and is not bypassed by a post-wake `Input::Probe`.
  - `Confirm(true)`, approved `Poll`, `Pause(false)`, `Start`, `Cancel`, `OwnerGone`, provisional `claim_expires_at` on restore, fatal `StopReason`/revocation, `Logout` (returns `StillListed` while sleeping), `ResetIdentity` (returns `Reply::Trust` while sleeping), and `Shutdown` while parked followed by restart (preserves credentials/identity/trust and restores cleanly) all match the state table above; `Paused`/`Stopped`/`Off` remain unchanged across `Sleep -> Wake` with zero `Saved` writes.
  - Independent client suspension completes within the receipt-based budget even while the host worker is in `preparation`, restart backoff, blocking persistence, or `SignOut`.
- **`remote::client::tests` and `remote_client::tests` (`runner-app`):**
  - Peer observes WebSocket `Close(CloseCode::Away)` on `/relay/client` before `wait_parked` completes, including under a full 8-item writer queue, a gated write/handshake (`route::pair` and `route::connect`), a late-scheduled route sharing the receipt-based deadline, and the exact `Client::pair()` handoff race where `begin_sleep` runs between handshake completion and `close_handle` install while `update_key` is held past the 1.2 s deadline (verifying peer-observed `Close(Away)`, timely normal `SleepAck` before `update_key` returns, immediate transport-parked handling if a second `Sleep` arrives while `update_key` is still blocked, and eventual durable key persistence). Also test a stalled flush together with a blocked `update_key` owner, distinguishing timely local `SleepAck` (`CloseOutcome::TimedOut`) at the 1.2 s deadline, full transport disposal when `update_key` returns and drops `incoming`, and peer-visible close.
  - Two full sleep/wake cycles on the same retained route: verify exactly one replacement writer per wake, no stale `sleep_requested` closing the post-Wake replacement writer, and live terminal I/O succeeding after both wakes.
  - Force coordinator-triggered `Writer` completion *before* `route::run` polls `power_rx` on an active session and verify `SessionOutcome::Power` preserves the same terminal attachment and follower across sleep and recovers both on Wake (never terminating the route via `IdleExit`).
  - Coalesced `Sleep -> Wake` on a connected client route (`last_sleep_gen > applied_sleep_gen`, including when first scheduled after both notifications and after `last_sleep_deadline` has expired) immediately disposes its stale pre-sleep socket, waits for post-refresh `wake_released`, and reconnects cleanly.
  - Zero dial attempts on `/relay/client` or `ListAccountHosts` during sleep despite repeated `HttpClient::refresh()` and expired retry timers; unexpired server `Retry-After` is preserved after Wake.
  - Atomic initial `Follow` on parked route creation: schedule the new route task before any follow command could be sent, confirm it stays parked and recovers on Wake; then release the last owner during sleep and verify zero Wake dial.
  - Existing follows and terminal listeners survive sleep and automatically reattach + push overview on Wake; idle routes exit cleanly on sleep; completed pairing keys are preserved when sleep interrupts `pair()`.
  - `runner-app` `load()` (`model.rs:1142`): `follow` succeeds + `overview` returns sleep error -> stays `Connection::Reconnecting` (not `Unreachable`) and recovers to `Connected` + fresh overview on Wake.
- Stress loop: `cargo nextest run -p runner-daemon --stress-count 20 -E '<new/updated remote tests>'` plus targeted `runner-app` `remote_client` tests and `make verify`.

### Live QA

Per `AGENTS.md` Test Scope:

| Check | Where | Why |
| --- | --- | --- |
| Awake/headless host connect, two-host pairing, Computers list, and remote terminal I/O | Same-Mac two-host relay fixture (macOS `qa` slot) | Confirms `IOPMrootDomain` startup check, fenced `power_coordinator`, `Client` barrier, and priority `Writer::close` do not false-gate an awake headless Mac Studio or regress normal pairing, terminal echo, and teardown. |
| Real MacBook sleep + DarkWake cycle (with independent awake observer) | Hardware (`needs-live-test` until verified on MacBook Pro + awake observer) | Same-Mac fixture sleeps both peers together, so hardware verification must correlate a recorded macOS DarkWake (`pmset -g log`) with an independently awake observer's `runner remote computers` (prompt `offline` + accurate `last_seen_at` on lid close, zero `online` flashes and zero `/relay/client` ghost channels in peer `runnerd.log` during DarkWake), followed by automatic overview and terminal input recovery on lid open. |
| Display-only sleep and active clamshell mode | Hardware (`needs-live-test`, MacBook Pro + external display) | Confirms display-only sleep and lid-closed active clamshell stay `online` with uninterrupted remote sessions. |
