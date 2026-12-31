# Chats, tabs and windows

Arrange agents, shells, and peer Files panes into split tabs, inspect files and Git diffs right beside an agent, isolate branches with Git worktrees, and organize work across multiple windows.

[![Watch Files, Markdown preview, and Git diff review in the right sidebar](https://runnersh.dev/videos/docs/side-panel-en.webp)](https://runnersh.dev/videos/docs/side-panel-en.mp4)

## Know the three surfaces

| Surface | What it holds |
| --- | --- |
| **Window** | A real operating-system window (**⇧⌘N** / **Ctrl+Shift+N**) |
| **Tab** | A group of one or more panes, shown as one row in the left sidebar (**⌘N** / **Ctrl+N**) |
| **Pane** | One slot inside a tab holding a chat session, shell session, or peer **Files** pane |

Press **⌘N** / **Ctrl+N** to open the launcher, pick a project, folder, or Git **Checkout** (**Main checkout**, an existing worktree, or **New worktree…** under `.worktrees/`), and choose an agent or saved role, or pick **Terminal**, **Files** (or **Changes**), or **Mission** from the bottom footer strip (typing an exact tool name promotes it into the ranked list; **Files** is disabled while drafting a **New worktree…** until you launch). No tab is saved until you launch. Press **⌘T** / **Ctrl+Shift+T** to start a shell directly (from an occupied **Files** pane it opens a new terminal tab in **Recents** at your home directory).

Each chat pane header shows its icon, title with a **Title ▾** menu (**⌘I** / **Ctrl+Shift+I** for session metadata, Rename, Fork, Pin, and Archive), active Claude account when multiple accounts exist, live status, **Stop** / **Resume**, split (**Files** / **Changes**, **Split Right**, **Split Down**, and **Terminal**), maximize controls, and close (**×**). Double-click a chat title to rename it inline—a chat shows whichever name was set last (from Runner or the agent, such as `/rename` in Codex, Claude Code, or Antigravity CLI, or `/name` in pi), while stopping and resuming keeps your manual Runner name until a genuinely new topic arrives (and clearing the Runner name falls back to the agent’s title). Closing a terminal pane with **×**, **⌘W** / **Ctrl+Shift+W**, or shell `exit` closes it immediately without archiving.

You can keep typing in another pane while Runner saves a local tab’s layout. If a change is already in progress in that tab, even in another window, Runner asks you to try the next split, move or close again. If the save fails, the previous layout stays available, including open documents in a hidden **Files** pane.

## Browse files

In live local chat and terminal tabs, **Files** and **Changes** open as a peer pane in the tab layout—so you can drag its grip to rearrange it, resize its gutter, maximize it (**⇧⌘↩** / **Ctrl+Shift+Enter**), or open a standalone **Files** tab from the launcher. Open or focus a review pane from the **Split** menu, the launcher footer, or **⇧⌘E** / **Ctrl+Shift+E** (**Show Files**) and **⇧⌘G** / **Ctrl+Shift+G** (**Show Changes**); use **Toggle Files pane** in the command palette to hide an open Files pane with its tabs intact or restore it to its last view. On the first quiet moment in a focused live local chat or terminal with **Files** enabled and room to split, Runner highlights the **Split** button with a one-time **Split → Files** tip that stays out of terminal input, dismisses on **×**, outside clicks, typing, or eight seconds of unhovered visibility, and never repeats once shown or after you open a peer **Files** pane another way. A tab can hold multiple **Files** panes for the same checkout—split a pane and pick **Files** / **Changes**, use **Split → Files** / **Changes** from an existing **Files** pane, or switch a pane's checkout picker—to compare files or keep **Changes** beside a file, while tab-level shortcuts (**⇧⌘E**, **⇧⌘G**, **⇧⌘O**), terminal file links, and **Toggle Files pane** in the command palette target the most recently focused matching **Files** pane (hiding and restoring one pane at a time). Closing the last session beside one or more **Files** panes preserves them as a standalone tab in **Projects** or **Recents** (with **Pin / Unpin** and **Close**). Missions keep their docked right sidebar rail (**◫**, **⇧⌘S** / **Ctrl+Shift+S** for **Sessions**, and **⌘/** / **Ctrl+/** to toggle), opening as an overlay sheet in narrow windows; archived chats keep the docked right sidebar rail (**◫** and **⌘/** / **Ctrl+/**) for **Files** and **Changes**.

The **Files** view displays the selected checkout or folder as a live tree with Git status indicators (**M** modified, **A** added, **R** renamed, **U** untracked, **!** unmerged), dimmed gitignored entries, and an **All files | Changed** filter toggle. On wide **Files** panes, the navigator stays on the right at its width with an independent draggable divider (leaving sibling **Files** panes unchanged while saving that width as the default for newly opened panes) and an empty preview prompt on the left until you open a file (and again once you close the last document, restoring the navigator if hidden) so opening a file never shifts the tree. When a **Files** pane is too narrow for both columns, it switches cleanly to a single column and shows a toggle to step back to the navigator; in **Changes**, choosing **Split** diff inside a narrow peer pane maximizes the pane automatically and **Restore** returns to the split layout.

Click the checkout name at the top of the tree to switch between the repository's main checkout and linked worktrees—showing each worktree's branch, status, and active sessions—or choose another folder. Right-click any item to **Copy path**, **Show files from here** (which scopes the tree with a **Show whole checkout** reset), or reveal it in Finder / File Explorer / your file manager.

## Read a file

Click a file in the tree or press **⇧⌘O** / **Ctrl+Shift+O** and choose a result in **Find files** to open it in a pinned tab. If the file tree is hidden, the picker opens over the document. The tree stays hidden when you choose a file or press **Esc**. Press **⌃Tab** / **Ctrl+Tab** to switch open tabs and **⌘W** / **Ctrl+Shift+W** to close the active document tab first (or close the **Files** pane once no document tabs remain; clicking **×** always closes the pane).

- **Code and text:** Read-only syntax-highlighted view with line numbers, in-file search (**⌘F** / **Ctrl+F** with case-sensitive and regex toggles), live reload on disk edits, and **⌘-click** / **Ctrl-click** on any line to open the file at that line in your editor. Use **⌘+** / **⌘−** (**Ctrl+=** / **Ctrl+−**) while focused in the viewer to adjust code text size.
- **Markdown:** Opens rendered by default (with copyable code blocks, tables, links, project images, and HTTPS images—plain `http://` and broken sources fall back to alt-text chips without blocking the page). Leading YAML front matter between `---` lines renders above the body as an ordered key/value table—or as an indented YAML block for nested fields—with all values shown as plain text. Flip **Rendered | Source** in the viewer subbar anytime to inspect the original Markdown and YAML.
- **Images and SVGs:** PNG, JPEG, GIF, WebP, BMP, and SVG files render inline with zoom and pan controls (SVGs include a **Rendered | Source** toggle). Large files (over 10 MB) and other binary files offer **Open in** / **Open in default app**.
- **Flip between code and diff:** Any open file with uncommitted changes shows a **Code | Diff** (or **Image | Diff**) toggle right in the viewer header so you can switch in place without losing scroll position.
- **Terminal file links:** **⌘-click** / **Ctrl-click** any local file path (including `:line` suffixes) in a terminal to open it directly at that line in a peer **Files** pane on live local tabs (or in the right sidebar inside a mission) under **Runner preview**, or in your external editor per [Settings → General → File links](appearance.md#file-links); if the current tab is too narrow to split or is a passive mirror window, Runner opens or reuses a standalone **Files** tab without resizing the source tab. Wrapped file paths and separate location suffixes such as `:42` on the next row link across lines, while a completed `:line` or `:line:column` suffix stays separate from digits printed on the following line. On live local tabs (including standalone fallback tabs), opening the first document from a terminal file link hides the explorer by default so the file fills the pane; reveal or hide the explorer with the tree toggle (or choose **Files** in tight layouts), subsequent links while documents are open keep your current visibility, and closing the last document restores the explorer.

## Review changes

Open **Changes** (**⇧⌘G** / **Ctrl+Shift+G**, via **Split → Files** and the **Changes** switch, or via **Split → Changes** when **File tree** is disabled) to inspect Git diffs beside the agent that made them. **Changes** shares the same checkout as **Files** inside that pane or mission rail, and when a repository has multiple worktrees you can switch checkouts right from the branch row (with **Back to this mission's checkout** available inside missions).

- **Comparison targets:** Choose **Uncommitted changes** (staged, unstaged, and untracked files against `HEAD`), **All changes** (branch commits from the merge base to `HEAD`), or any individual commit on the branch. Click the **Base** chip to change the base branch from **Auto** to any local or remote branch.
- **Preview vs. pinned tabs:** Single-clicking a changed file opens a preview diff tab in the unified viewer; double-clicking, clicking **Pin**, or flipping **Diff → Code** promotes it to a permanent tab.
- **Unified and Split views:** Switch between **Unified** and **Split** (side-by-side) diffs in the subbar. Addition and deletion highlights stop at the content edge so the vertical scrollbar lane stays clear even in short diffs. Changed images display Before and After previews that zoom and pan together; SVGs offer **Rendered | Source**.
- **Viewed tracking and keyboard review:** Check off files as **Viewed** (or press **Space** in the list) to track review progress—if a viewed file changes again, its indicator turns amber. Navigate with `↑`/`↓` or `j`/`k`, jump between hunks with `]`/`[`, and return focus to the list with **Esc**.

## Set up Files, Changes and the right sidebar

Open **Settings → Panes → Files** to turn **Enable Files** off or on (remembering your previous active views and custom viewer settings across restarts while keeping Mission **Sessions** available), enable or disable **File tree** and **Changes** independently for peer **Files** panes, archived chats and mission rails, and configure **File icons** (**Catppuccin**, **Material**, or **Minimal**), viewer **Font** (for code, diffs and Markdown code blocks) and **Font size**, whether Markdown files open **Rendered** or as **Source**, and **Diff layout** (**Unified** or **Split**, shared with the diff toolbar; narrow panes use Unified unless maximized).

## Split and navigate

Split a chat tab with **⌘D** / **Ctrl+Shift+D** (right), **⇧⌘D** / **Alt+Shift+D** (down), or the header's **Split** menu (which also opens **Files** / **Changes** or a new **Terminal**), then launch another agent, role, shell, or **Files** pane in the new slot. Drag any pane's six-dot grip to rearrange panes, use the layout picker for presets, or maximize the focused pane with **⇧⌘↩** / **Ctrl+Shift+Enter**.

- **Move focus:** **⌘[** / **Ctrl+[** and **⌘]** / **Ctrl+]** cycle panes (or mission feed and member tabs); **⌘1–9** / **Ctrl+1–9** jumps to visible left sidebar rows; **⇧⌘[** / **⇧⌘]** (**Ctrl+Shift+[** / **Ctrl+Shift+]**) moves through recently viewed pages.
- **Drag files into prompts:** Drag files from Finder or File Explorer onto any terminal pane to insert their quoted paths at the prompt without executing them.
- **Clipboard integration:** Terminal programs such as Neovim, Helix, or tmux can copy to your clipboard via OSC 52 from the active pane.

## Find in a terminal

Press **⌘F** / **Ctrl+Shift+F** inside any terminal to search its output and scrollback without resizing the pane. Matches highlight as you type with case-sensitive (**Aa**) and regex (**.\***) toggles. Step through matches with **Enter** / **⌘G** (**F3**) and **⇧Enter** / **⇧⌘G** (**Shift+F3**), and press **Esc** to close the bar and return to your scroll position. Full-screen programs using the alternate screen search the visible screen only.

## Organize the left sidebar

Scroll the left sidebar to reveal its scrollbar. It hides shortly after you stop scrolling, even if the pointer stays over a row. Hover over the scrollbar or drag it to keep it visible.

Use the left sidebar view switcher (or **⌘.** / **Ctrl+.**) to switch between **Projects**, **Active**, and **All Hosts** (shown whenever at least one remote computer is paired), or jump to **Crews** and **Roles** under **TEAM**:

- **Projects view:** Groups tabs and missions under **PINNED**, **PROJECTS**, and **RECENTS**. Tabs running in linked Git worktrees display their branch below the title, and archiving the last session in a clean Runner-created `.worktrees/` folder offers to delete the folder while keeping the branch.
- **Active view:** Gathers active work across projects under **PINNED**, **ROLES** (grouping direct chats by saved role), **Sessions**, and **Missions**, with a **Status** filter (**Running**, **Attention**, **Stopped**). Customize view order and sections in **Settings → Left sidebar**.
- **All Hosts view:** Lists running and attention-needing sessions from **This computer** and every online paired computer in one collapsible sidebar with inline connection dots, a launcher **Host** picker for starting chats or missions on any online computer, an optional cross-host **Pinned section**, and a **Hosts** filter in **Settings → Left sidebar**. Clicking a remote row opens that host's session in the workspace without leaving **All Hosts**, and right-clicking an eligible remote chat row (or opening **⋯**) offers **Archive** / **Archive all** against that row's host using the same single-host capabilities and confirmation rules without switching away from the focused workspace; choosing **Projects**, **Active**, or pressing **⌘.** / **Ctrl+.** from **All Hosts** always returns the window to **This computer**, while single-host remote windows scope the top-left switcher and **⌘.** / **Ctrl+.** to **Projects** and **Active** only.
- **Usage footer:** Shows live weekly usage for enabled **Codex** (including remaining credits), **Claude Code**, and **Antigravity CLI** agents; click the strip for details or configure badges and near-limit alerts in **Settings → Usage** and **Settings → Notifications**.
- **Command palette:** Press **⌘K** / **Ctrl+Shift+K** to search chats, terminals, missions, roles, and crews, or **⇧⌘P** / **Ctrl+Shift+P** for root commands including **Switch theme…** (with live preview) and **Settings…**. Press **⌘S** / **Ctrl+B** to toggle the left sidebar.

## Missions under the chat that started them

By default, a mission started by an agent inside a Runner chat (without targeting another project via `--project`) nests beneath that chat in both **Projects** and **Active**, with live status icons (working, needs you, failed, interrupted, settled). Collapse a chat's chevron to fold its linked missions into a compact summary row.

Unless linked with `--no-report`, Runner delivers one short `[runner]` report into the chat once idle whenever a linked mission enters **Needs you**, **Failed**, **Interrupted**, or **Settled**. If an unsent draft holds delivery, the pane shows **Report waiting** so you can send or clear the draft, or click **Deliver now** (any unsent draft may be sent with the report). See [Start from a Runner chat](drive-runner-from-agents.md#start-from-a-runner-chat).

You can also link or unlink missions manually by dragging a mission onto an agent chat (or dragging it out to unlink), or from the mission menu's **Link to chat** / **Unlink from `<chat>`** actions. Archiving a chat with active linked missions asks to archive those missions together—unlink a mission first if you want to keep it running.

## Use another window

Press **⇧⌘N** / **Ctrl+Shift+N** to open another window. Only one window owns a terminal's keyboard input and PTY size at a time; if you open a local or remote chat, split tab, or mission already active in another window, the second window renders a live read-only mirror with an inline control bar (**Controlled in another window · Read-only**) offering **Focus window** and **Take control**. Merely focusing the second window never steals control; you can still scroll, select and copy text, open links, and search inside the mirror, click **Focus window** to jump to the owning window, or click **Take control** (or press **Enter**) to move control of the whole tab or mission here. Closing, hiding, or navigating away from the owning window automatically promotes the surviving window. Each window keeps its own independent text selection: **Take control** does not trigger an extra resize when both panes match, and selections in both windows survive fixed-grid handoff, row-only resizes, and column reflow whenever the tracked text and geometry remain intact, clearing cleanly when clipping, block wrapping, scrollback eviction, or an unmappable synchronized-output drag would otherwise produce stale or shifted text.

Close a window with **⇧⌘W** / **Alt+F4** to save its layout without quitting Runner while other windows or macOS remain open. Quitting Runner (**⌘Q** on macOS, or closing the last window on Windows and Linux) follows **Settings → General → When Runner quits**. Configure desktop alerts for chats, missions, and usage limits in **Settings → Notifications**; clicking a notification jumps straight to the chat or mission that needs you.

See [Keyboard shortcuts](../reference/keyboard-shortcuts.md) for all defaults and customization.

## Work on another computer

Click the **Computers** button in the left sidebar footer (or press **⇧⌘H** / **Ctrl+Shift+H**) to switch a window between **All Hosts** (when paired and enabled), **This computer**, and any paired remote computer. Returning to **All Hosts** from a single-host remote window keeps your open remote tab or mission live, and the **Computers** footer button tints with link quality only in single-host remote windows while staying calm and untinted in **All Hosts**. Chats, splits, shells, saved-crew missions, worktrees, and sidebar organization work just like local windows, while **Empty mission**, Settings, Archived, **Files**, and **Changes** remain on the host (remote chat and terminal tabs have no right sidebar, standalone Files tabs stay local, and mixed tabs containing a host-only Files pane lock remote layout edits). See [Remote control](remote-access.md) and [Pair a computer or phone](../remote-control/pairing.md).

## Background tasks

Agent CLI installs and updates run in the background without blocking your workspace. A bottom-right status pill tracks active tasks and turns amber if an installer appears to be waiting for input. Click the pill to inspect progress, **Show output**, **Answer** a prompt, **Retry** a failure, or **Reinstall** if a cancelled update left a broken executable. Running sessions keep their current CLI version until restarted.
