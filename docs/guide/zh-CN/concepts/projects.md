# 项目

项目用于在左侧边栏中归类相关的聊天与任务，并可绑定可选的默认工作目录。经常在某个代码库工作时可为其绑定目录，也可留空目录以归类某个主题、调研或跨仓库工作。

## 创建与整理项目

左侧边栏默认显示 **项目（Projects）** 视图（包含 **置顶**、**项目** 和 **最近**）；按 **⌘.** / **Ctrl+.** 切换到 **活动（Active）** 视图，可在保留原有项目归类的前提下跨项目查看运行中的会话、角色分组和待处理事项。

点击 **项目** 旁的 **+**——或在命令面板（**⇧⌘P** / **Ctrl+Shift+P**）中运行 **新建项目（New project）**——即可直接新增项目。输入名称，并按需点击 **浏览（Browse）** 绑定目录（在远程电脑上会打开远程文件夹浏览器）。右键或点击项目行上的 **⋯** 并选择 **编辑项目（Edit project）**，可随时修改名称或目录。

通过某个项目的 **+** 启动聊天或任务时会归入该项目；按 **⌘N** / **Ctrl+N** 打开启动器则可随时搜索切换项目。选择已绑定目录的项目会自动填入其目录，你仍可通过 **更改（Change）** 和 **检出（Checkout）** 切换子目录或 Git 工作树。

也可以通过 CLI 管理项目：

```sh
runner project create "Research"
runner project create "My app" --path /absolute/path/to/my-app
runner project update "Research" --path /absolute/path/to/research
runner project update "Research" --clear-path
runner session start --runtime codex --project "My app"
runner mission start --crew "Pair coding" --project "My app" --title "README review" --goal "Review the README for accuracy."
```

在 Windows 上请使用绝对路径（例如 `C:\Users\you\src\my-app`），含空格的路径需加引号。

## 目录匹配与工作树

在 Runner 聊天中运行不带 `--project` 的 `runner mission start` 会继承该聊天的项目（或最近记录）并与之关联。在 Shell 中启动或运行 `runner session start` 时，只要启动目录位于已绑定项目内（或该仓库的关联 Git 工作树中），就会自动归入该项目。组合 `--project` 与 `--cwd` 可在归类到指定项目的同时于另一目录启动。

项目只是侧边栏分组，并非隔离沙箱——同一文件夹中的多个会话会共享文件。需要隔离时，请使用 `--worktree <branch>`（或在启动器选择 **检出 → 新建工作树…**）在 `.worktrees/` 下创建独立工作树。在不同项目间移动聊天或任务只改变侧边栏归类，不会移动磁盘文件。

## 移除项目

删除空项目会立即移除。删除包含聊天或任务的项目时，系统会询问 **保留在“最近”中（Keep in Recents）**（默认选项，将标签页与关联任务移至 **最近** 而不停止运行中的会话）或 **归档标签页（Archive tabs）**（停止并归档其中的全部项目）。删除项目绝不会修改磁盘文件。在 CLI 中，使用 `runner project delete <project> --keep-members` 可保留成员并移至最近记录。

完整项目命令见 [CLI 参考](../reference/cli.md#runner-project)。
