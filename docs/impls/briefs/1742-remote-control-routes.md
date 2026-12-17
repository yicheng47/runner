# 1742 — Manage connection routes for a paired computer

Jason approved the **neon trio** for this mission on 2026-12-17. It may commit, push to `feat/1742-remote-control-routes` and update draft PR [#1749](https://github.com/yicheng47/runner/pull/1749): title, description, labels, and marking it ready once review, live checks and CI are clean. Jason handles the merge. Do not add agents.

## Starting point

Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1742-remote-control-routes` on `feat/1742-remote-control-routes`, which tracks the PR branch. It starts at `b2c030dc`, Jason's spec commit on top of `596a53d1`. Keep the spec commit as its own commit or fold it into the implementation; fold this brief into an implementation commit. The root checkout stays on `main`.

## Problem and outcome

Implement the [spec](../../features/1742-remote-control-routes.md) in full for [#1742](https://github.com/yicheng47/runner/issues/1742), part of #1736. Today Runner learns LAN and Tailscale addresses from `Welcome` and silently switches to them, the routes popover splits order from the route switches, and the last enabled route cannot be turned off. The outcome is one settings page per paired computer that shows the live route, orders and switches routes in one list, edits addresses only through a verified **Test & Save** or a reviewed pairing link, and lets the user turn off every outgoing route without unpairing (**Turned off**). The spec's decision to drop the last-route guard supersedes the issue text.

The spec decides behavior. The design is `runner/desktop/specs/1742-remote-control-routes.pen` at `f469ced` in `yeelinks_design` (checked out at `~/repos/yeelinks/yeelinks_design`; pull before reading, never edit it). Its frames decide layout, and the spec's **Design reference** table names the frame and node for each flow. If the design cannot be read in your runtime, ask the operator for exported frames rather than guessing the layout.

## Read first

- `crates/runner-daemon/src/remote/client/directory.rs`: `LearnedEndpoint`, `set_route_override` (holds the last-route guard), `set_manual_endpoint` and the `Welcome` update that writes `auto_learned` addresses.
- `crates/runner-daemon/src/remote/client/mod.rs`: `pair_link` and the pairing path that prefers `welcome.lan`/`welcome.tailscale` over the link; `set_computer_routes`, `set_computer_endpoint`, `test_computer_endpoint`, `cancel_computer_endpoint_test`, `retry_computer_route`.
- `crates/runner-daemon/src/remote/client/route.rs`: the per-computer route loop, fallback and the [safe-upgrade rules](../../features/1736-safe-route-upgrades.md).
- `crates/runner-core/src/remote/client.rs` (`ComputerRoutePolicy` already has `use_default`) and `remote/pairing_uri.rs` (`PairingLink::parse`).
- `crates/runner-app/src/surfaces/remote_client/route_controls.rs`: the popover being replaced, including its existing route drag.

## Points the spec implies

- `auto_learned` has no serde default, so older builds fail to read a directory without it. Keep the stored field so a downgrade still opens the directory, and stop acting on it.
- **Turned off** must survive a route being added later. An address added by **Add** or a link import on a turned-off computer stays off until the user enables it, so the stored policy must distinguish "every route off" from "the configured routes happen to be disabled". Whether Relay counts as configured must not depend on the current sign-in, or signing out could turn a computer off.
- **Reset to default** clears only the custom order (`use_default`) and keeps every switch.
- Importing a pairing link on a paired computer parses it with the shared parser, checks the full fingerprint, and applies all changed endpoints in one atomic save. It never pairs again, consumes the link or sends, stores or logs its secret. A new client-protocol request for this is expected and brings `core-review`.
- Only a successful test of the current edit may save an address. Late, cancelled and stale results never write.

## Deliverables and boundaries

Follow the spec's three implementation phases, as separate commits where each stands on its own. Update localized copy, the English and Chinese remote-access guides, `docs/tech/remote-control.md` and the outdated popover and auto-learning expectations in `docs/tests/regression/remote.md`, as the spec names. No host-side protocol, listener, pairing-window or global scheduling changes. Leave cold startup, overview scans and unrelated refactors alone.

When the implementation lands, re-label PR #1749 for what the diff does: drop `no-behavior-change`, replace `risk-low` with `risk-high` (stored-address semantics and cross-cutting route behavior), add `needs-live-test` until QA passes, keep any `core-review` the workflow adds, retitle it as a `feat(remote)` change and link the issue with `Fixes #1742` (keep `Refs #1736`).

## Validation and handoffs

1. **Coder** implements and runs the spec's automated cases with the remote-client daemon suite, `runner-app` tests for the page, and workspace clippy and format. New or changed tests that wait on the real route loop, timers or threads get a 20-run `cargo nextest run --stress-count 20 -E '<filter>'` loop; state the count. Hand the reviewer a frozen local commit range by SHA, unpushed.
2. **Reviewer** checks the candidate against the spec and design, particularly that no automatic path writes direct addresses, the turned-off state across wake, restart, priority changes and added routes, per-computer isolation, atomic link import with no secret leakage, stale test results, and downgrade-safe storage. After a clean review, coder pushes and hands the same candidate to QA.
3. **QA** takes the shared QA lock and runs the spec's three live desktop checks on the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos): the affected parts of REMOTE-PAIR-10, REMOTE-ROUTE-01 and REMOTE-ROUTE-02. Use a fixture forwarder for LAN reachability, as the #1736 run did. Mark a check `Blocked` with the reason if Tailscale is unavailable on the fixture, rather than substituting another route. Record results in `docs/tests/runs/1742-remote-control-routes-mac.md` and in the PR description, and remove `needs-live-test` only when every selected check passed.

Return failures to coder; the fix is reviewed again before QA reruns the affected checks. Report the final head, checks run, evidence and any gaps through Runner.
