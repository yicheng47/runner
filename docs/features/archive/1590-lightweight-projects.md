# 1590 — Lightweight inline projects with optional directory and searchable picker

Tracking issue: [#1590](https://github.com/yicheng47/runner/issues/1590) (folds [#1417](https://github.com/yicheng47/runner/issues/1417)). Status: design signed off 2026-12-04; ready for implementation. Design source: `runner/desktop/specs/1590-lightweight-projects.pen` in `yeelinks_design` (`3d2e910`, board `lHWcn`), with board PNG at `runner/desktop/specs/exports/1590-lightweight-projects/board1-lightweight-projects.png`.

## Motivation

Today a Runner project is strictly bound to an existing filesystem directory (`projects.cwd NOT NULL`). Clicking `+` beside `PROJECTS` opens a 560 px centered modal that requires an absolute existing path before a project can be created. That creates three everyday points of friction:

- **High friction for lightweight organization.** Users often want an Arc-style folder in the sidebar to group tabs and missions by topic, multi-repo initiative, research, or ops rather than by one directory on disk. Because sessions and missions already own their own `cwd` (and Files, Changes, and `#1213` worktrees derive git state directly from `session.cwd`), requiring a directory upfront is outdated.
- **Destructive-only project deletion.** Deleting a project always stops and archives every chat and mission inside it, making projects feel risky to reorganize or remove.
- **Unsearchable launcher project dropdown (#1417).** As a user's project list grows, `ProjectField` (`crates/runner-app/src/surfaces/start_chat/project_field.rs`) remains an unfilterable `StyledSelect`, making keyboard selection slow compared to the launcher's searchable Checkout and Base pickers.

The direction keeps the **Projects** vocabulary, the `projects` SQLite table, and the 3-section sidebar structure (`PINNED` → `PROJECTS` → `RECENTS`, flat 1-level containers), makes `projects.cwd` optional, replaces the Create modal and Rename row with one unified 2-line inline editor, adds a safe **Keep in Recents** delete path, and upgrades the launcher's project selector to a keyboard-searchable picker.

## Design

`runner/desktop/specs/1590-lightweight-projects.pen` (`3d2e910`) holds one consolidated spec board (`lHWcn`) covering all surfaces and states. The canvas wins on visual detail; this spec wins on behavior. Sample data is illustrative.

- **`01 · Create Inline` (`T9oIv`, editor `Cbqsl`) & `02 · After Browse` (`MiINk`, editor `nCLDU`):** clicking `PROJECTS +` inserts a 2-line inline editor at the end of `PROJECTS` (line 1: accent folder icon, focused name input, muted `↵` hint; line 2: dashed `$sidebar-sel-border` well reading `Directory (optional)` with a quiet borderless `Browse` action). Once a directory is picked, line 2 switches to a solid `$border` monospace path box with `×` to clear.
- **`03 · At Rest & ⋯ Menu` (`hxek1`, `O2UR8`):** bound and unbound projects share the same quiet `folder` / `folder-open` icon; bound projects show their directory in the row tooltip and at the top of the `⋯` menu above `Edit project` and `Delete project`.
- **`04 · Edit Inline` (`o1ed2`, `N7CfUC`):** `⋯ → Edit project` turns the project row in place into the same 2-line inline editor above its children, with no modal or floating popover.
- **`05 · Runner Light Parity` (`aYJwD`, `hAOK1`):** the inline editor checked against Runner Light tokens (`$sidebar-sel`, `$accent`, `$panel`, `$border`).
- **`06 · Delete Project Confirmation Popup` (`Jl3U9`, `p0aSgk`):** modal confirmation for non-empty projects offering **Keep in Recents** (primary), **Archive tabs** (danger), and **Cancel**, plus immediate no-popup deletion when empty.
- **`07 · Behavior & Compatibility Contract` (`ygdwX`) & `08`–`11 · Unbound Project States` (`qvBXz`):** expanded unbound project rows (`08`), unbound `⋯` menu without path header and unbound inline Edit (`09`), the searchable launcher `ProjectField` (`10`, `u7TOJ`), and Active view rows inside an unbound project (`11`).

## Scope

### Schema and daemon core (`core-review`)

- **SQLite migration (`0032_optional_project_cwd.sql`):** rebuild `projects` so `cwd TEXT` is nullable (dropping `NOT NULL`), preserving every existing row, `position`, `idx_projects_position`, and `sessions.project_id` / `missions.project_id` foreign keys (`ON DELETE SET NULL`). Regenerate `crates/runner-daemon/migrations/schema.sql`.
- **Protocol types (`crates/runner-core/src/protocol/project.rs`):** change `ProjectRow.cwd` from `String` to `Option<String>` (`#[serde(default)]`). Normalize blank/whitespace-only directory strings to `None`.
- **Create & update ops (`crates/runner-daemon/src/ops/project.rs`, `repo/project.rs`):**
  - `project_create` and `project_create_checked` accept `cwd: Option<String>`. When `cwd` is `Some`, `project_create_checked` keeps validating that it is an absolute path to an existing directory; when `None`, it creates an unbound project (`cwd = NULL`) and creates its root `project` node at the end of `PROJECTS`.
  - Add `project_update` / `project_update_checked(id, name, cwd: Option<String>)` to atomically update both name and optional default directory (emitting `project/changed`). Retain `project_rename` for compatibility.
  - `repo::project::find_for_path` skips rows where `cwd IS NULL` so unbound projects never match path containment or worktree inference.
  - `ops::project::resolve_cwd_with_git` for `ProjectScope::Project(id)` returns `(Some(project.id), cwd.or(project.cwd))` — an unbound project never fabricates a path and honors whatever `cwd` the caller supplied.
  - Update `crates/runner-core/src/protocol/socket.rs` path extraction so `project_create` / `project_create_checked` / `project_update` with `cwd: None` do not require a filesystem path string.
- **Non-destructive project deletion (`keep_members`):**
  - Extend project deletion (`project_delete` / `project_delete_checked` or additive `keep_members: bool` defaulting to `false`) with a **Keep in Recents** mode (`keep_members = true`).
  - When `keep_members = true`, in one immediate SQLite transaction: reparent the project node's direct children (tabs and missions) to root (`parent_id = NULL`, appending after existing unpinned root rows while preserving `pinned_position` on pinned items), unbind `sessions.project_id = NULL` and `missions.project_id = NULL` for that project **together** before any cross-project unlink check so `#748` linked chat-mission groups move intact to Recents without dissolving, delete the now-childless project node and `projects` row, and emit `project/changed` + `chat/layout-changed` + `mission/changed` + `session/updated`. Never stop or archive any running session or mission, and never require `force = true`.
  - When `keep_members = false`, preserve existing behavior (refuse running members unless `force = true`, archive member missions and chats, unbind pointers, delete project).
- **Files fallback (`crates/runner-daemon/src/files/mod.rs`):** when `project.cwd` is `None`, treat the project fallback as `None` (sessions and missions already store their own `cwd`).

### Unified inline Create and Edit UI (`runner-app`)

- **Retire the 560 px Start Project modal (`crates/runner-app/src/surfaces/sidebar/project.rs`):** clicking **`+`** on the `PROJECTS` section header, or choosing **New project** in the command palette (`⌘K`), expands `PROJECTS` if collapsed (and switches to `Projects` view if invoked from `⌘K`) and opens the 2-line inline editor at the end of the `PROJECTS` list (replacing the `No projects yet` placeholder when empty).
- **2-line inline editor layout (shared by Create and Edit):**
  - **Container:** `$sidebar-sel` fill, 1 px `$accent` focus border, 6 px radius, vertical padding `5px 6px`, 4 px row gap, fitting cleanly down to `SIDEBAR_MIN` (220 px).
  - **Line 1 (`NameRow`):** `$accent` `folder` icon (12 px), focused single-line name `TextField` (placeholder `Project name…`), and a quiet `$text-3` `↵` hint (`fontWeight: 400`).
  - **Line 2 (when directory is unset):** recessed `$panel` well with 1 px dashed `$sidebar-sel-border` (`[3, 2]`), 4 px radius, `folder-open` icon (10 px, `$text-2` muted), `Directory (optional)` label (`$text-2` muted), and a quiet borderless `Browse` text button (`$text-2`, brightening to `$text-1` on hover). Clicking anywhere on the row or `Browse` triggers directory browsing.
  - **Line 2 (when directory is set):** recessed `$panel` well with 1 px solid `$border`, 4 px radius, `folder-open` icon (10 px, `$text-2`), compact monospace path (`compact_path_candidates`, full path in tooltip), and a trailing `×` button to clear back to the dashed optional slot. Clicking the path re-opens Browse to pick a different directory.
- **Browse behavior & auto-fill:**
  - **Local host:** opens the native OS directory picker (`cx.prompt_for_paths`, `directories: true, files: false, multiple: false`).
  - **Remote host:** opens Runner's existing remote `FolderPicker` popover anchored to line 2 (`crates/runner-app/src/surfaces/front_page/folder_picker.rs`).
  - **Auto-fill:** if line 1 is empty (or has not been manually edited since an earlier Browse auto-fill) when a directory is chosen, populate line 1 with the chosen folder's basename (e.g., `~/repos/api-server` → `api-server`), keeping it editable and returning focus to line 1.
  - **No raw path typing:** line 2 is browse-only so there is no cramped horizontal path editing or invalid-path validation state inside a 220–240 px sidebar.
- **Keyboard & focus flow:**
  - **`Enter`** (when name is non-empty and not IME-composing) saves immediately — creating a project (`cwd = None` or `Some(path)`) or updating an existing project — and closes the inline editor. On Create, sets the new project active and returns focus appropriately.
  - **`Tab`** moves focus between the name input and the directory slot; **`Space`** or **`Enter`** while focused on the directory slot opens Browse (or clears when focused on `×`).
  - **`Esc`** cancels without saving (discarding any uncommitted name or directory change). Clicking outside cancels cleanly if untouched or behaves consistently with existing sidebar inline rename.
- **Edit trigger (`E1`):**
  - Right-click or click **`⋯`** on a project row → **`Edit project`** (replacing `Rename project`).
  - Turns that project's header row in place into the exact same 2-line inline editor, pre-filled with the project's current `name` and `cwd` (solid path box if bound; dashed `Directory (optional) · Browse` slot if unbound), while its expanded children remain visible below.
  - Do not trigger Edit on double-click because single-clicking a project row toggles collapse/expand.

### At-rest sidebar, `⋯` menu, Active view, and Delete popup

- **At-rest project row:** bound and unbound projects use the exact same `folder.svg` / `folder-open.svg` icon (`project_header_icon`). Hovering a bound project shows its path tooltip; hovering an unbound project shows no path tooltip.
- **Project `⋯` context menu:**
  - **Bound project:** non-interactive muted monospace path header (`folder-open` icon + compact path, full path tooltip) separated by a rule, then `Edit project` (`pencil`), separator, `Delete project` (`trash`, destructive).
  - **Unbound project:** `Edit project` (`pencil`), separator, `Delete project` (`trash`, destructive) — no path header.
- **Active view & `PINNED` (`crates/runner-app/src/surfaces/sidebar/location.rs`):** rows belonging to an unbound project already resolve their Active location prefix from `project.name` (`Research`, or `Research › feat/draft` in a linked worktree) without requiring `project.cwd`. Preserve this behavior and add test coverage for unbound projects.
- **Delete confirmation popup:**
  - **Empty project** (zero child tabs and zero child missions in the sidebar tree): deletes immediately without a confirmation dialog.
  - **Non-empty project:** opens a modal confirmation popup (`Delete "<name>"?`) stating how many items are inside and explaining that directories on disk are never touched, with three actions: **Cancel**, **Archive tabs** (danger — stops and archives all member chats/missions, matching prior behavior), and **Keep in Recents** (primary `$accent` — removes only the project container and moves all member tabs and missions to Recents without stopping anything).

### Searchable launcher project picker (folds #1417) and unbound launcher defaults

- **Searchable `ProjectField` (`crates/runner-app/src/surfaces/start_chat/project_field.rs`):**
  - Replace the plain `StyledSelect` dropdown with a searchable popover matching `picker_shell` (`crates/runner-app/src/surfaces/worktree_pickers.rs`) — used across chat, terminal, and mission launch flows for both local and remote hosts.
  - Opening the picker focuses the top search field (`Filter projects…`, 28 px `$panel` input with `$accent` border and `search.svg` icon).
  - Rows render with their leading icon (`history` / `clock` for **No project**, `folder` for projects), project name, and muted description: **No project** shows `Listed under Recents; uses default directory`, bound projects show their monospace path, and unbound projects show **`No default directory`** in the muted UI font.
  - **Filtering & keyboard:** case-insensitive substring matching on project name and (when set) bound path. When the query is empty, **No project** sits at the top above a separator; once the user types, **No project** filters out unless matched so the top matching project is highlighted immediately for single-keystroke `Enter`. `↑` / `↓` move highlight, `Enter` selects, `Esc` closes and returns focus to the launcher's main search field. Zero matches render `No projects match "<query>"`. A quiet bottom footer displays `↑↓ move · ↵ select · Esc close` and `Name or path`.
- **Unbound project directory semantics in the launcher:**
  - **Unlocked picker (`⌘N`):** selecting a **bound** project fills its `cwd` into the launcher's working directory as today; selecting an **unbound** project keeps the launcher's current working directory unchanged instead of clearing it. Committing a directory via `Change` still auto-follows the deepest matching **bound** project (`follow` ignores unbound projects).
  - **Locked picker (clicking `+` on an unbound project row):** opens the launcher locked to that project (picker disabled) and seeds the working directory from the **most recently active/created tab's `cwd` inside that project**, falling back to Settings' **Default working directory** and then the user's home directory (on remote hosts, keeping the remote default/current folder). Starting work files the new tab or mission under that unbound project while using the launcher's chosen directory.

### CLI and companion protocol compatibility

- **CLI (`crates/runner-cli`):**
  - `runner project create <name> [--path <DIR>]`: omitting `--path` creates an unbound project (`cwd = NULL`); passing `--path <DIR>` (including `--path .`) resolves and validates the directory and creates a bound project.
  - Add `runner project update <project> [--name <NAME>] [--path <DIR> | --clear-path]` (rejecting `--path` combined with `--clear-path`, and requiring at least one change). Keep `runner project rename <project> <name>` working unchanged.
  - `runner project delete <project> [--keep-members | --force]`: add `--keep-members` to remove the project and move its tabs/missions to Recents without stopping running members (no `--force` required); without `--keep-members`, retain existing archive-and-refuse-running-unless-`--force` behavior for script compatibility.
  - `runner project list` and `runner project show` display `—` (or empty/`null` in `--json`) when a project has no default directory.
  - `runner chat start --project <P>` and `runner mission start --project <P>` on an unbound project file under `<P>` and fall back to the caller's shell cwd (or `--cwd` if allowed/combined — keep `--project` + `--cwd` mutually exclusive or document clearly; using the shell cwd when `project.cwd` is `None` requires no new flag conflict change).
  - `runner worktree create --project <P>` and `runner worktree list --project <P>` return a clear error when `<P>` has no default directory (`project "<name>" has no default directory; pass --cwd instead`).
  - Regenerate the CLI reference with `make guide-cli`.
- **Companion protocol (`crates/runner-core/src/companion/`, `crates/runner-daemon/src/companion/`, `crates/runner-app/src/surfaces/remote_client/`):**
  - `Overview.projects` (`{ id, name }`) is unchanged.
  - `CatalogProject.path` becomes `Option<String>` (`#[serde(default)]`, treating `Some("")` as `None` on decode for compatibility with older peers).
  - Advertise additive capabilities: `"optionalProjectPath"` (`createProject` accepts omitted/`null` `path`), `"updateProject"` (`{ project, name, path?: string | null }`), and `"keepProjectMembers"` (`deleteProject` accepts `keepMembers?: bool`).
  - On older remote hosts lacking `"optionalProjectPath"`, the inline creator still requires choosing a directory via `FolderPicker` before creating; without `"updateProject"`, the remote project `⋯` menu omits `Edit project`; without `"keepProjectMembers"`, the remote delete confirmation shows only the existing Archive confirmation.

### Localization

Every new UI string (`Directory (optional)`, `Browse`, `Edit project`, `Keep in Recents`, `Archive tabs`, `Filter projects…`, `No default directory`, `No projects match "{query}"`, delete copy, and error notices) goes through `crates/runner-app/i18n/en.toml` and `crates/runner-app/i18n/zh-hans.toml`.

## Decisions

Settled on the canvas (Jason, 2026-12-04):

- Keep the **Projects** view name, section heading (`PROJECTS`), `projects` SQLite table, and flat 1-level container structure (no nesting for now); make `projects.cwd` nullable for full backward compatibility.
- Replace the Start Project modal with a **2-line inline editor** (`Directory (optional)` dashed slot + borderless `Browse`, muted `↵` hint); browse-only (no raw path text box in the sidebar).
- Reuse the exact same 2-line inline editor for **Edit project** (`E1`), replacing `Rename project` with no popover or modal.
- Keep the **same `folder` icon** at rest for bound and unbound projects; show bound paths only in hover tooltips and at the top of the `⋯` menu.
- Keep a **confirmation popup** for deleting non-empty projects, defaulting to **Keep in Recents** alongside **Archive tabs**; delete empty projects immediately without confirmation.
- Upgrade the launcher's `ProjectField` to a **keyboard-searchable picker** matching `picker_shell`, folding [#1417](https://github.com/yicheng47/runner/issues/1417).
- Track Active-view drag and mission link/unlink separately in [#1588](https://github.com/yicheng47/runner/issues/1588).

## Guide pages affected

- `docs/guide/concepts/projects.md` and `docs/guide/zh-CN/concepts/projects.md` — inline creation/editing, optional default directory, unbound launcher behavior, searchable project picker, and Keep-in-Recents deletion.
- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` — launcher project search and unbound project `+` fallback.
- `docs/guide/reference/cli.md` and `docs/guide/zh-CN/reference/cli.md` — regenerated via `make guide-cli` for `project create`, `project update`, and `project delete --keep-members`.
- `docs/arch/arch.md` — update §3.6 Project summary and §10.1 migration count.

## Implementation phases

1. **Core schema, daemon ops, CLI, and companion protocol (`core-review`):** migration `0032_optional_project_cwd.sql`, regenerated `schema.sql`, nullable `ProjectRow.cwd`, `project_create` / `project_update` / `project_delete(keep_members)`, `#748` link preservation when moving to Recents, `find_for_path` / `resolve_cwd_with_git` / `files` updates, CLI commands (`project create`, `project update`, `project delete --keep-members`, `worktree --project` error on unbound), and additive companion capabilities.
2. **Inline Create & Edit, `⋯` menu, and Delete confirmation popup (`runner-app`):** retire the centered Start Project modal; implement the unified 2-line inline editor for local and remote Browse with auto-fill, `Tab`/`Enter`/`Esc`, and Light/Dark parity; update project `⋯` menu and tooltips; implement immediate empty delete and 3-action non-empty delete popup (**Keep in Recents** / **Archive tabs** / **Cancel**).
3. **Searchable launcher project picker (#1417) & unbound launcher defaults (`runner-app`):** upgrade `ProjectField` to the `picker_shell`-style searchable selector with `No default directory` rows, keyboard filtering, and unbound `+` last-tab-cwd fallback; update EN/`zh-CN` i18n, guide pages, and CLI reference.

## Verification

### Automated

- **Migration & daemon (`runner-daemon`):** migration `0032` upgrades an existing DB with bound projects intact and allows `cwd = NULL`; `schema_snapshot` golden passes; `project_create_checked` accepts `None` and validates `Some`; `project_update_checked` updates name, binds a dir, changes a dir, and clears a dir back to `None`; `find_for_path` and `resolve_cwd_with_git` ignore unbound projects for inference and preserve caller `cwd` for explicit unbound `ProjectScope::Project`; `project_delete(..., keep_members = true)` reparents tabs and missions to Recents, preserves pins and `#748` linked chat-mission groups, leaves running sessions untouched, and deletes cleanly without `force`.
- **CLI & companion (`runner-cli`, `runner-core`, `runner-daemon`):** `runner project create` without `--path` creates an unbound project, `--path` binds one; `runner project update` sets/clears path; `runner project delete --keep-members` preserves running members; `runner worktree create/list --project <unbound>` fails cleanly; companion decode handles omitted/`""`/`null` `CatalogProject.path` and capability-gates `optionalProjectPath`, `updateProject`, and `keepProjectMembers`.
- **App UI (`runner-app`):** inline Create (`Enter` plain, Browse auto-fill, `×` clear, `Esc` cancel, `Tab` focus), inline Edit (`E1` on bound and unbound projects), empty vs non-empty delete popup (`Keep in Recents` vs `Archive tabs`), `⋯` menu path header presence/absence, unbound Active location labels, searchable `ProjectField` filtering (name + bound path, `No project` hiding on query, zero-match state, `↑`/`↓`/`Enter`/`Esc` returning focus to launcher search, unbound selection keeping current directory, locked `+` falling back to last-tab cwd → default dir).
- **Gates:** `make verify`, plus `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` for any test waiting on daemon/watcher background work.

### Live checks

Selected under `AGENTS.md` Test Scope because this replaces project creation/editing UI, adds a delete popup, upgrades the launcher's project picker, and migrates SQLite storage.

| Check | Platform | Why |
| :--- | :--- | :--- |
| **WS-SIDEBAR-01** | macOS, Windows | Drag/reorder, collapse/expand, and pin behavior still hold with mixed bound and unbound projects after the `projects.cwd` migration. |
| **#1590 Inline Create & Edit** | macOS, Windows | `PROJECTS +` and `⌘K → New project` open the 2-line inline editor (no modal); `Enter` creates an unbound project; `Browse` opens native OS picker, auto-fills blank name, `×` clears; `⋯ → Edit project` edits name and directory in place; dashed optional styling and contrast hold in Dark and Runner Light at 220–240 px. |
| **#1590 Delete Popup & Empty Delete** | macOS | Empty project deletes immediately; non-empty project shows the confirmation popup with **Keep in Recents** moving running tabs and `#748` linked groups to Recents without stopping them, and **Archive tabs** archiving all members cleanly. |
| **#1590 / #1417 Searchable Project Picker & Unbound Launcher** | macOS, Windows | Opening the launcher project picker focuses `Filter projects…`, filters by name and path with `↑`/`↓`/`Enter`/`Esc`, shows `No default directory` for unbound projects, preserves current directory when selecting an unbound project, and seeds cwd from the last tab when opened from an unbound project's `+`. |
| **#1590 Remote Host Parity** | macOS | Against a paired host on the same-Mac two-host relay fixture, remote `PROJECTS +` creates an unbound project inline, remote `Browse` opens `FolderPicker`, remote `Edit project` updates name/path, and remote delete keeps tabs in Recents. |
