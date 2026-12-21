# Open a saved direct connection without waiting for Runner relay

Part 3 of [#1736](https://github.com/yicheng47/runner/issues/1736). When a paired computer has a saved Local network or Tailscale address, start connecting to it at once and refresh the relay's computer list in the background.

## Motivation

Opening a computer that has no live route goes through `Client::route` in the [remote client](../../crates/runner-daemon/src/remote/client/mod.rs). While signed in, it calls `computer()`, which waits for `ListAccountHosts` whenever the five-second list cache has expired. Only then can the first LAN or Tailscale dial start. A slow relay therefore delays a connection that never needed it, by up to the 15-second HTTP timeout. In the issue's fixture, a list response held for five seconds produced zero LAN dials until it was released.

Everything a direct dial needs is already saved: the pinned key, addresses, route order and switches. [#1742](archive/1742-remote-control-routes.md) added `local_paired_computer` and `effective_dial_plan`, and already uses them to start a route when a computer is switched back on.

## Scope

| Situation | Required behavior |
| --- | --- |
| A paired computer has at least one enabled saved direct address and no live route | Resolve it from saved data and start the route at once. Run one list refresh in the background, joining a refresh already in progress. |
| This account has a saved Relay id for the computer | Include Relay in the first plan. Route order and the shared 500 ms head start work as they do today, even while the list is pending. |
| Every dial fails while the refresh is still running | Keep the waiting requests open until the refresh settles. If it adds or changes the Relay target, dial that target once without backoff. Otherwise report today's error and continue with today's retry schedule. An outdated saved Relay id counts as a failed dial. |
| Relay returns a final rejection, such as an unrecognized pairing | Report it at once, as today, without waiting for the refresh. A different computer answering at a saved direct address is still only a failed dial. |
| The refresh finishes after a route connects | Update the name, Relay id, aliases and online state. Never close, restart or replace a healthy direct connection. |
| The refresh fails, times out or is rate limited | Keep the existing caching and rate-limit rules. A direct connection stays up and its workspace shows no error. |
| The account changes or signs out during the refresh | Discard the old account's result and follow the existing account-change rules. |
| The list says the computer is offline while direct dials are running | Let the dials finish. The listing matters only after they fail, as today. |

Keep these paths as they are:

- A request on a live route reads no list and starts no refresh.
- Relay-only computers, computers whose direct routes are all switched off, unpaired computers and unknown ids still look up the list first. The list and Relay are the same service, so dialing early gains nothing.
- A computer that is **Turned off** is refused without a dial or a refresh. Forgotten computers and sleep are also refused as today.
- After a wake, dialing still waits for the wake release. The list lookup currently performs that wait inside `computers()`, so the new path must do it itself before starting a route.

Requests that open the same computer together, such as follow, overview and terminal attach, must still share one route. Keep the pinned-key check, per-computer isolation, pending-write protection and terminal resume order.

The host list itself still appears after the relay answers, so on a fresh launch its rows can arrive late. Showing saved computers before that is separate work, as are the overview, title-refresh and desktop-sync items in #1736. Wire messages, storage and UI controls stay unchanged.

## Implementation phases

1. Reproduce the wait on the current code with `DualFixture` and `before_list_gate`: signed in, pairing saved, list cache empty. Count direct dials while the list is held.
2. Resolve eligible computers locally in `Client::route` and start the background refresh through the existing list path, so caching, rate limits and route updates stay in one place. Tie the refresh to the client's lifetime.
3. Make a fully failed first dial wait for a running refresh before it reports an error or marks the computer offline. The wait must end at once on cancel, sleep, shutoff or a route change.
4. Update the [English guide](../guide/guides/remote-access.md), [Chinese guide](../guide/zh-CN/guides/remote-access.md) and the `Client` description in the [remote control reference](../tech/remote-control.md).

## Verification

### Daemon tests

| Case | Evidence required |
| --- | --- |
| Hold the list and open a computer with a saved LAN address. Repeat with Tailscale, and with the id given as a Relay id | The overview returns over the direct route while the list is still held. Releasing it leaves the route generation and terminal unchanged. |
| Send follow, overview and attach together while the list is held | One route, one set of dials and one list call. A later request on the live route adds no list call. |
| Hold the list with a saved Relay id and an unreachable direct address | Relay is dialed after the head start and connects without the list. |
| Hold the list with no saved Relay id, then with an outdated one, and an unreachable direct address | No offline event or request error before release. After release the new Relay target is dialed once and the original request succeeds. If the list adds nothing, the caller gets today's error once. |
| Fail, time out and rate limit the list. Change accounts while it is held | The direct route stays connected. Cache timing is unchanged. The old account's result is never applied. |
| Reject the pairing over Relay while the list is held. Separately, let a different computer answer at the direct address | The rejection is reported before release. The wrong computer is treated as a failed dial and Relay is tried. |
| Turn the computer off, forget it or put this computer to sleep, before opening and while a failed dial waits for the list | No new dial. Waiting callers get the matching error. Wake still gates the first dial. |
| Open Relay-only, all-direct-off and unpaired computers while the list is held | No dial before release, as today. |

Use explicit gates and paused Tokio time, with no fixed sleeps. Run `cargo test --locked -p runner-daemon --lib remote::client::`, plus 20 filtered nextest stress iterations for new or changed tests that wait on real background work.

### Live checks

Use the [same-Mac two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) and the affected parts of **REMOTE-ROUTE-01**. Give only the private Client an `HTTPS_PROXY` pointing to a temporary loopback tunnel that can hold new connections open without answering, as the Host did in the [#1041 run](../tests/runs/1041-remote-host-states-mac.md). Make no machine-level network changes. Record results in `docs/tests/runs/1736-direct-connection-startup-mac.md`.

1. **Slow relay, direct address works.** With a remote window open over LAN, quit the Client and stop its daemon. Hold the tunnel and relaunch. The workspace must load over LAN while the relay is still held. Record the time taken. Release the tunnel and check that the terminal does not reconnect or repaint. Repeat with Tailscale if it is available.
2. **Direct address fails.** Make the saved LAN address unreachable and relaunch with the tunnel open. Relay takes over. Repeat with the tunnel held for a few seconds and then released. The window connects over Relay without needing a manual retry.
3. **Turned off stays off.** Turn off every route, then relaunch with the tunnel held and again with it open. The computer shows **Turned off** and the Host sees no connection.
