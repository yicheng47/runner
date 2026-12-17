# 1752 — Role chats in Workspace and Active

Jason approved the neon trio for this mission on 2026-12-17. Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1752-role-chat-sidebar` on `feat/1752-role-chat-sidebar`, the branch of draft PR [#1753](https://github.com/yicheng47/runner/pull/1753). It is based on `main` at `0937bd6b`. The root checkout stays on `main`.

## Problem and outcome

Returning to an earlier conversation with a role means remembering its project or tab title. Workspace (today's Projects view) and Active each gain a **Roles** section that groups direct chats by role across projects. Selecting a role returns to the last chat viewed with it, and **+** starts another. Active's Agents and Terminals become **Sessions** and **Missions**.

The [spec](../../features/1752-role-chat-sidebar.md) decides behavior. The design decides layout: `runner/desktop/specs/1752-role-chat-sidebar.pen` at revision `44797c0` in `yeelinks_design`, boards `rmXzK`, `wws2J` and `F8GAji`. The **under Roles** line for a project whose chats are all under Roles is not drawn. It replaces the text of `Syslr`'s **Empty** row and nothing else. If the spec and the code disagree on something the spec does not settle, ask the operator through Runner instead of choosing.

## Read first

- The spec, whole.
- `crates/runner-app/src/app_settings.rs`: `PresetKind`, `SidebarSettings`, `RemoteSidebarSettings` and the `sidebar_collapsed_*` sets.
- `crates/runner-app/src/surfaces/sidebar/`:
  - Projection: `rows.rs` (`projected_projects_rows_for_tabs`), `active.rs` (`ActiveGroup`, `resolved_active_projection_for_tabs`), `logic.rs` (`SidebarTree`), `link.rs` (`LinkGroups`) and `model.rs` (`remote_rows`).
  - Rendering: `view.rs`, `rows_render.rs` (`render_project`, `render_empty_project_drop_area`) and `elements.rs` (`project_children`).
  - Behavior: `shortcuts.rs`, `drag.rs` (`active_section_drop`, `update_project_container_drop_target`, `commit_sidebar_drop`) and `activation.rs` (`mark_active_tab_viewed`).
- `crates/runner-app/src/surfaces/settings/page/sidebar.rs` (`sample_preview_data`), `app_shell/switcher.rs`, `start_chat/launcher.rs` (`open_launcher_page`), `chat_icon.rs` (`ChatIdentity`) and `remote_client/workspace/mod.rs` (`remote_catalog`).

## Deliverables

Two commits, each building and passing its tests:

1. **Workspace, Sessions and Missions.** The rename, with the `projects` preset key and saved settings unchanged, and Active's new sections, counts, empty states and drop targets.
2. **Roles.** The section in both views, the app's own view history, the launcher entries, linked groups, dragging, remote windows and the settings preview.

Each commit carries its own guide changes in English and `zh-CN`, its strings in both `i18n` files, and its updates to the regression cases the spec names.

Boundaries: stay in `runner-app`, with no daemon, protocol or database change. If one looks necessary, stop and ask. Leave All Hosts (#1665) and custom views (#1586) alone. Mission #1742 is editing the same `i18n` files and `guides/remote-access.md`, so rebase only if GitHub reports a conflict.

## Validation and handoffs

- **Coder.** Write the automated cases in the spec's [verification](../../features/1752-role-chat-sidebar.md#verification) section, then run `cargo test --locked -p runner-app`, workspace Clippy and fmt. Apply AGENTS.md's stress-loop rule to any test that waits on real background work.
- **Reviewer.** Review the full diff against the spec. Focus on:
  - One projection feeds rendering, counts, number shortcuts and drops, so they cannot disagree.
  - Every tab appears exactly once, in both views, with Pinned on and off and under each status filter. Pending approvals and unresolved errors are never hidden.
  - View history never reads `last_viewed_at`, is separate per computer, and is not pruned before that computer's chat list has loaded.
  - Selecting a role never starts or resumes a process.
  - Saved settings from 0.22 load without resetting views, order, filters or project folds.
  - A remote role never resolves to a local role with the same handle.
- **qa.** Take the development-app lock, then run the spec's six live checks plus any the review adds. The remote row uses the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). Other missions also need the lock, so expect to wait. Record the candidate, the result of each check and screenshots in `docs/tests/runs/1752-role-chat-sidebar-mac.md`, and name any Windows or Linux gap.

## Pull request

Extend PR #1753 rather than opening another. Retitle it for the feature, rewrite the description around the implementation and change `Refs #1752` to `Fixes #1752`. Replace `no-behavior-change` and `risk-low` with `frontend-only` and `risk-high`, and add `needs-live-test` until qa passes. Mark it ready once review is clean, qa has passed and CI is green. Fold the spec commits and this brief into the implementation commits.

## Authorization

The neon trio (coder, reviewer, qa) may commit, rewrite and push this branch with `--force-with-lease`, and edit PR #1753 as above. Stop at the open PR; do not merge.
