# Keep GPUI responsive during launches, sidebar updates and background changes

[Tracking issue #1770](https://github.com/yicheng47/runner/issues/1770) · Active slice [#1771](https://github.com/yicheng47/runner/issues/1771) · Merged [#1772](https://github.com/yicheng47/runner/pull/1785) · Deferred [#1773](https://github.com/yicheng47/runner/issues/1773)

## Motivation

Runner’s GPUI frontend does three distinct kinds of avoidable foreground work identified during the audit behind [#1770](https://github.com/yicheng47/runner/issues/1770): synchronous local launch/layout/refresh waits ([#1771](https://github.com/yicheng47/runner/issues/1771)), repeated full-collection node and project copies/scans while projecting sidebar rows ([#1772](https://github.com/yicheng47/runner/issues/1772)), and broad `AppStore` update fan-out to unaffected views ([#1773](https://github.com/yicheng47/runner/issues/1773)). Each slice keeps all changes inside `runner-app`, preserves existing GPUI, terminal, and daemon contracts, and lands independently with its own before/after work counts, local timing evidence, and targeted live checks measured against its parent commit.

The sidebar change landed in [#1785](https://github.com/yicheng47/runner/pull/1785). The launch and observer measurements use baselines that include that change.

## Slice 1 — Resolve project and location data once per sidebar projection (#1772)

### Problem on `e0f2c1dc`

Projecting and rendering **Projects**, **Active**, and the **Settings → Left sidebar** live preview repeatedly materialize `source_nodes(cx)` (`Vec<NodeRow>`) and `source_projects(cx)` (`Vec<ProjectDisplay>`) and linearly scan them per row:

- `crates/runner-app/src/surfaces/sidebar/mod.rs`: `node_project_id` clones and converts the entire `nodes` slice into a fresh `Vec<NodeRow>` and scans it linearly on every call. `SidebarRow::shortcut_row` invokes `node_project_id` for missions, and `active.rs` eagerly calls `self.source_nodes(cx)` on every rendered Active row (even for tab rows that never read `nodes`).
- `crates/runner-app/src/surfaces/sidebar/location.rs`: `tab_location_with_live_title`, `role_chat_tooltip`, and `mission_location` each call `node_project_id(&self.source_nodes(cx), node)` and `self.source_projects(cx)` followed by a linear `project_for_id` search. Every rendered Active role-chat row resolves both `tab_location` and `role_chat_tooltip`, materializing and scanning both collections twice per row on top of `shortcut_row`.
- `crates/runner-app/src/surfaces/sidebar/view.rs` & `rows_render.rs`: the **Projects** pinned-section loop calls `node_project_id(&self.source_nodes(cx), row.node())` per pinned item, and `render_tab_row` / `render_mission_row` call `tab_location` / `mission_location` per row.
- `crates/runner-app/src/surfaces/sidebar/active.rs`: `render_active_row` and `preview_for_tabs` call per-row `source_nodes`, `tab_location`/`tab_location_with_live_title`, `mission_location`, and `role_chat_tooltip` in loops.
- `crates/runner-app/src/surfaces/sidebar/roles.rs`: `resolved_workspace_projection_for_tabs` linearly scans `nodes` and `source_projects` inside the per-project loop.

When the rendered row count `R` grows with the node tree size `N`, these repeated materializations and linear scans scale as `O(R × N)` before GPUI paints a single row.

### Scope and design

Build or borrow a per-projection lookup index once for each sidebar projection/render pass (Projects, Active, and Settings preview) and thread it through row location, tooltip, shortcut, and workspace-group resolution:

- **Per-projection index:** construct a lightweight, projection-scoped lookup structure holding the indexed node/parent-to-project mapping and project-id-to-`ProjectRow`/`ProjectDisplay` mapping (plus shared remote/local `LocationMode` and `home` context where it avoids repeated lookups). Keep its lifetime strictly scoped to the projection/render pass.
- **No per-row full-collection copies or linear scans:** resolving a tab location, mission location, role-chat tooltip, shortcut target, pinned item project, or workspace project group must perform average `O(1)` lookups against the projection index, with zero collection-wide copies (`source_nodes` / `source_projects` / `Vec<NodeRow>`) or linear parent/project scans inside per-row lookups. Keep lookup work linear in source data plus requests (`O(N + P + R)`) on average.
- **Keep `node_project_id` clean for any remaining single-item callers:** avoid full-slice cloning in `node_project_id` (or replace loop callers with the index) so incidental non-loop helpers stay cheap without changing semantics.
- **No persistent cache unless justified:** prefer fresh per-projection data with a clear lifetime. Do not introduce a persistent cross-frame cache without measurement evidence showing per-projection construction remains costly and full invalidation tests.
- **Strict remote isolation:** when rendering a remote computer’s sidebar (`self.front_page.is_remote()`), source nodes, projects, project paths, and checkout metadata come exclusively from that remote computer’s overview/client state and never leak or fall back to local `AppStore` nodes or projects.
- **Exact behavioral parity:** preserve all row identities, section/group order, labels, Active two-line locations, Projects branch/worktree lines, role-chat tooltips (actual runtime including override, project name, branch, compact cwd, and location tooltip fallback), fallback project resolution (tab member `project_id`, mission `project_id_hint`, and `summary.mission.project_id`), selection, number shortcuts (`⌘1–⌘9` / `Ctrl+1–Ctrl+9`), reparenting, live titles, and changing worktree/branch labels across **Projects**, **Active** (including `#1769`/`#1781` role groups and individual role-chat pins in Projects), and **Settings → Left sidebar** live previews.

### Non-goals for #1772

- No list virtualization, sidebar layout/visual redesign, or user-visible copy/guide changes.
- No changes to `runnerd`, CLI, client protocol, storage, or `AppStore` notification/subscription topology (`#1773`).
- No async launch refactoring (`#1771`), mission status semantics (`#1715`), drawer placement (`#1585`), PTY round-trip changes (`#818`), or new benchmark framework infrastructure (`#831`).

### Verification for #1772

1. **Before/after scaling baseline (10, 100, and 1,000 nodes):** measure the unchanged parent (`e0f2c1dc`) and the optimized code on the same host and build profile using deterministic fixtures containing 10, 100, and 1,000 nodes with split tabs, linked missions, unfiled/Recents items, pinned items, and Active role chats (with role tooltips). Record rendered rows, full collection materializations, lookup visits, and local projection time for each size.
2. **Deterministic work-count and scaling tests:** add automated `runner-app` tests verifying zero full-collection copies or linear parent/project scans per row lookup and linear (`O(N + P + R)`) lookup-visit scaling across 10, 100, and 1,000 nodes.
3. **Behavioral equivalence tests:** verify identical row identities, group order, labels, locations, role-chat tooltips, fallback projects, worktree paths, live titles, selection, shortcuts, reparenting, branch changes, Settings live preview output, and remote-computer isolation.
4. **Existing UI work-count and crate checks:** keep `cargo test --locked -p runner-app --lib redraw_tests`, scoped `runner-app` sidebar/workspace tests, `make clippy`, and `make fmt-check` green without weakening any assertions.
5. **Live QA (macOS via `qa`):** exercise **Projects** and **Active** after `#1769`/`#1781` (role pinning/grouping, linked groups, changing worktree/branch labels, and remote sidebar isolation) covering the affected parts of `WS-SIDEBAR-01`, `WS-ACTIVE-04`, `WS-ACTIVE-05`, and `REMOTE-WIN-02` (using the same-Mac two-host relay fixture for remote checks). Record candidate identity, evidence, and Windows/Linux platform gaps in `docs/tests/runs/1772-sidebar-projection-index-mac.md`.

## Slice 2 — Keep local chat and shell launches responsive (#1771)

### Problem on `90fd0583`

The launcher already dispatches chat work in the background. On completion, `finish_local_chat_launch` and the paths for a changed target or hidden launcher can still reload sessions and tabs synchronously. `launch_workspace_shell` runs the local operation inline. New terminal tabs and split panes then refresh, assign or persist layout and attach a terminal. A local mission drawer also creates its shell, saves the layout and refreshes nodes inline. A slow daemon reply in any of these steps can stall unrelated input.

### Scope and behavior

- Move blocking local launch, layout and refresh work off the GPUI foreground thread, including follow-up requests on errors and partial success. Reuse returned state where possible or fetch a coherent snapshot in the background. Apply UI state on the foreground thread.
- Preserve mutation order and the original computer, window, tab, pane or mission target. A user who stays on the launch target gets one usable session in the expected place. A user who moves away keeps the new selection and focus. A late completion must never apply to whichever pane happens to be active, overwrite a newer layout or close another session.
- Keep errors associated with the initiating action. Distinguish a known failure from a lost reply after dispatch. Never automatically retry a mutation with an unknown outcome. Preserve existing session recovery, terminal ownership, working directory and launch behavior.
- Keep remote paths, daemon contracts and UI unchanged. Drawer placement (#1585), typing and output round trips (#818) and observer narrowing (#1773) remain separate. No guide changes are expected.

### Verification for #1771

1. Compare the parent and candidate on the same machine, profile and workload. For each path record daemon methods and call counts, foreground waits, input latency in another pane and time until the intended pane accepts input. Report any simulated delays separately from normal timings.
2. Hold each affected reply in a deterministic test and show that an unrelated foreground action finishes before releasing it. Require zero foreground waits for the affected requests. Cover double submission, switching targets, closed targets, reversed completions, timeout after dispatch and reconnect. Check focus, session identity, persisted layout and error ownership.
3. Live-check a local chat, a new terminal tab, a shell in a split or empty pane and a mission drawer shell. Switch away mid-launch and verify focus and layout after completion. Use the relevant parts of `WS-CREATE-01`, `WS-CREATE-15`, `WS-PANE-01` and `WS-DRAWER-01`. Record evidence and platform gaps in `docs/tests/runs/1771-local-launch-waits-mac.md`.

## Deferred slice

- **#1773 — Narrow `AppStore` updates to views with changed inputs:** tracked in [#1773](https://github.com/yicheng47/runner/issues/1773); will measure observer calls, attachment scans, row projections, and renders separately after `#1772` lands and tighten the `#1770` ceilings in `redraw_tests.rs`.
