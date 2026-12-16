# Isolate remote route changes per computer

Part 1 of [#1736](https://github.com/yicheng47/runner/issues/1736) covers the desktop client in `runnerd`. Editing or retrying a route for computer B must leave computer A on its own connection and retry schedule.

## Motivation

An in-process reproduction on `04041d50` paired one client with two computers. A was on Relay after its preferred LAN route failed. The test host accepted a fork on A and held the reply. LAN became reachable again without a network notification. Saving a LAN address for B immediately made A probe LAN and switch routes. The caller received `Remote route dropped; request was not replayed.` The host observed one fork. Retrying by hand could create another.

[Client](../../crates/runner-daemon/src/remote/client/mod.rs) increments a shared `policy_epoch_tx`. Every [route task](../../crates/runner-daemon/src/remote/client/route.rs) observes it. Even with an identical dial plan, a connected task cancels its current probe and can schedule another immediately. A task waiting to reconnect can wake early. A successful probe can also be discarded if the counter changes during its final eligibility check.

## Scope

For a change confined to B, A keeps its channel generation, pending work, probe task, retry step and deadline. A may still switch when its own probe succeeds or recover from an independent disconnect. A save on B can also refresh the account directory. If that refresh discovers a real change to A’s relay identity, A must process that change.

| Event | Which routes reconsider their plan |
|---|---|
| Save route order, enable or disable a route, restore defaults, edit or clear a LAN or Tailscale address | Only the edited computer, after the save succeeds |
| An authenticated `Welcome` changes an auto-learned endpoint | Only the sender’s route when [`learn_endpoints`](../../crates/runner-daemon/src/remote/client/directory.rs) reports `endpoints_changed`. Preserve manual overrides and the existing rule for keeping a live auto-learned connection |
| **Retry now** succeeds | Only the selected computer, after verifying the tested endpoint is still current and enabled. Retry must work even if the address is unchanged |
| A directory refresh changes relay ID or origin | Each affected fingerprint. Preserve cancellation of affected relay-only routes and existing offline handling |
| A manual save fails, a test runs without saving, a retry fails or becomes stale, or only `last_seen_at` changes | None from that event. Keep existing rollback, diagnostics and metadata updates |
| Account identity changes | Reconcile all routes as today. Cancel routes without direct endpoints, clear stale relay references on survivors and notify those survivors |
| Global **Route order**, network refresh, sleep or wake | Keep the existing independent signals and eligibility rules, including per-computer overrides and relay cooldowns |

**Boundary.** This fixes the spurious switch caused by B. Protecting requests during a legitimate switch on A belongs to part 2. Keep the existing no-replay rule. Cold connection startup, overview scans, workspace sync, wire messages, saved data formats and UI controls are unchanged.

## Implementation phases

1. **Reproduce the failure.** Extend [the daemon client tests](../../crates/runner-daemon/src/remote/client/tests.rs) with two distinct paired fingerprints on one `Client`. Use `DualFixture` for A and a second paired directory entry for B. Confirm that saving B causes an early dial on A before changing production code.
2. **Give each route its own policy counter.** Create a Tokio `watch` counter in `route::spawn`. Store the sender on the cloneable `route::Handle` and subscribe in `run` before reading the first plan. All clones share the sender. A replacement handle reads the current directory and starts with a fresh counter. Keep this counter separate from the channel generation used for input. A single shared watch containing the last changed fingerprint would lose A’s update if B changed before A read it.
3. **Notify the affected handles.** Resolve numeric relay IDs and aliases through the existing origin checks. Use the resulting fingerprint for a single lookup in `Inner::routes`. Skip missing or cancelled handles. Never spawn a route to deliver a notification. In `Client::computers`, replace the batch-wide `relay_id_changed` flag with notifications for changed handles in the existing traversal. Cover both account reconciliation paths, the status observer and `Client::cached`. Keep the registry lock synchronous and release watch borrows before awaiting.
4. **Preserve each consumer.** Use the same route-local receiver for reconnect backoff, the relay cooldown wait, active probe scheduling and the before/after check around `higher_route_targets`. Read the latest plan after coalesced edits. Keep the initial dial and post-`Welcome` eligibility checks. Remove the shared counter and adapt the failed-save and timestamp-only tests to observe their live handle.

In the implementation PR, clarify the scope of immediate retries in the [English guide](../guide/guides/remote-access.md), [Chinese guide](../guide/zh-CN/guides/remote-access.md) and [remote control reference](../tech/remote-control.md).

## Verification

### Daemon tests

Run `cargo test --locked -p runner-daemon --lib remote::client::`. Use paused Tokio time, explicit gates and per-computer dial counts. Start measuring once A has published its connection and armed its probe timer. Observe A’s policy counter across B’s completed save so a delayed task cannot produce a false pass. Keep the relay alive while advancing time.

| Case | Required result |
|---|---|
| Hold A’s fork with `ActionGate` after Relay connects. Make LAN reachable silently, then save B’s endpoint before A’s first scheduled probe | A makes zero extra dials and keeps its generation. Release the gate before the deadline. The caller receives the original result and `fork_calls` is one. At A’s original deadline it upgrades normally |
| Change B during A’s later probe backoff, reconnect delay or relay `Retry-After` | A keeps its original deadline and position in the 30/60/120-second probe schedule. A direct route added to A can still be tried during relay cooldown without redialing Relay |
| Pause A at `probe_recheck_gate` and edit B, then repeat with an edit disabling A’s candidate | B’s edit allows the original valid probe to win without a second dial. A’s own edit rejects the stale candidate. A global priority reversal still rejects it |
| Exercise the event table with active handles, an origin-scoped alias and multiple changed rows in one directory refresh | Only the intended policy counters advance. Back-to-back A and B edits both take effect even if neither task ran between saves |
| Edit B with no live handle, then connect and replace B’s handle | The save starts no connection. The next dial uses the saved plan. A notification on the retired handle cannot wake its replacement |
| Run existing account, network, sleep and wake regressions | Global changes still reach eligible routes. No dials occur while fenced and no input from a previous channel is replayed |

For new or changed tests that wait on real background work, run 20 iterations with nextest stress mode and record the count.

### Live checks

Use the [same-Mac two-host relay fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for these portions of the [remote regression suite](../tests/regression/remote.md). The fixture provides one client and one target. Use the daemon tests above to verify isolation between two targets.

- **REMOTE-ROUTE-02** — With Relay active, save a reachable preferred LAN address through **Test & Save**. Separately restore a failed saved address’s reachability and use **Retry now**. Both actions should promptly upgrade the selected computer.
- **REMOTE-ROUTE-01** — With a scrolled terminal open, disable the active route while another is available. Restore default ordering and change global **Route order**. Verify the selected route follows the effective order, scrollback survives and fresh input arrives once.

Record results in `docs/tests/runs/1736-per-computer-routes-mac.md`.
