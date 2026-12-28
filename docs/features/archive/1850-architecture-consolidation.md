# Runner architecture consolidation

[Tracking issue #1850](https://github.com/yicheng47/runner/issues/1850) · Revision 2 · [Source baseline 6eaa952a](https://github.com/yicheng47/runner/tree/6eaa952af2e8f25c4212245408392755978a0760)

## Motivation

A user opening Files while typing in another pane should keep control of the keyboard. A remote operator whose command times out should know whether it could have changed the host. A second window closing a checkout should leave the first window's updates intact. These properties depend on who owns each operation and how it ends.

The [week's changes](https://github.com/yicheng47/runner/compare/a056b1f6...6eaa952a) introduced new paths for all three. The source review also found different inputs to All Hosts click and shortcut handling. These are observations from code inspection. Establish a controlled baseline for each suspected failure before fixing it. Do not infer a speedup from file sizes or a passing test count.

## Scope and ownership

Preserve the workspace's six crates, the app and CLI as clients of `runnerd`, daemon authority over persistence and process state, and the terminal model and mirror boundary. Keep the existing public CLI, saved layouts, legacy peer compatibility, and user interactions unless a verified defect requires a specific correction.

| Decision | Owner | What crosses the boundary |
| --- | --- | --- |
| Where a Files pane should open | Pure placement logic in `runner-app`, using `runner-core::pane_layout` for tree operations | A resolved destination, current layout and geometry produce a placement decision. GPUI owns view instances, focus and application of an accepted result. |
| Whether a remote mutation may still be sent | The existing daemon route owner | One absolute deadline and an explicit result. Clients format the outcome and never retry an uncertain mutation automatically. |
| Which rows are actionable | Sidebar projection for the current window and host scope | Ordered visible row keys and activation targets, including pane focus and status precedence. |
| Who holds a file subscription | The app tracks successful acquisitions on a connection. The daemon owns physical watches. | Target and root identity, registration lifetime and ordered updates. Views retain their own visibility and refresh policies. |
| What a shell needs to start | Shell preparation in the daemon | Shell and agent preparation produce shared process inputs. Only agent preparation consults conversation policy. |

No new general state framework, pane extension runtime, transport, database migration or visual redesign. Product choices for [#1844](https://github.com/yicheng47/runner/issues/1844), [#1845](https://github.com/yicheng47/runner/issues/1845) and [#1848](https://github.com/yicheng47/runner/issues/1848) stay in those issues. Remote Files delivery stays with [#1839](https://github.com/yicheng47/runner/issues/1839) followed by [#1840](https://github.com/yicheng47/runner/issues/1840).

## Implementation phases

The numbers give the recommended sequence. Phase 3 consumes the evidence from 1A and phase 5 consumes the evidence from 1B. The other phases can land independently. Use separate changes for behavior fixes and structural extractions, each with its own regression evidence. Recheck the affected paths against the phase's actual base before starting. If intervening work already solves a problem, record the covering test and avoid a second implementation.

### 1. Verify two correctness risks independently · [#1851](https://github.com/yicheng47/runner/issues/1851)

**1A. Remote request expiry.** Follow a tab rename from [admission](../../../crates/runner-daemon/src/remote/client/route.rs#L701) to [queueing](../../../crates/runner-daemon/src/remote/client/route.rs#L2657), [frame selection](../../../crates/runner-daemon/src/remote/client/route.rs#L2776) and [expiry](../../../crates/runner-daemon/src/remote/client/route.rs#L3078). Ordinary requests can outlive their pending reply in the outgoing queue. They can also enter `Records` with zero bytes sent while credit is exhausted.

Calculate one absolute deadline before waiting for channel capacity. Bound the reservation and carry that deadline through the command queue, `pending_wake_commands` and [session admission](../../../crates/runner-daemon/src/remote/client/route.rs#L3224). Never restart the budget on admission. Reject expired requests and requests with closed reply receivers before admission and again before first dispatch, even if the expiry timer has yet to run.

Keep the request guarded in the route queue until [can_emit_data_frame](../../../crates/runner-core/src/companion/channel/records.rs#L60) permits the first data record. Recheck at that point. [Encrypting that first record](../../../crates/runner-core/src/companion/channel/records.rs#L94) advances the transport nonce. From then on, preserve framing, finish any remaining records while connected and treat a missing reply as uncertain. Never replay on reconnect. Expose provably unsent expiry and possible dispatch as distinct, testable route outcomes in 1A. Phase 3 carries them to the CLI.

Use a controlled clock. Hold the command before admission, exhaust credit or the in-flight limit, and separately pace earlier frames ahead of it. Keep each [writer send](../../../crates/runner-daemon/src/remote/client/route.rs#L265) below 10 seconds and answer pings during the [request budget](../../../crates/runner-core/src/protocol/socket.rs#L31) so the 15-second idle timeout cannot mask the bug. Release capacity after expiry and inspect decoded host actions, caller outcome and byte counts. Require zero host effects from requests that expired before dispatch, one result per caller, and ordered neighbors. Separately expire after the first record of a multi-record send and drop a reply after the host acts. Verify framing and no replay in both cases.

**1B. Failed watch acquisition.** [Changes](../../../crates/runner-app/src/surfaces/changes/root.rs#L624) can mark a root watched before registration succeeds. [Files](../../../crates/runner-app/src/surfaces/files/panel_view/watch.rs#L114), [the viewer](../../../crates/runner-app/src/surfaces/files/open_file/watch.rs#L504), [badges](../../../crates/runner-app/src/surfaces/files/badges.rs#L437) and [dirty tracking](../../../crates/runner-app/src/surfaces/files/dirty.rs#L552) also combine registration with a fallible status read. [The daemon](../../../crates/runner-daemon/src/files/mod.rs#L869) counts by connection and root. For each consumer B, register A, fail B's preparation on the same connection and root, then hide or release B. A must still receive a real edit. Releasing A then removes the final registration.

Give all five consumers one small registration helper beside [FilesHub](../../../crates/runner-app/src/surfaces/files/hub.rs). Share the [ClientHost connection pin](../../../crates/runner-app/src/bootstrap.rs#L10) used by [the worktree scheduler](../../../crates/runner-app/src/app_store/worktrees.rs#L642). Keep demand, in-flight registration and acquired ownership distinct. Only `files_watch` success acquires ownership. Failed status reads retain that ownership and the opening snapshot fallback. Never issue a compensating unwatch on error. A timeout can occur [after subscription](../../../crates/runner-daemon/src/daemon/server.rs#L1188). Avoid automatic retry loops. Test that [disconnect cleanup](../../../crates/runner-daemon/src/daemon/server.rs#L1390) reaps any unconfirmed count.

Keep the pinned client, generation and release state alive outside the view until registration finishes. [View release](../../../crates/runner-app/src/surfaces/changes/mod.rs#L288) must work even if a weak update can never run. Hide, drop or change root mid-flight, then deliver success or failure. Release each confirmed acquisition exactly once on its original, still-current connection. On replacement, discard stale ownership without decrementing the new connection. Reconcile remaining demand once, including when the generation changes before the reconnect event. Test that ordering against the [scheduler precedent](../../../crates/runner-app/src/app_store/worktrees.rs#L1205).

Land the two investigations separately. If a failure cannot occur, record the preventing invariant and a discriminating test. Keep broader lifecycle work in phases 3 and 5.

### 2. Files placement and foreground responsiveness · [#1852](https://github.com/yicheng47/runner/issues/1852)

**2A. Placement and path resolution.** Start with [open](../../../crates/runner-app/src/surfaces/panes/files_pane.rs#L1495) and [placement](../../../crates/runner-app/src/surfaces/panes/files_pane.rs#L1885). Extract a pure decision for reuse, restore, empty leaf, split or fallback tab. Keep presentation separate and preserve GPUI entity boundaries. Resolve [canonical paths](../../../crates/runner-core/src/app_paths.rs#L368) off the foreground thread. Pass resolved keys through [completion](../../../crates/runner-app/src/surfaces/panes/files_pane.rs#L1758), comparisons and hidden bundle lookup. Preserve one viewer per tab and checkout, remembered sibling and ratio, filter, document state and navigator.

**2B. Local writes and refresh.** In a separate PR, extend [per-tab launch reservations](../../../crates/runner-app/src/surfaces/start_chat/launcher.rs#L4978) across all local [layout saves](../../../crates/runner-app/src/surfaces/front_page/actions.rs#L530), including [move, split and resize](../../../crates/runner-app/src/surfaces/chat/layout.rs#L75), [pane close](../../../crates/runner-app/src/surfaces/chat/close.rs#L241), Files hide, restore and [root selection](../../../crates/runner-app/src/surfaces/panes/files_pane.rs#L3110). Move those calls, Files `place_launch`, both Files archive paths and [row refresh](../../../crates/runner-app/src/app_store.rs#L1651) off GPUI. Return root-selection success through completion. Keep unrelated reload callers out of scope.

Allow one write per local tab across windows. Reject a conflicting structural action while reserved. Coalesce navigator, filter and resize changes to the latest value per field and apply only to still-valid panes after reconciliation. Revalidate source, placement and connection before dispatch. Retain the previous layout and live or hidden bundles in `PeerFilesManager` until commit, protecting staged state from pruning during refresh. A rejected write leaves the previous view usable and surfaces the failure.

Reconcile committed rows by tab reservation and connection generation even after switching tabs. On reconnect or an ambiguous result, refresh authoritative state on the current connection. Retry stale reads only. A committed write followed by a failed refresh stays committed. Only apply focus if the window, host, tab, pane and window-wide `open_seq` intent still match.

Hold each affected daemon reply and complete an unrelated foreground interaction before releasing it. Test a second window, switching from A to B and opening Files there, reconnect, double invocation, rapid metadata changes, stale link probes, rejected saves, failed refresh and closing during a pending operation. Round-trip legacy and mixed layouts with aligned slots. The companion projection still omits host-only Files leaves and protects the host layout from stale replacement.

### 3. Remote dispatch and typed outcomes · [#1853](https://github.com/yicheng47/runner/issues/1853)

Keep one event loop and one ordered writer. Extract repeated offline command handling from [the route state machine](../../../crates/runner-daemon/src/remote/client/route.rs#L3752) with explicit cases for local follow/detach, commands eligible to wait, and requests requiring immediate refusal. Then isolate deadline and reply bookkeeping from route selection and connection transitions. Preserve per-route feature checks, wake generations, handoff delays for outstanding writes, bounded queues, upload cancellation, terminal control and focused/hidden priorities.

| Evidence | Required behavior |
| --- | --- |
| Refusal or expiry provably before dispatch | Report that no write was sent. No host effect after the queue drains. |
| Host acknowledged the operation or rejected it before any mutation | Preserve the typed result. Unsupported requests and proven validation refusals are definitive. |
| Host returned a failure after a possible partial change | A [combined archive](../../../crates/runner-daemon/src/companion/actions.rs#L900) with `with_missions` and `ErrorCode::Failed` can leave changes behind. Preserve partial IDs when known and offer inspection of both chats and missions, including for legacy peers. |
| Dispatch possible and reply lost, malformed or late | Report uncertainty and a safe inspection command. A late reply cannot complete another request. |
| Write acknowledged but confirmation read failed | Distinguish an acknowledged change from a failed verification. Never repeat the write. |

Carry the host error code, dispatch outcome, worktree and version details from [route completion](../../../crates/runner-daemon/src/remote/client/route.rs#L6395) through [remote_request](../../../crates/runner-core/src/protocol/api.rs#L43), [daemon conversion](../../../crates/runner-daemon/src/error.rs#L196) and [serialization](../../../crates/runner-daemon/src/error.rs#L135) into the [CLI](../../../crates/runner-cli/src/client.rs#L494). Test that round trip. The local CLI-to-daemon call can independently lose a reply. Use [call_checked](../../../crates/runner-core/src/protocol/socket.rs#L962) for mutations, following [checked writes](../../../crates/runner-cli/src/client.rs#L510). A local pre-dispatch failure proves nothing was sent. A disconnect, timeout or malformed reply after local submission leaves the host result uncertain without further evidence.

Classify before formatting in both session and mission commands. Keep safe allowlisted diagnostics, existing exit codes, successful JSON and conservative handling of missing fields on old peers. Vary display copy, feature sets and loss on either connection. Cover sleep and wake, concurrent reads, session and mission start, add-role, link and archive. Coordinate with [#1806](https://github.com/yicheng47/runner/issues/1806) and [#1808](https://github.com/yicheng47/runner/issues/1808) without adding verbs.

### 4. Sidebar projections · [#1854](https://github.com/yicheng47/runner/issues/1854)

Compare [shortcut construction](../../../crates/runner-app/src/surfaces/sidebar/all_hosts.rs#L1103) with [rendering](../../../crates/runner-app/src/surfaces/sidebar/all_hosts.rs#L1216). Start with an active remote split with two idle sessions, the second focused, and no higher-priority target. Capture the destination of clicking the row and invoking its number, then repeat during archive with an active status filter. Correct any mismatch before broader extraction.

Capture a plain snapshot of the active computer, layouts, archive flags and project paths in `NativeRoot` before [updating the sidebar](../../../crates/runner-app/src/surfaces/sidebar/activation.rs#L175). Never read the already borrowed root through the sidebar inside that update. Use the same focus, live titles, filters and collapse state for clicks and shortcuts.

For expanded All Hosts, derive number indexes and click targets from [the projection being painted](../../../crates/runner-app/src/surfaces/sidebar/view.rs#L216). Remove the duplicate [pre-render walk](../../../crates/runner-app/src/surfaces/app_shell/sidebar.rs#L449) there. On [shortcut activation](../../../crates/runner-app/src/surfaces/app_shell/actions.rs#L367), collapse or view change before paint, run the same builder on current inputs even when hidden. Check one projection per expanded paint, no reentrant entity access and identical host-qualified row keys, order and destinations.

Keep attention precedence, linked group order, pins, empty sections and unavailable hosts. Reuse the sidebar index for common facts in Active and Projects while preserving their grouping. Measure construction counts, row walks and scans at 10, 100 and 1,000 rows. Avoid a global cache or changes to GPUI notification scope without evidence.

### 5. File subscriptions and target identity · [#1855](https://github.com/yicheng47/runner/issues/1855)

Build on 1B's pinned registrations. Limit this phase to watch lifetimes, root identity and target-qualified `FilesEvent` routing. Keep distinct subscriptions where visibility differs. Preserve the scheduler's per-volume admission, daemon watch sharing, watch IDs and flush order. A lagged stream refreshes state without another registration. Reconnect restores current demand once. Stale events and late initial status must never supersede a newer snapshot.

Identify a logical root by `(target, backend root key)`. Connection generation scopes a registration only. Keep a requested subfolder separate from the watch root and Git checkout top. Move local existence checks in [Changes](../../../crates/runner-app/src/surfaces/changes/root.rs#L633) and [badge normalization](../../../crates/runner-app/src/surfaces/files/badges.rs#L521) off GPUI. Treat non-local keys as opaque. A background probe must never wake a stopped WSL distribution.

Use identical path strings on the local target and a fake second target solely to prove registration and event isolation. On the local service verify balanced final release, no duplicate status pass per flush, root replacement and fairness during slow worktree lookups. Leave file RPCs, a general file-service interface and the remote push versus polling decision to #1839. Keep existing WSL behavior until #1840.

### 6. Shell lifecycle · [#795](https://github.com/yicheng47/runner/issues/795)

The existing issue predates the crate rename. Trace [shell start](../../../crates/runner-daemon/src/ops/session.rs#L2338), [direct spawn](../../../crates/runner-daemon/src/session/manager/direct_spawn.rs#L63), [resume](../../../crates/runner-daemon/src/session/manager/resume.rs#L362), [adapter selection](../../../crates/runner-daemon/src/runtimes/mod.rs#L1098) and [unknown runtime lookup](../../../crates/runner-daemon/src/runtimes/mod.rs#L1118). Preserve explicit role-backed shell chats and mission slots on the role path, including the [direct](../../../crates/runner-daemon/src/session/manager/tests/mod.rs#L553) and [crew](../../../crates/runner-daemon/src/session/manager/tests/mod.rs#L718) fixtures. An unknown key must retain existing fallback behavior and never identify a terminal.

Give terminal shells explicit process inputs on start and restore. Identify a saved terminal by a direct, non-mission row with no role and `agent_runtime = "shell"`. Preserve `agent_command`, `launch_definition` and the existing row format. Bypass synthetic roles, runtime adapters and agent model, prompt, permission, trust and conversation preparation for these terminals. Replace [synthetic ID detection](../../../crates/runner-daemon/src/session/manager/shell.rs#L6) with explicit terminal preparation. Preserve [terminal-only OSC 7 integration](../../../crates/runner-daemon/src/session/manager/tests/runtime_direct.rs#L127), [login arguments](../../../crates/runner-daemon/src/session/manager/tests/runtime_direct.rs#L18), environment and the [cwd fallback](../../../crates/runner-daemon/src/session/manager/resume.rs#L591) and notice.

Keep one manager, PTY runtime, ordered writer and generation-aware exit path. Retain `ResumeClaim`, `LaunchResumePermit` and worktree gating. Limit state changes to removing dependencies on agent-only guards and no-ops. Prove a terminal launch and restore skip conversation policy, and agent chat and mission launch, resume, hooks and completion remain intact.

## Verification and delivery

Use the [live regression suite](../../tests/regression/README.md) to select the cases affected by each change. These are starting cases and additional checks for the risks above. Use the same-Mac two-host fixture for remote access. Record the actual candidate, selected cases, outcomes, evidence and missing platform coverage in the phase issue's test record. This spec records static analysis. Execution evidence belongs with each change.

| Phase | Live checks and reason |
| --- | --- |
| 1A | Exercise a remote mutation with a dropped reply and inspect the host once. The deterministic test proves the unsent case. Observe reconnect in REMOTE-TERM-05 when the shared route changes. |
| 1B | WS-FILES-02 plus editing a checkout after closing a second view of it. Confirm the survivor keeps receiving updates. Use WS-CHANGES-05 for cross-window Viewed state and daemon restart when affected. |
| 2 | WS-PANE-02/03/07/08, WS-FILES-13 and WS-CHANGES-13 as affected. Verify focus, PTY sizing, narrow fallback and viewer state. Include REMOTE-WS-01 if mixed or host-only projection changes. |
| 3 | REMOTE-TERM-09/12/14 and the remote CLI actions above as affected. Verify control, hidden output, paste and reconnect ordering. Select affected REMOTE-TERM-13 cases if sleep or wake draining changes. Record unavailable hardware coverage. |
| 4 | WS-ACTIVE-05 and REMOTE-TERM-15 plus the All Hosts split and filtering example above. Compare the host, tab and session selected by each action. |
| 5 | WS-FILES-02, WS-CHANGES-05/11 and a multi-window navigator switch. Exercise stopped and explicitly woken WSL on Windows when those paths change. |
| 6 | WS-SHELL-01/02/04/05 and bounded chat and mission resume. Verify shell exit, restoration and fallback independently of agent status. |

Run scoped crate tests, workspace Clippy for app changes, formatting and applicable CI. Follow the repository's 20-run nextest rule for tests involving real background work or flake fixes. For performance claims report before/after work counts and same-machine measurements. Keep deterministic assertions in CI. Follow the repository's broader validation rules if a change grows into a major rewrite.

Update [architecture](../../arch/arch.md), [concurrency](../../arch/concurrency.md) and [process ownership](../../arch/process-model.md) where contracts change. Expected guide impact is limited to any observable corrections in [Chats and windows](../../guide/guides/chats-and-windows.md), [Remote access](../../guide/guides/remote-access.md) or [driving Runner](../../guide/guides/drive-runner-from-agents.md) and their Chinese counterparts. Regenerate the CLI reference if help changes.

Resolve blocking spec findings before implementation. Each implementation PR identifies its phase, what changed, how to revert it independently and what was verified. Close the parent after all six phases meet their criteria and the combined result preserves the cross-phase contracts.
