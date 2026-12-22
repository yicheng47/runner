# Mission message delivery: from the log to an agent's inbox

Updated for #1604 on 2026-12-16. This note follows the implemented delivery path for mission members: message storage, inbox projection, terminal notification, reading and recovery. The broader [sessions and routing walkthrough](./sessions-and-routing.md) explains daemon and session ownership; [architecture §8.5](../arch/arch.md#85-delivery-model) defines the delivery model. [#1046](https://github.com/yicheng47/runner/issues/1046) adds idle-only notices, a ten-minute cap on screen-observed draft holds and cleanup of orphaned input-method compositions.

## 1. What delivery means

Runner stores a message in the mission's `events.ndjson`. It then types a short notice into each recipient's terminal:

```text
[inbox] 3 new messages — run `runner msg read` to view.
```

The notice contains a count and an instruction, not the message bodies. The agent retrieves the bodies by running `runner msg read`. That command also acknowledges the inbox messages it successfully prints. These are three separate milestones:

| Milestone | What Runner knows | What it does not establish |
| --- | --- | --- |
| Message appended | The mission log contains the message. | A recipient has seen it. |
| Notice submission confirmed | Terminal/runtime evidence indicates the typed notice was submitted. | The agent has read the inbox. |
| Inbox read acknowledged | An unfiltered read printed and flushed a captured batch, then appended an acknowledgment. | The agent understood or completed the requested work. |

Messages and read acknowledgments survive session stops and daemon restarts in the log. The dispatcher remembers which messages a confirmed notice covered for the lifetime of the receiving agent process. If A remains unread, that process gets no further reminder for A alone. A new message B can trigger one notice with a count of two. An unfiltered read then returns A and B in order.

Typing into the composer is the only channel today. Native channels that avoid the composer (`PostToolUse` and `Stop` hooks while working, Claude Code's `asyncRewake` and a Codex app-server connection while idle) are not built; #1046's deleted spec records that direction at a [fixed revision](https://github.com/yicheng47/runner/blob/a23d578f1b6a07312df580f658de3a46f3f14248/docs/features/1046-hook-inbox-delivery.md#later-native-channels).

## 2. One message end to end

Suppose `coder` and `reviewer` are members of the same mission:

```sh
runner msg post --to reviewer "Review the parser change in this branch."
```

```mermaid
sequenceDiagram
    participant Sender as Coder's runner CLI
    participant Log as events.ndjson
    participant Bus as EventBus
    participant Router as Router / Dispatcher
    participant Session as SessionManager
    participant Agent as Reviewer agent
    participant Reader as Reviewer's runner CLI
    Sender->>Log: Append addressed message
    Log-->>Bus: Directory watcher or fallback tail
    Bus->>Router: Stage unread count and latest addressed ID
    Bus->>Router: caught_up publishes count and ID together
    Router->>Session: Check readiness and reserve input
    Session->>Agent: Write inbox notice
    Router->>Session: Submit Enter after delay
    Session->>Agent: Enter
    Router->>Session: Check submission evidence
    Router->>Router: On confirmation remember the captured ID
    Agent->>Reader: runner msg read
    Reader->>Log: Capture inbox messages and prior acknowledgments
    Reader-->>Agent: Print messages and flush output
    Reader->>Log: Append inbox_read with last printed inbox ID
    Log-->>Bus: Tail acknowledgment
    Bus->>Router: Publish reduced unread count
```

The app window is not a transport hop in this sequence. `runnerd` owns the bus, router and sessions. App-facing events update the UI, but a disconnected desktop client does not stop mission delivery.

## 3. Posting and storing messages

Inside a mission, [`runner-cli/src/msg.rs`](../../crates/runner-cli/src/msg.rs) loads the mission roster, resolves recipients and appends directly to the log. The daemon's external posting path lives in [`ops/mission.rs`](../../crates/runner-daemon/src/ops/mission.rs). Both use the shared [recipient resolver](../../crates/runner-core/src/addressing.rs).

- Repeated `--to` arguments address several members. Explicit recipients take precedence over mentions in the text.
- Without `--to`, consecutive leading `@handle` mentions address the message. A mention later in a sentence does not address it.
- No recipients means broadcast. A member never receives its own message in its inbox, including its own broadcast.
- Recipient handles are checked against the mission roster. `human` is not a member inbox recipient; members reach the person through broadcasts or human-question cards.

[`EventLog::append`](../../crates/runner-core/src/event_log/log.rs) takes a cross-process exclusive file lock, repairs an incomplete trailing record, raises its ULID generator above the last valid on-disk ID and writes one newline-terminated event. Cooperating producers therefore share file order and increasing IDs. A failed write attempts to truncate back to the previous length.

The log is the restart recovery record. Appending does not call `sync_all` or `sync_data`, so this is not a per-message guarantee against power loss. SQLite, roster files and the event log are separate stores rather than one transaction.

## 4. Turning the log into inboxes

The per-mission [`EventBus`](../../crates/runner-daemon/src/event_bus/mod.rs) watches the mission directory and tails the log from a byte offset. A filesystem notification is a prompt to check the file, not the event itself. A 500 ms receive timeout also triggers a tail, so a missed watcher notification does not permanently strand a message. Malformed complete lines are skipped with diagnostics; an incomplete trailing line waits for completion or append-time repair.

For a handle `h`, the inbox contains message events from another sender whose recipients are empty or include `h`. Signals are excluded. `RoleInbox` tracks matching IDs and offsets, a read index, a read watermark and the membership start offset. Original members start at the beginning; later members start after their `role_joined` boundary. Membership changes are folded in log order.

Three event surfaces have different jobs:

| Surface | Responsibility |
| --- | --- |
| `EventLog` | File-backed history shared by daemon and in-mission CLI producers/readers. |
| `EventBus` | Rebuildable inbox/read-cursor projection and direct callbacks to the router. |
| `EventChannel` | Client-facing UI updates over IPC; not the authoritative message history. |

### Publishing a complete batch

[`RouterSubscriber`](../../crates/runner-daemon/src/router/mod.rs) receives every appended event plus inbox and watermark updates. The router stages the unread count and latest addressed message ID in `projecting_backlogs`. A watermark update keeps the latest ID from the current batch or the previous published backlog. Only the bus's `caught_up` callback publishes the pair to the dispatcher. A message and its acknowledgment in the same replay batch therefore produce the final unread count before a notice is considered.

Counts are not the only trigger. For each new live message, [`message_nudge`](../../crates/runner-daemon/src/router/handlers.rs) marks its recipients in `changed_backlogs`. The batch callback dispatches those handles even if the final unread count equals its previous value. Reading message A and receiving message B in one batch can leave the count unchanged without losing B's notification trigger.

Message IDs increase in log order and reads are cumulative. Whenever any messages remain unread, the latest addressed ID is itself unread. A notice is due if the count is positive and that ID is newer than the subscriber's `notified_through`, which starts empty. Reading only A after a confirmed notice covered A and B leaves B unread and quiet. The backlog revision still changes on reads so an old **Deliver now** action cannot target a different batch.

## 5. Deciding whether a terminal can receive a notice

[`Router`](../../crates/runner-daemon/src/router/mod.rs) owns handle-to-session mappings, published backlogs, pending human questions and its replay cursor. [`Dispatcher`](../../crates/runner-daemon/src/router/dispatch.rs) owns each subscriber's attempt, retry deadlines, leftover notice and blocked state. One driver thread per mission receives backlog/session events and waits until the next deadline. It copies router state before calling the session manager, without holding the router mutex across those calls.

The dispatcher uses the `StdinInjector` port implemented by `SessionManager`. Readiness is checked once before an attempt and again while reserving the session's input gate:

| Readiness | Meaning |
| --- | --- |
| `Pending` | Session registered, spawn not completed. |
| `Unavailable` | No live session handle; keep the backlog for resume. |
| `Starting` | Startup delivery hold has not cleared. A pending first turn that is not confirmed to start releases after 60 seconds from first output (or earlier if Windows batch-shim submission times out) with one mission warning. |
| `NeedsYou` | A surfaced interaction, such as an approval, needs a human response. |
| `InFlight` | Another reserved delivery or queued local-input ticket owns the input path. |
| `Drafting` | Composer observations or pending local input require preserving a draft. |
| `Unsent` | The composer's tracked input still contains Runner's own unsubmitted notice. |
| `RecentlyTyping` | Recent local input requires a timed hold. |
| `Working` | Busy on a runtime whose composer accepts input submitted during a turn (`RuntimeMetadata::accepts_input_mid_turn`, today Claude Code, Codex, pi, Antigravity and OpenCode). A new message may be attempted; redelivery of an old backlog may not. |
| `Unconfirmed` | Marked Busy by a submit or a confirmed delivery, but the agent has reported no turn. The session manager withdraws such a Busy 10 seconds after it was set, so one that lasts is stuck. |
| `Ready { idle }` | An attempt may start only with `idle: true`, including for a new message. `idle: false` is a member whose agent is reporting a turn. |

[`StartupDelivery`](../../crates/runner-daemon/src/session/manager/startup.rs) uses suitable hook ready/idle evidence, with an outcome required when an initial turn is pending. Output-only fallback requires output to have begun, a ten-second startup grace and the normal quiet interval. A short pause during initialization is insufficient. When a pending first turn has not been seen to start (no `working`, hook turn or outcome) within 60 seconds of the agent's first output—or when Windows batch-shim first-turn submission times out at 30 seconds—the gate releases once (`StartupReady`), logs the signals observed and posts one mission feed warning for a mission member; a direct chat's report gate releases silently. A resumed session or a first turn that starts inside the window behaves unchanged.

Draft holds come from [`SessionModel::draft_hold`](../../crates/runner-daemon/src/session/state/mod.rs), using native input observations when available, otherwise terminal observations and local-input tracking. [`InputTracker`](../../crates/runner-terminal/src/input_state.rs) interprets the runtime's composer. Recent local input holds delivery for up to two seconds. A screen-observed `Drafting` holds only while `last_local_input_at` is less than ten minutes old; no keystroke since attach means no draft hold. Every input-method composition update refreshes that time, even if its reported state stays unchanged. Pi’s native `EditorDraft` remains uncapped, as does Runner’s own `Unsent` notice. An unknown composer with no pending local input or recent typing does not itself create a hold; draft protection depends on the evidence these paths can observe.

Every new attempt requires `Ready { idle: true }` or `Working`, checked by the dispatcher and again at reservation. `Working` is a Busy member of a runtime whose composer accepts input submitted during a turn without cancelling, restarting or corrupting that turn. Claude Code, Codex, pi, Antigravity and OpenCode qualify: Claude Code queues the notice for its next tool call, Codex and pi steer it into the running turn, and Antigravity and OpenCode consume their queued notices while the current turn continues. Older Codex versions without steer accept it for the next turn instead. Other runtimes qualify only after a live probe shows submission with the turn undisturbed; a runtime that leaves the text in its composer stays idle-only. In the 2026-11-17 probe ([run](../tests/runs/1369-mid-turn-delivery-mac.md)), Grok and Cursor did not qualify, because they processed the queued notice only after the original turn's final reply; Copilot could not be probed, since policy and authentication blocked its startup; and Trae was not tested. All four stay idle-only. A message posted during a turn to any other runtime stays queued; the existing Idle transition requests delivery when the turn ends. Every hold above still applies to a `Working` member, and redelivery of an old backlog stays idle-only. The dispatcher logs the wait as a hold, as it does the others, and posts the feed warning after two minutes only for `Unconfirmed`. A long turn is not a stall.

A Return pressed in an idle member's pane marks it Busy before its agent has said anything. If no turn shows within ten seconds, `SessionModel` returns it to the state its hooks last reported and publishes Idle with source `input-timeout`, which requests delivery of the queued notice. The same busy timeout applies to a confirmed delivery whose turn never reports. Returning to Idle leaves the confirmed notice covered. A turn that starts after that publishes Busy again.

## 6. Typing, submitting and confirming

The human and router share the PTY input path. A reservation prevents queued local input from interleaving between the notice text and its delayed Enter. The generation token prevents an old attempt from writing into a replacement process. Local input uses tickets; waiting happens in daemon input workers rather than on the app's render thread.

An attempt proceeds as follows:

1. Reserve the delivery gate and capture the terminal input rows, delivery generation, input revision and turn-start counter.
2. Recheck whether a notice is due. If so, capture the full unread count and latest addressed ID together and write the notice using `inject_reserved`. Otherwise release the reservation without typing.
3. After the submit delay, counted from when the write returns, locate the notice in the changed input rows and send Enter through the same reservation. Release the gate immediately after this submission stage.
4. At the confirmation deadline, compare the current snapshot with the captured one. The dispatcher continues servicing other members while this window runs.

The timing constants are defined in [`router/mod.rs`](../../crates/runner-daemon/src/router/mod.rs) and [`router/dispatch.rs`](../../crates/runner-daemon/src/router/dispatch.rs):

| Timer | Current value | Purpose |
| --- | --- | --- |
| `SUBMIT_DELAY` | 300 ms | Separate notice text from Enter, past Codex's 120 ms paste-burst window that turns an early Enter into a newline (#753, #1651). |
| `CONFIRM_WINDOW` | 1.5 s | Wait for evidence that the notice was submitted. |
| `INPUT_CLEAR_GRACE` | 500 ms | Recheck readiness after input-clear or readiness-change events. |
| `REDELIVERY_INTERVAL` | 30 s | Check for notices still due. |
| `REDELIVERY_BACKOFF` | 120 s | Space idle retries of an unconfirmed notice. |

### Submission outcomes

[`InputProbe`](../../crates/runner-terminal/src/delivery_probe.rs) captures rows changed by typing before Enter. It tracks those rows, not the terminal cursor or a later transcript echo. [`delivery_snapshot` and `resubmit`](../../crates/runner-daemon/src/session/manager/bookkeeping.rs) combine this probe with session/input guards.

| Outcome | Evidence and behavior |
| --- | --- |
| `Confirmed` | The runtime reported the exact notice as its prompt, or a successful Enter was followed by a turn start or cleared input under the generation and input guards. Advance `notified_through` to the captured ID. The manager can publish a synthetic busy transition. |
| `Unsubmitted` | Positive evidence still places the notice in input. One immediate second Enter is permitted under unchanged generation/input and human-interaction guards. If it still remains, preserve the leftover and pause new typing. |
| `Unverified` | Evidence is ambiguous, unavailable, or local input/generation changed. This does not justify an immediate extra Enter. Preserve the unread backlog and any possible leftover for later reconciliation. |

The same rules apply at idle, mid-turn and after **Deliver now**. If B arrives during A's confirmation window, confirming A leaves B due unless a read has already covered B. Failed writes and unconfirmed attempts leave notification progress unchanged. If the runtime later reports the exact notice as its prompt, the dispatcher credits the original ID before retrying.

### A notice left in the composer

A positively seen leftover prevents a second notice from being typed on top of it. Later eligible Idle/readiness events or reconciliation after backoff can try submitting that same notice again, provided the unchanged-input checks pass. These retries send only Enter and keep the ID captured when the line was typed. Ownership follows the composer text matching its recorded `submitted_form`, so moving the cursor keeps the notice labelled **Message not submitted**. Any person input changes the revision and prevents automatic Return. A key that changes the text turns it into the person’s draft. The pause on a positively seen leftover takes priority over the draft cap.

A resize or redraw can make the original probe unknown. The dispatcher can release a previously seen leftover on input-clear evidence only when readiness is also `Ready`; a probe that still positively sees the text retains the pause. `ReadinessChanged` is not itself proof that input cleared. The special `SilenceIdle` handling prevents the redraw after an ignored Enter from creating a rapid retry loop.

## 7. Reading is the acknowledgment

[`runner msg read`](../../crates/runner-cli/src/msg.rs) captures a finite batch, prints it and flushes stdout, then appends an `inbox_read` signal with `up_to` set to the last printed message belonging to that reader's inbox. A later arrival is not covered, even if it arrives before the acknowledgment is appended.

| Read mode | Output | Acknowledgment |
| --- | --- | --- |
| `runner msg read` | Unread inbox messages plus a short digest of other crew traffic. | Through the last printed inbox message. |
| `runner msg read --all` | Crew message history since the member joined. | Through the last printed message belonging to that member's inbox. |
| A read with `--since` or `--from` | The selected inspection subset. | None, including when combined with `--all`. |

Digest entries never advance the read watermark. Filtered reads warn when unread inbox messages remain. An output or flush failure prevents the acknowledgment. An acknowledgment append failure is reported to stderr and leaves messages unread; in this revision that warning does not make the read return a failure exit code.

The bus validates that `up_to` names a message in the sender's inbox and advances the cumulative watermark only forward. Duplicate, stale or invalid acknowledgments do not consume newer messages.

An optional `MissionReadCursor` from the already-running daemon lets the CLI start from its membership/acknowledged offset instead of rereading the whole log. Its acknowledgment offset is immediately after the acknowledged message, not after the later acknowledgment signal. The CLI folds valid newer acknowledgments in the captured batch; an unavailable cursor falls back to reading/folding the log. The cursor query does not start a daemon.

The bus tail offset tracks projected bytes. The router replay cursor suppresses historical signal-handler effects. Each member's durable read watermark records consumed messages independently of the process's in-memory notification progress.

## 8. Retry, human interaction and recovery

Backlog changes request delivery without waiting for the periodic reconciliation tick. New messages may be attempted during a turn on qualifying runtimes; every other runtime waits for idle. Screen-observed drafts expire ten minutes after the last local keystroke, with the next reconciliation or eligible session event retrying delivery; a real abandoned draft can then receive the notice and be submitted with it. Pi’s native drafts and Runner’s own leftover notices never expire through this cap. The dispatcher checks every 30 seconds and on Idle. Periodic retries require a notice that is still due, an idle recipient and two minutes since the last attempt. Readiness changes and respawn have their own retry paths; the backoff is not a universal delay on new messages. An acknowledgment that clears the backlog cancels a notice still waiting behind a readiness hold.

The receiving terminal gets its current hold from `TerminalMetadata.delivery` when it attaches or reconnects. A `router/delivery-blocked` event signals a change or clear for that session. The hold carries a count and a reason. In a mission pane, **Inbox waiting** shows the full unread count only while a due notice is blocked. A confirmed but unread batch alone produces no hold, warning or **Deliver now** action. In a linked chat, **Report waiting** counts missions with applicable reports. A notice still in the composer shows **Message not submitted** with no delivery action.

Only an inferred draft can offer **Deliver now**. The dispatcher checks the displayed action against the current report or inbox revision. At reservation the session manager checks the session generation, terminal control, input revision, active composition, typing grace and turn policy. Native drafts, questions and approvals still block the attempt. The exception expires with the attempt, including on refusal or write failure. Normal submission may send a real draft along with the notice. Confirmation and acknowledgment follow their usual paths.

The daemon logs hold changes and warns once when a qualifying hold outlasts the backoff. An `Unsent` leftover from a mid-turn attempt does not warn while that turn runs: its two-minute warning backoff starts when the member next reports idle. The unsubmitted-notice pill still shows during the turn. Unavailable sessions have a separate queued-until-resume warning, with initial reconstruction avoiding repeated warnings for already-stopped sessions.

The daemon associates each desktop composition with the client connection that started it. Connection close or terminal-control handover clears the orphaned flag and emits `InputCleared`; it never commits the composition text. A late clear from a previous connection cannot clear another client’s composition. The app retries failed `Composing { composing: false }` requests while it retains control, cancelling the retry when a new composition starts.

[`router/handlers.rs`](../../crates/runner-daemon/src/router/handlers.rs) routes questions and answers through the mission inbox.

- Messages from `human` carry the resolved recipients. Untargeted text broadcasts.
- `runner ask` creates one `ask` event. Its ID identifies the card and its sender must have been a member at that point in the log. Removing the member later leaves the question valid.
- A `respond` from `human` references the `ask` ID in `question_id`. The first answer creates an inbox message for the original asker with a prompt excerpt, the choice and any non-blank note. The feed shows `choice — note` and hides that inbox copy. `on_behalf_of` does not change the return address.

Fresh start and reopen share [`mount_mission_router`](../../crates/runner-daemon/src/ops/mission.rs). Reopen restores the session mapping and pending questions, and sets the router's replay cursor before mounting the bus. The bus still replays the log to reconstruct inboxes and acknowledgments. Already-read history stays quiet. A replacement agent process starts with no confirmed notices and gets a fresh notice for remaining unread mail once ready.

On reopen the router reconstructs pending questions in log order. If a `respond` marked `delivery: "inbox"` resolved a question but the daemon stopped before appending its message, reconstruction appends the missing copy. A matching `source_event` equal to the response ID prevents a second delivery.

| Boundary | Retained | Recreated or retried |
| --- | --- | --- |
| Desktop disconnect/reconnect | Daemon-owned sessions, bus, router, attempts and notification progress. | Client snapshots and subscriptions. |
| Session exit/respawn | Log, membership and read watermark. | Live process, startup hold, delivery attempts and notification progress. |
| Daemon restart | Persisted mission/session data, event log and read acknowledgments. | Bus projections, router state and dispatch deadlines; session processes follow the normal resume lifecycle. |
| Failed notification | Message bodies and unread state. | Guarded submission or later notification. |

## 9. Reading the code and diagnosing a delay

Follow the path in this order:

| Source | What to inspect |
| --- | --- |
| [`runner-cli/src/msg.rs`](../../crates/runner-cli/src/msg.rs), [`addressing.rs`](../../crates/runner-core/src/addressing.rs) | Producer identity, recipients, captured read batch, output-before-ack ordering. |
| [`event_log/log.rs`](../../crates/runner-core/src/event_log/log.rs) | Append locking, monotonic IDs and tail repair. |
| [`event_bus/mod.rs`](../../crates/runner-daemon/src/event_bus/mod.rs) | Membership, matching messages, acknowledgment validation and batch boundary. |
| [`router/mod.rs`](../../crates/runner-daemon/src/router/mod.rs), [`handlers.rs`](../../crates/runner-daemon/src/router/handlers.rs) | Replay suppression, new-message nudges, backlog publication and human-question routing. |
| [`router/dispatch.rs`](../../crates/runner-daemon/src/router/dispatch.rs) | Attempt deadlines, outcomes, leftover recovery and redelivery eligibility. |
| [`session/manager/mod.rs`](../../crates/runner-daemon/src/session/manager/mod.rs), [`bookkeeping.rs`](../../crates/runner-daemon/src/session/manager/bookkeeping.rs), [`output.rs`](../../crates/runner-daemon/src/session/manager/output.rs) | Readiness, reservations, snapshots, local-input tickets and guarded PTY writes. |
| [`session/state/mod.rs`](../../crates/runner-daemon/src/session/state/mod.rs), [`input_state.rs`](../../crates/runner-terminal/src/input_state.rs), [`delivery_probe.rs`](../../crates/runner-terminal/src/delivery_probe.rs) | Draft evidence, injected-input tracking and submission confirmation. |
| [`router/tests/mod.rs`](../../crates/runner-daemon/src/router/tests/mod.rs) | Manual-clock examples of readiness holds, confirmation, retry, replay and human replies. |

For a delayed message, first check that the log contains a message addressing the intended member and whether a valid `inbox_read` already covers it. Then follow the published backlog and readiness hold. Daemon lines containing `router delivery held`, `router attempt outcome=` and `router resubmitted unsent notice` distinguish a draft/approval hold, an attempted submission and recovery of a leftover. For a repeated notice, check for a new addressed ID, an unconfirmed attempt or a replacement process. A confirmed notice with no read acknowledgment leaves the inbox unread and quiet.
