# 会话

会话是在真实终端中运行的单个编程智能体或 Shell。每个直接聊天都有自己的会话，每个运行中的任务成员同样如此。

智能体 CLI 提供自身的终端界面、登录态、斜杠命令与对话历史；Runner 托管终端、跟踪状态，并记录恢复所需的对话 ID。[角色](roles.md)是可复用模板，会话是一次实际运行。

## 状态与元数据

智能体会话通过原生状态信号或终端活动报告 **工作中**、**空闲**、**需要你处理**（审批或提问）和 **错误** 状态——各运行时差异见[支持的智能体](../reference/supported-agents.md)。空闲状态表示当前轮次结束，不代表检查已通过。普通 Shell 终端直接显示前台程序标题，不显示智能体状态标记。

点击聊天窗格的 **标题 ▾**——或按 **⌘I** / **Ctrl+Shift+I**——可打开信息弹层，查看运行时、模型、思考强度、工作树或工作目录、当前 Claude 账号（如适用）、`session_key` 以及角色系统提示词。在 Windows WSL2 会话中，还会显示 Linux 发行版、宿主机路径与 Linux 工作目录。

在 Shell 或其他智能体中，可使用 `runner session`（`start`、`list`、`show`、`capture`、`send`、`send-key`、`stop`、`resume`、`restart`、`archive`、`unarchive`、`rename`、`pin`、`unpin`、`fork`）。在任务外，可配合 `--node <node>` 对已配对远程电脑执行 `start`、`list`、`show`、`stop`、`resume`、`restart`、`archive`、`rename`、`pin`、`unpin` 与 `fork`（已归档查询、`unarchive` 与终端读写保留在本机）。详见[查找并抓取活动会话](../guides/drive-runner-from-agents.md#查找并抓取活动会话)与[操作已配对的远程节点](../guides/drive-runner-from-agents.md#操作已配对的远程节点)。

## 终端链接与图片

悬停在 URL 或文件路径上并 **⌘ 点击** / **Ctrl 点击** 即可打开：网页链接在浏览器中打开，本地文件路径（支持 `:line`、`(line,col)` 与 `#Lline` 行号后缀）默认通过 **Runner 预览** 在右侧边栏打开，或在所选外部编辑器中打开——可在[设置 → 通用 → 文件链接](../guides/appearance.md#文件链接)中调整。

本地终端支持 Kitty 图形协议程序（如 `kitten icat`、`chafa`）输出的内联图片与动图，并支持像素级鼠标报告。当程序捕获鼠标时，按住 **Shift** 拖动可选择文本，按住 **Shift** 滚动滚轮可查看终端的历史输出。远程终端仅显示文本，且关闭应用重新连接后此前的内联图片不会保留。

## 生命周期操作

| 操作 | 效果 |
| --- | --- |
| **停止（Stop）** | 结束进程并保留会话以便恢复 |
| **恢复（Resume）** | 在运行时支持的情况下继续已保存对话 |
| **重新启动（Restart，任务槽位）** | 为该任务成员开启全新对话 |
| **分叉（Fork）** | 从当前对话创建新聊天（仅受支持运行时） |
| **归档（Archive）** | 停止聊天并移入 **设置 → 已归档**（保留历史） |

Shell 没有停止、恢复或重启控制——按 **Ctrl+C** 中断命令，退出 Shell 或点击 **×** 会立即关闭窗格而不归档。

## 多账号、退出与恢复

配置多个 [Claude Code 账号](../guides/claude-accounts.md)时，新聊天、恢复和分叉使用当前账号，运行中的会话保持原账号（显式设置的 `CLAUDE_CONFIG_DIR` 优先生效）。

Runner 后台服务（`runnerd`）独立于窗口托管进程。在 **设置 → 通用 → 退出 Runner 时** 中可选择 **每次询问**、**保持运行** 或 **停止会话**。计划退出或更新后，**启动时恢复运行中的智能体** 会自动恢复关闭前仍在运行的智能体，不会重启你手动停止的聊天。在 Windows 上，每个 WSL2 会话在创建时固定其 `(distro, user)`，并在启动或恢复时按需唤醒 WSL2。如果启动或恢复失败，请参阅[故障排查](../guides/troubleshooting.md)。
