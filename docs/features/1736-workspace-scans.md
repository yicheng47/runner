# Cut redundant remote workspace scans

Part 4 of [#1736](https://github.com/yicheng47/runner/issues/1736), covering its two P2 items. Opening a computer should run one host scan instead of two, and rebuilding a host's overview should read only the mission logs that changed since the previous build.

## Motivation

**First load scans twice.** `load` in the desktop's [remote client model](../../crates/runner-app/src/surfaces/remote_client/model.rs) calls `remote_follow(true)` and then `remote_overview`. A new follower makes the route queue an overview request of its own: `Command::Follow` in the connected loop of [`route.rs`](../../crates/runner-daemon/src/remote/client/route.rs), or the request sent on connect when followers already exist. Its result becomes the `remote/overview` event. The window's explicit request reaches the host while that scan is running. The [companion adapter](../../crates/runner-daemon/src/companion/mod.rs) deliberately queues it in `overview_next` for a second scan, because a running scan can predate a change the caller expects to see. The issue measured two host scans on every first load.

**Every rebuild rereads every mission log.** `overview()` in [`companion/core.rs`](../../crates/runner-daemon/src/companion/core.rs) calls [`mission_status`](../../crates/runner-daemon/src/ops/mission/feed.rs) for each mission in the sidebar, which opens the mission's event log and reads it from offset 0. Titles change often: agent titles arrive as `session/updated` from `set_live_title`, and shell titles as `terminal/metadata-changed`. Each one schedules a rebuild, at most every 250 ms, that rereads logs which have not changed. Median host overview time was 0.64 / 2.68 / 17.71 ms for 2 / 1,002 / 10,002 events in one synthetic mission (11 warm debug samples per size), so the cost grows with total mission history rather than with what changed.

## Scope

### One scan when a window opens a computer

`load` always follows a computer and then requests its overview. The overview the route queues for that new follower can therefore also answer `load`. Share only with the following app's own connection. Every explicit overview from anywhere else stays a fresh request, because the host guarantees that an explicit overview reflects every change finished before it arrives, including changes made on the host or by another client (`explicit_overview_after_mutation_waits_for_a_fresh_bounded_scan` in `companion/tests.rs`). A `runner remote` CLI call exits after its reply, so it would never see a correction. Sharing there is safe because the caller belongs to a follower: a host change made while the shared scan runs triggers the host's broadcast rebuild, and that push corrects the window.

The route queues a follower overview for a new follower at once on a live route, or on connect for a follower added while the route was connecting. An explicit overview joins that follower overview only when all three of these hold:

1. It comes from the same daemon connection whose follow added the follower, and the follower overview has neither completed nor been claimed. The first qualifying read from that connection claims it. The desktop app shares one connection, so this read is usually `load`'s, but it can be another app read such as workspace sync's. Every such caller belongs to the app that follows, so the host's next broadcast corrects it as well. Rules 2 and 3 keep each caller's view fresh after its own writes.
2. No write was pending on the route (`Session::has_pending_write`) when the follower overview was queued. The host runs writes beside overview scans, so a scan queued during a write can predate it.
3. The route has queued no other request since the follower overview.

Otherwise the request is sent as today. To check rule 1, the daemon must pass the requesting connection to `Client::overview`, as the server already does for `remote_follow`. The app-to-daemon request and the companion wire messages stay unchanged. The host's `overview_next` rule stays as it is.

| Situation | Required behavior |
| --- | --- |
| A window opens a computer with no route: its follow is registered before connecting, and its overview request is queued behind it | The host builds one overview. `load` gets it, and followers receive the same overview as `remote/overview`. |
| A window opens a computer whose route is live, so the follow adds a new follower | Same as above: one host build. |
| A write was pending when the follower overview was queued, and the caller waits for it before requesting the overview, as `mark_remote_sessions_viewed_inner` in `workspace/sync.rs` does | A separate request, whose result reflects the write. |
| Workspace sync's read arrives after its `markViewed` completed, just after a new follow from the app | It may claim the follower overview, which was queued after the write finished, so it still reflects the write. `load` then sends its own request. |
| Any request was queued after the follower overview, such as the front page's capability discovery through `remote_request` | A separate request, as today. |
| The follower overview completed before the explicit request reached the route | A separate request, as today. This fallback still costs two builds. |
| Any other caller: the CLI, another daemon connection, or a `remote_request` read | A separate request, as today. |
| The shared overview gets a host error or times out | The joined caller gets that error once, no later than an unshared request would time out. |
| The route ends while the shared overview is in flight | The joined caller gets exactly the error an ordinary pending request gets for that `SessionOutcome`: the route's own error message for `Lost`, the pause and turned-off errors for `Paused` and `TurnedOff`, and the generic dropped, not-replayed error for `Power`, `Switched` and `RouteDisabled`. Nothing is replayed. |
| Sleep suspends an explicit request before it reaches the route | It never joins and still gets `SLEEPING_ERROR`, which `load` maps to **Reconnecting**. |
| A reload (`Retry`, a daemon reconnect) where the follower is already registered, or a second window on a loaded computer | Unchanged: one build for the reload, none for the second window. |

### Rebuilds read only changed mission logs

Keep the log-derived part of each mission's status between builds, and reread a log only when the log itself has changed. Keep the cache with the host's companion core so that every channel building an overview shares it. Builds for several channels run at once on blocking threads, so the cache must be safe to use from more than one thread.

| Situation | Required behavior |
| --- | --- |
| A rebuild where no mission log changed since its last read: a title, rename, pin, layout or status event | No mission log is opened. Every log-derived field equals what a fresh `mission_status` returns. |
| A mission log grew: a post, ask, answer, status signal or interruption | The next rebuild reflects it, exactly as a full read would. Detect the change from the log at build time, not only from `event/appended`, because members' `runner` CLIs append from other processes and the event can arrive late or be lost to a lagged subscriber. |
| An append lands while a log is being read | Cache an entry only under a file stamp taken before the read and verified unchanged after it. If the stamp changed, leave that mission uncached so the next build reads it again. This needs no new event-log API: `read_from_lossy` reports no end offset, and empty lines move its position without producing an entry. |
| A log was truncated, replaced or cannot be read | Fall back to a full read, with today's errors. |
| A database-only change with no append: a session starts, stops or crashes, or the mission's title or state changes | The rebuild reflects it. Database fields are read fresh on every build, and the interrupted overlay is recomputed from them with the cached interruptions. |
| A mission is archived, deleted or leaves the sidebar | Its entry is dropped. The cache holds derived fields only, never raw log entries. |

The rebuild still runs on title changes, because titles live in the overview. The aim is a cheap rebuild, not a skipped one. With the 10,002-event mission, a rebuild after a title change should cost about the same as with the 2-event mission.

Keep unchanged: the 250 ms rebuild interval, per-channel hash suppression, status pushes, the 10-second scan budget from #1507, the wire format, and every other caller of `mission_status`, such as the CLI's mission status and the companion feed.

### Out of scope

The P3 desktop sync profiling, the route-loop restructure and its open question, and the host list arriving after the relay answers all stay open in #1736 or elsewhere. No screen changes, so no guide page changes. Update the overview and route paragraphs of the [remote control reference](../tech/remote-control.md) to describe the shared first overview and the mission log cache.

## Verification

### Automated tests

| Case | Evidence required |
| --- | --- |
| Open a computer cold: follow, then overview, with the host gated before its first build. Repeat on a live route with a new follower | One host build. The caller's result and the `remote/overview` event carry the same overview. |
| Start a rename and hold it at the host. Follow, let the follower scan capture the old state, finish the rename, then request the overview before releasing the scan. Repeat with the write sent after the follow | Two requests reach the host in both orders, and the explicit result shows the rename. |
| The follower overview completes before the explicit request. A capability discovery read or a CLI overview arrives in between. Another connection requests an overview | A separate request each time. |
| A host error and a timeout under a shared overview | The joined caller gets one error each time. |
| End the route under a shared overview with each outcome: transport loss (`Lost`), `Paused`, `TurnedOff`, sleep (`Power`), a route switch and a disabled route. Test route loss separately from sleep | Each joined caller gets the same error an ordinary pending request gets for that outcome. |
| Sleep before the explicit request reaches the route | `SLEEPING_ERROR`, which the desktop maps to **Reconnecting**. |
| Workspace sync awaits a `markViewed`, then reads while a new follow's overview is pending | Its result reflects the write whether it shares or not. |
| Reload with the follower already registered | One build, as before. |
| A mission with 10,002 events, rebuilt after `terminal/metadata-changed`, an agent title change, a manual rename and a pin | Zero log opens through the existing `note_log_open_stage` test hook. The cached result equals a fresh `mission_status` field by field, not only through the overview, which reads just the asks, phase and removed handles. |
| Append a post, an ask, an answer and an interruption marker by writing the log directly before `event/appended` is delivered. Append between the stamp and the end of a read. Truncate the log and replace it | Each next rebuild matches a fresh full read. An append during a read leaves the mission uncached. |
| Change a member's running state without an append | The rebuild reflects it, including the interrupted overlay. |
| Two channels building at once, then archive a mission | Both overviews are correct, and the archived mission's entry is gone. |
| Measure the issue's 2 / 1,002 / 10,002-event fixture before and after, with the same method | Medians recorded in the pull request. |

Use explicit gates and paused Tokio time, with no fixed sleeps. Run the remote client and companion suites in `runner-daemon`, plus 20 filtered nextest stress iterations of new or changed tests that wait on real background work.

### Live checks

These run on the [same-Mac two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos), because the change decides what a remote window shows when it opens and after the host changes. Record results in `docs/tests/runs/1736-workspace-scans-mac.md`.

1. **Open, then change from the client.** This covers the affected parts of **REMOTE-WS-02**. Open the host from the client. The workspace loads. Then rename a chat, pin it and open a new tab from the client. Each change appears in the client's sidebar without a manual refresh.
2. **Titles in sibling windows.** This covers the remote shell part of **TERM-TITLE-01**. Open two client windows on the host.
   - On the host, run an OSC-title program in a shell, rename that shell manually, then let the program set a new title. The manual name stays, as in #1596.
   - Let an agent chat set its title, rename the chat manually, then let the agent set a new title. The newest name wins, because a live title replaces a chat's manual name (`set_live_title`).
   - Both client windows show each change.
3. **Mission log changes.** This covers the affected parts of **REMOTE-MIS-02**. In a host mission, post from the host and have a member ask a question. The client's feed shows the post, and the question appears. Answer it from the client. The question clears on both computers.
