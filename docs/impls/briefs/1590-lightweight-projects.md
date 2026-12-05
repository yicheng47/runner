# 1590 — Lightweight inline projects with optional directory and searchable picker

Implement [#1590](https://github.com/yicheng47/runner/issues/1590) (folding [#1417](https://github.com/yicheng47/runner/issues/1417)): optional default directory (`projects.cwd` nullable), unified 2-line inline Create and Edit in the sidebar, non-destructive Keep-in-Recents project deletion, CLI and companion updates, and a searchable launcher project picker.

Work only in `.worktrees/feat-1590-lightweight-projects` on branch `feat/1590-lightweight-projects` (base `origin/main` `3843e5e9`, spec commit `159c109e` on draft PR [#1591](https://github.com/yicheng47/runner/pull/1591)). Keep the root checkout on `main`, use this worktree's own `target/`, and never share `CARGO_TARGET_DIR`. No other feature worktrees are active locally besides `.worktrees/preview`. Put scratch files and QA test folders under the system temp directory with prefix `1590-projects-`.

## Read first

- **`docs/features/1590-lightweight-projects.md`** — authoritative spec; wins over this brief on behavior.
- **Design PNG:** `target/design-ref/1590/board1-lightweight-projects.png` (from `YeelinksCo/yeelinks_design` `3d2e910`, `runner/desktop/specs/1590-lightweight-projects.pen` board `lHWcn`). Canvas wins on visual detail, layout, spacing, and tokens; spec wins on behavior. Sample data is illustrative. Do not open or edit `.pen` files.
- **Core, CLI, companion:** `crates/runner-daemon/migrations/` (latest `0031`), `crates/runner-core/src/protocol/{project,socket}.rs`, `crates/runner-daemon/src/{ops/project.rs,repo/project.rs,files/mod.rs}`, `crates/runner-cli/src/command/{project,chat,mission,worktree}.rs`, `crates/runner-core/src/companion/`, `crates/runner-daemon/src/companion/`.
- **App UI & remote:** `crates/runner-app/src/surfaces/sidebar/{project,menus,rows_render,view,location}.rs`, `crates/runner-app/src/surfaces/start_chat/project_field.rs`, `crates/runner-app/src/surfaces/worktree_pickers.rs` (`picker_shell`), `crates/runner-app/src/surfaces/front_page/folder_picker.rs`, `crates/runner-app/src/surfaces/remote_client/{project,actions,start_chat}.rs`, `crates/runner-app/i18n/{en,zh-hans}.toml`.

## Deliverables

Follow the spec's three phases (clean logical commits on top of `origin/main`, folding this brief into the first implementation commit):

1. **Core schema, daemon ops, CLI, and companion (`core-review`):** add `0032_optional_project_cwd.sql` making `projects.cwd` nullable and regenerate `schema.sql`; make `ProjectRow.cwd: Option<String>` (`#[serde(default)]`, blank → `None`); update `project_create`/`project_create_checked`, add `project_update`/`project_update_checked` (keep `project_rename`), and add `keep_members` to `project_delete`/`project_delete_checked` (single SQLite transaction reparenting direct children to Recents while preserving pins and `#748` linked chat-mission groups, without stopping running sessions or requiring `force`); skip `cwd IS NULL` in `find_for_path`, preserve caller `cwd` in `resolve_cwd_with_git`, handle `None` in `files/mod.rs` and `protocol/socket.rs`; update CLI (`project create` without `--path`, `project update`, `project delete --keep-members`, `project list`/`show` `—`, `worktree --project` error on unbound, `chat`/`mission start --project` fallback to shell cwd); update companion (`CatalogProject.path: Option<String>` normalizing `""` to `None`, additive capabilities `optionalProjectPath`, `updateProject`, `keepProjectMembers`).
2. **Unified inline Create & Edit, `⋯` menu, and Delete popup (`runner-app`):** retire the 560 px Start Project modal; implement the shared 2-line inline editor for `PROJECTS +`, `⌘K → New project`, and `⋯ → Edit project` (replacing `Rename project`) with browse-only local OS picker / remote `FolderPicker`, basename auto-fill, `×` clear, `Enter`/`Tab`/`Esc`, IME guard, and Dark + Runner Light token parity down to 220 px; keep the same `folder` icon at rest, showing bound paths only in hover tooltips and the `⋯` menu header; preserve Active/Pinned location labels for unbound projects; delete empty projects immediately, and show the 3-action confirmation popup (**Keep in Recents** primary, **Archive tabs** danger, **Cancel**) when non-empty; capability-gate gracefully for older remote hosts.
3. **Searchable launcher `ProjectField` (#1417), unbound launcher defaults, i18n, and docs:** replace `StyledSelect` in `ProjectField` with a `picker_shell`-style searchable popover (`Filter projects…` focused on open, name + bound path match, `No default directory` subtitle, `No project` hidden on query unless matched, `↑`/`↓`/`Enter`/`Esc` returning focus to launcher search, zero-match state, footer hints); keep current `cwd` when selecting an unbound project, and seed `cwd` from the most-recent tab's `cwd` → Settings default → home when opening locked `+` on an unbound project; add EN/`zh-hans` i18n; update `docs/guide/{concepts/projects,guides/chats-and-windows}.md` (EN + `zh-CN`), run `make guide-cli`, and update `docs/arch/arch.md` (§3.6, §10.1).

Out of scope: nested projects, Active-view drag or mission link/unlink (#1588), raw path typing in the sidebar, `.pen` edits, README screenshots.

## Validation and handoffs

The coder writes the spec's automated tests (`runner-daemon`, `runner-core`, `runner-cli`, `runner-app`), logs each check to a file, and reports direct exit codes (no piping through `tail`/`grep`):

- `make verify`
- `git diff --check`
- `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` for any test waiting on daemon, watcher, or timer background work, stating filter and count.

The reviewer reviews the full diff against the spec, `target/design-ref/1590/board1-lightweight-projects.png`, and this brief (must-fix findings first with `file:line`), checking especially: migration `0032` preservation of rows/positions/FKs; atomic `keep_members` preserving pins and `#748` linked groups; `find_for_path`/`resolve_cwd_with_git` ignoring unbound projects; companion decode/capability gating; inline editor focus/IME/`Esc`/`Tab` and Light/Dark parity at 220–240 px; `ProjectField` keyboard focus return and unbound `cwd` fallback; EN/`zh-CN` i18n and regenerated CLI docs. Iterate until `NO REMAINING MUST-FIX ISSUES`, then add `reviewed` on PR #1591 naming the reviewed head SHA.

After a clean review, `qa` acquires `script/qa-lock` before building/running the dev app (preserving pre-existing dev user sessions and archiving only QA's own sessions/missions), runs the spec's macOS live checks — **WS-SIDEBAR-01**, **#1590 Inline Create & Edit** (Dark + Runner Light at 220–240 px), **#1590 Delete Popup & Empty Delete** (with `#748` linked groups), **#1590 / #1417 Searchable Project Picker & Unbound Launcher**, and **#1590 Remote Host Parity** on the same-Mac two-host relay fixture — and records results + screenshot evidence in `docs/tests/runs/1590-lightweight-projects-mac.md`. Mark Windows-only rows as not run on macOS and keep `needs-live-test` on PR #1591 for remaining Windows checks.

## Authorization

Jason approved the `neon trio` (`coder`, `reviewer`, `qa`) for #1590 / PR #1591. The crew may commit and push to `feat/1590-lightweight-projects` (folding this brief into the first implementation commit), update draft PR #1591 (preserving `Fixes #1590`, `Fixes #1417`, `risk-high`, `core-review`, and `needs-live-test` for remaining Windows checks, with QA results in the PR body), drive CI green on all platforms, and mark PR #1591 ready for review once review is clean, macOS QA passes, and CI is green. Do not merge.
