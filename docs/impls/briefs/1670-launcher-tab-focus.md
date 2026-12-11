# Mission Brief: #1670 — Launcher Tab navigation and selector focus highlight

## 1. Starting Point

- **Tracking issue:** [#1670](https://github.com/yicheng47/runner/issues/1670)
- **Branch:** `feat/1670-launcher-tab-focus`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1670-launcher-tab-focus` (keep root checkout on `main`; use this worktree's own `target/`, never share `CARGO_TARGET_DIR` or edit sibling `.worktrees/*` checkouts)
- **Base SHA:** `2989667c` (`origin/main`)
- **Authoritative spec & design:** `docs/features/1670-launcher-tab-focus.md` (behavior authority) and `runner/desktop/specs/1670-launcher-tab-focus.pen` in `yeelinks_design` (`ab961d6` / signed-off index `9c3a22e`, `Board 1` `z186K` Option A `c313R`, `Board 2` `QGPcQ`; PNG exports in `~/repos/yeelinks/yeelinks_design/runner/desktop/specs/exports/1670-launcher-tab-focus/`).

## 2. Problem & Outcome

Using the launcher (`⌘N`, `⇧⌘M`, empty state) currently requires the mouse to change **Project**, switch **Checkout / Worktree** (or enter **New worktree…**), trigger **Change** folder, or pick a **Base branch**. Implement Option A (**Unified Accent Pill & Soft Wash**) with a launcher-scoped `Tab` / `⇧Tab` focus ring and focus-then-open keyboard activation so every launcher workflow runs 100% mouse-free in Dark and Runner Light without horizontal layout shift.

## 3. Read First

- `docs/features/1670-launcher-tab-focus.md` — full specification, Option A visual tokens, keyboard contract, and live check plan.
- `crates/runner-app/src/surfaces/start_chat/launcher.rs` — `ChatLauncher` fields, `on_key`, `render`, `LAUNCHER_LOCATION`, `capture_key_down`, remote `FolderPicker` wiring, and focus-reclaim logic.
- `crates/runner-app/src/surfaces/start_chat/launcher/worktree.rs` — `render_checkout_control`, `render_new_worktree_form`, `on_checkout_picker_key`, `on_branch_field_key`, and `on_base_picker_key`.
- `crates/runner-app/src/ui/select.rs` — `StyledSelect` inline trigger focus rendering, searchable `key_interceptor`, and `on_close` / `close` behavior.
- `crates/runner-app/src/surfaces/front_page/folder_picker.rs` — remote `FolderPicker` `dismiss` / `return_focus` and `tab` handling.
- `crates/runner-app/src/surfaces/changes/list.rs` & `changes/render/branch.rs` — existing Runner pattern for `cycle_list_focus`, `FocusHandle` pills, and `Enter`/`Space` picker triggers.

## 4. Deliverables & Boundaries

1. **Launcher focus ring (`Tab` / `⇧Tab`):** Wrap across visible enabled stops on `default_page`: `Search/Goal` → `Project` (skipped when locked/disabled) → `Checkout` (local Git repos) → `Change` → `Branch` → `Base` (when New worktree open & `!base_dimmed()`) → `Sample prompt` (onboarding). Contain plain `Tab`/`⇧Tab` on split panes (`!default_page`). Ignore `Cmd`/`Ctrl`/`Alt`/`Fn` modifiers, IME composition, and `update_retry`. Keep `ChatLauncher::render`'s focus-reclaim from pulling focus off any launcher control or open picker.
2. **Keyboard activation & open-picker handoff:**
   - Focused `Project`, `Checkout`, or `Base`: `Enter` / `Space` / `↓` / `↑` opens its searchable picker.
   - Focused `Change`: `Enter` / `Space` triggers `change_directory` (native OS dialog locally; `FolderPicker` remotely). Fix remote `FolderPicker` return focus so dismiss/choose returns to `self.field()` (not hidden `cwd`), and return focus cleanly after local OS folder dialog closes.
   - `Esc` on a closed trigger returns focus to `Search`/`Goal` (second `Esc` leaves page / steps back as before).
   - `Tab` / `⇧Tab` inside any open picker (`Project`, `Checkout`, `Base`, remote `FolderPicker`) closes it and focuses the next/previous launcher stop directly. Update `projects.picker_footer_keys` in `crates/runner-app/i18n/en.toml` and `zh-hans.toml` to include `Tab next` / `Tab 切换`.
3. **Option A visual highlight (Dark + Runner Light, 0 px layout shift):**
   - `Project` and `Change` reserve `6 px` horizontal padding + `1 px` transparent border at `22 px` height (`6 px` radius) at rest so focusing never shifts `Checkout` or the path.
   - Focused `Project`, `Checkout`, `Change`, and `Base` use `theme::accent()` `1 px` border + soft accent wash (`theme::with_alpha(theme::accent(), 0.14)` or matching token) keyed off live `is_focused(window)` (so programmatic `Tab` focus always renders).
   - Active `New worktree…` `Checkout` pill adds a subtle outer focus halo (`theme::with_alpha(theme::accent(), 0.30)`) when focused so active mode and keyboard focus remain distinct.
   - Focused `Search`, `Goal`, and `Branch` inputs use `1 px` `theme::accent()` border (preserving `theme::danger()` on invalid branch).
   - When focus is off `Search`, soften Row 1's selected background and hide its trailing `↵` cue so `Enter` has one clear owner.
4. **Tests & docs:**
   - Add GPUI tests in `launcher/tests.rs`, `launcher/mission/tests.rs`, and `launcher/remote_tests.rs` covering full `Tab`/`⇧Tab` traversal (Start, Crews, Goal, New worktree, locked `+`, non-Git, split pane), modifier/IME guards, trigger activation, open-picker `Tab` handoff, `Esc` return, remote `FolderPicker` return focus, Row 1 `↵` suppression, and zero horizontal bounds shift.
   - Update `docs/guide/reference/keyboard-shortcuts.md`, `docs/guide/guides/chats-and-windows.md`, and their `zh-CN` mirrors.
5. **Non-goals:** No auto-opening popovers on `Tab`; no daemon/CLI/protocol/SQLite changes (`frontend-only`); no adding `Tab` stops to individual list rows or `Start mission`.

## 5. Validation & Handoffs

- **Coder (`coder`):** Implement, run `make fmt`, `make verify` (or targeted `cargo test -p runner-app` + `make clippy` + `make fmt-check` during iteration, then full `make verify`), and loop any new git/daemon-waiting tests with `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'`. Hand off branch, commit/diff summary, and checks to `reviewer` via `runner msg post`. Do not run the live app.
- **Reviewer (`reviewer`):** Review code and tests on the branch diff/commit (no code edits, no live app). Verify Option A fidelity, zero layout shift, focus-reclaim safety, remote `FolderPicker` focus, and race-free tests (`h.wait(...)`). When clean, name the live checks for `qa` and hand off.
- **QA (`qa`):** Acquire `script/qa-lock acquire --timeout 540`, run the selected macOS live checks from `docs/features/1670-launcher-tab-focus.md` (mouse-free Start + Worktree flow, open-picker `Tab` handoff + `Esc` + locked `+` + Crews/Goal + split pane, and Runner Light parity) in the dev app (`make run`), record results with screenshots in `docs/tests/runs/1670-launcher-tab-focus-mac.md`, clean up own test sessions/temp dirs, exit dev app, and release `script/qa-lock release`. Report verdict via Runner message.
- **Final PR handoff:** After clean review and passing macOS QA, `coder` folds this brief and any review/QA fixes into clean commits (including the QA record), pushes `feat/1670-launcher-tab-focus`, opens a non-draft PR against `main` with `Fixes #1670` and labels `frontend-only`, `risk-medium` (removing `needs-live-test` once macOS QA passes, and noting Windows/Linux live checks are covered by CI), asks `reviewer` to apply `reviewed` on the final head SHA, and drives CI green.

## 6. Authorization

Approved crew: **`neon trio`** (3 slots: Antigravity `coder`, Codex `reviewer`, Codex `qa`). The crew is authorized to commit on `feat/1670-launcher-tab-focus`, push, open a non-draft PR against `main`, and drive CI green; do not merge the PR.
