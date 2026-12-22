<!-- LOGO -->
<h1 align="center">
  <img src="assets/icon.png" alt="Runner" width="128" />
  <br />
  Runner
</h1>

<p align="center">
  <a href="https://github.com/yicheng47/runner/stargazers"><img src="https://img.shields.io/github/stars/yicheng47/runner?style=flat-square&logo=github&label=stars" alt="GitHub stars" /></a>
  <a href="https://github.com/yicheng47/runner/releases"><img src="https://img.shields.io/github/downloads/yicheng47/runner/total?style=flat-square&label=downloads" alt="下载量" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/github/license/yicheng47/runner?style=flat-square&cacheSeconds=86400" alt="许可证" /></a>
  <a href="https://discord.gg/6BrfZdHKNf"><img src="https://img.shields.io/badge/Discord-join%20community-5865F2?style=flat-square&logo=discord&logoColor=white" alt="加入 Runner Discord" /></a>
  <a href="#社区"><img src="https://img.shields.io/badge/WeChat-user%20group-07C160?style=flat-square&logo=wechat&logoColor=white" alt="微信用户群" /></a>
  <a href="https://runnersh.dev/downloads/"><img src="https://img.shields.io/badge/macOS%20%7C%20Windows%20%7C%20Linux%20%28beta%29-2ea44f?style=flat-square" alt="macOS、Windows 和 Linux（测试版）" /></a>
  <a href="https://afdian.com/a/runnersh"><img src="https://img.shields.io/badge/%E8%B5%9E%E5%8A%A9-%E7%88%B1%E5%8F%91%E7%94%B5-946BE7?style=flat-square" alt="通过爱发电赞助 Runner" /></a>
</p>

<p align="center">
  <a href="./README.md">English</a> · 简体中文 · <a href="./README.tr.md">Türkçe</a>
</p>

<p align="center">
  <strong>让终端 agent 协同工作。</strong>
  <br />
  Runner 是一款为编程 agent 打造的现代终端复用器。
</p>

<p align="center">
  <a href="https://runnersh.dev/downloads/"><strong>下载 Runner</strong></a>
  ·
  <a href="https://runnersh.dev/">官方网站</a>
  ·
  <a href="./docs/guide/zh-CN/README.md">使用指南</a>
</p>

<p align="center">
  <img src="assets/hero.png" alt="桌面端的 Claude Code 终端显示 5 项测试全部通过，Antigravity CLI 负责代码审查，Codex 负责测试验证。右侧的 iPhone 展示项目列表，Android 手机展示任务动态和团队发来的问题。" width="100%" />
</p>

<p align="center">
  <a href="#快速上手">快速上手</a>
  ·
  <a href="#演示">演示</a>
  ·
  <a href="#移动端">移动端</a>
  ·
  <a href="#功能">功能</a>
  ·
  <a href="#runner-cli">CLI</a>
  ·
  <a href="#支持的-agent">Agent</a>
  ·
  <a href="#示例-crew">Crew 示例</a>
  ·
  <a href="#社区">社区</a>
  ·
  <a href="./CONTRIBUTING.md">参与贡献</a>
</p>

## 快速上手

1. **[下载 Runner](https://runnersh.dev/downloads/)**，支持 macOS（Apple Silicon 或 Intel）、Windows（x64）和 Linux（测试版，ARM64 或 x86_64）。
2. **配置 agent**。首次启动时，Runner 会自动检测已安装的命令行工具。需要时，按指南[安装 agent 或登录账号](./docs/guide/zh-CN/getting-started/install.md#设置智能体)。
3. **点击[开始第一次对话](./docs/guide/zh-CN/getting-started/first-chat.md)**。先确认工作目录，修改或清空示例提示词，再选择 agent。对话开始时，Runner 会自动发送保留的提示词。

想直接试试团队协作？在首次设置时保留创建入门团队的选项，然后在启动器中选择 **任务 → Pair coding**，[给团队一个目标](./docs/guide/zh-CN/getting-started/first-mission.md)。

## 演示

看看团队如何在真实终端里协作、向你提问，再到侧边栏查看改动，用手机跟进进度。

https://github.com/user-attachments/assets/a45d2440-da17-4be4-8de5-0902f59eb1da

## 移动端

用手机连接已配对的 Mac、Windows 或 Linux 电脑，查看实时终端，发起对话和任务，随时回复团队。两个移动端应用均已开源。

| 平台 | 阶段 | 安装 | 源码 |
| --- | --- | --- | --- |
| iOS | 公测 | [通过 TestFlight 加入公测](https://testflight.apple.com/join/CRdfZzmS) | [runner-ios](https://github.com/yicheng47/runner-ios) |
| Android | Alpha | [下载 APK](https://github.com/yicheng47/runner-android/releases/latest) | [runner-android](https://github.com/yicheng47/runner-android) |

[通过局域网或 Tailscale 直连](./docs/guide/zh-CN/guides/remote-access.md)，扫描一次性二维码或使用配对链接即可。直连无需 Runner 账号或邀请码。

> **可选的中继服务**。Runner 官方中继支持云端设备发现、直连失败时的备用连接和 iPhone 推送通知。目前仅在中国大陆开放邀请制内测。[加入中继内测候补名单 →](https://runnersh.dev/zh-CN/beta/)

<p align="center">
  <img src="assets/ios-showcase-0.22.0.png" alt="Runner iOS 版的连接拓扑、活跃会话、团队提问和实时终端" width="100%" />
</p>

## 功能

原生桌面应用采用 Rust、GPUI 和 libghostty-vt 构建。会话历史保存在本机。

### 团队协作

- **复用团队（Crew）**。为每个角色保存提示词、agent 和模型，再把角色[组成团队](./docs/guide/zh-CN/guides/build-a-crew.md)，约定协作方式。
- **任务（Mission）**。给团队一个共同目标。成员在[共享消息流](./assets/mission_feed.png)里交接工作、向你提问。打开[成员的终端](./assets/mission_terminal.png)就能看到它执行的命令和输出。
- **关联对话**。从对话发起任务后，团队需要你回应、任务失败或所有成员都空闲时，Runner 会[向原对话汇报](./docs/guide/zh-CN/concepts/missions.md#关联聊天与汇报)。

### 终端与代码审查

- **原生终端**。每个 agent 保留自己的命令行界面和快捷键。[拆分标签页](./assets/chat_split.png)即可让多个 agent 和 Shell 并排运行。
- **项目**。按目录归类对话和任务，拖动窗格调整布局，或打开多个窗口。浅色和深色主题同时应用于界面和终端。
- **文件与改动**。在 agent 的终端旁边[浏览文件](./docs/guide/zh-CN/guides/chats-and-windows.md#在右侧边栏中浏览文件)、预览 Markdown、[审查 Git 改动](./docs/guide/zh-CN/guides/chats-and-windows.md#在右侧边栏中审阅更改)。[查看 diff 截图 →](./assets/changes-diff-0.21.3.png)

### 后台运行与远程访问

- **后台会话**。退出时选择 **保持运行**，后台服务 `runnerd` 会让终端继续运行。重新打开 Runner 即可接回原来的会话。
- **桌面通知**。点击通知，直接打开需要你处理的对话或任务。
- **远程访问**。在侧边栏切换到另一台电脑，或[从手机连接](#移动端)。会话全程端到端加密。

### 工具与自动化

- <a id="runner-cli"></a>**[Runner CLI](./docs/guide/zh-CN/guides/drive-runner-from-agents.md)**。即使桌面应用已关闭，agent 和脚本也能通过 `runner` 发起对话、启动团队并跟进任务。使用 `--json` 获取结构化输出。
- **MCP 与技能**。在设置中为每个 agent 分别[管理 MCP 服务器和技能](./docs/guide/zh-CN/guides/mcp-and-skills.md)。

## 支持的 Agent

| 支持级别 | Agent | 支持范围 |
| --- | --- | --- |
| 一级支持 | Claude Code、Codex、Antigravity CLI、pi | Runner 团队持续测试并跟进上游 CLI 的变更。 |
| 社区支持 | Grok Build、GitHub Copilot CLI、Cursor、OpenCode v2、TRAE CLI（按需启用） | 主要依靠社区反馈和贡献维护适配。 |
| 基础支持 | oh-my-pi | 通过通用适配器运行对话和任务，部分功能受限。 |

[对比各 agent 的功能和平台支持 →](./docs/guide/zh-CN/reference/supported-agents.md)

## 示例 Crew

首次设置时，Runner 会提议创建 **Pair coding**（结对编程）团队。它优先选择两个不同的可用 agent。如果只有一个，两个角色会在独立终端中使用同一个 agent。

- **`@coder`** 负责实现，把改动交给 `@reviewer`。
- **`@reviewer`** 审查改动，把发现的问题反馈给 `@coder`。双方反复修改和复查，直到审查通过。

可以选一个允许 agent 修改文件和运行命令的测试仓库，试试这个目标。

> 修复 README.md 中的失效链接。请 reviewer 逐一核对链接指向的页面。把改动留在工作区，不要提交，方便我查看 diff。

[浏览示例团队](./examples/)，包括开发、写作和视频制作等场景。通过 **小队 → + → 导入模板…** 导入 `.crew.toml` 文件，或运行 `runner crew import <file> --dry-run` 预览导入计划。[导入团队和角色 →](./docs/guide/zh-CN/guides/build-a-crew.md#分享或导入模板)

## 社区

- 加入 [Runner Discord](https://discord.gg/6BrfZdHKNf)，交流使用问题、工作流、Bug 和代码贡献。
- Bug 和功能建议：[GitHub Issues](https://github.com/yicheng47/runner/issues)。
- 感谢 [LINUX DO](https://linux.do) 社区提供交流与开源推广平台。
- 扫码加入 Runner 微信用户群，交流使用问题、工作流和反馈。二维码于 2026-12-22 更新，7 天后过期。如果扫码提示失效，请[提一个 issue](https://github.com/yicheng47/runner/issues/new) 提醒我更新。

<img src="assets/wechat_group_qr.png" alt="Runner 微信用户群二维码" width="200" />

## 支持 Runner

如果 Runner 对你有帮助，欢迎赞助项目的持续开发与维护。

- [![通过爱发电赞助 Runner](https://img.shields.io/badge/%E8%B5%9E%E5%8A%A9%20Runner-%E7%88%B1%E5%8F%91%E7%94%B5-946BE7?style=for-the-badge)](https://afdian.com/a/runnersh) — 推荐中国大陆用户使用，通过微信支付或支付宝付款。
- [![通过 Ko-fi 赞助 Runner](https://img.shields.io/badge/%E8%B5%9E%E5%8A%A9%20Runner-Ko--fi-FF5E5B?style=for-the-badge)](https://ko-fi.com/yichengwang) — 推荐海外用户使用，通过 PayPal 付款。

## 致谢

- **[GPUI](https://github.com/zed-industries/gpui)** — Zed 的 GPU 加速 Rust UI 框架。感谢 Zed 团队构建并开源了 GPUI；Zed 的终端 crate 是 Runner 终端分层的架构参考。
- **[Ghostty / libghostty-vt](https://github.com/ghostty-org/ghostty)**（MIT）— 每一栏底下的终端仿真引擎、VT 解析器、回滚、选区、搜索与输入编码器。
- **[xterm.js](https://github.com/xtermjs/xterm.js)** — 程序化绘制的制表符字形表按其 MIT 声明转录自 WebGL 插件（`crates/runner-app/LICENSE.xterm`）。
- **[Windows Terminal ConPTY](https://github.com/microsoft/terminal)** — Windows 构建按 MIT 声明内置了微软的 `conpty.dll` 和 `OpenConsole.exe`（`crates/runner-app/LICENSE.conpty`）。
- **[Catppuccin](https://github.com/catppuccin/catppuccin)**（MIT）、**[Rosé Pine](https://github.com/rose-pine/rose-pine-theme)**（MIT）、**[Tokyo Night](https://github.com/folke/tokyonight.nvim)**（Apache-2.0）、**[Gruvbox](https://github.com/morhetz/gruvbox)**（MIT）与 **[Solarized](https://ethanschoonover.com/solarized/)**（MIT）— 内置应用与终端主题（`crates/runner-app/LICENSE.themes`）。
- **[Sparkle](https://sparkle-project.org)** — macOS 的更新器。

## 作者

Runner 由 **王逸成**（Yicheng Wang / Jason Wang）编写和维护，GitHub 账号 [@yicheng47](https://github.com/yicheng47)。

## 许可证

MIT。Copyright (c) 2026 Yicheng Wang (Jason Wang)。你可以将 Runner 用于任何用途，包括工作场景和闭源产品，并可自由修改和再分发，只需保留版权声明（见 `LICENSE`）。2026-08-22 至 2026-09-22 期间发布的版本以 GPL-3.0-only 许可证发布，并继续以该许可证提供。
