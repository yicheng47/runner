# Agent messaging and delivery

[Umbrella #1899](https://github.com/yicheng47/runner/issues/1899) · [Orchestration model](../../tech/orchestration-model.md) · [How delivery works today](../../tech/mission-message-delivery.md)

A direct chat can ask another chat about a parser while that agent is busy. Runner stores the message immediately. The recipient can read it before a notice arrives.

```text
Parser chat ── msg send --session ──▶ Design chat's inbox    #1895
                                             │
                                             └── Pending notice
                                                  ├── When can it arrive?  #1108
                                                  └── How does it arrive?  #1553
```

## Phase 1 · Direct messages [#1895](https://github.com/yicheng47/runner/issues/1895)

**Ship this phase on its own in 0.24.** Follow the [feature spec](../../features/1895-agent-messaging.md) and [implementation plan](../1895-agent-messaging.md). Agents can message any eligible direct chat on the same host by session ID, including across projects. The first message starts the conversation. Direct chat notices wait for safe idle input. Mission members keep their runtime’s existing mid-turn behavior.

**Done when** a chat can exchange messages with two peers, read one conversation without touching the other and reply by message ID. Restarting with mail pending preserves history and unread state. Archive suspends delivery and restoration resumes the same conversation.

Explicit chat links, relationship permissions, operator messaging and escalation are separate design work. The [orchestration model](../../tech/orchestration-model.md#proposed-messaging-boundaries), [#1751](https://github.com/yicheng47/runner/issues/1751) and [#1695](https://github.com/yicheng47/runner/issues/1695) describe the earlier handoff and question-routing proposals.

## Phase 2 · Delivery policy [#1108](https://github.com/yicheng47/runner/issues/1108)

Let the person choose whether a working mission member may receive a new inbox notice. Start with the current runtime defaults and an idle-only option. Apply the choice when checking readiness and again before reserving input. Keep startup, draft, typing and approval holds in force.

**Done when** the same message reaches the same inbox under either setting. On a runtime that supports mid-turn delivery, only the timing of the notice changes. Direct chats still wait for idle.

## Phase 3 · Delivery transport [#1553](https://github.com/yicheng47/runner/issues/1553)

Test a runtime-native channel for inbox notices and mission reports. Verify it can reach an idle agent and respect the delivery policy during a turn. Keep the existing terminal path for runtimes without a suitable channel.

**Done when** a supported runtime receives notices without timed keystrokes or screen scraping. A retry never creates another message, and transport confirmation never marks mail read.

## Why this order

Phase 1 gives agents a durable way to communicate using the delivery path Runner already has. Test the interruption rules on that path in Phase 2, then run the same tests against the new channel in Phase 3. The last two phases are backlog proposals and can proceed independently.
