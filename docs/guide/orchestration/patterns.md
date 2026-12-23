# Orchestration patterns

Runner supports six practical ways to organize coding agents—from side-by-side solo chats to multi-mission swarms and headless CLI scripts. Pick the lightest pattern that fits the task.

![Six Runner orchestration patterns from solo chats to scripted CLI workflows](https://runnersh.dev/diagrams/docs/orchestration-patterns-en.svg)

## Choose a pattern

| Pattern | Best for | How agents coordinate | Starting point |
| --- | --- | --- | --- |
| 1. Solo & parallel chats | Independent tasks or hands-on exploration | None—separate panes side by side | **⌘N** / **⌘D** splits |
| 2. Peer crew loop | Features and bug fixes needing review or QA | Shared Feed + `[inbox]` handoffs | **Pair coding**, **Claude Duo**, **Neon Trio** |
| 3. Fan-out & converge | Architecture specs, multi-model code reviews | Parallel proposals + cross-critique in one Feed | **Brainstorm Crew**, **Review Panel** |
| 4. Manager / Hub-and-spoke | Driving one or many parallel workstreams from one chat | Linked missions + `[runner]` reports + worktrees | Agent chat running `runner mission start` |
| 5. Dynamic ad-hoc mission | Open-ended debugging or evolving scope | Start empty, add/remove roles on demand | **Empty mission** + `runner mission add-role` |
| 6. Scripted CLI | CI helpers, scheduled jobs, external orchestrators | Headless `mission start` + blocking `mission wait` | `runner mission start` + `runner mission wait` |

## 1. Solo and parallel chats

Start one agent in a tab (**⌘N** / **Ctrl+N**) when you want direct, back-and-forth control. Split the tab (**⌘D** / **Ctrl+Shift+D** right, **⇧⌘D** / **Alt+Shift+D** down) to keep a shell, a second agent, or a reference session visible beside it.

Use this pattern when tasks are small, exploratory, or completely independent—you do not need a crew or shared feed when you are steering each terminal yourself.

## 2. Peer crew loop

A peer crew pairs two or three focused roles in one mission and lets them iterate until checks pass:

- **Two-role loop (`@coder` + `@reviewer`):** `@coder` implements on a branch and hands off the diff or commit snapshot; `@reviewer` inspects without editing and sends back must-fix findings; they repeat until review is clean (**Pair coding**, **Claude Duo**).
- **Three-role pipeline (`@coder` + `@reviewer` + `@qa`):** Adds a dedicated QA role that runs live or end-to-end checks after code review passes (**Neon Trio**).

Every handoff runs over `runner msg post` and push `[inbox]` notifications—no agent polls while waiting for its teammate.

## 3. Fan-out and converge

When one model's blind spots matter—such as designing a tricky architecture or auditing a high-risk PR—put multiple agents on the same question in parallel inside one mission:

- **Brainstorm Crew:** Three models across providers inspect the codebase and write independent proposals before reading each other's output, cross-critique in Round 2, and converge on one verified spec plus open tradeoffs for you.
- **Review Panel:** A review lead assigns the same diff to two independent reviewers on different runtimes, then synthesizes their findings into one clean report.

## 4. Manager / Hub-and-spoke (Linked missions and Swarm)

Instead of supervising every mission yourself, designate one Runner chat as your **manager** (engineering manager, tech lead, or personal assistant). That chat delegates concrete tasks to child crews using `runner mission start --crew ... --title "..." --worktree <branch>`.

[![Watch a linked mission report back to the manager chat](https://runnersh.dev/videos/docs/mission-link-en.webp)](https://runnersh.dev/videos/docs/mission-link-en.mp4)

By default (unless `--project` targets another project or `--no-report` is set), Runner nests every child mission under the manager chat in the left sidebar and delivers one-line `[runner]` reports whenever a mission needs a decision, fails, gets interrupted, or settles. The manager chat reads the feed, summarizes what happened, forwards any pending questions to you, and answers only with your decision—without ever polling.

Scale the exact same mechanism into a **Swarm** by letting one manager chat launch several linked missions in parallel—each isolated in its own Git worktree under `.worktrees/`—and triage their `[runner]` reports as they arrive.

[![Watch a manager chat run multiple linked missions in parallel](https://runnersh.dev/videos/docs/swarm-en.webp)](https://runnersh.dev/videos/docs/swarm-en.mp4)

## 5. Dynamic ad-hoc mission

You do not need to pick a crew upfront to run a mission. Choose **Empty mission** in the launcher—or omit `--crew` in the CLI once at least one crew exists—then bring in saved roles one at a time as the work unfolds. For example, start with `coder` to investigate and implement a fix, then add `reviewer` once the fix is ready to audit:

```sh
mission=$(runner mission start --title "Investigate sync stall" --worktree fix/sync-stall -q)
runner mission add-role "$mission" coder --task "Reproduce the stall, implement the fix, and report checks."
# Later, after coder hands off the fix:
runner mission add-role "$mission" reviewer --task "Audit coder's diff before we commit."
```

You can also add or remove roles from the mission's right sidebar (**Sessions → Add role**).

## 6. Scripted CLI

Shell scripts, scheduled automations, and external orchestrators outside Runner can launch a mission and block cleanly on `runner mission wait` without polling or streaming verbose feed logs:

```sh
mission=$(runner mission start --crew "Pair coding" --title "Nightly link check" --worktree chore/links --goal-file brief.md -q)
runner mission wait "$mission" --json --timeout 30m
```

`runner mission wait` stays silent until a reportable transition occurs, prints one structured `mission show` snapshot, and exits with a dedicated status code (`0` Settled, `10` Needs you, `11` Failed, `12` Interrupted/stopped/archived, `13` timeout). See [Drive Runner from agents](../guides/drive-runner-from-agents.md) for the full CLI workflow.

## Browse ready-to-import crews

Explore ready-to-import `.crew.toml` templates for development, code review, brainstorming, content, and video workflows in the [Runner Crews gallery](https://runnersh.dev/crews/), or learn how to [build and share your own crew](../guides/build-a-crew.md).
