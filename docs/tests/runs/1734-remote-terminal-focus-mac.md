# #1734 Remote terminal focus — macOS QA

**Passed on 2026-12-17. NO REMAINING MUST-FIX QA ISSUES** on reviewed PR head `51f204bd95fad8cc0481b27ae21e17143b59eb47`. The baseline reproduced the reported missing focus. See [Completed live run](#completed-live-run--2026-12-17) for the keyboard results and evidence.

## Initial attempt

**Blocked on 2026-12-16.** The baseline and reviewed candidate built successfully. Chrome could not connect for hosted relay enrollment, and native macOS Computer Use could not start. No first-keystroke destination was observed. All selected live checks remain unresolved for PR #1735.

## Build and environment

macOS 26.6.2 (25G83), arm64, Runner 0.22.0 (dev), development CLI 0.22.0, Rust 1.100.1 and Zig 0.17.1. QA acquired `script/qa-lock`, verified a clean worktree before each build, and ran `env -u NO_COLOR make run` with a private HOME for each revision. The worktree is back on `fix/1734-remote-terminal-focus` at the reviewed candidate. This record is the only working-tree change from QA.

| Build for Host and Client | Revision | App SHA-256 | CLI SHA-256 |
| --- | --- | --- | --- |
| Baseline | `b57baab7e0b736f9c1bf1c08ec82cbfeb166968b` | `211b5cddd16c8dd3e0cf8f8378c190dac7b10e16870d303376bebf20f08dd7e5` | `129bc8f85c120c2ded59bcd3861c2593805aef8e87e3ee0040ff9ed5612daea8` |
| Reviewed candidate | `0186d73389d78cc59fc1415211506fbdd63215ce` | `d0f4c5e971c643402fb8ff131960d6837fbb2d7c139e44a906de64d055846fe8` | `67205874480700ea219debde27c8560dd5c1cf2b7968dee52d6871c3b97da727` |

Both copies of each build matched the corresponding source app and sidecar byte for byte with `cmp` and `shasum -a 256`. `status --json` reported the expected private development sockets for the two bare runs and the baseline Client wrapper. The other three wrappers were prepared but did not run. The intended scope was the [same-Mac two-host hosted relay fixture](../full-smoke-test.md#same-mac-two-host-relay-fixture-macos).

Evidence is under `/private/tmp/r1734.AH8ncw/`. The build logs are `baseline-build.log` and `candidate-build.log`. The `evidence/` directory contains each wrapper's hashes, private CLI status and shutdown receipts, control errors and final process verification. The Chrome extension and native messaging registration passed diagnostics. Chrome continued to report `Browser is not available: chrome` after opening the authorized Default profile window and retrying after the builds. macOS Computer Use returned `Sky Computer Use native pipe startup failed` by both bundle ID and exact app path, and for its standalone app inventory. Neither control produced a screenshot. `evidence/control-blockers.txt` records both errors.

## Selected live checks

| Check and reason | Result | Observation |
| --- | --- | --- |
| Baseline ⌘T from a focused remote shell to establish the original first-key destination | Blocked | No hosted fixture connection or native input. Live reproduction is still missing. |
| WS-CREATE-21 remote standalone ⌘T, to check placement and first-key handoff from a focused shell | Blocked | No destination or screenshot observed. |
| WS-CREATE-21 remote command palette **New terminal**, to check first-key handoff from the palette | Blocked | No destination or screenshot observed. |
| WS-CREATE-21 focused empty remote split launcher **Terminal**, to check pane placement and first-key handoff | Blocked | No destination or screenshot observed. |
| Open the palette or switch tabs while a shell connects, to check that late completion respects the later choice | Blocked | No destination or screenshot observed. |
| REMOTE-TERM-08 switching portion, to protect #1718's terminal focus during tab switches | Blocked | No destination or screenshot observed. |

Native Windows and Linux and a two-physical-machine fixture were outside the selected run. QA did not rerun the automated suite. No pass is claimed and `needs-live-test` remains required.

## Cleanup

No shell, coding agent, mission, hosted enrollment or pairing was created. QA stopped its private app processes and requested shutdown through each private CLI. Two private daemons remained briefly after the initial lock release despite successful shutdown receipts. QA reacquired the lock, terminated the two verified private daemon processes, removed their stale sockets and released the lock after confirming no owned process or socket survived. The launched wrapper was unregistered. The three unopened wrappers had no LaunchServices registration. The private homes, wrappers and evidence were retained. The run-created Chrome recovery window remains open because the browser control connection was unavailable. No implementation code, commits, pushes or PR metadata changed during QA.

## Retry after Runner restart — 2026-12-16, 23:41 Asia/Shanghai

Reacquired the QA lock and verified the reviewed SHA `0186d73389d78cc59fc1415211506fbdd63215ce`. The original baseline and candidate wrapper hashes matched the values above. The candidate Client ran on its private development socket. Native Mac Computer Use recovered and captured the candidate's welcome screen in `evidence/retry-candidate-native.jpg`.

**Hosted relay remains blocked.** The fresh Chrome connection and the retry after opening the Default profile both returned `Browser is not available: chrome`. Chrome was running, its extension was installed and enabled, and the native messaging manifest passed diagnostics. No relay enrollment or pairing was initiated. All selected live checks remain **Blocked** and no first-keystroke destination was observed. The native screenshot establishes that the app could be controlled again.

The private Client quit through native Command-Q. Its CLI confirmed an empty session list and returned `stopped: true` for daemon shutdown. QA unregistered the wrapper, verified that no private processes or sockets remained, and released the lock. See `evidence/retry-cleanup.txt`. The blank Chrome recovery window remains open because Chrome could not connect.

## Completed live run — 2026-12-17

**Passed.** All selected macOS focus checks passed on the reviewed PR head `51f204bd95fad8cc0481b27ae21e17143b59eb47`, rebased onto `be21b33f`. Baseline `b57baab7e0b736f9c1bf1c08ec82cbfeb166968b` reproduced the bug. Chrome connected after relaunching its Default profile. QA recovered the two bundles after Runner restarted, reacquired the QA lock, and used fresh enrollment codes. Jason approved enrollment of the two disposable computers.

Both ends ran Runner 0.22.0 (dev) on the baseline, then Runner 0.22.1 (dev) on the candidate, on the same arm64 Mac with macOS 26.6.2 (25G83). Both revisions came from clean checkouts in this worktree via `env -u NO_COLOR make run`; the baseline wrappers were reused after rechecking their hashes. The candidate app SHA-256 was `c4675058467c39c1398e710bff41a8df1c1e4be53f90b7f71de0d38219c0f357` and the CLI SHA-256 was `d4d243a13d139a84a6164dad1d8411daea9d9a98b87da7efda9486bc420c602d`. Both candidate wrappers matched the source copies byte for byte. Each CLI reported its own private development socket. QA used the same two disposable homes across the build switch. Only Client → Host was paired, by the matching disposable fingerprint and PIN. Both direct routes were off, and Client reported Relay as the active route. The Host project and all sessions were created for this run. One first-party Codex chat supplied the occupied pane, stayed at its local sign-in screen, and received no agent prompt. The run used no pre-existing Runner sessions, coding-agent account, or physical second computer.

Evidence is under `/private/tmp/r34.oh3Gw1/evidence/`. Build logs and private fixture homes are in the parent. The account screenshots show both pre-run hosts before and after the disposable enrollments. Placement is corroborated by `candidate-remote-overview.json` and `candidate-host-sessions.json`. `candidate-relay-route.json` records the verified route and version.

| Check | Result | Destination and evidence |
| --- | --- | --- |
| Baseline ⌘T from focused remote shell A | Reproduced | B opened with a prompt. The native, click-free first key `q` appeared in neither B nor A. Clicking B and pressing a fresh key `r` echoed immediately. See `baseline-a-focused.jpg`, `baseline-b-after-first-key.jpg`, `baseline-previous-shell.jpg` and `baseline-b-click-control.jpg`. |
| WS-CREATE-21, remote standalone ⌘T | Passed | The new Recents tab B opened at the Host's home. `s` appeared once in B without a click, and A's input line was empty. One native tooling call was rejected after a window change. The refreshed view showed an empty line before the successful single key. See `candidate-shortcut-state-refresh.jpg`, `candidate-shortcut-first-key.jpg`, `candidate-shortcut-location.jpg` and `candidate-shortcut-previous-shell.jpg`. |
| WS-CREATE-21, remote command palette **New terminal** | Passed | The palette created one new Recents tab at the Host's home. `p` appeared once in C without a click, and A's input line was empty. See `candidate-palette-selection.jpg`, `candidate-palette-first-key.jpg`, `candidate-palette-location.jpg` and `candidate-palette-previous-shell.jpg`. |
| WS-CREATE-21, occupied remote project pane with an empty sibling | Passed | From the occupied pane, ⌘T opened a separate Recents tab. `u` appeared once at the new Host-home prompt. Returning to the project showed the sibling still empty. See `candidate-occupied-side.jpg`, `candidate-occupied-shortcut-key.jpg` and `candidate-returned-empty-split.jpg`. |
| WS-CREATE-21, **Terminal** from the focused empty remote split | Passed | The new shell occupied the right pane in the same project tab, started in the project directory and added no sidebar tab. `x` appeared once in the new PTY with no click after the launcher action. The left Codex pane stayed on its existing screen. See `candidate-focused-split-launcher.jpg`, `candidate-split-first-key.jpg` and `candidate-split-location.jpg`. |
| Later navigation while a shell connects | Passed | The palette command followed ⌘T by 20 ms in the native tool calls. The first capture still showed the previous split's commands while the new shell appeared behind the palette. `nav1734` entered the palette only. The newly attached shell's input line was empty after dismissal. See `candidate-navigation-open.jpg`, `candidate-navigation-marker.jpg` and `candidate-navigation-shell-clear.jpg`. |
| REMOTE-TERM-08 switching portion | Passed | With A selected, ⌘6 switched to warm B, and ⌘7 returned to A. The first sampled views showed the existing prompts, and native keys `b` and `a` echoed in B and A respectively without clicking either terminal. An earlier ⌘7 probe immediately after closing the palette did not visibly switch tabs. Selecting A in the sidebar established the starting state for the successful warm-switch sequence. See `candidate-switch-b-keyboard.jpg`, `candidate-switch-b-marker.jpg`, `candidate-switch-return-a.jpg` and `candidate-switch-a-marker.jpg`. |

The switching check covered focus and visible history. It did not measure resize events or the first rendered frame. Native Windows, Linux and physical two-machine validation were outside the selected run. QA did not rerun the automated suite.

### Completed teardown

Closed both baseline shells, stopped the eight candidate shells, and archived the run-owned Codex chat. The private Host reported no remaining active sessions. Removed only the private Codex project's trust entry. Revoked the disposable Client, forgot the disposable Host, and logged out both endpoints. Chrome confirmed the same two pre-run computers remained and both QA enrollments were gone. Closed the run's Runner Hub tabs. Quit both wrappers per build, stopped the private daemons, unregistered all four wrappers, verified no private processes or sockets survived, and released the QA lock. The lock passed to the next mission. See `hub-baseline-restored.png`, `candidate-sessions-after-stop.json` and `final-cleanup.txt`. Evidence and private fixture history were retained.
