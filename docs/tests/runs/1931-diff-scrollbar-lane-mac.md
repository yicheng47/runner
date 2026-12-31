# #1931 — Changes diff scrollbar lane on macOS

## Candidate and setup

On 2026-12-31 the approved neon trio tested the reviewed, unpushed commit `e9f7e47b845dc1803c646e42f806bc1007ad33a1` on `fix/1931-diff-scrollbar-lane`. The worktree was clean at build and at the end of live testing, before this record. The selected portion of [WS-FILES-11](../regression/workspace.md) covers row backgrounds in tall and short diffs, wheel and thumb scrolling in tall diffs, the centered Split divider, and a representative zoom increase. The full workspace regression suite was outside this run.

The test used Runner and CLI 0.23.1 (dev) on arm64 macOS 26.6.2 (25G83) with a 2880 × 1802 native window capture. Under `script/qa-lock`, QA ran `make run` with `NO_COLOR` and inherited mission variables unset and a private development home at `/private/tmp/q1931.I5XL3n`. QA stopped the bare app it started, used `script/screenshot-app bundle` to create the native window wrapper, and relaunched the byte-identical app and CLI copies in the same private home. `build-hashes.txt` records app SHA-256 `e5949c3698dc7b03e5e1fd75180f2a8299c254b2686ff40984d4b2b42e5b372d`. The absolute private CLI's `status --json` confirmed the private `com.wycstudios.runner-dev/runnerd.sock` endpoint before UI input.

QA created a private project with the development CLI and opened its standalone Files tab through the native launcher. The Git fixture holds `tall.txt` with 160 replaced lines and `short.txt` with four replaced lines, each compared against HEAD. Native computer use selected Changes, switched layouts and themes, scrolled and dragged, and increased app zoom with ⌘=. The private settings confirmed Runner Light and `appZoom: 1.5`. Logs, the fixture, and the original window captures are under `/private/tmp/runner-qa-1931.Xkt4Gp`. Screenshot filenames below are relative to its `evidence/` directory.

## Results

| WS-FILES-11 variant | Result | Observation and screenshot evidence |
| --- | --- | --- |
| Carbon, tall Split thumb drag, 100% | Failed | Vertical thumb brightened under the pointer but stayed at the same position. The two columns retained the same leading line. Reproduced from the top, after wheel scrolling, and after raising the window. See `carbon-split-tall-before-retry.jpg`, `carbon-split-tall-drag-raised.jpg`, `carbon-split-tall-wheel.jpg` and `carbon-split-tall-drag.jpg`. |
| Runner Light, tall Split thumb drag, 100% and 150% | Failed | Neither column nor thumb moved after the drag. At 150% a track click did move both columns, from around line 50 to 94. The next thumb drag left line 94 at the top. See `light-split-tall-wheel.jpg`, `light-split-tall-drag.jpg`, `light-split-tall-150-track.jpg` and `light-split-tall-150-drag.jpg`. |
| Runner Light, tall Unified thumb drag, 100%, initial attempt | Failed | The initial drag highlighted the thumb and left old line 050 in place. See `light-unified-tall-drag.jpg`. |
| Carbon, tall Unified, 100% | Passed | The wheel moved from the top to old line 050 and a thumb drag reached new line 007. Red and green both ended at the content edge and the lane stayed neutral beside the thumb. See `carbon-unified-tall-start.jpg`, `carbon-unified-tall-wheel.jpg` and `carbon-unified-tall-drag.jpg`. |
| Runner Light, tall Unified, 100%, retry | Passed | The wheel moved from the top to old line 050. Repeating the drag along the same coordinates moved to new line 007. The right lane stayed neutral for both colors. See `light-unified-tall-wheel.jpg` and `light-unified-tall-drag-retry.jpg`. |
| Carbon and Runner Light, tall Split paint and wheel, 100% | Passed | Both columns scrolled together by about 50 lines. The center divider stayed fixed and the right column's tint ended before the rail and thumb. See `carbon-split-tall-start.jpg`, `carbon-split-tall-wheel.jpg`, `light-split-tall-start.jpg` and `light-split-tall-wheel.jpg`. |
| Carbon, short Unified and Split, 100% | Passed | No vertical thumb appeared in either layout. The right lane retained the viewer background, including beside the highlighted row. See `carbon-unified-short.jpg` and `carbon-split-short.jpg`. |
| Runner Light, short Unified and Split, 100% | Passed | The thumb was absent and the same right inset stayed clear. See `light-unified-short.jpg` and `light-split-short.jpg`. |
| Runner Light, short and tall Split paint, 150% | Passed | The neutral inset grew from about 24 to 35 physical screenshot pixels on the 2× display, consistent with 12 to 18 app pixels after rounding and JPEG edge blending. The short diff had no thumb and the tall diff kept a neutral lane during wheel scrolling and track clicks. See `light-split-short-150.jpg`, `light-split-tall-150-wheel.jpg`, `light-split-tall-150-track.jpg` and `right-lane-samples.txt`. |
| Additional platforms | Skipped | The selected live checks target macOS. |

## Open finding

Open `tall.txt` in Split, wheel-scroll until the thumb is centered over the colored rows, and drag the visible thumb up or down. Both columns and the thumb should move. In the captured native automation runs, hover styling responded while the content and thumb stayed at their previous positions. Track clicks and wheel input did move the same Split view, and Unified responded to a repeated thumb drag. The earlier commit was not tested, so this run has no baseline attribution and does not establish whether the Split drag symptom is in the application or the native automation. Split thumb dragging remains unresolved.

## Cleanup

QA closed the standalone Files tab, quit its wrapper, restored the settings backup in the private profile, stopped its private daemon, and unregistered the wrapper. Both test processes had exited before releasing the QA lock. The development CLI lists contained no sessions or missions. The scratch fixture and evidence were retained, and the shared development settings matched the pre-run copy.

## Targeted real-cursor retest

Later on 2026-12-31, QA reacquired the lock and relaunched the byte-identical wrapper for `e9f7e47b845dc1803c646e42f806bc1007ad33a1`. The QA record was the only working tree addition. The fixture and private daemon endpoint matched the first run. QA used the repository's [macOS real-cursor procedure](../full-smoke-test.md#macos-native-control-of-the-debug-executable) because the initial native automation did not reliably deliver a drag stream. QA validated the driver with its dry run, project row hover and a sidebar resize, then restored the sidebar width. See `drag-dry-run.json`, `drag-project-hover.jpg` and `drag-sidebar-resize.jpg`.

On the same `tall.txt` diff, `mac-drag` sent 34 HID drag steps straight along the center of the vertical lane, 6 points from the right rail at 100% and 9 points at 150%. The retest used native window PNGs before and after each drag and held captures in Runner Light. No drag moved the window. The 150% retest used an 18 px viewer font after the first zoom shortcut changed viewer text size, and `retest-settings-150.json` verifies the independent 150% app zoom. The earlier default-font 150% screenshots remain the reference for inset scaling.

| WS-FILES-11 variant | Result | Observation and screenshot evidence |
| --- | --- | --- |
| Carbon, tall Split thumb drag, 100% | Passed | The thumb followed a downward drag and both columns moved together from line 1 to about 66. The lane stayed clear and the divider stayed centered. See `retest-carbon-split-before.png` and `retest-carbon-split-after.png`. |
| Runner Light, tall Split thumb drag, 100% | Passed | The thumb followed an upward drag through the held capture and both columns moved from about line 66 to 11. The track stayed neutral and the divider stayed centered. See `retest-light-split-before.png`, `retest-light-split-held.png` and `retest-light-split-after.png`. |
| Runner Light, tall Split thumb drag, 150% | Passed | The thumb followed a downward drag and both columns moved from about line 8 to 83, with a neutral lane and the divider in the same position. See `retest-light-split-150-before.png`, `retest-light-split-150-held.png` and `retest-light-split-150-after.png`. |
| Runner Light, tall Unified thumb drag, 100% | Passed | The thumb followed an upward drag from new line 21 through the held capture to old line 50. The lane stayed neutral across the color change. See `retest-light-unified-before.png`, `retest-light-unified-held.png` and `retest-light-unified-after.png`. |

The stalled drags from the first run remain recorded above. The real-cursor retest verified the required drag behavior on the same candidate. All selected macOS checks passed across the two runs, and there are no remaining must-fix QA issues.

QA closed the test tab and quit the wrapper, restored the private pre-retest settings, stopped the private daemon, and unregistered the wrapper. The private CLI again listed zero sessions and missions. Both QA processes exited before the lock was released.
