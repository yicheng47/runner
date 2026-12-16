# 1736 Part 1 — Isolate remote route changes per computer

Jason approved the astra-trio for this mission on 2026-12-16 and signed off the spec. Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/refactor-1736-per-computer-routes` on `refactor/1736-per-computer-routes`, the branch of draft PR [#1737](https://github.com/yicheng47/runner/pull/1737). The branch is based on `main` at `b57baab7`; its first commit `a2fd773c` holds the spec, and the commit after it holds this brief. The root checkout stays on `main`.

## Problem and outcome

All of a client's route tasks share one policy counter, `policy_epoch_tx`. Saving an endpoint or route order for computer B, or a successful **Retry now** on B, wakes every route. A connected route on A then cancels its probe, resets its backoff and probes immediately. A waiting route can wake early, and a successful probe can be thrown away if the counter moves during its recheck. In the reproduction this switched A from Relay to LAN while A held an accepted fork, and the caller got `Remote route dropped; request was not replayed.` The [spec](../../features/1736-per-computer-routes.md) gives each route handle its own counter, notifies only the affected computer for per-computer events and keeps account, network, sleep/wake and global route-order changes as they are. The spec wins on every detail, including its event table.

## Read first

- [The spec](../../features/1736-per-computer-routes.md), whole.
- `crates/runner-daemon/src/remote/client/mod.rs`: `Inner` (`policy_epoch_tx`, `routes`), `subscribe_policy_epoch`, the status observer in `Client::new`, `cached`, the endpoint-learning path that reads `endpoints_changed`, `computers` (the `relay_id_changed` loop), `set_computer_routes`, `set_computer_endpoint`, `retry_computer_route`, `higher_route_targets` and `reconcile_routes_after_account_change`. Those are every place that bumps the counter today.
- `crates/runner-daemon/src/remote/client/route.rs`: `Handle` (its `parked_tx` is the existing per-handle watch pattern), `spawn`, `run`, `wait_backoff`, the relay cooldown wait, the connected loop's policy arm and the probe recheck around `probe_recheck_gate`.
- `crates/runner-daemon/src/remote/client/directory.rs`: `learn_endpoints` and its `endpoints_changed` outcome.
- `crates/runner-daemon/src/remote/client/tests.rs`: `ActionGate` and `fork_calls`, `DualFixture`, the `probe_recheck_gate` tests, `failed_directory_save_propagates_error_and_restores_previous_policy` and `welcome_last_seen_at_persists_through_production_learn_path_without_bumping_policy_epoch`.

## Deliverables

1. Follow the spec's four phases in order. Write the failing two-computer test first and confirm it fails on the unchanged code before touching production code.
2. Each event in the spec's table advances exactly the counters it names. Remove the shared counter; global events notify every live handle through the registry.
3. Update the [English guide](../../guide/guides/remote-access.md), the [Chinese guide](../../guide/zh-CN/guides/remote-access.md) and the [remote control reference](../../tech/remote-control.md): an immediate probe after a policy change or **Retry now** applies to the computer that changed, while network and global route-order changes still reach every computer.

Non-goals, as the spec says: protecting pending requests during a legitimate switch on A (part 2), the cold direct connection that waits for the relay directory, the overview and workspace-scan performance items, and any change to wire messages, saved data, cold startup or UI controls. Keep the no-replay rule.

## Validation and handoffs

Automated: the spec's daemon-test table under `cargo test --locked -p runner-daemon --lib remote::client::`, then `cargo test -p runner-daemon`, workspace Clippy and fmt. Apply AGENTS.md's stress-loop rule to every new or changed test that waits on real background work and state the count in the handoff. Another mission (#987) is active on this machine, so run workspace-wide suites one at a time.

Live checks (qa, macOS development app, [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos)), each tied to the change:

- REMOTE-ROUTE-02, the spec's portion: with Relay active, **Test & Save** a reachable preferred LAN address, and separately restore a failed saved address and use **Retry now**. Both must still upgrade the selected computer promptly, because those saves and retries now notify only that computer's handle.
- REMOTE-ROUTE-01, the spec's portion: with a scrolled terminal open, disable the active route while another is available, restore default ordering and change global **Route order**. The route follows the effective order, scrollback survives and fresh input arrives once, because route-order changes moved off the shared counter.

The fixture has one target, so isolation between two targets is proved by the daemon tests, not live. The coder hands the candidate to the reviewer; the clean review goes to qa with any checks the review adds. qa records results with screenshot and daemon-log evidence in `docs/tests/runs/1736-per-computer-routes-mac.md`.

## Pull request

Extend PR #1737 rather than opening another: retitle it for the change, rewrite the description around the implementation, keep `Refs #1736` (part 1 does not finish the issue), replace `no-behavior-change` and `risk-low` with `risk-medium`, keep `core-review` if the workflow adds it, add `needs-live-test` until qa passes, and mark it ready for review once review is clean, qa has passed and CI is green. Fold this brief into the implementation commit.

## Authorization

The astra-trio (coder, reviewer, qa) may commit, rewrite and push this branch with `--force-with-lease`, and edit PR #1737 as above. Stop at the open PR; do not merge.
