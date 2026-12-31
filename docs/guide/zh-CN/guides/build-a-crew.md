# 组建小队

创建可复用角色，将其编排为带有清晰交接约定的小队，并导出或导入 `.crew.toml` 模板。第一个团队只需要一个 coder 和一个 reviewer。

## 创建角色

从左侧边栏切换器的 **团队（TEAM）** 下打开 **角色（Roles）**，点击 **+** → **新建角色（New role）**，创建工作流所需的角色。可为每个角色选择任意已安装并登录的智能体——既可以共用同一运行时，也可以跨提供商混搭。

| 角色 | 建议指令 |
| --- | --- |
| Coder（`coder`） | 实现请求的修改，遵循本地模式，运行相关检查并修复审查发现的问题。严格遵守目标范围。 |
| Reviewer（`reviewer`） | 阅读简报与工作区差异。用文件和行号报告必须修复的缺陷，或明确说明审查通过。不要编辑文件。 |

不要把具体任务细节写进角色提示词，这样角色就能在直接聊天和多个小队中反复复用。

## 组合小队

1. 从左侧边栏切换器的 **团队（TEAM）** 下打开 **小队（Crews）**，点击 **+** → **新建小队（New crew）** 并命名。
2. 为每个角色添加槽位，并指定互不相同的代号（例如 `coder` 和 `reviewer`）。同一个角色可以用不同代号填充多个槽位。
3. 除非当前小队需要单独覆盖，否则保持槽位的运行时、模型与思考强度继承自角色。需要覆盖模型时，可输入名称或 ID 的一部分筛选该运行时的模型建议，或直接输入自定义模型 ID。
4. 编写共享的 **团队约定（Team conventions）**，说明成员如何交接以及哪些操作需要授权，例如：

   ```text
   The coder implements; the reviewer waits for a handoff. Before editing, the coder checks repository instructions and existing changes. The coder sends the reviewer a summary, changed files and checks run. The reviewer checks the working-tree diff without editing. Repeat until the review is clean. Leave all changes uncommitted unless the mission goal explicitly authorizes commits or a pull request. Ask the person if a decision changes scope.
   ```

角色提示词定义**谁负责什么**，团队约定定义**团队在任务中如何协作**（直接发起角色聊天时不会附加团队约定）。

## 为小队设定目标

写明具体交付物、必需的验证检查，以及是否授权提交、推送或发起拉取请求。例如：“为报告的解析错误添加回归测试，修复问题，并由 reviewer 验证两者。改动保留在工作区，不要提交。”

同一任务的所有成员共享一个工作目录。如需把运行隔离在主检出之外，请在启动器中选择 **检出 → 新建工作树…（Checkout → New worktree…）**（或在 CLI 中使用 `--worktree <branch>`）。在同一检出内协作时，避免让两名成员在没有明确负责人的情况下同时修改同一文件。

## 分享或导入模板

可通过左侧边栏小队行的右键菜单（**导出模板…**）、小队详情页 `⋯` 菜单或 CLI 将小队导出为可移植的 `.crew.toml` 文件：

```sh
runner crew export "Pair coding" -o team.crew.toml
runner crew import team.crew.toml --dry-run
runner crew import team.crew.toml
```

导出文件包含小队名称、团队约定、槽位与引用角色，并自动剔除本机目录、环境变量、自定义命令和内部 ID。

在应用中打开 **小队 → + → 导入模板…**（支持拖放或文件选择），可以预览每个角色提示词和团队约定，把本机缺失的运行时映射为已安装的智能体，确认后再创建。导入始终创建新角色，不会覆盖已有角色。独立角色也支持以 `.role.toml` 格式导出和导入。

## 精选示例

可在 [Runner 小队模板库](https://runnersh.dev/zh-CN/crews/)浏览和下载现成模板，或直接查看 `main` 上的 `examples/` 目录（每个目录均包含 `.crew.toml` 和示例 `goal.md`）：

- **研发（Dev）**
  - [Pair coding](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml)：轻量的双人结对审查小队（首次设置引导也会提议创建）。
  - [Neon Trio](https://github.com/yicheng47/runner/blob/main/examples/neon-trio/neon-trio.crew.toml)（作者主力小队）：Antigravity 实现 + Codex 审查 + Codex 实机 QA 的流水线交付团队。
  - [Claude Duo](https://github.com/yicheng47/runner/blob/main/examples/claude-duo/claude-duo.crew.toml)：Claude Code 实现与 Codex 审查的跨提供商双人开发小队。
  - [Brainstorm Crew](https://github.com/yicheng47/runner/blob/main/examples/brainstorm-crew/brainstorm-crew.crew.toml)：Antigravity、Claude Code 与 Codex 各自独立拟定方案并交叉验证，收敛为一份完整规格。
  - [Review Panel](https://github.com/yicheng47/runner/blob/main/examples/review-panel/review-panel.crew.toml)：主审带领 Claude Code 与 Codex 两位独立审查员并行审查同一份 diff。
- **社交媒体（Social Media）**
  - [X Promotion Crew](https://github.com/yicheng47/runner/blob/main/examples/x-promotion/x-promotion.crew.toml)：由组织者、浏览器侦察员与撰稿人组成，用于发现相关讨论并起草经核验的回复。
- **视频（Video）**
  - [Release Video Crew](https://github.com/yicheng47/runner/blob/main/examples/release-video/release-video.crew.toml)：由导演、Remotion 剪辑与视觉 QA 审查员组成的发布视频制作小队。
- **趣味游戏（Gaming / Fun）**
  - [Tic-Tac-Toe](https://github.com/yicheng47/runner/blob/main/examples/tic-tac-toe/tic-tac-toe.crew.toml)：两位共用同一角色的玩家与一位中立裁判。

接下来：查看全部六种[编排模式](../orchestration/patterns.md)，或在[第一个任务](../getting-started/first-mission.md)中启动你的小队。
