# #1837 Codex trust and startup delivery macOS QA

## Candidate and setup

On 2026-12-29, QA built reviewed commit `227e00ead2bff4aa1b426ebf3d83205668f1c8e2` from a clean `fix/1837-codex-trust-startup-gate` worktree. The Mac ran macOS 26.6.2 (25G83), arm64, Runner 0.23.0 (dev) and real Codex CLI 0.180.0 with GPT-6 Luna at low effort. Both chats used fresh Git repositories, separate temporary `CODEX_HOME` directories and the existing Codex sign-in.

QA acquired `script/qa-lock`, ran `env -u NO_COLOR make run` under a disposable home to isolate the development profile, and used a native app wrapper with byte-identical copies of the candidate binaries. The verified development CLI reported `0.23.0 (dev)` and the private `com.wycstudios.runner-dev/runnerd.sock`. An initial read-only CLI probe inherited the crew's CLI override and started a release daemon against another socket inside the disposable home. QA stopped that daemon and cleared all inherited `RUNNER_*` variables before making any fixture changes.

The command ledger, binary hashes, CLI captures, filtered daemon logs and native screenshots are in `/private/tmp/r1837.bKvT70/evidence/`. The check screenshots show only disposable test chats, paths and mission data.

## Results

| Check | Result | Evidence |
| --- | --- | --- |
| A prompted native Codex chat seeds trust and the hook stub into the role's `CODEX_HOME` and generates a title. | Passed | `seed-config.toml`, `seed-terminal.txt`, `seed-thread-title.jsonl`, `seed-title.png` |
| An unanswered Codex folder-trust prompt holds a queued report beyond 65 seconds. The initial turn completes and the report delivers after trust. | Passed | `hold-trust-past-65s.png`, `hold-past-65s.txt`, `hold-runnerd-before-trust.log`, `hold-runnerd-after-trust.log`, `hold-post-trust-delivered.png` |

### Custom Codex home

The `qa1837seed` role used a fresh `seed-home` with no preexisting config. QA started it with an initial prompt in `seed-repo`. Runner wrote the canonical Git root's `trust_level = "trusted"` and the disabled `mcp_servers.runner_hooks` stub into `seed-home/config.toml`. Codex opened without any folder-trust interaction, replied `JADE-LANTERN-1837`, and generated `Return JADE-LANTERN-1837`. The title appeared in the native tab and in Codex's `session_index.jsonl`. The real default `~/.codex/config.toml` matched its preflight SHA-256, modification time and size after the run. The private default config remained absent.

### Startup trust hold and release

The `qa1837hold` role used another fresh Codex home. QA launched the prompted chat from `launch-repo` at 15:37:20 UTC with `-C /private/tmp/r1837.bKvT70/untrusted-repo` in the private profile's Codex custom flags. Runner seeded trust for `launch-repo`. The redirected directory stayed absent from the active config and Codex displayed its Folder access prompt for that directory.

QA explicitly linked a disposable mission with reports enabled at 15:37:30 UTC. The daemon logged `report delivery held` with `reason=Starting`, then recorded the mission's Settled report at 15:37:35 UTC. At 15:38:42 UTC, 72 seconds after linking and 67 seconds after the Settled report, the prompt was still unanswered. There was no `[runner]` input in the terminal and no release, delivery attempt or `startup first-turn gate timed out` for the chat in `runnerd.log`.

QA selected **Trust and continue** at 15:38:51.052 UTC. Codex completed the original turn with `AMBER-GATE-1837`. Runner released the report at 15:38:54.794 UTC and recorded `outcome=Confirmed` at 15:38:56.609 UTC. The terminal shows one submitted Settled report after the initial reply, followed by `REPORT-1837-ACK` and an idle composer. The session log contains no first-turn timeout. The redirected directory's trust entry appeared in the active config only after the selection.

## Cleanup and verdict

QA restored the empty Codex custom flags in the private profile, then stopped and archived both test chats and the mission. QA removed the test roles, crew and project, verified the active lists were empty, quit and unregistered the wrapper, and stopped the private development daemon. The existing app and daemon PIDs were unchanged. The scratch profile, Git folders and Codex homes, including the temporary copies of authentication data, were removed. The evidence directory retains both terminal histories. The shared QA lock was released.

**NO REMAINING MUST-FIX QA ISSUES.** Both selected macOS checks passed. Automated tests belong to the coder handoff. This run covered the reviewed candidate on macOS only.
