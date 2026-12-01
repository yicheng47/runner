# Command palette

Tracking issue: [#559](https://github.com/yicheng47/runner/issues/559). Status: design in review, updated 2026-12-01. Design source: `runner/desktop/specs/559-command-palette.pen` in `YeelinksCo/yeelinks_design`.

## Motivation

Runner's palette (`crates/runner-app/src/surfaces/command_palette.rs`) already mixes places (missions, chats, terminals, roles, crews) with a handful of fixed commands (New terminal, New tab, New mission, Switch sidebar view, Install/Uninstall runner command, Show update, Settings). Every other action in `crates/runner-app/src/keymap.rs` — pane splits, zoom, session stop/resume, navigation — and frequent appearance tweaks like theme switching or terminal font size are unreachable from the keyboard without memorizing shortcuts or opening Settings.

Expanding the existing palette into a full command palette gives Runner one fast keyboard surface for jumping anywhere and running any command, with live shortcuts visible right on each row.

## Behavior

### One overlay, two shortcuts (Option 1)

- **⌘K** on macOS (**Ctrl+Shift+P** on Windows and Linux, through the existing `windows_default` mapping where Ctrl+K and Ctrl+P remain shell keys) and the sidebar header button open the overlay in **unified mode** (`Search or run a command…`), searching both places and commands together.
- **⇧⌘P** on macOS (unbound today, rebindable as a new `commands` keymap entry) opens the **same overlay pre-filled with `>`**, cursor after `>` (`> Filter commands…`), filtering results to **commands only**.
- Typing `>` as the first character inside **⌘K** / **Ctrl+Shift+P** applies the exact same commands-only filter; deleting `>` returns to unified search. There is one overlay and one state machine, not two separate palettes.
- Escape dismisses the overlay (or backs out of a sub-picker first) and restores focus to the element that had focus before the palette opened. Existing `deferred` z-order, ↑/↓ navigation, hover selection, and launcher-field passthrough in `app_shell.rs` are preserved.

### Sidebar button and field glyph

- The sidebar header button beside the Active view filter replaces the plain `search` magnifier with a custom **Command search** glyph (`N` in `runner/desktop/specs/559-command-palette.pen`): a Lucide-weight 24×24 magnifier (`stroke-width="2"`, round caps and joins) with a `>` prompt chevron centered inside the lens (`M11 3a8 8 0 1 0 0 16 8 8 0 1 0 0-16z`, `M21 21l-4.35-4.35`, `M9.5 8l3.5 3-3.5 3`).
- The glyph ships as one inline monochrome SVG in `crates/runner-app/src/assets.rs` and uses `$text-mid` in the sidebar header and `$text-low` as the leading icon inside the palette's input field, resolving automatically across dark and light themes.
- The sidebar button tooltip stays `Command palette` with the live `command-palette` shortcut (`⌘K` on macOS, `Ctrl+Shift+P` on Windows/Linux).

### What is listed

- **Keymap actions (~24):** Every entry from `keymap::entries()` except system menu items (`Quit`, `Quit and stop sessions`, `Hide`, `Hide others`, `Minimize`, `Close window`, `Toggle fullscreen`), `Copy`, `Paste`, `Select tab 1–9`, and the palette shortcuts themselves. Includes **Zoom in** (`⌘+`), **Zoom out** (`⌘-`), and **Reset zoom** (`⌘0`), plus pane splits, pane/mission navigation, sidebar/info/drawer toggles, and session stop/resume. Each row displays the user's live resolved shortcut after rebindings.
- **Appearance & terminal font (~8):** **Switch theme…** (sub-picker, below), **Toggle light / dark mode**, **Switch to dark mode**, **Switch to light mode**, **Use system mode (Auto)**, **Toggle window material** (`Glass` / `Solid`, macOS only), and **Increase terminal font size**, **Decrease terminal font size**, **Reset terminal font size** (stepping `TERMINAL_FONT_SIZE_MIN..=TERMINAL_FONT_SIZE_MAX`, 8–32 px, default 13 px).
- **App & CLI (~4):** **Check for updates**, **Show Runner update** (shown only when an update is available/ready), and **Install runner CLI** / **Uninstall runner CLI** (conditional on current `RunnerCommandStatus`).
- **Settings pages (16):** One row per current `SettingsPane` under the `SETTINGS` group — General, Appearance, Terminal, Missions, Side panel, Files, Agents, Usage, Account, Remote access, Notifications, Keyboard shortcuts, Privacy, Updates, Archived, and About.
- **Places (unified mode only):** Active missions, chats, terminals, roles, and crews, matching today's palette behavior (including remote-host scoping when viewing a remote computer).

### Scope gating

Commands that depend on focus follow `KeymapScope`, evaluated against the focus captured when the palette opens (the same target action dispatch uses): `Global` commands are always listed; `ChatSplit` commands (`Previous chat pane`, `Next chat pane`) only while a split chat tab is focused; `Mission` commands (`Toggle terminal drawer`, `Previous mission tab`, `Next mission tab`) only inside a mission workspace; `Terminal` commands (`Find in terminal`) only while a terminal pane has focus.

### Sub-pickers (Switch theme…)

- Parameterized commands end with `…` and show a muted `›` trailing chevron instead of a shortcut pill. Selecting **Switch theme…** transitions the same overlay into a sub-picker: the leading icon becomes a back arrow, a `Switch theme` chip appears before the filter input (`Filter themes…`), and the list shows Runner's 12 themes grouped under `DARK THEMES` and `LIGHT THEMES` with two-color swatches (`bg` + `accent`) and a check on the active theme.
- Moving ↑/↓ through themes previews the highlighted theme live across the app. Pressing **Enter** persists the selected theme (updating `dark_theme` or `light_theme` and switching `ThemeIntent` if picking across light/dark) and closes the palette; pressing **Escape** or **Backspace** on an empty filter reverts the preview and returns to the main palette list (a second Escape dismisses the overlay).

### Row anatomy

Each row is 32 px tall: leading 14 px icon (provider mark, kind icon, or 14 px theme swatch) · title in body weight (`$text-hi`) · optional muted inline context (`$text-low`: project, crew, folder, or current value such as `Runner`, `Dark`, `13 px`, `0.21.1 is ready`) · trailing live shortcut pill (`$bg`, `$text-low`) or `›` sub-picker chevron. The old trailing kind-label column is removed because group headers carry the kind.

### Ordering, recents, and matching

- **Empty query (unified mode) — open choice on canvas:**
  - **Option A (recommended, frame `ey3mP`):** `RECENTS` (up to 5 recent places or commands), then the focused surface's scope commands (`SPLIT TAB`, `MISSION`, or `TERMINAL`) and `GENERAL` commands; chats, missions, roles, and crews appear as soon as you type.
  - **Option B (frame `Q4L1Ln`):** `RECENTS`, then places (`MISSIONS`, `CHATS`, `ROLES`, `CREWS`), then `COMMANDS` (today's order plus commands).
- **Empty query (commands-only mode, `⇧⌘P` or bare `>`):** `RECENTS` (recent commands only), then the focused surface's scope group, then `APPEARANCE & ZOOM`, `GENERAL`, `APP & CLI`, and `SETTINGS`.
- **Recents persistence:** Stored in `ui-settings.json` as `paletteRecentItems` (or `paletteRecentCommands` alongside recent places; serde default empty). Entries that no longer resolve are dropped silently on read.
- **Typing:** Case-insensitive word-substring matching: every whitespace-separated word must appear in the item's title, context, or English alias (so localized UIs still match English command names). No fuzzy scoring. Matching items stay grouped by kind (`COMMANDS`, `CHATS`, `MISSIONS`, `ROLES`, `CREWS`, `SETTINGS`), and groups are ordered by their best match tier: a title word starting with the query, then a title containing it, then other text. A leading `>` restricts matching to commands and strips the `>` before matching.

### Running a command

Selecting a keymap command dispatches the same GPUI action its shortcut dispatches (`window.dispatch_action`) to the focus captured before the palette opened, then dismisses. Appearance, font-size, CLI, update, and settings-page commands call the same app-store / settings handlers the Settings UI uses so state stays in sync and persists to `ui-settings.json`.

### Keymap entries

- **`command-palette`** keeps its existing id, title (`Command palette`), and default (`⌘K` on macOS, `Ctrl+Shift+P` on Windows/Linux), so saved user rebindings survive unchanged.
- **`commands`** (macOS only; on Windows/Linux `Ctrl+Shift+P` already owns the palette) is added as a rebindable `Global` entry titled `Commands`, description `Open the command palette filtered to commands.`, default `⇧⌘P`.

## Non-goals

- Chords, arbitrary text-argument commands, and a `?` help mode.
- Fuzzy scoring or learned ranking beyond the recent list.
- Moving the **⇧⌘O** file finder into the command palette (it remains its own overlay; placement is tracked in #1482).
- Active-chat lifecycle context commands (`Rename chat`, `Archive chat`, `Fork chat`, `Restart session`, `Stop all sessions in this tab`) — deferred to a follow-up so v1 stays focused on global actions, zoom, font size, appearance/themes, and settings.
- A menu bar mirror of the full command list.

## Design

`runner/desktop/specs/559-command-palette.pen` in `YeelinksCo/yeelinks_design`:

- `ey3mP` — `559 · A — empty query: Recent, then this tab's commands (recommended)`
- `Q4L1Ln` — `559 · B — empty query: places first, commands after`
- `lAIpV` — `559 · Typing — commands and places together, best match first`
- `CdQjh` — `559 · Light — shortcut-less commands and Settings pages`
- `c8Hya4` — `559 · Commands-only (⇧⌘P or >)`
- `d8P9tp` — `559 · Sub-picker — Switch theme…`
- `VoS7S` — `559 · Sidebar glyph — N · Command search (chosen)` (Dark + Light, inline SVG paths)
- `zDAIX` — `559 · Decisions for sign-off`

Code does not start until `Empty query` (A vs B) and the spec frames are signed off.

## Guide pages affected

- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` (unified palette, `>` filter, `⇧⌘P`, theme/font/zoom commands)
- `docs/guide/reference/keyboard-shortcuts.md` and `docs/guide/zh-CN/reference/keyboard-shortcuts.md` (new `Commands` `⇧⌘P` macOS entry and updated palette behavior)

## Implementation Phases

1. **Design sign-off.** Finalize Empty query (A vs B) and sign off `runner/desktop/specs/559-command-palette.pen`.
2. **Command registry, `>` filter, and `⇧⌘P`.** Build the unified command catalog from `keymap::entries()`, appearance/font actions (including terminal font-size steppers and mode toggles), app/CLI actions, and all 16 `SettingsPane` entries; add the macOS `commands` (`⇧⌘P`) keymap entry; wire `>` prefix filtering, captured-focus action dispatch, scope gating, and recents persistence.
3. **Sub-picker and visual polish.** Implement the two-step `Switch theme…` sub-picker with live ↑/↓ preview and Escape revert; update the sidebar and palette field glyph to `N · Command search` in `assets.rs`; update the row layout (inline context, live shortcut pills, `›` sub-picker cue, group headers); update the affected `docs/guide/` pages.

## Verification

### Automated

- Unit and app-harness tests covering: `⌘K` unified search vs `⇧⌘P` / `>` commands-only filtering (and deleting `>` returning to unified results); every non-system keymap entry appearing with its live rebound shortcut; scope gating (`ChatSplit`, `Mission`, `Terminal`); `Zoom in` / `Zoom out` / `Reset zoom` and `Increase` / `Decrease` / `Reset terminal font size` updating settings; `Switch theme…` live preview on selection change, Enter persisting, and Escape reverting; recents persistence with missing-key serde default; group match-tier ordering; `make verify` green.

### Live QA checks (required)

- **Sidebar glyph & header alignment (Dark + Light):** Confirm the new `N · Command search` glyph sits cleanly beside the Active view filter at 14 px in both Runner Dark and Runner Light, with `Command palette ⌘K` (or `Ctrl+Shift+P` on Windows/Linux) tooltip, because `assets.rs` and the sidebar header icon change.
- **Entry points & `>` mode switching:** Press `⌘K` (or `Ctrl+Shift+P`), type `>` and delete it, then press `⇧⌘P` on macOS, confirming one overlay switches cleanly between unified search and commands-only and restores focus to the prior pane on Escape.
- **Theme live preview & font/zoom commands:** Run `Switch theme…`, arrow across dark and light themes to confirm live workspace preview and Escape revert, then apply a theme and run `Increase terminal font size` / `Reset terminal font size` and `Zoom in` / `Reset zoom` to verify visual updates and Settings persistence.
- **Scoped dispatch & Settings jump:** From a split chat tab, run `Split pane right` and `Previous chat pane`, and open a Settings page (e.g. `Updates`) from the palette, confirming focus and routing match direct shortcuts.
