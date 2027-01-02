# Runner ownership boundaries

[Tracking issue #1949](https://github.com/yicheng47/runner/issues/1949) · [Source baseline 1be9ae61](https://github.com/yicheng47/runner/tree/1be9ae61eb466ec751c3af27c3dda6130c818115) · Revision 2

## Motivation

Ask the CLI about a session whose host reports a status introduced in a later release. The session list excludes it from `--live`, yet the mission list counts it as running. Open a long local mission feed and post an ordinary message. The UI appends the new rows, then scans old events for statuses and old blocks for questions. These are source findings. Measure the work saved before drawing conclusions about latency.

## Scope

Keep the six crates, the app and CLI as daemon clients, the wire protocol, SQLite schema, saved layouts, public terminal API and existing UI behavior. Preserve the [previous consolidation’s ownership decisions](archive/1850-architecture-consolidation.md) for remote dispatch, Files placement, paired watches and shell lifecycle.

Only #1950 proposes changing user-visible output. Review that change separately from extraction. Characterize suspected existing defects on the baseline and give any confirmed behavior fix its own PR and regression test. Defer a conflicting extraction until its baseline is settled.

## Implementation phases

Start with CLI consistency and feed work. Each child can land independently. Coordinate changes to the mission workspace between #1951 and #1954, and to the current tab between #1952 and #1954. Keep existing view and task owners unless a separate design justifies a change.

### 1. Remote CLI interpretation · [#1950](https://github.com/yicheng47/runner/issues/1950)

[Session commands](../../crates/runner-cli/src/command/remote_session.rs) inspect the raw status. [Mission commands](../../crates/runner-cli/src/command/remote_mission.rs) call `.effective()`, turning an unrecognized member status into idle. Capture both results from the same serialized overview before extracting anything.

Consolidate only the `remote_request(Overview)` helpers into a CLI-local reader returning the overview, peer features and both local daemon flags. Keep `supports_remote_session_launch` and `supports_remote_mission_extensions` independent of each other and of peer features. Leave all `client.remote_overview` calls on their existing RPC, including post-write refreshes. Preserve catalog and project lookup, errors, request order, counts and retry behavior.

Interpret raw member status once and retain the adapters’ output vocabularies.

| Host member status | Session status and mission detail state | Mission list lifecycle | Mission show row | Live |
| --- | --- | --- | --- | --- |
| Starting, Idle, Working, NeedsYou | `starting`, `idle`, `working`, `needs_you` respectively | `running` | `running` | Yes |
| Stopped | `stopped` | `stopped` | `stopped` | No |
| Error | `error` | `error` | `crashed` | No |
| Unrecognized, e.g. `paused` | `unknown` | `unknown` | `unknown` | No |

A missing member session keeps its stopped fallback. Unknown members contribute only to the total. One working and one unknown member yield 1/2 live, `any_session_live=true` and `all_sessions_live=false`. Both flags are false for an empty roster. Keep the mission’s own state mapping in JSON, including the stopped fallback for an unrecognized mission state. Leave shared wire defaults and local behavior untouched.

In [human output](../../crates/runner-cli/src/output.rs), display a running mission as stopped only for a nonempty roster with zero live and zero unknown members, including all-error rosters. Identify explicit `unknown` values in list `session_statuses[*][1].lifecycle` or show `sessions[*].status`. Counts can be omitted. A running mission with just one unknown member stays running and shows 0/1 live in the list.

Test both renderers and JSON with empty, stopped, error, unknown, live + unknown, stopped + unknown and missing-member fixtures. Repeat show without stopped/crashed counts. Exercise `session list --live`, malformed overviews, daemon/peer version skew and mutation call counts. Check consumers that assume the counts exhaust the total. Document the change in [Remote access](../guide/guides/remote-access.md), [Operate paired remote nodes](../guide/guides/drive-runner-from-agents.md#operate-paired-remote-nodes) and the Chinese guides for [remote access](../guide/zh-CN/guides/remote-access.md) and [agent workflows](../guide/zh-CN/guides/drive-runner-from-agents.md). Run `make guide-cli` if help changes.

### 2. Mission feed projections · [#1951](https://github.com/yicheng47/runner/issues/1951)

Limit incremental work to **local, append-only events**. Move derived maps and their reset/update rules from [workspace state](../../crates/runner-app/src/surfaces/mission_workspace/state.rs) alongside the [feed model](../../crates/runner-app/src/surfaces/mission_workspace/feed_model.rs). GPUI retains list splices, scroll anchors, selection, Markdown and drafts.

| Input | Required work |
| --- | --- |
| Repeated local log ID | Ignore before changing the view or projections. |
| Local tail message or inbox receipt | Preserve grouping and visibility. Skip historical status and ask scans. Keep stop and reopen signals as tail dividers. |
| Local tail session status | Update only the sender. Parse activity and observation independently. Malformed or missing fields leave each prior valid value intact. |
| Question lifecycle, mission start, role join/removal, earlier insertion, replay, roster or snapshot replacement | Rebuild from the authoritative input. Keep the existing full calculation as the reference. |
| Remote page, push, reconnect or changed overview asks | Keep [remote merge](../../crates/runner-app/src/surfaces/remote_client/feed.rs) and [remote rebuild](../../crates/runner-app/src/surfaces/mission_workspace/remote.rs). Preserve host order, same-ID replacements, generic signals and trailing `PendingAsk` cards. |

On `prepare_mission`, clear both activity and observations before the first new event. Preserve synthetic `{start_id}:goal` keys for selection and Markdown retention without treating them as incoming log entries. Detect changed outcomes across the union of old and new question IDs, including removal on reopen and changes at the same key. Refresh affected cards, clear resolved choices and preserve unrelated drafts. A full list reset can already invalidate a card.

Extend [`assert_feed_projection`](../../crates/runner-app/src/surfaces/mission_workspace/tests.rs) to compare fresh batch results for ordered real IDs, blocks, row keys, statuses, observations, askers and resolutions after each operation. Exercise dismiss → reopen, switching missions with the same handle, an answer before older history arrives, edits to an existing remote ID and two groupable remote messages with a pending card at the tail. Both messages must group before the card.

Count historical events and blocks visited by status and ask calculations for one more local message, receipt and status at 100, 1,000 and 10,000 events. Expect zero for all three tail cases. Include a nonzero rebuild control and avoid elapsed-time thresholds.

### 3. Pane controls and drag targets · [#1952](https://github.com/yicheng47/runner/issues/1952)

Share split, maximize and close button construction and drop geometry only where [session panes](../../crates/runner-app/src/surfaces/panes/pane.rs) and [Files panes](../../crates/runner-app/src/surfaces/panes/files_pane.rs) agree. Each caller supplies capabilities and actions. Leave Stop/Resume, opacity, hover groups and visibility with the existing header while [#1947](https://github.com/yicheng47/runner/issues/1947) decides the design. If it lands first, characterize the approved behavior on the new base.

| Baseline difference | Preserve or verify before extraction |
| --- | --- |
| Session grip checks layout support and the remote mixed-tab lock. Files also checks local passivity. | Characterize both drag directions in a passive local mixed tab. Keep focus on the terminal or Files pane as appropriate. |
| Preview and commit take different paths. [Drop handling](../../crates/runner-app/src/surfaces/chat/layout.rs) checks the local active tab before `move_pane` uses the front-page layout. | Test through `apply_pane_drop` with different local and remote tab IDs. Record whether an unlocked remote drop commits. Keep locked mixed tabs protected. |
| Files can split the grip and buttons across columns. | Preserve `peer_leading` and `peer_trailing`, narrow and document-only modes, hover groups, element IDs, hit areas and platform insets. |

Keep terminal file drops, unsaved-file and shell-close prompts and focus restoration with their owners. Test self, canceled, invalid and valid drops. A valid move keeps pane identity, focus and scroll position. Changes to remote drop behavior or passive permissions require separate fixes.

### 4. Remote routes · [#1953](https://github.com/yicheng47/runner/issues/1953)

1. Extract pure policy around `required_feature_error`, worktree fields, `delays_route_upgrade` and connection choice. Test version combinations, pending writes and direct/relay races. Preserve the existing request and outgoing guards, offline queue policy and [reply handlers](../../crates/runner-daemon/src/remote/client/route/replies.rs) from #1851 and #1853.
2. Move one [client](../../crates/runner-daemon/src/remote/client/route.rs) command or inbound handler family at a time. Preserve each loop’s select bias, single writer, queue, absolute deadlines and task lifetime. Test stale generations, route upgrades and policy epochs here. Before a paste commit, drain accepted current-generation input into the outgoing FIFO. Preserve upload ordering, 256 KiB headroom for sibling traffic and the existing probe cancellation and rescheduling on upload and commit.
3. Separately isolate [host](../../crates/runner-daemon/src/remote/mod.rs) wake and reconnect handling around the existing [machine](../../crates/runner-daemon/src/remote/machine.rs). Test stale trust completions and receipts against identity generation, late direct accepts against binding cancellation and deadlines, and socket closures against the applied sleep generation. Keep effects in the current task.

Exercise full queues, delayed replies, cancellation and disconnect before and after dispatch. Expired or canceled writes before dispatch must never reach the host. Preserve uncertain outcomes after possible dispatch, with no automatic replay. Each pending request completes once. Verify typed input precedes a paste and an upgrade cannot interrupt a protected write.

### 5. UI state owners · [#1954](https://github.com/yicheng47/runner/issues/1954)

Begin with worktrees. Move fields with the transitions that validate or clear them, one domain per PR. Reuse existing owners and keep GPUI entities, subscriptions, notifications, focus handles, render trees, timers and task lifetimes stable.

| Owner | Boundary and check |
| --- | --- |
| [AppStore](../../crates/runner-app/src/app_store.rs) and [worktree scheduler](../../crates/runner-app/src/app_store/worktrees.rs) | Group desired keys, in-flight refreshes and watch state. Keep four jobs overall and one per storage domain. Test watch/unwatch connection generations separately from Checkout and AutoBase. Delay a checkout across removal and re-addition of the same key and a base lookup across a branch change. Inspect intermediate and final values including queued reruns. |
| AppStore remote devices | Preserve trust and status generations and the shared atomic handles for connection epoch, clear sequence and minimum revision. Exercise a delayed result across disconnect, clear and revoke. Keep persisted settings separate. |
| [NativeRoot](../../crates/runner-app/src/surfaces/root/mod.rs) | Limit changes to navigation within one window, such as tab landing, chat restore fallback and settings return route. Switch tab, host and route while an action is pending. Reuse `PaneState`, `TabSet` and `LauncherState`. Cross-window coordination stays in AppStore. |
| [ChatLauncher](../../crates/runner-app/src/surfaces/start_chat/launcher.rs) | Group project, cwd, checkout and new-worktree decisions with catalog, navigation and validation generations. Change host or project before an old reply arrives. Keep pending tab reservations and GPUI inputs in place. |
| [MissionWorkspace](../../crates/runner-app/src/surfaces/mission_workspace/mod.rs) | Preserve local `rails_by_mission` and remote `RemoteMission::presentations` restoration after `prepare_mission`. Test A → B → A locally and remotely for rail selection, drawer focus, pending shell starts and resize state. Remote drawer layout still follows the host. Feed state belongs to #1951. |

Watch generation checks do not cover every query. Checkout rechecks the desired key and AutoBase caches by canonical path. Characterize both before moving them. Keep fixes to stale results separate from moving state. Leave #1839, #1840 and #1895 independent.

### 6. Publishing a successful PTY launch · [#1955](https://github.com/yicheng47/runner/issues/1955)

Share the handle and forwarder steps in [`publish_process`](../../crates/runner-daemon/src/session/manager/spawn.rs) only after each caller’s launch gates succeed. Pass the initial activity explicitly. A mission ID alone cannot tell a new launch from a resume. Keep runtime capture, shutdown guards and publication locks in the callers.

| Path | Initial activity at publication | Capture and ordering |
| --- | --- | --- |
| [Mission spawn](../../crates/runner-daemon/src/session/manager/mission_spawn.rs) | Mission busy, `Spawn` | Start capture when enabled under the shutdown read guard before installing the handle. Arm completion for a first turn delivered by argv before publishing busy. |
| [Resume](../../crates/runner-daemon/src/session/manager/resume.rs) | None for a mission slot. Direct busy, `Resume` for a direct chat. | Drop `ResumePublication` and its locks before starting runtime capture. Assert publication adds no mission `session_status` event on slot resume. |
| [Direct spawn](../../crates/runner-daemon/src/session/manager/direct_spawn.rs) and [shell](../../crates/runner-daemon/src/session/manager/shell.rs) | Direct busy with existing spawn or resume source | Keep direct capture before publication under the existing guard. Retain shell policy and notice delivery. |
| [Fork](../../crates/runner-daemon/src/session/manager/fork.rs) | Direct busy, `Fork` for direct forks | Preserve pre-spawn capture preparation without adding a runtime capture start to direct fork. Materialized forks continue through the resume path. |

Install one handle before initial activity and one forwarder per successful process. Preserve optional geometry, stop flag, timestamp, prompt-file lifetime, startup delivery, resume checks, role activity and rollout capture order. Test immediate exit, early cancellation, startup stop and WSL deadline expiry. Keep unlisted PTYs out of scope.

Async mission failure keeps its row for the caller to mark crashed. The synchronous mission wrapper deletes its half-created row. Preserve direct and fork rollback. A late process that fails to stop stays privately retained for retry, with no live publication.

### 7. Terminal module boundaries · [#1956](https://github.com/yicheng47/runner/issues/1956)

Move `PushMailbox` and `BoundedRpcPool` out of [terminal.rs](../../crates/runner-terminal/src/terminal.rs) first, then group mirror actor internals and bridge attach state in private children of `terminal`. Preserve public paths, lock scope, queue limits, worker lifetimes, single-thread VT ownership and FFI boundaries. Keep `drop_pool` declared after `sessions` and release queued closures outside the pool mutex.

Compile downstream callers and run terminal fixtures and goldens unchanged. Cover attachment, resync, shutdown and drop races. If a move requires changing concurrency or lifetime semantics, stop that slice and review the design separately.

## Verification

For each implementation PR, record the affected behavior, selected checks and reason before testing. Run `cargo test -p <crate>` for the crates below, workspace Clippy for native UI changes and the required CI checks. Use the [test scope rules](../../AGENTS.md#test-scope) for new or changed real-background tests and flaky fixes, including 20 filtered nextest stress runs when required. Keep existing assertions and goldens intact except for the explicitly reviewed CLI output change.

Use the [live regression suite](../tests/regression/README.md) to select the affected cases below. Record the exact checks and any blocked prerequisites per issue. Remote tests use the [isolated two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). Use fake overviews for unknown future statuses.

| Issue | Crate | Live evidence for the affected behavior |
| --- | --- | --- |
| #1950 | `runner-cli` | Compare paired-host session and mission reads from CLI-NODE-01 and CLI-NODE-02 for the same member. |
| #1951 | `runner-app` | MIS-FEED-03 for appends while reading history, MIS-ASK-01 for answers and REMOTE-MIS-02 for paging and reconnect. Also dismiss and reopen a question, then switch missions with the same handle. Verify card size, selection, draft and current status. |
| #1952 | `runner-app` | WS-PANE-01, WS-PANE-02, WS-PANE-03 (human drag), WS-PANE-05 and WS-PANE-07 for split, focus, drag, close and maximize. Use the affected header cases from WS-FILES-07, WS-FILES-13 and WS-CHANGES-13. Check passive drag, REMOTE-WS-01 mixed-tab locks and an unlocked remote split drag separately. |
| #1953 | `runner-daemon` | REMOTE-ROUTE-01 and REMOTE-TERM-05 for switching and interrupted input. For affected handlers, check stream recovery with REMOTE-TERM-12 and REMOTE-TERM-14, paste ordering with REMOTE-TERM-17, a single interrupted CLI-NODE-02 mutation without replay, and host route toggling with REMOTE-PAIR-10. |
| #1954 | `runner-app` | For wiring changes select WS-WT-05 for watch identity, REMOTE-PAIR-07 for revoked devices, WS-WINDOW-01 and REMOTE-WIN-01 for isolation, WS-CREATE-09 for launcher scope, MIS-LIFE-02 and REMOTE-MIS-03 for mission switching and restore. |
| #1955 | `runner-daemon` | MIS-CREW-01 and MIS-LIFE-01 for startup and stop/resume. Exercise RT-NAV-02 with direct and materialized forks separately and TERM-RESIZE-03 for inherited geometry. Verify direct launch and absence of duplicate processes. |
| #1956 | `runner-terminal` | Mechanical moves need no live run if existing tests and goldens pass. Verify downstream builds with `cargo check --workspace --locked`. |

Keep each change independently revertible. Reference the child on partial PRs and close it only after its acceptance checks pass. The tracker closes once all seven outcomes have evidence or an explicitly agreed deferral. This review covers the spec only.
