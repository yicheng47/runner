# #1482 macOS live QA

## Attempt 1 · 2026-12-03

**Verdict: Incomplete.** The Mac was locked when native live QA began. All eleven required macOS checks are Blocked. Runner requested that the operator unlock the Mac before a retry.

The reviewed candidate in `yicheng47/runner` was `f23fd21961afcb18eb2b281e16821287f322203b` on `feat/1482-panel-and-host-shortcuts`, based on `ea2996e57d16ed30c43220f6f89ff94b43a7c634`. The worktree was clean before build and the empty diff had SHA-256 `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`. The test machine was arm64 macOS 26.6.2 (25G83), with Rust and Cargo 1.98.1, Zig 0.17.1, Chrome 158.0.8127.89 and pi 1.6.1 available. No agent session started. The coder's automated app tests and 20-iteration stress run are separate evidence.

Following the approved neon trio handoff, QA held `script/qa-lock`, built and ran the candidate with `make run` in a private development home, stopped the bare app and launched the disposable Client wrapper. Build artifacts and both wrapper copies matched byte for byte. The running Client's executable path matched the candidate wrapper and its absolute development CLI reported Runner 0.21.1 (dev), CLI 0.21.1 and the private Client `runnerd.sock`. The initial candidate screenshot showed onboarding. Native Computer Use could list the running bundle but returned `cgWindowNotFound` when attached by both the bundle ID and the full bundle path, including after raising the window. The macOS console reported `CGSSessionScreenIsLocked=Yes`. The harmless input check could not run, so the screenshot established window rendering only.

Evidence root is `/private/tmp/1482-shortcuts-run.xVOHsb/`. See `candidate.txt`, `make-run.log`, and under `evidence/`, `binary-hashes.txt`, `client-start-process.txt`, `client-start-status.json`, `00-candidate-initial.png` and `native-control-blocker.txt`.

| Check | Platform | Result | Required observation |
| --- | --- | --- | --- |
| 1. Settings | macOS | Blocked | Ordered sections and defaults, unassigned rows, persisted Show Files rebind and reset. |
| 2. Toggle | macOS | Blocked | The last right sidebar tool opens and takes focus. Collapsing returns typed input to the chat terminal. |
| 3. Files, Changes and find | macOS | Blocked | Tool focus and second-press return, narrow sheet with an open document and Previous match in terminal find. |
| 4. Sessions | macOS | Blocked | The shortcut opens and focuses Sessions in a mission, returns focus on second press and is absent in chat. |
| 5. Gating | macOS | Blocked | Disabled sidebar, disabled Files and non-Git Changes suppress the applicable command and shortcut. |
| 6. Tooltips | macOS | Blocked | Default key chips follow rebinding and disappear when unassigned. |
| 7. Pin tab | macOS | Blocked | The sidebar PINNED row and palette label follow pin state. |
| 8. Palette query | macOS | Blocked | Query `right` shows the applicable commands and shortcuts in a chat and a mission. |
| 9. Naming | macOS | Blocked | Settings displays the left and right sidebar names in English and Simplified Chinese. |
| 10. Remote access | macOS | Blocked | The two-host fixture proves Switch computer in this window and a new window, Return to this computer and disconnected-only Reconnect. |
| 11. Regressions | macOS | Blocked | Left-sidebar toggle, file finder and right-sidebar maximize and restore. |
| Live checks | Windows | Skipped | Outside this mission's live scope. Windows defaults are covered by automated checks. |
| Live checks | Linux | Skipped | Outside this mission's live scope. Linux defaults are covered by automated checks. |

### Cleanup

The Host wrapper was staged and never launched. QA stopped the bare and wrapped Client processes and their private daemon, unregistered both disposable wrappers, verified that zero owned processes and private sockets remained, and released the QA lock. No product setting was changed. No chat, mission, role, crew, relay enrollment or pairing was created. The Chrome preflight used a temporary tab, which was closed that turn. See `evidence/bare-daemon-stop.txt`, `evidence/client-daemon-stop.txt` and `evidence/final-processes.txt`. The retry should cover all eleven checks on the reviewed SHA once native input can be verified.

## Attempt 2 · 2026-12-04

**Verdict: Incomplete.** Resumed at the operator's request after the desktop unlocked. The candidate SHA and exact binary hashes matched Attempt 1. The only worktree change was this QA record. The private Client CLI verified its development socket again. Native Computer Use opened and dismissed the palette.

Settings showed the right sidebar and Remote access shortcut rows and unassigned entries. Rebinding Show Files to Control-Option-E persisted across app relaunch and opened Files in the running chat. Reset remains pending. In the Git chat, Shift-Command-G opened Changes. Its second press returned focus, evidenced by a typed `q` in the terminal while Changes stayed open. A Command-/ toggle sequence reopened Changes as the last tool. The collapse and typing sequence subsequently switched to the mission, so terminal focus after collapse remains unverified. Rerun that sequence with a single letter and inspect focus before sending further keys. No finding is attributed to the candidate from the interrupted sequence. Evidence includes `a2-native-palette.png`, `a2-01-shortcuts-*.png`, `a2-01-relaunch.png`, `a2-01-rebound-running-chat.png`, `a2-03-changes-second-typed-q.png` and `a2-02-*.png`.

Two pi starts with the explicit DeepSeek model exited with code 1. QA switched to pi's configured default and did not submit a prompt in the direct chat. The separate disposable mission sent its bootstrap turn automatically, using the configured Anthropic model. The turn returned an error and pi recorded zero input and output tokens and zero cost. See `a2-mission-pi-usage.json`. QA paused at the operator's request before completing any numbered check. All eleven macOS checks remain pending a complete run. Windows and Linux remain Skipped.

QA stopped and archived the owned chats and mission, stopped the private daemon, unregistered both wrappers and released the lock. No owned process or private socket remained. The Show Files override is retained in the disposable Client home only. The test project, crew, role and conversation history remain in the private fixture. The Host and relay setup did not start. Evidence remains under the same scratch root in `evidence/`, with this attempt's files prefixed `a2-`.

## Attempt 3 · 2026-12-04

**Verdict: Failed.** The Pin tab command could show the opposite action while the open palette retained stale state. Nine required macOS checks passed. Tooltip coverage was incomplete.

QA reverified the candidate SHA `f23fd21961afcb18eb2b281e16821287f322203b` and the SHA-256 hashes of the two app and CLI wrapper copies. The worktree differed only by this QA record at launch. Both absolute development CLIs reported Runner 0.21.1 (dev), CLI 0.21.1 and separate private development endpoints on the same arm64 Mac. The operator restored pi's DeepSeek default before resuming. Both pi 1.6.1 chats used the visible DeepSeek Flash composer without submitting a prompt. The mission used an empty roster and its native zsh drawer. No Claude Code session was launched.

Evidence is under `/private/tmp/1482-shortcuts-run.xVOHsb/evidence/`. Attempt 3 files have an `a3-` prefix. Settings screens and keyboard actions used native Computer Use. The window resize and successful hover checks used the documented real-cursor procedure. CLI and OS observations established session pin state, private daemon identity, window identity and relay pairing state.

| Check | Platform | Result | Observation |
| --- | --- | --- | --- |
| 1. Settings | macOS | Passed | Section order, shortcut defaults and both unassigned rows matched. The custom Show Files key persisted over relaunch and worked in the Git chat. Reset all restored Shift-Command-E. See `a2-01-shortcuts-*.png`, `a2-01-relaunch.png`, `a3-rebound-files.png`, `a3-01-section-order-panes.png`, and `a3-01-reset-filtered.png`. |
| 2. Toggle | macOS | Passed | Command-/ collapsed focused Changes and a single letter went to the terminal composer. Reopening restored Changes, with the change row focused and an empty terminal composer. See `a3-02-collapse-focused-changes.png` and `a3-02-reopen-remembered-changes.png`. |
| 3. Files, Changes and find | macOS | Passed | The first press opened or selected each tool. A second press left the tool open and deposited a letter in the terminal. A 773-point window kept the document open while switching between the tools in its sheet. Terminal find wrapped from match 1 of 4 to 4 of 4 on Shift-Command-G. See `a2-03-changes-second-typed-q.png` and `a3-03-*.png`. |
| 4. Sessions | macOS | Passed | In the empty mission, Shift-Command-S opened Sessions and the shell drawer cursor became hollow. After the second press, typed input appeared in the drawer while Sessions remained open. In the chat, the chord had no visible effect and Show Sessions was absent from Commands. See `a3-04-sessions-first-shell-empty.png`, `a3-04-sessions-second-shell-typing.png` and `a3-08-chat-right-query.png`. |
| 5. Gating | macOS | Passed | With the right sidebar off, its shortcut actions left the workspace unchanged and disappeared from Commands. Files off removed Show Files and Search files. Show Changes was absent in the non-Git pi chat and its chord did not open the sidebar. See `a3-05-*.png`. |
| 6. Tooltips | macOS | Blocked | The default Files, Sessions and Collapse right sidebar chips rendered. Real-pointer captures of Changes, Open right sidebar, Computers and the rebind and unassigned variants could not be verified consistently while other apps took foreground. See `a3-06-*.png`. |
| 7. Pin tab | macOS | Failed | The chord pinned and unpinned the row and a newly opened palette reflected the settled state. Opening Commands immediately after pinning could keep the old label after the row and daemon updated. Reproduced twice. See the finding below. |
| 8. Palette query | macOS | Passed | Query `right` showed the available shortcuts with their keys. Show Sessions appeared only in the mission. See `a3-08-chat-right-query.png` and `a3-08-mission-right.png`. |
| 9. Naming | macOS | Passed | Settings showed Left sidebar, Right sidebar and Show the right sidebar. The corresponding Simplified Chinese labels showed 左侧边栏 and 右侧边栏. See `a3-09-english-sidebar-settings.png` and `a3-09-chinese-sidebar-settings.png`. |
| 10. Remote access | macOS | Passed | The signed-out row opened Account. The enrolled picker showed the local row first, online and offline status, selection and check, New window hint, Pair and offline dialogs, and the Remote access settings row. Return switched window 190053. Shift-Return added window 190763 and preserved 190053. Return to this computer worked from the scoped group. Reconnect was absent when connected and appeared after the private Host daemon stopped. See `a3-10-*.png` and the paired CLI and window JSON evidence. |
| 11. Regressions | macOS | Passed | Command-S collapsed and restored the left sidebar. Shift-Command-O opened the file finder and found the fixture document. Shift-Command-Return maximized the focused right sidebar over the chat and restored it on the next press. See `a3-11-*.png`. |
| Live checks | Windows | Skipped | Outside this mission's live scope. |
| Live checks | Linux | Skipped | Outside this mission's live scope. |

### Pin tab label retains the pre-pin state

Start in an unpinned Git chat. Press Option-Command-P, then immediately open Commands with Shift-Command-P and query `pin tab`. The tab moves into PINNED and `session show` reports `pinned: true`. The already-open palette continues to display **Pin tab** after the state settles. Return on that row unpins the tab, even though the label says it will pin. Expected label was **Unpin tab** as soon as the row was pinned. Esc and reopen displays the expected label. See `a3-07-pinned.png` for the first failure and `a3-07-race-pinned.png`, `a3-07-race-still-stale.png`, `a3-07-race-cli.json` and `a3-07-race-activated-cli.json` for the independent reproduction.

### Relay teardown

Both ends used the same candidate on one Mac through the hosted relay. QA recorded the Chrome baseline, matched each disposable CLI fingerprint before approving its enrollment, and paired Client → Host only. The Host pairing was revoked, the Client forgot the Host and both private CLI logouts removed only the two disposable enrollments. Chrome again showed zero hosts and zero phones. Only the run-owned browser tab was closed. See `a3-10-relay-baseline.png`, `a3-10-relay-restored.png`, `a3-10-host-devices-final.json` and both logout outputs.

### Local teardown

The native zsh drawer exited. QA stopped and archived both owned pi chats and the empty mission. The private active lists returned empty. Keymap overrides, language and the sidebar preferences matched the saved baseline after restoration. The Client app quit natively, both private daemons stopped, both wrappers were unregistered and no owned process or private socket remained. The shared QA lock was released. The scratch ledger preserves the temporary projects and crews with the archived history. See `a3-settings-baseline-filtered.json`, `a3-settings-after-filtered.json`, `a3-client-sessions-final.json`, `a3-client-missions-final.json` and `a3-final-processes.txt`.

### Operator scope decision · 2026-12-04

The operator explicitly waived the outstanding Check 6 hover variants through Runner. Default Files, Sessions and Collapse right sidebar chips retain their observed coverage. The remaining Changes, Open right sidebar, Computers, rebound and unassigned hover variants are **Skipped (operator waiver)**. Attempt 3 still failed Check 7. The next reviewed candidate requires live re-verification of Check 7 and any other areas changed by the fix.

## Attempt 4 · 2026-12-04

**Verdict: Passed for the approved macOS scope.** The two targeted checks passed on reviewed candidate `e6a11b6f0efb3a59c328570d1918054513eed1d9`. The Attempt 3 passes for unchanged behavior carry forward. The operator waiver for the remaining Check 6 hover variants still applies. Windows and Linux remain Skipped for live QA.

QA verified the handed-off `feat/1482-panel-and-host-shortcuts` snapshot in the mission worktree, based on `ea2996e57d16ed30c43220f6f89ff94b43a7c634`. The tracked diff was empty and the only untracked file was this QA record. The host remained arm64 macOS 26.6.2 (25G83), with Rust and Cargo 1.98.1 and Zig 0.17.1. QA held `script/qa-lock` and built the app and CLI with `make run`. The first launch failed because the selected private home made the socket path 109 bytes long. The retry with a 101-byte private socket path launched successfully. The temporary wrapper matched the build artifacts byte for byte and the absolute development CLI verified Runner 0.21.1 (dev), CLI 0.21.1 and the private endpoint. Native Computer Use opened and dismissed Search before the retest. The sole pi 1.6.1 chat showed DeepSeek Flash and no prompt was submitted.

Evidence root is `/private/tmp/1482-shortcuts-r4.WYIQCQ/`. See `candidate.txt`, `plan.md`, `make-run.log`, and under `evidence/`, `make-run-length-failure.log`, `binary-hashes.txt`, `client-process.txt` and `status.json`.

| Check | Platform | Result | Observation |
| --- | --- | --- | --- |
| 7. Pin tab race, both directions | macOS | Passed | Option-Command-P followed immediately by Shift-Command-P from the unpinned chat produced **Unpin tab** when the row moved into PINNED. The `pin tab` query and its caret stayed in the open palette and accepted edits. Return unpinned the chat. Starting pinned and repeating the two chords produced **Pin tab** after the row left PINNED. Query edits and Return pinned it again. The candidate CLI confirmed each pin state. See `pin-race-unpin-label.png`, `pin-filter-remained-editable.png`, `unpin-return-result.png`, `unpin-race-pin-label.png`, `pin-return-result.png` and the matching session JSON files. |
| 1 and 8. Open-palette settings refresh | macOS | Passed | Window 192159 kept its Commands palette open with the `Show Files` query. In window 192198, QA rebound Show Files to Control-Option-E and restored the default with Reset all to defaults. The open palette in window 192159 displayed Shift-Command-E, then Control-Option-E, then Shift-Command-E again with the same query and no reopen. See `show-files-palette-before.png`, `palette-while-settings-window-opens.png`, `show-files-palette-rebound.png`, `show-files-palette-restored.png`, `changed-keymap.json` and `keymap-restored.txt`. |

QA restored the private keymap to its original empty overrides, stopped and archived the owned chat, and verified the active session list was empty. The app quit natively, the private daemon stopped, the wrapper was unregistered and the QA lock was released. No owned process or socket remained. The scratch ledger and evidence were retained. See `chat-final.json`, `active-sessions-final.json`, `daemon-stop.txt` and `final-processes.txt`.
