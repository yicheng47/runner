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

Search for a saved role in the chat launcher and click it or press Enter to start with its saved runtime, model, effort, speed and instructions. Agent rows start without a role and use the agent’s own configuration. A role’s **Chat** action starts it directly and updates the same per-computer recent list. Change saved role settings on its role page; chats start unnamed and can be renamed from the pane menu.

A [crew slot](crews.md) references a role and gives it an in-crew handle. The same role can fill several slots, each with a different handle. A slot can override the runtime, model, effort and Codex speed. Changing the runtime resets engine-specific settings to the new runtime's defaults before its overrides are applied.

Editing a role does not type instructions into an already-running terminal. Use a message for an immediate instruction, and review the launch settings when starting new work.

## How role instructions are delivered

Runner delivers a role's system prompt through each agent's native instruction channel where verified—Claude Code (`--append-system-prompt-file`), Codex (`-c developer_instructions=…`, preserving any existing Codex developer instructions), pi (`--append-system-prompt`), OpenCode v2 (`OPENCODE_CONFIG_CONTENT.instructions`), and Grok Build (`--rules`)—so direct role chats open quietly and wait for your first message, and instructions stay intact across `/compact`, resume, and fork. Antigravity CLI, Cursor, GitHub Copilot CLI, and TRAE CLI 2.0 deliver role instructions in the first turn instead.

Each chat and mission slot snapshots its effective instructions at launch. Resuming or forking keeps the original snapshot so editing a role template never rewrites past conversations; starting a new chat or restarting a mission slot picks up the updated role. See [Supported agents](../reference/supported-agents.md#launch-options) for flag conflicts and compatibility fallbacks.

## Templates

Export a standalone role to a `.role.toml` file from its row `⋯` menu, from the role page `⋯` menu, or with `runner role export <role>`. Exports include the role's handle, display name, runtime, model, effort, Codex speed, and system prompt, and exclude local working directories, environment variables, custom commands, arguments, and IDs.

Import a `.role.toml` file from **Roles → Import…** (or **Crews → Import…**) to inspect the full prompt in the preview modal, adjust the display name, handle, or missing runtime, and create a fresh role without touching existing ones. From the terminal, `runner role import <file>` creates the new role immediately (pass `--dry-run` to preview the plan without writing, `--handle` to choose a handle, or `--runtime` to reassign the runtime).

See [Build a crew](../guides/build-a-crew.md) for a complete coder/reviewer example and [CLI reference](../reference/cli.md#runner-role) for role commands.
