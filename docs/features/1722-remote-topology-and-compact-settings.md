# 1722 — Remote Access Adaptive Topology Hero, Compact Incoming Tiles & Simplified Device List

Tracking issue: [yicheng47/runner#1722](https://github.com/yicheng47/runner/issues/1722)

Signed-off design: `runner/desktop/specs/1722-remote-topology-and-compact-settings.pen` (private `yeelinks_design` repo; 2× PNG exports at `runner/desktop/specs/exports/1722-remote-topology-and-compact-settings/`).

## Motivation

Before releasing `v0.22`, **Settings → Remote access** can make multi-device connectivity legible at a glance while removing vertical bloat and visual glare:

1. **No at-a-glance network view.** Understanding which peers are currently connected, which links go direct (`LAN` / `Tailscale`) vs. through `Runner relay`, which direction access flows, and which links fell back or need pairing requires mentally combining four table columns, an arrow legend, and incoming listener cards.
2. **Incoming switches and `Relay PIN` consume too much vertical space.** Three stacked multi-line listener blocks plus a standalone `Relay PIN` row take ~320 px even when `LAN` and `Tailscale` are off, pushing **Computers and phones** far down the page.
3. **Spreadsheet table chrome cramps rows and obscures actions.** Fixed-width `Device | Status | Route | Access` headers cause premature truncation on normal windows, the `This computer` row renders three empty dashes, the legend line repeats text already shown on every row, and `⋯` is vague compared to an explicit edit trigger.
4. **Solid `#00FF9C` CTA glare in Dark mode.** Solid neon green `Pair a device` and `Set PIN` buttons overpower dark Carbon surfaces and compete with live emerald topology edges.

## Signed-off Design Reference

All four boards live in `runner/desktop/specs/1722-remote-topology-and-compact-settings.pen` (2× PNGs at `~/repos/yeelinks/yeelinks_design/runner/desktop/specs/exports/1722-remote-topology-and-compact-settings/`):

- **`Board 1 — Settings: Remote access (Full Page · Dark & Runner Light)` (`nN5Ro`, `board1-settings-remote-access-full.png`)** — Full 1120 px Settings windows in Dark (`zbLtz`) and Runner Light (`HtnQb`): adaptive top topology hero, `1A` 3-column incoming tiles with clickable status pills and inline PIN, simplified headerless **Computers and phones** list (`FoljK`, `aDXje`) with explicit pencil edit buttons (`✎`), and `B1` Tinted Emerald CTAs.
- **`Board 2 — How 1A Tiles Work (Popovers & All Listener States)` (`tfDjB`, `board2-incoming-tiles-and-popovers.png`)** — Open anchored popovers under `Local network`, `Tailscale`, and `Runner relay` active status pills (`● Listening ▾` / `● Connected ▾`), plus all remaining tile states (`Off`, `Port in use`, `Not detected`, `Set PIN`, `PIN locked · Unlock`, `Signed out`).
- **`Board 3 — Adaptive Topology Matrix (All Real-World Cases)` (`q3UmpA`, `board3-adaptive-topology-matrix.png`)** — All deterministic topology cases: Mixed LAN + Tailscale + Relay (`Balanced`, `kIueI`), Away / Relay-only (`Left-anchored`, `ndFfN`), Account-free / Direct-only (`Centered directional`, `HlbAL`), Degraded & Error states (`sIGqx`), 14-device Dense Fleet overflow (`X14Zyt`), and Runner Light parity (`pkEnV`).
- **Board 4 — Empty state (0 hosts)** (`board4-empty-state.png`) shows the signed-off E1 topology and empty device list in Dark and Runner Light.

## Scope

This is a **`frontend-only`** change confined to `crates/runner-app`, localization files, and user guides. It reuses existing `RemoteStatus`, `RemoteTrust`, `Computer`, `PairedDevice`, and `ClientState` snapshots with zero daemon protocol, CLI, or SQLite schema changes.

### 1. Top Adaptive Topology Hero (`crates/runner-app/src/surfaces/settings/remote/topology.rs`, `remote.rs`)

- **Replaces the plain top status card:** Render the Topology Hero card directly below the **Remote access** page header (keeping the enrollment card and approval reminder above/inline while actively enrolling).
- **Hero header bar:**
  - Left: status halo dot (emerald when healthy, amber when any active link is degraded/reconnecting/revoked or host relay is reconnecting, spinner while connecting) + `{host_name} · {live summary}` + breakdown subtitle (e.g. `2 LAN · 1 Tailscale · 2 Relay · 2 offline`).
  - Right: compact truncated fingerprint chip (`2fd4 … 412b` with `CopyValueButton`, copying the full fingerprint and preserving `REMOTE_FINGERPRINT_COPY`) + **`Pair a device`** styled with **`ButtonVariant::Tinted`** (calm emerald tint, zero solid `#00FF9C` glare).
- **Truthful depth-≤2 star model (no whiteboard/drag/zoom framework):**
  - Never invent peer-to-peer edges between remote devices; every edge connects `This computer` to a known peer either directly (`LAN` / `Tailscale`) or through the single `☁ Relay` satellite hub.
  - Implement a pure, deterministic layout module (`compute_topology_layout(rows, status, clients, width) -> TopologyLayout`) with zero pan/zoom/drag state and zero scroll-wheel hijacking:
    1. **`Balanced`** (both Direct LAN/Tailscale and Relay have active/online/error peers): Direct wing left (LAN in emerald `theme::accent()`, Tailscale in cyan `theme::info()`), `This computer` hub center with compact `[LAN] [TS] [Relay]` listener chips, `☁ Relay` satellite hub right-of-center, and Relay peers fanning right.
    2. **`RelayOnly`** (0 Direct peers active, ≥1 Relay active/online/error): Left-anchored reflow — `This computer` shifts left, `☁ Relay` centers, and wide single-row Relay peer cards fan right so there is never a blank left hemisphere.
    3. **`DirectOnly`** (Relay off/signed-out or 0 Relay peers, ≥1 Direct active): Centered directional reflow — omit the `☁ Relay` hub; incoming direct peers (`↙`) sit on the left, `This computer` sits center, and outbound/both direct peers (`↗` / `⇄`) sit on the right.
    4. **`AllOffline`** (0 active/online peers, ≥1 offline peers): Compact `~140 px` card with `This computer` centered, `"No active links right now"`, and offline pills in the bottom tray.
    5. **`Empty` (E1, no paired or discovered peers).** At widths of 560 px and above, use a 172 px graph with the 96 px host card centered at y=94. The three headings are `OPENS THIS COMPUTER`, `THIS COMPUTER` and `CONNECT TO ANOTHER`. Each outer heading aligns with a 66 px tall dashed action card. The left QR card `Pair a phone or Mac` opens `Pair a device` to share a QR code or five-minute link, with a dashed emerald arrow pointing into the host. Mute the heading, card and arrow and prompt the user to enable a route while pairing is unavailable. The right plus card `Add a computer` opens the link entry dialog, with a dashed neutral arrow from the host to the card. These setup actions represent no live peers or routes. Below 560 px, keep the summary strip and use the existing header and device list actions.
- **Overflow, asymmetry, and responsive width rules:**
  - Offline peers always live in the bottom `Offline (N)` pill tray inside the card (showing up to 3–4 clickable device pills plus `+N offline ↓` when more exist) so live edges stay crisp at a fixed `~248 px` canvas height.
  - Both Direct and Relay live wings cap at 4 visible nodes (showing top 3 + a clickable `+N more ↓` overflow node when >4), prioritizing degraded/error → active direct → active relay → online unpaired.
  - When a `Both ways` peer has both an active outbound route and an incoming route simultaneously, render a single node on its primary/best active route (Direct over Relay) with `⇄` rather than duplicating the node.
  - Below `~720 px` content width, shrink node widths proportionally and compact `☁ Relay` to an icon badge; below `~560 px`, collapse the graph canvas to a clean 1-line summary strip so nodes never clip or overlap.
- **Route, direction, and health encoding (color + icon + stroke pattern):**
  - Active `LAN`: solid emerald (`theme::accent()`), `wifi.svg`, RTT pill (`2 ms`).
  - Active `Tailscale`: solid cyan (`theme::info()`), `network.svg`, RTT pill (`18 ms`).
  - Active `Relay`: solid neutral stroke through `☁ Relay`; amber (`theme::warning()`) when `LinkQuality::Slow` / `Poor` or when carrying a manual direct-fallback warning (`⚠ LAN` / `⚠ TS`).
  - `Reconnecting`: amber dashed edge (`Reconnecting…`).
  - `Revoked`: red dotted edge (`theme::danger()`) + `Revoked` + `Re-pair` action.
  - `Online · Not paired`: muted dotted edge + tinted `Pair` pill.
  - Directional chevrons on edges reflect `↙` (incoming), `↗` (outbound), and `⇄` (both ways).
- **Native GPUI rendering & interactions:**
  - Render the subtle dot grid, cubic Bézier edges, and arrowheads in one `gpui::canvas` background pass using `gpui::PathBuilder`, with regular GPUI `div` node cards and edge pills positioned over it.
  - Clicking a paired peer node opens its unified **Routes** popover; clicking an unpaired node opens **Pair with PIN**; clicking a warning badge opens the **Routes** popover diagnostic view; clicking a revoked node starts re-pairing; hovering a peer node highlights its corresponding row in **Computers and phones** (and vice versa).

### 2. Compact 3-Column `1A` Incoming Tiles & Popovers (`crates/runner-app/src/surfaces/settings/remote/routes.rs`)

- **3-column tile row under `Allow connections to this computer`:**
  - Replace the three tall stacked listener blocks and standalone `Relay PIN` row with one 3-column horizontal row (`Local network`, `Tailscale`, `Runner relay`, each at least 88 px tall with 12 px horizontal and 10 px vertical padding, wrapping cleanly on narrow widths) with section hint `Click a status pill to configure or turn off`.
  - In the signed-off R1 layout, place the semibold Relay title next to the 24×24 cloud icon. In every state, show `Private beta` / `内测` as a plain amber subtitle 1 px below the title, in medium-weight micro text with no background. Both the title and status pill must fit at the 228 px minimum tile width in either language, with the same height as the LAN and Tailscale tiles.
- **No toggle switches — clickable status pills (`Board 2`, `tfDjB`):**
  - **Off / Paused / Signed out:** Top-right pill is a 1-click button (`Turn on`, `Resume`, `Sign in`) that acts immediately without an extra menu.
  - **On (`Listening` / `Connected` / `Connecting` / `Reconnecting`):** Top-right pill is a live status dropdown (`● Listening ▾` emerald for LAN / cyan for Tailscale; `● Connected ▾` neutral with emerald dot for Relay). Clicking it opens an anchored popover beneath the pill (and flips the chevron up) containing:
    - **Local network popover:** Bound address (`{ipv4} · {interface}`) + `Copy`, Direct port (`{port}`) + `Change…`, Linux/Windows firewall hint (`sudo ufw allow {port}/tcp` + `Copy` on Linux; Windows Firewall note on Windows; omitted on macOS), divider, and `Turn off Local network`.
    - **Tailscale popover:** `MagicDNS` + `Copy`, `Tailscale IPv4 · {interface}` + `Copy`, `Port & pairing gate` (`{port} · Gate closed / Open {mm:ss}`) + `Port…`, divider, and `Turn off Tailscale`.
    - **Runner relay popover:** Show the warning-tinted `Private beta` badge from Settings → Account on the right of the Account row. Include signed-in account status (`@{username} · online since {HH:MM}`), `Change Relay PIN…` (or `Set Relay PIN…`), `Open Account settings →`, divider, and `Pause Runner relay`.
- **1-click shortcuts on tile bottom row & inline PIN:**
  - **Local network (Listening):** Bound address chip (`{ipv4} · {interface}`, click to copy) + `:{port}` with `pencil.svg` (opens port dialog). On Linux/Windows when LAN is `Listening`, also show the slim 1-line firewall hint strip directly below the 3-tile row so users see the firewall command without needing to open the popover first (keeping `REMOTE_LAN_FIREWALL_HINT` and `REMOTE_LAN_FIREWALL_COPY`).
  - **Tailscale (Listening):** MagicDNS copy chip + Tailscale IPv4.
  - **Runner relay (Signed in):** Use two controls. On the left, a compact 20–22 px PIN chip shows emerald `Set PIN`, neutral `Change PIN` or amber `PIN locked · Unlock`. Disable the chip during requests. On the right, a single `@{username} →` link opens Account settings, truncating long usernames while keeping the arrow visible. Remove the standalone `Relay PIN` row.
  - **Error / uninstalled / signed-out states:**
    - LAN `PortConflict` / `Error`: danger rim, `⚠ Port in use` / `Error` pill, `TCP {port} busy` + `Change port` / `Retry`.
    - LAN `NoNetwork`: amber spinner `Waiting…`.
    - Tailscale `NotInstalled` / `Disconnected`: amber `Not detected` / `Disconnected` pill + `Check again` (and `tailscale.com` link inside popover or tile).
    - Relay signed out: `Sign in` tinted pill + `Cloud discovery & phone push` + `Account →` (preserving Discord / WeChat invite links in Account / signed-out popover).
- **Overlay lifecycle:** Integrate the open incoming-tile popover with `remote_overlay_open()` and `dismiss_remote_dialog()` so `Escape` and outside clicks dismiss it cleanly and only one remote popover stays open at a time.

### 3. Simplified Headerless **Computers and phones** Device List (`crates/runner-app/src/surfaces/remote_client/mod.rs`)

- **Remove redundant table chrome (`Board 1`, `FoljK` / `aDXje`):**
  - Remove the `Device | Status | Route | Access` column header row.
  - Remove the repeated `↙ Opens this computer · ↗ Can open · ⇄ Both ways` legend line above the card.
  - Remove the dead `This computer` (`— | — | —`) row from the list (`This computer` is now the centerpiece of the Topology Hero and incoming tiles directly above; the section count badge reflects the peer count).
  - Remove the verbose `ⓘ` footer hint at the bottom of the card.
- **Slim draggable `Route order` strip:** Keep the outbound priority strip at the top of the card (`Route order  [1 LAN] → [2 Tailscale] → [3 Relay]   Drag to reorder`), always visible regardless of incoming listener state (preserving `#1708`).
- **2-side list rows & explicit edit button (`pencil.svg`):**
  - Left side (flexible): `26×26` device icon tile + device name + inline status dot & label + `·` + access direction (`⇄ Both ways`, `↗ Can open`, `↙ Opens this computer`) so labels fit cleanly without premature column truncation.
  - Right side: RTT + interactive route pill (`[LAN ▾]` emerald, `[Tailscale ▾]` cyan, `[Relay ▾]` neutral + clickable amber warning pill or `[+ LAN / TS]` on relay-only hosts; or tinted `[🔑 Pair with PIN]` on unpaired relay hosts; or muted `Relay · Incoming` on incoming-only devices) + an **explicit `26×26` edit icon button using `pencil.svg`** replacing `more-horizontal.svg` (`⋯`). Clicking the edit button opens the device's management menu (Fingerprint, Routes & addresses, Revoke incoming access, Forget computer — preserving all existing actions).

When the list has no peers, keep the draggable Route order strip and show a centered, muted monitor icon and the guidance “No paired computers or phones yet — pair a device above or click + Add computer.” below its divider. Offline peers still have rows and suppress this empty state.

### 4. Tinted Emerald CTA (`B1`)

- Use **`ButtonVariant::Tinted`** for `Pair a device`. The R1 `Set PIN` chip uses the same emerald tint with an accent-colored key icon, semibold label, subtle border and tinted surface. Leave `ButtonVariant::Primary` unchanged outside Remote access.

### 5. Localization & Documentation

- Update `crates/runner-app/i18n/en.toml` and `crates/runner-app/i18n/zh-hans.toml` for all new and tightened strings (`Route order`, `Click a status pill to configure or turn off`, `Turn on`, `Turn off Local network`, `Turn off Tailscale`, `Pause Runner relay`, topology summaries, empty/all-offline copy, overflow labels).
- Update `docs/guide/guides/remote-access.md` and `docs/guide/zh-CN/guides/remote-access.md` to match the top topology hero, compact 3-column incoming tiles with status-pill popovers, inline Relay PIN, and simplified headerless device list. Run `python3 script/check-guide-translations.py`.

### Non-goals

- Daemon protocol, `runner-core`, `runner-daemon`, `runner-cli`, or SQLite schema changes.
- Pan, zoom, drag, or force-directed whiteboard graph frameworks.
- `runner-ios`, `runner-android`, or `runner-web` UI changes.
- Changing `ButtonVariant::Primary` globally outside Remote access.

## Implementation Phases

1. **Pure adaptive topology engine & GPUI canvas:** Add `crates/runner-app/src/surfaces/settings/remote/topology.rs` with `compute_topology_layout` (all 5 modes, wing overflow caps, narrow-width compaction, asymmetric `Both ways`, route/health encoding), pure unit tests, and the GPUI canvas + node/pill overlay renderer with bidirectional hover/click wiring and `ButtonVariant::Tinted` `Pair a device`.
2. **Compact 3-column `1A` incoming tiles & popovers:** Refactor `crates/runner-app/src/surfaces/settings/remote/routes.rs` and `remote.rs` to render the 3-column incoming tile grid, clickable status pills (`Turn on` / `Resume` / `Sign in` vs. `● Listening ▾` / `● Connected ▾` popovers), inline Relay PIN (`Change PIN` / `Set PIN` / `PIN locked · Unlock`), slim Linux/Windows firewall strip, and all error/uninstalled/signed-out states.
3. **Simplified headerless device list & explicit edit button:** Update `crates/runner-app/src/surfaces/remote_client/mod.rs` to drop the column header, repeated legend, `This computer` row, and footer hint, switch to 2-side list rows with cyan Tailscale pills, replace `more-horizontal.svg` with an explicit `pencil.svg` edit button, and tighten the `Route order` strip.
4. **Tests, i18n, docs & live QA:** Update EN/`zh-hans` strings, update existing Remote settings and `remote_client` GPUI tests plus add new tests for every topology mode, tile popover, PIN state, simplified list, and Runner Light parity; update EN/`zh-CN` remote-access guide docs; run `make verify` and required live QA checks.

## Verification

### Automated Checks

- `cargo test -p runner-app` (including pure `topology` unit tests and updated `settings::remote::tests` & `remote_client::tests`)
- `make verify` (workspace check, test, clippy including `--features updater`, fmt-check)
- `python3 script/check-guide-translations.py`
- 20× `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on any new/changed tests that wait on background daemon/socket/timer work.

### Required Live QA Checks (macOS, same-Mac two-host relay fixture)

Run by `@qa` under `script/qa-lock` on the same-Mac two-host relay fixture (`docs/tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos`), recording results and screenshots in `docs/tests/runs/1722-remote-topology-and-compact-settings-mac.md`:

1. **Top adaptive topology hero & click/hover wiring:** Confirm the topology renders at the top of **Settings → Remote access** with `Pair a device` using calm tinted styling (`B1`), displays live direct LAN (emerald) and Relay (neutral via `☁ Relay`) links truthfully with matching RTTs, moves offline peers to the bottom `Offline` tray, and clicking a paired node opens its **Routes** popover while hovering highlights its list row.
2. **Adaptive reflow & narrow-window resilience:** Verify Relay-only reflow (left-anchored when LAN is off/unreachable, no blank left hemisphere) and resizing the Settings window narrower (`< 720 px` and `< 560 px`) without clipping or overlapping nodes.
3. **`1A` 3-column incoming tiles & status-pill popovers:** With LAN off, click `Turn on` (1 click enables LAN); verify the pill switches to `● Listening ▾`, clicking it opens the anchored popover with bound IP `Copy`, `Change…` port, and `Turn off Local network`, and `Turn off` cleanly disables LAN. Verify the R1 tile shows a compact `Change PIN` (or `Set PIN` when unset) and a single `@{username} →` link that opens Account settings. When signed out, check the discovery hint and `Account →`. Confirm there is no standalone PIN row and clicking `● Connected ▾` opens the Relay popover with `Pause Runner relay` (`Escape` and outside click dismiss popovers cleanly).
4. **Simplified headerless device list & explicit edit icon:** Verify **Computers and phones** has no `Device | Status | Route | Access` header, no repeated arrow legend, no empty `This computer` row, and no `ⓘ` footer; confirm `Route order` (`1 LAN → 2 Tailscale → 3 Relay`) remains draggable; confirm clicking the explicit pencil edit button (`✎`) opens the device's menu (Fingerprint, Routes & addresses, Revoke/Forget) and clicking the route pill opens the unified **Routes** popover.
5. **Dark & Runner Light visual parity:** Compare Dark and Runner Light renders of **Settings → Remote access** (including open `1A` status popover and topology hero) against the signed-off 2× PNGs in `yeelinks_design`. Check the plain `Private beta` subtitle below the Relay title both signed in and signed out, and the filled badge beside Account in the open Relay popover. At both 1120 and 1440 points, the popover should open below the tile with their right edges aligned. For E1, compare the zero-peer screen in both themes with Board 4. Check the headings, dashed arrows, pairing availability with incoming routes off and on, both action dialogs and the guidance row below Route order.
