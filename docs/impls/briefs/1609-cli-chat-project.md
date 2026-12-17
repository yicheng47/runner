# Mission Brief: #1609 — Chat-started missions keep the chat's project, `--project` with `--cwd`, live project in `session show`

## 1. Starting Point

- **Tracking issue:** [#1609](https://github.com/yicheng47/runner/issues/1609)
- **Branch:** `feat/1609-cli-chat-project`
- **Worktree:** `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1609-cli-chat-project`. The root checkout stays on `main`. Use this worktree's own `target/`.
- **Base SHA:** `ad7edaa9` (`origin/main`)
- **Authoritative spec:** `docs/features/1609-cli-chat-project.md`. There is no design, since the change has no UI. The spec wins on detail.

## 2. Problem & Outcome

Folder-only projects (#1590) left three CLI/daemon behaviours assuming a project is a directory. Fix all three:

- **Inheritance.** `runner mission start` from a direct agent chat, with no `--project`, files the mission under the chat's current project (or Recents) and links it, whatever the directory. Today it infers the project from `cwd` and silently starts unlinked.
- **Both flags.** `--project` and `--cwd` combine on `mission start` and `chat start`.
- **Live project.** `runner session show` with no argument shows the caller's live project.

## 3. Read First

- `docs/features/1609-cli-chat-project.md`: scope, non-goals, test cases and live checks.
- `crates/runner-daemon/src/ops/mission.rs`: `prepare_mission_inputs`, `prepare_mission_fs` and `register_mission_in_db` (starter and link resolution).
- `crates/runner-daemon/src/ops/mission/link.rs`: `direct_agent_chat` and `ensure_linkable`.
- `crates/runner-daemon/src/ops/project.rs`: `resolve_scope_from_projects` (`ProjectScope::Infer`).
- `crates/runner-cli/src/command/cli.rs`: the `MissionCommand::Start`, `ChatCommand` start and `SessionCommand::Show` args.
- `crates/runner-cli/src/command/mission.rs` and `command/chat.rs`: how `project_id` and `cwd` are sent.
- `crates/runner-cli/src/command/shared.rs`: `resolve_mission_arg`, the pattern for defaulting from the session environment.
- `crates/runner-daemon/src/ops/session.rs`: `session_get_with_status`.
- `crates/runner-cli/src/output.rs`: `render_session_show`.
- `crates/runner-core/src/protocol/agent_skill.rs` (rule 5) and `crates/runner-cli/src/help.rs`: the "a mission outside this chat's project starts unlinked" wording, and the tests that pin it.

## 4. Deliverables & Boundaries

1. **Project inheritance in the daemon.** When the scope is `Infer` and `started_by_session_id` is a direct agent chat, the scope becomes the chat's `project_id`, or no project when the chat is in Recents. Keep everything else as it is:
   - The launch `cwd` is what the CLI sends, and `--worktree` resolves from it.
   - An explicit `--project` wins.
   - Every non-chat caller still infers from `cwd`: the app launcher, the companion, a shell, a terminal session and a mission member.
2. **`--project` with `--cwd`.** Drop the mutual `conflicts_with` on `mission start` and `chat start` only; the worktree commands keep theirs. With both flags, send `project_id` and the absolute `cwd`. With only `--project`, today's fallback applies. Update the flags' help text.
3. **`runner session show [session]`.**
   - The argument defaults to `RUNNER_SESSION_ID` inside any Runner session and is a usage error off-bus.
   - `session_get_with_status` adds `project_id` and `project_name` for the live project: a chat's current project, or a mission member's mission project.
   - `render_session_show` prints a `PROJECT` line.
4. **Guidance and docs.**
   - Reword `agent_skill.rs` rule 5 and `help.rs`. A mission started from a chat files under that chat's project and links. `--project` naming another project starts it unlinked. `runner session show` reads the current project.
   - Update the guide pages the spec lists, with their `zh-CN` mirrors, and run `make guide-cli`.
5. **Tests.** Cover the daemon cases and CLI cases in the spec's Automated section.
6. **Non-goals:**
   - `chat start` does not inherit the starting chat's project.
   - No project environment variable.
   - No UI change, migration or new protocol request.

## 5. Validation & Handoffs

- **Coder (`coder`):**
  - Implement the change and run `make fmt` and `make verify`.
  - A new test that waits on real background work also gets `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'`, with the count stated in the handoff. Pure logic and golden tests need no loop.
  - Hand off the commit and the checks to `reviewer` with `runner msg post`.
  - Do not run the app.
- **Reviewer (`reviewer`):**
  - Review the diff, without editing code or running the app.
  - Check that inheritance applies only to direct agent chats with an inferred scope.
  - Check that no non-chat caller changes behaviour.
  - Check that the explicit `--project` behaviour and the worktree commands' flag conflicts are unchanged.
  - Check that the reworded agent guidance stays accurate.
  - When the review is clean, name the live checks for `qa`: L1–L4 from the spec unless the diff needs more.
- **QA (`qa`):**
  - Run `script/qa-lock acquire --timeout 540` before building or launching.
  - In the development app (`make run` in this worktree), run L1–L4 from the spec with a Claude Code chat on an inexpensive model at low effort, in fresh `/tmp` folders.
  - Start missions with no `--crew`, so no agents spawn.
  - Record pass/fail per check, with screenshots, in `docs/tests/runs/1609-cli-chat-project-mac.md`.
  - Clean up: archive only the chats and missions you created, and delete the test projects you created.
  - Exit the app and daemon, then run `script/qa-lock release`.
  - Report the verdict to `coder` and `reviewer`. A failure goes back to `coder`, and the fixed candidate is reviewed again before the affected checks run again.
- **Final PR:**
  - After a clean review and passing macOS QA, `coder` folds this brief, the spec, the QA record and any fixes into clean commits.
  - It pushes, then opens a non-draft PR against `main` with `Fixes #1609` and the label `risk-medium` (not `frontend-only`, because daemon and CLI behaviour change). It keeps `core-review` if the workflow adds it.
  - It removes `needs-live-test` once macOS QA passes, noting that Windows and Linux are covered by CI.
  - `reviewer` adds `reviewed` on the final head, and `coder` drives CI green.

## 6. Authorization

Approved crew: **`neon trio`** (Antigravity `coder`, Codex `reviewer`, Codex `qa`). The crew may commit on `feat/1609-cli-chat-project`, push, open a non-draft PR against `main` and drive CI green. It does not merge.
