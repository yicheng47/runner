# 1330 — Customizable sidebar views and compact chrome

Tracking issue: [#1330](https://github.com/yicheng47/runner/issues/1330) (supersedes [#990](https://github.com/yicheng47/runner/issues/990)). Status: draft (`needs-design`, pending follow-up sign-off on the open calls below). Design source: `runner/desktop/specs/1330-customizable-sidebar.pen` in `yeelinks_design` (`7f17de3`, 2026-12-01).

## Motivation

Today the left sidebar alternates between two fixed layouts via a binary `Projects` / `Active` toggle (`⌘.`): **Projects** lists everything by project with a top `PINNED` section, while **Active** (`crates/runner-app/src/surfaces/sidebar/active.rs`) filters solely by `live || attention >= Unread` into `AGENTS` and `TERMINALS`. That creates three recurring points of friction:

- **Pinned anchors disappear outside Projects.** Active ignores `pinned_position`, so running pinned tabs/missions mix into `AGENTS` or `TERMINALS` in creation order and stopped pinned items vanish.
- **No multi-host view.** Each window watches one computer at a time via the footer host picker, so monitoring active work across local and paired remote hosts requires switching the entire window host-by-host (related to [#1519](https://github.com/yicheng47/runner/issues/1519)).
- **Top chrome crowds a 240 px sidebar.** Fixed `New tab`, `Role`, and `Crew` rows occupy ~96 px above the session list even when a user rarely edits roles or crews.

The product direction is a **Views-first sidebar** backed by one unified View schema: ship strong preset views first (**Projects**, **Active** with customizable `PINNED` section and `Type | Priority` grouping, and **Multi-host / All Hosts**), pair them with compact top-chrome toggles in **Settings → Sidebar**, and let users create and manage their own filtered views on the same model.

## Design

`runner/desktop/specs/1330-customizable-sidebar.pen` in `yeelinks_design` (commit `7f17de3`, four boards; rejected Round 1 Settings-heavy drafts remain in git history at `f19d6f8`):

- **Board 1 — Compact Header Chrome & Quiet View Switcher (`e5U6vs`):** compares **Compact A** (recommended: 22 px borderless `⚡ Active ▾` dropdown + quiet sliders button) against **Compact B** (20 px borderless micro-tab strip where the active view shows its label and siblings stay compact icons), both paired with the single-icon **New tab** (`square-pen`) beside Search and **Role & Crew** moved into Settings.
- **Board 2 — Preset Views & Custom Filtered Views (`RSLw3`):** five 240 px sidebars rendered on the same schema — `01 Projects`, `02 Active · Type` (with `PINNED` on), `03 Active · Priority` (`PINNED`, `NEEDS YOU`, `DONE`, `WORKING`, `IDLE`), `04 Multi-host / All Hosts` (`THIS MAC`, `WIN-PC`, `LINUX-DEV` with online dot and per-host `+`, plus `MAC-MINI asleep` collapsed), and `05 Custom · Needs You` (cross-host attention view with inline `win`/`linux` host tags).
- **Board 3 — Settings → Sidebar Page (`rMZ86`):** full **Settings → Sidebar** window plus live compact sidebar preview. Shows the `WORKSPACE` (`Roles`, `Crews`) nav group appearing in Settings when moved out of the sidebar, the **Sidebar chrome** card (**Move Role and Crew to Settings**, **Compact New tab button**, **View switcher style**), the drag-reordered **Views** list (`+ New view`, enable toggles), and the **Edit view** form.
- **Board 4 — Sidebar Popovers, Runner Light Check & Phasing (`mtsAo`):** quick View Switcher popover (`PRESETS`, `MY VIEWS`, `New view…`, `Manage in Settings…`), compact Quick View Options popover (`Sidebar settings…`, `Save as view`), Runner Light verification for Compact Active and Multi-host, and schema/phasing/open-call cards.

## Unified View model

Every sidebar view—both built-in presets and user-defined views—uses one persisted configuration struct in `ui-settings.json` (migrated cleanly from today's `sidebar_active_only` boolean):

```text
SidebarView {
  id: String,
  name: String,
  icon: String,
  preset: Option<PresetKind>,        // Projects | Active | AllHosts
  enabled: bool,
  hosts: HostScope,                  // Current | AllConnected | Specific(Vec<HostId>)
  pinned_section: PinnedSectionMode, // Off | ActiveOnly | AllPinned
  filters: ViewFilters {
    statuses: StatusFlags,           // Running, Attention, Stopped
    kinds: KindFlags,                // Chats, Missions, Terminals
    projects: ProjectFilter,         // All | Selected(Vec<String>)
    runtimes: RuntimeFilter,         // All | Selected(Vec<Runtime>)
  },
  group_by: ViewGroupBy,             // Project | Type | Priority | Host | Flat
  sort: ViewSort,                    // Manual | Created | RecentActivity | Priority
  keep_linked_groups: bool,          // Default true (#748)
}
```

### Presets built on the schema

| Preset | Hosts | Pinned section | Filters | Group by | Notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Projects** | `Current` | `AllPinned` | All unarchived | `Project` (+ Recents) | Preserves full tree, manual order, and drag-to-project. |
| **Active** | `Current` | Customizable (`Off` \| `ActiveOnly` \| `AllPinned`) | `Running` + `Attention` | `Type` (`Agents`, `Terminals`) or `Priority` (`Needs you`, `Done`, `Working`, `Idle`) | Presets can be tweaked in-place and reset via **Reset defaults** or duplicated into a custom view. |
| **All Hosts** (Multi-host) | `AllConnected` | Customizable (default `Off`) | `Running` + `Attention` (or All) | `Host` (collapsible host headers with online status dot and per-host `+`; asleep/offline hosts collapsed at bottom) | Remote rows in non-Host groupings (such as a cross-host `Priority` view) carry a compact inline host badge (`win`, `linux`). |

### Shared invariants (carried from #990 and #748)

- **Attention guardrail:** unresolved errors and pending approvals always surface rather than being silently filtered away.
- **No row duplication:** when `pinned_section` is active (`ActiveOnly` or `AllPinned`), pinned rows (and their linked mission groups) render solely inside the top `PINNED` section and are excluded from lower groups.
- **Linked mission groups (#748):** when `keep_linked_groups` is on, a chat and its linked missions stay grouped together whenever the chat or any of its missions matches the view's filter; pinning or unpinning any member acts on the group.
- **Stable shortcuts and non-destructive views:** switching views never mutates underlying Projects organization, and `⌘1–⌘9` always follow the visible order of the active view. `⌘.` cycles enabled views in their configured order; `⌘K` can jump to any enabled view by name.

## Sidebar chrome settings and Settings → Sidebar

**Settings → Sidebar** (under **App**, directly below **Appearance**) owns global sidebar chrome and full view management:

- **Move Role and Crew to Settings:** when enabled, removes the `Role` and `Crew` rows from the sidebar and adds a **WORKSPACE** (`Roles`, `Crews`) group in the Settings navigation sidebar (both remain reachable via `⌘K` in all states).
- **Compact New tab button:** when enabled, collapses the full-width `New tab` row into a single `square-pen` icon button beside Search in the sidebar header row (`New tab ⌘N` tooltip).
- **View switcher style:** switches between **Dropdown** (Compact A: 22 px borderless `Active ▾` + quiet sliders button) and **Micro strip** (Compact B: 20 px borderless icon strip with expanded active label).
- **Views list + View editor:** drag-reorder enabled views, toggle visibility, edit any preset (with **Reset defaults** and **Duplicate as custom**), and create/rename/delete custom views (`+ New view`).

From the sidebar itself, clicking the view label opens the **View Switcher popover** (`PRESETS`, `MY VIEWS`, `New view…`, `Manage in Settings…`), and clicking the adjacent sliders icon opens the compact **Quick View Options popover** for fast live tweaks (`Pinned section`, `Hosts`, `Group by`, `Status filter`, `Kinds`, `Sidebar settings…`, `Save as view`).

## Multi-host architecture notes

Today a Runner window binds to one `FrontPageClient` (either local `runnerd` or one remote host) and `runnerd` closes idle remote routes after 60 seconds (`docs/tech/remote-control.md`). Supporting **All Hosts** and cross-host custom views requires two coordinated pieces:

1. **Daemon (`runnerd`) multi-host overview subscriptions:** while any open window renders a view with `hosts != Current`, maintain lightweight overview subscriptions for paired/online hosts (reusing existing noise/relay routes and respecting offline/asleep host states without blocking local UI).
2. **App workspace selection:** selecting a row belonging to another host activates that host's pane/mission in the workspace (updating the contextual footer host status to the focused pane's host) while keeping the sidebar in the active multi-host view so the user can jump across machines in one click.

## Implementation phases

1. **Phase 1a — View schema, chrome switches, Settings → Sidebar, and local presets (`Projects` + `Active`):** replace `sidebar_active_only` with the persisted `SidebarView` list (with automatic migration), implement **Settings → Sidebar** (chrome switches: Role & Crew to Settings, compact single-icon New tab, switcher style, view editor), implement the quiet sidebar view switcher + quick popover, and ship **Active** with customizable `PINNED` section (`Off` / `ActiveOnly` / `AllPinned`) and `Priority` grouping (`Needs you` / `Done` / `Working` / `Idle`) alongside `Type`.
2. **Phase 1b — Multi-host (`All Hosts`) preset:** add multi-host overview fan-in in `runnerd` and `runner-app`, collapsible host sections with per-host `+` launch and asleep/offline states, inline host badges for cross-host non-Host groupings, and cross-host row activation without ejecting the sidebar from the multi-host view.
3. **Phase 2 — User-defined views:** enable `+ New view`, **Save as view**, custom icon/name editing, full project/runtime filter pickers, drag-reordering, and deletion on top of the Phase 1a/1b schema and editor.

## Open decisions (for follow-up sign-off)

1. **Default switcher style:** ship **Compact A** (borderless `Active ▾` + sliders) as default with **Compact B** (micro strip) as a setting, or commit to one switcher only?
2. **Chrome toggle defaults:** should **Move Role and Crew to Settings** and **Compact New tab button** default to `on` (clean compact sidebar out of the box) or `off` (opt-in so existing users see no layout jump on upgrade)?
3. **Active's default `Pinned section`:** start at `Off` (matches today's Active) or `All pinned` (keeps pinned anchors visible immediately)?
4. **Multi-host footer behavior:** confirm that clicking a remote row inside `All Hosts` keeps the sidebar in `All Hosts` while the main workspace and footer host indicator reflect the focused row's host.

## Guide pages affected

- `docs/guide/guides/chats-and-windows.md` — sidebar views, `Pinned` section in Active, Multi-host view, compact top chrome, and Settings → Sidebar.
- `docs/guide/reference/keyboard-shortcuts.md` — `⌘.` / `Ctrl+.` cycling enabled sidebar views instead of binary Projects/Active toggle.
- `docs/guide/guides/remote-access.md` — Multi-host view overview and launching directly on a remote host from its section header.

## Verification

### Automated

- **View projection & deduplication (`runner-app`):** `PinnedSectionMode::{Off, ActiveOnly, AllPinned}` deduplication against `AGENTS`/`TERMINALS` and `Priority` groups; linked mission groups staying intact under `PINNED` and under Active groups; `Priority` ordering (`Needs you` → `Done` → `Working` → `Idle`); filter combinations (`statuses`, `kinds`, `projects`, `runtimes`) preserving errors/approvals guardrail; `⌘1–⌘9` matching visible order in every view.
- **Settings persistence & migration (`runner-app`):** legacy `ui-settings.json` with `sidebar_active_only: true/false` migrates cleanly to the corresponding default active view; `Move Role and Crew to Settings`, `Compact New tab button`, switcher style, custom view CRUD, and preset reset survive restart.
- **Multi-host sync (`runner-daemon` + `runner-app`, Phase 1b):** concurrent overview aggregation across local + remote hosts, offline/asleep host rendering without stalling local rows, and cross-host row activation keeping the sidebar on `All Hosts`.
- **Gates:** `make verify` (`cargo test`, workspace Clippy including `--features updater`, `cargo fmt --all -- --check`, `git diff --check`), plus `cargo nextest run -p runner-app --stress-count 20` on any async/watcher-backed sidebar or multi-host test.

### Live checks

Selected per `AGENTS.md` Test Scope because this changes the primary sidebar chrome, Settings navigation, popovers, and multi-host interaction:

| Check | Platform | Why |
| :--- | :--- | :--- |
| **WS-SIDEBAR-01 / 02 / 03** | macOS, Windows | Verify Projects drag/drop, attention badges, linked groups, and `⌘1–⌘9` shortcuts stay intact across view switches. |
| **#1330 Compact chrome & Settings → Sidebar** (feature-specific) | macOS, Windows | Toggle **Move Role and Crew to Settings** and **Compact New tab button** in Settings → Sidebar; confirm `Roles`/`Crews` appear under Settings → Workspace and remain in `⌘K`, single-icon New tab launches on click and `⌘N`, and classic rows restore when toggled off. |
| **#1330 Active Pinned section & Priority grouping** (feature-specific) | macOS | Open Quick View Options from the sidebar sliders icon, switch `Pinned section` across `Off` / `Active only` / `All pinned` and `Group by` across `Type` / `Priority`; verify stopped pinned rows appear dimmed under `PINNED`, live pinned rows never duplicate into lower groups, and Runner Light contrast holds. |
| **#1330 Multi-host (`All Hosts`)** (feature-specific, Phase 1b) | macOS (two-host relay fixture) | Open `All Hosts` with a paired host online and one offline; verify collapsible host sections, per-host `+` launch, clicking a remote row keeps the sidebar in `All Hosts`, and `Needs You` cross-host view shows inline host badges. |
