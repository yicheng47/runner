# Use Active session rows for chats under Roles

Follow-up to #1752 and PRs #1753, #1766 and #1767. Work on the existing branch `fix/1752-active-role-rows` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1752-active-role-rows`, created from `origin/main` at `d13f1b19`.

## Design and scope

Jason approved the view-specific layout on 2026-12-18. Use `runner/desktop/specs/1752-role-chat-row-options.pen` in yeelinks_design, board **Role chats · Workspace and Active** (`Glbcd`). Read-only PNGs are in `/tmp/runner-1752-active-role-rows.ITrHgq/`. Compare `lmQFn` (Workspace 288 px), `mu1c3` (Active 288 px) and `AavUv` (Active 220 px). This board supersedes the shared child row treatment in the earlier #1752 design and spec.

- In Active, chats inside Roles should follow the normal two-line Sessions layout and sizing. Show the actual runtime icon, title and status with the usual muted location line below. Reuse Active’s project, project › branch, compact folder and missing checkout behavior, including icons and truncation. Keep the location visible during inline rename and preserve the role chat tooltip.
- Give expanded linked missions their own Active location line. A folded chat shows the usual mission count and urgent state in place of location. Keep the group outline, elbow below the runtime icon, guide and independent disclosures aligned with the taller rows.
- Keep Workspace compact with its existing worktree subtitle behavior. Both views retain the compact collapsible role header with the avatar and no count, existing indents, role + and dashed New tab. Preserve selection, actions, shortcuts, grouping, ordering, filtering, pinning and drag behavior. Keep pinned avatars and ordinary session rows unchanged.
- Match the distinction in Settings → Left sidebar sample and populated previews. Update `docs/features/1752-role-chat-sidebar.md`, affected English and zh-CN guide pages (roles and chats-and-windows), and relevant regression expectations.

## Starting points

`crates/runner-app/src/surfaces/sidebar/roles.rs` sends both views through the Workspace row path in `render_role_groups`. Compare `active.rs` (`render_active_row` and preview projection), `location.rs`, `rows_render.rs`, `link.rs` and `surfaces/settings/page/sidebar.rs`. Keep the fix in runner-app and reuse the existing Active presentation without changing role-specific interactions.

## Validation

Coder adds focused coverage for ordinary and linked role chats across views, worktree and folder locations, rename, collapse and preview parity. Follow AGENTS.md for runner-app tests, workspace Clippy, formatting and changed tests with real background work. Reviewer checks the candidate against the board, including runtime overrides, location fallback, status and group hit targets, then hands the reviewed candidate to QA.

QA uses the development app under the shared lock. Record the candidate, results and screenshots in `docs/tests/runs/1752-active-role-rows-mac.md`. Exercise only these affected portions of the regression cases.

- WS-ACTIVE-04/06 and WS-SIDEBAR-08. Switch the same role chats between views at 288 and 220 px in dark and light. Compare project, linked worktree and outside-project locations with ordinary Active sessions. Check long text, runtime icon, status, hover, selection, rename and pin/unpin for clipping, lost context or duplicates.
- WS-SIDEBAR-04. Expand and fold a linked mission and its role separately, checking the location, summary, connector alignment and selection as the row height changes.
- SET-SIDEBAR-01. Compare the sample and populated previews in both views, including toggling Roles, because the preview has its own row rendering.

## Authorization

Jason authorized the three-member neon trio for implementation, independent review and live QA, including commits, pushing this branch and opening a PR against `main`. Jason will handle the merge.

## Addendum — Pin roles and chats independently

Jason added whole-role pinning to this same mission on `fix/1752-active-role-rows`, keeping the two changes separately reviewable under the same Git and PR authorization. Use the Pencil board **Pin roles and chats independently** (`hN4Sd`, `yeelinks_design` `13d2954`, `runner/desktop/specs/1752-role-chat-row-options.pen`; exports in `/tmp/runner-1752-active-role-rows.ITrHgq/`: `hN4Sd.png`, `xAHxz.png`, `e0fZ3.png`, `T2QQm.png`, `DuGwr.png`), with `Glbcd` remaining the row reference.

- In Workspace and Active, give the role header a keyboard-accessible **Pin role** action on hover/focus beside **+**. Pinned headers show a quiet pin at rest and **Unpin role** on hover/focus. Localize tooltips. Keep attention visible. Activating the pin must not activate a chat, fold the role or start a new one.
- Move that single collapsible role group into **Pinned** after the existing individually pinned rows, preserving their order. Keep pinned roles in pin order. Remove the duplicate under **Roles**. Keep normal per-view status filtering and creation order for grouped children. New eligible chats automatically join the pinned role. Preserve independent folding, selection, linked missions, role **+** and dashed **New tab** placement. Reveal the destination for a pin so the move is visible.
- Individual **Pin** and **Unpin** still work in either group location. Explicitly pinned chats and linked groups appear once as standalone pins with the usual avatar. Unpin a chat to return it under its role, even a pinned role. Unpin a role to return it under **Roles** without disturbing any individual pins. Keep the existing **All chats are pinned** note when appropriate. No duplicate row, empty ghost role or misleading empty section. Keep existing chat drag and reorder behavior. No new role drag or mixed ordering required.
- Persist role pins as a sidebar preference per computer shared between views, using existing local/remote role identity. Never bulk-toggle chat pins. Respect **Pinned** and **Roles** settings per view: if either is disabled, keep that view’s usual fallback placement and remember the role pin for re-enabling. Keep this in `runner-app`. Preserve access, number shortcuts and visible order, including when **Pinned** contains only a role. Update Settings previews, English/zh-CN guides and regression expectations.
- Live QA adds the affected portions of `WS-SIDEBAR-01/04/08`, `WS-ACTIVE-04/05/06` and `SET-SIDEBAR-01`: test each pin alone and together in both orders, both unpin paths, new chat, fold/attention, linked groups, shortcut order, toggle fallback and persistence across relaunch at narrow and standard widths in both themes. Automated tests also cover host isolation, filters, all-individually-pinned and last-archived cases. Record results and screenshots in `docs/tests/runs/1752-active-role-rows-mac.md`.
