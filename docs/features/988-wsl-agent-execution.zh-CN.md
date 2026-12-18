# 988 — 在 Windows 版 Runner 中运行 WSL2 Agent CLI

> 本文件为 [988-wsl-agent-execution.md](./988-wsl-agent-execution.md) 的中文 1:1 对照版，结构、决策、代码路径与行号完全同步，便于并排查阅。

跟踪 Issue：[#988](https://github.com/yicheng47/runner/issues/988)。状态：设计已签收（`yeelinks_design` `v2` Windows UI 已定稿，可进入 Steps 0–4 实现）。

> 设计稿：`yeelinks_design` 仓库中的 `runner/desktop/specs/988-wsl-agent-execution.pen`（`main` @ `d98baf7`）——**v2（仅在 `Settings → Agents` 配置，`xGUnI`）**：`v2 · Board 1`（`b5IGvW`：Agents 列表 `V1mC4`、带 `Wake & refresh` 的不唤醒 WSL2 卡片 `w6TlYQ`、单 Agent 常规页 `r7F1v` 的 `Environment` 区块 `wf9EU` / `cmp/WslEnvSelector` `wEnvSl`）与 `v2 · Board 2`（`huA4E`：Launcher 冷启动 `tfRE6` 与失败即停诊断 `s0f6X2`、Title-menu Info 浮层 `Gei2N`、面板冷启动卡片 `iOBkX`、外部关闭恢复卡片 `YSM6J`、Runner Light 校验 `sipF5`）。

代码引用基于 `main` 提交 `0b761e78`（2026-12-09）。

## 动机

在 Windows 上，Runner 目前仅在宿主机 OS 上原生启动 Agent CLI（源于 [#437](https://github.com/yicheng47/runner/issues/437) 的决策：“native spawn, never WSL”）。但许多 Windows 开发者将代码仓库、SSH 密钥、语言工具链以及编码 Agent CLI（`codex`、`claude`、`agy`、`pi` 等）都放在 WSL2 发行版中。目前他们不得不在 Windows 原生环境重新安装 Node.js、Git for Windows 和各个 Agent CLI，重新登录账号，并在 Windows 路径下工作。

让原生 Windows 客户端与 `runnerd` 能够在 WSL2 内启动 Agent CLI，可以让用户保留现有的 Linux Agent 安装、账号登录、skills、MCP 服务器和工具链，同时继续在 Windows Runner 中统一编排对话和任务（Mission）。

本方案与 [#823](archive/823-linux-support.md) 不同：后者是将 Linux 版本的 Runner 本身（`runner-app`、`runnerd`、`runner`）运行在 Linux 或 WSLg 中；而在本方案下，GPUI 桌面应用和 `runnerd` 仍然原生运行于 Windows（`%APPDATA%\com.wycstudios.runner[-dev]`、ConPTY、`\\.\pipe\com.wycstudios.runnerd[-dev]`），只有被拉起的 Agent 会话运行在 WSL2 中。

## 核心决策

[#988](https://github.com/yicheng47/runner/issues/988) 及 `v1` 范围边界的既定设计决策如下：

1. **在 `Settings → Agents` 保存每 Agent 的宿主机运行环境偏好，并在会话创建时锁定写入 `LaunchDefinitionRow` v2（绝不污染 `.role.toml`）。** 在 Windows 上，4 个一等运行时各自在 `runnerd` 的 SQLite 设置中保存一份宿主机本地默认执行环境（默认 `Windows`，或针对默认 WSL2 发行版的 `WSL2`，与 `runtime_overrides` 同级），统一在 **Settings → Agents › `<Agent>` · General** 配置。当新建对话、Role 对话或任务槽位时，`runnerd` 读取该运行时的设置（除非 CLI `--target native|wsl` 显式覆写），并将解析出的具体 `ExecutionTarget`（`Native` 或 `Wsl2 { distro: String, user: String }`）锁定写入该会话的 `LaunchDefinitionRow`（`crates/runner-daemon/src/repo/session.rs:24`，映射到 `crates/runner-daemon/src/model.rs` 的 `LaunchDefinition` 并透出到 `SessionRow` 与 `DirectSessionEntry`）。`Role` 模板保持环境无关；之后更改 **Settings → Agents** 绝不会改写已有会话在 `session_resume`、`session_fork` 或 Mission `Restart slot` 中的目标。原生行维持 `LaunchDefinitionRow.version = 1`，WSL2 行写入 `version = 2`，确保旧版降级时明确拒载而非静默在 Windows 原生启动。
2. **`v1` 仅支持默认 WSL2 发行版，且在会话创建时同时锁定 `distro` 与实际默认 `user`。** `v1` 仅面向当前系统的**默认 WSL 发行版**启动新 WSL 会话（强制要求 WSL 2；拒绝 WSL 1）。探测/启动时 `runnerd` 从 `HKCU\…\Lxss` 读取具体发行版名（如 `"Ubuntu"`），并通过 `wsl.exe -d <distro> --exec id -un`（不强制 `-u`，从而尊重 `/etc/wsl.conf` `[user] default=<name>` 对 `Lxss` `DefaultUid` 的覆写）解析实际默认 Linux 用户名，并同时记录在 `ExecutionTarget::Wsl2 { distro, user }` 中，避免后续 `wsl --set-default` 或 `/etc/wsl.conf` 变更影响已有会话。
3. **统一 `TargetOs` / `RuntimeTargetContext` 抽象边界，`v1` 聚焦全部 4 个一等运行时，社区运行时延后至 `v2`，`Runtime::Shell` 保持宿主机原生。** `RuntimeAdapter` 引入显式的目标执行上下文（`target_os`、`target_home`、`target_cwd`、`host_home`、`target_session_dir`、`target_runner_exe`），避免适配器把宿主机编译期的 `cfg!(windows)` 误当成 Agent 运行环境的操作系统。`v1` 交付全部 **4 个一等运行时**（见 `CONTRIBUTING.md`：**Codex**、**Claude Code**、**Antigravity CLI**、**pi**）的 WSL2 支持；**5 个社区支持运行时**（**TRAE CLI 2.0**、**Grok Build**、**GitHub Copilot CLI**、**OpenCode v2**、**Cursor Agent**）将在 `v2` 基于同一套适配器抽象边界跟进。普通终端面板（`Runtime::Shell`）在 `v1` 保持宿主机原生。
4. **仅在 Settings 配置的精简 Windows UI（`v2` 设计）+ `v1` CLI `--target native|wsl`。** 将 WSL2 视为*Agent CLI 运行的位置*（与可执行文件路径同级），使 **Launcher**、**Mission `Add role`**、**面板顶栏（`IslandHeader`）**与 **Mission Sessions 侧轨**在正常路径下完全保持现状——不增加额外的启动选择器、槽位覆写器或常驻 `WSL2` 胶囊。Windows + WSL2 混合 Crew 直接继承每个 Role 所用运行时在 **Settings → Agents** 中的配置；Title-menu Info 浮层（`#1403`）按需展示只读的 `ENVIRONMENT`、`HOST PATH` 与 `LINUX CWD`。CLI 侧在 `v1` 为 `runner chat start` 与 `runner mission add-role` 保留 `--target native|wsl`（省略时继承该运行时在 **Settings → Agents** 中的设置，显式指定则覆写；非 Windows 明确报错；保留 `v2` 扩展为 `wsl:<distro>` 的语法），便于脚本自动化与 Steps 2–3 QA。
5. **通过 WSL 互操作调用随包分发的 Windows `runner.exe` sidecar，并在 Rust 侧完成路径转换。** WSL2 内的 Linux 进程无法直接打开 Windows 命名管道（`\\.\pipe\com.wycstudios.runnerd[-dev]`）。为避免在 `v1` 额外打包第二份 Linux `runner` 二进制以及暴露跨 VM 的 TCP / `AF_VSOCK` 监听端口，`runnerd` 为每个会话生成轻量 Linux `runner` 包装脚本，导出 `RUNNER_WSL_DISTRO` 与 `RUNNER_WSL_PWD`，基于共享 Rust 环境变量常量拼装 `WSLENV`，再 `exec` 精确锁定的随包 Windows sidecar（`%APPDATA%\com.wycstudios.runner[-dev]\bin\runner.exe`）。`runner.exe` 在解析参数后于 Rust 侧统一使用共享 `wsl` 路径转换器处理 `PathBuf` 与 `String` 类型的路径参数，既从结构上确保自由文本消息内容不被误改，也避免在 Shell 脚本中重复维护 `clap` 参数表。
6. **在显式冷启动预算内按需拉起发行版，先优雅终止 Linux 进程组再结束 Win32 Job，中断后由用户显式恢复。** 启动 WSL2 会话时若默认发行版处于停止状态，则在专门的冷启动超时预算内自动拉起（且严格早于任何 `\\wsl.localhost` 文件系统或 worktree 检查）。停止会话时仅在发行版仍在运行时向该会话记录的 Linux 进程组发信号，随后再终止 Windows 侧 `wsl.exe` 的 Job Object——绝不调用 `wsl --terminate` / `wsl --shutdown`，也绝不为了 `kill` 而冷启动一个已停止的发行版。若会话运行期间 WSL 被外部关闭，Runner 将会话标记为中断/停止并提供显式 `Resume` 按钮，绝不自动重发上一轮 prompt 或任务指令。
7. **校验失败即明确中断并给出可执行提示，绝不静默回退到 Windows 原生执行。** 当目标为 WSL2 且前置校验未通过（未安装 WSL、默认发行版为 WSL1、Windows 互操作被禁用、WSL 登录 `PATH` 中找不到 Agent、或项目目录无法从该发行版访问）时，直接终止启动并返回具体诊断与修复指引，绝不静默拉起 Windows 二进制。

## 范围

### 纳入范围（`v1`）

- 面向 4 个一等运行时的每运行时 Windows 宿主机执行环境偏好（`Windows` | `WSL2`）持久化，以及会话级 `ExecutionTarget`（`Native` | `Wsl2 { distro: String, user: String }`）持久化于 `LaunchDefinitionRow`（`Native` 写 `version: 1`，`Wsl2` 写 `version: 2`），配合列表加载时的只读 `LaunchDefinitionState::Known | Unsupported { version }` 解码，并在 `session_resume`、`session_fork`、`add_role` 及 Mission `Restart slot` 间完整保留。
- 区域语言无关的 WSL2 发现机制：通过 Windows 注册表（`HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` 读取 `DefaultDistribution`、`DistributionName`、`Version`、`Flags`）配合 `WSL_UTF8=1 wsl.exe -l --running -q` 探测状态、通过 `wsl.exe -d <distro> --exec id -un` 解析实际默认用户、WSL2 版本门禁、互操作检测，以及面向 4 个一等运行时的登录 Shell 环境抓取（`CAPTURED_VARS` + `PATH`，打开 Settings 时绝不冷启动已停止的发行版）。
- 基于 ConPTY 拉起 `wsl.exe -d <distro> -u <user> --cd <linux_cwd> --exec /bin/sh <session-bootstrap>`，在 `bootstrap.sh` 内直接嵌入 POSIX 单引号转义的 `exec <agent> <args…>`，通过 `/proc/$$/stat` 记录 PGID（零 `procps` 依赖），配置覆盖全部启动/恢复/重启/Remote RPC 的显式冷启动超时预算，并将前置校验前置到 `ops/` 入口、严格早于 worktree/project FS 调用（`PathLookupGate`）及 `check_working_dir` / `conversation_exists`。
- 按会话生成的 Linux `runner` 包装脚本，精确委托给随包 Windows `runner.exe` sidecar（基于 Rust 常量拼装 `WSLENV`），在 `runner.exe` Rust 侧转换 `PathBuf` 与 `String` 类型路径参数，并在 `runner chat start` 与 `runner mission add-role` 上支持 `--target native|wsl`。
- 双向 Windows ↔ WSL2 路径解析（`wslpath`、`\\wsl.localhost\<distro>\…`、兼容旧版 `\\wsl$\<distro>\…`），同时覆盖 Windows 盘符项目与 WSL2 文件系统项目，支持空格与中文/CJK 路径。
- 完整支持 WSL2 托管项目（`\\wsl.localhost\<distro>\…`）的 `Files` 与 `Changes` 侧栏：通过目标感知的 `GitLookup::find_for(root)` / `FilesService::git_for(root)` 调度发行版内 Linux `git`（含 `files/worktree.rs` `add`/`remove` 与 `changes.rs`）、P9NP 前置不唤醒 `--running -q` 守卫（含 `recent_folders` 与 `worktree_checkout_state_with_hint`）、增量式停止态 WSL `FilesRootOutcome` / wake 支持，以及 daemon 侧 128 路径有界 LRU 轮询刷新。
- 统一 `TargetOs` / `RuntimeTargetContext` 适配器抽象边界，以及全部 **4 个一等运行时**（**Codex**、**Claude Code**、**Antigravity CLI**、**pi**）的端到端状态、会话身份、共享 Hook transcript 路径转换、目标感知 Linux 环境变量覆写与目录信任根解析、staged Codex headless fork、原生 Fork、文件型角色指令（`#1602`）与 Mission 投递。
- 已签收的 `v2` Windows UI 集成（`yeelinks_design` `d98baf7`）：**Settings → Agents** 作为唯一 WSL2 配置入口（原生优先的 `Installed` 列表 + 行内 `WSL2 (<distro>)` 副标题、`Installed` 下方的不唤醒 `WSL2` 卡片与 `Wake & refresh`、单 Agent 常规页 `Run in: Windows | WSL2 (<distro>)` 选择器），正常路径下 Launcher / Mission `Add role` / Pane Header / Mission 侧轨完全保持现状，按需 Title-menu Info 浮层（`#1403`）、冷启动与外部中断恢复卡片、WSL2 终端文件链接/拖放/粘贴适配、Runner Light 一致性，以及中英双语用户文档更新。

### 延后至 `v2` 与非目标

- **社区支持运行时（`v2`）：** 5 个社区运行时（**TRAE CLI 2.0**、**Grok Build**、**GitHub Copilot CLI**、**OpenCode v2**、**Cursor Agent**）的 WSL2 支持将在 `v2` 复用 `v1` 的 `RuntimeTargetContext` 边界与共享 Hook transcript 路径转换器实现。
  - *`v2` Cursor Agent 备忘：* 在 `v2` 中**切勿**使用 2 s `mtime` 扫描 `store.db`——同一 cwd 的两个会话共享同一个 MD5 目录桶会导致会话键互相串线（`crates/runner-daemon/src/runtimes/cursor_agent/conversation.rs:72-73` 明确防范此问题），`/clear` 与只读 `/resume` 不会更新 `mtime`，且 SQLite WAL 写入落在 `store.db-wal` 中。`v2` 应改为检查该会话 Linux PID 子树（如 WSL 内的 `/proc/<pid>/fd`）或接入上游 Cursor hook/OSC 机制。
- **多发行版选择（`v2`）：** 在多个已安装的 WSL2 发行版之间自由选择（UI 选择器 + CLI `--target wsl:<distro>` 语法）延后至 `v2`；`ExecutionTarget::Wsl2 { distro, user }` 已为其预留完整数据模型。
- **普通 WSL 终端面板（`Runtime::Shell`，`v1` 非目标）：** 独立终端面板在 `v1` 维持现有宿主机终端路径。
- **WSL1 支持（非目标）：** WSL1 缺少真正的 Linux 内核，在文件系统、符号链接和进程组语义上差异过大；若默认发行版为 WSL1，则直接拒绝并提示升级命令。
- **独立 Linux `runner` 二进制或 TCP/vsock 桥接（`v1` 非目标）：** 除非 Step 0 实测证明 `runner.exe` 互操作无法满足 Mission 和 Hook 延迟要求，否则延后。
- **修改 Role/Crew 模板格式（非目标）：** 执行目标是 Windows 宿主机本地的设置/会话选择，不属于可跨机共享的 `.role.toml` / `.crew.toml` 模板状态（[#804](archive/804-crew-role-templates.md)）。
- 在 Windows 上，Codex、Claude Code 和 Antigravity CLI 的用量跟随 **设置 → 智能体** 中选择的运行环境。选择 WSL2 后，Runner 查询默认发行版中 Linux 用户的用量。单次启动的 `--target` 不会改变侧边栏显示的账户。发行版停止时保留上次读取的有效用量，后台刷新不会唤醒它。要立即更新，请在 **设置 → 智能体** 中选择 **唤醒并刷新**。
- **宿主机作用域的管理页面（`v1` 非目标）：** **Settings → Skills**、**Settings → MCP**、**Claude Code Accounts**（`CLAUDE_CONFIG_DIR` 切换）、**首次引导 `npm` 安装**以及 **Settings → Agents → Update** 后台更新任务在 `v1` 仍仅作用于 Windows 原生 `%USERPROFILE%`；WSL2 会话直接使用 Linux 用户在 `<wsl_home>` 下的原生配置，WSL2 侧 CLI 升级也在 WSL 内自行执行。（但当全局技能开关开启时，启动 WSL2 会话仍会把 Runner 托管的 `runner` 发现技能同步到 `<wsl_home>`。）
- **全局 WSL 虚拟机管理（非目标）：** Runner 绝不执行 `wsl --terminate` 或 `wsl --shutdown`，不在 WSL 内常驻守护进程，也不修改 `/etc/wsl.conf`。

## 详细设计

### 1. 会话数据模型、每运行时宿主机偏好、行版本控制与列表加载安全性

`LaunchDefinition`（`crates/runner-daemon/src/model.rs`，无 serde 的内存结构体）与 `LaunchDefinitionRow`（`crates/runner-daemon/src/repo/session.rs:24`，负责 `sessions.launch_definition_json` 序列化）新增 `ExecutionTarget`：

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecutionTarget {
    #[default]
    Native,
    Wsl2 {
        distro: String,
        user: String,
    },
}
```

- **每运行时宿主机执行环境偏好（`Settings → Agents`）：**
  - 在 Windows 上，`runnerd` 为 4 个一等运行时（`codex`、`claude-code`、`antigravity`、`pi`）持久化宿主机本地的执行环境偏好（`Native` | `Wsl2`，存储于 SQLite `_app_state` / 运行时设置中，与 `runtime_overrides` 并列）。
  - 新建对话、Role 对话或任务槽位且未传 CLI `--target` 覆写时，`runnerd` 读取该运行时保存的偏好（默认 `Native`），若为 `Wsl2` 则解析当前默认 WSL2 的 `(distro, user)` 并锁定写入会话。
- **行格式版本（`version: 1` vs `version: 2`）：**
  - `ExecutionTarget::Native` 行继续序列化为 `LaunchDefinitionRow { version: 1, execution_target: None, .. }`，保证纯原生数据库与旧版本 100% 兼容。
  - `ExecutionTarget::Wsl2 { distro, user }` 行序列化为 `version: 2` 且 `execution_target: Some(...)`。`TryFrom<LaunchDefinitionRow>` 接受 `version == 1`（`Native`）和 `version == 2`（要求 `execution_target` 存在）。由于已发布的旧版本（`<= 0.21.2`）会拒绝 `row.version != 1`（`repo/session.rs:65`），降级时会明确报错而不是忽略字段并静默在 Windows 原生恢复 WSL2 会话（守住决策 7）。
- **遇到未知行版本时的弹性列表加载：**
  - 目前在 `crates/runner-daemon/src/repo/session.rs` 中，`list_recent_direct`（`:1114`）、`list_archived_direct`（`:1136`）、`list_for_mission`（`:1021`）和 `roster_rows_for_mission`（`:1072`）都在 `stmt.query_map(…)?` + `rows.collect()` 里急切反序列化 `SessionRowDb`。只要任意一行在 `launch_definition_json::deserialize` 返回错误，就会导致**整个**会话列表加载失败。
  - 将 `SessionRowDb::launch_definition` 解码为显式状态枚举——`LaunchDefinitionState::Known(LaunchDefinition) | LaunchDefinitionState::Unsupported { version: u32 }`（绝不把不支持的行折叠成 `Option::None`）——仅记录一次告警而不再让 `from_row::<SessionRowDb>` 失败。列表查询可正常渲染其他所有会话，并将不支持的行标记为不可恢复/不可 Fork；`session_resume`（`session/manager/resume.rs:292`）与 `session_fork`（`session/manager/fork.rs:88`）对 `Unsupported` 行显式拒绝并报错 `"unsupported launch definition version: <n>"`；`set_live_agent_session_key`（`repo/session.rs:538`）与 `set_launch` 将 `Unsupported` 视为严格只读，绝不用 `NULL` 覆盖数据库中原始 JSON。
- **跨恢复、Fork 与任务槽位重启锁定身份：**
  - 创建会话时，`runnerd` 立即解析并存储 `distro` 与 `user`（均为必填 `String`，非 `Option`）到 `ExecutionTarget::Wsl2 { distro, user }`。
  - `crates/runner-core/src/mission_roster.rs`（`<mission_dir>/roster.json`）中的 `RosterSlot` 同样新增 `#[serde(default, skip_serializing_if = "ExecutionTarget::is_native")] pub execution_target: ExecutionTarget`。`ops/mission/roles.rs`（`add_role`）在写入 `RosterSlot` 时显式填充 `execution_target`，Mission `Restart slot`（`session/manager/resume.rs:267-291` 在 `fresh == true` 时）从 `ctx.roster.file.slots`（`RosterSlot`）而非 `SlotWithRole.slot` 读取 `execution_target`，确保 `session_resume`、`session_fork` 与 `Restart slot` 均保留已锁定的 `(distro, user)`。

### 2. 区域语言无关的 WSL2 发现与登录 Shell 环境抓取

`wsl.exe -l -v` 会随 Windows 显示语言本地化表头和 `Running` / `Stopped` 文案（在中、日、德文 Windows 上极易导致文本解析失败）。Runner 完全不依赖 `wsl -l -v`：

1. **注册表元数据（`HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`）：**
   - `runnerd` 在进程内通过 Win32 注册表 API 读取 `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` 下的 `DefaultDistribution`（`REG_SZ` GUID）并检查对应 `<GUID>` 子键——零子进程开销、与系统语言无关，且保证绝不唤醒已停止的 VM：
     - `DistributionName`（`REG_SZ`）：具体发行版名称（如 `"Ubuntu"`）。
     - `Version`（`REG_DWORD`）：必须为 `2`；为 `1` 时报告 `WslUnsupportedVersion { distro, version: 1 }`。
     - `Flags`（`REG_DWORD`）：位 `0x1`（`WSL_DISTRIBUTION_FLAGS_ENABLE_INTEROP`）可在调用 `wsl.exe` 之前静态检测按发行版注册表标志禁用的互操作。
   - **不**使用 `Lxss` `DefaultUid` 推断 Linux 用户：在现代 WSL2（含 `wsl --import` 及 Ubuntu/cloud-init 发行版）中，`/etc/wsl.conf` `[user] default=<name>` 会覆盖 `DefaultUid`，而注册表中的 `DefaultUid` 往往仍为 `0`（`root`）。
   - 若缺失 `Lxss` 键或 `DefaultDistribution`（或 `System32` 中无 `wsl.exe`），则 WSL2 目标不可用。
2. **运行状态检查（`WSL_UTF8=1 wsl.exe -l --running -q`）：**
   - 为在不启动 VM 且不依赖本地化状态词的前提下判断 `<distro>` 是否正在运行，`runnerd` 使用 `WSL_UTF8=1` 与 `CREATE_NO_WINDOW` 运行 `wsl.exe --list --running --quiet`。输出仅包含每行一个的 UTF-8 发行版名，与 `DistributionName` 精确整行匹配即可区分 `Running` 与 `Stopped`。
3. **实际默认用户解析、登录 Shell 环境变量（`CAPTURED_VARS`）与 LKG 缓存：**
   - 当探测运行中的发行版或执行会话启动前检查 / **Wake & refresh** 时，`runnerd` 通过**不带 `-u`** 的 `wsl.exe -d <distro> --exec …`（如 `id -un` + `getent passwd "$(id -un)"`）解析实际默认 Linux 用户名、`$HOME` 和登录 Shell（尊重 `/etc/wsl.conf` `[user] default=<name>`），并采用与 `crates/runner-daemon/src/shell_path.rs` 相同的哨兵包裹 `printenv` 策略（包含对 `fish` 的独立 `-i -l -c` 参数），抓取**至少完整的 `CAPTURED_VARS` 集合**（`crates/runner-daemon/src/shell_path.rs:31-50`：`PATH`、大小写 `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`、`XDG_CONFIG_HOME`、`XDG_DATA_HOME`、各运行时目录变量）及常用 Linux Agent/工具链环境变量（`SSH_AUTH_SOCK`、`NODE_EXTRA_CA_CERTS`、`SSL_CERT_FILE`、`ANTHROPIC_*`、`OPENAI_*`、`GEMINI_*`、`GOOGLE_*`、`CODEX_HOME`、`CLAUDE_CONFIG_DIR`、`PI_CODING_AGENT_DIR`、`PI_CODING_AGENT_SESSION_DIR`）。
   - *设计权衡（抓取环境快照 vs. 每次会话都经 `$SHELL -lic` 启动）：* 通过 `/bin/sh <session-bootstrap>` 注入已抓取的登录 Shell 环境快照，可以避免交互式 `.bashrc`/`.zshrc` 缓慢或嘈杂的启动横幅、`PATH` 重复前置以及非 POSIX Shell 语法（`fish`/`nushell`）兼容性问题，同时完整传递 `CAPTURED_VARS` + Agent 变量并允许用户通过 Role `env` 补充任意额外变量。
   - 打开 **Settings → Agents**（以及点击页面级 **Refresh**）绝不冷启动 `Stopped` 状态的发行版：若发行版已停止，WSL2 卡片展示缓存的 LKG 探测快照（持久化于按 `distro` 索引的 `_app_state`），标注 `Stopped · cached`，仅当用户显式点击 **`Wake & refresh`** 时才启动并重新探测。

### 3. ConPTY 启动、`bootstrap.sh`、冷启动超时预算与 `ops/` 前置校验顺序

Windows `runnerd` 保持对 `PtyRuntime`（`crates/runner-daemon/src/session/pty_runtime.rs`）和随包 `conpty.dll`（`crates/runner-daemon/src/session/launch.rs`）的独占管理，将 `wsl.exe` 作为 ConPTY 子进程启动：

```text
Runner.exe (Windows GPUI)
  ──► runnerd.exe (Windows daemon, SQLite, router, authoritative TerminalModel)
        ──► ConPTY (bundled conpty.dll + OpenConsole.exe)
              ──► wsl.exe -d <distro> -u <user> --cd <linux_cwd> -- /bin/sh <session-bootstrap>
```

**将 POSIX 单引号转义的 `exec` 内嵌进 `bootstrap.sh`（`<wsl_home>/.cache/runner[-dev]/sessions/<session_id>/`）：**
只有在前置校验确认 `<distro>` 已启动就绪（通过 `ensure_wsl_distro_booted`——避免 VM 尚未就绪时写入 `\\wsl.localhost` 触发冷启动 `ERROR_BAD_NETPATH` 竞态）之后，`runnerd` 才通过 `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\` 以 LF 换行符落盘按会话隔离的文件。由于从 Windows 经 9P 创建的文件可能缺少 Linux `+x` 可执行权限，`wsl.exe` 始终调用 `/bin/sh <session-bootstrap>`，**Windows `CreateProcessW` 命令行上不携带任何 Agent 参数**：
- `bootstrap.sh`（POSIX `/bin/sh`）：
  1. 对会话目录执行 `chmod 700`，对 `bin/runner` 执行 `chmod +x`，对落盘的 prompt/配置文件执行 `chmod 600`。
  2. 将当前会话动态生成的 `WSL_INTEROP` 与 `WSL_DISTRO_NAME` 写入 `<linux_session_dir>/wsl-interop.env`（权限 `0600`），便于 `bin/runner` 在中间层清理环境变量时兜底恢复 `WSL_INTEROP`。
  3. 导出抓取到的 Linux 登录 Shell 环境变量（`CAPTURED_VARS` + 前置了会话 `bin/` 目录的 `PATH`）、Role `env` 覆盖项以及会话级 `RUNNER_*` + `WSLENV` 变量。
  4. 使用 POSIX `/bin/sh` 内建读取 `/proc/$$/stat` 获取 Linux 进程组 ID（`read -r stat < "/proc/$$/stat"; rest="${stat##*) }"; set -- $rest; pgid="$3"`，不依赖精简发行版可能缺失的 `procps` `ps`），并原子写入 `<linux_session_dir>/pgid`（先写 `pgid.tmp` 再 `mv` 到 `pgid`），让 `runnerd` 可在 `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\pgid` 读取权威 PGID。
  5. 以直接写在 `bootstrap.sh` 内的 POSIX 单引号转义命令 `exec '<agent>' '<arg1>' '<arg2>' …` 结尾。因为 `<agent> <args…>` 完全不经过 Windows `CreateProcessW` 或 `wsl.exe` 参数封送，这真正绕开了 `WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT`（`crates/runner-daemon/src/session/launch.rs:13`），并彻底消除了 `wsl.exe` 在多行 prompt 与 `--settings` JSON 上的 Win32 引号转义怪癖。

**冷启动超时预算与异步契约（`socket.rs`、`daemon/resume.rs`、`docs/arch/process-model.md:82`）：**
普通 daemon RPC 的客户端截止时间为 10 s（`crates/runner-core/src/protocol/socket.rs:12` 的 `REQUEST_TIMEOUT`），`LAUNCH_RESUME_STALL_TIMEOUT` 为 10 s（`crates/runner-daemon/src/daemon/resume.rs:11`），`companion_request_timeout()` 默认为 30 s（`socket.rs:21-30`），而冷启动一个已停止的 WSL2 VM（Hyper-V + systemd + 登录 Shell 探测）可能超过 10 s：
- **带显式预算的共享启动屏障：** `runnerd` 提供按发行版去重的 `ensure_wsl_distro_booted(distro, WSL_BOOT_TIMEOUT)` 屏障，设定 **`WSL_BOOT_TIMEOUT = 30 s`**，确保同时发往同一已停止发行版的多个会话启动或重启恢复请求共享一次启动过程而不会互相竞态。
- **为 WSL2 启动延长本地与 Remote Access RPC 截止时间（`socket.rs:21-62`）：** 在 `crates/runner-core/src/protocol/socket.rs` 的 `request_timeout()` 中新增 `WSL_LAUNCH_REQUEST_TIMEOUT = 45 s`（`WSL_BOOT_TIMEOUT + 15 s` 拉起余量），覆盖 `protocol/api.rs` 中全部实际启动/恢复/重启 `Request` 变体（`session_start_chat`、`session_start_direct`、`session_start_direct_with_speed`、`session_start_runtime_with_speed`、`session_resume`、`session_restart`、`mission_start_impl_with_size`、`mission_resume`、`mission_add_role`），并将 `companion_request_timeout()`（`socket.rs:21-30`）对 Remote Access 恢复/重启操作同步提升至 `WSL_LAUNCH_REQUEST_TIMEOUT`（`45 s`），确保在 `WSL_BOOT_TIMEOUT` 之外留足拉起余量。由于 `runnerd` 内部的启动 + 前置校验超时（`30 s`）严格短于客户端超时（`45 s`），卡死的冷启动会在客户端超时前先由 `runnerd` 干净中止，杜绝产生孤儿存活会话。
- **即时的 UI 进度反馈（`Starting WSL2 (<distro>)…`）：** 在 `runner-app` 中，发起或手动恢复 WSL2 会话时，Launcher/面板立即展示本地等待态（`Starting WSL2 (<distro>)…`，不放无实际取消功能的 `Cancel` 按钮），待有界 RPC 返回后清除或显示可执行的诊断错误。
- **自动 `launch_resume`（`daemon/resume.rs:11`）：** 当 `ResumeConsumer` 在 daemon 启动时发现队列中存在一个或多个 `Wsl2` 会话时，按发行版仅执行一次 `ensure_wsl_distro_booted(distro, WSL_BOOT_TIMEOUT)`（将 `WSL_BOOT_TIMEOUT` 预算置于单个 worker 的 10 s `LAUNCH_RESUME_STALL_TIMEOUT` 之外，或赋予共享启动 worker `WSL_BOOT_TIMEOUT + 10 s` 预算而同发行版其余 worker 等待该屏障后再在 10 s 内正常恢复），并在关闭阶段调用 `ResumeConsumer::stop()` 时干净取消。

**前置校验前移到 `ops/` 入口、严格早于 worktree/project FS 调用与 `check_working_dir`：**
在 `ops/session.rs`（`session_resume`、`session_restart`、`session_start_direct`）、`ops/mission/roles.rs`（`add_role`）与 `ops/mission.rs`（`prepare_mission_fs`、`mission_resume`）中，worktree 与项目探测助手（`restore_missing_worktree_for_cwd`、`worktree_create`、`project::resolve_scope` → `linked_main_checkout`）运行在 `SessionManager` 的 `check_working_dir`（`direct_spawn.rs:145`、`resume.rs:343`、`fork.rs:122`）**之前**，且走 `PathLookupGate`（`crates/runner-daemon/src/files/path_lookup.rs:26` 的 4 秒 `PATH_LOOKUP_DEADLINE`），冷启动 `\\wsl.localhost\…` 时会直接超时并将路径标为 stuck。因此对于 `ExecutionTarget::Wsl2`，`runnerd` 必须在 `ops/` 入口处、早于任何 worktree/project FS 助手、`check_working_dir` 和 `conversation_exists` 触碰 `\\wsl.localhost` 之前执行前置步骤 1–2：
1. 读取注册表 `Lxss` 确认 `<distro>` 存在且 `Version == 2`、同时 `wsl.exe` 存在；若处于 `Stopped`，先通过 `ensure_wsl_distro_booted` 在 `WSL_BOOT_TIMEOUT` 内拉起 `<distro>`（若非法则直接返回 WSL1/发行版缺失诊断，而不是给出令人困惑的 `"working directory does not exist"` 或 `PathUnavailable`）。
2. 解析实际 Linux `user`（新启动走 `wsl.exe -d <distro> --exec id -un`，恢复时校验已锁定 `user`）、`<wsl_home>`、抓取登录 Shell 环境（`CAPTURED_VARS` + `PATH`），并将 `<cwd>` 转换为 `<linux_cwd>`；至此再执行 worktree/project 恢复、`check_working_dir` 以及恢复时的 `<wsl_home>` 下 `conversation_exists` 检查。
3. 在 WSL 登录 `PATH` 中解析 Agent 可执行文件（绕过 `resolve_role_executable` 在 `spawn_spec.rs:292` 中的 Windows `runtime_overrides`）并校验 `runtime_metadata::min_version` / `runtime_status::versions`（[#1165](archive/1165-agent-cli-version-gate.md)：Codex `0.164.0+`、Claude Code `2.1.295+`、Antigravity CLI `1.5.8+`、pi `1.1.0+`）。低于最低版本的 CLI 返回 WSL2 专属升级提示，而不会拉起 Windows 宿主机的 `runtime_task_start` 更新任务。
4. 验证 `<distro>` 内 Windows 互操作有效（`/proc/sys/fs/binfmt_misc/WSLInterop` 或 `WSLInterop-late` 已启用，且随包 `runner.exe` sidecar 可正常执行——拦截 `/etc/wsl.conf` `[interop] enabled=false`）。
5. 落盘 `bootstrap.sh`（含内嵌 POSIX 单引号 `exec`）、`bin/runner`、文件型角色/系统提示词文件（`#1602`）、目标感知目录信任及 Hook 配置。

**模型发现、无项目 `cwd` 默认值与托管 `runner` 技能（`spawn_spec.rs`、`agent_skill.rs`）：**
- 全部 4 个 `v1` 一等运行时（**Codex**、**Claude Code**、**Antigravity CLI**、**pi**）均实现了 `model_discovery()`。对于 WSL2 目标，动态 `model_discovery()` 仅在 `<distro>` 已运行或用户显式点击 **Wake & refresh** / **Refresh** 时在 `<distro>` 内执行（按 `(distro, user, runtime)` 缓存）；Launcher/Settings 默认值从 `<wsl_home>` 配置文件读取（`runtime_defaults.rs`）并在发行版停止时优雅回退到静态目录，绝不冷启动已停止的发行版。
- `resolve_spawn_cwd`（`crates/runner-daemon/src/session/manager/spawn_spec.rs:752`）在无项目对话（`cwd == None`）时默认取 `runner_core::app_paths::home_dir()`（`%USERPROFILE%`）。对于 `ExecutionTarget::Wsl2`，无项目对话默认落到 `\\wsl.localhost\<distro>\<linux_home>`（`<wsl_home>`），让 Linux Agent 默认在 ext4 的 `/home/<user>` 启动而非 `/mnt/c/Users/<win_user>`。
- 当 **Settings → General → Runner skill for agents** 开启时，启动 WSL2 会话会把托管的 `runner` / `runner-dev` 技能（`crates/runner-daemon/src/agent_skill.rs`）同步到 `<wsl_home>/.claude/skills`、`<wsl_home>/.agents/skills` 与 `<wsl_home>/.gemini/antigravity-cli/skills`（并在内容中渲染 WSL 内的 `runner` 命令而非 Windows `C:\…` 路径）。

### 4. 跨边界 `runner` CLI 包装器、`WSLENV`、`--target` 与 Rust 侧路径转换

在 WSL2 内部，Agent 与命令 Hook 通过前置在 `PATH` 中的会话 `bin/runner` 脚本调用 `runner …`：

```text
WSL2 agent (codex / claude / agy / pi)
  ──► session `<wsl_home>/.cache/runner[-dev]/sessions/<id>/bin/runner`
        ──► exact Windows sidecar `<wsl-mount>/…/com.wycstudios.runner[-dev]/bin/runner.exe`
              ──► Windows named pipe `\\.\pipe\com.wycstudios.runnerd[-dev]`
                    ──► Windows runnerd (or local NTFS append to `events.ndjson`)
```

1. **精确锁定 `runner.exe` sidecar 路径：**
   - 当 `/etc/wsl.conf` 设置了 `appendWindowsPath=false` 时，直接调用 `PATH` 上的裸 `runner.exe` 会失败；同时当本机共存已安装的 `Runner` 与开发态 `runner-dev` 时，裸名可能解析到错误的二进制，连向错误的命名管道（`com.wycstudios.runnerd` vs `com.wycstudios.runnerd-dev`）或协议版本不匹配的 daemon。（CLI 与 Hook 客户端在 `wire::Hello` 中传空 `exe_sha256`，见 `crates/runner-cli/src/client.rs:74` 与 `daemon/server.rs:1245`；锁定路径的核心目的是隔离命名管道与确保协议版本一致。）
   - 启动会话时，`runnerd` 通过 `wsl.exe -d <distro> --exec wslpath -u <sidecar>` 将 `app_data_dir.join("bin").join("runner.exe")` 转为精确 Linux 挂载路径并写入 `bin/runner`。若运行 `bin/runner` 时 `WSL_INTEROP` 缺失（例如被中间层启动器清理），`bin/runner` 会先加载 `<linux_session_dir>/wsl-interop.env` 再 `exec` `runner.exe`。
2. **由共享 Rust 常量程序化组装 `WSLENV`：**
   - WSL 互操作仅会把列入 `WSLENV` 的 Linux 环境变量透传给 `runner.exe`。将 `crates/runner-cli/src/env.rs` 中的任务总线环境变量名（`RUNNER_CREW_ID`、`RUNNER_MISSION_ID`、`RUNNER_HANDLE`、`RUNNER_EVENT_LOG`，外加 `MISSION_CWD`、`RUNNER_WSL_DISTRO` 与 `RUNNER_WSL_PWD`）提升为 `crates/runner-core/src/protocol/` 中的共享常量，与 `SESSION_ID_ENV`（`RUNNER_SESSION_ID`，`protocol/mission.rs:7`）和 `hook::{ENDPOINT_ENV, SESSION_ENV, GENERATION_ENV, EXECUTABLE_ENV}`（`protocol/hook.rs:11-14`）放在一起，并提供统一的 `wsl_forwarded_env_keys() -> &'static [&'static str]` 辅助函数，用单元测试核对 `runner-cli` 中读取的每一个 `std::env::var`。
   - `WSLENV` 中每个条目都以纯字符串导出（不加 `/p`，避免误改 `\\.\pipe\…` 这类命名管道路径），同时保留用户原有的 `WSLENV` 条目，并在包装脚本内清除 `SESSION_CLI_ENV`（`#1149`）。
3. **在 `runner.exe` 内完成路径转换（Shell 零参数解析，同时覆盖 `PathBuf` 与 `String` 路径参数）：**
   - Shell 包装脚本**不做**任何 CLI 标志解析：只负责导出会话环境变量（包含 `RUNNER_WSL_DISTRO='<distro>'` 与 `RUNNER_WSL_PWD="$PWD"`）、必要时恢复 `WSL_INTEROP`，并 `exec '<sidecar>/runner.exe' "$@"`。
   - 在 `crates/runner-cli/` 中（包含位于 `crates/runner-cli/src/command/shared.rs:560` 的 `absolute_path`），当 Windows 侧检测到 `RUNNER_WSL_DISTRO` 非空时，`runner.exe` 通过共享 `wsl` 路径转换器在 Rust 侧转换解析后的路径入参：
     - 同时覆盖 `PathBuf` 参数（`--cwd`、非 `"-"` 的文件型 `--task-file`、`--prompt-file`、模板导入导出路径）**以及 `String` 类型的路径参数**——特别是 `worktree remove <target>`（`crates/runner-cli/src/command/cli.rs:183`，当 `<target>` 为路径而非分支名时）与 `role create/update --cwd`（`crates/runner-cli/src/command/cli.rs:224`）。
     - 相对路径（`--cwd .`、`--task-file ./brief.md`）与省略 `--cwd` 时的默认目录（如 `runner worktree create`）统一相对于 `RUNNER_WSL_PWD` 解析，而非 Windows 的 `std::env::current_dir()`。
     - Linux 路径（`/home/…`，或按缓存的发行版挂载前缀识别的自动挂载路径 `/mnt/c/…`）在打开文件或发送 daemon 请求前，转换为规范的 Windows `\\wsl.localhost\<distro>\…` 或盘符路径（同时将旧式 `\\wsl$\…` 输入规范化）。自由文本消息内容（`runner msg post`、`runner ask`、`runner signal`）、标准输入流和退出码从结构上保持原样不受影响。
4. **CLI `--target native|wsl` 参数（`v1`）：**
   - `runner chat start` 与 `runner mission add-role`（`crates/runner-cli/src/command/cli.rs`）新增 `--target <native|wsl>`（可选：省略时继承该运行时在 Windows **Settings → Agents** 的配置，显式传入则覆写为 `native` 或 `wsl`；非 Windows 平台明确报错并给出提示；为 `v2` 预留 `wsl:<distro>` 语法）。在 CLI 实现 PR 中通过 `make guide-cli` 重新生成 `docs/guide/reference/cli.md`。

### 5. Windows 与 WSL2 跨边界路径规则

| 路径对象 | 权威来源与转换规则 |
| --- | --- |
| **Windows 盘符项目目录**（如 `D:\work\my repo\中文`） | 以 Windows 路径存储；启动会话时通过 `wsl.exe -d <distro> --exec wslpath -u <path>` 转换（并缓存该发行版的自动挂载前缀，支持自定义 `/etc/wsl.conf` `[automount] root = /` 而不硬编码 `/mnt/<drive>`）。 |
| **WSL2 文件系统项目目录**（如 `/home/alice/proj` 或 `\\wsl.localhost\Ubuntu\home\alice\proj`） | 在 Windows 侧规范化为 `\\wsl.localhost\<distro>\home\alice\proj`（输入兼容旧式 `\\wsl$\<distro>\…`），传入 `--cd` 时剥离为 `/home/alice/proj`。`v1` 中若用户选择了属于非默认发行版的 `\\wsl.localhost\<other>\…`，前置校验直接拒绝并给出清晰的发行版不匹配提示。 |
| **Agent 配置、凭证、技能与对话记录** | 严格按会话的 `(distro, user)` 在 `\\wsl.localhost\<distro>\<linux_home>` 下解析——绝不混用 `%USERPROFILE%`。 |
| **Mission `events.ndjson`** | 保持在 Windows `%APPDATA%\com.wycstudios.runner[-dev]\missions\<id>\events.ndjson`；`RUNNER_EVENT_LOG` 传入该 Windows 路径，由 `runner.exe` 在本地 NTFS 直接追加（`crates/runner-cli/src/command.rs:111`），避开 DrvFS/9P 的 `flock` 兼容性问题。 |

### 6. WSL2 托管项目上的 `Files` 与 `Changes` 侧栏

位于 Windows 盘符（`D:\…`）的项目继续沿用原生 NTFS `std::fs`、`ReadDirectoryChangesW` 和 Windows `git.exe`，无需改动。托管在 WSL2 内的项目（`\\wsl.localhost\<distro>\<linux_path>`）在 `crates/runner-daemon/src/files/` 内进行三项协同改造（并在 `protocol/files.rs` 中增加一个轻量停止态 WSL 响应变体），对外路径仍保持规范的 `\\wsl.localhost\<distro>\…` UNC 路径：

- **P9NP 前置不唤醒守卫与停止态 WSL 响应（`files/fs.rs`、`files/mod.rs`、`files/watch.rs`、`files/worktree.rs`、`protocol/files.rs`）：**
  - 在 Windows 11 上，通过 P9NP 重定向器对 `\\wsl.localhost\<distro>\…` 发起的**任意** Win32 `std::fs` 调用——包括 `fs::check_root`（`files/fs.rs:15`）、`prepare_watch`（`files/mod.rs:372-406`）、`resolve_root_bounded`（`files/mod.rs:564-608`）、`files::recent_folders`（`files/mod.rs:663-667`）与被动 `worktree_checkout_state_with_hint`（`files/worktree.rs:1085-1197`）——都会自动冷启动已停止的 WSL2 发行版。
  - 因此，每条被动恢复、目录选择器、侧栏/标签页 checkout 状态以及监听路径都必须**先**检查 `WSL_UTF8=1 wsl.exe -l --running -q`，再决定是否对 `\\wsl.localhost\<distro>\…` 发起任何 `std::fs` 或 `wsl.exe -d <distro>` 调用：
    - `files::recent_folders` 保留已停止的 WSL 目录条目，既不唤醒也不误删。
    - `worktree_checkout_state_with_hint` 跳过对已停止 WSL 根目录的探测。
    - `prepare_watch` 跳过 `fs::check_root` / `canonicalize` / `try_rev_parse`，返回一个休眠态 WSL watch 句柄并保持订阅，在 5 s 轮询 tick 中仅复查 `--running -q`，直到 `<distro>` 启动后再初始化 `repo` 并推送 `files/status` + `files/changed`。
    - 为 `FilesRootOutcome` / `files_root` 增加一个轻量增量变体/标志（如 `FilesRootOutcome::WslStopped { path, distro }` 与显式 `wake: bool`），使 `FilesView::apply_outcome`（`surfaces/files/panel_view/roots.rs`）展示干净的休眠态与唤醒操作，而非落入 `Body::Failed` 并取消订阅 `files_watch`。
- **目标感知的发行版内 Linux `git` 调度（`GitLookup::find_for`、`FilesService::git_for`、`files/git.rs`、`files/worktree.rs`、`files/changes/`）：**
  - 为 `GitLookup`（`crates/runner-daemon/src/files/mod.rs:180-205`）增加 `GitLookup::find_for(&self, root: &Path) -> Option<Git>` 与 `FilesService::git_for(&self, root: &Path) -> Option<Git>`，让 `Git` 内部区分 `Host { exe, path_env }` 与 `Wsl { distro }`。将 `files/` 中全部调用点切至 `find_for(root)` / `git_for(root)`：`FilesService::{status, worktrees, index}`（`files/mod.rs:313, 335, 350`）、`prepare_watch`（`:388`）、`resolve_root_bounded`（`:579`）、`files/changes.rs:678`、`files/changes/git.rs:148` 以及 `files/worktree.rs`（`:36` 的 `require_git` 及 `git_lookup.find`）。
  - 当 `root` 解析为 `\\wsl.localhost\<distro>\<linux_path>` 时，`find_for` 直接构造 `Git::Wsl { distro }` 而无需 Windows `PATH` 上存在宿主机 `git.exe`，以 `wsl.exe -d <distro> --cd <linux_path> --exec git -c core.fsmonitor=false …`（`CREATE_NO_WINDOW`）直接在本地 ext4 执行——规避 `dubious ownership` 报错与跨 9P 的 `stat` 性能劣化。
  - `files/` 内需要转换四处绝对路径边界：
    1. `Git::try_rev_parse` / `Git::rev_parse`（`git.rs:188, 194`：`--show-toplevel`、`--absolute-git-dir`、`--git-common-dir`——在 `dir.join(common_dir)` **之前**先将 `/` 开头的 Linux `--git-common-dir` 转为 UNC，保证链接 WSL worktree 正确解析）与 `Git::worktrees`（`git.rs:305`：`git worktree list --porcelain`）将返回的 Linux 路径（`/home/…`）映射回 `\\wsl.localhost\<distro>\home\…`。
    2. `files/worktree.rs` 在调用 `git worktree add -- <target>`（`worktree.rs:942, 959, 1308`）与 `git worktree remove -- <path>`（`worktree.rs:298, 1067`）前，将 `target_path` / `entry.path` 从 `\\wsl.localhost\<distro>\…` 转换为 `<linux_path>`。
    3. `changes/working.rs`（`run_git_neutral_no_index` `:303`、`no_index_numstat` `:340`、符号链接 `new_temp_holder` `:356-365` 与 `diff_hunks_no_index` `:386-400`）将**整个 `neutral_dir`** 落盘到 `<wsl_home>/.cache/runner[-dev]/diff-tmp/`（并将路径转为 Linux 路径），使所有未跟踪/符号链接 `--no-index` Diff 路径统一生效。
    4. 单目录 `fs::list`（`read_dir`）与单文件 `fs::read`（`File::open`，`<= 10 MB`）在 `<distro>` 运行时直接经 Windows `std::fs` 读取 `\\wsl.localhost\<distro>\…`（`crates/runner-core/src/app_paths.rs:574` 的 `normalize_windows_lexical_inner` 已会将 `\\?\UNC\` 还原为 `\\wsl.localhost\…`；Step 0 会实测 `fs::resolve` 的 `canonicalize()` 与 `check_existing_dir` 在 9P 及 Linux 符号链接上的表现）。
- **daemon 侧有界追踪轮询监听器（`files/watch.rs`，`files_read` 经由 `core.files` 路由）：**
  - Step 0 会实测 Windows 11 上 `ReadDirectoryChangesW` 对 `\\wsl.localhost` 的行为。针对 `\\wsl.localhost\<distro>\…` 根目录，`watch.rs` 跳过 `RecommendedWatcher`，直接由现有的 5 s `POLL` 循环驱动更新（`watch.rs:40, 80`），并对 WSL 根目录放开 `self.repo.is_some()` 限制（`watch.rs:250`）使非 Git 目录也能轮询刷新。
  - 将 `files_read`（`daemon/server.rs` / `files::read`）与 `files_list` 一同经由 `core.files` 路由，由 `FilesService` 在 daemon 侧为每个被监听的 WSL 根目录维护**有界 LRU 集合（上限 128 个路径）**，记录近期浏览的目录与打开的文件。每次有效轮询 tick（仅当 `--running -q` 确认 `<distro>` 正在运行时），`watch.rs` 运行发行版内 `git status`（针对 Git 根目录），并严格只比对 `.git/HEAD`、`.git/index`、`refs`、根目录以及该有界近期访问集合的 `(mtime, size)` 时间戳——**绝不经 9P 递归遍历整个仓库**——一旦发现变化即推送 `files/status` 与 `files/changed`。

### 7. 状态上报、Hooks、目录信任与会话存储（`v1`：全部 4 个一等运行时）

**统一 `TargetOs` / `RuntimeTargetContext` 抽象边界（`crates/runner-daemon/src/runtimes/mod.rs`）：**
现有多个适配器路径使用编译期 `cfg!(windows)` 来决定 Shell 引号转义、家目录环境变量或 Hook 命令形态。在 WSL2 场景下，`runnerd` 为 Windows 编译产物，而被拉起的 Agent 运行在 Linux 上。`LaunchContext`、`ProbeContext` 与 `StatusHooks` 统一携带 `RuntimeTargetContext`（`target_os: TargetOs`、`target_home: String`、`target_cwd: Option<String>`、`host_home: PathBuf`、`host_cwd: Option<PathBuf>`、`target_session_dir: Option<String>`、`target_runner_exe: String`）。所有适配器面向 Agent 侧的格式与路径均读取 `ctx.target_os` 而不再读取 `cfg!(windows)`，从而无需按运行时分叉 WSL 代码，也为 `v2` 的 5 个社区运行时铺好基础设施。

全部 4 个 `v1` 一等运行时（**Codex**、**Claude Code**、**Antigravity CLI**、**pi**）都以 **OSC 7501 终端程序状态**（`crates/runner-terminal/src/program_status.rs`，[#861](archive/861-program-status.md)、[#1051](1051-agent-hooks.md)）作为主状态权威来源。由于 `wsl.exe` 会将 PTY stdout 字节原样经 ConPTY 透传到 `runnerd` 的 `libghostty-vt` `TerminalModel`，OSC 7501 跨 WSL2 开箱即用，**无需任何额外子进程或 IPC**。

| 运行时（`v1` 一等） | 当前 Windows 原生机制 | `#988` 中的 WSL2 适配 |
| --- | --- | --- |
| **Claude Code**（`runtimes/claude_code/`） | `--settings {"hooks":{…}}`（`SessionStart`、`UserPromptSubmit`）调用 `<app_data_dir>/bin/runner.exe hook report`；文件型角色指令（`#1602`）；轮询 `transcript_path`；写入 `~/.claude.json` 信任及宿主机 `AccountService`（`CLAUDE_CONFIG_DIR`）。 | `--settings` Hook 命令调用 `<linux_session_dir>/bin/runner hook report …`；文件型角色指令（`#1602`）落盘于 `<linux_session_dir>/` 并传 Linux 路径。`ClaudeStatusWatcher` 通过共享 transcript 路径转换助手将 Linux `transcript_path` 映射为 `\\wsl.localhost\<distro>\…` 以轮询 `TranscriptTail`。目标感知目录信任（`trust.rs`）与 `conversation_folder` 在 `<wsl_home>` 下解析 Linux `CLAUDE_CONFIG_DIR` 覆写及 `<linux_trust_root>`（`TargetOs::Linux` 区分大小写）。跳过 Windows 宿主机 `AccountService`（`claude_code/accounts/mod.rs`，置 `claude_account: None`），让 WSL2 会话直接使用发行版用户原生 `~/.claude`（或 Role `env` 中显式配置的 Linux `CLAUDE_CONFIG_DIR`）。 |
| **Codex**（`runtimes/codex/`） | `-c mcp_servers.runner_hooks={command=…,args=["hook","serve"],env_vars=[…]}`（`runtimes/codex/mod.rs:155`）；`CodexStatusWatcher`（`codex_status.rs:21-63`）；`RolloutScan`（`capture.rs`）；`codex_trust`（`seed_hook_server` + `seed_project_trust`）；`codex exec fork`（`fork.rs`）。 | 由于 Codex 的 MCP 启动器会**清洗继承环境变量**、仅保留 `env_vars` 列表——而经 `WSLInterop` 执行 Windows `runner.exe` 必须依赖每次会话动态生成的 **`WSL_INTEROP`** 套接字路径（`/run/WSL/<N>_interop`，在 `wsl.exe` 启动前未知）——在 WSL2 上将 `mcp_servers.runner_hooks.command` 指向 `<linux_session_dir>/bin/runner`，**同时**在 `env_vars` 中加入 `"WSL_INTEROP"` 与 `"WSL_DISTRO_NAME"`（且 `bin/runner` 仍以读取 `<linux_session_dir>/wsl-interop.env` 作为兜底），为每个会话维持**单个常驻 `runner.exe hook serve` 子进程**。`CodexStatusWatcher` 通过共享 transcript 路径助手将 Linux `transcript_path` 映射为 `\\wsl.localhost\<distro>\…`。`codex_home` 与 `codex_trust` 支持 Linux `CODEX_HOME` 覆写、`TargetOs::Linux` 上区分大小写的 `trust_decided`、`seed_hook_server`（`codex_trust.rs:46`）与 `<linux_trust_root>` 项目信任。为兼容 Codex 0.178.0，启动和恢复 Mission 时均不自动传入 `--add-dir`。无头 Fork（`runtimes/codex/fork.rs`）通过暂存的 fork bootstrap（含解析后的 Linux `codex` 路径、`--cd <linux_cwd>`、`CAPTURED_VARS` + `role.env`）执行，将 `codex_fork_sessions_root` 指向 UNC `<wsl_home>`/`CODEX_HOME` 会话根，并确保 `WSL_BOOT_TIMEOUT (30 s)` + `FORK_MATERIALIZE_TIMEOUT (120 s)` 留有余量落在 `FORK_REQUEST_TIMEOUT (150 s)` 内。 |
| **Antigravity CLI**（`runtimes/antigravity/`） | OSC 7501 + `--settings {"title":{"type":"command",…}}`（`antigravity_title_command`）；`--log-file <app_data>/antigravity/logs/<id>.log` 尾随（`agy_capture.rs`）；`agy_trust.rs`；`conversation_summaries.db`（SQLite）与 `conversation_exists`；`agy --conversation <id>`（`mod.rs:345`）；Windows 侧 `AGY_CLI_DISABLE_AUTO_UPDATE`。 | `antigravity_title_command` 按 `target_os == Linux` 使用 POSIX 引号调用 `<linux_session_dir>/bin/runner hook title`；移除仅针对 Windows 控制台闪烁的 `AGY_CLI_DISABLE_AUTO_UPDATE` 变通项。`--log-file` 传入经 `wslpath -u` 转换的 Windows NTFS 日志路径，使 `runnerd` 继续在本地 NTFS 上尾随日志。目标感知的 `agy_trust.rs`、`antigravity_conversation_exists` 与 `antigravity_summaries_db_path`（`mod.rs:131`，使用 `RuntimeTargetContext::host_home` 而非 `USERPROFILE`）在 `<wsl_home>`（`~/.gemini/antigravity-cli/…`）下解析，`conversation_summaries.db` 遵循下述跨 9P SQLite 策略。 |
| **pi**（`runtimes/pi/pi_status.rs`） | 传递 `-e <app_data_dir>/pi-hooks/runner-status.ts` 与文件型 `--append-system-prompt <file>`（`#1602`）；`runner-status.ts` 以 250 ms 超时连接 `net.Socket().connect(RUNNER_HOOK_ENDPOINT)`；`PiStatusWatcher`（`pi_status.rs:228-249`）尾随 `session_file`。 | 将 `runner-status.ts` 与文件型提示词/角色文件落盘到 `<linux_session_dir>/`，使 `pi` 在 `-e` 和 `--append-system-prompt` 上收到有效的 Linux 路径。当检测到 `RUNNER_WSL_DISTRO` 时，`runner-status.ts` 拉起**单个常驻子进程 `<linux_session_dir>/bin/runner hook serve --jsonl` stdio 桥**（在 `crates/runner-cli/src/hook.rs` 中新增独立 JSONL 模式，与 Codex 的 JSON-RPC 2.0 MCP 循环解耦，经 `deliver()` 转发按行分隔的 `HookReport`），并在 `/reload`（`reason === "reload"`）与 `session_shutdown` 时复用或关闭其 stdin 以防止 `runner.exe` 进程泄漏。`pi_resolve_path` / `pi_conversation_exists_at` 支持 Linux `PI_CODING_AGENT_DIR` / `PI_CODING_AGENT_SESSION_DIR` 覆写，`PiStatusWatcher` 通过共享 transcript 路径助手将 Linux `session_file` 映射为 `\\wsl.localhost\<distro>\…`。 |

**4 个 `v1` 适配器之间的共享契约（并为 `v2` 保留）：**
- **共享 Hook transcript 路径转换（`ClaudeStatusWatcher`、`CodexStatusWatcher`、`PiStatusWatcher`）：** 所有基于 Hook 的 `TranscriptTail` 监听器（`claude_status.rs`、`codex_status.rs:21-63`、`pi_status.rs:228-249`）在 Windows 打开文件前，都将上报的 `transcript_path` / `session_file` 交给统一的 `translate_target_transcript_path(target, path)` 助手，将 Linux 路径（`/home/…`、`/mnt/…`）映射为 `\\wsl.localhost\<distro>\…`（或 Windows 盘符路径）。
- **目标感知的目录信任根解析与 Linux 环境变量覆写（`runtimes/helpers.rs:173-227`、`agy_trust.rs`、`codex_trust.rs`、`claude_code/trust.rs`）：** 当前 `resolve_project_trust_root`（`helpers.rs:173-227`）和 `agy_trust.rs` 直接调用 `std::fs::canonicalize(cwd)`，对 `<linux_cwd>` 会失败；在 WSL 链接 worktree 中，`resolve_worktree_main_root`（`helpers.rs:190-227`）读出的 `.git` 内容为 `gitdir: /home/…`，在 Windows 上 `Path::is_absolute()` 返回 `false`；同时 `codex_trust::trust_decided` / `starts_trusted` 当前按 `cfg!(windows)` 做小写归一化。将目录信任根解析、`starts_trusted` 与 Linux 路径环境变量覆写（`CODEX_HOME`、`CLAUDE_CONFIG_DIR`、`PI_CODING_AGENT_DIR`、`PI_CODING_AGENT_SESSION_DIR`）全部改为目标感知：先通过**宿主机/UNC 路径**（将 `/` 开头的 Linux `gitdir:` 及反向链接按 `\\wsl.localhost\<distro>\` 解析）确定规范祖先与主仓路径，在 `TargetOs::Linux` 上保持路径大小写敏感，再将规范信任根转换回 `<linux_path>` 写入 `<wsl_home>` 配置文件。
- **会话探测与 `CaptureRequest` 拆分 `row_cwd` / `rollout_cwd`（`codex/capture.rs:101, 308-334`）：**
  - `claude_code_project_dir(cwd)`（`claude_code/mod.rs:105`）与 `pi_project_slug(cwd)`（`pi/mod.rs:23`）经 `ProbeContext` 对 `<wsl_home>` 下的 `<linux_cwd>` 进行编码。
  - 在 `crates/runner-daemon/src/runtimes/codex/capture.rs:308-334` 中，`fallback_row_is_unambiguous` 会直接用 `spawn_cwd` 比对 SQLite `sessions.cwd`（`if cwd != spawn_cwd => return false`），而 Windows 侧的 `spawn_pid`（`wsl.exe`）正好会落入该兜底分支。因此将 `CaptureRequest::spawn_cwd` 拆分为 **`row_cwd: String`**（SQLite 中持久化的 `sessions.cwd`，供 `fallback_row_is_unambiguous` 与 `count_capture_siblings` 使用）和 **`rollout_cwd: String`**（WSL2 上为 `<linux_cwd>`，用于匹配 `\\wsl.localhost\<distro>\<linux_home>\.codex\sessions` 下 rollout JSONL 中的 `session_meta.payload.cwd`）。
- **跨 9P SQLite WAL 策略（`Antigravity` `conversation_summaries.db`，以及 `v2` 中的 `OpenCode`）：** 在 Windows 侧直接用 `rusqlite` 经 `\\wsl.localhost` 打开 Linux ext4 上的 SQLite WAL 数据库可能失败或读到陈旧视图，因为 Win32 字节范围锁和 `-shm` 内存映射无法跨 9P 与 Linux POSIX `fcntl` 锁互操作。Step 0 将实测 Windows 只读 `rusqlite` 面对活跃写入 Linux WAL DB 的行为；若锁或可见性经 9P 退化，则对 WSL2 会话退回轻量级发行版内只读查询助手（或有界快照副本）。
- 所有 Hook 准入均保留按次启动的 `generation` 校验（`crates/runner-daemon/src/session/hook_queue.rs`），丢弃旧 WSL 进程的迟到上报。

### 8. 发行版与会话进程生命周期（含 Windows 停止流程）

目前在 Windows 上，`crates/runner-daemon/src/session/pty_runtime.rs` 中的两条停止路径——`stop_and_reap_child`（`:764`）与 `stop_child_owned_by_reader`（`:785`，reader 线程接管子进程后的稳态路径）——都会直接无宽限期调用 `terminate_session_job`，瞬间杀掉 Windows `wsl.exe` 客户端进程，可能导致 WSL2 内部后台化的 Linux 工具子进程残留（或截断 `claude-code` 工具 Shell 的清理流程）。

**`pty_runtime.rs` 中的 WSL2 停止序列（由 `stop_and_reap_child` 与 `stop_child_owned_by_reader` 共享，运行在 `terminate_session_job` 之前）：**
1. **先确认 `<distro>` 是否仍在运行：** 查询 `WSL_UTF8=1 wsl.exe -l --running -q`。若 `<distro>` 已经处于 `Stopped`，则完全跳过步骤 2——停止会话**绝不为了发 `kill` 而冷启动已停止的发行版**。
2. **单次 `wsl.exe` 调用通知并收割已记录的 Linux 进程组：** 读取 `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\pgid` 中的整数 PGID（由 `bootstrap.sh` 经 `/proc/$$/stat` 记录，校验 `pgid > 1`）。启动**单次** `wsl.exe -d <distro> -u <user> --exec /bin/sh -c '…'` 助手发送 `kill -HUP -- -$1`，在 Linux 内部以 `50ms` 间隔轮询 `kill -0 -- -$1` 直至有界宽限窗口结束，若有进程存活则升级为 `kill -KILL -- -$1`（若 Step 0 确认关闭 ConPTY 主端 `ClosePseudoConsole` 也能干净投递 `SIGHUP` 给前台进程组，则二者配合执行）。统筹配置 WSL 宽限时间与 `WINDOWS_KILL_GRACE`，确保单会话停止（以及 daemon 关闭时的多会话并发回收）严格控制在 `runnerd` 8 秒会话回收预算内（`docs/arch/process-model.md`）。
3. **终止 Windows Job Object 并清理目录：** 调用 `terminate_session_job`（`pty_runtime.rs:752`）在 `WINDOWS_KILL_GRACE` 内收割 `wsl.exe`，且仅在 `wsl.exe` 彻底退出后再删除 `sessions/<session_id>/`（避免与迟到的 `SessionEnd` Hook 产生竞态；`session_resume` 总会重新干净创建该目录）。`<distro>` 中不相关的 Shell 与后台服务完全不受影响。

| 生命周期事件 | 行为 |
| --- | --- |
| **启动时默认发行版为 `Stopped`** | UI 本地立即显示 `Starting WSL2 (<distro>)…`（不放无取消功能的 `Cancel` 按钮），`runnerd` 通过去重的 `ensure_wsl_distro_booted` 屏障拉起 `<distro>`（`WSL_BOOT_TIMEOUT = 30 s`，位于 `WSL_LAUNCH_REQUEST_TIMEOUT = 45 s` 内）。 |
| **启动失败或超时** | `runnerd` 在产生孤儿会话前干净中止前置校验；UI 展示具体的前置错误或超时原因及修复引导（如 `Open Settings → Agents →`），保留原有 `LaunchDefinitionRow`。 |
| **工具长时间静默执行** | 保持会话存活；OSC 7501 `working` 维持 Working 状态，不把静默误判为退出。 |
| **外部 `wsl --shutdown` / `wsl --terminate` 或 VM 崩溃** | `wsl.exe` 退出 / ConPTY 收到 EOF；`runnerd` 将会话标记为中断/停止（复用 [#1187](archive/1187-interrupted-missions.md) 的中断任务语义），保留 `agent_session_key` 并提供显式 **Resume**——**绝不**自动重放上一条 prompt 或任务轮次。 |
| **用户点击 Resume（`session_resume`）** | 严格在 `ops/` 入口处、早于 worktree 恢复、`check_working_dir` 与 `conversation_exists` **之前**针对锁定的 `(distro, user)` 执行 `Lxss` 校验与 `ensure_wsl_distro_booted`，随后执行各运行时原生会话恢复命令（`codex resume <id>`、`claude --resume <id>`、`agy --conversation <id>`、`pi --session-id <id>`）。 |

### 9. Windows UI 界面（已签收 `v2` 设计 — 仅在 Settings → Agents 配置）

已签收的 Pencil 设计稿：`yeelinks_design` 仓库中的 `runner/desktop/specs/988-wsl-agent-execution.pen`（`main` @ `d98baf7`），**v2**（`Section Header — v2 Revised`，`xGUnI`）：
- **`v2 · Board 1`（`b5IGvW`）— Settings → Agents（唯一 WSL2 配置入口）：**
  - **单 Agent 常规页（`r7F1v`）：** 在全部 4 个一等运行时（**Codex**、**Claude Code**、**Antigravity CLI**、**pi**）的 General 页新增 **`Environment`** 区块（`wf9EU`），包含 **`Run in: Windows | WSL2 (<distro>)`** 分段选择器（`cmp/WslEnvSelector`，`wEnvSl`）。切换为 `WSL2 (<distro>)` 时，`Executable` 区块（`Bs9sQ`）切为只读的发行版登录 `PATH` 解析结果（`Ready · <version>` + `Refresh`，切回 `Windows` 时恢复原生路径选择器），展示 `Defaults` 按需读取说明，并在版本过低时给出 WSL 内升级提示（`f9fmTt`）。
  - **Agents 列表页（`V1mC4`）：** `Installed` 保持置顶原生优先；配置为 WSL2 的 Agent 将 `WSL2 (<distro>)` 与 Linux 路径内联展示在副标题行（不在每行重复放胶囊）。`Installed` 下方放置不唤醒的 **`WSL2 (Windows Subsystem for Linux)`** 卡片（`w6TlYQ`），展示发行版/用户、`Stopped · cached` 与 `Running` 状态、4 个运行时就绪芯片、WSL1/Interop 诊断横幅（`OYupM`）以及独立的 **`Wake & refresh`** 按钮，确保页面顶部 `Refresh` 始终不唤醒已停止的发行版。
- **`v2 · Board 2`（`huA4E`）— 正常路径零入侵、按需 Info、生命周期卡片与 Runner Light：**
  - **零额外选择器、覆写项或常驻胶囊（`mlgrx`）：** **Launcher**、**Mission `Add role`**、**面板顶栏（`IslandHeader`）**与 **Mission Sessions 侧轨**在正常路径下与原生 Runner 完全一致——Windows + WSL2 混合 Crew 直接继承每个 Role 对应运行时在 **Settings → Agents** 中的配置。
  - **Title-menu Info 浮层（`#1403`，`Gei2N`）：** 按需展示只读的 **`ENVIRONMENT`**（`WSL2 · Ubuntu (alice)`）、**`HOST PATH`**（`\\wsl.localhost\Ubuntu\…`）与 **`LINUX CWD`**（`/home/…`）行（含 macOS / Linux / iOS 客户端经 Remote Access 查看的场景：正常收发 PTY I/O 并支持 Stop 与 Resume，宿主机 WSL 设置在 `v1` 仍仅在 Windows 显示）。
  - **冷启动、前置报错与外部中断恢复（`tfRE6`、`s0f6X2`、`iOBkX`、`YSM6J`）：** Launcher 在冷启动时内联显示 `Starting WSL2 (<distro>)…` 进度，并在配置错误时失败即停（WSL1 / Interop 禁用 / 登录 `PATH` 缺失二进制 → `Open Settings → Agents →`）；面板侧展示居中的 `Starting WSL2 (<distro>)…` 卡片（`iOBkX`，不含无实际取消功能的 `Cancel` 按钮）与 `WSL2 session interrupted` → `Resume` 恢复卡片（`YSM6J`）。
  - **终端面板交互（`jdkxk`）：** 在 WSL2 终端面板中，`Ctrl` 点击 Linux 文件链接（`crates/runner-app/src/file_links.rs`）通过 `(distro, automount_root)` 解析为 `\\wsl.localhost\<distro>\…` 或 Windows 盘符路径；资源管理器文件拖放 / 路径粘贴（`crates/runner-app/src/terminal/paste.rs`）格式化为 Linux 路径（`/mnt/<drive>/…` 或 `/home/…`）；`image_paste_shortcut`（`terminal/paste.rs:12-15`）改为接收目标 OS 参数而非硬编码 `cfg!(windows)`，使 WSL2 会话发送 Linux TUI 快捷键（`\x16`）。
  - **Runner Light 校验（`sipF5`）：** 语义令牌覆盖 Settings（`GR5zm`）、Title-menu Info（`EzZSc`）与外部中断恢复卡片（`AYuy3`）。

## Crate 改动点

- **`crates/runner-core/`**
  - `src/protocol/session.rs`、`src/protocol/mission.rs`、`src/protocol/runtime.rs`、`src/protocol/files.rs`、`src/protocol/socket.rs`、`src/mission_roster.rs`：向会话/任务/运行时协议类型与 `RosterSlot` 追加 `ExecutionTarget`（`Native` | `Wsl2 { distro: String, user: String }`），新增每运行时执行环境偏好与 WSL2 发现状态类型、增量式停止态 WSL `FilesRootOutcome` / wake 标志，在 `socket::request_timeout`（全部 9 个启动/恢复/重启变体）与 `companion_request_timeout()` 新增 `WSL_LAUNCH_REQUEST_TIMEOUT`（`45 s`），并抽取共享任务/WSL 环境变量常量（`RUNNER_WSL_DISTRO`、`RUNNER_WSL_PWD`、任务总线变量、`wsl_forwarded_env_keys()`）。
  - `src/wsl_paths.rs`（供 `runner-daemon`、`runner-cli`、`runner-app` 共享的纯 Windows↔WSL 路径辅助模块）：`\\wsl.localhost\<distro>\…` / `\\wsl$\<distro>\…` 解析与挂载根转换。
- **`crates/runner-daemon/`**
  - `src/model.rs`、`src/repo/session.rs`、`src/db/`、`src/session/launch_definition.rs`、`src/ops/mission/{roster,roles}.rs`：每运行时 Windows 执行偏好存储（`_app_state`），`LaunchDefinition` 与 `LaunchDefinitionRow` 的 `ExecutionTarget`（`Native` 为 `version: 1`，`Wsl2` 为 `version: 2`），`SessionRowDb` 只读 `LaunchDefinitionState::Known | Unsupported { version }` 解码，`ops/mission/roles.rs` 写入 `RosterSlot.execution_target`，以及 `Restart slot` 从 `ctx.roster.file.slots` 读取。
  - `src/wsl/`（`cfg(windows)` 运行时实现 + 跨平台可单测解析器）：`Lxss` 注册表读取（`DefaultDistribution`、`DistributionName`、`Version`、`Flags`）、`WSL_UTF8=1 wsl.exe -l --running -q` 探测、`wsl.exe -d <distro> --exec id -un` 默认用户解析、去重 `ensure_wsl_distro_booted`（`WSL_BOOT_TIMEOUT = 30 s`）、与 `shell_path.rs` 对齐的登录 Shell 环境抓取（`CAPTURED_VARS` + Agent 变量）与 `_app_state` LKG 缓存、前置校验器及单次调用 Linux PGID 停止助手。
  - `src/cli_install.rs` 与 `src/agent_skill.rs`：`install_wsl_session_runner_shim` 生成按会话隔离的 Linux `bin/runner` 包装脚本（导出 `RUNNER_WSL_DISTRO` 与 `RUNNER_WSL_PWD`，并在缺失时加载 `wsl-interop.env` 兜底），并将托管 `runner` 技能同步到 `<wsl_home>/.{claude,agents,gemini/antigravity-cli}/skills`。
  - `src/ops/{session.rs,mission.rs,mission/roles.rs}`、`src/daemon/resume.rs`、`src/session/launch.rs`、`src/session/pty_runtime.rs`、`src/session/manager/{spawn_spec,direct_spawn,mission_spawn,resume,fork}.rs`：`ops/` 入口处早于 `PathLookupGate` worktree/project 调用的前置 WSL 启动，`ResumeConsumer` 共享启动屏障，WSL2 可执行文件与版本解析（`spawn_spec.rs:292` 的 `resolve_role_executable` 跳过 Windows `runtime_overrides`），无项目对话默认 `cwd` 指向 `<wsl_home>`（`spawn_spec.rs:752`），`wsl.exe … --exec /bin/sh <session-bootstrap>` 内嵌 POSIX 单引号 `exec` 与 `wsl-interop.env` + `/proc/$$/stat` PGID 落盘，以及由 `stop_and_reap_child` 和 `stop_child_owned_by_reader` 共用的不唤醒单次 `-<pgid>` 停止流程（置于 `terminate_session_job` 之前）。
  - `src/runtimes/{mod,helpers,codex,claude_code,antigravity,pi}/`：统一 `TargetOs` / `RuntimeTargetContext`；目标感知的 `resolve_project_trust_root`（`helpers.rs:173-227`）、大小写敏感 `starts_trusted` / `trust_decided`、`agy_trust.rs` 与 Linux 路径环境变量覆写（`CODEX_HOME`、`CLAUDE_CONFIG_DIR`、`PI_CODING_AGENT_DIR`、`PI_CODING_AGENT_SESSION_DIR`）；跨 `ClaudeStatusWatcher`、`CodexStatusWatcher` 与 `PiStatusWatcher` 共享的 `translate_target_transcript_path`；`CaptureRequest` 拆分 `row_cwd` 与 `rollout_cwd`（`codex/capture.rs:308-334`）；Codex `mcp_servers.runner_hooks` 指向 `<linux_session_dir>/bin/runner` 并在 `env_vars` 加入 `"WSL_INTEROP"`/`"WSL_DISTRO_NAME"` 以及 staged WSL2 无头 Fork（`codex/fork.rs`）；`Antigravity` POSIX `title` Hook、`wslpath -u` `--log-file`、`RuntimeTargetContext::host_home` `antigravity_summaries_db_path` 及跨 9P SQLite 策略；WSL2 Claude Code 绕过宿主机 `AccountService`；`#1602` 文件型提示词落盘于 `<linux_session_dir>/`；以及 `pi_status.rs` 常驻 `runner hook serve --jsonl` stdio 桥与 `/reload` / `session_shutdown` 清理。
  - `src/files/{mod.rs,git.rs,watch.rs,fs.rs,worktree.rs,changes.rs}` 与 `src/files/changes/{git.rs,working.rs}`：在 `resolve_root_bounded`、`prepare_watch`、`watch.rs`、`recent_folders`（`:663-667`）与 `worktree_checkout_state_with_hint`（`worktree.rs:1085-1197`）加入 P9NP 前置 `--running -q` 守卫；在全部 `files/` 调用点（`mod.rs:313/335/350`、`changes.rs:678`、`changes/git.rs:148`、`worktree.rs:36`）切至目标感知的 `GitLookup::find_for(root)` / `FilesService::git_for(root)`；`git.rs:188` `/` 开头 `--git-common-dir` 转换、`rev_parse`/`worktrees` Linux→UNC 改写与 `worktree.rs` `add`/`remove` UNC→Linux 改写；将整个 `neutral_dir` 落盘到 `<wsl_home>/.cache/runner[-dev]/diff-tmp/`；让 `files_read` 经由 `core.files` 路由；以及 daemon 侧有界 128 路径 LRU 轮询刷新。
- **`crates/runner-cli/`**
  - `src/command/cli.rs`、`src/command.rs`、`src/command/shared.rs`（`:560` 的 `absolute_path`）、`src/env.rs`：为 `chat start` 与 `mission add-role` 增加 `--target native|wsl`；共享环境变量常量；在 `RUNNER_WSL_DISTRO` 设置时于 Rust 侧转换 `PathBuf` 与 `String` 类型的路径入参（`cli.rs:183` 的 `worktree remove <target>`、`cli.rs:224` 的 `role --cwd`）并基于 `RUNNER_WSL_PWD` 解析相对路径。
  - `src/hook.rs`：新增独立的 `serve --jsonl` 模式（与 Codex 的 JSON-RPC 2.0 MCP 循环隔离），经 `deliver()` 转发按行分隔的 `pi` `HookReport` 消息。
- **`crates/runner-app/`**（`v2` Windows UI 与终端链接/粘贴）
  - `src/surfaces/settings/agents/`（Agents 列表行内 WSL2 副标题 + `Installed` 下方带 `Wake & refresh` 的 `WSL2` 卡片 + 单 Agent General 页 `Environment` `Run in: Windows | WSL2 (<distro>)`）、`src/surfaces/start_chat/`（仅内联冷启动进度条与失败即停诊断——不加 Launcher/Add-role 选择器）、面板 Title-menu Info 浮层（`ENVIRONMENT` / `HOST PATH` / `LINUX CWD`）、冷启动与外部中断恢复卡片、`src/surfaces/files/panel_view/roots.rs`（停止态 WSL 响应）、`src/file_links.rs`、`src/terminal/paste.rs`（目标感知的 `image_paste_shortcut`）、`i18n/{en,zh-hans}.toml`。

## 受影响的用户文档页面

交付用户可见 WSL2 控件的实现 PR 需同步更新英文与 `zh-CN` 文档页面（运行 `python3 script/check-guide-translations.py` 校验），并运行 `make guide-cli` 更新新增的 `--target` CLI 参数文档：

- `docs/guide/getting-started/install.md` 与 `docs/guide/zh-CN/getting-started/install.md` — 将“在 Windows 上 Agent 仅原生运行、不经 WSL”的说明更新为“默认原生运行 + 可选在 **Settings → Agents** 配置默认 WSL2 发行版及互操作要求”。
- `docs/guide/reference/supported-agents.md` 与 `docs/guide/zh-CN/reference/supported-agents.md` — 说明 4 个一等运行时（`Codex`、`Claude Code`、`Antigravity CLI`、`pi`）的每 Agent WSL2 配置、带 **Wake & refresh** 的缓存探测及 WSL2 Hook/状态机制。
- `docs/guide/reference/cli.md`（及中文文档相关说明）— 记录 `runner chat start` 与 `runner mission add-role` 的 `--target native|wsl` 参数。
- `docs/guide/concepts/sessions.md` 与 `docs/guide/guides/troubleshooting.md`（及对应 `zh-CN` 版本）— 记录按会话锁定的执行目标、冷启动行为、Title-menu Info WSL2 元数据、外部 `wsl --shutdown` 中断与显式恢复，以及 WSL1 / `interop.enabled=false` / `nvm` `PATH` 排查说明。

## 实施步骤

0. **Step 0 — Windows 11 + WSL2 真机预研验证（最终 Windows QA 的前置门禁）：**
   - 在真实 Windows 11 + WSL2 Ubuntu 宿主机上（包含中文系统显示语言及含中文/空格路径）验证以下实测行为：
     1. 本地化 Windows 上 `HKCU\…\Lxss` 注册表字段、`WSL_UTF8=1 wsl.exe -l --running -q` 与 `wsl.exe -d <distro> --exec id -un`（含 `/etc/wsl.conf` `[user] default=<name>` 覆写 `DefaultUid`）在不唤醒已停止发行版前提下的准确性；验证在停止态跳过对 `\\wsl.localhost` 的 `std::fs` 调用可避免 P9NP 冷启动，并实测 WSL2 冷启动耗时与 `WSL_BOOT_TIMEOUT = 30 s` 的匹配度。
     2. 按会话 `bin/runner` 包装脚本（`WSLENV` + `RUNNER_WSL_DISTRO` + `RUNNER_WSL_PWD` + `wsl-interop.env`）→ `runner.exe`（`PathBuf` / `String` 路径 / `--cwd .` / 省略 `--cwd` 转换 + NTFS `events.ndjson` 追加 + 命名管道）执行 `msg post`、`msg read`、`mission feed` 的端到端往返。
     3. 在 `env_vars` 加入 `"WSL_INTEROP"` / `"WSL_DISTRO_NAME"` 后 Codex `mcp_servers.runner_hooks` 的运行情况、`Claude Code` 单次 `runner hook report`、`pi` 常驻 `runner hook serve --jsonl`（`editor_draft` 延迟远低于 250 ms + `/reload` 清理）、三者共享的经 `\\wsl.localhost` `TranscriptTail` 轮询，以及从 Windows 经 `\\wsl.localhost` 对 `<wsl_home>/.claude.json` 和 `<wsl_home>/.codex/config.toml` 执行原子写入（`write_config_atomically`）。
     4. 跨 9P 用 Windows 只读 `rusqlite` 访问活跃写入的 Linux WAL SQLite 数据库（`Antigravity` `conversation_summaries.db`），确认直接只读访问是否安全或需启用发行版内查询/快照回退方案。
     5. 验证 `ClosePseudoConsole` 是否能向 WSL2 内 Linux 前台进程组投递 `SIGHUP`，并结合 `/proc/$$/stat` PGID 采集与单次 `-<pgid>` `HUP` → `KILL` 回收后台子进程，确认总耗时在 `runnerd` 8 秒回收预算内，以及 `wsl --terminate <distro>` 触发中断时不自动重放 prompt。
     6. 确认 Windows 11 上 `notify::RecommendedWatcher`、`files/fs.rs` `canonicalize()`、`app_paths.rs` `check_existing_dir`、链接 worktree 的 `gitdir: /home/…` + `--git-common-dir` 解析在 `\\wsl.localhost\<distro>\…` 上的行为，并实测 `wsl.exe -d <distro> --exec git status` / `git diff` / `git worktree add` 延迟。
1. **Step 1 — `ExecutionTarget`、每运行时宿主机偏好、`LaunchDefinitionRow` v2、`Lxss` 发现与启动屏障（`runner-core`、`runner-daemon`）：**
   - 新增 `ExecutionTarget`（`user: String`）、4 个一等运行时的每运行时执行偏好持久化（`Native` | `Wsl2`）、WSL2 行 `LaunchDefinitionRow` `version: 2`、`repo/session.rs` 只读 `LaunchDefinitionState::Known | Unsupported { version }` 列表解码，以及 `socket.rs` 覆盖全部 9 个启动/恢复/重启变体与 `companion_request_timeout()` 的 `WSL_LAUNCH_REQUEST_TIMEOUT`；实现 `wsl_paths.rs` 与 `crates/runner-daemon/src/wsl/`（`Lxss` 注册表读取、`WSL_UTF8=1 wsl -l --running -q`、`id -un` 用户解析、去重 `ensure_wsl_distro_booted`、与 `shell_path.rs` 对齐的 `CAPTURED_VARS` 探测与 `_app_state` LKG 缓存）。
2. **Step 2 — `ops/` 前置冷启动、ConPTY `wsl.exe` 启动、内嵌 `exec` 的 `bootstrap.sh`、单次 `pgid` 停止、`WSLENV` 包装器与 CLI `--target` + 路径转换（`runner-daemon`、`runner-cli`）：**
   - 将 `ExecutionTarget::Wsl2` 前置启动接入 `ops/{session,mission,mission/roles}.rs` 入口（早于 `PathLookupGate` worktree/project 调用）、`ResumeConsumer` 共享启动屏障、`ops/mission/roles.rs` + `resume.rs` `ctx.roster.file.slots` 保留、`launch.rs`（`bootstrap.sh` 内嵌 POSIX 单引号 `exec` + `wsl-interop.env` + `/proc/$$/stat` `pgid`）、`pty_runtime.rs`（`stop_and_reap_child` 与 `stop_child_owned_by_reader` 共用的不唤醒单次 `-<pgid>` 清理，位于 `terminate_session_job` 之前）、`cli_install.rs` 及 `runner-cli`（`--target native|wsl` + `RUNNER_WSL_DISTRO`/`RUNNER_WSL_PWD` 对 `PathBuf` 和 `String` 路径参数的转换 + `wsl_forwarded_env_keys()`）。
3. **Step 3 — 统一 `RuntimeTargetContext`、全部 4 个一等运行时适配器（`Codex`、`Claude Code`、`Antigravity CLI`、`pi`）与 WSL `Files`/`Changes`（`runner-daemon`、`runner-cli`）：**
   - 在 `runtimes/mod.rs` 引入 `TargetOs` / `RuntimeTargetContext`；使 `resolve_project_trust_root`、`starts_trusted`/`trust_decided`（Linux 区分大小写）、`agy_trust.rs`、`antigravity_summaries_db_path` 与 Linux 路径环境变量覆写（`CODEX_HOME`、`CLAUDE_CONFIG_DIR`、`PI_CODING_AGENT_DIR`、`PI_CODING_AGENT_SESSION_DIR`）支持目标感知；跨 `ClaudeStatusWatcher`、`CodexStatusWatcher` 与 `PiStatusWatcher` 接入共享 `translate_target_transcript_path`；拆分 `CaptureRequest` 的 `row_cwd`/`rollout_cwd`；为 Codex MCP `env_vars` 加入 `"WSL_INTEROP"`/`"WSL_DISTRO_NAME"` 并实现 staged WSL2 `codex/fork.rs`；将 `#1602` 文件型提示词落盘到 `<linux_session_dir>/`；在 `crates/runner-cli/src/hook.rs` 新增 `serve --jsonl` 并为 `pi` 加上 `/reload` / `session_shutdown` 清理；接入按需缓存的 WSL `model_discovery()`；并在 `crates/runner-daemon/src/files/` 全量接入 P9NP 前置不唤醒 `GitLookup::find_for`/`FilesService::git_for`、停止态 WSL `FilesRootOutcome`、`git.rs:188` `--git-common-dir` 转换、`worktree.rs` Linux 路径转换、整个 `neutral_dir` 落盘、`files_read` 路由至 `core.files` 与 128 路径有界 LRU 轮询监听。
4. **Step 4 — 已签收 `v2` Windows UI 界面与双语文档更新（`runner-app`、`docs/guide/`）：**
   - 按 `v2 · Board 1`（`b5IGvW`）实现 **Settings → Agents**（原生优先 `Installed` 列表与行内 `WSL2 (<distro>)` 副标题、`Installed` 下方带 `Wake & refresh` 与 WSL1/Interop 横幅的不唤醒 `WSL2` 卡片、单 Agent General 页 `Environment` `Run in: Windows | WSL2 (<distro>)` 选择器与只读 Linux `Executable` + 版本过低提示）以及 `v2 · Board 2`（`huA4E`）（Launcher 内联冷启动/失败即停诊断而不增加 Launcher/Add-role 选择器或常驻顶栏胶囊、Title-menu Info 浮层 `ENVIRONMENT`/`HOST PATH`/`LINUX CWD`、无 `Cancel` 按钮的面板冷启动卡片与外部中断 `Resume` 卡片、停止态 WSL Files 根处理、WSL2 终端文件链接/拖放/目标感知 `image_paste_shortcut`、Runner Light 对比、本地化文案以及 EN/`zh-CN` 用户文档更新）。

## 验证方案

### 自动化测试

- **持久化、每运行时偏好与列表加载弹性（`runner-daemon`，全平台）：**
  - 4 个一等运行时的每运行时 Windows 执行偏好可干净持久化（默认 `Native`），启动时解析并锁定为 `Wsl2 { distro, user }`，之后切换设置不影响已有会话。
  - `Native` 行写出 `LaunchDefinitionRow` `version: 1`（与现有 golden 完全一致）；`Wsl2 { distro: "Ubuntu", user: "alice" }` 行写出 `version: 2`，并在模拟默认发行版/用户或 Settings 偏好变更后，经 `session_resume`、`session_fork`、`add_role` 与 Mission `Restart slot`（经 `ctx.roster.file.slots`）仍保持原值不变。
  - 向 `sessions` 插入合成的 `version: 99` 行时，`list_recent_direct`、`list_archived_direct`、`list_for_mission` 与 `roster_rows_for_mission` 仍成功加载其他所有行；`session_resume` 与 `session_fork` 仅明确拒绝该 `version: 99` 行；`set_live_agent_session_key` / `set_launch` 绝不覆写已存的 `version: 99` JSON。
- **发现、冷启动预算、`WSLENV` 与 Rust 侧 CLI 路径转换（`runner-core`、`runner-daemon`、`runner-cli`，全平台）：**
  - 模拟 `Lxss` 注册表快照（缺失键、WSL1 `Version = 1`、`Flags` 互操作位关闭、多发行版与 `DefaultDistribution` GUID），测试不依赖 `DefaultUid` 的有效用户解析、`wsl -l --running -q` 对非 ASCII 发行版名的 UTF-8 解析，以及 `bash`/`zsh`/`fish` 下的 `CAPTURED_VARS` 解析。
  - 验证 `socket::request_timeout` 将全部 9 个启动/恢复/重启变体及 `companion_request_timeout` 对 Remote Access 恢复/重启延长至 `WSL_LAUNCH_REQUEST_TIMEOUT`（`45 s`）；`ensure_wsl_distro_booted` 对并发冷启动去重并在 `WSL_BOOT_TIMEOUT`（`30 s`）干净中止；`bootstrap.sh` 对多行 prompt 与 JSON `--settings` 正确内嵌 POSIX 单引号 `exec` 与 `/proc/$$/stat` PGID 采集且不触碰 `WINDOWS_CREATE_PROCESS_ARGV_SAFE_LIMIT`。
  - 穷举校验 `wsl_forwarded_env_keys()` 覆盖 `SESSION_ID_ENV`、全部 `hook::*_ENV` 常量、任务总线变量、`RUNNER_WSL_DISTRO` 与 `RUNNER_WSL_PWD`，同时排除 `SESSION_CLI_ENV`。
  - 在 `RUNNER_WSL_DISTRO=Ubuntu` 与 `RUNNER_WSL_PWD=/home/alice/repo` 条件下验证 `runner-cli` 路径转换：同时覆盖 `PathBuf` 参数（`--cwd /home/alice/repo`、相对路径 `--cwd .` / `--task-file ./t.md`、省略 `--cwd`，保持 `--task-file -` 不变）**以及** `String` 类型路径参数（`worktree remove /home/alice/repo/.worktrees/foo`、`role update --cwd /home/alice/repo`），将 `\\wsl$\…` 规范化为 `\\wsl.localhost\…`，转换自定义自动挂载路径（`/c/Users/孙继瑞/My Repo`），拒绝跨发行版 UNC 路径，保持 `runner msg post`/`ask` 消息正文原样不变，并校验 `--target native|wsl`（含非 Windows 拒载）。
- **一等运行时适配器、`hook serve --jsonl` 与 `files/` WSL Git（`runner-daemon`、`runner-cli`）：**
  - `RuntimeTargetContext`（`TargetOs::Linux`）在全部 4 个一等适配器中驱动引号转义、家目录环境变量、Linux 路径覆写（`CODEX_HOME`、`CLAUDE_CONFIG_DIR`、`PI_CODING_AGENT_DIR`、`PI_CODING_AGENT_SESSION_DIR`）、大小写敏感 `starts_trusted` 与文件落盘；WSL2 `resolve_role_executable` 在 CLI 仅存在于 WSL2 时成功（忽略宿主机 Windows `runtime_overrides`）；`ops/` 前置发行版校验/启动早于 worktree/project `PathLookupGate`、`check_working_dir` 与 `conversation_exists` 执行。
  - Codex `mcp_servers.runner_hooks` 在 `env_vars` 中包含 `"WSL_INTEROP"` 与 `"WSL_DISTRO_NAME"` 并指向 `<linux_session_dir>/bin/runner` 以及 staged WSL2 `codex/fork.rs`；`hook.rs` 的 `serve --jsonl` 正确转发 `pi` `HookReport` 行且不影响 Codex MCP JSON-RPC 模式；`Antigravity` 使用 POSIX `title` 命令（不设 `AGY_CLI_DISABLE_AUTO_UPDATE`）、`agy --conversation <id>`、`wslpath -u` `--log-file` 与 `host_home` `antigravity_summaries_db_path`；共享 `translate_target_transcript_path` 覆盖 `ClaudeStatusWatcher`、`CodexStatusWatcher` 与 `PiStatusWatcher`；`CaptureRequest` 在 `fallback_row_is_unambiguous` 中正确区分 `row_cwd` 与 `rollout_cwd`；`resolve_project_trust_root` 经 UNC 解析链接 WSL worktree 的 `gitdir: /home/…` 并映射回 `<linux_path>`；WSL2 启动 Claude Code 时绕过宿主机 `AccountService`（`claude_account: None`）。
  - 验证即使宿主机不存在 `git.exe`，`GitLookup::find_for` / `FilesService::git_for` 在 `mod.rs`、`changes.rs`、`changes/git.rs` 与 `worktree.rs` 中也能构造 `Git::Wsl`；验证 `git.rs:188` `/` 开头 `--git-common-dir` 及 `rev_parse`/`worktrees` Linux→UNC 改写与 `worktree.rs` `add`/`remove` UNC→Linux 改写；验证 `resolve_root_bounded`、`prepare_watch`、`watch.rs`、`recent_folders` 与 `worktree_checkout_state_with_hint` 的 P9NP 前置 `--running -q` 守卫在发行版停止时对 `\\wsl.localhost` 产生零 `std::fs` 调用；验证 `files_read` 喂入有界 128 路径 LRU 轮询并同时覆盖 Git 与非 Git WSL 根目录。
- **质量门禁：** `make verify` / Windows CI 等效命令（`cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings`、`cargo test --locked --workspace`、`cargo fmt --all -- --check`、`git diff --check`、`make guide-cli-check` 及 `python3 script/check-guide-translations.py`），并对新增的进程停止、共享启动屏障与 `files/watch` 轮询测试执行 `cargo nextest run --stress-count 20`。

### 实机验证（Live checks）

依据 `AGENTS.md` Test Scope 在原生 Windows 11 x64 + WSL2 主机上选定（含本地化 Windows 显示语言验证），结果记录于 `docs/tests/runs/988-wsl-agent-execution-win.md`：

| 用例 | 平台 | 原因 |
| --- | --- | --- |
| **RT-LIFE-01 / 05 / 07 / 08**（`WSL2` 上的 `codex`、`claude-code`、`antigravity`、`pi`） | `win` | 验证经 **Settings → Agents** 单 Agent `Run in: WSL2` 与 `--target wsl` 启动 WSL2 对话、OSC 7501 状态、Antigravity `--log-file` + title Hook + `agy --conversation <id>`、经共享 UNC 轮询 transcript 的 Escape 中断对账（`Claude`/`Codex`/`pi`）、Title-menu Info 浮层元数据、停止后按锁定 `(distro, user)` 恢复，以及 `/new` 或 `/clear` 重键。 |
| **RT-START-01**（`WSL2` 上的 `codex`、`claude-code`、`antigravity`、`pi`） | `win` | 验证无人值守首轮投递（含内嵌于 `bootstrap.sh` 的超长多行 prompt 与 `#1602` 文件型提示词）以及在 Windows 目录（`C:\tmp\smoke 空格 中文`）、原生 WSL2 目录（`/tmp/smoke 空格 中文`）和链接 WSL2 worktree（`gitdir: /home/…`）上的目标感知 `<wsl_home>` 目录信任写入。 |
| **MIS-MSG-01 & MIS-DRAFT-01 / 04**（Windows + WSL2 混合 Crew） | `win` | 验证 `RUNNER_SESSION_ID` / `RUNNER_HOOK_ENDPOINT` / `WSL_INTEROP` 透传、混合 Windows + WSL2 Mission 继承 **Settings → Agents** 目标（及 `runner mission add-role --target wsl`）、`msg post`/`read`、`UserPromptSubmit`/`input` 确认，以及 `pi` 经 `runner hook serve --jsonl` 的 `editor_draft` 暂挂与 `/reload` 清理。 |
| **#988 已停止发行版冷启动与不唤醒 Settings/Files**（特性专属） | `win` | 在 `<distro>` 处于 `Stopped` 状态时，打开 **Settings → Agents**（并点击页顶 **Refresh**）、打开目录选择器（`recent_folders`）及重新打开带有已保存 WSL 根目录的 **Files** 面板；确认 `wsl -l --running -q` 保持为空（零 P9NP 冷启动），随后点击 **Wake & refresh**（或启动 WSL2 对话），确认立即展示 `Starting WSL2 (<distro>)…` 并在 `WSL_BOOT_TIMEOUT` 内按需启动成功。 |
| **#988 优雅 `-<pgid>` 停止与 `wsl --terminate` 中断**（特性专属） | `win` | 在另一个独立 WSL Shell 中运行无关的 `sleep 300`，同时让 Runner WSL2 Agent 运行工具子 Shell；在 Runner 中点击 **Stop**，确认 Agent 及其工具子进程在 Job 终止前干净退出而 `sleep 300` 存活；随后对运行中会话执行 `wsl --terminate <distro>`，确认 Runner 标记其为中断/停止且不自动重放 prompt，并对已停止发行版的会话点击停止时不会唤醒 WSL。 |
| **#988 前置诊断与原生回归**（特性专属） | `win` | 验证 WSL 中缺少 CLI、`interop.enabled=false` 及 WSL1 均返回清晰的非回退错误；验证正常路径下 Launcher / Mission `Add role` / 面板顶栏视觉完全不变，原生 Windows 会话继续写入 `version: 1` 且行为无回归，`Runtime::Shell` 保持 Windows 原生执行。 |
| **WS-FILES-01 / WS-CHANGES-13**（WSL2 托管项目 `\\wsl.localhost\<distro>\…`） | `win` | 在 **Files** 和 **Changes** 中打开 `/home/<user>/…` 内的 Git 仓库：验证无 `dubious ownership` 报错，状态与 Diff 快速渲染（`Uncommitted`、`Branch`、`Commit`、未跟踪/符号链接 `--no-index` Diff 以及 worktree 创建/删除），以及 WSL2 Agent 编辑并提交文件后由有界轮询驱动实时刷新。 |
