# 1588 — Active view drag-and-drop and one-step cross-project mission linking

Tracking issue: [#1588](https://github.com/yicheng47/runner/issues/1588). Status: design signed off 2026-12-08; ready for implementation. Design source: `runner/desktop/specs/1588-active-drag.pen` in `yeelinks_design` (`8d7e93c`, board `N2FYg`), with export PNG at `runner/desktop/specs/exports/1588-active-drag/board1-active-drag.png`.

## Motivation

Today the Active left sidebar view (`crates/runner-app/src/surfaces/sidebar/active.rs`) has no drag-and-drop, so users must switch to Projects or use context menus to pin or reorder `PINNED` rows and link or unlink missions (#748). With #1330 elevating Active to a primary views-first sidebar mode with its own `PINNED` section, pinning and mission link/unlink gestures should work directly inside Active.

In addition, both Active and Projects currently reject dragging a mission directly onto an agent chat in another project or Recents (`sidebar/drag.rs::can_link_drop`), forcing a separate move-to-project step before linking. Now that #1590 makes projects lightweight folders with optional directories and #1298 is closed to keep `#748`'s same-project invariant, dropping a mission onto a chat in another project should move the mission into that chat's project and link it in one step.

## Design

`runner/desktop/specs/1588-active-drag.pen` (`8d7e93c`) holds one consolidated spec board (`N2FYg`). The canvas wins on visual detail; this spec wins on behavior. Sample data is illustrative.

- **`01 · Unlink · Section Outline` (Option A1, chosen) & `03 · Unpin out of PINNED`:** Hovering `AGENTS` (for unlinking a linked mission or unpinning an agent row) or `TERMINALS` (for unpinning a terminal row) outlines the section list container with a 1 px `$accent` border and faint accent tint (`theme::with_alpha(theme::accent(), 0.06)` or theme-appropriate low alpha) and shows a right-aligned `$accent` pill (`link-2-off.svg` + `Unlink from <chat>` or `pin-off.svg` + `Unpin`) in the section header, with zero layout shift. Option A2 (`02`, dashed drop strip) was not chosen because it shifts rows vertically on hover.
- **`04 · Empty PINNED · Drop to Pin` (Option P1, chosen):** When the Active view's `Pinned section` setting is enabled and currently has zero pinned rows, it stays hidden at rest and reveals a dashed `$accent` `Drop to pin` zone (`pin.svg`) at the top of the list while a row is being dragged. Option P2 (staying hidden when empty) was not chosen.
- **`05 · Cross-Project · Explicit Pill` (Option L1, chosen) & `07 · Projects · 1-Step Link`:** Dropping a mission onto an agent chat in a different project (or Recents) highlights the target chat row with a 1 px `$accent` border, faint accent tint, and right-aligned `$accent` pill (`link.svg`) reading `Move to <project> & link` (or `Move to Recents & link`), while same-project drops keep `Link to <chat>`. Option L2 (`06`, plain `Link to <chat>`) was not chosen so project moves are never silent.
- **`08 · Runner Light Parity`:** Verifies section-outline tint, `$accent` borders, `$accent`/`$accent-ink` pills, and drag-ghost contrast on Runner Light using theme tokens.

## Scope

All behavior changes are `frontend-only` in `crates/runner-app/` (reusing existing daemon RPCs `move_item`, `link_mission`, `unlink_mission`, `pin`, and `reorder_pinned`, plus existing companion actions). No schema, daemon, CLI, or companion wire changes are needed.

### Active view drag-and-drop (`crates/runner-app/src/surfaces/sidebar/active.rs`, `drag.rs`, `link.rs`, `view.rs`)

- **Scroll drop target:** Wire `.on_drop` on the sidebar scroll container in Active just as Projects does, and keep the existing render backstop clearing stale drag markers when `!cx.has_active_drag()`.
- **Draggable rows:** Make Active rows (tabs, linked-group heads, unlinked missions, and linked missions — except while inline-renaming or start-pending, and gated on remote companion capabilities) draggable using `SidebarNodeDrag`, dimming a dragged mission row (`opacity(0.45)`) as Projects does.
- **`PINNED` section (when `view.pinned_section` is on):**
  - Reordering inside `PINNED` reuses `DropKind::Pinned` with 2 px `$accent` before/after lines and an end drop divider (`reorder_pinned`).
  - Dragging an unpinned row from `AGENTS` or `TERMINALS` onto `PINNED` pins it at the dropped position (pinning the tab/group head, or for a linked mission unlinking it first and pinning it as a standalone pinned mission at that index, matching `#748`).
  - When `view.pinned_section` is on and `projection.pinned` is empty, reveal the dashed `Drop to pin` drop zone (`pin.svg`, Option P1) at the top of the Active scroll list while dragging any unpinned row (when remote capabilities allow `pin`, plus `unlinkMission` if dragging a linked mission). Dropping there pins the item (unlinking first if it is a linked mission). When `view.pinned_section` is off, never show `Drop to pin`.
  - Dragging a pinned row (tab, linked group head, or unlinked pinned mission) from `PINNED` onto `AGENTS` (for agent rows) or `TERMINALS` (for terminal rows) highlights that section container with the Option A1 1 px `$accent` border, faint accent tint, and right-aligned `Unpin` pill (`pin-off.svg`) in the section header; dropping unpins it (`pin(&node, false)`). When `AGENTS` or `TERMINALS` is collapsed or currently hidden because all active rows of that kind are pinned, still provide a clean unpin drop target on the non-pinned area below `PINNED` (for example a section header or drop zone when dragging a pinned row) so a user can always drag out of `PINNED` to unpin.
- **`AGENTS` and `TERMINALS` stay creation-ordered:** Never draw between-row reorder lines inside `AGENTS` or `TERMINALS`.
- **Linking missions in Active:**
  - Dragging any unarchived mission (unlinked or already linked to a different chat) onto an agent chat tab row in `AGENTS` highlights the full row (no top/bottom reorder quarters needed in `AGENTS`) with a 1 px `$accent` border, faint accent tint, and the right-aligned link pill.
  - Dragging a mission onto an agent chat tab row inside `PINNED` keeps `#748`'s `chat_row_zone` split (middle half links; top and bottom quarters keep `PINNED` reorder lines), so a user can either link into a pinned chat group or reorder/pin beside it.
  - Dropping onto a single-chat tab links the mission to that chat (moving project first when cross-project). Dropping onto a multi-chat split tab opens `LinkPicker` scoped to that tab's agent chats (see Cross-project move-then-link below).
  - Terminal-only tabs and the mission's own currently linked chat never accept link drops.
- **Unlinking missions in Active (Option A1):**
  - Dragging a linked mission (from either `PINNED` or `AGENTS`) over `AGENTS` outside its own group and not over another linkable chat row outlines the `AGENTS` list container with a 1 px `$accent` border + faint accent tint and displays the right-aligned `Unlink from <chat>` pill (`link-2-off.svg`) in the `AGENTS` header.
  - Dropping calls `unlink_mission`, which unlinks the mission (and leaves it unpinned in its project if it came from a pinned group, matching `#748`).

### One-step cross-project mission drag-to-link (Active + Projects)

- **Lift the same-project drag restriction in `can_link_drop` (`drag.rs`):** Allow dropping a mission onto an unarchived agent chat tab in a different project (or between Recents and a project) in both Active and Projects, provided the mission is not already linked to that chat and remote capabilities satisfy `&["move", "linkMission"]`.
- **Same-project vs cross-project pill copy (Option L1):**
  - When `mission_node.parent_id == tab_node.parent_id`, show `Link to <chat>` (`format.link_to_chat_named`).
  - When `mission_node.parent_id != tab_node.parent_id`, show `Move to <project> & link` (`format.move_to_project_and_link`) when the target chat is inside a project, or `Move to Recents & link` (`ui.move_to_recents_and_link`) when the target chat is in Recents.
  - Apply the same pill copy when dropping a mission between two rows of a linked group in another project in Projects view (`drop_hint` / `drop_line`).
- **Move-then-link execution order:**
  - Because the daemon enforces `#748`'s same-project invariant (`ensure_linkable`), a cross-project link drop MUST execute `move_item` (moving the mission node into the target tab's `parent_id` project node or `None` for Recents) **before** `link_mission`.
  - If `move_item` fails, stop and report the error without calling `link_mission`. If `link_mission` fails after `move_item`, refresh store and report the error cleanly.
  - **Multi-chat split tab picker (`open_link_picker`):** For a cross-project drop onto a tab holding multiple agent chats, resolve `chat_choices` using the **target tab's** `project_id` (not the mission's old `project_id`), and perform `move_item` → `link_mission` only after the user picks a chat. Cancelling the picker (`Esc` or click outside) performs neither move nor link.
  - **Between-row group drop in Projects (`LinkChange::Link`):** When dragging a mission from Project A between two linked missions in Project B's group, run `move_item` to Project B (at that group position) before `link_mission` (both local and remote, and when deferred through `PendingMove` for multi-chat tabs).

### Remote companion capability gates

- Same-project link drop: requires `linkMission`.
- Cross-project link drop: requires both `move` and `linkMission` (reject hover if either is missing).
- Unlink drop onto `AGENTS`: requires `unlinkMission`.
- Linked mission dropped into `PINNED` (or `Drop to pin`): requires `unlinkMission`, `pin`, and `reorderPinned` (or `unlinkMission` + `pin` for empty `Drop to pin`).
- Unpinned row dropped into `PINNED` (or `Drop to pin`): requires `pin` + `reorderPinned` (or `pin` for empty `Drop to pin`).
- Reordering inside `PINNED`: requires `reorderPinned`.
- Unpinning out of `PINNED` onto `AGENTS` / `TERMINALS`: requires `pin`.

### Localization and documentation

- Add new strings to `crates/runner-app/i18n/en.toml` and `crates/runner-app/i18n/zh-hans.toml`:
  - `ui.drop_to_pin` (`"Drop to pin"` / `"拖放至此置顶"`)
  - `format.move_to_project_and_link` (`"Move to {project} & link"` / `"移至 {project} 并关联"`)
  - `ui.move_to_recents_and_link` (`"Move to Recents & link"` / `"移至最近并关联"`)
  - Reuse existing `ui.unpin`, `format.link_to_chat_named`, and `format.unlink_from_chat`.
- Update `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` to document Active view drag-and-drop (`PINNED` reorder/pin/unpin, `Drop to pin`, linking/unlinking missions in Active) and 1-step cross-project mission drag-to-link in both Active and Projects.

## Decisions

Settled on the canvas (Jason, 2026-12-08, `yeelinks_design` `8d7e93c`, board `N2FYg`):

- Keep `#748`'s same-project invariant (`#1298` closed as not planned); cross-project drag-to-link moves the mission into the target chat's project first and then links it in one step in both Active and Projects.
- **Unlink & Unpin in Active:** Option A1 — section outline + right-aligned `$accent` pill in the section header (zero layout shift).
- **Empty `PINNED` in Active:** Option P1 — hidden at rest; reveal a dashed `Drop to pin` zone at the top while dragging when `Pinned section` is enabled.
- **Cross-project link pill:** Option L1 — `Move to <project> & link` / `Move to Recents & link` on cross-project drops; keep `Link to <chat>` on same-project drops.

## Guide pages affected

- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md`.

## Verification

### Automated (`runner-app`)

- **Active `PINNED` drag:** reorder rows inside `PINNED`; drag unpinned chat/terminal/mission into populated `PINNED` and into empty `PINNED` (`Drop to pin`, hidden at rest and hidden when `Pinned section` is off); drag pinned row out of `PINNED` onto `AGENTS`/`TERMINALS` to unpin (including when all rows of that kind are pinned); drag linked mission into `PINNED` (unlinks + pins).
- **Active link & unlink:** drag unlinked mission onto agent chat in `AGENTS` (full-row target) and in `PINNED` (middle-half link vs quarter reorder); drag linked mission onto another chat to move link; drag linked mission out to `AGENTS` (Option A1 outline + `Unlink from <chat>` pill, zero between-row reorder lines); verify terminal tabs and same-chat targets reject link drops.
- **Cross-project 1-step move-then-link (Active + Projects):** drag mission from Project A onto chat in Project B (verifying `Move to <project> & link` pill, mission moves to Project B and links); drag between project and Recents (`Move to Recents & link`); drag cross-project onto multi-chat split tab (picker lists target tab's chats; pick moves + links; `Esc` cancels with neither move nor link); drag cross-project between two rows of a linked group in Projects view.
- **Remote capability gates:** verify hover/drop rejection when `move`, `linkMission`, `unlinkMission`, `pin`, or `reorderPinned` is absent on remote hosts, and verify cross-project remote action sends `move_item` before `link_mission`.
- **Gates:** `make verify`, plus `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on any new tests that wait on watcher/daemon work.

### Live checks

Selected under `AGENTS.md` Test Scope because this adds new drag-and-drop interactions, overlays, and cross-project move+link flows across Active and Projects in `runner-app`.

| Check | Platform | Why |
| :--- | :--- | :--- |
| **WS-SIDEBAR-01 + #1588 Projects cross-project link** | macOS | Verify Projects drag/pin/reorder still works and dragging a mission from Project A directly onto a chat in Project B (or Recents) shows `Move to <project> & link` and moves + links in one step, including multi-chat tab pick and cancel. |
| **WS-SIDEBAR-03 / WS-SIDEBAR-04 + #1588 Active drag** | macOS | Verify Active drag into empty `PINNED` (`Drop to pin`), reorder inside `PINNED`, drag out to unpin (Option A1), same-project (`Link to <chat>`) and cross-project (`Move to <project> & link`) drag-to-link, unlink out to `AGENTS` (Option A1, no reorder lines), and Runner Light contrast at 220–240 px. |
| **#1588 Remote parity** | macOS | Against a paired host on the same-Mac two-host relay fixture, verify remote Active drag (pin/unpin, link/unlink, cross-project move+link) works cleanly and respects companion capability gates. |
