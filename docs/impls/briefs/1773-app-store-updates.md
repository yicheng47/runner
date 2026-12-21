# Limit AppStore work to changed views (#1773)

## Mission

Jason approved the `astra-trio` for #1773. Use the existing branch `refactor/1773-app-store-updates` at `b84931f0` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1773-app-store-updates` and its own Cargo target directory. This brief and the pending Slice 3 spec edits are intentional inputs. Preserve them.

Implement, review and run live QA. Leave the result uncommitted for Jason. This mission has no authorization to commit, push, open a PR, merge or edit issues. Hand off a frozen patch including all new files with a SHA-256 digest, verify the reviewed candidate before QA, and report the final digest, measurements, validation and remaining gaps through Runner. Keep #1770 open for the combined review.

## Scope

Implement [#1773](https://github.com/yicheng47/runner/issues/1773), the last part of [#1770](https://github.com/yicheng47/runner/issues/1770). Keep production changes in runner-app. Read AGENTS.md and docs/features/1770-gpui-responsiveness.md. Preserve existing UI, behavior, terminal ownership, daemon contracts, per-session terminal wakes, the #1771 launch flow, the #1772 sidebar index and worktree scheduler limits. Leave #1715 and general benchmark infrastructure out of scope. No new state framework or store rewrite.

## Evidence and approach

- Inspect StoreRevisions::reactions_since in app_store.rs and the notify_shell decision in surfaces/root/store.rs. Activity and worktree revisions can reach an entire window. The redraw fixture historically recorded two unrelated visible terminal paints on a hidden-tab status change. Measure again on the current parent.
- Inspect surfaces/root/init.rs and surfaces/mission_workspace/state.rs. Local observers check attachment readiness on store notifications. Track scans and sessions visited separately from callbacks. Do not miss mirror, control, session, layout, recovery or reconnect transitions.
- Inspect surfaces/sidebar/state.rs. A remote sidebar requests redraw after any local store update. Preserve shared view settings, appearance, host-driven updates, route changes and reconnect. Check app_store/worktrees.rs for checkout and canonical-path changes. Use the smallest revision guard, scoped notification or coalescing change supported by evidence.

## Verification

Use render_counts.rs and terminal/redraw_tests.rs. Before production edits, measure a reproducible baseline. Compare the same host, build profile and workload after the change. Separate observer calls, attachment scans, sidebar projections, actual renders, paints and local timings. Exercise an unrelated checkout update, title bursts, status and settings changes, two windows with split terminals, and a local window alongside a remote sidebar. Record affected views and final state. Require zero unnecessary scans and zero additional unaffected pane renders on settled unrelated changes. Cover lag recovery, reconnect, late attachment, focus and unread state. Record the reproducible measurements in the #1773 section of the spec, including timing variability and any remaining overhead. Tighten relevant existing budgets without weakening assertions or replacing them with timing gates.

Coder runs the targeted redraw tests, `cargo test --locked -p runner-app`, `make clippy` and `make fmt-check`. Follow the repo wait rules and use nextest stress for 20 iterations of tests that wait on real background work. Reviewer checks the frozen patch against Slice 3, including whether any missed notifications could leave views stale and whether the counters measure real work. Hand the exact reviewed candidate to QA after a clean review. Fixes go through review before affected checks rerun.

Only QA launches the development app. Use `script/qa-lock acquire --timeout 540`, the development app and the same-Mac two-host relay fixture under the full-smoke isolation and cleanup rules. Release the lock after cleanup. Check the affected parts of WS-WINDOW-01 for two real windows, split-session placement and focus, WS-SIDEBAR-02 for attention when another pane finishes, and REMOTE-WIN-02 for host updates and local isolation. Exercise titles, status, branch and settings updates, attachment and recovery. Preserve unrelated sessions, restore changed test settings and record candidate identity, evidence, failures, retries and platform gaps in docs/tests/runs/1773-app-store-updates-mac.md. Distinguish unrun cases from passes.
