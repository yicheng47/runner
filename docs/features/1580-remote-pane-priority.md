# 1580 — Prioritize focused remote panes and pause hidden tabs

Draft for review · 2026-12-24 · [#1580](https://github.com/yicheng47/runner/issues/1580) · Desktop, Daemon & Companion Protocol

## Motivation

A remote Runner window keeps every opened remote tab and mission pane attached while connected (`attach_remote_panes` in [sync.rs](../../crates/runner-app/src/surfaces/remote_client/workspace/sync.rs)) so switching tabs stays instant and preserves each session's controller lease without unnecessary control handovers. All of those attached streams share one encrypted Noise channel over a single WebSocket per paired client–host pair (the single-connection model is intentional; QUIC transport was closed as not planned in [#1349](https://github.com/yicheng47/runner/issues/1349)).

Today the host's companion adapter treats every attached stream identically: every stream coalesces output over `OUTPUT_WINDOW = 5 ms`, and `Adapter::next_paced` ([companion/mod.rs](../../crates/runner-daemon/src/companion/mod.rs)) serves streams in plain 1:1 round-robin until channel-wide `in_flight_cost` trips `Records::output_paced` (`PACING_WINDOW = 128 KiB` held for `PACING_DELAY = 500 ms` in [records.rs](../../crates/runner-core/src/companion/channel/records.rs)). On a slow relay or cellular link, a flooding background build — even inside an invisible hidden tab — can consume half the channel's turns and push up to `INITIAL_CREDIT` (`512 KiB`) or trip `PACING_WINDOW` (`128 KiB`) across the whole connection, stalling typing echo and live output in the pane the user is actively working in.

The remote client already knows which sessions are focused, visible in splits, or hidden in background tabs, and the host already owns `Stream`, `Queue`, `LingerStore`, and snapshot `Resync`. Connecting the two keeps the single WebSocket shallow and responsive across LAN, Tailscale, and Relay without changing transport encryption or opening per-tab sockets.

## Design decisions

- **Keep one WebSocket per client ↔ host.** Solve pane contention and send-buffer bloat at the host scheduler and flow-control boundary rather than opening per-tab TCP/WebSocket connections.
- **One declarative, idempotent client signal (`streamPriority`), retaining desired sets across pending attaches.** Sending the client's current `(focused, visible)` session lists whenever focus or visibility changes avoids drift across tab switches, split closes, and multi-window updates. The host keeps the bounded desired sets even for session IDs not yet attached so hints arriving ahead of async `Attach` completion, reconnects, or group `Take` never lose classification.
- **Two-phase implementation.** Phase 1 ships the `"terminalPriority"` capability, desktop visibility reporting, bounded clipboard chunks, `50 ms` background coalescing, `64 KiB` soft pre-send gate, and 4:1 weighted scheduling (with an owed-5th-turn anti-starvation guarantee). Phase 2 adds full `Hidden` output pausing with lazy `Resync` and explicit hidden-exit, hidden-resize, clipboard-drop, and title semantics.
- **Strict backward compatibility.** `companion::VERSION` stays `1`, gated behind an additive `Welcome.features` capability (`"terminalPriority"`). Until a client sends its first `streamPriority` message (`priority_active == false`), the host preserves today's behavior (`5 ms` coalescing, `PACING_WINDOW = 128 KiB`, 1:1 round-robin) so older desktop and `runner-ios` clients are unaffected.

## Companion wire protocol

Advertise a new additive capability constant in [runner-core/src/companion/mod.rs](../../crates/runner-core/src/companion/mod.rs) and include it in `FEATURES` in [runner-daemon/src/companion/mod.rs](../../crates/runner-daemon/src/companion/mod.rs):

```rust
pub const TERMINAL_PRIORITY_FEATURE: &str = "terminalPriority";
```

Add one `ClientMessage` variant in [runner-core/src/companion/messages.rs](../../crates/runner-core/src/companion/messages.rs) (`ClientMessage::StreamPriority(StreamPriorityRequest)`), keeping standard numeric `id` in `decode`, `id()`, and `set_id()`:

```json
{
  "type": "streamPriority",
  "id": 42,
  "focused": ["01J...FOCUSED"],
  "visible": ["01J...FOCUSED", "01J...SPLIT_B"]
}
```

- `focused`: session IDs currently focused in an OS-active remote window on this client (0 or 1 in typical single-window use; empty when no remote window is OS-focused).
- `visible`: all session IDs currently visible on screen across open remote windows on this client (active tab splits, visible mission member tiles, open drawer shell). Any session in `focused` is implicitly treated as visible even if omitted from `visible`.
- **Validation & reply:** Reject malformed fields with `ErrorCode::BadRequest`, cap each list at `256` entries (deduplicated into `BTreeSet<String>`), retain session IDs even if not currently attached (so pending/future attaches classify immediately without dropping the hint), and return a normal `HostMessage::Result` with `Value::Null` via `Adapter::request` (`companion/mod.rs:1798,1953-1960`).
- **Credit-grant requirement for opt-in clients:** Clients that send `streamPriority` must grant channel credit on handled cost (`owed_cost >= CREDIT_THRESHOLD`, as current Rust `Records` does in [records.rs](../../crates/runner-core/src/companion/channel/records.rs)), guaranteeing that the `64 KiB` soft gate cannot stall on base64/overhead deltas.
- **Client route lifecycle (`remote/client`):**
  - Classify `delays_route_upgrade(&ClientMessage::StreamPriority(_)) == false` in [remote/client/route.rs](../../crates/runner-daemon/src/remote/client/route.rs) so focus hints never delay voluntary route upgrades.
  - Exclude raw `streamPriority` messages from generic `remote_request` ([remote/client/mod.rs](../../crates/runner-daemon/src/remote/client/mod.rs)) so only local `runnerd`'s aggregated window tracker drives it.
  - Gate transmission on the active `Welcome.features` per channel generation. Queue only the latest merged `(focused, visible)` hint per host without awaiting the reply; if the route's send queue is full, retain the latest pending hint and retry when capacity clears rather than dropping it silently.
  - Re-send the current merged `(focused, visible)` snapshot after `Welcome` on reconnect and on route replacement (`remote/connection` with `replaced = true`).

## Host scheduling and stream tiers

Expose `pub fn in_flight_cost(&self) -> usize { self.in_flight_cost }` on `Records` ([records.rs](../../crates/runner-core/src/companion/channel/records.rs)) and thread `records.in_flight_cost()` into `Adapter::next_paced` from [remote/channels.rs](../../crates/runner-daemon/src/remote/channels.rs).

### Tier classification

`Adapter` stores `priority_active: bool`, `focused_sessions: BTreeSet<String>`, and `visible_sessions: BTreeSet<String>` (replaced atomically on each `StreamPriority` request and retained across pending attaches). There is no `attached_since_priority` escape hatch; every stream — newly attached, resync-replaced, or resumed from `LingerStore` — classifies directly from those sets:

| Condition | Effective tier |
| --- | --- |
| `priority_active == false` (client never sent `streamPriority`) | **Legacy** (`OUTPUT_WINDOW = 5 ms`, `PACING_WINDOW = 128 KiB`, 1:1 round-robin — unchanged) |
| Session is in `focused_sessions` | **Focused** |
| Session is in `visible_sessions` | **Visible** |
| Attached session in neither set (Phase 2; treated as **Visible** in Phase 1) | **Hidden** |

### Phase 1: Weighted priority, soft gate, and clipboard bounds

Phase 1 delivers responsive focused-pane output across visible splits and open tabs with minimal lifecycle risk (every attached stream still delivers output; non-visible sessions share the `Visible` background tier until Phase 2):

| Tier | Output coalescing window | Pre-send emission rule |
| --- | --- | --- |
| **Control (`Pong`, `priority`, `overview_replies`) & `Feed`** | Immediate | Unchanged; `feed_turn` stays outside the stream tier counter so mission feeds keep alternating under credit and remain eligible while `paced == true` |
| **Focused** | `OUTPUT_WINDOW` (`5 ms`) | Eligible whenever `terminal_credit && !paced` (`PACING_WINDOW = 128 KiB`, `PACING_DELAY = 500 ms`) |
| **Visible** (unfocused split / background) | `BACKGROUND_OUTPUT_WINDOW` (`50 ms`) | Eligible whenever `terminal_credit && !paced` AND either `in_flight_cost < BACKGROUND_IN_FLIGHT_CAP` (`64 KiB` **soft pre-send gate**) OR a `Visible` turn is owed by the 4:1 anti-starvation counter |

Key Phase 1 invariants:

1. **Soft pre-send gate (`BACKGROUND_IN_FLIGHT_CAP = 64 KiB`):** Evaluate `in_flight_cost < BACKGROUND_IN_FLIGHT_CAP` *before* queuing a `Visible` chunk, never against projected post-send cost. Checking pre-send cost permits two `32 KiB` base64 outputs (~87.7 KiB total cost, exceeding `CREDIT_THRESHOLD = 64 KiB` so the client returns credit promptly) while stopping a lone flooding background stream well below `PACING_WINDOW` (`128 KiB`) and `INITIAL_CREDIT` (`512 KiB`). Checking projected cost would instead strand the second chunk below `CREDIT_THRESHOLD`.
2. **4:1 weighted scheduling without starvation:** Track `focused_burst: u8` (`0..=4`) across terminal stream turns (independent of `feed_turn`). When both `Focused` and `Visible` streams have ready work, serve up to 4 `Focused` chunks, then **honor the owed 5th turn for one `Visible` chunk under ordinary `terminal_credit && !paced` even if `in_flight_cost >= 64 KiB`** (resetting `focused_burst = 0`). Without this owed-turn bypass, two `Focused` chunks (~87.7 KiB) would hold `in_flight_cost >= 64 KiB` continuously under sustained focused output and starve `Visible` panes indefinitely. Reset `focused_burst = 0` whenever no `Focused` stream is ready. Within each tier, streams rotate round-robin.
3. **Bounded encoded clipboard chunks:** `HostMessage::Clipboard` ([companion/mod.rs](../../crates/runner-daemon/src/companion/mod.rs)) currently slices raw UTF-8 text by `TERMINAL_CHUNK_SIZE` (`32 KiB`), which can expand past `128 KiB` once JSON-escaped. Bound each emitted `ClipboardPush` chunk by encoded JSON byte length (e.g. `<= 32 KiB` serialized) so a single clipboard push cannot blow past `PACING_WINDOW` and stall focused input.
4. **Coalescing timers and spin prevention (`output_due`):** Preserve `Queue::can_hold_output()` bypasses for full `TERMINAL_CHUNK_SIZE` merges and non-output lifecycle frames (`Resized`, `Ended`) in both `5 ms` and `50 ms` tiers. Compute `Adapter::output_due` only over streams that are currently eligible to send (excluding streams blocked by `!terminal_credit`, `paced`, or the `64 KiB` soft gate when no 5th turn is owed) so an expired `50 ms` timer cannot busy-spin the channel loop while waiting for credit. Promoting a `Visible` stream with held output to `Focused` recomputes its deadline against `5 ms` and wakes immediately.

### Phase 2: Full `Hidden` output pause and lazy `Resync`

Phase 2 pauses live terminal output on `Hidden` streams (retained background tabs and hidden mission slots) so off-screen builds consume zero wire bandwidth and zero snapshot CPU while hidden, while preserving controller leases, group-bar state, exit notifications, and clean attach/reconnect semantics:

1. **Always finish initial and in-progress snapshots first:** Never pause a `Hidden` stream while `awaiting_snapshot`, `snapshot.is_some()`, or `initial_size.is_some()` (including snapshot retries). A stream must deliver its active snapshot through its matching closing `HostMessage::Resized` before entering paused `Hidden` delivery; otherwise an async `Attach` on a hidden tab or group-Take member can time out or leave `pending_attach` blocking voluntary route upgrades.
2. **Keep the PTY reader thread alive across hidden overflow:** Today `Queue::push` returns `false` on overflow, which breaks the reader thread ([companion/mod.rs](../../crates/runner-daemon/src/companion/mod.rs)). Add a `hidden: bool` flag on `Queue`. While `hidden == true`:
   - Enforce `HIDDEN_BUFFER_LIMIT = 64 KiB` against `queue.bytes` (which includes `64 B` per frame in `Queue::cost`) plus any unsent remainder in `stream.output` on demotion.
   - If incoming `Output` overflows `HIDDEN_BUFFER_LIMIT` (or `q.resync` is already `true`), discard buffered output frames, set `q.resync = true`, clear `q.history` and set `q.resumable = false`, and **return `true` so the reader thread stays alive** to observe subsequent `Resized` events and session exit (`Err(_) => q.ended = true`), dropping further hidden `Output` / `GraphicsSync` frames in O(1) with zero snapshot calls.
3. **Explicit `Hidden` exit (`Closed`) handling:** When `q.ended == true` on a `Hidden` stream — whether holding a `< 64 KiB` tail, partial `stream.output`, queued clipboard, or `q.resync == true` — discard all held output, partial `stream.output`, clipboard, and `resync`, and emit `HostMessage::Closed` immediately. A hidden tail or overflow must never block `Closed`.
4. **Explicit `Hidden` `Resized` / controller ordering:** `Resized` carries controller changes needed by the visible group bar and reclaim flows (`workspace/mod.rs`, `sync.rs`) and must never jump ahead of buffered unemitted output or corrupt `record_sent` history. While `Hidden` (after preserving `suppress_none_before_seq` filtering):
   - If there is no pending replay (`replay_next_seq > seq`), no partial `stream.output`, no queued `Output` frames, and `!q.resync`: emit `HostMessage::Resized` immediately, updating `seq`, `last_geometry`, and `history` normally.
   - Otherwise (any held output, partial `stream.output`, pending replay, or `q.resync == true`): discard all held output, partial `stream.output`, and remaining replay, mark `q.resync = true`, clear `q.history` and set `q.resumable = false`, and emit the latest `HostMessage::Resized` immediately (coalescing multiple rapid hidden resizes to the latest geometry/controller, advancing `seq` and `last_geometry`). When the stream is later promoted to `Visible`/`Focused`, the deferred `Snapshot` + closing `Resized` resets the client's terminal content cleanly.
5. **Drop clipboard writes while `Hidden`:** Clear any queued `stream.clipboard` on demotion to `Hidden` and ignore new clipboard frames arriving while `Hidden`, so switching back to a hidden tab never unexpectedly overwrites the user's clipboard with stale data.
6. **Promotion back to `Visible`/`Focused`:** Flip `q.hidden = false`. If `q.resync == false`, wake `Adapter` immediately so the clean `<= 64 KiB` tail (and any pending replay) flushes with zero snapshot round-trip. If `q.resync == true`, cancel the paused reader thread and invoke the existing `stream.resync` snapshot replacement path immediately (preserving `Lease`, `claim`, and monotonic `seq`).
7. **`LingerStore` reconnect semantics:** Only sent messages enter `Queue::history`. A `Hidden` stream whose tail stayed within `64 KiB` (`!q.resync`) parks in `LingerStore` and resumes cleanly on reconnect; a `Hidden` stream that overflowed (`q.resync == true`) cannot park (`enter_linger` returns `None`) and falls back cleanly to a fresh attach snapshot on reconnect.
8. **Overview title freshness while paused:** Because cached client terminal mirror titles can mask newer `Overview` shell titles (`remote_client/tests.rs`), ensure a paused hidden tab still surfaces updated `Overview` shell titles rather than pinning a stale cached mirror title while output is suppressed.

## Client visibility and multi-window aggregation

Reuse Runner's existing window-tracking infrastructure rather than introducing a parallel `window_id` registry:

- **Desktop window reporting (`runner-app` → local `runnerd`):** Reuse `window_label` and `AppStore`'s ordered window sync queue ([app_store/window_sync.rs](../../crates/runner-app/src/app_store/window_sync.rs)) to send a dedicated remote-visibility update keyed by `(window_label, computer)` alongside (but kept distinct from) ownership `subjects` (since ownership `subjects` can include closed drawers or bare mission IDs).
  - `visible`: visible remote terminal sessions in that window (`visible_sessions`), **filtering out** siblings hidden behind a maximized pane and non-terminal views (Settings, Files-only), while **keeping** a focused mission drawer shell eligible when viewing Mission Feed ([mission_workspace/remote.rs](../../crates/runner-app/src/surfaces/mission_workspace/remote.rs)).
  - `focused`: the window's focused remote terminal session ID only when the window is OS-active and a remote terminal pane actually has focus (`None` on window blur, non-terminal page, or close).
  - Keep **All Hosts** attention subscriptions distinct from visibility — subscribing to a host's attention state in the All Hosts sidebar does not mark its sessions `Visible`.
- **Per-host union and cleanup in local `runnerd` (`daemon/server.rs` + `remote/client`):** Reuse `ConnectionWindows` owner cleanup ([daemon/server.rs](../../crates/runner-daemon/src/daemon/server.rs)) so a window's remote-visibility entry is cleared automatically when the window switches to another host, returns to the local host, closes, or its client connection drops. For each host, `remote/client` merges the union of `focused` and `visible` across all windows currently viewing that host and queues `ClientMessage::StreamPriority` whenever the merged sets change.
- **iOS companion (`runner-ios`, separate follow-up):** Outside this repository and PR. Once the host ships `"terminalPriority"`, `runner-ios` can opt in separately (sending the active terminal tab as `focused` and empty lists on the sidebar or Mission Feed).

## Non-goals

- Multiple TCP/WebSocket connections per tab or pane.
- QUIC transport or stateless edge relays (closed in [#1349](https://github.com/yicheng47/runner/issues/1349)).
- Changes to local `runnerd.sock` clients (local sockets are not bandwidth-constrained).
- Predictive local echo ([#1639](https://github.com/yicheng47/runner/issues/1639)) or iOS parallel replacement probing (`runner-ios#16`).
- User-facing Settings switches; priority and hidden-tab pausing are automatic.

## Implementation order

1. **Phase 1 — Wire capability, desktop visibility reporting, and weighted soft-gated scheduler:**
   - `runner-core`: add `TERMINAL_PRIORITY_FEATURE`, `ClientMessage::StreamPriority` (`decode`, `id`, `set_id`, list bounds), and `Records::in_flight_cost()`.
   - `runner-daemon`: advertise `TERMINAL_PRIORITY_FEATURE`; add `Adapter` desired-set storage (`priority_active`, `focused_sessions`, `visible_sessions`), `BACKGROUND_OUTPUT_WINDOW = 50 ms`, `BACKGROUND_IN_FLIGHT_CAP = 64 KiB` soft pre-send gate, 4:1 weighted scheduling with owed-5th-turn bypass, `feed_turn` isolation, credit-aware `output_due`, and encoded-size-bounded clipboard chunks; wire `records.in_flight_cost()` in `remote/channels.rs`.
   - `runner-daemon` (`daemon/server.rs`, `remote/client`) & `runner-app`: reuse `window_label`, `AppStore` window sync, and `ConnectionWindows` cleanup to report per-host `(focused, visible)` sets, merge across windows, queue-latest with retry, set `delays_route_upgrade = false`, exclude from generic `remote_request`, gate per `Welcome` generation, and re-send on reconnect and `remote/connection` (`replaced = true`).
2. **Phase 2 — `Hidden` output pause and lazy `Resync`:**
   - `runner-daemon`: add `Queue.hidden` keeping the reader thread alive across hidden overflow (`HIDDEN_BUFFER_LIMIT = 64 KiB`), finish initial/in-progress snapshots through `Resized` before pausing, implement explicit hidden exit (`Closed`) discard, hidden `Resized`/controller ordering, hidden clipboard drop, lazy promotion `Resync`, and `LingerStore` clean-tail vs. resync-fallback behavior.
   - `runner-app`: ensure paused hidden tabs surface newer `Overview` shell titles over cached mirror titles.
3. **Documentation:** Update [docs/tech/remote-control.md](../tech/remote-control.md) and [docs/guide/guides/remote-access.md](../guide/guides/remote-access.md) (plus matching Chinese guide if applicable) when each phase ships.

## Verification

### Automated tests

- **`runner-core`:** Encode/decode round-trips, `id`/`set_id` handling, malformed-field rejection, list-cap enforcement, and `Records::in_flight_cost()` accounting across frame sends and cost-based credit returns.
- **`runner-daemon` (`companion/tests.rs`):**
  - Legacy clients (`priority_active == false`) preserve `5 ms` coalescing, `PACING_WINDOW = 128 KiB`, and 1:1 round-robin unchanged.
  - Real paired `Records` with delayed credit grants (extending `companion/tests.rs:2662-2773`): (a) lone flooding `Visible` stream stays bounded by the `64 KiB` soft pre-send gate and never trips channel-wide `output_paced`; (b) continuous `Focused` + `Visible` floods deliver the 4:1 ratio with the owed 5th `Visible` turn honored even when `in_flight_cost >= 64 KiB`; (c) `feed_turn` continues alternating and remains eligible while `paced == true`; (d) credit-blocked `50 ms` streams do not spin `output_due`; (e) escaped clipboard payloads stay bounded within the serialized chunk cap.
  - Desired-set retention: `streamPriority` arriving before async `Attach` classifies the newly attached stream immediately; reconnect / group `Take` classifies hidden members as `Hidden` without waiting for a new hint; initial/in-progress snapshots always complete through `Resized` before `Hidden` pause engages.
  - Phase 2 `Hidden` lifecycle: hidden flood keeps reader alive, emits zero `Output` frames, triggers zero `resync_fn` calls while hidden, drops queued/new clipboard writes, and preserves `Lease`; hidden exit after `< 64 KiB` tail, partial `stream.output`, or overflow emits `Closed` immediately; hidden `Resized` behind held output discards held output into `resync` and emits `Resized` with updated controller immediately; promotion replays clean `<= 64 KiB` tails without snapshot and lazily fetches one snapshot after overflow; `LingerStore` tests verify clean-tail resume and resync-marked fresh-fallback separately.
- **`runner-daemon` (`remote/client`) & `runner-app`:** Multi-window union keeps a tab `Visible` while shown in Window B after hiding in Window A; host switch, return-to-local, window close, and disconnect clear the prior host's entry; maximized siblings and Settings are excluded while focused drawers on Mission Feed remain eligible; All Hosts attention subscriptions do not mark sessions `Visible`; `StreamPriority` has `delays_route_upgrade == false`, retries on queue pressure, re-sends on `remote/connection` (`replaced = true`), and paused hidden tabs reflect newer `Overview` shell titles.

### Live verification

Run against the same-Mac two-host relay fixture under a throttled link (e.g. Network Link Conditioner at 1–2 Mbps / 150–250 ms RTT), comparing `echo_ms` (`remote/client/route.rs:5140-5141`) and visible background progress against baseline, and record evidence in `docs/tests/runs/1580-remote-pane-priority-<platform>.md`:

| Check | Expected evidence |
| --- | --- |
| Hidden tab flooding (`yes` / `cargo build`) + focused interactive pane | `echo_ms` stays near unthrottled baseline RTT; host emits zero `Output` frames for the hidden tab (Phase 2); hidden tab exit still marks it stopped immediately; switching back recovers cleanly via `Resync` with controller lease intact. |
| Two visible split panes (one flooding, one focused) on a throttled link | `echo_ms` improves sharply over baseline while the flooding visible split continues making steady 4:1 background progress without starving or tripping channel-wide pacing stalls. |
| Fast LAN / Tailscale route with two active splits | Throughput and responsiveness match baseline with no spurious resyncs. |
| Regression coverage (`REMOTE-TERM-03`, `REMOTE-TERM-09`, `REMOTE-TERM-14`, `REMOTE-TERM-15`) | Group control / reclaim bar stays accurate when hidden members change controller; duplicate remote windows share visibility union cleanly; `LingerStore` reconnect resume works for both clean-tail and overflowed hidden tabs; mid-attach focus changes classify correctly without timeouts. |
| Older client / host interop | Connecting a client without `streamPriority` (or host without `"terminalPriority"`) works cleanly with zero protocol errors or throughput regression. |
