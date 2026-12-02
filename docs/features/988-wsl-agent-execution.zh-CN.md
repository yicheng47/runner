# 988 — 从 Windows 版 Runner 运行 WSL2 中的 Agent CLI（中文对照版）

> **阅读说明**：本文档与同目录下的英文规范 [`988-wsl-agent-execution.md`](./988-wsl-agent-execution.md) 保持章节标题、编号、表格与代码路径 **1:1 严格对齐**，用于中英对照审阅。

跟踪 Issue：[#988](https://github.com/yicheng47/runner/issues/988)。状态：草案（`needs-design`，提交维护者进行设计与架构签字确认后再进入编码）。

代码引用基于 `main` 分支提交 `8a5f62ca`（2026-12-02）。由于具体实现横跨 `LaunchDefinitionRow` 持久化、`runnerd` 进程/PTY 生命周期、运行时适配器、`files/` Git 执行链路以及 Windows UI 界面，后续代码实现的 Pull Request 将携带 `core-review`、`risk-high` 与 `needs-live-test`（Windows）标签。

## Motivation（背景与动机）

在 Windows 上，Runner 目前仅在宿主机原生环境启动 Agent CLI（源于 [#437](https://github.com/yicheng47/runner/issues/437) 的决策：“native spawn, never WSL”）。但大量 Windows 开发者将代码仓库、SSH 密钥、语言工具链以及编码 Agent CLI（`codex`、`claude`、`pi`）统一安装在 WSL2 发行版内。目前他们必须在 Windows 原生环境重新安装 Node.js、Git for Windows 和每个 Agent CLI，重新登录账号，并在 Windows 路径下工作。

允许原生 Windows 桌面端与 `runnerd` 直接拉起 WSL2 内的 Agent CLI，可以让用户直接复用已有的 Linux Agent 安装、账号凭证、Skills、MCP 服务和开发工具链，同时继续在 Windows Runner 中统一管理聊天与任务协作（Mission）。

本特性不同于 [#823](archive/823-linux-support.md)（在 Linux 或 WSLg 内直接运行 Linux 版 `runner-app`、`runnerd`、`runner` 全家桶）：在本方案中，GPUI 桌面应用与后台守护进程 `runnerd` 保持原生运行在 Windows 上（使用 `%APPDATA%\com.wycstudios.runner[-dev]`、ConPTY 与命名管道 `\\.\pipe\com.wycstudios.runnerd[-dev]`），仅被拉起的 Agent 会话进程运行在 WSL2 内。

## Decisions（核心决策）

针对 [#988](https://github.com/yicheng47/runner/issues/988) 中的开放问题及 `v1` 范围边界，拟定如下决策：

1. **运行目标（ExecutionTarget）保存在会话上（通过 `LaunchDefinitionRow` 版本号隔离），不保存在角色（Role）上。** `ExecutionTarget`（默认 `Native`，或 `Wsl2 { distro: String, user: String }`）记录在每个会话的启动定义中（位于 `crates/runner-daemon/src/repo/session.rs` 的序列化行结构 `LaunchDefinitionRow`，映射至 `crates/runner-daemon/src/model.rs` 的内存结构 `LaunchDefinition`，并暴露在 `SessionRow` 与 `DirectSessionEntry` 上），使 `Role` 模板保持与环境无关，可在 Windows 与 WSL2 之间复用。原生会话保持 `LaunchDefinitionRow.version = 1`；WSL2 会话写入 `version = 2`，从而保证用户若降级到旧版 Runner 时旧版会直接拒绝该记录，而不会忽略新字段静默在 Windows 原生启动 Agent（回应评审 #1）。
2. **`v1` 仅支持启动当前默认 WSL2 发行版，但在会话创建时同时固化 `distro` 与非空的 `user`。** `v1` 创建新 WSL 会话时仅针对机器**当前的默认 WSL 发行版**（要求 WSL 版本为 2，拒绝 WSL1），不在界面中提供多发行版选择器。创建会话时，`runnerd` 解析并持久化具体发行版名称（如 `"Ubuntu"`）与必填的 Linux 用户名（`user: String`，如 `"alice"`），确保后续即便用户执行了 `wsl --set-default` 或修改了默认 UID，`session_resume` 与任务槽位重启（`Restart slot`）也始终回到原发行版与原用户目录（回应评审 #6、#7）。
3. **`v1` 覆盖四个第一梯队 Runtime 中的三个（`Codex`、`Claude Code`、`pi`）。** 按 `CONTRIBUTING.md` 定义，Runner 的四个第一梯队（first-class）Runtime 为 **Claude Code**、**Codex**、**Antigravity CLI** 和 **pi**。`v1` 在通用的 `ExecutionTarget` 抽象层之上率先支持 **Codex**、**Claude Code** 和 **pi** 在 WSL2 中运行；第四个第一梯队 Runtime（**Antigravity CLI**）与各社区维护 Runtime（`Grok Build`、`GitHub Copilot CLI`、`Cursor`、`OpenCode v2`、`TRAE CLI 2.0`）在 Windows + WSL2 核心互操作、Hook 与生命周期验证稳定后于 `v2` 跟进（回应评审 #6、#9）。
4. **通过 WSL 互操作调用随包分发的 Windows `runner.exe` sidecar，并由 `runner.exe` 在 Rust 侧统一完成路径转换。** WSL2 内的 Linux 进程无法直接打开 Windows 命名管道（`\\.\pipe\com.wycstudios.runnerd[-dev]`）。`v1` 不额外分发第二套 Linux `runner` 二进制或开启跨虚拟机 TCP/`AF_VSOCK` 监听，而是由 `runnerd` 生成极薄的会话级 Linux `runner` 包装脚本：仅导出 `RUNNER_WSL_DISTRO`、用共享 Rust 常量组装 `WSLENV`，然后直接 `exec` 当前应用数据目录中配套的 Windows sidecar（`%APPDATA%\com.wycstudios.runner[-dev]\bin\runner.exe`）。路径转换放在 `runner.exe` 内部——在 `clap` 解析出强类型 `PathBuf` 参数后复用统一的 `wsl` 路径转换器处理，从而在构造上保证自由文本消息原封不动，且绝不会出现 Shell 脚本与 `clap` 参数定义脱节的问题（回应评审 #4、#5）。
5. **发行版按需启动、在终止 Win32 Job 前先优雅清理 Linux 进程组、中断后显式恢复。** 启动 WSL2 会话时若默认发行版处于停止状态则按需拉起。停止会话时，若发行版仍在运行，先向会话记录的 Linux 进程组发送信号优雅终止子进程树，再终止 Windows 侧 `wsl.exe` 所在的 Job Object——绝不调用 `wsl --terminate` 或 `wsl --shutdown`，也绝不会为了发 `kill` 而把已经停止的发行版重新拉起来（回应评审 #8）。若会话运行期间 WSL 被外部关闭，Runner 将会话标记为中断/已停止，仅提供用户显式点击的 `Resume`，绝不自动重发上一轮提示词或任务。
6. **预检失败直接报错（Fail closed）——绝不静默退回 Windows。** 只要会话选定了 WSL2，一旦启动前预检失败（未安装 WSL、默认发行版是 WSL1、Windows 互操作被禁用、WSL 登录 `PATH` 中找不到目标 Agent、或项目目录在该发行版中不可达），启动立即中止并给出具体原因与可执行恢复建议，绝不静默改跑 Windows 本机二进制。

## Scope（范围界定）

### In scope (`v1` 纳入范围)

- 会话级 `ExecutionTarget`（`Native` | `Wsl2 { distro: String, user: String }`）持久化至 `LaunchDefinitionRow`（`Native` 写 `version: 1`，`Wsl2` 写 `version: 2`），同时将会话列表反序列化改为前向兼容容错（单条未知版本记录绝不拖垮其它会话列表加载），并在 `session_resume`、`session_fork` 及任务 `Restart slot` 中完整保留。
- 不受系统显示语言影响的 WSL2 发现机制：直接读取 Windows 注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` 配合 `WSL_UTF8=1 wsl.exe -l --running -q`，完成 WSL2 版本门禁、互操作检查，以及默认 WSL2 发行版内 **Codex**、**Claude Code**、**pi** 的登录 Shell `PATH` 探测（打开设置页绝不冷启动已停止的发行版）。
- 基于 ConPTY 执行 `wsl.exe -d <distro> -u <user> --cd <linux_cwd> -- …`，包含会话级 Linux bootstrap 脚本、PGID 记录、环境变量注入与启动前预检。
- 会话级 Linux `runner` 包装脚本转发至配套 Windows `runner.exe` sidecar，由 Rust 常量统一生成 `WSLENV`，并在 `runner.exe` 内完成 `PathBuf` 参数转换。
- Windows ↔ WSL2 双向路径解析（`wslpath`、`\\wsl.localhost\<distro>\…`、兼容旧版 `\\wsl$\<distro>\…`），完整覆盖含空格与中文（CJK）字符的路径，同时支持存放在 Windows 盘符与 WSL2 内部文件系统的项目。
- **一步到位支持 WSL2 内部项目（`\\wsl.localhost\<distro>\…`）上的 `Files` 与 `Changes` 侧边面板**：在 `<distro>` 内部直接调用原生 Linux `git`，并在 `files/watch.rs` 中采用“不唤醒已停止发行版”的状态/时间戳轮询刷新。
- 打通 **Codex**、**Claude Code**、**pi** 的状态展示、会话标识、对话记录（transcript/rollout）监听、目录信任、原生分叉（Fork）与 Mission 消息投递（复用零 IPC 的 ConPTY OSC 7501 终端状态，并适配各 Runtime 的 identity/coordination hooks 与 WSL `$HOME` 目录读取）。
- Windows 端 Launcher、Mission 槽位配置及 **Settings → Agents** 界面接入（待 Pencil 设计稿签字后实施），并同步更新中英双语用户指南。

### Deferred to `v2` and non-goals（延后至 `v2` 及非目标项）

- **`v2` Runtime 扩展**：第四个第一梯队 Runtime（**Antigravity CLI**）及社区维护 Runtime（`Grok Build`、`GitHub Copilot CLI`、`Cursor`、`OpenCode v2`、`TRAE CLI 2.0`）的 WSL2 适配，以及后续视需求评估的多发行版选择。
- **不支持 WSL1（非目标）**：WSL1 无真实 Linux 内核，文件系统、软链接与进程组语义均存在差异；默认发行版为 WSL1 时直接拒绝并提示升级命令。
- **`v1` 不单独分发 Linux `runner` 二进制或 TCP/vsock 桥接服务（非目标）**：除非 Step 0 实测证明 `runner.exe` 互操作无法满足任务协作与 Hook 延迟指标，否则不引入。
- **不修改角色/团队模板格式（非目标）**：运行目标是 Windows 会话的本机运行期选择，不写入跨机导入导出的 `.role.toml` / `.crew.toml` 模板（[#804](archive/804-crew-role-templates.md)）。
- **宿主机全局管理页面在 `v1` 保持作用于本机 Windows（非目标）**：**Settings → Skills**、**Settings → MCP**、**Settings → Usage**、**Claude Code 多账号管理**（`CLAUDE_CONFIG_DIR` 切换器）、**首次运行向导 `npm` 安装**以及 **Settings → Agents → Update** 后台升级任务在 `v1` 仍仅管理宿主机 Windows `%USERPROFILE%`；WSL2 会话直接使用 Linux 用户自身的 `<wsl_home>` 原生配置，CLI 升级在 WSL 内执行。（当全局 **Runner skill for agents** 开关开启时，启动 WSL2 会话会按需将托管的 `runner` 技能同步写入 `<wsl_home>`。）
- **不接管全局 WSL 虚拟机生命周期（非目标）**：Runner 绝不执行 `wsl --terminate` 或 `wsl --shutdown`，不在 WSL 内常驻保活守护进程，也不修改用户的 `/etc/wsl.conf`。

## Design（详细设计）

### 1. 会话数据模型、行版本号与降级/列表加载安全性（回应评审 #1、#7）

在内存结构 `LaunchDefinition`（`crates/runner-daemon/src/model.rs`，无 serde 派生）与负责 `sessions.launch_definition_json` 落盘序列化的 `LaunchDefinitionRow`（`crates/runner-daemon/src/repo/session.rs:22`）中增加 `ExecutionTarget`：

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

- **行格式版本号隔离（`version: 1` vs `version: 2`）：**
  - `ExecutionTarget::Native` 会话继续序列化为 `LaunchDefinitionRow { version: 1, execution_target: None, .. }`，保证纯原生会话数据库与旧版本 100% 兼容。
  - `ExecutionTarget::Wsl2 { distro, user }` 会话序列化为 `version: 2` 并携带 `execution_target: Some(...)`。`TryFrom<LaunchDefinitionRow>` 同时接受 `version == 1`（`Native`）和 `version == 2`（要求存在 `execution_target`）。由于已发布的旧版本（`<= 0.21.0`）在 `repo/session.rs:57` 遇到 `row.version != 1` 会直接返回错误拒绝解析，降级到旧版本时不会静默忽略该字段把 WSL2 会话当成 Windows 原生进程拉起（严格守住核心决策 6）。
- **遇到未知行版本时的会话列表加载容错：**
  - 核查当前 `main` 代码（`crates/runner-daemon/src/repo/session.rs`）可见：`list_recent_direct`（`:1106`）、`list_archived_direct`（`:1126`）、`list_for_mission`（`:1017`）与 `roster_rows_for_mission`（`:1059`）均在 `stmt.query_map(…)?` + `rows.collect()` 中直接反序列化 `SessionRowDb`。目前只要其中**任意一行**在 `launch_definition_json::deserialize` 中报错，整个会话列表查询就会全部失败。
  - 为避免单条高版本（或未来扩展版本）记录拖垮整个侧边栏会话列表，重构 `SessionRowDb::launch_definition` 的解码逻辑：当遇到未知的 `LaunchDefinitionRow.version`（例如 `version > 2`）时，解码为非致命的 `Unsupported { version: u32 }` 状态（仅打一条告警日志），而不让 `from_row::<SessionRowDb>` 报错。列表查询正常返回所有兄弟会话，仅将该条未知版本会话标记为不可恢复/不可分叉；而在单条操作 `session_resume`（`session/manager/resume.rs:233`）、`session_fork`（`session/manager/fork.rs:88`）与 `set_live_agent_session_key`（`repo/session.rs:536`）时明确拒绝修改并返回 `"unsupported launch definition version: <n>"`。（注：已发布的 `<= 0.21.0` 二进制无法事后修改其 `query_map`，若用户在创建 `version: 2` 的 WSL2 会话后降级回 `<= 0.21.0`，旧版会拒绝该查询而不会误在 Windows 上启动 Agent。）
- **跨恢复、分叉与任务槽位重启的身份固化：**
  - 创建会话时，`runnerd` 解析出非空的 `distro` 和 `user`（`String`，绝不使用 `Option`）写入 `ExecutionTarget::Wsl2 { distro, user }`。
  - `crates/runner-core/src/mission_roster.rs`（`<mission_dir>/roster.json`）中的 `RosterSlot` 同步增加 `#[serde(default, skip_serializing_if = "ExecutionTarget::is_native")] pub execution_target: ExecutionTarget`（串联 `mission_spawn` 与 `ops/mission/roles.rs` 的 `add_role`），确保 `session_resume`、`session_fork` 以及任务槽位重启 `Restart slot`（`session/manager/resume.rs:208-248` 中 `fresh == true` 分支）均完整保留原 `(distro, user)`。

### 2. 与系统语言无关的 WSL2 发现及登录 Shell `PATH` 加载（回应评审 #3）

`wsl.exe -l -v` 的表头与 `Running` / `Stopped` 状态文本会随 Windows 系统显示语言本地化（在中文、日文、德文等 Windows 上基于英文文本解析会直接失效）。因此 Runner **完全不调用 `wsl -l -v`**：

1. **直接读取注册表元数据（`HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`）：**
   - `runnerd` 在进程内通过 Win32 注册表 API 读取 `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` 下的 `DefaultDistribution`（REG_SZ GUID），并读取对应 `<GUID>` 子键——零子进程开销、完全不受系统语言影响、且绝不会唤醒已停止的虚拟机：
     - `DistributionName`（`REG_SZ`）：具体发行版名称（如 `"Ubuntu"`）。
     - `Version`（`REG_DWORD`）：必须为 `2`；若为 `1` 则记录 `WslUnsupportedVersion { distro, version: 1 }`。
     - `DefaultUid`（`REG_DWORD`）：默认 Linux 用户 UID（如 `1000` 或 `0`）。
     - `Flags`（`REG_DWORD`）：第 `0x1` 位（`WSL_DISTRIBUTION_FLAGS_ENABLE_INTEROP`）可在不启动 `wsl.exe` 的情况下静态识别注册表级互操作开关是否关闭。
   - 若 `Lxss` 键或 `DefaultDistribution` 不存在（或 `System32` 下无 `wsl.exe`），则隐藏/标记 WSL2 不可用。
2. **检测发行版运行状态（`WSL_UTF8=1 wsl.exe -l --running -q`）：**
   - 当需要判断 `<distro>` 当前是否在运行（且不唤醒它、不依赖本地化状态词）时，`runnerd` 以 `WSL_UTF8=1` 和 `CREATE_NO_WINDOW` 执行 `wsl.exe --list --running --quiet`。输出仅为每行一个 UTF-8 发行版名称，与 `DistributionName` 精确按行匹配即可判定 `Running` 或 `Stopped`。
3. **一致的登录 Shell `PATH` 与最近可用缓存（LKG Cache）：**
   - WSL2 内的 Agent CLI 常通过 `nvm`、`fnm`、`mise`、`pnpm`、`~/.local/bin` 或 `~/.cargo/bin` 安装。探测正在运行的发行版（或执行启动前预检）时，`runnerd` 根据 `DefaultUid` 解析用户名与 `$HOME`（`getent passwd <uid>` / `id -un`），并按 `crates/runner-daemon/src/shell_path.rs` 同款逻辑通过用户的登录 Shell（`$SHELL -lic`）捕获 `PATH`，确保检测与实际启动使用完全一致的环境。
   - 打开 **Settings → Agents** 绝不冷启动处于 `Stopped` 状态的发行版：若已停止，设置页展示 `_app_state` 中按 `distro` 缓存的上次检测结果并标注 `Cached (WSL stopped)`，仅在用户主动点击 **Refresh** 时才启动发行版重新探测。

### 3. ConPTY 启动、Linux Bootstrap 与启动前预检

Windows 侧 `runnerd` 继续持有 `PtyRuntime`（`crates/runner-daemon/src/session/pty_runtime.rs`）与随包分发的 `conpty.dll`（`crates/runner-daemon/src/session/launch.rs`），将 `wsl.exe` 作为 ConPTY 子进程拉起：

```text
Runner.exe (Windows GPUI)
  ──► runnerd.exe (Windows 守护进程、SQLite、Router、权威 TerminalModel)
        ──► ConPTY (随包分发的 conpty.dll + OpenConsole.exe)
              ──► wsl.exe -d <distro> -u <user> --cd <linux_cwd> -- <session-bootstrap> <agent> <args…>
```

**会话级 Linux 运行目录与 Bootstrap（`<wsl_home>/.cache/runner[-dev]/sessions/<session_id>/`）：**
`runnerd` 通过 `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\` 写入 LF 换行的会话运行文件（由 bootstrap 设置 `0700`/`0600` 权限）：
- `bootstrap.sh` 依次完成三件事：
  1. 导出捕获到的 Linux 登录 Shell `PATH`（将当前会话的 `bin/` 包装目录置顶）、角色 `env` 覆盖项，以及会话 `RUNNER_*` 与 `WSLENV` 环境变量（因为传给 Win32 `CreateProcessW` 的普通环境变量若未列入 `WSLENV` 不会自动传入 Linux）。
  2. 将当前从属 PTY 会话的 Linux 前台进程组 ID（`ps -o pgid= -p $$` / 会话首进程 `$$`）以原子重命名方式（`pgid.tmp` → `mv` 为 `pgid`）写入 `<wsl_home>/.cache/runner[-dev]/sessions/<session_id>/pgid`，让 Windows 侧 `runnerd` 可直接从 `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\pgid` 读取权威的 Linux PGID（回应评审 #8）。
  3. 执行 `exec "$@"` 原地替换为 `<agent> <args…>`，完整保留参数边界，且 Linux Agent 自身的提示词参数不再受 Windows `CreateProcessW` 30,000 UTF-16 `.cmd` 长度上限约束。

**可执行文件解析、版本门禁与无项目会话默认 `cwd`（`session/manager/spawn_spec.rs`）：**
- 当前 `resolve_role_executable`（`spawn_spec.rs:109-144`）仅在宿主机 Windows 的 `runtime_overrides` 与 `self.shell_env` 中查找可执行文件并探测版本——当某 CLI **仅安装在 WSL2 内而未安装在 Windows** 时会直接报找不到可执行文件，而两边都装时又会把 Windows 的 `.cmd`/`.exe` 路径误塞给 WSL2 启动。针对 `ExecutionTarget::Wsl2 { distro, user }`，可执行文件解析与 `<command> --version` 最低版本校验改为针对 `<distro>` 捕获的 Linux 登录 Shell `PATH` 执行（忽略宿主机 Windows 的 `runtime_overrides`）；版本过低时提示在 WSL2 内升级，不触发宿主机 Windows 的 `runtime_task_start` 升级任务。Launcher 的模型/推理强度默认值读取 `<wsl_home>` 下的配置文件（`runtime_defaults.rs`），当 Windows 未安装该 CLI 时平滑回退至静态/WSL 探测模型列表。
- 当前 `resolve_spawn_cwd`（`spawn_spec.rs:485-497`）在未选定项目目录（`cwd == None`）时默认回退到 `runner_core::app_paths::home_dir()`（Windows `%USERPROFILE%`）。针对 `ExecutionTarget::Wsl2`，无项目聊天默认回退到 `\\wsl.localhost\<distro>\<linux_home>`（即 `<wsl_home>`），使 Linux Agent 直接在 ext4 的 `/home/<user>` 启动，而非落入慢速的 `/mnt/c/Users/<win_user>`。
- 当 **Settings → General → Runner skill for agents** 处于开启状态时，启动 WSL2 会话会按需将托管的 `runner` / `runner-dev` 技能（`crates/runner-daemon/src/agent_skill.rs`）同步安装/刷新至 `<wsl_home>/.claude/skills` 与 `<wsl_home>/.agents/skills`（技能内指引调用 WSL `runner` 命令而非 Windows `C:\…` 路径）。

**启动前 5 项预检清单：**
1. 注册表 `Lxss` 确认 `<distro>` 存在且 `Version == 2`、`wsl.exe` 存在（若处于 `Stopped` 则按需拉起，面板显示 `Starting WSL2 (<distro>)…`）。
2. 目标 Linux `user`、`<wsl_home>` 及转换后的 `<linux_cwd>` 存在且可访问。
3. 目标 Agent CLI 在 WSL 登录 `PATH` 中可解析，且满足 `runtime_status::versions` 最低版本门禁（[#1165](archive/1165-agent-cli-version-gate.md)：Codex `0.164.0+`、Claude Code `2.1.295+`、pi `1.1.0+`）。
4. `<distro>` 内 Windows 互操作处于启用状态（`/proc/sys/fs/binfmt_misc/WSLInterop` 或 `WSLInterop-late` 已启用，且配套 `runner.exe` sidecar 可从 Linux 正常执行——能捕获 `/etc/wsl.conf` 中设置 `[interop] enabled=false` 的情况）。
5. 会话 `bootstrap.sh`、`bin/runner` 包装脚本、系统提示词文件、目录信任与 Hook 配置均已准备就绪。

### 4. 跨边界 `runner` CLI 包装层、`WSLENV` 与 Rust 侧路径转换（回应评审 #4、#5 及 Nit #2）

在 WSL2 会话内，Agent 与命令式 Hook 通过置顶到 `PATH` 的会话 `bin/runner` 脚本调用 CLI：

```text
WSL2 agent (codex / claude / pi)
  ──► 会话专属 `<wsl_home>/.cache/runner[-dev]/sessions/<id>/bin/runner`
        ──► 精确路径下的 Windows sidecar `<wsl-mount>/…/com.wycstudios.runner[-dev]/bin/runner.exe`
              ──► Windows 命名管道 `\\.\pipe\com.wycstudios.runnerd[-dev]`
                    ──► Windows runnerd（或直接在 NTFS 本地追加 `events.ndjson`）
```

1. **固定精确的 `runner.exe` sidecar 路径（修正 Nit #2 理由）：**
   - 直接裸调 `PATH` 上的 `runner.exe` 在用户配置了 `/etc/wsl.conf` `appendWindowsPath=false` 时会直接找不到；而当同一台电脑同时存在正式版 `Runner` 与开发版 `runner-dev` 时，裸名可能命中另一套二进制，导致连错命名管道（`com.wycstudios.runnerd` vs `com.wycstudios.runnerd-dev`）或产生客户端协议版本不匹配。（注：CLI 与 Hook 客户端在 `wire::Hello` 中发送的 `exe_sha256` 本身为空字符串，见 `crates/runner-cli/src/client.rs:74` 与 `daemon/server.rs:1029`；固定路径的真正原因是**隔离开发版/正式版管道并保证 CLI 与 daemon 协议版本一致**。）
   - 会话启动时，`runnerd` 通过 `wsl.exe -d <distro> -- wslpath -u <sidecar>` 将 `app_data_dir.join("bin").join("runner.exe")` 转为发行版内的精确挂载路径并写入 `bin/runner`。
2. **基于共享 Rust 常量自动组装 `WSLENV`（回应评审 #4）：**
   - WSL 互操作仅会将列入 `WSLENV` 的 Linux 环境变量传给 `runner.exe`。为彻底杜绝手写遗漏，将 `crates/runner-cli/src/env.rs` 中的任务总线变量名（`RUNNER_CREW_ID`、`RUNNER_MISSION_ID`、`RUNNER_HANDLE`、`RUNNER_EVENT_LOG`，以及 `MISSION_CWD` 和新增的 `RUNNER_WSL_DISTRO`）提升为 `crates/runner-core/src/protocol/` 中的公开常量，与已有的 `SESSION_ID_ENV`（`RUNNER_SESSION_ID`，`protocol/mission.rs:7`）和 `hook::{ENDPOINT_ENV, SESSION_ENV, GENERATION_ENV, EXECUTABLE_ENV}`（`protocol/hook.rs:11-14`）放在一起，提供统一的 `wsl_forwarded_env_keys() -> &'static [&'static str]` 函数，并用单元测试校验其覆盖 `runner-cli` 读取的全部环境变量。
   - 所有变量在 `WSLENV` 中均以纯字符串形式导出（不加 `/p` 标志，防止 `\\.\pipe\…` 等命名管道路径被 WSL 误转换），同时保留用户原有的 `WSLENV` 项（`WSLENV="${WSLENV:+${WSLENV}:}RUNNER_SESSION_ID:RUNNER_WSL_DISTRO:…"`），并在包装脚本中 `unset` `SESSION_CLI_ENV`（`#1149`）。
3. **在 `runner.exe` 的 Rust 代码中转换路径参数，Shell 包装层零参数解析（回应评审 #5）：**
   - Shell 包装脚本**不做任何 CLI 参数扫描或改写**：仅设置会话环境变量（含 `RUNNER_WSL_DISTRO='<distro>'`）并直接 `exec '<sidecar>/runner.exe' "$@"`。
   - 在 `crates/runner-cli/` 中，当 Windows 上的 `runner.exe` 检测到非空的 `RUNNER_WSL_DISTRO` 时，在 `clap` 完成参数解析后，直接在 Rust 中对强类型的 `PathBuf` / 路径字段（如 `--cwd`、非 `"-"` 的文件路径 `--task-file`、模板导入导出文件路径等）调用共享的 `wsl` 路径转换器：将 Linux 路径（如 `/home/…`，或通过缓存挂载根识别的 `/mnt/c/…`）转换为对应的 Windows `\\wsl.localhost\<distro>\…` 或盘符路径后再访问本地文件或发往 daemon。自由文本参数（`runner msg post`、`runner ask`、`runner signal` 正文）、标准输入流和退出码在构造上天然保持原样，且永远不会与 `clap` 定义脱节。

### 5. Windows 与 WSL2 间的路径规则

| 路径对象 | 权威来源与转换规则 |
| --- | --- |
| **Windows 盘上的项目目录**（如 `D:\work\my repo\中文`） | 在项目/会话上保持保存 Windows 路径；会话启动时调用 `wsl.exe -d <distro> -- wslpath -u <path>` 转换（并缓存该发行版的 automount 前缀，兼容 `/etc/wsl.conf` 自定义 `[automount] root = /`，不硬编码 `/mnt/<drive>`）。 |
| **WSL2 内部文件系统上的项目目录**（如 `/home/alice/proj` 或 `\\wsl.localhost\Ubuntu\home\alice\proj`） | Windows 侧统一规范化为 `\\wsl.localhost\<distro>\home\alice\proj`（输入兼容旧版 `\\wsl$\<distro>\…`），传入 `<distro>` 的 `--cd` 时剥离为 `/home/alice/proj`。在 `v1` 中，若用户选择了属于非默认发行版的 `\\wsl.localhost\<other>\…`，预检直接拒绝并提示发行版不匹配。 |
| **Agent 配置、凭证、Skills 与对话记录** | 严格在会话所属 `(distro, user)` 的 `\\wsl.localhost\<distro>\<linux_home>` 下解析，绝不读取 `%USERPROFILE%`。 |
| **Mission 事件日志 `events.ndjson`** | 保持存放在 Windows `%APPDATA%\com.wycstudios.runner[-dev]\missions\<id>\events.ndjson`；`RUNNER_EVENT_LOG` 保存该 Windows 路径，由 `runner.exe` 在本机 NTFS 上直接追加写入（`crates/runner-cli/src/command.rs:111`），避开跨 9P 的 `flock` 兼容性问题。 |

### 6. WSL2 内部项目上的 `Files` 与 `Changes` 侧边面板支持（一步到位方案，回应评审 #2）

存放在 Windows 盘符（`D:\…`）上的项目天然走本机 NTFS `std::fs`、`ReadDirectoryChangesW` 和 Windows `git.exe`，无需改动。但存放在 WSL2 内部文件系统上的项目（`\\wsl.localhost\<distro>\<linux_path>`）在现有 `crates/runner-daemon/src/files/` 下会遇到两处障碍：
1. 用 Windows `git.exe` 访问 `\\wsl.localhost\…` 会因 9P 文件归属 Linux UID 而触发 `fatal: detected dubious ownership` 拒绝执行，且跨 9P 对大仓库逐文件 `stat` 极慢；
2. `notify::RecommendedWatcher`（`files/watch.rs:179`，底层 `ReadDirectoryChangesW`）无法可靠捕获 WSL2 内 Linux 进程修改 ext4 文件的事件。

`v1` 在 `crates/runner-daemon/src/files/` 内部一步到位支持 `\\wsl.localhost\<distro>\…` 根目录的 `Files` 与 `Changes`，同时对外客户端协议全部保持标准 `\\wsl.localhost\<distro>\…` UNC 路径（前端 `runner-app` 协议零改动）：

- **分发至发行版内部执行原生 Linux `git`（`files/git.rs`）：**
  - 当 `dir` 解析为 `\\wsl.localhost\<distro>\<linux_path>` 时，`Git` 改为调用发行版内的原生 Linux `git`（`wsl.exe -d <distro> --cd <linux_path> -- git -c core.fsmonitor=false …`，带 `CREATE_NO_WINDOW`），替代宿主机 `git.exe`——彻底消除 `dubious ownership` 报错，并以原生 ext4 速度运行（即便 Windows 宿主机未安装 Git for Windows 也能正常工作）。
  - 在 `files/` 封装层集中处理三处涉及绝对路径的边界：
    1. `Git::rev_parse`（`git.rs:113`：`--show-toplevel`、`--absolute-git-dir`、`--git-common-dir`）与 `Git::worktrees`（`git.rs:252`：`git worktree list --porcelain`）将返回的 Linux 绝对路径（`/home/…`）自动映射回 `\\wsl.localhost\<distro>\home\…`，使上层 `RepoPaths` 与 `.worktrees/` 管理（`files/worktree.rs`）无缝运行。（其余 `status`、`ls-files`、`diff`、`hash-object`、`cat-file` 本身传输的就是仓库相对 `/` 路径或 `stdin`/`stdout` 字节流。）
    2. `changes/working.rs` 中的 `run_git_neutral_no_index` / `no_index_numstat`（`:310-360`）对 WSL 仓库将临时对比文件 `old_tmp` 与 `.empty-attributes` 建在 `<wsl_home>/.cache/runner[-dev]/diff-tmp/` 下（或将新旧路径均转换为 Linux 可见路径）后再调用 `git diff --no-index -- <old> <new>`，避免向 Linux `git` 传入 Windows `%TEMP%` 或 UNC 路径。
    3. 单层目录列举 `fs::list`（`read_dir`）与单文件预览读取 `fs::read`（`File::open`，`<= 10 MB`）继续直接通过 Windows `std::fs` 访问 `\\wsl.localhost\<distro>\…`（单次调用仅数毫秒，无需逐次拉起 `wsl.exe`），并由 `fs::resolve` 校验软链接不越出 `canonical_root`。
- **不唤醒已停止发行版的轮询监听器（`files/watch.rs`）：**
  - Step 0 在 Windows 11 上实测确认 `ReadDirectoryChangesW` 对 `\\wsl.localhost` 的行为。针对 `\\wsl.localhost\<distro>\…` 根目录，`watch.rs` 跳过无效的 `RecommendedWatcher`，直接复用并增强 Windows 已启用的 `POLL` 轮询循环（`watch.rs:40, 80`，当前周期 5 秒）：
    - **绝不偷偷唤醒已停止的发行版**：每轮轮询前先通过 `WSL_UTF8=1 wsl.exe -l --running -q` 检查 `<distro>` 是否仍在运行；一旦 `<distro>` 处于 `Stopped` 状态，立即静默跳过本轮轮询，绝不会因为侧边栏开着 `Files` 面板就把用户关闭的 WSL 虚拟机重新拉起来。
    - **同时覆盖 Git 状态与普通/已打开文件变更**：每次活跃轮询在发行版内执行极快的 `git status`（针对 Git 仓库），同时比对 `.git/HEAD`、`.git/index`、`refs` 及当前展开目录/已打开文件的 `(mtime, size)` 快照；一旦变化即推送 `files/status` 与 `files/changed`，确保已修改文件的再次编辑及非 Git 文件夹同样能自动刷新。

### 7. 状态上报、Hooks 与对话存储（`v1` Runtimes，含 Nit #1 路径修正）

三个 `v1` Runtime（`Codex 0.164.0+`、`Claude Code 2.1.295+`、`pi 1.1.0+`）均已使用 **OSC 7501 终端程序状态协议**（`crates/runner-terminal/src/program_status.rs`，[#861](archive/861-program-status.md)，[#1051](1051-agent-hooks.md)）作为主状态权威源。由于 `wsl.exe` 会将 PTY 标准输出字节流原样经 ConPTY 转发至 `runnerd` 的 `libghostty-vt` `TerminalModel`，OSC 7501 跨 WSL2 **零额外进程开销、零额外 IPC 即可原生工作**。

各自的身份/协作 Hooks、对话记录监听与用户主目录配置适配如下：

| Runtime | 当前 Windows 原生机制 | `#988` WSL2 适配方案 |
| --- | --- | --- |
| **Claude Code** (`runtimes/claude_code/`) | `--settings {"hooks":{…}}` 拼入 `<app_data_dir>/bin/runner.exe hook report`；轮询读取 `transcript_path`；写入 `~/.claude.json` 信任并通过宿主机 `AccountService` 注入 `CLAUDE_CONFIG_DIR`。 | `--settings` 中的 Hook 命令改为调用 `<linux_session_dir>/bin/runner hook report …`。`ClaudeParser` 将上报的 Linux `transcript_path`（`/home/…/.claude/projects/….jsonl`）映射为 `\\wsl.localhost\<distro>\…` 供轮询式 `TranscriptTail` 读取。目录信任写入 `<wsl_home>/.claude.json` 下的 `<linux_cwd>`。跳过管理 Windows `%USERPROFILE%\.claude*` 的宿主机 `AccountService`（`claude_account: None`），直接使用发行版用户的原生 `~/.claude`（或角色 `env` 中显式配置的 Linux `CLAUDE_CONFIG_DIR`）。 |
| **Codex** (`runtimes/codex/`) | `-c mcp_servers.runner_hooks={command=…,args=["hook","serve"],env_vars=[…]}`（`runtimes/codex/mod.rs:155`）；`RolloutScan`（`capture.rs`）；`codex_trust`（`seed_hook_server` + `seed_project_trust`）；`--add-dir <mission_dir>`；`codex exec fork`。 | **关键陷阱处理**：Codex 的 MCP 启动器会**清洗子进程环境变量**，仅放行 `env_vars` 白名单中的变量。因此将 `mcp_servers.runner_hooks.command` 指向会话的 `<linux_session_dir>/bin/runner`（在脚本内部设置 `WSLENV` 后再 `exec runner.exe`；或在直调挂载路径 `runner.exe` 时把 `"WSLENV"` 加入 `env_vars`），维持每会话**单条常驻命名管道连接**。`codex_trust` 同时将 `seed_hook_server`（`codex_trust.rs:46`，防止 Codex 后台标题生成线程重载 `config.toml` 时丢失 `runner_hooks`）与 `<linux_cwd>` 目录信任写入 `<wsl_home>/.codex/config.toml`；`--add-dir` 传入 `wslpath -u` 转换后的任务目录；分叉调用 `wsl.exe -d <distro> -u <user> -- codex exec fork …`。 |
| **pi** (`runtimes/pi/pi_status.rs`) | 传入 `-e <app_data_dir>/pi-hooks/runner-status.ts` 与 `--append-system-prompt <file>`；`runner-status.ts` 调用 `net.Socket().connect(RUNNER_HOOK_ENDPOINT)`（250 ms 超时门限）。 | 将 `runner-status.ts` 与 `system-prompt.md` 写入会话专属 `<linux_session_dir>/`，使 `pi` 的 `-e` 与 `--append-system-prompt` 接收合法的 Linux 路径。因 Linux Node.js 无法直连 `\\.\pipe\…` 且逐次拉起 `runner.exe` 在 100 ms `editor_draft` 采样下易超 250 ms，`runner-status.ts` 在 `RUNNER_WSL_DISTRO` 下拉起**单个常驻子进程 `runner.exe hook serve` stdio 桥**（扩展 `crates/runner-cli/src/hook.rs` 转发按行分隔的 `HookReport` 消息）。 |

**历史会话存在性探测（`conversation_exists`）与 `RolloutScan` 必须基于 `<wsl_home>` 下的 `<linux_cwd>`：**
- `claude_code_project_dir(cwd)`（`claude_code/mod.rs:105`，`~/.claude/projects/<encoded-cwd>/`）与 `pi_project_slug(cwd)`（`pi/mod.rs:23`，`~/.pi/agent/sessions/--<encoded-cwd>--/`）在落盘时编码的都是 Linux 进程实际看到的 **`<linux_cwd>`**（如 `/mnt/d/…` 或 `/home/alice/…`），而非 `D:\…` 或 `\\wsl.localhost\…`！同理，`Codex` 的 `RolloutScan`（`codex/capture.rs:101`，Windows 侧 `spawn_pid` 是 `wsl.exe` 而非内部 Linux `codex` PID）在比对 `session_meta.payload.cwd` 时也必须匹配 `<linux_cwd>`。因此 WSL2 会话向 `ProbeContext`（`runtimes/mod.rs:140`）与 `CaptureRequest` 统一传入 `<wsl_home>` 和 `<linux_cwd>`，确保 `session_resume`、`session_fork` 与关闭 Hook 时的 `RolloutScan` 均能准确命中历史会话。

所有 Hook 准入继续保留按启动代次（`generation`）校验（`crates/runner-daemon/src/session/hook_queue.rs`），防止旧 WSL 进程的延迟上报污染恢复后的会话。

### 8. 发行版与会话进程生命周期（细化 Windows 停止链路，回应评审 #8）

目前在 Windows 上，`stop_and_reap_child`（`crates/runner-daemon/src/session/pty_runtime.rs:752-780`）会直接无宽限期调用 `terminate_session_job` 强杀 Windows Job Object，这只会立即杀掉 Windows 侧的 `wsl.exe` 客户端进程，可能将 WSL2 内后台化的工具子进程遗留在 Linux 中，或打断 `claude-code` 自身的工具 Shell 清理逻辑。

**`pty_runtime.rs` 中的 WSL2 停止顺序（在 `terminate_session_job` 之前执行）：**
1. **先检查 `<distro>` 是否仍在运行：** 执行 `WSL_UTF8=1 wsl.exe -l --running -q`。若 `<distro>` 已经处于 `Stopped` 状态，**直接跳过第 2 步**——绝不为了发 `kill` 而把已停止的发行版重新启动起来。
2. **向记录的 Linux 进程组发送退出信号：** 从 `\\wsl.localhost\<distro>\<linux_home>\.cache\runner[-dev]\sessions\<session_id>\pgid` 读取启动时由 `bootstrap.sh` 写入的整数 PGID（校验 `pgid > 1`）。执行 `wsl.exe -d <distro> -u <user> -- sh -c 'kill -HUP -- -$1 2>/dev/null || true' _ <pgid>`（若 Step 0 实测确认关闭 ConPTY 主端 `ClosePseudoConsole` 同样能向 Linux 前台进程组干净投递 `SIGHUP`，则配合使用），随后轮询等待进程组退出，宽限期 `HUP_GRACE` 与 Unix 保持一致（生产环境 `6s`、测试环境 `250ms`，见 `pty_runtime.rs:55-58`）。若超出 `HUP_GRACE` 仍有残留进程，升级执行 `kill -KILL -- -<pgid>`。
3. **终止 Windows Job Object 并清理运行目录：** 调用原有的 `terminate_session_job`（`pty_runtime.rs:752`）在 `WINDOWS_KILL_GRACE` 内回收 `wsl.exe`，并清理会话专属目录 `sessions/<session_id>/`。用户在 `<distro>` 中自己打开的其它终端与服务完全不受影响。

| 生命周期场景 | 处理行为 |
| --- | --- |
| **启动会话时默认发行版处于 `Stopped`** | `runnerd` 通过 `wsl.exe -d <distro>` 按需启动，面板显示 `Starting WSL2 (<distro>)…` 直至 TUI 渲染就绪。 |
| **启动失败或超时** | 展示具体的预检或启动错误并提供 **Retry**，保留 `LaunchDefinitionRow` 配置。 |
| **工具长时间静默执行无输出** | 保持会话存活；OSC 7501 `working` 维持 Working 状态，不因输出静默误判进程退出。 |
| **外部执行 `wsl --shutdown` / `wsl --terminate` 或虚拟机崩溃** | `wsl.exe` 退出 / ConPTY 读到 EOF；`runnerd` 将会话标记为中断/已停止（Mission 遵循 [#1187](archive/1187-interrupted-missions.md) 语义），保留 `agent_session_key`，提供显式 **Resume** 操作——**绝不**自动重发上一轮提示词或任务。 |
| **用户点击恢复（`session_resume`）** | 针对会话固化的 `(distro, user)` 重新执行预检，若发行版已停止则拉起，转换 `cwd` 后调用 Agent 原生恢复命令（`codex resume <id>`、`claude --resume <id>`、`pi --session-id <id>`）。 |

### 9. Launcher、Mission 与设置界面（仅 Windows）

> [!IMPORTANT]
> 按 `CONTRIBUTING.md` 与 `AGENTS.md` 规定，涉及视觉界面的改动须先在 `runner/desktop/specs/988-wsl-agent-execution.pen`（`YeelinksCo/yeelinks_design`）中完成 Pencil 设计签字后再合入 UI 代码。后端与守护进程步骤（`Step 0`–`Step 3`）不含界面改动，可在方案签字后独立推进与验证。

拟定的 Windows 界面触点：
- **Launcher（`start_chat`）与任务槽位选择**：为默认 WSL2 发行版中已安装的 `v1` Agent 展示 WSL2 选项（例如并列展示 `Codex` 与 `Codex (WSL2 · Ubuntu)`，或采用开放问题 1 中维护者选定的环境切换控件），Windows 原生 `Native` 保持默认。
- **面板顶栏 / Info 浮层与终端路径交互**：对 WSL2 会话展示 `WSL2 · <distro>` 标识。在 WSL2 终端面板中，`Ctrl` 点击 Agent 输出的 Linux 文件链接（`crates/runner-app/src/file_links.rs`）会结合会话的 `(distro, automount_root)` 映射为 `\\wsl.localhost\<distro>\…` 或 Windows 盘符路径，直接打开 **Files** 预览或外部编辑器；从资源管理器拖拽/粘贴文件到终端（`crates/runner-app/src/terminal/paste.rs`）时自动格式化为 Linux 路径（`/mnt/<drive>/…` 或 `/home/…`）；粘贴图片快捷键遵循 Linux TUI 键位（发送 `\x16`，而非 Windows 原生 `Claude Code` 的 `\x1bv`）。
- **Settings → Agents（Windows）**：展示默认 WSL2 发行版状态（`WSL2 · <distro>`）及各 Agent（`Codex`、`Claude Code`、`pi`）的 WSL2 检测结果；发行版停止时显示 `Cached (WSL stopped)`，仅在用户点击 **Refresh** 时启动重测。
- **可区分、可执行的错误提示目录**：明确区分未安装 WSL、默认发行版是 WSL1（提示 `wsl --set-version <distro> 2`）、原会话绑定的发行版已被注销删除、Agent 未安装或不在 WSL 登录 `PATH` 中、项目位于非默认 WSL 发行版或不可访问、`/etc/wsl.conf` 禁用了 `interop.enabled=false`，以及包装脚本/Hook 初始化失败。

## Crate touch points（涉及的代码模块）

- **`crates/runner-core/`**
  - `src/protocol/session.rs`、`src/protocol/mission.rs`、`src/protocol/runtime.rs`、`src/mission_roster.rs`：在会话/任务协议结构与 `RosterSlot` 上新增 `ExecutionTarget`（`Native` | `Wsl2 { distro: String, user: String }`）、共享的 Mission/WSL 环境变量常量（`RUNNER_WSL_DISTRO`、任务总线变量、`wsl_forwarded_env_keys()`）及 WSL2 运行时状态类型。
  - `src/wsl_paths.rs`（供 `runner-daemon`、`runner-cli` 与 `runner-app` 共用的纯路径转换模块）：`\\wsl.localhost\<distro>\…` / `\\wsl$\<distro>\…` 解析与挂载根路径互转。
- **`crates/runner-daemon/`**
  - `src/model.rs`、`src/repo/session.rs`、`src/session/launch_definition.rs`、`src/ops/mission/{roster,roles}.rs`：在 `LaunchDefinition` 与 `LaunchDefinitionRow` 上接入 `ExecutionTarget`（`Native` 写 `version: 1`，`Wsl2` 写 `version: 2`），在 `SessionRowDb` 中实现 `Unsupported { version }` 容错解码，并在 `resume`、`fork`、`add_role` 和 `Restart slot` 中保持目标一致。
  - `src/wsl/`（`cfg(windows)` 运行时实现 + 跨平台纯单元测试解析器）：`Lxss` 注册表读取（`DefaultDistribution`、`DistributionName`、`Version`、`DefaultUid`、`Flags`）、`WSL_UTF8=1 wsl.exe -l --running -q` 运行态探测、登录 Shell `PATH`/`$HOME` 捕获与 `_app_state` 缓存、启动前预检以及 Linux PGID 停止辅助函数。
  - `src/cli_install.rs` 与 `src/agent_skill.rs`：`install_wsl_session_runner_shim` 生成会话级 Linux `bin/runner` 包装脚本，并在全局技能开关开启时将托管 `runner` 技能同步至 `<wsl_home>/.{claude,agents}/skills`。
  - `src/session/launch.rs`、`src/session/pty_runtime.rs`、`src/session/manager/{spawn_spec,direct_spawn,mission_spawn,resume,fork}.rs`：WSL2 可执行文件/版本解析（绕过宿主机 Windows `runtime_overrides`）、无项目聊天默认 `<wsl_home>` 工作目录、`wsl.exe` `CommandBuilder` 组装、`bootstrap.sh` + `pgid` 准备，以及在 `terminate_session_job` 之前执行的不唤醒发行版的优雅 `-<pgid>` 清理。
  - `src/runtimes/{mod,codex,claude_code,pi}/`：目标感知的 `<linux_session_dir>` 参数路径（`-e`、`--append-system-prompt`、`--settings`、`--add-dir`、兼容 Codex `env_vars` 环境变量清洗的 `mcp_servers.runner_hooks`）、携带 `<wsl_home>` + `<linux_cwd>` 的 `ProbeContext`（`conversation_exists`、`RolloutScan`、`seed_hook_server` + 目录信任、`codex exec fork`、WSL2 Claude Code 跳过宿主机 `AccountService`），以及 `pi_status.rs` 常驻 `runner.exe hook serve` stdio。
  - `src/files/{git.rs,watch.rs,fs.rs}` 与 `src/files/changes/working.rs`：针对 `\\wsl.localhost\<distro>\…` 根目录调用发行版内 `wsl.exe -d <distro> -- git …`、`rev_parse`/`worktrees` Linux→UNC 路径回转、`--no-index` Linux 可见临时文件，以及不唤醒停止态发行版的轮询刷新。
- **`crates/runner-cli/`**
  - `src/command.rs`、`src/env.rs`：复用共享环境变量常量，并在设置 `RUNNER_WSL_DISTRO` 时对解析后的 `PathBuf` 参数做 Rust 侧转换。
  - `src/hook.rs`（修正 Nit #1 文件路径）：扩展已有的 `Command::Serve` stdio 循环，在支持 Codex MCP/Hook 请求的同时支持转发按行分隔的 `pi` `HookReport` 消息。
- **`crates/runner-app/`**（`cfg(windows)` 界面层与终端链接/粘贴适配，待 Pencil 设计签字后实施）
  - `src/surfaces/start_chat/`、`src/surfaces/mission_workspace/`、`src/surfaces/settings/agents/`、`src/file_links.rs`、`src/terminal/paste.rs`、`i18n/{en,zh-hans}.toml`。

## Open questions for maintainer sign-off（待维护者拍板的开放问题）

1. **Launcher 与 Mission 创建中的 UI 呈现形式（`needs-design`）**：是在 Agent 选择列表中直接并列展示组合项（如 `Codex`、`Codex (WSL2 · Ubuntu)`），还是在选中支持 WSL2 的 Agent 时展示紧凑的二级 `Environment: Windows | WSL2 (Ubuntu)` 切换器？
2. **CLI 参数入口（`needs-design`）**：`v1` 是否同步在 Windows 端为 `runner chat start` 与 `runner mission add-role` 增加 `--target wsl` 参数，还是初期仅保留桌面 UI 入口？
3. **Antigravity CLI 排期确认**：确认 `v1` 先聚焦三个第一梯队 Runtime（**Codex**、**Claude Code**、**pi**），将第四个第一梯队 Runtime（**Antigravity CLI**）与社区维护 Runtime 一并放在 `v2`。

## Guide pages affected（受影响的用户指南页面）

包含用户可见 WSL2 入口的实现 PR 需同步更新英文与 `zh-CN` 指南页面（并通过 `python3 script/check-guide-translations.py` 校验）：

- `docs/guide/getting-started/install.md` 与 `docs/guide/zh-CN/getting-started/install.md` — 将原有的“Windows 上 Agent 无需 WSL 原生运行”更新为“默认 Windows 原生运行，可选使用默认 WSL2 发行版”及互操作前置条件。
- `docs/guide/reference/supported-agents.md` 与 `docs/guide/zh-CN/reference/supported-agents.md` — 补充 Codex、Claude Code、pi 的 WSL2 支持说明、设置页缓存检测机制及 WSL2 Hook/状态工作原理。
- `docs/guide/concepts/sessions.md` 与 `docs/guide/guides/troubleshooting.md`（及对应 `zh-CN` 页面） — 说明会话固化的运行环境、外部 `wsl --shutdown` 中断后的显式恢复，以及 WSL1 / `interop.enabled=false` / `nvm` `PATH` 常见问题排查。

## Implementation steps（分步实施顺序，回应评审 #6）

0. **Step 0 — Windows 11 + WSL2 真机技术验证（Steps 1–4 的前置门禁）：**
   - 在真实的 Windows 11 + WSL2 Ubuntu 机器上（包含中文系统显示语言及含空格/中文路径）实测验证以下 5 项机制：
     1. `HKCU\…\Lxss` 注册表字段读取与 `WSL_UTF8=1 wsl.exe -l --running -q` 在中文 Windows 下的准确性，以及确保不会唤醒已停止的发行版。
     2. 会话 `bin/runner` 包装脚本（`WSLENV` + `RUNNER_WSL_DISTRO`）→ `runner.exe`（Rust `PathBuf` 转换 + NTFS `events.ndjson` 追加 + 命名管道）的 `msg post`、`msg read`、`mission feed` 完整往返。
     3. `Claude Code` 单次 `runner hook report` + `\\wsl.localhost` 轮询 `TranscriptTail`，以及 `Codex` 与 `pi` 共用的常驻 `runner.exe hook serve` stdio 延迟实测（确认 `pi` 的 `editor_draft` 远低于 250 ms 门限）。
     4. 实测先关闭 ConPTY 主端（`ClosePseudoConsole`）是否会向 WSL2 内 Linux 前台进程组干净投递 `SIGHUP`，并配合显式 `-<pgid>` `HUP` → `KILL` 兜底验证后台子进程清理；同时验证 `wsl --terminate <distro>` 后标记中断且不自动重跑任务。
     5. 实测确认 `notify::RecommendedWatcher`（`ReadDirectoryChangesW`）在 `\\wsl.localhost\<distro>\…` 上的真实表现，并测量 `wsl.exe -d <distro> -- git status` / `git diff` 在 `Files` 与 `Changes` 下的耗时。
1. **Step 1 — `ExecutionTarget`、`LaunchDefinitionRow` v2 与 `Lxss` 注册表发现（`runner-core`、`runner-daemon`）：**
   - 实现非可选 `user: String` 的 `ExecutionTarget`、WSL2 会话 `LaunchDefinitionRow` `version: 2` 序列化、以及 `repo/session.rs` 中不中断列表加载的 `Unsupported { version }` 容错解码；实现 `wsl_paths.rs` 与 `crates/runner-daemon/src/wsl/`（`Lxss` 注册表读取、`WSL_UTF8=1 wsl -l --running -q`、登录 Shell `PATH` 探测与 `_app_state` 缓存）。
2. **Step 2 — ConPTY `wsl.exe` 启动、`bootstrap.sh` + `pgid` 优雅停止、`WSLENV` 包装脚本与 `runner.exe` 路径转换（`runner-daemon`、`runner-cli`）：**
   - 在 `launch.rs`、`pty_runtime.rs`（`terminate_session_job` 前置的不唤醒发行版 `-<pgid>` 清理）、`cli_install.rs` 和 `runner-cli`（`RUNNER_WSL_DISTRO` `PathBuf` 转换 + `wsl_forwarded_env_keys()`）中打通 `ExecutionTarget::Wsl2`。
3. **Step 3 — 第一梯队 Runtime 适配器（`Codex`、`Claude Code`、`pi`）与 WSL `Files`/`Changes`（`runner-daemon`、`runner-cli`）：**
   - 完成 `codex`、`claude_code`、`pi` 在 `<wsl_home>` 下的目录信任、默认配置、对话记录映射与原生分叉；扩展 `crates/runner-cli/src/hook.rs` 的 `Command::Serve` 支持 `pi` 常驻 stdio 上报；在 `crates/runner-daemon/src/files/` 中接入发行版内 `git` 调用与不唤醒发行版的轮询监听。
4. **Step 4 — Windows UI 界面与双语用户指南更新（`runner-app`、`docs/guide/`）：**
   - 待 `988-wsl-agent-execution.pen` 签字确认后，接入 Windows Launcher / Mission 槽位 WSL2 选择、会话 `WSL2 · <distro>` 标识、**Settings → Agents** 缓存状态展示与 **Refresh**、中英国际化词条及双语用户指南。

## Verification（验证方案）

### Automated（自动化测试）

- **持久化与会话列表容错（`runner-daemon`，全平台运行）：**
  - `Native` 会话写入 `LaunchDefinitionRow` `version: 1`（与现有 golden 完全一致）；`Wsl2 { distro: "Ubuntu", user: "alice" }` 会话写入 `version: 2`，且在模拟默认发行版/用户变更后经 `session_resume`、`session_fork` 与任务 `Restart slot` 仍严格保持原值。
  - 向 `sessions` 表插入一条模拟未来的 `version: 99` 记录，断言 `list_recent_direct`、`list_archived_direct`、`list_for_mission` 和 `roster_rows_for_mission` 仍能正常返回其余全部会话，而 `session_resume` 与 `session_fork` 仅干净地拒绝该条 `version: 99` 会话。
- **注册表发现、`WSLENV` 完整性与 Rust 侧 CLI 路径转换（`runner-core`、`runner-daemon`、`runner-cli`，全平台运行）：**
  - 模拟 `Lxss` 注册表快照（无注册表项、WSL1 `Version = 1`、`Flags` 互操作位关闭、多发行版下按 `DefaultDistribution` GUID 解析）及含非 ASCII 名称的 `wsl -l --running -q` UTF-8 解析测试。
  - 穷举校验 `wsl_forwarded_env_keys()` 完整覆盖 `SESSION_ID_ENV`、全部 `hook::*_ENV` 常量、任务总线变量与 `RUNNER_WSL_DISTRO`，且不含 `SESSION_CLI_ENV`。
  - 在 `RUNNER_WSL_DISTRO=Ubuntu` 下测试 `runner-cli` 的 `PathBuf` 转换：准确转换 `--cwd /home/alice/repo` 与 `--task-file /tmp/t.md`（保留 `--task-file -` 不变）、兼容自定义挂载根（`/c/Users/孙继瑞/My Repo`）、拒绝跨发行版 UNC 路径，并确保 `runner msg post` / `ask` 消息正文零改动。
- **适配器与 `files/` WSL Git（`runner-daemon`）：**
  - CLI 仅安装在 WSL2 内时 `resolve_role_executable` 正常通过（且忽略宿主机 Windows `runtime_overrides`）；Codex `mcp_servers.runner_hooks` 在 `env_vars` 清洗下仍完整保留 `WSLENV`；`conversation_exists` 与 `RolloutScan` 在 `<wsl_home>` 下准确匹配 `<linux_cwd>` 编码目录名（`-mnt-d-…` / `--home-alice-…`）；WSL2 启动 Claude Code 时跳过宿主机 `AccountService`（`claude_account: None`）；Linux `transcript_path` → `\\wsl.localhost\<distro>\…` 转换；`files::Git` 的 `rev_parse` 与 `worktrees` Linux→UNC 路径回写；以及当 `<distro>` 不在 `--running -q` 列表时 `watch.rs` 静默跳过轮询。
- **门禁命令：** `make verify` / Windows CI 等价检查（`cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings`、`cargo test --locked --workspace`、`cargo fmt --all -- --check`、`git diff --check` 及 `python3 script/check-guide-translations.py`），并对新增进程停止与 `files/watch` 轮询测试执行 `cargo nextest run --stress-count 20`。

### Live checks（真机实测项）

依据 `AGENTS.md` Test Scope 在安装有 WSL2 的 Windows 11 x64 真机上执行（含中文系统界面验证），结果记录至 `docs/tests/runs/988-wsl-agent-execution-win.md`：

| 检查项 | 平台 | 选取原因 |
| --- | --- | --- |
| **RT-LIFE-01 / 05 / 07 / 08**（WSL2 下的 `codex`、`claude-code`、`pi`） | `win` | 验证 WSL2 新建聊天、OSC 7501 状态流转、基于 UNC 轮询对话记录的 Escape 中断收敛、停机恢复至固化的 `(distro, user)`，以及 `/new` 或 `/clear` 会话重绑定。 |
| **RT-START-01**（WSL2 下的 `codex`、`claude-code`、`pi`） | `win` | 同时在 Windows 目录（`C:\tmp\smoke 空格 中文`）与 WSL2 内部目录（`/tmp/smoke 空格 中文`）验证无人值守首轮消息投递及 `<wsl_home>` 目录信任自动写入。 |
| **MIS-MSG-01 & MIS-DRAFT-01 / 04**（Windows + WSL2 混合 Crew） | `win` | 验证 `RUNNER_SESSION_ID` / `RUNNER_HOOK_ENDPOINT` 经 `WSLENV` 完整透传、`msg post`/`read` 协作、`UserPromptSubmit`/`input` 投递确认，以及 `pi` 通过常驻 `runner.exe hook serve` 实现的 `editor_draft` 草稿保护。 |
| **#988 已停止发行版按需拉起与设置/文件面板不误唤醒**（特性专项） | `win` | 在 `<distro>` 处于 `Stopped` 时打开 **Settings → Agents** 并保持一个指向 WSL 目录的 **Files** 面板打开，确认 `wsl -l --running -q` 始终为空（不误唤醒虚拟机）；随后新建 WSL2 聊天，确认按需自动启动成功。 |
| **#988 优雅 `-<pgid>` 停止与 `wsl --terminate` 中断处理**（特性专项） | `win` | 在外部 WSL 终端启动一个无关的 `sleep 300`，同时让 Runner 的 WSL2 Agent 运行工具子进程；在 Runner 中点击 **Stop**，确认 Agent 及其子进程在 Job 终止前干净退出且外部 `sleep 300` 存活；再对运行中会话执行 `wsl --terminate <distro>`，确认标记中断且不自动重跑提示词，且对已停止发行版的会话点停止不会重新拉起 WSL。 |
| **#988 预检报错诊断与原生会话回归**（特性专项） | `win` | 验证 WSL 内缺 CLI、`interop.enabled=false`、WSL1 均给出明确报错且不静默退回 Windows；确认原生 Windows `Codex` / `Claude Code` / `pi` 会话仍写入 `version: 1` 且行为无回归。 |
| **WS-FILES-01 / WS-CHANGES-01**（WSL2 内部项目 `\\wsl.localhost\<distro>\…`） | `win` | 在 **Files** 与 **Changes** 中打开位于 `/home/<user>/…` 的 Git 仓库：验证无 `dubious ownership` 报错、状态与 Diff 加载迅速（覆盖 `Uncommitted`、`Branch`、`Commit` 及未跟踪文件 `--no-index` Diff），且 WSL2 Agent 改文件与提交后轮询能自动刷新界面。 |
