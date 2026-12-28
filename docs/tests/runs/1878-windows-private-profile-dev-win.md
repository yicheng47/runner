# #1878 Windows private-profile development QA

**Pass** on 2026-12-27. Both ends ran the same native Windows debug candidate on one Windows 11 Pro x64 PC (26H2, build 26300) through the hosted Runner relay. Runner and its CLI reported 0.22.3 (dev). Microsoft Edge 159.0.4402.78 supplied the signed-in Runner Hub session. The run covered the four [selected checks](https://github.com/yicheng47/runner/blob/v0.23.0/docs/features/1878-windows-private-profile-dev.md#targeted-windows-live-qa). Other platforms and release builds were outside this live run.

## Candidate and build

Worktree `.worktrees/feat-1878-windows-private-profile-dev`, branch `feat/1878-windows-private-profile-dev`, HEAD `58ede60333826bfa2163c9e663cddb14f93b128d` plus the 21 reviewed working-tree modifications. Runner review message `01MAVCAWMAVTGJN5HXNSWGAKP2` approved that candidate. SHA-256 checks against the prebuild manifest found no candidate source changes after the run. The manifest covered the 24 paths varied from the base, `66a209de`. Git 2.55.0.windows.3, Rust and Cargo 1.100.1, PowerShell 7.7.1, uv 0.12.10, and the installed coordination CLI 0.22.3 were recorded at preflight.

`uv run python script\qa-lock acquire --timeout 540` and `.\make.cmd build` exited 0. The build used this worktree's `target\debug`. Both sets of copies matched the candidate SHA-256 values below. This build installs the daemon as a copy of `runner-agent-cli.exe` at each profile's `bin\runnerd.exe`. There is no separate `target\debug\runnerd.exe` build output.

| Artifact | SHA-256 |
| --- | --- |
| `Runner.exe` | `4ac8f06c432420a4c8ad7c064aecd73bac26b2e3233558230df9f1c88400b4d0` |
| `runner-agent-cli.exe` and installed `bin\runner.exe` and `bin\runnerd.exe` in all three profiles | `d219472a287c93964c1bf3fcf0669f39c4c1fb91eb5110f495162afa8f91189a` |
| `conpty.dll` | `62524d4e62d6c2e487b1444ea661f5de2c5bb76b73e84aea8ee69053444851d0` |
| `OpenConsole.exe` | `661bc2131fac6ec44afd438284bbfc0b719da3163ceebfc3bdab45e3dbeca7b2` |

## Live results

| Check | Result | Evidence |
| --- | --- | --- |
| 1. Default dev preservation | Pass | With `RUNNER_DEV_DATA_DIR` unset, `status --json` exited 0 and reported `\\.\pipe\com.wycstudios.runnerd-dev`, the sidecar inside `%APPDATA%\com.wycstudios.runner-dev\bin`, and outside-mission mode. The pre-existing dev `IconUri` still pointed at the same default-profile `runner.ico`. |
| 2. Concurrent private profiles | Pass | Host and Client had simultaneous GUI windows and distinct scoped pipes ending in `bb6c0eae2861` and `8196051ec89c`, with both `status --json` calls exiting 0 and resolving their own sidecar. An exact Host relaunch and an uppercase, forward-slash, trailing-separator variant each exited 0 and raised the existing Host window from behind Client. Both welcome screens found six agents, including signed-in Claude Code, Codex and Antigravity CLI. Host's native PowerShell reported the original `APPDATA`, `LOCALAPPDATA` and `USERPROFILE` and the correct private `RUNNER_DEV_DATA_DIR`. Both private roots created their own identity and credential files after enrollment, and Client created its own key file after pairing. `cmdkey /list` showed zero matching debug remote credentials before, during and after the run. The default dev `IconUri` remained unchanged. |
| 3. Edge enrollment, Client → Host pairing, and remote terminal | Pass | Both `remote login` invocations exited 0 after verifying their respective codes and fingerprints in Edge's Add host dialog and confirming in the CLI. On Client, Remote access showed pairing to the enrolled Host over Relay. Both direct route listeners were off and the paired computer's only available route and active route were `relay`. Client's native computer picker opened Host's workspace and rendered the owned PowerShell 7.7.1 terminal. The Host-side PowerShell probe read the Client's marker, wrote it to `host-work/relay-marker.txt`, and printed it back through the remote terminal. The input, including Chinese text, a combining accent and an emoji, matched the Host file exactly and arrived once. The Host marker SHA-256 was `5dc9384fedd862f718832b4cab6e1048d5233bb46c8d37edbaa1b6c27233d63c`. |
| 4. Teardown to baseline | Pass | Stopped the owned shell and verified zero live Host sessions. Revoked the sole incoming Client pairing on Host, forgot Host on Client, and logged both private instances out. Revoke, forget and both logouts exited 0, and both statuses returned `off`. Edge's refreshed All hosts inventory matched the exact pre-run inventory, including the sidebar and owned rows. Closed the run-created Edge tab and all three run-created dev windows, stopped all three run-created dev daemons, verified zero surviving private or run-created default processes and unchanged installed Nightly app and daemon PIDs, and released the QA lock with exit 0. |

The Client picker initially displayed “Could not refresh computers” shortly after enrollment. The candidate CLI fetched the directory successfully, and opening the Remote access settings showed the expected signed-in hosts. The picker then opened Host normally. The initial cleanup call using Client's host identity fingerprint returned exit 1 without removing a pairing. Revocation succeeded using the sole incoming device fingerprint from Host's `remote devices --json`.

## Evidence and automated checks

Local evidence is under `%TEMP%\runner-qa-1878-01MAV87A1R`. See `build.log`, `build-hashes.json`, `source-manifest.json`, the three `*-status.json` snapshots, `host-work/environment.json`, `host-work/relay-marker.txt`, and `client-relay-output.jpg`. The screenshot shows the remote input and output in Client's window. The exact Edge inventory comparison uses sorted sidebar and owned computer rows, with one row in each at baseline, three after enrollment, and one in each after logout, matching the baseline digest `b3e949ea1482a838e4690428cbf0acff1684d1bda441d2c49d4525be12bae1ab`. Disposable local fixtures and logs remain available on the QA machine.

The coder's handoff reported passing scoped Windows crate tests, workspace Clippy with `-D warnings`, updater Clippy, release-path checks, formatting, and 20 nextest stress iterations without a failure or leak. QA independently ran `git diff --check` with exit 0 and verified the candidate manifest after live testing.
