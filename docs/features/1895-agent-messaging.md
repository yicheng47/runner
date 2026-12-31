# Direct messages between agent chats

[Tracking issue #1895](https://github.com/yicheng47/runner/issues/1895) · [Implementation plan](../impls/1895-agent-messaging.md) · Draft for design review

## Motivation

A coding agent wants to ask the existing Design chat why a parser accepts empty fields. Today someone has to relay the question or write into Design's terminal. The first option interrupts the person. The second can disturb input and gives the sender no durable reply path.

**Let two existing chats exchange text by session ID.** The first accepted message starts their conversation. Either chat can return to it after a restart.

## Scope

- Any two distinct, unarchived direct agent chats on the same Runner host can exchange text by default, even across projects. The sending agent chooses whom to message by session ID. A stopped recipient can still receive mail.
- Runner trusts `RUNNER_SESSION_ID` as the caller for every DM command. `--session` selects a peer by full ID. Reject missing, unknown or archived callers, shell and mission sessions, and remote CLI requests.
- Scope inboxes, reads, acknowledgments and replies to the caller's exchanges. Sending a DM grants no access to the other chat's transcript, terminal, missions or approvals. A fork has its own session ID and starts with no DMs.
- Keep mission messages in their existing Feed and event log. Existing mission links, report settings, question routing, human approvals and settlement keep their current behavior.

V1 assumes trusted local processes. A process that sets `RUNNER_SESSION_ID` to another eligible chat's ID can read and send DMs as that chat. Runner does not authenticate the calling process.

Explicit chat links, relationship permissions, member-to-operator messages and operator escalation belong in a separate design discussion. The earlier proposals are recorded in [#1751](https://github.com/yicheng47/runner/issues/1751) and [#1695](https://github.com/yicheng47/runner/issues/1695). This issue adds no group chat, sidebar entry or message attachments.

## CLI

### Send a message

Use `runner session list --kind chat` to find the peer's full session ID. Sending requires no link, mission setup or permission prompt.

```sh
runner msg send --session "$design" "Why do we accept empty fields?"
```

Store the message before returning its ID, sender, recipient, timestamp, optional reply reference and notice status. A queued notice means the message is already stored. Never resend to force a notification. A refusal creates no record. If the outcome is unknown, inspect history before sending again.

### Read one conversation at a time

The Design chat can see messages from Parser and Release. The inbox prints full peer session IDs, abbreviated here.

```text
$ runner msg inbox
SCOPE             NAME      UNREAD
--session 01J7…   Parser         2
--session 01K4…   Release        1
```

```sh
runner msg read --session "$parser"
runner msg reply "$message_id" "Older exports use an empty field for an unknown value."
runner msg read --session "$parser" --all
```

- `inbox` lists peers with at least one exchanged message, including conversations with zero unread or only outgoing mail. Sort by latest message first. Listing never marks mail read.
- `read --session` returns unread incoming messages from that peer in ID order. The first read above leaves Release's count unchanged. `--all` includes retained messages in both directions.
- With `--since <message-id>`, show all retained incoming messages after that ID, including previously read messages. Add `--all` to show both directions. The cursor must belong to the pair. Neither filtered form marks anything read.
- A read without `--since` marks incoming messages read only after all output has printed and flushed successfully. Messages arriving after the read begins stay unread.
- `reply <message-id> <text>` looks up an incoming DM, rechecks eligibility and sends a new DM to the original sender. Reject unknown, outgoing, unrelated and mission IDs. Replying leaves read state and pending mission questions unchanged.

### Keep CLI scopes distinct

| Operation | Meaning |
| --- | --- |
| `runner msg send --session <peer-id> <text>` | Private DM to one chat. Leading mentions are plain text. |
| `runner msg read --session <peer-id>` | Read only that peer's DMs. |
| `runner msg send --mission <id> [--to <handle>] <text>` | Use existing mission posting rules. A directed message is still visible in the Feed. |
| `runner msg read --mission <id>` | Existing member read in the caller's own mission. Operators continue to inspect the Feed with `runner mission feed`. |

Keep `runner msg post` as a compatibility alias for `send`. Preserve existing mission permissions, attribution, attachments, broadcasts, repeated `--to`, leading mentions, filters and output. Members can still omit their mission scope. No mission gains a new recipient or reply route.

Reject mixed scopes, bare sends or reads from a direct chat, and scope or recipient overrides on replies. Reject blank DM text, attachments, sender overrides, `--to` and `--from` on DMs. Never infer a peer from focus. Keep `runner session send` and `send-key` for terminal automation. Never use them as a fallback for messaging.

## Delivery and lifetime

A short notice points to `runner msg inbox` without exposing the body. Deliver it only when the chat is safely idle. Hold during startup, active work, typing, drafts, composition, pending approval and uncertain input state. A draft never times out for DM delivery. If the recipient reads the message first, cancel its pending notice. Retrying a notice cannot duplicate or acknowledge a message.

When a remote client controls the recipient's tab, the host can still store DMs and the recipient agent can read and reply. The host cannot see remote composition, so automatic notices wait until control returns to the host and input is safe, even if the remote user clears a draft. Viewing without taking control adds no hold. Runner never takes control to send a notice. The terminal controls in [#1813](https://github.com/yicheng47/runner/issues/1813) stay unchanged.

| Event | Result |
| --- | --- |
| Stop, resume or restart | Preserve history and unread state. Never start a stopped chat to notify it. Recheck unread mail and input safety on resume. |
| Archive either chat | Suspend sends, replies and automatic notices for the pair. The active chat can still read prior mail. Archiving leaves the retention schedule unchanged. |
| Restore | Resume with the remaining history and recheck unread mail when both chats are eligible. Restore never resets read dates or recovers expired messages. |
| Permanently delete either chat | Delete the chat and all its incoming and outgoing DMs together in the background, including unread messages. Surviving peers lose their shared exchanges with that chat. Other pairs and mission logs remain intact. |

### Local history

In **Settings → Storage → Automatic cleanup**, the **Keep direct messages** menu offers **7 days**, **30 days**, **90 days** and **Forever** on this computer. **Forever** is the default.

- Count from the recipient's first read. Background cleanup removes messages older than the selected period from both chats, including archived chats. Unread messages never expire.
- Before shortening the period, including moving from **Forever** to a fixed duration, preview how many existing messages would be removed. Cancel keeps the previous choice.
- Extending the period protects remaining history. **Forever** stops automatic cleanup. Neither action restores deleted messages. One-time cleanup and permanent chat deletion remain available.

Apply the existing 32 KiB mission text limit to each DM, including replies. Retention sets no fixed disk limit because unread mail and recent activity can still grow. If the local database cannot store a message, report the failure without claiming delivery. The [cleanup plan](../impls/1895-agent-messaging.md#local-history-cleanup) covers scheduling and space reuse.

An expired message can leave a newer reply in history. Keep the reply readable and mark the original unavailable. An expired reply target or `--since` cursor returns an error without sending or acknowledging anything. An empty conversation disappears from the inbox. The same two chats can exchange new messages immediately.

### Settings → Storage

Show one total for this computer. Break it down into **Missions**, **Direct messages** and **Other app data**. Each size counts toward the total once. Keep database details in the [implementation plan](../impls/1895-agent-messaging.md#4-measure-local-storage-and-review-cleanup). Refresh in the background when the page opens, on request and after cleanup. Mark incomplete results and offer a retry.

| Area | What the user sees | Cleanup |
| --- | --- | --- |
| Missions | Total size plus the count and size of archived missions. | **View in Archived** sits beside the count and opens the mission list. **Delete all** asks for confirmation to delete all archived missions on this computer. |
| Direct messages | Total size and how many messages were first read over 90 days ago. | **Delete all** applies only to those older messages. Confirm the count, the 90-day rule and the effect on both chats, including archived chats. Unread and newer messages stay. Disk usage may stay the same. Leave automatic cleanup unchanged. |
| Other app data | One size with a short explanation, such as “Settings, logs and space for new messages.” | Read-only. |

In Storage, both cleanup rows use a neutral **Delete all** button that opens a confirmation dialog. Give each button an accessible name that includes its target. The final red button names the count and item type, such as **Delete 8 missions** or **Delete 18,420 messages**.

Keep **Storage** and **Archived** as separate Settings tabs. **View in Archived** selects **Missions**, clears search and sorts the list largest first. Show the size on each mission row. Open the row to inspect history. Use **Restore** or **Delete** on the row to act on that mission. Storage has no second mission list.

In **Archived → Missions**, **Delete all N missions** covers only matching archived missions. With a search active, show **Delete N matches**. Confirm the count, size and permanent loss of the missions, their chats and attachments. Mission cleanup leaves active missions, direct chats and project files untouched.

In **All** and **Chats**, confirm only the matching items, with counts by type. When deleting direct chats, warn that their peers will lose all shared DMs, including unread mail. Disable deletion when nothing matches. Refresh both tabs after deletion or restore. If a mission is deleted but some files remain, show a warning and include those files in **Other app data**.

In the private design repo, `runner/desktop/specs/1895-agent-messaging.pen` shows Storage (`DMjEG`), Archived → Missions (`E5DaDf`, work card `shWqV`), search results (`hl4ww`) and the shared bulk confirmation (`qDIWj`). The alternative (`Szu9t`) places mission deletion only in Archived. The filter bug is tracked separately in [#1940](https://github.com/yicheng47/runner/issues/1940).

Automatic cleanup (`g2cYp`) shows **Forever** by default. See the open menu (`d44b6`), confirmation for a shorter period (`l0Hwv8`), **30 days** selected (`AWGWP`) and one-time message cleanup (`Km4tN`). Figures are illustrative.

## Implementation phases

1. Use `RUNNER_SESSION_ID` for scoped sends, reads, replies and inbox queries over one SQLite `messages` table. The two session IDs identify the conversation.
2. Connect safe notices, recovery and background cleanup. Keep the existing mission path intact.
3. Add Storage, retention settings, navigation to Archived and scoped cleanup as a separate UI step.
4. Update agent instructions, CLI help and guides, then verify the reviewed candidate.

## Documentation and verification

Update the managed Runner and Runner Dev skills, [Sessions](../guide/concepts/sessions.md), [Missions](../guide/concepts/missions.md), [How orchestration works](../guide/orchestration/how-it-works.md) and [Drive Runner from agents](../guide/guides/drive-runner-from-agents.md), including Simplified Chinese. Regenerate both CLI references. The [verification plan](../impls/1895-agent-messaging.md#verification) maps these cases to automated and live checks.

| Case | Exercise | Evidence of success |
| --- | --- | --- |
| A. Two peers | Send to two same-role chats on the host, one in the sender's project and one in another project. Switch tabs and pins. Read and reply across projects. | Both exchanges work without setup or approval. Only the selected session gets each DM. Counts and histories stay independent. No mission or Feed event appears. |
| B. Boundaries | Have a third chat use its own ID to read or reply to another pair's DM. Also try a missing or unknown caller ID, shell, mission member, self, archived recipient and conflicting flags. | The third chat sees only its own exchanges. Refusals leave messages, notices and read state unchanged. |
| C. Acknowledgment | Compare both `--since` forms, fail output, overlap reads and send during a large read. | Filtered reads preserve unread counts. Complete unfiltered reads acknowledge only incoming mail through the starting boundary. A later arrival stays unread. |
| D. Delivery | Hold a notice through work, a long-lived draft, approval, stop and daemon restart. Clear a remote draft while retaining control. Try reading during the hold and leaving a second DM unread. | No automatic input or ownership change during remote control. Reading cancels the first notice. After control returns and the composer is safe, only the unread mail triggers a notice. A linked mission's report stays independent. |
| E. Lifecycle | Fork, archive, restore and permanently delete an owned test chat with read and unread DMs. | A fork starts empty. Archiving removes nothing. Restore shows retained history. Successful deletion removes every exchange involving that chat and leaves other pairs intact. |
| F. Compatibility | Compare mission `send` and `post` with and without explicit scope. Exercise member reads, reports and terminal input. | Existing mission routing and isolation hold. Terminal writes never create or acknowledge DMs. |
| G. Local cleanup | Try all four choices, cancel a shorter period, restart Runner and extend the period during cleanup. Include old unread mail, a message first read today, archived history and a newer reply to an expired message. | The saved choice persists. The preview matches the chosen period. Only eligible read messages expire. Counts, surviving history and reply routing remain correct. |
| H. Storage | Open Archived from Storage, inspect a mission, restore one and search. Try individual deletion, filtered deletion under All, Missions and Chats and all archived missions from Storage. Test cancellation and partial failures. | Confirmed counts and sizes match the targets. Cancel changes nothing. Hidden and restored items survive. Both tabs refresh. Failed deletions remain retryable and leftover files are reported separately. |
