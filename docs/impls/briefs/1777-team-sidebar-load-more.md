# Fix stuck "Loading more · 10 of N" in Crews and Roles sidebar (#1777)

## Starting point

Fix [#1777](https://github.com/yicheng47/runner/issues/1777) on branch `fix/1777-team-sidebar-load-more` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1777-team-sidebar-load-more`, based on `origin/main` (`d0a18452`). Keep the root checkout on `main` and use this worktree's own `target/` (never share `CARGO_TARGET_DIR`). Sibling worktrees exist under `.worktrees/` (`feat-1741-ci-time`, `feat-831-performance-benchmarks`, `feat-988-wsl`, `feat-wsl`, `fix-1705-island-rim-density`, `fix-1736-workspace-scans`, `fix-1776-macos-cli-microphone`, `preview`); never edit them or assume unmerged peer branches landed. Fold this brief into the implementation commit before final push so no standalone brief commit lands in PR history.

## Problem and read first

In the **Crews** and **Roles** sidebar views, pagination defaults to 10 items per page (`DEFAULT_PAGE_SIZE = 10`). When there are more than 10 items (for example 12 crews) and page 1 fits inside the sidebar height without overflowing, the footer displays a static spinner icon and `Loading more · 10 of 12` indefinitely above empty space.

Read first:

- `crates/runner-app/src/surfaces/app_shell/team_sidebar.rs` — `render_sidebar_team_view` (`on_scroll`), `render_sidebar_crews_body`, `render_sidebar_roles_body`, and `render_team_load_more_row` (specifically the paint-time `canvas` guard `scrolled_y > 0. && max_y - scrolled_y <= LOAD_MORE_THRESHOLD * zoom` and unconditional `loader-circle.svg` / `sidebar_team.loading_more` rendering).
- `crates/runner-app/src/list_controls.rs` — `ListControls::has_more`, `begin_load_more`, `apply_page`, `apply_error`, `exhausted`, and `loading`.
- `crates/runner-app/src/surfaces/crews/list.rs` and `crates/runner-app/src/surfaces/roles/list.rs` — local and remote page loading.
- `crates/runner-app/src/surfaces/remote_client/library.rs` — remote crew/role `load_more_remote_*`.
- `crates/runner-app/src/surfaces/crews/tests.rs` (lines 1265–1274), `crates/runner-app/src/surfaces/roles/tests.rs` (lines 813–822), and `crates/runner-app/src/surfaces/remote_client/tests.rs` (lines 9275–9297).

## Scope and deliverables

1. **Auto-load when the footer is already within threshold.** Fix the viewport-fill / auto-load check in `team_sidebar.rs` so that whenever `list.has_more()` is true, `list.error.is_none()`, and `max_y - scrolled_y <= LOAD_MORE_THRESHOLD * zoom` — including when `max_y == 0.` or `scrolled_y == 0.` — the next page loads automatically (both **Crews** and **Roles**, local and remote). Continuing across pages should fill past the threshold or finish all items cleanly, including after switching sidebar views, clearing search, or store-triggered refreshes (`load_local_crew_page` / `load_local_role_page`).
2. **Preserve pagination and loop guards.** Do not eagerly fetch every page when the list genuinely overflows well past `LOAD_MORE_THRESHOLD * zoom` at `scrolled_y == 0.`. Never loop when a load fails (`list.error.is_some()`), while a request is already in flight (`list.loading`), when a filter debounce or page-1 refresh is pending, or when an empty tail sets `exhausted`. Keep the paged `list_page` protocol and `DEFAULT_PAGE_SIZE` settings semantics intact.
3. **Avoid misleading stuck-loading visuals.** Check `render_team_load_more_row` when `list.loading` is `false` vs `true` (for example if the row sits below the fold before scrolling triggers it, or during a real fetch) so an idle clickable row never looks stuck mid-load; if any copy changes, update both `en.toml` and `zh-hans.toml` and preserve `#1330` visual conventions.
4. **Tests.** Update the existing Crews, Roles, and remote-client tests that previously relied on a tall window not auto-loading at `scrolled_y == 0.` so they still honestly test multi-page loading (e.g., via a shorter viewport or enough rows to overflow past `LOAD_MORE_THRESHOLD`). Add targeted regression tests covering: (a) tall viewport (`max_y == 0.`) auto-loading remaining pages for Crews and Roles (local and remote), (b) slight overflow (`0 < max_y <= LOAD_MORE_THRESHOLD * zoom` at `scrolled_y == 0.`) auto-loading page 2, (c) tall list (`max_y > LOAD_MORE_THRESHOLD * zoom`) staying paged until scrolled into threshold, and (d) failed page-2 load stopping auto-load and offering Retry without looping.
5. **Non-goals.** Confine changes to `runner-app` (`frontend-only`). No daemon/protocol/SQLite changes, no unrelated sidebar refactors, and no docs guide rewrites unless behavior copy changes.

## Validation and handoffs

- **Coder:** Run targeted `runner-app` tests (`crews`, `roles`, `remote_client`, `list_controls`, `team_sidebar`, i18n checks if locales change), `make clippy`, and `make fmt-check`. Never launch the live GUI app; hand a frozen commit SHA to `reviewer`.
- **Reviewer:** Review the frozen commit for auto-load termination/no-loop invariants (in-flight dedup, error stop, empty tail, pending filter/debounce, view switches, remote paging), honest test coverage (both tall-viewport auto-fill and scroll-gated paging), and visual/copy accuracy. Name the exact live checks for `qa` in the clean review, and apply `reviewed` with a PR comment naming the final reviewed head SHA once the PR is open.
- **QA:** Acquire `script/qa-lock acquire --timeout 540` before launching the development app; protect pre-existing dev user sessions and never touch the installed Runner. Run the selected `WS-SIDEBAR-08` team-sidebar checks plus #1777 checks on the frozen reviewed candidate: (1) tall window where 10 rows fit without overflow, verifying Crews and Roles with >10 items auto-load all remaining rows with no stuck `Loading more · 10 of N` footer (including after switching away and back, and cleaning up any QA-created test crews/roles or using isolated temp dev data); (2) shorter window where rows overflow past `LOAD_MORE_THRESHOLD`, verifying scroll-triggered auto-load and click fallback; (3) filter + clear search reset. Record candidate SHA, checks, screenshots, and unrun Windows/Linux platform gap in `docs/tests/runs/1777-team-sidebar-load-more-mac.md`, then release `script/qa-lock release` after owned processes exit.
- **PR handoff:** After clean review and QA, fold this brief into the implementation commit, push `fix/1777-team-sidebar-load-more`, open a PR against `main` (`Fixes #1777`), set labels (`frontend-only`, `risk-medium` or `risk-low` per `AGENTS.md`, `reviewed` on the final head SHA, and keep `needs-live-test` if any required check remains unrun), record QA results in the PR body, and drive CI green on both platforms.

## Authorization

Jason approved the `neon trio` (`coder`, `reviewer`, `qa`) on 2026-12-19 to fix #1777, commit and push on `fix/1777-team-sidebar-load-more`, open a PR against `main`, and drive CI green. Do not merge the PR or cut a release without Jason's explicit instruction.
