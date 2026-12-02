# #1512 launch-resume and daemon shutdown — macOS live QA

## Candidate and environment

2026-12-02, 05:08–05:13 UTC. Selected daemon checks passed on macOS 26.6.2 (25G83), arm64. Candidate `1b496c83a94ec49ccbc840fa9f20b693be089003` was built in the specified clean `fix/1512-nonblocking-resume-on-launch` worktree. The baseline source was an archive of `db880a8541cefd5f2ec13b7d773fd8fb4fd22f1b`, built separately under `/private/tmp`. Both report Runner 0.21.0 (dev).

| Artifact | SHA-256 |
| --- | --- |
| Baseline CLI/daemon | `c7b28e31ac96971da154f28efd6d772ca58bdd4c18985480a1a57b45edf4ab0d` |
| Candidate CLI/daemon | `769fdff93e7ed38ec7b81d3ef4f3b526cea2f35bc5bafe41db847b6f5fd224b5` |
| Candidate development app | `7a9135e0ee25b6f0a5fe93e537bba6d7470b307d1fe7473144792b4a7135ca79` |

Each run used a fresh private home under `/private/tmp/q1512.*`, a matching CLI and daemon copied from the build, a separate `com.wycstudios.runner-dev/runnerd.sock`, and `resumeOnLaunch: true` in a newly created settings file. The daemon handshake reported the matching executable hash and PID. The non-shell slots used a local executable selected through Runner's pi runtime override. It accepted the pi session ID, wrote a disposable transcript and logged each real PTY process's PID, requested directory and actual working directory. Model was `qa-offline`, effort was low, and no provider, agent account or user settings were used. The shell was native `/bin/zsh`.

Raw evidence is in the Runner mission directory under `qa-1512-evidence/` for mission `01M8T9HVXDQ0XTNBYZEPW39RB2`. Paths below are relative to that evidence directory. Automated coverage is in the coder's handoff and PR CI. This run did not repeat it or exercise Windows/Linux.

## Results

| Check | Platform / variant | Result | Evidence |
| --- | --- | --- | --- |
| 1512-CWD | mac / baseline and candidate mission slot | Passed | Stopped the daemons with the slot live, removed the slot's empty working directory, and relaunched beside two healthy slots. Baseline reported the missing slot as resumed and launched PID 47414 in its private home. Candidate reported `working directory does not exist: /private/tmp/q1512.50z6fl_8/missing`, left the slot stopped and recorded no second process launch. `runner session resume` returned the same error. See `base/spawns.jsonl`, `base/relaunch-report.json`, `candidate/spawns.jsonl`, `candidate/relaunch-state.json`, `candidate/relaunch-report.json` and `candidate/manual-resume.json`. |
| 1512-RESUME | mac / healthy sessions and shell fallback | Passed | Both healthy mission slots relaunched with the same conversation keys in their original directories. The shell with a deleted working directory relaunched with PID 47555 and a working directory in its private home, verified with `lsof -a -p 47555 -d cwd`. All three IDs appeared in the `daemon/launch-resumed` event read from the private socket. See `candidate/relaunch-wire.jsonl`, `candidate/spawns.jsonl` and `candidate/shell-cwd.txt`. |
| 1512-STALLED-REPORT | mac / controlled workspace metadata delay | Passed | A healthy slot started before the stalled worker was released. The daemon emitted `daemon/launch-resumed` with the healthy ID and a 10,000 ms timeout for the stalled slot while the worker was still held. Releasing it produced no late PTY. See `stall-timeout/healthy-before-release.json`, `stall-timeout/stall-stall.txt`, `stall-timeout/stall-report.json` and `stall-timeout/spawns.jsonl`. |
| 1512-SHUTDOWN | mac / ordinary stop and in-flight resume | Passed | Ordinary candidate stops took 63 ms and 40 ms. During the controlled stall, `runner daemon stop --json` returned in 59 ms, compared with the 8 s shutdown budget. It committed the resume stamp while the worker was held, terminated the healthy slot's PTY (PID 47938), and exited with code 0. Released after the stamp, the worker returned `runnerd is stopping` with no new PTY. The next uninstrumented launch resumed both the preserved claim and the healthy slot. See `candidate/*-shutdown.json`, `stall-shutdown/during-stall-shutdown.json`, `stall-shutdown/stall-stall.txt`, `stall-shutdown/spawns.jsonl` and `stall-shutdown/requeued-report.json`. Timings are monotonic wall time around the CLI subprocess. |
| 1512-ARCHIVE | mac / resumed live mission slot | Passed | `runner mission archive` set the mission to completed with an archive timestamp, returned its slot as stopped and removed the live resumed PID 47554. See `candidate/archive-live.json`. |
| Native screenshot capture | mac / candidate development app | Blocked | The private wrapper launched through `make run` and connected to verified daemon PID 47544. Computer Use returned `cgWindowNotFound` by bundle ID and exact path, including after activation. macOS reported that the screen was locked. No GUI screenshot was obtained. Jason confirmed that the daemon evidence satisfies the selected checks. See `candidate/app-launch.json`, `candidate/app.log` and `candidate/native-control.txt`. |

## Reproduction and logs

Built with the pinned Zig 0.17.0 using `cargo build --locked -p runner-cli -p runner-app` in the candidate worktree and `cargo build --locked -p runner-cli` in the baseline archive. The candidate app was started through `env -u NO_COLOR make run` with a Cargo runner that copied the app and matching candidate sidecar into a private wrapper, checked the copied hashes, and executed it under the private home. The fixture harness used the shipped CLI for `role create`, `crew create`, `crew add`, `mission start`, `mission show`, `session show`, `session resume`, `mission archive` and `daemon stop`. It used the normal daemon socket for the runtime override, shell start and event capture. Each command and response is recorded in the fixture's `cli.jsonl` and `*-wire.jsonl`.

The controlled delay was a run-owned macOS dynamic library that held the first `stat` for the exact scratch workspace on the candidate's launch-resume thread. It was loaded only in two disposable daemon processes. The test verified a live daemon with production PTY, resume, event and shutdown paths on either side of the hold. The delay models a blocked filesystem call. A physical external-volume or kernel stall was outside the coverage.

Candidate ordinary and in-flight stop excerpts from `runnerd.log`:

```text
2026-12-02T05:08:41.597249Z  INFO runner_daemon::daemon::server: runnerd resume stamp committed for 4 sessions
2026-12-02T05:09:16.158412Z  INFO runner_daemon::daemon::server: runnerd resume stamp committed for 1 sessions
2026-12-02T05:09:16.181037Z  WARN runner_daemon::ops::session: session_resume: automatic resume of 01M8TJGB7YT2XSQ1D40B06HRX0 failed: runnerd is stopping
2026-12-02T05:12:40.166897Z  INFO runner_daemon::daemon::server: runnerd resume stamp committed for 2 sessions
```

The first baseline setup ended early because the QA harness read the mission ID at the wrong JSON level. That attempt is retained as `base-attempt-1/`. The corrected harness was used for both builds and for the passing comparison.

## Cleanup

Archived the test missions and shell, stopped the private daemons with the matching CLI, and verified no QA app, daemon, session PID or socket survived. Unregistered the wrapper, removed all five run-owned private homes and the temporary baseline archive, and released the shared QA lock. The installed app, pre-existing development data and user agent configuration were outside the fixture. Evidence and fixture source are retained in the mission directory.

**No remaining must-fix QA issues.** All selected daemon checks passed. Native capture remains documented as blocked with the operator's confirmation that it is outside the required daemon evidence.
