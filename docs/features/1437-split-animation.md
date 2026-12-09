# 1437 — Pane split/close animation and tab shortcut reveal timing

Tracking issue: [#1437](https://github.com/yicheng47/runner/issues/1437). Status: design signed off 2026-12-09 (Jason). Design source: `runner/desktop/specs/1437-split-animation.pen` in `yeelinks_design` (board `TpGWZ`, **Option 2 · Layered Recede + Expressive Center Bloom** at `250 ms` quartic ease-out, replacing earlier boards `Nky6P` and `wiuJf`). The canvas wins on visual detail; this spec wins on behavior.

## Motivation

Two everyday UI rough edges make workspace chrome feel either twitchy or abrupt compared to the rest of Runner:

1. **Tab shortcut pills flash too fast when pressing `⌘` / `Ctrl`.** `SHORTCUT_PILL_REVEAL_DELAY` is currently `150 ms`, shorter than normal hesitation while typing routine shortcuts (`⌘C`, `⌘V`, `⌘K`, `⌘W`, `⌘D`, `⌘-click` on a terminal link). On top of the short delay, the current modifier state machine resets its suppression flag whenever another modifier changes (such as releasing `⇧` slightly before `⌘` after `⇧⌘P` or `⇧⌘D`) or when another `ModifiersChanged` event arrives while `⌘` stays down after a keypress, allowing pills to flash during chord release.
2. **Pane split and close jump in one frame (#1437).** Both the left sidebar (`SIDEBAR_TRANSITION_MS = 200`) and right sidebar (`CHAT_PANEL_TRANSITION_MS = 200`) ease smoothly via `SidebarVisibilityTransition` (`gpui::ease_in_out`), so instant single-frame pane splits and closes feel jarring beside them. Animating splits and closes shows where a new pane came from and where a closed pane's space went without triggering a PTY `SIGWINCH` reflow storm on running TUIs.

## Part 1 — Sidebar tab shortcut reveal timing and modifier latch

### Behavior

1. **Increase `SHORTCUT_PILL_REVEAL_DELAY` from `150 ms` to `500 ms`** in `crates/runner-app/src/surfaces/sidebar/logic.rs`. Routine shortcuts and `⌘-click` interactions complete well below `500 ms`, while a deliberate bare hold of `⌘` (macOS) or `Ctrl` (Windows/Linux) reveals `⌘1`–`⌘9` / `Ctrl+1`–`Ctrl+9`. **Superseded by #1649:** the delay is back to `150 ms` because `500 ms` felt too slow (Jason, 2026-12-09); the modifier latch below stays.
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

- **Duration and easing:** `PANE_SPLIT_TRANSITION_MS = 250` with quartic ease-out (`1.0 - (1.0 - t).powi(4)`).
- **Split-in (Option 2 · Layered Recede + Expressive Center Bloom):**
  - **Layer 0 (base):** The existing source pane glides smoothly from `100%` to its normalized target share (`[100 - target_b * p, target_b * p]`) with gutter `ISLAND_GAP * p` (`0 → ISLAND_GAP`), eliminating any frame-0 snap while keeping `allow_resize = false` until settle (`0` intermediate PTY resizes, `1` clean resize on settle).
  - **Layer 1 (`.absolute().inset_0()`):** Mirrors the final `split.sizes` and full `ISLAND_GAP` (with a non-interactive spacer over Layer 0's source slot so clicks pass straight through, and the interactive `resize_strip` divider at the settled seam). Inside the incoming pane's fixed slot (`flex items_center justify_center`), the incoming card blooms symmetrically on both axes from `62% → 100%` (`scale = 0.62 + 0.38 * p`), fades in fast (`(raw / 0.44).clamp(0, 1)`, reaching full opacity by `~110 ms`), and carries a subtle drop shadow (`alpha = (1 - p) * 0.55`) that melts flush on settle.
  - The incoming pane's interior (header + launcher/body) lays out centered inside `.overflow_hidden()` at the pre-split estimated settled 2-axis `Size<Pixels>` (via `split_settled_sizes`) so header and launcher controls never wrap or squish while blooming. Standard `.rounded(rems(12. / 16.)).overflow_hidden()` axis-aligned clipping in GPUI `0.3.14` is accepted during the transition.
- **Close (exact layered reverse):**
  - The authoritative `PaneLayout`, teardown, and `#1283` survivor focus transfer commit immediately at `t = 0` (preserving existing persistence, daemon close/archive flow, and `prune_pane_state`).
  - Immediately before `close_pane` / `reload_tabs` / optimistic remote layout removes leaf `P`, a pure helper inspects the pre-close `PaneNode` tree to locate `P`'s parent `PaneSplit` (`orientation`, `sizes`, whether `P` was `First` or `Second`, and the surviving sibling node's ID `anchor_node_id`, whether leaf ID or nested split ID) and captures `ClosingPaneGhost { icon: ChatIcon, live: bool, label: String, body_bg: Hsla, target_size: Option<Size<Pixels>> }`.
  - While `PaneTransition::Close` is active on that `tab_id`, `render_card_pane_node` recognizes `anchor_node_id` and wraps it in a two-layer container:
    - **Layer 0 (base):** Surviving subtree `S` glides smoothly from its pre-close share (`100 - initial_closing_size`) to `100%` (`closing_share = initial_closing_size * (1. - p)`, `surviving_share = 100. - closing_share`), with gutter `ISLAND_GAP * (1. - p) → 0`, preserving custom split ratios (`30/70`) and nested branch isolation.
    - **Layer 1 (`.absolute().inset_0()`, strictly non-interactive):** No `.id()`, no `.occlude()`, and no mouse/key listeners so clicks and focus pass straight through to `S`. Mirrors the pre-close split orientation with fixed `initial_closing_size` + `ISLAND_GAP` so the closing pane's slot stays at its fixed midpoint while `ClosingPaneGhost` shrinks symmetrically `100% → 65%` (`scale = 1.0 - 0.35 * p`) centered in its slot (with its 2-axis `target_size` interior centered inside `.overflow_hidden()`), fades `1. - p → 0`, and sheds its subtle elevation shadow (`alpha = (1 - p) * 0.40`).
  - The ghost has no `TerminalElement`, no `FocusHandle`, no `CachedRegion`, and no mouse/key listeners: it works identically across empty, shell, archived-chat, and remote panes, never flashes `"Loading…"` or `"Attaching terminal…"`, and never steals focus or pointer events.

### Terminal grid and PTY resize strategy

- While a `PaneTransition` is active on the active tab, pass `allow_resize = false` into `render_pane` (`crates/runner-app/src/surfaces/panes/pane.rs`) and `render_remote_terminal_content` (`crates/runner-app/src/surfaces/remote_client/workspace/render.rs`), forcing `TerminalSurface.resize_owner = false`.
- With `resize_owner == false`, `TerminalElement::prepaint` returns `SizePushVerdict::SuppressedNonOwner` (`crates/runner-app/src/terminal/resize.rs`) and paints the existing immutable `ViewportSnapshot` with **zero** `SIGWINCH` resizes sent during the animation:
  - On **split**, the receding pane in Layer 0 keeps `resize_owner == false`; its existing grid clips cleanly at its right/bottom `.overflow_hidden()` edge as it glides to its settled share.
  - On **terminal-tab split**, `spawn_terminal_in_pane` already spawns at the estimated final half-pane grid size with its `Starting` overlay; suppressing `resize_owner` prevents intermediate frames from pushing premature resizes.
  - On **close**, the expanding surviving pane in Layer 0 fills its newly revealed area with `terminal_background`.
- On the **settle frame** (`p == 1.0`, transition cleared), `allow_resize` returns to `true`. `TerminalViewport` (`crates/runner-app/src/terminal/viewport.rs:126`) sees `old.resize_owner != new.resize_owner`, invalidates its cached view, and pushes **exactly one** clean `resize` at the settled bounds.
- Pause updating `front_page_pane_bounds` while `allow_resize == false` so the Split menu's minimum-size gate does not churn on transient frames (using projected settled bounds for rapid back-to-back splits/closes), then measure final bounds on settle.

### Focus and input contract (#1283)

- **On split:** Focus moves to the new pane immediately at `t = 0` (`draft.split()` sets `focused_pane_id` and focuses the launcher search / terminal), so typing works immediately without waiting `250 ms`.
- **On close:** Focus moves immediately at `t = 0` to the surviving pane via existing `PaneCloseFocus` / `focus_active_terminal` (`#1283`, `WS-PANE-08`). Typing during the `250 ms` ghost collapse delivers every keystroke straight to the surviving pane.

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

- **Splitting a maximized pane:** `split_pane` clears maximize first; the newly created split glides its source pane `[100%, 0%] → [50%, 50%]` behind while blooming the incoming pane `62% → 100%` inside its restored subtree.
- **Closing a maximized pane:** Because the split was hidden behind maximize, closing the maximized pane snaps directly to the un-maximized surviving layout with no phantom collapse.
- **Right sidebar auto-sheet and unmeasured panes:** If splitting right crosses `SPLIT_COL_MIN_WIDTH` (`340 px`) while the right sidebar is open and docked, `SidePanelState::step_animation` handles the `docked ↔ sheet` transition independently without secondary geometry tracking; unmeasured panes fall back cleanly to fluid interior sizing.
- **Frame stepping and deterministic testing:** Step the transition clock via `cx.background_executor().now()` (consistent with `TerminalInteraction` cursor blink) and schedule next frames via `window.on_next_frame` + `window.request_animation_frame()` (matching `render_active_tab`'s `side_panel.step_animation`). Expose a `#[cfg(test)]` `finish_pane_transition()` helper and test with virtual clock / `cx.set_reduce_motion(true)` so existing instant-layout tests remain deterministic and new animation tests inspect `t = 0`, mid-animation, and settled frames without sleeps.

### Affected files (Part 2)

- `crates/runner-app/src/surfaces/panes/transition.rs` & `state.rs` — `PANE_SPLIT_TRANSITION_MS = 250`, quartic ease-out (`ease_out_quart`), `split_animated_shares`, `split_animated_gutter`, `split_bloom_scale` (`0.62 → 1.00`), `split_bloom_opacity` (`0 → 1` over first `~110 ms`), `close_ghost_scale` (`1.00 → 0.65`), `close_ghost_opacity`, `PaneTransition`, `ClosingPaneGhost`, pure tree parent-lookup/bounds-projection/share/gutter math, reduced-motion gate.
- `crates/runner-app/src/surfaces/panes/tab.rs` — step `PaneTransition`, schedule animation frames, pass transition + `allow_resize` into `render_pane_node`.
- `crates/runner-app/src/surfaces/panes/tree.rs` — two-layer Layered Recede + Bloom split container (Layer 0 smoothly gliding source pane + Layer 1 settled divider and centered `62% → 100%` blooming incoming card with settling shadow) and two-layer reverse close container (Layer 0 expanding survivor + Layer 1 non-interactive fixed-slot `100% → 65%` shrinking `ClosingPaneGhost`).
- `crates/runner-app/src/surfaces/panes/pane.rs` & `crates/runner-app/src/surfaces/remote_client/workspace/render.rs` — center the incoming pane's settled 2-axis interior inside `.overflow_hidden()`, and gate `resize_owner` and `front_page_pane_bounds` updates on `allow_resize`.
- `crates/runner-app/src/platform_ui/{mod,macos,windows,linux}.rs` — OS Reduce Motion integration alongside `App::reduce_motion()`.
- `crates/runner-app/src/surfaces/chat/layout.rs`, `close.rs`, `crates/runner-app/src/surfaces/sidebar/archive.rs`, `crates/runner-app/src/surfaces/remote_client/bridge.rs` — trigger split/close transitions and snap on `move_pane`, `resize_split`, `toggle_maximize_pane`, and tab/remote switches.

## Non-goals

- Divider drag-resize (`resize_split`), pane drag-drop reordering (`move_pane`), maximize/restore animation, closing the last remaining pane in a tab (closes the tab), legacy layout presets, mission slot grids, Settings toggles (uses OS Reduce Motion), and any daemon/protocol/CLI/SQLite changes (`frontend-only`).

## Guide pages

No user-guide text changes are required: `docs/guide/reference/keyboard-shortcuts.md` and `docs/guide/zh-CN/reference/keyboard-shortcuts.md` already describe holding the primary modifier without hardcoding milliseconds. Update `WS-SIDEBAR-06` in `docs/tests/regression/workspace.md` to reflect the `500 ms` hold delay.

## Validation

### Automated (`cargo test -p runner-app`)

1. **Shortcut reveal timing and modifier latch:** unit tests covering `SHORTCUT_PILL_REVEAL_DELAY` (`499 ms` hidden, `500 ms` shown), `Idle → Pending → Shown`, `Idle → Suppressed` (`⇧` then `⌘`), `Pending/Shown → Suppressed` on second modifier / key down / mouse down, latch persistence when releasing `⇧` before `⌘` or receiving repeated `ModifiersChanged`, and reset to `Idle` on primary modifier release and window blur.
2. **Pane transition math and tree anchoring:** unit tests covering quartic ease-out (`0 → 0.9375 → 1`), receding split shares (`[100, 0] → [50, 50]`) + gutter (`0 → ISLAND_GAP`), split bloom scale (`0.62 → 1.00`), fast split opacity ramp (`0 → 1` by `raw = 0.44`), reverse close ghost scale (`1.00 → 0.65`), 2-axis `split_settled_sizes` target sizing across `Row`/`Column`/zoom, close Layer 0 expansion from custom ratios (`[30, 70] → [0, 100]` and `[70, 30] → [100, 0]`) + gutter `ISLAND_GAP → 0`, nested split isolation (`Split(A, Split(B, C))` closing `C` or `A`), `reduce_motion` skip, and cancellation on drag/move/maximize/tab-switch.
3. **Visual / integration tests:**
   - Layered Recede + Bloom split starts the existing pane at full width in Layer 0 (`0` frame-0 snap) and glides it smoothly to its settled share while Layer 1 blooms the incoming card symmetrically `62% → 100%` around its fixed midpoint with centered settled-size interior, sending **0** PTY resize pushes while active and **1** clean resize push at settled bounds on settle.
   - Reverse layered close eases Layer 0 survivor from custom pre-close share to `100%` while Layer 1 `ClosingPaneGhost` shrinks symmetrically `100% → 65%` around its fixed pre-close midpoint, passes pointer clicks straight through Layer 1 to the expanding Layer 0 survivor, and sends **0** intermediate + **1** settle PTY resize push.
   - Immediate typing after split lands in the incoming pane's launcher search; immediate typing after close lands in the surviving pane (`#1283` invariant) while the ghost shrinks.
   - Rapid back-to-back splits and closes snap the prior transition and settle at the authoritative `PaneLayout` with projected 2-axis bounds and no leaked ghosts or corrupted split ratios.
   - `cx.set_reduce_motion(true)` and native OS Reduce Motion settle on frame 1 with zero animation frames requested.

### Visual check (owner before merge)

Verified live on macOS by Jason (2026-12-09) before merge:

1. **Tab shortcut pills (`WS-SIDEBAR-06`):** Routine shortcuts (`⌘C`, `⌘V`, `⌘K`, `⇧⌘P` releasing `⇧` before `⌘`, `⌘-click` on a file link) do not flash sidebar pills; holding bare `⌘` for `~500 ms` reveals `⌘1`–`⌘9` cleanly and hides on keypress or release.
2. **Split right (`⌘D`) and split down (`⇧⌘D`):** Smooth `250 ms` quartic ease-out Layered Recede + Bloom (existing pane glides smoothly behind while incoming pane blooms `62% → 100%` symmetrically around its fixed midpoint with settling drop shadow) on both an active chat pane and a terminal tab, with no mid-animation terminal reflow storm and one clean reflow on settle.
3. **Close pane (`×` and `⌘W`):** Reverse layered close on an empty pane, live shell pane, and archived chat pane (including custom dragged ratio and 3-pane nested split): Layer 0 survivor glides smoothly to `100%`, Layer 1 ghost shrinks `100% → 65%` centered in its fixed slot while passing clicks through, untouched sibling stays stationary, and immediate typing lands in the surviving pane (`WS-PANE-08`).
4. **Reduced motion & edge interactions:** macOS Reduce Motion snaps instantaneously; divider drag and tab switch mid-animation cancel cleanly.
