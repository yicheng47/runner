# Implement agent messaging across missions and direct chats

[Phase 1 of agent messaging and delivery](agent-messaging/README.md) · [Tracking issue #1895](https://github.com/yicheng47/runner/issues/1895) · [Feature spec](../features/1895-agent-messaging.md) · Draft against `main` at `6198942661`

## Approach

Keep mission messages and member acknowledgments in the mission log. Store direct exchanges and each direct chat's read positions in SQLite. Give each receiving chat one inbox summary over those sources. Share recipient checks, the shape of a captured read, safe terminal submission and the rule for acknowledging output. Each source retains its own ordering and recovery mechanism.

If a mission changes operators during a read, only the messages printed and flushed for the original operator can be acknowledged. Later arrivals in the old context stay unread there. The new operator starts with an empty context.

```text
Member CLI ── existing member post ─────────▶ mission events.ndjson
           └─ operator post or routed ask ─▶ runnerd ─▶ same mission log

Chat CLI ──── caller + context ─────────────▶ runnerd
                                              ├─ mission link ─▶ mission log
                                              └─ chat link ────▶ SQLite

Recipient ◀── short notice ── session input gate ◀── unread changes
          └─ list contexts → capture one → print and flush → acknowledge that batch
```

The following checkpoints belong to one change. Resolve the [product defaults](../features/1895-agent-messaging.md#decisions-for-review) before coding. Keep the implementation and its tests together at each step.

## 1. Establish the boundaries

### Preserve the existing member path

Start with [CLI dispatch](../../crates/runner-cli/src/command.rs), [member reads and writes](../../crates/runner-cli/src/msg.rs), [address resolution](../../crates/runner-core/src/addressing.rs) and the [delivery walkthrough](../tech/mission-message-delivery.md). Add characterization tests for the current member defaults, roster join boundary, broadcasts, digests, filtered reads, cursor fallback, failed flush and cross-mission refusal. Keep ordinary member posts and reads on their existing file path. Reserve daemon calls for operations that require a live link decision or a new mailbox.

Introduce the smallest shared wire types in [runner-core's protocol](../../crates/runner-core/src/protocol/). A context summary needs its ID, kind, mission or peer ID, display name, active state, unread count and open question count. A message needs a stable ID, context, original author and recipient, timestamp, text and optional reply or question reference. A receipt returns the stored ID and immediate notice disposition. Keep message data separate from the CLI's display labels.

### Identify the caller before resolving the route

The [CLI environment](../../crates/runner-cli/src/env.rs) classifies both direct chats and outside callers as `OffBus`. [`RUNNER_SESSION_ID`](../../crates/runner-core/src/protocol/mission.rs) supplies an address. A handle, title or supplied session ID alone cannot establish the sender.

- Use the existing [session caller](../../crates/runner-core/src/protocol/session.rs) distinction. For agent-only operations bind the request to a live daemon-owned launch generation. Validate the exact session, kind, current attachment and, for a member, mission ID and current roster slot. Derive the author on the daemon. Never take it from `--as`.
- Before exposing the first operation, prove the binding for direct launch, mission launch, resume and fork. If the current launch path cannot prove it, use a per-launch opaque value inherited by the agent process tree through the [spawn environment](../../crates/runner-daemon/src/session/manager/spawn_spec.rs). Check it against the live session and retire it on exit or replacement. Keep it out of saved launch definitions, logs, message records, command arguments and CLI output. Check native and WSL launch paths. Refuse new agent operations on a missing or stale binding.
- Keep the existing local outside-operator trust model for link administration. A plain shell and a person at that shell are indistinguishable to Runner. This design does not provide an OS sandbox or proof of human intent. If the product requires person-only approval, settle an app confirmation flow before enabling creation.
- Register typed operations in the [daemon API](../../crates/runner-core/src/protocol/api.rs). Exclude them from unrestricted `runner call`, remote command forwarding and role impersonation. Validate flags and reject conflicting modes in the [CLI parser](../../crates/runner-cli/src/command/cli.rs). Reject an unavailable or older daemon explicitly. Never retry through terminal input or an outside human post.

**Exit check.** Prove that two live chats using the same role cannot select each other's inbox by supplying an ID. Exercise missing, stale, wrong-kind and cross-mission callers. No refused command creates mail, an acknowledgment or a notice.

## 2. Deliver between two direct chats

### Store one copy of each exchange

Follow the [migration procedure](../../crates/runner-daemon/migrations/README.md). Use the next available migration number, register it in [migrations.rs](../../crates/runner-daemon/src/db/migrations.rs) and regenerate the snapshot. These are proposed logical records. Keep them local to the daemon.

| Record | Keys and lifetime |
| --- | --- |
| Direct link | Fresh context ID, two distinct session IDs in canonical order, created and closed times. Unique open pair. Repeated link in either order returns the current ID. |
| Direct message | Stable message ID, context ID, sender and recipient session IDs, timestamp, text and optional reply ID. Use a database-assigned increasing sequence for capture order. Index by context, recipient and sequence. |
| Direct read position | One maximum acknowledged sequence per context and recipient. Use the last incoming item actually returned. |
| Mission operator context | Fresh context ID, mission ID, linked chat ID, open/closed state and the operator's last acknowledged event ID and log position. One open context per eligible linked mission. The mission row remains the authority for the current link and report setting. |

In one SQLite write transaction, check eligibility and the current link, validate the referenced message belongs to this context and was addressed to this caller, insert once and commit. Notify after commit. Return a receipt only when the write succeeds. Keep an unknown transport outcome distinct from a definite refusal. Do not replay an ambiguous send automatically.

Serialize link, unlink and archive with sends. Close the affected rows in the same transaction that changes eligibility. Check [session archive and deletion](../../crates/runner-daemon/src/ops/session.rs), including bulk deletion through project and role cleanup. Follow the repository's explicit dependent-row deletion rules. Under the proposed retention policy remove direct messages and read positions before deleting the pair. Remove operator contexts before permanently deleting their chat or mission. Preserve the mission log and its historical attribution when a chat is deleted.

### Read one captured batch

1. List contexts for the verified recipient, including active links with zero unread and closed contexts with pending mail. Include read-only closed history on `msg inbox --all`. Return IDs and counts without message bodies. Scope discovery to the caller.
2. Capture a finite ordered batch in one source. Return the items and an acknowledgment boundary tied to the recipient, context and last covered incoming item. A history read can include sent items. Empty and filtered batches have no acknowledgment boundary. Capture direct mail by sequence and operator mail by log position and event ID. Never compare positions across contexts.
3. Print the selected representation and flush stdout. Only then send the acknowledgment. Validate the same caller, context and captured boundary on the daemon. Allow a valid acknowledgment for already delivered mail after closure. Advance monotonically, so concurrent reads cannot move a position backward or consume a later arrival.
4. Surface output or acknowledgment failure. Re-reading may return the same IDs. Never acknowledge by fetching the newest position after printing. Preserve the [member CLI's corresponding tests](../../crates/runner-cli/src/msg.rs) and run the same behavioral cases against both new sources.

### Notify a chat safely

Use the existing [delivery listener and reservation path](../../crates/runner-daemon/src/session/manager/bookkeeping.rs). Wake it after committed mail, reads, link changes, session readiness changes and daemon recovery. Coalesce pending contexts into a short `[inbox]` pointer to `runner msg inbox`. Preserve independent high-water marks per context in the notice attempt. A newer arrival must still trigger delivery.

Share the terminal attempt mechanics in [dispatch.rs](../../crates/runner-daemon/src/router/dispatch.rs) and [report.rs](../../crates/runner-daemon/src/router/report.rs). Serialize reports and notices through the same receiving session. Keep their queues separate. State reports can replace older reports. A read advances a cursor and leaves the message in history. Check active contexts, unread state, process generation and user input again at reservation. Acknowledge no mail on submission or retry.

Inspect [readiness](../../crates/runner-daemon/src/session/manager/mod.rs) at both eligibility and reservation. Chat mail requires idle, completed startup, no active approval, composition, draft or recent typing. The existing inferred-draft timeout for reports must never authorize sending a real draft with new mail. Preserve member mid-turn behavior. Never wake an agent solely for a closed context.

**Exit check.** Demonstrate direct send, read, reply, unlink and fresh relink with two same-role recipients. Race an arrival with a blocked stdout flush, repeat with a failed flush, then restart with a held notice. Verify the stored IDs and read positions after each step.

### Daemon replacement and uninterrupted sessions

[#1136](https://github.com/yicheng47/runner/issues/1136) would let the agent process survive a daemon restart. Either feature can land first. Messaging owns durable mail, read positions and question deadlines. The session runtime must tell messaging whether it resumed a conversation in a new process or reattached to the same process.

| What survived? | Recovery |
| --- | --- |
| The session record only | Establish a new launch identity on resume. Discard attempts for the dead process. Rebuild unread counts and notify when ready. |
| The original agent process | Re-establish its caller binding before accepting requests. Recover terminal and input state before allowing new notices. Discard stale delivery reservations. If the last notice may still be in the composer, hold delivery until its state is clear. Never replay a write or press Enter on uncertain input. |

The [dispatcher](../../crates/runner-daemon/src/router/dispatch.rs) keeps attempt and confirmation state in memory. The [delivery snapshot](../../crates/runner-daemon/src/session/manager/bookkeeping.rs) uses a generation and input revision to guard submission. A stable session ID alone cannot recover either. On [daemon startup](../../crates/runner-daemon/src/daemon/boot.rs), reconcile surviving processes before marking interruptions or scheduling notices. Keep the PTY holder independent of inbox and question policy.

Test both process outcomes with a fake session runtime. Once both features are available, replace the daemon after notice text is written but before Enter, and again after a read flushes but before its acknowledgment commits. Check the process identity, intact input, one stored message and the original deadline. An uncommitted read may return the same message again. A committed read stays acknowledged.

## 3. Add the operator address to a mission

### Keep link decisions current

Materialize operator contexts for existing eligible links at upgrade. Maintain them with [start](../../crates/runner-daemon/src/ops/mission.rs), [link and unlink](../../crates/runner-daemon/src/ops/mission/link.rs), archive, restore and [project moves](../../crates/runner-daemon/src/repo/mission.rs). Cover `unlink_across_projects`, bulk updates, remote actions and deletion. Preserve the original `mission_start.payload.started_by`. Repeating a link or toggling reports on the same active pair keeps the context ID. Replacing or ending the relationship closes it. Repair missing or inconsistent active mappings against current rows on startup before accepting operations.

### Keep mission mail in the event log

- A member's `--operator` resolves the mission's current chat at acceptance. Use a tagged operator address outside the [slot handle grammar](../../crates/runner-core/src/slot_handle.rs). Preserve the ordinary `--to operator` case. Store the concrete chat and context IDs on the event. Encode an explicit recipient so it can never become a broadcast. Attribute the reverse message to that operator and address the selected roster handle.
- Update [outside message dispatch](../../crates/runner-cli/src/command/msg.rs) for single-target text posts from a linked chat. Resolve `--mission` to that chat's open context and submit the exact context ID. A concurrent relink must fail the final check. Keep ordinary person-initiated commands separate. The existing daemon default of `human` when `from` is absent cannot represent an operator.
- The [member address predicate](../../crates/runner-core/src/model.rs) and [event bus](../../crates/runner-daemon/src/event_bus/mod.rs) continue to project ordinary member mail. Project operator mail only from events addressed to the exact context and chat, including routed questions. Exclude broadcasts, third-party digests and report events. Keep direct-chat bodies out of mission files. The mission feed can show both directions of an operator exchange.
- Keep the operator's read position on its SQLite context row. A former operator can then read its own previously addressed mail while an archived mission log stays read-only. On replay, match the saved event ID and position to the log. If the shortcut is stale, reconstruct the boundary from the event ID or conservatively leave mail unread. Never advance a member's `inbox_read` watermark for an operator read. Test the [CLI feed and status projection](../../crates/runner-daemon/src/ops/mission/feed.rs) and raw event consumers.
- For each reply, resolve the original incoming record, verify the link instance and current recipient eligibility, and derive the return address. Never forward a reply to the replacement operator. On a closed link permit inspection of previously addressed records by the original party only. Reject new traffic before append.

Order mission appends against link changes and member removal. Use the existing mission operation locks in their established order. One viable approach is a short SQLite `IMMEDIATE` transaction for the last eligibility check and a nonblocking [`EventLog::try_append`](../../crates/runner-core/src/event_log/log.rs) while link writers are excluded. On contention, release guards before bounded retry and revalidate everything. The append is the commit point. Perform no required SQL write after it. Do not hold database locks across terminal delivery, client output or a blocking file lock.

Use the existing event-log durability contract for process and daemon restarts. `EventLog` writes a complete line under a file lock and repairs a partial tail. It does not sync every append to disk. Distinguish contention before a write from an uncertain error after a write. Retry automatically only when no bytes could have committed.

**Exit check.** Run the [three-conversation scenario](../features/1895-agent-messaging.md#read-one-conversation-at-a-time), then move the Build mission to a new operator during a read and during a reply. A racing send must either belong to the original context before closure or fail. Reconstruct the same authors, recipients and read positions from the logs and SQLite.

## 4. Route questions without losing human decisions

Today [CLI dispatch](../../crates/runner-cli/src/command.rs) appends a simple member ask locally. [`Questions::validate`](../../crates/runner-core/src/model.rs) accepts responses from `human`. The [router](../../crates/runner-daemon/src/router/mod.rs) and [answer writer](../../crates/runner-daemon/src/router/handlers.rs) also assume a human answer. Change all three together.

Send new ordinary member asks and replacements through the daemon for a single routing decision under the same mission and question serialization used by [`mission_signal_impl`](../../crates/runner-daemon/src/ops/mission.rs). [`ask_payload`](../../crates/runner-cli/src/command/ask.rs) currently collapses the positional and `--human` forms. Carry that intent explicitly. At append, stamp a routed ask with its operator context, recipient and absolute escalation deadline. The ask event itself supplies the inbox item. Old asks without route metadata remain human questions. No retroactive rerouting on upgrade or link creation.

| Current state | Accepted transition | Observable effect |
| --- | --- | --- |
| New | Eligible linked operator, reports on, ordinary ask | Pending operator decision. Notify that context. Keep the mission working while this decision is outstanding. |
| New | Explicit human request or ineligible operator | Existing human question and attention behavior. |
| Operator pending | Current operator answers | One attributed response and one inbox answer for the asker. |
| Operator pending | Escalation, deadline, link loss or reports disabled | Append an escalation referencing the original question. Project it as human pending once under the same ID. |
| Human pending | Person answers or dismisses | Preserve existing answer or dismissal. Reopening a dismissal returns to human pending. |
| Either pending | Asker withdraws or replaces | Retire the old question and its timer. Evaluate any replacement independently. |

Use the same question state transitions for live events and replay. Serialize competing answers, escalations, expiry, withdrawal and replacement against the latest accepted events. Validate the actor, context and pending state before appending. Reject a stale transition with the current outcome. A normal message, an inbox read and an acknowledgment cannot complete a question.

Route `mission answer --operator` and `mission escalate` through explicit [mission commands](../../crates/runner-cli/src/command/mission.rs). Accept an operator response only on its own pending question. Keep human answers, dismissals and reopening on the human path. Preserve the existing `source_event` repair rule so a crash between a response and its answer copy produces one answer, with the correct author, choice and note. Replaying a past response checks the recorded context at that point in the log. A subsequent change of operator cannot invalidate history.

Recheck deadlines and lost eligibility on startup, on link changes and at expiry. The proposed deadline is five minutes from the original ask. Reuse daemon scheduling and inject time in tests. An overdue or detached question goes to the person once. Cancel obsolete operator notices. Archived missions remain read-only. Reconcile unresolved questions on restore before resuming delivery.

### Use one interpretation of attention

Separate pending human decisions from pending operator decisions in the question fold. Carry that distinction through the router, fallback log counts, [mission phase derivation](../../crates/runner-daemon/src/ops/mission/report.rs), mission summaries, `mission show`, `mission wait` and [companion feed](../../crates/runner-daemon/src/companion/feed.rs). Human pending and runtime approvals keep their existing precedence. Outstanding operator work prevents a false `Settled` transition. Preserve existing failure, interruption and ended states.

Use [feed projection](../../crates/runner-app/src/surfaces/mission_workspace/feed_model.rs) to render operator exchanges with attribution and the existing [question card](../../crates/runner-app/src/surfaces/mission_workspace/feed.rs) once human input is needed. [Notifications](../../crates/runner-app/src/notifications.rs) must handle escalation as the first human attention event, deduplicated by mission and question ID. Check local and remote presentation, replay, dismissal and a concurrent runtime approval. Never expose operator-only actions to a companion that cannot represent them. Review any changed presentation in Pencil before building it.

**Exit check.** Use a controlled clock to race answer against expiry, unlink and restart. Verify exactly one accepted outcome, the same question ID on escalation, no premature human alert or settlement, and one answer in the asker's inbox after replay.

## 5. Integrate and roll out

- Keep existing member syntax, output, cursor fallback and historical logs readable. Add golden cases for new text and JSON output, explicit flags, conflicts and recovery diagnostics. A failed operator call must never fall through to the human or member path. Test the bundled CLI and older command behavior against the new daemon.
- Teach [mission prompts](../../crates/runner-daemon/src/router/prompt.rs), the [managed skills](../../crates/runner-core/src/protocol/agent_skill.rs) and [agent help](../../crates/runner-cli/src/help.rs) when to send, ask, escalate and finish a turn. Preserve the rule against polling. Explain how to discover context IDs after resume and distinguish a human decision from an operator answer.
- Update the [guide pages named by the spec](../features/1895-agent-messaging.md#documentation-and-verification), translations, generated CLI references, [architecture](../arch/arch.md) and [delivery walkthrough](../tech/mission-message-delivery.md) in the implementation change. Keep tooling and client protocol additions additive. Document how an older client sees operator activity before enabling it for mixed versions.
- Verify startup from a populated pre-change database with linked, muted and archived missions. Run the schema snapshot test and foreign-key checks. SQLite migrations move forward. Recovery must preserve logs and accepted mail. If a new operation is unavailable, report that directly and keep existing mission coordination usable.

## Verification

### Automated checks

Map tests to [acceptance cases A–F](../features/1895-agent-messaging.md#documentation-and-verification). Keep the first failing case with its eventual fix.

| Area | Required checks |
| --- | --- |
| A, B · addressing and isolation | Two missions with identical handles, a peer and a duplicate role. Check message and question IDs, counts, authors, feed visibility, link replacement, replay and acknowledged boundaries. |
| B, C · lifetime and caller | Concurrent opposite-order links, self-link, stale generation, shell, member, cross-mission, raw call and mismatched reply refusals. Read closed mail after archive and verify the archived log is byte-for-byte unchanged. Exercise rollback, move, restore and permanent deletion with populated foreign keys. |
| D · durability | Fail after commit before notice, after output before acknowledgment and between response and answer copy. Race a read with another arrival. Cover filtered and empty reads, stale acknowledgments, notice coalescing, blocked input and an idle transition. |
| E · attention | Table-test each question transition and replay, including old logs, stopped operators, unrelated actual approvals, manual escalation, timeout, muted reports and a simultaneous human question. Check the card, phase, CLI wait, companion and notification projections. |
| F · compatibility | Member addressing, roster join and removal, broadcasts, digests, old logs, linked reports and terminal I/O. Verify separation even when a slot is named `operator`. |

Run scoped tests as each checkpoint lands. The final candidate changes the protocol, database, router, CLI and app, so run the workspace gates sequentially. Regenerate the schema and guide before checking them.

```sh
RUNNER_UPDATE_GOLDEN=1 cargo test --locked -p runner-daemon schema_snapshot
make guide-cli
make guide-cli-check
python3 script/check-guide-translations.py
make verify
```

For new or changed tests waiting on real background work and any flake fix, run `cargo nextest run -p <crate> --stress-count 20 -E '<affected tests>'` and record the counts. Use state-based waits and a controllable clock for timeouts.

### Targeted live checks

Use the [development app procedure](../tests/full-smoke-test.md) and [QA lock](../../AGENTS.md#test-scope) on the reviewed candidate. Keep all agents, missions and folders in the owned test ledger. Select the affected steps below and add the new scenarios. Preserve the distinction between a selected pass and a full smoke run.

| Coverage | Existing cases | Additional observation |
| --- | --- | --- |
| A, B · inbox and handoff | [MIS-LINK-01, MIS-LINK-08](../tests/regression/missions.md) | Move the Build mission to a new operator while delivery is held. Verify that the Test mission and Design chat keep their context IDs and unread counts. |
| C, F · authorization and existing commands | [CLI-IDENT-02, CLI-IO-01](../tests/regression/cli.md), [MIS-MSG-07](../tests/regression/missions.md) | Switch focus between same-role chats. Try a stale reply, a genuine `operator` member, a terminal write and a broadcast. Check stored recipients. |
| D · delivery | [MIS-DRAFT-05, MIS-WAIT-02, MIS-MSG-06](../tests/regression/missions.md) | Repeat the direct-chat holds independently. Restart with unread mail in an isolated development instance. Compare the original ID, draft, notice and read position. |
| E · escalation | [MIS-ASK-02, MIS-LINK-02](../tests/regression/missions.md), [CLI-FEED-02, CLI-WAIT-01](../tests/regression/cli.md) | Use `--human` for existing human-flow expectations. Compare ordinary operator answer, timeout, escalation, reports off and unlinked behavior. Capture the question ID, single human alert, phase and final answer. |

Cover the changed CLI and terminal paths on macOS and Windows. Use the [same-Mac two-host fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) for changed companion feed and attention paths. Record the candidate, command output, screenshots, message IDs and any platform gaps in the issue's [run record](../tests/README.md). No live run is implied by this plan.
