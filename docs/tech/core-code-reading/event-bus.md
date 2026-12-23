# EventBus and the per-slot inbox

Read on 2026-12-23 against Runner `ff2d2f18`. The examples use the new private type name `SlotInbox` and short labels for event IDs.

A slot reads message A. Before its acknowledgment reaches the log, message B arrives. **How does Runner make sure the next read still finds B?** Follow the two file positions in [`event_bus/mod.rs`](../../../crates/runner-daemon/src/event_bus/mod.rs). The bus can finish processing the entire log while the slot's read position still points just past A.

## Who owns the state?

[`mount_mission_router`](../../../crates/runner-daemon/src/ops/mission.rs#L1146) connects a mission's roster, router and bus. [`BusRegistry`](../../../crates/runner-daemon/src/event_bus/mod.rs#L515) maps each mounted mission ID to one `Arc<EventBus>`. Mounting the same mission again returns another reference to that bus.

```text
EventBus                                      Consumer thread
  watcher ── filesystem ping ───────────────► receiver
  consumer ── JoinHandle                      EventLog
  shutdown ◄──── shared AtomicBool ─────────► shutdown flag
  cursors  ◄──── snapshot after each tick ──  BusState
                                                inbox[handle] → SlotInbox
```

[`EventBus::for_mission`](../../../crates/runner-daemon/src/event_bus/mod.rs#L140) installs the watcher and spawns a named OS thread. The `move` closure takes the receiver, log and shared handles. It creates [`BusState`](../../../crates/runner-daemon/src/event_bus/mod.rs#L266) inside the thread. Only that thread mutates the inboxes, so it needs no lock around them.

**Why a slot inbox?** A role is a reusable agent configuration. Two slots named `frontend` and `backend` can use the same developer role. Each slot has its own handle and read position. The private type is named `SlotInbox` for that reason. Existing event fields such as `role_handle` keep their wire names.

## Follow two messages and a read

The [consumer loop](../../../crates/runner-daemon/src/event_bus/mod.rs#L187) runs [`tick()`](../../../crates/runner-daemon/src/event_bus/mod.rs#L327) immediately, starting at byte zero. After that it wakes on a filesystem ping or a 500 ms timeout. Both paths call the same function. A missed ping costs time, and a duplicate ping usually finds no new bytes.

Each tick reads from `BusState.next_offset`. It applies membership changes in log order and uses [`Event::addresses`](../../../crates/runner-core/src/model.rs#L427) to match messages to recipients. A broadcast reaches the current members except its sender. During replay the bus first finds late joins so a slot on today's roster doesn't inherit earlier broadcasts.

Here is the [cursor replay test](../../../crates/runner-daemon/src/event_bus/mod.rs#L1204) with illustrative byte offsets. The first tick ends after A. The second processes B and the acknowledgment together. Each offset points just past the listed line.

| Log entry | End byte | QA's `matched` | `read_idx` | Unread |
|---|---:|---|---:|---:|
| Coder writes to QA before QA joins | 100 | `[]` | 0 | 0 |
| Human adds QA | 200 | `[]` | 0 | 0 |
| Coder broadcasts A | 300 | `[A]` | 0 | 1 |
| Coder broadcasts B | 400 | `[A, B]` | 0 | 2 |
| QA acknowledges through A | 500 | `[A, B]` | 1 | 1 |

`matched` holds message IDs in append order. The unread slice is `matched[read_idx..]`, so its length is `matched.len() - read_idx`. The message bodies stay in `events.ndjson`.

[`handle_inbox_read`](../../../crates/runner-daemon/src/event_bus/mod.rs#L442) looks up A in the slot's `offsets` map. It sets the watermark to A, saves byte **300** as `ack_offset`, and advances `read_idx` past A. The bus itself has reached byte **500**. Starting the next read at 500 would skip B. Starting at 300 preserves it, even after a daemon restart.

## What the CLI can see

After each tick, [`BusState::cursors()`](../../../crates/runner-daemon/src/event_bus/mod.rs#L303) copies three values per slot into a snapshot. QA's [`MissionReadCursor`](../../../crates/runner-core/src/protocol/mission.rs#L15) now has `start_offset = 200`, `ack_id = Some(A)` and `ack_offset = 300`.

```rust
cursors: Arc<Mutex<Option<BTreeMap<String, MissionReadCursor>>>>,
```

- `Arc` lets the bus and consumer thread share the snapshot allocation. Cloning the handle increments its atomic reference count.
- `Mutex` lets the consumer replace the snapshot while daemon requests use [`read_cursor()`](../../../crates/runner-daemon/src/event_bus/mod.rs#L240) to clone one entry under the same lock.
- `Option` starts as `None` until the first snapshot is published.
- `BTreeMap` indexes cursors by slot handle and iterates in handle order. The lookup only uses `get(handle)`. Message order comes from `matched`, so a hash map would also satisfy this lookup.

[`runner msg read`](../../../crates/runner-cli/src/msg.rs#L90) requests the caller's cursor from the daemon. [`capture()`](../../../crates/runner-cli/src/msg.rs#L123) starts a normal read at `max(start_offset, ack_offset)`. With no cursor it scans from byte zero. The CLI also checks the log for newer joins and acknowledgments, so it can handle a stale snapshot.

## Where the router takes over

[`BusEmitter`](../../../crates/runner-daemon/src/event_bus/mod.rs#L61) sends four callbacks to [`RouterSubscriber`](../../../crates/runner-daemon/src/router/mod.rs#L923). The composite emitter also forwards updates to the app's event channel.

| Callback | What the router learns |
|---|---|
| `appended` | One event and the byte position after it |
| `inbox_updated` | A slot's unread count and latest addressed message ID |
| `watermark_advanced` | Which message the slot has acknowledged through |
| `caught_up` | All entries in this batch have been processed |

In the example, QA's unread count briefly reaches two. At `caught_up`, [`backlogs_projected()`](../../../crates/runner-daemon/src/router/mod.rs#L719) stores the final count of one and tells the dispatcher which handle changed. A terminal notice can now cover B. Only a read acknowledgment advances QA's watermark.

## When does the thread exit?

[`BusRegistry::unmount`](../../../crates/runner-daemon/src/event_bus/mod.rs#L547) removes the bus and calls [`stop()`](../../../crates/runner-daemon/src/event_bus/mod.rs#L233). It sets the shutdown flag, takes the join handle once and waits for the consumer to finish. The consumer does a final tick before returning so pending writes can still reach subscribers.

Dropping the last `Arc<EventBus>` also sets the flag. [`Drop`](../../../crates/runner-daemon/src/event_bus/mod.rs#L249) skips the join because a consumer blocked in an emitter could deadlock the caller. Dropping the handle detaches the thread. The thread releases its own state when its closure returns.
