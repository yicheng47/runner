# Pair a computer or phone

Pair a Mac, Windows, or Linux computer—or an iPhone or Android phone—with your host computer over LAN, Tailscale, or Runner Relay (including from the terminal over SSH). Pairing grants access in one direction; pair from each side if you want two-way access.

## Choose a pairing method

| Method | Works over | Runner account needed | Best for |
| --- | --- | --- | --- |
| **Tailscale MagicDNS name** | Tailscale | No | Desktop-to-desktop pairing on your own personal tailnet without SSH, links, or a pairing window |
| **One-time QR code or `runner://pair` link** | LAN, Tailscale, or Runner Relay | No (for LAN / Tailscale) | Phones (QR scan), same-network or Tailscale machines, tagged or shared Tailscale nodes, SSH hosts |
| **6-digit Relay PIN** | Runner Relay only | Yes (same account) | Pairing a new device while away without opening a pairing window |

Each pairing creates a dedicated key and pins the host's identity fingerprint. Always verify the fingerprint shown on both devices before approving or re-pairing.

## Pair by Tailscale MagicDNS name (no link or account required)

After one host setup, another desktop signed in to the same personal Tailscale account can pair by entering the host's MagicDNS name—without opening SSH, creating a pairing window, setting a PIN, or signing in to Runner. The name locates the computer; Runner grants access only after the host verifies that both ends of the actual Tailscale connection belong to the same personal Tailscale owner and that the client has not been revoked.

1. **Enable name pairing on the host:** Open **Settings → Remote access** and turn on **Tailscale** under **Allow connections to this computer**. On a brand-new installation with a verified personal Tailscale owner, **Turn on Tailscale?** shows the verified owner and lasting-access warning with **Let my devices pair without a link** preselected (turning that switch off enables only the Tailscale listener). On an existing or upgraded installation, name pairing stays off until you open **Tailscale → Listening** and explicitly turn on **Let my devices pair without a link** after reviewing the verified owner.
2. **Copy the host's MagicDNS name (optional):** While Tailscale is listening with name pairing active, **Pair a device** shows a **MagicDNS name → Copy name** row (including any non-default port, such as `mac-studio.tail1a2b.ts.net:41921`) that stays usable independent of the 5-minute invitation window and conveys no secret.
3. **Pair from the other desktop:** Open **Settings → Remote access**, click **+ Add computer**, choose **Enter a MagicDNS name**, enter the short name (`mac-studio`) or full MagicDNS name (with optional `:port`, defaulting to `41920`), click **Continue**, review the host name, destination, and fingerprint, and click **Connect & pair**.

The client pins the host key and saves only the verified full MagicDNS name and port—no pairing window is opened or consumed, and existing devices keep working across upgrades without pairing again. You can add **Local network** or **Runner relay** later from the paired computer's page (pasting a copied `name:port` into the **Tailscale** route editor splits the address and port automatically while keeping bare IPv6 addresses and name-only port values intact).

Turning off **Let my devices pair without a link**—from **Tailscale → Listening** (or from the Tailscale status details even while disconnected or unavailable)—stops new and pending name pairings immediately while keeping the Tailscale listener, existing pairings, and link/QR pairing working. Tagged or shared Tailscale devices, different owners, macOS hosts or clients where IP forwarding prevents exclusive tunnel verification, and hosts where Tailscale denies profile verification continue using an enabled listener with explicit links, QR codes, or Relay PINs.

## Pair over LAN or Tailscale (no account required)

1. **On the host computer:** Open **Settings → Remote access**, turn on **Local network** and/or **Tailscale** under **Allow connections to this computer**, then click **Pair a device**. This opens a single-use, 5-minute pairing window showing a QR code, a one-time `runner://pair` link, and the host fingerprint (plus **MagicDNS name → Copy name** when Tailscale name pairing is active).
2. **Pair either a phone or another desktop** (the window is single-use, so click **New link** to replace the prior link with a fresh window when pairing another device):
   - **On iPhone or Android:** Open Runner ([iOS TestFlight](https://testflight.apple.com/join/CRdfZzmS) or [Android APK](https://github.com/yicheng47/runner-android/releases/latest)), choose to add a computer, and scan the QR code.
   - **On another desktop:** Open **Settings → Remote access**, click **+ Add computer**, choose **Use a pairing link**, paste the `runner://pair` link, verify the host name and fingerprint, and click **Connect & pair**.

Closing the pairing dialog, choosing **New link**, letting the 5-minute window expire, or completing one pairing ends the active window immediately while leaving already-paired devices connected.

> [!TIP]
> To add or update direct LAN or Tailscale addresses on a computer you already paired, open that computer's page in **Settings → Remote access** and choose **Paste pairing link** (or expand **Local network** / **Tailscale** to enter an address and click **Test & Save**).

## Pair over Runner Relay (6-digit PIN)

1. **Sign in on both devices:** Open **Settings → Account** (or the **Runner relay** tile in **Settings → Remote access**), click **Sign in**, verify the fingerprint in your browser, and approve the computer. (Runner Relay is currently an invite-only private beta in mainland China.)
2. **Set a relay PIN on the host:** On the **Runner relay** tile, click **Set PIN** (or **Change PIN**) and choose a 6-digit PIN. Runner never sends the PIN to the relay server.
3. **Pair from the other device:** Open **Settings → Remote access** (or the **Computers** popup), choose the unpaired computer, verify its fingerprint, enter the 6-digit PIN, and click **Pair**.

Five wrong PIN attempts lock PIN entry on the host until you click **Unlock** on the **Runner relay** tile (already-paired devices and one-time links keep working).

## Pair from the terminal (SSH and headless hosts)

SSH is how you run the CLI on a headless or remote host; pairing itself still requires at least one enabled route on the host (**Local network**, **Tailscale**, or **Runner relay**). Run these commands in your own interactive terminal (Runner blocks enrollment and pairing inside agent sessions), and on Linux without the desktop app open, start the user service first with `systemctl --user start runnerd`.

Open a pairing window on the host and pair from the client:

```sh
# On the host computer: open a 5-minute pairing window (prints QR, runner://pair link, and fingerprint)
runner remote pair

# On the client computer: pair with the link from the host
runner remote pair '<runner://pair?...>'
```

To enable or disable Tailscale MagicDNS name pairing on a headless host (verify ownership as the user running `runnerd`; `--allow-my-devices` requires an interactive terminal outside agent sessions, while `--disallow-my-devices` works non-interactively even when Tailscale is unavailable):

```sh
# Verify the active personal Tailscale owner, review lasting command access, and allow same-owner pairing by name
runner remote tailscale --allow-my-devices

# Stop new and pending MagicDNS name pairings (keeps the listener and existing pairings)
runner remote tailscale --disallow-my-devices
```

If Tailscale denies current-profile access to an ordinary headless service user (for example on Linux without Tailscale operator read access to profiles), or if IP forwarding is enabled on macOS and prevents exclusive Tailscale tunnel verification, Runner explains the specific reason and directs you to enable a listener and run `runner remote pair` for a fresh one-time link rather than asking for elevated privileges or disabling IP forwarding.

To enroll a headless host on Runner Relay and set its 6-digit relay PIN:

```sh
runner remote login
runner remote pin
runner remote status
```

To inspect paired devices, revoke incoming access, forget an outgoing host, or disconnect this host from Runner Relay (deleting its enrollment credential):

```sh
runner remote computers
runner remote devices
runner remote revoke <fingerprint>
runner remote forget <computer-id>
runner remote logout
```

## Installation identity, direction matching, and re-pairing

Runner reuses each installation's host key to recognize that installation in both directions, including when a computer has only connected out as a client (creating that identity on first use without enabling incoming listeners or showing a hosting fingerprint while hosting is off). Recognizing an installation never grants access on its own: each direction and each explicit pairing still issues its own independent client key, and adding, disabling, or reordering routes changes neither identity nor access.

Upgrading either computer never requires pairing again—saved keys keep working immediately across mixed versions. Once both peers support installation verification, the host verifies and records the pairing's installation in the background during a normal authenticated connection with no prompt or second pairing notification. While one side is still on an older version, or until an upgraded peer reconnects as a client, its incoming and outgoing entries stay separate rows instead of combining into **Both ways**.

Forgetting a host removes only this computer's outgoing key and does not revoke reverse access or delete the host's incoming record. Pairing the same installation again creates a fresh client key while preserving earlier incoming grants, so each incoming key keeps its own row and individual **Revoke incoming access** action. Keeping separate entries is safe and existing grants continue working normally—use **Revoke incoming access** only for a grant you intentionally want to end (if one verified incoming key remains afterward, Runner combines the unique pair back into **Both ways**).

## Firewall and network checklist

If a direct LAN connection times out or is refused:

- **macOS:** Allow the system **Local Network** permission prompt for Runner. If declined earlier, re-enable Runner in **System Settings → Privacy & Security → Local Network**.
- **Linux:** Open the TCP port shown on the **Local network** tile (`41920` by default) in your host firewall, for example `sudo ufw allow 41920/tcp`.
- **Windows:** Allow Runner through **Windows Defender Firewall** on Private networks when prompted.

Click **Listening** on the **Local network** tile to copy the bound address or change the port (`1024`–`65535`) if `41920` is already in use. For deeper connection diagnostics, see [Troubleshooting](../guides/troubleshooting.md#remote-connection-times-out-or-refuses-to-pair).

Back to [Remote control overview](../guides/remote-access.md).
