# Chats, tabs and windows

Arrange agents and shells into split tabs, browse files and Git diffs in the right sidebar, isolate branches with Git worktrees, and organize work across multiple windows.

[![Watch Files, Markdown preview, and Git diff review in the right sidebar](https://runnersh.dev/videos/docs/side-panel-en.webp)](https://runnersh.dev/videos/docs/side-panel-en.mp4)

## Know the three surfaces

| Surface | What it holds |
| --- | --- |
| **Window** | A real operating-system window (**⇧⌘N** / **Ctrl+Shift+N**) |
| **Tab** | A group of one or more panes, shown as one row in the left sidebar (**⌘N** / **Ctrl+N**) |
| **Pane** | One slot inside a tab holding a single chat or shell session |

Press **⌘N** / **Ctrl+N** to open the launcher, pick a project, folder, or Git **Checkout** (**Main checkout**, an existing worktree, or **New worktree…** under `.worktrees/`), and choose an agent, saved role, **Terminal**, or **Mission**. No tab is saved until you launch. Press **⌘T** / **Ctrl+Shift+T** to start a shell directly.

Each chat pane header shows its icon, title with a **Title ▾** menu (**⌘I** / **Ctrl+Shift+I** for session metadata, Rename, Fork, Pin, and Archive), active Claude account when multiple accounts exist, live status, **Stop** / **Resume**, split and maximize controls, and close (**×**). Double-click a chat title to rename it inline. Closing a terminal pane with **×**, **⌘W** / **Ctrl+Shift+W**, or shell `exit` closes it immediately without archiving.

## Browse files in the right sidebar

Toggle the right sidebar anytime with **⌘/** / **Ctrl+/** (or jump directly to **Files** with **⇧⌘E** / **Ctrl+Shift+E**, **Changes** with **⇧⌘G** / **Ctrl+Shift+G**, or **Sessions** inside a mission with **⇧⌘S** / **Ctrl+Shift+S**). Each tab and mission remembers its own right sidebar state, active tool, and open file tabs independently. On narrow windows, the right sidebar opens as an overlay sheet so your terminals do not reflow; click **Maximize** (**⇧⌘↩** / **Ctrl+Shift+Enter**) to expand the right sidebar across the whole tab and click again to restore.

The **Files** view displays the current checkout or folder as a live tree with Git status indicators (**M** modified, **A** added, **R** renamed, **U** untracked, **!** unmerged), dimmed gitignored entries, and an **All files | Changed** filter toggle. For a chat outside a project, pick any folder directly in the Files view.

Click the checkout name at the top of the tree to switch between the repository's main checkout and linked worktrees—showing each worktree's branch, status, and active sessions—or choose another folder. Right-click any item to **Copy path**, **Show files from here**, or reveal it in Finder / File Explorer / your file manager.

## Read a file in the right sidebar

Click any file in the tree—or press **⇧⌘O** / **Ctrl+Shift+O** to open the **Find files** picker—to open it in a pinned tab in the unified viewer beside the right rail. Press **⌃Tab** / **Ctrl+Tab** to switch open tabs and **⌘W** / **Ctrl+Shift+W** to close the active tab when the viewer has focus.

- **Code and text:** Read-only syntax-highlighted view with line numbers, in-file search (**⌘F** / **Ctrl+F** with case-sensitive and regex toggles), live reload on disk edits, and **⌘-click** / **Ctrl-click** on any line to open the file at that line in your editor. Use **⌘+** / **⌘−** (**Ctrl+=** / **Ctrl+−**) while focused in the viewer to adjust code text size.
- **Markdown:** Opens rendered by default (with copyable code blocks, tables, links, project images, and HTTPS images—plain `http://` and broken sources fall back to alt-text chips without blocking the page). Leading YAML front matter between `---` lines renders above the body as an ordered key/value table—or as an indented YAML block for nested fields—with all values shown as plain text. Flip **Rendered | Source** in the viewer subbar anytime to inspect the original Markdown and YAML.
- **Images and SVGs:** PNG, JPEG, GIF, WebP, BMP, and SVG files render inline with zoom and pan controls (SVGs include a **Rendered | Source** toggle). Large files (over 10 MB) and other binary files offer **Open in** / **Open in default app**.
- **Flip between code and diff:** Any open file with uncommitted changes shows a **Code | Diff** (or **Image | Diff**) toggle right in the viewer header so you can switch in place without losing scroll position.
- **Terminal file links:** **⌘-click** / **Ctrl-click** any local file path (including `:line` suffixes) in a terminal to open it directly at that line in the right sidebar under **Runner preview** (or in your external editor per [Settings → General → File links](appearance.md#file-links)).

## Review changes in the right sidebar

Open **Changes** (**⇧⌘G** / **Ctrl+Shift+G**) to inspect Git diffs beside the agent that made them. Changes shares the same checkout as **Files**, and when a repository has multiple worktrees you can switch checkouts right from the branch row and jump back with **Back to this chat's checkout** (or **this mission's**).

- **Comparison targets:** Choose **Uncommitted changes** (staged, unstaged, and untracked files against `HEAD`), **All changes** (branch commits from the merge base to `HEAD`), or any individual commit on the branch. Click the **Base** chip to change the base branch from **Auto** to any local or remote branch.
- **Preview vs. pinned tabs:** Single-clicking a changed file opens a preview diff tab in the unified viewer; double-clicking, clicking **Pin**, or flipping **Diff → Code** promotes it to a permanent tab.
- **Unified and Split views:** Switch between **Unified** and **Split** (side-by-side) diffs in the subbar. Changed images display Before and After previews that zoom and pan together; SVGs offer **Rendered | Source**.
- **Viewed tracking and keyboard review:** Check off files as **Viewed** (or press **Space** in the list) to track review progress—if a viewed file changes again, its indicator turns amber. Navigate with `↑`/`↓` or `j`/`k`, jump between hunks with `]`/`[`, and return focus to the list with **Esc**.

## Set up the right sidebar

Open **Settings → Right sidebar** to toggle the right sidebar on or off globally, enable or disable **Files** and **Changes** individually, and configure Files options: **File icons** (**Catppuccin**, **Material**, or **Minimal**), viewer **Font** and **Font size**, and whether Markdown files open **Rendered** or as **Source**.

## Split and navigate

Split a chat tab with **⌘D** / **Ctrl+Shift+D** (right) or **⇧⌘D** / **Alt+Shift+D** (down), then launch another agent, role, or shell in the new pane. Drag a pane's six-dot grip to rearrange panes, use the layout picker for presets, or maximize the focused pane with **⇧⌘↩** / **Ctrl+Shift+Enter**.

- **Move focus:** **⌘[** / **Ctrl+[** and **⌘]** / **Ctrl+]** cycle panes (or mission feed and member tabs); **⌘1–9** / **Ctrl+1–9** jumps to visible left sidebar rows; **⇧⌘[** / **⇧⌘]** (**Ctrl+Shift+[** / **Ctrl+Shift+]**) moves through recently viewed pages.
- **Drag files into prompts:** Drag files from Finder or File Explorer onto any terminal pane to insert their quoted paths at the prompt without executing them.
- **Clipboard integration:** Terminal programs such as Neovim, Helix, or tmux can copy to your clipboard via OSC 52 from the active pane.

## Find in a terminal

Press **⌘F** / **Ctrl+Shift+F** inside any terminal to search its output and scrollback without resizing the pane. Matches highlight as you type with case-sensitive (**Aa**) and regex (**.\***) toggles. Step through matches with **Enter** / **⌘G** (**F3**) and **⇧Enter** / **⇧⌘G** (**Shift+F3**), and press **Esc** to close the bar and return to your scroll position. Full-screen programs using the alternate screen search the visible screen only.

## Organize the left sidebar

Use the left sidebar view switcher (or **⌘.** / **Ctrl+.**) to switch between **Projects**, **Active**, and **All Hosts** (shown whenever at least one remote computer is paired), or jump to **Crews** and **Roles** under **TEAM**:

- **Projects view:** Groups tabs and missions under **PINNED**, **PROJECTS**, and **RECENTS**. Tabs running in linked Git worktrees display their branch below the title, and archiving the last session in a clean Runner-created `.worktrees/` folder offers to delete the folder while keeping the branch.
- **Active view:** Gathers active work across projects under **PINNED**, **ROLES** (grouping direct chats by saved role), **Sessions**, and **Missions**, with a **Status** filter (**Running**, **Attention**, **Stopped**). Customize view order and sections in **Settings → Left sidebar**.
- **All Hosts view:** Lists running and attention-needing sessions from **This computer** and every online paired computer in one collapsible sidebar with inline connection dots, a launcher **Host** picker for starting chats or missions on any online computer, an optional cross-host **Pinned section**, and a **Hosts** filter in **Settings → Left sidebar**. Clicking a remote row opens that host's session in the workspace without leaving **All Hosts**; choosing **Projects**, **Active**, or pressing **⌘.** / **Ctrl+.** from **All Hosts** always returns the window to **This computer**, while single-host remote windows scope the top-left switcher and **⌘.** / **Ctrl+.** to **Projects** and **Active** only.
- **Usage footer:** Shows live weekly usage for enabled **Codex** (including remaining credits), **Claude Code**, and **Antigravity CLI** agents; click the strip for details or configure badges and near-limit alerts in **Settings → Usage** and **Settings → Notifications**.
- **Command palette:** Press **⌘K** / **Ctrl+Shift+K** to search chats, terminals, missions, roles, and crews, or **⇧⌘P** / **Ctrl+Shift+P** for root commands including **Switch theme…** (with live preview) and **Settings…**. Press **⌘S** / **Ctrl+B** to toggle the left sidebar.

## Missions under the chat that started them

By default, a mission started by an agent inside a Runner chat (without targeting another project via `--project`) nests beneath that chat in both **Projects** and **Active**, with live status icons (working, needs you, failed, interrupted, settled). Collapse a chat's chevron to fold its linked missions into a compact summary row.

Unless linked with `--no-report`, Runner delivers one short `[runner]` report into the chat once idle whenever a linked mission enters **Needs you**, **Failed**, **Interrupted**, or **Settled**. If an unsent draft holds delivery, the pane shows **Report waiting** so you can send or clear the draft, or click **Deliver now** (any unsent draft may be sent with the report). See [Start from a Runner chat](drive-runner-from-agents.md#start-from-a-runner-chat).

You can also link or unlink missions manually by dragging a mission onto an agent chat (or dragging it out to unlink), or from the mission menu's **Link to chat** / **Unlink from `<chat>`** actions. Archiving a chat with active linked missions asks to archive those missions together—unlink a mission first if you want to keep it running.

## Use another window

Press **⇧⌘N** / **Ctrl+Shift+N** to open another window. Only one window owns a terminal's keyboard input and PTY size at a time; if you open a local or remote chat, split tab, or mission already active in another window, the second window renders a live read-only mirror with an inline control bar (**Controlled in another window · Read-only**) offering **Focus window** and **Take control**. Merely focusing the second window never steals control; you can still scroll, select and copy text, open links, and search inside the mirror, click **Focus window** to jump to the owning window, or click **Take control** (or press **Enter**) to move control of the whole tab or mission here. Closing, hiding, or navigating away from the owning window automatically promotes the surviving window.

Close a window with **⇧⌘W** / **Alt+F4** to save its layout without quitting Runner while other windows or macOS remain open. Quitting Runner (**⌘Q** on macOS, or closing the last window on Windows and Linux) follows **Settings → General → When Runner quits**. Configure desktop alerts for chats, missions, and usage limits in **Settings → Notifications**; clicking a notification jumps straight to the chat or mission that needs you.

See [Keyboard shortcuts](../reference/keyboard-shortcuts.md) for all defaults and customization.

## Work on another computer

Click the **Computers** button in the left sidebar footer (or press **⇧⌘H** / **Ctrl+Shift+H**) to switch a window between **All Hosts** (when paired and enabled), **This computer**, and any paired remote computer. Returning to **All Hosts** from a single-host remote window keeps your open remote tab or mission live, and the **Computers** footer button tints with link quality only in single-host remote windows while staying calm and untinted in **All Hosts**. Chats, splits, shells, saved-crew missions, worktrees, and sidebar organization work just like local windows, while **Empty mission**, Settings, Archived, Files, and Changes remain on the host. See [Remote control](remote-access.md) and [Pair a computer or phone](../remote-control/pairing.md).

## Background tasks

Agent CLI installs and updates run in the background without blocking your workspace. A bottom-right status pill tracks active tasks and turns amber if an installer appears to be waiting for input. Click the pill to inspect progress, **Show output**, **Answer** a prompt, **Retry** a failure, or **Reinstall** if a cancelled update left a broken executable. Running sessions keep their current CLI version until restarted.
