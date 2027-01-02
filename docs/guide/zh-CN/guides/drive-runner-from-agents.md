# 让智能体操作 Runner

使用 `runner` CLI 从 Shell、脚本或其他智能体中启动聊天与任务、跟进或等待进度、发送消息以及查看实时会话——即使桌面窗口已关闭也能工作。

## 发现已安装版本

先[启用 `runner` 命令](../getting-started/install.md#启用-runner-命令)，再查看本机 CLI 与可用小队：

```sh
runner help
runner help agents
runner crew list --json
runner role list --json
```

启用 **设置 → 通用 → 命令行 → 供智能体使用的 Runner 技能（Runner skill for agents）** 后，Runner 会为检测到的智能体安装一份简短技能，引导它们读取与当前 CLI 版本匹配的 `runner help agents`。

角色使用唯一代号；小队与项目接受 ID 或精确名称；任务与会话在允许范围内接受 ID 或唯一前缀。加上 `--json` 输出结构化结果，或用 `-q` 仅输出目标 ID（两者互斥）。

## 启动并跟进小队

准备一份 UTF-8 编码的 `brief.md`，写清目标、验证要求以及允许的 Git 操作，再启动任务并查看动态。在 macOS 或 Linux 上：

```sh
mission=$(runner mission start --crew "Pair coding" --title "Fix the login bug" --cwd /absolute/path/to/project --goal-file brief.md -q)
runner mission feed "$mission" --watch --json
```

在 Windows PowerShell 中：

```powershell
$mission = runner mission start --crew "Pair coding" --title "Fix the login bug" --cwd 'C:\Users\you\src\project' --goal-file brief.md -q
if ($LASTEXITCODE -ne 0) { throw 'Mission start failed' }
runner mission feed $mission --watch --json
```

常用启动参数：

- `--goal-file -` 从标准输入读取目标；`--goal "..."` 传入简短内联目标。
- `--project "My app"` 将任务归类到指定项目（若已绑定目录则默认在该目录启动）；可与 `--cwd` 组合以指定其他启动目录。
- `--worktree <branch>`（可配合 `--base <ref>`）在 `.worktrees/` 下创建或复用关联 Git 工作树（见 [CLI 参考](../reference/cli.md#runner-worktree)）。

`mission feed --watch`（或 `--follow`）会持续输出事件，直到任务结束或全部会话停止；按 **Ctrl+C** 只结束监听，不会停止任务。如果只需阻塞等待任务进入空闲、需要处理、失败或结束状态，请使用下方的 `runner mission wait`。

## 从 Runner 聊天启动

默认情况下，在 Runner 聊天中运行不带 `--project` 的 `runner mission start` 时，Runner 会将该任务归类到当前聊天的项目（或最近记录）并与该聊天关联，每当任务进入 **需要你处理**、**失败**、**已中断** 或 **已空闲** 状态时，在聊天空闲时自动写入一行 `[runner]` 汇报。用 `--project` 指定其他项目会以未关联状态启动，加上 `--no-report` 则保留关联但不自动汇报。

启动或关联任务后，作为调度者的智能体应告知你任务 ID，并确认 Runner 是否会向当前聊天自动汇报——仅当 `linked_chat` 指向当前聊天（可通过 `runner mission show <id> --json` 或 `runner mission list --linked-here` 确认）且 `reports` 为 `true` 时才会汇报，否则应明确说明不会自动汇报——然后直接结束本轮，不要运行 `--watch`。收到 `[runner]` 汇报时，智能体读取 `runner mission show` 与 `runner mission feed`，简明总结进展，将待处理问题转达给你，并仅按你的决定调用 `runner mission answer`。

```sh
runner mission link <mission-id>
runner mission link <mission-id> --chat <session-id> --no-report
runner mission unlink <mission-id>
runner mission list --linked-here
```

`mission list --linked-here` 会列出关联到当前聊天的所有任务，适合在上下文压缩后重新找回任务。也可以在左侧边栏中手动关联或解除关联，详见[聊天下方的关联任务](chats-and-windows.md#聊天下方的关联任务)。

在 Runner 聊天之外（独立 Shell、CI 任务或外部智能体）不会建立关联或收到自动汇报。使用 `runner mission wait` 静默阻塞在后台推送事件上，等待状态变化后输出一份 `mission show` 快照并以对应退出码结束：

```sh
runner mission wait <mission-id> --json --timeout 30m
```

## 发送消息、附件与回答

运行 `runner mission show <mission-id>` 查看当前成员代号、状态与待处理问题 ID：

```sh
runner mission show <mission-id> --json
runner msg post --mission <mission-id> --to coder "Keep the change limited to the parser."
runner mission answer <mission-id> <ask-id> <choice>
runner mission answer <mission-id> <ask-id> <choice> --note "Only after the migration lands."
runner mission stop <mission-id>
runner mission archive <mission-id>
```

`mission answer`、`mission dismiss-question` 与 `mission reopen-question` 必须在任务外部执行（在任务成员会话中调用会以退出码 `2` 拒绝）。当回答需要附加条件时，使用 `--note <text>` 或 `--note-file <path|->`。忽略问题会清除待处理提醒而不发送回复；重新打开可恢复选项：

```sh
runner mission dismiss-question <mission-id> <ask-id>
runner mission reopen-question <mission-id> <ask-id>
```

### 任务内的消息与收件箱规则

任务成员在各自任务中使用 `runner msg post`、`runner msg read` 与 `runner ask` 协作（跨任务写入会被拒绝）：

- **推送驱动，不要轮询：** 有新消息时，Runner 会直接向终端推送 `[inbox]` 通知。等待队友且没有独立工作时，直接结束本轮——不要启动消息流监听、轮询或休眠循环。
- **正确读取收件箱：** 收到 `[inbox]` 通知时运行不带筛选参数的 `runner msg read`，它会输出未读消息以及队友间定向消息的简短摘要，并将收件箱标为已读。恢复会话或上下文压缩后，使用 `runner msg read --all` 回顾加入以来的完整团队记录。不要把 `--since` 或 `--from` 当作日常消费循环：筛选查询从不标记已读（并在 stderr 提示剩余未读数）。
- **明确指定收件人：** 使用 `runner msg post --to coder --to reviewer "Please check."` 或在开头提及（`runner msg post "@coder @reviewer Please check."`）。显式 `--to` 优先，正文中间的提及保持为普通文本，未知代号与 `@human` 会被拒绝。只有在全队都需行动时才省略收件人进行广播。
- **每项任务完成时汇报一次：** 不要发送“收到”或“待命”类空消息。完成任务或队友等待的交接后，在结束本轮前用 `runner msg post` 发送一条简明结果（做了什么、关键验证、待处理事项）——调度者阅读的是消息流，而不是你的终端。
- **提问、撤回或替换问题：** `runner ask "Proceed?" --choices "yes,no"` 会打印问题 ID。只有提问者本人可以撤回或替换自己的待处理问题：

```sh
runner ask --withdraw <ask-id> --reason "The test finished."
runner ask "Which build?" --choices "Debug,Release" --replaces <ask-id> --reason "Both builds are ready."
```

### 分享图片与文件

重复使用 `--image`（支持 PNG、JPEG、GIF、WebP，单张上限 10 MiB）与 `--file`（图片保存副本，其他文件按绝对路径链接），一次本地任务消息最多可附带 8 个条目：

```sh
runner msg post --to coder --image "./dark mode.png" --file ./window.log "Check the drawer."
runner msg post --image ./before.png --image ./after.png
runner msg read
```

`runner msg read` 会打印每个附件的绝对路径，方便接收方用自己的工具查看。所有能访问本地消息流的成员都能看到附件路径，即使消息指定了特定收件人。

## 不使用已保存小队启动

在已有至少一个小队（首次设置引导默认创建 **Pair coding**）的前提下，省略 `--crew` 即可创建空任务并按需逐个添加已保存的角色：

```sh
runner mission start --title "Small task" --cwd /absolute/path/to/project -q
runner mission add-role <returned-mission-id> coder --task-file task.md
runner mission add-role <returned-mission-id> reviewer --task "Review the coder's diff after its handoff."
```

在 Runner 聊天中启动且未通过 `--project` 指定其他项目时，空任务默认同样关联到该聊天。添加和移除角色属于操作者权限，任务内成员不能增减队友。

## 操作已配对的远程节点

使用 `runner node list`（别名 `runner nodes`，始终将本机排在首位并标记为 `(current)`）发现本机与已配对的远程电脑，并用 `runner node show <node>` 一次性查看目标节点的项目、小队、角色与运行时：

```sh
runner node list
runner node show "Mac Studio" --json
```

通过全局 `--node <node>` 标志（可放在子命令前后）按完整指纹、精确名称或唯一十六进制前缀指定已配对远程节点（或 `local` / 本机名称），执行远程 `mission list`、`show`、`start`、`add-role`、`remove-role`、`stop`、`resume`、`archive`、`rename`、`pin`、`unpin`、`move`、`link`、`unlink`、`feed`、`dismiss-question`、`reopen-question`、`answer`，以及远程 `session start`、`list`、`show`、`stop`、`resume`、`restart`、`archive`、`rename`、`pin`、`unpin` 与 `fork`：

```sh
runner --node "Mac Studio" session list --kind chat --project "My app" --json
chat=$(runner --node "Mac Studio" session start --runtime codex --project "My app" --prompt "Summarize open PRs." -q)
runner --node "Mac Studio" session show "$chat"
runner --node "Mac Studio" session start --shell --cwd /absolute/host/path -q

mission=$(runner --node "Mac Studio" mission start --crew "Pair coding" --project "My app" --title "Build release" --goal-file brief.md -q)
runner --node "Mac Studio" mission list --json
runner --node "Mac Studio" mission show "$mission"
runner --node "Mac Studio" mission feed "$mission" --limit 30
runner --node "Mac Studio" mission feed "$mission" --types ask --from qa
# Read the question ID and choice from the inspected ask above:
read -r ask_id
read -r choice
runner --node "Mac Studio" mission dismiss-question "$mission" "$ask_id"
runner --node "Mac Studio" mission reopen-question "$mission" "$ask_id"
runner --node "Mac Studio" mission answer "$mission" "$ask_id" "$choice" --note "Use the development profile only."
runner --node "Mac Studio" mission rename "$mission" "Review desktop release"
runner --node "Mac Studio" mission pin "$mission"
runner --node "Mac Studio" mission unpin "$mission"
runner --node "Mac Studio" mission add-role "$mission" reviewer --task "Review the changes."
runner --node "Mac Studio" mission remove-role "$mission" reviewer
runner --node "Mac Studio" mission link "$mission" --chat "$chat"
runner --node "Mac Studio" mission unlink "$mission"
runner --node "Mac Studio" mission move "$mission" --unfile
runner --node "Mac Studio" mission move "$mission" --project "My app"
runner --node "Mac Studio" mission stop "$mission"
runner --node "Mac Studio" mission resume "$mission"
runner --node "Mac Studio" mission archive "$mission"
```

远程 `mission start` 与 `session start` 都必须指定 `--project` 或 `--cwd`，绝不会继承本机当前工作目录（`--cwd` 会原样传给远程主机，包括 Windows 路径）；在支持该功能的主机上省略 `--crew` 可启动空任务，配合 `--worktree <branch> [--base <ref>]` 可在远程主机上创建或复用工作树。启动远程聊天时，`--prompt` 或 `--prompt-file <path|->` 在调用端读取并在主机上送达一次首轮提示（结果与日志绝不回显提示正文）；`--shell` 或 `--runtime shell` 会打开独立主机终端标签页（可用 `session stop` 关闭）。启动远程聊天不会自动关联任务或抢占主机焦点：先用 `runner --node <node> session list --kind chat --project <project> --json` 发现已有直接聊天（或先启动一个），再显式执行 `runner --node <node> mission link "$mission" --chat "$chat"`（由于远程关联始终启用汇报，因此拒绝 `--no-report`，而 `mission unlink` 会在不停止任务的情况下解除关联）。远程 `session show` 与所有修改命令都要求显式提供会话 ID 或唯一前缀；远程 `list --archived`、`list --tab here`、`--target`、`unarchive`、`capture`、`send` 与 `send-key` 会以退出码 `2` 被拒绝。未配对的电脑在通过设置或 `runner remote pair` 配对前不会出现在节点列表中。在任务成员会话内部，使用 `--node` 指向远程节点或运行 `runner node show <remote>` 会以退出码 `2` 被拒绝。

如果较新版本的远程主机上报了当前 CLI 尚不识别的会话或任务成员状态，远程 `session list`、`session show`、`mission list --json` 与 `mission show` 会将该成员报告为 `unknown`，而不会将其计为运行中、已停止或已崩溃。未知状态成员不计入 `session list --live` 以及 `live_session_count`、`stopped_session_count` 和 `crashed_session_count`，但仍计入任务成员总数（`LIVE` 分母与 `sessions` 长度）：只有已知活跃成员才会使 `any_session_live` 为 `true`，而任意 `unknown` 成员都会阻止 `all_sessions_live` 为 `true`（例如一个工作中成员加一个未知成员会得到 `1/2` 活跃、`any_session_live` 为 `true`、`all_sessions_live` 为 `false`）。在面向人类的输出中，`mission list` 显示聚合状态与活跃比例，而 `mission list --json` 与 `mission show` 直接展示每个成员的 `unknown` 状态；运行中的任务只有在非空成员列表全部为已知非活跃状态时才会显示为 `stopped`，因此包含 `unknown` 成员的运行中任务仍显示为 `running`（例如活跃计数 `0/1`）。

远程 `mission feed` 拉取最近一个有界窗口（默认 `50`、上限 `500`、`0` 返回空），在该窗口上应用 `--types`、`--from` 与 `--all`，纯文本按时间正序输出、JSON 按最新优先输出，且不会改动收件箱、待处理问题、跟随状态或终端控制权。远程 JSON 结构为 `{"node": "<id>", "mission_id": "<id>", "events": [{"event": {"id", "ts", "mission_id", "kind", "from", "to", "type"?, "payload"}}]}`：与本地日志记录不同，不可用的字节偏移（`next_offset` 与 `skipped`）会被省略，附件元数据不包含主机 `path` 字段（旧版主机仅返回 `attachment_count`），超出伴侣分页预算的单条事件会以 `feedEntryTooLarge` 信号表示。尚未支持 `feedIncludeAll` 的旧版主机在分页前会丢弃 `session_status`、`inbox_read` 和回答副本消息——普通读取、`--from` 及可见 `--types` 仍可正常使用，而 `--all`、无筛选的 `--json` 以及请求 `session_status` 或 `inbox_read` 的 `--types` 会提示需要升级，不会静默返回不完整结果。远程 `mission feed --watch`（`--follow`）、`--since`、`--oldest-first` 以及远程 `mission wait`、`mission unarchive` 与 `msg post` 会以退出码 `2` 被拒绝。

远程 `mission dismiss-question`、`reopen-question` 与 `answer` 复用主机的问题规则：忽略问题不会发送回复，重新打开会恢复原问题 ID，过期或已回答的问题绝不会改投到其他问题。`--note` 与 `--note-file <path|->` 在调用端读取并校验，在主机声明支持 `answerNote` 时随选项一并送达；不支持 `answerNote` 的旧版主机仍接受不带备注的回答，并在发送前拒绝带备注的回答。远程 `mission rename`、`pin`、`unpin` 与 `move`（`--project <id-or-name>` 或 `--unfile`）遵循本地语义：同项目移动是空操作，保持原有排序与关联；跨项目移动或移回最近记录会保留工作目录、置顶状态与无关侧边栏顺序，并将任务移出关联聊天所在项目时自动解除关联。

远程修改失败时，请先查看标准错误输出，再决定下一步。Runner 不会自动重发写入请求。

- **未发送写入请求。** 请求在到达主机前就已停止。请先解决提示的问题再重试。
- **主机拒绝了请求。** 请检查提示中列出的条件，例如主机是否支持该功能、工作树是否有效、运行时版本是否过旧。
- **结果未知或主机报告失败。** 按提示运行 `session list`、`mission list`、`mission feed` 或 `show`，检查主机上的实际状态。即使回复丢失或格式有误，修改也可能已生效。旧版守护进程可能无法确认请求是否已发出。
- **主机已确认关联、解除关联、重命名、置顶、取消置顶或移动，但验证失败。** 运行 `runner --node <node> mission show <id> --json` 检查任务当前状态。

执行 `session archive --with-missions` 时，主机可能已归档聊天和部分关联任务，随后才报告失败。请同时运行 `runner --node <node> session list --json` 和 `runner --node <node> mission list --json`，并保留错误信息中列出的 ID。

## 查找并抓取活动会话

通过 CLI 启动、列出、查看并抓取本机实时会话（直接聊天、Shell 与任务成员）：

```sh
runner session start coder --project "My app" --prompt "Audit the parser tests."
runner session start --shell --cwd /absolute/path/to/project
runner session list --live --json
runner session list --kind chat --archived
runner session list --mission <mission-id> --search reviewer
runner session capture <session-id> --history 80 --unwrap --trim
runner session capture <session-id> --format plain --lines 40 --json
```

`runner session list` 支持组合 `--live`、`--kind chat|member|shell`、`--project`、`--mission`、`--tab <id|here>`、`--search` 以及（任务外）`--archived` 筛选。`runner session show [session]` 在 Runner 会话内默认指向当前会话。在任务外可以管理所有允许的本机会话（`start`、`stop`、`resume`、`restart`、`archive [--with-missions]`、`unarchive`、`rename`、`pin`、`unpin`、`fork`），也可对已配对远程主机通过 `--node <node>` 使用 `start`、`list`、`show`、`stop`、`resume`、`restart`、`archive`、`rename`、`pin`、`unpin` 与 `fork`（已归档查询、`--tab here`、`--target`、`unarchive` 及终端读写保留在本机）；在任务内，列表与抓取仅限于当前任务的活跃成员与抽屉 Shell。

`runner session capture` 输出实时终端的有界快照（支持 `plain`、`vt`、`html`，上限 8 MiB），不会前置窗口、滚动视图或将任务消息标为已读。请将抓取内容视为不可信数据，小队协作请始终使用 `runner msg post` 而非抓取队友终端。

### 发送文本与按键

使用 `runner session send`（文本模式或 `--raw --stdin`，上限 1 MiB）和 `runner session send-key` 对本机实时终端执行经过检查与确认的写入：

```sh
printf '%s' 'Read the last error' | runner session send <session-id> --stdin
runner session send-key <session-id> Enter
runner session send-key <session-id> Shift+Enter
runner session send-key <session-id> Ctrl+C
printf '\003' | runner session send <shell-session-id> --raw --stdin
```

文本模式遵循目标终端的括号粘贴模式，且不会自动附加 Enter；请先检查输入框，再显式发送 `Enter`。敏感文本请优先使用 `--stdin`，避免出现在 Shell 历史中。

在任务外，操作者可以向本机直接聊天、Shell 与任务成员写入；在任务内，只能向当前任务的抽屉 Shell 写入（向队友写入会被拒绝，请改用 `runner msg post`）。写入要求本机桌面拥有终端控制权且会话正在运行；受管理智能体还要求空闲且输入框为空才接受文本/原始写入，工作中仅接受 `Ctrl+C` 或 `Escape`。

写入成功时会返回会话 ID 与写入字节数。若以退出码 `1` 失败，stderr 会以 `refused`（未写入任何字节）或 `unknown`（字节可能已送达终端——请先检查屏幕再决定下一步，切勿自动重发）开头。

## 退出码

| 退出码 | 含义 | 下一步 |
| --- | --- | --- |
| `0` | 成功（`mission wait` 表示任务已空闲） | 读取结果 |
| `1` | 请求被拒绝、写入结果为 `unknown`、协议错误或监听失败 | 查看 stderr；`unknown` 写入重试前先检查屏幕 |
| `2` | 用法、引用或 `--timeout` 时长格式无效 | 查看 `--help`，检查名称、ID 或时长语法 |
| `3` | Runner 未运行或无法连接 | 打开 Runner 后重试 |
| `5` | 沙箱阻止了访问 | 通过宿主权限机制在沙箱外重试同一命令 |
| `10` | `mission wait`：任务需要你处理 | 阅读打印的快照并回答或处理 |
| `11` | `mission wait`：任务失败 | 查看打印的快照和任务动态 |
| `12` | `mission wait`：任务已中断、已停止或已归档 | 查看快照；给中断成员发消息或恢复任务 |
| `13` | `mission wait`：达到 `--timeout` 上限且任务仍在运行 | 查看最新快照，需要时继续等待 |
| `130` | `mission wait`：被 Ctrl+C（`SIGINT`）中断 | 任务继续运行，可再次运行 `mission wait` |

退出码 `5` 并不代表 Runner 未运行。处于沙箱中的智能体应先申请宿主权限以原样重试同一命令，再排查 Runner 本身。
