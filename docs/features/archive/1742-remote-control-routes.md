# Manage connection routes for a paired computer

[Desktop issue #1742](https://github.com/yicheng47/runner/issues/1742) · Part of [#1736](https://github.com/yicheng47/runner/issues/1736). This feature covers **Settings → Remote access** and the outgoing desktop client in `runnerd`.

## Motivation

Today, Runner can learn a LAN address over Relay and switch to it without the user ever choosing that address. If the computer moves to a new network, the user has to work out which address Runner saved and which one it might replace. The current popover also separates route order from the controls that enable each route.

Give each computer one page where the user can see which route is in use, choose the order, and fix an address after a network change. The paired fingerprint identifies the computer. An address only tells Runner where to try it.

**Decision for #1742.** The last configured switch stays usable. This supersedes the issue’s original last-route guard. Turning off every outgoing route keeps the computer paired and displays **Turned off** until the user enables a route.

## Scope

### Open a computer

Keep the overview map, incoming controls, **Default route order**, and **Computers and phones**. A paired computer’s whole row opens its settings page in the same window. Show a trailing chevron and row hover. Route links in the map and list lead to the same page. A warning opens the affected route inline. Keep the existing actions for incoming-only devices, unpaired computers and revoked access.

The page has a **Remote access** back link, computer name, connection summary, platform and version, a diagram of the path to the computer, **Routes**, **Paste pairing link** and **Pairing**. Show the actual route, measured round trip and encryption state when connected. Keep fingerprint copy, pairing date, **Revoke incoming access** where applicable and **Forget** separate from the route switches. Going back shows the updated overview.

### One list controls priority and availability

Show **Local network**, **Tailscale** and **Runner relay** in priority order, including unconfigured and disabled routes. The read-only **Priority** header mirrors the rows, for example **1 LAN → 2 Tailscale → 3 Relay**. Highlight the live route in the current theme’s accent and show its measured latency. Relay can be third and still carry the connection. **Ready** and **Off** stay neutral. With no live route, clear the highlight and latency.

| Target | Action |
|---|---|
| Left grip | Drag a row. Show the lifted row and insertion line. On drop, save this computer’s order and renumber the header. A cancelled drag changes nothing. |
| Row body or disclosure chevron | Expand or collapse details in place. Only one row opens at a time. Keep the editor attached to its route when reordered. |
| Right switch | Immediately enable or disable this route without expanding, reordering or losing the saved address. |
| **Add** beside **No address saved** | Open the missing direct route’s fields in place. Show a switch once configured. |
| **Reset to default** | Remove the custom order and follow the overview’s default order again. Keep switch positions and addresses. |

Only the grip starts a drag. Fields and buttons handle their own clicks. There is no separate **Use first** action. The computer follows changes to the global order until the user reorders its rows. Toggling a switch preserves that choice.

### Turn connections off and back on

- If another route is enabled, disabling the live one triggers normal fallback. Skip missing and disabled routes. Keep the shared 500 ms head start for direct routes ranked ahead of Relay, higher-priority probes and terminal resume. Change the live highlight only when the connection changes.
- A reorder or successful test can make another route preferable. Follow [the existing upgrade rules](https://github.com/yicheng47/runner/blob/v0.22.3/docs/features/1736-safe-route-upgrades.md) and let pending writes finish while the live route remains healthy and allowed. Disabling the live route takes effect immediately.
- Turning off the last configured route disconnects this computer immediately, without confirmation. Stop outgoing dials, probes, retries and reconnects, including on wake, network changes and restart. Discard late results. Keep remote sessions running and never replay pending actions or stale terminal input.
- Show **Turned off** on the page, in the list and on the map. Remove the outgoing edge and count, retain any incoming connection and describe incoming permission only if granted. A reconnect or open action should direct the user to the switches. Keep offline, missing setup, host-side pause and revoked access distinct. A failed dial or a signed-out account alone cannot set **Turned off**.
- Turning a route back on resumes normal connection handling for that computer. Keep the other switches off. Changing priority, editing a saved address or refreshing account metadata cannot undo a deliberate stop. Incoming listeners, access grants and every other computer are independent.

### Add, test and edit routes

**Manual entry.** Expand Local network for a local IP or hostname, or Tailscale for a Tailscale IP or MagicDNS name. Show the saved port or prefill `41920` for a new route. Require a valid host and port (1–65535). A blank address cannot be saved. Remove **Auto-learn**, source badges and instructions for restoring automatic addresses.

**Test connection** checks the saved endpoint. With edits, show **Cancel** and **Test & Save**. Enable saving only when both fields are valid. Check the proposed endpoint against the paired key with the existing three-second handshake timeout. Only a successful check for the current edit can replace the saved value.

Show the result below the fields. Offer **Retry** on timeout or refusal. Show **A different computer answered** on a key mismatch. Remove **Save anyway**. Cancelling, leaving the editor or receiving a stale result must never save a draft. An explicit test is a single check and cannot enable an off route. Keep diagnostics and **Retry now** for enabled routes.

**Runner relay** expands to show account, verification and encryption status with **Test relay**. Report sign-in or availability problems there. A test must check the requested route even if another route is live, without changing priority or taking over the live connection.

### Where addresses come from

| Event | Effect on saved LAN and Tailscale endpoints |
|---|---|
| First pairing | After successful pairing, store only the direct addresses and port in the accepted link, regardless of which route won. A Relay-only link or PIN starts with neither address. |
| **Paste pairing link** on a paired computer | Parse the link and compare the full fingerprint with this pairing. Preview the fingerprint and all new or changed endpoints. Apply them in one save after one confirmation. Keep omitted routes, existing switch choices, priority, pairing keys and Relay settings. |
| Successful manual **Test & Save** | Save only the verified address and port for the edited route. |
| Pairing or reconnect `Welcome`, route switch, directory refresh | Never create, replace or clear direct addresses from advertisements. Continue updating last seen, host metadata, Relay association and diagnostics. |

For a matching link with two new addresses, show **Add both routes**. New addresses join the normal priority order. If the user turned off the computer or that route, leave it off until explicitly enabled.

Reject malformed links and different fingerprints before writing. Cancellation and unchanged links leave everything intact. Import only addresses. Keep the existing pairing and verify the pinned key on connection. Keep the link secret out of the preview, storage and logs.

Read existing directory entries in place. Keep previously learned addresses and ports as saved values alongside manual ones, including across upgrade and restart. Preserve existing order, disabled routes, pairing keys and dates. No host-side protocol, listener, pairing-window or global scheduling changes are required.

## Design reference

Use `runner/desktop/specs/1742-remote-control-routes.pen` at `f469ced`. The same interactions apply in Carbon and Runner Light.

| Flow | Pencil frames |
|---|---|
| Open a computer and return | `g82VNp` (`q22jo` → `G2NI5f`), `utGzC` (`nz3sJ` → `l27xig`) |
| Last switch off and back on | `cDNk0` (`YAlpP` → `cwRp0` → `fPUlZ`) |
| Inline edit and feedback | `to6gU` (`a3iuR`, `M6nSC`, `GpKJE`), results `S0wTA4`, `j1LROc`, `zChuz` |
| Relay-only setup and link review | `UDK8X` (`Ph973` → `WOfrN`, dialog `c4P0dg`) |
| Add a direct route or test Relay | `suYcs` (`TFurq`, `jwKzG`, `JzkbI`) |
| Drag and drop, priority header and row states | `zJhQy` (`pB8hS` → `qDFLS` → `DLwxq`, examples `k9sDTr`, `xNHw6`, `J9DWgQ`) |

## Implementation phases

1. Separate address writes from metadata updates in the [desktop client](../../../crates/runner-daemon/src/remote/client/mod.rs) and [local directory](../../../crates/runner-daemon/src/remote/client/directory.rs). Exercise first pairing, old directory entries and grouped link updates with the existing [link parser](../../../crates/runner-core/src/remote/pairing_uri.rs).
2. Remove the last-route guard from policy validation and the UI. Handle deliberate shutoff in the [route loop](../../../crates/runner-daemon/src/remote/client/route.rs) before ordinary offline retry handling. Preserve [per-computer isolation](https://github.com/yicheng47/runner/blob/v0.22.3/docs/features/1736-per-computer-routes.md) and roll back failed saves.
3. Replace the [routes popover](../../../crates/runner-app/src/surfaces/remote_client/route_controls.rs) with the computer page and wire all existing entry points to it. Update localized copy, the [English](../../guide/guides/remote-access.md) and [Chinese](../../guide/zh-CN/guides/remote-access.md) guides, the [technical reference](../../tech/remote-control.md) and the outdated popover and automatic-learning expectations in [remote regression cases](../../tests/regression/remote.md) with the implementation.

## Verification

### Automated

- Pair via PIN, a Relay-only link and a link with a direct address. Send conflicting, additional and absent endpoints in `Welcome` during pairing, fallback and reconnect. Reload the directory and verify the accepted values, updated last seen and unchanged trust.
- Upgrade a directory with both legacy address sources. Exercise a same-key edit, timeout, refusal, wrong key, cancellation, late success, failed disk write and a two-address import. Check that only an accepted change persists and a failed import cannot partially update the computer.
- With controlled time and dial counts, disable the last route during a dial, a live connection and backoff. Cover Relay-only and direct-only pairings. Expect zero automatic attempts after shutoff through wake, restart and priority changes. Re-enable one route and observe only that route resume. Verify a second computer keeps its channel, pending request and retry schedule.
- Exercise default inheritance, reorder, cancelled drag, reset, expansion and switch clicks independently. Reorder during a pending write and verify one host call and one reply. The lower-priority connection stays highlighted until a replacement connects.

### Live desktop

Use the paired two-host fixture for the affected parts of **REMOTE-PAIR-10**, **REMOTE-ROUTE-01** and **REMOTE-ROUTE-02**. Record results under `docs/tests/runs/1742-remote-control-routes-<platform>.md`.

1. Start on Relay only. In both themes and at narrow and wide widths, enter from the map and list, add and edit direct routes, test Relay, reject a different computer’s link and review a matching link once. Verify success, retry and mismatch feedback inline.
2. Reorder with a route expanded. Force fallback and recovery with a scrolled terminal and mission feed open. Verify the header, actual route, terminal position and feed agree across the switch.
3. Turn off the final route on a two-way pairing. Go back, restart and check the overview, incoming access and absence of outgoing retries. Re-enable one saved route and reconnect without pairing again.
