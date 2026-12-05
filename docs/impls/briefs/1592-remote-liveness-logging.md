# #1592 — Remote liveness filtering, client recovery, and drop logging

## 1. Starting point

- **Issue:** [yicheng47/runner#1592](https://github.com/yicheng47/runner/issues/1592) (`bug`, `P1`, milestone `0.21`)
- **Branch / Worktree:** `fix/1592-remote-liveness-logging` at `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1592-remote-liveness-logging`
- **Base:** `origin/main` at `7f584980`

Work only in this worktree with its own Cargo `target/` (no shared `CARGO_TARGET_DIR`); root checkout stays on `main`. Active sibling worktrees exist for `#1590`, `#1518` (`.worktrees/fix-1518-macos-darkwake-remote`), and `preview` — treat them as separate machines. `#1518` is concurrently touching `remote/` for macOS sleep/DarkWake; do not inspect or assume unmerged `#1518` code, and keep this diff cleanly scoped to `#1592`.

## 2. Problem and outcome

Three gaps in `runnerd`'s remote liveness and client route handling cause noisy macOS probes, slow client recovery on wake/network switches, and missing client-route drop logs:

1. **Noisy macOS `SCDynamicStore` interface watch:** `register_store` watches `State:/Network/Interface/[^/]+/{Link,IPv4,IPv6}` globally and `on_store_change` ignores `changed_keys`, firing `Trigger::fire` unconditionally. Background interfaces (`awdl0`, `llw0`, system virtual interfaces) trigger `Wake::Probe` 62–92×/day, calling `HttpClient::refresh()` and arming the 3 s host `PROBE_TIMEOUT_SECS` where brief hiccups drop the host relay connection.
2. **Connected client routes ignore refreshes:** `route::run` awaits `wait_for_refresh(&mut network)` only during reconnect backoff, not inside the connected `select!` loop, so wake or Wi-Fi/proxy switches wait up to the full 15 s `ROUTE_TIMEOUT`.
3. **Missing client-route drop/reconnect logs:** `route.rs` logs only the 60 s latency summary, never connect failures, drops, close reasons, or reconnect backoff.

**Outcome:** macOS `SCDynamicStore` triggers only on real network/proxy/routable-interface changes; connected client routes probe promptly on refresh (3 s deadline) without dropping healthy sockets; client route failures, drops, and reconnects emit structured, redacted logs; zero wire/protocol changes.

## 3. Read first

- `crates/runner-daemon/src/remote/liveness.rs` (`STORE_KEYS`, `register_store`, `on_store_change`, `Watcher`)
- `crates/runner-daemon/src/remote/mod.rs` (`Wake::Probe`, `remote::redact` logging)
- `crates/runner-daemon/src/remote/machine.rs` (`PROBE_TIMEOUT_SECS`, `Input::Probe`)
- `crates/runner-daemon/src/remote/transport.rs` (`HttpClient::refresh`, `subscribe_refresh`, `invalidate_generation`)
- `crates/runner-daemon/src/remote/client/route.rs` (`ROUTE_TIMEOUT`, `Writer`, `wait_for_refresh`, `run`)
- `docs/tech/remote-control.md` (§11 "Noticing a dead route" and "The numbers in one place")
- `docs/guide/guides/remote-access.md` and `docs/guide/zh-CN/guides/remote-access.md` (15 s reconnect sentence)

## 4. Deliverables and boundaries

1. **Filter macOS `SCDynamicStore` notifications (`liveness.rs`):** Parse `changed_keys` (`CFArrayRef` of `CFStringRef`) safely in `on_store_change` through a pure, unit-testable Rust filter helper. Always accept `State:/Network/Global/{IPv4,IPv6,Proxies}`. For `State:/Network/Interface/<iface>/<kind>`, ignore ephemeral/non-routable/background macOS interfaces (`awdl*`, `llw*`, `ap*`, `anpi*`, `lo*`, `bridge*`, `gif*`, `stf*`, `XHC*`, `pktap*`, `feth*`, `vmenet*`, and non-routable system `utun*` IPv6 link-local churn where appropriate) while preserving real Wi-Fi/Ethernet (`en*`), cellular (`pdp_ip*`), VPN IPv4/global-route, and proxy changes. Handle null/unreadable CF values safely (no UB/panics) and keep Windows/Linux `#[cfg]` builds clean.
2. **Probe connected client routes on refresh (`client/route.rs`):** Await `wait_for_refresh(&mut network)` inside the connected `select!` loop (call `network.borrow_and_update()` once connected so pre-connect refreshes do not self-probe). On refresh, do not drop healthy sockets blindly: send an immediate WebSocket `Message::Ping` (handling `writer_full` without losing the probe) and arm a 3 s `PROBE_TIMEOUT` without extending an earlier armed deadline. Clear the probe deadline on any valid inbound non-close WebSocket frame (`Pong`, `Binary`, etc.) alongside `last_received`. On expiry, end with `RouteError::transport("Remote route timed out")` so generation invalidation and reconnect run in ~3 s instead of 15 s. Ensure a closed `network` watch cannot spin.
3. **Redacted client-route lifecycle logging (`client/route.rs`):** Log redacted (`runner_core::remote::redact`) entries on connect failure, connected route drop (close code / timeout / transport reason), reconnect backoff (computer id, redacted error, attempt, retry delay), and route recovery after reconnect. Never log tokens, credentials, raw URLs/query strings, or terminal payloads.
4. **Docs:** Update `docs/tech/remote-control.md` (§11) for macOS interface filtering and 3 s client refresh probing, and update the 15 s reconnect sentence in `docs/guide/guides/remote-access.md` and `docs/guide/zh-CN/guides/remote-access.md`.
5. **Non-goals:** No sleep close/DarkWake suppression (`#1518`). No wire/protocol changes (`#1263`). No UI changes.

## 5. Validation and handoffs

- **`@coder`:** Add deterministic tests in `liveness.rs` (key filter matrix + macOS `CFArray`/`CFString` helper) and `route.rs` (refresh probes and preserves healthy route on frame/pong; dead socket times out in ~3 s for both `answers_ping` and `!answers_ping`; `writer_full` probe path; redacted drop/reconnect log formatting with secret canary). Run `cargo test -p runner-daemon remote`, loop new/changed async timing tests with `cargo nextest run -p runner-daemon --stress-count 20 -E '<filter>'` (state filter and count), run `make verify`, and `git diff --check`.
- **`@reviewer`:** Audit CoreFoundation FFI safety (`CFArrayGetCount`/`CFArrayGetValueAtIndex`, UTF-8 decoding, nulls, ownership), `route.rs` probe state machine (no busy loop, no false drops, `writer_full`, `invalidate_generation`), log redaction, cross-platform `#[cfg]` builds, race-free tests, and docs. Iterate until `NO REMAINING MUST-FIX ISSUES`, add `reviewed` on the PR naming the exact head SHA, and hand off the reviewed candidate and checks to `@qa`.
- **`@qa`:** Acquire `script/qa-lock acquire --timeout 540` before wrapping/launching the dev app and release with `script/qa-lock release` after teardown; preserve pre-existing dev user sessions and archive only QA's sessions. Run selected checks on the reviewed candidate using the same-Mac two-host relay fixture (`docs/tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos`):
  1. **macOS steady-state & noise check** (deliverable 1): both instances stay connected over hosted relay with no spurious `"network or proxy change detected"` spam in `runnerd.log`.
  2. **Remote terminal + interruption recovery & redaction** (deliverables 2–3, `REMOTE-WIN-01`/`REMOTE-TERM-01` subset): open a remote terminal, verify I/O, interrupt and restore connectivity, verify recovery and redacted drop/reconnect entries in `runnerd.log` with zero leaked URLs/tokens/credentials.
  3. **Clean daemon teardown** (deliverable 1): stop the dev daemon cleanly with no watcher crash/hang.
  Record evidence in `docs/tests/runs/1592-remote-liveness-logging-mac.md` and the PR body; keep `needs-live-test` if machine-wide Wi-Fi/proxy toggles or Windows/Linux native checks remain untested, stating gaps honestly.

## 6. Authorization

Jason approved a `neon trio` (`coder`, `reviewer`, `qa`, 3 agents) for `#1592`. Authorized to commit and push `fix/1592-remote-liveness-logging` (folding this brief into the implementation commit before final push), open a non-draft PR against `main` with `Fixes #1592` and `risk-medium` (plus `reviewed` by `@reviewer` on the final head SHA and `needs-live-test` if any required check remains untested), and drive CI green on all platforms. Do not merge.
