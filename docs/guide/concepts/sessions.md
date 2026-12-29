# Sessions

A session is one coding agent or shell running inside a real terminal. Each direct chat has its own session, and every live mission member has one too.

The agent CLI supplies its own terminal interface, sign-in, slash commands, and conversation history; Runner hosts the terminal, tracks its state, and records the conversation ID needed to resume it. A [role](roles.md) is a reusable template; a session is a live run.

## State and metadata

Agent sessions report **Working**, **Idle**, **Needs you** (approval or question), and **Error** states through native status signals or terminal activity—see [Supported agents](../reference/supported-agents.md) for per-runtime details. An idle indicator means the turn finished, not that checks passed. Plain shell terminals display the foreground program's title instead of agent status indicators.

Click a chat pane's **Title ▾**—or press **⌘I** / **Ctrl+Shift+I**—to open its Info popover: runtime, model, effort, worktree or working directory, active Claude account (when applicable), `session_key`, and (for role chats) the role's system prompt. On Windows WSL2 sessions, Info also shows the Linux distribution, host path, and Linux working directory.

From a shell or another agent, use `runner session` (`start`, `list`, `show`, `capture`, `send`, `send-key`, `stop`, `resume`, `restart`, `archive`, `unarchive`, `rename`, `pin`, `unpin`, `fork`). Outside a mission, add `--node <node>` to target a paired remote computer for `start`, `list`, `show`, `stop`, `resume`, `restart`, `archive`, `rename`, `pin`, `unpin`, and `fork` (archived discovery, `unarchive`, and terminal I/O remain local). See [Find and capture a live session](../guides/drive-runner-from-agents.md#find-and-capture-a-live-session) and [Operate paired remote nodes](../guides/drive-runner-from-agents.md#operate-paired-remote-nodes).

## Terminal links and images

Hover any URL or file path and **⌘-click** / **Ctrl-click** to open it: web URLs open in your browser, and local file paths (including `:line`, `(line,col)`, and `#Lline` suffixes) open under **Runner preview** (the default)—in a peer **Files** pane from live local chats and terminals, or in the right sidebar inside a mission—or in your chosen external editor, configurable in [Settings → General → File links](../guides/appearance.md#file-links).

Local terminals display inline images from programs using the Kitty graphics protocol (such as `kitten icat`, `chafa`, or Codex prompt previews), including animations, and support pixel-accurate mouse reporting. When a program captures the mouse, hold **Shift** and drag to select text or use **Shift+Wheel** to scroll through the terminal's history. Between a compatible host and desktop viewer, remote terminals automatically display static inline image previews (such as Codex photo previews and direct Kitty images) in the cells the program chooses without animations; mobile apps and older hosts or clients stay text-only, and inline images do not persist across fresh snapshots or reattaching after quitting the host.

## Lifecycle actions

| Action | Effect |
| --- | --- |
| **Stop** | Ends the process and keeps the session ready to resume |
| **Resume** | Continues a stopped agent's saved conversation where supported |
| **Restart** (mission slot) | Starts a fresh conversation for that mission member |
| **Fork** | Creates a new chat from the conversation (on supported runtimes) |
| **Archive** | Stops the chat and moves it to **Settings → Archived** (preserving history) |

Shells have no Stop, Resume, or Restart controls—interrupt commands with **Ctrl+C**, and exit the shell or click **×** to close the pane immediately without archiving.

## Multiple accounts, quit, and recovery

When several [Claude Code accounts](../guides/claude-accounts.md) are configured, new chats, resumes, and forks use the active account while already-running sessions keep their original account (explicit `CLAUDE_CONFIG_DIR` pins take precedence).

Runner's background service (`runnerd`) owns processes independently of the app window. In **Settings → General → When Runner quits**, choose **Ask**, **Keep running**, or **Stop sessions**. After a planned shutdown or update, **Resume running agents on launch** automatically recovers agents that were active when Runner stopped without restarting chats you stopped manually. On Windows, each WSL2 session pins its `(distro, user)` at creation and boots WSL2 on demand when started or resumed. See [Troubleshooting](../guides/troubleshooting.md) if a launch or resume fails.
