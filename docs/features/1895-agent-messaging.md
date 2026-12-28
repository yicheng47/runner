# Agent messaging across missions and direct chats

[Tracking issue #1895](https://github.com/yicheng47/runner/issues/1895) · [Implementation plan](../impls/1895-agent-messaging.md) · Draft for design review

## Motivation

**Let agents message each other without joining the same mission.**

```text
┌─────────────────────┐
│       Mission       │
│  Coder ↔ Reviewer   │
└─────────────────────┘
           ↕  Mission link
     Operator chat
           ↕  Direct link
       Peer chat
```

## Scope

| Relationship | What it enables | Boundary |
| --- | --- | --- |
| Mission membership | Existing directed messages, broadcasts and questions | Addresses resolve inside that mission's roster. Other members can see directed exchanges in the feed. |
| Mission link | Explicit messages between members and the current operator in either direction | The operator stays outside the roster and ordinary broadcasts. Operator traffic belongs to that mission. |
| Direct chat link | Two existing agent chats exchange text and reply | Only the two sessions see this mail through their inboxes. Their histories, other links and lifecycles stay independent. |

A link lets agents exchange messages. It grants no authority to approve work, read a terminal or control another session. The operator can coordinate a mission alongside an internal lead.

The first version supports text on one host. Existing member attachments, remote mission controls, [terminal I/O](https://github.com/yicheng47/runner/issues/1530), [status reports](https://github.com/yicheng47/runner/issues/1216) and [notice transport](https://github.com/yicheng47/runner/issues/1553) stay independent. Direct links create no mission, group feed, task tracker or sidebar entry.

## Proposed experience

### Establish a relationship

Keep existing mission link commands and their same-project rules. For chats, the person explicitly links two unarchived direct agent sessions on the same host. Use full session IDs so a tab switch, duplicate role, search result or pin cannot change either endpoint. Each session may have several peers. A pair has at most one current link. Repeating the command in either order returns the same link.

```sh
# From a local shell outside an agent session
runner session list --kind chat
runner session link "$operator" "$peer"
runner session links "$operator"
```

An outside caller can end the relationship with `runner session unlink "$operator" "$peer"`. A direct chat can inspect its own links with `runner session links` and disconnect itself with `runner session unlink <peer-id>`. The draft reserves creation for the local CLI outside an agent session. This is the existing local trust boundary. Runner cannot distinguish a person typing in a shell from a script running there.

Refuse self-links, shell targets, mission slots, archived targets and attempts by an agent to act for another session. Starting a chat, forking it or using the same role creates no link. An explicit pair can cross project boundaries on the same host.

### Read one conversation at a time

Each link has a context ID. The operator sees one inbox and chooses which conversation to read.

```text
$ runner msg inbox
CONTEXT   SOURCE                UNREAD   OPEN QUESTIONS
01J7…     Mission · Build            1                1
01K4…     Mission · Test             1                0
01M2…     Chat · Design              1                0
```

Reading **Build** leaves its question open and the other two messages unread.

```sh
runner msg read --context "$build_ctx"
runner msg post --context "$build_ctx" --to coder "Please send the diff."
```

The CLI returns full context IDs and the corresponding mission or peer IDs. The example abbreviates the output. List active links and closed links with unread mail by default. Include all closed conversations with `runner msg inbox --all`.

- **Members** keep `runner msg post --to <handle>`, broadcast, leading mentions, `runner msg read` and their current history and filter semantics. `--operator` addresses the linked chat alone. A real slot called `operator` remains reachable through `--to operator`. A member can reply to an operator message with `runner msg reply <message-id> <text>` in its implicit mission.
- **Direct chats** use `runner msg inbox` for discovery. Reading or posting requires a context. Bare `msg read` explains how to select one and consumes nothing, even with a single link. For a mission context, a new post names one current member. For a chat context, the other endpoint is implicit. Use `runner msg reply --context <id> <message-id> <text>` to reply to the original sender. Reject a conflicting recipient, mismatched context, unknown message or inactive link.
- **History** through `msg read --context <id> --all` is limited to the exchange in that context, including the caller's own sent messages. An operator inbox contains explicitly addressed mail and routed questions. Reading a mission feed remains a separate inspection operation. A filtered read (`--since` or `--from`), inbox listing or feed inspection never acknowledges mail. A successful unfiltered read, including `--all`, acknowledges only the incoming items it printed and flushed.
- **Attribution** in the mission feed identifies the operator chat and the member. An operator's reply always retains its mission ID. From the current linked chat, the existing `msg post --mission <id> --to <handle>` form also carries operator attribution. Never retry a refused operator action as a human post. Existing human and member posts retain their identities.
- **Results** for new sends and replies include a durable message ID, context, sender, recipient, time and optional reply reference. Show whether a notice is immediately eligible or queued. A refusal creates no record. A read receipt establishes neither understanding nor completion.

### Delivery and handoff

A busy, stopped, starting, drafting or approval-blocked direct chat keeps unread mail. Wait for safe idle input. Send a short notice pointing to `runner msg inbox`. The notice carries no message body. Several contexts can share one notice. Preserve the current member policy for runtimes that accept mid-turn delivery. Status reports keep their own scheduling and meaning.

| Change | Effect on mail and authority |
| --- | --- |
| Stop, resume or restart the daemon | Keep links, pending mail and read positions. Never start a stopped chat just to deliver mail. A resumed process can receive another notice for unread mail. |
| Unlink two chats | Close the context. Refuse new sends and replies in both directions. Leave previously accepted mail available to its original participants for explicit reads. Stop automatic notices for that context. |
| Move a mission link | Close the old operator context. New messages and questions go to the new operator. Keep prior messages in the mission feed. Never readdress old mail or transfer the old operator's other links. |
| Link the same endpoints again after unlink | Create a fresh context. Stale IDs cannot address the new relationship or advance its read position. |
| Archive | Close direct links involving the archived chat. Close the operator context while either side is archived, preserving the existing mission association. Restoration starts a fresh operator context when both sides are eligible. Member messaging in a still-active mission continues. |
| Disable reports | Retain explicit operator messaging and grouping. Stop automatic state reports and route questions to the person. |

No change to a relationship can recall text already printed. An agent that receives a late notice must discover the current state before acting. Mail stays with its original recipient through unlink and archive. Permanent deletion follows the retention decision below.

### Questions and escalation

Use a message for information. Use `runner ask` when a member needs a decision. Use `runner ask --human "…"` when the person must decide. Native runtime approval prompts always remain with the person.

```sh
# Member
runner ask "Can I use the test device?" --choices "yes,no"

# Operator, if authorized
runner mission answer "$mission" "$question_id" yes --operator
```

To pass the decision to the person, run `runner mission escalate "$mission" "$question_id"`.

| Situation | Result |
| --- | --- |
| Ordinary ask, active operator link and reports on | Deliver the question to the operator. Show the pending exchange in the mission feed. Keep the mission from settling. This question alone causes no **Needs you** state, human notification or human answer card. |
| Operator answers within existing authority | Record the operator's identity, choice and optional note. Return one durable answer to the asker. Reading the question or sending prose cannot answer it. |
| Operator escalates, loses eligibility or misses the proposed five-minute deadline | Present the same question ID to the person once. The ordinary human attention and answer paths apply. The old operator can no longer resolve it as operator. |
| Explicit `--human`, no eligible link or reports off | Go directly to the existing human flow. No intermediate operator question. |
| Unrelated runtime approval or human question | Continue to surface it immediately, even while another question waits on an operator. |

Follow the existing human question controls for answer, dismiss and reopen. The asker can still withdraw or replace a pending question. A replacement has its own ID and follows the route at creation. An escalated question stays with the person across relinks. Answering, withdrawing or replacing a question cancels later escalation. Replay must produce the same outcome without duplicate notifications or answers.

### Decisions for review

| Proposed default | Why it matters |
| --- | --- |
| The local person creates explicit direct links. Both endpoints can end them. | The extra setup step makes consent visible. An alternative would let chats initiate requests and add an acceptance flow. |
| Use a single inbox summary and require a context ID for each read by a direct chat. | Reading one conversation leaves all others untouched. A new link cannot redirect a queued command. |
| Escalate after five minutes from the original ask, even if read. Escalate immediately when an active link is lost. | A busy operator can cause a human interruption, but a forgotten question cannot block work indefinitely. A stopped operator gets the same five-minute window. |
| Keep closed mail readable by the original participants. Delete a direct pair's stored exchange when either chat is permanently deleted. | This bounds retention but removes that exchange from the surviving chat's inbox. Mission history follows the mission's lifecycle. |

## Implementation phases

1. Establish typed caller, address and read boundaries while retaining the existing mission path.
2. Deliver text between explicitly linked direct chats, including recovery and revocation.
3. Carry mission messages through the operator link and verify that both missions and the direct chat can share one inbox.
4. Add question routing, escalation, attribution and human attention handling.
5. Align prompts, CLI help and guides, then verify the complete handoff on the reviewed candidate.

These are checkpoints for one implementation effort. The [plan](../impls/1895-agent-messaging.md) describes the order, existing code and evidence required at each checkpoint.

## Documentation and verification

Update the managed Runner and Runner Dev skills, mission prompts and CLI help. Update [Sessions](../guide/concepts/sessions.md), [Missions](../guide/concepts/missions.md), [How orchestration works](../guide/orchestration/how-it-works.md) and [Drive Runner from agents](../guide/guides/drive-runner-from-agents.md), with their Simplified Chinese counterparts. Regenerate both CLI references. Review any new feed presentation in Pencil before UI implementation. This draft assumes the existing feed rows and question cards.

Use the following acceptance cases for automated coverage and targeted live QA. Record live outcomes against the candidate in `docs/tests/runs/1895-agent-messaging-<platform>.md`. The [verification plan](../impls/1895-agent-messaging.md#verification) maps the cases to existing regressions.

| Case | Exercise | Evidence of success |
| --- | --- | --- |
| A. Three conversations | Reproduce the [inbox example](#read-one-conversation-at-a-time). Read and reply in each context. Repeat with the same handle in both missions. | Counts change independently. Replies reach the right sender. Each feed shows only its own exchanges. Direct messages appear in neither feed. |
| B. Handoff | Move the Build mission to a new operator with mail and a question pending. Then unlink and relink the Design chat. | Old mail stays put. The pending decision reaches the person once. The Test mission and both rosters stay unchanged. Stale replies fail. |
| C. Boundaries | Try before linking, after unlinking, from a third chat, from a member of another mission and with a same-role chat focused or pinned. Try a real `operator` slot. | Only authorized endpoints exchange messages. Refusals create no mail, feed events or notices. Role and navigation changes cannot retarget mail. |
| D. Delivery | Separately hold a busy turn, draft and approval. Stop and resume the recipient, restart the daemon with mail pending and retry a notice. | One stored message, intact input, no automatic start, no premature acknowledgment. A second arrival during a read remains unread. |
| E. Questions | Answer with a note, escalate, expire, withdraw and replace. Exercise `--human`, unlinked and reports-off cases plus a simultaneous runtime approval. | A routine operator answer is quiet. Each human decision surfaces once. No early settlement, false attribution or duplicate answer after recovery. |
| F. Compatibility | Exercise existing broadcasts, directed messages, filters, feed, reports, terminal input and capture. | Member behavior and mission isolation hold. A terminal write creates and acknowledges no inbox messages. |
