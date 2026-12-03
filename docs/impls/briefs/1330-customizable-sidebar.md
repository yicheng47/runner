# 1330 — Views-first sidebar, Phase 1a

Implement Phase 1a of [#1330](https://github.com/yicheng47/runner/issues/1330): the views-first sidebar header and switcher, Projects and Active with a Pinned section and a Status filter, Crews and Roles as sidebar views, and Settings → Sidebar.

Work only in this branch's worktree, `.worktrees/feat-1330-customizable-sidebar` in the mission host's runner checkout, on branch `feat/1330-customizable-sidebar`, whose draft PR [#1574](https://github.com/yicheng47/runner/pull/1574) already holds this brief and the spec on top of `main` `869f462c`. Use this worktree's own `target/`. Scratch files and test folders go under the system temp directory with the prefix `1330-sidebar-`.

## Read first

- **`docs/features/1330-customizable-sidebar.md`** — it wins over this brief on any detail. Phase 1a only.
- **The design**, four board PNGs in the private `YeelinksCo/yeelinks_design` repo at `runner/desktop/specs/exports/1330-customizable-sidebar/` (`7039106`): `board1-switcher-menus-light-parity.png`, `board2-sidebar-modes.png`, `board3-settings-sidebar.png`, `board4-crews-roles-edge-states.png`. If this worktree's ignored `target/design-ref/1330/` lacks them, copy them there from a local `yeelinks_design` checkout or a shallow `gh repo clone` into the temp directory. Match layout, hierarchy and spacing with existing theme tokens; sample data is illustrative. Do not open or edit `.pen` files.
- Paths below are under `crates/runner-app/src/`.
- Header and update hint: `surfaces/app_shell/sidebar.rs` (`render_sidebar_brand`), `surfaces/update_ui.rs` (`render_update_hint`).
- Sidebar: `surfaces/sidebar/mod.rs` (`WorkspaceEntry`), `view.rs` (`render_sidebar_contents`), `elements.rs` (`workspace_new_tab_row`), `active.rs`, `rows.rs`, `shortcuts.rs`, `state.rs`.
- Settings: `app_settings.rs` (`sidebar_active_only`), `app_store.rs`, `surfaces/settings/page/mod.rs` (`NAV_GROUPS`, which the command palette's `[Settings]` pill also lists), `keymap.rs` (`switch-sidebar-view`).
- Crews and Roles: `surfaces/crews/` (`list.rs`, `editor.rs`, `logic.rs` for `crew_picture`), `surfaces/roles/` (`list.rs`, `detail.rs`, `menu.rs`), `ui/avatar.rs`, `surfaces/template_import/`. The daemon's `list_page` queries already page and filter.

## Deliverables

1. **Settings model and migration.** Replace `sidebar_active_only` with the spec's `SidebarSettings` / `SidebarView`. `true` opens on Active, `false` on Projects; defaults as in the spec's table.
2. **Header.** Remove the brand row and the New tab, Role and Crew rows. One row: switcher, update hint right after it (local only), spacer, Command search, New tab button with the old row's action and selected state. Tooltips with live bindings. Fits at 200 px.
3. **Switcher menu and `⌘.`.** VIEWS (enabled, in order, check, `⌘.` hint), TEAM (Crews, Roles, counts), Customize views…. `⌘.` cycles enabled views, expands a collapsed sidebar, and returns from Crews or Roles to the last session view.
4. **Projects and Active.** Pinned section on/off and Status, with the spec's invariants: attention guardrail, no duplicate rows, #748 groups intact, stopped pinned rows dimmed. `⌘1`–`⌘9` and #1567's pills follow the visible order; in Crews or Roles they keep the last session view's order and show no pills.
5. **Crews and Roles views.** Filter, paged scrolling, `+` menus, row context menus, empty and zero-match states, remote read-only strip without `+`. Selecting a row opens the existing crew or role page unchanged; its breadcrumb's `Crews` / `Roles` link switches the sidebar view. Retire the full-page list screens and every path that opened them.
6. **Settings → Sidebar.** New page under App below Appearance: the Views list (drag order, enable toggles, at least one stays on, Editing tag), the edit form (Pinned section, Status; Hosts stays hidden until Phase 1b), Reset defaults and the live preview.
7. **Tests** in `runner-app`, as the spec's Automated section lists. Update assertions the change invalidates, including the Settings page count.
8. **Docs.** The guide pages the spec names, English and `zh-CN`, except remote-access (Phase 1b). If the code must deviate from the spec, update the spec here and say why in the handoff.

Out of scope: All Hosts and any daemon, protocol or CLI change; custom views, Group by and Priority; redesigning the crew or role pages; `.pen` files; README screenshots.

Keep the diff focused. If Phase 1a heads past about 3,000 changed lines of non-test code, stop and report to Jason through Runner with a proposed split (Crews and Roles views as a follow-up PR) before going further. Two commits are expected: views, header and Settings first, then Crews and Roles views.

## Validation and handoffs

The coder runs, logging each to a file and reporting each exit code from the command itself (never piped through `tail` or `grep`):

- `cargo test --locked -p runner-app`
- `make clippy` (on Windows, the Clippy commands in `docs/arch/windows.md`)
- `cargo fmt --all -- --check`
- `git diff --check`
- `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` for any test that waits on watcher- or timer-backed work, stating the count.

The reviewer reviews the whole diff against the spec, the PNGs and this brief, must-fix findings first with file:line pointers, and checks in particular: migration of both old values; no duplicate rows with the Pinned section on; errors and approvals visible under every Status setting; `⌘.` order and return; the crew and role pages untouched apart from the breadcrumb target; remote windows read-only. Iterate until `NO REMAINING MUST-FIX ISSUES`.

After the clean review, `qa` takes the reviewed candidate, holds `script/qa-lock` while the development app runs, and runs the spec's Phase 1a live checks with screenshot evidence, recording them in `docs/tests/runs/1330-customizable-sidebar-both.md`. A row for a platform other than the mission host's is recorded as not run. A failure goes back to the coder, and the fix is reviewed again before qa reruns the affected checks.

## Authorization

Jason confirms the crew at launch (the neon trio is proposed). The crew may commit and push to `feat/1330-customizable-sidebar` and update its draft PR, folding this brief into the first implementation commit, and marks the PR ready for review once the review is clean, CI is green on both platforms and qa has reported.
