# 1736 Part 2 — Keep remote actions intact during route upgrades

Jason authorized the neon trio (coder, reviewer and QA) to implement, review and live-test this slice. Leave the work uncommitted. No staging, commits, pushes, PRs, merges or GitHub edits are authorized.

Use the existing branch `fix/1736-safe-route-upgrades` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1736-safe-route-upgrades`, based on `77dfb87c`. The uncommitted spec, its Active entry in `docs/features/README.md` and this brief are intentional. Preserve them. Neon signed off on [the spec](../../features/1736-safe-route-upgrades.md) in Runner mission `01MA0WVWK4YYRKQ4MMV044DW8Y`. It governs acceptance for [#1736](https://github.com/yicheng47/runner/issues/1736) Part 2.

## Work

Start with `crates/runner-daemon/src/remote/client/{route,tests}.rs`. Reproduce the lost fork reply with an accepted write held across a voluntary Relay-to-LAN upgrade. Then protect pending writes while keeping the healthy connection responsive. Deliver the result once and promptly retry a due upgrade when eligible. Real disconnects and disabling the active route must still take effect immediately, without replaying actions or old input.

Cover both the initial race’s unfinished higher-priority dial and later probes. A write blocks only after successful enqueue. Discard stale candidates, keep the existing backoff position and relay cooldown, and recheck the current plan when a deferred probe becomes eligible even if a policy update has yet to run. Preserve attach and resume ordering, read-only traffic and Part 1 isolation. Update the English and Chinese guides and technical reference named in the spec. Leave cold startup, overview scans and broader refactoring for later work.

## Handoffs

1. Coder runs the spec’s daemon cases and remote-client suite. Include the original failure, the 20 filtered nextest stress iterations where required and the relevant formatting and lint results. Hand reviewer a frozen patch in a temporary directory with its SHA-256 and base revision. Include new files. Keep the candidate unchanged during review and QA.
2. Reviewer checks the patch against the signed spec, particularly pending request removal on each exit, stale candidates, cancellation, input generations and forced recovery. Send findings to coder. After clean review, coder hands the same identified candidate to QA.
3. QA takes the shared QA lock before building or launching the development app. Use the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). Run the spec’s portions of REMOTE-CHAT-04 and REMOTE-ROUTE-02 for Fork and Retry now, plus REMOTE-ROUTE-01 and REMOTE-TERM-14 for switching, forced recovery, scrollback and input. Record actual ordering, any unobserved overlap, evidence and retries in `docs/tests/runs/1736-safe-route-upgrades-mac.md`.

Return failures to coder for correction, review and targeted recheck. Report the final patch identity, checks, evidence and any unresolved gaps through Runner.
