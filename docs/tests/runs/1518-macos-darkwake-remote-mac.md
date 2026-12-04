# #1518 macOS sleep disconnect and DarkWake suppression QA

## Attempt 1 · 2026-12-04

**NO REMAINING MUST-FIX QA ISSUES in the same-Mac matrix.** All five selected fixture checks passed. The MacBook system sleep, DarkWake, FullWake, display-only sleep and active clamshell checks remain **Blocked** in this fixture. Keep `needs-live-test` on the PR.

### Candidate and setup

QA ran from 22:00 to 22:06 Asia/Shanghai under the neon trio mission's authorization. The reviewed candidate was `a92b03611b7024cb9fb79e6fc653793869eaefe4` on `fix/1518-macos-darkwake-remote` at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/fix-1518-macos-darkwake-remote`. The worktree was clean at build time. The fixture was an arm64 Mac Studio (Mac15,14) on macOS 26.6.2 (25G83), awake with graphics active. The coder's automated validation was separate.

With the QA lock held, `make run` built and launched Runner 0.21.1 (dev) and CLI 0.21.1 with Zig 0.17.0 and an isolated Host home. The build reported an offline Zig cache miss in the private home and completed. QA stopped the bare app and its isolated daemon. Both temporary app wrappers matched the candidate app and CLI binaries byte for byte, and each private CLI and daemon matched the CLI artifact. `status --json` verified distinct development sockets in `/private/tmp/h1518.fNqurP` and `/private/tmp/c1518.VgXF0m`. Native input targeted the distinct app bundles. Both ends ran the same candidate on one Mac through the hosted relay.

The signed-in Chrome Runner Hub baseline was zero hosts and zero phones. Each disposable enrollment used its private CLI's `remote login` in an interactive PTY with mission variables cleared. QA matched each code and full fingerprint in Chrome, approved the uniquely named Host and Client, and confirmed each enrollment in its own CLI. Host set a disposable PIN. The only runtime was one zsh shell hosted in the private fixture. No agent chat or mission was started.

Evidence root is `/private/tmp/qa1518.EB2pUg/evidence/`. See `candidate.txt`, `make-run.log`, `artifact-hashes.txt`, `host-status.json`, `client-status.json`, `account-baseline.png`, and the two approval screenshots.

### Selected live checks

| Check | Platform / variant | Result | Observation and evidence |
| --- | --- | --- | --- |
| 1. Awake host startup | macOS / enrolled Host daemon starts with Host app closed | Passed | QA quit the Host wrapper, stopped its original daemon, and cold-started the verified candidate daemon against the same private home at 22:04:04. The new daemon reported `connected` at 22:04:05.350 CST, and Client showed Host online. macOS reported CPU, Graphics, Audio and Network. `host-cold-start-power-state.txt`, `headless-processes.txt`, `host-cold-connected.json`, `client-computers-unpaired.png` and `account-both-online.png`. Coverage is daemon-only startup on an awake Mac with graphics active. |
| 2. Pairing and Computers (REMOTE-PAIR-01 / 03 subset) | macOS / native Client → Host, one way | Passed | Client showed Host as Online · Not paired, accepted the Host's disposable PIN in the native dialog and switched to Host. The paired row showed the selected checkmark and the encrypted relay. Client CLI listed both online and Host paired. Host CLI listed exactly one connected device, QA1518 Client. `client-pair-dialog.png`, `client-computers-paired.png`, `client-computers-paired.json` and `host-devices-paired.json`. |
| 3. Remote overview (REMOTE-WIN-01 subset) | macOS / native workspace and private CLI | Passed | The paired Client displayed Host's workspace and launcher. The Client CLI returned the remote overview before shell creation and then reported one tab and the Host's zsh session with the Host's private working directory. The native sidebar showed the same zsh tab. `client-computers-paired.png`, `client-remote-shell-attached.png`, and `client-overview-before-shell.json` / `client-overview-with-shell.json`. |
| 4. Remote terminal attach and echo (REMOTE-TERM-01 subset) | macOS / one zsh shell through the hosted relay | Passed | Client attached to the Host's shell, pasted and submitted a bounded command from the native terminal. The output showed `QA1518-RELAY-ECHO`. The marker file contained exactly that string in the Host's private home and was absent from the Client's private home. `client-remote-input.png`, `client-remote-echo.png` and `host-marker-verified.txt`. |
| 5. Fixture teardown | macOS / both isolated instances | Passed | Exited the shell natively, verified empty session lists on both sides, revoked the disposable Client key, forgot Host, and logged out both enrollments. Chrome returned to zero hosts and zero phones. Both wrappers were quit and unregistered, both private daemons stopped, and both daemon and MCP sockets disappeared. QA released the lock. `client-shell-exited.png`, `account-restored.png`, `final-processes.txt` and `qa-lock-release.txt`. |
| MacBook sleep, DarkWake and FullWake recovery | macOS / MacBook with independent awake observer | Blocked | The same-Mac fixture cannot observe another machine across a physical sleep cycle. Hardware verification remains with Jason. |
| Display-only sleep and active clamshell | macOS / MacBook and external display | Blocked | These hardware checks remain with Jason. The awake startup capture above kept the graphics capability active. |
| Windows and Linux live checks | Other platforms | Skipped | This mission's live matrix covers macOS. |

The run-owned Chrome tabs were closed. The private test homes, binaries and local evidence remain available for review. The QA record is the only worktree change from live validation.
