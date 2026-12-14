# Remote control — the 0.22 program

The big picture of remote control's next steps, in one place. [plan.md](plan.md) has the detail of each step. The umbrella issue [#1611](https://github.com/yicheng47/runner/issues/1611) tracks the steps, and each step's issue holds its scope and state. How the channel works today is in the [remote control note](../../tech/remote-control.md); the first program, the hosted relay that shipped in 0.18, is [archived](../archive/836-web-remote-control/README.md).

## Goal

Remote control works from anywhere and feels fast — over same-Wi-Fi LAN with zero setup, peer-to-peer over Tailscale across networks, and through Runner's hosted relay as a fallback, without lag on slow mobile links.

## The steps, in order

| Step | What the user gets | Issue | State (2026-12-14) |
| --- | --- | --- | --- |
| 1. Smooth reconnects | A dropped connection, or a switch between direct routes and the relay, keeps each terminal's contents and scroll position | [#1263](https://github.com/yicheng47/runner/issues/1263) (terminal resume); iPhone: [runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66) | Shipped on `main`: desktop in [#1645](https://github.com/yicheng47/runner/pull/1645) (2026-12-10), iPhone `#66` closed 2026-12-14 |
| 2a. Direct core + Local network (LAN) | Two devices on the same Wi-Fi connect directly with no account, no VPN, and zero PINs (works alongside iOS proxy apps); ships in **0.22.0** | [#1640](https://github.com/yicheng47/runner/issues/1640), [#1041](https://github.com/yicheng47/runner/issues/1041); iPhone: [runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111) | Landed on `main` 2026-12-14 in umbrella [#1682](https://github.com/yicheng47/runner/pull/1682): PRs A–E ([#1676](https://github.com/yicheng47/runner/pull/1676), [#1681](https://github.com/yicheng47/runner/pull/1681), [#1684](https://github.com/yicheng47/runner/pull/1684), [#1690](https://github.com/yicheng47/runner/pull/1690), [#1692](https://github.com/yicheng47/runner/pull/1692)) and the umbrella review fixes ([#1696](https://github.com/yicheng47/runner/pull/1696)); iPhone runner-ios #127–#131 |
| 2b. Direct over Tailscale | Devices connect straight over OS Tailscale across networks, coexisting with LAN and Runner relay under one 3-route priority order; ships in **0.22.0** | [#954](https://github.com/yicheng47/runner/issues/954); iPhone: [runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111) | Landed on `main` 2026-12-14 in [#1702](https://github.com/yicheng47/runner/pull/1702); iPhone runner-ios #132–#133, `#111` closed |
| 3. Instant typing | What you type shows at once on a slow network, and is corrected if the remote side disagrees | [#1639](https://github.com/yicheng47/runner/issues/1639) | Needs design; next |
| 4. Remote polish | One take-control screen, worktrees on a remote computer, remote missions from the CLI, phone notifications | [#1563](https://github.com/yicheng47/runner/issues/1563), [#1414](https://github.com/yicheng47/runner/issues/1414), [#1537](https://github.com/yicheng47/runner/issues/1537), [#1245](https://github.com/yicheng47/runner/issues/1245); small: [#1265](https://github.com/yicheng47/runner/issues/1265), [#1575](https://github.com/yicheng47/runner/issues/1575) | 0.22.x |
| 5. SSH hosts | Sessions on other machines inside local chats and missions | [#808](https://github.com/yicheng47/runner/issues/808), after [#795](https://github.com/yicheng47/runner/issues/795) and [#818](https://github.com/yicheng47/runner/issues/818) | Last; does not hold 0.22.0 |

Later, in the backlog: the lean data path ([#1641](https://github.com/yicheng47/runner/issues/1641)) and measuring slow keystrokes ([#1638](https://github.com/yicheng47/runner/issues/1638)), a diagnostic for rare multi-second typing stalls. ([#1593](https://github.com/yicheng47/runner/issues/1593) closed as fixed by `#1594` in `0.21.2`.)

## Decided

- **The client is Runner** on another computer or the iPhone, never a browser (Jason, 2026-10-21).
- **Tailscale is not embedded.** People run Tailscale on the OS and `runnerd` listens on its address, so official Tailscale, Headscale, custom DERP relays and phone proxy apps all work (Jason, 2026-11-28).
- **One identity per computer, coexisting routes.** Local network (LAN), Tailscale, and Runner relay share one host X25519 key, one fingerprint, and one `remote-trust.json`: pair once, valid on every route, one entry per computer (2026-12-08, 2026-12-09).
- **LAN + Tailscale together in Step 2, built LAN-first (2a → 2b).** With zero-PIN 128-bit CPace pairing and closed-by-default listener gates, LAN has no PIN-guessing exposure and directly solves iOS's single-VPN conflict with mainland China proxy apps (Surge/Shadowrocket/Stash) on same Wi-Fi. Building LAN + direct core first (2a) also makes live QA immediately runnable with zero VPN/account, followed cleanly by Tailscale binding and MagicDNS (2b) on the exact same listener (Jason, 2026-12-11).
- **Zero static PIN on all routes.** New pairings use a 5-minute single-use host pairing window (**Pair a device** in Settings or `runner remote pair` over SSH) emitting a QR code and `runner://pair?v=1&...` link carrying all enabled routes and a 128-bit one-time CPace secret. Existing paired devices keep authenticating over Noise `IK` without re-pairing and auto-learn direct endpoints from authenticated `Welcome` (Jason, 2026-12-11).
- **3-route Priority chain + Toggle-and-Order per-computer routing.** Global default order `1 Local network → 2 Tailscale → 3 Runner relay` is reordered by dragging chips; per-computer overrides on desktop (`⋯ → Routes`) and iOS (`Computer Detail → ROUTES`) use `Use default order` plus draggable chips and per-route ON/OFF toggles, with automatic failover and return probing using `#1263` `terminalResume` (Jason, 2026-12-11).
- **Desktop Settings navigation (`Nav A`) & telemetry.** Separate **Remote access** into a **`Remote`** sidebar group (future home of `SSH hosts`) and move **Account** under **`System`**; report allowlisted `meta.remote_routes_enabled` and `meta.remote_routes_used_7d` in the anonymous install heartbeat (Jason, 2026-12-10, 2026-12-11).
- **Only terminal resume went before Step 2.** `earlyHello` is dropped, and `quietInput` / `rawTerminal` moved to [#1641](https://github.com/yicheng47/runner/issues/1641) (Jason, 2026-12-09).
- **The relay outside mainland China** is not revisited in 0.22: no region detection, and the relay stays as it is today (Jason, 2026-12-09).
- **Measuring slow keystrokes is not a step** (Jason, 2026-12-09); it stays in the backlog as a diagnostic ([#1638](https://github.com/yicheng47/runner/issues/1638)).

## Open

- **SSH as a remote-control route.** Recommended: no. SSH stays step 5, and `ssh -L` with an address entered by hand already reaches a server.
- **Phone notifications without an account.** Recommended: none in 0.22, since notifications go through Runner's server; Settings says so.

## Next

- **Release 0.22.0.** Steps 1 and 2 are on `main` for desktop and iPhone, and the release ships together with the matching runner-ios TestFlight build. Two things are still open before it:
  - Live checks have run on macOS only, on the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) (records `1640-*-mac.md`, `954-tailscale-route-mac.md` and `1708-remote-route-clarity-and-hints-mac.md` in [docs/tests/runs](../../tests/runs/)). A physical two-machine Tailscale pair across networks and Windows and Linux hosts (listener binding, the firewall hints) are unverified.
  - The `remote_routes_*` heartbeat allowlist is not yet in `yicheng47/runner-web` (`validateMeta()` in `worker/heartbeat.ts`, checked 2026-12-14). Unknown keys are dropped, so heartbeats still arrive, but route telemetry is lost until it lands.
- **Follow-ups since landing:** route clarity ([#1708](https://github.com/yicheng47/runner/issues/1708), [#1709](https://github.com/yicheng47/runner/pull/1709)) and online computers first in the pickers ([#1673](https://github.com/yicheng47/runner/issues/1673), [#1706](https://github.com/yicheng47/runner/pull/1706)) merged on 2026-12-14. Open: the terminal keeping the iPhone's size ([#1679](https://github.com/yicheng47/runner/issues/1679), P1), an offline host doing nothing when clicked ([#1646](https://github.com/yicheng47/runner/issues/1646)), no Windows notification when a task finishes on a remote computer ([#1704](https://github.com/yicheng47/runner/issues/1704)), and the iPhone showing when a computer turned remote access off ([runner-ios#120](https://github.com/yicheng47/runner-ios/issues/120)).
- **Step 3 (instant typing, [#1639](https://github.com/yicheng47/runner/issues/1639))** is the next feature; it needs design first.
