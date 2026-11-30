# #1506 remote proxy refresh — macOS QA

## Attempt 1 — 2026-11-30

**NO REMAINING MUST-FIX QA ISSUES.** The executed same-Mac hosted relay checks passed. The native macOS system proxy toggle and native Windows registry proxy checks are **Blocked**. Keep `needs-live-test` on the pull request.

### Candidate and fixture

QA ran from 11:43 to 11:51 Asia/Shanghai on macOS 26.6.2 (25G83), arm64, under the mission brief's authorization. The reviewed candidate was `72ecbd6e96cbc6310ca8f34f7909448504b546e1` on `fix/1506-remote-proxy-refresh`. The worktree resolved to `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1506-remote-proxy-refresh` and was clean at build time. App, CLI and daemon version 0.20.5, development build. Coder-reported automated checks are separate from this run.

QA held the shared lock from before the build through teardown. The first isolated `make run` attempt lacked the offline Zig dependency cache. The retry built and launched successfully using Zig 0.17.0 and the existing cache via `LIBGHOSTTY_VT_ZIG_SYSTEM_DIR`. QA stopped the run-owned bare app and launched two wrappers with byte-identical copies of the candidate. The copied CLI and each privately installed daemon matched the CLI artifact hash. The CLI reported independent development sockets under `/private/tmp/h1506.5bQmD6` and `/private/tmp/c1506.7JF54s`. Native controls addressed the two distinct wrapper bundle IDs. Evidence is under `/private/tmp/r1506.Ik27ca/evidence/`, including `make-run-initial.log`, `make-run.log`, `artifact-hashes.txt`, and both `*-status.json` captures.

| Artifact | SHA-256 |
| --- | --- |
| Runner in both wrappers | `73646c9970fad440ba52bec776a3aa23f595c26da53dd80593e6b79454b69e3b` |
| CLI and private daemon copies | `b05146c8af4f54c4d23b774aa526264d3ef19d51760f00e891006d398fbb80a3` |

Both instances used the real hosted relay on the same Mac. Only the Host fixture process inherited `HTTPS_PROXY` pointing to a loopback CONNECT tunnel with disposable credential canaries. The tunnel allowed only the hosted relay destination and forwarded encrypted traffic without inspecting it. QA interrupted and restored that tunnel for the Retry and log checks. Machine-wide proxy settings and Surge were untouched. The Client fixture used the machine's existing network configuration. The only runtime launched was one bounded zsh shell in the Host's private HOME. No coding agent, chat, mission, or global agent configuration change was needed.

### Selected live checks

| Case | Platform / variant | Result | Evidence and reason |
| --- | --- | --- | --- |
| REMOTE-ACCOUNT-06 / disposable enrollment | mac / Host and Client CLI with Chrome approval | Passed | Both `StartEnrollment` and `PollEnrollment` returned HTTP 200. Each Chrome approval prompt matched the code and fingerprint from its private CLI before approval, followed by account confirmation in that CLI. Both became Connected. `host-approved.png`, `client-approved.png`, `*-connected.json`, and `*-runnerd.log`. |
| #1506 steady host relay | mac / hosted `/relay/host` | Passed | Host upgraded with HTTP 101 and stayed connected from 03:46:22 UTC until the controlled tunnel interruption at 03:49:01 UTC. The same `since` timestamp appeared in the independent status samples. Native Remote access showed “On through the relay.” `host-relay-steady.jpg`, `host-connected.json`, `host-steady.json`, and `host-runnerd.log`. |
| REMOTE-PAIR-03 / Computers list | mac / native list and candidate CLI | Passed | The native list showed both disposable entries with the expected local and online indicators. The private CLIs each returned both computers. `ListAccountHosts` returned HTTP 200 before and after Retry. `client-computers-before.jpg`, `host-relay-steady.jpg`, `*-computers-after-retry.json`, and `*-runnerd.log`. |
| REMOTE-PAIR-01 / one-way pairing | mac / Client → Host with the disposable PIN | Passed | Host Settings showed “Can open this computer” for Client. Client Settings showed “This computer can open it” for Host. `client-pair-dialog.jpg`, `client-pair-result.jpg`, and `host-relay-steady.jpg`. |
| REMOTE-WIN-01 and REMOTE-TERM-01 / hosted connection and shell I/O subset | mac / `/relay/client` before and after reconnect | Passed | The computer switcher showed “32 ms · relay · encrypted.” Client opened one remote zsh shell. The first command echoed the Host's private HOME and wrote `QA-1506-BEFORE` there. After the interruption and Retry, the same tab reattached and appended `QA-1506-AFTER`. Both markers were verified on the Host filesystem. `client-encrypted-relay.jpg`, `terminal-before.jpg`, `client-after-relay-retry.jpg`, `terminal-after.jpg`, and `remote-overview-{before,after}.json`. |
| #1506 manual Retry | mac / host-only loopback proxy interruption | Passed | The native Host showed Reconnecting and the static “Remote service is unavailable” error. QA restored the tunnel and clicked Retry now at 03:49:31.812 UTC. The relay was connected at 03:49:32.177 UTC, about 40 seconds before the scheduled automatic retry. The original Host daemon PID stayed live. `host-reconnecting.jpg`, `host-after-manual-retry.jpg`, `host-before-manual-retry.json`, `host-after-retry.json`, and `daemon-pids-after-retry.txt`. |
| #1506 transport redaction | mac / host relay connect failures | Passed | Six warnings classified the failure as `connect (connection_reset)`. Diagnostic lines contained no raw URL, query string, bearer or authorization header. The private logs had no matches for the disposable proxy credential canaries or the checked enrollment values. `host-reconnecting.jpg` shows the static user-facing error. Log evidence is in `host-transport-summary.txt` and `redaction-summary.txt`. This live interruption exercised the connect category. |
| #1506 fixture and native watcher teardown | mac / both isolated daemons | Passed | The shell exited and the remote overview was empty. Both sign-outs returned HTTP 200. Chrome returned to “No hosts yet” and “No phones enrolled,” matching the baseline. Both native wrappers quit and both `daemon stop` calls completed in 0.03 seconds. The private sockets and processes were gone. `terminal-cleanup.jpg`, `account-restored.png`, both `*-signed-out.jpg`, `teardown.txt`, and `final-process-scan.txt`. Watcher cleanup is evidenced by bounded daemon shutdown. |
| #1506 system proxy toggle | mac / native proxy enable, disable, or port change | Blocked | The mission excludes changes to machine-wide proxy settings and Surge on this shared Mac. The process-local tunnel interruption covers transport recovery and Retry. It does not exercise the macOS proxy-change notification. |
| #1506 registry proxy change | win / native registry proxy change | Blocked | This run had no native Windows fixture. No screenshot or Windows proxy transition was observed. |

### Cleanup

QA exited the sole test shell, revoked the disposable Client pairing on Host, forgot Host on Client, and logged out both disposable enrollments. Chrome matched its pre-run baseline. The run-owned relay tab and the blank recovery tab were closed. Both wrappers quit natively and were unregistered. Both private daemons and the loopback tunnel exited, the sockets disappeared, and QA released the lock. The private fixture data and evidence remain outside Git. This run record is the sole QA change and is ready for the coder to include in the PR.
