# #1852 · Phase 2A — Files placement and path resolution

Neon trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1852-files-placement` on `refactor/1852-files-placement`, from `origin/main` at `f09d2c1b`. Implement [#1852](https://github.com/yicheng47/runner/issues/1852) part 2A of the [reviewed design](../../features/1850-architecture-consolidation.md). Part 2B owns asynchronous daemon writes, layout reservations, rollback and refresh in a separate PR.

## Outcome

Make the Files placement decision independently testable and keep local path resolution off the GPUI foreground thread. Preserve current UI behavior and GPUI entity boundaries. Trace open_peer_files and apply_resolved_peer_files in `surfaces/panes/files_pane.rs`, including hidden and restored bundles, navigation and link previews. Work from the current code, including #1849's shortcuts.

- Separate the pure decision for reuse, restore, filling an empty leaf, split and fallback tab from GPUI application and presentation. Use existing PaneLayout transformations. Keep bundle ownership with PeerFilesManager and focus, geometry and entity handling with the window.
- Resolve keys and canonical comparisons on a background path. Carry resolved keys to placement, lookup and restore. Inspect indirect same_checkout_path calls too. Preserve symlink, missing path, checkout, platform and subfolder semantics. Keep stale completions from stealing focus. Avoid a second filesystem lookup during foreground completion.
- Preserve one viewer per tab and checkout, remembered sibling and ratio, filter, document and navigator state, mixed layout alignment and host-only projection. Leave file registration to #1851, new pane UX to #1844 and #1845, and unrelated cleanup out of this PR.

## Validation

- Table-test each choice including narrow fallback, moved siblings, passive tabs and repeated intent. Cover equivalent paths, hidden restore, stale links, tabs switched mid-resolution and legacy/mixed layout round trips. Demonstrate an unrelated foreground action completes while path resolution is held. Preserve existing tests and goldens.
- Run the relevant runner-app suite, workspace Clippy, formatting and affected guide checks. Reviewer checks which operations can still block on GPUI and verifies that placement preserves focus, tab membership and viewer identity.
- QA uses the affected portions of WS-PANE-02/03/07/08, WS-FILES-13 and WS-CHANGES-13. Exercise open, reuse, hide, restore, file-link preview and narrow fallback alongside an active terminal. Check focus, PTY geometry, viewer state and typing. Select REMOTE-WS-01 if the companion projection changes.

## Delivery

Jason authorized neon trio to implement, commit, push this branch and open a ready PR against `main`. Include `Refs #1852` and `Refs #1850`. Fold the local handoff into implementation history before pushing. Follow AGENTS.md, including the separate worktree target, test selection, 20-run nextest rule for tests with real background work and flaky fixes, and risk, review and live-test labels.

Coder owns the change, automated checks, PR and CI. Reviewer independently reviews the full candidate, names affected live checks, and verifies and signs off the published head. QA alone runs the development app under `script/qa-lock` on the reviewed candidate. Record selected results and evidence in `docs/tests/runs/1852-files-placement-mac.md`. Resolve failures through correction, review and retest. Explicitly identify any blocked coverage.

Drive CI green on both required platforms. Report the PR URL, reviewed commit, regression evidence, actual QA and CI results and any gaps to the linked chat through Runner. Leave the merge to the operator. Stay on this phase and do not launch additional missions.
