# 1604 — Stop repeating confirmed inbox notices

Jason approved the astra-trio for this mission on 2026-12-16. Work only in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1604-inbox-notifications` on `fix/1604-inbox-notifications`, the branch of draft PR [#1732](https://github.com/yicheng47/runner/pull/1732). The branch is based on `main` at `41af121b`; its first commit `579e8843` holds the spec, and the commit after it holds this brief and the spec's approval. The root checkout stays on `main`.

## Problem and outcome

A mission member that cannot run `runner msg read` gets the same `[inbox]` notice every two minutes forever, even after Runner confirmed each one: one Codex session received 143 reminders in under five hours. The [spec](../../features/1604-inbox-notifications.md) replaces repetition with a confirmed-notice rule: once a notice is confirmed, the same agent process is not woken again for the messages it covered; a new addressed message wakes it once more, and every unread message stays available to `runner msg read`. The spec wins on every detail. Its open review question is settled: notification progress lives in memory for the agent process's lifetime, and a replacement process gets one fresh notice for remaining unread mail.

## Read first

- [The spec](../../features/1604-inbox-notifications.md), whole.
- `crates/runner-daemon/src/router/dispatch.rs`: `Subscriber`, `Dispatcher::advance` (the attempt outcome block, the `unsent` block, the reconcile and indicator passes, `Exited | Respawned` handling) and `start_notice`.
- `crates/runner-daemon/src/router/mod.rs`: `RouterState`, `update_inbox`, `update_watermark`, `backlogs_projected`.
- `crates/runner-daemon/src/event_bus/mod.rs`: `InboxUpdate.last_id` and where the bus emits it.
- `crates/runner-daemon/src/router/tests/mod.rs`: the manual-clock dispatcher tests, starting with `redelivery_is_idle_only_and_obeys_backoff_even_on_idle_events`.

## Deliverables

1. The router keeps each handle's latest addressed message ID with its unread count and publishes both together at `caught_up`. A watermark update without a last ID keeps the known one. Event IDs are monotonic ULIDs, so with unread mail the latest ID is itself unread: a notice is due exactly when the member has unread mail and its latest ID is past notified-through.
2. The dispatcher keeps notified-through per subscriber, advances it only on a `Confirmed` outcome (idle or mid-turn, including **Deliver now**) to the ID captured with the count just before typing, and resets it when the session exits, respawns or the subscriber is replaced. One due check gates reconcile scheduling, the hold and indicator state, **Deliver now** and the final send after reservation. `Unsubmitted`, `Unverified` and failed writes leave it unchanged, except that a leftover notice the runtime later reports as its prompt credits the original attempt's captured ID.
3. No pill, hold warning or **Deliver now** action for a confirmed but unread batch; the existing ones stay for a due notice that is blocked, and **Message not submitted** stays while Runner's line is in the composer.
4. Guide and reference pages the spec lists: Missions in English and Chinese, architecture §8.5, the message-delivery walkthrough and sessions-and-routing. Replace the promise to repeat until acknowledgment.

Non-goals, as the spec says: no new log events, storage, protocol fields, settings or UI; no change to question cards, linked-chat reports, direct pane messaging or the retry policy for persistently ambiguous (`Unverified`) submissions.

## Validation and handoffs

Automated: the router tests the spec's Verification section lists, with exact submission counts and covered IDs, plus `cargo test -p runner-daemon`, workspace Clippy and fmt. Apply AGENTS.md's stress-loop rule to any new or changed test that waits on real background work.

Live checks (qa, macOS development app, bounded Codex mission on an inexpensive model at low effort in a fresh `/tmp` folder), each tied to the change:

- MIS-MSG-01: normal Working and Idle delivery still submits and is read, because the due check now gates every send.
- MIS-DRAFT-05: a covering read cancels a held notice behind a draft, because hold and indicator state now depend on the due check.
- The #1604 reproduction from the spec: a member told to defer reading gets A once, confirmed in the daemon log, then stays idle with zero repeats through two full two-minute windows plus a reconciliation tick; B produces exactly one notice with a count of two; an unfiltered read returns A and B, a second read neither.

The coder hands the candidate to the reviewer; the clean review goes to qa with any checks the review adds. qa records results with screenshot and daemon-log evidence in `docs/tests/runs/1604-inbox-notifications-mac.md`.

## Pull request

Extend PR #1732 rather than opening another: retitle it for the fix, rewrite the description around the implementation, change `Refs #1604` to `Fixes #1604`, replace `no-behavior-change` and `risk-low` with `risk-medium`, keep the automatically added `core-review`, add `needs-live-test` until qa passes, and mark it ready for review once review is clean, qa has passed and CI is green. Fold this brief into the implementation commit.

## Authorization

The astra-trio (coder, reviewer, qa) may commit, rewrite and push this branch with `--force-with-lease`, and edit PR #1732 as above. Stop at the open PR; do not merge.
