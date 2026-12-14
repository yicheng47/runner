# 1216 — Deliver waiting reports and inbox notices from the receiving pane

Draft for review · 2026-12-14 · [#1216](https://github.com/yicheng47/runner/issues/1216) · Desktop

## Motivation

During the review of #1701, Runner logged a draft hold on the linked chat. The settlement report arrived 65 minutes later, including time the machine spent asleep. The chat gave no indication that a report was waiting or how to release it.

Mission members already see **Inbox waiting**. Their **Submit / clear** button sends Return to the terminal, which can submit a draft even if the notice is no longer waiting. A person who sees a false warning wants Runner to try the waiting delivery. Give them that action in both places.

## Pencil design

The source is `runner/desktop/specs/1216-pane-delivery.pen` in the private design repo at `3ccbbfb`.

| Board | Frames |
| --- | --- |
| Pane delivery · Linked reports (`ICKt9`) | Draft (`vCLW9`), narrow split (`vJigq`), approval in Runner Light (`v7BvzO`), notice left in the composer (`okCOx`), delivery (`ZxFWR`) and neighboring chat (`y4rAy`) |
| Pane delivery · Deliver now (`nN03A`) | Linked chat (`dp8JZ`, pill `w0MO2`), mission member (`n2neV`, pill `Z3PhA`), apparently empty composer (`SXUGm`) and a future direct message (`jOZxr`) |

**Design decision** — Use **Deliver now** in both panes. One click asks the dispatcher to try one waiting delivery despite an inferred draft. The button sends no standalone Return, resets no draft state and has no Return shortcut. Normal terminal delivery still types and submits a notice, so it can submit an existing draft along with it.

## Scope

Key the indicator by the receiving session. Use Runner’s existing delivery readiness check across runtimes. A runtime’s native draft signal still takes precedence where available. The UI never infers a draft from terminal text or from an idle status. A future pane-to-pane message can use this same check and indicator, with its own label and count.

Preserve automatic inbox and report scheduling, draft heuristics, time limits and submission confirmation. The existing ten-minute limit on screen-observed drafts can still allow a notice to join a real draft. The indicator does not resolve that risk. Direct messaging, per-runtime delivery transports, stall detection and the CLI reporting portion of #1216 remain separate.

### What appears

Overlay one mail pill inside the receiving terminal, 12 px below the chat header or mission member tabs and 16 px from the right at default zoom. Reuse `cmp/InboxBlockedPill`, the theme warning color and the mission pane’s spacing. It takes no terminal rows, never takes focus on appearance and stays visible while the hold applies. There is no dismiss timer or system notification.

| Condition in the receiving pane | Pill | Action |
| --- | --- | --- |
| An inferred draft holds a linked report, even when the composer looks empty | **Report waiting** · A draft may be blocking delivery. | **Deliver now** |
| An inferred draft holds a mission member’s inbox notice | **Inbox waiting** · A draft may be blocking delivery. | **Deliver now** |
| A native editor signal confirms a draft | Corresponding waiting label · Send or clear your draft to receive it. | None |
| The receiving agent needs an approval or answer | Corresponding waiting label · Respond to the agent’s prompt to receive it. | None |
| Runner’s line remains in the composer after submission failed | **Message not submitted** · Check the input below. | None |
| Only startup, typing grace, an attempt in progress, a stopped session or a turn that must finish delays delivery | No pill | None |

For multiple items, show **Reports waiting (N)** for distinct missions or **Inbox waiting (N)** for a member’s unread messages. A click attempts the next applicable report or a single inbox notice covering the current unread count.

A prompt in the receiving pane takes precedence over all recovery actions. A mission’s own **Needs you** report may still be waiting behind a draft in the recipient.

Below 600 px of pane width at default zoom, hide the explanation first. If space is tighter, keep the label and count, hide the button before clipping, and expose the full reason in a tooltip and accessible description. Localize all strings.

### Deliver now

Show the action only when a draft inferred from terminal activity is the sole remaining obstacle. Use the same warning on hover, keyboard focus and in the accessible description.

- **Linked chat** — “Deliver this report now. Any draft may be sent with it.”
- **Mission member** — “Deliver the inbox notice now. Any draft may be sent with it.”

A click requests delivery for the displayed recipient and waiting item. The daemon rechecks both at reservation time. Discard a stale request if the session, controller, pending item or input revision changed. A cleared backlog or replaced report cannot transfer its override to a later item.

Only the inferred draft hold can be skipped. Preserve native draft protection, active composition, pending input, recent typing, approval and question prompts, startup, terminal control and in-flight delivery guards. Linked reports still require an idle chat. A member’s inbox follows its existing rules for mid-turn delivery and retries.

Consume the override on this attempt only. Repeated clicks cannot start concurrent attempts. A refusal or failed write leaves no override armed. A click neither acknowledges the inbox nor confirms report delivery. Use normal confirmation and retry rules. If the original notice remains in the composer, show the unsubmitted state and let the person inspect the line. Never paste another copy over it.

## Implementation phases

1. **Publish the hold.** In [the report dispatcher](../../crates/runner-daemon/src/router/report.rs), derive a count and typed reason from the queue and the session manager’s readiness. Map `Unsent` and the dispatcher’s `OwnLine` hold to the unsubmitted state only while there is evidence of Runner’s line in the composer. An unknown probe alone is insufficient. Reuse the [inbox dispatcher](../../crates/runner-daemon/src/router/dispatch.rs) reason mapping where applicable. Publish changes and explicit clears by receiving session. Keep draft text and report bodies out of the event.
2. **Keep the view current.** Count the latest applicable report per mission once, including across retries. Revalidate when a mission changes phase, moves its link, disables reports, is archived or disappears. A Settled report superseded by Working stops counting even if the draft remains. Preserve the existing rules for explicit link and crash reports. Recheck on turn end and input clear. Clear obsolete state on exit and re-evaluate any retained queue on resume.
3. **Route the action through the dispatcher.** Distinguish inferred drafts from native drafts, pending input and composition before offering an override. Replace the [mission button’s direct key write and delayed reset](../../crates/runner-app/src/surfaces/mission_workspace/input.rs) with the same guarded delivery request as linked chats. Keep the reservation check and the one-attempt exception together.
4. **Share the presentation.** Extract the [mission pane indicator](../../crates/runner-app/src/surfaces/mission_workspace/terminal_pane.rs) for use by chat panes. Keep inbox unread counts and report counts independent. Supply current state on attachment and reconnect so a pane opened during a hold does not need a new event. Ignore superseded updates. Switch tabs, move panes or open another window without moving the warning to a different session.
5. **Document the shipped behavior.** Update [Missions](../guide/concepts/missions.md), [Chats and windows](../guide/guides/chats-and-windows.md) and the corresponding Chinese pages for [missions](../guide/zh-CN/concepts/missions.md) and [chats](../guide/zh-CN/guides/chats-and-windows.md) when the behavior ships.

## Verification

Cover the state table, replacement, clears and attach ordering in daemon and app tests. At the terminal write boundary, verify a valid click starts with one notice, with no preceding Return or tracker reset. A stale click writes zero bytes. Cover a double-click, write failure, native draft, changed input revision and a consumed or superseded item.

Run the following live checks against the reviewed development build and record evidence in `docs/tests/runs/1216-pane-delivery-<platform>.md`.

| Check | Expected evidence |
| --- | --- |
| [MIS-LINK-08](../tests/regression/missions.md) with Codex and Claude Code | Hold a Settled report behind a draft across a recheck. The correct pane shows the pill. Clearing delivers once. Returning the mission to Working removes the stale count without sending. |
| Two linked missions in a split | See two, replace one, unlink one, then release the last. The count goes 2 → 2 → 1 → hidden. Switching tabs or reopening the pane restores the current count. The neighboring draft and focus stay intact. |
| **Deliver now** in both panes | Reproduce a stale draft hold on an empty composer. Click once. Observe one report or one inbox notice, no preceding blank submission and no bypass on the next held item. Repeat with a disposable draft to check the tooltip against actual terminal behavior. |
| Approval, composition and ignored submission | No button can answer an approval or submit marked text. A notice left in the composer has no delivery button. Typing after the warning appears invalidates the earlier click target. |
| Narrow and wide panes in Carbon and Runner Light | Verify the compact label, tooltip, action and contrast at default and increased zoom. Check the terminal grid size and header controls remain unchanged. |
| [MIS-DRAFT-01 and MIS-DRAFT-07](../tests/regression/missions.md) in a mission member pane | The member sees **Inbox waiting** and the correct unread count. Delivery attempts leave the count intact until the member reads the messages. A submitted notice is never duplicated over an unsent line. |
