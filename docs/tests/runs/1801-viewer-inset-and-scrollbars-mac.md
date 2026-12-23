# #1801 file viewer inset and scrollbars — macOS live QA

## 2026-12-22 — Setup blocked on the shared QA lock

The reviewed candidate was `bc9f8e769b33ab1e90a15c99c60680837fcc971d` on `feat/1801-viewer-inset-and-scrollbars`. The worktree at `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1801-viewer-inset-and-scrollbars` was clean at the start. The environment was macOS 26.6.2 (25G83), arm64, with Rust and Cargo version details in `/private/tmp/runner-qa-1801.l9dPJW/evidence/candidate.txt`.

Three requests using `script/qa-lock acquire --timeout 540` timed out. Runner Android mission #25 (`01MAF26WDHXCTE84A1XKT84AHF`, handle `qa`, lock holder PID 32004) held the development app lock while waiting for the user's pairing step. The candidate was never launched. There are no screenshots for these blocked cases.

| Check | Result | Scope |
| --- | --- | --- |
| 1. Code right inset and overflow combinations | Blocked | Both themes, all four combinations of overflowing axes. |
| 2. Scrollbar states and interaction | Blocked | Both themes, rest and hover, direct click and drag at the rim, wheel over the lanes, and hover reset after switching tabs. |
| 3. Diff geometry and rounded corners | Blocked | Both themes, Unified and Split, horizontal overflow and fit, row tints and the Mark viewed footer. |
| 4. Zoom and shared-scrollbar regressions | Blocked | 150% app zoom and independent viewer font changes, sidebar/select/terminal branches of WS-SCROLL-01, and Markdown and image bottom corners. |

During this attempt, QA only prepared the fixture and evidence directory at `/private/tmp/runner-qa-1801.l9dPJW/`. All required live checks were unresolved when the lock attempts timed out.

## 2026-12-22 — Live run on bc9f8e76

**Failed.** Newly opened overflowing Code and Unified Diff tabs can omit their resting scrollbar thumbs until a later pointer event. The other selected visual and interaction checks below passed on the tested candidate.

The fourth lock acquisition succeeded and the previous QA wrapper had exited. `make run` built and launched the reviewed SHA with the mission environment and `NO_COLOR` unset. The initial lock-blocker record was the only dirty file. Runner and CLI reported `0.22.2` in the development namespace with endpoint `com.wycstudios.runner-dev/runnerd.sock`. The app and CLI in the native QA wrapper matched the worktree binaries byte for byte. See `candidate.txt`, `make-run-status.json`, `wrapper-status.json`, and `binary-hashes.txt`.

The fixture was a standalone shell in a disposable Git repository. No model or account was needed. The run used Runner dark and Runner Light at 100% zoom and repeated the Code geometry and interaction checks at 150%. Native input and screenshots came from Computer Use. Pointer-only moves and drags at the card rim and on scrollbars used the project's mac-drag tool. A fresh Computer Use session recovered from command limits during the diff checks.

### Must-fix finding

On dark at 100%, open a Code tab, then physically click a previously unopened `tiny-wide.txt` in Files. It has four long lines and requires horizontal scrolling only. Keep the pointer stationary in the tree after the text paints. The bottom lane remains blank. Move a few pixels within the same tree row and the quiet thumb appears, while the pointer is still outside the viewer. See `dark-100-fresh-native-tiny-wide-stationary.jpg` and `dark-100-fresh-native-tiny-wide-after-pointer.jpg`.

The same behavior occurs in Unified Diff. Open an unopened untracked file with wide lines from Changes and leave the pointer parked. The dark 240-line diff lacked both thumbs, and the light four-line diff lacked its horizontal thumb. Moving to the terminal revealed the quiet thumbs. See `dark-100-fresh-native-diff-stationary.jpg`, `dark-100-fresh-native-diff-terminal-pointer.jpg`, `light-100-fresh-native-diff-stationary.jpg`, and `light-100-fresh-native-diff-after-pointer.jpg`. A separate fresh light Code open showed both thumbs immediately. Expect the quiet thumb on each overflowing axis once the content is visible, without another input event.

### Selected checks

Screenshot names are relative to `/private/tmp/runner-qa-1801.l9dPJW/evidence/`.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| 1. Code right inset and overflow geometry | Passed | Short-wide, tall-narrow, tall-wide, and fitting fixtures exercised in both themes. The wide text clipped inside the rim, and fitting axes had no bars. After appending 30 lines to the same 22-line wide file, its first line retained the same text cutoff while the vertical bar appeared. `dark-100-inset-before-vertical-overflow.jpg`, `dark-100-inset-after-vertical-overflow.jpg`, `dark-100-native-tall-wide-first-rest.jpg`, and `light-100-{short-wide-initial,small,tall-narrow,tall-wide}.jpg`. Initial scrollbar paint is tracked separately in check 2. |
| 2. Always-visible scrollbar states and input | Failed | First-load visibility failed as described above. After the thumbs were visible, both themes showed the quiet resting thumb, stronger body-hover contrast, a wider track-hover thumb, and the inset rail. Dragging within two logical pixels of the bottom rim reached the first and final columns without selecting text. Vertical drag reached line 240. Vertical wheel input over the right track and over the bottom lane scrolled the tall file. Ctrl+Tab away and back with the pointer outside restored the quiet appearance without rail tint. `{dark,light}-100-short-wide-{rest,body-hover,track-hover,bottom-drag}.jpg`, `{dark,light}-100-vertical-{drag,wheel}.jpg`, `dark-100-bottom-lane-vertical-wheel.jpg`, `light-100-bottom-lane-wheel.jpg`, and `{dark,light}-100-tab-{away,return}.jpg`. |
| 3. Unified and Split Diff geometry | Passed | In both themes, row tints reached the outer rim and the text clipped inside it. Split kept the divider centered and left a clear gap before it. Wide diffs kept the footer clear of the bottom rail and rounded corners. Fitting diffs showed bottom clearance without a horizontal bar. Clicking the wide Split footer marked the file viewed in the Changes list. `{dark,light}-100-{unified,split}-{wide,narrow}-footer.jpg` and `light-100-split-marked.jpg`. Initial scrollbar paint on newly opened diffs failed as described in check 2. |
| 4. Zoom and viewer font size | Passed | At 150%, all four overflow combinations were exercised in both themes, with the four-line wide fixture for the horizontal-only case. The inset and bottom geometry scaled. Full-resolution screenshots show a 10-to-14 Retina-pixel thickness change from rest to track hover at 100%, and approximately 16-to-22 at 150% after rasterization. Both axes dragged at 150%. A viewer-focused Cmd+= increased the text size from 16 to 17 while the app stayed at 150% and the thumb thickness stayed fixed. Cmd+− reversed the viewer font change. `light-150-general.jpg`, `{dark,light}-150-{small,tall-narrow,tall-wide,vertical-drag,viewer-font-increased}.jpg`, and `{dark,light}-150-tiny-wide-{rest,body-hover,track-hover,bottom-drag}.jpg`. |
| 4. WS-SCROLL-01 sidebar, select, and terminal | Passed | Sidebar hover and scrolling revealed its App thumb, and dragging it moved the list. The open terminal-font select revealed its scrollbar during scrolling and was dismissed with the selected font intact. The terminal's separate scrollbar dragged between early and late lines of 350 lines of output in both themes. `{dark,light}-100-sidebar-scrolled.jpg`, `dark-100-sidebar-drag-after-leave.jpg`, `light-100-sidebar-drag.jpg`, `{dark,light}-100-select-{open,scrolled}.jpg`, and `{dark,light}-100-terminal-drag.jpg`. This is the selected sidebar, select, and terminal subset of WS-SCROLL-01. |
| 4. Rendered Markdown and Image corner sanity | Passed | Rendered Markdown scrolled through the document with the App scrollbar, and the bottom viewport corners stayed clear. The PNG retained its bottom clearance under zoom in both themes. The dark SVG rendered with clear corners. `{dark,light}-100-markdown-{rest,bottom}.jpg`, `{dark,light}-100-image-zoom.jpg`, and `dark-100-svg.jpg`. |

The tool's sideways wheel gesture did not establish a separate lateral-wheel result. Wheel routing on both lanes was verified with vertical wheel input on the both-axis fixture. The live failure remains open and requires another reviewed candidate.

### Cleanup

Stopped the only QA-created terminal `01MAF635C8CRYEDPM4ES4QT3BC` and verified zero live development sessions, matching the pre-run count. Quit and unregistered the QA wrapper, stopped the development daemon started for the candidate, restored the backed-up development settings byte for byte, verified the QA processes had exited, and released the shared lock. The fixture, build logs, screenshots, and wrapper were retained for reproducing the failure. See `fixture-stop.json`, `live-after-stop.json`, `daemon-stop.json`, `settings-restore.txt`, and `remaining-qa-processes.txt`.

## 2026-12-23 local time — Targeted rerun on e4dccd9f

**Passed. No remaining must-fix QA issues.** The clean-reviewed candidate was `e4dccd9f1deaef71a2b8ee1a68b83da4bb501fc5`. The first-run QA record was the only worktree change. The rerun covered the first-load failure and Split Diff, which uses the same changed paint path. The other selected checks had passed in the first run.

Acquired the shared QA lock and built and launched with `make run` on the same macOS 26.6.2 arm64 host. Verified the copied app and CLI binaries against the build and checked the development socket. See `candidate.txt`, `binary-hashes.txt`, and `wrapper-status.json` in `/private/tmp/runner-qa-1801.l9dPJW/e4dccd9f.DORIXq/evidence/`.

Used distinct unopened plain-text files for each check in Runner dark and Runner Light at 100% app zoom. The four-line files overflowed horizontally only and the 240-line files overflowed on both axes. For every case, a physical click opened the file and the first native screenshot was captured with the pointer parked in the rail, before any further input.

| Check | Result | Observation and screenshot evidence |
| --- | --- | --- |
| Fresh Code from Files | Passed in both themes | The first captured content frame included a quiet horizontal thumb, with no vertical scrollbar. `dark-code-stationary.jpg` and `light-code-stationary.jpg`. |
| Fresh Unified Diff from Changes, horizontal only | Passed in both themes | The first captured frame of the new diff showed the quiet horizontal thumb, with no vertical scrollbar. `dark-unified-horizontal-stationary.jpg` and `light-unified-horizontal-stationary.jpg`. |
| Fresh Unified Diff from Changes, both axes | Passed in both themes | The quiet horizontal and vertical thumbs were visible while the pointer remained in Changes. `dark-unified-both-stationary.jpg` and `light-unified-both-stationary.jpg`. |
| Fresh Split Diff from Changes, both axes | Passed in both themes | Split was selected on an existing diff first. Each newly opened Split Diff showed both quiet thumbs while the pointer remained in Changes. `dark-split-both-stationary.jpg` and `light-split-both-stationary.jpg`. |

The horizontal thumb measured 10 Retina pixels, or 5 logical pixels, in all eight captures. The vertical lane showed thumb contrast only in the four both-axis captures. Measurements are in `thumb-measurements.txt`. No required macOS live checks remain unresolved. The previous limit on independently exercising a sideways wheel gesture still applies.

Stopped the rerun terminal `01MAF7RX2J969XBKH03S34KD9Z` and verified the pre-run live-session count of zero. Quit and unregistered the QA bundle, stopped the development daemon, restored the original settings byte for byte, and released the shared lock. The fixture, wrapper, logs, and screenshots remain in the rerun evidence directory.
