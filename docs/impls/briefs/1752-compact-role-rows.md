# Compact role rows in Workspace and Active

Follow-up to #1752 and merged #1753. Work on the existing branch `feat/1752-compact-role-rows` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1752-compact-role-rows`, based on `origin/main` at `b9edf225`.

## Approved design

Jason selected A on 2026-12-18. The two-line header takes 46 px, and repeating runtime logos under the role cuts off titles. Use the local Pencil design `runner/desktop/specs/1752-role-chat-row-options.pen` in `yeelinks_design`, board `q1RcQr`, example `fZekV` and the middle column of `pi8a2`. Read-only PNGs on this Mac are in `/tmp/runner-1752-role-chat-row-options/` under those node IDs. The selected compact design and this brief supersede the original #1752 visual treatment. Keep the [existing interaction rules](../../features/1752-role-chat-sidebar.md).

- Match the single-line project row height, 34 px at default scale. Keep the leading disclosure slot, 16 px pixel avatar, semibold role name and muted inline numeric count. Keep the count readable when the name truncates, including on hover with the + action or when folded with attention.
- In both views, remove the leading runtime mark and its empty space from chats nested under Roles. Keep titles, normal selection and stopped styling, status, actions and shortcuts. Add the chat's actual runtime to its location tooltip, including overrides. Preserve project, directory and branch when available.
- Preserve the outer guide and align linked missions with the chat disclosure as shown in A. The elbow begins below the disclosure. Keep independent toggles, flags, selection, hit targets and status intact.
- Match the compact treatment in Settings → Left sidebar, in sample and live previews. Preserve existing icons everywhere outside the group, including Pinned and ordinary sessions.
- Pinning and chevron rules are unchanged. A role with only pinned chats stays a shortcut with a localized pinned count on the same line. One visible child stays open. Two or more can fold. The pinning alternatives on another board are outside scope.

## Code and documentation

Start in `crates/runner-app/src/surfaces/sidebar/` with `roles.rs`, `rows_render.rs`, `menus.rs`, `location.rs`, `link.rs`, `active.rs` and `surfaces/settings/page/sidebar.rs`. Keep this in the app. Update the relevant English and zh-CN guides including `concepts/roles.md` and `guides/chats-and-windows.md`, plus stale regression expectations for the changed visuals.

## Validation

- Coder covers header geometry and counts, child title and connector alignment, actual runtime tooltip and preview parity. Preserve coverage for pinned avatars, ordinary marks and existing interactions. Run runner-app tests, workspace Clippy and formatting under AGENTS.md.
- Reviewer checks the candidate against A, including icon removal in both render paths, mixed runtimes, truncation, hover and linked hit targets. Hand the reviewed candidate to QA.
- QA uses the development app under the shared QA lock. Exercise the relevant parts of WS-SIDEBAR-01 and 08 in Workspace and Active at 220 and 288 px, dark and light. Check the compact header, long titles, fold, hover +, current status, actual runtime tooltip, pin/unpin through the last visible chat, and unchanged ordinary rows. Check WS-SIDEBAR-04 linked chat and mission alignment, selection and independent folds because the connector loses its icon anchor. Check SET-SIDEBAR-01 sample and populated Left sidebar previews for visual parity. Record the candidate, results and screenshots in `docs/tests/runs/1752-compact-role-rows-mac.md` and summarize in the PR.

## Authorization

Jason approved the three-member neon trio for implementation, review and live QA, including commits, push of this branch and opening a PR against main.
