# Missions

A mission brings one or more agents together around a single goal, with a real terminal per member, a shared **Feed** of messages and questions, right sidebar tools (**Sessions**, **Files**, **Changes**), and an optional terminal drawer (**⌥F12** / **Alt+F12**).

## Goal, roster, and checkout

Press **⇧⌘M** / **Ctrl+Shift+M** to pick a saved [crew](crews.md) (or **Empty mission** to add roles one by one), write a goal, and confirm the project and checkout. Every member receives the goal, its role instructions, team conventions, and coordination rules; on supported runtimes (**Claude Code**, **pi**, **OpenCode v2**, **oh-my-pi**), instructions load through the CLI's native instruction channel so they survive compaction.

All members inside one mission share the chosen directory. Inside a Git repository, pick **Checkout → New worktree…** in the launcher (or `--worktree <branch>` in the CLI) to isolate the mission in a linked worktree under `.worktrees/`. Click the mission header's **Title ▾** (**⌘I** / **Ctrl+Shift+I**) anytime to view its crew, status, worktree, and mission ID.

## Feed, attachments, and inbox push

The **Feed** records messages, structured questions, answers, and lifecycle events in one persistent log. Use the composer at the bottom to steer the team—start with `@` to pick recipient chips (only addressed members wake), or send with no recipients to broadcast. In local and remote missions you can paste screenshots, drag files, or click **Attach files** (up to 8 items, 10 MiB per file, and 32 MiB per batch on remote hosts); remote Feed views stream image thumbnails automatically, open full-size images with **Save image…**, and save files directly from the host (older hosts keep count-only summaries and plain-text posting). In local missions, Markdown image references to workspace files also render inline in messages and question cards (click an unlinked image to inspect it full size), while remote image URLs stay as alt-text chips without auto-fetching.

When a member asks a question with `runner ask`, pick an option on its feed card (or click **Dismiss** to clear attention without replying, and **Reopen** if you still need to answer). Runner pushes `[inbox]` notices straight into recipients' terminals when new messages arrive; if an unsent draft in an agent's terminal holds delivery, the pane displays **Inbox waiting** so you can send or clear the draft, or click **Deliver now** (any unsent draft may be sent with the inbox notice).

## Linked chat and reports

When an agent inside a Runner chat runs `runner mission start` without `--project`, Runner files the mission under that chat's project (or Recents) and links it to the chat in the left sidebar. You can also link or unlink missions from the sidebar or with `runner mission link` / `unlink` (see [Missions under the chat that started them](../guides/chats-and-windows.md#missions-under-the-chat-that-started-them)).

Runner tracks each mission's live state—**Working**, **Needs you**, **Failed**, **Interrupted** (a member was mid-turn when Runner restarted), **Settled** (all members idle with no pending questions), or **Ended**—and types one short `[runner]` line into the linked chat whenever the mission enters **Needs you**, **Failed**, **Interrupted**, or **Settled**:

```text
[runner] Mission 01M6DD9ZQK4R8V2TBN5C7XW3EH "Fix the login bug" needs you. Read it with runner mission show 01M6DD9ZQK4R8V2TBN5C7XW3EH.
[runner] Mission 01M6DD9ZQK4R8V2TBN5C7XW3EH "Fix the login bug" was interrupted by a Runner restart. Read it with runner mission show 01M6DD9ZQK4R8V2TBN5C7XW3EH.
```

Reports wait until the linked chat is idle (showing **Report waiting** if a draft holds delivery). Routine handoffs between crew members never interrupt the linked chat. Pass `--no-report` to keep the link without reports, or use `runner mission wait <mission-id>` from scripts outside Runner to block on the same state transitions.

## Permissions and lifecycle

Mission sessions always run with broad permissions (Bypass mode on supported runtimes; trusted workspace on pi) so crews can work without interactive approval prompts; chat-only permission switches in Settings do not restrict missions.

- **Stop / Resume / Restart:** Stop the whole mission or one slot from **Sessions**. **Resume** continues saved conversations; **Restart** on a slot starts a fresh conversation using current role settings.
- **Archive / Restore:** Archiving stops running members and moves the mission to **Settings → Archived** (offering to remove an empty, clean Runner-created `.worktrees/` folder while keeping its branch). Stopping or archiving never reverts repository edits.
- **Paired remote nodes:** From outside a mission, list paired computers with `runner node list`, inspect a computer's projects, crews, roles, and runtimes with `runner node show <node>`, find or start a host chat with `runner --node <node> session list|start|show`, and launch, inspect, or manage remote missions with `runner --node <node> mission list|show|start|add-role|remove-role|stop|resume|archive|rename|pin|unpin|move|link|unlink|feed|dismiss-question|reopen-question|answer` (`mission link` requires `--chat <session>` for a direct chat in the same project on that host, and remote `mission feed` reads one bounded latest window; see [Operate paired remote nodes](../guides/drive-runner-from-agents.md#operate-paired-remote-nodes)).

See [How orchestration works](../orchestration/how-it-works.md) and [Orchestration patterns](../orchestration/patterns.md) for practical team workflows.
