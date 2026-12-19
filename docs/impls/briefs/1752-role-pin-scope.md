# Restore Projects and keep role grouping in Active

Follow-up to #1752 and merged #1768. Work on existing branch `fix/1752-role-pin-scope` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1752-role-pin-scope`, based on `origin/main` at `f7e09daa`. This mission owns the initial brief in the worktree.

## Design

Jason's 2026-12-19 decision supersedes the earlier Workspace design and simultaneous pins. See `runner/desktop/specs/1752-role-chat-row-options.pen` in yeelinks_design. Open the verified read-only exports in `/tmp/runner-1752-projects-active.Xz0hbF/`. Use **Projects and Active · role pinning** (`QEKxw.png`) and **Left sidebar · Roles section** (`DhWze.png`). The four screens show the same chats with Release notes selected.

- **Projects** (`k3XmeD`). Restore the original Projects / 项目 label and folder icon in place of the Workspace sidebar view, including switcher and Settings. Keep the existing `projects` preset identity and default selection. Pinned, Projects and Recents only. No Roles section, role pins, Roles toggle, launcher placeholder under a role or “under Roles” project notes in this view, even with older saved rolesSection=true. Allow ordinary individual role-chat pins. Unpinned role chats and linked missions appear in their project or Recents with normal avatars, menus, ordering and drag behavior.
- **Active with Roles on** (`xFe4T`, `F3Vt1Y`). Only Active offers Roles, on by default. Explicit saved Active opt-outs survive. Pin or unpin a whole role at the header as today. All eligible direct role chats stay inside the group, including new chats and those individually pinned elsewhere. Preserve Active two-line rows, runtime icons, filters, creation order, role +, folding, attention, selection and linked missions. No individual pin mark, standalone duplicate, forced visibility from a hidden pin or “All chats are pinned” note. Hide individual Pin and Unpin for these chats and their linked groups. Prevent bypasses via sidebar/pane or mission menus, shortcut, command palette and drag/drop. Preserve independent unlink functionality and normal pinning of unrelated items.
- **Active with Roles off** (`hHNkz`). Allow individual pins and show unpinned chats in Sessions. Keep normal Active locations. A role pin is dormant until grouping returns. Regular chats, splits, terminals, standalone missions and the separate Team → Roles management view keep their behavior.
- Preserve stored individual pins and ordering across switches, toggle changes, unrelated pin operations and restarts. Grouping only changes how pins appear and which actions are offered. Never bulk-pin, clear or overwrite dormant pins. Respect Pinned-section settings, per-computer state and explicit view preferences. Match sample and populated Settings previews and reset defaults. Update both locales, #1752 spec, relevant English/zh-CN guides (roles, projects, chats and windows, missions, remote access, shortcuts as applicable) and affected regression expectations. Keep unrelated uses of “workspace” intact.

## Implementation and validation

Start in runner-app with `app_settings.rs`, `surfaces/settings/page/sidebar.rs`, `surfaces/sidebar/{roles,active,view,menus,drag,rows,shortcuts}.rs`, app shell pin state and pane/mission actions. Reuse normal Projects behavior with grouping off. Keep the change scoped to the desktop client. No data or protocol migration is needed.

Coder adds targeted tests for older saved preferences and reset defaults, active grouped vs ungrouped projections, hidden pin order, filters, action gating, previews and remote parity. Follow AGENTS.md for runner-app tests, workspace Clippy, formatting, translation checks and applicable stress runs. Reviewer checks the candidate against the boards and verifies every route that could pin a grouped chat. Hand the reviewed candidate to QA.

QA uses the locked development app. Record the candidate, results and screenshots in `docs/tests/runs/1752-role-pin-scope-mac.md`. Select these affected portions only.

- WS-SIDEBAR-01/04/05, WS-ACTIVE-04/05/06. Pin a role chat in Projects alongside a regular pin. Switch to Active, pin and unpin the role and test a new chat and linked mission. Check for lost or duplicate rows, standalone pin bypasses, shortcut order and location regressions. Check the role chat menu, title menu, ⌥⌘P, palette, linked mission actions and drag targets. Verify the regular pin still works.
- SET-SIDEBAR-01 and WS-SIDEBAR-08. Compare both views at 220 and 288 px, dark and light. Check Projects name and folder, no Roles setting there and Active default on. Disable Roles in Active, verify individual pinning and restore it. Toggle Pinned, switch back to Projects and relaunch. Verify saved pins, order, selection, settings previews and opt-outs survive as appropriate.

## Authorization

Jason requested the neon trio for implementation, independent review and live QA on a frozen patch. After review and QA passed, he requested merge and cleanup. The mission operator will commit the reviewed changes, push the branch, open the PR and merge after CI passes.
