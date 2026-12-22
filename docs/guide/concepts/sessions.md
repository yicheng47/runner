# Sessions

A session is one agent or shell running in a real terminal. A direct chat has its own session; every live mission member has one too.

The runtime supplies its own terminal interface, authentication, commands and conversation history. Runner hosts the terminal, tracks its state and records the conversation identity needed to resume it. A [role](roles.md) is a template; a session is a particular run.

## Read the state

Working and idle indicators apply to agents and help you find active chats and mission members. Supported runtimes report those states through hooks; others use terminal activity as a baseline. An idle indicator is not proof that a task passed its checks. Some runtimes also report when they need an approval or answer; [Supported agents](../reference/supported-agents.md) lists the differences. Plain terminals do not show agent working spinners or unread indicators; instead, they reflect foreground activity through the running program’s title (explicit terminal title, the running command via zsh and bash shell integration, or the shell name when idle).

Stopped and crashed sessions have no running agent to receive input. Read the terminal and any error before choosing the next action.

Click a chat pane’s **Title ▾**—or press **⌘I** / **Ctrl+Shift+I**—to inspect the session’s metadata without giving up workspace width: role or runtime, model and effort, its **worktree** (branch, `from <base>` and path copy) or **cwd**, any non-default launch command, config, `session_key` with copy, and a collapsible scrollable **System prompt** for role chats. On Windows WSL2 sessions, the Info popover also displays **environment** (`WSL2 · <distro> (<user>)`), **host path**, and **linux cwd** (including over Remote Access).

From a shell or another agent, use `runner session start` (for role chats, runtime chats with optional `--prompt`/`--prompt-file`, or standalone `--shell` terminals), `runner session list` (`--live`, `--kind`, `--project`, `--mission`, `--tab`, `--search`, `--archived`), `runner session show`, `runner session capture <session>` to read a live local terminal's active screen and optional history without bringing the window forward or disturbing scrollback and selection, `runner session send` / `runner session send-key` for checked writes, and lifecycle commands (`stop`, `resume`, `restart`, `archive`, `unarchive`, `rename`, `pin`, `unpin`, `fork`)—even while Runner is closed with **Keep running**. See [Find and capture a live session](../guides/drive-runner-from-agents.md#find-and-capture-a-live-session).

## Open terminal links

Hover a URL or file path to highlight it, then ⌘-click or Ctrl-click on macOS, or Ctrl-click on Windows and Linux, to open it. Web URLs (`http://` and `https://`) open in your browser. Local `file://` URLs (plain text or terminal hyperlinks targeting this machine or `localhost`, such as `file:///C:/...` on Windows) and file paths—including Windows drive-letter paths (`C:\...` and `C:/...`), UNC paths (`\\server\share\...`), and `:line[:column]`, `(line,column)`, or `#Lline` suffixes—follow [Settings → General → File links](../guides/appearance.md#file-links): **Runner preview** (the default) opens local text, code, Markdown (up to 10 MB) and images in a tab in the right sidebar at that line, whether the file is inside or outside the Files root, while HTML opens in your default browser, other binary files open in their **Default app**, and text over 10 MB opens in **Editor**. Choosing **Editor**, turning off the right sidebar or Files, or clicking inside a remote session opens files in the chosen **Editor** instead; see [Read a file in the right sidebar](../guides/chats-and-windows.md#read-a-file-in-the-right-sidebar).

When a runtime wraps an underlined URL onto indented rows or a hyperlink inside a table cell, hovering any fragment highlights the complete link; modifier-clicking any fragment opens the same destination. Links remain usable after reopening the session.

## Images and pixel mouse

Local terminals display images emitted by programs that use the Kitty graphics protocol, such as `kitten icat` and `chafa`, including Unicode placeholders and animations. Images stay in scrollback when you switch tabs or move a chat between panes.

If you quit with **Keep running** and reopen Runner, the process and text history return, but earlier images are missing. This also happens when Runner has to rebuild the terminal view after a connection loss. Run the image command again or ask the program to redraw the full image. Your original image file stays on disk. Remote terminals show text only.

Terminals also report their pixel dimensions and pixel-accurate mouse coordinates (SGR-Pixels, mode 1016) to programs that request them, including pointer hover under any-event mouse tracking (mode 1003). Hold Shift to bypass program mouse reporting for local text selection and scrolling.

## Choose the right action

| Action | Effect |
| --- | --- |
| Stop | Ends the process and leaves the session available to resume |
| Resume | Continues a stopped agent's recorded conversation where supported |
| Restart a mission slot | Starts a fresh conversation for that member |
| Fork a chat | Creates another chat from the conversation, for runtimes that support forking |
| Archive a chat | Stops it and removes it from active chat lists; find it in Settings → Archived |

Archiving preserves the agent's saved conversation and history. Restore the chat in **Settings → Archived**, then resume it to continue that conversation in a fresh terminal.

Shells have no Stop, Resume or Restart controls. Interrupt commands with Ctrl+C. Closing a terminal or exiting its shell with any exit code closes the pane rather than archiving it. Terminal pane ×, the close shortcut, left sidebar terminal close and mission-drawer shell close act immediately without confirmation, locally and remotely, even while a command runs. Archiving a chat still asks for confirmation, and Archive all keeps its chat/terminal counts. Closing a window saves its layout and can leave its sessions running.

## Claude Code accounts

When several [Claude Code accounts](../guides/claude-accounts.md) are configured, new sessions and resumes use the active account. Running sessions keep their current account. A paused chat identifies the previous and active accounts; resuming continues its original transcript, and a fork saves a new conversation under the active account. Explicit `CLAUDE_CONFIG_DIR` environment pins take precedence.

## Quit, relaunch and recover

Runner's background service, `runnerd`, owns processes independently of the app window. **Settings → General → When Runner quits** offers **Ask**, **Keep running** and **Stop sessions**. Reopening after **Keep running** attaches to the live terminals.

If the processes were stopped for shutdown or an update, **Resume running agents on launch** controls their automatic recovery. Manually stopped chats stay stopped until you resume them. Terminal panes resume after a planned stop regardless of the agent-resume setting. Recovery depends on the agent's saved conversation identity and history; it cannot restore an unsaved conversation from terminal pixels alone.

If an agent exits while it resumes, Runner keeps its conversation and Resume tries it again. Runner starts a fresh conversation only when the runtime's saved conversation is gone. For Codex, if the recorded conversation is gone but the chat's original conversation is still on disk, Runner resumes the original instead.

If the daemon crashes, Runner reconnects and offers recovery for affected chats; shells without a planned launch-resume claim close their panes. On Windows, each WSL2 session pins its `(distro, user)` at creation so later changes to your default WSL distribution or **Settings → Agents** never affect existing sessions. Starting or resuming a WSL2 session when the distribution is stopped boots WSL2 on demand (`Starting WSL2 (<distro>)…`). If WSL2 is stopped externally (`wsl --shutdown` or `wsl --terminate`), Runner marks the session interrupted without replaying your last prompt so you can click **Resume** explicitly. Use **Settings → About → Open log folder** (**Reveal logs in Finder** on macOS) when a failure repeats. See [Troubleshooting](../guides/troubleshooting.md) for a missing conversation or a failed launch.
