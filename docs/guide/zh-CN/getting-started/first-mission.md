# 第一个任务

使用 **Pair coding** 起步小队完成一个小任务：`@coder` 负责实现，`@reviewer` 负责检查差异，双方的交接记录在同一条共享消息流中。

![小队模板与运行中任务的关系：成员终端与共享消息流](https://runnersh.dev/diagrams/docs/crew-vs-mission-zh.svg)

## 准备小队和文件夹

首次启动的 **设置引导** 会提议创建 **Pair coding**（包含 `@coder` 和 `@reviewer`），在可用时自动匹配两个不同的智能体，或在只有一个可用时共用同一智能体。随时可在左侧边栏打开 **小队（Crews）** 查看或修改，或参考[组建小队](../guides/build-a-crew.md)创建自己的团队。

第一次尝试建议选择一个小型仓库或测试文件夹。在 Git 仓库中，可通过启动器的 **检出（Checkout）** 控件保留在 **主检出**、选择已有工作树，或选择 **新建工作树…（New worktree…）** 在 `.worktrees/` 下为任务创建隔离的关联工作树。同一任务内的所有成员共享所选目录。

> [!WARNING]
> 任务中的智能体以宽松权限运行（受支持运行时为 Bypass 模式，pi 为受信任工作区），可直接编辑文件并执行命令而无需逐次确认。请选择你愿意交给小队修改的目录与目标。

## 启动任务

1. 按 **⇧⌘M** / **Ctrl+Shift+M**（或在启动器中选择 **任务**，或在某个小队页面点击 **启动任务**）。
2. 选择 **Pair coding**。
3. 输入具体目标，例如：

   ```text
   Create a short PROJECT-TOUR.md explaining the top-level folders in this repository. Inspect the files before writing. The reviewer should check every claim against the repository and send corrections to the coder. Make no code changes, commits, pushes or pull requests. Leave the final diff for me to inspect.
   ```

   按 **⇧Enter** / **Shift+Enter** 换行。

4. 确认目标下方的 **项目**、文件夹与 **检出**。
5. 按 **Enter** 或点击 **启动任务（Start mission）**。

Runner 会为每个槽位启动一个真实终端，并下发任务目标、角色指令与团队约定。`@coder` 开始实现，`@reviewer` 等待 `@coder` 交接差异后再审查。

## 跟进与引导小队

- **消息流与终端：** 在 **动态（Feed）** 中跟进成员交接、状态更新和提问。打开任意成员标签页即可查看其完整终端；按 **⌘[** / **Ctrl+[** 和 **⌘]** / **Ctrl+]** 在消息流与已打开的成员标签页间切换。
- **给小队发消息：** 使用消息流底部的输入框补充要求。在开头输入 `@` 可指定一名或多名收件人（定向消息仅唤醒对应成员）；不指定收件人则会广播给全队。
- **回答提问：** 成员调用 `runner ask` 时，直接在消息流的问题卡片上点选答案（如果问题已过时，可在卡片标题栏点击 **忽略（Dismiss）**，需要时点击 **重新打开（Reopen）**）。
- **审阅改动：** 在右侧边栏打开 **更改（Changes）**（**⇧⌘G** / **Ctrl+Shift+G**），无需离开任务即可查看小队的 Git 差异。

“已完成”消息本身不会自动停止智能体进程，请自行核对最终差异与验证结果后再结束任务。

## 停止与归档

完成后点击 **停止（Stop）**（也可在 **会话** 面板中单独停止或恢复某个成员）。**恢复（Resume）** 会续接已停止的对话；对单个槽位点击 **重新启动（Restart）** 则使用当前角色配置开启全新对话。

归档任务可将其移出活跃列表。如果归档会清空 Runner 创建的 `.worktrees/` 文件夹，确认框会提供清理干净目录的选项并保留分支。已归档任务随时可在 **设置 → 已归档（Settings → Archived）** 中还原。等效 CLI 命令如下：

```sh
runner mission list
runner mission stop <mission-id>
runner mission archive <mission-id>
```

停止或归档任务不会撤销仓库中的文件改动。

接下来：了解[编排机制](../orchestration/how-it-works.md)，并浏览全部六种[编排模式](../orchestration/patterns.md)。
