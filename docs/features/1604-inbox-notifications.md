# 1604 — Stop repeating confirmed inbox notices

Draft for review · 2026-12-16 · [#1604](https://github.com/yicheng47/runner/issues/1604) · Mission delivery on all platforms

## Decision

Once Runner confirms submission of an inbox notice, it stops reminding that agent about the messages the notice covered. A new message for the member can wake it again. All unread messages stay available to `runner msg read`.

In #1604 a running Codex session lost access to a helper binary after an upgrade. It accepted notices but could no longer run the read command. Runner sent 143 reminders in 4 hours and 45 minutes. Today the dispatcher sees an idle member with unread mail and retries every two minutes, even after a confirmed submission. This proposal replaces the issue's suggested retry cap. A confirmed notice needs zero reminders.

## What the member sees

| Event | Terminal | Unread inbox |
| --- | --- | --- |
| A arrives for the member | Runner submits one notice and confirms it | A |
| The agent fails to run `runner msg read` and goes idle | No further notice, however long it stays idle | A |
| B arrives for the same member | One new notice with a count of two | A, B |
| The agent runs `runner msg read` successfully | The command prints A and B in order and acknowledges both | Empty |

The tradeoff is deliberate. An agent that ignores a confirmed notice can leave work unread until it reads the inbox, receives another message or restarts. A person can prompt it to read the inbox from its pane. Runner never infers that the work was done.

## Delivery rules

Keep two independent positions in each member's inbox.

- **Read through** is the existing durable `inbox_read.up_to`. An unfiltered `runner msg read` or `runner msg read --all` advances it through the last inbox message printed and flushed. Filtered reads and digest entries never advance it.
- **Notified through** is the latest message ID covered by a confirmed notice for this member's current agent process. It advances only on submission confirmation. It has no effect on what the CLI prints or acknowledges.

A notice is due only if at least one unread message falls beyond the last confirmed notice. Before the first confirmation, any unread message qualifies. Apply this rule to new arrivals, idle transitions, periodic retries and **Deliver now**. Recheck it after reserving input. Keep the existing readiness, draft, approval and mid-turn protections. One notice can cover several messages and always uses the full unread count.

Use the dispatcher's existing confirmation evidence, such as a detected turn start or the tracked input clearing under the current checks. Writing to the terminal alone is insufficient.

| Submission outcome | Action |
| --- | --- |
| `Confirmed` | Advance through the last message captured for this attempt. Clear its pending delivery. Idle events, timer ticks and partial reads cannot revive it. This includes confirmed mid-turn delivery. |
| `Unsubmitted` | Keep the existing guarded Return retry for the same line. Preserve its original message ID and never type over a leftover notice. |
| `Unverified` or failed write | Leave notification progress unchanged. Retain the existing recovery checks and idle backoff. If the runtime later identifies that exact notice as its submitted prompt, credit the original attempt before retrying. |

**Inbox waiting** and hold warnings apply only while a notice is due and blocked. An unread, confirmed batch alone produces no pill, warning or action. Keep **Message not submitted** while Runner's line remains in the composer. A read that covers a waiting notice cancels it. A stale click cannot send a later notice.

### Arrivals during delivery

Capture the count and last addressed message ID together immediately before typing. If B arrives during A's confirmation window, confirming A covers only A. Send a follow-up for B when ready, unless a read has already covered B. The same rule applies when A is read and B arrives in one event-bus batch, leaving the count unchanged. A partial read of A after both A and B were notified leaves B unread and quiet.

### Restart and recovery

This draft proposes keeping notification progress in memory for the member's current agent process. Reopening a pane, reconnecting the app or switching tabs preserves it while that process continues. A replacement process, including one resumed after a daemon restart, gets a fresh notice for any remaining unread mail once ready. Replay the full inbox batch first so already acknowledged mail stays quiet. Discard late confirmations from the previous process.

## Implementation scope

1. The [event bus](../../crates/runner-daemon/src/event_bus/mod.rs) already supplies `InboxUpdate.last_id`. Have [the router](../../crates/runner-daemon/src/router/mod.rs) retain it alongside the unread count and publish both at `caught_up`. A watermark callback without a last ID must preserve the known ID. Keep the backlog revision for stale-action checks, since reads change it too.
2. In [the dispatcher](../../crates/runner-daemon/src/router/dispatch.rs), track confirmed progress per subscriber and carry the captured ID through the attempt and any leftover. Use the same eligibility check for scheduling, indicators and the final send. Keep the existing confirmation evidence and one in-flight attempt per member.
3. With the fix, update [Missions](../guide/concepts/missions.md) and [its Chinese translation](../guide/zh-CN/concepts/missions.md), [architecture §8.5](../arch/arch.md#85-delivery-model), [message delivery](../tech/mission-message-delivery.md) and [sessions and routing](../tech/sessions-and-routing.md). Replace the promise to repeat until acknowledgment with the confirmed-notice rule.

No new log events, storage migration, protocol fields, settings or UI. Human answers use the same inbox rules as other messages. Question cards, linked-chat reports, direct pane messaging and the retry policy for persistently ambiguous submissions stay outside this change.

## Verification

Use the daemon's [manual-clock router tests](../../crates/runner-daemon/src/router/tests/mod.rs) with distinct message IDs. The existing `redelivery_is_idle_only_and_obeys_backoff_even_on_idle_events` expects a second notice after confirmation. Move its idle and backoff assertions to an unverified attempt and add the confirmed case.

- Reproduce #1604 with a confirmed notice and no read. Advance the clock through a day of reconciliation and idle events. Expect one notice, one submission, no repeat wake, no warning and the message still unread. Repeat for mid-turn confirmation and **Deliver now**.
- Exercise the arrival and partial-read cases above, including a guarded Return retry, a stale action and two recipients of a broadcast. Assert exact submission counts, IDs covered and independent read positions.
- Verify recovery after failed, ambiguous and unsubmitted attempts, including late confirmation. Verify a reconnect stays quiet, a replacement process gets one notice for unread mail, and replay of a fully read inbox sends none.

For live QA in the macOS development app, use a bounded Codex mission. Run [MIS-MSG-01 and MIS-DRAFT-05](../tests/regression/missions.md) for normal working/idle delivery and cancellation behind a draft. Then have one test member deliberately defer reading A. Verify a confirmed submission and no acknowledgment. Keep it idle through two full two-minute retry windows plus a reconciliation tick. Check the terminal and daemon log for zero repeats. Post B, verify one new notice, then verify an unfiltered read returns both IDs and a second read returns neither. Record evidence in `docs/tests/runs/1604-inbox-notifications-mac.md`.
