# Remote control

Control Runner on your Mac, Windows, or Linux computers from another desktop or from your phone. Direct connections over your local network or Tailscale work without a Runner account, and every route is encrypted end to end.

![Remote control route priority: LAN, Tailscale, and Runner Relay, all end-to-end encrypted](https://runnersh.dev/diagrams/docs/remote-routes-en.svg)

## Three connection routes

Use the switches under **Settings → Remote access → Allow connections to this computer** to turn **Local network** and **Tailscale** on or off independently, or click **Sign in** on **Runner relay**. With all three off, nothing on this computer can be reached remotely and **Pair a device** stays unavailable until at least one route is listening or signed in and active. While a direct route is listening, click **Listening** on its tile to open the details menu to copy addresses or change the shared direct port.

| Route | Account required | Best for | Notes |
| --- | --- | --- | --- |
| **Local network (LAN)** | No | Same Wi-Fi or Ethernet | Fast, direct connection on private network interfaces |
| **Tailscale** | No | Across networks on your tailnet | Uses your existing Tailscale or Headscale client (MagicDNS or IP) |
| **Runner relay** | Yes | Cloud discovery, fallback, and iPhone push alerts | Invite-only private beta (currently mainland China only) |

By default, Runner prefers **Local network → Tailscale → Runner relay** and upgrades automatically when a higher-priority configured route becomes available without interrupting open terminals. Drag **Route order** in **Settings → Remote access** to change the global order, or open any paired computer's page to customize its route order, test addresses, or toggle individual routes.

To request a Runner Relay beta invite, join the [Runner Discord](https://discord.gg/6BrfZdHKNf) or the WeChat group from the [README Community section](https://github.com/yicheng47/runner#community).

## Switch computers

Click the **Computers** icon in the left sidebar footer—or press **⇧⌘H** / **Ctrl+Shift+H** (**Switch computer**)—to switch symmetrically between **All Hosts** (shown at the top whenever at least one remote computer is paired and **All Hosts** is enabled in **Settings → Left sidebar**), **This computer**, online paired computers, and offline computers. Press **Return** to switch the current window, or **⇧Return** (**Shift+Enter**) on a reachable computer to open it in a new window. Selecting **All Hosts** from a single-host remote window returns to **All Hosts** in one click while keeping your open remote tab or mission live in the workspace. Each window chooses independently.

A green dot on a remote computer's row (and on the **Computers** footer button) means a session or mission there needs your input or approval; in **All Hosts**, those dots are suppressed for computers already included in the **All Hosts** sidebar and appear only if an excluded reachable computer needs attention. A single-host remote window tints the **Computers** footer button with its link quality, scopes the top-left view switcher and **⌘.** / **Ctrl+.** to that computer's **Projects** and **Active** views (omitting **All Hosts**), and shows that computer's own projects, tabs, missions, weekly usage, and terminal palette while keeping your own font and local Settings.

You can also open paired computers from **Runner for iOS** ([TestFlight](https://testflight.apple.com/join/CRdfZzmS)) or **Runner for Android** ([APK](https://github.com/yicheng47/runner-android/releases/latest)).

## Supervise every host in All Hosts

Once at least one remote computer is paired, **All Hosts** appears in the local left sidebar view switcher (and **⌘.** / **Ctrl+.** cycle) as well as at the top of the **Computers** popup and **⇧⌘H** / **Ctrl+Shift+H**. It groups **This computer** first, online paired computers next, and unreachable computers collapsed at the bottom—omitting paired phones and computers whose outgoing routes are **Turned off**.

- **Switch sessions without switching windows:** Click any local or remote row to open that tab or mission in the main workspace while the left sidebar stays on **All Hosts**. Numbered sidebar shortcuts (**⌘1**–**⌘9** / **Ctrl+1**–**Ctrl+9**) follow the same visible **All Hosts** rows as clicking—including filtered rows and the focused pane of an idle remote split unless another pane needs attention. Remote panes prefix the host name in the pane header, reuse the read-only control bar when another device owns control, and mirror that host's weekly usage in the footer while keeping the **Computers** button calm and untinted so single-host remote windows remain unmistakable at a glance. In **All Hosts**, the **Computers** popup and **⇧⌘H** / **Ctrl+Shift+H** check **All Hosts**, tag the focused pane's host as **Viewing**, display live route and latency for every followed peer, and keep **Open in another window** and **···** available on remote peers. Choosing **Projects** or **Active** (or pressing **⌘.** / **Ctrl+.**) from **All Hosts** always returns the window to **This computer**, while choosing a remote computer from **Computers** or **⇧⌘H** / **Ctrl+Shift+H** focuses that host in a single-host remote window.
- **Start tabs on any host:** Click the top **+** button or press **⌘N** / **Ctrl+N** to open a new tab targeting the currently viewed pane's host (falling back to **This computer**), then use the trailing **Host** chip inside the launcher's Search or Goal header—or `Tab` into it—to switch to any online paired computer while reloading its projects, roles, and crews (and keeping any typed mission goal draft). You can also right-click any online host header and choose **New tab on `<host>`**.
- **Archive remote chats in place:** Right-click any eligible remote chat row (including pinned rows) or open its **⋯** menu to choose **Archive** (or **Archive all** for split tabs) directly from **All Hosts** without switching workspaces. It targets the row's computer, honors that host's capabilities, linked missions, drawer shells, and clean worktree prompts just like the single-host sidebar, and keeps **All Hosts** selected.
- **Host menu & customization:** Right-click any paired host header to **Switch window to `<host>`**, **Open in new window**, jump to **Routes & settings…**, or **Hide from All Hosts**. Configure which hosts appear (**Hosts** dropdown), enable the optional cross-host **Pinned section**, or adjust the **Status** filter in **Settings → Left sidebar → All Hosts**.

## Take and return terminal control

Terminal control applies to an entire tab—including all panes in a split tab—or an entire mission, including all running member terminals and drawer shells. While another device controls a terminal, every passive viewer continues streaming live output at full opacity behind a slim inline control bar (**Controlled on {device} · Read-only**) so two devices never send competing input or resize commands. Mission **Feed** stays unlocked and usable even while a remote device controls mission terminals.

- Click **Take control** (or press **Enter** while a passive pane has focus) to move control of the whole tab or mission to the current window and refit every pane to its measured size. While passive, you can still scroll, select and copy text, open file or URL links, and use **Find in terminal** (**⌘F** / **Ctrl+Shift+F**).
- When the controlling terminal's grid differs from a passive pane's size, Runner frames the exact active grid cleanly—pinning smaller grids with a subtle inner border and diagonal hatch over unused margin space, and softening wider or taller grids with a smooth edge fade and hidden-column or hidden-row count.
- When the remote viewer leaves or disconnects, Runner preserves the remote grid briefly so fast reconnects resume seamlessly; switching to the tab, clicking a pane, bringing the host window forward, or clicking **Fit here** automatically reclaims and refits the whole tab or mission on the host desktop.
- While a remote connection is reconnecting, paused, or offline, cached panes remain visible at full opacity with an **Offline** control bar and **Take control** disabled until the connection recovers.
- When multiple remote panes or tabs are active over a slow link, Runner automatically prioritizes the focused terminal pane ahead of other visible splits and pauses live terminal output on hidden background tabs (while keeping controller leases, exit status, and shell titles up to date), catching up seamlessly when you switch back—no setting is required.

Terminal images stay on the host computer; remote terminals display text only.

## Paste images and files into remote terminals

Paste screenshots (**⌘V** on macOS, **Ctrl+V** on Windows and Linux, or **Edit → Paste**), paste copied files, or drag local files onto any interactive remote terminal—including direct chats, split panes, mission member terminals, and drawer shells. Runner uploads the files over the encrypted remote channel to the host, leaves the host clipboard untouched, and pastes the quoted host paths in order as one paste (translating paths for WSL2 sessions on Windows hosts) without pressing Enter for you.

- **Limits:** Up to 8 items per paste or drop, 10 MiB per file, and 32 MiB per batch. Clipboard images are encoded as PNG and regular files keep their original bytes; invalid images, directories, and oversized batches are rejected before anything is uploaded.
- **While uploading:** If an upload runs past 300 ms, Runner shows a progress toast until it finishes. Typing, Enter, IME commits, text pastes, and a second upload in that terminal—as well as explicit **Take control** (button or passive Enter) from another local window on the same remote tab or mission—are rejected immediately with one wait notice and never queued or replayed, so click **Take control** again after the paste settles. Selection, copy, scrolling, resizing, sibling panes, unrelated tabs or missions, host takeover, and automatic handoff if the owning window leaves keep working.
- **Uncertain outcomes:** If the connection drops or times out after the commit may have reached the host, Runner reports *Paste unconfirmed. Check the terminal before trying again.* and never retries automatically.
- **Retention and cleanup:** Uploaded files are stored privately on the host under `<app_data_dir>/remote-uploads/terminal/<session_id>/` (`0600` on Unix) so they survive turns and resumes for up to 24 hours, subject to a 256 MiB oldest-first cap across terminal uploads. Archiving or deleting a session removes its uploads immediately.
- **Agent file access and older hosts:** Agents read the staged path with their existing session permissions; sandboxed runtimes keep their normal rules and may prompt for approval or be unable to read outside the workspace. Against an older host without upload support, plain text paste keeps working while image or file paste asks you to update the host instead of pasting local paths.

## Send, view, and save remote mission attachments

In remote desktop Mission Feed views against a capable host, you can paste screenshots (**⌘V** / **Ctrl+V** / **Edit → Paste**), drag files onto the Feed or composer, or click **Attach files** to send images and regular files without holding terminal control.

- **Sending, limits, and upload controls:** Up to 8 items per post, 10 MiB per file, and 32 MiB per batch; non-image draft chips display `<size> · Copied to host`. While uploading, Runner locks the draft in place, shows a 2 px progress bar with item and byte counts, and swaps **Send** for **Cancel** until the post commit is sent. Failures or cancellations keep your text, recipients, and attachments intact for one-click retry; if a connection drops after commit dispatch, Runner reports *Post unconfirmed. Check the Feed before trying again.* without retrying automatically. Uploaded images and files are stored privately under `<mission_dir>/attachments/` (`0600` on Unix) so host agents read them through `runner msg read`, archive and restore keep them, and permanent mission deletion removes them.
- **Auto-loaded thumbnails and full-size viewer:** Remote Feed messages reserve each image's aspect ratio and automatically stream host-resized thumbnails (`480 × 240`) as entries enter view without exposing host filesystem paths. Clicking an image opens the full-size viewer, showing the thumbnail immediately while loading full resolution and offering **Copy image** and **Save image…**. Client `runnerd` keeps fetched thumbnails and full-size images in a private 128 MiB local disk cache (`remote-attachment-cache`) and clears a host's cache when you forget, revoke, or reset pairing.
- **Saving files:** Remote Feed file chips show `<size> · Save`, open the native save dialog, stream files atomically via a temporary `.part` file with inline progress and cancel (`×`), enforce a 10 MiB transfer cap on host-linked files, and display **File missing on host** if the source file is no longer present.
- **Older hosts:** Against hosts that do not advertise remote Feed attachment support, remote Mission Feeds keep the count pill (`attachments on the mission host`), hide **Attach files**, ask you to update the host on drop or paste while keeping your text, and continue allowing plain-text posts.

## Remote worktrees and missions

From a remote desktop window you can start, split, stop, resume, fork, rename, and archive chats; open and close shells; browse the host's folders; start and steer crew missions; link or unlink missions; answer or dismiss feed questions; and add or remove mission roles. The remote desktop launcher uses a saved crew, while the CLI (`runner --node <node> mission start`) supports both saved crews and crewless missions on hosts that advertise support.

If a remote change such as a tab rename times out, check the host before trying again. Runner discards changes that timed out while still waiting to be sent. If sending had already started, the host may have applied the change even if you received no reply. Runner won’t repeat it on reconnect.

On a capable host, the launcher also exposes **Checkout** inside Git repositories so you can pick an existing worktree or create **New worktree…** remotely, and archiving offers clean worktree removal while keeping the branch. Creating or editing roles and crews, **Settings**, **Archived**, **Files**, and **Changes** stay on the host computer: standalone Files tabs are omitted from remote windows, remote chat and terminal tabs have no right sidebar, and mixed tabs containing a host-only Files pane lock remote layout edits (split, fill, drag, and resize) while keeping session stop, resume, archive, and shell close available.

## Operate remote missions and sessions from the CLI

Once computers are paired, scripts and agents outside a mission can discover accessible nodes with `runner node list` (alias `runner nodes`) and inspect a remote computer's projects, crews, roles, and runtimes with `runner node show <node>`. Pass the global `--node <node>` flag (by name, fingerprint, unique hex prefix, or `local`) to `runner session start` (direct chats with optional `--prompt` / `--prompt-file`, `--worktree [--base]`, or standalone `--shell` terminals), `list`, `show`, `stop`, `resume`, `restart`, `archive [--with-missions]`, `rename`, `pin`, `unpin`, and `fork`, as well as `runner mission list`, `show`, `start`, `add-role`, `remove-role`, `stop`, `resume`, `archive`, `rename`, `pin`, `unpin`, `move`, `link --chat <session>`, `unlink`, `feed` (one latest window with `--limit`, `--types`, `--from`, and `--all`), `dismiss-question`, `reopen-question`, and `answer` (with caller-side `--note` / `--note-file` when supported by the host). Find an existing host chat with `runner --node <node> session list --kind chat --project <project> --json` (or start one) before passing its ID to `mission link`. Remote `mission feed --watch` (`--follow`), `--since`, and `--oldest-first`, remote `mission wait`, `msg post`, archived discovery, `unarchive`, and terminal I/O (`capture`, `send`, `send-key`) remain local—see [Drive Runner from agents](drive-runner-from-agents.md#operate-paired-remote-nodes).

If the CLI loses the reply to a remote change, follow the inspection command in the error before repeating the action. A reconnect never resends the write. For `session archive --with-missions`, check both chats and missions because the host can finish only part of the archive.

## Pause, revoke, or reset

- **Turn off one route:** Switch **Local network** or **Tailscale** off on its tile in **Settings → Remote access**, or select **Connected → Pause Runner relay** on **Runner relay**. Active viewers automatically stay connected on any remaining enabled route. Turning off all incoming routes stops other devices from reaching this computer and disables **Pair a device**, while still letting you connect out to other hosts.
- **Forget vs. Revoke:** **Forget** removes this computer's outgoing key for another host; **Revoke incoming access** (or `runner remote revoke <fingerprint>`) removes another device's incoming trust to this computer. Neither stops running agents.
- **Reset remote access:** Creates a fresh host identity and fingerprint, clears the relay PIN, closes any open pairing window, unpairs all devices, and signs out of the relay—leaving your agents and sessions untouched.

Next: [pair a computer or phone](../remote-control/pairing.md) over LAN, Tailscale, or Runner Relay (including from the terminal over SSH).
