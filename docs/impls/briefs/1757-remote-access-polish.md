# #1757 — Remote access breadcrumb and connection map

## Starting point

- Issue: [#1757](https://github.com/yicheng47/runner/issues/1757).
- Branch `fix/1757-remote-access-polish`, worktree `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1757-remote-access-polish`, based on `origin/main` at `73711a41`. [PR #1756](https://github.com/yicheng47/runner/pull/1756) has merged since and edits the same guide pages and `docs/features/README.md`, so rebase onto `origin/main` before opening the PR.
- Spec: [1757-remote-access-polish](../../features/1757-remote-access-polish.md). It settles the behavior, sizes, tests and live checks, and wins over this brief.
- Design: `runner/desktop/specs/1757-remote-access-polish.pen` in `yeelinks_design`, open in Pen. Read it through Pencil MCP, without editing it. Boards `AkAzD`, `ybj6k` and `WOT5R`; build only the panels marked **Chosen** and the cases below them.

## Outcome

1. A paired computer's page starts with the breadcrumb **Remote access › Mac Studio**, the same control as on Roles and Crews, in place of the small gray back link.
2. When every device on the connection map is on one side, it draws this computer and the devices as one centered pair of columns, without an empty column and heading.
3. Relay is one more type of connection: a gray line with a cloud, not a box in the middle. A device's side depends only on who can open whom, so an idle computer keeps its place and names no route. Jason added this after the mission started (2026-12-17).

## Read first

- `render_computer_route_page` in `crates/runner-app/src/surfaces/remote_client/route_controls.rs`.
- `breadcrumb` in `crates/runner-app/src/surfaces/profile_page.rs`, and its use in `surfaces/roles/detail.rs`.
- `compute_topology_layout`, `TopologyLayout::headings` and the tests in `crates/runner-app/src/surfaces/settings/remote/topology.rs`.

## Boundaries

- Reuse the shared breadcrumb. Do not restyle it, and leave Settings → Agents alone.
- Replace the balanced, relay-only and direct-only layouts with the spec's one rule, and delete the code and strings only they used. The all-offline, empty and narrow layouts, the device list and `PeerLink::resolve` stay as they are.
- No changes outside `runner-app` and the docs the spec names.

## Validation and handoffs

- **Coder:** implement the spec with its tests, then run the `runner-app` tests, `make clippy`, `make fmt` and `python3 script/check-guide-translations.py`. The layout tests are pure logic and the page tests are ordinary view tests, so no repeat loop is needed unless a test waits on real background work. Hand the candidate to the reviewer.
- **Reviewer:** review the diff against the spec. Check that sides never depend on the route or connection state, that nothing of the Relay box is left behind, and that the back selector still covers only the clickable part.
- **QA:** after a clean review, run the spec's five live checks on that candidate under `script/qa-lock`. Record the run in `docs/tests/runs/1757-remote-access-polish-mac.md` and in the PR description, with a screenshot per check in both themes.

## Authorization

Jason approved the neon trio for this mission. The crew may commit, push this branch and open a pull request against `main` with `Fixes #1757`, labeled `frontend-only`, `risk-medium` and, until QA passes, `needs-live-test`. Jason merges.
