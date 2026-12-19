# Crews

A crew is a reusable team of roles arranged into named slots, with shared team conventions. Starting a crew creates a mission with a terminal for each slot.

The **Crews** sidebar view filters and loads crews in batches of 10 by default. It automatically loads more batches whenever the footer is already visible or within the bottom scroll threshold—including in tall windows where the first batch fits without scrolling—until the list fills past the threshold or finishes loading, and shows an idle **Load more · X of Y** row as a click fallback while longer lists stay paged.

## Slots

Each slot selects a role and gives it a handle, such as `coder` or `reviewer`. These handles are the names members use when sending messages. They must be unique within the crew, even when two slots use the same saved role.

A launchable crew has at least one slot. Every member receives the mission goal; role prompts and team conventions say who acts first and how members hand work over.

The crew page lets you reorder slots and override an individual slot's agent, model, effort or Codex speed. Inherited values come from the role, subject to the selected runtime's capabilities.

## Team conventions

Team conventions are shared instructions appended for every member in a mission. Use them to establish who edits, who reviews, when to hand work over, what checks are required, and whether commits or other external actions are permitted. They do not apply when the role starts a direct chat.

For example, the default pair asks the coder to implement on a feature branch, the reviewer to inspect the working-tree diff, and both to repeat until review is clean. The default conventions leave changes uncommitted unless the goal explicitly authorizes Git actions.

## Templates

Export any local crew to a portable `.crew.toml` file from its row `⋯` menu, from the crew page `⋯` menu, or with `runner crew export <crew>`. Exports carry the crew's name, team conventions, slots, and referenced roles (runtime, model, effort, Codex speed, and system prompt) while excluding local paths, environment variables, custom commands, and IDs.

Import a `.crew.toml` file from **Crews → Import…** (drag-and-drop or file picker) to preview every slot, read each system prompt and the team conventions in Source or Rendered view, and reassign missing runtimes before creating anything. From the terminal, `runner crew import <file>` creates the crew and fresh roles immediately (auto-suffixing colliding role handles with `-2`, `-3`, …); pass `--dry-run` to inspect the plan without writing or `--map-runtime <from>=<to>` to reassign runtimes (resetting model and effort to defaults).

## Crew versus mission

The crew is the reusable starting configuration. The [mission](missions.md) owns the live work, goal, feed and membership. Adding or removing a member from a mission does not edit the saved crew. A mission can also start as an **Empty mission**, then receive members one at a time.

Follow [Build a crew](../guides/build-a-crew.md) to make your own team.
