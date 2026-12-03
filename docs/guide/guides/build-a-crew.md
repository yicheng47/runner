# Build a crew

Create reusable roles, put them into a crew, and write a clear handoff between them. A coder and a reviewer are enough for a first team.

## Create the roles

Open **Roles** from the left sidebar switcher under **TEAM**, click **+** → **New role**, and create two roles. Choose an installed, signed-in agent for each. You can use one runtime for both or mix providers; each needs its own working installation.

| Role | Suggested instructions |
| --- | --- |
| Coder, handle `coder` | Implement the requested change, match local patterns, run relevant checks, and fix review findings. Stay within the goal. |
| Reviewer, handle `reviewer` | Read the brief and working-tree diff. Report must-fix defects with file and line references, or state that the review is clean. Do not edit files. |

If these handles already exist, use the saved roles or choose different handles. Keep task-specific requirements out of the role prompt so it also makes sense in a direct chat.

## Assemble the crew

1. Open **Crews** from the left sidebar switcher under **TEAM**, click **+** → **New crew**, and give it a name.
2. Add the coder and reviewer roles. Give their slots distinct handles.
3. Review the runtime, model and effort for each slot. Leave values inherited unless this crew needs an override. If you change the runtime, recheck model and effort for that runtime.
4. Add team conventions, for example:

   ```text
   The coder implements; the reviewer waits for a handoff. Before editing, the coder checks repository instructions and existing changes. The coder sends the reviewer a summary, changed files and checks run. The reviewer checks the working-tree diff without editing. Repeat until the review is clean. Leave all changes uncommitted unless the mission goal explicitly authorizes commits or a pull request. Ask the person if a decision changes scope.
   ```

Team conventions apply to every member in a mission. Role prompts describe responsibilities; conventions describe how those responsibilities fit together.

## Give the crew a goal

Start the mission with a specific outcome, the working directory, checks to run, and any permission to commit, push or publish. For example: “Add a regression test for the reported parsing bug, fix it, and have the reviewer verify both. Leave the changes uncommitted.”

Each mission shares one directory across its members. To isolate a run from your main checkout, select an existing Git worktree or choose **New worktree…** in the launcher’s **Checkout** control (or `--worktree` in the CLI) rather than setting up a worktree by hand; inside a shared checkout, still avoid assigning overlapping edits to several workers without a clear owner.

## Share or import a template

Export an existing crew to a `.crew.toml` file from its left sidebar row's right-click menu (**Export template…**), from the crew page `⋯` menu, or with `runner crew export <crew> -o team.crew.toml`. Exported files contain the crew's name, team conventions, slots, and referenced roles without local working directories, environment variables, custom commands, or IDs.

Import a downloaded or shared `.crew.toml` file from **Crews → + → Import template…** (or **Import…** in an empty Crews view; both support drag-and-drop and the file picker) to read every prompt and the team conventions in Source or Rendered view, switch any missing runtime to an installed agent, and confirm before anything is created. In the terminal, `runner crew import team.crew.toml` writes the crew and fresh roles immediately without overwriting existing roles; pass `--dry-run` first to inspect the plan without writing.

## Use the examples

### Starter pair-coding crew

Fresh installations no longer seed a crew blindly before any agent is installed. Instead, first-run **Setup** offers **Pair coding**, a two-role loop that pairs two distinct eligible runtimes when possible (preferring your default and signed-in agents) or falls back to one runtime for both slots. Switch either slot to another installed agent at any time in **Crews**, or reopen **Open setup** from **Settings → Agents** when no crews exist.

| Role | Responsibility | Template |
| --- | --- | --- |
| **@coder** | Creates the task branch, implements the change, runs checks, hands the diff to the reviewer and fixes findings. | [pair-coding.crew.toml](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml) |
| **@reviewer** | Reviews the working-tree diff and reports must-fix issues with file and line references, without editing code. | [pair-coding.crew.toml](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml) |

The team conventions in [pair-coding.crew.toml](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml) require a task branch and a clean review before committing. Changes stay uncommitted unless the mission goal explicitly authorizes Git actions; merging always requires the person's instruction.

### More crews

The repository includes curated `.crew.toml` templates grouped across Dev, Social Media, Video, and Gaming, each alongside a sample `goal.md`:

- **Dev**
  - [Neon Trio](https://github.com/yicheng47/runner/blob/main/examples/neon-trio/neon-trio.crew.toml) *(author's pick)*: Antigravity coder, Codex reviewer, and Codex live QA running a pipelined delivery loop.
  - [Claude Duo](https://github.com/yicheng47/runner/blob/main/examples/claude-duo/claude-duo.crew.toml): Claude Code implementer and Codex reviewer for fast two-agent delivery.
  - [Brainstorm Crew](https://github.com/yicheng47/runner/blob/main/examples/brainstorm-crew/brainstorm-crew.crew.toml): Antigravity, Claude Code, and Codex drafting independent plans and cross-validating into one converged spec.
  - [Review Panel](https://github.com/yicheng47/runner/blob/main/examples/review-panel/review-panel.crew.toml): a review lead plus two independent reviewers on Claude Code and Codex auditing the same diff in parallel.
  - [Pair coding](https://github.com/yicheng47/runner/blob/main/examples/pair-coding/pair-coding.crew.toml): minimal unpinned starter coder/reviewer loop.
- **Social Media**
  - [X Promotion Crew](https://github.com/yicheng47/runner/blob/main/examples/x-promotion/x-promotion.crew.toml): organizer, browser-only scout, and writer for finding relevant X discussions and drafting verified replies in your voice.
- **Video**
  - [Release Video Crew](https://github.com/yicheng47/runner/blob/main/examples/release-video/release-video.crew.toml): director, Remotion video editor, and contact-sheet visual QA reviewer for product release demos.
- **Gaming (Fun)**
  - [Tic-Tac-Toe](https://github.com/yicheng47/runner/blob/main/examples/tic-tac-toe/tic-tac-toe.crew.toml): two players sharing one role plus a neutral referee.

Download any `.crew.toml` file and import it from **Crews → + → Import template…**, or with `runner crew import <file>`. The example `goal.md` files are starting points to replace with your task. The links above show the current examples on `main`; use the repository's tag selector for examples matching an older release.

See [Your first mission](../getting-started/first-mission.md) to launch and follow the team.
