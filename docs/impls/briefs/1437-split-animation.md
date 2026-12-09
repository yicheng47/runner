# #1437 — Pane split/close animation and tab shortcut reveal timing

## 1. Starting point

- **Issue:** [yicheng47/runner#1437](https://github.com/yicheng47/runner/issues/1437) (`feature`, `P2`, `backlog`; `needs-design` dropped 2026-12-08)
- **Spec:** `docs/features/1437-split-animation.md` (authoritative on behavior)
- **Design:** `runner/desktop/specs/1437-split-animation.pen` in `yeelinks_design` (`4c60f71`, board `Nky6P`; PNG export `runner/desktop/specs/exports/1437-split-animation/Nky6P.png`)
- **Branch / Worktree:** `feat/1437-split-animation` at `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1437-split-animation`
- **Base:** `origin/main` at `6dffb6a1`

Work only in this worktree with its own Cargo `target/` (never share `CARGO_TARGET_DIR`); root checkout stays on `main`. Active sibling worktrees (`#1330`, `#1588`, `#1590`, `#1602`, `#1154`, usage popover) are separate checkouts — do not touch them or run heavy suites concurrently.

## 2. Problem and outcome

1. **Tab shortcut pills flash too fast on `⌘` / `Ctrl`.** `SHORTCUT_PILL_REVEAL_DELAY` is `150 ms`, triggering mid-chord on routine shortcuts (`⌘C`, `⌘V`, `⌘K`, `⌘-click`). Loose modifier booleans also reset suppression when releasing `⇧` before `⌘` after `⇧⌘P`/`⇧⌘D`, or on repeated `ModifiersChanged` after a keypress, and ignore pointer clicks.
2. **Pane split and close snap in one frame (#1437).** Left and right sidebars ease over `200 ms` (`SidebarVisibilityTransition`, `gpui::ease_in_out`), while pane splits and closes jump instantaneously.

**Outcome:**

1. Raise `SHORTCUT_PILL_REVEAL_DELAY` to `500 ms` with an explicit 4-state modifier latch (`Idle` / `Pending` / `Shown` / `Suppressed`) that also suppresses on pointer press until primary modifier release or window blur.
2. Animate pane splits (Option A: grow rounded card frame in place + fade with interior clipped at final target size) and closes (immediate `PaneLayout` + `#1283` focus commit, render-only collapsing ghost anchored to surviving sibling ID) over `200 ms` `gpui::ease_in_out`, suppressing PTY resize during animation (`0` intermediate `SIGWINCH`, `1` clean resize on settle) and skipping under `cx.reduce_motion()`.
3. Strictly `frontend-only` (`runner-app`); no daemon, CLI, protocol, or SQLite changes.

## 3. Read first

- `docs/features/1437-split-animation.md` (full behavioral contract)
- `crates/runner-app/src/surfaces/sidebar/{logic.rs,shortcuts.rs,mod.rs,state.rs,elements.rs}` and `surfaces/app_shell/mod.rs`
- `crates/runner-app/src/surfaces/root/mod.rs` (`SidebarVisibilityTransition`) and `surfaces/side_panel.rs` (`step_animation`)
- `crates/runner-app/src/surfaces/panes/{mod.rs,state.rs,tab.rs,tree.rs,pane.rs}`
- `crates/runner-app/src/surfaces/chat/{layout.rs,close.rs}`, `surfaces/sidebar/archive.rs`, `surfaces/start_chat/terminal.rs`, `surfaces/remote_client/{actions.rs,workspace/render.rs}`
- `crates/runner-app/src/terminal/{viewport.rs,element.rs,resize.rs}` (`resize_owner`, `SuppressedNonOwner`)
- `crates/runner-core/src/pane_layout.rs` (`PaneNode`, `PaneLayout::split`, `close_pane`, `remove_pane`)

## 4. Deliverables and boundaries

1. **Part 1 — Shortcut reveal timing & latch:**
   - Set `SHORTCUT_PILL_REVEAL_DELAY = 500 ms`.
   - Implement `ShortcutPillState` (`Idle`, `Pending { started_at }`, `Shown`, `Suppressed`): bare primary press from `Idle` → `Pending`; primary + other modifier → `Suppressed`; second modifier / key down / mouse down → `Suppressed` (hiding pills); stay `Suppressed` on any `ModifiersChanged` while `primary_modifier_held`; `!primary_modifier_held` / `!window.is_window_active()` / `clear_shortcut_pills` → `Idle`.
   - Wire `.capture_any_mouse_down(...)` beside `.capture_key_down(...)` in `app_shell/mod.rs` routing to `front_page_sidebar()`.
   - Update `WS-SIDEBAR-06` in `docs/tests/regression/workspace.md` (`~150 ms` → `~500 ms`).
2. **Part 2 — Pane split & close animation (`PANE_SPLIT_TRANSITION_MS = 200`, `gpui::ease_in_out`):**
   - **Split (Option A):** Animate newly created `PaneSplit` shares `[100 - target_b * p, target_b * p]` and gutter `ISLAND_GAP * p`. Incoming pane's rounded card frame grows in place (all 4 corners visible, opacity `0 → 1`) with interior laid out at target half-extent (from pre-split `front_page_pane_bounds`) clipped in `.overflow_hidden()`. Covers `Row` and `Column`, chat and terminal tabs, local and remote.
   - **Close (immediate commit + render-only ghost):** Commit `PaneLayout`, teardown, and `#1283` focus at `t = 0`. Before removing the leaf across all close paths (`close_pane`, `close_terminal_pane`, `close_archived_pane`, remote close), capture parent split orientation/side/actual custom `sizes`, surviving sibling `anchor_node_id` (leaf or nested split), and non-interactive `ClosingPaneGhost { icon, label, body_bg, target_size }`. Wrap `anchor_node_id` in a synthetic split container easing `closing_share = initial * (1 - p)`, gutter `ISLAND_GAP * (1 - p)`, ghost opacity `1 - p → 0`.
   - **Terminal resize gating:** Suppress `resize_owner` (local and remote) and `front_page_pane_bounds` updates while animating so `0` intermediate `SIGWINCH` pushes occur and `1` clean resize fires on settle via `TerminalViewport`.
   - **Reduced motion & cancellation:** Skip starting animations when `cx.reduce_motion()` is true. Snap/clear on tab/route/remote switch, `resize_split`, `move_pane`, `toggle_maximize_pane`, closing a maximized pane, remote rollback, missing anchor/split node, or another split/close starting mid-flight.
   - **Deterministic clock:** Step transitions via `cx.background_executor().now()` with `window.on_next_frame` + `window.request_animation_frame()`, plus a `#[cfg(test)]` `finish_pane_transition()` helper.
3. **Non-goals:** No divider drag, pane drag-drop (`move_pane`), maximize/restore, or last-pane tab-close animations; no Settings toggle; no daemon/CLI/protocol/SQLite changes.

## 5. Validation and handoffs

- **`@coder`:**
  - Unit tests: `ShortcutPillState` (`499 ms` vs `500 ms`, `⇧`+`⌘` press/release order, key/mouse suppression, spurious `ModifiersChanged`, window blur) and `PaneTransition` (split/close share & gutter math, custom `30/70` ratios, nested branch isolation, `reduce_motion`, cancellations).
  - Visual/integration tests in `runner-app`: `0` terminal resize pushes mid-animation + `1` clean push on settle; immediate typing after split (launcher) and close (surviving pane, `#1283`); rapid back-to-back split/close snaps cleanly; `cx.set_reduce_motion(true)` settles on frame 1 with zero animation frames.
  - Stress-loop any new async/timer tests with `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` and report filter + count.
  - Run `cargo fmt --all -- --check`, `make clippy`, `cargo test -p runner-app` (plus `make test` when clear), and `git diff --check`. Do not launch the dev app. Hand off on working-tree diff before opening the PR; fold this brief into the implementation commit before final push (keep `docs/features/1437-split-animation.md` and `docs/features/README.md`).
- **`@reviewer`:**
  - Audit modifier latch edge cases, Option A interior clipping (`Row`/`Column`/zoom), close ghost across all close paths (empty/shell/archived/remote/nested/custom ratio), `#1283` immediate focus, `resize_owner` gating and single settle resize, `reduce_motion`, cancellations, and test determinism.
  - Confirm in the clean review that live visual QA is reserved for Jason before merge (do **not** request a `qa` slot). Once the PR is opened, add `reviewed` naming the exact head SHA in a PR comment.

## 6. Authorization

Jason approved a `neon duo` (`coder`, `reviewer`, 2 agents) for `#1437` with no `qa` slot (Jason will visually check before merge). Authorized to commit and push `feat/1437-split-animation` (folding this brief into the implementation commit before final push), open a non-draft PR against `main` with `Fixes #1437`, `frontend-only`, `risk-medium`, and `needs-live-test` (plus `reviewed` by `@reviewer` on the final head SHA), and drive CI green on all platforms. Do not merge and do not add a `qa` role.
