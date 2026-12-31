# #1939 Antigravity launch resume — macOS live QA

## Candidate and environment

December 31, 2026, 17:48–17:56 UTC. Mac Studio, macOS 26.6.2 (25G83), arm64, Runner 0.23.1 (dev), first-party Antigravity CLI 1.6.7. Tested reviewed commit `59d704f1fa8de6df8a1803a6f1bdf73ecc0aa35e` in `.worktrees/fix-1939-antigravity-auto-resume`. The worktree was clean when the build started. The Windows run record was added during the build. No implementation files were edited.

Held `script/qa-lock acquire --timeout 540` through app and daemon shutdown. Built and launched with `env -u NO_COLOR make run` after clearing mission environment variables, then used a byte-identical temporary app wrapper for native input and screenshots. `cmp` verified both executable copies. The development CLI reported mode `outside a mission` and the socket under `~/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock`. The development endpoint had zero live sessions before fixture setup. Evidence is under `/private/tmp/q1939.1VvGJD/` on Mac Studio. `hashes.txt` identifies the app and sidecar. Screenshot masks cover the CLI account line and the stopped pane's conversation ID. Conversation key equality was checked locally.

Created and pinned two direct chats in canonical disposable folders using the development CLI. Used the native app to seed the healthy conversation, quit and stop the sessions, issue a blind recall prompt after relaunch, stop that process and select manual **Resume**. The healthy fixture used an advertised `gemini-4-hydrogen-low` model and showed **Gemini Hydrogen (Low)** before the test prompts. There was no automated test rerun.

## Results

| Check | Result | Evidence |
| --- | --- | --- |
| Adapted DAE-STOP-01, pinned Antigravity restart and blind recall | Passed | Native **Quit Runner → Stop them** stamped both owned sessions and released the dev socket. PIDs 54469 and 53097 and daemon PID 52428 exited before the relaunch command at 17:53:53Z. The quit click was at 17:53:45.865Z. Healthy session `01MB6KQHE00BVYE2F8B0D0RHB4` forked once and retained its original key and pin. Exactly one native `agy` PID (56096) had the healthy scratch directory before and after the follow-up. The reply recovered `MAPLE-6287` without the prompt repeating it. See `02-before-stop.png`, `03-quit-dialog.png`, `04-after-relaunch.png`, `05-blind-recall.png`, `relaunch-sanitized.log` and `processes-after-recall.txt`. |
| Adapted DAE-STOP-03, missing workspace beside a healthy chat | Passed | Moved the owned missing workspace aside after the quit and before relaunch. Automatic resume of pinned session `01MB6KP6ZKGN01D0JVV866VSP5` reported `working directory does not exist`. Its key was retained, the native pane remained stopped, and the log contained no fork for that session. The healthy sibling forked about 224 ms after that warning. See `04-after-relaunch.png`, `08-missing-workspace-stopped.png`, `relaunch-sanitized.log` and `processes-after-relaunch.txt`. |
| Automatic exit diagnostic after three seconds | Passed | Clicked the healthy pane's Stop button after recall. The daemon recorded exactly one matching automatic-exit line with `runtime=antigravity status=stopped elapsed_ms=42069 exit_code=0 reason=stopped` and the session ID. The line contains no terminal content or auth material. Its key persisted and PID 56096 exited. See `06-stop-auto-resumed-chat.png` and `exit-sanitized.log`. |
| Prior Antigravity capture log survives manual Resume | Passed | Hashed the stopped session's current and previous logs before clicking **Resume**. The first hash matched the new `.prev.log` byte for byte. A different, nonempty current `.log` appeared and those were the only two generations. Manual Resume kept the original key, showed both turns and started exactly one new native `agy` PID (57672). See `07-manual-resume.png`, `manual-sanitized.log`, `log-hashes-before-manual.txt`, `log-hashes-after-manual.txt` and `log-generations-after-manual.txt`. |

The macOS matrix exercised a missing directory and a user stop after 42 seconds. It did not inject a stalled path or force an early or unknown-status exit. Those cases are covered by the coder's automated validation. The original Windows failure and the effect of model probing remain unresolved. See [the Windows record](1939-antigravity-auto-resume-win.md).

## Fixture setup and retry

Antigravity 1.6.7 rejected the initially requested `gemini-3.8-flash --effort low` override and used the existing Gemini Neon XHigh default for two tiny fixture turns. The live `agy models` list omitted that Flash model. Archived the first healthy fixture and created its replacement using the advertised leveled model ID `gemini-4-hydrogen-low`. The seeded and recalled turns both ran on Hydrogen Low. The already-initialized missing-directory fixture was retained without sending any further prompt. No baseline comparison was made for the model fallback.

## Cleanup

Archived all three run-owned chats, restored the missing scratch folder, restored the development `resumeOnLaunch` setting to `false` and removed only the two run-owned Antigravity workspace trust entries. Verified zero live development sessions, no remaining owned `agy` PIDs, no development daemon socket, and no QA app or daemon process. Unregistered the wrapper and released the QA lock. The scratch folders, wrapper and local evidence were retained.

**No remaining must-fix QA issues in the macOS matrix.** Required Windows live checks remain blocked, so keep `needs-live-test`.
