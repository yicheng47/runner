# 1482 — Right sidebar and Remote access shortcuts

Tracking issue: [#1482](https://github.com/yicheng47/runner/issues/1482). Status: design signed off 2026-12-03. Design source: `runner/desktop/specs/1482-panel-and-host-shortcuts.pen` in `yeelinks_design` (`434935e`), with PNG exports in `runner/desktop/specs/exports/1482-panel-and-host-shortcuts/` (`c18dc6f`). The canvas wins on visual detail; this spec wins on behavior. Sample data is illustrative.

## Motivation

The right-hand panel (Files, Changes, Sessions) is mouse-only: nothing opens or collapses it, picks a tool or moves focus into it from the keyboard. Switching a window to another computer, pinning a tab and the remote route's Reconnect have no keyboard path either. And "sidebar" (left) and "side panel" (right) are easy to confuse.

## Naming

User-facing copy calls the two panels the **left sidebar** and the **right sidebar**. "Side panel" is retired in app strings (`en.toml`, `zh-hans.toml`) and the user guide (English and `zh-CN`):

- Settings group **Side panel** (Panel, Files) → **Right sidebar**; **Show the side panel** → **Show the right sidebar**; Settings → **Sidebar** → **Left sidebar**.
- **Toggle sidebar** → **Toggle left sidebar**. Wherever the right one could be meant, say **left sidebar**, for example "Select a visible row in the left sidebar."
- Chinese: 左侧边栏 / 右侧边栏 (today 侧边栏 / 侧面板).
- Unchanged: code identifiers (`side_panel.rs`, `PanelViewId`), `ui-settings.json` keys, keymap ids, i18n keys and debug selectors.

## Shortcuts

| Command | Keymap id | Scope | Section | macOS | Windows / Linux |
| --- | --- | --- | --- | --- | --- |
| Toggle left sidebar | `toggle-sidebar` (existing, retitled) | Global | Navigation and creation | ⌘S | Ctrl+B |
| Pin tab | `pin-tab` | Global | Navigation and creation | ⌥⌘P | Ctrl+Alt+P |
| Toggle right sidebar | `toggle-right-sidebar` | Global | Right sidebar | ⌘/ | Ctrl+/ |
| Show Files | `show-files` | Global | Right sidebar | ⇧⌘E | Ctrl+Shift+E |
| Show Changes | `show-changes` | Global | Right sidebar | ⇧⌘G | Ctrl+Shift+G |
| Show Sessions | `show-sessions` | Mission | Right sidebar | ⇧⌘S | Ctrl+Shift+S |
| Search files | `search-files` (existing, moves section) | Global | Right sidebar | ⇧⌘O | Ctrl+Shift+O |
| Switch computer | `switch-computer` | Global | Remote access | ⇧⌘H | Ctrl+Shift+H |
| Return to this computer | `return-to-this-computer` | Global | Remote access | Unassigned | Unassigned |
| Reconnect | `reconnect-computer` | Global | Remote access | Unassigned | Unassigned |

Every new entry is rebindable and listed in the command palette. **Settings → Keyboard shortcuts** orders its sections Navigation and creation, Panes and sessions, **Right sidebar**, Missions, Terminal, **Remote access**, Zoom and window (`1-settings-shortcuts-mac.png`, `2-settings-shortcuts-win-linux.png`). Row descriptions:

- Pin tab: "Pin the current tab or mission to PINNED in the left sidebar, or unpin it."
- Toggle right sidebar: "Open or collapse the right sidebar for this tab."
- Show Files / Show Changes: "Open the right sidebar on Files (Changes) and focus it. Press again to return to the pane."
- Show Sessions: "In a mission, open the right sidebar on Sessions and focus it. Press again to return to the pane."
- Search files: "Find a file by name in the right sidebar's folder."
- Switch computer: "Choose which computer this window shows. ⇧Return (Shift+Enter) opens it in a new window."
- Return to this computer: "Show this computer's tabs in this window."
- Reconnect: "Reconnect to the computer this window shows after its connection drops."

Ctrl+/ is a bare Ctrl key: with **Terminal first** it reaches the focused terminal and its row shows **Outside terminals**, like Ctrl+B. ⇧⌘G stays **Previous match** while the terminal find bar has focus. The defaults must pass the keymap's conflict check on every platform.

## Right sidebar behavior

- **Toggle right sidebar** acts on the current tab. A collapsed right sidebar opens on its last tool and takes focus; an open one collapses and focus returns to the pane that had it. A narrow window's overlay sheet behaves the same.
- **Show Files / Changes / Sessions** opens the right sidebar if collapsed, switches to that tool and focuses it. Pressed again while that tool has focus, focus returns to the pane and the right sidebar stays open.
- **Show Sessions** acts only in a mission; in a chat or terminal tab it does nothing and the palette omits it.
- With **Show the right sidebar** off, a tool turned off in Settings, or Changes unavailable (not a git repository), the tool's keys do nothing and its commands leave the palette. Keys never turn a setting back on. In a remote window the keys do what clicking the icon does.
- **Tooltips** name the key (`7-activity-bar-tooltip.png`): `Files ⇧⌘E`, `Changes ⇧⌘G`, `Sessions ⇧⌘S`, the collapse button `Collapse right sidebar ⌘/`, and the pane area's open toggle `Open right sidebar ⌘/`. They follow rebinding; an unassigned key shows no chip.

## Pin tab

Pins or unpins what the current tab's sidebar row pins, the same target as the focused pane's **Title ▾ → Pin** (a mission in a mission tab). Linked mission groups (#748) pin as a group, as the sidebar already does. The palette shows **Pin tab** or **Unpin tab** by state. In a remote window it follows the host's pin capability; where the host lacks it, the command is hidden.

## Remote access commands

- **Switch computer** opens the command palette in a new **Switch computer** pill scope (monitor icon, placeholder `Filter computers…`; `6-palette-switch-computer.png`). Group **COMPUTERS**: this computer first (accent laptop icon, context `This computer`), then the account's computers in the host popup's order with its status text as context (`Online · 42 ms · relay`, `Offline · seen 2 h ago` dimmed, `Online · Not paired` with a lock), the attention dot, and a check on the computer this window shows, selected on open. Group **SETTINGS**: **Remote access settings**.
  - Return switches this window, the same as clicking the popup row. ⇧Return (Shift+Enter) opens the computer in a new window, like Shift-click. The selected row shows a `⇧↩ New window` hint.
  - An unpaired computer opens its Pair dialog and an offline one `{computer} is offline`, as from the popup.
  - Signed out, the scope lists this computer and **Sign in to use other computers**, which opens Settings → Account.
  - It works with the left sidebar collapsed. Esc closes the palette, as for Search opened directly.
- Root palette **COMMANDS** gains **Switch computer…** with the shown computer as context, its key and a chevron (`5-palette-root-remote-window.png`).
- In a window showing another computer, the root palette shows a scoped **COMPUTER** group: **Return to this computer** (context: this computer's name), and **Reconnect** (context `{computer} is unreachable`) only while the route is reconnecting or unreachable.
- The footer host button's tooltip reads `Computers ⇧⌘H`.

## Guide pages

`docs/guide/reference/keyboard-shortcuts.md`, `docs/guide/guides/chats-and-windows.md` and `docs/guide/guides/remote-access.md`, plus every other guide page that says "side panel", in English and `zh-CN`.

## Non-goals

- #1482's finder and palette placement (scope item 2): it stays on the issue, so the PR says `Refs #1482`.
- Take control in remote terminals (#1563), other host popup changes, ⌘S, keymap id renames, and any daemon, protocol or CLI change.

## Validation

Automated (`runner-app`): defaults and conflict checks for both platforms; section mapping and order; palette catalog entries, scoping (Show Sessions only in missions, COMPUTER group only in remote windows, Reconnect only while disconnected) and hiding when the right sidebar or a tool is off; Switch computer scope rows, order, Return and Shift+Enter destinations; toggle and focus-return logic; new i18n keys present in `en` and `zh-hans`.

Live checks on macOS in the development app, recorded in `docs/tests/runs/1482-panel-and-host-shortcuts-mac.md`, each because the diff changes it:

1. **Settings rows:** the new sections and rows in order with the defaults and **Unassigned**; rebinding Show Files works, persists after relaunch and **Reset all to defaults** restores it.
2. **⌘/** in a chat tab opens the right sidebar on its last tool with focus, and closes it with focus back in the terminal (typed text lands there).
3. **⇧⌘E / ⇧⌘G** open and focus Files and Changes; pressing again returns focus to the pane. In the terminal find bar, ⇧⌘G still steps to the previous match.
4. **⇧⌘S** in a mission opens Sessions focused; in a chat it does nothing and the palette omits Show Sessions.
5. **Settings off:** with Show the right sidebar off, and with Files off, the keys do nothing and the palette omits the commands.
6. **Tooltips** show the keys and follow a rebinding.
7. **⌥⌘P** pins the current tab into PINNED and unpins it; the palette label follows.
8. **Palette:** the query `right` lists the right sidebar commands with their keys.
9. **Naming:** Settings shows Right sidebar, Show the right sidebar and Left sidebar; the same screens in 简体中文 show 右侧边栏 / 左侧边栏.
10. **Remote access** on the [same-Mac two-host relay fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos): ⇧⌘H opens Switch computer with both computers; Return switches the window; ⇧Return opens a new window; the remote window's palette shows Return to this computer, which works; quitting the other instance shows Reconnect.
11. **Regressions:** ⌘S toggles the left sidebar; ⇧⌘O opens the finder; ⇧⌘↩ maximizes the focused right sidebar.

Windows and Linux rows are recorded as not run; their defaults are covered by the automated checks.
