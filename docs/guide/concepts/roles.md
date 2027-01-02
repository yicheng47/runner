# Roles

A role is a reusable agent configuration—runtime, model, effort, and system prompt—that you can start as a direct chat or place into one or more crews.

## What a role stores

| Setting | Purpose |
| --- | --- |
| Name and handle | Readable label and unique identifier such as `coder` |
| Agent runtime | The CLI to run, such as Claude Code, Codex, Antigravity CLI, or pi |
| Model, effort, and speed | Optional overrides supported by that runtime (otherwise its defaults apply) |
| System prompt | The role's responsibilities and working style |
| Working directory | Optional default folder when a launch does not supply one |
| Command and environment | Optional custom executable, arguments, or environment variables |

Create and edit roles under **Roles** in the left sidebar switcher (**TEAM**). Keep task-specific requests in your chat prompt or mission goal so each role stays reusable.

In the **Model** field, open the menu to browse the selected runtime's catalog or type part of a model's name or ID to filter suggestions; you can also keep a custom model ID or leave it blank to use the runtime's default.

## Roles in chats and crews

Pick a saved role in the launcher to start a chat with its runtime, model, and instructions. On **Claude Code**, **pi**, **OpenCode v2**, and **oh-my-pi**, Runner passes the system prompt through the CLI's native instruction channel so the chat starts cleanly and keeps its role across compaction; other runtimes receive the role brief in the first turn.

To start a role chat in a specific repository, choose a [project](projects.md) with a default folder in the launcher or click **+** beside that project. Its folder takes precedence over the role’s saved working directory. If the launcher preselects a project and you leave it unchanged, the role’s saved directory still applies. Use **Change** or **Checkout** to override the folder for this chat.

A [crew slot](crews.md) references a role and assigns an in-crew handle. One role can fill multiple slots under different handles, and each slot can override the runtime, model, effort, or Codex speed.

Editing a role never changes already-running, resumed, or forked sessions, because every session snapshots its instructions at launch. New chats, new missions, and explicit mission slot **Restarts** pick up the updated role.

## Roles in the sidebar

In the **Projects** sidebar view, direct role chats appear alongside your other tabs under **PINNED**, their project, or **RECENTS** with their role avatar.

In the **Active** sidebar view, **Roles section** is off by default, so direct role chats appear alongside your other tabs in **PINNED** or **SESSIONS** with their role avatar. Turn **Roles section** on in **Settings → Left sidebar** to group direct role chats—and split tabs whose non-archived direct role chats all belong to one saved role—under **ROLES** across projects so you can jump straight to a role's active conversations or click **+** on the role header to start a new chat in that role. Split tabs keep the split icon while grouped; adding a chat for a second saved role moves the tab to **SESSIONS** (or **PINNED** if individually pinned), and removing the second role returns it to its role group.

## Portable templates

Export any role to a `.role.toml` file from its row `⋯` menu, its detail page, or `runner role export <role>`, and import `.role.toml` files from **Roles → Import…** or `runner role import <file>` (pass `--dry-run` to preview). Exports exclude local working directories, environment variables, custom commands, and IDs.

See [Build a crew](../guides/build-a-crew.md) and [CLI reference](../reference/cli.md#runner-role).
