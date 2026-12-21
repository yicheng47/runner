# #988 WSL2 agent execution review fixes — macOS live QA

## Candidate

2026-12-21, 08:58–09:08 UTC. Tested reviewed commit `73a7d0b4d631b0f472c57a81857dd3b3b6228947` on `feat/988-wsl` for PR #1774. The worktree was clean at build and its tree was `209c00c94ee8dd001a168c5472fd2c2fa14c8e4a`. Runner 0.22.2 (dev), macOS 26.6.2 (25G83), arm64, Git 2.50.1 (Apple Git-155), Codex CLI 0.179.0.

Acquired `script/qa-lock`, built with `env -u NO_COLOR make run` from the feature worktree, and verified byte-identical app and CLI copies in the temporary `com.wycstudios.runner.qa-988` wrapper. Computer Use targeted that wrapper. The absolute development CLI reported the `com.wycstudios.runner-dev/runnerd.sock` endpoint. The wrapper and external CLI omitted the crew identity variables. All test roots were under `/private/tmp/runner-988-qa.1G3wBv`. The only model turns were two short prompts on the existing Codex sign-in using GPT-6-Luna at low effort and standard speed. No development settings were changed.

Evidence files below are relative to `/private/tmp/runner-988-qa.1G3wBv/evidence/`. `make-run.log`, `binaries.sha256`, `build-dirty.txt` and `endpoint.json` identify the build and endpoint. Automated validation is tracked separately by the coder.

## Results

| Check | Result | Observation and evidence |
| --- | --- | --- |
| MF-1 · WS-FILES-01, two native roots | Passed | Opened Files for `root-a/.worktrees/qa-988-native` and non-Git `root-b` in separate native windows. While both trees were open, root B picked up `qa-988-b-live.txt` and its terminal immediately echoed `QA-988-B-INPUT-OK`. Appended one line to the tracked file in A, closed B's Files rail, and saw A's `M` status and dirty count. Created a second file after closing B and saw A add it with `U` and increment the count without manual refresh. See `04-files-a-clean.png` through `10-files-a-after-b-close.png`. |
| Native folder selection, worktree and Changes · WS-WT-01 / WS-CHANGES-13 | Passed | Selected A in the macOS folder picker, chose **New worktree…** from `main`, and started a native shell in the resulting linked checkout. `git worktree list --porcelain` matched the path and branch, and the main checkout was clean. Changes showed one modified and one untracked file in A. Opening the tracked diff revealed the added line and the matching `+1 −0` count. See `01-native-folder-a.png`, `02-new-worktree.png`, `03-worktree-terminal.png`, `11-changes-list.png`, `12-changes-diff.png`, `worktrees.txt` and `worktree-numstat.txt`. |
| Native Codex chat lifecycle and Info · RT-LIFE-01 / RT-LIFE-07 | Passed | Started the chat through the development CLI with the explicit model and effort, opened that exact worktree chat in the native app, and received `ACK SABLE-ANCHOR-988` from a native input turn. The pane's Stop control ended Codex PID 23436 and showed the ordinary stopped card. Native Resume started PID 27404 with the same Runner session ID, Codex conversation key and working directory. Prior history was visible and the next turn recalled `SABLE-ANCHOR-988` from a prompt that omitted it. Info showed the native worktree and session key. See `13-codex-ready.png`, `22-codex-first-ack.png` through `28-native-info.png`, `codex-{before-stop,stopped,resumed,after-recall}.json` and the stop/resume process captures. |
| SF-7 · Settings → Agents on macOS | Passed | Refreshed the native Agents inventory and inspected the area below Installed. No WSL2 subtitle, distro section or wake button appeared. The General pages for Codex, Claude Code, Antigravity CLI and pi each opened at the native Executable and Defaults controls without an execution-environment selector. See `16-agents-overview.png` through `21-pi-settings.png`. |
| Windows items 1–5 and native Windows regression | Blocked (requires Windows 11 + WSL2 host) | Pending the non-waking Settings and Files flows, native folder selection while a saved WSL project is stopped, all four WSL runtimes, mixed mission and attachments, Files/Changes and case-distinct worktrees, cold shell start, stop and interruption recovery, two native Files roots, and native Windows stop timing. |
| Linux desktop live QA | Skipped | The mission selected macOS live QA and Linux CI. |

Computer Use timed out during the second folder picker. Resetting the control session reconnected to the same wrapper and verified the picker had reached `root-b`. The first compound shell input dropped punctuation and touched extra files in the disposable B fixture. A plain `echo` verified terminal input and a separate scratch write drove the tracked-file update in A. The extra files were retained with the fixture.

## Cleanup

Archived the one owned Codex chat and closed both owned shell tabs. The visible session IDs, statuses and archive timestamps matched their pre-run baseline. Verified the scratch shell and Codex processes had exited, quit and unregistered the QA wrapper, stopped its development daemon and verified its socket was gone before releasing `script/qa-lock`. Removed the one QA trust entry and verified the Codex configuration matched its backup byte-for-byte. Preserved the test history, scratch worktree and evidence.

**NO REMAINING MUST-FIX QA ISSUES** in the selected macOS checks. Windows live QA remains blocked and PR #1774 retains `needs-live-test`.
