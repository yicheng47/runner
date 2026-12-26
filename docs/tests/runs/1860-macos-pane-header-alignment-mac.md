# #1860 macOS live QA

## Candidate `ebff0aef7ebec095c4cfeb6b20afa403e7a7c21a`

**Failed.** On exiting fullscreen, the native traffic lights are briefly clipped at the top of the window. The alignment, dirty-header and Changes checks passed in a settled window.

The candidate was built from a clean `fix/1860-macos-pane-header-alignment` worktree on macOS 26.6.2 (25G83), arm64, using `make run` with mission variables and `NO_COLOR` excluded for the development launch. The comparison executable was built with `cargo build --locked -p runner-app` from the exact `8c40d470` source archive. The development app and CLI were 0.22.3. Native interaction used byte-verified application wrappers and the `com.wycstudios.runner-dev/runnerd.sock` endpoint. The run used the screen lock, Computer Use for native clicks and keys, and the real-cursor drag tool for hover, resize and window moves.

The disposable repo `header-qa` had one committed file, `probe.txt`, and one added working-tree line. The live Codex chat used GPT-6-Luna at low effort and returned `QA-1860-ACK`. The initial mini model was unavailable and its owned chat was archived before the live check continued. The shell had the same checkout and printed its own marker. Mission coverage used a disposable mission with no roles. Screenshots, build hashes and the session ledger are local under `/private/tmp/qa1860.PuJFCa/evidence/`.

### Measured normal window alignment

Measurements are in points from the top edge of the same 1160 × 900 pt window with a collapsed sidebar and a live chat and shell side by side on a 2× display. The bounding-box centers of the native circles, sidebar toggle, Back and Forward chevrons and the top pane grip were sampled from the captured pixels. Independent 1440 pt window captures had the same candidate centers. Glyph thresholding can shift a sampled edge by one device pixel.

| Build | Zoom | Native traffic lights | GPUI navigation | Top pane grip | Offset of controls below pane |
| --- | ---: | ---: | ---: | ---: | ---: |
| `8c40d470` | 100% | 30 pt | 30 pt | 24.5 pt | 5.5 pt |
| `ebff0aef` | 100% | 24.5 pt | 24.5 pt | 24.5 pt | 0 pt |
| `8c40d470` | 150% | 45 pt | 45 pt | 36.5 pt | 8.5 pt |
| `ebff0aef` | 150% | 36.5 pt within half a device pixel | 36.5 pt | 36.5 pt | 0 pt within measurement tolerance |

Evidence includes `chrome-measurements.txt`, `baseline-split-100.png`, `baseline-split-150.png`, `candidate-split-matched-100.png`, `candidate-split-matched-150.png` and `candidate-split-live-150.png`.

### Fullscreen failure

1. Open the owned chat and shell side by side in a 1440 × 900 pt normal window, collapse the sidebar and set app zoom to 150%.
2. Click the green traffic light. Let fullscreen settle. Press ⌘− to set 140%, then press ⌃⌘F to exit.
3. Inspect the first normal-size frame after exit. The native lights should return intact and aligned with the pane grip and GPUI navigation. Instead, all three circles are cut off against the top edge. Only 10 device pixels of each 28-device-pixel circle are visible, at y=0–9. The sidebar toggle, arrows and grip are already at roughly 34 pt. The next settled capture has full circles centered at 34 pt.

The candidate showed the clipping on two runs with the zoom change and one additional run exiting at a constant 140%. The exact baseline did not show clipping on the first normal-size captures at 1160 and 1440 pt after changing zoom, with full circles at its expected 42 pt. The verified retry ran with only the candidate wrapper present. Evidence includes `candidate-fullscreen-exit-140-chrome.png`, `candidate-recheck-exit-first-header.png`, `candidate-unchanged-zoom-exit-first-header.png`, `candidate-recheck-exit-settled-header.png`, `baseline-fullscreen-exit-first-header.png` and `baseline-fullscreen-wide-exit-first-header.png`.

### Live matrix

| Check | Result | Observation and local screenshot evidence |
| --- | --- | --- |
| Collapsed split alignment, 100% and 150% | Passed | Native lights, navigation and first pane grip share the measured centerline. See the measurements above. |
| Single panes, sidebar and affected WS-PANE-01 paths | Passed | Expanded and collapsed states keep one navigation cluster. Chat Split Right and Split Down produced empty panes inline. Filling one with the Terminal entry opened an owned shell in the same checkout. Shell Split Right and Down started shells and focused the new pane. The four-shell layout retained the original marker through resize. Split Right disabled for the squeezed shell. Evidence: `candidate-expanded-active.png`, `candidate-chat-split-down.png`, `candidate-split-live-100.png`, `candidate-shell-four-panes.png`, `candidate-shell-split-size-floor.png`. |
| Tab and route transitions | Passed | Chat, shell and peer Files stayed aligned. Back returned from the mission to the shell tab and Forward reopened the mission. The mission retained its separate 44 pt header. Settings rendered with its existing layout, including the same narrow-window wrapping at 150% observed on the baseline. Evidence: `candidate-files-menu.png`, `candidate-back-to-shell.png`, `candidate-forward-to-mission.png`, `candidate-settings.png`, `candidate-settings-150.png`, `baseline-settings-narrow-150.png`. |
| Fullscreen and app zoom | Failed | Fullscreen entry succeeded. Exit clipped the native lights in the first normal-size capture. See reproduction and evidence above. |
| Disposable window drag and controls | Passed | The empty drag region moved the window by +95, +51 pt. A drag from the sidebar toggle left the window at the same position. Sidebar toggle and Back/Forward worked. Green entered fullscreen, yellow minimized a disposable window and red closed a second empty disposable window. Evidence: `window-drag.json`, `navigation-no-drag.json`, `candidate-native-minimize.png`, `candidate-native-close-before.png`, `candidate-native-close-after.png`. |
| Dirty badge, layout budget and hit target | Passed | Both live header types showed no badge in wide and narrow single and split layouts. At matched 1160 pt window width and 100% the baseline chat showed `Reply…` and a full badge. The candidate showed `Reply with QA-1860-A…` and Idle. At a matched 716 pt width and 150% the baseline shell showed a compact `1` and clicking it opened Changes. The candidate shell had no count, tooltip or Changes action at that point. The former chat badge area was also inert. The Codex fixture had no separate account chip. At the tightest 150% split the existing left-pane header crowding was visible on both builds. Evidence: `candidate-chat-wide-single-live.png`, `candidate-chat-narrow-single.png`, `candidate-shell-wide-single.png`, `candidate-shell-narrow-single.png`, `candidate-chat-former-badge-click.png`, `baseline-narrow-split-150.png`, `baseline-narrow-badge-click.png`, `candidate-compact-hover.png`, `candidate-compact-click.png`. |
| Preserved Changes entry points | Passed | Split → Files reported 1. ⇧⌘G and Split → Files → Changes each opened the navigator for the correct checkout. The diff showed `probe.txt` with one added line and the fixture marker. The empty pane launcher also retained the Files count. Evidence: `candidate-chat-split-menu-count.png`, `candidate-split-100.png`, `candidate-changes-shortcut.png`, `candidate-menu-to-changes.png`, `candidate-changes-diff.png`. |
| Other platforms and account chip configuration | Skipped | Native validation targeted macOS and the owned fixture used the configured Codex account. Cross-platform shared-header behavior and account-chip coverage are separate automated evidence. |

### Cleanup

The owned shells were closed and the three owned chats and disposable mission were archived. No active sessions remained in the fixture checkout. The mission reported zero live sessions. The single Codex trust entry for the fixture was removed and the parsed trust configuration was verified unchanged elsewhere. Both wrappers and the development daemon stopped, and the wrappers were unregistered. The settings backup is retained locally. The QA lock passed to another mission before the settings restore completed. The 140% app zoom had already returned to its entry value. Sidebar and related metadata restoration remains pending until the lock is free.

## Reviewed retry `6917fb64ba5c895b7a4fc2bf2728d20adb47c8bf`

**Passed. No remaining must-fix QA issues.** The fullscreen failure above remains the result on `ebff0aef`. The reviewed fix passed the targeted rerun on macOS 26.6.2 (25G83), arm64, with 2× backing scale. The worktree had one untracked file, this QA record. The development build came from `make run`, the temporary wrapper matched it byte for byte, and the CLI verified the development daemon endpoint. A new owned GPT-6-Luna low-effort chat returned `RETRY-1860-ACK` alongside a new owned shell. Evidence and the build hashes are local under `/private/tmp/qa1860r.g4PSTd/evidence/`.

| Targeted rerun | Result | Observation and local screenshot evidence |
| --- | --- | --- |
| Fullscreen exit at fixed 140% | Passed | In the collapsed 1440 × 900 pt two-pane window, clicking green entered fullscreen and ⌃⌘F exited. Each traffic light occupied y=54–81 device px in the first normal-size frame and the settled frame. That is the full 28-device-pixel circle with a 34 pt center. The navigation and pane grip shared that center within half a device pixel. Evidence: `retry-fixed-140-fullscreen-settled.png`, `retry-fixed-140-exit-first-header.png`, `retry-fixed-140-exit-settled-header.png`. |
| Fullscreen exit after 150% → 140% change | Passed | The same window entered fullscreen at 150%, switched to 140% via ⌘−, then exited via ⌃⌘F. The three circles were intact at y=54–81 device px in both first and settled captures. Neither exit sequence showed a jump between the measured frames. Evidence: `retry-zoom-change-fullscreen-settled.png`, `retry-zoom-change-exit-first-header.png`, `retry-zoom-change-exit-settled-header.png`. |
| Normal split alignment and real resize | Passed | The native lights, sidebar toggle, both arrows and first pane grip measured 24.5 pt at 100% and 36.5 pt at 150%. Narrowing the actual window from 1440 to 1024 pt at 140% kept the split intact and the lights on the 34 pt centerline. The resized window returned to 24.5 pt at 100%. Evidence: `retry-split-100-header.png`, `retry-split-150-header.png`, `retry-resize.json`, `retry-resized-140-header.png`, `retry-resized-100-header.png`, `chrome-measurements.txt`. |
| Minimize, restore and close | Passed | Yellow minimized the 1024 pt window and exposed the other 1440 pt window. Opening the owned chat there showed the read-only split with Focus window. That control restored the original window with both live panes and intact lights centered at 24.5 pt. Its native window number matched the resize record. Red closed a new empty 1440 pt disposable window and returned to the restored split. Evidence: `retry-minimize-previous-window.png`, `retry-minimized-chat-route.png`, `retry-restored-window.png`, `retry-restored-frame.json`, `retry-close-empty-before.png`, `retry-close-empty-after.png`. |

Dirty badge removal, Changes, and the broader route and split checks retain the results recorded on the first candidate. The retry was scoped to the native traffic light fix. The owned shell closed, the chat archived and no live sessions remained in the retry checkout. The exact owned Codex trust entry was removed. The development wrapper and daemon stopped, the wrapper was unregistered, and the QA lock was released after restoring the original 140% zoom, expanded sidebar and 256.9922 pt saved sidebar width. This completes the restoration deferred in the first attempt.
