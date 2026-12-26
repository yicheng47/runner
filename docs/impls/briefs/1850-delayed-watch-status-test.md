# #1850 · Phase 5 validation — Delayed file status ordering

Astra trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1850-delayed-watch-status-test` on `fix/1850-delayed-watch-status-test` from `origin/main` at `ccbfcadb`. This is a separate validation PR for [#1850](https://github.com/yicheng47/runner/issues/1850).

## Evidence and scope

[Phase 5](https://github.com/yicheng47/runner/issues/1855) requires late initial status never to supersede a newer status. The existing `surfaces::files::tests::delayed_watched_status_baseline_never_overwrites_newer_status_in_files_view_and_viewer` failed twice on [Windows main at 8c40d470](https://github.com/yicheng47/runner/actions/runs/51956030465/job/160638729860) and twice on [Linux main at ccbfcadb](https://github.com/yicheng47/runner/actions/runs/51976558654/job/160703251031). Part B immediately sees the synthetic newer `marker_newer.txt` untracked, then sees the real `a.txt` modified after releasing the delayed reply. The source of the second update is unproven.

Trace `crates/runner-app/src/surfaces/files/tests.rs` around the harness's stop_real_watches, Part A to Part B transition and held reply delivery. Inspect the viewer's status sequence, event source, prior real watch notifications, registration completion and watch generation. Distinguish a stale response from a separate live event or test race using controlled evidence. Verify both directions of the test with a negative control if practical. Prefer a deterministic fixture change if the problem is confined to the test. Preserve both FileView and viewer assertions, rail handoff, real registration and meaningful late baseline delivery. Verify the delayed callback actually ran. Do not drop assertions, ignore legitimate events, add sleeps, or replace the stale-response assertion with a wait that can pass before the response arrives.

Exercise adjacent watch registration and status ordering tests. Preserve #1859 connection pin and release semantics. Stay out of placement and metadata writes in #1865 and the broader Phase 5 implementation. Coordinate if any proposed production change overlaps.

## Verification and delivery

First explain the failure using baseline evidence. Confirm the fix discriminates the cause and run at least 20 focused iterations with cargo nextest stress mode, plus relevant cargo tests, formatting, Clippy and CI. No test retries as a fix, fixed sleeps, weakened expectations, CI changes or unrelated refactors. If the cause is a product defect, report the evidence and scope before making production changes. Do not mask it in the test.

Jason authorized astra-trio for the refactor program. Coder owns this focused change, local validation, commits on this branch, push and a non-draft PR against main. Fold the brief into the change. Include `Refs #1850` and `Refs #1855`. Leave both issues open. Reviewer independently verifies the cause, strength of the tests and final published head. Test-only changes skip live QA per AGENTS.md. QA stays idle unless required and uses the shared app lock for any live checks. Follow label conventions and drive CI green. Report the PR, reviewed head, actual checks, failure and stress evidence and any gaps through Runner. Stop before merge and do not launch other missions.
