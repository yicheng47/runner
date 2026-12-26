# #1854 · Phase 4 — Sidebar clicks and numbered shortcuts

Neon trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1854-sidebar-projection` on `refactor/1854-sidebar-projection` from `origin/main` at `f09d2c1b`. Deliver [#1854](https://github.com/yicheng47/runner/issues/1854) using phase 4 and the verification table in the [reviewed design](../../features/1850-architecture-consolidation.md). This phase is independent of the file watch, placement and remote protocol work.

## Outcome

For a given window, the number shown beside a visible row must activate the same host, tab and session as clicking that row. Make the mismatch correction and broader extraction separately reviewable.

- Compare `all_hosts_shortcut_walk` and `render_all_hosts_view` on the current code. Reproduce the active remote idle split with the second pane focused and no attention override. Also check archiving with a status filter active. Capture actual destinations as well as row order. Record what the baseline does before correcting it.
- Supply the same real inputs to the projection for both paths. Capture active remote data before NativeRoot updates Sidebar. Ensure there is no nested read of an already borrowed GPUI entity. Preserve active focus, live titles, project paths, pending archive flags, filters and collapse.
- Build one expanded All Hosts projection per paint. Derive shortcut indexes before painting number hints. Eliminate the duplicate pre-render walk there. Use the same builder on current inputs if a shortcut, collapse or view switch occurs before repaint, including while hidden.
- Reuse the existing sidebar index for common membership, identity and activation facts in Active and Projects. Preserve distinct grouping, attention priority, linked order, pins, unavailable hosts, older peers and host-only Files handling. Preserve #1849's current shortcut scope. Leave role membership policy to #1848. Avoid a global cache, visual redesign or unrelated notification and keybinding changes.

## Validation

- Cover the two baseline cases, attention override, identical IDs on different hosts, reconnect, filtering, collapse, view changes before paint, linked missions, pins and unavailable hosts. Compare row IDs, displayed numbers and actual activation targets. Demonstrate one projection per expanded paint with no stale hints or reentrant root access. Record before and after construction counts, row walks and scans at 10, 100 and 1,000 rows. Use deterministic assertions.
- Run relevant runner-app tests, workspace Clippy, formatting and guide checks. If a correction changes observable behavior, update the affected English and Chinese guides together. Reviewer checks GPUI ownership, activation parity, scope, ordering and evidence.
- QA runs the affected macOS paths of WS-ACTIVE-05 and REMOTE-TERM-15 on the reviewed candidate. Use the same-Mac two-host relay fixture for remote checks. Compare clicks and number shortcuts on the same idle remote split and filtered rows, then after focus change and reconnect. Verify typing reaches the selected target, collapsed switching, palette focus and Active/Projects pin and role behavior. Identify concrete platform-specific risks if the diff introduces any. Distinguish actual platform coverage from general case applicability.

## Delivery

Jason authorized neon trio to implement, commit, push this branch and open a ready PR against `main`. Include `Fixes #1854` and `Refs #1850`. Fold the local handoff into implementation history before pushing. Follow AGENTS.md, including the separate worktree target, test selection, 20-run nextest rule for tests with real background work and flaky fixes, and risk, review and live-test labels.

Coder owns the change, automated checks, PR and CI. Reviewer independently reviews the full candidate, names affected live checks, and verifies and signs off the published head. QA alone runs the development app under `script/qa-lock` on the reviewed candidate. Record selected results and evidence in `docs/tests/runs/1854-sidebar-projection-mac.md`. Resolve failures through correction, review and retest. Explicitly identify any blocked coverage.

Drive CI green on both required platforms. Report the PR URL, reviewed commit, regression evidence, actual QA and CI results and any gaps to the linked chat through Runner. Leave the merge to the operator. Stay on this phase and do not launch additional missions.
