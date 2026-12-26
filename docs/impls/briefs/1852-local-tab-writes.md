# #1852 · 2B — Local tab writes and Files refresh

Astra trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1852-local-tab-writes` on `refactor/1852-local-tab-writes` from `origin/main` at `94a657c7`. Implement [#1852](https://github.com/yicheng47/runner/issues/1852) following the scope and verification table in the [reviewed spec](../../features/1850-architecture-consolidation.md).

Continue from phase 2A on main. Use the existing placement decisions and resolved keys. Verify the relevant call sites against this base. Separate a demonstrated behavior correction from a structural extraction. Keep existing saved layouts, interactions, daemon authority, GPUI entity boundaries and #1859 registration guarantees. Leave unrelated reload callers and new pane UX outside this PR.

Trace `reserve_update_pane` in `start_chat/launcher.rs`, `save_workspace_layout` in `front_page/actions.rs` and the local callers in `chat/layout.rs`, `chat/close.rs` and `panes/files_pane.rs`. Reuse `begin_peer_files_root_request` and the focus and epoch checks around `handle_peer_files_root_selected_inner`. Keep the async selection contract aligned with the Changes and Files callers.

The concurrent Phase 5 crew owns target-qualified event routing, watch lifetimes and root identity, including local probes in Changes. Keep the boundary at placement, persistence and the root-selection completion callback. The redraw crew owns terminal selection wakeups and window subject/viewed reports. Do not broaden layout writes into those responsibilities. Coordinate any necessary overlap through the operator before final integration. Preserve the removed session header count from #1864.

## Outcome

Users must be able to keep typing in an unrelated pane while the daemon processes a local layout operation. Extend the existing per-tab launch reservations across windows. Allow one write per local tab. Reject a conflicting structural action visibly. Coalesce navigator, filter and resize changes per field and apply them only to panes still valid after reconciliation.

- Move local layout saves, Files place_launch, both Files archive paths and their row refreshes off GPUI. Include move, split, resize, close, hide, restore and root selection. Report root-selection success through completion.
- Revalidate connection, source and placement before dispatch. Keep the prior layout and live or hidden bundles available in PeerFilesManager through commit, including during pruning. A failed write must leave the previous view usable and expose the failure.
- Reconcile committed rows by reservation, tab and connection generation after switching tabs. Refresh authoritative state on a current connection after reconnect or an ambiguous result. Retry only stale reads. A failed refresh never undoes or repeats a committed write. Require matching window, host, tab, pane and window-wide open_seq intent for focus.

## Validation

Hold each affected daemon reply in deterministic tests. Complete an unrelated foreground action first. Exercise a second window, switching to another tab and opening Files there, reconnect, double invocation, rapid metadata updates, stale file-link probes, failed writes with a hidden viewer, failed refresh after commit and closing mid-operation. Round-trip mixed and legacy slots with focused session alignment and prove companion projection still omits host-only Files leaves and protects the host layout.

Select affected cases from WS-PANE-02/03/07/08, WS-FILES-13 and WS-CHANGES-13. Verify split, move, resize, maximize, hide, restore, root selection, file-link preview, narrow fallback and close with a live adjacent terminal. Check PTY geometry, focus, document state, multi-window behavior and responsiveness. Use REMOTE-WS-01 on the same-Mac two-host fixture if mixed or host-only projection changes.

## Delivery

Jason authorized astra-trio to implement, commit, push its branch and open a non-draft PR against main. Include `Fixes #1852` and `Refs #1850`. Follow AGENTS.md. Fold this brief into the implementation history. Use the worktree's own target. Document contract changes, any observable corrections and how to revert this phase independently. Keep the guide translations current if affected.

Coder owns implementation, scoped crate tests including runner-app, workspace Clippy, formatting, diff checks, PR and CI. Follow the 20-run nextest rule for real background work and flaky fixes. Reviewer independently reviews the full diff, names the required live checks, and verifies and signs off the final published head. QA alone runs the reviewed candidate through computer use with script/qa-lock and isolated dev data. Record selected results, evidence, corrected attempts and missing platform coverage in `docs/tests/runs/1852-local-tab-writes-mac.md`. Follow repository runtime rules.

Resolve failures through correction, review and retest. Keep all applicable labels, including needs-live-test for required checks that have not passed. Report PR, reviewed commit, tests, live coverage and gaps, and CI outcomes through Runner to the linked chat. Drive both required CI platforms green. Leave merge to the operator. Do not launch additional missions.
