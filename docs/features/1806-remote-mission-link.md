# Link a remote mission to a chat on its host

Tracking issue [#1806](https://github.com/yicheng47/runner/issues/1806) · CLI linking and unlinking only

## Motivation

For [#1793](https://github.com/yicheng47/runner/issues/1793), a laptop launched a crew on Mac Studio. The crew fetched the spec in its worktree, but routing reports to the operator chat on Mac Studio still required a sidebar drag.

Use the ID returned by [remote mission launch](archive/1537-remote-cli.md) to finish the handoff from the same CLI. Keep launch and link separate so a failed link can be corrected without restarting the crew.

## Scope

The mission and its reporting chat must live on the same host and in the same project. For a new mission, specify the chat’s project at launch, for example `--project runner --worktree "$branch"`. Passing only `--cwd` files a remote mission in Recents.

The caller needs a known destination session ID or unique prefix. An operator can get it on the destination with `runner session list --kind chat --project runner --json`. The laptop agent cannot discover an arbitrary host chat with `runner node show`. Until [#1807](https://github.com/yicheng47/runner/issues/1807) adds remote session discovery, use an ID the operator supplies or already knows, or keep the sidebar drag as a fallback.

```sh
# Link an existing mission and inspect the reporting destination.
runner --node "$host" mission link "$mission" --chat "$chat"
runner --node "$host" mission show "$mission" --json

# Later, redirect reports to another chat or stop sending them.
runner --node "$host" mission link "$mission" --chat "$other_chat"
runner --node "$host" mission unlink "$mission"
```

| Operation | Host behavior |
| --- | --- |
| Link or change chat | One host action groups the mission under the destination, enables reports, drops queued reports for the old chat and immediately queues one “now linked” report with the current phase for the new chat. A refusal preserves the old link. |
| Link to the same chat | Enable future reports even if previously muted. Queue no new “now linked” report. |
| Unlink | Clear the link and queued reports. An already unlinked mission stays unlinked. Preserve the mission, crew, worktree and running sessions. |

### Targeting and errors

1. Preserve local defaults for commands without `--node`, with `--node local` or targeting the current computer. Keep #1537’s restriction on remote calls from inside a mission. For a remote target, require the mission ID for both verbs and explicit `--chat` for link. Trim references before checking for empty or malformed values, including whitespace before `remote:`. Reject `--no-report` because the remote action always enables reports. These usage errors exit 2 before contacting the peer.
2. Resolve each reference by exact ID, then unique nonempty prefix, in one host overview. Match against all visible session IDs before filtering by kind. A missing or ambiguous match exits 2 without a write. This includes archived chats absent from the overview. Never infer a chat from the caller, title, runtime or role.
3. Accept only a literal `SessionKind::Chat`. Shells, mission members and unknown kinds exit 1 without a write. Find the chat’s tab by walking both sides of split panes to the matching session leaf. Compare `Tab.project` with `Mission.project`. Two known Recents entries match. If no leaf can be decoded for a visible chat, leave the project check to the host. A known mismatch exits 1 without a write and suggests moving the mission in the sidebar or choosing another chat. Never move it implicitly. The host rechecks eligibility at write time.

### Result and recovery

A successful write returns a null payload. Read a fresh overview and find the mission by full ID. For link, require the resolved `session_id`, `reports: true` and `archived: false`. For unlink, require an existing mission with no linked chat. This confirms the stored link at read time. Report delivery still depends on chat readiness.

Show the mission ID, title, linked chat and report state. With `-q`, print only the full mission ID. With `--json`, return a flat object with `node`, `id`, `title`, `project_id` and `linked_chat`. The last field matches `.mission.linked_chat` from `mission show --json` and contains `session_id`, `title`, `archived` and `reports`, or `null` after unlink.

The [CLI client](../../crates/runner-cli/src/client.rs) can surface both host refusals and transport failures as the same error variant. Keep pre-dispatch connection errors unchanged. Once the CLI submits the action, use these rules.

| Outcome | CLI response |
| --- | --- |
| The write returns either exact [sanitized host error](../../crates/runner-daemon/src/remote/client/route.rs) `The remote computer refused the request.` or `The host does not serve that request.` | Exit 1 and preserve that refusal. |
| Any other write error, including timeout, route loss or local daemon disconnect | Exit 1 and say the change may have succeeded. Suppress generic retry advice. |
| Acknowledged write followed by failed or conflicting readback, including a missing mission or newly archived chat | Exit 1 and say the host acknowledged the change but its current state could not be confirmed. |

For either unconfirmed outcome, suggest `runner --node <host> mission show <id> --json` with the resolved IDs. Never replay the write automatically.

## Implementation phases

1. Extend [CLI validation](../../crates/runner-cli/src/command.rs) and [remote mission dispatch](../../crates/runner-cli/src/command/remote_mission.rs), including both supported-verb diagnostics. Apply remote-only validation after node resolution. Pass trimmed chat references through [session validation](../../crates/runner-cli/src/command/session.rs).
2. Fetch the overview and negotiated features together with `remote_request(ClientMessage::Overview)`. Check only the requested capability, `linkMission` or `unlinkMission`. A missing capability exits 1 with an upgrade hint before any write. Send one [companion action](../../crates/runner-core/src/companion/actions.rs), then read back with `remote_overview`. This takes three peer requests on success. Reuse the [host link rules](../../crates/runner-daemon/src/ops/mission/link.rs) and `View::MissionLink`. No catalog request, protocol change or new report scheduling is needed.
3. Update CLI help, `AGENT_GUIDE`, the [managed Runner skill](../../crates/runner-core/src/protocol/agent_skill.rs), their tests and goldens. Document the chat ID prerequisite in the [handoff instructions](../../AGENTS.md#hand-off-a-mission-to-a-paired-host), [Drive Runner from agents](../guide/guides/drive-runner-from-agents.md), [Remote access](../guide/guides/remote-access.md), [Missions](../guide/concepts/missions.md) and the corresponding Simplified Chinese guides. Regenerate CLI references with `make guide-cli`.

## Verification

**Automated**

- Script the CLI fake caller with separate lookup, write and readback results. Cover both positions of `--node`, local passthrough, caller isolation, malformed and ambiguous IDs, unknown kinds, split and unknown panes, Recents, cross-project refusal and independent capability checks. Assert zero writes for preflight failures and one for relink. Test both exact refusals, route loss, timeouts, local disconnects and stale, missing or archived readback. Verify exit codes, recovery advice and zero replays. Check human, JSON and quiet output.
- Extend the [two-daemon CLI test](../../crates/runner-cli/tests/remote_nodes.rs) to link, relink, reject a cross-project chat and unlink over the real companion channel. Verify the stored destination after each action. Follow the repository’s stress rule for changed tests waiting on real background work.
- Run `cargo test --locked -p runner-cli`, [the existing host test](../../crates/runner-daemon/src/remote/client/action_tests.rs) with `cargo test --locked -p runner-daemon remote_mission_link_and_unlink_apply_host_rules_and_update_the_overview`, `make guide-cli-check` and `python3 script/check-guide-translations.py`.

**Live after implementation**

Use the [same-Mac two-host development fixture](../tests/full-smoke-test.md#same-mac-two-host-relay-fixture-macos) under the QA lock. Select the relevant parts of [CLI-NODE-01](../tests/regression/cli.md), [REMOTE-LINK-01](../tests/regression/remote.md) and [MIS-LINK-01/02](../tests/regression/missions.md). Use owned idle chats and complete a first turn in each Codex chat. Record the candidate, evidence and gaps in `docs/tests/runs/1806-remote-mission-link-mac.md`.

1. From A, launch a bounded mission on B with an explicit project and worktree. Link to B’s first chat. Verify both sidebars, remote list and show agree. Wait for one “now linked” report there before triggering a test question. Expect one subsequent **Needs you** report there and none on A.
2. Repeat the same link and check that no duplicate link notice arrives. Try a different project and verify the original link survives. Relink to B’s second eligible chat. Verify its “now linked” report includes the pending state. Answer on B and confirm only the second chat receives the subsequent settlement report.
3. Unlink and verify the CLI and both sidebars agree. Trigger another reportable transition and check that neither chat receives it. Confirm the mission ID, member sessions and worktree are unchanged.
