# Keep single-role splits under Roles

[Bug #1848](https://github.com/yicheng47/runner/issues/1848) affects the Active sidebar when Roles section is on. Splitting a role chat currently moves its tab to Sessions or Pinned as soon as an empty launcher appears. The sidebar checks for a single pane in both row grouping and pin eligibility. A split should keep its place until its role membership changes.

Jason approved option A on 2026-12-27. Use the existing split icon in `runner/desktop/specs/1848-split-role-tabs.pen` in the private design repository. Board `piudo` shows the grouped split in `zwJ6h` and the mixed-role fallback in `fo47y`.

## Group membership

Determine the distinct saved roles of the tab’s non-archived direct chats before status filtering. Preserve existing identity rules, using role ID locally and role handle scoped to the selected computer remotely. Never infer a role from a title, agent runtime or a different computer. Preserve legacy hosts’ fallback when role identity is unavailable.

| Tab contents | Placement in grouped Active |
| --- | --- |
| Rei with an empty launcher, terminal, Files, plain chat or another Rei chat | One row under Rei |
| Rei and Reviewer in either order | Sessions, or Pinned if an existing individual pin applies |
| No remaining role chat | Ordinary tab rules |

Recompute on split, launch, close, move, archive, restore and remote refresh. Removing the second role returns the same tab to the remaining role. Adding a distinct role moves it out even if a filter hides one role’s activity. Keep each visible tab in exactly one section. Preserve selection, layout, input focus, row order and stored pins across these changes. Keep Projects, All Hosts and Active with Roles off on their existing grouping and pin rules.

## Interaction

- Show the existing split icon for a split. Keep the role avatar on the header and runtime icons for single chats. Preserve title, project location, status and selection styling.
- Count matching direct role chats in included tabs before folding. Two Rei chats in one split contribute two chats but only one row. Exclude launchers, Files, terminals, plain chats and linked missions from the role count.
- The role header opens the most recently viewed eligible chat of that role, falling back to its newest eligible chat. Ignore unrelated sibling panes for that choice. Preserve the no-auto-resume rule for stopped chats. A tab click and its numbered shortcut keep the existing tab focus and attention policy. A split consumes one tab shortcut. Keep linked missions nested with their existing disclosure, shortcuts and attention behavior.
- Grouped tabs and their linked missions follow the existing individual pin restrictions across menus, pane titles, keyboard, palette and drag. Keep stored pin order intact and restore ordinary pin behavior when ungrouped. Do not change which drops link or unlink missions.

## Implementation and checks

Share the membership decision between the [Roles projection](../../crates/runner-app/src/surfaces/sidebar/roles.rs), live layout pin checks and drag handling. Reuse the sidebar projection index. Keep the change within the desktop sidebar. No schema or protocol changes. Update [Roles](../guide/concepts/roles.md), its [Chinese translation](../guide/zh-CN/concepts/roles.md) and the affected expectations in [workspace regression cases](../tests/regression/workspace.md), especially WS-ACTIVE-04.

First reproduce the empty split leaving its group. Extend local and remote tests for the membership table, pane order, count and history targeting, switching views, filters, archived members, mixed-role transitions and saved pins. Keep coverage that unrelated splits stay outside Roles. Run runner-app tests, workspace Clippy, formatting and guide parity. Follow the repository’s stress rule for tests that use real background work.

For live QA use owned development fixtures on the reviewed candidate. Exercise the affected parts of WS-ACTIVE-02/04/05/06 and WS-SIDEBAR-01/04/05. Split right and down, fill and remove panes, verify the row and count after each change, compare actual input destinations for header, row and number, and verify folding and linked missions. Check pin restrictions and stored pin restoration across Projects and both Active settings, including drag and keyboard. Verify remote single-host parity with the same-Mac relay fixture and unchanged All Hosts behavior. Record evidence and any limitations in `docs/tests/runs/1848-split-role-tabs-mac.md`.
