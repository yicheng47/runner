# 559 — Pill-scoped command palette

## Starting point

- **Issue:** [#559](https://github.com/yicheng47/runner/issues/559)
- **Branch:** `feat/559-command-palette`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-559-command-palette`
- **Base revision:** `8a5f62ca` (`origin/main`)
- **Design:** `runner/desktop/specs/559-command-palette.pen` in `YeelinksCo/yeelinks_design` at `d30d675` (`ey3mP`, `Q4L1Ln`, `lAIpV`, `d8P9tp`, `c8Hya4`, `CdQjh`, `VoS7S`, `zDAIX`, `xQGYD`, `wSHWK`). `docs/features/559-command-palette.md` wins on behavior and edge cases; the `.pen` file wins on visual tokens, spacing, and icon geometry.

Work only inside `/Users/jason/repos/yicheng47/runner/.worktrees/feat-559-command-palette` with its own Cargo `target/`. The root checkout at `/Users/jason/repos/yicheng47/runner` stays on `main`; do not touch sibling worktree `.worktrees/fix-1154-windows-nerd-font-fallback`.

## Problem and outcome

Runner’s current `⌘K` / `Ctrl+Shift+P` palette (`crates/runner-app/src/surfaces/command_palette.rs`) searches places alongside a handful of fixed commands, leaving most `keymap::entries()` actions (pane splits, zoom, session stop/resume, navigation), terminal font size, theme/mode switching, and direct Settings-page jumps unreachable from the keyboard.

Implement the signed-off pill-scoped command palette in `docs/features/559-command-palette.md`:

1. **One overlay with `PaletteScope` pills (`Root`, `Search`, `SwitchTheme`, `Settings`):** Root is the Command Palette (`Run a command…`) listing all 41 Root entries (26 non-system keymap actions, 3 pill commands, 3 terminal font-size steppers, 5 appearance commands, 4 app/CLI commands). Active scopes render as neutral `P3` deletable capsule pills (`$raised` + `$border-strong`, full pill radius, 12 px command icon in `$text-mid`, 12 px medium label in `$text-hi`, 11 px `×` in `$text-low`, no leading `←`).
2. **Entry points & `Esc` / `Backspace`:** On macOS, `⌘K` and clicking the sidebar button open directly inside `(Search ×)`, while a new rebindable `commands` keymap entry (`⇧⌘P`) opens Root Commands directly. On Windows/Linux, `Ctrl+Shift+P` (`command-palette`) opens Root Commands directly and the sidebar button opens `(Search ×)`. `Backspace` on empty input or clicking `×` pops any active pill back to Root. `Esc` dismisses in one keypress when entered directly into `[Search]`; inside a nested pill pushed from Root, `Esc` reverts any live preview and returns to Root, and a second `Esc` closes.
3. **Three v1 pills:** `[Search]` stays strictly places-only (preserving remote-host scoping) with a Backspace empty-state hint when no places match; `[Switch theme]` lists all 12 themes (`DARK THEMES` / `LIGHT THEMES`) with 14×14 two-color swatches, active checkmark, in-memory live preview on ↑/↓, Enter to persist, and Esc/Backspace to revert; `[Settings]` lists all 16 `SettingsPane` pages in `NAV_GROUPS` order and routes via `enter_settings_pane`.
4. **Glyph & row refresh:** Wire custom `N · Command search` SVG (`command-search.svg`) into the sidebar button and Root input field; refresh rows to 32 px with inline muted context, live rebound shortcut pills, `›` pill chevrons, and group headers replacing the trailing kind-label column.

## Read first

- `AGENTS.md` and `docs/features/559-command-palette.md` (authoritative spec)
- `crates/runner-app/src/surfaces/command_palette.rs` (`CommandPaletteState`, `PaletteDestination`, `PaletteItem`, `open`, `dismiss`, `on_input_key_down`)
- `crates/runner-app/src/surfaces/app_shell/actions.rs` (`show_command_palette`, `sync_theme`, `apply_terminal_palette`, `update_app_settings`) and `crates/runner-app/src/surfaces/app_shell/sidebar.rs`
- `crates/runner-app/src/keymap.rs` (`entries`, `KeymapScope`, `windows_default`) and `crates/runner-app/src/lib.rs` (`actions!`)
- `crates/runner-app/src/surfaces/settings/page/mod.rs` (`NAV_GROUPS`, `SettingsPane`, `enter_settings_pane`, `set_terminal_font_size`) and `appearance.rs` (`set_window_material`)
- `crates/runner-app/src/theme.rs`, `crates/runner-app/src/app_settings.rs`, `crates/runner-app/src/assets.rs`, `crates/runner-app/i18n/{en,zh-hans}.toml`

## Deliverables and boundaries

- **In scope (`crates/runner-app/` and `docs/guide/`):**
  - Add `command-search.svg` (spec 24×24 paths) plus missing Lucide SVGs (`palette`, `zoom-in`, `zoom-out`, `sun-moon`, `type`, `arrow-right`, `rows-2`) to `assets.rs`; update sidebar button and Root field icon.
  - Add macOS `commands` (`⇧⌘P`) keymap entry while keeping `command-palette` id and defaults (`⌘K` macOS, `Ctrl+Shift+P` Win/Linux) so existing rebindings survive.
  - Implement `PaletteScope` + entry-origin tracking, the 41-entry Root catalog, `KeymapScope` gating from captured focus, captured-focus GPUI action dispatch, live-preview `[Switch theme]` pill, `[Settings]` 16-page pill (`NAV_GROUPS`), places-only `[Search]` pill + empty Backspace hint, `serde(default)` persisted recents, and `en.toml` + `zh-hans.toml` strings (keeping English aliases searchable).
  - Add unit and app-harness tests for every requirement in `docs/features/559-command-palette.md#verification`, plus `cargo nextest run --stress-count 20` on any new app-harness tests.
  - Update `docs/guide/guides/chats-and-windows.md`, `docs/guide/reference/keyboard-shortcuts.md`, and their `zh-CN` counterparts.
- **Out of scope:** `runner-daemon`, `runner-core`, `runner-terminal`, `runner-cli` (this PR is `frontend-only`); hidden `>`/`@`/`#` prefix modes; fuzzy scoring; `⇧⌘O` file finder (#1482); active-chat context actions (`Rename`, `Archive`, `Fork`, `Restart`).

## Validation and handoffs

- **Automated (`coder`):** `cargo test -p runner-app`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo clippy --locked --workspace --all-targets --features updater -- -D warnings`, `cargo fmt --all -- --check`, and `cargo nextest run -p runner-app --stress-count 20 -E '<new palette tests>'`. State changed behaviors and why each check covers them.
- **Review (`reviewer`):** Audit against the spec and `AGENTS.md` (non-racing `h.wait(...)` app tests, preview revert on Esc/Backspace, remote-host `[Search]`, i18n parity, guide updates) and confirm live checks for `qa`. Does not run the app.
- **macOS live QA (`qa`):** After clean review, acquire `script/qa-lock acquire --timeout 540`, launch the isolated dev app (`make run`), and run all five checks in `docs/features/559-command-palette.md#live-qa-checks`: (1) `N` glyph in Dark/Light sidebar & Root field; (2) `⌘K`/sidebar `[Search]` one-press `Esc`, `Backspace`/`×` pop to Root, `⇧⌘P` Root open, focus restore; (3) `[Search]` empty Backspace hint; (4) `[Switch theme]` live preview + Esc revert + apply and `[Settings]` page jump; (5) terminal font size, zoom, and split-tab scoped dispatch. Record evidence in `docs/tests/runs/559-command-palette-mac.md`, archive only QA-created test sessions/folders (never disturb pre-existing dev sessions), close the dev app, and release `script/qa-lock release`.
- **PR handoff:** Open PR against `main` with `Fixes #559`, labels `frontend-only`, `risk-medium`, `reviewed` (set by `reviewer` on final head); note Windows/Linux `Ctrl+Shift+P` live gap honestly if untested on Windows (and apply `needs-live-test` only if Windows live verification is required before merge). Fold this brief into an implementation commit.

## Authorization

Jason authorized the `neon trio` (`coder`, `reviewer`, `qa`) on 2026-12-02 to implement #559 on `feat/559-command-palette` on this host, run macOS live QA in the isolated dev app, commit (folding this brief), push, open the PR against `main`, and drive CI green. Stop at the open PR with green CI.
