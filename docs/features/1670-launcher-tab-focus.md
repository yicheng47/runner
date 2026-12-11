# 1670 — Launcher Tab navigation and selector focus highlight

Tracking issue: [#1670](https://github.com/yicheng47/runner/issues/1670). Status: design signed off 2026-12-11 (Jason); ready for implementation. Design source: `runner/desktop/specs/1670-launcher-tab-focus.pen` in `yeelinks_design` (`ab961d6`, marked signed off at `9c3a22e`; `Board 1` `z186K` Option A `c313R`, `Board 2` `QGPcQ`; exported PNGs under `runner/desktop/specs/exports/1670-launcher-tab-focus/`).

## Motivation

Today, using the launcher (`⌘N`, `⇧⌘M`, or the window's empty state) still requires reaching for the mouse whenever you want to switch the **Project**, pick a **Checkout / Worktree** (or enter **New worktree…**), click **Change** folder, or choose a **Base branch**. `ChatLauncher` does not handle `Tab` / `⇧Tab`, its Checkout chip, Base chip, and Change action have no focus handles or keyboard activation, and dismissing the remote `FolderPicker` drops focus onto the unrendered `cwd` field.

## Design (Option A — Unified Accent Pill & Soft Wash)

The canvas wins on visual detail; this spec wins on behavior.

- **Quiet at rest, unified focus pill on Tab:** At rest, the **Project** trigger and **Change** action remain borderless text, matching today's minimalist location row, while reserving `6 px` horizontal padding and a `1 px` transparent border at `22 px` height (`6 px` corner radius) so entering or leaving focus never shifts neighboring controls or the path by even 1 px.
- **Shared selector highlight (`Project`, `Checkout`, `Change`, `Base`):** When focused via `Tab` / `⇧Tab` (using live `is_focused(window)` checks, not only `focus_visible`, so programmatic Tab focus always paints), each trigger displays a `1 px` `theme::accent()` border with a soft accent fill (`theme::with_alpha(theme::accent(), 0.13)` in dark themes / `~0.11` in light themes, or matching `theme::with_alpha(theme::accent(), 0.14)` already used by `New worktree…`). Focused `Project` uses `theme::text()` for its label and `theme::accent()` for its chevron; focused `Checkout` and `Base` use `theme::accent()` for their leading icon and trailing chevron and `FontWeight::MEDIUM` for their label; focused `Change` uses `theme::accent()` with `FontWeight::MEDIUM`.
- **Active `New worktree…` checkout chip when focused:** Because `LAUNCHER_CHECKOUT` already uses `theme::accent()` border and soft accent tint while `New worktree…` mode is active, focusing it adds an outer focus halo (`BoxShadow` / `focus_ring_with_offset` with a subtle accent ring, e.g. `theme::with_alpha(theme::accent(), 0.30)`) so keyboard focus stays visually distinct from active mode.
- **Text fields (`Search`, `Goal`, `Branch`):** Focused `LAUNCHER_SEARCH`, `LAUNCHER_GOAL`, and the New worktree branch input render a `1 px` `theme::accent()` border (preserving `theme::danger()` on an invalid branch name) and return to `theme::border()` when unfocused.
- **Single owner of `Enter` on the list card:** While focus is on the primary `Search` field, the selected row keeps its full `theme::surface_selected()` fill and trailing `↵`. While focus is on any location or worktree control (`Project`, `Checkout`, `Change`, `Branch`, `Base`, or `Sample prompt`), the selected row softens to a dimmed fill (remembering selection without competing visually) and hides its trailing `↵` cue so `Enter` unambiguously belongs to the focused control.
- **Runner Light parity:** All focus borders, soft fills, and text contrast derive strictly from `theme::*` tokens so Dark (`Carbon` / third-party dark themes) and `RunnerLight` (and third-party light themes) remain crisp without hardcoded colors.

## Scope

### Focus ring and keyboard behavior (`runner-app`)

- **Tab order on the default launcher page (`self.default_page`, wrapping within the launcher):**
  1. Primary field (`self.query` on `Step::Start` / `Step::Crews`, or `self.goal` on `Step::Goal(_)`)
  2. **Project** selector (`self.project.select()`, skipped when disabled / locked from a project's `+`)
  3. **Checkout** selector (`LAUNCHER_CHECKOUT`, included only on local host when `self.checkout` is `Some(WorktreeCheckout::Git { .. })`)
  4. **Change** folder action (`LAUNCHER_CHANGE`)
  5. When **New worktree…** is open: **Branch name** field (`wt.branch_field`) → **Base branch** selector (`LAUNCHER_WORKTREE_BASE`, skipped when `wt.base_dimmed()`)
  6. When onboarding **Sample prompt** is visible (`Step::Start` + `self.sample_prompt.is_some()`): sample prompt field
- **Modifier and IME hygiene:** Intercept only plain `Tab` and `⇧Tab` (ignoring `platform`, `control`, `alt`, and `function` modifiers, and never intercepting while any launcher `TextField` is IME-composing or while `self.update_retry.is_some()`).
- **Split-pane containment:** A split pane (`!self.default_page`) has no location row or new-worktree form; plain `Tab` / `⇧Tab` must stay contained inside the launcher (no-op on the single stop) rather than leaking focus into sidebar or window chrome.
- **Trigger activation:**
  - Focused **Project**, **Checkout**, or **Base** trigger: `Enter`, `Space`, `↓`, or `↑` opens its searchable picker (focusing its filter input). Note: `StyledSelect` already supports `Enter`, `Space`, `↓`, `↑`; wire `Checkout` and `Base` triggers to match.
  - Focused **Change** trigger: `Enter` or `Space` calls `self.change_directory(window, cx)` (native OS directory dialog locally; `FolderPicker` remotely).
- **Escape from a focused trigger:** Pressing `Esc` while focus is on a closed location/worktree trigger (`Project`, `Checkout`, `Change`, `Base`, or `Sample prompt`) returns focus to the primary `Search` / `Goal` field without closing the launcher; pressing `Esc` again from `Search` / `Goal` keeps its existing behavior (leaving the launcher page or stepping back from `Crews` / `Goal`). Pressing `Esc` in `Branch` continues to exit New worktree mode and return focus to `Search` / `Goal`.
- **Open picker `Tab` / `⇧Tab` handoff:**
  - **Project picker** (`StyledSelect` open): `Tab` / `⇧Tab` closes the picker (without bouncing focus back to `Search`) and moves focus directly to the next/previous stop after `Project` (e.g., `Checkout` on a Git repo, `Change` outside Git, or `Search` on `⇧Tab`). Selecting a project with `Enter` or dismissing with `Esc` continues returning focus to `Search` / `Goal` (preserving existing tests). Update `projects.picker_footer_keys` in `en.toml` (`↑↓ move · ↵ select · Tab next · Esc close`) and `zh-hans.toml` (`↑↓ 移动 · ↵ 选择 · Tab 切换 · Esc 关闭`).
  - **Checkout picker** (`LauncherCheckoutPicker` open): `Tab` / `⇧Tab` closes the picker and moves focus directly to the next/previous stop after `Checkout` (`Change` / `Project` or `Search`). Picking a checkout with `Enter` returns focus to `Search` / `Goal`; picking `New worktree…` focuses `Branch`; `Esc` closes to `return_focus`.
  - **Base picker** (`LauncherBasePicker` open): `Tab` / `⇧Tab` closes the picker and moves focus directly to the next/previous stop after `Base`. Picking a base or pressing `Esc` continues returning focus to `Branch`.
  - **Remote `FolderPicker`** (`self.folder_picker` open): Fix `FolderPicker` wiring on `ChatLauncher` so closing/choosing returns focus to `self.field()` (instead of the unrendered `self.cwd`), and `Tab` / `⇧Tab` while open closes `FolderPicker` and advances to the next/previous launcher stop after `Change`.
- **Reclaim focus guard:** Ensure `ChatLauncher::render`'s focus-reclaim logic does not yank focus away from any focused launcher trigger or open picker back to `self.field()`.
- **Local directory dialog return:** After completing or cancelling the local OS directory dialog opened via `Change`, ensure focus returns cleanly to `self.field()`.

### Guide pages affected

- `docs/guide/reference/keyboard-shortcuts.md` and `docs/guide/zh-CN/reference/keyboard-shortcuts.md` — document launcher `Tab` / `⇧Tab` cycling, trigger activation (`Enter` / `Space` / `↓` / `↑`), `Esc` returning to Search/Goal, and `Tab` stepping out of open pickers.
- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` — mention keyboard-only project/checkout/folder/base switching with `Tab` / `⇧Tab`.

### Non-goals

- Auto-opening popovers on `Tab` (settled as focus-then-open).
- Adding `Tab` stops to individual agent/role rows (already navigated with `↑`/`↓` and `1–9` from `Search`), the `Start mission` button (already triggered with `Enter` from `Goal`), or split-pane launchers (no location controls).
- Any daemon, CLI, protocol, or database changes (`frontend-only`).

## Verification

### Automated (`runner-app`)

- **Tab ring traversal (`Start`, `Crews`, `Goal`):** `Tab` and `⇧Tab` cycle and wrap across `Search/Goal` → `Project` → `Checkout` → `Change` → `Branch` → `Base` (when open and not dimmed) → `Sample prompt` (when present); locked project `+` skips `Project`; non-Git directory skips `Checkout`; dimmed `Base` (existing/checked-out branch) skips `Base`; split-pane launcher keeps `Tab` contained without escaping.
- **Modifier / IME / update-retry guards:** `Cmd+Tab`, `Ctrl+Tab`, `Alt+Tab`, IME composition, and `update_retry` overlay are never hijacked.
- **Activation & open-picker handoff:** `Enter` / `Space` / `↓` / `↑` open `Project`, `Checkout`, and `Base` pickers from focused triggers; `Enter` / `Space` triggers `Change` (including opening remote `FolderPicker` and verifying `Esc` / selection returns focus to `Search` instead of hidden `cwd`); `Tab` / `⇧Tab` inside open `Project`, `Checkout`, `Base`, and remote `FolderPicker` closes the popup and focuses the next/previous stop; `Esc` on a closed trigger returns focus to `Search` / `Goal` without leaving the launcher.
- **Visual/geometry checks:** Assert zero horizontal shift of `LAUNCHER_CHECKOUT` and `LAUNCHER_CHANGE` bounds as focus moves `Search` → `Project` → `Checkout` → `Change`, and assert the selected row hides `↵` when focus leaves `Search`.
- **Gates:** `make verify`, plus `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` for any new test waiting on git/daemon background replies.

### Live checks (macOS, Dark and Runner Light)

Selected under `AGENTS.md` Test Scope because this adds new keyboard focus navigation and focus highlight states on the launcher UI.

| Check | Platform | Why |
| :--- | :--- | :--- |
| **#1670 Mouse-free Start & Worktree Flow** | macOS | Open launcher via `⌘N` on a Git project; press `Tab`/`⇧Tab` through `Search` → `Project` → `Checkout` → `Change`; confirm crisp Option A `$accent-soft` + `1 px $accent` highlight, zero horizontal layout shift, and Row 1 softening + dropping `↵` when focus leaves `Search`. Open Project picker via `Enter`, filter and pick via keyboard; open Checkout picker via `↓`, choose `New worktree…`, type a branch, `Tab` to `Base`, open Base picker via `Space`, pick a base, and launch cleanly. Verify `New worktree…` active Checkout pill shows its distinct outer focus halo when focused. |
| **#1670 Open-Picker `Tab` Handoff, `Esc` & Locked `+`** | macOS | Press `Tab` inside open Project, Checkout, and Base pickers to confirm they close and advance directly to the next stop; press `Esc` on a focused trigger to confirm focus returns to `Search` without dismissing the launcher (second `Esc` dismisses); open launcher from a project's `+` and confirm `Tab` skips the locked Project selector; verify `Tab` on `Step::Crews` and `Step::Goal` (`⇧⌘M`) and confirm split-pane launcher keeps `Tab` contained. |
| **#1670 Runner Light Parity** | macOS | Switch to Runner Light and inspect `Search`, `Project`, `Checkout`, `Change`, and `Base` focus states for legibility and contrast with no visual clipping or jitter. |

Windows and Linux share the same GPUI launcher views and key handling and are covered by CI automated tests; record native Windows/Linux visual checks as not run if unavailable.
