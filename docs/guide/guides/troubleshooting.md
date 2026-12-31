# Troubleshooting

Start with the failing agent, update, or connection, then check Runner's settings and logs. The steps below preserve existing chats and missions while you diagnose the problem.

## Runner does not open

Runner starts its background service (`runnerd`) before showing a window. If startup fails, Runner writes the reason to `runner.log` (and on Windows shows a **Runner could not start** dialog). Logs live in `~/Library/Logs/com.wycstudios.runner` on macOS and `%APPDATA%\com.wycstudios.runner\logs` on Windows.

If another version or build of Runner is already open against the same data directory, the new copy exits rather than taking over the background service. Quit the other copy and reopen Runner (or click **Try again** on the in-app banner).

If Runner repeatedly drops its local connection to a still-running background service, it pauses automatic reconnection and shows a banner while keeping all running sessions alive. Click **Open log** to inspect `runnerd.log` and `runner.log`, then click **Try again**.

## Install or update issues

- **Windows SmartScreen warning:** A newly signed Windows release can trigger a SmartScreen warning; after confirming you downloaded the official installer from `runnersh.dev` or GitHub Releases, choose **More info → Run anyway**.
- **Switching Mac architectures or release channels:** Each macOS build updates only within its own architecture (Apple Silicon vs. Intel), and Preview Nightly updates only from `preview-nightly`. To switch architectures or leave Preview Nightly for stable/nightly, install the target build by hand (on Linux, APT treats replacing a preview `.deb` with the same version's nightly `.deb` as a downgrade).
- **Linux update authorization or external upgrade:** Installing a `.deb` update through **Settings → Updates** requires polkit (`pkexec`), and **Settings → About** lists the installer log if authorization is cancelled or fails. If APT or another installer replaced Runner while it was open, restart Runner before checking for updates again.

## Remote connection times out or refuses to pair

- **macOS Local Network permission:** On macOS 15+, allow the system **Local Network** prompt for Runner—or re-enable Runner in **System Settings → Privacy & Security → Local Network**.
- **Linux firewall (`ufw`):** Open the TCP port shown on **Settings → Remote access → Local network** (`41920` by default), for example `sudo ufw allow 41920/tcp`.
- **Windows Defender Firewall:** Allow Runner on Private networks when prompted, or change the listening port from the **Local network → Listening** menu if another program holds the port.
- **Tailscale not detected:** Confirm your OS Tailscale (or Headscale) client is running and connected, then click **Check again** in **Settings → Remote access**.
- **Tailscale MagicDNS name pairing unavailable or declined:** Confirm **Tailscale** is listening and **Let my devices pair without a link** is turned on under **Tailscale → Listening** on the host, that both devices belong to the same personal Tailscale account (not tagged or shared devices), and that the attempted port matches. On macOS when IP forwarding is enabled (`net.inet.ip.forwarding` or `net.inet6.ip6.forwarding`), macOS disables `utun` strict ingress checks, so Runner keeps MagicDNS name pairing off (and distinguishes that local forwarding check from an owner-verification failure); enable the Tailscale listener and pair explicitly with a fresh `runner://pair` link or QR code (`runner remote pair`). On a headless Linux host where the ordinary service user cannot read Tailscale's current profile, Runner fails closed and directs you to `runner remote pair` instead of elevating privileges. If the host previously revoked this device, pair explicitly with a fresh `runner://pair` link, QR code, or permitted Relay PIN.
- **MagicDNS pairing confirmation was interrupted:** Do not retry automatically if Runner shows the incoming key fingerprint after proof was sent. On the host, refresh **Computers and phones** or run `runner remote devices` and look up that exact **incoming** fingerprint (ignoring display names and avoiding the outgoing fingerprint on a two-way row). Retry by name only after a successful list confirms the fingerprint is absent; if the key is present, run `runner remote revoke "<fingerprint>"` on that exact incoming key (leaving reverse access intact) and pair explicitly with a fresh link, QR code, or Relay PIN.
- **Relay PIN locked or computer unrecognized:** Five wrong relay PIN attempts lock PIN entry until you click **Unlock** in **Settings → Remote access → Runner relay** (paired devices and one-time links keep working). If a connection reports that your computer is not recognized, verify the host fingerprint before choosing **Pair again** or **Forget**.
- **Same computer shown as separate incoming and outgoing rows:** Separate rows are safe and every existing pairing keeps working normally—Runner displays **Both ways** only for a unique verified one-to-one match between an incoming installation and an outgoing host key, never by computer name alone. After upgrading both computers, reconnect from the other computer as a client so the host learns its verified installation in the background; if the same installation holds several incoming keys, keeping them separate is safe, and only revoke a key if you intentionally want to end that grant (if one verified incoming key remains afterward, the pair combines into **Both ways**).
- **Revocation could not be saved:** If Runner cannot save a revocation to disk (for example because the trust file is busy or unreadable), access for that key stays blocked while Runner remains running and the row stays visible for retry, with a warning that a full daemon restart could lose the unsaved restriction until a retry saves cleanly.
- **Logs:** Failed direct dials and route probes are logged in `runnerd.log`.

## Codex starts slowly or chat status is less detailed

Codex can download its remote plugin catalog on every launch. Turn **Settings → Agents → Codex → Launch → Remote plugin catalog** off to skip that download (catalog plugins will not load) and start a new session.

For Copilot CLI, turning **Status hooks in chats** off switches chats to terminal activity; turn it back on for detailed status. Codex (0.164.0+), Claude Code (2.1.295+), pi (1.1.0+), Grok (1.0.89+), OpenCode v2 (2.1.0+), and Antigravity CLI use native OSC 7501 status directly—if Claude Code, pi, or Grok falls back to terminal activity, check that `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1`, `PI_PROGRAM_STATUS=0`, or `program_status = "off"` in `~/.grok/config.toml` is not set.

## An agent is missing or fails to start

1. Run the agent in your usual terminal first to confirm it launches and is signed in.
2. Open **Settings → Agents**, make sure the runtime is enabled, and click **Refresh** (or **Browse** if the binary lives outside `PATH`).
3. Verify the working directory and selected model are valid for that agent and account.
4. Check the terminal for sign-in, folder-trust, or provider errors.

On Windows, npm-packaged CLIs need Node.js, and Claude Code and pi's bash tool need Git for Windows. See [Supported agents](../reference/supported-agents.md) for platform requirements and minimum versions.

## The `runner` command is missing

Open **Settings → General → Command line** to inspect CLI installation status (click **Install** on macOS if needed; on Windows, open a new terminal after Runner updates your user `PATH`).

Check which binary your shell resolves:

```sh
command -v runner
runner --version
```

In PowerShell:

```powershell
Get-Command runner
runner --version
```

If another executable named `runner` comes first on `PATH`, update your `PATH` order or invoke the path shown in Settings, then restart any agent session that inherited the old environment.

## A sandbox blocks Runner

Exit code `5` means the calling sandbox blocked access to Runner's local service—it does not mean Runner is closed. Ask the calling agent to retry the same command outside the sandbox using its host permission mechanism. Exit code `3` means Runner is not running; open Runner and retry. See [Exit codes](drive-runner-from-agents.md#exit-codes).

## A stopped conversation did not resume

Check **Settings → General → Resume running agents on launch**: only agents that were running at shutdown recover automatically; manually stopped chats wait for **Resume**.

If a direct chat shows **Codex couldn’t connect**, Codex failed to reach its workspace service during startup. Choose **Show error details** to see the Codex message and error code. Check your internet connection or VPN, then click **Resume**. Runner waits for you to retry and reopens the saved conversation when available.

Read any error in the terminal and check `runnerd.log` for `resume of` and the session ID if the agent exits immediately on resume (remove private text before sharing logs). For a mission slot, **Restart** intentionally starts a fresh conversation—use **Resume** to continue history, and restore archived work from **Settings → Archived** first.

## The mission looks idle or the feed watch ended

Open the member's terminal to check for a login, approval prompt, or stalled command. For CLI watches (`runner mission feed <mission-id> --watch`), run `runner mission show <mission-id> --json` and inspect stderr; watches exit when all sessions stop, the mission ends, or the connection drops. If you only want to block until the mission reaches a reportable state, use `runner mission wait <mission-id>`.

## MCP or skill changes do not appear

Start a new session after toggling an MCP registration or global skill switch so the runtime reloads its configuration files. Check the selected agent and file path in **Settings → Agents** and click **Refresh** after external edits. See [MCP servers and skills](mcp-and-skills.md).

## Outdated agent CLI or OpenCode v1 detected

Runner requires Codex **0.164.0+**, Claude Code **2.1.295+**, pi **1.1.0+**, Grok **1.0.89+**, and OpenCode v2 **2.1.0+**. Starting an outdated agent (or clicking **Update** on a refused chat card) runs its updater before launching. If Codex rejects startup flags before the first turn, use **Update Codex** on the stopped card.

Runner supports **OpenCode v2 (2.1.0+)** with `--standalone`. If OpenCode v1 (`0.15.x` or `1.x`) is on `PATH`, **OpenCode v2** remains under **Not installed**—install OpenCode v2 from [opencode.ai/v2/docs](https://opencode.ai/v2/docs) or point **Settings → Agents → OpenCode v2 → Executable** at a 2.1.0+ binary and click **Refresh**.

If a background agent installer shows **May be waiting for your input**, open the background task pill and click **Answer** to focus the installer terminal; if stopping an update broke the binary, click **Reinstall** on its task row.

## An agent cannot use the microphone on macOS

When a local coding agent or terminal program inside Runner starts a voice feature on macOS, allow the system microphone prompt for **Runner**. If previously declined, re-enable **Runner** in **System Settings → Privacy & Security → Microphone** and restart the voice session.

## Linux SSH and desktop notes

Over SSH on Linux without the desktop app open, start the user service first with `systemctl --user start runnerd` and inspect `systemctl --user status runnerd` if CLI calls fail. See [Linux development on `main`](https://github.com/yicheng47/runner/blob/main/docs/arch/linux.md) for graphics prerequisites, desktop notifications, and systemd service setup.

## Windows WSL2 agent fails to start or is not found

1. **WSL1 detected:** Upgrade your default distribution with `wsl --set-version <distro> 2`, then click **Wake & refresh** on the **WSL2** card in **Settings → Agents**.
2. **Windows interop disabled:** Ensure `[interop] enabled=true` is set in `/etc/wsl.conf`, run `wsl --shutdown`, and click **Wake & refresh**.
3. **Agent CLI not found in login `PATH`:** Runner probes your default WSL user's login shell (`~/.profile`, `~/.bash_profile`, or `~/.zprofile`). Initialize version managers (`nvm`, `fnm`, `mise`, `volta`) in a login profile, verify `command -v <agent>` in a login shell, and click **Wake & refresh**.
4. **Stopped WSL2 folder in Files or Changes:** Click **Wake WSL2** in the side panel (or start a WSL2 session) to browse `\\wsl.localhost\<distro>\…` folders.

## Collect a useful bug report

Check the version in **Runner → About Runner** (macOS) or **Settings → About**, and open the log directory via **Settings → About → Open log folder** (**Reveal logs in Finder** on macOS). Include your Runner version, OS, agent CLI version, reproduction steps, visible error, and redacted log excerpts in a [GitHub issue](https://github.com/yicheng47/runner/issues/new). Keep your original sessions and logs until you finish collecting evidence.
