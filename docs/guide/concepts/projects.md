# Projects

A project gives a working directory a name and groups its chats and missions in the left sidebar. It saves you from choosing the same folder for every launch.

The left sidebar defaults to Projects. The list-filter button beside Search switches to Active, which gathers running chats and terminals, missions with live members, and work needing attention across projects; switching views preserves your project organization.

Create a project from the left sidebar and choose its directory. New chats and missions started in that project use its directory. You can still supply a different working directory when starting work.

**⌘N** / **Ctrl+N** and **New tab** start the launcher page with the recent tab’s project in an editable picker and that project’s folder, for chats, terminals and missions alike. While the page already shows, they use the tab the page opened from, or the most recently viewed tab if that tab is gone. A tab in Recents, or no tab, gives **No project**; the **+** beside Recents always starts with **No project**. The dashed row stays in Recents, without selecting or expanding the preselected project in the left sidebar. Remote computers use their own tabs and projects. **⇧⌘M** / **Ctrl+Shift+M** and starting from a crew start it with the active project. A project’s **+** shows that page locked to the project, expanding the project if it is collapsed: the picker is disabled, and a folder chosen with **Change** stays filed under the project. If that project is deleted while the page is open, the page goes back to **No project**, unlocked. While the launcher shows, a dashed **New tab** row marks it, under the project whose **+** opened it, otherwise in Recents. It stays there whatever the picker or **Change** then do, and what you start files under the project the picker shows. The row is not a saved tab: starting replaces it with the new tab’s row, and leaving the launcher removes it. A real empty pane inside a split has no project/folder control: its chat uses the tab’s project and a neighbouring session’s folder, and its × closes that pane.

Choosing a project always fills its folder, even when the current folder is inside it, such as a subfolder, a worktree or another project nested in it; use **Change** or **Checkout** afterwards to start somewhere inside. **No project** returns to your default folder: **Default working directory** in Settings, or your home folder when that is blank. On a remote computer, **No project** keeps the current folder. On a page that is not locked, choosing a folder inside another project follows the deepest matching project. A role with its own working directory uses it unless you explicitly choose a folder with **Change**. A mission's members start in the launcher's folder. After choosing a project or dismissing its menu with Esc, focus returns to the launcher’s search so ↑/↓ move through the rows.

The CLI can create the same association:

```sh
runner project create "My app" --path /absolute/path/to/my-app
runner chat start --runtime codex --project "My app"
runner mission start --crew "Pair coding" --project "My app" --title "README review" --goal "Review the README for accuracy."
```

On Windows, use an absolute Windows path such as `C:\Users\you\src\my-app`. Quote paths containing spaces.

## Directory and grouping

From a shell, a chat, terminal or mission started inside a registered project's directory—or in a linked Git worktree whose main checkout matches that project, including worktrees created outside the project folder—is associated with that project automatically (a worktree with its own registered project keeps that project instead). `--project` explicitly selects a project and its directory; `--cwd` supplies a launch directory instead. These two flags cannot be combined. The CLI's directory defaults to the shell's current directory, so check where you are before starting a mission.

A project is a directory association, not a sandbox or an isolated Git checkout. Several sessions can edit the same files. To work in an isolated worktree, pass `--worktree <branch>` (with optional `--base <ref>`) to `runner chat start` or `runner mission start`, or manage worktrees under `.worktrees/` with `runner worktree`. See [CLI reference](../reference/cli.md#runner-worktree) for worktree commands.

Moving an existing mission into another project changes its left sidebar grouping; it does not move repository files or change a running process's directory.

## Removing a project

Deleting a project archives its members; it does not delete the directory on disk. The CLI refuses deletion with running members unless `--force` is supplied. Stop and review the affected work before deleting the grouping.

See [CLI reference](../reference/cli.md#runner-project) for project commands.
