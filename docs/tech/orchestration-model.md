# Runner's orchestration model

An **agent** does work. A **mission** is a unit of work. The person using Runner can ask an agent to oversee a mission, contribute to it, or do both.

A handoff tests the model. Can someone else take over coordination while the team keeps working, the history stays accurate and messages still reach the right recipients?

This note follows Runner `main` at `6198942661` on 2026-12-28. The last two sections record the original proposal for explicit links, operator messaging and escalation. Those ideas are deferred. The current [#1895 spec](../features/1895-agent-messaging.md) covers direct messages between existing chats on the same host.

## Who manages the work?

Suppose a direct chat called **Planning** starts a mission to change a parser. The mission has three members. The `lead` coordinates the work, the `coder` changes the parser and the `reviewer` checks compatibility. Later, the person asks a different direct chat, **Release**, to follow the rollout and tell them when a decision is needed. They move the mission link to Release.

```text
Planning ── started ──▶ Parser migration ── reports to ──▶ Release
                         │
                         ├── lead
                         ├── coder
                         └── reviewer
```

Both the lead and Release manage the migration. The lead coordinates the review from inside the roster through ordinary member messages. Release follows this mission alongside several others through reports. The name `lead` is just a slot handle. The [roster format](../../crates/runner-core/src/mission_roster.rs) ignores the legacy lead flag.

**Responsibility attaches to work.** The lead is accountable for getting this change reviewed. That says nothing about who directs the reviewer's work on another project. Giving the reviewer responsibility for the next handoff takes an instruction. Giving a new agent a seat on the team takes a roster change.

Four independent questions guide the implementation.

| Concept | Question |
| --- | --- |
| Creation | Who started this mission or launched this agent? |
| Membership | Who participates in this mission now? |
| Communication | Who may exchange messages, and in which context? |
| Subscription | Who should hear about a change in the mission's state? |

Terms like *manager* and *subagent* describe how people combine these capabilities with a brief. Calling an agent a manager confers no extra permissions.

## What Runner records today

Start with the [domain types](../../crates/runner-core/src/protocol/model.rs) and the [SQLite schema](../../crates/runner-daemon/migrations/schema.sql). A role defines how to launch an agent. A crew defines a reusable set of slots and team conventions. A mission can start from a crew or start empty and acquire members later.

| Question | Where to look | What the answer means |
| --- | --- | --- |
| Which agent is this? | `sessions.id` for an agent session | Two chats launched from the same role have distinct identities. A session can outlive its current PTY process. |
| Which work is this? | `missions.id`, its goal, working directory and event log | Two runs of the same crew have separate goals, rosters and histories. |
| Who started the mission? | `mission_start` event, optional `payload.started_by` | The initiating direct chat's ID and title at launch. Relinking preserves this history. |
| Who participates now? | The mission's [`roster.json`](../../crates/runner-daemon/src/ops/mission/roster.rs), joined to sessions by `mission_id` and `slot_id` | A slot handle addresses a member within that mission. A removed member's session row can remain in the database. |
| Which chat is linked? | `missions.linked_session_id` | A mission can link to one direct chat at a time. A chat can have several linked missions. The link also groups the mission with the chat in the sidebar. |
| Who gets automatic reports? | The current link and `missions.report_to_chat` | The linked chat receives selected state changes when reports are enabled. A link can exist with reports off. |

There is a useful distinction between “A launched B” and “A started the mission that B joined.” Runner records the latter when a direct chat starts a mission. [Mission start](../../crates/runner-daemon/src/ops/mission.rs) accepts `started_by_session_id` as input and writes the starter into the event log. [Mission status](../../crates/runner-daemon/src/ops/mission/feed.rs) reads it back. The sessions table has no general parent pointer.

### Follow the handoff

Suppose Planning and Release are unarchived direct agent chats in the same project. Follow the [link operations and tests](../../crates/runner-daemon/src/ops/mission/link.rs) through these four steps. The same three members keep working throughout.

| Action | Recorded starter | Linked chat | Destination for automatic reports |
| --- | --- | --- | --- |
| Planning starts the mission with defaults | Planning | Planning | Planning |
| Move the link to Release | Planning | Release | Release |
| Set the local link to Release with `--no-report` | Planning | Release | None |
| Unlink the mission | Planning | None | None |

The original starter and the current link can even differ at creation. A direct chat that explicitly starts a mission in another project is recorded as its starter. The project boundary prevents automatic linking.

## What crosses each boundary today?

Three operations can put text in a terminal. Each offers a different guarantee.

| Operation | What Runner does | What the caller can conclude |
| --- | --- | --- |
| [Terminal I/O](../../crates/runner-daemon/src/ops/session/pane_io.rs) | `session capture` reads terminal output. `session send` writes input to a live session subject to the caller's scope and input checks. | A successful write means the PTY accepted bytes. It creates no inbox entry or reply address. |
| [Member message](./mission-message-delivery.md) | `runner msg post --to reviewer "Check compatibility"` appends an addressed event to the mission log. The reviewer gets an inbox notice and reads the message through the CLI. | An unfiltered read acknowledges successfully printed inbox messages. The reviewer still needs to communicate the review outcome. |
| [Mission report](../../crates/runner-daemon/src/ops/mission/report.rs) | Runner derives the mission's state and sends a short pointer to the linked chat. The [report dispatcher](../../crates/runner-daemon/src/router/report.rs) can replace a pending update with a newer one. | A `Settled` report tells Release that activity has quieted down. Release still needs to check the reviewer's verdict. |

The lead's [CLI](../../crates/runner-cli/src/msg.rs) writes the request directly to `events.ndjson`. The [event bus](../../crates/runner-daemon/src/event_bus/mod.rs) builds the reviewer's unread count from messages and read acknowledgments in that log. Addressing controls whose inbox receives a message. Other members can still see the request in the mission feed.

Release can inspect the feed and post from outside the mission with `runner msg post --mission <id> --to lead "..."`. This path is available independently of the link and defaults to human attribution. Release still lacks a roster handle and a member inbox. The [CLI dispatcher](../../crates/runner-cli/src/command.rs) restricts a member's posts to its own mission and reserves `runner msg read` for members.

## Proposed messaging boundaries

Return to the moment when Release has the mission link and reports are enabled. Consider two questions about the same parser change.

**“Ask Release whether to keep the compatibility flag for this rollout.”** The lead would address the mission's linked operator. Runner would resolve that address through the mission link, retain the mission ID and attribute the reply to the operator. Release could distinguish questions from several missions. The proposal also routes eligible questions to the operator first, with a path to the person for decisions that require them. Unlinked missions and missions with reports disabled keep the current human question route.

**“Ask the original parser chat why empty fields are valid.”** Release could use an explicit link to that existing direct chat. Either chat could send selected text and reply. Each keeps its own history and lifecycle. Unlinking closes the route for new messages and replies. The parser chat gains no access through that link to the migration feed, its members or the other missions Release follows.

The distinction matters on the next handoff. Moving the mission link changes where a new operator question goes. The direct link between Release and the parser chat stays with those two sessions. The new operator would need its own relationship with the parser chat to message it directly.

**When is a one-member mission useful?** If Release delegates a compatibility audit that needs its own goal, progress reports and reviewable record, the audit merits a mission even with one worker. If Release needs the rationale from a specific conversation, the value lies in reaching that existing chat. The number of agents is the same in both cases.

## What to share in the implementation

**Resolve the recipient in context, then reuse the delivery rules.** The two kinds of link have different endpoints. A mission link selects one chat for a unit of work. A chat link connects two independent sessions. Sharing delivery code requires neither a common link table nor a hidden one-member mission.

1. **Check the route.** Resolve the caller and recipient and check the relevant membership or link. The [mission protocol](../../crates/runner-core/src/protocol/mission.rs) treats `RUNNER_SESSION_ID` as an address. Establish the caller's right to use that route separately, including on replies. Preserve the mission ID for mission traffic.
2. **Record the message.** Persist the sender, recipient, text and reply reference before confirming acceptance. Keep mission history in its existing log. Direct mail needs durable per-session inboxes without creating a mission.
3. **Notify when ready.** Reuse the [session readiness checks](../../crates/runner-daemon/src/session/manager/mod.rs) for startup, drafts and pending approvals. The [mission dispatcher](../../crates/runner-daemon/src/router/dispatch.rs) can notify some runtimes mid-turn. The direct-chat proposal waits for idle. A notification retry must leave the stored message count unchanged.
4. **Acknowledge the read.** Keep unread state across process restarts. Advance it only for the messages a successful unfiltered read returned to that recipient. Reading one mission's mail must leave other missions and direct mail untouched.

Both kinds of links can share these rules while keeping separate histories. The design still needs to settle who may establish a chat link, what happens to unread mail when a link moves or disappears, and how a chat that receives both kinds of mail selects what to read.

For a new orchestration pattern, ask **what must Runner remember or enforce when the agents' instructions change?** A different review lead can use the same roster and inboxes. A different report destination needs a link change. Consulting an existing chat outside the mission needs a new communication route.
