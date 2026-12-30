# Inspect and manage remote missions from the CLI

Tracking issue [#1806](https://github.com/yicheng47/runner/issues/1806) · Follows [remote mission linking](https://github.com/yicheng47/runner/blob/v0.23.1/docs/features/1806-remote-mission-link.md), shipped in [#1815](https://github.com/yicheng47/runner/pull/1815)

## Motivation

A laptop operator can launch a mission on Mac Studio and link it to a chat there. When the mission needs a decision, the operator should be able to read the question, answer it with any conditions intact and check the result from the laptop. The reporting chat stays on Mac Studio.

## Scope

Extend `runner --node <host> mission` for an external operator. Use the existing paired host connection. Resolve an explicit mission ID or unique prefix on that host. Reject missing, ambiguous and foreign references before any write. Keep the current restrictions on mission members targeting another host. Preserve local commands, including `--node local` and the current computer's name.

### Inspect one feed window

```sh
runner --node "$host" mission feed "$mission" --limit 30
runner --node "$host" mission feed "$mission" --types ask --from qa --json
runner --node "$host" mission feed "$mission" --all
```

Fetch the latest window with `ClientMessage::Feed`, print it and exit. Select the newest events first and match local output ordering, chronological in plain text and newest first in JSON. Use the local default limit of 50, maximum of 500 and empty result for zero. Apply the filters to the requested window. Respect the companion page size and attachment metadata limits. Reading the feed leaves inboxes, questions, follows and terminal control unchanged.

- Match `--from` against the sender and `--types` against the local CLI event names, including `message`. Combine both when supplied. Keep question IDs, choices, answer notes and senders usable in text and structured output. Preserve the event identity and timestamp. Omit unavailable log offsets and keep private attachment paths off the wire.
- Reuse the [CLI feed filters](../../../crates/runner-cli/src/command/feed.rs) and output conventions. Plain output hides routine updates and duplicate answer messages, while retaining failures. Explicit types can request hidden kinds. `--all` includes routine events. Unfiltered `--json` returns the full window of remote events, subject to companion data limits. Document the remote JSON shape and any differences from local log records.
- The [host feed](../../../crates/runner-daemon/src/companion/feed.rs) currently drops session status, inbox reads and answer copies before building the page. Provide a negotiated, opt-in way to include these events for the CLI. Preserve the existing desktop and phone feed and push behavior. Older hosts still serve their normal feed for plain reads. Explain the legacy projection in the guide. If the caller requests the full event set or an omitted event type, report the upgrade requirement instead of silently returning incomplete results.
- Refuse remote `--watch` (including `--follow`), `--since` and `--oldest-first` as unsupported. Remote `mission wait`, `msg post`, streaming, new reporting routes and agent messaging are outside [the agreed scope](https://github.com/yicheng47/runner/issues/1806). Leave local support intact.

### Act on a question

For example, dismiss a question, reopen that same question, then answer it with a condition.

```sh
runner --node "$host" mission dismiss-question "$mission" "$question"
runner --node "$host" mission reopen-question "$mission" "$question"
runner --node "$host" mission answer "$mission" "$question" "$choice" --note "Use the development profile only."
```

Use the existing companion actions and host question rules. Dismiss sends no reply. Reopen restores the same question. Answer targets the supplied question ID, and the host decides whether the question is still pending. A stale or already answered question must never redirect the answer to a different question.

Read `--note` or `--note-file <path|->` on the calling computer, using the local command's mutual exclusion, trimming and blank-note validation. Add an optional `note` to `AnswerRequest` and advertise `answerNote` in `Welcome.features`. A host without that capability can still accept a plain answer. Refuse a supplied note before submitting any answer to such a host. Pass the choice and condition together through the existing host response path so the asker receives one reply and the feed records the note.

### Organize the mission

```sh
runner --node "$host" mission rename "$mission" "Review desktop release"
runner --node "$host" mission pin "$mission"
runner --node "$host" mission unpin "$mission"
runner --node "$host" mission move "$mission" --project "$project"
runner --node "$host" mission move "$mission" --unfile
```

Match local semantics. Require exactly one move destination. Resolve the project by ID or unambiguous exact name in the remote catalog. Unfiling returns the mission to Recents. A same-project move leaves order and links intact. Preserve the working directory, pin state and unrelated sidebar order when moving. Apply the existing host rule that moving a mission out of its linked chat's project drops the link. Verify these effects with the host's state, including mixed chat and mission rows.

### Failures and compatibility

Follow [remote mission dispatch](../../../crates/runner-cli/src/command/remote_mission.rs) and [remote write handling](../../../crates/runner-cli/src/command/remote_write.rs). Validate arguments and capabilities before mutation. Preserve the CLI's text, `--json`, `-q` and exit conventions. Distinguish a request that never went out, a host refusal and an uncertain result. Never retry an uncertain mutation automatically. Point the operator to `mission feed` or `mission show` on the selected host to check what happened. A failed remote operation must never fall back to a local one.

## Implementation phases

1. Add the compatible feed and answer extensions in `runner-core` and `runner-daemon`. Exercise old and new request shapes, defaults and feature negotiation. Keep existing clients working with no protocol version bump.
2. Extend the CLI's remote command validation, target resolution, dispatch and output. Reuse the existing question and organization actions and local parsing where applicable. Cover the new commands and the remaining refusals.
3. Update `AGENT_GUIDE`, the managed Runner skill, help and goldens. Update [Drive Runner from agents](../../guide/guides/drive-runner-from-agents.md), [Missions](../../guide/concepts/missions.md), [Remote access](../../guide/guides/remote-access.md) and their Simplified Chinese counterparts. Regenerate the [CLI reference](../../guide/reference/cli.md) with `make guide-cli`. Document the additive wire behavior alongside the existing companion protocol guidance.

## Verification

### Automated checks

- Test the exact feed window, filter combinations, failed statuses, answer copies, empty results, older-host behavior and unsupported flags. Confirm the ordinary companion projection is unchanged.
- Cover note text, local file and stdin, invalid inputs, capability refusal before dispatch, wrong or stale IDs and a lost reply after dispatch. Count calls to show the host receives at most one mutation. Check that unnoted answers still work with older hosts.
- Extend [remote node integration tests](../../../crates/runner-cli/tests/remote_nodes.rs) across two daemons. Check target isolation, project ambiguity, linked and pinned mission moves, no-op moves and subsequent host reads. Use a controlled legacy capability fixture to verify both extensions independently.
- Run relevant CLI, core and daemon tests, the required stress runs for tests using real background work, formatting, Clippy, `make guide-cli-check` and the guide translation check.

### Live checks on macOS

Use the [same-Mac two-host fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) with the reviewed build. Run the commands on A against an owned mission on B. Record candidate identity, commands, outcomes and evidence in `docs/tests/runs/1806-remote-mission-cli-mac.md`.

| Check | Evidence |
| --- | --- |
| Targeting and feed, selected [CLI-NODE-01](../../tests/regression/cli.md) and [REMOTE-MIS-02](../../tests/regression/remote.md) steps | Compare a bounded read, sender and type filters, JSON and `--all` with B's known events. Confirm each command exits, A's local mission is unchanged and unsupported remote commands are refused. |
| Question lifecycle, selected [MIS-ASK-03](../../tests/regression/missions.md) steps | Dismiss and reopen the same ID from A. Check B's pending state and absence of a dismissal reply. Answer with a caller-side note file and verify one delivery with the condition, one resolved question and no duplicate after a second attempt. |
| Mission organization | Rename, pin, unpin, move between projects and unfile. Check B's sidebar and remote `show` after each change, including a same-project move and link removal on a cross-project move. Verify neighboring order, working directory and an unrelated mission stay intact. |
