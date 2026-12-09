# Remote control — the 0.22 program

The big picture of remote control's next steps, in one place. [plan.md](plan.md) has the detail of each step. The umbrella issue [#1611](https://github.com/yicheng47/runner/issues/1611) tracks the steps, and each step's issue holds its scope and state. How the channel works today is in the [remote control note](../../tech/remote-control.md); the first program, the hosted relay that shipped in 0.18, is [archived](../archive/836-web-remote-control/README.md).

## Goal

Remote control works from anywhere and feels fast. Today its only route is Runner's invite-only hosted relay, run for mainland China, and typing lags on a slow network such as a phone hotspot.

## The steps, in order

| Step | What the user gets | Issue | State (2026-12-09) |
| --- | --- | --- | --- |
| 1. Smooth reconnects | A dropped connection, or a switch between Tailscale and the relay, keeps each terminal's contents and scroll position | [#1263](https://github.com/yicheng47/runner/issues/1263) (terminal resume); iPhone: [runner-ios#66](https://github.com/yicheng47/runner-ios/issues/66) | Specced in [1263](../../features/1263-remote-route-hardening.md); ready to build |
| 2. Direct over Tailscale | Two computers connect straight to each other over Tailscale, with no relay and no account; ships as **0.22.0** | [#954](https://github.com/yicheng47/runner/issues/954), with [#1593](https://github.com/yicheng47/runner/issues/1593); iPhone: [runner-ios#111](https://github.com/yicheng47/runner-ios/issues/111) | Needs design and spec |
| 3. Instant typing | What you type shows at once on a slow network, and is corrected if the remote side disagrees | [#1639](https://github.com/yicheng47/runner/issues/1639) | Needs design |
| 4. Remote polish | One take-control screen, worktrees on a remote computer, remote missions from the CLI, phone notifications | [#1563](https://github.com/yicheng47/runner/issues/1563), [#1414](https://github.com/yicheng47/runner/issues/1414), [#1537](https://github.com/yicheng47/runner/issues/1537), [#1245](https://github.com/yicheng47/runner/issues/1245); small: [#1265](https://github.com/yicheng47/runner/issues/1265), [#1575](https://github.com/yicheng47/runner/issues/1575) | 0.22.x |
| 5. SSH hosts | Sessions on other machines inside local chats and missions | [#808](https://github.com/yicheng47/runner/issues/808), after [#795](https://github.com/yicheng47/runner/issues/795) and [#818](https://github.com/yicheng47/runner/issues/818) | Last; does not hold 0.22.0 |

Later, in the backlog: same Wi-Fi for direct connections ([#1640](https://github.com/yicheng47/runner/issues/1640)), the lean data path ([#1641](https://github.com/yicheng47/runner/issues/1641)), and measuring slow keystrokes ([#1638](https://github.com/yicheng47/runner/issues/1638)), a diagnostic for the rare multi-second typing stalls.

## Decided

- **The client is Runner** on another computer or the iPhone, never a browser (Jason, 2026-10-21).
- **Tailscale is not embedded.** People run Tailscale on the OS and `runnerd` listens on its address, so official Tailscale, Headscale, custom DERP relays and phone proxy apps all work (Jason, 2026-11-28).
- **One identity per computer.** A computer has one key, one PIN and one list of paired devices whichever route reaches it: pair once, and it appears once (2026-12-08).
- **Tailscale only in the first stage.** An "Also allow same Wi-Fi" option comes later on the same listener ([#1640](https://github.com/yicheng47/runner/issues/1640)); it helps only people without Tailscale, since Tailscale already connects two computers on one Wi-Fi directly (Jason, 2026-12-09).
- **Only terminal resume goes before Tailscale.** The faster first connect (`earlyHello`) is dropped: it saved about 30 ms per connect for the riskiest handshake change. The two bandwidth changes, `quietInput` and `rawTerminal`, moved to [#1641](https://github.com/yicheng47/runner/issues/1641), and `quietInput` waits for instant typing's design (Jason, 2026-12-09).
- **The relay outside mainland China** is not revisited in 0.22: no region detection, and the relay stays as it is today (Jason, 2026-12-09).
- **Measuring slow keystrokes is not a step** (Jason, 2026-12-09). Instant typing turns on from the echo reading the app already receives, and the measurement could not show its effect anyway; it stays in the backlog as a diagnostic ([#1638](https://github.com/yicheng47/runner/issues/1638)).

## Open

Each has a recommendation. The first two are settled before step 2's design.

- **Pairing link.** Recommended: the QR code and `runner://pair` link carry the address, the computer's fingerprint and a one-time code that works only while pairing is open on the host; typing an address by hand uses the PIN.
- **Switching routes.** Recommended: fully automatic, with a small badge showing the route in use and an address that can be entered by hand; no list of routes to reorder.
- **SSH as a remote-control route.** Recommended: no. SSH stays step 5, and `ssh -L` with an address entered by hand already reaches a server.
- **Phone notifications without an account.** Recommended: none in 0.22, since notifications go through Runner's server; Settings says so.

## Next

- Step 1 with its crew, confirmed at the mission's start.
- Step 2's design and spec, in their own session: Pencil frames in `runner/desktop/specs/954-<slug>.pen` in the design repo, and `docs/features/954-<slug>.md` on the feature's branch.
