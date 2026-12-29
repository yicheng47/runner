# 任务

任务将一名或多名智能体围绕同一目标组织起来，为每位成员配备真实终端，并提供共享消息流（**动态 / Feed**）、右侧边栏工具（**会话**、**文件**、**更改**）以及可选的终端抽屉（**⌥F12** / **Alt+F12**）。

## 目标、成员与检出

按 **⇧⌘M** / **Ctrl+Shift+M** 选择已保存的[小队](crews.md)（或选择 **空任务** 逐个添加角色），输入目标并确认项目与检出。每位成员都会收到任务目标、角色指令、团队约定与协作规则；在受支持的运行时（**Claude Code**、**pi**、**OpenCode v2**、**oh-my-pi**）上，指令通过 CLI 原生指令通道加载，在上下文压缩后依然有效。

同一任务中的所有成员共享所选目录。在 Git 仓库中，可在启动器选择 **检出 → 新建工作树…**（或在 CLI 中使用 `--worktree <branch>`），在 `.worktrees/` 下为任务创建隔离工作树。随时点击任务标题栏的 **标题 ▾**（**⌘I** / **Ctrl+Shift+I**）即可查看所属小队、状态、工作树与任务 ID。

## 动态、附件与收件箱推送

**动态（Feed）** 在持久日志中记录消息、结构化提问、回答和生命周期事件。通过底部输入框指挥团队——以 `@` 开头选择收件人标签（仅唤醒指定成员），或不选收件人直接广播。在本地和远程任务中，你都可以粘贴截图、拖入文件或点击 **添加文件（Attach files）**（最多 8 项，单个文件上限 10 MiB，远程主机单批上限 32 MiB）；远程消息流会自动流式加载图片缩略图、在全尺寸查看器中提供 **保存图片…**，并支持直接从主机保存文件（旧版主机保留附件计数提示与纯文本发送）。在本地任务中，消息与问题卡片里指向工作区文件的 Markdown 图片引用也会直接内联渲染（点击未加链接的图片可全尺寸查看），远程图片链接则保持为替代文本标签而不自动拉取。

当成员使用 `runner ask` 提问时，在消息流的问题卡片上直接选择答案（也可点击 **忽略（Dismiss）** 清除提醒而不回复，需要时点击 **重新打开（Reopen）**）。有新消息到达时，Runner 会直接向收件人终端推送 `[inbox]` 通知；如果终端输入框中留有未发送草稿而暂缓了投递，窗格会显示 **收件箱等待中（Inbox waiting）**，便于你先发送或清空草稿，或点击 **立即投递（Deliver now）**（未发送的草稿可能会随通知一并提交）。

## 关联聊天与汇报

当 Runner 聊天中的智能体运行不带 `--project` 的 `runner mission start` 时，Runner 会将该任务归类到当前聊天的项目（或最近记录），并在左侧边栏将其关联到该聊天。你也可以在侧边栏中或使用 `runner mission link` / `unlink` 手动关联或解除关联（见[聊天下方的关联任务](../guides/chats-and-windows.md#聊天下方的关联任务)）。

Runner 会跟踪任务的实时状态——**工作中（Working）**、**需要你处理（Needs you）**、**失败（Failed）**、**已中断（Interrupted）**（Runner 重启时有成员处于轮次中途）、**已空闲（Settled）**（所有成员空闲且无待处理提问）或 **已结束（Ended）**——每当任务进入 **需要你处理**、**失败**、**已中断** 或 **已空闲** 时，Runner 会向关联聊天发送一行简短的 `[runner]` 汇报：

```text
[runner] Mission 01M6DD9ZQK4R8V2TBN5C7XW3EH "Fix the login bug" needs you. Read it with runner mission show 01M6DD9ZQK4R8V2TBN5C7XW3EH.
[runner] Mission 01M6DD9ZQK4R8V2TBN5C7XW3EH "Fix the login bug" was interrupted by a Runner restart. Read it with runner mission show 01M6DD9ZQK4R8V2TBN5C7XW3EH.
```

汇报会等待关联聊天空闲后再送达（若草稿暂缓了投递，会显示 **报告等待中（Report waiting）**）。成员之间的日常交接不会打扰关联聊天。使用 `--no-report` 可保留关联但不自动汇报；在 Runner 外部的脚本中，可使用 `runner mission wait <mission-id>` 阻塞等待同样的状态变化。

## 权限与生命周期

任务会话始终以宽松权限运行（受支持运行时为 Bypass 模式，pi 为受信任工作区），让小队无需逐次审批即可协作；设置中的聊天权限开关不会限制任务。

- **停止 / 恢复 / 重新启动：** 可停止整个任务，或在 **会话** 面板中操作单个槽位。**恢复** 续接已保存对话；对槽位执行 **重新启动** 则按当前角色配置开启全新对话。
- **归档 / 还原：** 归档会停止运行中的成员并将任务移至 **设置 → 已归档**（若清空了 Runner 创建的干净 `.worktrees/` 文件夹，会提供删除文件夹并保留分支的选项）。停止或归档绝不会撤销仓库修改。
- **已配对远程节点：** 在任务外可使用 `runner node list` 查看已配对电脑、用 `runner node show <node>` 查看其项目、小队、角色与运行时、用 `runner --node <node> session list|start|show` 查找或启动主机直接聊天，并通过 `runner --node <node> mission list|show|start|add-role|remove-role|stop|resume|archive|rename|pin|unpin|move|link|unlink|feed|dismiss-question|reopen-question|answer` 在远程主机上启动、查看和管理任务（`mission link` 需通过 `--chat <session>` 指定目标主机同一项目中的直接聊天 ID，远程 `mission feed` 读取最近一个有界窗口；见[操作已配对的远程节点](../guides/drive-runner-from-agents.md#操作已配对的远程节点)）。

实用团队工作流见[编排机制](../orchestration/how-it-works.md)与[编排模式](../orchestration/patterns.md)。
