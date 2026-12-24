# Explain why pairing is unavailable and simplify incoming routes

In [#1793](https://github.com/yicheng47/runner/issues/1793), **Settings → Remote access** disables **Pair a device** without explaining how to enable it. The empty map offers a clue that disappears as soon as there are devices on the map. A computer can still have outgoing connections with all incoming routes off.

## Approved design

Use `runner/desktop/specs/1793-pair-device-routes.pen` in `yeelinks_design` at `a4c94ce`. On **Pairing guidance**, use option 01 under the button. The right-hand **Switch** column of `QYJmu` supplies the route tile states.

| Frame | State | Expected result |
| --- | --- | --- |
| `x13NRG` | Both direct routes off, relay signed out or paused, empty map | Keep **Pair a device** disabled. Right-align “Turn on a route below to pair.” immediately under it. The disabled **Pair a phone or Mac** slot says “QR code or one-time link”. |
| `I1FKV` | All incoming routes off, outgoing connection active | Keep the same hint visible alongside the existing peer summary, map and fingerprint copy action. |
| `zuHEt` | Local network listening | Remove the hint and enable pairing when idle. Opening the existing five-minute QR and link dialog requires an explicit pairing action. |

Keep the hint visible without hover or focus whenever all incoming routes are off. Restore it when the last route is turned off. Do not add a tooltip, route picker, automatic pairing, or a second setup instruction in the empty slot.

Preserve the pairing eligibility and busy guard in `topology.rs`. A listening direct route or signed-in, unpaused relay qualifies. Derive the all-off explanation separately. A busy operation alone must never show it. An enabled listener that is waiting, unavailable or blocked stays switched on and explains the problem in its own tile. Preserve existing pairing-window cleanup on listener loss and refresh on route or port changes.

## Incoming controls

- Give **Local network** and **Tailscale** a standard Runner switch in the top right. Reuse the shared toggle, keyboard behavior and existing listener actions in `routes.rs`. Each switch controls only its own listener in both directions.
- When off, show “Devices on the same Wi-Fi or Ethernet” or “Devices on the same Tailscale network”. When listening, put **Listening ▾** below the title with the current address and port on the right. Keep details, port configuration and address copying accessible.
- Keep recovery actions beside the affected status. A port conflict shows “Port 41920 in use” with the actual port and **Change port**. Users can still switch the listener off. Preserve network, Tailscale and firewall guidance.
- Give **Runner relay** a small **Sign in** button when signed out. Preserve **Private beta**, enrollment, signed-in pause and resume, account and PIN behavior.

Keep the change within the desktop settings UI. Preserve outgoing route order, saved computer settings, daemon behavior and the protocol. Localize the UI in English and Simplified Chinese. Update the [English](../guide/guides/remote-access.md) and [Chinese](../guide/zh-CN/guides/remote-access.md) guides to explain the prerequisite, switches and details menu.

## Verification

Extend the remote settings tests in `crates/runner-app/src/surfaces/settings/remote/tests.rs`. Cover empty and populated maps, outbound-only, busy-only, relay signed out, paused and available, enabled but unavailable direct listeners, first and last route transitions, independent switch actions, details and sign-in. Preserve the pairing dialog regression checks. Run `cargo test --locked -p runner-app`, `make clippy`, `make fmt-check`, `python3 script/check-guide-translations.py` and `git diff --check`. Apply the repository's stress rule to tests waiting on real background work.

QA uses the reviewed candidate, the QA lock and the [same-Mac two-host development fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). Exercise the affected parts of [REMOTE-ROUTE-02 and REMOTE-PAIR-10](../tests/regression/remote.md).

1. Compare all three approved states, including a live outbound connection with incoming routes off. Check narrow and wide layouts, light and dark themes, English and Simplified Chinese for clipping, duplicate hints and loss of host or peer information.
2. Use mouse and keyboard on each direct switch. Verify independent changes, details and copy, a degraded state such as a port conflict with recovery, and the relay sign-in action. Check the signed-in pause and resume transition to distinguish relay availability from direct routes.
3. Starting signed out with all routes off, enable LAN. Check that listening removes the hint without opening a dialog. Explicitly pair, verify the QR and link, close the dialog and disable the last route. Confirm the hint returns and pairing is disabled.

Record the candidate, per-check evidence, failures or gaps and cleanup in `docs/tests/runs/1793-pair-device-routes-mac.md`. Keep live pairing links and QR codes out of published evidence.
