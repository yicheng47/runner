# Roles

A role is a saved agent configuration that you can reuse in chats and crews. It describes how an agent should work; starting it creates a separate session.

## What a role stores

| Setting | Purpose |
| --- | --- |
| Name and handle | A readable name and a unique identifier such as `coder` |
| Agent runtime | The CLI to run, such as Codex or Claude Code |
| Model and effort | Optional choices supported by that runtime; otherwise its defaults apply |
| Speed | Codex's inherited, standard or fast service tier |
| System prompt | The role's responsibilities and working style |
| Working directory | A default folder when the launch does not supply one |
| Command and environment | How the agent process is launched |

Create and edit roles from **Roles**. A role's system prompt should describe its job, such as “review the diff and report defects without editing files.” Put a particular task in a chat prompt or mission goal so the role remains reusable.

The list starts with 10 roles per page. Use **10 / page** in the footer to choose 10, 25 or 50; Runner remembers this separately from the Crews list. Changing the size keeps your search and returns to page 1. Longer pages scroll while the column headings and footer stay visible.

## Roles in chats and crews

Search for a saved role in the chat launcher and click it or press Enter to start with its saved runtime, model, effort, speed and instructions. Agent rows start without a role and use the agent’s own configuration. On **Claude Code**, **pi**, **OpenCode v2** and **oh-my-pi**, Runner passes the role's system prompt through the CLI's native instruction file channel instead of sending it as a first user message, so a role chat with no initial message opens quietly at an idle prompt and keeps its role instructions across context compaction; other runtimes (and launches with conflicting custom prompt flags) deliver the role instructions in the first turn. A role’s **Chat** action starts it directly and updates the same per-computer recent list. Change saved role settings on its role page; chats start unnamed and can be renamed from the pane menu.

A [crew slot](crews.md) references a role and gives it an in-crew handle. The same role can fill several slots, each with a different handle. A slot can override the runtime, model, effort and Codex speed. Changing the runtime resets engine-specific settings to the new runtime's defaults before its overrides are applied.

Editing a role does not change already-running sessions, resumed conversations or forks of existing chats, because each session snapshots its instructions when it starts. Use a message for an immediate instruction; new chats, new missions and explicit mission slot Restarts pick up the updated role.

## Roles in the left sidebar

In both **Workspace** and **Active**, single-chat tabs started from a saved role group under **ROLES** across projects, leaving each chat's project, session and working directory intact. Multi-pane split tabs keep their single split row outside **ROLES**, even when one pane runs a role chat.

A role enters the left sidebar with its first direct chat; saving a role or cancelling the launcher never creates a role row, archiving the last chat removes the group, and restoring a qualifying chat brings it back. Selecting the role name or avatar opens the chat you viewed most recently among those shown in the current view (including pinned chats) using this app's per-computer view history, without implicitly launching or resuming a stopped process; with no view history yet, it opens the newest eligible chat. Hovering over a role reveals **+** to open the launcher with that role selected, while **ROLES +** opens the saved-role picker (offering **New role** locally when no roles exist).

Each role header uses a compact single-line row matching project rows, with its disclosure slot, 16 px pixel avatar, role name and muted inline count. Role chat rows nested under **ROLES** omit the leading runtime icon (keeping their titles, selection, status, actions and shortcuts, while the role header and role chats outside **ROLES**—such as in **PINNED**, pane headers, Info, Search and Archived—keep the role avatar) and show the chat's actual runtime alongside its project, branch and working directory in the tooltip. A role with a single chat under **ROLES** keeps it directly visible; multiple chats add a disclosure chevron that folds the list while keeping the count and surfacing urgent hidden activity. When every eligible chat for a role is in **PINNED**, the role stays as a shortcut showing **1 pinned chat** (or the plural) on the same line with no chevron, and clicking it opens the most recently viewed pinned chat.

## Templates

Export a standalone role to a `.role.toml` file from its row `⋯` menu, from the role page `⋯` menu, or with `runner role export <role>`. Exports include the role's handle, display name, runtime, model, effort, Codex speed, and system prompt, and exclude local working directories, environment variables, custom commands, arguments, and IDs.

Import a `.role.toml` file from **Roles → Import…** (or **Crews → Import…**) to inspect the full prompt in the preview modal, adjust the display name, handle, or missing runtime, and create a fresh role without touching existing ones. From the terminal, `runner role import <file>` creates the new role immediately (pass `--dry-run` to preview the plan without writing, `--handle` to choose a handle, or `--runtime` to reassign the runtime).

See [Build a crew](../guides/build-a-crew.md) for a complete coder/reviewer example and [CLI reference](../reference/cli.md#runner-role) for role commands.
