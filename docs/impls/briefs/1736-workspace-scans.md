# 1736 Part 4 — Cut redundant remote workspace scans

Jason approved the **neon trio** for this mission on 2026-12-18. It may commit, push `fix/1736-workspace-scans` and open a pull request against `main`. Jason handles the merge. Do not add agents.

## Starting point

Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1736-workspace-scans` on `fix/1736-workspace-scans`, based on `a98f8ca4`. The first local commit holds the spec, its entry in `docs/features/README.md` and this brief. Fold it into the implementation. The branch has no upstream, so push with `git push -u origin fix/1736-workspace-scans`. The root checkout stays on `main`.

## Problem and outcome

Implement the [spec](../../features/1736-workspace-scans.md), which covers the two P2 items of [#1736](https://github.com/yicheng47/runner/issues/1736).

- **First load.** Opening a remote computer runs two host scans: the route's follower overview and the window's explicit `remote_overview`. The host deliberately runs the second scan in `overview_next`. The outcome is one scan when a window opens a computer. Reads from other connections stay fresh, and reads from the app's own connection stay fresh after its own writes.
- **Rebuilds.** Every host overview rebuild, including the frequent ones caused by title changes, rereads every mission's event log from the start. The outcome is that a rebuild reads only the logs that changed, and its result matches a full read.

The spec decides behavior. No screen changes, so there is no UI design.

## Read first

- `crates/runner-app/src/surfaces/remote_client/model.rs`: `computer_requests` and `load`. Read them to understand the caller; the spec keeps them unchanged.
- `crates/runner-daemon/src/remote/client/route.rs`: `Session::overview`, `Session::result`, `Session::request`, the `overviews` map and its expiry, the overview sent on connect when followers exist, and each loop's `Command::Follow` and `Command::Request` arms.
- `crates/runner-daemon/src/remote/client/mod.rs`: `Client::overview` and `Client::follow`. Also `remote/mod.rs` `overview`, the `remote_overview` entry in `crates/runner-core/src/protocol/api.rs`, and the `remote_follow` special case in `daemon/server.rs`, which already passes the connection id. `remote_overview` will need the same.
- `crates/runner-app/src/surfaces/front_page/client.rs` `discover`, which reads through `remote_request` and never shares, and `workspace/sync.rs` `mark_remote_sessions_viewed_inner`, which shares the app's connection with `load` and may claim a follower overview only under the spec's rules.
- `crates/runner-daemon/src/companion/mod.rs`: the `ClientMessage::Overview` arm with `overview_waiters`, `overview_next` and `overview_replies`, `handle_event`, `relevant_event`, `start_overview` and `finish_overview`.
- `crates/runner-daemon/src/companion/core.rs`: `overview()`, its mission branch.
- `crates/runner-daemon/src/ops/mission/feed.rs`: `mission_status`, and `note_log_open_stage` in `ops/mission.rs`.

## Where this can go wrong

- The host's `overview_next` rule is the freshness guarantee, and it covers changes made on the host and by other clients. Do not weaken it. Sharing is safe only for the first qualifying read from the new follower's connection, whose caller is a follower that the host's next broadcast corrects. The spec's three rules decide when an overview joins. The host runs writes beside scans, so a write pending when the follower overview was queued disqualifies it.
- Follower overview ids live in `overviews` with their own 30-second expiry, apart from `pending`. A joined caller must get the overview's result or exactly the error an ordinary pending request gets: a host error, a timeout, or the error for each `SessionOutcome` (`Lost` carries its own message, `Paused` and `TurnedOff` have their own errors, and `Power`, `Switched` and `RouteDisabled` use the generic dropped, not-replayed one). Today a failed follower overview is simply dropped.
- `route.rs` handles `Command::Follow` and `Command::Request` in several loops: while connecting, while parked for sleep or wake, and while connected. Requests sent before the route connects are queued behind the overview sent on connect. Make sure the cold path shares too, and that no loop can hand back a result older than a write.
- `mission_status` mixes database reads with log reads. Cache only what comes from the log, and compare the cached result with a fresh `mission_status` field by field: the overview reads only some fields, so overview parity alone would hide a broken cache. The interrupted overlay depends on which sessions are running, so recompute it every build.
- Mission members append to logs from other processes. Validate the cache against the log at build time, not only on `event/appended`. Stamp the file before the read and cache the result only if the stamp is unchanged after it. `read_from_lossy` reports no end offset, so do not add an event-log API for one.
- Overview builds for several channels run at once in `spawn_blocking`.
- Mission `01MA3J4123S40HEBRYQDCB98TP` (#1414, `feat/1414-remote-worktrees`) is changing `route.rs`, `companion/mod.rs`, `companion/core.rs`, `remote_client/model.rs` and `workspace/sync.rs`. Keep this change narrow in those files, leave that branch alone, and rebase only if GitHub reports a conflict or its change lands in code you touch.

Prefer the smallest mechanism that meets the spec. Keep `mission_status`'s other callers unchanged. Passing the connection id into `Client::overview` is expected, through the daemon server and `remote/mod.rs`. It changes no request shape, but it touches core paths, so expect the `core-review` label. If sharing needs a change to the app-to-daemon request shape or to companion wire messages, or if the cache needs plumbing outside `companion/` and `ops/mission/`, stop and ask the operator first.

## Validation and handoffs

1. **Coder.** Start by showing both costs on unmodified code with failing tests: two host builds on a first load, and log opens on a rebuild after a title change. Then implement. Run the spec's automated cases, `cargo test --locked -p runner-daemon --lib remote::client::` and the companion suite, workspace Clippy and the format check. Run the runner-app remote client tests too if any app code changes. State the stress-loop count and the before/after medians. Hand the reviewer a frozen local commit range by SHA, unpushed.
2. **Reviewer.** Check the candidate against the spec. In particular, check:
   - the three sharing rules, including a write held at the host while the follower scan runs;
   - that the CLI and discovery never share, and that a sync read stays fresh after its own write;
   - error, timeout and per-outcome route-loss delivery to joined callers;
   - every route loop state;
   - cache validation against appends from other processes, the before-and-after file stamp, truncation and database-only changes. After a clean review, coder pushes, opens the PR and hands the same candidate to QA.
3. **QA.** Take the shared QA lock and run the spec's three live checks on the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). They are needed because the change decides what a remote window shows when it opens and after the host changes. Record the results in `docs/tests/runs/1736-workspace-scans-mac.md` and in the PR description.

Open the PR as a `perf(remote)` change with `Refs #1736`, because the P3 item and the route-loop restructure stay open. Label it `risk-medium` and `needs-live-test` until every selected check passes. Return failures to coder, and have the fix reviewed again before QA reruns the affected checks. Report the final head, checks, evidence and any gaps through Runner.
