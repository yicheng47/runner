# 1273 — Dismiss, withdraw and replace mission questions

[Tracking issue #1273](https://github.com/yicheng47/runner/issues/1273) · Desktop design approved 2026-12-21 · Refreshed for #1789 signal model · [macOS QA record](../../tests/runs/1273-mission-questions-mac.md)

## Motivation

A person approves installing an emulator. Later, QA asks for help controlling its window. The person suggests a workaround in the terminal and QA resumes testing. Runner still says **Needs you** because the second question has no matching answer. Choosing either offered response now would send QA a misleading message.

The same problem occurs when a member asks for revised approval. Answering the new question leaves the earlier one pending. Today even an answered card keeps its amber **Needs your input** treatment in the feed.

Give the person a way to dismiss one question silently. Let the asker retire a request that no longer applies. Only an explicit answer conveys a decision.

## Scope

This applies to mission feed questions created by `runner ask` (`SignalKind::Ask`, paired with `SignalKind::Respond` from [#1789](./1789-tighten-signal-types.md)). Native terminal prompts, runtime approvals, ordinary messages and inbox delivery controls keep their existing behavior. Never infer an answer or dismissal from conversation text, progress, inactivity, a newer question or an answer to another card.

### Feed

Use `runner/desktop/specs/1273-mission-questions.pen` at revision `c80b936` in the private design repo, board `Mission questions · #1273` (`wAGZA`). The approved option is **A · Header action** (`zERZF`). The history examples are `nGSON` and `q20CG`.

Keep the pending card’s amber treatment and existing answer choices. Put the **Dismiss** action (close icon plus localized “Dismiss” label, matching `zERZF`, without baking a literal `×` into the label copy) at the right of the header, outside the choices. On hover or keyboard focus, explain “Dismiss without sending a reply.” One activation takes effect without a confirmation dialog. Keep the action reachable at narrow widths and localize the controls, status and accessible text.

Once the question leaves the pending set, replace the amber card and buttons in place with a compact history row. Keep the asker, recipient, original time and prompt visible. Valid `dismiss_question`, `reopen_question` and `withdraw_question` signals fold into that question’s row in place rather than rendering separate signal cards. When the answered question’s compact row is shown in the feed, fold the answer and optional note into that row instead of rendering a second `You → @asker` answer bubble; keep rendering the `respond` entry on answer-only remote feed pages where the original `ask` has not been loaded yet. Invalid or spoofed question-lifecycle signals always fall back to generic, non-actionable `FeedBlock::Signal` rows.

| Outcome | What the row shows | What happens next |
| --- | --- | --- |
| Answered | **Answered** and the selected answer, including any note | Deliver the answer to the asker once, as today. |
| Dismissed | **Dismissed by you** and “No reply sent to @qa.” using the actual handle | **Reopen** restores the same question, choices and request for attention. |
| Withdrawn | **Withdrawn** and the asker’s reason | Remove the question from the pending set without sending a response. |
| Replaced | **Replaced**, the reason and **View new question** | Jump to the replacement in the feed, even after it has been answered. |

Only the person can dismiss a pending question or reopen a dismissed one. Both actions update that question across all connected views. Neither sends an inbox message, wakes the asker, grants permission or cancels work. If the crew still needs a decision, the person can reopen and answer. Disable these actions in stopped, archived or secondary-view missions.

### Actions and ownership

The first two commands act for the person under the same rules as `runner mission answer` (refused with exit 2 inside a mission). A linked chat runs them only at the person’s request. The last two let the asking member retire its own question.

```sh
runner mission dismiss-question "$mission" "$question"
runner mission reopen-question "$mission" "$question"
runner ask --withdraw "$question" --reason "The emulator is accessible again."
runner ask "Which build should I test?" --choices "Debug,Release" --replaces "$question" --reason "Both builds are now available."
```

Each example stands alone. Every command targets the canonical `ask` event ID (`question_id`). Surface pending question IDs in `runner mission show` (`pending_asks`) and `runner mission feed --json`, add an additive optional `dismissed_asks` list (omitted when empty) to `MissionStatusSnapshot` and a `DISMISSED QUESTIONS` section in plain `runner mission show` when non-empty so dismissed question IDs remain discoverable for `runner mission reopen-question`, and have in-mission `runner ask` print the committed event confirmation/ID (`Posted question <id>`, `--json`, `-q`) consistently with off-bus `runner ask` so members receive their own `$question` ID without an extra round-trip.

Route `--withdraw` and `--replaces` through the daemon alongside `respond`, `dismiss-question` and `reopen-question` rather than bypassing it with a local file append, and enforce the same caller, running-mission, state and chronological `ActiveAskers` membership checks on every daemon signal or RPC entrypoint. Inside a mission, `runner ask --withdraw` and `runner ask ... --replaces` authenticate as `env.handle` and reject `--as` and cross-mission `--mission` with exit 2; outside a mission, they require `--mission` and `--as <handle>` just like `runner ask`. `--withdraw` conflicts with `<question>`, `--human`, `--choices` and `--replaces`; both `--withdraw` and `--replaces` require a nonempty trimmed `--reason`. A member can withdraw or replace only its own pending question. Reserved senders and display attribution such as `on_behalf_of` grant no authority.

A replacement is a new `ask` event with its own ID that links explicitly to its predecessor via `replaces` and `reason` in one atomic append, so a failed replacement leaves the old question actionable and replacing A with B leaves `pending_ask_count` unchanged. Answering B never authorizes A. A stale action on A cannot transfer to B.

### Signal schema, state machine and attention

Extend `SignalKind` in [model.rs](../../../crates/runner-core/src/model.rs) from 12 to 15 variants with three dedicated question-lifecycle signals, plus optional `replaces` and `reason` payload fields on `SignalKind::Ask`:

| `SignalKind` | Wire name | Trusted `from` | Payload |
| --- | --- | --- | --- |
| `DismissQuestion` | `dismiss_question` | `"human"` | `{"question_id": "<ask_id>"}` |
| `ReopenQuestion` | `reopen_question` | `"human"` | `{"question_id": "<ask_id>"}` |
| `WithdrawQuestion` | `withdraw_question` | `<asking roster handle>` | `{"question_id": "<ask_id>", "reason": "<nonempty trimmed text>"}` |

Reserve `SignalKind::Respond` (`respond`) and its derived `delivery: "inbox"` message exclusively for real answers. Preserve existing `ask`/`respond` logs, including already answered questions; pre-#1789 retired signal names remain generic signals as established in [#1789](./1789-tighten-signal-types.md). Reopening restores the original card in place and retains the dismissal in the append-only log.

Share one chronological question-lifecycle state machine (paired with `ActiveAskers`) across live routing, replay, snapshots, Companion projection and local Desktop feed projection. Each valid `Ask` begins `Pending` and transitions deterministically:

- `Ask` (without `replaces`): valid when `ActiveAskers::accepts(&event.from)`. Inserts `Pending`.
- `Ask` (with `replaces`): valid only when `ActiveAskers::accepts(&event.from)`, `payload["reason"]` trims nonempty, `payload["replaces"]` names a currently `Pending` question whose `asker == event.from`, and `replaces != event.id`. Atomically transitions the predecessor `Pending → Replaced { replacement_id: event.id, reason }` and inserts `event.id` as `Pending`. If any precondition fails on replay or direct append, reject the entire replacing `Ask` as invalid (leave the predecessor untouched and do not insert a new pending ask).
- `Respond`: valid when `event.from == "human"` and `question_id` is `Pending`. Transitions `Pending → Answered { choice, note }` (terminal).
- `DismissQuestion`: valid when `event.from == "human"` and `question_id` is `Pending` (allowed even if the asker was later removed via `role_removed`). Transitions `Pending → Dismissed`.
- `ReopenQuestion`: valid when `event.from == "human"` and `question_id` is `Dismissed` (do not require `ActiveAskers` membership for the original asker so a removed member’s dismissed question can still be reopened). Transitions `Dismissed → Pending`.
- `WithdrawQuestion`: valid when `ActiveAskers::accepts(&event.from)`, `payload["reason"]` trims nonempty, and `question_id` is `Pending` with `asker == event.from`. Transitions `Pending → Withdrawn { reason }` (terminal).
- Any transition failing its preconditions is a no-op in the state machine and renders as an invalid/generic signal (with a `mission_warning` in the live router where appropriate).

Serialize competing changes to the same mission’s questions in the daemon with a per-mission question lock (following `AppCore.mission_roster_locks` in [lib.rs](../../../crates/runner-daemon/src/lib.rs)) guarding the full read-log → validate-transition → append-event critical section in [ops/mission.rs](../../../crates/runner-daemon/src/ops/mission.rs). Both `mission_signal_impl` and Companion question handlers must route through this serialized path rather than relying on an unlocked pre-check. Disable conflicting controls in the UI while submitting. If another view answers first, reject a stale dismissal or withdrawal and refresh the row. If dismissal or withdrawal wins, reject a late answer without delivering it. On failure, show the error and restore the actions valid for the latest state.

Keep the pending IDs in `runner mission show`, the dismissed IDs in `dismissed_asks` and the count in `runner mission list` consistent with the feed. Each `Pending` ask contributes one to `pending_ask_count` and one entry to `pending_asks`. Format valid `dismiss_question`, `reopen_question`, `withdraw_question` and replacing `ask` events readably in plain `runner mission feed` / `--watch` (including trimmed `reason` and target ID) while keeping `--json` and `--all` raw. Register the new `SignalKind` variants in [AppStore](../../../crates/runner-app/src/app_store.rs) and [NotificationController](../../../crates/runner-app/src/notifications.rs) so dismissals, withdrawals and replacements clear pending OS notifications and reopening re-notifies once when the app is backgrounded. Recompute the sidebar, mission phase, linked reports and `mission wait` from the remaining work: another pending question or member approval still keeps **Needs you**; otherwise a busy crew returns to **Working**, waiting `NeedsYou` reports are dropped before delivery, and an idle crew follows the usual settlement delay. Reopening a dismissed question moves the mission back to **Needs you** and follows the normal phase-driven linked-chat reporting behavior (queueing a `NeedsYou` report if linked with reports enabled, and dropping it again if answered or re-dismissed before delivery). Replay must preserve crash-safe recovery of missing `delivery: "inbox"` answer deliveries without duplicating an existing one.

### Remote Companion protocol and paginated feeds

Keep Companion wire changes strictly additive and safe for older/mobile clients:

- **Actions and capabilities:** Add `ActionRequest::DismissQuestion` (`"dismissQuestion"`, fields `{ id, mission, question }`) and `ActionRequest::ReopenQuestion` (`"reopenQuestion"`, fields `{ id, mission, question }`) in [actions.rs](../../../crates/runner-core/src/companion/actions.rs), and advertise `"dismissQuestion"` and `"reopenQuestion"` in `Welcome.features` ([companion/mod.rs](../../../crates/runner-daemon/src/companion/mod.rs)). Remote Desktop exposes **Dismiss** only when `remote_supports(&["dismissQuestion"]) && !secondary` on a running mission and **Reopen** only when `remote_supports(&["reopenQuestion"]) && !secondary` on a running mission; older hosts keep existing `answer` support only.
- **Host-projected ask state on `FeedContent::Ask`:** Add optional additive fields (omitted when absent/pending so existing fixtures remain byte-identical) to `FeedContent::Ask` in [messages.rs](../../../crates/runner-core/src/companion/messages.rs): `replaces: Option<String>`, `reason: Option<String>` and `outcome: Option<QuestionOutcome>` (`answered { choice, note? }`, `dismissed`, `withdrawn { reason }`, `replaced { replacement, reason }`).
- **Validated live and paginated transitions:** In [companion/feed.rs](../../../crates/runner-daemon/src/companion/feed.rs), run full-log chronological validation whenever a feed page or `updates` batch includes any question-lifecycle signal (`Ask`, `Respond`, `DismissQuestion`, `ReopenQuestion`, `WithdrawQuestion`). Emit valid `DismissQuestion`, `ReopenQuestion` and `WithdrawQuestion` events as a typed `FeedContent::QuestionUpdate { question, status, reason?, asker?, prompt? }` (populating `asker` and `prompt` from the original `Ask` so partial remote pages where the original `Ask` has not been loaded yet can still render compact **Dismissed by you** (with **Reopen**) and **Withdrawn** rows, while `reopened` folds silently because the question re-enters `Overview.missions[].asks`). Once the original `Ask` is loaded on an older page (or already present), fold matching `QuestionUpdate` entries into that `Ask` row in place with no duplicates, and apply newer `QuestionUpdate`/`Answer`/replacing `Ask` entries chronologically on top of each loaded `Ask`’s `outcome` so live appends and reconnect catch-up stay consistent across pages. Emit host-rejected lifecycle signals as `FeedContent::Signal`, and keep all five question signal types in `remote.generic_signals` in [remote.rs](../../../crates/runner-app/src/surfaces/mission_workspace/remote.rs) so rejected signals can never impersonate valid transitions.

## Implementation phases

1. Extend `SignalKind` (15 variants) and share one chronological question-lifecycle state machine across [runner-core](../../../crates/runner-core/src/model.rs), the [router](../../../crates/runner-daemon/src/router/mod.rs), [mission actions](../../../crates/runner-daemon/src/ops/mission.rs), [mission snapshots](../../../crates/runner-daemon/src/ops/mission/feed.rs), [phase calculation](../../../crates/runner-daemon/src/ops/mission/report.rs) and [Companion feed](../../../crates/runner-daemon/src/companion/feed.rs). Apply the same rules live and on replay, serialize competing question transitions with a per-mission lock in `ops/mission.rs`, add `dismissed_asks` to `MissionStatusSnapshot`, and add the validated CLI commands (`mission dismiss-question`, `mission reopen-question`, `ask --withdraw`, `ask --replaces`), consistent in-mission `runner ask` ID output, plain feed formatting, help, goldens and agent prompt guidance.
2. Update [AppStore](../../../crates/runner-app/src/app_store.rs), [notifications](../../../crates/runner-app/src/notifications.rs), the [desktop feed](../../../crates/runner-app/src/surfaces/mission_workspace/feed.rs) ([feed_model.rs](../../../crates/runner-app/src/surfaces/mission_workspace/feed_model.rs)) and [remote desktop views](../../../crates/runner-app/src/surfaces/mission_workspace/remote.rs) along with the additive Companion actions/capabilities (`dismissQuestion`, `reopenQuestion`) and `FeedContent::Ask` / `FeedContent::QuestionUpdate` wire projection. Keep existing `answer` support on older hosts. No mobile UI changes are required.
3. Update [Missions](../../guide/concepts/missions.md), [Your first mission](../../guide/getting-started/first-mission.md), [Drive Runner from agents](../../guide/guides/drive-runner-from-agents.md) and [Remote access](../../guide/guides/remote-access.md) in English and Simplified Chinese. Regenerate both CLI references with `make guide-cli`.

## Verification

Automate the transition, serialization and delivery cases across `runner-core`, `runner-daemon`, `runner-cli` and `runner-app`, running `make verify`, `python3 script/check-guide-translations.py` and `cargo nextest run --stress-count 20` on any new or changed tests waiting on background daemon or watcher work. Compare live state, a fresh log replay and a daemon restart. Cover existing `ask`/`respond` logs (plus retired pre-#1789 generic signals), chronological `ActiveAskers` membership (including dismissing and reopening a removed member’s pending ask while rejecting removed-member withdraw/replace), reserved senders, `on_behalf_of` non-authority, a different member or mission, empty reasons, atomic/failed replacement (including replay rejection of malformed `replaces` without inflating `pending_ask_count`), double submission, an answer racing dismissal or withdrawal under the per-mission question lock, `dismissed_asks` in `mission show`, consistent in-mission `runner ask` output, plain feed formatting for lifecycle signals, `StoreRefreshKind` refreshes, notification withdrawal and reopen re-notification, linked-chat `NeedsYou` report drop on dismiss and re-queue on reopen, and paginated remote feed (`FeedContent::Ask.outcome`, `QuestionUpdate` folding before and after loading older pages, host-rejected signal isolation, and older-host capability fallback). Assert the exact pending IDs, resulting phase and inbox contents.

Run these focused live checks on the implementation candidate and record results in `docs/tests/runs/1273-mission-questions-<platform>.md`.

- **Dismiss and reopen** — Extend [MIS-ASK-01](../../tests/regression/missions.md). Answer the installation question, then dismiss the emulator question while QA works. Verify the two compact rows (with no duplicate answer bubble), cleared attention and no second inbox message. Reopen, answer with a note and verify one delivery and updated compact row. Check keyboard access and narrow layouts in both themes.
- **Withdraw and replace** — Start with A and an unrelated C. Replace A with B and follow **View new question**. Answer B. Only C should still need input. Have C’s asker withdraw it and verify the reason, notification removal and normal settlement.
- **Linked chat and restart** — Extend [MIS-LINK-02](../../tests/regression/missions.md). Dismiss the only pending question while its report waits. Verify the stale request never reaches the linked chat and the dismissal survives restart without duplicate delivery. Repeat with a separate member approval pending and verify the mission still needs input.
- **Remote desktop** — Extend [REMOTE-MIS-02](../../tests/regression/remote.md) on the same-Mac two-host fixture. Dismiss remotely and verify the host refuses a stale answer. Reopen on the host and reconnect. Check matching rows and counts across feed pages (including an older ask whose dismissal sits on page 1 before loading older history). An older host should expose only the actions it supports.
