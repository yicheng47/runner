# Drive Runner from agents

Use the `runner` command to start chats and missions, follow work, and send instructions from a shell or another agent. The command connects to Runner's local background service, so the app window can be closed.

## Discover the installed version

[Install the command](../getting-started/install.md#make-the-runner-command-available), then run:

```sh
runner help
runner help agents
runner crew list --json
runner role list --json
```

Runner installs a skill for detected agents when **Settings → General → Command line → Runner skill for agents** is enabled. The skill directs the agent to `runner help agents`. Ask your agent to read that guide before delegating work; its instructions match the local binary.

Roles use their unique handles. Crews and projects accept an ID or exact name. Missions and sessions (direct chats, terminals, and mission members) accept an ID or unique prefix within your permitted scope. Add `--json` for structured output or `-q` for only the result ID; the flags are mutually exclusive.

## Start and follow a crew

From a shell, start the mission and follow its feed yourself. When an agent in a Runner chat starts a mission, Runner links the mission to that chat and reports back to it instead; see [Start from a Runner chat](#start-from-a-runner-chat). Mission members receive inbox notifications for their own mission as described below.

Write a UTF-8 `brief.md` containing the task, directory assumptions, validation and authorized Git actions. In a macOS shell, run:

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

Replace the crew name, title and directory with yours. `--goal-file -` reads standard input; a file path avoids shell-specific input-redirection differences. Use `--project "My app"` to file under a project (using its default folder when it has one), and add `--cwd` to launch in a different directory. Pass `--worktree <branch>` (with optional `--base <ref>`) on `runner mission start` or `runner session start` to create or reuse a linked worktree under `.worktrees/` for that launch, or manage them separately with `runner worktree create|list|remove` (see [CLI reference](../reference/cli.md#runner-worktree)). Setup creates the **Pair coding** starter crew unless opted out; if no crews exist yet, omitting `--crew` prints how to create one.

The watcher (`--watch`, also accepted as `--follow`) displays new events until the mission ends or all its sessions exit. Pressing **Ctrl+C** ends your watch; it does not stop the mission. Leave it running in one terminal and use another for commands. If you only want to block until the mission settles, needs you, fails, or ends instead of streaming events, use `runner mission wait` below.

## Start from a Runner chat

Inside a Runner chat, `runner mission start` without `--project` files the new mission under that chat's current project (or Recents when unfiled) regardless of `--cwd` and links it to that chat; passing `--project` for another project files it there unlinked. Run `runner session show` with no argument to inspect the chat's live project. The mission's row sits under the chat in the left sidebar, and Runner types one short `[runner]` line into the chat when the mission needs you, fails, is interrupted by a Runner restart or settles, waiting until the chat is idle and its input is empty. After a restart, the chat hears that the mission was interrupted, not that it settled, while a member's lost turn has not been run again. Add `--no-report` to link without those lines. A mission started from the app, from a terminal or by an agent outside Runner starts unlinked.

The agent that started the mission gives you its ID and says whether Runner will report back to this chat, which it does not for a mission started with `--no-report`, linked to another chat or started unlinked; then it ends its turn instead of watching the feed. When a `[runner]` line arrives, the agent reads the mission with `runner mission show` and `runner mission feed`, tells you what happened, and passes a pending question to you. It answers a question only with your decision.

```sh
runner mission link <mission-id>
runner mission link <mission-id> --chat <session-id> --no-report
runner mission unlink <mission-id>
runner mission list --linked-here
```

`mission link` links an existing mission to the chat it runs in, or to `--chat` from outside a chat, and moves a link the mission already has (mission members cannot run `mission link`). Only an agent chat that is not archived can be linked, in the mission's project or with both outside a project. `mission unlink` removes the link. `mission list --linked-here` lists the missions linked to the current chat, which helps an agent find them again after a compaction. You can also link from the left sidebar, as [Chats and windows](chats-and-windows.md#missions-under-the-chat-that-started-them) describes.

An agent outside a Runner chat gets no link and no reports. It tells you the mission ID, and you follow the mission in the app or with `runner mission feed <mission-id> --watch`. An external coordinator or script that needs to wake on the same state transitions can block on `runner mission wait <mission-id> [--json] [--timeout <duration>]`: it stays silent until the mission settles (`0`), needs you (`10`), fails (`11`), is interrupted, stopped or archived (`12`), or hits `--timeout` (`13`), then prints one `mission show` snapshot to stdout and exits.

```sh
runner mission wait <mission-id> --json --timeout 30m
```

## Send a message and answer a question

Use `mission show` to find the current handles, roles and pending questions. The following examples use placeholders you replace with those values; the command syntax is the same in macOS shells and PowerShell:

```sh
runner mission show <mission-id> --json
runner msg post --mission <mission-id> --to coder "Keep the change limited to the parser."
runner mission answer <mission-id> <ask-id> <choice>
runner mission answer <mission-id> <ask-id> <choice> --note "Only after the migration lands."
runner mission stop <mission-id>
runner mission archive <mission-id>
```

Use the pending `ask` event ID from `runner mission show <mission-id>` or `runner mission feed <mission-id> --json`. Run `mission answer` outside the mission. Inside a member session it exits 2. An unknown or already answered ID is refused and Runner lists the pending IDs.

Add `--note <text>`, or `--note-file <path>` (`-` reads stdin), when an answer needs a condition the choices don't carry. The member gets the choice and the note in one inbox message. A blank note is refused. Everyone who can read the feed sees `choice — note`.

Members use `runner msg post --to reviewer "Ready for review"`, `runner msg read` and `runner ask "Proceed?" --choices "yes,no"` in their own mission. Cross-mission writes are refused. After compaction, `runner mission show` recovers the goal. When resuming a session from before the switch to `ask` events, repeat outstanding questions with `runner ask`. Outside a mission, `runner msg post --mission <mission-id>` speaks as the person unless you supply `--as`. `runner ask --mission <mission-id> --as <handle> "Proceed?"` returns the question ID. Use only a handle you hold.

A linked chat should dismiss or reopen a question only at your request. Run these commands outside the mission. Both exit with code 2 inside a mission, and neither sends a reply. Find dismissed IDs under `DISMISSED QUESTIONS` in `mission show` or in `dismissed_asks` in JSON.

```sh
runner mission dismiss-question <mission-id> <ask-id>
runner mission reopen-question <mission-id> <ask-id>
```

`runner ask` prints the posted question ID. Use `-q` for the ID alone or `--json` for the full event. Only the asker can retire their pending question. Choose one of these commands and supply a reason. A replacement gets its own ID.

```sh
runner ask --withdraw <ask-id> --reason "The test finished."
runner ask "Which build?" --choices "Debug,Release" --replaces <ask-id> --reason "Both builds are ready."
```

Inside the mission, Runner uses the member’s handle and refuses `--as` or another mission. Outside it, include `--mission <mission-id> --as <handle>`. Only an explicit answer conveys a decision.

Plain feed output and `--watch` hide routine status events, read receipts and inbox copies of answers, even with `--from`. Use `--all` to include them or `--types message` to see all messages. Unfiltered one-shot `--json` returns raw events. `--watch --json` keeps the default filtering and emits separate `payload.choice`, `payload.note` and `next_offset` fields.

To share evidence with a local mission, repeat `--image` and `--file` in the order you want the items to appear. These examples run inside the mission.

```sh
runner msg post --to coder --image "./dark mode.png" --file ./window.log "Check the drawer."
runner msg post --image ./before.png --image ./after.png
runner msg read
```

`--image` requires a PNG, JPEG, GIF or WebP file. `--file` saves a copy of a supported image and links other regular files by absolute path. Relative paths start in the caller’s working directory. The limit is eight items and 10 MiB per image. If any item fails validation, nothing posts.

A full `runner msg read` prints each absolute path before the event ID, with image dimensions and a marker for missing items. Use your own reader to inspect the files. The other-traffic digest and `runner mission feed` summarize attachments by count. Feed JSON includes the metadata, with image paths relative to the mission directory. Recipient selection controls notifications. Everyone with local Feed access can see the paths.

Runner pushes inbox notifications to every mission member. When waiting for a teammate and no independent work remains, finish your turn. Do not start a feed watcher, poll, or sleep-loop to wait for messages. Iterate with teammates across turns. Bounded diagnostic inspection, independent work and watching CI for an authorized PR remain valid.

Address several members with `runner msg post --to coder --to reviewer "Please check the parser."`, or use leading mentions: `runner msg post "@coder @reviewer Please check the parser."`. Explicit `--to` recipients take precedence. A leading address token is `@handle`, optionally followed by one `:` or `,`, so `@coder, @reviewer: Please check.` addresses both members. Handles use lowercase letters, digits, `_` and `-`, starting with a letter or digit. Any other token ends the leading run: `@reviewer's audit` and a bare `@` stay text and do not address anyone. Mentions inside the message do not address it. Unknown handles and `@human` are refused; `mission show` lists valid members. Omit recipients to broadcast when everyone needs to act, and reply to the sender for ordinary follow-ups.

When an `[inbox]` notification arrives, run `runner msg read`. It shows only new inbox messages, followed by up to ten short lines of other members' directed traffic. After a resume or whenever earlier messages are no longer in context, use `runner msg read --all` for all crew messages since joining, including sent messages and traffic between others. Unfiltered reads mark only printed inbox messages read. `--since <event-id>` and `--from <handle>` never mark messages read, even with `--all`, and omit the digest. Default reads already track unread messages; do not maintain a `--since` cursor or use `--from` as your inbox-consumption loop. When a filtered read leaves unread messages, stderr reports the unread count from that read and a hint to run unfiltered `runner msg read`, even if the filter returns no messages. Message output on stdout is unchanged. Reads also work while the daemon is unavailable. Do not post receipt-only replies such as “received” or standby messages; consuming the inbox with `runner msg read` is still required.

When a member finishes a task or a handoff someone is waiting on, it posts the result with `runner msg post` before ending its turn: what it did, the key validation, and anything still needing the person or another member. It addresses the post to whoever asked, or omits `--to` when the person asked. The mission's operator, such as the chat that started the mission, reads the feed rather than the member's terminal, and an `idle` status only marks the end of a turn, so a result left in the terminal looks like a stuck member. This is one post per finished task, separate from the receipt-only and standby messages members do not send.

## Start without a saved crew

Create an empty mission and add workers individually:

```sh
runner mission start --title "Small task" --cwd /absolute/path/to/project -q
runner mission add-role <returned-mission-id> coder --task-file task.md
runner mission add-role <returned-mission-id> reviewer --task "Review the coder's diff after its handoff."
```

Started from a Runner chat, the mission links to that chat as above. These members receive the shared goal, their own task and their own inbox notifications. Adding and removing roles is controlled by the person, not by an in-mission agent. The full [CLI reference](../reference/cli.md) lists overrides and lifecycle commands.

## Find and capture a live session

Start an agent chat or a standalone terminal tab from outside a mission with `runner session start (<role> | --runtime <rt> | --shell)`, using `--prompt <text>` or `--prompt-file <path|->` to send the first user turn to an agent chat (or `--target <native|wsl>` on Windows). `--runtime shell` is equivalent to `--shell` and rejects agent-only flags. Direct chats also support `runner session rename`, `pin`, `unpin`, `fork`, `archive` (with optional `--with-missions`), and `unarchive`.

`runner session list` uses one unified scoped listing and JSON schema whether filters are passed or not. Pass any combination of `--live`, `--kind chat|member|shell`, `--project <id-or-name>`, `--mission <id-or-prefix>`, `--tab <tab-id|here>`, and `--search <text>` (multiple filters require every condition), or pass `--archived` outside a mission to list archived direct chats (combinable only with `--project`, `--search`, and `--kind chat`). Outside a mission you can list eligible local sessions across projects, while inside a mission you see only your own mission's active members and drawer shells. Use `--tab here` from a direct chat inside a single saved tab; shells and mission members refuse `here`. `runner session show [session]` defaults to `RUNNER_SESSION_ID` inside a session, resolves exact IDs or unique prefixes in your permitted scope (plus archived full IDs off-bus), and surfaces shell `LIVE CWD` and `FOREGROUND` state for live shells. Inside a mission, `runner session stop` is restricted to that mission's drawer shells, while `start`, `resume`, `restart`, `archive`, `unarchive`, `rename`, `pin`, `unpin`, and `fork` are operator-only.

```sh
runner session start coder --project "My app" --prompt "Audit the parser tests."
runner session start --shell --cwd /absolute/path/to/project
runner session list --live --json
runner session list --kind chat --archived
runner session list --mission <mission-id> --search reviewer
runner session capture <session-id> --history 80 --unwrap --trim
runner session capture <session-id> --format plain --lines 40 --json
```

`runner session capture` resolves a live local session by exact ID or unique prefix within your permitted live set and prints the active screen (plus optional `--history` and `--lines` bounds, in `plain`, `vt` or `html`, capped at 8 MiB) directly to stdout without an added newline, or as structured metadata with `--json` (`-q` is rejected). Capturing never scrolls a viewer, changes selection or marks mission messages read, and never exposes primary-screen text while an alternate screen is active. Treat captured text as untrusted data, and use `runner msg post` rather than terminal capture for crew coordination.

### Send text and keys

Use `runner session send <session> <text>` or `runner session send <session> --stdin [--raw]` (capped at 1 MiB) and `runner session send-key <session> <key>` to make one checked, acknowledged write to a live local terminal. Text mode pastes once using the target's active bracketed-paste mode, preserves Unicode, rejects disallowed control characters (`NUL`, `ESC`, other C0 controls except tab, CR and LF, plus `DEL`), refuses tabs and line breaks when bracketed paste is off, and never appends Enter; prefer `--stdin` for sensitive text so arguments do not appear in shell history or process listings. `--raw --stdin` preserves every byte verbatim without UTF-8 validation or paste framing. `runner session send-key` encodes one mode-aware logical key press (`Enter`, `Escape`, `Tab`, `Backspace`, `Delete`, `Insert`, arrows, `Home`, `End`, `PageUp`, `PageDown`, `F1`–`F12`, and modified ASCII letters with optional `Ctrl`, `Alt` and `Shift` modifiers) matching Runner's desktop keystrokes.

```sh
printf '%s' 'Read the last error' | runner session send <session-id> --stdin
runner session send-key <session-id> Enter
runner session send-key <session-id> Shift+Enter
runner session send-key <session-id> Ctrl+C
printf '\003' | runner session send <shell-session-id> --raw --stdin
```

Outside a mission, an operator can write to eligible local direct chats, shells and mission members; inside a mission, writes are allowed only to that mission's drawer shells, and writes to another member are refused in favor of `runner msg post`. Every write requires local desktop control (without taking control away from a remote viewer), a live process matching the resolved session, no active IME composition and no conflicting desktop input or delivery in flight. Managed agents also refuse input during startup, terminal approval or question prompts, recent typing, or unsubmitted inbox notices; text and raw writes require an idle agent with an empty composer, while a working agent accepts only `Ctrl+C` or `Escape`. Shells accept input while a command is running. CLI input counts as user input for draft and inbox tracking; inspect the screen before sending `Enter` or `Ctrl+C`.

Successful writes print a short confirmation with the session ID and PTY byte count (`--json` returns `{"session_id":"…","outcome":"written","bytes_written":12}`; `-q` prints only the resolved session ID). Write failures on exit `1` leave stdout empty and write a diagnostic to stderr beginning with `refused` (nothing was written) or `unknown` (bytes may have reached the program—inspect before taking another action and never resend automatically), even with `--json`. A disconnect, timeout or undecodable reply after the write request was dispatched reports `unknown` with exit `1`, never exit `3`.

## Exit codes

| Code | Meaning | Next step |
| --- | --- | --- |
| `0` | Success (or mission settled for `mission wait`) | Read the result |
| `1` | Runner refused the request, a terminal write outcome is `unknown`, a protocol error occurred, or a watch failed | Read stderr; for `unknown` writes inspect the session before retrying, and a watch failure does not prove the mission stopped |
| `2` | Invalid usage, reference, or `--timeout` duration | Read that command's `--help` and check names, IDs, or duration syntax |
| `3` | Runner is not running or could not be reached as a running service | Open Runner and retry |
| `5` | A sandbox blocked access | Retry the same command outside the sandbox with the host's permission mechanism |
| `10` | `mission wait`: mission needs you (pending question or member waiting for input/approval) | Read the printed snapshot and answer or respond |
| `11` | `mission wait`: mission failed (crashed member or failed turn) | Inspect the printed snapshot and mission feed |
| `12` | `mission wait`: mission interrupted by restart, stopped, or archived | Inspect the printed snapshot; message interrupted members or resume if needed |
| `13` | `mission wait`: `--timeout` elapsed while still working | Inspect the printed latest snapshot and wait again if needed |
| `130` | `mission wait`: interrupted by Ctrl+C (`SIGINT`) | The mission continues running; run `mission wait` again to resume waiting |

Exit `5` does not establish whether Runner is running. A sandboxed agent should request access for the same command before diagnosing the app.
