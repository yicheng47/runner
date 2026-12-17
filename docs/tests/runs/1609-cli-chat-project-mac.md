# #1609 macOS live QA

**2026-12-15 verdict — Passed.** All four selected macOS checks passed. Windows and Linux coverage is assigned to CI by the feature spec.

## Candidate and environment

- Reviewed and tested `aa937d377313eeb3267bf830804a4557ed1f7f6c` on `feat/1609-cli-chat-project` in `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1609-cli-chat-project`. The checkout was clean before the build and through teardown. This record was added afterward.
- macOS 26.6.2 (25G83), arm64, Runner `0.21.4 (dev)`, and Claude Code `2.1.347` using Haiku 5.5 at low effort. The two chats used the existing Claude account and permissions. The three missions had no crew or agent members.
- Acquired `script/qa-lock` before `make run`. The temporary `com.wycstudios.runner.qa1609-dev` wrapper matched the build byte for byte. The application SHA-256 was `95c34a1066ef625f2f486e15030cb1f3fd49f5094ee5e9e048720359dc32533d`. The CLI and development daemon matched the candidate CLI SHA-256 `bd0789779008ac751e7f363fc9862fd096a1a5c7c08458a361366f368f26538d`.
- An initial read-only status probe inherited `RUNNER_SESSION_CLI` and reached the installed endpoint. Before creating fixtures, QA cleared the inherited mission and session variables and verified the absolute development CLI reported `com.wycstudios.runner-dev/runnerd.sock` and outside-mission identity. All fixture commands and native actions used the verified development instance. The development CLI created the two projects and chats. Native computer use submitted prompts and inspected the sidebar and chat output. The documented mac-drag helper performed the sidebar move after the standard computer-use drag left the chat in place.

## Results

Evidence filenames are relative to `/private/tmp/runner-1609.CSKUHQ/evidence/`. The scratch directories below are under `/private/tmp/runner-1609.CSKUHQ`, the canonical path of the run's `/tmp` fixture.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| L1 — Folder-only project inherits | Passed | In the `1609 Folder CSKUHQ` chat, `runner mission start --title "1609 L1" --cwd <scratch>/l1-mission --json` produced a mission nested under that chat in Projects. `mission show --json` matched the folder-only project ID and the chat ID, with `reports: true`. The chat later received the settle notification. `l1-folder-linked.jpg`, `l1-mission-show.json`. |
| L2 — Recents chat with a cwd in a bound project | Passed | From the Recents chat, the same command with title `1609 L2` and cwd `<scratch>/bound/l2-mission` nested the mission under the chat in Recents. The bound project was empty in the sidebar. Mission JSON confirmed `project_id: null`, the bound cwd, the exact originating chat ID, and `reports: true`. `l2-recents-linked.jpg`, `l2-mission-show.json`. |
| L3 — Explicit `--project` with `--cwd` | Passed | From the L1 chat, `runner mission start --title "1609 L3" --project "1609 Bound CSKUHQ" --cwd <scratch>/l3-mission --json` filed the mission under the bound project with the requested cwd. Mission JSON showed `linked_chat: null`. Claude told the person Runner would not report back to the chat. `l3-explicit-project.jpg`, `l3-mission-show.json`. |
| L4 — Live project after a sidebar move | Passed | `runner session show` with no positional argument printed `PROJECT 1609 Folder CSKUHQ`. QA dragged the chat row onto `1609 Bound CSKUHQ` in the sidebar. In the same running chat, `runner session show` printed `PROJECT 1609 Bound CSKUHQ`, and `runner session show --json` returned the bound project ID and name. Both outputs identified the original session and chat cwd. `l4-before.jpg`, `l4-sidebar-move.jpg`, `l4-after.jpg`, `l4-before.txt`, `l4-after.txt`, `l4-after.json`. |

## Cleanup

Stopped and archived the two owned chats and three owned missions. The development CLI confirmed both chats were stopped and archived and all three missions were archived with zero live members. Deleted the two owned projects, confirmed both were absent, and removed only the two owned Claude trust entries. Archived history, screenshots, CLI results and the wrapper files are retained under the run's scratch root. `l1-chat-final.json`, `l2-chat-final.json`, `l1-mission-final.json`, `l2-mission-final.json`, `l3-mission-final.json`, and `projects-removed.json` record the cleanup checks.

Quit and unregistered the QA wrapper and released the lock after confirming no process had a working directory in the QA scratch root. The development daemon stayed up to preserve one pre-existing live shell. The native quit dialog and final process inventory confirmed it was the only remaining development session. `cleanup-preserve-existing-terminal.jpg`, `cleanup-preserved-processes.txt`.
