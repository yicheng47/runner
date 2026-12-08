# #1588 — Active view drag-and-drop and one-step cross-project mission linking

## 1. Starting point

- **Issue:** [yicheng47/runner#1588](https://github.com/yicheng47/runner/issues/1588) (`feature`, `P1`, milestone `0.21`)
- **Spec:** `docs/features/1588-active-drag.md` (authoritative behavior contract on this branch)
- **Design:** `yeelinks_design` `8d7e93c`, `runner/desktop/specs/1588-active-drag.pen` (board `N2FYg`; PNG `runner/desktop/specs/exports/1588-active-drag/board1-active-drag.png`). Canvas wins on visual detail; spec wins on behavior.
- **Branch / Worktree:** `feat/1588-active-drag` at `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1588-active-drag`
- **Base:** `origin/main` at `6cf12225`

Work only in this worktree with its own Cargo `target/` (never share `CARGO_TARGET_DIR`); the root checkout stays on `main`. Ignore sibling worktrees (`feat/1330-*`, `feat/1590-*`, `feat/1602-*`, `fix/1154-*`).

## 2. Problem and outcome

Active view (`crates/runner-app/src/surfaces/sidebar/active.rs`) has no drag-and-drop, forcing users into Projects or context menus to manage `PINNED` or link/unlink missions (`#748`). Meanwhile `sidebar/drag.rs::can_link_drop` rejects dragging a mission directly onto a chat in another project or Recents.

**Outcome (`frontend-only` in `runner-app` + i18n + guide):**

1. Enable drag-and-drop in Active: `PINNED` reorder/pin/unpin (with dashed `Drop to pin` when `PINNED` is enabled and empty — Option P1), mission drag-to-link onto agent chats, and Option A1 section-outline + header pill (`Unlink from <chat>` / `Unpin`) over `AGENTS`/`TERMINALS`, keeping `AGENTS`/`TERMINALS` creation-ordered with zero reorder lines.
2. Enable one-step cross-project mission drag-to-link in **both Active and Projects**: keep `#748`'s same-project invariant (`#1298` closed), show `Move to <project> & link` / `Move to Recents & link` on cross-project drops (Option L1; keep `Link to <chat>` on same-project drops), and run `move_item` before `link_mission`.
3. Respect all remote companion capability gates and update EN/`zh-CN` i18n and `chats-and-windows.md`. Zero daemon, protocol, SQLite, or CLI changes.

## 3. Read first

- `docs/features/1588-active-drag.md` (full signed-off contract and options A1, P1, L1)
- `crates/runner-app/src/surfaces/sidebar/{active.rs,drag.rs,link.rs,rows_render.rs,view.rs}`
- `crates/runner-app/src/assets.rs` (`pin.svg`, `pin-off.svg`, `link.svg`, `link-2-off.svg` exist)
- `crates/runner-app/src/surfaces/sidebar/{link_tests.rs,tests.rs}`

## 4. Deliverables and boundaries

1. **Active drag (`active.rs`, `view.rs`, `drag.rs`):**
   - Wire `.on_drop` on the scroll container in Active; make Active rows draggable via `SidebarNodeDrag` (excluding inline rename / start-pending; dim dragged mission rows at `0.45`).
   - **`PINNED` (when `view.pinned_section` is on):** reuse `DropKind::Pinned` 2 px `$accent` reorder lines + end divider; dropping unpinned rows pins at index; dropping linked missions unlinks + pins at index. When `PINNED` is enabled and empty, show dashed `$accent` `Drop to pin` (`pin.svg`, P1) at top while dragging (hidden at rest and when `Pinned section` is off).
   - **Unpin & Unlink (Option A1):** dragging a pinned row over `AGENTS`/`TERMINALS` (or an unpin zone below `PINNED` if all rows of that kind are pinned or the section is collapsed) outlines the container (`1 px $accent` + faint tint) and shows a right-aligned `$accent` `Unpin` pill (`pin-off.svg`) in the header. Dragging a linked mission over `AGENTS` outside its group (not over another linkable chat) shows the same outline + `Unlink from <chat>` (`link-2-off.svg`) and calls `unlink_mission`. Zero between-row reorder lines in `AGENTS`/`TERMINALS`.
   - **Link drop:** full-row link drop on agent chats in `AGENTS`; keep middle-half link vs quarter reorder split on agent chats in `PINNED`. Terminal tabs and the mission's current chat never accept link drops.
2. **One-step cross-project move → link (Active + Projects):**
   - Lift `mission_node.parent_id != tab_node.parent_id` rejection in `can_link_drop` (remote cross-project requires `&["move", "linkMission"]`).
   - Option L1 pill copy: `Move to <project> & link` / `Move to Recents & link` when `mission_node.parent_id != tab_node.parent_id`, else `Link to <chat>` (also in Projects' `drop_hint`).
   - Run `move_item` to the target tab's project **before** `link_mission` (local, remote, and Projects' `LinkChange::Link` between-row drops). For multi-chat split tabs (`open_link_picker`), query `chat_choices` from the **target tab's** `project_id`, and run `move_item` → `link_mission` only on pick (`Esc` does neither).
3. **i18n & Guide:** Add `ui.drop_to_pin`, `format.move_to_project_and_link`, and `ui.move_to_recents_and_link` to `crates/runner-app/i18n/{en,zh-hans}.toml`; update `docs/guide/{,zh-CN/}guides/chats-and-windows.md`.
4. **Non-goals:** No daemon/protocol/SQLite/CLI changes (`#1609` is separate), no reorder in `AGENTS`/`TERMINALS`, no cross-project links without moving the mission (`#1298` closed).

## 5. Validation and handoffs

- **`@coder`:** Add `runner-app` tests covering Active `PINNED` reorder/pin/unpin, empty `Drop to pin` (on/off), A1 unlink/unpin, Active + Projects cross-project move→link + multi-chat picker pick/cancel + between-row group drops, and remote capability gates (`move`+`linkMission`, `unlinkMission`, `pin`, `reorderPinned`). Run `make verify`, stress-loop any watcher/daemon-backed new tests (`cargo nextest run -p runner-app --stress-count 20 -E '<filter>'`), and check `git diff --check`. Do not launch the desktop app. Hand off working tree to `@reviewer` before opening a PR; fold this brief into the implementation commit before final push (keep `docs/features/1588-active-drag.md` and `docs/features/README.md`).
- **`@reviewer`:** Audit cross-project `move_item` → `link_mission` ordering (single-chat, multi-chat picker pick/cancel, Projects group drop, remote compound action), Active `PINNED`/empty `Drop to pin`/unpin edge cases, stale drag cleanup, Dark & Runner Light tokens, i18n/guide parity, and race-free tests. Hand off clean candidate + live checks to `@qa`; add `reviewed` naming the head SHA once the PR opens.
- **`@qa`:** Acquire `script/qa-lock acquire --timeout 540` before `make run` in this worktree, release after exit, and log evidence in `docs/tests/runs/1588-active-drag-mac.md`. Run selected macOS checks from `docs/features/1588-active-drag.md`: Projects cross-project drag-to-link (single + multi-chat pick/cancel) + WS-SIDEBAR-01; Active drag (empty `Drop to pin`, `PINNED` reorder, A1 unpin/unlink, same + cross-project link, Dark & Runner Light at 220–240 px); remote parity on the same-Mac two-host relay fixture. Use `mac-drag` if needed.

## 6. Authorization

Jason approved a `neon trio` (`coder`, `reviewer`, `qa`, 3 agents) for `#1588`. Authorized to commit and push `feat/1588-active-drag` (folding this brief into the implementation commit before final push), open a non-draft PR against `main` with `Fixes #1588`, `frontend-only`, and `risk-medium` (plus `reviewed` by `@reviewer` and `needs-live-test` removed by `@qa` once macOS checks pass and are recorded in the PR body), and drive CI green on all platforms. Do not merge.
