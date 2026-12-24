# 1580 — Prioritize focused remote panes and pause hidden tabs

Draft for review · 2026-12-24 · [#1580](https://github.com/yicheng47/runner/issues/1580) · Desktop, Daemon & Companion Protocol

## Motivation

A remote Runner window keeps every opened remote tab and mission pane attached while connected (`attach_remote_panes` in [sync.rs](../../crates/runner-app/src/surfaces/remote_client/workspace/sync.rs)) so switching tabs stays instant and preserves each session's controller lease without unnecessary control handovers. All of those attached streams share one encrypted Noise channel over a single WebSocket per paired client–host pair (the single-connection model is intentional; QUIC transport was closed as not planned in [#1349](https://github.com/yicheng47/runner/issues/1349)).

Today the host's companion adapter treats every attached stream identically: every stream coalesces output over the same `OUTPUT_WINDOW = 5 ms`, and `Adapter::next_paced` ([companion/mod.rs](../../crates/runner-daemon/src/companion/mod.rs)) serves streams in plain 1:1 round-robin until channel-wide `in_flight_cost` trips `Records::output_paced` (`PACING_WINDOW = 128 KiB` held for `PACING_DELAY = 500 ms` in [records.rs](../../crates/runner-core/src/companion/channel/records.rs)). On a slow relay or cellular link, a flooding background build — even inside an invisible hidden tab — can consume half the channel's round-robin turns and push up to `INITIAL_CREDIT` (`512 KiB`) or trip `PACING_WINDOW` (`128 KiB`) across the whole connection, stalling typing echo and live output in the pane the user is actively working in.

The remote client already knows which sessions are focused, visible in splits, or hidden in background tabs, and the host already owns `Stream`, `Queue`, `LingerStore`, and snapshot `Resync`. Connecting the two lets the host keep the single WebSocket shallow and responsive across LAN, Tailscale, and Relay without touching transport encryption or opening per-tab sockets.

## Design decisions

- **Keep one WebSocket per client ↔ host.** Do not open separate TCP/WebSocket connections per tab or pane; solve pane contention and TCP send-buffer bloat at the host scheduler and flow-control boundary.
- **One declarative, idempotent client signal (`streamPriority`), not per-pane pause toggles.** Sending the client's current `(focused, visible)` session lists whenever focus or visibility changes cannot drift across tab switches, split closes, or multi-window updates, and collapses "pause old tab + promote new tab + trigger lazy resync" into one small message.
- **Three explicit stream tiers (`Focused`, `Visible`, `Hidden`) with tiered credit headroom.** Hidden tabs emit zero output bytes on the wire while keeping their lease; visible unfocused splits coalesce more slowly (`50 ms`) and stop sending once channel `in_flight_cost` reaches `64 KiB` (half of `PACING_WINDOW`), leaving the upper `64 KiB` of `PACING_WINDOW` exclusively for focused panes and control traffic; focused panes keep `5 ms` coalescing and 4:1 weighted scheduling ahead of visible splits.
- **Strict backward compatibility for older clients and hosts.** `companion::VERSION` stays `1`, gated behind an additive `Welcome.features` capability (`"terminalPriority"`). Until a client sends its first `streamPriority` message, the host preserves today's behavior (every stream stays unthrottled at `5 ms` / `PACING_WINDOW`) so older desktop and `runner-ios` clients never get downgraded.

## Companion wire protocol

Advertise a new additive capability constant in [runner-core/src/companion/mod.rs](../../crates/runner-core/src/companion/mod.rs) and include it in `FEATURES` in [runner-daemon/src/companion/mod.rs](../../crates/runner-daemon/src/companion/mod.rs):

```rust
pub const TERMINAL_PRIORITY_FEATURE: &str = "terminalPriority";
```

Add one new `ClientMessage` variant in [runner-core/src/companion/messages.rs](../../crates/runner-core/src/companion/messages.rs):

```json
{
  "type": "streamPriority",
  "id": 42,
  "focused": ["01J...FOCUSED"],
  "visible": ["01J...FOCUSED", "01J...SPLIT_B"]
}
```

- `focused`: session IDs currently focused in an OS-active remote window on this client (typically 0 or 1 session; allows multiple if more than one window on the same client holds active focus, or empty when no remote window is OS-focused).
- `visible`: all session IDs currently visible on screen across open remote windows on this client (splits, mission member tiles, open drawer shells). Any session in `focused` is implicitly treated as visible even if omitted from `visible`.
- Bounds: reject malformed shapes with `ErrorCode::BadRequest`, cap each list at a generous defensive bound (for example, `256` session IDs per list), ignore unknown or unattached session IDs silently, and reply with an empty `HostMessage::Result` (`{}`) so the standard request/reply envelope stays uniform.
- **Non-mutating exemption on the client route:** `ClientMessage::StreamPriority` is an advisory hint, never a host-state mutation. Exclude it from `Session::pending` voluntary-upgrade write protection in [remote/client/route.rs](../../crates/runner-daemon/src/remote/client/route.rs) (alongside read actions and terminal traffic) so focus changes never delay route upgrades.
- **Reconnect and route switch:** After `Welcome` on a fresh channel or voluntary route switch (`routeSwitched`), the client re-sends its current merged `(focused, visible)` snapshot immediately if the host advertises `"terminalPriority"`.

## Host scheduling and stream tiers

Extend `Records` in [runner-core/src/companion/channel/records.rs](../../crates/runner-core/src/companion/channel/records.rs) with a lightweight getter `pub fn in_flight_cost(&self) -> usize { self.in_flight_cost }`, and pass `in_flight_cost` into `Adapter::next_paced` from [remote/channels.rs](../../crates/runner-daemon/src/remote/channels.rs).

### Tier classification

`Adapter` tracks `priority_active: bool`, `focused_sessions: BTreeSet<String>`, and `visible_sessions: BTreeSet<String>`. Each `Stream` tracks whether it was attached after the latest `streamPriority` message (`attached_since_priority: bool`).

| Condition | Effective tier |
| --- | --- |
| `priority_active == false` (client never sent `streamPriority`) | **Legacy** (`OUTPUT_WINDOW = 5 ms`, normal `PACING_WINDOW = 128 KiB`, 1:1 round-robin — unchanged from today) |
| Session is in `focused_sessions` | **Focused** |
| Session is in `visible_sessions`, or `attached_since_priority == true` | **Visible** |
| Attached session in neither set with `attached_since_priority == false` | **Hidden** |

Marking freshly attached streams `attached_since_priority = true` (cleared on the next `streamPriority` message) eliminates any race where `Attach` completes on the host slightly before the client's updated `streamPriority` arrives — a newly opened tab is never accidentally paused mid-navigation.

### Behavior by tier

| Tier | Output coalescing window | Wire emission gate | Buffer / recovery behavior |
| --- | --- | --- | --- |
| **Control (`Pong`, `priority`, `overview_replies`, `feed`)** | Immediate | Always ahead of all terminal streams (unchanged) | Unchanged |
| **Focused** | `OUTPUT_WINDOW` (`5 ms`) | `terminal_credit && !paced` (`PACING_WINDOW = 128 KiB`, `PACING_DELAY = 500 ms`) | Standard `MAX_MESSAGE_SIZE` (`1 MiB`) queue → `Resync` on overflow |
| **Visible** (unfocused split) | `BACKGROUND_OUTPUT_WINDOW` (`50 ms`) | `terminal_credit && !paced && in_flight_cost < BACKGROUND_IN_FLIGHT_CAP` (`64 KiB`) | Standard `MAX_MESSAGE_SIZE` (`1 MiB`) queue → `Resync` on overflow; byte-exact while within budget |
| **Hidden** (retained background tab) | Paused (no `Output` or `Clipboard` frames sent) | Never emits `Output` or `Clipboard`; still emits `Resized` and `Closed` | Bounded tail `HIDDEN_BUFFER_LIMIT` (`64 KiB`) in `Queue`; if exceeded, drop frames and mark `resync = true`, deferring `resync_fn` snapshot fetch lazily until promoted back to `Visible`/`Focused` |

### Key scheduling invariants

1. **No starvation, focused-first fairness (4:1 weighted scheduling):** When both `Focused` and `Visible` streams have ready work and `in_flight_cost < BACKGROUND_IN_FLIGHT_CAP`, `Adapter::next_paced` serves up to **4** chunks from `Focused` streams per **1** chunk from `Visible` streams (tracking a small `focused_burst: u8` counter reset when no `Focused` stream is ready or after one `Visible` chunk is sent). Within each tier, streams rotate round-robin so two focused or two visible splits share fairly.
2. **Background streams can never trip channel-wide pacing:** Because `Visible` stops emitting at `in_flight_cost >= 64 KiB` (`BACKGROUND_IN_FLIGHT_CAP`) and `Hidden` emits `0 B` of terminal output, background activity can never push `in_flight_cost` past `PACING_WINDOW` (`128 KiB`) or stuff `INITIAL_CREDIT` (`512 KiB`) into the TCP send buffer ahead of the focused pane. On fast LAN or Tailscale links where `in_flight_cost` drains well below `64 KiB` in milliseconds, every visible split runs at full speed with no artificial bottleneck.
3. **Zero wire and snapshot cost while `Hidden`:** A hidden tab running a continuous build or `yes` loop triggers at most one queue-overflow drop into `resync = true` and then performs zero `resync_fn` snapshot calls and zero JSON serialization until the user switches back to it. When `streamPriority` promotes a `Hidden` stream back to `Visible` or `Focused`:
   - If its buffered tail stayed within `HIDDEN_BUFFER_LIMIT` (`64 KiB`) and `resync == false`, `Adapter` wakes immediately and flushes the exact missed bytes with zero snapshot round-trip.
   - If `resync == true`, `Adapter` immediately triggers the existing `stream.resync` snapshot path (preserving `Lease`, `claim`, and monotonic `seq`) so the tab catches up cleanly in one snapshot.
4. **Control and lifecycle stay intact while `Hidden`:** Pausing output on a `Hidden` stream never releases `Lease`, never removes the `LingerStore` claim, and never suppresses `Closed` or `Resized` events or `Overview` status/title updates (`OSC 7501`).
5. **Timer wakeups (`output_due`):** `Adapter::output_due` ignores `Hidden` streams and computes each `Visible` stream's deadline using `BACKGROUND_OUTPUT_WINDOW` (`50 ms`) and each `Focused` stream's deadline using `OUTPUT_WINDOW` (`5 ms`). When a `Visible` stream is promoted to `Focused` while holding a `50 ms` coalesced output chunk, wake immediately so pending bytes flush without waiting out the remainder of the `50 ms` window.

## Client visibility and multi-window aggregation

- **Desktop window reporting (`runner-app` → local `runnerd`):** In [remote_client/workspace/sync.rs](../../crates/runner-app/src/surfaces/remote_client/workspace/sync.rs) and window focus handlers, compute per remote window:
  - `visible`: `remote.visible_sessions(overview, cx)` (active tab splits, visible mission member tiles, open drawer shell).
  - `focused`: the window's focused terminal session ID when the window is OS-active and a remote terminal pane has focus; `None` when the window loses OS focus, when viewing a non-terminal page (Settings, Files-only, Mission Feed), or when the window closes.
  - Push `(window_id, focused, visible)` to local `runnerd` over the client protocol only when the tuple actually changes (debounce/dedup in-app so cursor blinks and unrelated redraws send zero RPCs).
- **Multi-window union in local `runnerd` (`remote/client`):** One host channel can be viewed by multiple desktop windows simultaneously. Local `runnerd` stores each open window's reported `(focused, visible)` keyed by `window_id` (clearing entries on window disconnect/close), computes the union across all windows viewing that host, and sends `ClientMessage::StreamPriority` only when the merged `(focused, visible)` sets differ from the last sent value on the current channel generation.
- **iOS companion (`runner-ios`, separate follow-up):** Not modified in this PR. Once desktop and host ship `"terminalPriority"`, `runner-ios` can send the active terminal session as `focused` (and empty lists when viewing the sidebar or Mission Feed) in a small follow-up PR.

## Non-goals

- Multiple TCP/WebSocket connections per tab or pane.
- QUIC transport or stateless edge relays (closed in [#1349](https://github.com/yicheng47/runner/issues/1349)).
- Changes to local `runnerd.sock` clients (local Unix/named-pipe sockets are not bandwidth-constrained).
- Predictive local echo ([#1639](https://github.com/yicheng47/runner/issues/1639)) or mobile wake replacement probing (`runner-ios#16`).
- User-facing Settings controls; priority and hidden-tab pausing are automatic.

## Implementation phases

1. **Companion protocol & channel metric (`runner-core`):** Add `TERMINAL_PRIORITY_FEATURE`, `ClientMessage::StreamPriority` (`StreamPriorityRequest` with decode/encode validation and defensive list limits), and `Records::in_flight_cost()`.
2. **Host adapter scheduler (`runner-daemon`):** Advertise `TERMINAL_PRIORITY_FEATURE` in `FEATURES`, track `(focused_sessions, visible_sessions, priority_active)` on `Adapter` and `attached_since_priority` on `Stream`, enforce `Hidden` output pausing + `64 KiB` bounded tail + lazy `Resync`, enforce `BACKGROUND_OUTPUT_WINDOW` (`50 ms`) and `BACKGROUND_IN_FLIGHT_CAP` (`64 KiB`) on `Visible`, implement 4:1 weighted scheduling in `Adapter::next_paced`, and thread `records.in_flight_cost()` from `remote/channels.rs`.
3. **Client aggregation & desktop reporting (`runner-daemon` `remote/client` + `runner-app`):** Add the local client-protocol RPC to report per-window remote visibility/focus, merge across open windows per host in `remote/client`, exempt `StreamPriority` from `Session::pending` write protection, re-send on reconnect/`routeSwitched`, and wire focus/tab/window-blur updates from `remote_client`.
4. **Docs & verification:** Update [docs/tech/remote-control.md](../tech/remote-control.md) with the `"terminalPriority"` capability and 3-tier scheduler behavior, and run automated + live slow-route verification.

## Verification

### Automated tests

- **`runner-core`:** Encode/decode round-trips, malformed-field rejection, list-cap enforcement, and `Records::in_flight_cost()` accounting across frame send and credit return.
- **`runner-daemon` (`companion/tests.rs`):**
  - Legacy clients (no `streamPriority` sent) keep `5 ms` coalescing and full `PACING_WINDOW` behavior unchanged.
  - `Hidden` stream emits zero `Output` chunks under flood, triggers zero `resync_fn` calls while hidden, retains its `Lease` and still delivers `Closed`/`Resized`, replays cleanly without snapshot when missed bytes `<= 64 KiB`, and lazily fetches one snapshot when promoted after overflowing `64 KiB`.
  - Fresh `Attach` after `streamPriority` starts as `Visible` (not `Hidden`) until the next `streamPriority` update.
  - `Visible` stream pauses at `in_flight_cost >= 64 KiB` while `Focused` continues sending up to `PACING_WINDOW`, and weighted scheduling delivers 4 `Focused` chunks per 1 `Visible` chunk when both flood.
  - Promoting a `Visible` stream with pending `50 ms`-coalesced output to `Focused` wakes immediately.
- **`runner-daemon` (`remote/client`) & `runner-app`:** Multi-window union keeps a tab `Visible` when hidden in Window A but shown in Window B; closing Window B demotes it to `Hidden`; `StreamPriority` never blocks voluntary route upgrades and re-sends after `routeSwitched`.

### Live verification

Run against the same-Mac two-host relay fixture (with Network Link Conditioner or throttled relay link, e.g. 1–2 Mbps / 150–250 ms RTT) and record evidence in `docs/tests/runs/1580-remote-pane-priority-<platform>.md`:

| Check | Expected evidence |
| --- | --- |
| Hidden tab flooding (`yes` / `cargo build`) + focused interactive pane | Focused pane keystroke echo stays near baseline RTT; host emits zero output frames for the hidden tab; switching back to the hidden tab recovers cleanly via `Resync` with its controller lease intact. |
| Two visible split panes (one flooding, one focused) on a throttled link | Focused pane stays responsive for typing and scrolling while the flooding split continues updating smoothly at background cadence without tripping channel-wide pacing stalls. |
| Fast LAN / Tailscale route with two active splits | Throughput and responsiveness remain indistinguishable from baseline; no unnecessary snapshot resyncs occur on visible splits. |
| Two remote windows open to the same host | Hiding a tab in Window 1 does not pause or stall that tab while it remains visible in Window 2; blurring both windows clears `Focused` without pausing visible panes. |
| Older client / host interop | Connecting a client without `streamPriority` (or host without `"terminalPriority"`) works cleanly with zero protocol errors. |
