# Phase 2a Implementation Plan — Direct Core & Local Network (LAN)

Parent spec: [docs/features/954-tailscale-remote-access.md](../../features/954-tailscale-remote-access.md). Program overview: [README.md](README.md) & [plan.md](plan.md). Tracking issues: [#1640](https://github.com/yicheng47/runner/issues/1640) (Local network / same Wi-Fi), [#1041](https://github.com/yicheng47/runner/issues/1041) (paused/offline/reconnecting host states), and the shared foundation for [#954](https://github.com/yicheng47/runner/issues/954) (Tailscale, Phase 2b).

Signed-off designs (`YeelinksCo/yeelinks_design` `main` @ `d452bc3`):

- Desktop: `runner/desktop/specs/954-tailscale-remote-access.pen` (`Board 1` `N5m6c`, `Board 2` `fUwcy`, `Board 3` `HFFNi`).
- iOS companion contract: `runner/ios/specs/111-tailscale-remote-access.pen` (`Board 1` `lbAv5`, `Board 2` `nyFun`, `Board 3` `rbntm`).

## Scope Boundary

Phase 2a lands as **PR 1** (closing `#1640` and `#1041`, advancing `#954` and `#1611`) and ships everything needed for account-free same-Wi-Fi direct connections, zero-PIN pairing across all routes, multi-route failover, `#1041` disconnected states, redesigned Settings UI, and route telemetry:

- **In Phase 2a:** `host_fingerprint` keying + migration, local `remote-computers.json` directory, shared `/runner/v1/channel` direct WebSocket listener bound to primary LAN IPv4 addresses, pre-Noise security gates, 5-minute single-use CPace pairing window + `runner://pair?v=1&...` + `runner remote pair` CLI (retiring static PINs and `runner remote pin`), 3-route-ready Toggle-and-Order client failover engine (`Lan` + `Relay` active; `Tailscale` enum/schema slot wired), `#1263` `terminalResume` route-switch ordering, `#1041` paused/offline/reconnecting states (EN + `zh-CN`), `Nav A` Settings nav + Option A `Settings → Remote access` UI, and `meta.remote_routes_*` telemetry.
- **Deferred to Phase 2b (PR 2, closes `#954`):** OS Tailscale `100.x` / `fd7a:...` interface binding, `tailscale status --json` MagicDNS probing, the 4 Tailscale listener states (`NotInstalled`, `Disconnected`, `PortConflict`, `Listening`), `&ts=` population in `runner://pair` / `Welcome.tailscale`, and the expanded `Tailscale` card in `Routes`.
- **Separate repos:** iOS client changes live in `yicheng47/runner-ios` ([runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111)); worker telemetry allowlist update (`validateMeta()` in `worker/heartbeat.ts`) lives in `yicheng47/runner-web`.

## Workspace Dependencies

Reuse existing crates wherever possible (`tokio-tungstenite` 0.28 already enables `handshake`, so server-side `accept_hdr_async` needs no new WebSocket dependency; `snow`, `curve25519-dalek`, `sha2`, `base64`, `url`, and `rand`/`getrandom` already exist in the workspace).

Add only two small, focused crates:

- `if-addrs` in `crates/runner-daemon/Cargo.toml`: cross-platform OS network interface enumeration (macOS `getifaddrs`, Linux `getifaddrs`, Windows `GetAdaptersAddresses`) for clean LAN IPv4 selection in Phase 2a and Tailscale `100.x`/`fd7a:` discovery in Phase 2b.
- `qrcode` (matrix encoder only, `default-features = false`) in `crates/runner-core/Cargo.toml` (shared by `runner-app` GPUI canvas QR rendering and `runner-cli` Unicode half-block terminal QR output without pulling image crates).

## Detailed File-by-File Design

### 1. Core Protocol, Pairing URI & Telemetry (`crates/runner-core/`)

#### `crates/runner-core/src/remote/mod.rs` & new `crates/runner-core/src/remote/pairing_uri.rs`

Define shared multi-route and pairing primitives:

```rust
pub const DEFAULT_DIRECT_PORT: u16 = 41920;
pub const PAIRING_WINDOW_TTL_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Lan,
    Tailscale,
    Relay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectEndpoint {
    pub address: String,
    pub port: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ComputerRoutePolicy {
    pub use_default: bool,
    pub order: Vec<RouteKind>,
    pub disabled: Vec<RouteKind>,
}
```

Implement `PairingLink` in `pairing_uri.rs` encoding and parsing `runner://pair?v=1&fp=<hex>&k=<secret>[&n=<name>][&lan=<ip>][&ts=<addr>][&p=<port>][&r=<relay_host_id>][&o=<origin>]`:

- Omit `p` when equal to `DEFAULT_DIRECT_PORT` (`41920`); omit `o` when equal to `DEFAULT_ORIGIN`.
- Validate on parse: scheme == `runner`, host == `pair`, `v == 1`, `fp` is valid canonical hex fingerprint, `k` is non-empty base64url (16–64 bytes decoded), at least one route (`lan`, `ts`, or `r`) is present, `p` (if present) is non-zero `u16`, and `o` (if present) passes `canonical_origin`.
- Redact `k` in `Debug` output so secrets never leak to logs.
- Expose a tiny `qr_matrix(&str) -> Result<QrMatrix, ...>` helper returning `(size: usize, modules: Vec<bool>)` so GPUI and CLI render identical QR codes.

#### `crates/runner-core/src/remote/client.rs` & `status.rs`

- Extend `Computer` with `#[serde(default)]` fields:
  - `id: String` — now always canonical `host_fingerprint` (matching `fingerprint`).
  - `relay_host_id: Option<String>` — populated when known from the hosted relay or pairing link.
  - `available_routes: Vec<RouteKind>`, `active_route: Option<RouteKind>`, `active_rtt_ms: Option<u32>`.
  - `lan_endpoint: Option<DirectEndpoint>`, `tailscale_endpoint: Option<DirectEndpoint>`.
  - `route_pinned: bool`, `route_override: Option<ComputerRoutePolicy>`.
  - `availability: HostAvailability` (`Online`, `RemotePaused`, `Offline`, `Reconnecting`).
- Extend `RemoteStatus` with `#[serde(default)]`:
  - `lan: LanListenerStatus` (`Off`, `Listening { interface, ipv4, port }`, `NoNetwork`, `PortConflict { port, error }`, `Error { message }`).
  - `tailscale: TailscaleListenerStatus` (present with `Off` in Phase 2a; populated in Phase 2b).
  - `direct_port: u16` (defaults to `41920`).
  - `route_priority: Vec<RouteKind>` (defaults to `[Lan, Tailscale, Relay]`).
  - `pairing_window: PairingWindowStatus` (`Closed` | `Open { expires_at, routes }`).
- Extend `PairedDevice` with `#[serde(default)] pub connected_route: Option<RouteKind>` (transient runtime state for the `Route` column).
- Add `PairingWindowOpen { link: Secret, fingerprint: String, expires_at: DateTime<Utc>, routes: Vec<RouteKind> }` returned only by `remote_pair_open` (never broadcast on `remote/status` events so event logs never see the secret).

#### `crates/runner-core/src/companion/messages.rs`

Add additive optional fields on `Welcome` (keeping `companion::VERSION == 1`):

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub lan: Option<crate::remote::DirectEndpoint>,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub tailscale: Option<crate::remote::DirectEndpoint>,
```

Older clients ignore unknown fields via serde default deserialization; older hosts omit them cleanly.

#### `crates/runner-core/src/protocol/api.rs` (`core-review` boundary)

Update the daemon client-protocol surface cleanly:

- Keep all existing `remote_*` request names where semantics carry over (`remote_status`, `remote_trust`, `remote_computers`, `remote_forget`, `remote_overview`, `remote_request`, `remote_follow`, `remote_take_control`, `remote_claim_control`, `remote_revoke_device`, `remote_reset_identity`, `remote_enroll_*`, `remote_set_paused`, `remote_retry`, `remote_logout`), with `computer: String` accepting canonical `host_fingerprint` (and accepting a legacy numeric `host_id` during transition if mapped in `Client`).
- Retire `remote_set_pin` and `remote_unlock_pin`; replace `remote_pair(computer, pin)` with:
  - `remote_pair_open() -> PairingWindowOpen`
  - `remote_pair_close() -> RemoteStatus`
  - `remote_pair_link(link: Secret) -> Computer`
- Add route configuration RPCs:
  - `remote_set_lan(enabled: bool, port: Option<u16>) -> RemoteStatus`
  - `remote_set_route_priority(order: Vec<RouteKind>) -> RemoteStatus`
  - `remote_set_computer_routes(computer: String, policy: ComputerRoutePolicy) -> ()`
  - `remote_set_computer_endpoint(computer: String, route: RouteKind, address: Option<String>, port: Option<u16>) -> ()`

#### `crates/runner-core/src/protocol/telemetry.rs`

Add to `HeartbeatMeta`:

```rust
#[serde(default)]
pub remote_routes_enabled: Vec<String>,
#[serde(default)]
pub remote_routes_used_7d: Vec<String>,
```

---

### 2. Host Direct Config, Pairing Window & LAN Listener (`crates/runner-daemon/src/remote/`)

#### `crates/runner-daemon/src/remote/direct_config.rs` (new)

Persist direct listener and client route-order preferences in `remote-direct.json` (`0600`, atomic tempfile + `sync_all` + Windows retry persist matching `trust.rs`), completely independent of `remote.json` (which remains relay enrollment state):

- Fields: `version: 1`, `lan_enabled: bool` (`false`), `tailscale_enabled: bool` (`false`), `direct_port: u16` (`41920`), `route_priority: Vec<RouteKind>` (`[Lan, Tailscale, Relay]`).
- Account-free host identity bootstrap: when `remote_set_lan(true, ..)` or `remote_pair_open()` runs on a machine that has never enrolled with Runner Hub, load or create the host X25519 `Identity` in `OsStore` (reusing existing `store::Identity::load_or_create` without touching relay credentials).

#### `crates/runner-daemon/src/remote/trust.rs`

- Keep `version: 1` and preserve `#[serde(default)] pub failed_pins: u8` and `#[serde(default)] pub pin_locked: bool` on `Trust` so existing `remote-trust.json` files from `0.21.x` load without triggering `.bad` quarantine or wiping paired devices.
- Stop rejecting `record_paired` on `self.pin_locked` (zero-PIN pairing windows enforce their own 5-attempt cap per ephemeral window instead of a permanent host lock).
- Reset `connected` and `connected_route` on load/save.

#### `crates/runner-daemon/src/remote/pairing_window.rs` (new)

Thread-safe in-memory coordinator (`Arc<PairingWindow>`) shared by both the direct LAN listener and relay `Channels`:

- `open(routes: Vec<RouteKind>, fingerprint: String, host_name: String, endpoints: ...) -> PairingWindowOpen`: generates 16 random bytes (128 bits, base64url no-pad), increments `generation`, sets `expires_at = Instant::now() + 300s`, resets `failures = 0`, builds `PairingLink`, and arms a background timer to emit a `remote/status` refresh when it expires.
- `secret_if_open(now) -> Option<(Secret, u64)>`: returns active secret + generation only if `now < expires_at && failures < 5`; otherwise returns `None` (refusing pairing before CPace runs).
- `record_failure(generation)`: increments `failures` if `generation` matches; burns and closes the window immediately at `failures >= 5`.
- `consume_success(generation)`: consumes and closes the window immediately upon durable `TrustWrites` completion of `pairFinish` (single-use guarantee).
- `close()` / `invalidate()`: drops the secret immediately on explicit close, route disable, reset identity, or daemon shutdown.

#### `crates/runner-daemon/src/remote/direct_listener.rs` (new)

Dedicated host task spawned alongside the relay loop in `remote/mod.rs` (completely decoupled from relay login/logout/pause):

- **LAN interface selection (`discover_lan_ipv4`):** Uses `if_addrs::get_if_addrs()`. Keeps non-loopback `Ipv4Addr` in RFC 1918 private ranges (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) while excluding link-local (`169.254.0.0/16`), CGNAT (`100.64.0.0/10`), and virtual/ephemeral interface prefixes (`utun`, `awdl`, `llw`, `ap`, `anpi`, `bridge`, `docker`, `veth`, `virbr`, `tailscale`, `wg`, `zt`, `vmnet`, `vboxnet`, `vEthernet`). Prefers primary default-route / Wi-Fi / Ethernet adapters (`en0`, `en1`, `wlan*`, `eth*`, `Wi-Fi`, `Ethernet`) deterministically; binds `TcpListener::bind((ip, direct_port))` on each selected LAN address (never `0.0.0.0`).
- **Rebinding:** Subscribes to `liveness.rs` network-change broadcasts (debounced 500 ms). When the LAN IP set changes (e.g. Wi-Fi switch or DHCP renewal), binds new sockets, drops stale listeners, updates `LanListenerStatus`, and emits `remote/status` without killing surviving relay channels.
- **Pre-Noise security gates per TCP accept:**
  1. Check per-IP active connection counter (max `8`) and per-IP unauthenticated handshake semaphore (max `2`); drop immediately if exceeded.
  2. Run `tokio_tungstenite::accept_hdr_async` with a custom header callback: reject with immediate close if `req.uri().path() != "/runner/v1/channel"` OR if `req.headers().contains_key("origin")`. Never include a server banner or explanatory HTTP body.
  3. Wrap the handshake phase (`IK` or `XXpsk3` + `Hello`) in a strict `10s` `tokio::time::timeout`.
  4. On `pair` (`0x03`), call `pairing_window.secret_if_open()`. If `None`, close immediately before running CPace.
- **Channel serving:** Refactor `crates/runner-daemon/src/remote/channels.rs` so handshake authorization, `TrustWrites`, `companion::Adapter`, `LingerStore`, and record flow control run against a small `ChannelSink` abstraction implemented for both the multiplexed relay writer (4-byte channel prefix) and a standalone direct WebSocket sink (raw binary frames, zero relay-queue head-of-line blocking).
- **Welcome endpoints:** Pass a live `Arc<dyn DirectEndpointProvider>` into `companion::Adapter` so every `Welcome` message advertises the host's current `lan: Option<DirectEndpoint>` (and `tailscale` in Phase 2b).
- **Sleep/shutdown:** Register with the existing `power_coordinator` so macOS sleep cleanly closes direct sockets and rebinds on wake.

---

### 3. Client Directory, Migration & Multi-Route Engine (`crates/runner-daemon/src/remote/client/`)

#### `crates/runner-daemon/src/remote/client/directory.rs` (new)

Persistent local computer directory (`remote-computers.json`, `0600` atomic write):

- Keyed by `host_fingerprint` (`BTreeMap<String, LocalComputer>`).
- Stores `name`, `info`, `paired_at`, `last_seen_at`, `lan: Option<LearnedEndpoint>`, `tailscale: Option<LearnedEndpoint>`, `relay: Option<RelayRef { host_id, origin }>`, `route_override: Option<ComputerRoutePolicy>`.
- `upsert_from_pairing(&PairingLink, host_name, now)`: writes newly paired computer (recording all routes carried by the link) so account-free users immediately see it in `Computers`.
- `update_from_welcome(fp, &Welcome)`: updates `lan` (and `tailscale` in 2b) when `auto_learned == true` (preserving manual user edits where `auto_learned == false`).
- `merge_with_relay(local, relay_hosts, client_keys, active_routes) -> Vec<Computer>`: merges local entries and hosted relay hosts by `host_fingerprint`, attaches `relay_host_id` to local entries for seamless fallback, deduplicates dual-route hosts into one `Computer`, and populates `available_routes`, `active_route`, `active_rtt_ms`, `route_pinned`, and `availability`.
- **Legacy `host_id` migration:** Provides `resolve_fingerprint(id_or_fp) -> Option<String>` matching either canonical fingerprint or any known `relay.host_id`, and returns a mapping table so `runner-app` migrates `remote_sidebars` and restored `Subject::RemoteChat` cleanly on startup.

#### `crates/runner-daemon/src/remote/client/mod.rs` & `route.rs`

- **Account-optional client:** `Client` no longer bails out when `Context` (Runner Hub credential) is `None`. `Client::computers()` works from `directory.rs` alone when signed out, and merges with `Service::list()` when signed in. `Client::pair_link(link)` pairs directly over `lan` (if present and reachable, 2 s timeout) or over `relay` (if `r` is present and signed in), persisting `ClientKey` + local directory entry atomically.
- **Ordered route selection (`effective_routes(global_order, policy, entry, signed_in)`):**
  - Resolves ordered candidate routes from `policy.use_default ? global_order : policy.order`, skipping any route in `policy.disabled`, skipping `Relay` when not signed in or missing `relay_host_id`, and skipping `Lan` / `Tailscale` when no endpoint is known.
- **Dialing & fast failover:**
  - Tries candidate routes sequentially: `Lan` with `DIRECT_LAN_TIMEOUT = 2s`, `Relay` with existing relay connect timeout.
  - **Mismatch safety:** On a direct (`Lan` / `Tailscale`) dial, if the peer returns `Reject::UnknownDevice` or fails Noise `IK` static-key verification against the pinned `ClientKey.host_public_key`, classify the attempt as `DirectOutcome::WrongHostOrUnreachable` and fall through to the next route — **never** emit `RouteState::NotRecognized` and **never** delete `ClientKeys`. Only an authenticated relay channel returning `UnknownDevice` (where Runner Hub verified account ownership) surfaces `NotRecognized`.
- **Return probing & `#1263` `terminalResume` switch:**
  - When connected on a non-first enabled route (e.g. `Relay` while `Lan` is higher priority), run a background probe timer (`30s → 60s → 120s`, reset on `liveness.rs` refresh).
  - When a probe completes `IK` + `Hello`/`Welcome` on the higher-priority route:
    1. Close the old channel cleanly (so host `LingerStore` parks its terminal streams under `(device_fp, session_id)`).
    2. Promote the new channel as active on the route and immediately re-attach every open terminal stream with `resume: <last_applied_seq>` (`#1263`).
    3. Emit `remote/status` / `remote/latency` updating `active_route` and `active_rtt_ms`.
- **Absorbed `#1041` `HostAvailability`:**
  - Emit structured availability reasons (`RemotePaused` when the host closes with a deliberate pause/disabled close code or the relay directory marks remote access paused/disabled; `Offline` when unreachable/timed out; `Reconnecting` during active backoff retry).
- **Route telemetry hook:** On every authenticated channel open (both host `Channels` and client `route.rs`), call `telemetry::record_route_used(db, route_kind)` storing the UTC timestamp in SQLite `app_state` (`remote_route_last_used_lan`, `remote_route_last_used_relay`, `remote_route_last_used_tailscale`).

#### `crates/runner-daemon/src/telemetry.rs`

- Update `is_remote_enabled(core)`: return `true` if `direct_config.lan_enabled || direct_config.tailscale_enabled || relay_enrolled || !local_computers.is_empty()`.
- Populate `HeartbeatMeta.remote_routes_enabled` from active host config (sorted subset of `["lan", "tailscale", "relay"]`).
- Populate `HeartbeatMeta.remote_routes_used_7d` by checking the per-route last-used timestamps in SQLite `app_state` within `7 * 86400s` (sorted subset of `["lan", "tailscale", "relay"]`).

---

### 4. Bundled CLI (`crates/runner-cli/src/remote.rs`)

- Replace `RemoteCommand::Pair { computer: String }` with `RemoteCommand::Pair { link: Option<String> }`:
  - `None` (host side): calls `remote_pair_open()`, renders a crisp Unicode half-block (`▀`/`▄`/`█`/` `) QR code from `runner_core::remote::qr_matrix`, prints the `runner://pair?...` link, host fingerprint, active routes, and 5-minute expiry (or JSON `{ link, fingerprint, expires_at, routes }` with `--json`).
  - `Some(arg)` (client side): if `arg.starts_with("runner://pair")`, calls `remote_pair_link(Secret(arg))` and prints the paired computer name, fingerprint, and available routes; otherwise exits non-zero with a clear message instructing the user to run `runner remote pair` on the host.
- Keep `RemoteCommand::Pair { .. }` inside `interactive_command()` (`login_allowed(stdin_tty, stdout_tty, !RUNNER_HANDLE)`) so spawned agents inside Runner sessions can never mint pairing secrets.
- Remove `RemoteCommand::Pin`.
- Update `RemoteCommand::Status`, `Computers`, and `Devices` output to display LAN listener status, bound address/port, and active route per computer/device.
- Regenerate CLI documentation with `make guide-cli`.

---

### 5. Desktop UI (`crates/runner-app/src/`)

- **Persisted key migration (`app_settings.rs`, `surfaces/windowing/mod.rs`):** On remote directory load, rewrite any legacy numeric `host_id` keys in `remote_sidebars` and restored `Subject::RemoteChat { computer, .. }` to canonical `host_fingerprint` using the daemon's fingerprint map.
- **Settings navigation `Nav A` (`surfaces/settings/page/mod.rs`):** Replace `CLOUD_PANES` with `REMOTE_PANES = &[SettingsPane::Remote]` under heading `Remote` and move `SettingsPane::Account` into `SYSTEM_PANES` under `System`. Update EN & `zh-CN` i18n keys.
- **Host-first `Settings → Remote access` (`surfaces/settings/remote.rs`, remove `remote/pin.rs`):**
  - Render **This computer** card (host name, fingerprint + Copy, primary **Pair a device** button) with no Runner account required and zero PIN controls.
  - Render **Routes** card (`s8Gcz0`):
    - Top draggable **Priority chain bar** (`a8K3v`, shown whenever 2+ routes are enabled; Phase 2a displays `[⋮⋮ 1 Local network] → [⋮⋮ 2 Runner relay]` and persists full `Vec<RouteKind>` order via `remote_set_route_priority`).
    - **Local network (LAN)** block (`YrvO4`): toggle calling `remote_set_lan`, rank pill (`#1 · Primary`), live LAN IP pill (`● 192.168.1.42 · en0`), shared `Default port 41920 · Change` control, and error/no-network/port-conflict inline status.
    - **Runner relay** block: neutral monochrome styling (`$raised` / `$text-2`), toggle, rank pill, account status or `Sign in to Runner Account →` button navigating to `Settings → Account`.
  - Render **Computers and phones** table (`lzZko`) with the new **Route** column (`LAN · 2 ms`, `Relay · 36 ms · Pinned`, `LAN · Incoming`), **`+ Add computer`** button, and per-computer `⋯` menu (`tZz3Q`) hosting the **Toggle + Order `Routes` popover** (`Use default order` toggle + draggable chips + per-route ON/OFF toggles), **`Edit direct address…`**, **`Revoke incoming access`**, and **`Forget computer`**.
  - Render **Reset remote access** card.
- **Zero-PIN Modals (`surfaces/remote_client/pairing.rs`):**
  - Host **`Pair a device`** modal (`NeCv9`): GPUI-painted QR matrix (from `qr_matrix`), live 5-minute countdown badge, copyable `runner://pair?...` link, host fingerprint, `Regenerate` / `Close window`, and `runner remote pair` SSH hint (`drnYd`).
  - Client **`Add computer`** modal (`PmRdY`): single `Pairing link` text field (`runner://pair?...`) with instant client-side `PairingLink::parse` destination preview (host name, route badges, address, fingerprint) and `Connect & pair` CTA.
- **Absorbed `#1041` Workspace States (`surfaces/remote_client/workspace/`):**
  - Render distinct banners for `HostAvailability::RemotePaused` (`"Remote access was turned off on {computer}."` / `"{computer} 已关闭远程访问。"`), `Offline` (`"{computer} is offline."` / `"{computer} 已离线。"`), and `Reconnecting` (`"Reconnecting…"` / `"正在重新连接…"`).
  - Never lead with `"Anything typed until then is dropped"` on paused/offline hosts; keep terminal input disabled while disconnected; preserve loaded workspace and selected tab across disconnect/recovery; render a dedicated unavailable view when no overview has loaded yet instead of empty project/chat placeholders.
- **Privacy preview (`surfaces/settings/privacy.rs`):** Render `remote_enabled`, `meta.remote_routes_enabled`, and `meta.remote_routes_used_7d` directly from `TelemetryStatus.payload_preview`.

## Planned Commit Breakdown

1. **`feat(remote): key remote computers by host_fingerprint and add local directory`** — `runner-core` types (`RouteKind`, `DirectEndpoint`, `ComputerRoutePolicy`, `HostAvailability`, `PairingLink`, `Welcome.lan`, `HeartbeatMeta`), `protocol/api.rs` updates, `directory.rs` persistence + relay merge, `host_fingerprint` migration across daemon and `app_settings.rs`/`windowing/mod.rs`.
2. **`feat(remote): add direct LAN WebSocket listener and zero-PIN runner://pair pairing`** — `if-addrs` + `qrcode`, `direct_config.rs`, `pairing_window.rs`, `direct_listener.rs` with pre-Noise security gates and `ChannelSink` abstraction, `trust.rs` safe upgrade, `runner remote pair` host/client CLI, removal of `runner remote pin`.
3. **`feat(remote): add multi-route failover, #1041 host states, and route telemetry`** — ordered route selection + 2 s LAN failover + return probing with `#1263` `terminalResume` switch sequence, direct-route mismatch fallback safety, `#1041` availability classification, and `telemetry.rs` `remote_enabled` + `meta.remote_routes_*` tracking.
4. **`feat(ui): redesign Settings Remote access for LAN, zero-PIN pairing, and Nav A`** — `Nav A` sidebar move, Option A `Settings → Remote access` with draggable Priority chain bar + LAN block + monochrome Relay block + `Route` column + `⋯ → Routes` Toggle-and-Order popover, `Pair a device` QR/link & link-only `Add computer` modals, `#1041` EN/`zh-CN` workspace states, Privacy payload preview, Runner Light polish, EN/`zh-CN` guides, and `make guide-cli`.

## Edge Cases & Compatibility Matrix

| Scenario | Required behavior |
| --- | --- |
| Existing `0.21.x` user upgrades with paired desktop/iPhone | `remote-trust.json` (`version: 1`) and `ClientKeys` load untouched; existing Noise `IK` connections work with zero re-pairing and auto-learn host's LAN IP via `Welcome.lan`. |
| Legacy `remote_sidebars` / restored window has numeric `host_id` | Resolved to `host_fingerprint` via local/relay directory on load; stale unresolvable entries are dropped safely. |
| Browser or port scanner hits `ws://<lan-ip>:41920/` or sends `Origin` | Closed immediately before Noise/CPace with zero banner or error body. |
| Unpaired device sends `pair` (`0x03`) while pairing gate is closed | Rejected immediately before CPace; paired `IK` (`0x01`) devices still connect normally. |
| Wrong host or `unknownDevice` on LAN IP after switching Wi-Fi | Marks LAN route unreachable/mismatched and falls back to Relay; never shows "not recognized" and never deletes saved keys. |
| Spawned agent runs `runner remote pair` inside a Runner session | Refused by `login_allowed` (`RUNNER_HANDLE` set) with exit code `1`. |
| Windows Defender Firewall / macOS Local Network prompt on LAN enable | Documented clearly in EN/`zh-CN` Remote access guide; bind failure surfaces `LanListenerStatus::PortConflict` or `Error` cleanly without crashing `runnerd`. |
| `core-review` paths touched | `crates/runner-core/src/protocol/api.rs` triggers `core-review`; PR waits for Jason's review before merge. |

## Validation & Live QA

### Automated Checks

- `cargo test -p runner-core` — `PairingLink` encode/decode/redaction/validation, `qr_matrix`, `Welcome` serde compatibility, `Computer`/`RemoteStatus`/`HeartbeatMeta` round-trips.
- `cargo test -p runner-daemon` — LAN NIC filtering (rejects loopback, `100.x`, `docker*`, `awdl*`, `utun*`), listener pre-Noise gates (`Origin`, bad path, closed window, per-IP caps, 10 s timeout), single-use & 5-failure window burn, legacy `remote-trust.json` safe load, `host_fingerprint` migration + directory merge, LAN → Relay failover + return switch with `#1263` `terminalResume`, direct `unknownDevice` mismatch safety, and `telemetry.rs` `remote_routes_*` assertions.
- `cargo test -p runner-cli` — `runner remote pair` TTY/`RUNNER_HANDLE` gate, `--json` output, link-only client pairing, and `make guide-cli` diff check.
- `cargo test -p runner-app` — `Nav A` pane routing, `remote_sidebars` migration, Option A Settings + modals rendering, `#1041` paused/offline/reconnecting states, and Privacy payload preview.
- Workspace validation: `make verify` (check + test + clippy + fmt-check) and `python3 script/check-guide-translations.py`.

### Live QA (`qa` via `neon trio`)

Run on the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) extended with the direct LAN listener on a distinct port (e.g. `41921` on host instance 1 so both instances coexist on one Mac without port conflict):

1. **Account-free LAN pairing & terminal control:** Host instance enables **Local network (LAN)** with no Runner account; clicks **Pair a device** (and separately verifies `runner remote pair` in a user terminal); client instance pairs via **Add computer** using the `runner://pair?...` link, opens a remote terminal, types, and resizes.
2. **Dual-route coexistence & Toggle + Order:** Enable both LAN and Runner relay; verify the computer appears once with `LAN · <n> ms`, drag the Priority chain chips to swap `Runner relay` ahead of `Local network`, and toggle `Runner relay` off in `⋯ → Routes` to pin LAN.
3. **Cut/restore failover with `#1263` resume:** Scroll up a live remote terminal, disable LAN on the host to trigger fast failover to Runner relay, then re-enable LAN and verify automatic return with zero repaint and preserved scroll position.
4. **Security & session durability:** Verify unpaired, expired-link, and revoked devices are rejected cleanly and active host sessions survive every rejection, disconnect, and route switch.
5. **Absorbed `#1041` states (EN & `zh-CN`):** Verify paused (`Remote access was turned off on …` / `… 已关闭远程访问。`), offline, and reconnecting states, disabled input while disconnected, empty-overview unavailable screen, and preserved tab selection on recovery.
6. **Settings UI & Runner Light:** Verify `Nav A` (`Remote → Remote access`, `System → Account`), `Settings → Privacy` telemetry preview (`remote_routes_enabled` / `remote_routes_used_7d`), and Runner Light visual contrast.
