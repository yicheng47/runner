# 1757 — Remote access breadcrumb and connection map

Tracking issue: [#1757](https://github.com/yicheng47/runner/issues/1757). Layout fixes in **Settings → Remote access**, after the connection map (#1722) and the [computer page](1742-remote-control-routes.md) (#1742).

Design: `runner/desktop/specs/1757-remote-access-polish.pen`, signed off on 2026-12-17. Build the panels marked **Chosen** and the cases below them. The other options are kept for comparison only.

| Board | Chosen | Cases |
| --- | --- | --- |
| `AkAzD` Back from a computer page | C `UaCjc` | States `tdZkW`, Runner Light `jt4sZ` |
| `ybj6k` Connection map with links on one side | B `f5VX9` | One computer `sNrp9`, six computers `RmWio`, incoming only `Es4J6`, Runner Light `l2Hpky`, narrow window `ysPy0` |
| `WOT5R` Relay is another connection | `Cns0v` | All three routes `IDUEt`, relay only `A4oKNg`, both sides `fQoaV`, Runner Light `Yj8LC` |

## Problem

- The way back from a computer's page is a small muted `← Remote access` link above the name. It reads like a section label, and Tab skips it.
- With direct links only, the map always draws three columns: devices that only open this computer, this computer, and everything else. When every link is two-way or outbound, the left column is empty under its heading and the map leans right. With only incoming links it leans left.
- Relay is drawn as a box between the computers, with its own column and layouts. An idle computer always lands behind that box, even when it has a saved LAN address that Runner would try first, so the same computer jumps from one side to the other when its connection closes.

## Breadcrumb on the computer page

Replace the back link with the breadcrumb that the Roles and Crews pages use, `profile_page::breadcrumb`: **Remote access › Mac Studio**.

- **Remote access** goes back exactly as the link does today: it closes the page, cancels its running tests and returns focus to the settings page.
- Hover, keyboard focus, Enter and Space come from the shared breadcrumb. Do not restyle it.
- The current name uses the interface font, medium weight and the main text color. A long name is cut with an ellipsis and never wraps or pushes the page wider.
- The name updates if the computer is renamed while its page is open.
- The rest of the page does not move or change. Settings → Agents keeps its own back button.

## Connection map

### One rule for sides

A device's side depends only on who can open whom, never on its route or connection state.

| Device | Side |
| --- | --- |
| Only opens this computer | **Opens this computer**, left when both sides are in use |
| Opened by this computer, both ways, or online and not paired yet | **Outbound & both**, right |

| Map | Layout |
| --- | --- |
| Devices on both sides | Three columns, as the direct-only map draws them today |
| Devices on one side only | One centered group: this computer on the left, the devices on the right under their heading, with equal space outside both |
| All offline, none paired, or narrower than 560 px | Unchanged |

The relay-only layout, the mixed direct and relay layout, the Relay box and its line to this computer are removed.

### Connections

Healthy connections use the current theme's accent for the line, arrows, peer details and latency pill. The same accent marks enabled chips on this computer, listening or connected incoming routes and active routes in the device list. The label and icon identify the route.

| Connection | Line | Card |
| --- | --- | --- |
| LAN, Tailscale | Solid, with a Wi-Fi or network icon beside the latency | **LAN** or **Tailscale** and the direction |
| Relay | Solid, with a cloud icon beside the latency | **Relay** and the direction |
| Online, not connected | Dotted gray, no pill | **Online** and the direction. No route is named, because none is in use |
| Online, not paired | Dotted gray, no pill | **Online** and **Pair**, as today |

Incoming links without a latency measurement have no pill. Slow, reconnecting, revoked and turned-off devices, warning badges, arrows, **+N more** after three cards and the offline tray work as they do today.

### Sizes

- In the centered group, this computer's card keeps its size and the other cards keep their height and spacing. Their width is a quarter of the map, from 140 to 200 px, and the gap between the columns is 24% of the map. Adjust these only if a latency pill or heading would collide.
- In the centered group, each heading starts at the left edge of its column. A side with no devices has no heading.
- The layout changes immediately when a device changes sides, with no animation.

### Text

Remove the strings that only the old layouts used: `remote.direct_heading`, `remote.cloud_hop`, `remote.via_relay` and `remote.encrypted`. The Chinese `remote.outgoing_direct` says the links are direct, which is no longer always true: change it to `本机访问和双向`.

## Code

- `crates/runner-app/src/surfaces/remote_client/route_controls.rs`, `render_computer_route_page`: the back link. Tests click `REMOTE_COMPUTER_PAGE_BACK` at its center, so that selector must stay on the clickable part and not cover the whole breadcrumb.
- `crates/runner-app/src/surfaces/profile_page.rs`, `breadcrumb`: the shared control.
- `crates/runner-app/src/surfaces/settings/remote/topology.rs`: `Mode`, `compute_topology_layout`, `TopologyLayout::headings`, the relay badge and `peer_node`. `Balanced`, `RelayOnly` and `DirectOnly` become one mode, and the wide row form of `peer_node` goes with the relay-only layout.
- `PeerLink::resolve` in `crates/runner-app/src/surfaces/remote_client/mod.rs` stays as it is. The device list already shows an idle computer's first route without it.

The accent change also applies to `listener_tile` in `settings/remote/routes.rs` and the device list in `remote_client/mod.rs`. Nothing changes in `runnerd`, the CLI, the client protocol or storage.

## Guide

Update [Remote access](../guide/guides/remote-access.md) in English and Chinese:

- The computer page's back link becomes a breadcrumb.
- Explain how the theme accent marks healthy connections, how the labels and icons identify each route and how a dotted line marks an online computer with no active connection. The sides show who can open whom. Links on one side only are drawn as a centered pair of columns.

## Tests

| Test | Covers |
| --- | --- |
| Layout, every width from 560 to 792 px, zero to six devices on each side, every route | Three columns with devices on both sides. Equal space on both sides and two headings with devices on one. Nothing overlaps or leaves the map, and edges end on the right cards |
| Sides | Each access type lands on its side over LAN, Tailscale and Relay, and when online but not connected. A computer keeps its side when its connection closes or changes route |
| Active routes | LAN, Tailscale and Relay share the theme accent. A Relay link shows **Relay** on the card and a cloud in the latency pill when available. No box is drawn |
| Computer page | The breadcrumb shows the name. Click, Enter and Space each return to the overview with focus on the settings page. A long name stays on one line at a narrow width |

Existing overlap and geometry tests keep their assertions, apart from those that encode the removed layouts.

## Live checks

QA runs these on macOS in the development app, with the [same-Mac two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), signed in to the hosted relay and paired over LAN.

1. **Two-way LAN link.** The map is centered in Carbon and Runner Light, at a wide window and near the narrowest width that still shows the map. The latency pill, arrows and device card match the design, and clicking the card opens the computer's page.
2. **Tailscale and Relay links.** Switch from LAN to Tailscale and then to Relay. In Carbon and Runner Light, the same card stays in place and the line keeps the theme accent. Check the route label and the network or cloud icon beside the latency. There is no Relay box.
3. **Idle.** After the remote workspace closes and the connection ends, the card stays on its side with a dotted line and **Online**, naming no route.
4. **Incoming only.** With the link limited to incoming access, the map stays centered under **Opens this computer** and the arrow points at this computer.
5. **Breadcrumb.** On the computer's page, go back once by clicking **Remote access** and once with Tab and Enter. The hover and focus states match the design in both themes.

Devices on both sides, overflow and long names are covered by tests, because the fixture has only two computers.
