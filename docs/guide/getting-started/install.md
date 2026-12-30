# Install Runner

Install Runner and connect an agent CLI to start running solo chats and multi-agent crews. Runner provides the native workspace, terminals, and coordination bus; each agent CLI keeps its own model connection and subscription.

[![Watch Runner overview: solo chats, crews, diff review, and mobile control](https://runnersh.dev/videos/docs/overview-en.webp)](https://runnersh.dev/videos/docs/overview-en.mp4)

![Quick start flow: install Runner, connect an agent CLI, start a chat or crew mission](https://runnersh.dev/diagrams/docs/quick-start-en.svg)

## Download the app

Download the latest stable release from [Runner downloads](https://runnersh.dev/downloads/) or [GitHub Releases](https://github.com/yicheng47/runner/releases/latest).

| Platform | Package | Requirements |
| --- | --- | --- |
| macOS | Signed and notarized `…-arm64.dmg` (Apple Silicon) or `…-x64.dmg` (Intel) | macOS 12 or later |
| Windows | Signed `Runner-Setup-…-x64.exe` | Windows 10 version 1809 or later, x64 |
| Linux (beta) | Signed `Runner_…_linux-….deb` or `.tar.gz` | glibc 2.35+ (Ubuntu 22.04+), kernel 5.3+, ARM64 or x86_64 |

- **macOS:** Open the disk image, drag Runner into Applications, and launch it. Check **Apple menu → About This Mac** if you are unsure whether your Mac is Apple Silicon or Intel (the Intel build has not yet been verified on Intel hardware).
- **Windows:** Run the installer and launch Runner from the Start menu. Windows ARM64 is not supported.
- **Linux (beta):** On Debian or Ubuntu, run `sudo apt install ./Runner_<version>_linux-<arm64|x64>.deb`; on other distributions, extract the tarball and run `install.sh`. Linux support has been verified on an Ubuntu 26.04 ARM64 VM; native hardware, x86_64, and other distributions remain in beta. See [Linux build and install instructions](https://github.com/yicheng47/runner/blob/main/docs/arch/linux.md) on `main` for details.

## Set up an agent

On first launch, **Setup** detects installed agent CLIs and offers to create the **Pair coding** starter crew once at least one eligible agent is ready. You can reopen Setup anytime from **Settings → Agents → Open setup**.

1. Click **Install** beside any missing agent in **Setup** or **Settings → Agents** to run the provider's installer inside a Runner terminal (or click **Guide** to follow manual steps).
2. Run the agent in a terminal—or click **Open terminal** in Setup—to finish signing in or configuring your model provider.
3. Click **Recheck** in Setup (or **Refresh** in **Settings → Agents**) if you installed manually, and verify the agent is enabled. Use **Browse** if the binary lives outside `PATH`.

On Windows, agents run natively by default without WSL (Claude Code and pi's bash tool need Git for Windows; npm-installed CLIs need Node.js). You can also switch any first-tier agent (**Codex**, **Claude Code**, **Antigravity CLI**, or **pi**) to your default **WSL2** distribution under **Settings → Agents** after ensuring WSL2 and Windows interop are enabled. See [Supported agents](../reference/supported-agents.md) for platform support and per-agent requirements.

## Make the `runner` command available

Open **Settings → General → Command line** to check the `runner` CLI. It is optional for interactive chats, and essential for driving Runner from shells, scripts, or other agents.

- **macOS:** Runner links `runner` automatically when `~/.local/bin` or a writable `/usr/local/bin` is on your login `PATH`; otherwise click **Install**.
- **Windows:** Runner adds its command directory to your user `PATH`; open a new terminal to pick it up.
- **Linux:** Package installers provide `runner`, `runnerd`, and `runner-app` directly (`~/.local/bin` for tarball installs, `/usr/bin` for `.deb`).

Verify the command in a new terminal:

```sh
runner --version
runner help
```

Keep **Runner skill for agents** turned on in the same section so detected agents automatically know how to read `runner help agents` and coordinate through the CLI.

## Updates

Packaged builds check for updates automatically and update in place without losing settings, chats, or missions. When an update is available, click the update icon beside the Runner name in the left sidebar (or open **Settings → Updates**). Choosing **Restart to update** relaunches Runner on the new version and resumes previously running sessions. In **All Hosts**, the sidebar update icon and ready-to-install popover remain usable for updating **This computer** even while a remote chat or mission is active; single-host remote windows hide the sidebar icon while keeping local **Settings → Updates** available.

Stable, Nightly, and Preview Nightly builds share the same data directory, so your settings and history carry over if you switch channels. If an update fails or you need platform-specific update or SmartScreen/SSH notes, see [Troubleshooting](../guides/troubleshooting.md).

Next: [start your first chat](first-chat.md) or [run your first mission](first-mission.md).
