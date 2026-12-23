# Your first mission

Run the **Pair coding** starter crew on a small task: `@coder` implements the change, `@reviewer` inspects the diff, and their handoffs appear in one shared feed.

![Crew template versus live mission with member terminals and shared feed](https://runnersh.dev/diagrams/docs/crew-vs-mission-en.svg)

## Prepare the crew and folder

First-run **Setup** offers to create **Pair coding** (`@coder` and `@reviewer`), pairing two different detected agents when available or using one agent for both slots. Open **Crews** in the left sidebar anytime to inspect or edit it, or see [Build a crew](../guides/build-a-crew.md) to create your own.

Pick a small repository or disposable folder for your first run. Inside a Git repository, use the launcher's **Checkout** selector to stay on **Main checkout**, pick an existing worktree, or choose **New worktree…** to isolate the mission in a linked worktree under `.worktrees/`. Every member inside the mission shares that chosen directory.

> [!WARNING]
> Mission agents run with broad permissions (Bypass mode on supported runtimes; trusted workspace on pi) so they can edit files and run commands without interactive approval prompts. Pick a folder and goal you are comfortable letting the crew modify.

## Start the mission

1. Press **⇧⌘M** / **Ctrl+Shift+M** (or choose **Mission** in the launcher, or click **Start mission** on a crew page).
2. Select **Pair coding**.
3. Enter a concrete goal—for example:

   ```text
   Create a short PROJECT-TOUR.md explaining the top-level folders in this repository. Inspect the files before writing. The reviewer should check every claim against the repository and send corrections to the coder. Make no code changes, commits, pushes or pull requests. Leave the final diff for me to inspect.
   ```

   Use **⇧Enter** / **Shift+Enter** for line breaks.

4. Confirm the **Project**, folder, and **Checkout** below the goal.
5. Press **Enter** or click **Start mission**.

Runner starts one real terminal per slot and delivers the goal, each role's instructions, and the crew's team conventions. `@coder` starts working; `@reviewer` waits until `@coder` hands off the diff.

## Follow and steer the crew

- **Feed and terminals:** Watch handoffs, status updates, and questions in the **Feed**. Open any member tab to inspect its live terminal directly; press **⌘[** / **Ctrl+[** and **⌘]** / **Ctrl+]** to cycle between the feed and open member tabs.
- **Message the crew:** Use the composer at the bottom of the feed to give new instructions. Start with `@` to pick one or more recipients (addressed messages wake only those members), or leave recipients empty to broadcast to everyone.
- **Answer questions:** When a member calls `runner ask`, choose an option directly on its question card in the feed (or click **Dismiss** in the card header if the question is no longer relevant; **Reopen** restores it).
- **Review the diff:** Open **Changes** (**⇧⌘G** / **Ctrl+Shift+G**) in the right sidebar to inspect the crew's edits without leaving the mission.

A “done” message does not stop the agent processes—inspect the diff and reported checks yourself before closing out.

## Stop and archive

Click **Stop** when finished (or stop/resume an individual slot from **Sessions**). **Resume** continues stopped conversations; **Restart** on a slot starts a fresh conversation with current role settings.

Archive the mission to remove it from active lists. If archiving empties a Runner-created `.worktrees/` folder, the confirmation dialog offers to delete the clean folder while keeping its branch. Restore archived missions anytime from **Settings → Archived**. The CLI equivalents are:

```sh
runner mission list
runner mission stop <mission-id>
runner mission archive <mission-id>
```

Stopping or archiving a mission never reverts changes in your repository.

Next: learn [how orchestration works](../orchestration/how-it-works.md) and explore all six [orchestration patterns](../orchestration/patterns.md).
