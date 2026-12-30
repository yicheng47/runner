# 安装 Runner

安装 Runner 并连接智能体 CLI，即可开始独立聊天与多智能体小队协作。Runner 提供原生工作区、终端和协作消息总线；各个智能体 CLI 保留自己的模型连接和订阅账号。

[![观看 Runner 概览：独立聊天、小队协作、差异审阅与手机远程控制](https://runnersh.dev/videos/docs/overview-zh.webp)](https://runnersh.dev/videos/docs/overview-zh.mp4)

![快速开始流程：安装 Runner、配置智能体 CLI、启动聊天或小队任务](https://runnersh.dev/diagrams/docs/quick-start-zh.svg)

## 下载应用

从 [Runner 下载页](https://runnersh.dev/zh-CN/downloads/)或 [GitHub Releases](https://github.com/yicheng47/runner/releases/latest) 下载最新稳定版。

| 平台 | 安装包 | 系统要求 |
| --- | --- | --- |
| macOS | 已签名并公证的 `…-arm64.dmg`（Apple Silicon）或 `…-x64.dmg`（Intel） | macOS 12 或更高版本 |
| Windows | 已签名的 `Runner-Setup-…-x64.exe` | Windows 10 1809 或更高版本，x64 |
| Linux（测试版） | 已签名的 `Runner_…_linux-….deb` 或 `.tar.gz` | glibc 2.35+（Ubuntu 22.04+），内核 5.3+，ARM64 或 x86_64 |

- **macOS：** 打开磁盘映像，将 Runner 拖入“应用程序”并启动。如果不确定芯片类型，可在 **苹果菜单 → 关于本机** 查看（Intel 构建尚未在 Intel 硬件上实机验证）。
- **Windows：** 运行安装程序并从开始菜单启动 Runner。暂不支持 Windows ARM64。
- **Linux（测试版）：** 在 Debian 或 Ubuntu 上运行 `sudo apt install ./Runner_<version>_linux-<arm64|x64>.deb`；在其他发行版上解压 tarball 并运行 `install.sh`。Linux 支持已在 Ubuntu 26.04 ARM64 虚拟机上验证，原生硬件、x86_64 与其他发行版仍处于测试阶段。详情见 `main` 上的 [Linux 构建与安装说明](https://github.com/yicheng47/runner/blob/main/docs/arch/linux.md)。

## 设置智能体

首次启动时，**设置引导（Setup）** 会检测已安装的智能体 CLI，并在至少有一个可用智能体就绪时提议创建 **Pair coding** 起步小队。你随时可以从 **设置 → 智能体 → 打开引导** 重新打开它。

1. 在 **设置引导** 或 **设置 → 智能体** 中点击未安装智能体旁的 **安装（Install）**，在 Runner 终端中运行提供商的安装脚本（或点击 **指南（Guide）** 按手动步骤安装）。
2. 在终端中运行该智能体（或在引导页点击 **打开终端（Open terminal）**），完成登录或模型提供商配置。
3. 若为手动安装，请在引导页点击 **重新检查**（或在 **设置 → 智能体** 中点击 **刷新**），确认该智能体已启用。若可执行文件不在 `PATH` 中，点击 **浏览** 指定路径。

在 Windows 上，智能体默认原生运行，无需 WSL（Claude Code 与 pi 的 bash 工具需要 Git for Windows；通过 npm 安装的 CLI 需要 Node.js）。在启用 WSL2 与 Windows 互操作后，你也可以在 **设置 → 智能体** 中将四个一级智能体（**Codex**、**Claude Code**、**Antigravity CLI**、**pi**）切换至默认 **WSL2** 发行版运行。各平台与智能体要求见[支持的智能体](../reference/supported-agents.md)。

## 启用 runner 命令

打开 **设置 → 通用 → 命令行（Settings → General → Command line）** 检查 `runner` CLI。对于交互式聊天它是可选的；如果要从 Shell、脚本或其他智能体操作 Runner，则需要它。

- **macOS：** 若 `~/.local/bin` 或可写的 `/usr/local/bin` 已在登录 `PATH` 中，Runner 会自动安装链接；否则点击 **安装（Install）**。
- **Windows：** Runner 会将命令目录加入用户 `PATH`；重新打开一个终端即可生效。
- **Linux：** 安装包会直接提供 `runner`、`runnerd` 与 `runner-app`（tarball 安装使用 `~/.local/bin`，`.deb` 包使用 `/usr/bin`）。

在新终端中验证命令：

```sh
runner --version
runner help
```

在同一区域保持开启 **供智能体使用的 Runner 技能（Runner skill for agents）**，检测到的智能体就会自动知道如何阅读 `runner help agents` 并通过 CLI 协作。

## 更新

打包构建会自动检查更新并原位升级，保留所有设置、聊天和任务。有可用更新时，点击左侧边栏 Runner 名称旁的更新图标（或打开 **设置 → 更新**）。选择 **重启以更新（Restart to update）** 会切换到新版本并自动恢复此前运行中的会话。在 **所有电脑** 中，即使当前正在查看远程聊天或任务，左侧边栏更新图标与就绪弹层仍可用于更新 **本机**；单机远程窗口会隐藏该侧边栏图标，但本机 **设置 → 更新** 依然可用。

稳定版、Nightly 与 Preview Nightly 共用同一数据目录，切换通道时设置与历史记录都会保留。如果更新失败，或需要查看 SmartScreen、Linux 与 SSH 相关说明，请参阅[故障排查](../guides/troubleshooting.md)。

接下来：[第一次聊天](first-chat.md)或[第一个任务](first-mission.md)。
