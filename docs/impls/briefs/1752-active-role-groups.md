# Simplify role groups in Active

Follow-up to #1752 and merged #1769. Work on `feat/1752-active-role-groups` in the existing worktree `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1752-active-role-groups` from `origin/main` at `d0a18452`. The mission owns this brief.

## Approved design

Use the verified export `/tmp/runner-1752-role-pins.YXF7Uj/d9OcUL.png` for all three slots. It shows eight states from `runner/desktop/specs/1752-role-chat-row-options.pen` in yeelinks_design, **Active · Roles without pinning** (`d9OcUL`). This is the latest decision and supersedes the earlier pinning and row studies. Do not edit the design repo.

- Only Active offers Roles, on by default. Keep saved opt-outs. Remove the + from the ROLES section heading while retaining disclosure and folded activity. Keep the main launcher’s saved-role picker and all unrelated + buttons. Each role still offers + on hover or keyboard focus. It expands that role and opens its scoped launcher with the existing dashed New tab row first. Preserve launcher movement and cancellation. Clicking the name or avatar returns to the last viewed eligible chat, with the existing fallback. The chevron folds only that role.
- Remove whole-role pinning from every surface, including hover, focus, shortcuts, placement, indicators and previews. Old saved role pins must not surface, pin chats, create empty groups or interfere with loading preferences. No destructive migration. Every eligible role stays in ROLES. While grouped, individual role chats and their linked groups remain unpinnable through every route. No duplicate or forced visibility from a saved pin. Keep independent unlinking, ordinary item pinning and filtering intact.
- In Projects and Active with Roles off, individual role chats remain pinnable and unpinnable. Preserve individual pins and their order per computer through view switches, toggles, unrelated reorders and restart. Projects keeps its folder icon, normal project and Recents placement and no Roles toggle.
- Use option C in both states. The 44 px role row has the disclosure, avatar, name and localized matching chat count on the second line (1 chat, 3 chats). Count qualifying direct chats after filtering and before folding. Exclude linked missions and launcher rows. Preserve selection and status rollups, including folded linked missions. No ghost role after the last eligible chat disappears.
- In handle order pair consecutive collapsed roles left to right at sidebar widths of 240 logical px or more. An expanded role and its children span the full width. An unpaired role gets the full row. Below 240 px use one column. Reflow on resize, fold, filtering and launcher expansion. Preserve readable names, truncation/tooltips, count and activity. Stack + over activity in tight pairs as shown. Keep keyboard focus order, accessible actions and nonoverlapping targets. Keep two-line Active child rows with location, actual runtime, selection guide, creation order, linked missions and number shortcuts intact.

## Delivery and validation

Scope to the desktop client. Inspect `crates/runner-app/src/surfaces/sidebar/{roles,active,view,activation,rows,shortcuts}.rs`, settings storage and Settings → Left sidebar sample and populated previews. Keep remote windows consistent. Update EN and zh-Hans strings, the #1752 feature spec, affected guides in both locales (chats and windows, roles, projects, missions, shortcuts, remote access as applicable) and relevant regression rows. No daemon or protocol changes.

Coder adds targeted tests for layout boundaries and ordering, counts, filtered and linked items, actions and keyboard navigation, hidden pins and saved legacy preferences, Settings previews and remote parity. Follow AGENTS.md for runner-app tests, workspace Clippy, formatting, translation checks and applicable async stress runs. Reviewer checks the candidate against the board and the behaviors above. Hand the reviewed candidate to QA. Fixes go through review and affected live retests.

QA uses the locked macOS development app. Record identity, evidence, cleanup and results in `docs/tests/runs/1752-active-role-groups-mac.md`. List selected checks and reasons before testing. Exercise affected portions of these cases only.

- WS-ACTIVE-04/05/06 and WS-SIDEBAR-04/08. Test multiple roles with an odd count, long name, one and multiple chats and a linked mission. Check 220, 239/240 and 288 px, light/dark and zoom. Verify pairing, expanded width, counts, disclosure, focus/hover +, launcher, name navigation, selected and urgent rollups, shortcuts and no overlap. Check the section + and whole-role pin are absent.
- WS-SIDEBAR-01/05 and SET-SIDEBAR-01. Pin a role chat and regular chat in Projects. Verify grouped Active preserves ordinary pins and blocks individual pins via menus, shortcut, palette and drag. Turn Roles off, pin and unpin a role chat, switch views and relaunch to verify pin order and preferences. Check Settings previews and reset defaults. Check old role pins do not move groups or change individual pins.

## Authorization

Jason authorized the neon trio to implement, independently review and live-test this change on a frozen patch. After the macOS retry and disclosure of the remaining native focus reporting limitation, Jason requested merge and cleanup. The operator handles the commit, push, PR, merge and cleanup.
