# Agent messaging and delivery

[Umbrella #1899](https://github.com/yicheng47/runner/issues/1899) · [Orchestration model](../../tech/orchestration-model.md) · [How delivery works today](../../tech/mission-message-delivery.md)

**A mission defines the work. A link lets agents talk.** Suppose a mission’s operator sends “The parser fails on empty input” while the coder is running tests. The message goes into the coder’s inbox immediately, even if the notice has to wait.

```text
Operator ── post ──▶ Coder’s inbox ◀── read ── Coder     #1895
                          │
                          └── Pending notice
                                ├── When can it arrive?  #1108
                                └── How does it arrive?  #1553
```

The coder can run `runner msg read` before the notice goes out. A successful unfiltered read advances the read position and cancels any pending notice for the messages it covered.

## Phase 1 · Messaging [#1895](https://github.com/yicheng47/runner/issues/1895)

**Ship this phase on its own in 0.24.** Keep the current delivery rules and terminal transport. Direct chats wait for safe idle input. Mission members keep their runtime’s existing mid-turn behavior.

Follow the [feature spec](../../features/1895-agent-messaging.md) and [implementation plan](../1895-agent-messaging.md). All five checkpoints belong to this phase. Verify the caller and route, connect two existing chats, add the mission operator, route questions and escalation, then integrate the CLI, app and guides.

**Done when** an operator can read and reply to a mission member and a peer chat independently. A routine question can stay with the operator, and an escalated question reaches the person once. Moving the mission to a new operator leaves the peer conversation intact. A restart with a notice pending preserves the message and its read position.

## Phase 2 · Delivery policy [#1108](https://github.com/yicheng47/runner/issues/1108)

Let the person choose whether a working mission member may receive a new inbox notice. Start with the current runtime defaults and an idle-only option. Apply the choice when checking readiness and again before reserving input. Keep startup, draft, typing and approval holds in force.

**Done when** the same message reaches the same inbox under either setting. On a runtime that supports mid-turn delivery, only the timing of the notice changes. Direct chats still wait for idle.

## Phase 3 · Delivery transport [#1553](https://github.com/yicheng47/runner/issues/1553)

Test a runtime-native channel for inbox notices and mission reports. Verify it can reach an idle agent and respect the delivery policy during a turn. Keep the existing terminal path for runtimes without a suitable channel.

**Done when** a supported runtime receives notices without timed keystrokes or screen scraping. A retry never creates another message, and transport confirmation never marks mail read.

## Why this order

Phase 1 gives agents a durable way to communicate using the delivery path Runner already has. Test the interruption rules on that path in Phase 2, then run the same tests against the new channel in Phase 3. The last two phases are backlog proposals and can proceed independently.
