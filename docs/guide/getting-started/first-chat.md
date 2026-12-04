# Your first chat

Start a chat to work with one agent in its own terminal. You can choose the agent directly or use a saved role with its own instructions and settings.

## Start and finish a small task

1. [Install and sign in to an agent](install.md), then finish **Setup** with **Start your first chat** (or **Skip setup**). **Start your first chat** creates the starter crew unless you opted out and opens the launcher with an editable **Sample prompt** for your current folder.
2. On later tabs, press **⌘N** / **Ctrl+N** to show the launcher page. A dashed **New tab** row marks it in the left sidebar; no tab is saved until you start.
3. Check the folder. On the default page it sits below **Search agents and roles**: choose a project or **No project**, and use **Change** to pick another folder. A split pane has no folder control: its chat uses the tab’s project and starts in a neighbouring session’s folder. A short split pane shows fewer visible rows and scrolls the rest; when even one row does not fit, only the search field stays visible.
4. Type an agent or role name, then press **Enter** or click its row. Past six entries the list scrolls inside the card, with **Terminal** and **Mission** pinned below; with the search empty, **1–9** start the first nine entries. Agent rows use the agent’s own configuration; roles use their saved settings. A role’s own directory takes precedence unless you used **Change**.
5. The chat starts immediately, without a form. If a **Sample prompt** is shown, Runner sends it automatically when you launch an agent or role chat (clearing × removes it before launch). While the agent prepares its first visible output, Runner shows a **Starting chat…** pill over the pane until the terminal paints (or for up to 10 seconds if nothing paints). Rename the chat when needed from the menu that opens when you click its name in the pane header, or double-click the name.
6. If you cleared the sample prompt or opened a blank tab, send a small prompt in the terminal such as: “List the top-level files in this folder and explain what each is for. Do not change any files.” Complete any sign-in or approval prompts in the agent's own terminal. Runner normally accepts folder trust for Claude Code, Codex, Copilot and Antigravity when starting them; other agents may ask you to trust the folder.
7. Wait for the agent's reply. Its terminal remains available for follow-up questions. When finished, click the **Stop chat** icon right after the status at the right of the pane’s header, or **⇧⌘X** / **Ctrl+Shift+X** with that session focused.

A stopped chat remains in Runner. Its centered **Chat stopped** card has a **Resume** button with the current shortcut; use × to archive. Short panes hide the badge and reason first so Resume stays reachable. The **Resume chat** icon beside its status, or **⇧⌘R** / **Ctrl+Shift+R**, continues its saved conversation when the runtime supports it, showing a **Resuming…** pill until visible output paints (or for up to 10 seconds if nothing paints). [Sessions](../concepts/sessions.md) explains the difference between stopping, resuming and closing.

## Add another pane

Press **⌘D** / **Ctrl+Shift+D** to split right, or **⇧⌘D** / **Alt+Shift+D** to split down. Use the launcher in the empty pane to search for and start another agent or role. Each pane holds a separate session; splitting does not copy the first agent's conversation or create a mission.

## Open a shell

Press **⌘T** / **Ctrl+Shift+T** to open a terminal tab in your home directory (under Recents). Split a chat pane first—or press it while a launcher is open—to place a shell in that tab or launcher's folder instead. Chat and terminal tabs have no terminal drawer; **⌥F12** / **Alt+F12** remains a mission-workspace shortcut. A terminal has no Stop or Restart: use Ctrl+C to interrupt a command, and × or `exit` to close its pane. From a chat tab, **New terminal** in the command palette fills an available empty pane or opens a terminal tab; in a mission workspace it adds a drawer shell. Unless the program running in a terminal reports its own status, the terminal's status dot in the left sidebar shows the shell's activity: Working while a command runs, including a program left open such as `vim` or `ssh`, and Idle at the prompt. zsh, and bash 4.4 or later, on macOS and Linux mark where each command starts and ends, so the dot changes as soon as a command does; other shells, including macOS's built-in bash 3.2, fish and every shell on Windows, show Working while the terminal prints output and Idle after two seconds without output.

## Close and return later

Runner's background service owns the sessions. In **Settings → General → When Runner quits**, choose whether to ask, keep sessions running, or stop them. With **Keep running**, reopening Runner reconnects to the live terminals. **Resume running agents on launch**, in the same pane, controls recovery of agents that were live when Runner stopped them; it does not automatically restart every chat you stopped manually.

For a team working together on one task, continue to [your first mission](first-mission.md).
