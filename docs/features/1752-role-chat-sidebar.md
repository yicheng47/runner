# 1752 — Role chats in Workspace and Active

Tracked in [#1752](https://github.com/yicheng47/runner/issues/1752). The design was approved on 2026-12-17. Row order, view history, dragging and the line for projects whose chats are all under Roles were settled the same day.

The Pencil source is `runner/desktop/specs/1752-role-chat-sidebar.pen` in the private `yeelinks_design` repo. See **Workspace and Active** (`rmXzK`), **Empty sidebar states** (`wws2J`) and **Missions linked to role chats** (`F8GAji`).

## Motivation

Today the Chat action on a saved role starts a fresh chat. To continue an earlier conversation, people have to remember its project or tab title. In Workspace and Active, selecting a role should return to the last chat the user viewed with that role. The **+** action starts a new one.

## Scope

### One home for each tab

Rename the built-in Projects view to **Workspace**. Keep its preset identity, saved order, enabled state, status filters and shortcuts. Update the switcher and Settings → Left sidebar, including its preview and reset defaults. Keep **Projects** as a section within Workspace. Keep the Roles and Crews management views available in the switcher.

| View | Sections in order | When empty |
| --- | --- | --- |
| Workspace (default) | Pinned → Roles → Projects → Recents | Hide empty Pinned. Keep the add buttons for Roles, Projects and Recents. Each section shows its own message — “No role chats yet.”, “No projects yet.” or “No chats yet.” |
| Active | Pinned → Roles → Sessions → Missions | Hide each empty section. With nothing left, show “Nothing is running or waiting.” A lone terminal shows **Sessions 1**. |

Build each view from the current computer’s existing sidebar tabs and mission links. Each role row groups that computer’s direct chats across projects. Grouping leaves the session, project and working directory intact. Switching views keeps the current tab, pane and selection.

1. Resolve links, status and pinning before assigning a section. Keep each chat tab and its linked missions together. A matching chat or mission brings the whole group into view, including a stopped parent or an ended child. Always show unresolved errors and pending approvals, regardless of the status filter.
2. Put pinned groups first in pin order when Pinned is enabled. Each appears once, even when stopped. When Pinned is disabled, apply the view’s filters and show qualifying pinned role tabs first inside their role in pin order. Sort roles alphabetically by handle. Within a role, sort the remaining chats by creation, oldest first, in both views: a role spans projects, so a tab’s position within its project cannot order them. Activity never moves a role or its chats. Preserve the existing ordering rules for tabs outside Roles.
3. Group single-chat tabs with a direct role identity under Roles. Use the host’s role identity, never the chat title or the runtime. On this computer that is the role ID. A remote host sends only `role_handle`, which is unique on that host and cannot be edited, so group remote chats by computer and handle. Label a role with its display name, or with its handle while a remote host’s role list is unavailable. This needs no protocol change. A multi-pane tab keeps its single split row and its linked missions, even when one pane runs a role chat. Older hosts lacking role identity keep the ordinary tab row.
4. In Workspace, keep the remaining rows under their projects or Recents. Active combines remaining chat, split and terminal tabs under **Sessions** in creation order, oldest first. **Missions** contains standalone missions only, including a mission whose linked chat is archived or has no tab. A drawer shell or mission member never creates a separate session row.

Count rows after filtering and placing pins, before folding a section. Count tabs in Sessions, standalone missions in Missions and direct chat tabs under each role. In the populated example, **Sessions 3** includes *CLI shortcuts*, *cargo nextest* and *Draft outline*. The mission *Check keybindings* sits under *CLI shortcuts*. Only *EPUB import* counts toward **Missions 1**. In Active, keep the location line on ordinary and pinned rows. Use the accent-colored square-terminal icon for live terminals.

Workspace shows all statuses by default. Active defaults to Running and Attention. In the populated Active example, Stopped is enabled to show Release checks. With that filter off and no attention pending, Release checks drops out and Reviewer shows **1 chat**.

### Returning to a role

- A saved role enters the sidebar with its first direct chat. Saving a role or cancelling the launcher never creates a role row. Archiving the last chat removes the group. Restoring a qualifying chat brings it back.
- Select the role name or avatar to open the chat the user viewed most recently among those included in this view, including pinned chats. Opening a role never implicitly launches or resumes a process. A background update cannot change the target. If the saved target is gone, use the most recently viewed remaining chat. With no view history, such as right after upgrading, use the newest chat.
- The app keeps its own view history in its settings, separately for each computer and keyed by session, and it survives a restart. A chat counts as viewed when its tab becomes the active tab of a focused window, however it was opened. All windows share the history. Views from a phone or another computer do not count. Drop entries for chats that are gone once that computer’s chat list has loaded. Do not use `last_viewed_at` on the tab’s node: `clear_unread_on_startup` stamps every unread tab with the daemon’s start time, and remote hosts do not send it.
- **Roles +** opens the saved-role picker for a new chat. When no roles exist locally, offer New role. The **+** on a role appears on hover and opens the launcher with that role selected. Reuse the launcher’s project and folder choices. Retain remote limits on role management.
- Use a standard project child row for each role chat. Show the logo of the agent running the chat, the same mark a plain chat uses, with the title, status, hover menu and normal context actions. The role header carries the avatar, so a role chat shows it only outside Roles, such as in Pinned. Within Roles, show the project and working directory in the tooltip. Keep Stop and Resume in the pane. A stopped chat is dim and opens its existing pane. For a chat without links, highlight only the selected row. Keep the role neutral.
- Count only the chats listed beneath the role. With three eligible chats and one in Pinned, Reviewer reads **2 chats**. When all eligible chats appear in Pinned, keep the role as a shortcut with **1 pinned chat** or the plural and omit the chevron. Unpinning restores a chat to the group. A single chat under the role stays directly visible. Use the role chevron for multiple children. Folding leaves the count intact and surfaces urgent hidden activity.
- Dragging a role chat pins it, unpins it or moves it to another project. Chats within a role and the roles themselves cannot be reordered, so show no insertion line there. In Workspace, dropping a role chat on a project (its header or its child list) or on Recents changes its project as it does today. That drops its mission links, because a mission links only to a chat in its own project, and the missions stay in theirs. Highlight the project or Recents rather than a position between rows, because the chat stays under its role and only its tooltip changes. A pinned role chat dropped there is also unpinned and returns to its role. Dropping a pinned role chat on Roles unpins it and keeps its project, in both views.
- Use the existing section add icon, header New tab button, search, pin controls and tab menus. Assign number shortcuts to visible tab and mission rows in rendered order. Section headers, role shortcuts and folded children take no number.

### Project and role indentation

Reuse the native `project_children()` layout for expanded roles in both views. At default scale the continuous 1 px guide sits 12 px from the header’s left edge. It spans the child list, including the 2 px gaps between rows, and ends with the last child. Leave 8 px between the guide and the ordinary row background, including on hover and selection. Keep the right edge aligned with the header. Use the regular 13 px sidebar label and the existing selected-row rim.

Preserve the current project header highlight separately from its selected child. An expanded empty project keeps its guide beside **Empty** (Pencil `Syslr`). When such a project has chats listed under Roles in this view, replace **Empty** with **1 chat under Roles** or the plural, in the same place and style. It stays a drop target and is not a link. Deleting a project still counts and offers to archive all of its chats, including those under Roles. Collapsing a group removes its guide. When every chat is in the Pinned section, the role shows the pinned count without an empty child list or guide.

Reserve the elbow connector for a chat and its linked missions. The linked group outline extends 6 px into the 8 px gap to fit its disclosure, leaving 2 px clear of the straight guide. Keep the elbow inside the group. Moving the group to Pinned removes the outer role guide and preserves its internal links.

### A mission linked to a role chat

Both views show a linked mission under the specific chat it reports to. In the linked example, **Reviewer** has two chats, **Route changes** and **Release checks**. Only Route changes has a mission, **Verify routes**. Selecting Verify routes opens the mission. Selecting Route changes returns to the chat.

Keep Runner’s linked group highlight around the chat and its missions. Use a brighter, semibold title for the selected row within that group. Show a flag and the mission’s own status on each child. The role row stays neutral.

- The chat chevron folds just its missions. Show the mission count, most urgent status and indicator on the collapsed chat. Preserve the fold across views. Expanding a role restores each chat’s own disclosure state. A hidden approval must remain discoverable.
- Count the group as one chat under the role. Linked missions never add to any section count. Pinning or unpinning either row moves the entire group. In the example, pinning Route changes leaves Reviewer with **1 chat** and Missions still shows **1**.
- Reuse the existing link picker, drop checks and archive confirmations. Only eligible chats accept links. Preserve same-project linking, one-step cross-project move-and-link and the chat chooser for split tabs. Dropping on a role heading cannot attach a mission to an arbitrary chat. Explicitly dragging a mission out can unlink it, including the existing unlink-and-pin gesture.
- On unlink, the chat stays put. Return the standalone mission to its own project or Recents in Workspace and to Missions in Active when eligible. During a drag, expose empty destinations so the user can drop there. With the last link gone, remove the group treatment and disclosure. Keep other mission links and the current selection intact.

## Implementation phases

1. Reuse the existing view settings and tab-to-mission grouping. Derive the section order, counts and visible shortcut order from one projection for local and remote windows. Keep existing project membership, process lifetime and link storage. The work stays in `runner-app`, with no daemon, protocol or database change.
2. Render role headers, chat rows and linked groups. Wire return, start, pin, disclosure, drag targets, focus and attention across both views. Keep group and last-viewed state scoped to the computer. Both views share each role’s fold. New sections start expanded, and the saved folds of the old Agents and Terminals headings are ignored. Update the settings preview, switcher and localized strings.
3. Update the English and corresponding `zh-CN` guide pages under `docs/guide/` for `concepts/roles.md`, `concepts/projects.md`, `concepts/missions.md`, `guides/chats-and-windows.md`, `guides/remote-access.md` and `reference/keyboard-shortcuts.md`. Align the existing regression expectations with the new section names and counts.

## Verification

Automate placement, counts, role and chat order, selection fallback and shortcut ordering with the same sample tabs under both presets. Cover view history across a settings reload, with an unread chat whose node has a newer `last_viewed_at`, and with no history. Cover dropping role chats, pinned and not, on a project, Recents and Roles, and the line shown by a project whose chats are all under Roles. Include pinned-only roles, Pinned disabled, status filtering, split tabs, older remote hosts and links whose chat leaves the sidebar. Test saved Projects settings loading as Workspace without resetting the user’s selections.

For live checks, use only chats and missions created for the test in the development app. Apply the following cases from the [regression suite](../tests/regression/README.md) to the changed behavior.

| Check | What to verify and why |
| --- | --- |
| First use and return | Start two chats with one role in different projects. Switch away, let the older chat produce activity and return via the role. Verify focus returns to the last viewed chat without launching another. Leave the older chat unread, restart the development app and daemon, and verify the role still opens the last viewed chat. Stop, reopen, pin both, unpin, archive and restore to verify the first and last row transitions. |
| View settings · SET-SIDEBAR-01 | Load saved Projects preferences, reorder the views, change filters, toggle Pinned, restart and reset defaults. Verify the switcher uses the new name and saved order. Check that the preview reflects the same filters and grouping rules as the sidebar. |
| Pinning and selection · WS-SIDEBAR-01, WS-SIDEBAR-06, WS-SIDEBAR-08, WS-SIDEBAR-09 | Compare both views at 220–240 px and 288 px in dark and light. Compare the selected chat and its project header with `Syslr`. Verify the guide stays clear of the row and continues beside **Empty** in the next project. Verify normal hover, selection, the avatar on role headers and pinned role chats, the agent logo on chats under a role, and location tooltips. Start one chat with a different agent from its role's default and verify its logo differs. Toggle Pinned and Stopped, fold sections and relaunch. Counts, disclosure and number shortcuts should follow the same rows. Drag a role chat onto another project and onto Recents: its row stays under the role, its tooltip shows the new project, and the project it left shows **Empty**, or the **under Roles** line if it still has role chats. Move a chat with a linked mission once and verify the mission stays in its project, unlinked. |
| Active · WS-ACTIVE-04, WS-ACTIVE-05, WS-ACTIVE-06 | Mix a role chat, a plain chat, a split, a terminal, a drawer shell and a standalone mission. Verify each eligible tab appears once. Sessions follows creation order and Pinned follows pin order. Switch views, drag to pin and unpin, then leave just the terminal and finally nothing. |
| Linked chat · WS-SIDEBAR-04, MIS-ARCH-01 | Start with two chats under one role. Link two missions to one chat. Verify one continuous guide outside the group and elbows only from the chat to its missions. Select each row and check the group stays highlighted while only that row has the brighter title. Collapse the chat and role with an approval pending, expand both, then pin from a mission and switch views. Confirm the group moves once, the approval is visible and the counts stay correct. Unlink, cancel an archive, then archive and restore separately to catch stale or duplicated links. |
| Remote · REMOTE-WIN-02, REMOTE-LINK-01 | Repeat the role, pin and link transitions on the same-Mac two-host fixture. Verify host changes appear once and never redirect a local role with the same handle. Verify the role’s label, and that returning to it uses this computer’s view history for that host. |
