# #1535 remote terminal wakes and latency — macOS QA

## Candidate and fixture — 2026-12-02

Reviewed candidate `a77734cb996aa49466989767ee9650100631b133` on `fix/1535-remote-wake-latency-churn`. The worktree was clean before build. macOS 26.6.2 (25G83), arm64, Runner 0.21.0 (dev), CLI 0.21.0, Rust 1.98.1 and Zig 0.17.0. QA acquired `script/qa-lock acquire --timeout 540` and ran `make run` from the candidate worktree with a private Host HOME, inherited Runner variables and `NO_COLOR` cleared, and an explicit Zig path. The build passed. QA stopped the owned bare app and its daemon before launching the wrappers.

Both wrappers compared byte-for-byte with the candidate build. App SHA-256 `39fd0214c1ec91aff1d5dd58a3779938b93dc0ac918e2b3ff2478824bdf58806`, CLI and daemon SHA-256 `63a23980eb12274ed59e271140a2f7e5277ca2db8e2c558a919ac0a16da019a5`. Private HOMEs `/private/tmp/r1535.sAuBAh/h` and `/private/tmp/r1535.sAuBAh/c` each reported its own development socket and an initially empty session list. No automated suite was rerun by QA.

Evidence is under `/private/tmp/qa1535-evidence.qsZIU8/`. Chrome's baseline had zero hosts and zero phones. The fixture used `runner remote login`, the signed-in Runner Hub Add host dialog and matching fingerprints, then `runner remote pin` and `runner remote pair` to pair only Client → Host. Both hosts were online and the Client CLI fetched the Host overview over the hosted relay. See `02-hosts-and-phones-baseline.png`, `05-qa-relay-fixture.png`, `client-computers.json`, `host-pairing.json`, and `client-initial-overview.json`.

## Initial native access — Blocked

| Check | Result | Evidence |
| --- | --- | --- |
| Remote streaming, title/cwd and control recovery | Blocked | Computer Use returned `cgWindowNotFound` for both private wrappers. The macOS console reported locked. No native terminal screenshot or input was available. |
| Picker latency across multiple ticks, reconnect and return to local | Blocked | Same native blocker. The CLI confirmed relay connectivity and pairing. The picker and reconnect UI remain unverified. |
| Native Windows and Linux, separate physical machines | Skipped | This live run uses the same reviewed macOS build at both ends on one Mac through the real relay. |

See `native-control-blocker.txt` for the bundle-ID, exact-path, and harmless New tab probe results. Requested a desktop unlock through Runner. The operator ended this attempt while the console remained locked so #1512 could take the shared QA lock. No test shells, agent sessions or missions started. Both selected macOS checks require a rerun on the reviewed candidate.

## Teardown — 13:05 Asia/Shanghai

Revoked the disposable Client pairing on Host, forgot Host on Client, and ran `runner remote logout` in both private homes. The relay acknowledged removal of both enrollments and both private CLIs reported remote access off. Chrome returned to the Runner Hub sign-in screen when reloaded, so the hosted account list could not be rechecked in the browser. Closed the run-owned Chrome tab. See `cleanup-relay.txt` and `06-relay-cleanup.png`.

Stopped only the two verified wrapper PIDs because native window control was unavailable, then stopped both private daemons via `runner daemon stop`. Verified both sockets and all four owned processes were gone, unregistered both wrappers, removed the disposable private homes and wrappers, and preserved the evidence directory. Released `script/qa-lock`, and #1512 acquired it. See `cleanup-processes.txt`.

## Retry — 2026-12-02, 18:30 Asia/Shanghai

After the operator reported the desktop unlocked, reacquired the QA lock and confirmed the same reviewed SHA. Reused the first attempt's `make run` binaries after checking both SHA-256 values again, then verified byte-identical copies in two fresh wrappers under `/private/tmp/r1535b.w0MBJr/`. The only worktree change was this QA record. Both private CLIs returned their own development socket and empty session lists. Native Computer Use captured the Host window and dismissed its initial setup screen. Evidence is under `/private/tmp/qa1535-retry.S4xOPb/`, including `binary-hashes.txt`, `h-status.json`, `c-status.json`, `01-host-native.jpg`, and `02-host-setup-dismissed.jpg`.

Runner Hub first redirected to its sign-in page. The operator completed sign-in, and live QA resumed at 18:40. Chrome showed zero hosts and zero phones before enrollment. Both fingerprints matched the corresponding private `runner remote login` prompts. Used `runner remote pin` and `runner remote pair` to pair only Client → Host with a disposable PIN. Both endpoints used the same reviewed candidate on the same Mac through the hosted relay. The fixtures used only zsh and no agent accounts, chats or missions.

### Native results

| Selected check | Result | Observation and evidence |
| --- | --- | --- |
| Remote terminal streaming and visible title/cwd | Passed | Started a Host zsh shell from the Client. `python3 /private/tmp/r1535b.w0MBJr/chat/stream.py` generated 900 numbered lines with 25 ms sleeps. Six native samples across 23 seconds advanced while the pane and sidebar title stayed stable. The final capture showed line 900, the completion marker and a live prompt. A native pane Rename updated the Client header and both sidebars. `cd` into the scratch subdirectory and `pwd` confirmed the shell's new working directory and updated prompt. See `09-remote-shell-initial.jpg`, `10-stream-*.jpg`, `10-stream-timings.json`, `12-stream-completed.jpg`, `13-remote-osc-metadata.jpg`, `15-remote-visible-title.jpg`, and `18-host-sidebar-renamed.jpg`. |
| Initial control, Host takeover and release/reclaim | Passed | The new remote shell accepted input without Take control. The Host showed Controlled from QA1535 Retry Client. Host Take back left the Client banner and typing-off state intact until manual Take control. The Client then typed and received `QA1535-CLIENT-RECLAIMED`. Selecting This computer released control and the Host showed the Client had left. With the Host left at that card, reopening the same remote terminal accepted `QA1535-CLIENT-AUTO-RELEASE` without a manual claim. See `19-host-controlled-by-client.jpg`, `21-client-taken-back.jpg`, `22-client-still-host-controlled.jpg`, `24-client-typed-after-take-control.jpg`, `27-host-released.jpg`, and `29-client-auto-reclaimed.jpg`. |
| Picker latency, relay reconnect and return to local | Passed | The open picker showed 32 ms and then 31 ms with relay and encrypted indicators over 17.5 seconds of samples, with the Host workspace still displayed. Paused only the verified private Host daemon with SIGSTOP for 24 seconds and resumed it with SIGCONT. Its log showed channel 1 close and channel 2 open. The same terminal retained history and accepted `QA1535-RECONNECTED`. Selecting This computer restored the private Client launcher and a local shell accepted `QA1535-LOCAL-RETURN`. See `16-picker-latency-first.jpg`, `17-picker-open-tick-*.jpg`, `17-picker-timings.json`, `30-outage-controls.txt`, `host-relay-channel-transitions.txt`, `34-remote-input-after-reconnect.jpg`, `38-returned-local.jpg`, and `40-local-input-after-return.jpg`. |
| OSC title/cwd propagation to remote pane chrome and remote Find | Skipped | The exploratory OSC 0 and OSC 7 probe showed the new cwd in the shell while the pane title and the launch cwd in Overview stayed unchanged. The reviewer compared production source at the branch base and candidate. Both use the attach-time title and omit live cwd in the remote metadata response, and the pane reads attached title only for local sessions. The remote terminal passes `find: None` in both revisions, and the exploratory native shortcut exposed no Find bar. See `13-remote-osc-metadata.jpg` and `35-find-before-output.jpg`. Injected metadata exercises the changed wake path in the coder's automated coverage. No baseline binary was run. |
| Slow-link threshold forcing, Windows/Linux and separate physical hosts | Skipped | The live fixture stayed below the slow-link threshold during the sampled pings. Threshold transitions and render invalidation boundaries are covered by the reviewed tests. Native validation was scoped to macOS. |

**Verdict: NO REMAINING MUST-FIX QA ISSUES.** Both selected macOS checks passed for supported native behavior. The reconnect evidence is the channel transition and successful input on the restored pane. The snapshots do not establish the timing of a transient reconnect banner or measure render counts.

### Retry teardown

Exited both owned shells and verified the private CLIs listed no sessions. Revoked the sole pairing, forgot Host on Client and logged out both disposable enrollments. Chrome's list returned to zero hosts and zero phones, matching the baseline, then the run-owned tab was closed. Quit both wrappers natively, stopped both private daemons, verified the sockets and all four processes were gone, unregistered the wrappers, removed the private fixture, and released `script/qa-lock`. The lock reported free. See `03-hub-baseline.jpg`, `42-hub-baseline-restored.jpg`, `cleanup-relay.txt`, and `cleanup-processes.txt`.
