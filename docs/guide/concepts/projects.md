# Projects

A project groups chats and missions in the left sidebar, with an optional default working directory. Bind a project to a folder when you work in one repository repeatedly, or leave the directory blank to organize a topic, research thread, or multi-repo effort like a folder.

The left sidebar defaults to Projects. The list-filter button beside Search switches to Active, which gathers running chats and terminals, missions with live members, and work needing attention across projects; switching views preserves your project organization.

Click **+** beside **PROJECTS** in the left sidebar—or run **New project** from the command palette (**⇧⌘P** / **Ctrl+Shift+P**)—to add a project inline at the end of the **PROJECTS** list. Type a name and press **Enter** to create a project with no default directory, or click **Browse** (or press **Tab** then **Space**) to attach a directory; picking a folder while the name is blank fills the folder name automatically, and **×** clears it back to optional. On a remote computer, **Browse** opens the remote folder picker. Right-click or click **⋯** on any project and choose **Edit project** to update its name or default directory in place; bound projects also show their path at the top of the **⋯** menu and in their row tooltip. New chats and missions started in a bound project use its directory, and you can still supply a different working directory when starting work.

**⌘N** / **Ctrl+N** and **New tab** start the launcher page with the recent tab’s project in an editable, searchable project picker and that project’s folder (or its most recent tab’s folder for a project with no default directory), for chats, terminals and missions alike. While the page already shows, they use the tab the page opened from, or the most recently viewed tab if that tab is gone. A tab in Recents, or no tab, gives **No project**; the **+** beside Recents always starts with **No project**. The dashed row stays in Recents, without selecting or expanding the preselected project in the left sidebar. Remote computers use their own tabs and projects. **⇧⌘M** / **Ctrl+Shift+M** and starting from a crew start it with the active project. A project’s **+** shows that page locked to the project, expanding the project if it is collapsed: the picker is disabled, and a folder chosen with **Change** stays filed under the project. When you click **+** on a project with no default directory, the launcher seeds its working directory from the most recently active or created tab inside that project, falling back to **Default working directory** in Settings and then your home folder (on a remote computer, keeping the remote default or current folder). If that project is deleted while the page is open, the page goes back to **No project**, unlocked. While the launcher shows, a dashed **New tab** row marks it, under the project whose **+** opened it, otherwise in Recents. It stays there whatever the picker or **Change** then do, and what you start files under the project the picker shows. The row is not a saved tab: starting replaces it with the new tab’s row, and leaving the launcher removes it. A real empty pane inside a split has no project/folder control: its chat uses the tab’s project and a neighbouring session’s folder, and its × closes that pane.

Opening the launcher’s project picker focuses its **Filter projects…** search box so you can narrow by project name or bound path with **↑**/**↓**, select with **Enter**, or close with **Esc**; projects without a directory display **No default directory**, and **No project** hides once you start typing unless matched. Choosing a bound project always fills its folder, even when the current folder is inside it, such as a subfolder, a worktree or another project nested in it; use **Change** or **Checkout** afterwards to start somewhere inside. Choosing a project with no default directory keeps the launcher’s current working directory unchanged. **No project** returns to your default folder: **Default working directory** in Settings, or your home folder when that is blank. On a remote computer, **No project** keeps the current folder. On a page that is not locked, choosing a folder inside a bound project follows the deepest matching bound project (projects with no default directory are skipped). A role with its own working directory uses it unless you explicitly choose a folder with **Change**. A mission's members start in the launcher's folder. After choosing a project or dismissing its menu with Esc, focus returns to the launcher’s search so ↑/↓ move through the rows.

The CLI can create bound or unbound projects and update them later:

```sh
runner project create "Research"
runner project create "My app" --path /absolute/path/to/my-app
runner project update "Research" --path /absolute/path/to/research
runner project update "Research" --clear-path
runner chat start --runtime codex --project "My app"
runner mission start --crew "Pair coding" --project "My app" --title "README review" --goal "Review the README for accuracy."
```

On Windows, use an absolute Windows path such as `C:\Users\you\src\my-app`. Quote paths containing spaces.

## Directory and grouping

From a shell, a chat, terminal or mission started inside a bound project's directory—or in a linked Git worktree whose main checkout matches that project, including worktrees created outside the project folder—is associated with that project automatically (a worktree with its own registered project keeps that project instead; projects without a default directory never match automatically). `--project` explicitly selects a project and its directory, or files under an unbound project using the shell's current directory; `--cwd` supplies a launch directory instead. These two flags cannot be combined. The CLI's directory defaults to the shell's current directory, so check where you are before starting a mission. Worktree commands (`runner worktree create` and `runner worktree list`) require a directory, so targeting an unbound project with `--project` returns an error suggesting `--cwd`.

A project is a directory association, not a sandbox or an isolated Git checkout. Several sessions can edit the same files. To work in an isolated worktree, pass `--worktree <branch>` (with optional `--base <ref>`) to `runner chat start` or `runner mission start`, or manage worktrees under `.worktrees/` with `runner worktree`. See [CLI reference](../reference/cli.md#runner-worktree) for worktree commands.

Moving an existing mission into another project changes its left sidebar grouping; it does not move repository files or change a running process's directory.

## Removing a project

Deleting an empty project removes it immediately without a confirmation dialog. Deleting a non-empty project opens a confirmation dialog offering **Keep in Recents** (the default action, which removes only the project container and moves its tabs, pins, and linked chat-mission groups to **RECENTS** without stopping running sessions) or **Archive tabs** (which stops and archives every chat and mission inside it). Neither option ever touches directories on disk. In the CLI, `runner project delete <project> --keep-members` moves members to Recents without stopping running work; without `--keep-members`, deletion archives members and refuses running sessions unless `--force` is supplied.

See [CLI reference](../reference/cli.md#runner-project) for project commands.
