# 1330 — Views-first sidebar

Tracking issue: [#1330](https://github.com/yicheng47/runner/issues/1330) (supersedes [#990](https://github.com/yicheng47/runner/issues/990)). Status: design signed off 2026-12-02; Phase 1a shipped in [#1574](https://github.com/yicheng47/runner/pull/1574) ([brief at v0.21.2](https://github.com/yicheng47/runner/blob/v0.21.2/docs/impls/briefs/1330-customizable-sidebar.md)), and Phase 1b is next. Phase 2, custom views, is split out to [#1586](https://github.com/yicheng47/runner/issues/1586) and needs its own design. Design source: `runner/desktop/specs/1330-customizable-sidebar.pen` in `yeelinks_design` (`7039106`), with board PNGs in `runner/desktop/specs/exports/1330-customizable-sidebar/`.

## Motivation

Today the left sidebar switches between two fixed layouts with the list-filter button or `⌘.`: **Projects** lists everything by project under a top `PINNED` section, while **Active** (`crates/runner-app/src/surfaces/sidebar/active.rs`) shows only `live || attention >= Unread` rows under `AGENTS` and `TERMINALS`. That causes three recurring problems:

- **Pinned anchors disappear outside Projects.** Active ignores `pinned_position`, so running pinned tabs and missions mix into `AGENTS` or `TERMINALS` in creation order, and stopped pinned items vanish.
- **No view across computers.** Each window watches one computer at a time through the footer host picker, so following work on local and paired hosts means switching the whole window host by host (related to [#1519](https://github.com/yicheng47/runner/issues/1519)).
- **The top of a 240 px sidebar is crowded.** A brand row, then fixed `New tab`, `Role` and `Crew` rows sit above the list, and `Role` and `Crew` open full-page list screens that take over the main pane.

The direction is a **views-first sidebar**. One dropdown at the top switches between session views (**Projects**, **Active**, **All Hosts**) and team views (**Crews**, **Roles**). Each built-in session view keeps one fixed grouping and exposes only a few settings in **Settings → Sidebar**. User-defined views, with their own grouping and filters, come in Phase 2.

## Design

`runner/desktop/specs/1330-customizable-sidebar.pen` in `yeelinks_design` has four boards. The canvas wins on visual detail; this spec wins on behavior. Sample data is illustrative.

- **Board 1 — Unified N2 switcher, menus, Light check and parity (`PBrWS`):** 1A Active (dark) with the switcher menu open, 1B Crews with its `+` menu, 1C Active in Runner Light; the header at 240 px for Projects and Roles plus the Roles `+` menu; the Windows/Linux caption bar, the update hint position, and where the Runner brand still lives.
- **Board 2 — The five sidebar modes (`RSLw3`):** `01 Projects`, `02 Active` (Pinned section on), `03 All Hosts` (`THIS MAC`, `WIN-PC`, `LINUX-DEV`, `MAC-MINI asleep`), `04 Crews`, `05 Roles`, all at 240 px.
- **Board 3 — Settings → Sidebar (`Znwpz`):** the full page with the Views list, the Active edit form with its Status menu open and the live preview rail, plus the Projects and All Hosts edit forms.
- **Board 4 — Crews & Roles workspace and edge states (`xx6T4`):** 4A the Crews view beside the existing crew page, 4B a row context menu, 4C empty and zero-match states, 4D the 200 px fit and tooltips, 4E remote-host crews and roles, 4G Settings guardrails, 4H linked-mission pills (#748, iOS #98 A2 parity).

## Sidebar header

The brand row and the `New tab`, `Role` and `Crew` rows are removed. One 30 px header row replaces them, in this order:

`[view icon + name ▾] [update hint] ··· [Command search] [New tab]`

- **View switcher:** the current view's icon and name with a chevron, borderless at rest and bordered while its menu is open. Tooltip `Switch view ⌘.`.
- **Update hint ([#1204](https://github.com/yicheng47/runner/issues/1204)):** the existing download ring / Ready icon and its popover, local windows only, placed directly after the switcher, as it follows the Runner title today. Search and New tab never move when it appears or disappears.
- **Command search ([#559](https://github.com/yicheng47/runner/issues/559)):** unchanged button, glyph, tooltip and shortcut.
- **New tab:** an icon button (square with an accent plus) that runs today's `New tab` row action, with tooltip `New tab ⌘N`. Where the old row showed the launcher's selection (the launcher is open and its Recents row has nowhere to show, as in Active or under a collapsed section), the button shows its selected state instead.
- Every built-in view name fits beside the update hint and both buttons at `SIDEBAR_MIN` (220 px). Where a name still runs out of room, such as in a wider system font, it truncates instead of pushing the buttons out of the sidebar.
- The Runner mark stays on the launcher, About Runner, the app icon and the Windows/Linux caption bar, which already centres `Runner`; dropping the sidebar title removes that duplicate. The footer (usage · host · settings) is unchanged.

## Switcher menu

Clicking the switcher opens one menu:

- **VIEWS** (with a `⌘.` hint): the enabled session views in their configured order, with a check on the current one.
- **TEAM:** **Crews** and **Roles**, each with its count.
- **Customize views…** opens Settings → Sidebar.

`⌘.` / `Ctrl+.` (the existing `switch-sidebar-view` binding) cycles the enabled session views in order, and still expands a collapsed sidebar. From Crews or Roles it returns to the last session view. Runner remembers the current view, including Crews or Roles, across restarts, as it remembers today's toggle.

## Session views

| View | Hosts | Grouping (fixed) | Pinned section default | Status default |
| :--- | :--- | :--- | :--- | :--- |
| **Projects** | This computer | `PINNED`, then today's project tree and `RECENTS`, with drag and drop | On | All statuses |
| **Active** | This computer | `PINNED`, then `AGENTS` and `TERMINALS` as today (#748) | On | Running + Attention |
| **All Hosts** (Phase 1b) | All connected | One section per host | Off | Running + Attention |

- **Pinned section** is on or off. On shows every pinned item at the top, stopped ones dimmed, and removes them from the groups below. Off shows no section, and pinned rows appear in their groups when they match the view: in Projects, pinned rows sit at the top of their own project folder (or `RECENTS`) in global pin order above unpinned rows, can reorder among pinned siblings in the same scope, and can move across projects or `RECENTS` via folder/`RECENTS` container drops while preserving their global pin order (reordering pins afterwards in the destination scope). Turning it on in Active is new: today Active has no pinned section.
- **Status** selects any of `Running`, `Attention` and `Stopped`. Active's default, `Running` + `Attention`, is today's Active rule.
- **Attention guardrail:** unresolved errors and pending approvals always show, whatever the Status setting.
- **No row duplication:** a row appears once. With the Pinned section on, pinned rows and their linked mission groups render only under `PINNED`.
- **Linked mission groups (#748):** a chat and its linked missions stay together whenever the chat or any of its missions matches; pinning or unpinning any member acts on the group.
- **Non-destructive switching:** switching views never changes the open chat or the Projects organization. `⌘1`–`⌘9` and #1567's hold-to-reveal pills follow the visible order of the current session view; while Crews or Roles shows, `⌘1`–`⌘9` keep the last session view's order and no pills show.
- Row content (titles, second lines with project and branch, status glyphs, context menus) is unchanged.

### All Hosts (Phase 1b)

- One section per host: this computer first (laptop icon, `THIS MAC` on macOS), then paired hosts (server icon). Each header shows the host name, its row count, a `+` that opens New tab on that host, an online dot and a collapse chevron. Asleep and offline hosts collapse to the bottom with their state (`asleep`, `offline`) and no `+`.
- Inside a section, rows follow Active's order: agents (with #748 groups) before terminals, each in creation order.
- Selecting a remote row opens it in the workspace and tints the footer host button for that host; the sidebar stays on All Hosts.
- Architecture: a window binds to one `FrontPageClient` today, and `runnerd` closes idle remote routes after 60 seconds (`docs/tech/remote-control.md`). While any window shows All Hosts, `runnerd` keeps lightweight overview subscriptions to paired, online hosts over the existing noise/relay routes, without blocking local rows on offline or asleep hosts; the app activates a remote row's host for its pane while the sidebar keeps the multi-host view.

## Team views: Crews and Roles

Crews and Roles become full-height sidebar lists, and the full-page Crews and Roles list screens are retired.

- **Top bar:** a filter field (`Filter crews…` / `Filter roles…`) and a `+` button. The list uses the daemon's existing paged, filtered `list_page` queries, loading the next page as it scrolls with a `Loading more · 7 of 12` row.
- **Rows:** a crew shows its picture tiled from its slots' avatars (`crew_picture`), its name and its slot handles (`coder · reviewer · qa`); a role shows its pixel avatar seeded by its handle, its name and `Runtime · Model · effort`.
- **Selecting a row** opens the existing crew or role page in the main pane, unchanged. Its breadcrumb's `Crews` / `Roles` link, whose list page is gone, switches the sidebar to that view.
- **`+` menu:** Crews offers **New crew**, **Import template…** and **Browse sample crews**; Roles offers **New role** and **Import template…**.
- **Row context menu:** a crew offers **Start mission**, **Export template…** and **Delete crew**; a role offers **Edit details**, **Export template…** and **Delete role**.
- **Empty state:** `No crews yet` with **New crew**, **Import…** and **Browse sample crews** (roles mirror it without the sample link). **Zero match:** `No roles match "coder-v3"` with **Clear search**.
- **Remote host:** a `<HOST> · read-only` strip under the header, no `+`, filter and scrolling still work, and selecting a row opens today's read-only page (`client.crews_read_only`, `client.roles_read_only`).

## Settings → Sidebar

A new page under **App**, directly below **Appearance**, titled **Sidebar**: “Choose what Projects, Active, and All Hosts show — and set their ⌘. cycle order.” Changes apply immediately, as on other Settings pages.

- **Views:** one row per session view with a drag handle, icon, name, a one-line summary (for example `Current host · Pinned on top · Running, Attention · Type`) and an enable toggle. Dragging sets the menu and `⌘.` order. Disabled views leave the menu and the cycle; at least one stays enabled. Crews and Roles always stay in the menu. Selecting a row edits it and tags it `Editing`.
- **Edit view · <name>**, with **Reset defaults**. One form for every view, in a fixed row order, hiding rows the view does not use:
  - **Hosts** (All Hosts only): `All connected (N)` or chosen hosts, as a checkbox dropdown.
  - **Pinned section:** a toggle.
  - **Status:** a checkbox dropdown of `Running`, `Attention` and `Stopped`, footnoted `Errors & approvals always show`.
- **Live preview:** a sticky 240 px sidebar preview of the view being edited, updating as its settings change.

## Settings model

`ui-settings.json` (`crates/runner-app/src/app_settings.rs`) replaces `sidebar_active_only` with:

```text
SidebarSettings {
  current: SidebarSelection,      // View(PresetKind) | Crews | Roles
  last_view: PresetKind,          // where ⌘. returns from Crews or Roles
  views: Vec<SidebarView>,        // order = menu and ⌘. order
}
SidebarView {
  preset: PresetKind,             // Projects | Active | AllHosts
  enabled: bool,
  pinned_section: bool,
  statuses: StatusFlags,          // Running | Attention | Stopped
  hosts: HostScope,               // All Hosts only: AllConnected | Specific(Vec<HostId>)
}
```

A file with `sidebar_active_only: true` opens on Active and `false` on Projects; the views default to Projects then Active, with the defaults in the table above. Phase 1b appends All Hosts. Phase 2 ([#1586](https://github.com/yicheng47/runner/issues/1586)) adds custom views to the same list with a name, icon, Group by and kind, project and runtime filters.

## Implementation phases

1. **Phase 1a — local views and team views** (shipped, [#1574](https://github.com/yicheng47/runner/pull/1574)): the header and switcher menu; Projects and Active with the Pinned section and Status; Crews and Roles in the sidebar with the full-page lists retired; Settings → Sidebar with the live preview; the settings migration. All Hosts does not appear.
2. **Phase 1b — All Hosts:** daemon overview subscriptions across paired hosts, host sections with per-host `+` and asleep/offline states, and cross-host row activation that keeps the sidebar on All Hosts.
3. **Phase 2 — custom views** (tracked in [#1586](https://github.com/yicheng47/runner/issues/1586), not part of this issue): **+ New view** in Settings, name and icon, Group by (`Project`, `Type`, `Priority` with `Needs you` → `Done` → `Working` → `Idle`, `Host`, `Flat`), kind, project and runtime filters, and inline host badges (`win`, `linux`) on cross-host rows grouped by anything but host.

## Decisions

Settled on the canvas (Jason, 2026-12-02):

- One dropdown switcher; no micro-strip alternative and no chrome toggles. The compact header ships for everyone.
- Crews and Roles are sidebar views under TEAM, not a Settings group; their crew and role pages do not change.
- Each built-in view keeps a fixed grouping. Group by, Priority grouping and kind or project filters wait for Phase 2 custom views ([#1586](https://github.com/yicheng47/runner/issues/1586)).
- The Pinned section is on or off (no "active only" mode), on by default in Projects and Active.
- The update hint sits right after the switcher.

Proposed, to confirm before Phase 1b: All Hosts stays out of the menu until a host is paired.

## Guide pages affected

- `docs/guide/guides/chats-and-windows.md` and its `zh-CN` page — the header, switcher and views, the Pinned section, New tab as a header button, Settings → Sidebar, and Role and Crew moving into the sidebar (including the remote read-only lists).
- `docs/guide/guides/build-a-crew.md` and its `zh-CN` page — opening Crews and Roles from the switcher.
- `docs/guide/reference/keyboard-shortcuts.md` and its `zh-CN` page — `⌘.` / `Ctrl+.` cycles the enabled views.
- `docs/guide/guides/remote-access.md` and its `zh-CN` page (Phase 1b) — the All Hosts view and per-host New tab.

## Verification

### Automated

- **Settings (`runner-app`):** `sidebar_active_only: true/false` migrates to Active/Projects; view order, enable flags, Pinned section and Status survive restart; at least one view stays enabled; Reset defaults restores the table above.
- **Projection (`runner-app`):** the Pinned section on and off in Projects and Active, with no duplicate rows, linked groups intact under `PINNED` and in the groups, and stopped pinned rows dimmed; Status combinations keep errors and approvals visible; `⌘1`–`⌘9` match the visible order in each view; `⌘.` cycles enabled views in order and returns from Crews or Roles.
- **Header (`runner-app`):** no brand, New tab, Role or Crew rows; the update hint directly after the switcher; a headless layout check that every view name fits at `SIDEBAR_MIN` (220 px) with the hint, and that at 200 px a truncated name still leaves the buttons inside the header.
- **Crews and Roles views (`runner-app`):** filtering and paging, the `+` and row menus, empty and zero-match states, the remote read-only strip without `+`, and the breadcrumb link switching the sidebar view.
- **Gates:** `make verify`, plus `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on any test that waits on watcher- or timer-backed work.

### Live checks (Phase 1a)

Selected under `AGENTS.md` Test Scope because this changes the sidebar's header, its session views, Crews and Roles navigation, and a new Settings page.

| Check | Platform | Why |
| :--- | :--- | :--- |
| **WS-SIDEBAR-01** | macOS, Windows | Pin, rename, drag and collapse in Projects still work under the new header, with the Pinned section on and off. |
| **WS-SIDEBAR-03** | macOS | Active's projection changes (Pinned section, Status); attention priority and aggregate targets must hold. |
| **WS-SIDEBAR-04** | macOS | #748 linked groups must stay intact under `PINNED` and in Active's groups. |
| **#1330 header and switcher** | macOS, Windows | The menu lists views and Crews/Roles with counts; `⌘.` / `Ctrl+.` cycles and returns from Crews/Roles; New tab button and `⌘N`; update hint position; 220 px minimum width; Runner Light. |
| **#1330 Settings → Sidebar** | macOS | Reorder, disable (the last enabled view cannot be disabled), Pinned section and Status edits, Reset defaults and the live preview all reflect in the real sidebar after restart. |
| **#1330 Crews and Roles views** | macOS, Windows | Filter, paging, `+` menus, row menus, empty and zero-match states; selecting opens the unchanged page and its breadcrumb switches the sidebar view; a remote host shows the read-only strip and no `+`. |
