# Implement direct messages between agent chats

[Phase 1 of agent messaging and delivery](agent-messaging/README.md) · [Tracking issue #1895](https://github.com/yicheng47/runner/issues/1895) · [Feature spec](../features/1895-agent-messaging.md)

## 1. Address two sessions

```text
Chat A ── msg send --session B ────────▶ runnerd ──▶ SQLite messages
Chat B ◀── inbox notice when idle ────── runnerd
Chat B ── msg read --session A ────────▶ runnerd ──▶ capture, then acknowledge after output
Chat B ── msg reply <message-id> ──────▶ runnerd ──▶ resolve A and insert the reply
```

Keep the [existing mission path](../../crates/runner-cli/src/command.rs) for implicit member traffic and explicit `--mission` requests. Share the [CLI parser](../../crates/runner-cli/src/command/cli.rs) for `send` and its `post` alias. Validate scope and conflicting flags before `run_local` so a mission member's `--session` request cannot fall through to the [member inbox](../../crates/runner-cli/src/msg.rs) or event log. Route DM operations through typed [daemon requests](../../crates/runner-core/src/protocol/api.rs). Reject unsupported daemons explicitly. Never retry as a human post or terminal write.

Read `RUNNER_SESSION_ID` with the existing [`env::session_id()`](../../crates/runner-cli/src/env.rs) helper. Require it for every DM operation, including acknowledgment, and pass it as the caller ID to the local daemon. Trust this value without a token or process check. Reject missing IDs in the CLI and unknown or non-chat IDs in the daemon. Keep DM requests out of remote forwarding and unrestricted `runner call`.

Resolve the peer by exact session ID across all projects on the [same host](../features/1895-agent-messaging.md#scope). Require an unarchived direct agent chat as caller for every operation. Check both endpoints in the send or reply transaction. A stopped recipient can hold mail. An active caller can still read history with an archived peer. Scope every query to the supplied caller ID. Skip project matching, link checks and permission prompts.

## 2. Store one copy of each DM

Follow the [migration rules](../../crates/runner-daemon/migrations/README.md). Add one table, `messages`. A conversation consists of all rows between the two session IDs in either direction. The first insert makes the pair visible in both inboxes.

```sql
CREATE TABLE messages (
    id TEXT PRIMARY KEY NOT NULL,
    sender_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE RESTRICT,
    recipient_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE RESTRICT,
    body TEXT NOT NULL,
    reply_to TEXT,
    created_at TEXT NOT NULL,
    read_at TEXT,
    CHECK (sender_session_id <> recipient_session_id)
);

CREATE INDEX idx_messages_sent ON messages(sender_session_id, recipient_session_id, id);
CREATE INDEX idx_messages_received ON messages(recipient_session_id, sender_session_id, id);
CREATE INDEX idx_messages_unread ON messages(recipient_session_id, sender_session_id, id) WHERE read_at IS NULL;
```

Use canonical ULIDs for public IDs and ordering. Store RFC 3339 timestamps in fixed-width UTC with milliseconds (`2026-12-31T12:00:00.000Z`) so indexed time comparisons use the same format. A null `read_at` means unread. A null `reply_to` means an original message. Resolve a reply by ID and `recipient_session_id = caller` in the same transaction. Derive the return address from that row. Replies stay within the pair, so permanent session cleanup removes both the original and its replies.

### Keep IDs in commit order

1. Start an `IMMEDIATE` transaction and validate the operation.
2. Read `last_dm_ulid` through the existing [app state helpers](../../crates/runner-daemon/src/db/app_state.rs) on that transaction. If present, pass it to [`UlidGen::raise_floor_from_str`](../../crates/runner-core/src/event_log/ulid.rs). Generate the ID with `next()` under the write lock.
3. Insert the message and update `last_dm_ulid` in the same transaction. Roll back both on failure. Keep that value even when deleting the newest message or the entire history.
4. After commit, queue the notice and return the receipt. Never hold a database lock across terminal delivery or CLI output. An uncertain send outcome requires inspection before another send.

SQLite serializes writers. The persisted maximum survives restarts, deletion and clock rollback. No separate sequence column, conversation, participant or read-position table is needed.

### Query and acknowledge

| Operation | Query and boundary |
| --- | --- |
| Inbox | Group incoming unread rows by sender using the partial index. For each peer, look up the latest ID in each direction. Omit peers with no messages and sort by the newest available ID, including for read and sent-only conversations. Return peer IDs, display names and counts without bodies. |
| Unread | Select the peer's incoming rows for this caller where `read_at IS NULL`. |
| History | Validate any `--since` cursor against the pair. With `--since` alone, include all incoming rows after the cursor, read or unread. For `--all`, merge both indexed directions with `UNION ALL`, applying the same lower bound when supplied. |
| Acknowledge | Only after complete output and a successful final flush without `--since`, set `read_at` once where `recipient_session_id = :caller AND sender_session_id = :peer AND id <= :upper AND read_at IS NULL`. |
| Recovery | Derive pending notices from unread mail at restart. Recheck both directions when a chat is archived or restored, including [project removal](../../crates/runner-daemon/src/ops/node.rs), which archives direct chats. Suppress notices for archived pairs and recheck active peers on restore. |
| Delete | Use [session cleanup](../../crates/runner-daemon/src/ops/session.rs) for permanent removal, including [role deletion](../../crates/runner-daemon/src/ops/role.rs) of archived chats. Invalidate pending work for deleted pairs. |

Validate the initial cursor if supplied and capture the committed `last_dm_ulid` as an inclusive upper bound in one read transaction. An empty store without a cursor returns no rows. Page both unread and history queries in ascending ID order, strictly after the last returned ID and through that fixed bound. Bound each encoded response, including escaping and framing overhead, below [`wire::MAX_FRAME`](../../crates/runner-core/src/protocol/wire.rs). Stream pages to stdout, producing one complete result for `--json`. A page, output or flush failure skips acknowledgment.

The range update uses a constant number of parameters even for a large backlog. Both unfiltered forms cover every unread incoming row through the bound. No later insert can fall below it, and read rows never become unread again. Concurrent reads preserve the first acknowledgment time. A failed acknowledgment leaves unacknowledged rows available on retry.

### Local history cleanup

**Permanent deletion.** Keep [Delete All](../../crates/runner-app/src/surfaces/settings/archived.rs) on its existing background task, one archived chat at a time. In the daemon's shared [`delete_rows`](../../crates/runner-daemon/src/ops/session.rs) path, use the sender and recipient indexes to delete all DMs involving the selected sessions before removing those sessions in the same transaction. This includes unread mail regardless of retention. Preserve `last_dm_ulid`. Discard pending notices and report success only after commit. On failure, roll back and leave the failed chat available for retry. No later sweep is required.

**Settings → Storage.** Expose [Keep direct messages](../features/1895-agent-messaging.md#local-history) through typed daemon requests. Persist the host's choice of 7, 30 or 90 days or Forever in [`_app_state`](../../crates/runner-daemon/src/db/app_state.rs). Default to Forever. When shortening retention, count eligible rows using the proposed duration and save only on confirmation. Forever disables automatic expiry.

**Background expiry.** Run locally in `runnerd` even when the Settings window is closed. Use the first successful acknowledgment time for active, stopped and archived chats alike. Rereading, archiving and restoring never change it. Archiving alone schedules no extra work. Expiry touches only `messages` and sweep bookkeeping.

Add this partial index with the expiry feature. For each automatic sweep, subtract the chosen number of days from the current UTC time and hold that cutoff fixed. This example shows the proposed 100-row batch. The inner `LIMIT` works without SQLite's optional `DELETE LIMIT` extension.

```sql
CREATE INDEX idx_messages_expiry ON messages(read_at, id) WHERE read_at IS NOT NULL;

DELETE FROM messages
WHERE id IN (
    SELECT id FROM messages
    WHERE read_at IS NOT NULL AND read_at < :cutoff
    ORDER BY read_at, id
    LIMIT 100
);
```

- Run daily for fixed durations and catch up at the next idle opportunity after a missed run. Store the last completed sweep time in `_app_state` and clear it when the duration changes. Keep the sweep off the startup, send and read paths.
- Use a short write transaction per batch. Recheck the saved duration before deleting. If it changed, stop the old sweep without marking it complete. For a new fixed duration, start with a fresh cutoff at the next idle opportunity. Commit, release the connection and yield between batches. Defer on contention or foreground activity. Leave the pool's busy timeout unchanged. A restart can repeat the same query safely. Mark completion only after a short or empty batch. Stop on errors and log counts and timings without message content.
- Keep `reply_to` as a historical ID. Expiry never follows it to delete a newer reply. Reject a missing reply target or initial history cursor. Never silently restart a filtered read at the beginning. If cleanup removes a captured row before acknowledgment, update only surviving rows.

### Bound local work

Apply the [32 KiB text limit](../../crates/runner-cli/src/msg.rs) in the daemon before insertion. Release each page's read transaction before printing so a slow consumer cannot hold back [WAL checkpoints](https://www.sqlite.org/wal.html#concurrency). Keep inbox queries free of message bodies. If storage is full, preserve existing mail, surface the write failure and never announce an uncommitted message.

[Runner uses SQLite WAL](../../crates/runner-daemon/src/db/mod.rs). Deleted rows free space for future writes. The database file can stay at its previous size. Avoid automatic [`VACUUM`](https://www.sqlite.org/lang_vacuum.html) on the shared database because rebuilding it takes a write lock and can require up to twice its size in free disk space. Leave checkpoint policy unchanged. Measure database and WAL bytes separately, along with `page_size`, `page_count` and `freelist_count` before deletion, after cleanup and after refilling.

### Local sizing experiment

A disposable file-backed SQLite 3.51.0 database used Runner's schema snapshot, the proposed table and all four indexes, WAL mode, 4 KiB pages and 64 peers. Half the traffic went to one pair. Each run expired the older half of the rows in 100-row transactions and inserted the same number again. File sizes below exclude the WAL.

| Messages | Body per message | Main file before and after expiry | Space available for reuse after expiry | Main file after refill |
| ---: | ---: | ---: | ---: | ---: |
| 20,000 | 1 KiB | 32.14 MiB | 15.60 MiB | 32.18 MiB |
| 200,000 | 1 KiB | 319.81 MiB | 159.00 MiB | 320.28 MiB |
| 1,000 | 32 KiB | 32.18 MiB | 15.96 MiB | 32.20 MiB |

The 200,000-row run reused 40,704 pages. Median batch time was 0.62 ms and p95 was 10.39 ms. The expiry query used the covering `idx_messages_expiry` index. This measures the SQL in isolation. The [candidate checks](#verification) still need to measure foreground latency with Runner's bundled SQLite and concurrent writes.

In a separate test with 1 KiB bodies, one transaction deleted an archived chat and its DMs in both directions. A second connection tried to start a write as soon as deletion began. With 10,000 DMs removed it waited 77 ms. With 100,000 removed it waited 717 ms, deletion took 971 ms including commit and the WAL reached 301 MiB. These are single observations on disposable databases. Running deletion off the UI thread still leaves other writes competing for SQLite's single writer. Check write latency and temporary disk use separately from UI responsiveness.

## 3. Notify safely

Coalesce notices per recipient and track the arrivals covered by each attempt. Send only a short pointer to `runner msg inbox`. Derive pending work from SQLite so a read cancels only the covered notices. Keep DM scheduling separate from `ReportDispatcher`. Leave its [pane indicator](../../crates/runner-app/src/terminal/delivery.rs), `delivery_pending`, `delivery_hold` and `terminal_deliver_now` unchanged. In a linked direct chat, **Report waiting** and **Deliver now** apply only to mission reports.

Share the per-session [delivery gate](../../crates/runner-daemon/src/session/manager/bookkeeping.rs), process generation checks and [serialized PTY writes](../../crates/runner-daemon/src/router/dispatch.rs) with reports. Give DMs a dedicated [readiness and reservation check](../../crates/runner-daemon/src/session/manager/mod.rs). Mission delivery can admit working agents, and both mission and report checks can time out an observed draft. Require `agent_input_readiness() == Idle` after startup and an uncapped [`has_detected_draft`](../../crates/runner-daemon/src/session/state/mod.rs) check using the current terminal observation. Hold for a draft, composition, recent input, unconfirmed submission, approval or uncertainty. Recheck eligibility, unread work, generation, ownership and safe input at reservation, before writing and before submitting. If another delivery wins the gate, reassess after it finishes. At submission, allow only the reserved notice itself in the composer. Never submit uncertain composer contents.

The [remote client](../../crates/runner-app/src/surfaces/remote_client/transport.rs) acknowledges `terminal_observe_input` locally. Hold automatic DM input for the entire time `Controller::Browser` controls the recipient's tab, including after a remote draft clears. Passive viewing alone adds no hold. Store messages and allow the local agent to read and reply throughout. When control returns, reassess unread mail and input safety. [#1813](https://github.com/yicheng47/runner/issues/1813) supplies the remote-control scenario. V1 leaves the companion protocol and raw terminal ownership checks unchanged.

### Daemon replacement and uninterrupted sessions

After restart, recover unread messages and read timestamps from SQLite. Discard stale reservations. When [#1136](https://github.com/yicheng47/runner/issues/1136) supports surviving processes, recover session and input state before rearming notices. If notice text may still be in the composer, wait for certainty before writing or pressing Enter. An uncommitted read can return the same IDs again. A committed read stays acknowledged.

## 4. Measure local storage and review cleanup

Use the [Storage designs](../features/1895-agent-messaging.md#settings--storage). Ask the local daemon for a snapshot on demand. Do the work off the UI thread, coalesce concurrent refreshes and never run a scan as part of startup or messaging. Report file sizes, counts and archived mission identifiers and titles. Keep message bodies and file contents out of the response.

| Measurement | Source and accounting |
| --- | --- |
| Runner total | Sum regular file lengths in Runner's [app data and log directories](../../crates/runner-core/src/app_paths.rs) once. Skip nested duplicate roots, symlinks and junctions. Exclude working directories, external agent stores and remote hosts. Mark estimates partial on scan errors. |
| Mission files | Match each [mission directory](../../crates/runner-core/src/event_log/path.rs) and scratch directory to a `missions` row by ID. Count coincident crewless paths once. Use the row's archive state for the archived subset. Files without a matching mission count toward **Other app data**. |
| Direct messages | Sum `pgsize` from [SQLite dbstat](https://www.sqlite.org/dbstat.html) using `dbstat('main', 1)` for `messages` and all its indexes, including the primary key index. Attribute these bytes from the existing database footprint. Get the eligible count using the indexed expiry cutoff. |
| Other app data | Subtract mission and DM bytes from the unrounded total. This includes remaining database space, logs and settings. Count `runner.db`, its WAL and shared-memory files only once in the total. Keep reusable page counts internal. |

If DM allocation is unavailable or exceeds the combined measured size of `runner.db`, `runner.db-wal` and `runner.db-shm` during a concurrent change, mark the affected sizes unavailable and omit the breakdown bar until refreshed. Keep known counts and the measured total. Report actual items removed after cleanup. Never promise a matching reduction in disk usage.

**View in Archived** opens the [Archived pane](../../crates/runner-app/src/surfaces/settings/archived.rs) with Missions selected, an empty search and the new largest-first sort. Keep the default All filter and existing sort on ordinary visits. Add mission sizes and a **Delete** action beside **Restore** on each mission row. Opening the mission shows its history. Refresh both tabs after deletion or restore.

Share the mission confirmation across Storage (all archived missions on this host), **Archived → Missions** (only filter and search matches) and individual mission rows. **All** and **Chats** retain a separate confirmation with counts by kind and a warning about permanent loss of shared DMs when chats are included. Freeze the matching `(kind, ID)` list when opening an archive deletion confirmation. Use that list for the preview and execution. Disable empty actions. Exclude hidden and newly archived items ([#1940](https://github.com/yicheng47/runner/issues/1940)).

Process captured items in the background. Recheck archive state in each write transaction and skip restored items. Use `session_delete` for direct chats. Extend the [mission deletion path](../../crates/runner-daemon/src/ops/mission.rs) to return a per-mission result to both tabs. Today `mission_delete` only logs directory removal failures after commit. Report a failed transaction as an archived item available for retry. After commit the mission is gone. If directory removal fails, return the remaining paths as a cleanup warning, rescan and count the leftovers under **Other app data**. Never sweep unrelated directories.

One-time DM cleanup keeps its separate 90-day cutoff, including when the menu shows Forever. Use the same indexed batches with the preview's fixed cutoff. Confirm the count and scope before starting. Leave the automatic duration and last run unchanged. Serialize cleanup runs, report actual removals and refresh on success, partial failure or interruption. Disable controls with no eligible items.

## Verification

Cover the [spec's acceptance cases](../features/1895-agent-messaging.md#documentation-and-verification) with focused tests and live QA on the reviewed candidate.

| Case | Automated coverage | Live check and reason |
| --- | --- | --- |
| A, B | Reject missing, unknown, archived, shell and mission callers, including `inbox` and `read`. Test a member's `--session` before local dispatch, partial IDs, conflicting scopes, `--to`, `--as`, `--from`, `--image`, `--file` and blank DMs. Check same-project and cross-project pairs and third-party isolation. | Use CLI-IDENT-02 and CLI-IO-01 for mission isolation and session targeting. Discover two same-role peers in different projects. Verify cross-project sends and replies need no approval and unread counts stay independent. |
| C | Exceed the wire frame and SQLite bind limits with an unread backlog. Verify bounded pages, streamed JSON, both `--since` forms, sent-only conversations and no acknowledgment on page or flush failure. Race new arrivals and overlapping reads against a blocked flush. Check first-read times and retry after failed acknowledgment. | Read one peer before a pending notice. Confirm another peer remains unread. |
| D | Use a fake runtime and clock. Hold a detected draft past `OBSERVED_DRAFT_HOLD_CAP` until positively cleared. Test restart, failed flush and simultaneous report and DM work. Verify serialized writes, report-only **Deliver now** and independent cancellation. | Adapt MIS-DRAFT-05 and MIS-WAIT-02. Use the remote draft setup of REMOTE-TERM-07 on the [two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos). Verify no automatic PTY input even after clearing the draft while remote control continues. Read one DM to cancel its notice. Leave another unread and verify one safe notice after control returns. |
| E | Exercise archive, project removal, restore, fork and permanent deletion via chat and role cleanup after migration. Check notice updates for both peers. Test simultaneous writers, a future ULID floor, rollback of both chat and DMs, deletion of the largest ID and restart. Check foreign keys. | Use owned chats to verify fork isolation, suspension and restoration of retained history. In a disposable development profile, check that Delete All stays responsive, removes unread DMs too and leaves failed items available for retry. |
| F | Golden-test CLI text, JSON, old commands and error exits. Verify no change to mission history, questions, reports or raw input. | Run MIS-MSG-07 to check member addressing and broadcasts through the shared CLI. |
| G | With a controlled clock, test Forever by default and cutoff equality for 7, 30 and 90 days. Check preview and cancellation, changes between batches, unread and recently read rows, orphaned reply references, archive, restart, rollback, busy and disk-full errors. | On disposable data, select each duration, cancel a shorter one and verify persistence across restart. Send, read and reply during cleanup. Restore an archived chat and check history and unread counts in both inboxes. |
| H | Verify totals with nested logs, crewless paths, WAL, links, missing sizes and empty data. Cover all filters, single rows, zero matches, cancellation, archive and restore during confirmation. Inject a transaction failure and a post-commit directory failure. Check retry versus leftover accounting. | Open Archived from Storage, inspect the size order, restore one mission and search. Check individual, filtered and all-mission deletion on disposable data. Verify hidden rows survive, mixed targets warn about DM loss and both tabs refresh. Run one-time DM cleanup with automatic cleanup off and check the setting stays unchanged. |

Use a file-backed WAL fixture with 20,000 and 200,000 DMs across 64 peers. Include a heavily used pair, a stopped recipient with unread backlog and a separate run with maximum-size bodies. Inspect `EXPLAIN QUERY PLAN` for indexed expiry, unread queries and both history directions. Compare send, inbox and latest-50 latency (p50 and p95) before and during cleanup. Record the longest batch, writer contention, peak WAL size and space reuse. Measure a large permanent session deletion separately because it must be atomic. Tune batch size against those results before shipping.

Update [agent guidance](../../crates/runner-core/src/protocol/agent_skill.rs), [CLI help](../../crates/runner-cli/src/help.rs) and the guide pages named in the spec. Regenerate the schema and CLI references. Run the relevant crate tests, guide checks and workspace gates sequentially. Stress new or changed tests waiting on real background work with 20 nextest iterations per [AGENTS.md](../../AGENTS.md).

Use the [development app procedure](../tests/full-smoke-test.md). Record macOS and Windows results, the candidate, message IDs, evidence and gaps in `docs/tests/runs/1895-agent-messaging-<platform>.md`. These are planned checks.
