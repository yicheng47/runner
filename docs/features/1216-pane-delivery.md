# 1216 — Show waiting reports in the receiving chat

Draft for review · 2026-12-14 · [#1216](https://github.com/yicheng47/runner/issues/1216) · Desktop

## Motivation

During the review of #1701, Runner logged a draft hold on the linked chat. The settlement report arrived 65 minutes later, including time the machine spent asleep. The chat gave no indication that a report was waiting or how to release it.

Mission members already see **Inbox waiting** when delivery needs their attention. Give linked chats the same persistent indicator so people can see what is waiting, why, and what they can do.

## Pencil design

The source is `runner/desktop/specs/1216-pane-delivery.pen` in the private design repo at `5a2aaba`. The design is awaiting sign-off.

| Board | Frames |
| --- | --- |
| Pane delivery · Linked reports (`ICKt9`) | Draft (`vCLW9`), narrow split (`vJigq`), approval in Runner Light (`v7BvzO`), notice left in the composer (`okCOx`), delivery (`ZxFWR`) and neighboring chat (`y4rAy`) |
| Pane delivery · Recovery options (`nN03A`) | Press Return (`dp8JZ`), Focus input (`n2neV`), apparently empty composer (`SXUGm`) and a future direct message (`jOZxr`) |

**Decision for review** — **A · Press Return** is the proposed default. It names the key that mission recovery sends and lets a person recheck a stale draft in one click. It can submit a real draft. **B · Focus input** avoids sending a key but leaves the person to resolve the hold manually. The first board and the behavior below show A.

## Scope

Key the indicator by the receiving session. Use Runner’s existing delivery readiness check across runtimes. A runtime’s native draft signal still takes precedence where available. The UI never infers a draft from terminal text or from an idle status. A future pane-to-pane message can use this same check and indicator, with its own label and count.

Keep mission inbox behavior, draft heuristics, time limits, report scheduling and submission confirmation intact. The existing ten-minute limit on screen-observed drafts can still allow a notice to join a real draft. The indicator does not resolve that risk. Direct messaging, per-runtime delivery transports, stall detection and the CLI reporting portion of #1216 remain separate.

### What appears

Overlay one mail pill inside the receiving chat’s terminal, 12 px below the header and 16 px from the right at default zoom. Reuse `cmp/InboxBlockedPill`, the theme warning color and the mission pane’s spacing. It takes no terminal rows, never takes focus on appearance and stays visible while the hold applies. There is no dismiss timer or system notification.

| Condition in the receiving chat | Pill | Action |
| --- | --- | --- |
| A draft holds a valid report, including a hidden or apparently empty composer | **Report waiting** · Send or clear your draft to receive it. | **Press Return** when safe |
| Two or more distinct missions have reports waiting | **Reports waiting (N)** with the current reason | Same as the current hold |
| The receiving agent needs an approval or answer | **Report waiting** · Respond to the agent’s prompt to receive it. | None |
| Runner’s own report line remains in the composer after submission failed | **Message not submitted** | **Press Return** when safe |
| Only startup, typing grace, a normal running turn, an attempt in progress or a stopped session delays the report | No pill | None |

A prompt in the receiving chat takes precedence over all recovery actions. A mission’s own **Needs you** report may still be waiting behind a draft in the recipient.

Below 600 px of pane width at default zoom, hide the explanation first. If space is tighter, keep the label and count, hide the button before clipping, and expose the full reason in a tooltip and accessible description. Localize all strings.

### Recovery

- Showing the pill never sends input. Normal editing, clearing or submitting still works. Clearing a hold lets the dispatcher check readiness again. Reports still wait for an idle chat.
- Offer **Press Return** only for a running, locally controlled, idle recipient with no pending prompt, active composition or delivery attempt. Its tooltip says “Sends Return to this chat. This can submit your draft.” The arrow is a hint, with no global shortcut.
- On click, recheck the session, attachment, hold and input revision. A stale click does nothing. Send one Return to that terminal, focus it and use the existing guarded recheck. Keep the hold if the write fails, the CLI rejects Return with the draft intact, new input arrives or a prompt opens. Never paste a second copy over an unsent report. The button itself cannot acknowledge delivery.

## Implementation phases

1. **Publish the hold.** In [the report dispatcher](../../crates/runner-daemon/src/router/report.rs), derive a count and typed reason from the queue and the session manager’s readiness. Map `Unsent` and the dispatcher’s `OwnLine` hold to the unsubmitted state only while there is evidence of Runner’s line in the composer. An unknown probe alone is insufficient. Reuse the [inbox dispatcher](../../crates/runner-daemon/src/router/dispatch.rs) reason mapping where applicable. Publish changes and explicit clears by receiving session. Keep draft text and report bodies out of the event.
2. **Keep the view current.** Count the latest applicable report per mission once, including across retries. Revalidate when a mission changes phase, moves its link, disables reports, is archived or disappears. A Settled report superseded by Working stops counting even if the draft remains. Preserve the existing rules for explicit link and crash reports. Recheck on turn end and input clear. Clear obsolete state on exit and re-evaluate any retained queue on resume.
3. **Share the presentation.** Extract the [mission pane indicator](../../crates/runner-app/src/surfaces/mission_workspace/terminal_pane.rs) for use by chat panes. Keep inbox unread counts and report counts independent. Supply current state on attachment and reconnect so a pane opened during a hold does not need a new event. Ignore superseded updates. Switch tabs, move panes or open another window without moving the warning to a different session.
4. **Document the shipped behavior.** Update [Missions](../guide/concepts/missions.md), [Chats and windows](../guide/guides/chats-and-windows.md) and the corresponding Chinese pages for [missions](../guide/zh-CN/concepts/missions.md) and [chats](../guide/zh-CN/guides/chats-and-windows.md) when the behavior ships.

## Verification

The implementation needs focused daemon and app tests for the state table, count replacement, clear events, attach ordering and guarded recovery. Run the following live checks against the reviewed development build and record evidence in `docs/tests/runs/1216-pane-delivery-<platform>.md`.

| Check | Expected evidence |
| --- | --- |
| [MIS-LINK-08](../tests/regression/missions.md) with Codex and Claude Code | Hold a Settled report behind a draft across a recheck. The correct pane shows the pill. Clearing delivers once. Returning the mission to Working removes the stale count without sending. |
| Two linked missions in a split | See two, replace one, unlink one, then release the last. The count goes 2 → 2 → 1 → hidden. Switching tabs or reopening the pane restores the current count. The neighboring draft and focus stay intact. |
| Approval, composition and rejected Return | No action can answer an approval or submit marked text. A rejected report stays visible once. Recheck a stale draft and type immediately afterward to verify the delayed reset preserves the new input. |
| Narrow and wide panes in Carbon and Runner Light | Verify the compact label, tooltip, action and contrast at default and increased zoom. Check the terminal grid size and header controls remain unchanged. |
| [MIS-DRAFT-01 and MIS-DRAFT-07](../tests/regression/missions.md) in a mission member pane | The shared component preserves **Inbox waiting**, the unread count and existing recovery on accepted and ignored Return. |
