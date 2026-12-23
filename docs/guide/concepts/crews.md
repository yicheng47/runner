# Crews

A crew is a reusable team template made of named role slots and shared team conventions. Launching a crew creates a [mission](missions.md) with one real terminal per slot.

## Slots

Each slot references a saved [role](roles.md) and assigns a unique in-crew handle such as `coder` or `reviewer`. Members use these handles to address one another with `runner msg post`.

A crew needs at least one slot to launch. On the crew page, you can reorder slots and override an individual slot's runtime, model, effort, or Codex speed without editing the underlying role.

## Team conventions

Team conventions are shared workflow instructions delivered to every member of a mission—such as who edits, who reviews, how handoffs happen, what checks must pass, and whether Git commits or pushes are permitted. Conventions apply to missions only, not direct role chats.

## Portable templates

Export any crew to a `.crew.toml` file from its sidebar row menu, crew page `⋯` menu, or `runner crew export <crew>`. Exports carry the crew's name, team conventions, slots, and referenced roles while excluding local paths, environment variables, custom commands, and IDs.

Import a `.crew.toml` file from **Crews → + → Import template…** to inspect prompts and conventions and remap missing runtimes before creating anything, or run `runner crew import <file>` (`--dry-run` to preview, `--map-runtime <from>=<to>` to remap).

## Crew versus mission

A crew is the reusable starting blueprint; a [mission](missions.md) is a live run with its own goal, feed, and roster. Adding or removing a member during a mission never modifies the saved crew, and you can also start an **Empty mission** without a crew and add roles one by one.

Follow [Build a crew](../guides/build-a-crew.md) to create your first team, or browse templates at the [Runner Crews gallery](https://runnersh.dev/crews/).
