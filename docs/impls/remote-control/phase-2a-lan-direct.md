# Phase 2a implementation plan — direct core and Local network (LAN)

**Landed on `main` on 2026-12-14** in umbrella [#1682](https://github.com/yicheng47/runner/pull/1682) (PRs A–E and the umbrella review fixes); Phase 2b (Tailscale) followed the same day in [#1702](https://github.com/yicheng47/runner/pull/1702), directly on `main`.

Parent spec: [docs/features/archive/954-tailscale-remote-access.md](../../features/archive/954-tailscale-remote-access.md). Program overview: [README.md](README.md) and [plan.md](plan.md). Tracking issues: [#1640](https://github.com/yicheng47/runner/issues/1640) (Local network / same Wi-Fi), [#1041](https://github.com/yicheng47/runner/issues/1041) (paused, offline and reconnecting host states), and the shared foundation for [#954](https://github.com/yicheng47/runner/issues/954) (Tailscale, Phase 2b).

Signed-off designs (`YeelinksCo/yeelinks_design` `main` @ `d452bc3`):

- Desktop: `runner/desktop/specs/954-tailscale-remote-access.pen` (`Board 1` `N5m6c`, `Board 2` `fUwcy`, `Board 3` `HFFNi`).
- iOS companion contract: `runner/ios/specs/111-tailscale-remote-access.pen` (`Board 1` `lbAv5`, `Board 2` `nyFun`, `Board 3` `rbntm`).

The pairing link drawn in the `Pair a device` (`NeCv9`) and `Add computer` (`PmRdY`) modals (`runner://pair?host=…&fp=2f4b9d01&code=7K9M-2Q4P`) predates the spec; the link format in [Pairing: One-Time Links & QR plus Relay PIN](../../features/archive/954-tailscale-remote-access.md#3-pairing-one-time-links--qr-runnerpair-plus-relay-pin-1691-phase-2a) wins.

## Pull requests

Phase 2a lands as four pull requests, B–E, alongside A, a fix of #1041 that ships on its own (Jason, 2026-12-11; E added for #1691 on 2026-12-13). A merged into `main` as [#1676](https://github.com/yicheng47/runner/pull/1676); D extends the close reason it added. B–E target the [umbrella branch](#umbrella-branch), not `main`. Each is a mission of its own: every one has checks to run in the app, so each runs in the neon trio unless Jason picks another crew when he approves it. Each mission's brief points at its section below.

| PR | Branch | Issue links | Labels | Depends on |
| --- | --- | --- | --- | --- |
| [A. Host states](#pr-a--host-states-1041) | `fix/1041-remote-host-states` | `Fixes #1041` | `risk-medium` | — |
| [B. Fingerprint keying and local computer list](#pr-b--fingerprint-keying-and-local-computer-list) | `feat/1640-fingerprint-keying` | `Refs #1640`, `Refs #954` | `risk-medium`, `core-review` | — |
| [C. Pairing without a PIN](#pr-c--pairing-without-a-pin) | `feat/1640-pairing-links` | `Refs #1640` | `risk-high`, `core-review` | B |
| [D. Local network route](#pr-d--local-network-route) | `feat/1640-lan-route` | `Refs #1640`, `Refs #954` | `risk-high`, `core-review` | C |
| [E. Relay PIN pairing](#pr-e--relay-pin-pairing-1691) | `feat/1691-relay-pin` | `Refs #1691`, `Refs #954` | `risk-high`, `core-review` | D |

B is `risk-medium` (Jason, 2026-12-11): it re-keys every remote path, but changes nothing between machines, touches no pairing keys and no database, and its only migration is of settings that rebuild themselves.

Order: B, C, D and E run in that order, each branched from the umbrella once the one before it has merged into it. D needs C, because its account-free check pairs by link, and E builds on D's Routes card and multi-route client to restore relay-only PIN pairing. Phase 2b (Tailscale, #954) follows on the same umbrella.

Release: the umbrella reaches users when it lands on `main`, so the desktop release that includes it ships together with the runner-ios builds that pair by link and use the LAN route ([runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111)). The iPhone app is in private beta and its releases ship with the desktop's, so older iPhone builds need not keep pairing (Jason, 2026-12-11). The `remote_routes_*` heartbeat fields from D need their allowlist in `yicheng47/runner-web` (`validateMeta()` in `worker/heartbeat.ts`, no D1 migration) before that release.

## Umbrella branch

The rest of the 0.22 remote control program lands on `feat/1611-remote-control` and reaches `main` as one pull request (Jason, 2026-12-11), so nightly users do not get it piece by piece and the program can soak in preview builds first.

- **Branch:** created from `main` after [#1677](https://github.com/yicheng47/runner/pull/1677), which runs CI on pull requests into it. It follows `main` by merging `main` in, never by rebasing, and requires the `Rust / macOS` and `Rust / Windows` checks. Each mission's worktree branches from it, and its pull request targets it.
- **Preview builds:** after each pull request merges into the umbrella, the operator merges `origin/main` and the umbrella into `preview` with `git merge --no-ff` and pushes once, which cuts a preview nightly. Jason gave a standing OK for these merges (2026-12-11).
- **Combined CI:** once B has merged into the umbrella, a draft pull request from the umbrella to `main` runs CI on the combined branch.
- **Landing:** that pull request, marked ready once the preview builds have soaked, lands as a merge commit. Pull requests merged into the umbrella do not close issues, so its description carries `Fixes #1640` and, after Phase 2b, `Fixes #954`. It also removes the umbrella's entry from `ci.yaml`.

## No re-pairing on upgrade

Computers and phones that are already paired keep connecting after an upgrade through any of these pull requests, with no pairing prompt. Both sides already store their pairing keys by host fingerprint: `ClientKeys` in `crates/runner-daemon/src/remote/store.rs` on a desktop client (checked against `fingerprint(public)` on load), and `computer.<fingerprint>` Keychain items in runner-ios (`Runner/Services/KeychainStore.swift`). A host lists paired devices by device key in `remote-trust.json`. Nothing needs to be re-keyed, so re-pairing can only come from one of these breaking:

| Risk | Rule | PR |
| --- | --- | --- |
| The host gets a new identity: its fingerprint changes and every paired device fails the pinned-key check | The stored identity keeps its shape, `Identity { v: 1, key, pin }`. C stops using `pin` but keeps the field and leaves any stored value alone, and nothing bumps `v`: `Identity::load` rejects any `v` other than 1. Creating an identity without a Runner account happens only when `Identity::load` returns `Ok(None)`; a load error is surfaced and never replaced by a new identity. | C, D |
| The host sets `remote-trust.json` aside as invalid (`.bad`), so every device becomes unknown | `remote-trust.json` stays `version: 1` with `failed_pins` and `pin_locked`, and whatever is written still passes today's check (`failed_pins <= 5 && (failed_pins == 5) == pin_locked`). | C |
| Remote sidebars or palette recent places are dropped while their keys move from `host_id` to fingerprint | A `host_id` key is resolved through the relay's computer list. It is dropped only after a successful list that does not contain it; a start without the list (offline or signed out) keeps it pending. | B |
| Two computers upgrade on different days and the older one can no longer talk to the newer | The `IK` handshake, companion protocol v1 and relay framing stay unchanged; new message fields and types are additive, and older peers ignore them (`HostMessage::Unknown`, `#[serde(default)]`). The `ChannelSink` refactor keeps the relay's 4-byte channel prefix byte-for-byte. | A, B, C, D |

`ClientKeys` keeps its format in every PR.

**Automated checks** (B adds them, C and D extend them): load files written by `0.21.x` and assert the outcome. The fixtures are a `host-identity` secret that still carries a `pin`, a `remote-trust.json` with `failed_pins` set, a `client-keys` secret, `remote_sidebars` and `palette_recent_remote_places` keyed by numeric `host_id`, and a `launcher-recent.json` keyed `remote:<host_id>:<fingerprint>`. The fingerprint must not change, the same devices must stay paired, and the sidebars, recent places and launcher recents must migrate.

**Live checks** on the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), named in each PR below:

- **Upgrade:** pair the two instances on a debug build of `origin/main`, which is what users run, then relaunch both on the candidate with the same private `HOME`s. They connect with no pairing prompt, and remote sidebars and palette recent places are intact.
- **Mixed versions:** connect over the relay with one instance on the `origin/main` debug build and the other on the candidate, then swap the roles. Only C and D run it: B changes nothing that crosses between machines.

qa builds the `main` debug build in a throwaway worktree and removes it afterwards; it never uses or copies `/Applications/Runner.app`, whose release build reads the production Keychain.

## PR A — Host states (#1041)

A viewer tells a host that turned remote access off apart from one that is offline and one that is briefly reconnecting. Today a client gets no signal when a host pauses: `Computer` carries only `online`, so every loss shows "Reconnecting to {computer}… Anything typed until then is dropped."

- **Pause notice (additive):** add `HostMessage::Closing { reason }` to `crates/runner-core/src/companion/messages.rs`, with `reason: "paused"`, keeping `companion::VERSION == 1`. When remote access is paused (`remote/mod.rs` `pause`), the host sends it on every open channel before closing. Older clients ignore it through `HostMessage::Unknown`. D adds `routeDisabled`.
- **Availability on the client:** add `availability: HostAvailability` (`Online`, `RemotePaused`, `Offline`, `Reconnecting`) to `Computer` (`crates/runner-core/src/remote/client.rs`, `#[serde(default)]`). The client daemon (`remote/client/route.rs`, `mod.rs`) sets `RemotePaused` when the notice arrives and keeps it in memory until the host is reachable again; after a client restart the host shows as offline. `Reconnecting` is only for retries after a drop from a connected state; once those retries give up, or when the relay list shows the host offline, it is `Offline`.
- **Workspace (`crates/runner-app/src/surfaces/remote_client/workspace/render.rs`):** replace `client.reconnecting_banner` with three messages in `i18n/en.toml` and `i18n/zh-hans.toml`: "Remote access was turned off on {computer}." / "{computer} 已关闭远程访问。", "{computer} is offline." / "{computer} 已离线。" and "Reconnecting…" / "正在重新连接…". Terminal input stays disabled while disconnected. A loaded workspace stays on screen; when no overview has loaded yet, the workspace shows the existing "Can't reach {computer}" view (`client.unreachable_title`) instead of "No projects yet" / "No chats yet". The selected tab is kept on recovery.
- **Design:** the boards draw no frame for these states, so A reuses the existing banner and the existing unreachable view and changes only their text. If a new layout turns out to be needed, the coder stops and asks first.

**Automated checks:** a pause notice gives `RemotePaused`, never a reconnecting state; a drop without a notice gives `Reconnecting`, then `Offline` once retries give up; recovery returns to `Online`; app tests cover each banner, the never-loaded view and the kept tab.

**Live checks (qa):**

1. The host turns **Allow remote access** off: the viewer shows the turned-off message, in English and Simplified Chinese, with input disabled.
2. The host instance quits: the viewer shows the offline message.
3. A short drop (the host's network refresh or a brief relay disconnect): the viewer shows "Reconnecting…", then recovers with the selected tab kept.
4. Opening a host that was never loaded while it is unavailable shows the unavailable view, not "No projects yet".
5. Mixed versions (see [No re-pairing on upgrade](#no-re-pairing-on-upgrade)): a `main`-build viewer still connects to the candidate host and handles a pause as before.

## PR B — Fingerprint keying and local computer list

Everything on a desktop client that names a remote computer moves from the relay's numeric `host_id` to the host fingerprint, and the client keeps its own list of paired computers. Behavior stays the same: no new route, no new UI and no change while signed out; the account-free listing arrives in D.

**Types (`crates/runner-core/src/remote/`):**

```rust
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

B defines all three so the local list's file format is settled from its first version; B itself fills in only the relay route.

- `Computer.id` becomes the canonical host fingerprint (equal to `fingerprint`), and `Computer` gains `relay_host_id: Option<String>` (`#[serde(default)]`).
- **Client protocol (`crates/runner-core/src/protocol/api.rs`, `core-review`):** every `remote_*` request's `computer` parameter takes the fingerprint. A numeric `host_id` is still accepted and resolved through the local list, for scripts and `runner remote` users.
- **Client daemon (`crates/runner-daemon/src/remote/client/mod.rs`, `route.rs`):** `Client::route` and the routes map are keyed by fingerprint.
- **Local computer list (`crates/runner-daemon/src/remote/client/directory.rs`, new):** `remote-computers.json` in the daemon's data directory, `0600`, written atomically like `trust.rs` (tempfile, `sync_all`, Windows retry). It holds `version: 1` and a `BTreeMap<String, LocalComputer>` keyed by fingerprint, where `LocalComputer` has `name`, `info`, `paired_at`, `last_seen_at`, `relay: Option<RelayRef { host_id, origin }>`, `lan: Option<LearnedEndpoint>`, `tailscale: Option<LearnedEndpoint>` and `route_override: Option<ComputerRoutePolicy>`, and `LearnedEndpoint` is `{ endpoint: DirectEndpoint, auto_learned: bool }`. Each successful relay list upserts the paired computers it contains, filling in `relay`.
- **Merge:** `remote_computers` merges the relay list with the local list by fingerprint, one `Computer` per host.
- **Migration (`crates/runner-app/src/app_settings.rs`):** the `remote_sidebars` and `palette_recent_remote_places` keys in `ui-settings.json` move from `host_id` to fingerprint, following the rule in [No re-pairing on upgrade](#no-re-pairing-on-upgrade). The launcher's recent roles and crews in `launcher-recent.json` (`crates/runner-app/src/surfaces/start_chat/launcher_model.rs`) are a third store: their `remote:<host_id>:<fingerprint>` keys already carry the fingerprint, so they become `remote:<fingerprint>` on load without the relay list, merged with any entry already under that key (added during #1681's review; this plan had missed the store). No SQLite table names a remote computer, so there is no database migration.
- **Window registry (`crates/runner-app/src/surfaces/windowing/mod.rs`):** `Subject::RemoteChat { computer, .. }` takes the fingerprint. The registry lives only in `runnerd`'s memory and `window-layout.json` holds no remote computer, so nothing saved needs converting.
- **Docs:** [docs/arch/arch.md](../../arch/arch.md) describes fingerprint keying and the local computer list.

**Automated checks:** the `0.21.x` fixtures from [No re-pairing on upgrade](#no-re-pairing-on-upgrade); `remote_sidebars` and `palette_recent_remote_places` keep pending entries through an offline start and drop an entry only after a successful list without it; one merged `Computer` per fingerprint; a legacy `host_id` is accepted by the protocol; `remote-computers.json` round-trips and rejects a bad file without touching `ClientKeys`.

**Live checks (qa):**

1. **Upgrade:** the check from [No re-pairing on upgrade](#no-re-pairing-on-upgrade): no pairing prompt, and remote sidebars and palette recent places are intact.
2. **Remote terminal:** open one on the candidate, type and resize, to confirm the re-keyed routes work.

## PR C — Pairing without a PIN

Pairing uses a 5-minute, single-use window opened on the host, and a `runner://pair` link or QR code carries its secret. The static 6-digit PIN goes away. C works over the relay only; D adds LAN to the same window and link.

- **Pairing link (`crates/runner-core/src/remote/pairing_uri.rs`, new):** `PairingLink` encodes and parses `runner://pair?v=1&fp=<hex>&k=<secret>[&n=<name>][&lan=<ip>][&ts=<addr>][&p=<port>][&r=<relay_host_id>][&o=<origin>]`. It omits `p` for the default port `41920` and `o` for `DEFAULT_ORIGIN`. Parsing checks scheme `runner`, host `pair`, `v == 1`, a canonical hex fingerprint, a base64url `k` of 16–64 decoded bytes, at least one of `lan`, `ts` or `r`, a non-zero `p` and an `o` that passes `canonical_origin`. `Debug` redacts `k`. A `qr_matrix(&str)` helper returns the module grid so the app and the CLI draw the same QR code; it uses the `qrcode` crate with `default-features = false`, added to `crates/runner-core/Cargo.toml`.
- **Pairing window (`crates/runner-daemon/src/remote/pairing_window.rs`, new):** one in-memory window shared by the relay `Channels` and, from D, the direct listener. `open` generates 16 random bytes (base64url, no padding), advances the generation, sets a 300-second expiry, resets the failure count and arms a timer that refreshes `remote/status` at expiry. `secret_if_open` returns the secret and generation only while the window is open with fewer than 5 failures. `record_failure` closes the window at 5. `consume_success` closes it once `pairFinish`'s trust write is durable. `close` drops the secret on an explicit close, regenerate, reset of identity or daemon shutdown. The secret is never written to disk or to logs.
- **Relay pairing (`crates/runner-daemon/src/remote/channels.rs`):** a `pair` (`0x03`) frame is accepted only while the window is open, and the CPace password is the window's secret (`crates/runner-core/src/companion/channel/cpace.rs`). The wire reasons stay as they are so older clients still show something sensible: `noPin` when no window is open (closed, expired or burned) and `wrongPin` when the secret doesn't match (for example, a link replaced by **Regenerate**); `pinLocked` is no longer sent. New clients word them as "Pairing isn't open on {computer}. Choose Pair a device there." and "This pairing link has expired or was replaced."
- **Stored state:** follows [No re-pairing on upgrade](#no-re-pairing-on-upgrade). C stops calling `record_failed_pin`, and `record_paired` no longer refuses on `pin_locked`: a window's own 5-failure limit replaces the permanent lock.
- **Client protocol (`api.rs`, `core-review`):** remove `remote_set_pin`, `remote_unlock_pin` and `remote_pair(computer, pin)`. Add `remote_pair_open() -> PairingWindowOpen` (`{ link: Secret, fingerprint, expires_at, routes }`), `remote_pair_close() -> RemoteStatus` and `remote_pair_link(link: Secret) -> Computer`. `RemoteStatus` gains `pairing_window: PairingWindowStatus` (`Closed` or `Open { expires_at, routes }`). The link appears only in `remote_pair_open`'s reply, never in `remote/status` events.
- **Client pairing (`remote/client/mod.rs`):** `Client::pair_link(link)` pairs over the relay when the link has `r` and the client is signed in, then saves the `ClientKey` and the local list entry together.
- **CLI (`crates/runner-cli/src/remote.rs`):** `RemoteCommand::Pair { link: Option<String> }`. Without a link, it opens the window on this computer, prints a QR code in half-block characters from `qr_matrix`, the link, the fingerprint, the routes and the expiry, or `{ link, fingerprint, expires_at, routes }` with `--json`. With a `runner://pair` link, it pairs and prints the computer's name, fingerprint and routes. Any other argument exits non-zero and says to run `runner remote pair` on the host. `Pair` stays in `interactive_command()` behind `login_allowed`, so agents in Runner sessions cannot mint pairing secrets. `RemoteCommand::Pin` is removed. Regenerate the CLI reference with `make guide-cli`.
- **Desktop (`crates/runner-app/src/surfaces/settings/remote.rs`, `surfaces/remote_client/pairing.rs`):**
  - The **This computer** card shows the host name, fingerprint with Copy and a **Pair a device** button. It replaces the PIN row; `surfaces/settings/remote/pin.rs` is removed.
  - The **Pair a device** modal (`NeCv9`) has the QR code, a 5-minute countdown, Copy link, the fingerprint, **Regenerate** and **Close window**, and the `runner remote pair` strip (`drnYd`).
  - The **Add computer** modal (`PmRdY`) takes a pairing link, previews the parsed destination (name, routes, fingerprint) and has **Connect & pair**. A relay computer that isn't paired yet opens this modal from its row.
- **Docs:** the pairing sections of [docs/guide/guides/remote-access.md](../../guide/guides/remote-access.md) and its `zh-CN` page, and [docs/tech/remote-control.md](../../tech/remote-control.md) for the pairing window.

**Automated checks:** link round trips with and without each optional field, `k` redaction and every parse rule; the window works once, burns after 5 failures, expires at 5 minutes, and **Regenerate** invalidates the previous secret; a `pair` frame outside the window is rejected with `noPin` before CPace runs, while `IK` from paired devices is unaffected; the `0.21.x` identity and trust fixtures load unchanged; `runner remote pair` refuses when `RUNNER_HANDLE` is set or stdio is not a TTY, and `--json` prints the documented shape.

**Live checks (qa):**

1. Pair the two instances over the relay with **Pair a device** and **Add computer**, then again with `runner remote pair` in a user terminal on the host and `runner remote pair <link>` on the client.
2. An expired link, a link replaced by **Regenerate** and a pairing attempt with the window closed are each rejected with their message, and the host's open sessions survive every rejection.
3. Upgrade: a pairing made on the `main` build keeps connecting on the candidate with no pairing prompt.

## PR D — Local network route

Two computers on the same Wi-Fi connect directly, with or without a Runner account, and a client moves between LAN and the relay by itself. D also brings the route settings, the Settings navigation move and route telemetry.

**Host listener (`crates/runner-daemon/src/remote/`):**

- **Settings file (`direct_config.rs`, new):** `remote-direct.json` (`0600`, atomic like `trust.rs`), separate from `remote.json`: `version: 1`, `lan_enabled` (`false`), `tailscale_enabled` (`false`), `direct_port` (`41920`) and `route_priority` (`[Lan, Tailscale, Relay]`). Turning LAN on, or opening a pairing window, on a computer that never enrolled with Runner creates the host identity under the rule in [No re-pairing on upgrade](#no-re-pairing-on-upgrade); `store.rs` has only `Identity::load` today, so D adds the create-if-absent helper.
- **Listener (`direct_listener.rs`, new), a task beside the relay loop in `remote/mod.rs`:** it runs regardless of relay sign-in, login, logout or pause.
  - **Addresses:** `if-addrs` (added to `crates/runner-daemon/Cargo.toml`) enumerates interfaces. It keeps private IPv4 addresses (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) and drops loopback, link-local (`169.254.0.0/16`), CGNAT (`100.64.0.0/10`) and virtual or temporary interfaces (`utun`, `awdl`, `llw`, `ap`, `anpi`, `bridge`, `docker`, `veth`, `virbr`, `tailscale`, `wg`, `zt`, `vmnet`, `vboxnet`, `vEthernet`). It binds `direct_port` on every address it keeps, never `0.0.0.0`.
  - **Rebinding:** it follows `liveness.rs` network changes (debounced 500 ms), binds new addresses, drops stale ones, updates the LAN status and refreshes `remote/status` without touching relay channels. It closes its sockets on sleep and rebinds on wake through the existing power coordinator.
- **Checks before any Noise or CPace work:**
  1. Per remote address, at most 8 open connections and 2 unfinished handshakes; anything over is dropped at once.
  2. `tokio_tungstenite::accept_hdr_async` closes the connection when the path is not `/runner/v1/channel` or an `Origin` header is present, with no banner or body.
  3. The handshake (`IK`, or `XXpsk3` with `Hello`) must finish within 10 seconds.
  4. A `pair` (`0x03`) frame is refused with `noPin` unless `secret_if_open` returns a secret.
- **Channel serving (`channels.rs`):** handshake authorization, `TrustWrites`, `companion::Adapter`, `LingerStore` and record flow control run on a small `ChannelSink` with two implementations: the relay writer, with its 4-byte channel prefix unchanged, and a direct WebSocket sink of raw binary frames.
- **Advertised endpoints:** `Welcome` gains `lan: Option<DirectEndpoint>` and `tailscale: Option<DirectEndpoint>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`, `companion::VERSION` stays 1), filled from the listener's current addresses through a `DirectEndpointProvider` passed to `companion::Adapter`. The pairing window's `routes` include `Lan` while LAN is on, and its link carries `lan`.
- **Closing a route:** `HostMessage::Closing` gains `routeDisabled`, sent on that route's channels when the host turns one route off while another stays on. `paused` is sent only when remote access is paused or every route is off.

**Client (`crates/runner-daemon/src/remote/client/`):**

- **No account needed:** `Client` works without a Runner sign-in. Signed out, `remote_computers` comes from the local list alone, and its computers can be listed, opened, edited and forgotten.
- **Learning addresses:** every `Welcome`, on any route, updates the computer's `lan` (and later `tailscale`) entry unless the user set the address by hand (`auto_learned == false`).
- **Route order:** `effective_routes` takes the computer's own `order` when `use_default` is false and the global `route_priority` otherwise. It skips routes in `disabled`, `Relay` when signed out or without `relay_host_id`, and `Lan` or `Tailscale` without an address. At least one route stays enabled for each computer.
- **Dialing and fallback:** it tries routes in order, LAN with a 2-second timeout (`DIRECT_LAN_TIMEOUT`) and the relay with its existing timeout. An `unknownDevice` reply or a host key that fails the pinned `IK` check on a direct route only marks that route unreachable and moves to the next one. It never shows "not recognized" and never deletes `ClientKeys`, because a learned LAN address on another network can belong to a different machine. Only the relay, where the account confirms the host, can show "not recognized".
- **Host close reasons:** `routeDisabled` moves the client to its next route at once and never shows the turned-off message. `paused` shows A's `RemotePaused`.
- **Switching back:** on a lower route, the client probes the higher ones after 30, 60 and 120 seconds, and at once after a network change. When one completes `IK` and `Welcome`, the client switches in [#1263](https://github.com/yicheng47/runner/issues/1263)'s order: close the old channel cleanly, so the host parks each terminal stream in its `LingerStore`; make the new channel active; reattach every open terminal with `resume: <last applied seq>`; then refresh `remote/status` and the latency.
- **Pairing over LAN:** `Client::pair_link` uses `lan` first when the link carries one (2-second timeout), then the relay.
- **Status:** `Computer` gains `available_routes`, `active_route`, `active_rtt_ms`, `lan_endpoint`, `tailscale_endpoint`, `route_pinned` and `route_override` (all `#[serde(default)]`). `RemoteStatus` gains `lan: LanListenerStatus` (`Off`, `Listening { interface, ipv4, port }`, `NoNetwork`, `PortConflict { port, error }`, `Error { message }`), `tailscale: TailscaleListenerStatus` (always `Off` until 2b), `direct_port` and `route_priority`. `PairedDevice` gains `connected_route: Option<RouteKind>`.
- **Client protocol (`api.rs`, `core-review`):** add `remote_set_lan(enabled, port)`, `remote_set_route_priority(order)`, `remote_set_computer_routes(computer, policy)` and `remote_set_computer_endpoint(computer, route, address, port)`.

**Telemetry (`crates/runner-core/src/protocol/telemetry.rs`, `crates/runner-daemon/src/telemetry.rs`):** `is_remote_enabled` is true when LAN or the relay is on, or the client has a paired computer. `HeartbeatMeta` gains `remote_routes_enabled` and `remote_routes_used_7d` (`#[serde(default)]`), each a sorted subset of `["lan", "tailscale", "relay"]`. Every authenticated channel, on the host or the client, records its route's last use in `app_state` (`remote_route_last_used_<route>`), the same way `used_mission_7d` is computed. No addresses, names, fingerprints or counts are sent.

**macOS:** add `NSLocalNetworkUsageDescription` to the Info.plist written by `script/bundle-mac`, with an assertion in `crates/runner-app/tests/bundle_mac.rs`. On macOS 15 and later, a process connecting to a LAN address needs Local Network permission, and the client's `runnerd` is started detached by the app. The two-host fixture runs on one Mac, so it cannot show whether the prompt appears and covers `runnerd`; that is a nightly check below.

**Desktop (`crates/runner-app/src/`):**

- **Settings navigation `Nav A` (`surfaces/settings/page/mod.rs`, `wl5fk`):** `CLOUD_PANES` becomes a `Remote` group holding **Remote access**, and **Account** moves into `SYSTEM_PANES`; update the English and Chinese strings.
- **Routes card (`surfaces/settings/remote.rs`, `s8Gcz0`):**
  - The **Priority chain bar** (`a8K3v`) appears when two or more routes are on. In D it shows **Local network** and **Runner relay**, and saves the full order through `remote_set_route_priority`.
  - The **Local network** block (`YrvO4`) has its toggle (`remote_set_lan`), rank badge, address pill (`● 192.168.1.42 · en0`), `Default port 41920 · Change`, and inline no-network, port-conflict and error states.
  - The **Runner relay** block uses the neutral `$raised` / `$text-2` surface, with its toggle, rank badge, and the account or a **Sign in to Runner Account** link to **Settings → Account**.
- **Computers and phones (`lzZko`):**
  - The table gains the **Route** column (`LAN · 2 ms`, `Relay · 36 ms · Pinned`, `LAN · Incoming`).
  - Each row's `⋯` menu (`tZz3Q`) has the **Routes** popover (**Use default order**, draggable chips and a toggle per route), **Edit direct address…**, **Revoke incoming access** and **Forget computer**.
- **Privacy (`surfaces/settings/privacy.rs`, `JgfoR`):** the payload preview shows `remote_routes_enabled` and `remote_routes_used_7d`.
- **Runner Light:** check every new surface against `jotHf`.

**Docs:**

- [docs/guide/guides/remote-access.md](../../guide/guides/remote-access.md) and its `zh-CN` page cover same-Wi-Fi use without an account, route order and per-computer routes, and the firewall and Local Network prompts.
- [docs/guide/guides/privacy.md](../../guide/guides/privacy.md) and its `zh-CN` page list the two heartbeat fields.
- [docs/tech/remote-control.md](../../tech/remote-control.md) covers the direct listener and route selection.
- Regenerate the CLI reference with `make guide-cli`, since `runner remote status`, `computers` and `devices` show the LAN listener and routes.

**If D grows too large,** move the ordering UI (the Priority chain bar, the per-computer **Routes** popover and the **Route** column) into a fifth pull request. With only LAN and the relay, the default order of LAN then the relay works without it.

**Automated checks:**

- **Addresses:** the filter rejects loopback, `100.x`, `docker*`, `awdl*` and `utun*` addresses.
- **Listener checks:** each is tested: `Origin`, wrong path, closed window, per-address limits and the 10-second timeout.
- **Relay framing:** the `ChannelSink` relay framing matches today's bytes.
- **Identity:** creation refuses to replace an identity that fails to load.
- **Route order and fallback:** effective route order covers `use_default`, a custom order and disabled routes. Moving from LAN to the relay and back follows #1263's switch order. A direct `unknownDevice` or key mismatch falls through without "not recognized" and keeps `ClientKeys`. `routeDisabled` moves to the next route without `RemotePaused`.
- **Telemetry:** `remote_routes_*` emits only allowlisted values and matches the Privacy preview.

**Live checks (qa):** only the host instance listens. Give it a non-default port, such as `41921`, so the check never collides with another Runner on `41920`.

1. The host turns on **Local network** with no Runner account and opens **Pair a device**; the signed-out client pairs with the link, opens a remote terminal, types and resizes. Repeat the pairing with `runner remote pair` in a user terminal.
2. With LAN and the relay both on, the computer appears once as `LAN · <n> ms`. Dragging **Runner relay** ahead of **Local network** moves it to the relay; turning **Runner relay** off in `⋯ → Routes` keeps it on LAN.
3. With a remote terminal scrolled up, the host turns **Local network** off while the relay stays on. The client moves to the relay without the turned-off message, keeping the terminal's contents and scroll position. The host turns it back on, and the client returns to LAN within two minutes in the same way.
4. A request with an `Origin` header and one to another path (for example, with `curl`) are closed with no reply; pairing with the window closed and a revoked device are rejected; the host's sessions survive each.
5. **Settings:** `Nav A` (`Remote → Remote access`, `System → Account`), the LAN port-conflict state (another process holding the port, for example `nc -l`), the **Settings → Privacy** preview and Runner Light.
6. Mixed versions over the relay, and the upgrade: a pairing made on the `main` build learns the host's LAN address from `Welcome` and connects over LAN with no pairing prompt.

**Checks on the nightly (Jason, two real computers):** the fixture cannot cover these, so they run on the nightly built from the merge.

- **Two Macs on the same Wi-Fi:** the Local Network prompt appears for Runner and, once allowed, the client connects over LAN.
- **Leaving and returning to the Wi-Fi:** moving one Mac from the Wi-Fi to a phone hotspot moves it to the relay, and moving it back returns it to LAN.
- **Windows:** turning **Local network** on shows the Windows Defender Firewall prompt, and a refused prompt shows as an error instead of a silent failure.

## PR E — Relay PIN pairing (#1691)

A computer signed in to the same Runner account can still pair over Runner relay with the host's 6-digit PIN when away from the host, while QR/one-time links remain the only pairing mechanism on direct routes (LAN, and later Tailscale).

**Wire encoding (binding for `runner-ios#111`):**

- `Kind::Pair` (`0x03`), Noise/CPace prologue `runner-pair-v1`: kept byte-for-byte from `0.21.x` as **relay PIN pairing** (96-byte body `sid[16] || Ya[32] || Noise_XXpsk3_msg1[48]`). Accepted only on the authenticated Runner relay; direct listeners refuse `0x03` with `Reject::BadHandshake` before touching identity, trust, Noise or CPace.
- `Kind::PairLink` (`0x08`), Noise/CPace prologue `runner-pair-link-v1`: additive opener for **one-time QR/link pairing** on every route (LAN, Tailscale, Relay), with the same 96-byte opener layout and unchanged `Kind::PairReply` (`0x04`) and `Kind::PairFinish` (`0x05`). Because `Noise_XXpsk3` mixes the ephemeral key into the cipher state on message 1, rewriting byte 0 from `0x03` to `0x08` (or vice versa) is rejected immediately with `BadHandshake` on the host side even if both peers knew the same secret.

**Host and relay (`crates/runner-core`, `crates/runner-daemon`):**

- Restore `PinError`, `validate_pin_format`, `is_weak_pin`, `RemoteTrust::{pin_set, pin_locked}`, and `remote_set_pin`, `remote_unlock_pin`, `remote_pair` in `crates/runner-core`.
- Restore `Trust::{validate_pin, record_failed_pin, unlock, record_paired_pin}` in `trust.rs` while keeping `Trust::record_paired` (for link pairing) independent of `pin_locked` and `failed_pins` so link pairing works while PIN entry is locked and never unlocks PIN entry.
- Track independent `pin_generation` (bumped by `SetPin`) and `link_generation` (bumped by `OpenPairingWindow` / `ClosePairingWindow`) alongside global `pairing_generation` (`Pause`, `Logout`, `ResetIdentity`, `Shutdown`) so PIN changes and pairing-window operations never abort each other's in-flight handshakes or trust writes.
- `channels.rs` dispatches `0x03` exclusively to the host's stored PIN (relay only, refused pre-CPace on direct routes) and `0x08` exclusively to the open `PairingWindow` secret (all routes). The host never tries both secrets; wrong PINs increment only `failed_pins` (locking at 5); wrong link secrets count only toward the window's 5-failure burn; changing the PIN neither unlocks nor disconnects.

**Client (`crates/runner-daemon/src/remote/client/`):**

- `Client::pair(computer, pin)` always dials **only** `DialTarget::Relay` under `PairMode::Pin` (`0x03`), overriding global and per-computer route priority even when a `lan_endpoint` is known.
- On success it saves the same per-device `ClientKey` and `remote-computers.json` entry (including any `Welcome.lan` / `tailscale` endpoint learned from the host), so saved keys reconnect over any enabled route and revocation ends access across every route.

**CLI (`crates/runner-cli`):**

- Restore `runner remote pin` with hidden double-entry confirmation, weak-PIN warning, `login_allowed` TTY/`RUNNER_HANDLE` guards, `PIN` status line in `runner remote status`, and post-login PIN hint; regenerate the CLI reference with `make guide-cli`.

**Desktop (`crates/runner-app`, design `c448fa8` `ga5Zo`, `Agrxk`, `nHbpk`, `bdjvu`, `mnaOC`):**

- Restore `surfaces/settings/remote/pin.rs` (`PinField`), `RemoteWarning::PinLocked`, persistent lock warning toast, and post-sign-in auto-open of **Set PIN** (**Cancel** leaves **Finish setup: set a PIN** in place).
- Add the PIN sub-section to the **Runner relay** block inside the **Routes** card (**Set PIN**, **Change PIN**, and amber **PIN entry is locked** with **Unlock** and **Change PIN** without unlocking; no Remove PIN action).
- Unpaired discovered same-account relay computers show `Online · Not paired` and clickable **Pair with PIN** in the **Access** column (with `⋯ → Use pairing link…`), opening the **Pair with PIN** modal with 6 digit boxes, host fingerprint, incorrect-PIN / locked / no-PIN states, and **Use pairing link** to switch into link pairing.

**Automated checks:** 0.21 identity (`pin`) and trust (`failed_pins` / `pin_locked`) fixtures load untouched; `0x03` pairs with PIN and `0x08` pairs with window; forged byte-0 swaps fail immediately; host never tries both secrets; counters are independent and link pairing while locked never unlocks PIN; direct `0x03` is refused pre-CPace without touching counters; `Client::pair` forces relay when LAN is known and reconnects over LAN afterwards; changing PIN while locked stays locked; `runner remote pin` enforces `login_allowed` and never echoes PINs; slow-dispatch logs redact secrets.

**Live checks (qa, `docs/tests/runs/1691-relay-pin-mac.md`):**

1. **Upgrade and setup:** a `main` host with a PIN and one without; the sign-in prompt, cancelling, and finishing later; old (`0.21`) and new clients against a host with a PIN; saved pairings reconnect without prompts.
2. **Remote PIN pairing:** from a fresh same-account client, with the window closed and then open; a wrong PIN, the lock, changing the PIN while locked, and unlocking on the host. A locked PIN still allows link pairing.
3. **Routes:** a direct PIN attempt fails; link pairing works on relay and LAN; switching routes keeps the pairing; revoking ends access on every route.

## Edge cases

| Scenario | Required behavior | PR |
| --- | --- | --- |
| A `0.21.x` user with paired desktops and iPhones upgrades | Identity (including any configured `pin`), `remote-trust.json` (`failed_pins` / `pin_locked`) and `ClientKeys` load untouched; paired devices connect with no pairing prompt and learn the host's LAN address from `Welcome`. | B, C, D, E |
| `remote_sidebars` or `palette_recent_remote_places` still names a numeric `host_id` | Resolved through the relay list; kept pending while the list is unavailable; dropped only when a successful list lacks it. | B |
| A `0.21.x` client pairs with a host on E over Runner relay | `0x03` (`runner-pair-v1`) pairs with the host's PIN byte-for-byte; already-paired `0.21.x` clients keep connecting over `IK`. | E |
| A peer sends `0x03` (PIN) to a direct LAN listener | Refused pre-CPace with `badHandshake`; `failed_pins` and any open pairing window stay untouched. | E |
| A browser or port scanner reaches `ws://<lan-ip>:41920/`, or sends `Origin` | Closed before Noise or CPace, with no banner or body. | D |
| An unpaired device sends `pairLink` (`0x08`) while no window is open | `noPin` before CPace; paired devices still connect over `IK` and relay PIN (`0x03`) remains unaffected. | C, D, E |
| A learned LAN address answers with a different host or `unknownDevice` after a Wi-Fi change | LAN is marked unreachable for that attempt and the client moves to the relay; no "not recognized", and saved keys are kept. | D |
| The host turns LAN off while the relay stays on | `routeDisabled`: the client moves to the relay, never shows the turned-off message, and resumes its terminals. | D |
| An agent in a Runner session runs `runner remote pair` or `runner remote pin` | Refused by `login_allowed` (`RUNNER_HANDLE` set), exit code 1. | C, E |
| The firewall or the Local Network prompt blocks LAN | The guide explains both prompts; a bind failure shows as `PortConflict` or `Error` without stopping `runnerd`. | D |

## Validation

Each pull request runs the crate tests its section names (`cargo test -p runner-core`, `-p runner-daemon`, `-p runner-cli`, `-p runner-app`), then `make verify` and `python3 script/check-guide-translations.py` when guides change. New tests that wait on real background work, such as the listener, rebinding, route probing or the pairing-window timer, run in a 20-run loop: `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`.

## Umbrella review fixes

Before landing `feat/1611-remote-control` on `main`, a whole-umbrella review ([findings](umbrella-review-findings.md)) audited PRs B–E together with `runner-ios#128` and produced a targeted hardening pass (`fix/1611-umbrella-review`):

- **Pairing-window and trust lifecycle:** losing the last active route (`NoNetwork`, `PortConflict`, `SetLan(false)`, `Pause`/`Logout` with no direct route) closes the daemon pairing window and invalidates pending link trust before acknowledging disable; `PairDeviceDialog` keeps daemon-window ownership until daemon closure and refreshes its displayed QR/link/routes in place when surviving endpoints or ports change.
- **Direct-channel liveness and listener startup:** host direct WebSockets run a 10 s idle Ping / 5 s Pong heartbeat so half-open peers release per-IP permits, `connected` status, and terminal control/linger claims within 15 s; the LAN listener stays inactive until identity/trust restore succeeds (and during worker restarts), retires in-flight upgrades when a binding stops or rebinds, bounds handoff queueing by the 10 s handshake deadline, excludes Docker `br-<hex>` bridges, and moves best-effort route-usage SQLite writes off the async route worker.
- **Multi-route client and feed continuity:** seamless route switches (`Switched`, `RouteDisabled`) advance connection generation so open `MissionFeed` views re-follow and catch up missed history once per replacement channel; verified `wrongPin` stops link-pair fallback to relay instead of burning a second attempt; numeric relay IDs and retained LAN handle aliases are scoped by origin; relay `Retry-After` deadlines are tracked across dials and probes while letting LAN recover independently; higher-route probes verify the exact dialed target is still preferred before switching; and `last_seen_at` persists without spurious route-change signals.
- **Desktop UX, CLI and regression tests:** signed-out Switch computer dials cold paired LAN peers via `choose_computer` and filters out relay-only peers while keeping saved peers manageable in Settings; forgetting a LAN-only peer from another window opens targeted link entry with fingerprint validation (including retries after a targeted forget); launcher recents merge vectors by entry key/crew ID retaining newest usage; `runner remote pair <link>` parses via the shared `PairingLink::parse` and prints `computer.available_routes`; the host status card reflects relay connecting/reconnecting accurately and avoids attributing outgoing priority to incoming peers; deleted 0.21 PIN test assertions are restored against the new surfaces; and guide/spec/tech docs and locales are updated to match.
