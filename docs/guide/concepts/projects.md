# Projects

A project groups related chats and missions in the left sidebar, with an optional default working directory. Bind a project to a repository folder when you work there often, or leave its directory blank to group a topic, research thread, or multi-repo effort.

## Create and organize projects

The left sidebar defaults to **Projects** (**PINNED**, **PROJECTS**, and **RECENTS**); switch to **Active** (**⌘.** / **Ctrl+.**) to view running sessions, role groups, and work needing attention across all projects without losing your project grouping.

Click **+** beside **PROJECTS**—or run **New project** in the command palette (**⇧⌘P** / **Ctrl+Shift+P**)—to add a project inline. Give it a name, and optionally click **Browse** to bind a folder (on a remote computer, **Browse** opens the remote folder browser). Right-click or click **⋯** on any project and choose **Edit project** to update its name or directory later.

Starting a chat or mission from a project's **+** locks it to that project; opening the launcher with **⌘N** / **Ctrl+N** lets you switch or filter projects anytime. Choosing a bound project fills its directory, while you can still pick another subfolder or Git worktree with **Change** and **Checkout**.

Manage projects from the CLI as well:

```sh
runner project create "Research"
runner project create "My app" --path /absolute/path/to/my-app
runner project update "Research" --path /absolute/path/to/research
runner project update "Research" --clear-path
runner session start --runtime codex --project "My app"
runner mission start --crew "Pair coding" --project "My app" --title "README review" --goal "Review the README for accuracy."
```

On Windows, use an absolute Windows path such as `C:\Users\you\src\my-app` and quote paths with spaces.

## Directory matching and worktrees

From a Runner chat, `runner mission start` without `--project` inherits that chat's project (or Recents) and links the mission to the chat. From a shell or for `runner session start`, launches inside a bound project's directory—or inside a linked Git worktree of that repository—associate with that project automatically. Combine `--project` and `--cwd` when you want to file work under a project while launching in a different directory.

A project is a sidebar grouping, not an isolated sandbox—multiple sessions in the same folder can edit the same files. Pass `--worktree <branch>` (or use **Checkout → New worktree…** in the launcher) when you want an isolated Git worktree under `.worktrees/`. Moving a chat or mission between projects changes only its sidebar grouping and never moves files on disk.

## Remove a project

Deleting an empty project removes it immediately. Deleting a project that contains chats or missions asks whether to **Keep in Recents** (the default—moves its tabs and linked missions to **RECENTS** without stopping running sessions) or **Archive tabs** (stops and archives every item inside it). Deleting a project never touches files on disk. In the CLI, pass `--keep-members` to `runner project delete <project>` to move items to Recents.

See [CLI reference](../reference/cli.md#runner-project) for all project commands.
