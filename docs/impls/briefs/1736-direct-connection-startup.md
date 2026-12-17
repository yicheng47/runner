# 1736 Part 3 — Open a saved direct connection without waiting for Runner relay

Jason approved the **neon trio** for this mission on 2026-12-17. It may commit, push `fix/1736-direct-connection-startup` and open a pull request against `main`. Jason handles the merge. Do not add agents.

## Starting point

Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1736-direct-connection-startup` on `fix/1736-direct-connection-startup`, based on `924e433d`. The first local commit holds the spec, its entry in `docs/features/README.md` and this brief. Fold it into the implementation. The branch has no upstream, so push with `git push -u origin fix/1736-direct-connection-startup`. The root checkout stays on `main`.

## Problem and outcome

Implement the [spec](../../features/1736-direct-connection-startup.md), the last P1 item of [#1736](https://github.com/yicheng47/runner/issues/1736). Opening a signed-in computer with no live route waits for the relay's computer list before the first LAN or Tailscale dial, for up to 15 seconds. The outcome is that a saved direct address is dialed at once, the list refreshes in the background, and Relay still takes over when the direct address fails. The spec decides behavior. There is no UI design because no screen changes.

## Read first

- `crates/runner-daemon/src/remote/client/mod.rs`: `route`, `follow`, `computers`, `computer`, `local_paired_computer`, `effective_dial_plan` and `start_reenabled_route`, which already starts a route from saved data.
- `crates/runner-daemon/src/remote/client/route.rs`: `run`, `connect`, `race_direct_and_optional_relay`, `wait_backoff` and the `ConnectOutcome::Failed` branch.
- `crates/runner-daemon/src/remote/client/tests.rs`: `DualFixture`, `before_list_gate` and `direct_probe_rpcs_do_not_wait_on_relay_list_account_hosts`.

## Where this can go wrong

- `computers()` also waits for the wake release and refuses while asleep. Skipping it on the new path must not skip those checks.
- `computers()` holds the `directory` lock for the whole list call. Nothing on the direct path may wait for that lock. `local_paired_computer` uses `try_lock` for this reason.
- A failed first dial drains every waiting request, follower and terminal with its error and marks the computer offline. Without the wait in the spec, a window that connects over Relay today would show an error when its direct address fails before the list arrives.
- Saved Relay ids are scoped to an origin and can be missing or outdated. A computer paired by link may never appear in this account's list, so a missing id must not delay its direct dial.
- The refresh updates live route handles. It must not cancel or replace one that has a direct address.

Keep the change in the client route code and its tests. Prefer the smallest mechanism that meets the spec, and reuse the existing list path for caching, rate limits and route updates. If waiting for the refresh needs plumbing outside `remote/client/`, stop and ask the operator first.

Another mission, `01MA1VC5PDYCWR2SA2PTJ2G43S`, is fixing the timeout in the LAN overlapping writes test on `fix/lan-overlapping-writes-timeout`. It may edit the same test file. Leave that test alone, and rebase only if GitHub reports a conflict or its change lands in code you touch.

## Validation and handoffs

1. **Coder** first shows the wait on unmodified code with a failing test. Then implement, and run the spec's daemon cases, the remote client suite, workspace Clippy and the format check. State the stress-loop count. Hand reviewer a frozen local commit range by SHA, unpushed.
2. **Reviewer** checks the candidate against the spec, particularly the cases above, request and route sharing, account changes during a refresh, and that a wait for the refresh always ends on cancel, sleep, shutoff or a route change. After a clean review, coder pushes, opens the PR and hands the same candidate to QA.
3. **QA** takes the shared QA lock and runs the spec's three live checks on the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). They are needed because the change decides when a remote window loads, falls back or reports offline. Only the private Client gets the holding tunnel. Mark the Tailscale repeat `Blocked` with the reason if it is unavailable. Record results in `docs/tests/runs/1736-direct-connection-startup-mac.md` and in the PR description.

Open the PR as a `fix(remote)` change with `Refs #1736`, because other items in that issue stay open. Label it `risk-medium`, or `risk-high` if the route loop changes broadly, and `needs-live-test` until every selected check passes. Fold review fixes into the commits they correct before the final push, so no `fixup!` commit reaches `main`. Return failures to coder, and review the fix again before QA reruns the affected checks. Report the final head, checks, evidence and any gaps through Runner.
