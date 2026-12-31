# Your first chat

Start a chat to work with one agent in its own native terminal, or split a tab to run several agents and shells side by side.

## Start a chat

1. After [installing and signing in to an agent](install.md), click **Start your first chat** at the end of **Setup**, or press **⌘N** / **Ctrl+N** anytime to open the launcher.
2. Check the **Project** and working folder (use **Change** to pick another directory, or **Checkout** inside a Git repository to pick or create a worktree). If Setup shows a **Sample prompt**, edit or clear it before choosing an agent—Runner submits any kept sample prompt automatically when the chat starts.
3. Type an agent or saved [role](../concepts/roles.md) name and press **Enter** (or click its row, or press **1–9** when the search field is empty). Agent rows use the CLI's own defaults; roles apply your saved runtime, model, effort, and instructions.
4. If you cleared the sample prompt or opened a blank tab, send a prompt in the terminal—for example: “List the top-level files in this folder and explain what each is for. Do not change any files.” Complete any provider sign-in or approval prompt directly in the terminal.
5. Rename the chat anytime by double-clicking its title or opening the **Title ▾** menu (**⌘I** / **Ctrl+Shift+I**).

## Stop, resume, and archive

- **Stop:** Click the **Stop chat** icon in the pane header or press **⇧⌘X** / **Ctrl+Shift+X**. The stopped chat stays in Runner so you can read its output or continue later.
- **Resume:** Click **Resume** on the stopped card (or press **⇧⌘R** / **Ctrl+Shift+R**) to continue the saved conversation when the runtime supports it.
- **Archive:** Click **×** (or choose **Archive** from the chat menu) to move the chat out of the sidebar into **Settings → Archived**. Archiving preserves the saved conversation; clicking **Restore** in **Settings → Archived** unarchives the chat and resumes it automatically so it returns to **Active** under your current sidebar filters.

See [Sessions](../concepts/sessions.md) for the full lifecycle of chats and shells.

## Split a tab

Press **⌘D** / **Ctrl+Shift+D** to split right, or **⇧⌘D** / **Alt+Shift+D** to split down. Each pane runs an independent agent or shell in the tab's project and folder. Use **⌘[** / **Ctrl+[** and **⌘]** / **Ctrl+]** to move between panes, and **⇧⌘↩** / **Ctrl+Shift+Enter** to maximize or restore the focused pane.

Splitting puts separate sessions side by side; it does not link their conversations. When you want agents to coordinate on one shared task, start a [mission](first-mission.md).

## Open a shell

Press **⌘T** / **Ctrl+Shift+T** to open a terminal pane in the current launcher or split folder—or a new terminal tab in your home folder. Use **Ctrl+C** to interrupt a command, and `exit` or **×** to close the pane. A shell's status dot in the sidebar shows when a command is actively running versus waiting at the prompt.

## Close and return later

Runner's background service (`runnerd`) owns every live session independently of the app window. In **Settings → General → When Runner quits**, choose **Ask**, **Keep running**, or **Stop sessions**. With **Keep running**, closing Runner leaves agents working in the background and reattaches automatically when you reopen the app. **Resume running agents on launch** recovers agents that were active before a planned stop or update without restarting chats you stopped by hand.

Next: [run your first mission](first-mission.md) with a crew.
