# 1437 — Pane split/close animation and tab shortcut reveal timing

Tracking issue: [#1437](https://github.com/yicheng47/runner/issues/1437). Status: design signed off 2026-12-08 (Jason). Design source: `runner/desktop/specs/1437-split-animation.pen` in `yeelinks_design` (`4c60f71`, board `Nky6P`, Option A for split-in and collapsing ghost for close), with PNG export at `runner/desktop/specs/exports/1437-split-animation/Nky6P.png`. The canvas wins on visual detail; this spec wins on behavior.

## Motivation

Two everyday UI rough edges make workspace chrome feel either twitchy or abrupt compared to the rest of Runner:

1. **Tab shortcut pills flash too fast when pressing `⌘` / `Ctrl`.** `SHORTCUT_PILL_REVEAL_DELAY` is currently `150 ms`, shorter than normal hesitation while typing routine shortcuts (`⌘C`, `⌘V`, `⌘K`, `⌘W`, `⌘D`, `⌘-click` on a terminal link). On top of the short delay, the current modifier state machine resets its suppression flag whenever another modifier changes (such as releasing `⇧` slightly before `⌘` after `⇧⌘P` or `⇧⌘D`) or when another `ModifiersChanged` event arrives while `⌘` stays down after a keypress, allowing pills to flash during chord release.
2. **Pane split and close jump in one frame (#1437).** Both the left sidebar (`SIDEBAR_TRANSITION_MS = 200`) and right sidebar (`CHAT_PANEL_TRANSITION_MS = 200`) ease smoothly via `SidebarVisibilityTransition` (`gpui::ease_in_out`), so instant single-frame pane splits and closes feel jarring beside them. Animating splits and closes shows where a new pane came from and where a closed pane's space went without triggering a PTY `SIGWINCH` reflow storm on running TUIs.

## Part 1 — Sidebar tab shortcut reveal timing and modifier latch

### Behavior

1. **Increase `SHORTCUT_PILL_REVEAL_DELAY` from `150 ms` to `500 ms`** in `crates/runner-app/src/surfaces/sidebar/logic.rs`. Routine shortcuts and `⌘-click` interactions complete well below `500 ms`, while a deliberate bare hold of `⌘` (macOS) or `Ctrl` (Windows/Linux) reveals `⌘1`–`⌘9` / `Ctrl+1`–`Ctrl+9`.
2. **Replace `(cmd_held_since, shortcut_key_pressed, show_shortcut_pills)` with an explicit 4-state modifier latch (`ShortcutPillState`)**:
   - `Idle` — primary modifier is not held; pills hidden.
   - `Pending { started_at: Instant }` — primary modifier was pressed **alone** from `Idle` in an active window; timer armed for `SHORTCUT_PILL_REVEAL_DELAY`.
   - `Shown` — delay elapsed while primary modifier remained held alone with no intervening modifier, key, or pointer press; pills visible.
   - `Suppressed` — another modifier was held/pressed (`other_modifiers_held`), a key was pressed (`capture_key_down`), or a pointer button was pressed (`capture_any_mouse_down`) while the primary modifier was down. Pills stay hidden and no timer may arm until the primary modifier is fully released (`!primary_modifier_held(modifiers)`) or the window deactivates.
3. **State transitions:**
   - `Idle` + `primary && !other && active` → `Pending { started_at }` (arm reveal timer).
   - `Idle` + `primary && other && active` → `Suppressed` (for example pressing `⇧` then `⌘` for `⇧⌘D`).
   - `Pending | Shown` + `primary && other` → `Suppressed` (hides pills if `Shown`).
   - `Pending | Shown` + key down or mouse down → `Suppressed` (hides pills if `Shown`).
   - `Suppressed` + `primary` (any `ModifiersChanged`, including releasing `⇧`/`⌥`/`⌃` while `⌘` stays down or a repeated `ModifiersChanged` after `⌘C`) → stays `Suppressed`.
   - `Any` + `!primary || !active` → `Idle` (hides pills if `Shown`).
   - Timer expiry verifies `window.is_window_active()`, `command_held_alone(window.modifiers())`, and that the current state is still `Pending { started_at }` matching this timer's `started_at`; if so, transitions `Pending → Shown` and calls `cx.notify()`.
4. **Pointer click suppression:** Wire `.capture_any_mouse_down(...)` beside `.capture_key_down(...)` on the root shell in `crates/runner-app/src/surfaces/app_shell/mod.rs` to call `sidebar.handle_shortcut_interaction(sidebar_cx)` (shared with `capture_key_down`). Both local and remote windows automatically route through `self.front_page_sidebar()`.
5. **Unchanged:** Recessed `18 px` keycap visual styling (`#1567`), unbound tab-selection group suppression, `Crews` / `Roles` suppression, and crisp instant reveal once the `500 ms` hold threshold elapses.

### Affected files (Part 1)

- `crates/runner-app/src/surfaces/sidebar/logic.rs` — `SHORTCUT_PILL_REVEAL_DELAY = 500 ms`, pure `ShortcutPillState` transitions, and unit tests.
- `crates/runner-app/src/surfaces/sidebar/mod.rs`, `state.rs`, `shortcuts.rs` — store and drive `ShortcutPillState`.
- `crates/runner-app/src/surfaces/app_shell/mod.rs` — wire `.capture_any_mouse_down(...)` suppression beside `.capture_key_down(...)`.
- `docs/tests/regression/workspace.md` — update `WS-SIDEBAR-06` hold duration from `~150 ms` to `~500 ms`.

## Part 2 — Pane split and close animation

### Scope

- **Split right** (`⌘D` / `Ctrl+Shift+D` / pane Split menu) and **Split down** (`⇧⌘D` / `Alt+Shift+D` / pane Split menu), in both chat tabs (incoming inline launcher) and terminal tabs (incoming spawning shell), local and remote.
- **Close a pane** in a multi-pane tab (`leaves.len() > 1` before close): empty launcher pane (`close_pane`), shell pane (`close_terminal_pane`), and archived chat pane (`close_archived_pane`, including the ended-session Archive action), local and remote.
- **Nested splits:** Only the affected split branch animates; untouched sibling subtrees remain completely stationary.
- **Custom split ratios:** Closing a pane from a user-resized split (e.g. `30/70`) collapses smoothly from its actual ratio to `0/100` rather than snapping to `50/50` first.

### Motion and timing

- **Duration and easing:** `PANE_SPLIT_TRANSITION_MS = 200` with `gpui::ease_in_out`, matching `SIDEBAR_TRANSITION_MS` (`200 ms`) and `CHAT_PANEL_TRANSITION_MS` (`200 ms`).
- **Gutter interpolation:** The gap between the splitting or collapsing panes eases between `0` and `ISLAND_GAP` (`6 px * zoom`) in lockstep with eased progress `p`, avoiding a 6 px jump on frame 1 or the settle frame.
- **Split-in (Option A — grow card frame in place + fade):**
  - The newly created `PaneSplit` node renders with animated flex shares `[100. - target_b * p, target_b * p]` (for a standard 50/50 split: `[100%, 0%] → [50%, 50%]`) and gutter `ISLAND_GAP * p`.
  - The existing source pane shrinks smoothly alongside it.
  - The incoming pane card's rounded frame (`12 px` radius, border, background) grows smoothly in place from the split edge with all four rounded corners visible and opacity easing `0 → 1`. Its interior content (header + launcher/body) lays out at the incoming pane's final target width (`Row` split) or height (`Column` split), computed from the source pane's pre-split `front_page_pane_bounds` (`(source_extent - ISLAND_GAP * zoom) * (target_b / 100.)`), clipped inside `.overflow_hidden()` so header controls and launcher text never wrap or squish while narrow.
- **Close (immediate model commit + render-only collapsing ghost):**
  - The authoritative `PaneLayout` collapses immediately (preserving existing persistence, daemon close/archive flow, `prune_pane_state`, and `#1283` focus transfer).
  - Immediately before `close_pane` / `reload_tabs` / optimistic remote layout removes leaf `P`, a pure helper inspects the pre-close `PaneNode` tree to locate `P`'s parent `PaneSplit` (`orientation`, `sizes`, whether `P` was `First` or `Second`, and the surviving sibling node's ID `anchor_node_id`, whether leaf ID or nested split ID) and captures `ClosingPaneGhost { icon: ChatIcon, label: String, body_bg: Hsla, target_size: Option<Size<Pixels>> }`.
  - While `PaneTransition::Close` is active on that `tab_id`, `render_card_pane_node` recognizes `anchor_node_id` and wraps the surviving subtree + a non-interactive ghost card in a temporary synthetic split container of `orientation`:
    - `closing_share = initial_closing_size * (1. - p)`
    - `surviving_share = 100. - closing_share`
    - Gutter eases `ISLAND_GAP * (1. - p)`
    - Ghost card renders the matching `12 px` rounded border, static `40 px` header bar (icon + truncated title, no interactive controls), and `body_bg`, clipped inside `.overflow_hidden()`, fading opacity `1. - p → 0`.
  - The ghost has no `TerminalElement`, no `FocusHandle`, no `CachedRegion`, and no mouse/key listeners: it works identically across empty, shell, archived-chat, and remote panes, never flashes `"Loading…"` or `"Attaching terminal…"`, and never steals focus or input.

### Terminal grid and PTY resize strategy

- While a `PaneTransition` is active on the active tab, pass `allow_resize = false` into `render_pane` (`crates/runner-app/src/surfaces/panes/pane.rs`) and `render_remote_terminal_content` (`crates/runner-app/src/surfaces/remote_client/workspace/render.rs`), forcing `TerminalSurface.resize_owner = false`.
- With `resize_owner == false`, `TerminalElement::prepaint` returns `SizePushVerdict::SuppressedNonOwner` (`crates/runner-app/src/terminal/resize.rs`) and paints the existing immutable `ViewportSnapshot` with **zero** `SIGWINCH` resizes sent during the animation:
  - On **split**, the shrinking pane's existing grid clips cleanly at its right/bottom `.overflow_hidden()` edge.
  - On **terminal-tab split**, `spawn_terminal_in_pane` already spawns at the estimated final half-pane grid size with its `Starting` overlay; suppressing `resize_owner` also prevents narrow intermediate frames from pushing tiny bogus resizes.
  - On **close**, the expanding surviving pane fills its newly revealed area with `terminal_background`.
- On the **settle frame** (`p == 1.0`, transition cleared), `allow_resize` returns to `true`. `TerminalViewport` (`crates/runner-app/src/terminal/viewport.rs:126`) sees `old.resize_owner != new.resize_owner`, invalidates its cached view, and pushes **exactly one** clean `resize` at the settled bounds.
- Pause updating `front_page_pane_bounds` while `allow_resize == false` so the Split menu's minimum-size gate does not churn on transient frames, then measure final bounds on settle.

### Focus and input contract (#1283)

- **On split:** Focus moves to the new pane immediately at `t = 0` (`draft.split()` sets `focused_pane_id` and focuses the launcher search / terminal), so typing works immediately without waiting `200 ms`.
- **On close:** Focus moves immediately at `t = 0` to the surviving pane via existing `PaneCloseFocus` / `focus_active_terminal` (`#1283`, `WS-PANE-08`). Typing during the `200 ms` ghost collapse delivers every keystroke straight to the surviving pane.

### Reduced motion

- Check GPUI's `cx.reduce_motion()` (`App::reduce_motion()`). When enabled, pane split and close skip starting `PaneTransition` completely: zero animation frames, no `window.request_animation_frame()`, immediate settled layout and `resize_owner = true`.

### Cancellation, snapping, and edge cases

Any active `PaneTransition` snaps/clears immediately when:

- The active tab changes, route leaves `AppRoute::Chat`, or window switches local/remote host.
- The user starts dragging a split divider (`resize_split`) or drops a dragged pane (`move_pane`).
- The user toggles pane maximize (`toggle_maximize_pane`).
- A second split or close starts while an earlier transition is still running (snaps the first, starts the second cleanly against the live layout).
- A remote optimistic layout reverts on server failure.
- The active layout no longer contains `split_id` (for `Split`) or `anchor_node_id` (for `Close`).

Special cases:

- **Splitting a maximized pane:** `split_pane` clears maximize first; the newly created split node animates `[100%, 0%] → [50%, 50%]` inside its restored subtree.
- **Closing a maximized pane:** Because the split was hidden behind maximize, closing the maximized pane snaps directly to the un-maximized surviving layout with no phantom collapse.
- **Right sidebar auto-sheet:** If splitting right crosses `SPLIT_COL_MIN_WIDTH` (`340 px`) while the right sidebar is open and docked, `layout` already updates `split_columns` immediately so `SidePanelState::step_animation` eases the right sidebar to its overlay sheet over the same `200 ms` `ease_in_out` in sync.
- **Frame stepping and deterministic testing:** Step the transition clock via `cx.background_executor().now()` (consistent with `TerminalInteraction` cursor blink) and schedule next frames via `window.on_next_frame` + `window.request_animation_frame()` (matching `render_active_tab`'s `side_panel.step_animation`). Expose a `#[cfg(test)]` `finish_pane_transition()` helper and test with virtual clock / `cx.set_reduce_motion(true)` so existing instant-layout tests remain deterministic and new animation tests inspect `t = 0`, mid-animation, and settled frames without sleeps.

### Affected files (Part 2)

- `crates/runner-app/src/surfaces/panes/state.rs` (plus an adjacent `transition.rs` helper module if clean) — `PaneTransition`, `ClosingPaneGhost`, pure tree parent-lookup/progress/share/gutter math, reduced-motion gate.
- `crates/runner-app/src/surfaces/panes/mod.rs` — `PANE_SPLIT_TRANSITION_MS = 200`.
- `crates/runner-app/src/surfaces/panes/tab.rs` — step `PaneTransition`, schedule animation frames, pass transition + `allow_resize` into `render_pane_node`.
- `crates/runner-app/src/surfaces/panes/tree.rs` — animate matching `split.id` shares/gutter/opacity with fixed-target interior clipping on incoming pane, and wrap matching `anchor_node_id` with `ClosingPaneGhost` on close.
- `crates/runner-app/src/surfaces/panes/pane.rs` & `crates/runner-app/src/surfaces/remote_client/workspace/render.rs` — gate `resize_owner` and `front_page_pane_bounds` updates on `allow_resize`.
- `crates/runner-app/src/surfaces/chat/layout.rs`, `close.rs`, `crates/runner-app/src/surfaces/sidebar/archive.rs`, `crates/runner-app/src/surfaces/remote_client/actions.rs` — trigger split/close transitions and snap on `move_pane`, `resize_split`, `toggle_maximize_pane`, and tab/remote switches.

## Non-goals

- Divider drag-resize (`resize_split`), pane drag-drop reordering (`move_pane`), maximize/restore animation, closing the last remaining pane in a tab (closes the tab), legacy layout presets, mission slot grids, Settings toggles (uses OS Reduce Motion), and any daemon/protocol/CLI/SQLite changes (`frontend-only`).

## Guide pages

No user-guide text changes are required: `docs/guide/reference/keyboard-shortcuts.md` and `docs/guide/zh-CN/reference/keyboard-shortcuts.md` already describe holding the primary modifier without hardcoding milliseconds. Update `WS-SIDEBAR-06` in `docs/tests/regression/workspace.md` to reflect the `500 ms` hold delay.

## Validation

### Automated (`cargo test -p runner-app`)

1. **Shortcut reveal timing and modifier latch:** unit tests covering `SHORTCUT_PILL_REVEAL_DELAY` (`499 ms` hidden, `500 ms` shown), `Idle → Pending → Shown`, `Idle → Suppressed` (`⇧` then `⌘`), `Pending/Shown → Suppressed` on second modifier / key down / mouse down, latch persistence when releasing `⇧` before `⌘` or receiving repeated `ModifiersChanged`, and reset to `Idle` on primary modifier release and window blur.
2. **Pane transition math and tree anchoring:** unit tests covering split `[100, 0] → [50, 50]`, close from custom ratios (`[30, 70] → [0, 100]` and `[70, 30] → [100, 0]`) for `Row` and `Column`, gutter `0 ↔ ISLAND_GAP`, nested split isolation (`Split(A, Split(B, C))` closing `C` or `A`), `reduce_motion` skip, and cancellation on drag/move/maximize/tab-switch.
3. **Visual / integration tests:**
   - Splitting and closing a terminal pane sends **0** resize pushes while the transition is active and **1** clean resize push at final settled bounds once the transition completes.
   - Immediate typing after split lands in the incoming pane's launcher search; immediate typing after close lands in the surviving pane (`#1283` invariant) while the ghost collapses.
   - Rapid back-to-back splits and closes snap the prior transition and settle at the authoritative `PaneLayout` with no leaked ghosts or corrupted split ratios.
   - `cx.set_reduce_motion(true)` settles on frame 1 with zero animation frames requested.

### Visual check (owner before merge)

No automated QA agent slot runs for this PR (per Jason, 2026-12-08); the PR keeps `needs-live-test` for Jason's visual check before merge:

1. **Tab shortcut pills (`WS-SIDEBAR-06`):** Routine shortcuts (`⌘C`, `⌘V`, `⌘K`, `⇧⌘P` releasing `⇧` before `⌘`, `⌘-click` on a file link) do not flash sidebar pills; holding bare `⌘` for `~500 ms` reveals `⌘1`–`⌘9` cleanly and hides on keypress or release.
2. **Split right (`⌘D`) and split down (`⇧⌘D`):** Smooth `200 ms` Option A growth on both an active chat pane and a terminal tab, with no mid-animation terminal reflow storm and one clean reflow on settle.
3. **Close pane (`×` and `⌘W`):** Empty pane, live shell pane, and archived chat pane (including custom dragged ratio and 3-pane nested split): only the affected branch animates, untouched sibling stays stationary, and immediate typing lands in the surviving pane (`WS-PANE-08`).
4. **Reduced motion & edge interactions:** macOS Reduce Motion snaps instantaneously; divider drag and tab switch mid-animation cancel cleanly.
