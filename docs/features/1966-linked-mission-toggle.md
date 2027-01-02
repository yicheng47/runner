# Linked mission count button

[Runner #1966](https://github.com/yicheng47/runner/issues/1966) · Approved January 2, 2027. The desktop design in `yeelinks_design` is `runner/desktop/specs/1966-linked-mission-toggle.pen`. Frame `c5aVo` shows placement and frame `KtJWa` shows behavior, including Active at 220 px and All Hosts in Runner Light.

## Scope

Use the same linked mission button in **Projects**, **Active** and **All Hosts** (multi-host). Include ordinary and pinned groups, chats nested under roles in Active (both when **Roles section** is off and when turned on), and local and remote groups wherever they are shown. A chat can be working while a linked mission needs an answer. Keep those signals separate in all three views.

Default **Settings → Left sidebar → Active → Roles section** to off for fresh settings, missing `rolesSection`, and **Reset defaults**, while keeping the toggle and grouped experience available. Preserve explicit saved `true` and `false` values verbatim with no migration or forced reset, and leave **Projects** as the initial view.

## Interaction

- Replace the leading group chevron, separate link count and collapsed summary line with one button just before the chat status. Align the runtime mark and title with peer chats. Keep the chat's own status, project or branch subtitle, pin and existing group selection treatment. Keep the mission connectors when expanded. Section, host, project and role controls keep their current behavior.
- Center the 20 px pill in a 48 × 28 px target at normal scale. Keep the count in the same place when folding and unfolding. Truncate long titles before sacrificing the button or the trailing action. Use the usual desktop scaling and theme colors with legible warning and error foregrounds in Runner Light.
- Show the total number of missions in the group. When folded, show a right chevron and the highest-priority hidden mission signal, in order of needs you, failed, interrupted, working and unread. Use the flag for a quiet group. Update in place as missions change. When open, use an unfilled flag, count and down chevron. Remove the control and reclaim the space when the last link disappears.
- Clicking any part of the button toggles once in place. Preserve focus and selection, even when clicking another chat's count. The title still activates the chat. Preserve the existing saved expansion keys, per-host separation, filtering, drag and drop, and visible shortcut ordering.
- Hovering the button shows the localized action (Expand missions or Collapse missions) and a summary such as “3 missions · 1 needs you”. Give the control the corresponding accessible action, state and summary using the app's accessibility support. Hovering the title still exposes the chat menu. Keep the count usable when shortcut hints appear.

## Delivery

Share the button and its state interpretation across the sidebar renderers, and update `SidebarView::default_for(PresetKind::Active)` to default `roles_section` to `false`. Keep this a desktop UI change. Update the linked missions and Active sidebar sections of [Chats and windows](../guide/guides/chats-and-windows.md), [Roles](../guide/concepts/roles.md), and their Chinese translations ([chats-and-windows.md](../guide/zh-CN/guides/chats-and-windows.md), [roles.md](../guide/zh-CN/concepts/roles.md)), plus directly affected regression expectations.

## Verification

Cover all three render paths, state priority and updates, group counts, narrow layout, independent hit targets, stable expansion keys, and Active's default-off `roles_section` behavior (fresh settings, missing `rolesSection`, preserved saved `true`/`false`, and **Reset defaults**) in runner-app tests. Include host-scoped groups with colliding tab IDs. Run the app tests, workspace Clippy and formatting checks.

Use these focused live checks on the reviewed macOS development build. The referenced [workspace](../tests/regression/workspace.md) and [remote](../tests/regression/remote.md) cases identify the affected parts of the existing suite.

1. **Projects (WS-SIDEBAR-04).** Test a working chat with several linked missions and a pending question. Click the icon, number and chevron separately, including on an unselected group. Verify the count toggles once without switching chats, the title still opens the chat, and the tooltip gives the total and urgency. Resolve the question while folded and verify the mission signal changes independently. Check persistence across relaunch and removal of the last link.
2. **Active (WS-ACTIVE-04, WS-ACTIVE-06, SET-SIDEBAR-01).** Verify fresh Active defaults to **Roles section** off (flat list with ordinary and pinned groups), then enable **Roles section** and check role-nested groups, persistence across relaunch, and **Reset defaults** restoring Roles off (using isolated development settings and restoring them). Toggle a group independently of its role. Confirm the project or branch stays visible and the control matches Projects. Test the menu, shortcut hints and mission selection to catch neighboring action conflicts.
3. **All Hosts (REMOTE-WIN-07).** Use the documented isolated two-host fixture. Exercise both local and remote groups, including a pinned group. Verify the same button in both states, correct status and location, independent folding across hosts, and that toggling keeps the current host and chat selected.
4. **Layout across views.** Include 220 px and 240 px widths, a long title, dark and Runner Light, and a chat without linked missions. Check for wrapping, overlap, duplicate chevrons or changes to unrelated rows. Cover a two-digit count in a layout test if the live fixture has fewer missions.

Record the candidate, per-view verdicts and screenshot evidence in `docs/tests/runs/1966-linked-mission-toggle-mac.md`.
