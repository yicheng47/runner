# How orchestration works

Runner coordinates multiple CLI coding agents without replacing their native terminals, slash commands, or accounts. Four simple building blocks let agents hand work off cleanly, stay idle while waiting, and run in parallel without stepping on each other's files.

![Runner orchestration architecture: runnerd, real PTYs, shared feed with inbox push, linked chat reports, and Git worktrees](https://runnersh.dev/diagrams/docs/orchestration-core-en.svg)

## 1. Real PTYs and the local `runnerd` daemon

Every chat, shell, and mission member runs inside a real terminal owned by Runner's local background service (`runnerd`). Agents keep their native terminal interfaces, credentials, MCP servers, skills, and conversation histories.

Because `runnerd` runs independently of the desktop window, your work survives closing the UI when **Keep running** is enabled, and the desktop app, the `runner` CLI, and paired remote devices all attach to the same live sessions.

## 2. Shared Feed and `[inbox]` push

Inside a mission, members coordinate through one append-only event log—the **Feed**—using three CLI commands:

- `runner msg post` sends a message to one or more `@handle` recipients (or broadcasts to the whole crew).
- `runner msg read` prints unread messages addressed to this member, plus a short digest of traffic between teammates, and marks its inbox read.
- `runner ask` posts a structured question card with choices directly to you in the Feed.

Runner watches the Feed and pushes an `[inbox]` notice straight into each recipient's terminal when new messages arrive. That makes coordination **push, not pull**: when a member finishes its part and waits on a teammate, it ends its turn instead of running a feed watcher, polling loop, or sleep timer. Runner wakes it automatically when the reply arrives.

## 3. Linked chat and `[runner]` reports

By default, when an agent inside a Runner chat starts a mission with `runner mission start` (without targeting another project via `--project` or passing `--no-report`), Runner links that mission under the originating chat in the left sidebar and reports status transitions back to it.

Rather than forcing the manager chat to poll the mission, Runner pushes a single `[runner]` line into the manager chat whenever the mission enters a state that needs attention:

- **Needs you** — a member posted a question (`runner ask`) or is waiting for terminal approval.
- **Failed** — a member crashed or its turn failed.
- **Interrupted** — Runner restarted while a member was mid-turn.
- **Settled** — every member has finished working and is idle with no pending questions.

Routine chatter and handoffs between mission members stay in the mission's Feed and never interrupt the manager chat.

## 4. Git worktree isolation

All members of a single mission share one working directory so a coder, reviewer, and QA agent can inspect and edit the same changes together.

When you run multiple missions at once—or want a crew isolated from your main checkout—choose **Checkout → New worktree…** in the launcher (or pass `--worktree <branch>` in the CLI). Runner creates a linked Git worktree under `.worktrees/` so each mission works on its own branch and files cleanly in parallel. When you archive a mission whose Runner-managed worktree is clean and empty, Runner offers to remove the folder while keeping the branch.

## What stays in your control

- **Live visibility:** Open any member's terminal tab to watch its commands in real time, or review edits in the right sidebar's **Changes** view.
- **Clear boundaries:** Role prompts define what each agent owns; team conventions and mission goals define whether commits, pushes, or pull requests are authorized.
- **Direct intervention:** Send a message to any member in the Feed, answer or dismiss question cards, or stop, resume, and restart individual slots without disrupting the rest of the team.

Next: see how these primitives combine in the six [orchestration patterns](patterns.md), or [build your own crew](../guides/build-a-crew.md).
