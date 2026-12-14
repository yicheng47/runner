# #1713 spinner reduced-motion live QA

## 2026-12-14 — `56ee9a0d`

Tested the clean local candidate `56ee9a0d477e638839fe984cbc3c0cdb76c30e7a` on `fix/1713-spinner-reduce-motion`, based on `9e8ff2bb`. macOS 26.6.2 (25G83), arm64, Runner 0.21.4 dev, CLI 0.21.4, and pi 1.6.0 with `deepseek/deepseek-flash` at low effort. The run held the shared QA lock and built with `env -u NO_COLOR make run` in the named worktree with its own Cargo target directory. Native computer use targeted a temporary app wrapper whose app and CLI binaries were byte-identical to the build. The development CLI confirmed the `com.wycstudios.runner-dev/runnerd.sock` endpoint. A read-only `NSWorkspace.accessibilityDisplayShouldReduceMotion` query reported `false`.

Evidence and fixture files are in the [local scratch run](/private/tmp/runner-1713-qa.m8uZGD). Screenshot and log names below are relative to its `evidence/` directory.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| macOS Working indicators, focused | Passed | The sidebar and pane-header arcs showed distinct rotation poses during a bounded `sleep 45` tool call. The command emitted no output, while pi displayed its own elapsed-time and Working UI. The tool completed, pi replied `QA1713-OK`, Runner reported Idle, the pane showed its Idle symbol, and the sidebar arc cleared. See `working-focused-{sidebar,header}-strip.png`, `pi-working.json` and `pi-idle-after.png`. |
| macOS Working indicators, adjacent pane focused | Passed | A second bounded quiet turn ran in the visible top pane while the bottom pane's launcher search had focus. Both arcs visibly rotated across five captures spaced 220–221 ms apart. The turn returned to Idle and both Working indicators cleared. See `unfocused-{sidebar,header}-strip.png`, `unfocused-pose-focus.png`, `unfocused-timing.json` and `unfocused-idle.jpg`. |
| macOS Working indicators, Runner window inactive | Blocked | Both arcs changed after targeting Calculator, but the captured Runner title bar still showed active traffic lights. The screenshots did not establish that Runner had lost OS focus. No screen recording was made. See `working-background-{sidebar,header}-strip.png` and `working-background-last.small.png`. |
| `WS-PANE-10`, normal-motion split/close settle | Passed | Split right and split down each focused the new empty pane. Closing it returned focus and the original size to the owned pi pane with no residual card. Captures bracketed the transitions. The exact 250 ms duration and intermediate animation frames were not resolved by the screenshot cadence. See `pane-split-settled.jpg`, `pane-close-settled.jpg`, `pane-split-down-settled.jpg` and `pane-vertical-close-settled.jpg`. |
| Files animated GIF, normal motion | Passed | The `qa-1713-motion.gif` preview changed red → blue → red during one open preview with no additional input. See `gif-open.jpg`, `gif-frame-strip.png` and `gif-timing.json`. |
| macOS native Reduce Motion enabled | Skipped | The run left the host-wide accessibility setting alone. Spinner rotation, split/close snapping and frame-0 GIF/WebP stillness with native Reduce Motion enabled remain unverified live. |
| Windows 10/11 native client-area animations off/on | Blocked | No Windows host was available in this run. `SPI_GETCLIENTAREAANIMATION` off/on with refocus and its spinner, pane and image behavior remain unverified. |
| Linux native portal/GTK preference | Blocked | No Linux GUI was available in this run. Portal and GTK behavior and the associated spinner, pane and image checks remain unverified. |

No must-fix failures were observed in the checks that ran. The inactive macOS window, host Reduce Motion, Windows and Linux gaps remain open. Keep `needs-live-test` on the PR.

## Cleanup

Stopped and archived the only owned chat, `01M9TCM3HK1VGZZ2NR928QHQAE`, and verified it was stopped, archived and absent from Recents. Closed the QA preview and panes, returned to the initial Settings route, quit and unregistered the QA wrapper, and released the lock. The development daemon had been running before the test. It remained running at cleanup to preserve the unrelated live development shell. The test did not change host or development settings. Screenshots, the fixture and the owned conversation history were retained.
