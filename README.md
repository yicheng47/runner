<!-- LOGO -->
<h1 align="center">
  <img src="assets/icon.png" alt="Runner" width="128" />
  <br />
  Runner
</h1>

<p align="center">
  <a href="https://github.com/yicheng47/runner/stargazers"><img src="https://img.shields.io/github/stars/yicheng47/runner?style=flat-square&logo=github&label=stars" alt="GitHub stars" /></a>
  <a href="https://github.com/yicheng47/runner/releases"><img src="https://img.shields.io/github/downloads/yicheng47/runner/total?style=flat-square&label=downloads" alt="Downloads" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/github/license/yicheng47/runner?style=flat-square&cacheSeconds=86400" alt="License" /></a>
  <a href="https://discord.gg/6BrfZdHKNf"><img src="https://img.shields.io/badge/Discord-join%20community-5865F2?style=flat-square&logo=discord&logoColor=white" alt="Join Runner on Discord" /></a>
  <a href="#community"><img src="https://img.shields.io/badge/WeChat-user%20group-07C160?style=flat-square&logo=wechat&logoColor=white" alt="WeChat user group" /></a>
  <a href="https://runnersh.dev/downloads/"><img src="https://img.shields.io/badge/macOS%20%7C%20Windows%20%7C%20Linux%20%28beta%29-2ea44f?style=flat-square" alt="macOS, Windows and Linux (beta)" /></a>
  <a href="https://ko-fi.com/yichengwang"><img src="https://img.shields.io/badge/Sponsor-Ko--fi-FF5E5B?style=flat-square" alt="Sponsor Runner on Ko-fi" /></a>
</p>

<p align="center">
  English · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.tr.md">Türkçe</a>
</p>

<p align="center">
  <strong>Where terminal agents work together.</strong>
  <br />
  Runner is a modern terminal multiplexer for coding agents.
</p>

<p align="center">
  <a href="https://runnersh.dev/downloads/"><strong>Download Runner</strong></a>
  ·
  <a href="https://runnersh.dev/">Website</a>
  ·
  <a href="./docs/guide/README.md">User guide</a>
</p>

<p align="center">
  <img src="assets/hero.png" alt="Claude Code shows five passing tests in the desktop terminal, with Antigravity CLI as reviewer and Codex on QA. An iPhone shows the project list and an Android phone shows a mission feed with a question from the crew." width="100%" />
</p>

<p align="center">
  <a href="#quick-start">Quick start</a>
  ·
  <a href="#demo">Demo</a>
  ·
  <a href="#mobile">Mobile</a>
  ·
  <a href="#features">Features</a>
  ·
  <a href="#runner-cli">CLI</a>
  ·
  <a href="#supported-agents">Agents</a>
  ·
  <a href="#example-crew">Example crew</a>
  ·
  <a href="#community">Community</a>
  ·
  <a href="./CONTRIBUTING.md">Contributing</a>
</p>

## Quick start

1. **[Download Runner](https://runnersh.dev/downloads/)** for macOS (Apple Silicon or Intel), Windows (x64) or Linux (beta, ARM64 or x86_64).
2. **Set up an agent.** Runner detects your installed CLIs on first launch. [Install or sign in to an agent](./docs/guide/getting-started/install.md#set-up-an-agent) if needed.
3. **Click [Start your first chat](./docs/guide/getting-started/first-chat.md).** Check the folder and edit or clear the sample prompt before choosing an agent. Runner sends the prompt when the chat starts.

To try a team instead, keep the starter crew enabled during setup. In the launcher, choose **Mission → Pair coding** and [give the crew a goal](./docs/guide/getting-started/first-mission.md).

## Demo

Watch a crew work in real terminals and ask you a question. Review the diff in the sidebar, then follow along from your phone.

https://github.com/user-attachments/assets/13e4d920-a803-47d5-8a99-8078b364bc3e

## Mobile

Use your phone to watch live terminals, start chats and missions, and answer your crew on a paired Mac, Windows or Linux computer. Both mobile apps are open source.

| Platform | Stage | Install | Source code |
| --- | --- | --- | --- |
| iOS | Public beta | [Join on TestFlight](https://testflight.apple.com/join/CRdfZzmS) | [runner-ios](https://github.com/yicheng47/runner-ios) |
| Android | Alpha | [Download the APK](https://github.com/yicheng47/runner-android/releases/latest) | [runner-android](https://github.com/yicheng47/runner-android) |

[Pair over your local network or Tailscale](./docs/guide/guides/remote-access.md) with a one-time QR code or link. Direct connections work without a Runner account or invite.

> **Optional relay.** Runner’s hosted relay adds cloud discovery, a fallback when direct connections fail, and push notifications on iPhone. The relay is in invite-only private beta in mainland China. [Join the relay waitlist →](https://runnersh.dev/beta/)

<p align="center">
  <img src="assets/ios-showcase-0.22.0.png" alt="Runner for iOS showing the connection map, active sessions, a crew question and a live terminal" width="100%" />
</p>

## Features

The native desktop app is built with Rust, GPUI and libghostty-vt. Your session history stays on your machine.

### Work with a crew

- **Reusable crews.** Save roles with their own prompts, agents and models, then [assemble a crew](./docs/guide/guides/build-a-crew.md) with shared instructions.
- **Missions.** Give the crew one task. Agents hand off work and ask you questions in a [shared feed](./assets/mission_feed.png). Open [an agent’s terminal](./assets/mission_terminal.png) to see the commands it ran and their output.
- **Linked chats.** Start a mission from a chat and Runner [reports back there](./docs/guide/concepts/missions.md#linked-chat-and-reports) when the crew needs you, a member fails or everyone is idle.

### Terminals and code review

- **Native terminals.** Each agent keeps its own CLI and keyboard shortcuts. [Split a tab](./assets/chat_split.png) to run agents and a shell side by side.
- **Projects.** Group chats and missions by folder, rearrange panes and open additional windows. Light and dark themes cover the app and terminals together.
- **Files and diffs.** [Browse files](./docs/guide/guides/chats-and-windows.md#browse-files-in-the-right-sidebar), preview Markdown and [review Git changes](./docs/guide/guides/chats-and-windows.md#review-changes-in-the-right-sidebar) beside the agent that made them. [See a diff →](./assets/changes-diff-0.21.3.png)

### Keep work running

- **Background sessions.** Choose **Keep running** when you quit. Runner’s background service (`runnerd`) keeps the terminals live so you can reconnect later.
- **Notifications.** Click a desktop notification to open the chat or mission that needs you.
- **Remote access.** Switch computers in the sidebar or [connect from your phone](#mobile). Sessions are encrypted end to end.

### Tools and automation

- <a id="runner-cli"></a>**[Runner CLI](./docs/guide/guides/drive-runner-from-agents.md).** Agents and scripts can use `runner` to start chats, launch crews and follow missions, even with the desktop app closed. Use `--json` for structured output.
- **MCP and skills.** [Manage servers and skills](./docs/guide/guides/mcp-and-skills.md) for each agent from Settings.

## Supported agents

| Support | Agents | What to expect |
| --- | --- | --- |
| First-tier | Claude Code, Codex, Antigravity CLI, pi | The Runner team tests these integrations and tracks upstream CLI changes. |
| Community | Grok Build, GitHub Copilot CLI, Cursor, OpenCode v2, TRAE CLI (opt-in) | Community reports and contributions help keep these integrations working. |
| Baseline | oh-my-pi | Chats and missions through the generic adapter, with limited integration. |

[Compare agent capabilities and platform support →](./docs/guide/reference/supported-agents.md)

## Example crew

Setup offers to create **Pair coding**. Runner picks two different eligible agents when available. If only one qualifies, it runs both roles in separate terminals.

- **`@coder`** makes the change and sends it to `@reviewer`.
- **`@reviewer`** checks the diff and sends back any issues. They repeat until the review is clean.

Try this goal in a test repository where the agents can edit files and run commands.

> Fix broken links in README.md. Have the reviewer check each destination. Leave the changes uncommitted so I can review the diff.

[Browse example crews](./examples/) for development, writing and video production. Import a `.crew.toml` file from **Crews → + → Import template…** or run `runner crew import <file> --dry-run` to preview it. [Import crews and roles →](./docs/guide/guides/build-a-crew.md#share-or-import-a-template)

## Community

- Join the [Runner Discord](https://discord.gg/6BrfZdHKNf) for questions, workflows, bug reports and contribution discussions.
- Bugs and feature requests: [GitHub Issues](https://github.com/yicheng47/runner/issues).
- Thanks to [LINUX DO](https://linux.do) for providing a community for discussion and sharing open-source projects.
- Scan the QR code below to join the Runner WeChat group for setup help, workflows and feedback. The code was updated on 2026-12-22 and expires after 7 days. If it has expired, [open an issue](https://github.com/yicheng47/runner/issues/new) so I can refresh it.

<img src="assets/wechat_group_qr.png" alt="Runner WeChat group QR code" width="200" />

## Support Runner

If Runner is useful to you, consider supporting its ongoing development and maintenance.

- [![Sponsor Runner on Ko-fi](https://img.shields.io/badge/Sponsor%20Runner-Ko--fi-FF5E5B?style=for-the-badge)](https://ko-fi.com/yichengwang) — Recommended for international supporters using PayPal.
- [![Sponsor Runner on Afdian](https://img.shields.io/badge/Sponsor%20Runner-Afdian-946BE7?style=for-the-badge)](https://afdian.com/a/runnersh) — Recommended for supporters in mainland China using WeChat Pay or Alipay.

## Acknowledgements

- **[GPUI](https://github.com/zed-industries/gpui)** — Zed's GPU-accelerated Rust UI framework. Thank you to the Zed team for building and open-sourcing GPUI; Zed's terminal crates were the architectural reference for Runner's terminal split.
- **[Ghostty / libghostty-vt](https://github.com/ghostty-org/ghostty)** (MIT) — the terminal emulation engine, VT parser, scrollback, selection, search and input encoders under every pane.
- **[xterm.js](https://github.com/xtermjs/xterm.js)** — the procedural box-drawing glyph table is transcribed from the WebGL addon under its MIT notice (`crates/runner-app/LICENSE.xterm`).
- **[Windows Terminal ConPTY](https://github.com/microsoft/terminal)** — Windows builds bundle Microsoft's `conpty.dll` and `OpenConsole.exe` under the MIT notice (`crates/runner-app/LICENSE.conpty`).
- **[Catppuccin](https://github.com/catppuccin/catppuccin)** (MIT), **[Rosé Pine](https://github.com/rose-pine/rose-pine-theme)** (MIT), **[Tokyo Night](https://github.com/folke/tokyonight.nvim)** (Apache-2.0), **[Gruvbox](https://github.com/morhetz/gruvbox)** (MIT) and **[Solarized](https://ethanschoonover.com/solarized/)** (MIT) — bundled app and terminal themes (`crates/runner-app/LICENSE.themes`).
- **[Sparkle](https://sparkle-project.org)** — the macOS updater.

## Author

Runner is written and maintained by **Yicheng Wang** (Jason Wang, 王逸成) — [@yicheng47](https://github.com/yicheng47) on GitHub.

## License

MIT. Copyright (c) 2026 Yicheng Wang (Jason Wang). You can use, modify, and redistribute Runner for anything, including at work and inside closed-source products, as long as you keep the copyright notice (see `LICENSE`). Versions released from 2026-08-22 through 2026-09-22 were published under GPL-3.0-only and remain available under that license.
