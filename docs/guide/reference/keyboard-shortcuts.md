# Keyboard shortcuts

These are Runner's default macOS, Windows and Linux shortcuts. Open **Settings → Keyboard shortcuts** to view, change or unbind supported bindings and reset them to defaults.

Shortcut names, descriptions and command-palette search follow **Settings → General → Language**. The command palette also accepts the original English command names. Changing languages preserves your bindings and saved overrides.

On macOS, `⌘` is Command, `⇧` is Shift, `⌥` is Option and `⌃` is Control. The action depends on focus: pane shortcuts act on the current pane, and mission navigation acts on the current mission. Text fields and the agent's own terminal interface can have additional bindings.

In macOS terminal panes, **Settings → Terminal → Option as Meta key** defaults to **Automatic**: Option sends Meta (Esc) on U.S., U.S. International and ABC layouts, and types characters on other layouts, including `@` and `[` on German. **Both Option keys** keeps Meta on every layout; **Left Option only** and **Right Option only** leave the other Option key available for characters; **Off** uses both for characters. Option chords without printable text, including Option+Enter, Option+Backspace, Option+arrows and Ctrl+Option chords, keep their terminal shortcuts in every mode. Option+←/→ still move by word. When Option types characters, Option+Space types a regular space rather than a non-breaking one. Meta uses the character the key types without Option, so German Option+5 sends Esc followed by `5`.

## Navigation and creation

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| New window | ⇧⌘N | Ctrl+Shift+N |
| New tab: show the launcher page; the tab is created when something starts | ⌘N | Ctrl+N |
| New terminal: use the open launcher or focused empty pane's folder, or open a new tab in home (including from an occupied Files pane) | ⌘T | Ctrl+Shift+T |
| New mission: show the launcher page's crew step without creating a tab | ⇧⌘M | Ctrl+Shift+M |
| Command palette (open Search pill directly) | ⌘K | Ctrl+Shift+K |
| Commands (open root command palette directly) | ⇧⌘P | Ctrl+Shift+P |
| Toggle session or mission info popover | ⌘I | Ctrl+Shift+I |
| Toggle left sidebar | ⌘S | Ctrl+B |
| Switch left sidebar view (cycle enabled views, or return from Crews / Roles) | ⌘. | Ctrl+. |
| Toggle mission terminal drawer | ⌥F12 | Alt+F12 |
| Open Settings | ⌘, | Ctrl+, |
| Previous recently viewed page | ⇧⌘[ | Ctrl+Shift+[ |
| Next recently viewed page | ⇧⌘] | Ctrl+Shift+] |
| Select visible row 1–9 in the left sidebar | ⌘1–9 | Ctrl+1–9 |
| Pin or unpin the current tab or mission (suppressed for grouped role chats and their linked missions in Active with Roles on) | ⌥⌘P | Ctrl+Alt+P |

**⌘.** / **Ctrl+.** cycles through the enabled views in the order configured in **Settings → Left sidebar**, expands a collapsed left sidebar, and returns from **Crews** or **Roles** to your last session view. Number shortcuts follow the visible tabs and missions from **PINNED** through the active view's sections—including visible role chats and their expanded linked missions, while skipping section headings, role headers, collapsed roles/sections and the missions of a collapsed group—and open a split tab on the pane that needs attention; while the left sidebar is on **Crews** or **Roles**, number shortcuts keep the last session view's order and show no pills. Hold the primary modifier to reveal each row's shortcut hint (⌘1–⌘9 or Ctrl+1–Ctrl+9) when the selection binding is enabled.

In a remote window, press **⌘T** / **Ctrl+Shift+T**, choose **New terminal** in the command palette, or select **Terminal** in the launcher. When the prompt appears, you can type without clicking the new terminal. If you move to another tab, pane, or text field while it connects, keyboard focus stays there.

Press **⌘1–9** / **Ctrl+1–9** to focus a remote tab or mission. You can keep switching while a terminal connects and start typing as soon as it’s ready, without clicking the pane. Returning to a mission whose Feed composer was focused restores the composer and caret when it is writable, while first entry keeps neutral focus so shortcuts leave immediately. While the command palette is open, these shortcuts leave the selection and keyboard focus unchanged.

Inside the command palette, **Backspace** on an empty query (or clicking **×** on the active pill) pops back to root commands. **Esc** dismisses the palette immediately when opened directly into **Search** via **⌘K** / **Ctrl+Shift+K** or the left sidebar button, or into **Switch computer** via **⇧⌘H** / **Ctrl+Shift+H**; from a pill opened out of root commands, **Esc** reverts any live theme preview and returns to root commands, and a second **Esc** closes the palette.

## Panes and sessions

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Previous pane in a split tab | ⌘[ | Ctrl+[ |
| Next pane in a split tab | ⌘] | Ctrl+] |
| Split right | ⌘D | Ctrl+Shift+D |
| Split down | ⇧⌘D | Alt+Shift+D |
| Maximize the focused pane of a split tab or the focused right sidebar, or restore it | ⇧⌘↩ | Ctrl+Shift+Enter |
| Close focused document tab (in Files), mission drawer shell, focused pane, chat tab, or launcher page | ⌘W | Ctrl+Shift+W |
| Stop focused chat or mission slot | ⇧⌘X | Ctrl+Shift+X |
| Resume focused stopped chat or mission slot | ⇧⌘R | Ctrl+Shift+R |
| Previous mission feed/session tab | ⌘[ | Ctrl+[ |
| Next mission feed/session tab | ⌘] | Ctrl+] |
| Copy terminal selection | ⌘C | Ctrl+C (or Ctrl+Insert on Windows) |
| Paste | ⌘V | Ctrl+V |

When you switch to **Files**, focus moves to the navigator if it’s visible or to the preview if it’s hidden. Use the same pane shortcuts to switch back without closing the file.

On Windows and Linux, **Ctrl+C** copies when terminal text is selected and clears the selection, so the next **Ctrl+C** reaches the terminal as an interrupt; without a selection it is an interrupt. On Windows, **Ctrl+Insert** also copies when terminal text is selected without clearing the selection or scrolling, and reaches the terminal normally when nothing is selected. **Ctrl+W**, **Ctrl+D**, **Ctrl+K**, **Ctrl+S** and **Ctrl+M** remain available to terminal programs: Runner uses **Ctrl+Shift+W** to close a pane or tab, **Ctrl+Shift+D** and **Alt+Shift+D** to split, **Ctrl+Shift+K** for Search, **Ctrl+Shift+P** for root commands and **Ctrl+B** for the left sidebar.

## Files pane and right sidebar

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Toggle right sidebar (in missions and archived chats) | ⌘/ | Ctrl+/ |
| Show Files | ⇧⌘E | Ctrl+Shift+E |
| Show Changes | ⇧⌘G | Ctrl+Shift+G |
| Show Sessions (in a mission) | ⇧⌘S | Ctrl+Shift+S |
| Search files by name in the active checkout or folder | ⇧⌘O | Ctrl+Shift+O |

In live local chat and terminal tabs, **⇧⌘E** / **Ctrl+Shift+E** opens or focuses the peer **Files** pane on **Files**, and **⇧⌘G** / **Ctrl+Shift+G** opens or focuses it on **Changes** (both also work directly from a local launcher or empty split pane, except while drafting a **New worktree…**); **Toggle Files pane** remains available in the command palette without a keyboard shortcut to hide an open **Files** pane (preserving its open tabs and last view) or restore it, while **⌘/** and **Ctrl+/** stay unbound on live tabs so **Ctrl+/** reaches terminal programs. Pressing **⇧⌘E** or **⇧⌘G** again while that navigator already has focus returns focus to the last session pane. In missions and archived chats, **⌘/** / **Ctrl+/** toggles the docked right sidebar (or narrow overlay sheet); in missions, **⇧⌘S** / **Ctrl+Shift+S** also focuses **Sessions**. When a tool is turned off in Settings, **Changes** is unavailable outside a Git repository, or the window shows a remote computer, unavailable shortcuts do nothing and their commands leave the command palette. While a terminal or file find bar has focus, **⇧⌘G** stays **Previous match**.

## Ctrl keys in terminals

On Windows and Linux, **Settings → Keyboard shortcuts → Ctrl keys in terminals** decides which side gets a bare Ctrl key while a terminal has focus: a chat pane, terminal tab, mission slot, mission drawer or remote terminal.

- **Runner first** (the default) keeps every Runner shortcut working, including in a focused terminal.
- **Terminal first** sends a shortcut made of Ctrl and one key, without Shift or Alt, to the focused terminal instead. With the default keys this frees **Ctrl+N**, **Ctrl+B**, **Ctrl+.**, **Ctrl+/** (in mission terminals; it is already unbound in live tabs), **Ctrl+[** / **Ctrl+]**, **Ctrl+1–9** and **Ctrl+,**; a shortcut you changed to a bare Ctrl key is freed too. Those rows show an **Outside terminals** tag, and the shortcuts still work everywhere else, such as from the left sidebar.

With Terminal first, Ctrl+. sends a plain period in legacy terminal programs. Programs that enable Kitty keyboard disambiguation receive Ctrl+. as a distinct key.

In a focused terminal on macOS (`⌃↩`) and Windows/Linux (`Ctrl+Enter`), Ctrl+Enter sends a line feed (`\n`) to legacy terminal programs and a distinct modified Enter (`CSI 13;5u`) to programs that enable Kitty keyboard disambiguation (such as Claude Code). Runner's own bindings keep precedence: **⇧⌘↩** (**Ctrl+Shift+Enter** on Windows and Linux) still maximizes or restores the focused pane, **⌘Enter** (**Ctrl+Enter** on Windows and Linux) still confirms dialogs where those dialogs have focus, and any Runner shortcut you bind to **⌃↩** (**Ctrl+Enter** on Windows and Linux) wins in a focused terminal unless **Terminal first** frees it on Windows and Linux.

Copy with a selection, paste and zoom work in a terminal in both modes. The setting takes effect immediately. macOS has no such setting because Runner shortcuts use ⌘ rather than Control, so bare Control keys already reach the terminal; on macOS only the three line-editing chords below reach a terminal when no Runner shortcut uses them.

## macOS terminal editing keys

When a terminal pane has focus on macOS (chat pane, terminal tab, mission slot, mission drawer or remote terminal), these standard macOS line-editing chords send control bytes to the terminal:

| Action | macOS | Sends |
| --- | --- | --- |
| Move to start of line | ⌘← | `^A` (`\x01`) |
| Move to end of line | ⌘→ | `^E` (`\x05`) |
| Delete to start of line | ⌘⌫ | `^U` (`\x15`) |

If you bind a Runner shortcut to one of these chords in **Settings → Keyboard shortcuts**, that shortcut wins over the terminal key. Other `⌘` chords continue to route to Runner.

## Find in terminal

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Find in terminal; with the find bar open, select its query | ⌘F | Ctrl+Shift+F |
| Next (older) match | Enter or ⌘G | Enter or F3 |
| Previous (newer) match | ⇧Enter or ⇧⌘G | Shift+Enter or Shift+F3 |
| Close the find bar | Esc | Esc |

Find in terminal can be changed in **Settings → Keyboard shortcuts**; the keys inside the find bar are fixed. On Windows and Linux, **Ctrl+F** still reaches the terminal. Esc closes the find bar only while the bar has focus; once the terminal has focus, Esc goes to the program. See [Find in a terminal](../guides/chats-and-windows.md#find-in-a-terminal).

## Files

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Open the selected file in the tree | Space or Return | Space or Enter |
| Next file tab | ⌃Tab | Ctrl+Tab |
| Previous file tab | ⌃⇧Tab | Ctrl+Shift+Tab |
| Close the active file tab (or close the Files pane once no tabs remain) | ⌘W | Ctrl+Shift+W |
| Find in the file | ⌘F | Ctrl+F |
| Copy the selected text | ⌘C | Ctrl+C |
| Larger or smaller text in the viewer | ⌘+ / ⌘− | Ctrl+= / Ctrl+− |

These keys act while a peer **Files** pane or a mission right sidebar's Files view has focus and, except for zoom, are fixed. In a peer **Files** pane, ⌘W (Ctrl+Shift+W) closes the active document tab first and closes the pane when no document tabs remain; with focus elsewhere it closes the focused pane as usual. In the file's find bar, Return and ⇧Return step through the matches and Esc closes the bar. The zoom keys change the viewer's text only while the file, its find bar or a rendered page has focus, and follow any rebinding of **Zoom in** and **Zoom out**; in the tree and elsewhere they zoom the app. **Reset zoom** resets the app's zoom everywhere, the viewer included. ⌘-click (Ctrl+click) on a file path in a terminal opens the file in a tab at its line under **Runner preview**. See [Read a file](../guides/chats-and-windows.md#read-a-file).

## Changes

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Select previous / next file or commit; in the diff, move the cursor line | ↑ / ↓ or k / j | ↑ / ↓ or k / j |
| Move focus through the changed files, Commits, Base and the checkout controls | Tab / ⇧Tab | Tab / Shift+Tab |
| Open the highlighted file's diff or move focus into the diff | Return | Enter |
| Return focus from the diff to the list (or close an overlay sheet) | Esc | Esc |
| Mark or unmark the selected file as viewed, in the files list | Space | Space |
| Next / previous hunk | ] / [ | ] / [ |
| Scroll the diff sideways | ← / → | ← / → |
| Copy the selected diff text | ⌘C | Ctrl+C |
| Larger or smaller text in the diff | ⌘+ / ⌘− | Ctrl+= / Ctrl+− |
| Maximize or restore the Files pane or mission right sidebar | ⇧⌘↩ | Ctrl+Shift+Enter |

These keys act only while a peer **Files** pane or mission right sidebar's Changes view has focus and, except for zoom and maximize, are fixed; when a terminal has focus, `j`, `k`, `Space`, `[` and `]` reach the terminal as usual. Clicking a line in the diff also moves focus into the diff at that line, and **Mark <file> viewed** at the end of a diff is toggled by clicking rather than **Space**. **⇧⌘↩** (**Ctrl+Shift+Enter**) maximizes or restores the focused peer **Files** pane (or mission right sidebar) and follows any rebinding of **Toggle Maximize Pane**. The zoom keys change the viewer's text size only while the diff has focus, shared with Files, and follow any rebinding of **Zoom in** and **Zoom out**. See [Review changes](../guides/chats-and-windows.md#review-changes).

## Dialogs

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Add a role to a running mission in its dialog | ⌘Enter | Ctrl+Enter |

The dialog confirmation binding is fixed. In the launcher, **↑**/**↓** move through ranked rows and into the bottom tool footer (**←**/**→** switch between **Terminal**, **Files** / **Changes**, and **Mission** once a footer tile is highlighted, while keeping normal text editing inside the search input), **Enter** starts the selected item, **1–9** launch the first nine entries while the search box is empty, **⇧⌘E** / **⇧⌘G** (**Ctrl+Shift+E** / **Ctrl+Shift+G**) open **Files** or **Changes** directly on local launchers, **Tab** / **⇧Tab** (**Shift+Tab**) step across the project, checkout, and folder controls, and **Esc** returns to the previous step or tab. On the crew step, **⇧Enter** (**Shift+Enter**) starts an **Empty mission**; on the goal step, **Enter** starts the mission and **⇧Enter** inserts a new line. Command palette and left sidebar shortcuts also work directly from the launcher's search field.

## Remote access

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Switch computer | ⇧⌘H | Ctrl+Shift+H |
| Return to this computer | Unassigned | Unassigned |
| Reconnect | Unassigned | Unassigned |

**⇧⌘H** / **Ctrl+Shift+H** opens the command palette directly in **Switch computer** (even with the left sidebar collapsed), where Return switches the current window and **⇧Return** (**Shift+Enter**) opens the chosen computer in a new window. **Return to this computer** and **Reconnect** have no default shortcut and can be bound in **Settings → Keyboard shortcuts** or run from the command palette's **COMPUTER** group in a remote window (**Reconnect** appears while the route is reconnecting or unreachable).

## Appearance and window controls

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Zoom in | ⌘+ or ⌘= | Ctrl++ or Ctrl+= |
| Zoom out | ⌘− | Ctrl+− |
| Reset app zoom | ⌘0 | Ctrl+0 |
| Close window and save layout | ⇧⌘W | Alt+F4 |
| Minimize | ⌘M | No default shortcut |
| Toggle fullscreen | ⌃⌘F | F11 |
| Quit Runner | ⌘Q | Close the last window |
| Quit and Stop Sessions | ⌥⌘Q | No default shortcut |
| Hide Runner | ⌘H | No default shortcut |
| Hide other apps | ⌥⌘H | No default shortcut |

App zoom changes the application controls. Set terminal text size separately in **Settings → Terminal**. Quit behavior follows **Settings → General → When Runner quits**, except the explicit **Quit and Stop Sessions** action.

## Settings

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Focus the visible search input (pane search on Shortcuts, Archived, Skills or MCP; otherwise **Search settings…**) | ⌘F | Ctrl+F |
| Return to the app | Esc | Esc |

These Settings keys are fixed. Re-pressing **⌘F** / **Ctrl+F** selects the existing query, and pane searches scroll back into view. While recording a shortcut or while a dialog, detail overlay or dropdown menu is open, **⌘F** / **Ctrl+F** stays out of the way.

## Customize

**Settings → Keyboard shortcuts** groups shortcuts into **Navigation and creation**, **Panes and sessions**, **Files**, **Missions**, **Terminal**, **Remote access** and **Zoom and window**; search filters the rows within each section and hides a section with no match. Select an editable shortcut and press the new combination. Runner checks conflicts within overlapping contexts. Fixed window and system bindings cannot be reassigned; the tab-selection group can be unbound as a group. Use **Reset all to defaults** to restore the standard map.

These tables follow Runner's shared keymap and its Windows/Linux Ctrl defaults. Agent commands such as slash commands and terminal editing keys belong to the agent itself.

In chat tabs, Stop and Resume shortcuts act only on the focused chat. Terminals have no lifecycle controls, and the drawer shortcut does nothing in chat or terminal tabs.
