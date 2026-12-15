# Direct remote access over Local network (LAN) and Tailscale

Tracking issues: [#954](https://github.com/yicheng47/runner/issues/954) (Tailscale) and [#1640](https://github.com/yicheng47/runner/issues/1640) (Local network / same Wi-Fi), step 2 of the [remote control program](../../impls/remote-control/README.md) ([#1611](https://github.com/yicheng47/runner/issues/1611)). Builds on [#1041](https://github.com/yicheng47/runner/issues/1041) (paused vs. offline vs. reconnecting host states), a fix to today's relay connection that ships on its own. Companion iPhone issue: [runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111). Prerequisite Step 1 (`terminalResume`, [#1263](https://github.com/yicheng47/runner/issues/1263)) and macOS interface-churn filtering ([#1593](https://github.com/yicheng47/runner/issues/1593)) are already on `main`.

Signed-off designs in `YeelinksCo/yeelinks_design`:

- Desktop: `runner/desktop/specs/954-tailscale-remote-access.pen` (`Board 1` `N5m6c`, `Board 2` `fUwcy`, `Board 3` `HFFNi`).
- iOS companion: `runner/ios/specs/111-tailscale-remote-access.pen` (`Board 1` `lbAv5`, `Board 2` `nyFun`, `Board 3` `rbntm`).

## Motivation

Remote control currently routes exclusively through the invite-only hosted relay (`runner.yeelinks.com.cn`), which requires a Runner account, adds relay latency when two devices already share a fast local or peer-to-peer path, and leaves users without an account unable to use remote access on desktop or iPhone.

Supporting both **Local network (LAN / same Wi-Fi)** and **Tailscale** over one shared direct WebSocket listener, one zero-PIN pairing flow, and one 3-route priority model unlocks two complementary scenarios right away:

- **Local network (LAN):** Instant ~1–3 ms direct connections on the same Wi-Fi with zero account and zero VPN — crucial in mainland China and on iPhone, where iOS's single-VPN restriction prevents running Tailscale alongside proxy apps such as Surge, Shadowrocket, or Stash.
- **Tailscale:** Direct encrypted peer-to-peer connections across networks via the user's existing OS Tailscale installation, automatically falling back to Runner relay when signed in and neither direct route is reachable.

Implementing in two sequential phases — **Phase 2a: Direct core + Local network (LAN)** first, then **Phase 2b: Tailscale route** right on top — keeps each pull request reviewable and lets Phase 2a be live-tested end-to-end on any Wi-Fi or two-host fixture without requiring a VPN account.

## Settled Design Decisions

- **Runner clients only (2026-10-21):** The client is Runner on desktop or iPhone (`runner-ios`), never a web browser.
- **OS Tailscale, never embedded `tsnet` (2026-11-28):** Users run Tailscale on the host and phone OS; `runnerd` binds to the active Tailscale interface (`100.x` / `fd7a:...`). This keeps official Tailscale, Headscale, custom DERP servers, and mobile proxy setups working without bundling a second network stack.
- **LAN + Tailscale in Step 2, phased LAN-first (2026-12-11):** Because zero-PIN 128-bit CPace pairing and closed-by-default listener gates already eliminate the shared-Wi-Fi PIN-guessing risk, both LAN (`#1640`) and Tailscale (`#954`) share one design, one pairing URI, and one 3-route UI (`Local network`, `Tailscale`, `Runner relay`). Implementation splits cleanly into **Phase 2a (Direct core + LAN)** followed immediately by **Phase 2b (Tailscale)** so both ship together in `0.22.0`.
- **Coexisting routes on one identity (2026-12-09):** Local network, Tailscale, and Runner relay are independent, non-mutually-exclusive toggles sharing one host X25519 identity, one fingerprint, one `remote-trust.json` device list, and one entry per computer in the client directory.
- **Relay PIN preserved alongside one-time link/QR pairing (`#1691`, 2026-12-13):** Direct routes (LAN and Tailscale) use only the 5-minute single-use `runner://pair?...` link and QR code carrying a 128-bit CPace secret, while Runner relay keeps the 0.21 static 6-digit PIN so a user away from their host can still pair another same-account device without walking back to it. To keep both flows cleanly separated without trying both secrets or breaking 0.21 peers, the 0.21 opener (`0x03` `Kind::Pair`, Noise/CPace prologue `runner-pair-v1`) stays byte-for-byte as **relay PIN**, and one-time link/QR pairing uses an additive opener (`0x08` `Kind::PairLink`, prologue `runner-pair-link-v1`) on every route. Direct listeners refuse `0x03` pre-CPace; PIN and window failure counters are completely independent; and both pairing methods produce the same per-device trust record so saved keys reconnect over any enabled route.
- **3-route Priority chain + Toggle-and-Order per-computer routing (2026-12-11):** Global route precedence uses a draggable 3-chip Priority chain bar (`1 Local network → 2 Tailscale → 3 Runner relay` by default). Per-computer overrides on both desktop (`⋯ → Routes` popover `tZz3Q`) and iOS (`Computer Detail → ROUTES` inline card `R63KD`) use a `Use default order` toggle plus the same draggable chip bar and per-route ON/OFF toggles (turning off any route skips it for that computer).
- **Settings navigation `Nav A` (2026-12-11):** Separate **Remote access** from **Cloud** in desktop Settings: create a **`Remote`** sidebar group for **Remote access** (future home of Step 5 `SSH hosts` [#808](https://github.com/yicheng47/runner/issues/808)) and move **Account** into **`System`**, eliminating any single-item `Cloud` group.
- **Visual restraint (2026-12-11):** Keep **Runner relay** in Runner's neutral monochrome palette (`$raised` / `$text-2`) rather than introducing extra chromatic accents; use emerald `$accent` for the primary/active direct route. Hide default port `41920` in address chips (`mac-studio.tail1a2b.ts.net`, `192.168.1.42`), surfacing `Default port: 41920 · Change` once in the technical strip (showing `:port` only when non-default).
- **Anonymous route telemetry (2026-12-10):** Count LAN and Tailscale in `remote_enabled` and report allowlisted route-usage enums (`meta.remote_routes_enabled`, `meta.remote_routes_used_7d` over `["lan", "tailscale", "relay"]`) in the existing install heartbeat with zero PII.
- **No re-pairing on upgrade (2026-12-11):** Computers and phones paired before Step 2 keep connecting with no pairing prompt. Both sides already store pairing keys by host fingerprint (`ClientKeys` on desktop, `computer.<fingerprint>` Keychain items on iPhone), so nothing is re-keyed; the host identity (including any configured `pin`), `remote-trust.json` (including `failed_pins` / `pin_locked`) and the relay wire format stay compatible. The rules, fixtures and upgrade checks are in [No re-pairing on upgrade](../../impls/remote-control/phase-2a-lan-direct.md#no-re-pairing-on-upgrade).
- **Five pull requests (2026-12-13):** the independent host-states fix (`#1041`), then Phase 2a's fingerprint keying (B), link/QR pairing (C), Local network route (D), and relay PIN preservation (E, `#1691`), in [Phase 2a's plan](../../impls/remote-control/phase-2a-lan-direct.md#pull-requests).
- **Phase 2b single PR to `main` (2026-12-14):** Phase 2a (PRs B–E plus whole-umbrella review `#1696`) landed on `main` in `#1682` (closing `#1640` and `#1691`; PR A closed `#1041` in `#1676`). Because Phase 2b is additive and off by default (`tailscale_enabled: false`), it ships as one pull request (`feat/954-tailscale-remote-access` → `main`, `Fixes #954`) without an umbrella branch.
- **Fast relay fallback with 500 ms shared direct head-start (2026-12-13, `#954`):** When connecting or reconnecting to a paired computer, enabled LAN and Tailscale routes ranked ahead of an eligible Runner relay are probed concurrently with one shared 500 ms head start before starting the relay dial, preventing sequential `2 s + 3 s = 5 s` waits when direct routes are unreachable.
- **iPhone ships with desktop (2026-12-11, updated 2026-12-13):** the iPhone app (`runner-ios#111`) implements the same `0x08` (`PairLink` / `runner-pair-link-v1`) opener for QR/link pairing on all routes and keeps `0x03` (`Pair` / `runner-pair-v1`) for relay PIN pairing, so both old 0.21 peers and new peers interoperate over relay PIN.

## Scope & Architecture

### 1. Host Identity, `host_fingerprint` Keying & Local Computer Directory (Phase 2a)

- **Key computers by `host_fingerprint` everywhere:** Today `ClientKeys` (`crates/runner-daemon/src/remote/store.rs`) is already keyed by host fingerprint, while client-protocol RPCs (`computer` parameter in `crates/runner-core/src/protocol/api.rs`), `Computer.id` (`crates/runner-core/src/remote/client.rs`), `remote_sidebars` and `palette_recent_remote_places` (`crates/runner-app/src/app_settings.rs`), the window registry (`Subject::RemoteChat` in `crates/runner-app/src/surfaces/windowing/mod.rs`, in memory only), and `Client::route` (`crates/runner-daemon/src/remote/client/mod.rs`) still key by the hosted relay's numeric `host_id`. Move all of them to `host_fingerprint` (canonical hex string), keeping `relay_host_id: Option<String>` as metadata on the relay route.
- **Persisted key migration:** Migrate persisted `remote_sidebars` keys, saved window restore subjects, and any `host_id`-indexed state to `host_fingerprint` on load when a matching relay `host_id` is known (either from the local directory or first relay directory refresh). An entry that cannot be resolved yet stays pending while the relay list is unavailable, and is dropped only after a successful relay list that does not contain it.
- **Local computer directory:** Client `runnerd` persists a local directory (`remote-computers.json` under the daemon data directory, atomic write) keyed by `host_fingerprint`, storing:
  - `name`, `info` (`HostInfo`), `paired_at`, `last_seen_at`
  - `lan`: optional `{ address: String, port: u16, auto_learned: bool }`
  - `tailscale`: optional `{ address: String, port: u16, auto_learned: bool }`
  - `relay`: optional `{ host_id: String, origin: String }`
  - `route_override`: optional per-computer `ComputerRoutePolicy` (`use_default: bool`, `order: Vec<RouteKind>`, `disabled: Vec<RouteKind>`) where `RouteKind` is `Lan | Tailscale | Relay`
- **Directory merge:** `remote_computers` merges the local directory with the hosted relay directory (when signed in) by `host_fingerprint`, producing exactly one `Computer` entry per host even when LAN, Tailscale, and Runner relay are all active. When signed out (no Runner account), `remote_computers` works completely from the local directory so users can list, open, edit, and forget direct computers with no relay account.
- **Extended `Computer` & status payloads (`crates/runner-core/src/remote/client.rs`, `status.rs`):** Add `#[serde(default)]` fields without breaking existing serialization:
  - On `Computer`: `relay_host_id: Option<String>`, `available_routes: Vec<RouteKind>`, `active_route: Option<RouteKind>`, `active_rtt_ms: Option<u32>`, `lan_endpoint: Option<DirectEndpoint>`, `tailscale_endpoint: Option<DirectEndpoint>` (each `{ address, port }`), `route_pinned: bool`, `route_override: Option<ComputerRoutePolicy>`, and structured host-availability state (`availability: HostAvailability`: `Online`, `RemotePaused`, `Offline`, `Reconnecting`) to support `#1041`.
  - On `RemoteStatus` / `RemoteTrust`: expose `LanListenerStatus` (`Off`, `Listening { interface, ipv4, port }`, `NoNetwork`, `PortConflict { port, error }`, `Error { message }`), `TailscaleListenerStatus` (`Off`, `Listening { interface, magic_dns, ipv4, port }`, `NotInstalled`, `Disconnected`, `PortConflict { port, error }`, `Error { message }`), `direct_port: u16`, global `route_priority: Vec<RouteKind>`, and pairing-window state (`PairingWindowStatus`: `Closed` or `Open { expires_at, routes }`). The pairing link itself is returned only by `remote_pair_open`, never in `remote/status` events or logs.

### 2. Shared Direct WebSocket Listener (Phase 2a LAN, Phase 2b Tailscale)

- **Shared opt-in listener in host `runnerd`:** Both `lan_enabled` (Phase 2a) and `tailscale_enabled` (Phase 2b) default to `false` and share one configurable `direct_port: u16` (default `41920`). Enabling either route starts independently of Runner Hub enrollment or sign-in and auto-initializes the host X25519 identity in the OS secret store if none exists yet.
- **Explicit per-interface binding (never wildcard `0.0.0.0`):**
  - **Phase 2a (LAN binding):** Enumerate non-loopback, non-link-local, non-CGNAT private IPv4 addresses (`192.168.0.0/16`, `10.0.0.0/8`, `172.16.0.0/12`) on primary routable interfaces, explicitly excluding virtual/ephemeral adapters (`utun*`, `awdl*`, `llw*`, `ap*`, `anpi*`, `bridge*`, `docker*`, `veth*`, `virbr*`, `tailscale*`, WSL/Hyper-V virtual switches). Bind strictly to the discovered LAN socket address(es) on `direct_port`, rebinding on interface/DHCP changes via `liveness.rs`.
  - **Phase 2b (Tailscale binding):** Enumerate active Tailscale tunnel address(es) (CGNAT `100.64.0.0/10` IPv4 and/or Tailscale ULA `fd7a:115c:a1e0::/48` IPv6 on `utun*` / `tailscale0` / Tailscale WireGuard adapter). Probe `tailscale status --json` (bounded timeout, non-blocking, gracefully degrading to raw `100.x` IP if the CLI is not on `PATH`) to surface the node's MagicDNS hostname (`*.ts.net`, trailing dot stripped) and distinguish `NotInstalled` vs `Disconnected` vs `Listening`.
- **Channel framing:** Each accepted WebSocket on either direct socket carries one Runner encrypted channel directly (binary channel frames without the 4-byte relay channel prefix), feeding the exact same `remote/channels.rs` Noise handshake (`XXpsk3` / `IK`), record flow control, and `companion::Adapter` v1 pipeline as Runner relay.
- **Listener security gates (enforced on every direct connection before any Noise/CPace work — critical on shared Wi-Fi):**
  - **Single upgrade path only:** Accept WebSocket upgrades exclusively on `/runner/v1/channel`; close any other HTTP path or method immediately without sending an identifying banner or error body.
  - **No browsers:** Refuse any upgrade request carrying an `Origin` header before handshake (Runner desktop and iOS never send `Origin`; browsers always do).
  - **Pairing gate:** Refuse `Kind::Pair` (`0x03`, relay PIN) immediately with `badHandshake` before any CPace or identity work on direct listeners. Accept `Kind::PairLink` (`0x08`, one-time link/QR) only while an explicit 5-minute pairing window is open on the host; outside the window, reject with `noPin` before CPace without leaking host metadata. Already-paired devices connecting via `IK` (`0x01`) are accepted at any time while the route is enabled.
  - **Per-address limits & bounded timeout:** Enforce per-remote-IP limits on concurrent open connections (8), concurrent unauthenticated handshakes (2), and a strict 10-second handshake completion timeout.

### 3. Pairing: One-Time Links & QR (`runner://pair`) Plus Relay PIN (`#1691`, Phase 2a)

- **Distinguishing PIN from one-time link on the wire (binding for `runner-ios#111`):**
  - **`Kind::Pair` (`0x03`), prologue `runner-pair-v1`:** 0.21-compatible relay-only PIN pairing (96-byte body `sid[16] || Ya[32] || Noise_XXpsk3_msg1[48]`, identical byte-for-byte to `0.21.x`). Accepted **only** on the authenticated Runner relay; direct listeners refuse `0x03` with `badHandshake` before CPace. Uses the host's stored 6-digit PIN (`Identity.pin`) and the 5-failure lock in `remote-trust.json` (`failed_pins`, `pin_locked`).
  - **`Kind::PairLink` (`0x08`), prologue `runner-pair-link-v1`:** one-time QR/link pairing on **every** route (LAN, Tailscale, Relay), with the same 96-byte opener layout and unchanged `PairReply` (`0x04`) and `PairFinish` (`0x05`) frames. Using a distinct prologue for both Noise `XXpsk3` and CPace `ci` provides cryptographic domain separation even on message 1. Uses the host's in-memory 5-minute `PairingWindow` secret and its 5-failure window burn.
  - **Strict separation:** the host never tries both secrets. A failed `0x03` PIN attempt increments `failed_pins` (locking at 5) and never touches the pairing window; a failed `0x08` link attempt counts only toward the window's 5-failure burn and never touches `failed_pins` or `pin_locked`. A closed pairing window does not block relay PIN, and a locked PIN leaves link pairing usable (and link pairing never unlocks PIN entry). Changing the PIN neither unlocks nor disconnects paired devices.
- **Relay PIN lifecycle:**
  - Configured PINs, `failed_pins`, `pin_locked`, and paired devices survive upgrades unchanged.
  - Signing in without a PIN opens **Set PIN** automatically (**Cancel** leaves **Finish setup: set a PIN** in the **Runner relay** block); weak-PIN warning is kept; no Remove PIN action is offered.
  - Client **Pair with PIN** on a same-account computer always forces the authenticated Runner relay (never dials LAN even when a LAN endpoint is known) and writes the same per-device `ClientKey` + `remote-computers.json` record as link pairing, so saved keys reconnect over any enabled route and revocation ends access on every route.
- **5-minute single-use pairing window:**
  - Triggered by **Pair a device** in desktop **Settings → Remote access** or by running **`runner remote pair`** in an interactive terminal outside an agent session (`login_allowed` gate in `crates/runner-cli/src/remote.rs` so spawned agents cannot mint pairing links).
  - Generates a fresh 128-bit random pairing secret `k` (base64url-encoded, no padding) held strictly in host `runnerd` memory (never written to disk or logs) with a 5-minute TTL (`PAIRING_WINDOW_TTL = 300s`).
  - **Single-use burn + failure cap:** One successful `pairFinish` consumes and immediately closes the pairing window (clicking **New link** or re-running `runner remote pair` opens a fresh window and invalidates the previous secret). Five failed CPace authentication attempts inside a window immediately close and burn that window. Disabling all routes, resetting identity, or shutting down `runnerd` cancels any active window and advances the pairing generation counter (`remote/channels.rs`).
  - **Same Noise `XXpsk3` + CPace handshake:** Uses the existing CPace + Noise `XXpsk3` implementation (`runner-core/src/companion/channel/cpace.rs`, `handshake.rs`), passing the one-time secret `k` under `PairMode::Link` (`0x08`, `runner-pair-link-v1`). Works identically across LAN, Tailscale, and Runner relay.
- **Unified `runner://pair` URI payload (shared across Phase 2a, Phase 2b, and `runner-ios#111`):**
  - Format: `runner://pair?v=1&fp=<host_fingerprint>&k=<one_time_secret>[&n=<url_encoded_host_name>][&lan=<lan_ip>][&ts=<magic_dns_or_ip>][&p=<non_default_port>][&r=<relay_host_id>][&o=<non_default_relay_origin>]`
  - Rules:
    - `v=1`: schema version.
    - `fp`: host Noise identity fingerprint (hex), pinned and shown for user confirmation before connecting.
    - `k`: single-use 128-bit CPace secret.
    - `n`: optional URL-encoded host display name for live destination preview before connecting.
    - `lan`: host's active LAN IPv4 address when Local network is enabled (Phase 2a); omitted when disabled.
    - `ts`: host's Tailscale MagicDNS hostname (preferred) or `100.x` IPv4 when Tailscale is enabled (Phase 2b); omitted when disabled.
    - `p`: omitted when using default port `41920`; included only for custom ports.
    - `r`: host's relay `host_id` when Runner relay is enabled; omitted when direct-only.
    - `o`: omitted when using `DEFAULT_ORIGIN` (`https://runner.yeelinks.com.cn`); included only for custom relay origins.
  - One QR scan or link paste automatically registers **every** enabled route on the host (e.g., LAN + Tailscale + Relay) so the client immediately connects using its active route priority without asking the user to pick a route at pair time.
- **Host & Client CLI (`crates/runner-cli/src/remote.rs`):**
  - `runner remote pair` (no positional arg): opens a 5-minute pairing window on this host, prints an ASCII QR code, the `runner://pair?...` link, host fingerprint, active routes, and expiry time; `--json` outputs `{ link, fingerprint, expires_at, routes }` (gated by `login_allowed`).
  - `runner remote pair <runner://pair?...>`: client-side pairing from CLI using a pairing link. If passed a bare non-URI argument, exit cleanly with guidance pointing to `runner remote pair` on the host.
  - `runner remote pin`: sets or changes this host's 6-digit relay PIN interactively with hidden confirmation and weak-PIN warning (gated by `login_allowed`). Regenerate CLI reference with `make guide-cli`.

### 4. Multi-Route Selection, Failover, Automatic Discovery & `#1041` States (Phase 2a + 2b)

- **Automatic endpoint learning:** Extend the additive companion `Welcome` message (`crates/runner-core/src/companion/messages.rs`) with optional `#[serde(default)]` direct endpoints (`lan: Option<DirectEndpoint>`, `tailscale: Option<DirectEndpoint>`, each `{ address, port }`, keeping `companion::VERSION = 1`). Whenever an already-paired client connects over any route (including Runner relay), it learns/updates the host's LAN and Tailscale endpoints in its local directory unless manually overridden (`auto_learned == false`), handling Wi-Fi DHCP IP changes seamlessly.
- **3-route Priority & Toggle-and-Order evaluation:**
  - Global default order: `[Lan, Tailscale, Relay]` (persisted in client `runnerd` config; reordered via `remote_set_route_priority`). In Phase 2a before Tailscale is added, the active list evaluates `[Lan, Relay]`; Phase 2b activates `Tailscale` in the middle slot without changing stored schemas.
  - Per-computer policy (`ComputerRoutePolicy`): when `use_default == true`, follows the global order over all routes available for that computer; when `use_default == false`, uses the computer's own `order` filtered by its enabled route toggles (at least one route must stay enabled).
- **Fast failover & return to higher-priority route:**
  - Bound individual direct attempts to `DIRECT_LAN_TIMEOUT = 2s` (LAN) and `DIRECT_TAILSCALE_TIMEOUT = 3s` (Tailscale).
  - **Phase 2b fast relay fallback (shared 500 ms head start):** When connecting or reconnecting to a paired computer and one or more enabled direct routes (LAN and/or Tailscale) sit ahead of an eligible Runner relay in the effective route order, probe those preferred direct routes concurrently and give them one shared **500 ms** head start (`DIRECT_RELAY_HEAD_START = 500ms`). If none is ready by 500 ms, start dialing the eligible relay while the direct attempts continue up to their individual timeouts so they never add up to a 5 s wait before relay dialing. Start the relay immediately if all preferred direct routes fail before 500 ms. Respect saved route order and toggles: start relay immediately with no delay when relay is ranked first, skip relay when it is disabled, unavailable, or on cooldown, never start relay if a preferred direct route connects within 500 ms, and keep only one active channel (using the existing `#1263` resume flow if a higher-priority route becomes available later).
  - While connected on a lower-priority route, periodically probe higher-priority enabled routes with bounded backoff (30 s → 60 s → 120 s, plus immediately on network-change refresh). When a higher-priority route answers, switch cleanly using `#1263`'s `terminalResume` sequence: verify/open the new route, close the old channel cleanly, and immediately attach open terminals with `resume: <seq>` so panes keep their contents and scroll position with zero repaint.
  - **Direct-route mismatch safety:** An `unknownDevice` reply or host public-key mismatch on a direct LAN or Tailscale dial MUST ONLY mark that direct route unreachable/mismatched and fall through to the next route — it MUST NEVER trigger the "not recognized / Pair again" state or delete saved keys, because a learned LAN `192.168.x.x` IP (or tailnet IP) on another network can belong to a different machine.
- **Host close reasons:** before closing channels deliberately, the host sends an additive `HostMessage::Closing { reason }` (older clients ignore it). `paused` means remote access is paused or every route is off. `routeDisabled` means the host turned off only the route this channel uses, while another stays on; the client moves to its next route at once and never shows the turned-off message.
- **`#1041` host-availability & recovery states (PR A, independent):**
  - Distinguish three states across desktop remote workspace banners and host switcher:
    - **Deliberately disabled / paused** (known only from a `paused` close reason; after a client restart the host shows as offline): `"Remote access was turned off on {computer}."` (`"{computer} 已关闭远程访问。"`).
    - **Unknown / unreachable:** `"{computer} is offline."` (`"{computer} 已离线。"`).
    - **Transient recovery:** `"Reconnecting…"` (`"正在重新连接…"`).
  - Never lead with `"Anything typed until then is dropped"` on a deliberately unavailable host; keep terminal input disabled while disconnected.
  - Preserve any previously loaded workspace while unavailable; when no overview has loaded yet, show an unavailable state instead of `"No projects yet / No chats yet"`.
  - Preserve the selected tab on recovery.
  - The design boards draw no frame for these states: they reuse the existing reconnecting banner and the existing "Can't reach {computer}" view, changing only their text.

### 5. Desktop UI (`954-tailscale-remote-access.pen`)

- **Settings sidebar (`Nav A`, `wl5fk` in `Board 1` `N5m6c`):** Update `crates/runner-app/src/surfaces/settings/page/mod.rs` so **Remote access** sits under a new **`Remote`** section and **Account** moves under **`System`**, removing the **`Cloud`** group.
- **Settings → Remote access (`Option A`, `ga5Zo` & `TyAB7`):** Refactor `crates/runner-app/src/surfaces/settings/remote.rs` around the host-first stacked layout that works with or without a Runner account:
  1. **This computer card:** Host name, full host fingerprint (with Copy), and primary **`Pair a device`** CTA button (opens `NeCv9`).
  2. **Routes card (`s8Gcz0`):**
     - Top **Priority chain bar** (`a8K3v`): draggable 3-chip chain `Priority  [⋮⋮ 1 Local network] → [⋮⋮ 2 Tailscale] → [⋮⋮ 3 Runner relay]   Drag to reorder` (shown whenever 2+ routes are enabled; in Phase 2a displays `Local network` and `Runner relay`, expanding seamlessly when Phase 2b adds `Tailscale`).
     - **Local network (LAN) block** (Phase 2a): ON/OFF toggle, rank badge (`#1 · Primary`), live LAN pill (`● 192.168.1.42 · en0`), default port `41920 · Change` (shared direct port), and clear copy noting zero-account same-Wi-Fi use alongside iPhone proxy apps.
     - **Tailscale block** (Phase 2b): ON/OFF toggle, rank badge (`#2 · Standby` or `#1 · Primary`), MagicDNS chip (`mac-studio.tail1a2b.ts.net` + Copy, no `:41920`), IPv4 chip (`100.88.14.2` + Copy), compact technical strip (`Bound interface` | `Default port 41920 · Change` | `Pairing gate: Closed · opens 5 min`), and all 4 non-active listener states (`V3DHoC`: Off, Not installed, Disconnected, Port conflict / error).
     - **Runner relay block (`Agrxk`, `nHbpk`):** ON/OFF toggle, rank badge (`#3 · Fallback`), neutral monochrome surface (`$raised` / `$text-2`), signed-in account summary or `"Sign in to Runner Account"` link to `Settings → Account`, plus the relay PIN sub-section when signed in: **Finish setup: set a PIN** (`Set PIN`), **PIN** (`Change PIN`), and amber **PIN entry is locked** (`Unlock` + `Change PIN` without unlocking). No Remove PIN action.
  3. **Computers and phones table (`lzZko`, `ga5Zo`):** Unified paired list across all routes with a dedicated **`Route`** column (`LAN · 2 ms`, `Tailscale · 4 ms`, `Relay · 36 ms · Pinned`, `LAN · Incoming`, or idle available routes), **`+ Add computer`** header action (`PmRdY`), clickable **`Pair with PIN`** in the Access column for unpaired discovered same-account relay computers (with `⋯ → Use pairing link…`), and per-computer `⋯` menu (`tZz3Q`) with Fingerprint header, **`Routes`** Toggle + Order popover (`Use default order` toggle + draggable mini chip bar `1 LAN → 2 Tailscale → 3 Relay` + per-route ON/OFF toggles), **`Edit direct address…`**, **`Revoke incoming access`**, and **`Forget computer`**.
  4. **Reset remote access card** & footer.
- **Pairing Modals (`Board 2` `fUwcy`, `#1691` `bdjvu` & `mnaOC`):** the sample link drawn in the link modals (`runner://pair?host=…&fp=2f4b9d01&code=7K9M-2Q4P`) predates this spec; the `runner://pair?v=1&…` format above wins.
  - **`Pair a device` (`NeCv9`):** 5-minute countdown badge, scannable QR code (for iPhone), copyable single-use `runner://pair?...` link, host fingerprint verification line, `New link` / `Done`, and `Headless / remote host via SSH: runner remote pair` strip (`drnYd`).
  - **`Add computer` (`PmRdY`):** Single `Pairing link` input (`runner://pair?...`) with live parsed destination card (host name, route badge(s), address, fingerprint) and `Connect & pair` button.
  - **`Set / Change relay PIN` (`bdjvu`):** Two-step 6-digit `PinField` confirmation plus weak-PIN warning (`Use an easy-to-guess PIN?`); auto-opens after sign-in completes without a PIN.
  - **`Pair with PIN` (`mnaOC`):** Six-digit `PinField`, host fingerprint row, incorrect-PIN and locked/no-PIN states, and **Use pairing link** escape hatch to switch into link pairing.
- **Runner Light verification (`jotHf` in `Board 3` `HFFNi`):** Verify all updated cards, priority chips, and monochrome relay surfaces in Runner Light.

### 6. Connection Telemetry (`Board 3` `JgfoR`)

- **`crates/runner-core/src/protocol/telemetry.rs` & `crates/runner-daemon/src/telemetry.rs`:**
  - Fix `is_remote_enabled(core)` to return `true` when **any** remote route is enabled (`lan`, `tailscale`, or `relay`) or a remote client computer is paired.
  - Add two allowlisted enum arrays to `HeartbeatMeta` (`#[serde(default)]`):
    - `remote_routes_enabled: Vec<String>` — sorted unique subset of `["lan", "tailscale", "relay"]` currently enabled on this host.
    - `remote_routes_used_7d: Vec<String>` — sorted unique subset of `["lan", "tailscale", "relay"]` that successfully established a remote channel (host or client) within the last 7 UTC days, persisted as per-route last-used timestamps in SQLite `app_state` (same pattern as `used_mission_7d`).
  - Update **Settings → Privacy** (`crates/runner-app/src/surfaces/settings/privacy.rs`) payload preview to match `JgfoR`.
  - No IPs, hostnames, fingerprints, tailnet names, SSIDs, or peer counts are ever collected.
- **Worker allowlist follow-up (`yicheng47/runner-web`):** Add `remote_routes_enabled` and `remote_routes_used_7d` (allowlist `["lan", "tailscale", "relay"]`) to `validateMeta()` in `worker/heartbeat.ts` (zero D1 schema migration required).

### 7. Cross-Device Contract with `runner-ios#111`

Desktop Step 2 defines the shared wire and UX contract consumed by [runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111) (`runner/ios/specs/111-tailscale-remote-access.pen`):

- **Account-free iOS entry (`bQW14`):** `FirstLaunchView` leads with **`Pair a computer`** (direct over LAN or Tailscale with no Runner account or website login required) and optional **`Sign in to Runner`** underneath (no Skip button); `ContentView` enters `SessionsView` whenever `pairedHosts` is non-empty or signed in.
- **Shared pairing (`OTFhy`, `kB7Hy`, `#1691`):** iOS parses the exact `runner://pair?v=1&...` URI via Camera QR scanner, clipboard quick-paste, manual paste, or iOS URL scheme deep link, confirming host name, route(s), and fingerprint before opening `Kind::PairLink` (`0x08`, prologue `runner-pair-link-v1`) Noise `XXpsk3` + CPace pairing on any route, while keeping `Kind::Pair` (`0x03`, prologue `runner-pair-v1`) for relay-only PIN pairing against same-account hosts.
- **Shared 3-route Toggle + Order routing (`R63KD`, `PJLRc`):** iOS `Computers` shows the draggable `Default route order` chip bar (`1 LAN → 2 Tailscale → 3 Relay`) whenever 2+ routes are available, and `Computer Detail` hosts the inline `ROUTES` card (`Use default order` toggle + draggable priority chips + per-route ON/OFF toggles + editable address/port).
- **iOS transport phases:**
  - **Phase 2a (LAN):** Add `NSLocalNetworkUsageDescription` and `NSAllowsLocalNetworking = true` in `Info.plist`, plus a clean denied-permission recovery state. Works at ~1–3 ms alongside iOS proxy apps (Surge, Shadowrocket, Stash) because it needs no VPN slot.
  - **Phase 2b (Tailscale):** Uses the OS Tailscale app (no embedded `tsnet`), adds App Transport Security allowance for `ws://` to `*.ts.net` and `100.64.0.0/10` (Noise E2EE inside WireGuard), and detects silent Tailscale tunnel drops on foreground resume paired with `terminalResume` ([runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66)).

## Implementation Phases

Step 2 ships in two phases, both targeting `0.22.0`: Phase 2a landed on `main` via `#1676` (PR A, `#1041`) and `#1682` (PRs B–E + `#1696`, closing `#1640` and `#1691`), and Phase 2b follows as one pull request straight to `main` (`feat/954-tailscale-remote-access`, `Fixes #954`).

### Phase 2a — Direct Core, Local Network (LAN) & Relay PIN (PRs B–E; the umbrella's landing PR closes `#1640` and `#1691`; PR A closed `#1041`)

Detailed plan, per pull request: [docs/impls/remote-control/phase-2a-lan-direct.md](../../impls/remote-control/phase-2a-lan-direct.md).

1. **PR A, host states (`Fixes #1041`, independent):** the `paused` close reason, `HostAvailability`, and the paused, offline and reconnecting banners in EN/`zh-CN`, with the unavailable view and the kept tab. Independent of B–E; can run at any time.
2. **PR B, fingerprint keying and local computer list (`Refs #1640`):** `RouteKind`, `DirectEndpoint` and `ComputerRoutePolicy`; `Computer.id` as `host_fingerprint` with `relay_host_id`; `remote_*` RPCs, `remote_sidebars`, `Subject::RemoteChat` and `Client::route` keyed by fingerprint; `remote-computers.json` merged with the relay list. No new route or UI.
3. **PR C, pairing links and QR codes (`Refs #1640`):** the `runner://pair` link and QR code, the in-memory 5-minute single-use pairing window over the relay, `remote_pair_open` / `remote_pair_close` / `remote_pair_link`, `runner remote pair` on both sides, the **This computer** card and the `Pair a device` / `Add computer` modals.
4. **PR D, Local network route (`Refs #1640`; the umbrella's landing pull request closes it):** the shared `/runner/v1/channel` listener on LAN addresses with its pre-Noise checks and rebinding, `Welcome.lan`, the `routeDisabled` close reason, the account-free client, route order, fallback and switching back with `#1263`'s `terminalResume` order, the direct-route mismatch rule, `Nav A`, the Routes card, the **Route** column and `⋯ → Routes` popover, `NSLocalNetworkUsageDescription` in the macOS bundle, telemetry and the Privacy preview.
5. **PR E, keep PIN pairing on Runner relay (`Refs #1691`, `Refs #954`):** splits the wire openers (`0x03` / `runner-pair-v1` stays 0.21-compatible relay-only PIN; `0x08` `PairLink` / `runner-pair-link-v1` carries one-time link/QR pairing on every route), enforces direct refusal of `0x03` pre-CPace and independent failure counters, restores relay PIN setup/change/unlock UI in the Runner relay block, **Pair with PIN** (forcing relay) with **Use pairing link**, and `runner remote pin`.

### Phase 2b — Tailscale Route & Fast Relay Fallback (single PR to `main`, `Fixes #954`)

1. **Tailscale interface binding & MagicDNS discovery:** Add `remote_set_tailscale` RPC; plug OS Tailscale `100.64.0.0/10` / `fd7a:115c:a1e0::/48` interface enumeration and bounded `tailscale status --json` MagicDNS probing into Phase 2a's direct listener and `liveness.rs` rebinding loop, exposing all listener states (`Off`, `Listening`, `NotInstalled`, `Disconnected`, `PortConflict`, `Error`).
2. **Pairing, `Welcome`, 500 ms fast relay fallback & telemetry:** Populate `&ts=` in `runner://pair` links and `Welcome.tailscale` endpoints, wire `Tailscale` into the 3-route priority chain (`1 Local network → 2 Tailscale → 3 Runner relay`) with `DIRECT_TAILSCALE_TIMEOUT = 3s`, implement the 500 ms shared direct head-start before dialing eligible relay (concurrent direct probes, immediate relay fallback on early failure, single active channel), and record `"tailscale"` in route telemetry.
3. **Desktop Tailscale UI, CLI & docs:** Enable the expanded `Tailscale` block (MagicDNS/IPv4 copy chips, technical strip, 4 listener states) and 3-chip Priority chain in `Settings → Remote access`, 3-route `⋯ → Routes` and Tailscale address editing, unfilter `Tailscale` in `Pair a device`, `Add computer`, and `runner remote` CLI (`make guide-cli`), and add Tailscale setup/troubleshooting sections to the EN/`zh-CN` Remote access guide and `docs/tech/remote-control.md`.

## Guide & Docs Updates

- [docs/guide/guides/remote-access.md](../../guide/guides/remote-access.md) and [docs/guide/zh-CN/guides/remote-access.md](../../guide/zh-CN/guides/remote-access.md): document account-free Local network (same Wi-Fi) and Tailscale setup, 3-route Priority chain & per-computer Toggle-and-Order overrides, zero-PIN QR/`runner://pair` pairing, `runner remote pair` for headless SSH hosts, OS firewall prompts on LAN, and `#1041` host-state messages.
- [docs/guide/guides/privacy.md](../../guide/guides/privacy.md) and [docs/guide/zh-CN/guides/privacy.md](../../guide/zh-CN/guides/privacy.md): document `meta.remote_routes_enabled` and `meta.remote_routes_used_7d` (`lan`, `tailscale`, `relay`) in the anonymous heartbeat table.
- Regenerate the CLI reference with `make guide-cli` after updating `runner remote pair` and `runner remote pin`.
- Update [docs/tech/remote-control.md](../../tech/remote-control.md) (shared direct listener, zero-PIN 5-minute pairing window, multi-route selection) and [docs/arch/arch.md](../../arch/arch.md) (`host_fingerprint` keying and local directory).

## Verification

### Automated Tests

- **Listener security & interface binding:** Direct listener binds only to selected LAN (Phase 2a) / Tailscale (Phase 2b) addresses (never `0.0.0.0`, `docker*`, Docker `br-<hex>` bridges, VM, or AirDrop adapters); rejects non-`/runner/v1/channel` paths without a banner; rejects upgrades carrying an `Origin` header; enforces per-IP connection/handshake caps and 10 s handshake timeout; refuses `pair` (`0x03`, relay PIN) pre-CPace with `badHandshake` and rejects `pairLink` (`0x08`) outside an open 5-minute window with `noPin` while still accepting `IK` (`0x01`) from paired devices.
- **Zero-PIN pairing & compatibility:** `runner://pair` round-trip encodes/decodes single-route and multi-route (`lan`, `ts`, `r`) links (omitting default port `41920` and default origin); one-time secret works once and burns on success or after 5 failures; window expires cleanly at 5 minutes; `runner remote pair` refuses execution when `RUNNER_HANDLE` is set or stdio is not a TTY; existing `remote-trust.json` / `ClientKeys` entries keep connecting over `IK` without re-pairing and auto-learn LAN/Tailscale endpoints from `Welcome`.
- **Identity migration & directory merge:** Legacy `host_id` keys in `remote_sidebars` and `palette_recent_remote_places` migrate to `host_fingerprint`, stay pending while the relay list is unavailable, and are dropped only after a successful list without them; direct-only computers list/open/forget with no Runner account; multi-route hosts merge into one `Computer` entry.
- **No re-pairing on upgrade:** files written by `0.21.x` (a `host-identity` secret with a `pin`, a `remote-trust.json` with `failed_pins`, `client-keys`, and `remote_sidebars` keyed by `host_id`) load with the same fingerprint and paired devices; identity creation never replaces an identity that fails to load; the relay channel framing is byte-for-byte unchanged.
- **Close reasons:** a `paused` close reason gives `RemotePaused`; `routeDisabled` moves the client to its next route without `RemotePaused`; a drop without a reason gives `Reconnecting`, then `Offline`.
- **Route policy, failover & 500 ms head start:** Draggable 3-route global priority and per-computer Toggle-and-Order (`use_default`, custom order, disabled route skipping) pick the expected route; with a controlled paused clock and both direct routes silent, LAN and Tailscale probes start concurrently and the relay dial starts at 500 ms, falling back immediately if both fail early, skipping relay when a direct route connects within 500 ms or when relay is disabled/unavailable, starting relay with zero delay when relay is ranked first, and keeping only one active channel; direct `unknownDevice` / key mismatch falls through cleanly without triggering "not recognized" or deleting keys; route switch closes the old channel before attaching with `resume`.
- **Telemetry:** `is_remote_enabled` is true for LAN-only, Tailscale-only, Relay-only, or any combination; `meta.remote_routes_enabled` and `meta.remote_routes_used_7d` emit only allowlisted values (`["lan", "tailscale", "relay"]`) and match **Settings → Privacy** preview.

### Required Live Checks (`qa` on the same-Mac two-host fixture + direct LAN/Tailscale routes)

Each Phase 2a pull request's own checks are in [its plan](../../impls/remote-control/phase-2a-lan-direct.md#pull-requests).

| Check | Phase | Reason |
| --- | --- | --- |
| Host paused vs. offline vs. reconnecting states (`#1041`) verified in both English and Simplified Chinese, preserving loaded workspace and selected tab on recovery | 2a, PR A | Absorbed `#1041` user-facing state transitions and translations |
| Upgrade: instances paired on an `origin/main` build reconnect on the candidate with no pairing prompt, with remote sidebars and palette recent places intact (PRs B–D); mixed versions connect over the relay in both directions (PRs C, D) | 2a, PRs B–D | No re-pairing on upgrade |
| Pairing over the relay via **Pair a device** QR/`runner://pair` link → **Add computer**, and via `runner remote pair` in a user terminal; expired, replaced and closed-window attempts are rejected | 2a, PR C | Zero-PIN pairing flow |
| Account-free LAN pairing via **Pair a device** → **Add computer** (and `runner remote pair` from terminal), then open a remote terminal, type, and resize | 2a, PR D | New direct listener, account-free directory, and LAN pairing |
| Multi-route coexistence & Toggle + Order: enable LAN + Runner relay (2a) and add Tailscale (2b); verify computer appears once, drag Priority chain chips to reorder, and toggle routes off/on in `⋯ → Routes` | 2a PR D & 2b | New 3-chip Priority chain bar, `Route` column, and Toggle-and-Order override UI |
| With a scrolled-up terminal, the host turns the active direct route off while another stays on, then back on; the client moves to the next route without the turned-off message and returns, with no repaint or lost scroll position | 2a PR D & 2b | `routeDisabled`, multi-route failover + `#1263` `terminalResume` switch order |
| Unpaired, expired-link, and revoked devices, and requests with an `Origin` header or another path, are rejected cleanly; active host sessions survive every rejection, disconnect, and route switch | 2a PRs C–D | Listener security gates and session durability |
| Settings navigation (`Nav A`: `Remote → Remote access`, `System → Account`), LAN + Tailscale listener states (including `Not installed` / `Disconnected` / `Port conflict` in 2b), **Settings → Privacy** preview, and Runner Light visual pass | 2a PR D & 2b | New desktop Settings surfaces across dark and light modes |

### Checks on the nightly (two real computers)

The two-host fixture runs on one Mac, so these run on the nightly built from PR D's merge:

- Two Macs on the same Wi-Fi: macOS's Local Network prompt appears for Runner, and once allowed the client connects over LAN.
- Moving one Mac from the Wi-Fi to a phone hotspot moves it to the relay; moving it back returns it to LAN.
- Windows: turning **Local network** on shows the Windows Defender Firewall prompt, and a refused prompt shows as an error.
