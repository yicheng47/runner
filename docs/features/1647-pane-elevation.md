# Elevated dark panes, hairline borders, slim headers, and seamless light pane headers

Tracking issue: [#1647](https://github.com/yicheng47/runner/issues/1647)

Design source: `runner/desktop/specs/1647-pane-elevation.pen` in the private `YeelinksCo/yeelinks_design` repo (commit `29eded2`), with exported previews under `runner/desktop/specs/exports/1647-pane-elevation/` (`board1-pane-feel-options.png`, `board2-detail-sheet.png`, `board3-option-b-major-screens.png`, `board4-settings-pages.png`, `board5-dark-neutral-options.png`). Signed-off nodes: default **Runner** (True Carbon palette, `Z9PINt` on Board 5 `t6IlkP`, reflected across Board 4 `GsmAk`), new **Runner Midnight** built-in dark theme (Midnight Slate palette, `gZv75` on Board 5 `t6IlkP`, also illustrated across Boards 1–3 `v4zDE` / `ez6Zm` / `l6r5x`), elevated-sheet layout and chrome (`v4zDE` / `ez6Zm` / `l6r5x`), and the full-accent `square-plus` sidebar New Tab icon (`y2dW7F` / `P2MWzs`). Where any earlier board text differs from the token tables below, **this spec wins**.

Runner Midnight was removed by [#1649](https://github.com/yicheng47/runner/issues/1649) before any release; its rows below are historical.

## Problem

Runner's dark pane islands currently feel heavier and more recessed than native macOS terminal workspaces for five compounding reasons:

1. **Inverted dark elevation polarity:** every dark theme sets `sidebar` lighter than `bg` (for example `CARBON` has `sidebar: 0x272930` framing `bg: 0x15161b`), so panes sit inside a brighter frame as dark sunken wells instead of floating as elevated sheets over a darker window shell.
2. **Thick 1 pt solid borders and 12 px outer corners:** `.border_1()` draws 2 physical pixels on Retina displays, and `12 px` island corners inside `6–8 px` outer margins lack concentricity.
3. **Heavy pane headers and stacked vertical padding:** the `40 px` pane header, filled `raised` Claude account chip, `|` header dividers, `2.0`-stroke icons, and stacked padding (`12 px` top/bottom in `TerminalSurface` plus `8 px` bottom padding on the pane island) push terminal row 0 down to `52 px` and leave a `20 px` bottom chin.
4. **Harsh unfocused split dimming:** `UNFOCUSED_PANE_OPACITY` (`0.7`) dims unfocused split panes heavily while leaving their header controls at full brightness.
5. **Light-mode cool/warm pane seam:** in default Runner Light, `PANE_ISLAND` paints its background with cool gray `theme::bg()` (`0xf2f3f5`) while the terminal body underneath paints warm cream `ROSE_PINE_DAWN.background` (`0xf5f1eb`), creating a visible two-tone header band above every light session pane.

Separately, the sidebar header's two-tone `new-tab-box.svg` + `new-tab-plus.svg` icon reads busier than the rest of the views-first header and is replaced with a single thin-stroke (`1.5`) full-accent `square-plus` icon, and `Settings → Sidebar`'s Status dropdown currently uses `theme::chrome()` instead of `theme::bg()` like `StyledSelect`.

## Design and behavior

### 1. Elevated dark palette ladder (True Carbon default, new Runner Midnight, and all five other dark themes)

Update default `CARBON` (`DarkTheme::Runner`) in `crates/runner-app/src/theme.rs` and `palette::RUNNER` in `crates/runner-terminal/src/palette.rs` to the signed-off **True Carbon** ladder (lifted one notch lighter with `fg_3` adjusted to preserve faint legibility while keeping `fg`/`fg_2` and brand/semantic accents unchanged), and add **`Runner Midnight`** (`DarkTheme::RunnerMidnight`, key `"runner-midnight"`, label `"Runner Midnight"`, `ThemeVariant::RunnerMidnight`, `RUNNER_MIDNIGHT`, `palette::RUNNER_MIDNIGHT`) immediately after `DarkTheme::Runner` in `DarkTheme::ALL` as a deeper cool indigo-slate dark theme:

| Token | Shipped `CARBON` | Signed-off `CARBON` (default `Runner`) | New `RUNNER_MIDNIGHT` (`Runner Midnight`) |
|---|---|---|---|
| `sidebar` | `0x272930` | `0x15161a` | `0x111318` |
| `sidebar_selected` | `0x333640` | `0x222329` | `0x1d2028` |
| `sidebar_selected_border` | `0x3b3e49` | `0x30323a` | `0x2a2e39` |
| `surface_selected` | — (reused `sidebar_selected`) | `0x363842` | `0x313644` |
| `bg` | `0x15161b` | `0x1c1d23` | `0x181a22` |
| `panel` | `0x1d1e23` | `0x24262d` | `0x20232d` |
| `raised` | `0x272930` | `0x2d2f38` | `0x282c38` |
| `seg_selected` | `0x2e3038` | `0x363842` | `0x313644` |
| `seg_selected_border` | `0x3b3e48` | `0x484b58` | `0x424758` |
| `line` | `0x272930` | `0x2b2d36` | `0x262934` |
| `line_strong` | `0x2a2c33` | `0x393c47` | `0x333846` |
| `fg` / `fg_2` / `fg_3` | `0xdcdce0` / `0x9a9ba5` / `0x5a5c66` | `0xdcdce0` / `0x9a9ba5` / `0x636570` | `0xe2e3e8` / `0x9699a6` / `0x5d6170` |
| `accent` / `accent_ink` | `0x00ff9c` / `0x001f10` | unchanged | `0x00ff9c` / `0x001f10` |
| `warn` / `danger` / `info` | `0xffb020` / `0xff4d6d` / `0x39e5ff` | unchanged | `0xffb020` / `0xff4d6d` / `0x39e5ff` |

In `crates/runner-terminal/src/palette.rs`, update `palette::RUNNER.background`, `palette::RUNNER.cursor_accent`, and `palette::RUNNER.ansi[0]` from `rgb(0x15, 0x16, 0x1b)` to `rgb(0x1c, 0x1d, 0x23)` so the default Runner terminal ground matches `CARBON.bg` seamlessly. Add `palette::RUNNER_MIDNIGHT` copying `palette::RUNNER` with `background`, `cursor_accent`, and `ansi[0]` set to `rgb(0x18, 0x1a, 0x22)`, `foreground` and `ansi[7]` set to `rgb(0xe2, 0xe3, 0xe8)`, `selection` set to `rgb(0x3b, 0x3f, 0x4e)`, and `ansi[8]` set to `rgb(0x5d, 0x61, 0x70)`. Wire `ThemeVariant::RunnerMidnight` across `theme.rs` (`ThemeVariant::ALL`, `terminal_palette`, `colors_for`, `avatar_colors_for`), `crates/runner-app/src/surfaces/command_palette/catalog.rs`, and `crates/runner-app/src/surfaces/settings/page/appearance.rs` (`theme_card_selectors`, `preview_tokens`). Keep `theme::find_highlight().text` readable on dark themes (`0x18191f` or existing dark ink — update `find_highlights_match_the_signed_off_tokens` if changed). In `theme::chrome()`, dark Glass uses `with_alpha(sidebar(), 0.89)` (light Glass stays `0.90`).

Flip the other five dark palettes in `crates/runner-app/src/theme.rs` so all seven dark themes share the elevated-sheet polarity (`luminance(sidebar) < luminance(bg)`) while keeping each theme's `bg`, `panel`, `raised`, `seg_selected`, text, accent, and terminal palette unchanged:

| Dark theme | `bg` (unchanged) | New `sidebar` | New `sidebar_selected` | New `sidebar_selected_border` | New `surface_selected` |
|---|---|---|---|---|---|
| `CATPPUCCIN_MOCHA` | `0x1e1e2e` | `0x181825` | `0x262637` | `0x36364c` | `0x585b70` |
| `ROSE_PINE_MOON` | `0x232136` | `0x1b192b` | `0x28253d` | `0x393552` | `0x44415a` |
| `TOKYO_NIGHT` | `0x1a1b26` | `0x13151f` | `0x212435` | `0x323750` | `0x3b4261` |
| `GRUVBOX_DARK` | `0x282828` | `0x1d2021` | `0x2e2b2a` | `0x433e3c` | `0x504945` |
| `SOLARIZED_DARK` | `0x002b36` | `0x002029` | `0x05303b` | `0x124856` | `0x165363` |

Because flipping dark sidebars lowered `sidebar_selected` below `panel` and `raised`, separate interior selection/hover (`ThemeColors.surface_selected` / `theme::surface_selected()`) from left-sidebar `sidebar_selected()`. All six light palettes set `surface_selected` equal to their existing `sidebar_selected` and keep every existing light color unchanged. Keep left-sidebar chrome (`chrome_selected()`, `appearance.rs` mini-sidebar thumbnail, `platform_ui/desktop.rs` titlebar hover, and `surfaces/sidebar/project_editor.rs`) on `sidebar_selected()`, switch interior selection/hover surfaces (menus, selects, right-panel Files/Changes rows, pickers, launcher rows, usage popover, updates badge, and pane info items) to `theme::surface_selected()`, and paint the active `[Code | Diff]` pill in `files/open_file/render.rs` with `theme::raised()` to match `[Unified | Split]`.

In **Settings → Appearance** (`crates/runner-app/src/surfaces/settings/page/appearance.rs`), render each theme gallery as a single-row horizontal scrollable slider (`ScrollHandle` per gallery, `144 px` fixed-width cards with `8 px` gaps, `restrict_scroll_to_axis` on both the strip and the vertical Settings scroll column so vertical and horizontal gestures never cross-scroll). Raise `APPEARANCE_CONTENT_MAX_WIDTH` to `932 px` so all six Light cards fit on one row with zero overflow at desktop width (`1280+ px`), while the seven Dark cards scroll horizontally on a single row instead of wrapping a lonely 7th card (`Solarized Dark`) onto a second row, and narrower or zoomed viewports also stay single-row. When a gallery overflows horizontally, show subtle `theme::panel()` edge fades (`28 px`) on overflowing sides and compact `<` / `>` step buttons (`22×22 px`) beside the gallery header meta text (with disabled states at the start/end); keep keyboard focus (`Tab` / `Shift+Tab`) and theme selection (including re-entering Appearance with an off-screen saved theme) scrolling the active card into full view with padding and fade clearance. All seven dark theme gallery cards automatically reflect the new darker-sidebar polarity via `theme::colors_for(variant)`.

### 2. Physical 1-device-pixel hairline borders and concentric island corners

Add shared island styling helpers in `crates/runner-app/src/ui/work_card.rs`:

- `ISLAND_CORNER_RADIUS: f32 = 10.` (`rems(10. / 16.)`, reduced from `12 px`).
- `ISLAND_TOP_MARGIN: f32 = 7.`, `ISLAND_MARGIN: f32 = 6.`, `ISLAND_GAP: f32 = 5.` (keeping traffic-light alignment on macOS and updating any layout/min-size tests referencing these constants).
- `island_hairline(window: &Window) -> Pixels`: `px(1. / window.scale_factor().max(1.))` — paints 1 physical device pixel (`0.5 pt` on 2× Retina, `1 px` on 1× displays).
- `island_border_color(focused: bool) -> Hsla`:
  - Dark themes: `with_alpha(gpui::white(), 0.25)` when focused, `with_alpha(gpui::white(), 0.10)` at rest.
  - Light themes: `with_alpha(theme::text(), 0.22)` when focused, `with_alpha(theme::text(), 0.10)` at rest.

Apply `ISLAND_CORNER_RADIUS`, `island_hairline(window)` (`.border(island_hairline(window))`), and `island_border_color(...)` consistently across every workspace island shell:

- `work_card` (`crates/runner-app/src/ui/work_card.rs`, used by Settings, Roles/Crews, and work-card pages) — pass `window` or apply hairline via helper, using unfocused `island_border_color(false)`.
- `PANE_ISLAND` (`crates/runner-app/src/surfaces/panes/pane.rs`) — `island_border_color(focused)`.
- `LAUNCHER_PAGE` (`crates/runner-app/src/surfaces/panes/tab.rs`) — `island_border_color(false)`.
- `CHAT_SIDE_PANEL` (`crates/runner-app/src/surfaces/panes/header.rs`) — `island_border_color(false)` when rendered as an island or sheet.
- `MISSION_ISLAND`, `MISSION_DRAWER_ISLAND`, and `MISSION_RAIL` (`crates/runner-app/src/surfaces/mission_workspace/view.rs` and `rail.rs`) — `island_border_color(focused)` on `MISSION_ISLAND`/`MISSION_DRAWER_ISLAND` and `island_border_color(false)` on `MISSION_RAIL`.

Keep inner card borders inside pages (`SettingsCard`, theme gallery container, dialogs, popovers) on their existing `1 px` `theme::border()` treatment so only the outer island shells carry the hairline rim. Update `archived_chat` header top corner radii (`11 px` → `9 px` or `10 px` clipped by `overflow_hidden`) where needed so inner radii match `10 px` islands cleanly.

### 3. Slimmed 34 px pane header, quiet metadata, no vertical dividers, and trimmed terminal padding

- **Pane, drawer, and right side panel header height:** reduce `PANE_HEADER_HEIGHT`, `pane.rs` header height, `TERMINAL_DRAWER_HEADER_HEIGHT` (`crates/runner-app/src/surfaces/panes/drawer.rs`), and the right side panel top header row (`rail_header` in `crates/runner-app/src/surfaces/files/mod.rs` and `FILE_TAB_STRIP` in `crates/runner-app/src/surfaces/files/open_file/render.rs`) from `40 px` to `34 px` (`rems(34. / 16.)`) so adjacent chat, drawer, and right-panel headers share one slim rhythm. Proportionally scale the right side panel header controls (`TAB_HEIGHT = 24.`, `strip_button` `24×24`, `render_code_diff_switch` `24 px`, `activity_button` `24×24` tile with `14 px` icon and `3 px` dirty-dot inset, and `IconButtonSize::Sm` for maximize and collapse buttons). Keep macOS collapsed-sidebar titlebar spacing and `opening_window_minimum` (`crates/runner-app/src/surfaces/windowing/windows.rs`) consistent with the `34 px` header and `ISLAND_TOP_MARGIN = 7.`.
- **Trimmed terminal body padding and rounded bottom layers:** in `TerminalSurface::render` (`crates/runner-app/src/surfaces/panes/drawer.rs`) and `render_mission_drawer_terminal` (`crates/runner-app/src/surfaces/mission_workspace/view.rs`), replace `.py_3().pl_3().pr_1()` with `.pt(rems(4. / 16.)).pb(rems(10. / 16.)).pl_3().pr_1()`, and remove the redundant `.pb(rems(8. / 16.))` bottom chin from `PANE_ISLAND` (`pane.rs`) and `MISSION_DRAWER_ISLAND` (`mission_workspace/view.rs`). Because GPUI's `overflow_hidden` clips to a rectangle rather than rounded arcs, round the bottom corners of opaque bottom-reaching inner layers (`PANE_ISLAND` terminal body/fallbacks, `TerminalSurface`, `MISSION_DRAWER_ISLAND` terminal body/surface/fallback, `MISSION_FEED`, mission terminal panes, and archiving overlay) using `island_inner_corner_radius(window)` (`rems(ISLAND_CORNER_RADIUS / 16.) - island_hairline(window)`) so the shell shows cleanly outside both `10 px` bottom corner arcs while `10 px` bottom grid padding keeps terminal cells strictly above the curve. Update PTY row estimation formulas (`crates/runner-app/src/surfaces/chat/attachment.rs`, `crates/runner-app/src/surfaces/mission_workspace/attach.rs`), maximized-split size estimation (`restored_pane_size`), and mission drawer take-back measurement (`measure_panes_with_padding` at `4 px` / `10 px`, keeping mission member slots at `12 px` / `12 px`) to match the new header height, hairline border, and padding.
- **Borderless Claude account metadata:** in `account_chip` (`crates/runner-app/src/surfaces/panes/panel.rs`) and its width calculation in `pane.rs`, replace the filled `raised` pill (`bg(theme::raised())`, `px_2()`, `rounded_sm()`) with quiet borderless metadata `· <account>` in `theme::faint()` (preserving the `CHAT_ACCOUNT_CHIP` debug selector and truncation budget).
- **Remove vertical `|` dividers in pane headers:** remove `PANE_LIFECYCLE_DIVIDER` from `pane_lifecycle_slot` (`crates/runner-app/src/ui/agent_status.rs`) and remove the `1 px` vertical separator in `render_island_panel_toggle` (`crates/runner-app/src/surfaces/panes/header.rs`), separating control groups with clean horizontal gap spacing instead.
- **Thinner `1.5` stroke chrome icons:** update the pane header and sidebar chrome SVG icons in `crates/runner-app/src/assets.rs` from `stroke-width="2"` to `stroke-width="1.5"` (`columns-2.svg`, `rows-2.svg`, `maximize-2.svg`, `minimize-2.svg`, `close.svg`, `square.svg`, `circle-stop.svg`, `circle-play.svg`, `panel-right-hidden.svg`, `panel-right-open.svg`, `panel-left-hidden.svg`, `panel-left-open.svg`, `chevron-down.svg`, `grip-vertical.svg`, `command-search.svg`, `square-plus.svg`).
- **Softer unfocused split dimming:** raise `UNFOCUSED_PANE_OPACITY` (`crates/runner-app/src/surfaces/panes/mod.rs`) from `0.7` to `0.85`. On unfocused panes inside a split (`grouped && !focused`), quiet the pane header action icons (right-side split/maximize/close/panel-toggle cluster and lifecycle control) to `0.42` opacity at rest, brightening to `1.0` on `pane-header` group hover (`group_hover("pane-header", |el| el.opacity(1.))`).

### 4. Seamless light-mode session pane headers

In `crates/runner-app/src/surfaces/panes/pane.rs`, when a pane renders a live or attached session (`!start_surface_visible(Some(layout)) && entry.is_some()`), paint the `PANE_ISLAND` container `.bg(...)` with `terminal_background` instead of `theme::bg()` whenever the active terminal palette matches the app theme's light/dark polarity (`terminal_style.palette.is_light() == theme::active_variant().is_light()`). In default Runner Light, both the `34 px` header and the terminal body paint `#F5F1EB` (Rosé Pine Dawn cream), eliminating the two-tone cool/warm seam while keeping non-terminal islands (Launcher, Settings, Right Sidebar, Mission workspace, Crews/Roles) on crisp `theme::bg()` (`#F2F3F5`). If a future or custom mismatch ever pairs a dark terminal palette with a light app theme (or vice versa), fall back to `theme::bg()` so header text and icons remain legible.

### 5. Full-accent `square-plus` sidebar New Tab icon and Settings → Sidebar control fill

- Add `square-plus.svg` (`stroke-width="1.5"`, rounded `rx="3"` square frame with centered plus matching `y2dW7F`) to `crates/runner-app/src/assets.rs` and replace the stacked `new-tab-box.svg` + `new-tab-plus.svg` icon in both the real sidebar header (`crates/runner-app/src/surfaces/app_shell/sidebar.rs`) and the Settings → Sidebar live preview (`crates/runner-app/src/surfaces/settings/page/sidebar.rs`). Render the icon in `theme::accent()` at rest, selected, and hover (removing the now-unused `new-tab-box.svg` and `new-tab-plus.svg` assets and updating `assets.rs` tests).
- In `crates/runner-app/src/surfaces/settings/page/sidebar.rs`, change `status_trigger` (`render_sidebar_settings_body`) and the unchecked status checkbox (`render_sidebar_status_popup`) from `.bg(theme::chrome())` to `.bg(theme::bg())` so they match `StyledSelect` and stay recessed inside `#24262D` Settings cards instead of dropping darker or turning translucent under Glass.

## Affected documentation

Update both languages in the same pull request per `AGENTS.md`:

- `docs/guide/guides/appearance.md` and `docs/guide/zh-CN/guides/appearance.md`: list **Runner Midnight** in the Dark mode theme list (7 dark themes total, 6 light themes), note that dark themes elevate workspace islands over a darker sidebar shell, and note that Runner Light's session pane headers blend seamlessly with the cream terminal ground while non-terminal surfaces keep cool gray.
- `docs/guide/guides/chats-and-windows.md`, `docs/guide/zh-CN/guides/chats-and-windows.md`, `docs/guide/concepts/missions.md`, and `docs/guide/zh-CN/concepts/missions.md`: update pane and right-sidebar header height (`34 px`), island gutter (`5 px`), and theme count (`13`) prose so guide copy matches the shipped UI.

## Non-goals

- No changes to daemon (`runnerd`), CLI (`runner`), SQLite schema, client protocol, or terminal emulation (`libghostty-vt`) — this change is `frontend-only` (`runner-app` plus the `palette::RUNNER` background constants in `runner-terminal`).
- No redesign of Settings layout, Right Sidebar file viewer, Mission Workspace structure, or Launcher workflow beyond inheriting the updated palette tokens, hairline island borders, and `10 px` island corners.
- No changes to any of the six Light palettes' `ThemeColors`.
- No changes to macOS traffic light coordinates or Windows/Linux caption bar height.

## Validation

### Automated checks

- `cargo test -p runner-terminal palette` (updated `palette::RUNNER` background/cursor_accent/ansi[0] expectations).
- `cargo test -p runner-app` covering `theme` contrast/token invariants, `assets`, `panes`, `app_shell`, `settings`, `mission_workspace`, `agent_status`, and `theme_snapshot` assertions.
- Add or update unit/visual tests proving:
  - Every dark `ThemeVariant` (all 7, including `Carbon` and `RunnerMidnight`) has `luminance(sidebar) < luminance(bg)` and `luminance(surface_selected) > max(luminance(bg), luminance(panel), luminance(raised))`, every light `ThemeVariant` has `luminance(surface_selected) < min(luminance(bg), luminance(panel), luminance(raised))`, every dark theme round-trips `DarkTheme::parse(dark.key())`, appears in the Command Palette theme switcher, and passes all `segmented_selection_tokens_stay_distinct_and_readable_across_all_themes` contrast gates.
  - `Settings → Appearance` renders each theme gallery as a single-row horizontal slider (`144 px` equal-width cards, no multi-row wrap): all 6 Light cards fit on one row with zero overflow at desktop width (`1440×900`), the 7 Dark cards stay on one row with `<` / `>` header step buttons and edge fades reaching `Solarized Dark`, narrower/zoomed viewports (`960×700@1.0`, `1440×900@1.3`, EN and `zh-CN`) keep single-row sliders with non-overlapping headers and untruncated labels, and keyboard `Tab` focus plus re-entering Appearance scroll off-screen cards into view cleanly.
  - `island_hairline` scales inversely with `window.scale_factor()` (`0.5 px` at 2×, `1.0 px` at 1×), `island_inner_corner_radius` stays concentric across scales and zooms, `island_border_color` returns focused vs unfocused alpha rims for dark and light, opaque bottom-reaching terminal containers carry concentric `rounded_b`, and mission drawer take-back measurement matches the `4 px` / `10 px` painted grid at a row boundary while mission member slots retain `12 px` / `12 px`.
  - Session panes in Runner Light paint the pane island ground with `ROSE_PINE_DAWN.background` (`#F5F1EB`) while Launcher and non-terminal islands keep `RUNNER_LIGHT.bg` (`#F2F3F5`).
  - `UNFOCUSED_PANE_OPACITY == 0.85`, `account_chip` renders without `raised` background fill, `pane_lifecycle_slot` renders without a vertical divider, and `square-plus.svg` loads and renders in the sidebar header.
- Full workspace `make verify` (`check`, `test`, `clippy`, `fmt-check`).

### Live macOS QA checks (`docs/tests/runs/1647-pane-elevation-mac.md`)

All checks are directly tied to visual/UI behavior changed by `#1647` and run in the isolated development build (`make run`) under `script/qa-lock`:

1. **Dark Solid & Glass 2-pane split (True Carbon):** verify elevated `#1C1D23` panes floating over darker `#15161A` sidebar, crisp `0.5 pt` Retina hairline borders with focused pane brighter than unfocused, `10 px` concentric corners with clean bottom corner arcs exposing the darker shell (no rectangular corner bleed), `34 px` header with no `|` dividers, `0.85` unfocused body dimming, quiet unfocused header action icons brightening on hover, trimmed top/bottom terminal padding without bottom-corner clipping, and full-accent `square-plus` sidebar New Tab icon.
2. **Dark theme switch & Appearance slider check (Runner Midnight / Catppuccin Mocha / Tokyo Night / Gruvbox Dark / Solarized Dark):** switch dark themes in **Settings → Appearance** (and via the Command Palette) and confirm **Runner Midnight** renders its cool indigo-slate `#111318 → #181A22 → #20232D` ladder with `#00FF9C` mint, every dark theme renders a darker sidebar behind an elevated workspace, the Light gallery fits all 6 cards on a single row with zero overflow at desktop width while the 7-card Dark gallery stays on a single horizontal row with subtle edge fades and `<` / `>` step controls (no row-2 wrap), horizontal scrolling / `<` `>` stepping / keyboard `Tab` cleanly reveal and select `Solarized Dark`, and interior row/menu selection highlights (`surface_selected`) lift clearly above `panel`/`raised` instead of sinking darker.
3. **Runner Light single + split session panes vs Launcher:** switch to Runner Light and confirm active chat/shell panes render a seamless `#F5F1EB` header-to-terminal surface with crisp dark hairlines (`0.5 pt`) and clean bottom corner arcs while Launcher, Right Sidebar, and Settings stay on `#F2F3F5` cool gray.
4. **Settings pages (Appearance, General, Sidebar) in Dark and Light:** confirm True Carbon `#15161A → #1C1D23 → #24262D` hierarchy, recessed `#1C1D23` inputs/selects/steppers/segmented tracks, `#363842` active segments, `Settings → Sidebar` Status dropdown matching `StyledSelect` fill (not translucent/dark chrome), dropdown/select hover & selection highlights lifting via `surface_selected`, and `square-plus` in the Sidebar live preview.
5. **Mission Workspace & Right Sidebar island alignment:** open a Mission or Right Sidebar (Files/Changes) and confirm `10 px` hairline islands with clean bottom corner arcs in the terminal drawer, `5 px` gutters, `34 px` terminal drawer strip, `34 px` right-panel activity bar and unified viewer tab strip aligning cleanly with adjacent `34 px` pane headers, `[Code | Diff]` active pill on `raised`, and Files/Changes selected/hover rows lifting clearly via `surface_selected` with no clipping or resize regression.
6. **Multi-account Claude pane header (when multiple Claude accounts are configured, or verify via single-pane title/status layout):** confirm borderless `· <account>` metadata sits cleanly between title and status without colliding at narrow split widths.
