# Add computer and Runner relay

[Issue #1942](https://github.com/yicheng47/runner/issues/1942) · Stage 1 of [#1911](https://github.com/yicheng47/runner/issues/1911)

Use board `uzKhr` in `runner/desktop/specs/1942-remote-access-ux.pen` at design revision `16ffcc4`. Keep both edits local to the existing desktop UI.

## Add computer · `McOEe`

Keep the pairing link field (`NFWfK`) first and focused, with an 8px label gap and 6px above and below the group. When signed out, show **Use Runner relay** (`ykacH`) below it with “Sign in to find your computers and pair with a PIN.” and **Sign in**. A direct link still works without a Runner account.

Below the hint, show [Request a beta invite via Discord or WeChat](https://runnersh.dev/beta/) (`zioap`) with an external link icon. Open the official invite page in the browser only when clicked. Keep the dialog and draft pairing link intact. The page explains availability and provides both community options.

**Sign in** starts the existing Relay sign-in flow. After sign-in, users choose the computer in the existing list and enter that host’s PIN. Keep this distinct from setting up a PIN on their own computer. Signing in alone never pairs a host. Do not submit a draft link during sign-in. Preserve fingerprint review, **Connect & pair**, cancellation, errors and targeted re-pairing.

## Runner relay · `HlFrK`

Keep **Private beta** under the Relay title in all states. One switch on the signed-in card uses the existing pause and resume actions. On means Relay is enabled. The status below shows whether it is connected, reconnecting or paused. Keep the account link, details and PIN controls available. While paused (`D13nx`), keep the account, PIN and pairings. When signed out (`T1iGs`), show **Sign in** in place of the switch.

Match the three-card reference (`Kj4x8`). Local network (`E7sQwX`), Tailscale (`hrpwY`) and Runner relay (`yYsxP`) use the same header height and side insets. Center each icon and switch on one horizontal line, including when Relay shows **Private beta**. Preserve the existing direct route controls and behavior.

Leave saved routes, MagicDNS editing and device permissions unchanged. [#1914](https://github.com/yicheng47/runner/issues/1914) owns the host invitation. [#1867](https://github.com/yicheng47/runner/issues/1867) is deferred. No daemon, protocol, storage, CLI or authentication changes.

## Validation

Run `cargo test -p runner-app` and workspace Clippy with the implementation. Cover signed-in and signed-out entry, independent link submission, switch state and label layout. Use the [two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for these portions of the [remote checks](../tests/regression/remote.md).

- **REMOTE-PAIR-10, REMOTE-ACCOUNT-01 and REMOTE-PAIR-01** · Open the invite page with a draft link in the field. Check that only `https://runnersh.dev/beta/` opens, the draft survives and sign-in stays idle. At a short window height, check that a pasted link's preview scrolls cleanly while **Cancel** and **Connect & pair** stay visible and clickable. Pair with a link while signed out. Separately cancel and complete Relay sign-in from Add computer, then select a host and use its PIN. Check that sign-in alone saves no new pairing.
- **REMOTE-ROUTE-02 and REMOTE-PAIR-09** · Check icon and switch alignment across all three cards at narrow and wide widths in English and Chinese. Check the Relay states, account link, PIN shortcut and beta label. Pause and resume Relay with a direct route enabled. Verify the direct route and existing pairing keep working.

Record results in `docs/tests/runs/1942-remote-access-ux-mac.md`. Update [Remote control](../guide/guides/remote-access.md), [Pairing](../guide/remote-control/pairing.md) and their [Chinese](../guide/zh-CN/guides/remote-access.md) [translations](../guide/zh-CN/remote-control/pairing.md) with the implementation.
