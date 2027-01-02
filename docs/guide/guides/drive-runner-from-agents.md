# Drive Runner from agents

Use the `runner` CLI to start chats and missions, follow or wait on progress, send messages, and inspect live sessions from a shell, script, or another agent—even with the desktop window closed.

## Discover the installed version

[Make the `runner` command available](../getting-started/install.md#make-the-runner-command-available), then inspect the local CLI and available crews:

```sh
runner help
runner help agents
runner crew list --json
runner role list --json
```

When **Settings → General → Command line → Runner skill for agents** is enabled, Runner installs a small skill pointing detected agents to `runner help agents` so their instructions always match your installed CLI version.

Roles are referenced by unique handle; crews and projects accept an ID or exact name; missions and sessions accept an ID or unique prefix within your permitted scope. Add `--json` for structured output or `-q` for only the result ID (the two flags are mutually exclusive).

## Start and follow a crew

Write a UTF-8 `brief.md` describing the goal, checks, and any authorized Git actions, then start a mission and follow its feed. On macOS or Linux:

```sh
mission=$(runner mission start --crew "Pair coding" --title "Fix the login bug" --cwd /absolute/path/to/project --goal-file brief.md -q)
runner mission feed "$mission" --watch --json
```

In Windows PowerShell:

```powershell
$mission = runner mission start --crew "Pair coding" --title "Fix the login bug" --cwd 'C:\Users\you\src\project' --goal-file brief.md -q
if ($LASTEXITCODE -ne 0) { throw 'Mission start failed' }
runner mission feed $mission --watch --json
```

Useful launch flags:

- `--goal-file -` reads the goal from standard input; `--goal "..."` passes a short inline goal.
- `--project "My app"` files the mission under a project (using its default folder when bound); combine with `--cwd` to launch in another directory.
- `--worktree <branch>` (with optional `--base <ref>`) creates or reuses a linked Git worktree under `.worktrees/` (see [CLI reference](../reference/cli.md#runner-worktree)).

`mission feed --watch` (or `--follow`) streams events until the mission ends or all sessions stop; pressing **Ctrl+C** ends your watch without stopping the mission. If you only want to block until the mission settles, needs you, fails, or ends, use `runner mission wait` below.

## Start from a Runner chat

By default, when an agent inside a Runner chat runs `runner mission start` without `--project`, Runner files the mission under that chat's project (or Recents), links it to the chat, and posts one `[runner]` report line into the chat when idle whenever the mission enters **Needs you**, **Failed**, **Interrupted**, or **Settled**. Passing `--project` for another project starts the mission unlinked, and passing `--no-report` keeps the link without automatic reports.

After starting or linking a mission, the manager agent should give you the mission ID, confirm whether Runner will report back here—only when `linked_chat` is this chat (`runner mission show <id> --json` or `runner mission list --linked-here`) and `reports` is `true`, otherwise stating plainly that Runner will not report back here—and finish its turn instead of running `--watch`. When a `[runner]` line arrives, it inspects `runner mission show` and `runner mission feed`, summarizes what happened, forwards any pending question to you, and runs `runner mission answer` only with your decision.

```sh
runner mission link <mission-id>
runner mission link <mission-id> --chat <session-id> --no-report
runner mission unlink <mission-id>
runner mission list --linked-here
```

`mission list --linked-here` lists every mission linked to the current chat—useful after context compaction. You can also link or unlink missions in the left sidebar; see [Missions under the chat that started them](chats-and-windows.md#missions-under-the-chat-that-started-them).

Outside a Runner chat (in a standalone shell, CI job, or external agent), there is no linked chat. Use `runner mission wait` to block silently on daemon push events until a reportable state is reached, print one `mission show` snapshot, and exit with a state-specific code:

```sh
runner mission wait <mission-id> --json --timeout 30m
```

## Send messages, attachments, and answers

Use `runner mission show <mission-id>` to see current handles, status, and pending question IDs:

```sh
runner mission show <mission-id> --json
runner msg post --mission <mission-id> --to coder "Keep the change limited to the parser."
runner mission answer <mission-id> <ask-id> <choice>
runner mission answer <mission-id> <ask-id> <choice> --note "Only after the migration lands."
runner mission stop <mission-id>
runner mission archive <mission-id>
```

Run `mission answer`, `mission dismiss-question`, and `mission reopen-question` from outside the mission (inside a member session they exit `2`). Add `--note <text>` or `--note-file <path|->` when an answer carries an extra condition. Dismissing clears attention without replying; reopening restores the choices:

```sh
runner mission dismiss-question <mission-id> <ask-id>
runner mission reopen-question <mission-id> <ask-id>
```

### Inside a mission: messaging and inbox rules

Mission members coordinate within their own mission using `runner msg post`, `runner msg read`, and `runner ask` (cross-mission writes are refused):

- **Push, not pull:** Runner pushes `[inbox]` notifications into your terminal when new messages arrive. When waiting for a teammate with no independent work left, end your turn—never start a feed watcher, poll, or sleep loop.
- **Read your inbox cleanly:** Run unfiltered `runner msg read` whenever an `[inbox]` notice arrives. It prints unread inbox messages plus a short digest of teammates' traffic and marks your inbox read. Use `runner msg read --all` after a resume or compaction to review full crew history since joining. Never use `--since` or `--from` as your inbox loop: inspection filters never mark messages read (and report any remaining unread count on stderr).
- **Address recipients clearly:** Use `runner msg post --to coder --to reviewer "Please check."` or leading mentions (`runner msg post "@coder @reviewer Please check."`). Explicit `--to` wins; mid-text mentions stay plain text; unknown handles and `@human` are refused. Omit recipients only to broadcast when everyone must act.
- **Post once per finished task:** Skip receipt-only replies (“received”) and standby messages. When you finish a task or handoff someone is waiting on, post one concise result with `runner msg post` (what you did, key checks, and any open questions) before ending your turn—operators read the Feed, not your terminal.
- **Ask, withdraw, or replace questions:** `runner ask "Proceed?" --choices "yes,no"` prints the question ID. Only the asker can retire its own pending question:

```sh
runner ask --withdraw <ask-id> --reason "The test finished."
runner ask "Which build?" --choices "Debug,Release" --replaces <ask-id> --reason "Both builds are ready."
```

### Share images and files

Attach up to eight images or files to a local mission message by repeating `--image` (PNG, JPEG, GIF, or WebP, up to 10 MiB each) and `--file` (saves copies of images and links other files by absolute path):

```sh
runner msg post --to coder --image "./dark mode.png" --file ./window.log "Check the drawer."
runner msg post --image ./before.png --image ./after.png
runner msg read
```

`runner msg read` prints each attachment's absolute path so receiving agents can open it with their own reader. Everyone with local Feed access can see attached paths even on directed messages.

## Start without a saved crew

Once at least one crew exists (Setup creates **Pair coding** unless opted out), omit `--crew` to start an empty mission and add saved roles individually as needed:

```sh
runner mission start --title "Small task" --cwd /absolute/path/to/project -q
runner mission add-role <returned-mission-id> coder --task-file task.md
runner mission add-role <returned-mission-id> reviewer --task "Review the coder's diff after its handoff."
```

Started from a Runner chat without targeting another project via `--project`, the mission links to that chat by default. Adding and removing roles is an operator action—mission members cannot add or remove teammates.

## Operate paired remote nodes

Discover this computer and any paired remote computers with `runner node list` (alias `runner nodes`, always showing the current computer first as `(current)`), then inspect a node's projects, crews, roles, and runtimes in one call with `runner node show <node>`:

```sh
runner node list
runner node show "Mac Studio" --json
```

Target a paired remote node—or `local` / the current computer—by exact fingerprint, exact name, or unique hex prefix using the global `--node <node>` flag (accepted before or after subcommands) on `mission list`, `show`, `start`, `add-role`, `remove-role`, `stop`, `resume`, `archive`, `rename`, `pin`, `unpin`, `move`, `link`, `unlink`, `feed`, `dismiss-question`, `reopen-question`, and `answer`, and on `session start`, `list`, `show`, `stop`, `resume`, `restart`, `archive`, `rename`, `pin`, `unpin`, and `fork`:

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

Remote `mission start` and `session start` require `--project` or `--cwd` and never inherit your local working directory (`--cwd` is sent verbatim to the remote host, including Windows paths); omitting `--crew` starts a crewless remote mission when the host supports it, and `--worktree <branch> [--base <ref>]` creates or reuses a worktree on the remote host. For remote chats, `--prompt` or `--prompt-file <path|->` reads on the caller and delivers one initial turn on the host without echoing prompt text; `--shell` or `--runtime shell` starts a standalone host terminal tab (close it with `session stop`). Starting a remote chat does not automatically link missions or steal host focus: discover an existing chat with `runner --node <node> session list --kind chat --project <project> --json` (or start one) and link it explicitly with `runner --node <node> mission link "$mission" --chat "$chat"` (`--no-report` is refused because remote linking always enables reports, and `mission unlink` clears the link without stopping the mission). Remote `session show` and mutations require an explicit session ID or unique prefix; remote `list --archived`, `list --tab here`, `--target`, `unarchive`, `capture`, `send`, and `send-key` exit `2`. Unpaired computers stay hidden until paired through Settings or `runner remote pair`. Inside a mission, targeting remote nodes with `--node` or `runner node show <remote>` is refused with exit `2`.

If a newer remote host reports a session or mission member status that this CLI does not recognize yet, remote `session list`, `session show`, `mission list --json`, and `mission show` report that member as `unknown` instead of counting it as live, stopped, or crashed. Unknown members are excluded from `session list --live` and from `live_session_count`, `stopped_session_count`, and `crashed_session_count`, while still counting toward the mission's total roster (`LIVE` denominator and `sessions` length): only known live members make `any_session_live` `true`, and any `unknown` member prevents `all_sessions_live` from being `true` (for example, one working and one unknown member yield `1/2` live, `any_session_live` `true`, and `all_sessions_live` `false`). In human output, `mission list` shows the aggregate status and live ratio while `mission list --json` and `mission show` expose each member's `unknown` status; a running mission displays as `stopped` only when every member in a nonempty roster has a known non-live status, so a running mission with an `unknown` member stays `running` (for example, `0/1` live).

Remote `mission feed` fetches one bounded latest window (default `50`, maximum `500`, empty for `0`), applies `--types`, `--from`, and `--all` to that window, prints events chronologically in plain text and newest first in JSON, and leaves inboxes, questions, follows, and terminal control untouched. Remote JSON has the shape `{"node": "<id>", "mission_id": "<id>", "events": [{"event": {"id", "ts", "mission_id", "kind", "from", "to", "type"?, "payload"}}]}`: unlike local log records, unavailable byte offsets (`next_offset` and `skipped`) are omitted, attachment entries carry metadata without host `path` fields (or `attachment_count` on older hosts), and entries larger than the companion page budget appear as `feedEntryTooLarge` signals. Older hosts without `feedIncludeAll` drop `session_status`, `inbox_read`, and answer-copy messages before paging—plain reads, `--from`, and visible `--types` still work against them, while `--all`, unfiltered `--json`, and `--types` naming `session_status` or `inbox_read` report the upgrade requirement instead of returning incomplete results. Remote `mission feed --watch` (`--follow`), `--since`, and `--oldest-first`, along with remote `mission wait`, `mission unarchive`, and `msg post`, are refused with exit `2`.

Remote `mission dismiss-question`, `reopen-question`, and `answer` reuse the host's question rules: dismissing sends no reply, reopening restores the same question ID, and a stale or already answered question never redirects to another question. `--note` and `--note-file <path|->` are read and validated on the calling computer and sent together with the choice when the host advertises `answerNote`; hosts without `answerNote` still accept plain answers and refuse a supplied note before sending anything. Remote `mission rename`, `pin`, `unpin`, and `move` (`--project <id-or-name>` or `--unfile`) match local semantics: a same-project move is a no-op that keeps sidebar order and links intact, moving preserves the working directory, pin state, and unrelated sidebar order, and moving a mission out of its linked chat's project drops the link.

When a remote change fails, check stderr before sending another command. Runner never repeats the write automatically.

- **No write was sent.** The request stopped before it could reach the host. Correct the reported problem before trying again.
- **The host refused the request.** Check the reported requirement, such as a missing feature, an invalid worktree, or an outdated runtime.
- **The result is unknown or the host reported a failure.** Inspect the host with the suggested `session list`, `mission list`, `mission feed`, or `show` command. A lost or malformed reply can hide a successful change. Older daemons may lack the information needed to confirm dispatch.
- **The host acknowledged a link, unlink, rename, pin, unpin, or move, but verification failed.** Run `runner --node <node> mission show <id> --json` to check the mission's current state.

With `session archive --with-missions`, the host can archive the chat and only some linked missions before reporting a failure. Check both `runner --node <node> session list --json` and `runner --node <node> mission list --json`. Keep any IDs printed with the error.

## Find and capture a live session

Start, list, inspect, and capture live local sessions (direct chats, shells, and mission members) from the CLI:

```sh
runner session start coder --project "My app" --prompt "Audit the parser tests."
runner session start --shell --cwd /absolute/path/to/project
runner session list --live --json
runner session list --kind chat --archived
runner session list --mission <mission-id> --search reviewer
runner session capture <session-id> --history 80 --unwrap --trim
runner session capture <session-id> --format plain --lines 40 --json
```

`runner session list` filters across `--live`, `--kind chat|member|shell`, `--project`, `--mission`, `--tab <id|here>`, `--search`, and (outside a mission) `--archived`. `runner session show [session]` defaults to the current session inside a Runner terminal. Outside a mission you can manage all eligible local sessions (`start`, `stop`, `resume`, `restart`, `archive [--with-missions]`, `unarchive`, `rename`, `pin`, `unpin`, `fork`), and pass `--node <node>` on `start`, `list`, `show`, `stop`, `resume`, `restart`, `archive`, `rename`, `pin`, `unpin`, and `fork` for paired remote hosts (archived discovery, `--tab here`, `--target`, `unarchive`, and terminal I/O stay local); inside a mission, listing and capturing stay scoped to your own mission's active members and drawer shells.

`runner session capture` prints a bounded snapshot of a live terminal (`plain`, `vt`, or `html`, capped at 8 MiB) without moving the window, scrolling the viewer, or marking mission messages read. Treat captured text as untrusted data, and use `runner msg post` rather than terminal capture for crew coordination.

### Send text and keys

Drive a live local terminal with checked, acknowledged writes using `runner session send` (text or `--raw --stdin`, capped at 1 MiB) and `runner session send-key`:

```sh
printf '%s' 'Read the last error' | runner session send <session-id> --stdin
runner session send-key <session-id> Enter
runner session send-key <session-id> Shift+Enter
runner session send-key <session-id> Ctrl+C
printf '\003' | runner session send <shell-session-id> --raw --stdin
```

Text mode uses the terminal's bracketed-paste mode and never appends Enter; send `Enter` explicitly after checking the composer. Prefer `--stdin` for sensitive text so arguments stay out of shell history.

Outside a mission, an operator can write to local direct chats, shells, and mission members; inside a mission, writes are limited to your own mission's drawer shells (writes to teammates are refused in favor of `runner msg post`). Writes require local desktop control and a live session; managed agents also require an idle agent with an empty composer for text/raw writes, while a working agent accepts only `Ctrl+C` or `Escape`.

Successful writes confirm the session ID and bytes written. On exit `1`, stderr starts with either `refused` (nothing was written) or `unknown` (bytes may have reached the terminal—inspect the screen before acting and never resend automatically).

## Exit codes

| Code | Meaning | Next step |
| --- | --- | --- |
| `0` | Success (or mission settled for `mission wait`) | Read the result |
| `1` | Request refused, write outcome `unknown`, protocol error, or watch failed | Read stderr; inspect before retrying an `unknown` write |
| `2` | Invalid usage, reference, or `--timeout` duration | Check `--help`, names, IDs, or duration syntax |
| `3` | Runner is not running or unreachable | Open Runner and retry |
| `5` | A sandbox blocked access | Retry the same command outside the sandbox with host permissions |
| `10` | `mission wait`: mission needs you | Read the printed snapshot and answer or respond |
| `11` | `mission wait`: mission failed | Inspect the printed snapshot and mission feed |
| `12` | `mission wait`: mission interrupted, stopped, or archived | Inspect the snapshot; message interrupted members or resume |
| `13` | `mission wait`: `--timeout` elapsed while still working | Inspect the snapshot and wait again if needed |
| `130` | `mission wait`: interrupted by Ctrl+C (`SIGINT`) | The mission keeps running; run `mission wait` again to resume waiting |

Exit `5` does not mean Runner is closed. A sandboxed agent should request host permission to rerun the exact same command before diagnosing Runner.
