# 故障排查

先从失败的智能体、更新或连接入手，再检查 Runner 设置与日志。以下步骤会保留现有聊天和任务，帮助你定位问题。

## Runner 无法打开

Runner 在显示窗口前会先启动后台服务（`runnerd`）。若启动失败，会将原因写入 `runner.log`（Windows 上还会显示 **Runner 无法启动** 对话框）。日志位于 macOS 的 `~/Library/Logs/com.wycstudios.runner` 与 Windows 的 `%APPDATA%\com.wycstudios.runner\logs`。

如果另一版本或构建的 Runner 正在使用同一数据目录，新启动的副本会退出而不会强行接管后台服务。请退出另一副本后再重新打开（或点击应用内横幅的 **重试（Try again）**）。

如果 Runner 与仍在运行的后台服务多次断开本地连接，它会暂停自动重连并显示横幅，同时保持所有运行中的会话不中断。点击 **打开日志（Open log）** 检查 `runnerd.log` 与 `runner.log`，再点击 **重试**。

## 安装或更新问题

- **Windows SmartScreen 警告：** 新发布的已签名 Windows 安装包可能触发 SmartScreen 提示；确认下载自 `runnersh.dev` 或 GitHub Releases 官方页面后，选择 **更多信息 → 仍要运行（More info → Run anyway）**。
- **切换 Mac 架构或发布通道：** 每个 macOS 构建只更新到相同架构（Apple Silicon 或 Intel），Preview Nightly 也仅从 `preview-nightly` 更新。要切换架构或离开 Preview Nightly 回到稳定版/nightly，请手动安装目标版本（在 Linux 上，用同版本 nightly `.deb` 覆盖 preview `.deb` 会被 APT 视为降级）。
- **Linux 更新授权或外部升级：** 通过 **设置 → 更新** 安装 `.deb` 需要 polkit（`pkexec`），取消授权或安装失败时可在 **设置 → 关于** 查看安装日志。若 Runner 运行期间 APT 或其他安装程序替换了可执行文件，请先重启 Runner 再检查更新。

## 远程连接超时或无法配对

- **macOS 本地网络权限：** 在 macOS 15+ 上请允许系统的 **本地网络（Local Network）** 权限提示；若此前拒绝过，请在 **系统设置 → 隐私与安全性 → 本地网络** 重新开启 Runner。
- **Linux 防火墙（`ufw`）：** 在主机防火墙中放行 **设置 → 远程访问 → 局域网** 显示的 TCP 端口（默认 `41920`），例如 `sudo ufw allow 41920/tcp`。
- **Windows Defender 防火墙：** 在提示时允许 Runner 通过专用网络；若端口被其他程序占用，可在 **局域网 → 正在监听** 菜单中更换端口。
- **未检测到 Tailscale：** 确认系统 Tailscale（或 Headscale）客户端已运行并连接，再在 **设置 → 远程访问** 中点击 **重新检查（Check again）**。
- **Tailscale MagicDNS 按名称配对不可用或被拒绝：** 确认主机已开启 **Tailscale** 监听并在 **Tailscale → 正在监听** 中开启了 **允许我的设备免链接配对**，两端均登录同一个个人 Tailscale 账号（非带标签或共享设备），且端口一致。在启用了 IP 转发（`net.inet.ip.forwarding` 或 `net.inet6.ip6.forwarding`）的 macOS 上，系统会关闭 `utun` 严格入站校验，因此 Runner 会保持按名称配对关闭（并将该本地转发原因与账号所有者验证失败区分显示）；请开启 Tailscale 监听并改用新的 `runner://pair` 链接或二维码（`runner remote pair`）显式配对。在普通服务用户无法读取 Tailscale 当前配置文件的无界面 Linux 主机上，Runner 会安全拒绝并指引你使用 `runner remote pair`，绝不提权。若主机此前撤销过该设备，请改用新的 `runner://pair` 链接、二维码或允许的中继 PIN 显式配对。
- **MagicDNS 配对确认中断：** 如果 Runner 在发送凭证后显示了本次尝试的入站密钥指纹，请勿直接重试。请在主机刷新 **电脑与手机** 列表或运行 `runner remote devices`，按该精确的 **入站** 指纹核对（忽略显示名称，也不要与双向行上的出站指纹混淆）。仅在成功拉取列表并确认该指纹不存在时再按名称重试；若该密钥已存在，请对该精确入站指纹执行 `runner remote revoke "<fingerprint>"`（保留反向访问），再使用新链接、二维码或中继 PIN 显式配对。
- **中继 PIN 被锁定或设备不被识别：** 连续五次输错中继 PIN 会锁定输入，需在 **设置 → 远程访问 → Runner 中继** 点击 **解锁（Unlock）**（已配对设备和一次性链接仍可用）。若连接提示本机未被识别，请先核对主机指纹，再选择 **重新配对** 或 **忘记**。
- **同一台电脑显示为独立的入站和出站行：** 分开显示是安全的，所有现有配对都会继续正常工作——Runner 仅在验证了入站安装身份与出站主机密钥存在唯一一对一匹配时才显示 **双向（Both ways）**，绝不仅凭电脑名称合并。在两端升级后，请从另一台电脑作为客户端重新连接一次，以便主机在后台完成安装身份验证；若同一安装实例存在多个入站密钥，保持分开显示本身没有问题，仅在确实想终止某条授权时再撤销该密钥（若此后仅剩一条已验证的入站密钥，对应条目会自动合并为 **双向**）。
- **无法保存撤销结果：** 若 Runner 无法将撤销写入磁盘（例如信任文件被占用或损坏无法读取），该密钥在 Runner 运行期间会立即保持受限，且对应行会保留以便重试，同时提示完整重启后台服务前可能丢失未保存的限制，直到重试保存成功。
- **日志：** 直连失败与线路探测记录会写入 `runnerd.log`。

## Codex 启动慢，或聊天状态不够详细

Codex 可能在每次启动时下载远程插件目录。关闭 **设置 → 智能体 → Codex → 启动 → 远程插件目录** 可跳过下载（目录插件也将不再加载），重启新会话后生效。

对于 Copilot CLI，关闭 **聊天中的状态钩子** 会让聊天回退为终端活动；重新开启即可恢复详细状态。Codex（0.164.0+）、Claude Code（2.1.295+）、pi（1.1.0+）、Grok（1.0.89+）、OpenCode v2（2.1.0+）与 Antigravity CLI 直接使用原生 OSC 7501 状态——如果 Claude Code、pi 或 Grok 回退到了终端活动，请检查环境变量或配置中是否设置了 `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1`、`PI_PROGRAM_STATUS=0` 或 `~/.grok/config.toml` 中的 `program_status = "off"`。

## 找不到智能体或无法启动

1. 先在常用终端中运行该智能体，确认可以启动并已完成登录。
2. 打开 **设置 → 智能体（Settings → Agents）**，确认已启用该运行时并点击 **刷新（Refresh）**（若不在 `PATH` 中，使用 **浏览** 指定路径）。
3. 检查工作目录与所选模型对该智能体和账号是否有效。
4. 阅读终端中的登录、目录信任或提供商报错。

Windows 上，npm 打包的 CLI 需要 Node.js，Claude Code 和 pi 的 bash 工具需要 Git for Windows。平台要求与最低版本见[支持的智能体](../reference/supported-agents.md)。

## 找不到 runner 命令

打开 **设置 → 通用 → 命令行（Settings → General → Command line）** 检查 CLI 安装状态（macOS 必要时点击 **安装**；Windows 在更新用户 `PATH` 后请重新打开一个终端）。

检查 Shell 解析到的命令路径：

```sh
command -v runner
runner --version
```

PowerShell：

```powershell
Get-Command runner
runner --version
```

如果 `PATH` 中有其他名为 `runner` 的可执行文件排在前面，请调整 `PATH` 顺序或使用设置中显示的路径，并重启继承了旧环境的智能体会话。

## 沙箱阻止访问 Runner

退出码 `5` 表示调用方沙箱阻止了访问 Runner 本地服务，并不代表 Runner 已关闭。请让调用方智能体通过宿主权限机制在沙箱外重试同一命令。退出码 `3` 表示 Runner 未运行，请打开 Runner 后重试。详见[退出码](drive-runner-from-agents.md#退出码)。

## 已停止的对话未恢复

检查 **设置 → 通用 → 启动时恢复运行中的智能体**：只有关闭时仍在运行的智能体会自动恢复，手动停止的聊天需要点击 **恢复（Resume）**。

如果直接对话显示 **Codex 无法连接**，说明 Codex 启动时未能连接到工作区服务。点击 **显示错误详情** 可查看 Codex 的原始消息和错误代码。请检查网络连接或 VPN，然后点击 **恢复**。Runner 会等待你手动重试，如果有已保存的对话，就会重新打开它。

查看终端报错，如果智能体在恢复时立刻退出，可在 `runnerd.log` 中搜索 `resume of` 和会话 ID（分享日志前请删除隐私内容）。任务成员的 **重新启动（Restart）** 会有意开始全新对话——需要延续历史请使用 **恢复**；已归档工作请先从 **设置 → 已归档** 还原。

## 任务看起来空闲或消息流监控结束

打开成员终端，检查是否停在登录、审批提示或卡住的命令上。使用 CLI 监听（`runner mission feed <mission-id> --watch`）时，运行 `runner mission show <mission-id> --json` 并查看 stderr；当所有会话停止、任务结束或连接断开时监听会退出。如果只想阻塞等待任务进入可汇报状态，请改用 `runner mission wait <mission-id>`。

## MCP 或技能修改未出现

切换 MCP 注册或全局技能开关后，请启动新会话以重新加载配置文件。在 **设置 → 智能体** 中核对所选智能体与文件路径，外部编辑后点击 **刷新**。详见 [MCP 服务器与技能](mcp-and-skills.md)。

## 智能体 CLI 版本过旧或检测到 OpenCode v1

Runner 要求 Codex **0.164.0+**、Claude Code **2.1.295+**、pi **1.1.0+**、Grok **1.0.89+** 以及 OpenCode v2 **2.1.0+**。启动过旧的智能体（或在被拒绝的聊天卡片上点击 **更新**）会先运行更新程序再启动。若 Codex 在首轮对话前拒绝启动参数，请在已停止卡片上点击 **更新 Codex**。

Runner 仅支持带 `--standalone` 的 **OpenCode v2（2.1.0+）**。若 `PATH` 中为 OpenCode v1（`0.15.x` 或 `1.x`），**OpenCode v2** 会留在 **未安装** 列表中——请从 [opencode.ai/v2/docs](https://opencode.ai/v2/docs) 安装 OpenCode v2，或在 **设置 → 智能体 → OpenCode v2 → 可执行文件** 指定 2.1.0+ 二进制后点击 **刷新**。

如果后台智能体安装任务显示 **可能正在等待你的输入**，请打开后台任务胶囊并点击 **回答（Answer）** 聚焦安装终端；若停止更新导致可执行文件损坏，可在任务行点击 **重新安装（Reinstall）**。

## 智能体在 macOS 上无法使用麦克风

在 macOS 上运行在 Runner 内的智能体或终端程序启动语音功能时，请同意系统的 **Runner** 麦克风权限提示。若此前拒绝过，请在 **系统设置 → 隐私与安全性 → 麦克风** 重新开启 **Runner** 并重启语音会话。

## Linux SSH 与桌面说明

在 Linux 上通过 SSH 使用 CLI 且未打开桌面应用时，请先运行 `systemctl --user start runnerd` 启动用户服务，并在 CLI 报错时用 `systemctl --user status runnerd` 检查状态。图形依赖、桌面通知与 systemd 服务配置见 [`main` 上的 Linux 开发说明](https://github.com/yicheng47/runner/blob/main/docs/arch/linux.md)。

## Windows WSL2 智能体无法启动或未找到

1. **检测到 WSL1：** 运行 `wsl --set-version <distro> 2` 升级默认发行版，再在 **设置 → 智能体** 的 **WSL2** 卡片点击 **唤醒并刷新（Wake & refresh）**。
2. **Windows 互操作已禁用：** 确认 `/etc/wsl.conf` 中包含 `[interop] enabled=true`，运行 `wsl --shutdown` 后点击 **唤醒并刷新**。
3. **登录 `PATH` 中未找到智能体 CLI：** Runner 会探测默认 WSL 用户的登录 Shell（`~/.profile`、`~/.bash_profile` 或 `~/.zprofile`）。请在登录配置中初始化版本管理器（`nvm`、`fnm`、`mise`、`volta`），在登录 Shell 中确认 `command -v <agent>` 可用后点击 **唤醒并刷新**。
4. **“文件”或“更改”面板中的 WSL2 目录处于已停止状态：** 点击侧边面板中的 **唤醒 WSL2**（或启动任意 WSL2 会话）即可浏览 `\\wsl.localhost\<distro>\…` 目录。

## 收集有用的错误报告

在 **Runner → 关于 Runner**（macOS）或 **设置 → 关于** 查看版本，并通过 **设置 → 关于 → 打开日志文件夹**（macOS 为 **在访达中显示日志**）定位日志目录。在 [GitHub issue](https://github.com/yicheng47/runner/issues/new) 中附上 Runner 版本、操作系统、智能体 CLI 版本、复现步骤、可见报错及脱敏后的日志片段。收集完证据前请保留原始会话与日志。
