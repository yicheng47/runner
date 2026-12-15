# 1609 — Chat-started missions keep the chat's project, `--project` with `--cwd`, and the live project in `session show`

Tracking issue: [#1609](https://github.com/yicheng47/runner/issues/1609). Status: decisions settled 2026-12-08 (Jason), no design needed; ready for implementation. There are no UI changes: the companion sidebar move landed in #1588.

## Motivation

Folder-only projects (#1590, `projects.cwd = NULL`) broke the assumption that a project maps 1:1 to a directory, and three CLI/daemon behaviours still rely on it:

1. A direct agent chat that runs `runner mission start` without `--project` gets `ProjectScope::Infer`, which matches `cwd` only against directory-bound projects (`resolve_scope_from_projects` in `crates/runner-daemon/src/ops/project.rs`). A chat in a folder-only project never links its mission, and a chat in Recents or in project A that starts work in another bound repo's directory silently starts an unlinked mission that never reports back (`link::ensure_linkable` in `ops/mission/link.rs` refuses a mission in another project).
2. `runner mission start` and `runner chat start` reject `--project` together with `--cwd` (`conflicts_with` in `crates/runner-cli/src/command/cli.rs`), although the daemon and the UI launcher already accept both, and a folder-only project has no directory of its own.
3. A running chat cannot ask for its live project. By design, chats get no project environment variable, because the person can move a chat between projects at any time. However, `runner session show` requires a `<session>` argument and prints no project.

## Decisions (Jason, 2026-12-08)

- By default, a mission started from a chat inherits the chat's project and links to the chat. A person who wants another project tells the agent to pass `--project`.
- The project stays out of session environment variables. The live project is exposed through `runner session show`.
- No UI changes.

## Scope

### 1. `mission start` from a chat inherits the chat's project

- When `mission_start` gets `ProjectScope::Infer` and `started_by_session_id` names a direct agent chat (`link::direct_agent_chat` succeeds), the scope becomes the chat's current `project_id`. That is `ProjectScope::Project(id)` when the chat has a project, and no project (Recents) when it has none. The directory is not consulted for the project.
- The launch directory stays what the CLI sends: `--cwd`, else the shell's current directory. `--worktree` still resolves its repository from that directory.
- Linking needs no new rule. The mission now shares the chat's project, so `ensure_linkable` links it, and an archived chat still starts it unlinked. `--no-report` behaves as before.
- An explicit `--project` still wins: the mission files under that project and links only if the chat is in the same project.
- Every other caller keeps inferring the project from `cwd`. That covers the app launcher, the companion, a shell or script outside Runner, a terminal session and a mission member (`direct_agent_chat` refuses the last two).

### 2. `--project` with `--cwd`

- Remove the mutual `conflicts_with` between `--project` and `--cwd` on `runner mission start` and `runner chat start` only. The `runner worktree create|list|remove` commands keep theirs.
- With both flags, the session or mission files under `--project` and launches in the absolute `--cwd`. With only `--project`, today's fallback applies: the project's directory, else the shell's directory. With only `--cwd`, nothing changes apart from §1.
- Update both flags' help text and the generated CLI reference (`make guide-cli`).

### 3. `runner session show` shows the live project

- `[session]` becomes optional. Inside any Runner session, chat or mission member, it defaults to `RUNNER_SESSION_ID`, the way `runner mission show` defaults to `RUNNER_MISSION_ID`. Outside a session, a missing argument is a usage error.
- `session_get_with_status` (`ops/session.rs`) returns `project_id` and `project_name` for the session's live project: a direct chat's current project, or a mission member's mission project. Both are null when there is none.
- `render_session_show` (`crates/runner-cli/src/output.rs`) adds a `PROJECT` line with the project's name, showing the renderer's usual empty marker when there is none.

### 4. Agent guidance and guide pages

- `crates/runner-core/src/protocol/agent_skill.rs` rule 5 and `crates/runner-cli/src/help.rs` replace "a mission outside this chat's project starts unlinked". The new wording: a mission started here files under this chat's project and links to it, and `--project` naming another project starts it unlinked. Mention `runner session show` (no argument) as the way to read the chat's current project. Update the tests that pin those strings.
- Guide pages: `docs/guide/concepts/projects.md`, which removes "These two flags cannot be combined" and describes inheritance; `docs/guide/concepts/missions.md`; `docs/guide/guides/drive-runner-from-agents.md`; their `docs/guide/zh-CN/` counterparts; and the regenerated `docs/guide/reference/cli.md` with its zh-CN mirror if generated.

### Non-goals

- `runner chat start` from a chat does not inherit the starting chat's project.
- No project environment variable, no UI change, no migration and no new protocol request. Fields are only added to the `session_get_with_status` result.

## Verification

### Automated

- Daemon (`ops/mission` tests), mission start with no explicit project:
  - A chat in a folder-only project, with a `cwd` anywhere, files the mission under that project and links it.
  - A chat in Recents, with a `cwd` inside a bound project, files the mission with no project and links it.
  - A chat in bound project A, with a `cwd` in bound project B, files under A and links.
  - From a chat in A, `--project` B files under B, unlinked.
  - Started from an archived chat: no link.
  - Started from a terminal session, a mission member, or with no starter: the project is still inferred from `cwd`.
- CLI:
  - `mission start` and `chat start` parse `--project` with `--cwd` and send both `project_id` and the absolute `cwd`. The worktree commands still reject the pair.
  - `session show` with no argument resolves `RUNNER_SESSION_ID` and errors off-bus.
  - The `session show` golden output carries `PROJECT`, and the JSON carries `project_name`.
- `make guide-cli` is clean, then `make verify`. Loop a test 20 times with nextest stress mode only if it waits on real background work, per AGENTS.md.

### Live checks (macOS, development app)

These checks were selected under the AGENTS.md Test Scope. The change moves where a chat-started mission appears in the left sidebar and whether it links to the chat, and `session show` must follow a chat moved in the sidebar: both are observable in the running app. Use a Claude Code chat on an inexpensive model at low effort, in fresh `/tmp` folders. Start missions with no `--crew`, so no agents spawn.

| Check | Why |
| :--- | :--- |
| **L1 Folder-only project inherits.** Make a folder-only project and start a chat in it. Ask its agent to run `runner mission start --title "1609 L1" --cwd /tmp/<fresh> -q --json` without `--project`. The mission appears under that project in the sidebar, grouped with the chat. `mission show <id> --json` shows `linked_chat` = the chat and `reports: true`. | §1, the main bug. |
| **L2 Recents chat, directory in a bound project.** Bind a project to a `/tmp` folder. From a chat in Recents, start a mission with `--cwd` inside that folder. The mission stays in Recents and is linked. | §1, inheritance beats directory inference. |
| **L3 Explicit `--project` with `--cwd`.** From the L1 chat, run `--project <bound project> --cwd /tmp/<fresh>`. The command is accepted, and the mission files under the bound project with that `cwd` (`mission show`). It is unlinked, and the agent says Runner will not report back. | §2, and an explicit project still wins. |
| **L4 Live project after a sidebar move.** In the L1 chat, `runner session show` with no argument prints `PROJECT` as the folder-only project. Move the chat to another project in the sidebar and ask again: `PROJECT` and the JSON `project_name` show the new project. | §3. |

Record the results with screenshots in `docs/tests/runs/1609-cli-chat-project-mac.md`. Windows and Linux share this CLI and daemon code and are covered by CI.
