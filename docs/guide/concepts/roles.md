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

The **Roles** sidebar view filters and loads roles in batches of 10 by default. It automatically loads more batches whenever the footer is already visible or within the bottom scroll threshold—including in tall windows where the first batch fits without scrolling—until the list fills past the threshold or finishes loading, and shows an idle **Load more · X of Y** row as a click fallback while longer lists stay paged.

## Roles in chats and crews

Search for a saved role in the chat launcher and click it or press Enter to start with its saved runtime, model, effort, speed and instructions. Agent rows start without a role and use the agent’s own configuration. On **Claude Code**, **pi**, **OpenCode v2** and **oh-my-pi**, Runner passes the role's system prompt through the CLI's native instruction file channel instead of sending it as a first user message, so a role chat with no initial message opens quietly at an idle prompt and keeps its role instructions across context compaction; other runtimes (and launches with conflicting custom prompt flags) deliver the role instructions in the first turn. A role’s **Chat** action starts it directly and updates the same per-computer recent list. Change saved role settings on its role page; chats start unnamed and can be renamed from the pane menu.

A [crew slot](crews.md) references a role and gives it an in-crew handle. The same role can fill several slots, each with a different handle. A slot can override the runtime, model, effort and Codex speed. Changing the runtime resets engine-specific settings to the new runtime's defaults before its overrides are applied.

Editing a role does not change already-running sessions, resumed conversations or forks of existing chats, because each session snapshots its instructions when it starts. Use a message for an immediate instruction; new chats, new missions and explicit mission slot Restarts pick up the updated role.

## Roles in the left sidebar

In **Projects**, role chats behave like ordinary chats in **PINNED**, their project or **RECENTS** with their role avatar, normal menus, ordering and drag behavior, and individual **Pin** / **Unpin**. In **Active**, single-chat tabs started from a saved role group under **ROLES** across projects by default, leaving each chat's project, session, working directory and stored individual pin intact. Multi-pane split tabs keep their single split row outside **ROLES**, even when one pane runs a role chat.

A role enters **Active** with its first qualifying direct chat; saving a role or cancelling the launcher never creates a role row, archiving or filtering out the last chat removes the group, and restoring a qualifying chat brings it back. Selecting the role name or avatar opens the chat you viewed most recently among those shown in **Active** using this app's per-computer view history, without implicitly launching or resuming a stopped process; with no view history yet, it opens the newest eligible chat. Hover over a role and click **+** to expand it and open the launcher with that role selected. The dashed **New tab** row stays at the top of the role while you choose a project or folder. Once the chat starts, it appears in creation order. The **+** beside **ROLES** opens the saved-role picker and offers **New role** locally when no roles exist.

Click the arrow beside any role to collapse or expand it, even with just one chat. A collapsed role stays highlighted while it hides the selected chat or linked mission. Urgent activity stays visible on the role. Hover or focus a role header in **Active** and choose **Pin role** beside **+** to move that collapsible role group into **Pinned** after unrelated individually pinned rows (in pin order per computer, with a quiet pin at rest and **Unpin role** on hover or focus). While **Roles section** is on in **Active**, all eligible direct chats for a role stay inside its group—including newly started chats and chats individually pinned in **Projects**—with no individual pin mark, duplicate row or individual **Pin** / **Unpin** actions (stored individual pins and their order stay preserved for **Projects** and when **Roles section** is turned off).

In **Active**, role chats and their expanded linked missions use the two-line session layout with the project, branch or folder below the title (staying visible during inline rename), while folding a linked chat shows its mission summary in place of the location. Hover over a chat title to see its runtime, project, branch and working directory. Inside an **Active** role group (whether under **Roles** or pinned in **Pinned**), the avatar appears beside the role name and each chat shows the icon of the runtime it uses, even if it differs from the role’s default. Outside a role group—in **Projects**, or in **Active** when **Roles section** is off—each role chat shows its avatar.

In **Settings → Left sidebar**, only **Active** offers the **Roles section** switch (on by default), alongside **Pinned section**. Turn **Roles section** off in **Active** to pin role chats individually in **Pinned** and show unpinned role chats and their linked missions under **Sessions** (whole-role pins stay dormant until grouping returns); turn **Pinned section** off to keep pinned roles in their usual placement under **Roles**. Runner remembers both whole-role pins and stored individual pins across view switches, toggle changes and restarts.

## Templates

Export a standalone role to a `.role.toml` file from its row `⋯` menu, from the role page `⋯` menu, or with `runner role export <role>`. Exports include the role's handle, display name, runtime, model, effort, Codex speed, and system prompt, and exclude local working directories, environment variables, custom commands, arguments, and IDs.

Import a `.role.toml` file from **Roles → Import…** (or **Crews → Import…**) to inspect the full prompt in the preview modal, adjust the display name, handle, or missing runtime, and create a fresh role without touching existing ones. From the terminal, `runner role import <file>` creates the new role immediately (pass `--dry-run` to preview the plan without writing, `--handle` to choose a handle, or `--runtime` to reassign the runtime).

See [Build a crew](../guides/build-a-crew.md) for a complete coder/reviewer example and [CLI reference](../reference/cli.md#runner-role) for role commands.
