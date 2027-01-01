# 1744 — Distinguish incoming pairing keys before revoking access

[Issue #1744](https://github.com/yicheng47/runner/issues/1744) · Desktop only · [Existing identity and revocation behavior](https://github.com/yicheng47/runner/pull/1926)

After **Forget** and a fresh pairing, a host can list two offline devices with the same name and last-seen time. The owner needs to identify the older key before revoking it.

## What changes

Pencil · `runner/desktop/specs/1744-incoming-device-identity.pen` · Remote access `A9aR9S` · Computer settings `p9sXgm` · Close-ups `qBjd5`

1. **Settings** (`PiC6l`). Place **Remote** between **Panes** and **Integrations**.
2. **Remote access** (`gtukL`). Group the fingerprint with this computer’s name and status on the left of the map header. On the right, place **Show pairing link** (QR icon, formerly **Pair a device**) beside the highlighted **+ Add computer**. Move **Add computer** out of the device list header, leaving **Refresh** there. Keep both dialogs and their independent availability. Truncate long computer names before crowding the actions. In the device list, show available latency inside the active route pill (`Tailscale · 60 ms`).
3. **Computers and phones** (`Targf`). Keep every row on one line. Sort by status (Connected, Online, Offline), then by name A–Z ignoring case, then by pairing time, newest first. For duplicate names, show the local pairing time inline (`MacBook Pro · Offline · Paired Dec 12, 09:18`). Use `PairedDevice.paired_at` for incoming access. Leave fingerprints out of the list.
   - **Row actions** (`ubk0E`). Use **⋯** (More actions) for menus and **›** for rows that open computer settings. Center both in the same 26 px column. Show the menu button background only on hover or while its menu is open.
4. **Route order** (`KMUrV`). Remove the global order bar above the device list. Runner uses **LAN → Tailscale → Relay** for new computers and any computer using the default, ignoring any previously saved global order. Keep existing per-computer overrides and disabled routes. Only the computer’s **Routes** section offers drag to reorder and **Reset to default**.
5. **Add a route** (`arRKU`, `P3eD5k`). On a paired computer, use **Add** on the route itself. For Tailscale, show **Use a MagicDNS name or Tailscale IP** and open the existing inline **Test & Save** editor. Move **Paste pairing link** into the Routes footer as **Import addresses from link**. Keep the existing import review for LAN and Tailscale addresses. Neither path requires re-pairing.
6. **Revoke** (`Hy5u4`, `Y7CDz3`, `dw5wJ`). Show the full **Incoming fingerprint** with the action in the device menu, **Both ways** details and computer switcher. In details, rename **Fingerprint** to **Computer fingerprint** and keep its copy button and pairing date.

Revoke only the displayed incoming key. If a refresh removes it or changes its match, dismiss the stale action. Keep #1924’s matching, trust and revoke behavior unchanged.

Localize the labels and pairing time in English and Simplified Chinese. Update [Remote access](../guide/guides/remote-access.md), [Pairing](../guide/remote-control/pairing.md) and their Chinese translations.

## Checks

- Check that both map actions fit with a long computer name at narrow widths in both languages. With no incoming routes enabled, **Add computer** must still open the link field even when **Show pairing link** is disabled.
- Check the sidebar order, list sorting and duplicate names with identical last-seen times. Verify **⋯** opens the menu, a chevron row opens settings and each Revoke action sends the selected key even when pairing times display the same minute. A match change must dismiss the open menu.
- Load a saved Relay-first global order. Verify both the displayed priority and connection attempts use LAN first for default computers. Check that a custom order survives on another computer. Drag to reorder and reset in details, verifying that only that computer’s order changes and disabled routes stay off.
- In the [two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), use **Show pairing link** on B and **Add computer** on A. Check A’s LAN pill with latency. On A, forget B and pair again. After each pairing, record the time and incoming fingerprint on B with `runner remote devices --json`. Disconnect A and compare each row’s time and menu fingerprint with the recorded pairings.
- On A, open **Tailscale → Add** and enter a MagicDNS name without a link. Check the host and port fields and **Test & Save**. Verify the footer action opens the existing address review and that cancelling leaves the pairing untouched.
- Reconnect A, pair B → A independently, then revoke the older key on B. Verify the live connection survives and **Both ways** details and the switcher show the surviving incoming key. Check that the fingerprints and Routes footer fit at narrow widths in both languages.
