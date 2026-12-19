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
| New terminal: use the open launcher or focused empty pane's folder, or open a new tab in home | ⌘T | Ctrl+Shift+T |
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

Press **⌘1–9** / **Ctrl+1–9** to focus a remote tab or mission. You can keep switching while a terminal connects and start typing as soon as it’s ready, without clicking the pane. While the command palette is open, these shortcuts leave the selection and keyboard focus unchanged.

Inside the command palette, **Backspace** on an empty query (or clicking **×** on the active pill) pops back to root commands. **Esc** dismisses the palette immediately when opened directly into **Search** via **⌘K** / **Ctrl+Shift+K** or the left sidebar button, or into **Switch computer** via **⇧⌘H** / **Ctrl+Shift+H**; from a pill opened out of root commands, **Esc** reverts any live theme preview and returns to root commands, and a second **Esc** closes the palette.

## Panes and sessions

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Previous chat pane | ⌘[ | Ctrl+[ |
| Next chat pane | ⌘] | Ctrl+] |
| Split right | ⌘D | Ctrl+Shift+D |
| Split down | ⇧⌘D | Alt+Shift+D |
| Maximize the focused pane of a split tab or the focused right sidebar, or restore it | ⇧⌘↩ | Ctrl+Shift+Enter |
| Close focused mission drawer shell, close focused pane, close chat tab, or close the launcher page | ⌘W | Ctrl+Shift+W |
| Stop focused chat or mission slot | ⇧⌘X | Ctrl+Shift+X |
| Resume focused stopped chat or mission slot | ⇧⌘R | Ctrl+Shift+R |
| Previous mission feed/session tab | ⌘[ | Ctrl+[ |
| Next mission feed/session tab | ⌘] | Ctrl+] |
| Copy terminal selection | ⌘C | Ctrl+C |
| Paste | ⌘V | Ctrl+V |

On Windows and Linux, **Ctrl+C** copies when terminal text is selected and clears the selection, so the next **Ctrl+C** reaches the terminal as an interrupt; without a selection it is an interrupt. **Ctrl+W**, **Ctrl+D**, **Ctrl+K**, **Ctrl+S** and **Ctrl+M** remain available to terminal programs: Runner uses **Ctrl+Shift+W** to close a pane or tab, **Ctrl+Shift+D** and **Alt+Shift+D** to split, **Ctrl+Shift+K** for Search, **Ctrl+Shift+P** for root commands and **Ctrl+B** for the left sidebar.

## Right sidebar

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Toggle right sidebar | ⌘/ | Ctrl+/ |
| Show Files | ⇧⌘E | Ctrl+Shift+E |
| Show Changes | ⇧⌘G | Ctrl+Shift+G |
| Show Sessions (in a mission) | ⇧⌘S | Ctrl+Shift+S |
| Search files by name in the right sidebar's folder | ⇧⌘O | Ctrl+Shift+O |

**⌘/** / **Ctrl+/** opens a collapsed right sidebar on its last tool with focus, or collapses an open one (including a narrow window's overlay sheet) and returns focus to the pane. **⇧⌘E** / **Ctrl+Shift+E**, **⇧⌘G** / **Ctrl+Shift+G** and **⇧⌘S** / **Ctrl+Shift+S** open the right sidebar if collapsed, switch to that tool and focus it; pressing the same shortcut again while that tool has focus returns focus to the pane while keeping the right sidebar open. **Show Sessions** acts only in a mission. With **Show the right sidebar** off, a tool turned off in Settings, or **Changes** unavailable outside a Git repository, those shortcuts do nothing and their commands leave the command palette. While a terminal or file find bar has focus, **⇧⌘G** stays **Previous match**.

## Ctrl keys in terminals

On Windows and Linux, **Settings → Keyboard shortcuts → Ctrl keys in terminals** decides which side gets a bare Ctrl key while a terminal has focus: a chat pane, terminal tab, mission slot, mission drawer or remote terminal.

- **Runner first** (the default) keeps every Runner shortcut working, including in a focused terminal.
- **Terminal first** sends a shortcut made of Ctrl and one key, without Shift or Alt, to the focused terminal instead. With the default keys this frees **Ctrl+N**, **Ctrl+B**, **Ctrl+.**, **Ctrl+/**, **Ctrl+[** / **Ctrl+]**, **Ctrl+1–9** and **Ctrl+,**; a shortcut you changed to a bare Ctrl key is freed too. Those rows show an **Outside terminals** tag, and the shortcuts still work everywhere else, such as from the left sidebar.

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

## Files in the right sidebar

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Open the selected file in the tree | Space or Return | Space or Enter |
| Next file tab | ⌃Tab | Ctrl+Tab |
| Previous file tab | ⌃⇧Tab | Ctrl+Shift+Tab |
| Close the active file tab | ⌘W | Ctrl+Shift+W |
| Find in the file | ⌘F | Ctrl+F |
| Copy the selected text | ⌘C | Ctrl+C |
| Larger or smaller text in the viewer | ⌘+ / ⌘− | Ctrl+= / Ctrl+− |

These keys act while the right sidebar's Files view has focus and, except for zoom, are fixed. With focus elsewhere, or no file open, ⌘W (Ctrl+Shift+W) closes the pane as usual. In the file's find bar, Return and ⇧Return step through the matches and Esc closes the bar. The zoom keys change the viewer's text only while the file, its find bar or a rendered page has focus, and follow any rebinding of **Zoom in** and **Zoom out**; in the tree and elsewhere they zoom the app. **Reset zoom** resets the app's zoom everywhere, the viewer included. ⌘-click (Ctrl+click) on a file path in a terminal opens the file in a tab at its line when it is inside the Files view's folder. See [Read a file in the right sidebar](../guides/chats-and-windows.md#read-a-file-in-the-right-sidebar).

## Changes in the right sidebar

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
| Maximize or restore the right sidebar | ⇧⌘↩ | Ctrl+Shift+Enter |

These keys act only while the right sidebar's Changes view has focus and, except for zoom and maximize, are fixed; when a terminal has focus, `j`, `k`, `Space`, `[` and `]` reach the terminal as usual. Clicking a line in the diff also moves focus into the diff at that line, and **Mark <file> viewed** at the end of a diff is toggled by clicking rather than **Space**. **⇧⌘↩** (**Ctrl+Shift+Enter**) maximizes or restores the right sidebar across any of its views and follows any rebinding of **Toggle Maximize Pane**. The zoom keys change the viewer's text size only while the diff has focus, shared with Files, and follow any rebinding of **Zoom in** and **Zoom out**. See [Review changes in the right sidebar](../guides/chats-and-windows.md#review-changes-in-the-right-sidebar).

## Dialogs

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Add a role to a running mission in its dialog | ⌘Enter | Ctrl+Enter |

The dialog confirmation binding is fixed. In the launcher, ↑/↓ select rows (scrolling the list past six rows to keep the selection in view), Enter starts the selected row, 1–9 start the first nine ranked rows while search is empty, and Esc on the default page returns to the previous tab/view. In a split pane, Esc clears a non-empty search and Tab stays on search. On the default launcher page across Start, Crews and Goal, Tab and ⇧Tab (Shift+Tab) cycle across Search or Goal, the unlocked Project selector, the local Git Checkout selector, Change, the open New worktree… Branch and enabled Base controls, and an onboarding sample prompt without leaving the launcher. With a Project, Checkout or Base trigger focused, Enter, Space, ↓ or ↑ opens its searchable picker; on Change, Enter or Space opens the folder picker. Pressing Tab or ⇧Tab inside any open launcher picker closes it and moves directly to the next or previous control, while Esc on a focused closed trigger returns focus to Search or Goal (a second Esc leaves the page or steps back). On the launcher's roles step (opened from **ROLES +** or a role's **+** in **Active**), ↑/↓ and Enter start a saved role, and Esc or empty-field Backspace returns to the default page. On the launcher's crew step, ⇧Enter starts an Empty mission, and Esc leaves the step even during a search; Backspace leaves it when the field is empty. On its goal step, Enter starts the mission, ⇧Enter adds a line, and Esc returns to the crews. Digits type normally during a search. The command palette and left sidebar shortcuts also work from the launcher's search field, unlike other text fields; closing the palette returns to the search.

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

**Settings → Keyboard shortcuts** groups shortcuts into **Navigation and creation**, **Panes and sessions**, **Right sidebar**, **Missions**, **Terminal**, **Remote access** and **Zoom and window**; search filters the rows within each section and hides a section with no match. Select an editable shortcut and press the new combination. Runner checks conflicts within overlapping contexts. Fixed window and system bindings cannot be reassigned; the tab-selection group can be unbound as a group. Use **Reset all to defaults** to restore the standard map.

These tables follow Runner's shared keymap and its Windows/Linux Ctrl defaults. Agent commands such as slash commands and terminal editing keys belong to the agent itself.

In chat tabs, Stop and Resume shortcuts act only on the focused chat. Terminals have no lifecycle controls, and the drawer shortcut does nothing in chat or terminal tabs.
