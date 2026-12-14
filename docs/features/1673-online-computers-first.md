# 1673 — Online computers first

[Issue #1673](https://github.com/yicheng47/runner/issues/1673) · Jason approved **A · One list** on 2026-12-14. The design is in `runner/desktop/specs/1673-online-computers-first.pen` in the private design repo, frame `fs30S`.

Offline computers can appear above the computer someone wants to reach, adding keystrokes on every switch.

## Behavior

The **Switch computer** palette and the sidebar’s **Computers** popup put **This computer** first, followed by online computers and then offline computers. Preserve directory order within each group. Keep the existing status text, markers, actions and settings entry. Add no new headings.

Pairing and attention do not affect ordering. A connected LAN or Tailscale computer counts as online. A saved address alone leaves its reported status unchanged and still allows a direct connection. When the list refreshes, keep the highlighted computer selected if it is still present.

## Scope and checks

Apply the ordering in the pickers’ shared list, leaving the Settings table and connection behavior alone. Update `docs/guide/guides/remote-access.md` and its Chinese translation.

- Use mixed online and offline rows to verify stable order, including an unpaired online computer, a saved direct address and a local row that starts out of order.
- Exercise the **Switch computer** portion of WS-PALETTE-03 and the sidebar popup on the same-Mac relay fixture. Compare local, online and offline positions, the current checkmark and the settings entry in both. Change availability with the palette open and confirm Return targets the highlighted computer after refresh.
