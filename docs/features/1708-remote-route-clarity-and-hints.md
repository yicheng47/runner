# 1708 — Remote Route Clarity, Unified Host Routes & Direct Reachability Hints

Tracking issue: [yicheng47/runner#1708](https://github.com/yicheng47/runner/issues/1708)

Signed-off design: `runner/desktop/specs/1708-remote-route-clarity-and-hints.pen` (private `yeelinks_design` repo at `af18b4c`; 2× PNG exports at `runner/desktop/specs/exports/1708-remote-route-clarity-and-hints/`).

## Motivation

Dogfooding direct LAN connections between macOS and Ubuntu surfaced three UX and diagnostics gaps in **Settings → Remote access**:

1. **Incoming vs. outbound settings are conflated.** The **Routes** card mixes *incoming* host listener toggles (`Local network (LAN)`, `Tailscale`, `Runner relay`) with the *outbound* default `Priority` bar (`1 Local network → 2 Tailscale → 3 Runner relay`) and places `#1 · Primary` / `#2 · Standby` / `#3 · Fallback` badges on the incoming rows. Worse, the `Priority` bar is only rendered when at least two *incoming* listeners are turned on on this computer, even though `route_priority` controls outbound dialing independently of `lan_enabled` and `tailscale_enabled`. Users cannot tell whether turning on `Local network (LAN)` lets other devices connect *to* this computer or lets this computer connect *out* to others.
2. **Direct-route failures are completely silent.** Saving a manual IP or MagicDNS address only checks syntax and closes without probing reachability. When the daemon's background higher-route probe fails (for example, Ubuntu `ufw` silently dropping TCP `41920`, `ECONNREFUSED` when LAN is off on the host, or a key mismatch), it falls back to Runner relay with zero UI hint and zero entry in `runnerd.log`.
3. **Adding or editing a direct route on an existing paired host is buried and fragmented.** The `Route` column in **Computers and phones** is non-interactive, and `⋯` splits route controls into **Routes** (showing `"No direct address saved"` with no add/edit action) and a separate **Edit direct address…** modal.

## Signed-off Design Reference

All boards live in `runner/desktop/specs/1708-remote-route-clarity-and-hints.pen` (`af18b4c`):

- **`Board 1 — Settings: Remote access (#1708)` (`pplbd`)** — **`Settings — Remote access`** (`gSizl`, Option A): separates **`Allow connections to this computer`** (incoming host listeners, no `#1/#2/#3` outbound badges) from outbound **`Default order`** embedded at the top of **Computers and phones** (always visible regardless of incoming listener state), with interactive `Route` pills on every paired row.
- **`Board 2 — Unified Routes Popover & Live Reachability Hints (#1708)` (`Q8dKO`)** — Option R1: clickable `Route` pill + simplified `⋯` menu (`OkEOH`, removing duplicate `Edit direct address…`) opening one unified **`office-ubuntu · Routes`** popover (`KPd25`, `WiiJD`) with inline LAN/Tailscale add/edit, live **`Test & Save`** reachability checks, 2×2 probe states (`v6nJ5`, `Gz9yl`), and `runnerd.log` warning contract (`xvGjB`).
- **`Board 3 — Host Firewall Hint, Fallback Policy & Runner Light (#1708)` (`AbAbm`)** — Linux/Windows host LAN firewall strip (`EKePr`), 5-state Route column fallback matrix (`nfhix`), and Runner Light parity (`fIakn`).

## Scope

### 1. Separate Incoming Host Listeners from Outbound Default Route Order

- **Hero status card (`crates/runner-app/src/surfaces/settings/remote.rs`):** Keep the host summary clear about direction. When incoming LAN and Tailscale are off while Relay is active, show `"This computer · Reachable over Runner relay"` and clarify in the subtitle that connecting out to other computers over LAN or Tailscale still works.
- **Incoming card (`crates/runner-app/src/surfaces/settings/remote/routes.rs`):**
  - Rename the section heading from **Routes** to **`Allow connections to this computer`** with right-aligned hint `How other devices reach {computer}` (localized EN + `zh-CN`).
  - Remove the outbound `Priority` chain bar and `#1 · Primary` / `#2 · Standby` / `#3 · Fallback` rank badges from the incoming listener card. Keep listener status badges (`Off`, `Listening`, `Waiting for local network…`, `Could not bind port …`, `Not detected`, etc.).
  - Clarify `Local network (LAN)` copy so it unambiguously states accepting incoming connections on this computer and that turning it off does not block connecting to other computers over LAN.
  - On **Linux** and **Windows** hosts when `Local network (LAN)` is `Listening`, show a quiet platform firewall hint strip under the bound address pill:
    - Linux: `If other devices time out, allow TCP {port} in your firewall: sudo ufw allow {port}/tcp` with a `Copy` button copying `sudo ufw allow {port}/tcp`.
    - Windows: `If other devices time out, allow TCP {port} for Runner in Windows Firewall.`
    - macOS: omit the firewall strip (macOS uses the OS Local Network permission prompt).
- **Outbound `Default order` bar inside **Computers and phones** (`crates/runner-app/src/surfaces/remote_client/mod.rs`):**
  - Embed the draggable 3-chip **`Default order`** bar (`1 Local network → 2 Tailscale → 3 Runner relay`, `Drag to reorder`) as the top header strip inside the **Computers and phones** card whenever the list renders outbound-capable computers (or always in the card), **independent of whether `lan_enabled`, `tailscale_enabled`, or `relay` hosting is turned on on this computer**.
  - Dragging or clicking a non-primary chip continues to call `remote_set_route_priority` and persists `route_priority` in `remote-direct.json`.

### 2. Unified Per-Computer Route Controls & Clickable Route Pills

- **Clickable `Route` cell on paired rows (`crates/runner-app/src/surfaces/remote_client/mod.rs`):**
  - Every paired computer row (other than `This computer` and incoming-only devices) renders an interactive `Route` pill button (`[LAN ▾]`, `[Tailscale ▾]`, `[Relay ▾]`) with hover affordance; clicking it opens that computer's unified **Routes** popover anchored near the pill.
  - Follow the 5-state **Route Column State & Quiet-Fallback Policy** (`Board 3`, `nfhix`):
    1. **Direct active (LAN / Tailscale):** emerald pill `[LAN ▾]` / `[Tailscale ▾]` + RTT (`2 ms`).
    2. **Manual direct failed → Relay fallback:** neutral pill `[Relay ▾]` + RTT + clickable amber warning pill `[⚠ LAN timed out]` / `[⚠ Tailscale timed out]` / `[⚠ LAN refused]` / `[⚠ LAN mismatch]`. Clicking either pill opens the **Routes** popover directly to the diagnostic strip.
    3. **Auto-learned off-LAN → Relay fallback:** neutral pill `[Relay ▾]` + RTT with **no** noisy amber badge on the row (prevents false alarms when taking a laptop away from office Wi-Fi). Opening the **Routes** popover still displays the last probe status for that route.
    4. **Relay-only paired host (no LAN or Tailscale endpoint configured):** `[Relay ▾]` + subtle outlined `[+ LAN / TS]` pill button right beside it; clicking opens the **Routes** popover ready to add LAN or Tailscale.
    5. **Incoming-only device (e.g. iPhone):** plain muted `Relay · Incoming` (non-interactive).
- **Simplified `⋯` menu (`OkEOH`):**
  - Remove the redundant `Edit direct address…` menu item and standalone `EditDirectAddressDialog` modal.
  - Keep `Fingerprint`, **`Routes & addresses`** (`Default ▸` / `Custom ▸`), `Revoke incoming access` (when incoming), and `Forget computer` (when paired).
- **Unified `Routes` popover (`KPd25`, `WiiJD`, `crates/runner-app/src/surfaces/remote_client/route_controls.rs`):**
  - Keep `Use default order` toggle and draggable `[1 LAN] → [2 Tailscale] → [3 Relay]` priority chips.
  - Each direct route row (`Local network (LAN)`, `Tailscale`) displays:
    - When configured: formatted `address:port · Manual` or `Auto-learned`, an inline `Edit` link, and the enable/disable toggle. When the latest probe for this route failed while another route is active (or while disconnected), render an inline diagnostic box beneath it with the classified reason, elapsed time, firewall/troubleshooting hint, and a **`Retry now`** button.
    - When unconfigured: `Not configured` + an inline **`+ Add`** button right inside the row.
  - Clicking `Edit` or **`+ Add`** expands an inline address editor inside that route row (`IPv4 address` or `MagicDNS or 100.x IP`, `Port`, `Auto-learn` link when editing an existing manual address, `Cancel`, and **`Test & Save`**).

### 3. Live Reachability Probing, Actionable Diagnostics & Daemon Logging

- **Direct probe classification (`crates/runner-core/src/remote/client.rs`, `crates/runner-daemon/src/remote/client/route.rs`):**
  - Add a structured `DirectProbeFailureKind` enum (`TimedOut`, `ConnectionRefused`, `HostMismatch`, `Unreachable`) and `DirectRouteDiagnostic` struct (`kind`, `endpoint`, `failed_at`, `manual_or_explicit`) carried on `Computer` (`#[serde(default)]` for backwards compatibility with older clients/tests), alongside `lan_auto_learned: Option<bool>` and `tailscale_auto_learned: Option<bool>` (or embedded metadata on `Computer`).
  - Preserve direct-route **security neutrality**: a direct probe or dial failure (`TimedOut`, `ConnectionRefused`, `HostMismatch`, `Unreachable`) is strictly non-fatal, never classifies the peer as `Revoked`, and never deletes or modifies `ClientKeys`.
  - Distinguish TCP/WebSocket failure classes cleanly in `connect_one_route` / direct probe helper:
    - **Timed out (`TimedOut`):** TCP connect or handshake exceeded the direct deadline (`2 s` LAN / `3 s` Tailscale; bounded `3 s` for explicit Settings test). Hint mentions same Wi-Fi/tailnet and host firewall allowing TCP `{port}` (`sudo ufw allow {port}/tcp` on Linux, Windows Firewall).
    - **Connection refused (`ConnectionRefused`):** OS returned `ErrorKind::ConnectionRefused` (or peer actively reset before WebSocket upgrade). Hint states host answered but nothing is listening on port `{port}` — turn on LAN/Tailscale on `{computer}` or check the port.
    - **Identity / handshake mismatch (`HostMismatch`):** WebSocket opened on `/runner/v1/channel` but Noise handshake rejected the host key / fingerprint. Hint states a different computer answered and existing saved keys were not modified.
    - **Unreachable (`Unreachable`):** DNS resolution failure, no route to host, or other transport error before handshake.
- **Explicit Test & Save RPC (`crates/runner-core/src/protocol/api.rs`, `socket.rs`, `crates/runner-daemon/src/remote/client/mod.rs`):**
  - Add `remote_test_computer_endpoint(computer: String, route: RouteKind, address: String, port: u16) -> DirectEndpointTestResult` (returns `Reachable { rtt_ms: u32 }` or `Failed { kind: DirectProbeFailureKind, message: String }`) performing a bounded real Noise handshake against the paired computer's pinned public key (without mutating `ClientKeys` and cleanly closing the probe socket immediately after `Welcome`).
  - Also add `remote_retry_computer_route(computer: String, route: RouteKind)` (or reuse/trigger immediate higher-route probe) for the popover's **`Retry now`** button so users don't wait for the 30/60/120 s backoff timer after opening a firewall port.
  - **Test & Save UI flow (`Board 2`, `v6nJ5`, `Gz9yl`):**
    1. Clicking **`Test & Save`** validates address/port syntax, enters the **Testing…** state (`Cancel` cancels the in-flight probe cleanly), and calls `remote_test_computer_endpoint`.
    2. On **`Reachable`**: persists the endpoint via `remote_set_computer_endpoint`, triggers immediate higher-route switch if connected over a lower route, briefly shows **`Reachable · {ms} ms · Verified {computer}`**, and returns to the overview state.
    3. On **`TimedOut` / `ConnectionRefused` / `Unreachable`**: stays in the editor showing the amber callout with actionable hint plus **`Retry`** and **`Save anyway`** (so users away from the office can still pre-save a LAN IP). Clicking **`Save anyway`** persists the endpoint and records the failure diagnostic so it remains visible until a probe succeeds.
    4. On **`HostMismatch`**: shows the danger callout (`Different computer answered at … · Existing saved keys were not touched`) and does not offer a blind switch until edited (keeps `Cancel` / `Retry`, and optional `Save anyway` omitted for mismatch to avoid saving a wrong host's IP).
- **Background probe diagnostics & `runnerd.log` (`crates/runner-daemon/src/remote/client/route.rs`):**
  - Record the latest `DirectRouteDiagnostic` per `(fingerprint, RouteKind)` when a direct dial or `spawn_higher_route_probe` fails, and clear it immediately when that direct route succeeds, when the endpoint is cleared/changed to auto-learn, or when the route is disabled.
  - Log failed direct dials and higher-route upgrade probes in `runnerd.log` at `warn` with structured fields (`host`, `route`, `endpoint`, `reason`, `next_retry_s`), deduplicated per `(fingerprint, route, endpoint, reason)` so steady-state backoff does not spam logs while every new failure or class transition is immediately visible.
  - Emit/refresh `remote/computers` (or computer update event) when diagnostic state transitions (cleared → failed, failure kind changed, or failed → cleared) so Settings updates live without manual refresh.

### 4. Localization, CLI & Documentation

- Update both `crates/runner-app/i18n/en.toml` and `crates/runner-app/i18n/zh-hans.toml` for all new headings, descriptions, button labels, firewall hints, and probe error hints.
- Update `docs/guide/guides/remote-access.md` and `docs/guide/zh-CN/guides/remote-access.md` to match the separated incoming vs. outbound layout, clickable Route pills, unified Routes popover, Test & Save probe behavior, and Linux/Windows firewall troubleshooting. Run `python3 script/check-guide-translations.py`.
- Update `docs/tech/remote-control.md` with the direct probe RPC, diagnostic state, and deduplicated `runnerd.log` contract.
- Keep `runner-cli` compatible with the new optional fields on `Computer` (`#[serde(default)]`); no breaking CLI flag changes required.

### Non-goals

- `runner-ios` / `runner-android` / `runner-web` changes (tracked separately).
- Automatic OS firewall modification (Runner advises the user with the exact port/command; never invokes `sudo` or modifies firewall rules).
- Changing `VERSION` (`1`), Noise handshake wire format, or `ClientKeys` trust rules.

## Implementation Phases

1. **Core protocol & daemon probe/diagnostics:** Add `DirectProbeFailureKind`, `DirectRouteDiagnostic`, `DirectEndpointTestResult`, `remote_test_computer_endpoint`, and immediate retry support in `runner-core` and `runner-daemon`; classify direct TCP/handshake failures cleanly without touching `ClientKeys`; store per-route diagnostic state (clearing on success/endpoint change); emit deduplicated `WARN` logs in `runnerd.log`.
2. **Settings UI restructure & unified Routes popover:** Separate **`Allow connections to this computer`** from embedded outbound **`Default order`** inside **Computers and phones**; add Linux/Windows host firewall strip; make `Route` pills interactive with the 5-state fallback matrix; unify inline LAN/Tailscale add/edit + **`Test & Save`** + **`Retry now`** inside the **Routes** popover and remove the redundant `Edit direct address…` menu item/modal; update EN/`zh-CN` strings.
3. **Tests, docs & live QA:** Add daemon unit/async tests for all probe failure classifications, non-fatal key preservation, diagnostic clearing, log deduplication, and immediate retry; add GPUI Settings tests for separated incoming/outbound visibility when incoming LAN/Tailscale are off, clickable Route pills, inline popover editing, all 4 probe states, quiet off-LAN auto-learned fallback vs. manual-IP warning, and Runner Light parity; update EN/`zh-CN` guide docs and `docs/tech/remote-control.md`.

## Verification

### Automated Checks

- `cargo test -p runner-core`, `cargo test -p runner-daemon`, `cargo test -p runner-app`, `cargo test -p runner-cli`
- `make verify` (workspace check, test, clippy including `--features updater`, fmt-check)
- `python3 script/check-guide-translations.py`
- 20× `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on any new/changed tests waiting on real background daemon/socket/timer work.

### Required Live QA Checks (macOS, same-Mac two-host relay fixture)

Run by `@qa` under `script/qa-lock` on the same-Mac two-host relay fixture (`docs/tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos`), recording results in `docs/tests/runs/1708-remote-route-clarity-and-hints-mac.md`:

1. **Incoming vs. outbound separation:** With incoming `Local network (LAN)` and `Tailscale` turned **OFF** on the client instance, confirm `Allow connections to this computer` has no `#1/#2/#3` outbound badges and outbound `Default order` remains visible and draggable at the top of **Computers and phones**.
2. **Clickable Route pill & unified popover:** On an already-paired relay host, confirm `[+ LAN / TS]` / `[Relay ▾]` opens the unified **Routes** popover, `⋯` no longer shows a duplicate `Edit direct address…` item, and clicking `+ Add` / `Edit` opens the inline address editor inside the popover.
3. **Live `Test & Save` failure hints & `Save anyway`:**
   - Enter an unreachable/blocked port or closed port (triggering **Connection refused** against localhost/LAN unbound port, and **Timed out** against a blackhole/unresponsive port if reproducible or via blocked fixture port) and verify the inline hint renders cleanly, saved pairing keys remain intact, and **`Save anyway`** persists the endpoint and displays the amber row warning badge (`[⚠ LAN refused]` / `[⚠ LAN timed out]`) while staying connected over Relay.
   - Verify `runnerd.log` records the deduplicated `WARN` entry for the failed direct probe.
4. **Live recovery via `Retry now` / `Test & Save`:** Enable the host LAN listener on the matching port, click **`Retry now`** (or **`Test & Save`**) on the client, confirm **`Reachable · <n> ms`** succeeds, the amber warning clears, and the active route upgrades from Relay to emerald `[LAN ▾]`.
5. **Runner Light & visual parity:** Verify Settings → Remote access, the embedded `Default order` bar, amber fallback badge, and open **Routes** popover with diagnostic box in both Dark and Runner Light against the exported PNGs in `yeelinks_design`.
