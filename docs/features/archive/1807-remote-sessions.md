# Start and manage sessions on a paired computer

Tracking issue [#1807](https://github.com/yicheng47/runner/issues/1807) · [Node targeting](1537-remote-cli.md) · [Local session commands](1797-session-cli-consolidation.md)

## Motivation

An operator can start a crew on a paired Mac and [link its reports](https://github.com/yicheng47/runner/blob/v0.23.1/docs/features/1806-remote-mission-link.md) to a direct chat there. Today the operator has to know the chat ID in advance or use the other computer. Let the operator find an existing chat, start a new one with a first turn, or open a standalone terminal on the host from the same CLI.

```sh
host=Mac-Studio
runner --node "$host" session list --project runner --kind chat --json
chat=$(runner --node "$host" session start --runtime codex --project runner \
  --prompt "Read AGENTS.md and summarize the review process." -q)
runner --node "$host" session show "$chat"
# Optional, with an existing mission ID on this host in the same project
runner --node "$host" mission link "${mission:?Set the host mission ID}" --chat "$chat"
```

## Scope

Reuse the paired companion connection, existing host tabs and existing session commands. Launching a chat leaves mission links, terminal control and the host's current focus alone. Pairing, new desktop controls, archived discovery, unarchive and remote terminal I/O are outside this issue. [#1808](https://github.com/yicheng47/runner/issues/1808) owns `capture`, `send` and `send-key`. A first prompt is part of chat launch.

### Select the host and session

- Accept the global `--node` before or after the command. Preserve the local path for no flag, `--node local` and the current node. Apply the existing [caller restrictions](../../../crates/runner-cli/src/command.rs) first. A mission member may use the local session operations already in scope. Inside a mission, allow only the existing `--node local` exception and reject other targets before contacting a peer. Reject incomplete mission context as today. Never fall back to local execution after a remote error.
- Use the existing node resolver. For remote commands, trim references and reject blanks and `remote:` pseudo-IDs. Require an explicit session for `show` and every mutation of an existing session. Never infer a remote target from the calling chat or working directory.
- Resolve session references against one host [overview](../../../crates/runner-core/src/companion/overview.rs), exact ID first, otherwise a unique nonempty prefix across all visible kinds. Resolve before checking the command's allowed kinds. Use full IDs for actions. An archived or missing session, ambiguous prefix or unsupported argument is a usage error (exit 2). A known but ineligible target or unsupported feature exits 1. Neither sends a mutation.

### Start a chat or terminal

```text
runner --node <host> session start (<role> | --runtime <runtime> | --shell)
    [--project <id-or-name>] [--cwd <host-path>] [--worktree <branch> [--base <ref>]]
    [--model <model>] [--effort <level>] [--speed <speed>]
    [--prompt <text> | --prompt-file <path-or-dash>]
```

1. Follow remote mission launch for location. Require `--project` or `--cwd`. Resolve a project by exact host ID or unique exact name. Require an explicit directory for a project without a path. With both, keep the project and use the supplied directory. A directory alone files the tab in Recents. Pass the host path verbatim, including Windows paths. Only the host checks the directory, resolves Git refs and creates or reuses a checkout. Never expand, translate or canonicalize a remote path on the caller.
2. Resolve the role by ID or unique handle (allow `@`) or the requested runtime against the host catalog. Preserve saved role defaults and pass explicit model, effort and speed overrides through the existing launch path. Reject remote `--target`. Treat `--runtime shell` as `--shell` and reject all agent-only flags for shells. Use the remote CLI's existing initial size of 120 columns by 40 rows where required.
3. Read `--prompt-file` on the caller, including `-` for stdin, using the local session text reader. Reject blank prompts and conflicting sources before submission. Send the text once through the host's existing initial prompt support. Do not echo the prompt in results, diagnostics or logs. A successful start acknowledges creation. It does not promise a completed first turn.

### List and inspect

`session list` returns the sessions visible in the target overview. Intersect supplied filters. Return an empty array for a valid query with no matches. `session show <session>` describes one of those same sessions. Neither command attaches to a terminal, takes control or marks anything viewed.

| Filter | Meaning on the selected host |
| --- | --- |
| `--live` | Include starting, idle, working and needs-you states. Exclude stopped, error and unrecognized states. |
| `--kind chat\|member\|shell` | Map companion Chat, Agent and Shell respectively. Preserve an unknown kind as unknown and refuse mutations on it. |
| `--project` | Match the current project of the owning tab or mission by ID or unique exact name. |
| `--mission` | Resolve exact ID or unique prefix. Include its members and drawer shells. |
| `--tab` | Require an exact saved tab ID. Traverse both sides of each split and include the tab's attached shells. |
| `--search` | Case-insensitive literal substring of title, member handle or runtime. |

Reject remote `list --archived`, `list --tab here`, `unarchive` and the three terminal I/O verbs with exit 2. Preserve existing local behavior. Missing or unknown pane data cannot establish ownership. Leave unavailable location fields null and refuse pinning when the containing tab is not unique.

### Manage an existing session

| Command | Target and companion action |
| --- | --- |
| `stop <session>` | `Stop` a chat or member, including the existing no-op for an already stopped agent. `Close` a shell so the host removes the terminal from its layout. |
| `resume <session>` | `Resume` a stopped or crashed chat or member with `restore_in_main: false`. Surface checkout errors without silently switching to the main checkout. |
| `restart <session>` | `Restart` a mission member only. Keep its mission and slot. |
| `rename <session> <title>` | `Rename` the direct chat session. Reject a blank title. Leave sibling panes alone. |
| `pin <session>` / `unpin <session>` | Find the direct chat's saved tab and send `Pin` with a Tab target and the desired boolean. Pinning applies to the whole tab, including siblings. |
| `fork <session> [--title <title>]` | `Fork` a direct chat with native fork support and a captured conversation key. The host checks eligibility. Reject a blank supplied title. Return the new chat ID. |
| `archive <session> [--with-missions]` | `Archive` the direct chat with a Session target. Only an explicit flag includes linked missions, in the same host action. Return the host's archived mission IDs. Never remove worktrees. |

Use the existing companion action for each command. The CLI checks kind and known ownership before dispatch. Keep host lifecycle, launch, version and worktree checks authoritative. A stale target never authorizes substituting another session or issuing a second write.

### Compatibility and results

Extend [companion actions](../../../crates/runner-core/src/companion/actions.rs) additively. Update decoding diagnostics, feature advertisement and all Rust constructors. Keep old messages valid and omit new fields at their defaults.

| Request | Wire change | Required host support |
| --- | --- | --- |
| `StartChat` with a prompt | `initial_prompt: Option<String>` as `initialPrompt`, default absent | `startChatPrompt` |
| CLI `StartChat`, `StartShell` and `Fork` | `create_tab: bool` as `createTab`, default false, true for these CLI requests | `createTab` |
| `Archive` with linked missions | Existing `withMissions: true` and `archivedMissions` reply | Advertise `archiveWithMissions` for the existing combined action. Older hosts can ignore the flag and archive only the chat. |

Check the ordinary action capability and only the extra capabilities the command needs, including `worktreeStart` for a checkout. Use negotiated features from the overview or catalog. Refuse missing support before mutation with a host upgrade hint. Extend the [route's capability checks](../../../crates/runner-daemon/src/remote/client/route.rs) for new launch fields so a reconnect between lookup and dispatch cannot silently drop them. Keep existing desktop and phone requests compatible, including the desktop's legacy archive handling.

For `createTab`, share [local session placement](../../../crates/runner-daemon/src/ops/session/pane_io.rs) on the host. In one immediate transaction recheck the direct session, reuse any tab already covering it after concurrent repair, or create exactly one single-pane tab under the resolved project. Notify layout changes only for new placement. An already removed shell leaves no ghost tab. The CLI never sends a second layout request. Omitted or false `createTab` preserves split-pane, drawer and desktop fork behavior.

- Keep the existing `session` ID in companion launch replies. For `createTab` return the actual nullable `tabId` and `paneId` from placement. Return the acknowledged session ID for start, fork, resume and restart. Where the action normally acknowledges with null, return the resolved target ID. A lagging overview must not turn a confirmed creation into a second launch. Never invent a pane ID from a split's position.
- Use the local session table and show layout with a clear host name in human output. Quiet output prints one full session ID per line, including the new ID for start and fork. JSON uses a list of rows for `list` and one object otherwise. Include the resolved `node` as in [remote mission output](../../../crates/runner-cli/src/command/remote_mission.rs), plus `session_id`. Start and fork include placement. Rename, pin and archive retain the corresponding local result keys, including `archived_mission_ids` when requested. Start also reports kind, runtime, role, project, cwd and execution target when known.
- List and show include `kind`, `title`, `runtime`, `status` (the companion state), `project_id`, `tab_id`, `mission_id`, `handle` (member), `role_handle`, `pinned` and `cwd` where available. Use local snake_case field names. Show also includes the available model, effort, execution target, checkout and resumability. Expose only companion-visible data. Leave unavailable fields null or absent. Keep launch commands, environment, conversation keys and terminal content private.
- Follow [remote link recovery](https://github.com/yicheng47/runner/blob/v0.23.1/docs/features/1806-remote-mission-link.md#result-and-recovery). Distinguish a definite refusal from a lost or malformed acknowledgment. An uncertain write exits 1 with the node, any known ID and a `session show` or `session list` command to inspect the result. Never retry automatically or silently drop options. A combined archive can fail after the host has archived the chat. If the receipt is missing or invalid, report possible partial completion and suggest inspecting the host's chat and mission lists. Never send follow-up archive actions.

## Implementation phases

1. Extend the wire types, [host handlers](../../../crates/runner-daemon/src/companion/actions.rs), feature checks and shared tab placement. Keep defaults compatible and cover them with protocol and daemon tests.
2. Extend [CLI dispatch](../../../crates/runner-cli/src/command.rs) and reuse [session validation](../../../crates/runner-cli/src/command/session.rs), remote resolvers and output conventions. Cover reads, single-action writes, failures and real paired daemons.
3. Update help, diagnostics, `AGENT_GUIDE`, the [managed skill](../../../crates/runner-core/src/protocol/agent_skill.rs), goldens and [host handoff instructions](../../../AGENTS.md#hand-off-a-mission-to-a-paired-host). Show how to discover a host chat before linking. Update [Drive Runner from agents](../../guide/guides/drive-runner-from-agents.md), [Remote access](../../guide/guides/remote-access.md), [Sessions](../../guide/concepts/sessions.md), [Missions](../../guide/concepts/missions.md) and their Simplified Chinese counterparts. Regenerate both CLI references with `make guide-cli`.

## Verification

### Automated checks

- Round-trip old and new requests and replies. Check invalid field types, independently missing capabilities, a changed route, first-turn delivery once, fast shell exit, concurrent placement repair and unchanged desktop split and drawer launches.
- Use a scripted CLI caller for flag placement, local passthrough, caller isolation, wrong or ambiguous IDs, unknown kinds, projects, nested panes and drawers, all filters and verbs, prompt text, file and stdin, host-only paths, incompatible flags, output and error codes. Assert zero writes on rejection and exactly one on success or uncertain acknowledgment.
- Extend the [two-daemon test](../../../crates/runner-cli/tests/remote_nodes.rs) for a real companion round trip, host-only effects and returned IDs. Exercise older-host rejection with a fixture that controls advertised features. Run affected crate tests, workspace Clippy, formatting, `make guide-cli-check` and `python3 script/check-guide-translations.py`. Stress new or changed tests waiting on real work with 20 nextest runs per the repo guide.

### Live checks on macOS

QA uses the [same-Mac two-host relay fixture](../../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) under the shared QA lock. Use the candidate CLI pointed at the isolated client and only test-owned sessions, missions and scratch repositories. Record the candidate, commands, host observations, screenshots and verdict per case in `docs/tests/runs/1807-remote-sessions-mac.md`.

1. **Targeting and discovery** ([CLI-NODE-01 and CLI-IO-01](../../tests/regression/cli.md), [REMOTE-LINK-01](../../tests/regression/remote.md)). Compare local, current-node and paired-host results. Filter a chat, split tab, member and drawer shell by their host IDs. Find the intended chat from the client and link an owned mission with its ID. Verify the destination on the host. Reject ambiguous IDs, implicit show, flags unsupported remotely and remote calls inside a mission without changing either computer.
2. **Launch and placement** ([REMOTE-CHAT-01 and REMOTE-WIN-02](../../tests/regression/remote.md)). Start a role chat with a tiny prompt from a client-only file, a runtime chat in a host-only checkout and a standalone shell. Confirm one initial turn, the correct host path and project, and one saved tab per start after refresh. Confirm no new local tab, focus change, stray drawer tab or changed split.
3. **Chat lifecycle** ([REMOTE-CHAT-04](../../tests/regression/remote.md)). Use an owned fork-capable chat after its first turn. Rename it, pin and unpin its split tab, fork into one new tab, stop and resume. Compare CLI IDs and visible host state. Archive a test chat alone and another with a linked test mission. Verify the reported IDs, unrelated mission survival and retained checkout.
4. **Member and shell lifecycle** ([REMOTE-TERM-03](../../tests/regression/remote.md)). Stop and resume an owned member, restart it and verify its slot. Close a standalone shell and a drawer shell with `stop`. Confirm no dead terminal remains, the other panes are intact and wrong-kind mutations have no effect.
