# Pair a computer or phone

Pair a Mac, Windows, or Linux computer—or an iPhone or Android phone—with your host computer over LAN, Tailscale, or Runner Relay (including from the terminal over SSH). Pairing grants access in one direction; pair from each side if you want two-way access.

## Choose a pairing method

| Method | Works over | Runner account needed | Best for |
| --- | --- | --- | --- |
| **One-time QR code or `runner://pair` link** | LAN, Tailscale, or Runner Relay | No (for LAN / Tailscale) | Phones (QR scan), same-network or Tailscale machines, SSH hosts |
| **6-digit Relay PIN** | Runner Relay only | Yes (same account) | Pairing a new device while away without opening a pairing window |

Each pairing creates a dedicated key and pins the host's identity fingerprint. Always verify the fingerprint shown on both devices before approving or re-pairing.

## Pair over LAN or Tailscale (no account required)

1. **On the host computer:** Open **Settings → Remote access**, turn on **Local network** and/or **Tailscale** under **Allow connections to this computer**, then click **Show pairing link**. This opens a single-use, 5-minute pairing window showing a QR code, a one-time `runner://pair` link, and the host fingerprint.
2. **Pair either a phone or another desktop** (the window is single-use, so click **New link** to replace the prior link with a fresh window when pairing another device):
   - **On iPhone or Android:** Open Runner ([iOS TestFlight](https://testflight.apple.com/join/CRdfZzmS) or [Android APK](https://github.com/yicheng47/runner-android/releases/latest)), choose to add a computer, and scan the QR code.
   - **On another desktop:** Open **Settings → Remote access**, click **+ Add computer**, paste the `runner://pair` link, verify the host name and fingerprint, and click **Connect & pair**. Direct links work without a Runner account; while signed out, **Add computer** also offers a **Use Runner relay** sign-in shortcut and a link to [runnersh.dev/beta](https://runnersh.dev/beta/) if you want to pair with a Relay PIN instead.

Closing the pairing dialog, choosing **New link**, letting the 5-minute window expire, or completing one pairing ends the active window immediately while leaving already-paired devices connected.

> [!TIP]
> To add or update direct LAN or Tailscale addresses on a computer you already paired, open that computer's page in **Settings → Remote access** and use **Add** on **Local network** or **Tailscale** (using a MagicDNS name or Tailscale IP) to enter an address and click **Test & Save**, or choose **Import addresses from link** in the **Routes** footer.

## Pair over Runner Relay (6-digit PIN)

1. **Sign in on both devices:** Open **Settings → Account**, the **Runner relay** tile in **Settings → Remote access**, or **Use Runner relay** inside **+ Add computer**, click **Sign in**, verify the fingerprint in your browser, and approve the computer. (Runner Relay is currently an invite-only private beta in mainland China; visit [runnersh.dev/beta](https://runnersh.dev/beta/) to request an invite.) Signing in alone never pairs a computer.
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
