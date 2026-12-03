# Command palette

Tracking issue: [#559](https://github.com/yicheng47/runner/issues/559). Status: design signed off 2026-12-02 (pill architecture, `N · Command search` glyph, neutral `P3` capsule pills). Design source: `runner/desktop/specs/559-command-palette.pen` at `YeelinksCo/yeelinks_design` commit `d30d675`.

## Motivation

Runner's palette (`crates/runner-app/src/surfaces/command_palette.rs`) already searches places (missions, chats, terminals, roles, crews) alongside a handful of fixed actions. Every other action in `crates/runner-app/src/keymap.rs` — pane splits, zoom, session stop/resume, navigation — and frequent appearance tweaks like theme switching or terminal font size remain unreachable from the keyboard without memorizing shortcuts or opening Settings.

Structuring the overlay around a **root Command Palette** with **scoped pills** (`[Search]`, `[Switch theme]`, `[Settings]`) keeps place search fast and noise-free while giving Runner one uniform, discoverable grammar for both commands and multi-choice pickers — with no hidden `>` prefix syntax to learn.

## Behavior

### One overlay, pill-scoped modes

- **Root (no pill):** The top-level **Command Palette** (`[N glyph] | Run a command…`). Lists single-step commands plus pill-opening commands (`Search…`, `Switch theme…`, `Settings…`).
- **macOS entry points:** **⌘K** and clicking the sidebar button open the overlay pre-scoped inside the **`Search` capsule pill** (`(🔍 Search ×) | Search chats, missions, roles, crews…`). **⇧⌘P** opens straight at **Root Commands** (no pill).
- **Windows and Linux entry points:** **Ctrl+Shift+P** (the existing `windows_default` binding, keeping Ctrl+K and Ctrl+P free for shell readline) opens straight at **Root Commands**; clicking the sidebar button opens inside the **`Search` capsule pill**.
- **Pill visual treatment (P3):** Scoped modes appear as a self-contained neutral capsule (`$raised` fill, `$border-strong` 1 px stroke, full pill radius, padding `3 px 7 px 3 px 9 px`, `6 px` gap) containing the command's own 12 px icon (`$text-mid`: `search`, `palette`, `settings`), a 12 px medium label (`$text-hi`), and an 11 px `×` dismiss icon (`$text-low`), with no separate leading back arrow.
- **Popping and pushing pills:** Pressing **Backspace** on an empty query (or clicking `×` on the pill) pops the active pill and returns to **Root Commands**. Selecting any pill command (`Search…`, `Switch theme…`, `Settings…`) pushes its capsule pill into the input bar (`(icon Label ×) | Filter…`) and clears the query.
- **Escape ergonomics:** When entered directly into **`[Search]`** via `⌘K` or the sidebar button, **Escape** dismisses the overlay in one keypress (returning focus to the prior pane) so `⌘K → Esc` stays instant. Inside a nested pill pushed from Root (`[Switch theme]`, `[Settings]`, or `[Search]` opened from Root), **Escape** reverts any live preview and returns to Root, and a second **Escape** dismisses the overlay. Existing `deferred` z-order, ↑/↓ navigation, hover selection, and launcher-field passthrough in `app_shell.rs` are preserved.

### Sidebar button and field glyph

- The sidebar header button beside the Active view filter replaces the plain `search` magnifier with the custom **Command search** glyph (`N` in `runner/desktop/specs/559-command-palette.pen`): a Lucide-weight 24×24 magnifier (`stroke-width="2"`, round caps and joins) with a `>` prompt chevron centered inside the lens (`M11 3a8 8 0 1 0 0 16 8 8 0 1 0 0-16z`, `M21 21l-4.35-4.35`, `M9.5 8l3.5 3-3.5 3`).
- The glyph ships as one inline monochrome SVG in `crates/runner-app/src/assets.rs` and uses `$text-mid` in the sidebar header and `$text-low` as Root's leading input icon (inside a scoped pill, the capsule replaces the leading icon). It resolves automatically across dark and light themes.
- The sidebar button tooltip stays `Command palette` with the live `command-palette` shortcut (`⌘K` on macOS, `Ctrl+Shift+P` on Windows/Linux).

### The three v1 pills

- **`[Search]` (places only):** Lists **Recents** (recent places) followed by **Missions**, **Chats**, **Terminals**, **Roles**, and **Crews**, matching today's switcher behavior (including remote-host scoping when viewing a remote computer). Stays strictly places-only with zero command clutter. When a query matches no places, an empty-state row shows `No places match "<query>"` and the hint `Press ⌫ Backspace on empty input (or click ×) to run commands`.
- **`[Switch theme]` (12 themes with live preview):** Lists Runner's 12 themes grouped under `DARK THEMES` (Runner, Catppuccin Mocha, Rosé Pine Moon, Tokyo Night, Gruvbox Dark, Solarized Dark) and `LIGHT THEMES` (Runner Light, Catppuccin Latte, Rosé Pine Dawn, Tokyo Night Day, Gruvbox Light, Solarized Light), each with a 14×14 two-color swatch (`bg` + `accent`) and a check on the active theme. Moving ↑/↓ previews the highlighted theme live across the app. Pressing **Enter** persists the selected theme (updating `dark_theme` or `light_theme` and switching `ThemeIntent` if picking across light/dark) and closes the overlay; **Escape** or **Backspace** on an empty filter reverts the preview and returns to Root.
- **`[Settings]` (16 Settings pages):** Lists all 16 current `SettingsPane` pages grouped in exact `NAV_GROUPS` order matching Runner's Settings sidebar (`APP`: General, Appearance, Notifications, Missions, Terminal, Keyboard shortcuts, Archived; `SIDE PANEL`: Panel, Files; `INTEGRATIONS`: Agents, Usage; `CLOUD`: Account, Remote access; `SYSTEM`: Privacy, Updates, About). Selecting a row opens Settings directly on that page via `enter_settings_pane`.

### Root command catalog

Single-step actions stay flat at **Root** (41 command definitions total — 40 visible at most since Install/Uninstall CLI are mutually exclusive, plus scope gating):

- **Pill commands (3):** **Search…** (`Places only`, live `⌘K` shortcut on macOS + trailing `›`), **Switch theme…** (current theme name + `12 themes` context + `›`), and **Settings…** (`16 pages` context + `›`).
- **Workspace & Create (6, Global keymap):** **New tab** (`⌘N`), **New terminal** (`⌘T`), **New mission** (`⇧⌘M`), **New window** (`⇧⌘N`), **Close tab** (`⌘W`), and **Open settings** (`⌘,`).
- **Panes & Sessions (6, Global keymap):** **Split pane right** (`⌘D`), **Split pane down** (`⇧⌘D`), **Maximize pane** (`⇧⌘↩`), **Stop focused session** (`⇧⌘X`), **Resume focused session** (`⇧⌘R`), and **Toggle session info** (`⌘I`).
- **Navigation & View (5, Global keymap):** **Search files** (`⇧⌘O`), **Toggle sidebar** (`⌘S`), **Switch sidebar view** (`⌘.`), **Previous page** (`⇧⌘[`), and **Next page** (`⇧⌘]`).
- **Scope-gated (6, shown only when focus matches `KeymapScope`):** **Previous chat pane** (`⌘[`, `ChatSplit`), **Next chat pane** (`⌘]`, `ChatSplit`), **Toggle mission terminal drawer** (`⌥F12`, `Mission`), **Previous mission tab** (`⌘[`, `Mission`), **Next mission tab** (`⌘]`, `Mission`), and **Find in terminal** (`⌘F`, `Terminal`).
- **Zoom & Terminal font (6):** **Zoom in** (`⌘+`), **Zoom out** (`⌘-`), **Reset zoom** (`⌘0`) (from `keymap::entries()`, showing current zoom % as muted context), and **Increase terminal font size**, **Decrease terminal font size**, **Reset terminal font size** (stepping `TERMINAL_FONT_SIZE_MIN..=TERMINAL_FONT_SIZE_MAX`, 8–32 px, default 13 px, showing current px size as muted context).
- **Appearance (5):** **Toggle light / dark mode** (current mode as muted context), **Switch to dark mode**, **Switch to light mode**, **Use system mode (Auto)**, and **Toggle window material** (`Glass` / `Solid`, macOS only).
- **App & CLI (4):** **Check for updates**, **Show Runner update** (shown only when an update is available/ready, with version context), and **Install runner CLI** / **Uninstall runner CLI** (conditional on current `RunnerCommandStatus`).

Excluded from Root: system menu items (`Quit Runner`, `Quit and Stop Sessions`, `Hide Runner`, `Hide Others`, `Minimize`, `Close window`, `Toggle fullscreen`), `Copy selection`, `Paste`, `Go to tab 1–9`, and the palette's own shortcuts (`Command palette`, `Commands`). Every keymap entry displays the user's live resolved shortcut after rebindings (and Windows/Linux defaults via `windows_default`).

### Scope gating

Commands that depend on focus follow `KeymapScope`, evaluated against the focus captured when the palette opens (the same target action dispatch uses): `Global` commands are always listed; `ChatSplit` commands (`Previous chat pane`, `Next chat pane`) only while a split chat tab is focused; `Mission` commands (`Toggle terminal drawer`, `Previous mission tab`, `Next mission tab`) only inside a mission workspace; `Terminal` commands (`Find in terminal`) only while a terminal pane has focus.

### Row anatomy

Each row is 32 px tall: leading 14 px icon (provider mark, kind icon, or 14 px two-color theme swatch) · title in body weight (`$text-hi`) · optional muted inline context (`$text-low`: project, crew, folder, or current value such as `Runner`, `Dark`, `13 px`, `16 pages`) · trailing live shortcut pill (`$bg`, `$text-low`), trailing `›` chevron for pill commands, or both (`⌘K ›` on `Search…`). The old trailing kind-label column is removed because group headers carry the kind.

### Ordering, recents, and matching

- **Empty query in `[Search]`:** `RECENTS` (up to 5 recent places), then `MISSIONS`, `CHATS`, `TERMINALS`, `ROLES`, and `CREWS`.
- **Empty query at Root:** `RECENTS` (up to 5 recent commands), then the focused surface's scope group (`SPLIT TAB`, `MISSION`, or `TERMINAL`), then `COMMANDS` (pill entries, appearance/font, zoom, general actions, app/CLI).
- **Recents persistence:** Stored in `ui-settings.json` with separate recent command and recent place lists (`serde(default)` empty so existing files load unchanged). Entries that no longer resolve are dropped silently on read.
- **Typing:** Case-insensitive word-substring matching within the active scope (places inside `[Search]`, themes inside `[Switch theme]`, pages inside `[Settings]`, commands at Root). Every whitespace-separated query word must appear in the item's title, context, or English alias (so localized UIs still match English command names). No fuzzy scoring. Matching items stay grouped by kind, with groups ordered by their best match tier: a title word starting with the query, then a title containing it, then other text.

### Running a command

Selecting a keymap command dispatches the same GPUI action its shortcut dispatches (`window.dispatch_action`) to the focus captured before the palette opened, then dismisses. Appearance, font-size, CLI, update, and Settings-page commands call the same app-store / settings handlers the Settings UI uses so state stays in sync and persists to `ui-settings.json`.

### Keymap entries

- **`command-palette`** keeps its existing id, title (`Command palette`), and defaults (`⌘K` on macOS opening `[Search]`, `Ctrl+Shift+P` on Windows/Linux opening Root Commands), so saved user rebindings survive unchanged.
- **`commands`** (macOS only; on Windows/Linux `Ctrl+Shift+P` already opens Root Commands) is added as a rebindable `Global` entry titled `Commands`, description `Open the command palette at root commands.`, default `⇧⌘P`.

## Non-goals

- Hidden prefix syntax (`>`, `@`, `#`, `?`) or chord sequences.
- Fuzzy scoring or learned ranking beyond the recent lists.
- Moving the **⇧⌘O** file finder into the command palette (it remains its own overlay; placement is tracked in #1482).
- Active-chat lifecycle context commands (`Rename chat`, `Archive chat`, `Fork chat`, `Restart session`, `Stop all sessions in this tab`) — deferred to a follow-up so v1 stays tight around global actions, zoom, font size, appearance/themes, and settings.
- A menu bar mirror of the full command list.

## Design

`runner/desktop/specs/559-command-palette.pen` in `YeelinksCo/yeelinks_design`:

- `ey3mP` — `559 · Search pill — ⌘K or sidebar button (empty)`
- `Q4L1Ln` — `559 · Search pill — typing (places only)`
- `lAIpV` — `559 · Root — Command palette (⇧⌘P, Ctrl+Shift+P, or Backspace)`
- `d8P9tp` — `559 · Pill — Switch theme… (live preview)`
- `c8Hya4` — `559 · Pill — Settings… (16 pages)`
- `CdQjh` — `559 · Light — Settings pill (typing)`
- `VoS7S` — `559 · Sidebar glyph — N · Command search (chosen)` (Dark + Light, inline SVG paths)
- `zDAIX` — `559 · Decisions for sign-off`
- `xQGYD` — `559 · Search pill — empty fallback & keyboard flow`
- `wSHWK` — `559 · Complete v1 command catalog (all 41 root entries + 3 pills)`

## Guide pages affected

- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` (pill architecture: `[Search]` on `⌘K` / sidebar button, Backspace to Root Commands, `⇧⌘P` / `Ctrl+Shift+P`, `[Switch theme]` and `[Settings]` pills, font-size and zoom commands)
- `docs/guide/reference/keyboard-shortcuts.md` and `docs/guide/zh-CN/reference/keyboard-shortcuts.md` (macOS `Commands` `⇧⌘P` entry and updated palette behavior across macOS and Windows/Linux)

## Implementation Phases

1. **Pill state machine & Root command registry.** Refactor `command_palette.rs` around an explicit `PaletteScope` (`Root`, `Search`, `SwitchTheme`, `Settings`) with entry-origin tracking (direct entry into `Search` vs nested pill pushed from `Root`) for `Esc`/`Backspace` rules; build the Root command catalog from `keymap::entries()`, appearance/font actions (including terminal font-size steppers and mode toggles), app/CLI actions, and the 3 pill entries; add the macOS `commands` (`⇧⌘P`) keymap entry; wire captured-focus dispatch, scope gating, and recents persistence.
2. **Pills, live theme preview, and visual polish.** Implement the `[Search]` places-only view + Backspace empty-state fallback, the `[Switch theme]` live-preview picker with two-color swatches and Escape/Backspace revert, and the `[Settings]` 16-page picker; update the sidebar and Root field glyph to `N · Command search` in `assets.rs`; update the row layout (inline context, live shortcut pills, `›` chevrons, group headers); update the affected `docs/guide/` pages.

## Verification

### Automated

- Unit and app-harness tests covering: `⌘K` opening `[Search]` (and one-press `Esc` dismissing immediately); `Backspace` on empty input (and clicking `×`) popping `[Search]` to Root Commands; `⇧⌘P` (macOS) / `Ctrl+Shift+P` (Windows/Linux) opening Root directly; `[Search]` staying places-only and rendering the Backspace hint when no places match; every non-system keymap entry appearing at Root with its live rebound shortcut; scope gating (`ChatSplit`, `Mission`, `Terminal`); `Zoom in` / `Zoom out` / `Reset zoom` and `Increase` / `Decrease` / `Reset terminal font size` updating settings; `[Switch theme]` live preview on ↑/↓, Enter persisting, and Escape/Backspace reverting to Root; `[Settings]` opening each of the 16 `SettingsPane` pages; recents persistence with missing-key serde default; group match-tier ordering; `make verify` green.

### Live QA checks (required)

- **Sidebar glyph & header alignment (Dark + Light):** Confirm `N · Command search` sits cleanly beside the Active view filter at 14 px in both Runner Dark and Runner Light, with the `Command palette` tooltip and live shortcut, because `assets.rs` and the sidebar header icon change.
- **Pill transitions, `Backspace`, and `Esc`:** Click the sidebar button and press `⌘K` to open `[Search]`; verify `Esc` closes in one keypress; reopen `[Search]`, hit `Backspace` to pop to Root Commands, confirm `⇧⌘P` (macOS) / `Ctrl+Shift+P` (Windows/Linux) opens Root directly, and confirm focus returns to the prior pane on dismiss.
- **Search empty fallback:** Inside `[Search]`, type a command name like `zoom` that matches no place, confirm the empty-state Backspace hint renders cleanly, and confirm clearing + `Backspace` transitions to Root where `Zoom in / out / reset` appear.
- **`[Switch theme]` live preview & `[Settings]` pill:** From Root, open `Switch theme…`, arrow across dark and light themes to confirm live workspace preview and `Esc` revert back to Root, then apply a theme; open `Settings…`, filter to `Updates`, and confirm it opens Settings → Updates.
- **Font size, zoom, and scoped dispatch:** Run `Increase terminal font size` / `Reset terminal font size`, `Zoom in` / `Reset zoom`, and `Split pane right` / `Previous chat pane` from a split chat tab, verifying visual changes, focus preservation, and Settings persistence.
