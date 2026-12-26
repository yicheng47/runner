# #1850 · Phase 4 validation — Tab switch redraw counts

Neon trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1850-tab-switch-redraw-test` on `fix/1850-tab-switch-redraw-test` from `origin/main` at `ccbfcadb`. This is a separate validation and fix PR for [#1850](https://github.com/yicheng47/runner/issues/1850) (`Refs #1850`, `Refs #1854`).

## Baseline evidence

The sidebar and tab work in [#1854](https://github.com/yicheng47/runner/issues/1854) depends on meaningful redraw budgets. The existing `terminal::redraw_tests::deterministic_ui_work_counts_cover_wakes_status_tab_switches_and_fixed_layout` failed twice at `tab_switch_back` in both [Windows on main at 7391c70c](https://github.com/yicheng47/runner/actions/runs/51961165984/job/160654644655) and [Linux on #1865 at fc96bc41](https://github.com/yicheng47/runner/actions/runs/51977189785/job/160705306969), rendering `shell` 9 times against the 1–8 budget.

Local baseline reproduction on macOS at `2df9e74c` reproduced the exact CI failure (`5/20` failures under `cargo nextest run --stress-count 20`: `tab_switch_back` `shell=9`, `split:s2=9`, `sidebar=8`, `pane:p1=7`, `pane:p3=7`, `wake:root-store=6`, `wake:terminal-raw/emit/viewport=1` for both `busy-shell` and `direct-agent`). Traced runs established that zero work crossed from before the `tab_switch_back` measurement boundary; every render originated inside `NativeRoot::activate_tab` and obeyed `shell = 2 (initial activate_tab + focus) + win_batches (3 or 4) + windows_refreshes (1 or 2) + 1 (selection-owner wake)`.

Two production redraw defects caused the failure:

1. **Unconditional selection-owner wake on every tab switch (regression from `#1563` / `ae2aac64`)**: `TerminalElement::prepaint` calls `TerminalMirror::sync_pane_selection_owner` for each newly attached pane on frame 1, and `sync_pane_selection_owner` unconditionally invoked `(self.shared.waker)()` even when neither the prior owner nor the new pane had any selection or deferred/held selection state, adding +1 extra `shell`/`split`/`pane`/`terminal` render pass 4 ms after every tab switch.
2. **Double-enqueued tab-switch window reporting and stale `StoreRefreshKind::Windows` no-op wakes**: `NativeRoot::activate_tab` started `WindowCoordinator` Batch #1 via `ensure_active_tab_attached` (`report_current_subjects`) and immediately queued Batch #2 via `mark_active_tab_viewed`; their self-emitted `window_focus_map` broadcasts fed back into 1–2 `ops=0` follow-up batches (`[1,1,0]` vs `[1,1,0,0]`, the scheduling race turning 8 into 9) and 1–2 parallel `StoreRefreshKind::Windows` fetches that unconditionally bumped `revisions.activity` and notified `AppStore` even when discarding stale snapshots while `WindowCoordinator` was active or `window_entries_epoch` had moved.

## Approved production scope

Under operator approval (`01MASP5WD2KZ9S39SX7RKPH5SC`), fix both production defects in two separately reviewable commits while keeping all existing redraw budgets, assertions, and measurement boundaries in `crates/runner-app/src/terminal/redraw_tests.rs` unchanged:

1. **`runner-terminal` selection-owner wake suppression**: keep synchronous ownership updates, published snapshot updates, active selection preservation/promotion/demotion, and DEC 2026 deferred/held selection handling intact; return `bool` from `MirrorCommand::SyncPaneSelectionOwner` and suppress `(self.shared.waker)()` only for proven no-op wakes (selection-free handoffs/demotions and idempotent syncs), with positive and negative unit tests.
2. **`runner-app` window reporting and stale `Windows` refresh suppression**: in `NativeRoot::activate_tab`, attach via `ensure_owned_active_tab_attached` and let `mark_active_tab_viewed` (or `report_current_subjects` on attachment error) enqueue one combined `WindowCoordinator` batch, preserving `record_reported_subjects` in `enqueue_tab_viewed`, notifications, layout checkpoints, attachment errors, inactive windows, secondary ownership, viewed/read markers, and cross-window handoffs; in `StoreRefreshKind::Windows`, bump `revisions.activity` and `cx.notify()` only when the fetched snapshot is actually applied while keeping `refresh_in_flight = false` and `start_next_refresh` unconditional; avoid touching unrelated paths or `#1866`'s remote `focus_pane` area.

## Verification and delivery

Show per-step before/after redraw counts, 20+ focused `cargo nextest` stress runs (standalone and under load), affected terminal, redraw, window, and app tests, plus formatting, Clippy, and CI. No test retries as a fix, fixed sleeps, weakened expectations, CI changes, or unrelated refactors.

Because this change modifies production UI and terminal behavior (frontend-only, no `core-review` paths), `reviewer` verifies user-visible invariants and names live checks, and `qa` validates the reviewed build under `script/qa-lock` covering real tab switches, split panes, typing/focus and viewed state, active selection/copy, and cross-window control transfer with and without selection, recording outcomes and gaps in `docs/tests/runs/1850-tab-switch-redraw-test-mac.md`. Fold this brief into the branch history, push, open a non-draft PR against `main` with `Refs #1850`, `Refs #1854`, and appropriate risk/behavior/live-test labels, drive CI green, and stop before merge.
