# #1851 · Phase 1B — Balance shared file watches

Neon trio works in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1851-file-watch-registration` on `fix/1851-file-watch-registration`, based on `origin/main` at `6eaa952a`. Use this worktree's own target. Implement only [#1851](https://github.com/yicheng47/runner/issues/1851) part 1B in the approved [#1850](https://github.com/yicheng47/runner/issues/1850) design. The remote request fix and the full spec land separately. This change stands alone.

## Outcome

A view that fails to acquire a file watch must never release another view's registration. Prove the problem on this baseline with a controlled regression. A registers successfully. B fails during preparation on the same physical connection and root. Hide or drop B, edit a file and show that A still receives the edit. Releasing A removes its final count. If a suspected failure cannot occur, record the invariant and a discriminating test.

Use one small registration helper beside FilesHub for ChangesView, FilesView, UnifiedViewer, CheckoutBadges and DirtyTracker. Share ClientHost's ConnectionPin with the worktree scheduler. Preserve the daemon's counting, existing opening snapshots and per-consumer visibility and refresh policy. Keep wider event routing and target identity for #1855.

Separate desired roots, in-flight acquisition and confirmed ownership. Only successful files_watch acquires a count. Later status failure still requires release. A registration error never authorizes an unwatch. The daemon can subscribe before the caller times out. Avoid automatic retry loops and verify disconnect cleanup reaps unconfirmed counts.

Keep pending completion and cleanup alive beyond view release, including when a weak update cannot run. Pin the client and generation. Release confirmed counts once on the original, still-current connection. Discard superseded ownership without touching the replacement. Restore continuing demand once, even when the generation advances before the reconnect event.

## Validation

- Exercise each consumer and shared ownership. Include pending hide, drop and root switch, status failure, timeout after subscription, reconnect ordering, final release and a real file edit. Preserve worktree scheduler coverage. Use state-based waits. Run relevant runner-app and affected daemon tests, workspace Clippy and formatting.
- Reviewer checks GPUI release and async ownership, lag versus reconnect, watcher counts, status fallback and any user-facing guide changes.
- QA exercises WS-FILES-02 as affected plus a two-window checkout. Close the sibling view and edit again, then verify the survivor keeps updating. Check WS-CHANGES-05 for cross-window Viewed state and restart when affected. Use only owned fixtures and record outcomes in `docs/tests/runs/1851-file-watch-registration-mac.md`. Identify platform gaps.

## Delivery

Jason approved this crew to implement, commit, push its own branch and open a ready PR against `main`. Fold the handoff into implementation history before pushing. Use `Refs #1851` and `Refs #1850` because each PR delivers one independent part. The operator will track completion of both. Follow AGENTS.md, including risk and review labels. Stop before merging.

Coder owns the change, automated checks, PR and CI. Reviewer independently checks the full candidate, names live checks and signs off the published head. QA alone runs the development app under `script/qa-lock` on the reviewed candidate. Record scoped results and evidence. Send failures through correction, review and retest. Keep blocked cases explicit. Follow the 20-run rule for tests involving real background work or flake fixes. Coordinate heavy local checks with the other phase 1 crew.

Drive both platform checks green. Report the PR URL, reviewed commit, regression evidence, actual QA results, CI status and any concrete gaps through Runner. Do not start other missions or work on another phase.
