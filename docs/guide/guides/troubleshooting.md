# Troubleshooting

Start with the failing agent or command, then check Runner's settings and logs. The steps below preserve existing chats and missions while you identify the problem.

## Runner does not open

Runner starts its background service before showing a window. If that fails, Runner records the reason in `runner.log` and, on Windows, shows it in a **Runner could not start** dialog. The log is in `~/Library/Logs/com.wycstudios.runner` on macOS and `%APPDATA%\com.wycstudios.runner\logs` on Windows. Include the message when you [report the problem](#collect-a-useful-bug-report).

If a copy of Runner from another version or build is open on the same data, a new copy does not take over the background service; it stops with a message that another Runner build is using this data. Quit the other copy, then open Runner again. If the background service changes hands while Runner is open, the same message appears in a banner: quit the other copy, then click **Try again**. Versions of Runner released before this check still take over the background service without asking.

If Runner repeatedly drops its local socket to a still-running background service, it pauses automatic reconnection and shows a banner: **Runner lost its connection to the background service repeatedly. Running sessions were not stopped.** Your background service and running sessions keep running. Click **Open log** to inspect `runnerd.log` (and check `runner.log` in the same folder for client-side disconnect warnings), then click **Try again** to reconnect.

## Codex starts slowly or chat status is less detailed

Codex can download its remote plugin catalog on every start. Turn **Settings → Agents → Codex → Launch → Remote plugin catalog** off to skip that download; catalog plugins will no longer load. Start a new session to apply the change.

For runtimes with a **Status hooks** switch (Copilot CLI), turning it off switches chats to terminal activity; turn **Status hooks** back on for detailed reports, while resume still uses the identity hook and missions keep status hooks. Codex (0.164.0+), Claude Code (2.1.295+), pi (1.1.0+), Grok (1.0.89+), OpenCode v2 (2.1.0+) and Antigravity CLI use native OSC 7501 terminal status in both chats and missions without a **Status hooks** switch. If Claude Code, pi or Grok falls back to estimated terminal activity, check that `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` (Claude Code) or `PI_PROGRAM_STATUS=0` (pi) is not set in your shell or role environment, or `program_status = "off"` in `~/.grok/config.toml` (Grok).

## An agent is missing or fails to start

1. Run the agent in your usual terminal. If it cannot start or sign in there, finish its own setup first.
2. Open **Settings → Agents**. Enable the runtime and click **Refresh**. Use **Browse** to select the actual executable if Runner did not find it on `PATH`.
3. Check the chat's working directory and model choice. Select a model available to that agent and account, or use its default.
4. Read the terminal for an authentication, folder trust or provider error. Runner cannot complete the provider's login for you.

On Windows, agents packaged as Node scripts need Node.js. Claude Code and pi's bash tool need Git for Windows. Cursor, Grok and other newer integrations have platform-specific validation gaps listed under [Supported agents](../reference/supported-agents.md). An enabled runtime is not a guarantee that its provider supports every platform.

## The `runner` command is missing

Open **Settings → General → Command line** and inspect the installation status. On macOS, use **Install** if necessary. On Windows, open a new terminal after Runner adds the command to your user `PATH`.

Check which command your shell finds:

```sh
command -v runner
runner --version
```

In PowerShell:

```powershell
Get-Command runner
runner --version
```

If another executable named `runner` comes first, use the path shown in Settings or correct your shell's `PATH` order. Restart the agent session if it inherited an older environment.

## A sandbox blocks Runner

Exit code `5` means the calling sandbox prevented access to the local service. It does not mean Runner is closed. Ask the calling agent to retry the same command with its host's permission mechanism outside the sandbox. For code `3`, open Runner and retry. [Exit codes](drive-runner-from-agents.md#exit-codes) explains other failures.

## A stopped conversation did not resume

Check **Settings → General → Resume running agents on launch**. Only agents recorded as running at shutdown are candidates for automatic recovery; a manually stopped chat needs **Resume**.

Read the session's error and terminal output. Resume needs a saved conversation identity and the runtime's own history. If the agent changed conversations using its native commands, whether Runner tracks that change depends on the [runtime](../reference/supported-agents.md). A new chat cannot reconstruct missing provider history.

If the agent exits with an error in the first three seconds of a resume, search `runnerd.log` for `resume of` and the session ID. The warning includes up to 1,024 bytes from the end of the terminal output. Remove private text before sharing the log.

For a mission slot, **Restart** intentionally starts a fresh conversation. Use **Resume** when you want continuity. Restore archived work from **Settings → Archived** before trying to resume it.

## The mission looks idle or the feed watch ended

Open the member's terminal to check for a login, approval or unfinished prompt. Some runtimes use terminal activity to estimate working and idle; the marker is not a completion signal.

For a CLI feed watch (`runner mission feed <mission-id> --watch`), run `runner mission show <mission-id> --json` and read stderr from the watcher. The watcher exits when all sessions stop, when the mission ends, or on a connection error; if you want to block until the mission settles, needs you, fails, or ends instead of streaming events, use `runner mission wait <mission-id>`. If work is still active, run the resume command printed by the watcher. After resuming a stopped mission, start a new watch.

## MCP or skill changes do not appear

Start a new session after changing a registration or global skill switch. These edits affect the runtime's own files; a running process may have already loaded its configuration. Check the path and selected agent in Settings, and use **Refresh** after an external edit. Some skill catalogs deliberately omit bundled, project or plugin skills; see [MCP servers and skills](mcp-and-skills.md).

## Collect a useful bug report

Find the Runner version in **Runner → About Runner** on macOS, or **Settings → About** on either platform. The macOS About window shows the app icon, version and build identity, and copyright. Released builds include their commit identifier; local development builds show `dev`.

Open **Settings → About → Open log folder** (**Reveal logs in Finder** on macOS). Include the Runner version, operating system, agent CLI and version, the steps that failed, and the visible error in a [GitHub issue](https://github.com/yicheng47/runner/issues/new). Share only the relevant log excerpt after removing secrets and private conversation content. Keep the original sessions and logs until you have captured the evidence; deleting application data is not a first troubleshooting step.

## Linux local builds

For source builds, graphics prerequisites, packages and WSL setup see [Linux development on main](https://github.com/yicheng47/runner/blob/main/docs/arch/linux.md). If the CLI is used over SSH, start `runnerd` with `systemctl --user start runnerd` first; remote CLI calls do not auto-start it. A minimal user service resolves the account login shell for PATH discovery. Check `systemctl --user status runnerd` and the log directory inside the selected XDG data root.

Linux notification permissions are managed by your desktop. Runner cannot query a universal permission status; confirm the desktop notification daemon and portal backend are available. Clipboard text is supported by GPUI; clipboard file paths are not available. For application updates, use **Settings → Updates**. System deb installation needs a desktop polkit authentication agent and `pkexec`. Authorization cancellation, a busy package manager or dependency errors are shown in Runner; retry after resolving the cause. **Settings → About** shows the installation log. Source builds and unmanaged installations cannot replace themselves; install a managed package first. WSL systemd services do not keep an idle distro alive.

In a normal Linux window, drag an edge or corner to resize. The middle caption button toggles maximize and restore; maximized/fullscreen windows have no resize border. New windows use the desktop's reported logical display bounds. If the compositor does not report a separate work area, panel/taskbar space may be included in those bounds. Include the desktop/session type and whether maximize, restore or edge dragging failed when reporting a window-control problem.

## An agent CLI is too old for Runner

Runner requires Codex **0.164.0 or newer**, Claude Code **2.1.295 or newer**, pi **1.1.0 or newer**, Grok **1.0.89 or newer**, and OpenCode v2 **2.1.0 or newer**. **Update needed** appears only on that agent’s row; role rows have no update labels or actions. Start the agent or any role using it to update before launching (`codex update`, `claude update`, `pi update`, `grok update`, or `opencode upgrade` for OpenCode 2.0.x), or choose the **Update** button on a refused chat's card. The pane starts after a successful update. If an old version still appears, check the executable override in **Settings → Agents** and refresh detection.

## Codex didn't accept Runner's launch flags

If Codex rejects its startup configuration and exits before the first turn, the stopped card explains the configuration failure and offers **Update Codex**. Update, then let Runner retry the waiting chat. An ordinary stopped chat keeps its usual Resume behavior. If updating does not resolve the error, retain the displayed cause and relevant terminal output for a bug report.

## OpenCode v1 is installed instead of OpenCode v2

Runner supports **OpenCode v2 (2.1.0 or newer)** and launches `opencode --standalone`. OpenCode v1 (`0.15.x` and `1.x`) uses the same `opencode` command name without `--standalone`, so Runner lists **OpenCode v2** under **Not installed** in **Settings → Agents** when an OpenCode v1 executable is on `PATH`, rejects overrides below 2.0.0, and offers **Open Settings** on refused v1 launches or resumes. Install OpenCode v2 from [opencode.ai/v2/docs](https://opencode.ai/v2/docs) or point **Settings → Agents → OpenCode v2 → Executable** at a 2.1.0+ binary, then click **Refresh**. OpenCode v2 (`2.0.x`) already supports `opencode upgrade`, so Runner shows **Update needed** and upgrades it on start.

## An agent update needs attention

**May be waiting for your input** is a guess based on a quiet installer prompt. Nothing opens automatically. Open the background task list and choose **Answer** to focus the installer terminal; **Hide**, Escape and the close button leave it running. A failed update offers **Retry** and **Show output**. If stopping an update breaks the executable, choose **Reinstall** on its retained task row.

## An agent cannot use the microphone on macOS

Runner does not request microphone access at startup or during ordinary text chats. When a local coding agent or terminal program running inside Runner starts a voice feature on macOS, macOS prompts for microphone access for **Runner**. Allow it to let local voice input reach the agent; if you previously declined it, re-enable **Runner** in **System Settings → Privacy & Security → Microphone** and restart the agent's voice session.

## Windows WSL2 agent fails to start or is not found

1. **WSL1 detected:** Runner requires WSL2. Upgrade your default distribution with `wsl --set-version <distro> 2`, then click **Wake & refresh** on the **WSL2** card in **Settings → Agents**.
2. **Windows interop disabled:** Runner bridges `runner` CLI calls and hooks from WSL2 to Windows `runnerd` through WSL interop. Ensure `[interop] enabled=true` is set in `/etc/wsl.conf`, run `wsl --shutdown`, and click **Wake & refresh**.
3. **Agent CLI not found in login `PATH` (e.g., `nvm`, `fnm`, `mise`, `volta`):** Runner probes your default WSL user’s login shell (`PATH` from `~/.profile`, `~/.bash_profile`, or `~/.zprofile`). Ensure your version manager initializes in a login shell profile, verify `command -v <agent>` in a login shell inside WSL, and click **Wake & refresh** in **Settings → Agents**.
4. **Stopped WSL2 folder in Files or Changes:** Runner does not auto-boot a stopped WSL2 distribution when opening side panels. Click **Wake WSL2** in the Files or Changes panel (or start a WSL2 session) to browse `\\wsl.localhost\<distro>\…` folders.
