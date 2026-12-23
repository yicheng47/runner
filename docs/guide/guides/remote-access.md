# Remote control

Control Runner on your Mac, Windows, or Linux computers from another desktop or from your phone. Direct connections over your local network or Tailscale work without a Runner account, and every route is encrypted end to end.

![Remote control route priority: LAN, Tailscale, and Runner Relay, all end-to-end encrypted](https://runnersh.dev/diagrams/docs/remote-routes-en.svg)

## Three connection routes

Enable any combination of routes under **Settings → Remote access → Allow connections to this computer**. With all three off, nothing on this computer can be reached remotely.

| Route | Account required | Best for | Notes |
| --- | --- | --- | --- |
| **Local network (LAN)** | No | Same Wi-Fi or Ethernet | Fast, direct connection on private network interfaces |
| **Tailscale** | No | Across networks on your tailnet | Uses your existing Tailscale or Headscale client (MagicDNS or IP) |
| **Runner relay** | Yes | Cloud discovery, fallback, and iPhone push alerts | Invite-only private beta (currently mainland China only) |

By default, Runner prefers **Local network → Tailscale → Runner relay** and upgrades automatically when a higher-priority configured route becomes available without interrupting open terminals. Drag **Route order** in **Settings → Remote access** to change the global order, or open any paired computer's page to customize its route order, test addresses, or toggle individual routes.

To request a Runner Relay beta invite, join the [Runner Discord](https://discord.gg/6BrfZdHKNf) or the WeChat group from the [README Community section](https://github.com/yicheng47/runner#community).

## Switch computers

Click the **Computers** icon in the left sidebar footer—or press **⇧⌘H** / **Ctrl+Shift+H** (**Switch computer**)—to view **This computer**, online paired computers, and offline computers. Press **Return** to switch the current window, or **⇧Return** (**Shift+Enter**) to open the computer in a new window. Each window chooses independently.

A green dot on a remote computer's row (and on the **Computers** footer button) means a session or mission there needs your input or approval. A remote window shows that computer's own projects, tabs, missions, weekly usage, and terminal palette while keeping your own font and local Settings.

You can also open paired computers from **Runner for iOS** ([TestFlight](https://testflight.apple.com/join/CRdfZzmS)) or **Runner for Android** ([APK](https://github.com/yicheng47/runner-android/releases/latest)).

## Take and return terminal control

Remote control applies to an entire tab—including all panes in a split tab or the drawer in a mission. When another device opens a terminal, the host shows **Controlled from {computer}** with **Take back** so two clients never send competing input or resize commands.

- Click **Take back** (or press **Enter** on the card) to reclaim the tab on the host desktop and refit each terminal to its pane.
- When the remote viewer leaves or disconnects, the card updates to **{computer} has left** with **Continue here** to resume locally.
- On the remote side, if the host or another client takes control, the terminal stays readable with a **Take control** button above it.

Terminal images stay on the host computer; remote terminals display text only.

## Remote worktrees and missions

From a remote desktop window you can start, split, stop, resume, fork, rename, and archive chats; open and close shells; browse the host's folders; start and steer crew missions; link or unlink missions; answer or dismiss feed questions; and add or remove mission roles. The remote desktop launcher uses a saved crew, while the CLI (`runner --node <node> mission start`) supports both saved crews and crewless missions on hosts that advertise support.

On a capable host, the launcher also exposes **Checkout** inside Git repositories so you can pick an existing worktree or create **New worktree…** remotely, and archiving offers clean worktree removal while keeping the branch. Creating or editing roles and crews, **Settings**, **Archived**, **Files**, and **Changes** stay on the host computer.

## Operate remote missions from the CLI

Once computers are paired, scripts and agents outside a mission can discover accessible nodes with `runner node list` (alias `runner nodes`) and inspect a remote computer's projects, crews, roles, and runtimes with `runner node show <node>`. Pass the global `--node <node>` flag (by name, fingerprint, unique hex prefix, or `local`) to `runner mission list`, `show`, `start` (including `--worktree [--base]`), `add-role`, `remove-role`, `stop`, `resume`, and `archive`—see [Drive Runner from agents](drive-runner-from-agents.md#operate-paired-remote-nodes).

## Pause, revoke, or reset

- **Turn off one route:** Click **Listening** or **Connected** on any route tile in **Settings → Remote access** to pause it. Active viewers automatically stay connected on any remaining enabled route. Turning off all incoming routes stops other devices from reaching this computer while still letting you connect out to other hosts.
- **Forget vs. Revoke:** **Forget** removes this computer's outgoing key for another host; **Revoke incoming access** (or `runner remote revoke <fingerprint>`) removes another device's incoming trust to this computer. Neither stops running agents.
- **Reset remote access:** Creates a fresh host identity and fingerprint, clears the relay PIN, closes any open pairing window, unpairs all devices, and signs out of the relay—leaving your agents and sessions untouched.

Next: [pair a computer or phone](../remote-control/pairing.md) over LAN, Tailscale, or Runner Relay (including from the terminal over SSH).
