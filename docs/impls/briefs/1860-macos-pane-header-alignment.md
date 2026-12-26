# #1860 — Align macOS window controls with the pane header

Neon trio works on `fix/1860-macos-pane-header-alignment` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1860-macos-pane-header-alignment`, from `origin/main` at `f09d2c1b`. Fix [#1860](https://github.com/yicheng47/runner/issues/1860) in a focused macOS UI PR. The report shows two side-by-side panes with the sidebar collapsed. The top-left traffic lights, sidebar toggle and back/forward buttons are lower than the grip, icon, title, status and actions in the first pane. Reproduce with owned test chats. Keep private user screenshots and content out of commits and GitHub.

## Intended geometry

Restore the alignment described in [the pane elevation design](../../features/archive/1647-pane-elevation.md) and `runner/desktop/specs/1647-pane-elevation.pen` at `29eded2` in the design repo. Preserve the 34 pt header and #1849's horizontal spacing. The current macOS row is centered at 30 pt times zoom, while the pane row is centered at (7 + 34/2) times zoom plus the one-device-pixel hairline. At 100% on Retina that is 30 versus 24.5 pt.

- Find the smallest fix that gives the native traffic lights and GPUI navigation the same center as the top pane controls. Prefer deriving the coordinate from shared geometry, including zoom and physical hairline, over a one-off offset. Keep platform behavior in the existing macOS implementation. Preserve horizontal positions, drag areas, target sizes, traffic-light actions and terminal geometry.
- Keep alignment stable through sidebar animation, route and tab switches, resize, zoom changes and fullscreen transitions. Inspect the distinct 44 pt mission header, Settings and other non-pane routes. Preserve their current layout. Leave Windows/Linux caption bars unchanged. Avoid unrelated sidebar activation, file placement or theme changes.

## Proof

- Add a regression to the existing window navigation coverage comparing actual control and pane centerlines directly, rather than checking each row against its own fixed value. Cover ordinary and increased zoom, single and split panes, collapse and expansion, and a non-pane route. Check display scale rounding. Retain existing bounds and hit-target assertions. Run relevant runner-app tests, workspace Clippy and formatting. Follow AGENTS.md on stress testing real background work.
- Reviewer checks native/GPUI coordinate agreement, route transitions, interaction and scope. QA alone runs the reviewed development build under `script/qa-lock`. The native traffic light code is stubbed in automated tests, so verify a real macOS window. Capture measured before/after evidence at 100% and increased zoom in the reported split, check single panes, toggle the sidebar, move between chat, shell, Files, mission and Settings, and verify drag, navigation and native controls on a disposable window. Check the affected WS-PANE-01 paths. Record results and gaps in `docs/tests/runs/1860-macos-pane-header-alignment-mac.md`.

## Delivery

Jason approved a separate Neon trio mission. Commit, push this branch and open a ready PR against `main` with `Fixes #1860` after clean independent review and QA. Fold the handoff into implementation history. Follow AGENTS.md for labels, sign-off of the published head and corrections. Drive required CI green. Report the PR, reviewed commit, measurements, scoped checks and any limitations to the linked chat through Runner. Stop before merge.
