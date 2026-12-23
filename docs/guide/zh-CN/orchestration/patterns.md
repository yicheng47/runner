# 编排模式

Runner 支持六种实用的编程智能体组织方式——从并排独立聊天，到多任务蜂群与无界面 CLI 脚本。按任务复杂度选择最轻量的模式即可。

![Runner 的六种编排模式：从独立聊天到脚本化 CLI 流水线](https://runnersh.dev/diagrams/docs/orchestration-patterns-zh.svg)

## 选择合适的模式

| 模式 | 适用场景 | 协作方式 | 起步方式 |
| --- | --- | --- | --- |
| 1. 独立与并行聊天 | 独立任务或直接上手探索 | 互不耦合，多窗格并排运行 | **⌘N** / **⌘D** 拆分 |
| 2. 对等小队循环 | 需要审查或 QA 的功能与修复 | 共享动态 + `[inbox]` 交接 | **Pair coding**、**Claude Duo**、**Neon Trio** |
| 3. 扇出与收敛 | 架构设计、多模型交叉代码审查 | 同一动态内并行提案与交叉评审 | **Brainstorm Crew**、**Review Panel** |
| 4. 主控 / 中心辐射 | 从一个聊天调度单个或多个并行任务 | 关联任务 + `[runner]` 汇报 + 工作树 | 在聊天中运行 `runner mission start` |
| 5. 动态临时任务 | 开放式排障或范围逐步明确的任务 | 先建空任务，按需增减角色 | **空任务** + `runner mission add-role` |
| 6. 脚本化 CLI | CI 辅助、定时任务与外部编排器 | 无界面 `mission start` + 阻塞式 `mission wait` | `runner mission start` + `runner mission wait` |

## 1. 独立与并行聊天

当你需要直接来回对话时，按 **⌘N** / **Ctrl+N** 启动单个智能体聊天；按 **⌘D** / **Ctrl+Shift+D**（向右）或 **⇧⌘D** / **Alt+Shift+D**（向下）拆分标签页，在旁边保留 Shell、第二个智能体或参考会话。

适合范围小、探索性强或彼此完全独立的任务——自己直接操控终端时，不必额外组建小队或共享消息流。

## 2. 对等小队循环

对等小队把两到三个职责清晰的角色放进同一个任务中，反复迭代直到检查通过：

- **双角色循环（`@coder` + `@reviewer`）：** `@coder` 在分支上实现并交接差异或提交快照，`@reviewer` 在不改代码的前提下审查并反馈必改项，循环往复直到审查通过（**Pair coding**、**Claude Duo**）。
- **三角色流水线（`@coder` + `@reviewer` + `@qa`）：** 在代码审查通过后接入专职 QA 执行实机或端到端验证（**Neon Trio**）。

每次交接都通过 `runner msg post` 与推送式 `[inbox]` 通知完成，等待队友时不会产生轮询开销。

## 3. 扇出与收敛

当单一模型的盲区可能带来风险时——例如设计复杂架构或审查高风险 PR——可以让多个智能体在同一个任务里并行处理同一问题：

- **Brainstorm Crew：** 来自三个提供商的模型先各自独立阅读代码并提出方案，第二轮互相批评盲点与假设，最后收敛为一份经过验证的规格和待拍板的权衡清单。
- **Review Panel：** 由主审将同一份 diff 分派给两个不同运行时的独立审查员并行审查，再汇总成一份清晰报告。

## 4. 主控 / 中心辐射（关联任务与 Swarm）

无需亲自盯住每个任务，可以把一个 Runner 聊天当作你的**主控调度者**（工程经理、技术负责人或个人助理）。该聊天通过 `runner mission start --crew ... --title "..." --worktree <branch>` 把具体工作委派给子小队。

[![观看关联任务向主控聊天自动汇报](https://runnersh.dev/videos/docs/mission-link-zh.webp)](https://runnersh.dev/videos/docs/mission-link-zh.mp4)

默认情况下（未用 `--project` 指定其他项目，也未传入 `--no-report`），Runner 会将每个子任务归类到左侧边栏该聊天下方，并在任务需要决策、失败、中断或进入空闲时向主控聊天发送一行 `[runner]` 汇报。主控聊天读取消息流、总结进展，将待处理问题转达给你，并仅按你的决定回复——全程无需轮询。

将同一机制扩展为多个并行子任务，就是 **Swarm（多任务并行）**：由一个主控聊天同时拉起多个关联任务——各自隔离在 `.worktrees/` 下的独立 Git 工作树中——按 `[runner]` 汇报逐一跟进和收口。

[![观看主控聊天并行调度多个关联任务](https://runnersh.dev/videos/docs/swarm-zh.webp)](https://runnersh.dev/videos/docs/swarm-zh.mp4)

## 5. 动态临时任务

不必在启动前就确定完整小队。在启动器中选择 **空任务（Empty mission）**——或者在已有至少一个小队的前提下，在 CLI 中省略 `--crew`——然后随着工作推进按需加入已保存的角色。例如，先加入 `coder` 复现并修复问题，待交接后再加入 `reviewer` 审查改动：

```sh
mission=$(runner mission start --title "Investigate sync stall" --worktree fix/sync-stall -q)
runner mission add-role "$mission" coder --task "Reproduce the stall, implement the fix, and report checks."
# Later, after coder hands off the fix:
runner mission add-role "$mission" reviewer --task "Audit coder's diff before we commit."
```

你也可以直接在任务右侧边栏中增减角色（**会话 → 添加角色**）。

## 6. 脚本化 CLI

Shell 脚本、定时任务以及 Runner 外部的编排程序可以通过 `runner mission start` 无界面启动任务，再用 `runner mission wait` 阻塞等待状态变化，无需轮询或消费冗长的消息流日志：

```sh
mission=$(runner mission start --crew "Pair coding" --title "Nightly link check" --worktree chore/links --goal-file brief.md -q)
runner mission wait "$mission" --json --timeout 30m
```

`runner mission wait` 在状态变化前保持静默，触发后输出一份结构化的 `mission show` 快照，并以专用退出码结束（`0` 已空闲、`10` 需要你处理、`11` 失败、`12` 已中断/已停止/已归档、`13` 超时）。完整 CLI 工作流见[让智能体操作 Runner](../guides/drive-runner-from-agents.md)。

## 浏览可直接导入的小队模板

前往 [Runner 小队模板库](https://runnersh.dev/zh-CN/crews/)浏览开发、代码审查、头脑风暴、内容创作与视频制作等现成的 `.crew.toml` 模板，或学习如何[组建与分享自己的小队](../guides/build-a-crew.md)。
