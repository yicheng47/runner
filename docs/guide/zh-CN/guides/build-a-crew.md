# 组建小队

创建可复用角色，将其组成小队，并明确成员之间的交接。第一个团队只需一个 coder 和一个 reviewer。

## 创建角色

从左侧边栏切换器的 **团队（TEAM）** 下打开 **角色（Roles）**，点击 **+** → **新建角色（New role）** 创建两个角色。每个角色选择已安装并登录的智能体。可以都使用同一运行时，也可以混用提供商；每个都需要可正常工作的安装。

| 角色 | 建议指令 |
| --- | --- |
| Coder，代号 `coder` | 实现请求的修改，遵循本地模式，运行相关检查并修复审查发现的问题。严格遵守目标范围。 |
| Reviewer，代号 `reviewer` | 阅读简报与工作区差异。用文件和行号报告必须修复的缺陷，或明确说明审查通过。不要编辑文件。 |

若代号已存在，请使用已保存角色或选择其他代号。角色提示词不要包含具体任务要求，以便在直接聊天中也可复用。

## 组合小队

1. 从左侧边栏切换器的 **团队（TEAM）** 下打开 **小队（Crews）**，点击 **+** → **新建小队（New crew）** 并命名。
2. 添加 coder 和 reviewer 角色，为槽位指定不同代号。
3. 检查每个槽位的运行时、模型与推理强度。除非需要覆盖，否则保留继承值。若更改运行时，请重新检查该运行时的模型和推理强度。
4. 添加团队约定，例如：

   ```text
   The coder implements; the reviewer waits for a handoff. Before editing, the coder checks repository instructions and existing changes. The coder sends the reviewer a summary, changed files and checks run. The reviewer checks the working-tree diff without editing. Repeat until the review is clean. Leave all changes uncommitted unless the mission goal explicitly authorizes commits or a pull request. Ask the person if a decision changes scope.
   ```

团队约定适用于任务中的每个成员。角色提示词描述职责；约定描述这些职责如何衔接。

## 为小队设定目标

启动任务时说明具体成果、工作目录、应运行的检查，以及是否允许提交、推送或发布。例如：“为报告的解析错误添加回归测试，修复错误，并由 reviewer 验证两者。保留未提交的修改。”

每次任务的成员仍共享同一个目录。如需把某次运行与主检出隔离，直接在启动器的 **检出（Checkout）** 控件中选择现有 Git 工作树或 **新建工作树…（New worktree…）**（或在 CLI 中使用 `--worktree`），无需手动创建工作树；在同一检出内协作时，仍应避免在没有明确负责人的情况下让多名成员重叠编辑同一文件。

## 分享或导入模板

可以通过左侧边栏小队行的右键菜单（**导出模板…**）、小队详情页的 `⋯` 菜单或 `runner crew export <crew> -o team.crew.toml` 将现有小队导出为 `.crew.toml` 文件。导出的文件包含小队名称、团队约定、槽位与引用角色，不包含本机工作目录、环境变量、自定义命令或内部 ID。

通过 **小队 → + → 导入模板…**（或空状态下的 **导入…**，均支持拖放与文件选择器）导入下载或分享的 `.crew.toml` 文件时，预览弹窗允许先以源码或渲染视图阅读每段提示词与团队约定，将缺失的运行时切换为本机已安装的智能体，确认后再创建。在终端中运行 `runner crew import team.crew.toml` 会直接创建小队与全新角色而不会覆盖已有角色；如需先查看计划而不写入，请加上 `--dry-run`。

## 使用示例

### 结对编程起步小队

全新安装不再在尚未安装任何智能体前预置小队。首次 **设置引导** 会在检测到可用智能体时提议创建 **Pair coding**，这是一个双角色审查流程，并尽可能为两个槽位分配不同的可用运行时（优先默认与已登录的智能体），或在一个可用时共用同一运行时。随时可在 **小队（Crews）** 中切换任一槽位的智能体，或在尚无小队时从 **设置 → 智能体** 点击 **打开引导**。

| 角色 | 职责 | 模板 |
| --- | --- | --- |
| **@coder** | 创建任务分支，实现修改，运行检查，将差异交给 reviewer，并修复问题。 | [pair-coding.crew.toml](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml) |
| **@reviewer** | 检查工作区差异，以文件与行号报告必须修复的问题，不编辑代码。 | [pair-coding.crew.toml](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml) |

[pair-coding.crew.toml](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml) 中的团队约定要求在任务分支工作，并在提交前通过审查。除非任务目标明确授权 Git 操作，否则修改保持未提交；合并始终需要操作者指令。

### 更多小队

仓库按研发、社交媒体、视频制作与趣味游戏四个分类提供精选 `.crew.toml` 模板，每个目录附带一份示例 `goal.md`：

- **研发（Dev）**
  - [Neon Trio](https://github.com/yicheng47/runner/blob/main/examples/neon-trio/neon-trio.crew.toml)（作者主力小队）：Antigravity 实现 + Codex 审查 + Codex 实机 QA 的流水线交付团队。
  - [Claude Duo](https://github.com/yicheng47/runner/blob/main/examples/claude-duo/claude-duo.crew.toml)：Claude Code 实现与 Codex 审查的跨提供商双人开发小队。
  - [Brainstorm Crew](https://github.com/yicheng47/runner/blob/main/examples/brainstorm-crew/brainstorm-crew.crew.toml)：Antigravity、Claude Code 与 Codex 各自独立拟定方案并交叉验证，收敛为一份完整规格。
  - [Review Panel](https://github.com/yicheng47/runner/blob/main/examples/review-panel/review-panel.crew.toml)：由一位主审带领 Claude Code 与 Codex 两位独立审查员并行审查同一份 diff。
  - [Pair coding](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml)：不固定模型的轻量起步结对小队。
- **社交媒体（Social Media）**
  - [X Promotion Crew](https://github.com/yicheng47/runner/blob/main/examples/x-promotion/x-promotion.crew.toml)：由组织者、仅操作浏览器的侦察员与撰稿人组成，用于发现高信号讨论并起草经核验的回复。
- **视频（Video）**
  - [Release Video Crew](https://github.com/yicheng47/runner/blob/main/examples/release-video/release-video.crew.toml)：由导演、Remotion 剪辑与基于缩略图网格的视觉 QA 组成的发布视频制作小队。
- **趣味游戏（Gaming / Fun）**
  - [Tic-Tac-Toe](https://github.com/yicheng47/runner/blob/main/examples/tic-tac-toe/tic-tac-toe.crew.toml)：两位共用同一角色的玩家与一位中立裁判。

下载任意 `.crew.toml` 文件并通过 **小队 → + → 导入模板…** 导入，或使用 `runner crew import <file>` 导入。示例 `goal.md` 文件只是起点，请替换为自己的任务。以上链接显示 `main` 上的当前示例；旧版本示例请使用仓库的标签选择器。

[第一个任务](../getting-started/first-mission.md)介绍如何启动并跟进团队。
