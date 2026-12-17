# Remote control: how a Runner client reaches a terminal through the relay

How Runner on one computer opens another computer's terminals through a hosted relay that cannot read them, for someone reading this code for the first time. The rules are in the [#836 spec](../features/archive/836-web-remote-control.md) and the Phase 2a pairing design in [#954](../features/archive/954-tailscale-remote-access.md#3-pairing-one-time-links--qr-runnerpair-plus-relay-pin-1691-phase-2a); this note explains the machinery behind them: who connects to whom, how bytes are wrapped, how a relay PIN or one-time pairing window secret turns into keys, how the pace of a slow client is kept from hurting anyone else, how a terminal's size is shared, and where the time between a keystroke and its echo goes.

Written against `main` at `0d5ef17a` (2026-11-10), with both ends built: the host's channel and adapter, and Runner as a client (the client's `runnerd` holds the channel, the app draws the remote window). The relay is the private `YeelinksCo/runner-server` repository at `246952b`, under `backend/app/relay/`. Dependencies as pinned in `Cargo.lock`: `snow` 0.9.6, `curve25519-dalek` 4.1.3, `sha2` 0.10.9, `tokio-tungstenite` 0.28.0 and `zed-reqwest` 0.12.15-zed.

**The client is Runner** (Jason, 2026-10-21): the desktop app on another computer, later the iPhone app, and not a browser. The code and the spec still say *browser* for it, as in `BrowserPair`, `Controller::Browser` and `browser_input`; read each as the remote Runner client.

## 1. Three parties, two outbound connections

```mermaid
flowchart LR
    C["Runner client<br/>(another computer)"] -- "WebSocket /relay/client<br/>one per open host" --> S["Hosted service<br/>(relay)"]
    H["runnerd<br/>(the host)"] -- "WebSocket /relay/host<br/>one, always on" --> S
    C -. "end-to-end encrypted channel<br/>the relay cannot read it" .- H
```

Both ends dial out; nobody dials in. The host is usually behind a home or office router with no open port, and so is the client. So the service is a meeting point: the host's `runnerd` keeps one WebSocket to it while remote access is on, and the client's `runnerd` opens one more for each host it is looking at. The relay joins the two and copies bytes between them.

Everything that matters happens between the two ends, inside an encrypted **channel** the relay only carries. The relay never holds a key for it and never parses it. It does exactly three things: it decides whom it routes (only an account's own hosts), it numbers channels, and it copies, bounds and closes them.

The relay is a Go service (gorilla/websocket) behind nginx, which terminates TLS and proxies to it on localhost with buffering off. The default origin, `https://runner.yeelinks.com.cn`, runs on one Aliyun ECS server, for a private beta in the Chinese community. For each channel the relay keeps one queue per direction, each capped at 1 MiB, and closes the channel with 4413 when a frame would overflow one; a single writer per host connection takes the channels' queued frames in turn (`relay/channels.go`, `next`). It pings both sockets every 25 seconds and drops a socket that has been silent for 60.

Because the relay is only a route, two consequences follow:

- **Each end reconnects itself.** When the service restarts for a deploy, both WebSockets close. The host's `runnerd` reconnects after a random 1–10 seconds (`remote/machine.rs`, `Retry::Restart`); the client reconnects on its own as well (§9) and opens a fresh channel once its host is back. Pairing, keys and sessions survive; only the channel's session keys, the scroll position and anything typed during the gap are lost.
- **The route is replaceable.** Direct LAN (#1640) and Tailscale (#954) connections run the exact same Noise + companion channel directly between two Runners over private IPv4 or OS Tailscale tunnel interfaces with no relay or Runner account, sharing one listener and multi-route dialer. Nothing above the route changes.

## 2. The layers: what wraps what

There are three layers: the message, the secure channel that carries it, and the route the relay copies. Read the picture from the top down on the way out, and from the bottom up at the other end:

```mermaid
flowchart TB
    M["Message<br/>companion JSON, at most 1 MiB<br/>{type: output, session, seq, data}"]
    C["Secure channel<br/>[kind 1 B][Noise seal of [record kind 1 B][body ≤ 65,518 B]]<br/>at most 65,536 B per frame"]
    R["Route, host side only<br/>[channel number 4 B, big-endian][channel frame]"]
    M -->|split, sealed and framed| C -->|prefixed on /relay/host| R
```

**The message** is what the two ends actually say to each other: a companion protocol message, JSON with terminal bytes in base64, at most 1 MiB. Only the client's route and the host's adapter read it. Code: `runner-core/src/companion/messages.rs`.

**The secure channel** turns a message into frames only the two ends can read. It is Noise with one header byte inside the encryption and one outside:

| Part | Bytes | Why it is there | Code |
| --- | --- | --- | --- |
| Record | 1 kind byte (part, end or credit) and a body of at most 65,518 bytes | Noise seals at most 65,535 bytes at a time, but a message can be 1 MiB, so a message is split into records; credit (§6) rides in the same byte, encrypted, so the relay cannot tell credit from data | `channel/records.rs` |
| Noise seal | The record, sealed with ChaCha20-Poly1305, plus a 16-byte tag | End-to-end encryption | `snow`'s `TransportState` |
| Channel frame | 1 kind byte in the clear, then the Noise message | Tells the handshake frames (§§4–5) and `reject`, which travel before any transport keys exist, from `data` | `channel/mod.rs`: `frame`, `body` |

The limits fit together exactly. Noise caps one message at 65,535 bytes; less its 16-byte tag and the record's kind byte, that leaves 65,518 for a record's body. Add the frame's kind byte and a channel frame is at most 65,536, and the relay's number brings a host-side WebSocket frame to at most 65,540.

**The route** is the only layer that differs between relay and direct (LAN / Tailscale) channels. On `/relay/host`, every channel shares one WebSocket so `ChannelSink::Relay` prefixes each binary frame with its 4-byte big-endian channel number (`channel/mod.rs`: `wrap`, `unwrap`) and pairs it with JSON text frames (`channelOpen`, `channelClosed`, `closeChannel`). On direct connections, each client gets its own WebSocket on `/runner/v1/channel`, so `ChannelSink::Direct` writes raw binary Noise frames with no 4-byte prefix. Handshake authorization, `TrustWrites`, `companion::Adapter`, `LingerStore` and record flow control run identically on top of `ChannelSink`.

### Direct LAN and Tailscale listener, multi-route selection, and 500 ms fast fallback

- **Direct listener (`remote/direct_config.rs`, `remote/direct_listener.rs`):** persists `remote-direct.json` (`0600`, atomic tempfile + `sync_all`, preserving corrupt files as `.bad`) with `lan_enabled` (default `false`), `tailscale_enabled` (default `false`), `direct_port` (default `41920`) and `route_priority` (default `[Lan, Tailscale, Relay]`), exposed via `remote_set_lan` and `remote_set_tailscale`. Turning a direct route on or opening a pairing window on an unenrolled computer creates the host identity via `Identity::load_or_create` (which never replaces a corrupted or unreadable identity). The listener task runs independently of relay sign-in/pause and reconciles LAN and Tailscale into separate socket maps so toggling or losing one route never disrupts the other. LAN keeps only private IPv4 addresses (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) while rejecting loopback, link-local (`169.254.0.0/16`), CGNAT (`100.64.0.0/10`) and virtual/temporary prefixes (`utun`, `awdl`, `llw`, `ap`, `anpi`, `bridge`, `docker`, `veth`, `virbr`, `tailscale`, `wg`, `zt`, `vmnet`, `vboxnet`, `vEthernet`). Tailscale keeps only `100.64.0.0/10` IPv4 and `fd7a:115c:a1e0::/48` IPv6 addresses on tunnel adapters (`utun*`, `*tailscale*`; never `0.0.0.0` or `::`), and probes `tailscale status --json` asynchronously with `TAILSCALE_CLI_TIMEOUT` (1.5 s, `kill_on_drop(true)`, macOS/Windows default install-path fallbacks) for MagicDNS (`*.ts.net`, trailing dot stripped) and `NotInstalled` / `Disconnected` states—gracefully degrading to the raw `100.x` IP whenever a live tunnel interface exists even if the CLI is off `PATH`. It debounces `liveness.rs` network changes by 500 ms to add/remove sockets without touching relay channels, and closes sockets on macOS sleep via `DirectSleepGate` before rebinding on wake.
- **Pre-Noise / pre-CPace listener gates:** before allocating handshake state, `direct_listener.rs` enforces four checks: (1) per-IP limits of at most 8 open connections and 2 unfinished handshakes (`IpLimiter`, dropping excess immediately); (2) `tokio_tungstenite::accept_hdr_async` over `GatedTcpStream` closes connections with zero reply bytes whenever the path is not `/runner/v1/channel` or an `Origin` header is present; (3) `DIRECT_HANDSHAKE_TIMEOUT` aborts unfinished handshakes after 10 seconds; and (4) `channels.rs` refuses `pair` (`0x03`, relay PIN) immediately with `badHandshake` pre-CPace on direct LAN and Tailscale routes and refuses `pairLink` (`0x08`) with `noPin` before CPace unless `PairingWindow::secret_if_open` returns an active secret.
- **Endpoint advertisement and route-scoped `routeDisabled`:** `Welcome` carries additive `lan` and `tailscale` `DirectEndpoint` fields (`#[serde(default)]`, `companion::VERSION` stays 1) populated from `DirectEndpointProvider` (preferring MagicDNS over IPv4 for Tailscale), and pairing links include `lan` and `ts` for each listening direct route. When the host disables one route while another stays active, it sends `HostMessage::Closing { reason: ClosingReason::RouteDisabled }` only on channels owned by the disabled route(s) (`begin_closing_routes` / `clear_routes`) and keeps `LingerStore` streams intact so clients fail over smoothly while channels on other routes keep running; `ClosingReason::Paused` is sent (and the pairing window + pending link trust invalidated) only when every route is paused or off.
- **Account-free client, 3-route order, 500 ms shared direct head-start and switch-back (`remote/client/{mod,directory,route}.rs`):** `Client` lists, pairs, opens, edits and forgets locally paired LAN and Tailscale computers without a Runner sign-in. Every `Welcome` updates `remote-computers.json`'s `lan` and `tailscale` endpoints unless the user set a manual address (`auto_learned == false`). `effective_routes` resolves global `route_priority` or a computer's `ComputerRoutePolicy` override (`use_default`, `order`, `disabled`, enforcing >=1 enabled route). On connect/reconnect, `route.rs` launches all enabled direct routes ranked ahead of an eligible relay concurrently (`DIRECT_LAN_TIMEOUT = 2s`, `DIRECT_TAILSCALE_TIMEOUT = 3s`) with one shared `DIRECT_RELAY_HEAD_START` (500 ms): if a higher-priority direct route wins within 500 ms, relay is never dialed; if all preferred direct routes fail before 500 ms, relay starts immediately; otherwise relay joins at 500 ms while direct attempts keep running until their own timeout, cancelling losers cleanly and keeping one active channel (zero delay when relay is ranked first; relay skipped when disabled, signed out, or on cooldown). An `unknownDevice` reply or pinned-key mismatch on a direct route only skips that route (never showing "not recognized" and never deleting `ClientKeys`). Receiving `routeDisabled` triggers immediate failover without `RemotePaused`. While on a lower-priority route, the client probes higher-priority routes after 30, 60 and 120 seconds. Each route handle watches its own policy counter. A saved route policy or address, an endpoint change learned from an authenticated `Welcome`, or a changed relay ID or origin prompts an immediate recheck only for the affected fingerprint. Network and global route-order changes still reach every route, subject to per-computer overrides and relay cooldowns. Voluntary upgrades wait for pending host-state writes in `Session::pending` (mission `Answer` and `Post`, state-changing `ActionRequest`s including `Fork`, `MarkViewed` and `RuntimeTaskStart`, and opaque `Unknown` requests, while exempting read actions `Role`, `Crew`, `Catalog`, `Folders`, `Usage` and `RuntimeTask` plus overview, feed, subscription and terminal traffic) as long as the active route stays healthy and allowed: protection starts only after successful enqueue in `Session::request` and ends when the matching result, host error or original timeout removes the entry (abandoned callers do not clear it early). Admitting a write cancels and discards any in-flight or unread speculative higher-route probe—including unfinished higher-priority dials from the initial 500 ms race—so no idle candidate sits parked past direct heartbeats, marks an upgrade check due without resetting the existing backoff slot, and disables the higher-route timer branch while writes or terminal attaches are pending so expired deadlines cannot spin the loop. Scheduled probes, network signals, policy/priority updates and successful **Retry now** coalesce into one due check for that session; once the last protected write settles and delivers its reply or timeout, the loop rechecks the current effective dial plan (even if a policy watch arm has not yet run), respects `RelayCooldown` and both terminal attachment guards, and dials a fresh eligible candidate promptly while leaving future deadlines unchanged. Real disconnects, `ClosingReason::RouteDisabled`/`Paused`, disabling the active route, account loss, cancellation and sleep still take effect immediately without waiting for pending writes or replaying actions or stale-generation input. When a probe completes `IK` and `Welcome`, the client switches in #1263's order: cleanly close the old channel so the host parks streams in `LingerStore`, install the new channel, reattach open terminals with `resume: <last applied seq>`, and refresh status/latency.
- **Direct reachability probes, per-route diagnostics, and deduplicated `runnerd.log` warnings (#1708):** `runner-core` adds additive `#[serde(default)]` fields on `Computer` (`lan_auto_learned`, `tailscale_auto_learned`, `lan_diagnostic`, `tailscale_diagnostic`, all stripped in `relay_hosts`) backed by `DirectProbeFailureKind` (`TimedOut`, `ConnectionRefused`, `HostMismatch`, `Unreachable`), `DirectRouteDiagnostic`, and `DirectEndpointTestResult`, plus three client-protocol RPCs: `remote_test_computer_endpoint(computer, route, address, port, attempt_id)`, `remote_cancel_computer_endpoint_test(computer, route, attempt_id)`, and `remote_retry_computer_route(computer, route)`. Both probe RPCs resolve the paired computer from the local directory cache and `ClientKeys` (`local_paired_computer`) without calling `ListAccountHosts`, keeping the 3-second test budget independent of relay availability. Explicit endpoint tests run a bounded 3-second real Noise `IK` + `Welcome` handshake against the computer's pinned key and close the socket cleanly (`close_raw_socket`) immediately after `Welcome`, cancelling any earlier in-flight test for the same `(fingerprint, route)` or matching `attempt_id` via `EndpointTestRegistry` (handling cancel-before-register races without cancelling newer attempts) and never mutating `ClientKeys` or classifying failures as `Revoked`. Failed explicit tests are cached transiently for 5 minutes so **Save anyway** (`remote_set_computer_endpoint`) attaches the diagnostic immediately while cancelling an edit leaves `Computer` untouched. Disabling a route or replacing/clearing its endpoint cancels in-flight probes for that route, and `record_direct_failure` / `attach_diagnostics` verify the diagnostic's endpoint still matches the computer's current enabled endpoint so stale probes cannot restore cleared failures or attach to a different address. **Retry now** calls `remote_retry_computer_route` to re-probe a saved direct endpoint and, on `Reachable`, verifies that the endpoint is still current and enabled. It then clears the diagnostic and advances only that computer’s policy counter so its active route can probe a preferred route immediately, even when the address is unchanged. In-memory `DirectDiagnostics` tracks per-`(fingerprint, RouteKind)` failure state for both direct dials (including 500 ms head-start losers) and higher-route upgrade probes, clears it on direct success, route disable, auto-learn clear, `forget`, or `reset`, pushes transitions live over `"remote/route-diagnostic"` client events, and emits deduplicated `WARN` entries to `runnerd.log` (target `runner_daemon::remote::client::route`, fields `host`, `route`, `endpoint`, `reason`, `next_retry_s`), keeping separate deduplication buckets for explicit one-off tests (cleared on explicit `Reachable`) and scheduled/retry failures (cleared on manual save so the first scheduled failure after **Save anyway** still logs `next_retry_s`).

Both ends of the channel are one implementation, in Rust in `runner-core`: the host's side in `HostPair` and `connect`, the client's in `BrowserPair` and `BrowserConnect`, which the client's `runnerd` runs (`remote/client/route.rs`).

## 3. Who holds what

There are two separate gates. The service decides **whom it routes**: only an enrolled computer on a signed-in account, and only to that account's own hosts. The host decides **whom it trusts**: only a client paired with either the host's relay-only 6-digit PIN (`0x03`) or an active 5-minute pairing window's one-time secret (`0x08`). Either alone is not enough, which is the point: whoever runs the service, or steals an account's password, still meets the PIN or the pairing window secret.

| Secret or record | Kept by | Where | Purpose |
| --- | --- | --- | --- |
| Host identity key (X25519) & optional relay PIN | Host | OS secret store (`Identity { v: 1, key, pin }`, `pin` never leaves the machine or reaches logs) | The host's Noise static key (fingerprint shown at enrollment and in pairing links) and optional 6-digit relay-only CPace PIN |
| One-time pairing secret (16 random bytes, base64url) | Host | `runnerd` memory only (`PairingWindow`, zeroized on close/expiry/drop, never on disk, logs, or `remote/status`) | CPace's password for one `PairLink` (`0x08`) pairing within a 300-second window on any route |
| Paired device list & PIN lock state | Host | `remote-trust.json` (`version: 1`, `failed_pins` 0..=5 and `pin_locked`) | Each paired client's public key, name, times and kind (phone, computer or unknown, mapped from the `client` in its latest authenticated `Hello`; display only), plus the relay PIN's 5-failure lock |
| Enrollment credential | Each computer | A separate secret-store item | Authenticates `/relay/host` and, for the same computer acting as a client, `/relay/client?host=<id>`; the account binding, not the channel |
| Client's key for one host (X25519) | Client's `runnerd` | The `client-keys` secret-store item, one entry per host fingerprint, split across several items when large (`remote/store.rs`, `ClientKeys`), paired with `remote-computers.json` | The client's Noise static key for that host |
| The host's public key | Client's `runnerd` | The same entry, with the host's name and pairing time | Pinned after pairing; checked on every later connect |
| Account sign-ins, credential hashes, the host's public key | Service | Its own storage | Routing only |

The service never holds the pairing secret, a private key or a channel's session keys. Keys live in the client's `runnerd`, never in the app or the CLI, which reach remote hosts through the client protocol as they reach local sessions.

## 4. Pairing a client: one-time link/QR (`0x08`) and relay PIN (`0x03`) with CPace inside Noise `XXpsk3`

The first time a client opens a host, it has no key for it, and the host has never seen the client. Two distinct pairing openers share the same CPace + Noise `XXpsk3` machinery (`PairMode::Pin` vs `PairMode::Link`) without ever trying both secrets:

- **Relay PIN (`Kind::Pair = 0x03`, prologue `runner-pair-v1`):** byte-for-byte identical to `0.21.x`, accepted **only** on the authenticated Runner relay (refused with `badHandshake` pre-CPace on direct routes). Uses `Identity.pin` and the 5-failure lock (`failed_pins`, `pin_locked`) in `remote-trust.json`. `Client::pair` forces `DialTarget::Relay` even when a LAN endpoint is known.
- **One-time link / QR (`Kind::PairLink = 0x08`, prologue `runner-pair-link-v1`):** accepted on every route (LAN, Tailscale, Relay) only while a 5-minute single-use **pairing window** is open on the host (`remote_pair_open`, from **Pair a device** in Settings or `runner remote pair` in an interactive terminal; refused inside agent sessions via `login_allowed`). `PairingWindow` (`crates/runner-daemon/src/remote/pairing_window.rs`) generates 16 random bytes (encoded as unpadded base64url), advances its monotonic generation, arms a 300-second expiry timer that refreshes `remote/status`, and returns a `runner://pair?v=1&fp=<hex>&k=<secret>[&n=…][&lan=…][&r=…][&o=…]` link (`crates/runner-core/src/remote/pairing_uri.rs`) plus its QR matrix (`qr_matrix`). The secret `k` is returned only in `remote_pair_open`'s reply and never written to disk, logs, `Debug` output or `remote/status` events (which carry only `PairingWindowStatus::Open { expires_at, routes }` or `Closed`).

### Why CPace wraps both secrets

For a 6-digit relay PIN, CPace prevents offline dictionary attacks against transcripts and limits an active MITM to one guess per submission, backed by the host's 5-failure lock. Using the same CPace + Noise `XXpsk3` flow with a distinct domain-separated prologue (`runner-pair-link-v1`) for the 128-bit one-time link secret binds both ends to a fresh per-attempt session id `sid` before either side commits its static key, and ensures Noise `XXpsk3` message 1 rejects forged byte-0 swaps immediately with `badHandshake`.

### CPace in one paragraph

Both sides hash the pairing secret (the PIN or link secret `k`), the mode's context string (`runner-pair-v1` or `runner-pair-link-v1`) and a random session id `sid` into a point `G` on the ristretto255 group (`cpace.rs`, `generator`). Each picks a secret scalar and sends its scalar times `G`: the client sends `Ya = a·G`, the host `Yb = b·G` (`Cpace::new`). Each multiplies the other's point by its own scalar, so both reach `K = a·b·G`, and hashes it with the transcript into the intermediate session key, the ISK (`Cpace::isk`). The same secret gives the same `G` and therefore the same ISK; a different secret gives a different `G` and unrelated ISKs. The two points on the wire look random: without a secret scalar, nobody can tell which secret made them, and having committed to `Yb`, an attacker cannot later rework it for a second guess.

### Noise `XXpsk3` carries it

CPace produces a shared secret, but not the long-term identities each side should remember. Noise's `XX` pattern does that: both static keys travel inside the handshake, encrypted, so the client learns and verifies the host's static key against the link's `fp` (or the account host's fingerprint). The `psk3` modifier mixes the first 32 bytes of the ISK into the third message, so that message decrypts only if both sides used the same pairing secret and mode prologue.

```mermaid
sequenceDiagram
    participant C as Client
    participant R as Relay or Direct Route
    participant H as runnerd (host)
    Note over C: pick mode: 0x03 (relay PIN) or 0x08 (link on any route),<br/>make this host's X25519 key, pick sid and scalar a
    C->>R: pair 0x03 (PIN, relay only) or pairLink 0x08 (link): sid, Ya, Noise msg 1 (→ e)
    R->>H: channel frame
    Note over H: 0x03 on direct → badHandshake (pre-CPace)<br/>0x03 on relay → check pin_locked / Identity.pin<br/>0x08 on any route → check PairingWindow::secret_if_open<br/>compute ISK from Ya and that mode's secret only
    H->>R: pairReply 0x04: Yb, Noise msg 2 (← e, ee, s, es)
    R->>C: the same bytes
    Note over C: verify host static key == expected fp;<br/>ISK from Yb and secret → PSK = ISK[0..32]
    C->>R: pairFinish 0x05: Noise msg 3 (→ s, se, psk)<br/>payload: the client's device name
    R->>H: the same bytes
    Note over H: check mode generation; PSK = ISK[0..32]; read msg 3<br/>0x03 fail → failed_pins += 1 (locks at 5)<br/>0x08 fail → window failure += 1 (burns window at 5)<br/>ok → persist trust (0x08 also calls consume_success())
    H->>C: first data frame 0x06
    Note over C: it decrypts, so the host knew the secret:<br/>save ClientKey + remote-computers.json together
```

Six details are easy to miss:

- **The client trusts the host's key only after both the fingerprint check and the host's first `data` frame decrypt.** Message 2 carries a static key before the secret has entered the handshake; verifying it against the expected fingerprint and decrypting the first `data` frame proves the host held both the pinned identity key and the PIN or window secret.
- **Counters and locks are strictly independent.** A failed `0x03` PIN attempt increments only `failed_pins` in `remote-trust.json` (locking PIN entry at 5 until local **Unlock**); a failed `0x08` link attempt increments only the pairing window's failure counter (burning the window at 5) and never touches `failed_pins` or `pin_locked`. A closed window never blocks relay PIN, and a locked PIN never blocks link pairing (`record_paired` leaves `failed_pins` and `pin_locked` intact, while `record_paired_pin` resets `failed_pins = 0` on a successful PIN pairing). Changing the PIN updates `Identity.pin` and `pin_generation` without unlocking or disconnecting.
- **0.21 wire compatibility works in both directions.** Keeping `0x03` (`runner-pair-v1`) as relay PIN means `0.21.x` clients and hosts still pair with PINs over Runner relay without changes, while `0x08` (`runner-pair-link-v1`) cleanly separates one-time link/QR pairing on every route.
- **Single-use and 5-failure burn on `PairingWindow` are enforced atomically.** `PairingWindow::begin_commit` allows only one concurrent `pairFinish` to commit a trust write per window generation, and `consume_success` closes and zeroizes the window once `TrustWrites` has durably persisted the new device (aborting commit on a save failure so the window isn't wedged).
- **Invalidation is scoped and immediate.** `SetPin` bumps `pin_generation` (invalidating only in-flight PIN handshakes/pending writes); `OpenPairingWindow` and `ClosePairingWindow` bump `link_generation` (invalidating only in-flight link handshakes/pending writes); pausing remote access, signing out, resetting identity or shutting down `runnerd` bump global `pairing_generation` and cancel all pending pairings.
- **Same per-device trust record across routes.** Both `Client::pair` (PIN, relay-only) and `Client::pair_link` (link, any route) write the same `ClientKey` and `remote-computers.json` entry (including any direct endpoints learned from `Welcome`), so saved keys reconnect over any enabled route and revocation ends access across every route.

Code: `crates/runner-core/src/remote/pairing_uri.rs`; `channel/cpace.rs`; `channel/handshake.rs`, `PairMode`, `HostPair::{start, start_link, finish}` for the host, `BrowserPair::{start, start_link, finish}` for the client; `crates/runner-daemon/src/remote/pairing_window.rs`, `trust.rs` and `channels.rs`, `authorize`, for lifecycle and trust recording; `remote/client/mod.rs`, `pair` and `pair_link`, and `remote/client/route.rs`, `pair`, for the client.

## 5. Connecting again: Noise `IK`

A paired client already knows the host's static key, so it uses Noise's `IK` pattern, one round trip with no pairing window required:

```mermaid
sequenceDiagram
    participant C as Client (knows the host's key)
    participant H as runnerd (host)
    C->>H: connect 0x01: → e, es, s, ss
    Note over H: read the client's static key;<br/>not on the device list → unknownDevice
    H->>C: accept 0x02: ← e, ee, se
    Note over C,H: transport keys ready
    C->>H: data: hello
    H->>C: data: welcome (version, features)
```

`IK`'s first message is encrypted to the host's static key, and it carries the client's static key, which the host looks up in `remote-trust.json`. Two failures share one answer, `unknownDevice`: Revoke removed the client's key from the list, or Reset identity gave the host a new key, so the client's message no longer decrypts. This rejection is plaintext and unauthenticated, so a relay can forge it. The client keeps its saved keys, reports that this computer was not recognized, and offers explicit Pair again after fingerprint verification. Only Forget or submitting Pair again removes the saved key.

Both handshake messages carry empty payloads. The companion `hello` and `welcome` follow as the channel's first data messages, one more round trip, before the client sends anything else.

Code: `channel/handshake.rs`, `connect` for the host and `BrowserConnect` for the client; `route.rs`, `connect` and `welcome`.

## 6. Records and credit: one slow client must not stall the rest

Every client's channel to a host shares that host's one WebSocket. If `runnerd` simply wrote output as fast as terminals produced it, a client on a weak connection, such as a phone, would let bytes pile up somewhere: in the relay, without limit, or in the host's socket, where they would block every other channel behind them.

Records solve this with credit, the same windowed flow control as SSH channels or HTTP/2 streams. Each side may send only as many message bytes as the other has granted, starting at 512 KiB. The receiver grants bytes back once it has handled them: the host's channel task once the adapter has taken the request, the client's route once it has passed the message on, for terminal output into the terminal's queues toward the app (§9). A grant goes out once either 64 KiB of payload or 64 KiB of handled frame cost (frame length plus 64 bytes) is owed, whichever comes first. Completing a message does not force a grant. The frame-cost threshold prevents a run of tiny messages from filling the sender’s frame budget before the receiver owes 64 KiB of payload. Partial records in a long message count immediately; its last record counts after `handled`. Grants still contain only a payload-byte count, so older peers accept them unchanged.

```mermaid
sequenceDiagram
    participant H as runnerd (host)
    participant C as Client runnerd
    Note over H: allowance 512 KiB
    H->>C: end: output (32 KiB)
    Note over C: queued for the app's pane
    H->>C: end: another output (32 KiB)
    C->>H: credit: the handled payload byte count
    Note over H: allowance restored in batches
    Note over H,C: a slow client stops granting:<br/>only its channel waits
```

Each sender also keeps a FIFO of data frames awaiting payload-byte credit, with each frame’s remaining bytes and its frame length plus 64 bytes of cost. A partial grant reduces the oldest frame’s remaining bytes; its whole cost is released only when all its payload bytes have credit. The next frame waits if it would take the total past 768 KiB. Credit records themselves spend no payload credit and do not enter that FIFO. This sender-local limit applies at both ends, with no negotiation or wire change; an older peer keeps its existing behavior.

Each FIFO entry also records its monotonic send time. The host pauses new terminal messages when more than 128 KiB of frame cost remains unacknowledged and its oldest entry is at least 500 ms old. Pongs, results and pushes, including mission feeds, remain eligible under ordinary byte credit. Incoming credit pops the FIFO and resumes output; no pacing timer or wire feature is needed. An already-started message completes before another is selected, and pacing never reorders a snapshot or its closing `resized`.

When a channel has no credit or room in that FIFO, that channel's terminal output waits on the host, in that terminal's queue. A queue that grows past 1 MiB is thrown away and replaced by a fresh snapshot once credit returns: the client falls behind, then catches up to the screen as it is now, rather than replaying minutes of output. Other channels never notice.

The host also bounds what it accepts: a channel's queue of incoming frames is capped at 1 MiB, counting 64 bytes per frame on top of its length (`channels.rs`, `feed`), and a message over 1 MiB ends the channel. A misbehaving client can hurt only its own channel.

The host splits the relay socket: one writer task owns the sink and takes channel frames, `closeChannel`, outbound pings and automatic-pong flushes through a bounded 64-item queue. It feeds the ready batch and flushes once, with a separate 10-second deadline for each feed and the final flush. Channel data leaves room for all 16 revoke closes, a rejected opening’s frame/close pair, a pong flush and an outbound ping in that queue. The remote loop keeps reading and applying commands while that writer waits. Channel events wait for writer capacity above that control headroom, preserving each channel’s final-frame/close order. A frame queued before a channel closes is harmless because relay channel numbers are not reused on a connection. Trust and status are published after commands, handshakes, trust-write completions and channel openings/closings, rather than per data frame; the machine caches its identity’s fingerprint and invalidates it when the identity changes.

Code: `channel/records.rs`: `queue` and `next_frame` split and pace outgoing messages; `receive` reassembles and checks incoming ones; `handled` grants credit back. The constants are in `channel/mod.rs`.

## 7. The adapter: the companion protocol on an open channel

Once a channel is open, the host's `runnerd` serves it through the adapter in `runner-daemon/src/companion/`. The client's first message must be `hello`; `welcome` answers with the protocol version and `features`, the requests this host serves. It includes overview and terminal requests, mission feed/follow/answer/post, and the front page action allowlist defined in the feature spec's Remote actions section.

- **The overview** mirrors the host desktop's sidebar: projects, tabs with their split panes, missions and sessions with their status. It also carries the host's terminal palette, the one runnerd answers its agents' color queries with, so a client draws that host's terminals against the background their output was styled for; a client falls back to its own palette when an older host leaves it out. Relevant events rebuild it at most every 250 ms, but each channel hashes the result and pushes it only when the hash changes, with per-session status fields omitted because `status` pushes carry those changes. The first push on a channel always goes out. A chat created, renamed or archived, a new mission or project, and palette changes still change the hash. Replies to explicit `overview` requests always go out. A remote window shows it as its sidebar.
- **A terminal** opens with `attach`: a snapshot in 32 KiB chunks, with at most 1,000 lines of history by default, then `output` as the program writes, `resized` when the size changes, `clipboard` when its program copies text with OSC 52, in pieces of at most 32 KiB that the client reassembles up to the 1 MiB cap, and `closed` when it ends. In Phase 1 of Kitty graphics (#1489), companion clients receive no graphics: `push_frame` strips relayed Kitty graphics APC commands once per frame before queueing for companion subscribers and drops frames that become empty, while companion `Formatter` snapshots write no graphics; mode 1016 (SGR-Pixels) still passes through. `Snapshot` and `Resized` carry additive `cellWidth` and `cellHeight` fields (device pixels, 0 when unknown), and `AttachRequest`, `ViewportRequest` and `TakeControlRequest` accept optional `cellWidth` and `cellHeight` so a controlling client updates the session's cell size while older clients omitting them keep the existing size and `companion::VERSION` stays 1. `input` goes into the same input queue the host desktop's typing uses, so draft-aware mission delivery and status detection see a remote client's typing too. Every `input` is a request with an id and gets a `result`.
- **Terminal resume** is negotiated through the `terminalResume` entry in `features` (distinct from the existing `resume` chat-session action), keeping `companion::VERSION` at 1. Each active stream keeps the last 256 KiB of `output` and `resized` messages it sent, with their `seq`. When a channel drops (including across a relay restart), its resumable streams linger for 60 seconds in a host-level `LingerStore` (`companion/linger.rs`), still subscribed and queueing up to the 256 KiB budget, keyed by the authenticated device key's fingerprint and the session, while control is released at once so the host desktop is never held by a gone client. An `attach` carrying `resume: <seq>` from a new channel authenticated with the same device key takes the lingering stream if it still holds everything after `seq`, replies `{"resumed": true}`, replays from `seq + 1` and continues with `ifFree` control rules; otherwise (past the 256 KiB buffer, past 60 seconds, from another device, while the old channel is still open, or on a host without `terminalResume`), the host answers `null` and sends a snapshot as before. Explicit `detach`, `Revoke`, `Reset identity` and turning remote access off (pause, sign-out, stop or shutdown) drop the matching or all lingering streams immediately and advance epochs so closing channels cannot park stale streams.
- **Terminal output is merged on the host.** A PTY read is one frame in the terminal's queue, and a fullscreen program's single redraw can take several, so every `output` carries all the output frames waiting behind it, up to 32 KiB. A frame that would overflow stays queued for the next message, one larger than the limit still splits, and a `resized` frame ends the merge. `seq` rises by one per message, so a client cannot tell a merged message from a single read. Each terminal also has a window of about 5 ms: output with no `output` sent in the last 5 ms goes at once, so typing echo keeps its latency, and output arriving sooner waits for the rest of the window and goes out merged. Nothing waits that cannot gain from it: a merge that already fills 32 KiB, since holding it would only push a flood towards the queue's overflow; the remaining chunks of a split frame; and output with a `resized` behind it or on a terminal that has ended. A held terminal spends no credit and does not hold back other terminals or feeds, and the adapter wakes itself when the window ends. Output that builds up without credit merges when credit returns. If the queue overflows during a snapshot, that snapshot’s chunks and final `resized` marker finish before a replacement snapshot starts, keeping the client’s snapshot sequence intact under a sustained flood.
- **Front page actions** have their own camelCase companion requests and call the same `AppCore` operations as the desktop. Catalog responses project names and choices without commands, account configuration folders or environment values; folder browsing returns directories only. Starts carry the client's terminal size. Settings, role/crew editing, pairing and archived-item operations remain outside the allowlist. The client protocol's `remote_request` forwards the companion request and returns its result without changing client state; `feedAppended` becomes `remote/feed`. Feeds omit desktop-hidden status/inbox/ask noise, page by visible entries within a 64 KiB encoded budget, and drain bounded append batches under output backpressure rather than accumulating a reply-queue backlog. Terminals and followed missions share fair turns. Oversized individual entries become fixed `feedEntryTooLarge` markers at the same ID/time. Mission layout writes the desktop's drawer-only representation and preserves drawer presentation; mission members are never persisted as drawer sessions. A disconnected caller refreshes the feed and follows again. No action is exposed by `runner call`.
- **Usage** is a read-only `usage` action negotiated through the welcome's `usage` feature, with the protocol version kept at 1. The request's `popover` flag selects the host's Open (older than 5 minutes) or Schedule (15 minutes) refresh rule. The host replies from its current snapshot without waiting for a fetch, listing only enabled, installed usage agents with their windows, percentages, reset times, update timestamps and unavailable reasons; it includes the active Claude account's name only when several accounts exist, without paths, commands or configuration. Remote windows share one request per computer on entry or connection, every 60 seconds while shown, on opening the usage popover, and every 2 seconds while an open popover reports a refresh in progress. Requests also keep usage current when the host app is closed. Failed requests retain the last reply until the app quits or the computer is forgotten; hosts without the feature receive no usage request.
- **Latency** is measured with a `ping` request and a `pong` reply carrying its id. It is negotiated through the `ping` entry in `features`, so the protocol version stays 1 and an older host is never sent one. Each route pings once on connecting and every 5 seconds after, and reports the median of its last 3 round trips as the `remote/latency` event; a ping with no reply within 10 seconds counts as a 10,000 ms sample. Overview and feed reads run beside the channel loop, and the host keeps only the newest ping and answers it ahead of everything else, so a pong waits on neither those reads nor the reply queue. A terminal attach, input, an answer or a post is handled in the loop, so a ping waits for those as typing does. A ping never changes a route: an unanswered or refused one only lowers the reading. A separate 15-second receive deadline (§11) takes the existing reconnect path when the route is silent. Samples belong to one route, so a reconnect starts again with none.
- **Send order** keeps a busy terminal from starving anything: a `pong` first, then results, errors and pushes (overview and status included, a newer overview or status replacing a queued one), then replies to `overview` requests, then, while the channel has credit, followed feeds and the open terminals in turn, one message each; delivery pacing holds terminals while feeds stay eligible (`Adapter::next_paced`).
- **Closing notices** use the additive `HostMessage::Closing { reason }` push, keeping `companion::VERSION` at 1. When a host pauses remote access (`Command::Pause(true)`) or disables its last active route, `channels.rs` drops each open channel's adapter, queues `{"type":"closing","reason":"paused"}` and `closeChannel` (on relay), and flushes before closing (bounded by a 1-second deadline and preempted by system sleep); when a host disables one route while another stays active, it sends `{"type":"closing","reason":"routeDisabled"}` instead so connected viewers move immediately to the next route without entering `Paused`. Shutdown, sleep, sign-out and bare drops never send a closing notice. Older clients ignore the push through `HostMessage::Unknown`, and any unrecognized future reason decodes to `ClosingReason::Unrecognized` with `ClosingReason::Unknown` as its effective fallback so a client never attributes an unknown close to a pause. On the client, `runnerd` emits `paused` once when it receives `paused` and reports subsequent failed retries as `offline` (never `reconnecting` and never repeating `paused`), while `routeDisabled` skips the disabled route and dials the next route immediately; the desktop viewer keeps `Paused` in memory until the host reconnects, access is revoked/forgotten, or the viewer restarts (so a fresh viewer against a still-running `runnerd` sees `offline`). Bare drops from a connected route emit `reconnecting` during a short recovery window and transition to `offline` once retries give up, a fresh directory listing reports the host offline, or a server `Retry-After` cooldown exceeds the remaining grace, continuing background retries with server timing intact.

The adapter reaches `runnerd`'s state through a narrow `Core` trait over a weak reference (`companion/core.rs`), so an open channel can never keep a shutting-down daemon alive, and tests can drive the adapter with a fake core. Calls into it that touch SQLite or a session, input included, run on Tokio's blocking pool.

Code: `companion/mod.rs`, `Adapter` and `Stream`; `remote/channels.rs`, `serve`, which runs the handshake, then the records, then the adapter, for one channel.

## 8. Terminal size: one controller per terminal

A PTY has exactly one size, and the programs in it draw for that grid. Two screens of different sizes cannot both be right, so each live terminal has one **controller**, and only the controller's size applies. A remote client is `Controller::Browser` in the code.

```mermaid
stateDiagram-v2
    [*] --> Desktop: runnerd starts
    Desktop --> Remote: attach with take, or takeControl
    Remote --> Remote: another client takes control
    Remote --> None: the client detaches or its channel closes
    None --> Remote: attach with take or ifFree
    Remote --> Desktop: Take back on the host desktop
    None --> Desktop: Continue here on the host desktop
```

Opening a tab or a mission on the client takes every terminal in it, at the size of each terminal's pane on the client. While a client controls a terminal, the host desktop's own size requests are refused (`ResizeControl::apply` in `session/manager/terminal.rs`, called by `resize_controlled` in `output.rs`), since a desktop pane pushes its size on every repaint and would otherwise undo the client's at once. Every mirror, the requesting pane's included, takes its size only from the attach snapshot and the ordered `Resized` frames (#986), so a refused request leaves the host desktop drawing at the size the PTY really has. When the client leaves, the size stays as it was until the host desktop takes the terminal back. The host desktop draws a card with Take back over a pane a client controls.

Tab ownership is transferred as one group, including its drawer shells, while each terminal retains an independent grid. The daemon derives the group from the persisted tab layout, serializes control changes, and sends each terminal's ordered controller frame. The group's controller survives a pane restart; the existing tab-layout upsert reconciles added or moved panes with the destination controller before publishing the layout change. The host keeps one centered tab card during mixed frame delivery. A stream records its channel, subscriber and tab at attachment: closing or replacing one stream does not release surviving streams in that tab, and closing the last one releases that tab without affecting other tabs on the channel. Input is accepted only from the terminal's current controlling channel.

Code: `session/manager/terminal.rs`, `Controller`; the client protocol's `TerminalController`.

## 9. The client: one route per computer

The client's `runnerd` holds every channel; the app and the CLI never see a key. They reach a remote computer through the client protocol: `remote_request` for companion requests, `attach_remote` for a terminal, and the ordinary input and resize frames, addressed to `remote::terminal_address(computer, session)` rather than a local session id.

- **`Client`** (`remote/client/mod.rs`) knows the account's computers, listed by the service and cached for 5 seconds, and this computer's client keys. It keeps one **route** per host fingerprint, opened on first use by `Client::route`. Before resolving a computer, `route` looks for an existing route by computer id. A request on it reads no secret and calls no service, even when the directory fails or is rate-limited. The enrollment context and client keys are cached after their first read; changing origin, local host id or sign-in state drops the cache and cancels its routes. Pair, Forget and Reset update the cached keys after saving them. On macOS system sleep, `Client` coordinates with `power_coordinator` under strict lock ordering (`routes` → `active_pairs` → entry handoff) to close active routes and in-flight `Client::pair()` sockets with priority `Close(Away)` under the shared 1.2-second receipt-based budget (including while `update_key` is blocked), parks retained routes while failing cold directory/route RPCs with the sleep-suspended error, lets idle routes exit cleanly, and seeds an atomic initial follower from last-known cached metadata when a window follows a cached computer during sleep so the route stays parked until wake.
- **A route** (`route.rs`, `run`) is one task that owns the channel: it opens `/relay/client?host=<id>` with this computer's own enrollment credential, runs `IK` against the pinned key (§5), then exchanges `hello` and `welcome`. Its loop queues commands from the client protocol as companion messages and seals records only when its bounded writer queue has room. A separate task owns the socket sink and writes those sealed frames in queue order, with the existing 10-second write deadline and a priority sleep-close channel that preempts queued frames; reads and commands continue during a stalled write. A request past its deadline fails alone with `Remote request timed out`; its late result is dropped, and an expired attach is cleaned up like a refused one. Only results matching the route's own overview request ids can produce an overview event. A route with no followers, feeds, terminals or pending requests closes after 60 seconds unused, or immediately when system sleep parks it. A failed route reconnects after a random delay in half to all of each 1, 2, 4, 8, 16, then 30-second step while something still needs it; a relay `Retry-After` is used as given and preserved across `Sleep -> Wake` while unexpired. A route that stayed up for a minute starts that sequence again. During sleep and DarkWake, retained routes stay parked with followers, terminal attachments and pending viewports intact, distinguish coordinator-driven sleep closure (`SessionOutcome::Power`) from idle exit, dispose stale sockets immediately on coalesced `Sleep -> Wake`, and reconnect once `power_coordinator` refreshes `HttpClient` and advances `wake_released`.
- **Input never waits for a route.** `Client::input` finds a ready route and hands the bytes to a separate input buffer with the route's generation. Up to 1 MiB waits in arrival order, including bytes in the writer, independently of the 32-command queue. Typing during a reconnect, past the input cap or across a reconnect is dropped and reported with `session/input-error`, never replayed into a different screen. A successful socket write releases that input's budget.
- **Resize bursts** keep one pending `viewport` per terminal on the route. A newer size replaces the pending one, and it becomes a request only when the writer has room and earlier outgoing messages have drained. `takeControl` and `attach` keep their ordinary request order. On reconnect, pending viewport sizes are saved into terminal configs before their unsent requests are discarded, so reattach uses the newest geometry. A pending viewport waits for earlier commands as well as queued messages, preserving attach and take-control order.
- **`Terminals`** (`terminal.rs`) keeps one stream per remote session on the route. It assembles the snapshot's chunks, checks that every `output` and `resized` continues the sequence (a gap fails the route, and the reconnect brings a fresh snapshot), and copies each frame into a bounded queue per listening pane, which, like a local terminal's, becomes a `Resync` past 1 MiB. It also keeps a replay of the frames since the snapshot, so a second pane or a returning tab attaches without asking the host again. On disconnect it keeps each open stream's snapshot, replay, parser state and last applied `seq`. After reconnecting (or switching routes, which drops the old channel before reattaching), it attaches every open stream with `ifFree` and, when the host advertises `terminalResume`, includes `resume: <seq>`. If the host replies `{"resumed": true}`, the stream continues from `seq + 1` with no `Resync`, no repaint and its scroll position preserved; if the host lacks `terminalResume` or falls back to `null` and a snapshot, the stream invalidates its replay and emits `Resync` as before.
- **The app** wraps each remote pane in a `RemoteTransport` (`runner-app/src/surfaces/remote_client/transport.rs`), a `Transport` whose first attach takes control and whose input, resize and take-back go to the client daemon's remote paths. The pane's mirror is a `runner-terminal` remote mirror, which holds a reprint burst and paints it once (§11).

## 10. The life of a keystroke

```mermaid
sequenceDiagram
    participant V as Client app: pane
    participant CD as Client runnerd: route
    participant S as Relay
    participant HL as Host runnerd: relay loop
    participant A as Host runnerd: channel task, adapter
    participant P as PTY
    V->>CD: input frame on the local socket
    CD->>CD: input message → end record → Noise seal
    CD->>S: binary WebSocket frame
    S->>HL: prefix channel 17, queue, write in turn
    HL->>A: unwrap, feed the channel's queue
    A->>P: open, decode; blocking pool: session check, input queue
    A-->>HL: result (null), sealed
    P-->>A: the shell echoes "l"
    A-->>HL: output, at once or within 5 ms, sealed
    HL-->>S: wrap with channel 17, send and flush
    S-->>CD: strip the number, queue, write
    CD-->>V: open, push to the pane's queue; grant credit
```

Hop by hop, with the code for each:

1. The pane's `RemoteTransport::input` sends an input frame to the client's `runnerd` over the local client-protocol socket. That connection's input worker (`daemon/server.rs`) reads frames in order on a blocking thread and calls `RemoteHandle::remote_input`.
2. `Client::input` and `Handle::input` hand the bytes to the route's 1 MiB input buffer. The route encodes an `input` message (JSON, base64 data, a fresh id), seals records in writer-queue order, and the writer sends the WebSocket frames. The loop keeps reading while a write waits.
3. The relay's client reader prefixes the channel number and queues the frame; the host connection's writer sends it when its turn comes (`relay/channels.go`, `enqueue` and `next`).
4. The host's remote loop (`remote/mod.rs`, `run`) reads the frame, strips the number and feeds the channel task's queue (`Channels::feed`).
5. The channel task (`channels.rs`, `serve`) opens the record and decodes the message, and the adapter's `request` runs `DaemonCore::input` on the blocking pool: it reads the session's row from SQLite, then `browser_input` puts the bytes in the session's input queue, which writes them to the PTY. The adapter queues a `result` with a null value, which the client drops, and the channel task grants credit for the input.
6. The PTY reader's output reaches the stream's subscriber, whose thread puts it in the stream's queue and wakes the channel task (`Stream::new`). `Adapter::next_paced` sends the `result` first, then the output in the terminal's turn (§7).
7. Each sealed frame goes to the remote loop as an `Event::Send` on a queue of 64 shared by every channel; the loop wraps it, sends it and flushes, one frame at a time, then reads or sends the next.
8. The relay copies it to the client's channel queue and socket. The client's route opens it, `Terminals::message` checks the sequence and pushes the output to each listening pane's queue, and the route grants credit for it. The first output after input on that terminal ends an echo sample, one per burst. The route keeps the median of its last five samples, reports it as `echo_ms` beside ping `ms` on the existing ping cadence in `remote/latency`, and logs both once a minute while samples exist. An echo alone emits no app event; hosts without `ping` report the echo through the log. Timing starts at input enqueue, so it includes a write stall; an output before the input is written cannot end the sample. The app keeps displaying only ping latency.
9. The client daemon passes the frame to the app over the local socket, as it does a local terminal's, and the pane's mirror parses and repaints.

## 11. Where the time goes

The delay between a keystroke and its echo is the whole path in §10, out and back. Almost all of it is the network; Runner's own work per keystroke is small and fixed, and the rest is queues that are empty unless something else is flowing.

### The network: two legs and one place

Over **Runner relay**, every byte crosses two TCP connections, client to relay and relay to host, so the round trip is the sum of both legs plus the relay's turn-taking. Two computers using the relay still meet at the one relay server, and every relay user's traffic goes through it. A lost packet on either leg holds every later byte on that connection until it is resent, and the host's one relay connection carries every relay client's channels, so a loss on the host's leg delays all of them. Over **Local network (LAN)** or **Tailscale**, the client connects directly to the host's `/runner/v1/channel` listener over a single TCP/WebSocket connection with no relay hop (and a 10-second idle Ping / 5-second Pong heartbeat bounding silent half-open drops at 15 seconds on the host as well as the client).

Nagle's algorithm is off at every hop, so a small frame is never held for a following one: `zed-reqwest`'s connector sets `TCP_NODELAY` by default (`ClientBuilder`, `nodelay: true`), and the upgraded connection keeps it; Go's `net` package sets it on every TCP connection; nginx's `tcp_nodelay` is on by default for proxied and upgraded connections.

The ping in §7 measures this path, with whatever is already in flight on it, but not what the host still has queued: a pong goes ahead of everything waiting there.

### Opening a route

Before the first screen, a route spends these round trips, each waiting for the last:

| Step | Round trips | Between |
| --- | --- | --- |
| `Client::route` resolves the computer (below) | 0 or 1 to the service | client and service |
| TCP, TLS and the WebSocket upgrade to `/relay/client` | 3 with TLS 1.3 | client and relay |
| Noise `IK`: `connect` and `accept` | 1 | client and host |
| `hello` and `welcome` | 1 | client and host |
| `attach`, then the snapshot: up to 1,000 lines of history in 32 KiB messages | 1 and the transfer | client and host |

A reconnect pays the same, without the route resolution, and reattaches every open terminal with `resume` when the host advertises `terminalResume`, skipping the snapshot transfer whenever the host still holds the gap within 256 KiB and 60 seconds (falling back to a full snapshot otherwise).

`Client::route` runs before companion requests, `attach`, take control and follow, and returns an existing route before resolving anything. Opening a route resolves the computer through the 5-second directory cache or the service over HTTPS, and loads the enrollment context and client keys once into memory. Reconnects reuse those cached secrets. Input and resize (`Client::input`, `queue_viewport`) use a ready route directly.

### Each keystroke

A keystroke costs one `input` message on the way out and, on the way back, a `result` and the echo's `output`, each its own sealed WebSocket frame; credit records return handled bytes in batches (§6), rather than adding one frame per message. On the host the input crosses to the blocking pool and back and reads one SQLite row (§10, step 5). The 5 ms window does not apply to the first output after a quiet terminal, which is what typing echo is.

### Under load: what can sit in front of an echo

These are empty while a terminal is quiet, and set the latency while it is not:

- **The credit window.** Up to 512 KiB of one channel's messages can be in flight: in socket buffers, in the relay's queue toward the client, and in the client's socket. An echo leaves behind them and arrives once they drain, so on a link whose slowest leg carries 4 Mbit/s, a full window is about a second of waiting. Host delivery pacing stops selecting new terminal messages once more than 128 KiB remains unacknowledged and its oldest frame reaches 500 ms. Credit resumes output while priority replies/pushes remain eligible. The 1 MiB resync bounds only output the host has not sent yet. The raw PTY-reader/terminal-model backlog is separate from these remote limits.
- **State pushes go first.** Results, errors and pushes are sent ahead of terminal output (§7). An unchanged overview is suppressed, including when only session status changes; a real overview change can still go before an echo.
- **One writer per socket.** The host’s separate writer batches ready frames from a bounded queue of 64 and flushes once, with separate 10-second deadlines for each feed and the final flush; the remote loop keeps reading input for every channel during a stalled write. The client’s separate writer takes sealed frames from a queue of eight while the route keeps reading and accepting commands. Both ends also enforce the 768 KiB in-flight frame-cost bound (§6).
- **The app holds reprints.** A remote mirror that receives 32 KiB within 100 ms, or a clear-scrollback, holds the output and paints it in one step after 80 ms of quiet, after 500 ms, or at 2 MiB held (`runner-terminal/src/terminal.rs`, `BurstHold`). Echo typed while a burst is held shows when the burst is released.

### Noticing a dead route

The client's route ends with `Remote route timed out` after 15 seconds without any received WebSocket message, taking the existing reconnect path. A host with `ping` receives a companion ping every 5 seconds. For older hosts, the client sends a WebSocket ping to the relay every 5 seconds instead; its pong covers the client's network leg. This liveness deadline is separate from latency: an unanswered companion ping still counts only as a 10,000 ms sample and never changes a route by itself. Tungstenite answers relay pings automatically; neither end sends a second explicit pong. The host flushes the automatic pong with its existing 10-second write limit. The relay drops a client socket after 60 seconds without traffic. On network, proxy or wake refreshes (`HttpClient::subscribe_refresh`), a connected client route also probes at once by queueing a WebSocket `Ping` (waiting for writer capacity if full instead of dropping the probe) and arming a 3-second `PROBE_TIMEOUT` deadline without extending an earlier deadline; any valid inbound non-close WebSocket frame clears that deadline alongside `last_received`, while expiry ends the route with `Remote route timed out` so generation invalidation and reconnect run in ~3 seconds. Client routes emit redacted lifecycle logs on connect failure, connected drop, reconnect backoff, sleep suspension and recovery. On `/relay/host`, every received WebSocket frame (`Text`, `Binary`, `Ping`, `Pong`) counts as liveness; after 10 seconds of silence while `Connected`, the host queues an outbound WebSocket `Ping` through its writer and allows 5 seconds for a frame back, bounding silent drops at 15 seconds ahead of the relay's 25-second ping and 60-second idle close. On system wake, wall-versus-monotonic suspend gaps or debounced OS network changes (`SCDynamicStore` and `IORegisterForSystemPower` on macOS, `NotifyIpInterfaceChange`/`NotifyUnicastIpAddressChange`/`NotifyRouteChange2` and power resume callbacks on Windows, nonblocking `NETLINK_ROUTE` on Linux), a `Connected` host probes at once with a `Ping` and a 3-second deadline, while a `Reconnecting` host resets stale backoff and connects immediately unless an unexpired server `Retry::After` cooldown is still active. On macOS, `SCDynamicStore` filters `changed_keys` to `State:/Network/Global/{IPv4,IPv6,Proxies}` and routable interface keys (`en*`, `pdp_ip*`, VPN `utun*` IPv4), ignoring ephemeral or background interfaces (`awdl*`, `llw*`, `ap*`, `anpi*`, `lo*`, `bridge*`, `gif*`, `stf*`, `XHC*`, `pktap*`, `feth*`, `vmenet*`, and non-IPv4 `utun*` churn) so background AirDrop/Continuity activity does not evict HTTP clients or trigger spurious 3-second probes.

On macOS, `IORegisterForSystemPower` also drives explicit sleep disconnect and DarkWake suppression (`remote/liveness.rs`, `remote/mod.rs`). Only `kIOMessageSystemWillSleep` enters the sleeping state and holds `IOAllowPowerChange` behind a single-owner `SleepAck`; `kIOMessageCanSystemSleep` acks immediately and `kIOMessageSystemWillNotSleep` is ignored without disturbing connections, and transient DarkWake wakes (`kIOMessageSystemWillPowerOn` without `kIOMessageSystemHasPoweredOn`) stay suppressed. If `runnerd` starts during DarkWake, `IOPMrootDomain`'s `"System Capabilities"` graphics bit (`0x02`) seeds `SleepOrigin::StartupDarkWake` with a generation-checked 500 ms re-read plus manual-command recheck (`Retry`, `Start`, unpause) so awake headless Macs, display-only sleep and lid-closed active clamshell mode stay connected. On `WillSleep`, `Signal` publishes an immutable `PowerSnapshot` (`sleeping`, monotonic `generation`, `last_sleep_gen`, and a single receipt-based 1.2-second close deadline), clears pending probe bursts, and suppresses `SCDynamicStore` and clock-jump probes while sleeping. An independent `power_coordinator` task closes `/relay/host` (preempting its 64-item writer queue via `HostSleepGate`, independently of blocked persistence such as `SaveTrust`, `preparation` or `SignOut`) and all active client routes and in-flight `Client::pair()` sockets in parallel with priority `Close(CloseCode::Away)` before completing `SleepAck` (guarded by an independent 2.0-second GCD `dispatch_after_f` fallback so `IOAllowPowerChange` is guaranteed once and always before `IOServiceClose`). On `kIOMessageSystemHasPoweredOn` (full wake), `power_coordinator` refreshes the shared `HttpClient` once and publishes a monotonic `wake_released` generation; host and client enforce the universal dial fence `!snap.sleeping && wake_released >= snap.generation` and reconcile coalesced `Sleep -> Wake` cycles via `last_sleep_gen`, while the desktop app's `RemoteClientModel::load` treats a sleep-suspended `remote_overview` after a successful `remote_follow` as `Reconnecting` rather than `Unreachable`.

### The numbers in one place

| Constant | Value | Code |
| --- | --- | --- |
| Pairing window TTL, max failures | 300 s; 5 failed confirmations burn the window | `remote/pairing_window.rs`, `PAIRING_WINDOW_TTL`, `MAX_PAIRING_FAILURES` |
| Output merge window | 5 ms after the last `output` | `companion/mod.rs`, `OUTPUT_WINDOW` |
| Overview push | at most every 250 ms | `companion/mod.rs`, `Adapter::changed` |
| Terminal chunk | 32 KiB | `companion/mod.rs`, `TERMINAL_CHUNK_SIZE` |
| Message cap | 1 MiB | `companion/mod.rs`, `MAX_MESSAGE_SIZE` |
| Initial payload credit, grant threshold | 512 KiB; 64 KiB of payload or handled frame cost | `channel/mod.rs`, `records.rs` |
| In-flight data-frame budget | 768 KiB, frame length plus 64 bytes per frame | `channel/mod.rs`, `MAX_IN_FLIGHT` |
| Host terminal pacing | >128 KiB unacknowledged and oldest frame ≥500 ms | `channel/mod.rs`, `PACING_WINDOW`, `PACING_DELAY`; `records.rs`, `output_paced` |
| Host writer queue, write deadline | 64 items (20 reserved for control), 10 s per feed/flush | `remote/mod.rs`, `WRITER_CAPACITY`, `Relay` |
| Pending resize | newest viewport per terminal | `remote/client/route.rs`, `Handle::viewport` |
| Terminal queue before resync | 1 MiB, host and client | `companion/mod.rs`, `Queue::push`; `remote/client/terminal.rs` |
| Terminal resume buffer, linger TTL | 256 KiB per stream; 60 s after channel drop | `companion/linger.rs`, `RESUME_BUFFER_SIZE`, `LINGER_TIMEOUT` |
| Relay queue per channel and direction | 1 MiB | `relay/channels.go`, `maxQueuedBytes` |
| Ping interval, timeout, samples | 5 s, 10 s, median of 3 | `remote/client/route.rs` |
| Route command queue, writer queue | 32 commands, 8 sealed frames | `route.rs`, `spawn`, `WRITER_CAPACITY` |
| Route input buffer | 1 MiB, through the socket write | `route.rs`, `companion::MAX_MESSAGE_SIZE` |
| Client route liveness | 15 s after any received WebSocket message; 3 s probe on wake/network/proxy refresh | `route.rs`, `ROUTE_TIMEOUT`, `PROBE_TIMEOUT` |
| Echo reading, log interval | median of 5 bursts, 60 s | `route.rs`, `Echo`, `run` |
| Computer list cache | 5 s (60 s after `resource_exhausted`) | `remote/client/mod.rs`, `computers` |
| Idle route close | 60 s | `route.rs`, `run` |
| Client reconnect | random 0.5–1, 1–2, 2–4, 4–8, 8–16, then 15–30 s; `Retry-After` unchanged | `route.rs`, `run` |
| Host reconnect after a relay restart | random 1–10 s | `remote/machine.rs` |
| Host relay liveness | 10 s idle before `Ping`, 5 s pong deadline (15 s total); 3 s probe on wake/network change (300 ms debounce; filtered macOS `SCDynamicStore` keys) | `remote/machine.rs`, `remote/liveness.rs` |
| macOS sleep close, ack fallback, startup DarkWake re-read | 1.2 s receipt-based close budget; 2.0 s GCD `IOAllowPowerChange` fallback; 500 ms startup re-read | `remote/liveness.rs`, `SLEEP_CLOSE_BUDGET`, `SLEEP_ACK_TIMEOUT`, `STARTUP_DARK_WAKE_RECHECK_DELAY` |
| Relay ping, idle | 25 s, 60 s | `relay/host.go`, `DefaultTiming` |
| Direct listener port, handshake timeout, per-IP caps, rebind debounce, Tailscale CLI probe timeout | `41920`, 10 s, 8 open / 2 handshaking, 500 ms, 1.5 s | `remote/direct_listener.rs`, `DIRECT_HANDSHAKE_TIMEOUT`, `MAX_OPEN_PER_IP`, `MAX_HANDSHAKING_PER_IP`, `TAILSCALE_CLI_TIMEOUT` |
| Client direct dial timeouts, shared head-start, higher-route probe schedule | 2 s LAN / 3 s Tailscale; 500 ms shared direct head-start; 30 s, 60 s, 120 s (and immediate on network/policy change) | `remote/client/route.rs`, `DIRECT_LAN_TIMEOUT`, `DIRECT_TAILSCALE_TIMEOUT`, `DIRECT_RELAY_HEAD_START`, `HIGHER_ROUTE_PROBE_BACKOFF` |
| Remote reprint hold | 32 KiB in 100 ms; release after 80 ms quiet, 500 ms or 2 MiB | `runner-terminal/src/terminal.rs` |

## 12. What the relay can and cannot do

It **can** see that a channel exists, its sizes and its timing; drop, delay or close it; refuse to route; and forge or drop a `reject`, which travels in the clear. A client only shows a reject, and pairing again after a forged `unknownDevice` costs nothing beyond opening a fresh pairing link.

It **cannot** read a message, learn the pairing secret, test guesses offline, pose as a paired host to a client that has pinned its key, or pose as a client to a host without that client's key. An attacker who intercepts a pairing gets at most one guess per attempt while a window is open, and five failures burn the window.

It also ships no code into either end. Both are Runner, installed from Runner's signed releases, which is why the client is not a browser: a page the service sends is code the service can change, and a compromised service could have served one that steals the pairing link or types into a paired terminal. What is left is the ordinary trust in the Runner build you installed. The spec's Clients are Runner apps and Client trust sections have the full model.

## Reading path

1. `crates/runner-core/src/companion/channel/mod.rs`: frame kinds, rejects, limits, `wrap` and `unwrap`. Short, and it names everything else.
2. `crates/runner-core/src/remote/pairing_uri.rs`, `channel/cpace.rs`, then `channel/handshake.rs`: the `runner://pair` URI and QR matrix, the CPace exchange and both Noise patterns, from both ends.
3. `channel/records.rs`: records and credit.
4. `channel/tests.rs` with `channel/vectors/channel.json`: a complete pairing, connect, wrong PIN and record sequence, byte for byte.
5. `crates/runner-daemon/src/remote/mod.rs`, `run`, from `ChannelOpen`: where `/relay/host`'s frames reach the channels and where every outgoing frame is written.
6. `remote/direct_config.rs`, `remote/direct_listener.rs`, and `remote/channels.rs`: `ChannelSink`, private IPv4 and Tailscale tunnel filtering, Tailscale CLI probe, pre-Noise gates, `Channels::open` / `open_direct`, `authorize` and `serve`.
7. `crates/runner-daemon/src/companion/mod.rs` and `core.rs`: the adapter.
8. `session/manager/terminal.rs` and `output.rs`: the controller.
9. `remote/client/mod.rs`, then `route.rs` and `terminal.rs`: the client's routes and terminals.
10. `crates/runner-app/src/surfaces/remote_client/transport.rs` and `crates/runner-terminal/src/terminal.rs`, `BurstHold`: the app's end.
11. In `runner-server`, `backend/app/relay/host.go`, `client.go` and `channels.go`: the relay's sockets, queues and timings.

## Background reading

- [The Noise Protocol Framework](https://noiseprotocol.org/noise.html): read §7, handshake patterns, for the `→ e, es, s, ss` notation, and §9 for PSK modes. Then the `XX` and `IK` patterns read as one line each.
- [Noise Explorer](https://noiseexplorer.com/patterns/): each pattern drawn as a diagram, with what every message proves.
- [CPace, draft-irtf-cfrg-cpace-21](https://datatracker.ietf.org/doc/draft-irtf-cfrg-cpace/): §§3–6 for the protocol; appendix B.3 holds the ristretto255 vectors `cpace-b3.json` copies.
- [Ristretto](https://ristretto.group/): why ristretto255 rather than raw Curve25519 points for hashing to a group.
- [Mosh: An Interactive Remote Shell for Mobile Clients](https://mosh.org/mosh-paper.pdf): why a byte stream under a large window makes typing wait behind output, and how sending the current screen instead of every intermediate one avoids it. The resync in §6 is a coarse form of the same idea.
