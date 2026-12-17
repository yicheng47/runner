# Keep remote actions intact during route upgrades

Part 2 of [#1736](https://github.com/yicheng47/runner/issues/1736) covers voluntary route changes in the desktop client’s `runnerd`. When a better route becomes available during a fork, finish the fork on the current healthy route, then try the better route.

## Motivation

[Part 1](1736-per-computer-routes.md) stopped an edit on computer B from waking A’s probes. A can still discover a better route on its own. For example, the host accepts a fork over Relay, then A’s scheduled LAN probe succeeds before the fork replies. The [route loop](../../crates/runner-daemon/src/remote/client/route.rs) protects terminal attachment and resume, but `SessionOutcome::Switched` fails every pending request. The caller sees a dropped request even if the host creates the fork. Retrying by hand could create a second chat.

The existing [two-computer test](../../crates/runner-daemon/src/remote/client/tests.rs) releases the fork before the scheduled probe. The regression for this change must hold it across the upgrade opportunity.

## Scope

**Wait for outstanding writes on the active route.** Keep one channel serving the workspace. Closing it before reattachment lets the host park the terminal streams for [resume](archive/1263-remote-route-hardening.md). A [fork can wait 150 seconds](../../crates/runner-core/src/protocol/socket.rs), while a [direct host](../../crates/runner-daemon/src/remote/direct_listener.rs) can close an unattended socket after 10 seconds idle and 5 seconds without a pong. If a probe comes due during a write, remember to run it when the write finishes. This trades a later upgrade and occasionally one extra dial for a reliable reply.

| Situation | Required behavior |
| --- | --- |
| A probe comes due during a write and the active route is still allowed | Keep the current route, generation and terminal ownership. Coalesce scheduled probes, network changes, route preferences, **Test & Save** and successful **Retry now** into one due check for this computer. Endpoint tests still return their own results promptly. |
| A write arrives during a probe or while a higher-priority dial from the initial race is still pending | Once the session accepts the write, discard the speculative connection or cancel its dial. Keep the upgrade due. Never park a successful candidate unread for the duration of a write. |
| The last protected write finishes | Deliver its reply or deadline error first. Recompute eligible targets and run any due check promptly, observing relay cooldown and the existing attach and resume guards. Leave future deadlines unchanged. |
| The preferred route changes or disappears while waiting | Use the latest effective order and endpoints. Recheck eligibility before switching. Drop obsolete work. Normal failed probes retain the existing backoff. |
| The active route fails, is disabled or ceases to be allowed | Immediately follow the existing loss, cancellation or failover path, even with writes pending. Preserve pause, sleep, account and pairing rules. Discard stale input and never replay an action. |

The one-call, one-reply guarantee applies to a voluntary upgrade while the original channel stays healthy and the reply arrives within the request deadline. After a genuine disconnect or timeout the host outcome may remain unknown.

### Which requests delay an upgrade

Use the existing session’s pending requests. Protection starts when `Session::request` successfully queues the message, before the host can accept it. It ends when the matching result, host error or original timeout removes the entry. A caller abandoning its reply does not cancel a write at the host. An unsuccessful enqueue adds no blocker.

- Protect [mission answers and posts](../../crates/runner-core/src/companion/messages.rs) and [actions](../../crates/runner-core/src/companion/actions.rs) that change host state, including `Fork`, `MarkViewed` and `RuntimeTaskStart`. Protect unclassified actions and opaque `Unknown` requests by default.
- Exempt the read actions `Role`, `Crew`, `Catalog`, `Folders`, `Usage` and `RuntimeTask`. Overview, feed, subscription and terminal traffic keep their existing handling. Preserve both attachment guards. Reads and typing must not keep a preferred route waiting indefinitely.
- Keep processing replies, input, terminal output, liveness, deadlines and policy changes throughout. Overlapping writes may postpone a voluntary switch until the last one settles. Never extend a request deadline or block the route loop waiting for a reply.

Keep this change in the client route logic and its tests. Preserve [per-computer isolation](https://github.com/yicheng47/runner/pull/1737), initial route order, the shared 500 ms head start, terminal resume order and generation checks. Wire messages, storage and UI controls stay unchanged. Cold directory lookup, initial overview sharing, title refreshes and desktop profiling remain separate work under #1736.

## Implementation phases

1. Reproduce the dropped fork on the current code using `DualFixture`, `ActionGate` and paused Tokio time. Use the host’s entry signal to prove acceptance and keep Relay responsive while time advances.
2. Classify pending writes at enqueue. Use the pending map as the source of truth. Guard both scheduled probes and completion of an existing higher-priority dial. Disable the higher-route timer branch while writes are pending so an expired deadline cannot spin the loop. Scope deferred work to this connected session.
3. On release, use the existing eligibility and switch paths. Preserve cancellation, timeout, error details and relay `Retry-After`. Document when an upgrade waits in the [English guide](../guide/guides/remote-access.md), [Chinese guide](../guide/zh-CN/guides/remote-access.md) and [remote control reference](../tech/remote-control.md).

## Verification

### Daemon tests

| Case | Evidence required |
| --- | --- |
| Hold an accepted fork on Relay across the 30-second LAN probe and trigger another upgrade on A | Generation stays fixed and terminal traffic continues. Release the fork. The caller receives the new session ID returned by the host exactly once. Assert one host call and one successful upgrade before the next backoff interval. |
| Let Relay win the initial race, then admit a write before the slower preferred dial finishes | Hold the write beyond the direct heartbeat window. No stale socket becomes active. A fresh eligible dial wins after release. Repeat with a scheduled probe already in flight. |
| Overlap two writes and finish them separately, including a host refusal and a timeout | No switch until both entries leave the pending map. Preserve each caller’s result or error, ignore late replies and release the due check after the last removal. Read-only traffic alone allows an upgrade. |
| Change priority, replace or disable the candidate, or encounter relay cooldown while waiting | No obsolete target wins, no early relay dial occurs and no unrelated computer wakes. With no due check, completing a write leaves the next deadline unchanged. |
| Drop or disable the active route during a held fork | Recover without waiting for the fork. The caller gets the existing failure once. After recovery the host count stays at one, old input is absent and fresh input arrives once. |

Use explicit gates and observed transitions for ordering. Run `cargo test --locked -p runner-daemon --lib remote::client::` including existing attachment, resume, isolation and sleep cases. Run 20 filtered nextest stress iterations for new or changed tests that wait on real background work.

### Live checks

Use the [same-Mac two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) and the following portions of the [remote regression suite](../tests/regression/remote.md). Record results in `docs/tests/runs/1736-safe-route-upgrades-mac.md`.

- **REMOTE-CHAT-04 and REMOTE-ROUTE-02** — Start on Relay after a saved preferred LAN address fails. Restore LAN reachability during backoff. Fork a test chat and use **Retry now** while Fork is pending. Verify the client opens the single new host chat and the route upgrades to LAN. Record the order of events. If the fork finishes too fast, report overlap as unobserved and use the gated test for exact ordering.
- **REMOTE-ROUTE-01 and REMOTE-TERM-14** — With a scrolled shell, switch Relay to LAN, then disable active LAN with Relay available. Briefly interrupt the isolated connection within the resume window. Check scrollback, control and selection across both transitions. Confirm fresh markers arrive once and input from a retired channel never appears after recovery.
