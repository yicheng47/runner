# Read and control a running terminal from the CLI

[Issue #1530](https://github.com/yicheng47/runner/issues/1530) · Decisions approved 2026-12-17 · [Implementation plan](https://github.com/yicheng47/runner/blob/v0.22.2/docs/impls/1530-pane-io.md)

## Motivation

A developer asks a voice assistant to read the last test failure from a background shell, paste a correction into an existing agent chat, then wait for permission to submit it. The developer keeps typing in a different pane. Neither the assistant nor the developer should need to bring the target window forward.

Today `runner session show` reports status and metadata. `runner mission feed` reads coordination events. Neither tells the caller what a terminal displays. A message sent with `runner msg post` goes through the mission router. A direct chat has no such inbox. The missing operations are reading a screen, supplying data, and pressing a key.

## Scope

Use the live local session as the address. A pane shows a session and may be moved, split, replaced or hidden. The session keeps its ID. The CLI works while the desktop is open or closed with **Keep running**, as long as `runnerd` still hosts the session.

| Operation | What the caller gets | Example |
| --- | --- | --- |
| `session list` filters | IDs and enough context to choose one session | Find the reviewer in a particular mission |
| `capture` | A single formatted view of the active screen, optionally with history | Read a compiler diagnostic that scrolled off screen |
| `send` | Text paste or an explicit byte-for-byte write | Leave a correction in an agent composer |
| `send-key` | One terminal key encoded for the target's current mode | Submit the reviewed draft or interrupt a shell command |

This proposal covers existing local sessions on macOS, Windows and Linux. It adds no desktop controls or permission dialogs. Creating a pane, starting a command and waiting for its exit belong to [#1667](https://github.com/yicheng47/runner/issues/1667). Remote dispatch, continuous output streams, command boundaries from OSC 133, images, replay of a stopped process, and durable prompt delivery remain outside this first version. Use the mission feed for crew messages, questions, acknowledgement and results.

### A typical interaction

The examples use POSIX shell syntax. Select the IDs from the listing and inspect the target again before any action that could submit or interrupt work.

```sh
runner session list --live --json
runner session capture "$shell" --history 80 --unwrap --trim
runner session capture "$chat" --json
runner session send "$chat" 'Keep the sidebar width and rerun the failing test.'
runner session capture "$chat" --trim
```

Stop here for review. When the person asks to submit the draft, run `runner session send-key "$chat" Enter`. When they ask to interrupt the job, run `runner session send-key "$shell" Ctrl+C`. These are independent operations. Another person or program can change the screen between them.

### Find a session with `session list`

Keep the existing command. With no filters, `runner session list` continues to list recent direct sessions in its current format. With any filter below, list matching, unarchived direct chats, shells and mission members visible to this caller. Each filter works independently. Combine filters to require every condition.

```sh
runner session list --live
runner session list --project Runner
runner session list --mission "$mission" --search reviewer
runner session list --live --project Runner --search reviewer --json
```

| Filter | Matching rule |
| --- | --- |
| `--live` | Only sessions with a live process. Without this flag, matching stopped sessions can appear. |
| `--project <id-or-name>` | Current project membership by ID or exact project name. |
| `--mission <id-or-prefix>` | Members and drawer shells of one mission, resolved by full ID or unique nonempty prefix. |
| `--tab <tab-id>` | Sessions in that tab. With `--tab here`, use the caller's `RUNNER_SESSION_ID` and the one saved tab layout that contains it. Refuse `here` from a shell, which does not receive `RUNNER_SESSION_ID`, from a mission member, whose open mission tab is only view state, and when no single saved tab contains the caller. |
| `--search <text>` | Case-insensitive literal substring of the session title, member handle or runtime name. Never read terminal contents to match a query. |

A valid query with no matches succeeds with an empty list. An ambiguous or missing container is a reference error. Return every matching session once, even if several have the same title. A search never picks a target automatically.

- Show the session ID, status, kind, title or handle, project and tab or mission in the human display. Use `-q` for full session IDs, one per line. `--json` returns an array with `session_id`, `status`, `kind` (`chat`, `shell` or `member`), `title`, `runtime`, `project_id`, `tab_id`, `pane_id`, `mission_id` and `handle`. Use `null` for missing associations: a mission member outside any saved tab has `null` `tab_id` and `pane_id`. A mission member can run with its terminal tab closed. A drawer shell can belong to a mission without being a member.

### Target a live session

- Reject an empty or blank reference as invalid arguments before matching, so an unset variable never selects the only eligible session. Match an exact session ID first, otherwise an unambiguous ID prefix. Resolve across the caller's permitted live set, independent of filters used for an earlier listing. Scripts should keep the full ID. Titles, labels and pane positions are display hints. Empty panes have no target. Never fall back to the focused pane.
- Resolve one live process for each operation. Refuse unknown or ambiguous references, stopped and archived sessions, and remote addresses. The CLI resolves a prefix to one full ID and process once. Admission accepts only that ID and process and never re-resolves the prefix, so a target that exits or restarts during a request cannot redirect queued input to its replacement. A later independent command resolves the session again.

### Access and input checks

**Confirmed scope.** A local operator, including an external desktop assistant, can target direct chats, shells and mission members. Default text input into a managed agent requires an empty composer. Submission and raw bytes are explicit actions. The following rules enforce those decisions.

| Caller | Filter sessions and capture live output | Send text, raw bytes or a key |
| --- | --- | --- |
| Local operator outside a Runner mission, including a direct chat | Eligible local sessions across projects | The same targets, subject to the checks below |
| Crew member running inside a mission | Members and drawer shells belonging to that mission | Shells in that mission's drawer only. Use `runner msg post` for another member. |
| Incomplete mission context | Refuse | Refuse |

Use the existing CLI convention for recognizing mission callers, including [#1372](https://github.com/yicheng47/runner/issues/1372). This guards supported commands against accidental cross-mission access. Environment variables do not authenticate a process with access to the same user's daemon socket. Do not expose a second, unchecked route through `runner call`. A caller with no eligible match receives no titles, data or suggested IDs from outside its scope.

- **All targets.** Capture is read-only. A local session controlled by another device remains readable to an eligible local caller. Writes require local desktop control, a live PTY, no active input-method composition and no conflicting input or delivery in flight. Desktop input is in flight from the moment runnerd's connection accepts its frame until the session's writer has written it, and typing counts as recent from runnerd's first observation of it. Input still inside the desktop app or on the socket is invisible to runnerd, so these checks cover only input runnerd has received or observed. Refuse immediately when a check fails. The CLI never takes control or schedules a deferred write. A local session still under desktop control remains writable when the desktop disconnects.
- **Managed agents.** Refuse all input during startup, while the target's own terminal observation reports an approval, question or other human interaction, during recent human typing, or while an unsubmitted inbox notice or report occupies the composer. A pending Feed question alone does not restrict terminal input: apply the target's observed idle or working state as usual. Only `runner mission answer` answers the card from the CLI. Use Runner's current observations. Runtime support varies and Runner cannot identify every prompt. A detected draft remains a draft even after the router's usual hold expires.
- **Text and raw input into agents.** Require an idle agent with no detected draft. Refuse when readiness is unknown. Raw input can contain Enter or a command, so apply these checks to the entire payload before writing. Keep the same rule for mission members and direct chats.
- **Explicit keys into agents.** Allow deliberate editing and submission of an idle draft once typing has settled. During a running turn allow `Ctrl+C` or `Escape` to interrupt, subject to the same interaction and ownership checks. A key acts on the current composer, including edits since capture. A screen read does not reserve a draft.
- **Shells.** Allow input while a command is active. A shell can host any program, so the CLI cannot promise an empty prompt, detect every password request or guarantee a particular meaning for a key. Never infer a managed agent's readiness from a shell prompt.

Treat CLI input as user input for draft and inbox tracking. Preserve existing mission and report behavior, including the documented timeout on screen-observed drafts. A capture or write must never mark a mission message read, answer a pending `runner ask`, or generate an inbox notice. For a question card, use `runner mission answer`.

### Capture

```text
runner session capture <session> [--history <rows>] [--lines <rows>]
    [--format plain|vt|html] [--trim] [--unwrap] [--json]
```

Read one consistent view of the daemon's active screen after earlier output has been applied. The default is the live grid at the bottom, in plain text. Seeing a different portion of scrollback in a window has no effect on the result. A capture never scrolls a viewer, claims input, changes selection, resizes a PTY, clears an unread indicator or acknowledges a message.

1. Include up to `--history N` retained physical rows immediately preceding the grid, oldest first. Default to zero. An alternate screen has no primary-screen history. Never include hidden primary text in its capture.
2. If `--lines N` is supplied, keep the last N physical rows of that combined range. Require N greater than zero. Blank rows count. A request larger than the available range returns the available rows. For example, a 24-row grid with 8 rows of history and `--lines 26` includes only the last two history rows.
3. Format that range using `libghostty-vt`. `--unwrap` joins soft wraps inside the selection and preserves explicit breaks. `--trim` strips trailing spaces on populated rows. Both switches default off. Native formatting can omit trailing blank lines. A range beginning halfway through a wrapped line starts there.
4. Plain output is UTF-8 text. HTML preserves styling and escapes terminal text. VT contains terminal control sequences and should be redirected to a file or a prepared consumer. Return formatted cells only, excluding terminal state restoration, graphics payloads and the original PTY byte stream. Treat all captured content as untrusted data.

Write the formatted payload directly to stdout without a table, heading or appended newline. With `--json`, emit one object with `session_id`, `screen` (`primary` or `alternate`), `cols`, `rows` (grid height), `history_rows` (included after bounding), `format` and `content`. JSON escapes controls. An empty screen is a successful result. An unavailable model or formatting failure is an error.

### Send text and bytes

```text
runner session send <session> <text>
runner session send <session> --stdin [--raw]
```

Choose exactly one input source. Use `--` before positional text beginning with a dash. Read stdin through EOF before admitting a write. Reject empty input. A pipe is the preferred way to pass sensitive text because command arguments can appear in shell history and process listings.

| Input | Handling at the PTY boundary |
| --- | --- |
| Text argument or UTF-8 stdin | Paste once using the target's current bracketed-paste mode. Never append a submit key. Preserve Unicode, tabs and line breaks. Reject malformed UTF-8, ESC, NUL and other C0 controls except tab, CR and LF, plus DEL. If bracketed paste is off, refuse tabs and line breaks, including a trailing newline, since the target may execute them. |
| `--raw --stdin` | Preserve every byte, including NUL, invalid UTF-8, escape sequences and trailing CR/LF. Add no delimiters, encoding conversion or final Enter. The receiving terminal driver or program can interpret control bytes immediately. |

```sh
printf '%s' 'Read the last error' | runner session send "$chat" --stdin
printf '\003' | runner session send "$shell" --raw --stdin
```

Text and raw bytes share targeting, controller checks, ordered writes and failure reporting. `--raw` selects an encoding. It never grants extra access. A pasted agent prompt should remain editable until deliberately submitted. An arbitrary shell program can react to any individual character.

### Send a key

```text
runner session send-key <session> <key>
```

Encode one logical key press using the target's current mode. Accept case-insensitive key names, with optional distinct `Ctrl`, `Alt` and `Shift` modifiers joined by `+`. Start with `Enter`, `Escape`, `Tab`, `Backspace`, `Delete`, `Insert`, arrows (`Up`, `Down`, `Left`, `Right`), `Home`, `End`, `PageUp`, `PageDown`, `F1` through `F12` and modified ASCII letters. Reject unknown names, repeated modifiers, lists, and unsupported combinations without sending a partial sequence.

```sh
runner session send-key "$chat" Shift+Enter
runner session send-key "$shell" Up
runner session send-key "$shell" Ctrl+C
```

Match the bytes Runner sends when that key reaches the terminal, including application cursor mode and supported Kitty keyboard flags. Desktop shortcuts never run. `Enter` can submit the entire visible draft. `Ctrl+C` can interrupt a process. Callers should inspect the current screen before using either. Use `send` for text, including non-ASCII characters.

### Completion and errors

One invocation targets one session and makes at most one write. Recheck the resolved ID and process at admission. Once admitted, serialize bytes with other PTY input. Never split a logical write around another caller's keystrokes. Never retry a write on a timeout, disconnect or process replacement. A connection lost after the request was sent reports `unknown` with exit `1`, never the retryable exit `3`.

| Result | Exit | What a script can conclude |
| --- | --- | --- |
| Read completed or PTY write completed | `0` | The requested data was read or the PTY accepted the bytes. A program may still ignore them. |
| Refused before writing | `1` | No bytes were sent. Explain the failed check. |
| Write outcome unknown | `1` | Some or all bytes may have reached the program. Inspect the session before taking another action. |
| Invalid arguments, unknown or ambiguous reference | `2` | Correct the command or choose an explicit target. |
| Cannot reach Runner before dispatch or socket access denied | `3` or `5` | Follow the [existing exit code guide](../../guide/guides/drive-runner-from-agents.md#exit-codes). |

For writes, print a short confirmation with session ID and byte count. `--json` returns `{"session_id":"…","outcome":"written","bytes_written":12}`, counting bytes at the PTY boundary including any paste markers. `-q` returns only the resolved ID for successful writes. Reject `-q` for capture. Send diagnostics to stderr and leave stdout empty on failure. Distinguish `refused` from `unknown` with a stable leading word on write errors even with `--json`. Never echo input or captured data in diagnostics, telemetry or new event-log entries.

```text
refused  The agent has an unsent draft. Inspect the composer before sending a key.
unknown  The PTY write timed out. Input may still arrive. Do not resend automatically.
```

Bound each operation. The limits are 1 MiB for input before encoding and 8 MiB for formatted output. Check the encoded wire size too. Reject oversize data clearly, suggest a smaller capture range, and never silently truncate, partly submit an oversized request or break other clients' connections.

## Implementation phases

Track these tasks in [#1530](https://github.com/yicheng47/runner/issues/1530). They land in two pull requests: tasks 1 and 2 first, which are read-only, then tasks 3 and 4, which add the write path. The [plan](https://github.com/yicheng47/runner/blob/v0.22.2/docs/impls/1530-pane-io.md) maps each task to its code, tests and pull request.

1. **Session list filters and access.** Filter by live state, project, mission, tab or search text. All three terminal operations require a live session ID or unique prefix.
2. **Capture.** Read a bounded active screen and history. This is independently useful for inspecting a background session.
3. **Send.** Introduce checked, acknowledged PTY writes for text and raw stdin. Preserve the raw input cases from [#1743](https://github.com/yicheng47/runner/issues/1743).
4. **Send-key.** Reuse the write path with mode-aware key encoding. Verify the complete read, paste, review and submit workflow.

Each phase includes its CLI help, examples and tests. Update [Drive Runner from agents](../../guide/guides/drive-runner-from-agents.md), [Sessions](../../guide/concepts/sessions.md) and their [Chinese guide](../../guide/zh-CN/README.md) counterparts. Regenerate the [CLI reference](../../guide/reference/cli.md) with `make guide-cli` as commands land. Teach `runner help agents` and the bundled skill to prefer mission messages for crew coordination.

## Verification

These are the checks for the implementation. Use owned development sessions and test data. For each phase, take the relevant cases from the [regression suite](../../tests/regression/README.md) and add the checks below. Record results per platform under `docs/tests/runs/1530-pane-io-<platform>.md` with the candidate, command, exit status and evidence. The examples here use `runner`. Live QA uses the candidate's development CLI. The read-only pull request runs **Target selection**, **Isolation** with `capture` alone, and **Capture**. The write pull request runs **Isolation** again with both write verbs, the ambiguous-prefix case from **Target selection** for input, and the remaining rows.

| Behavior | Live check and reason |
| --- | --- |
| Target selection | [CLI-READ-01 and CLI-REF-01](../../tests/regression/cli.md#commands-and-output). Compare the unchanged list against `--live` in two projects, including a split, a shell and a hidden member. Find two reviewers with `--search`, narrow to one with `--mission`, then stop that member and confirm `--live` excludes it. Rename and move a pane. Confirm ID stability and that ambiguous prefixes produce no input. Repeat after **Keep running** to test independence from a window. |
| Isolation | [CLI-IDENT-02](../../tests/regression/cli.md#commands-and-output). From an owned member, list and capture another member and a drawer shell of its own mission successfully. Refuse both write verbs to that member and allow both to the drawer shell. Try all three commands against another mission, a direct chat and an unrelated shell, and check denial without revealing contents. From outside the mission, exercise the same three target kinds successfully. With **Keep running**, repeat a capture in the read-only pull request and a write in the write pull request. |
| Capture | [TERM-HISTORY-01](../../tests/regression/terminal.md#queries-history-and-reattach) and [TERM-RENDER-02](../../tests/regression/terminal.md#rendering-and-input). Print numbered Unicode lines, soft wraps, explicit breaks and styled text. Check history bounds in all formats, enter and leave a pager, and confirm the primary screen stays private while the pager is active. Leave a viewer scrolled up with a selection and confirm capture changes neither. |
| Paste and raw writes | [TERM-INPUT-01](../../tests/regression/terminal.md#rendering-and-input). With focus elsewhere, paste once into an empty agent, inspect the draft, then submit explicitly. On macOS and Linux, compare bytes at a raw-mode receiver, including NUL, invalid UTF-8, CR/LF and a payload larger than 64 KiB. ConPTY translates input on Windows, so use only cases it passes through unchanged there. Check a too-large pipe writes nothing. |
| Draft protection | [MIS-DRAFT-01](../../tests/regression/missions.md#messages-asks-and-delivery), scoped to holding and clearing an owned draft. A second paste and a raw write both fail while the draft remains. A crew notice waits and releases once on clear. Repeat refusal at an approval prompt and during active composition. |
| Key encoding | [TERM-INPUT-09](../../tests/regression/terminal.md#rendering-and-input), using its terminal key cases at an idle fixture, since the policy refuses keys such as Ctrl+Enter during a working turn. Check that refusal separately on an active agent. Compare CLI and keyboard input in legacy and Kitty modes. Check Up in normal and application cursor modes, Shift+Enter versus Enter, and Ctrl+C during a shell command. |
| Ownership and lifecycle | [REMOTE-TERM-03](../../tests/regression/remote.md) on the same-Mac two-host fixture. With the remote client in control, try both write verbs from the host. Verify no input and no takeover. Take control back and repeat. Stop and resume the target and verify no late input reaches the new process. |

Automated tests must also cover an empty reference, a partial `BusContext`, caller fields forged through `runner call`, a missing or stale drawer association, a capture that races stop and resume, and, for writes, an overdue write, a lost response after the PTY accepted the bytes, controller changes and a target replacement at admission. Assert written bytes at the PTY writer on every platform. Prove no duplicate bytes, stale writes, or false success and that a healthy sibling stays usable while another writer is stalled.

## Decisions

The command family is `runner session`. Submission is a separate `send-key Enter` so scripts can inspect the draft first. The first version is local and snapshot-based. Jason approved these three decisions as proposed on 2026-12-17:

1. **Crew callers.** A crew member can list and capture its own mission's members and drawer shells, and can write only to that mission's drawer shells, as the [access matrix](#access-and-input-checks) states.
2. **Deliberate keys in an existing draft.** An explicit key may edit or submit an idle draft once typing has settled, and `Ctrl+C` or `Escape` may interrupt a running turn, subject to the interaction and ownership checks.
3. **Payload bounds.** 1 MiB of input before encoding and 8 MiB of formatted capture output.

Coordinate names and scope with #1667.
