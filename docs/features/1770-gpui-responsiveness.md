# Keep GPUI responsive during launches, sidebar updates and background changes

[Tracking issue #1770](https://github.com/yicheng47/runner/issues/1770) · Active slice [#1773](https://github.com/yicheng47/runner/issues/1773) · Merged [#1772](https://github.com/yicheng47/runner/pull/1785) and [#1771](https://github.com/yicheng47/runner/pull/1787)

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

## Slice 3 — Limit AppStore updates to views with changed inputs (#1773)

### Problem on `b84931f0`

The sidebar status fixture in `terminal/redraw_tests.rs` records two paints of unrelated visible terminals when a hidden session starts working. Activity and worktree revisions can cause `NativeRoot` to notify the whole window. Local chat and mission observers check which sessions need attaching even when only unrelated data changed. The remote sidebar requests a redraw on every local store update.

### Scope and behavior

Measure each observer separately from the work it triggers. Use existing revisions or targeted notifications where the measurements show redundant work. After the UI settles, an unrelated change must cause zero extra renders of unaffected panes and zero unnecessary attachment scans on the optimized paths.

| Change | What must still update |
| --- | --- |
| Background checkout or branch change | Rows and panels that display that checkout, including any affected worktree labels |
| Burst of title or status changes | The final title, status and unread state in every dependent view, with focus preserved |
| Settings change | Local and remote surfaces using those settings, including shared sidebar preferences |
| Session, layout, terminal control or mirror change | Eligible chat and mission terminals, including late attachments, replacement mirrors and recovery after reconnect |
| Remote host update | The appropriate remote sidebar and panes, isolated from unrelated local changes |

Preserve per-session output, worktree scheduling limits, the sidebar index from #1772 and ordering of launch results from #1771. Keep the work inside `runner-app`. The feature adds no controls or guide changes. Avoid changing the store architecture or mission status semantics.

### Verification for #1773

1. Compare the same workload on the parent and candidate on the same host and build profile. Count observer calls, attachment scans, sidebar projections, renders and paints independently. Record local timings separately. Include the existing fixed-window status and tab-switch workload, unrelated checkout changes, title bursts, settings and a remote sidebar beside a local window.
2. Reuse `RenderCounts` and tighten the affected work budgets in `terminal/redraw_tests.rs`. Assert both that unrelated views stay idle and that affected views receive the final state. Cover bursts, delayed attachment, lag recovery and reconnect. Keep existing terminal-output isolation checks.
3. Live-check two windows and split terminals, attention while a different pane has focus, and local and remote sidebar updates. Use the relevant parts of `WS-WINDOW-01`, `WS-SIDEBAR-02` and `REMOTE-WIN-02`. Record evidence and platform gaps in `docs/tests/runs/1773-app-store-updates-mac.md`.

### Measurements for #1773

Both runs used the same five tests in serial on an Apple M3 Ultra Mac Studio with Cargo's unoptimized test profile and debug information. The first run used `b84931f0` with only the test fixtures and counters added (instrumentation patch SHA-256 `cea223d330e26a9c5077780b4fd798a1e149e83dfd9d9c465a423f8546f6d84c`). The second used the implementation with the tighter budgets. Each action prints its elapsed time and raw counters. To repeat the five samples on either version, run

```sh
cargo nextest run --locked -p runner-app --lib --no-capture --stress-count 5 -E 'test(deterministic_ui_work_counts) | test(rapid_raw_shell_osc2) | test(store_updates_in_two_split_windows) | test(local_updates_beside_remote_sidebar) | test(async_bridge_attach_transitions)'
```

The arrows show parent → candidate. A single value means both runs gave the same count. Callbacks count root / mission workspace / sidebar observers, including inactive observers. Scans count passes through the observer's attachment readiness check, with session visits counted inside that check. The gated mission row measures mission scans and all other rows measure chat scans. The other kind stayed at zero throughout. Projections count local + remote passes through the sidebar row builders, including shortcut resolution.

| Action | Callbacks | Scans / visits | Projections | Sidebar renders | Side panel renders | Pane renders | Terminal paints |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Hidden status | 1/1/1 | 1/2 → 0/0 | 4+0 → 2+0 | 2 → 1 | 2 → 0 | 4 → 0 | 4 → 0 |
| Switch away from split | 4/4/4 → 4–5 each | 4/4 → 1/1 | 12+0 → 12–14+0 | 6 → 6–7 | 6 → 5–6 | 7 → 6–7 | 7 → 6–7 |
| Switch back to split | 4–5 each → 4–6 each | 4–5/8–10 → 1/2 | 10–12+0 → 10–14+0 | 5–6 → 5–7 | 5–6 → 4–5 | 10–12 → 8–12 | 10–12 → 8–12 |
| Six title changes | 2/2/2 | 2/4 → 0/0 | 4+0 | 2 | 0 | 7 | 7 |
| Hidden checkout | 2/2/2 | 2/4 → 0/0 | 4+0 | 2 | 2 → 0 | 4 → 0 | 2 → 0 |
| Visible unread | 2/2/2 | 2/4 → 0/0 | 4+0 | 2 | 2 → 0 | 4 → 2 | 2 → 1 |
| Local status beside remote | 2/3/3 | 1/1 → 0/0 | 2+2 → 2+0 | 2 → 1 | 2 → 0 | 2 → 1 | 2 → 1 |
| Shared sidebar settings | 2/3/3 | 1/1 → 0/0 | 2+2 | 2 | 2 → 0 | 2 → 0 | 2 → 0 |
| Remote host status | 0/0/0 | 0/0 | 2+2 | 2 | 2 → 1 | 2 → 1 | 2 → 1 |
| Unrelated status during gated mission attachment | 1/1/1 | 1/3 → 0/0 | 2+0 | 1 | 0 | 0 | 0 |

The fixed 1440 × 900 fixture sends an OSC 7501 Working status from a hidden tab. The parent painted **each** visible terminal twice. The candidate updates the sidebar once and reuses both panes. Switching tabs checks the selected row and the final contents of each newly visible terminal. The title test feeds six OSC 2 changes in 60 ms of simulated time and advances the clock another 150 ms. The owner still paints seven times, including the trailing title update to `burst-5`. Its sibling and the side panel stay idle.

Two windows show the same split, with one terminal owner and one secondary view. Applying a cached checkout for a hidden tab displays `hidden-branch` in both sidebars. Marking the visible agent unread updates just its two pane cards and paints its terminal once. A subsequent Working / Idle / Working burst clears the unread indicator and preserves both focus targets. Replacement of the owner's mirror and a same-daemon reconnect check attachment identity separately. The mission test holds a slot's bridge attachment, changes an unrelated status, checks the slot's own unread update and then releases the attachment.

The local and remote pair uses a test host. The remote sidebar observer still runs once on a local status change but does no projection or rendering. Disabling Active updates both sidebars. A Working event from the host bypasses the local store and paints only the remote terminal. Both sidebars still render on host pushes to refresh computer controls. GPUI also visits uncached ancestors on child updates, including one shell render for hidden status, two for hidden checkout and one mission workspace render during the gated update. Paint counts come from the terminal paint callback, separate from layout and prepaint.

Separate regression checks change the displayed checkout with the pane info menu open. Its branch and the split panel’s Following label both update. The files view receives the changed context during render, which can cause one more side panel render on the next frame. Unrelated checkout changes before and after that settle leave both panes and the panel idle. The mission info test also verifies removal of a worktree row while open. On Roles, an open update popover follows the working count and an open view switcher drops a disabled view. Disabling the selected remote view updates the header and rows to Projects without rendering panes. Overflowing the daemon event buffer verifies recovery of status, checkout and a missing terminal attachment from a full refresh.

| Action | Parent ms, median [min–max] | Candidate ms, median [min–max] |
| --- | --- | --- |
| Hidden status | 5.679 [5.523–5.800] | 2.111 [1.943–2.142] |
| Switch away from split | 17.678 [17.261–17.777] | 18.992 [16.528–19.579] |
| Switch back to split | 13.453 [11.653–13.669] | 13.404 [11.319–15.282] |
| Six title changes | 11.081 [10.799–11.191] | 11.555 [11.281–11.795] |
| Hidden checkout | 2.832 [2.818–2.852] | 1.250 [1.212–1.330] |
| Visible unread | 2.898 [2.881–2.915] | 2.247 [2.200–2.343] |
| Local status beside remote | 3.346 [3.282–3.707] | 1.446 [1.339–1.476] |
| Shared sidebar settings | 3.395 [3.348–3.505] | 1.208 [1.173–1.280] |
| Remote host status | 3.405 [3.378–3.595] | 2.916 [2.844–3.033] |
| Unrelated status during gated mission attachment | 0.924 [0.918–0.954] | 1.021 [0.957–1.089] |

Wall time covers each test action through its settle or flush, including instrumentation and any daemon waits. The gated measurement covers the synchronous store update. The checkout measurement starts at cache application and excludes Git and RPC time. Tab switches varied with background refreshes. Median times increased for the switch away, titles and the gated update despite fewer scans. These local timings describe the fixtures only. The regression gates use work counts and final state.
