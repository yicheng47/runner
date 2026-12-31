# Build a crew

Create reusable roles, arrange them into a crew with clear handoff conventions, and export or import `.crew.toml` templates. A coder and a reviewer are enough for a first team.

## Create the roles

Open **Roles** from the left sidebar switcher under **TEAM**, click **+** → **New role**, and create the roles your workflow needs. Pick any installed, signed-in agent for each role—you can reuse one runtime or mix providers.

| Role | Suggested instructions |
| --- | --- |
| Coder (`coder`) | Implement the requested change, match local patterns, run relevant checks, and fix review findings. Stay within the goal. |
| Reviewer (`reviewer`) | Read the brief and working-tree diff. Report must-fix defects with file and line references, or state that the review is clean. Do not edit files. |

Keep task-specific details out of role prompts so each role stays reusable across direct chats and multiple crews.

## Assemble the crew

1. Open **Crews** from the left sidebar switcher under **TEAM**, click **+** → **New crew**, and give it a name.
2. Add slots for each role and give every slot a distinct handle (such as `coder` and `reviewer`). One role can fill multiple slots under different handles.
3. Leave each slot's runtime, model, and effort inherited from its role unless this crew needs a specific override. When overriding a model, type part of its name or ID to filter the runtime's suggestions, or enter a custom model ID.
4. Write shared **Team conventions** that define how members hand work off and what actions require approval, for example:

   ```text
   The coder implements; the reviewer waits for a handoff. Before editing, the coder checks repository instructions and existing changes. The coder sends the reviewer a summary, changed files and checks run. The reviewer checks the working-tree diff without editing. Repeat until the review is clean. Leave all changes uncommitted unless the mission goal explicitly authorizes commits or a pull request. Ask the person if a decision changes scope.
   ```

Role prompts define **who does what**; team conventions define **how the team coordinates** in a mission (conventions are not applied in direct role chats).

## Give the crew a goal

State the concrete deliverable, required checks, and whether Git writes (commit, push, PR) are authorized. For example: “Add a regression test for the reported parsing bug, fix it, and have the reviewer verify both. Leave changes uncommitted.”

All members of one mission share one directory. To isolate a run from your main checkout, choose **Checkout → New worktree…** in the launcher (or pass `--worktree <branch>` in the CLI). Inside a shared checkout, avoid assigning overlapping edits to two members without a clear owner.

## Share or import a template

Export any crew to a portable `.crew.toml` file from its sidebar row menu (**Export template…**), its crew page `⋯` menu, or the CLI:

```sh
runner crew export "Pair coding" -o team.crew.toml
runner crew import team.crew.toml --dry-run
runner crew import team.crew.toml
```

Exports include the crew's name, team conventions, slots, and referenced roles while stripping local directories, environment variables, custom commands, and IDs.

In the app, open **Crews → + → Import template…** (drag-and-drop or file picker) to inspect every role prompt and team convention, remap any missing runtime to an installed agent, and confirm before creating anything. Importing always creates fresh roles and never overwrites existing ones. Standalone roles export and import the same way as `.role.toml` files.

## Curated examples

Browse and download ready-to-import templates on the [Runner Crews gallery](https://runnersh.dev/crews/) or directly from `examples/` on `main` (each directory includes a `.crew.toml` and a sample `goal.md`):

- **Dev**
  - [Pair coding](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml): minimal coder/reviewer loop (also offered during first-run Setup).
  - [Neon Trio](https://github.com/yicheng47/runner/blob/main/examples/neon-trio/neon-trio.crew.toml) *(author's pick)*: Antigravity coder, Codex reviewer, and Codex live QA running a pipelined delivery loop.
  - [Claude Duo](https://github.com/yicheng47/runner/blob/main/examples/claude-duo/claude-duo.crew.toml): Claude Code implementer paired with a Codex reviewer for fast two-agent delivery.
  - [Brainstorm Crew](https://github.com/yicheng47/runner/blob/main/examples/brainstorm-crew/brainstorm-crew.crew.toml): Antigravity, Claude Code, and Codex drafting independent specs and cross-validating into one converged plan.
  - [Review Panel](https://github.com/yicheng47/runner/blob/main/examples/review-panel/review-panel.crew.toml): review lead plus two independent reviewers on Claude Code and Codex auditing the same diff in parallel.
- **Social Media**
  - [X Promotion Crew](https://github.com/yicheng47/runner/blob/main/examples/x-promotion/x-promotion.crew.toml): organizer, browser scout, and writer finding relevant discussions and drafting verified replies in your voice.
- **Video**
  - [Release Video Crew](https://github.com/yicheng47/runner/blob/main/examples/release-video/release-video.crew.toml): director, Remotion video editor, and visual QA reviewer for product release demos.
- **Gaming (Fun)**
  - [Tic-Tac-Toe](https://github.com/yicheng47/runner/blob/main/examples/tic-tac-toe/tic-tac-toe.crew.toml): two players sharing one role plus a neutral referee.

Next: see all six [orchestration patterns](../orchestration/patterns.md), or launch your crew in [Your first mission](../getting-started/first-mission.md).
