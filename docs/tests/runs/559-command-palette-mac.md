# #559 Pill-scoped command palette live QA

## 2026-12-02 macOS · `1dd24cd0`

**Verdict: Failed.** Four of the five required checks passed. The Search, Switch theme, and Settings capsules rendered a blank space where the close `×` should appear. The Search close hit area remained clickable.

### Candidate and method

- Tested Runner branch `feat/559-command-palette` at reviewed commit `1dd24cd00725d6b9a6ee065127c790eb63381f19`, based on `8a5f62ca62167210e1d41050c376efd0bae5f6e4`, in `.worktrees/feat-559-command-palette`. The worktree was clean at build time, with empty diff SHA-256 `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`.
- macOS 26.6.2 (25G83), arm64, 2× Retina capture. Cargo and Rust 1.98.1, Zig 0.17.1, Runner and candidate CLI 0.21.0 (dev app). Two local `/bin/zsh` panes exercised the split path from WS-PANE-01 and WS-PANE-02. The five #559 live checks did not need an agent runtime, account, or relay.
- Built with `make run` under the shared QA lock and the mission's development-app authorization. The standard development daemon was already running, so the build started with a disposable home under `/private/tmp/q559.ZN8K7b`. The wrapper and candidate CLI used that same development namespace with coordination identity and `NO_COLOR` removed. The candidate CLI reported the private `com.wycstudios.runner-dev/runnerd.sock`, version 0.21.0 (dev), and no sessions before setup.
- Drove `/private/tmp/q559.ZN8K7b/Runner 559 QA.app` through native computer use. Opened an owned Terminal from the launcher and printed `QA559_BASELINE` to confirm control. The wrapper executable matched `target/debug/Runner` at SHA-256 `6cfc78264d79f15af2554cd0dc116bb5350e0c8a821b99f469a98a7c23a666c2`. The worktree CLI, wrapper CLI, private development CLI, and daemon matched at SHA-256 `255999c8fe1af3ac2117e60eb4d3406c15ee4fe75fe06a6684356cd77a399706`.

### Result matrix

Evidence is in `/private/tmp/q559.ZN8K7b/evidence`. Screenshot names below refer to the native window captures there.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| 1. Dark and Light sidebar and Root glyph | Passed | The prompt chevron inside the magnifier was visible and aligned beside the Active filter and visible at the start of the Root field in both themes. The sidebar tooltip read `Command palette (⌘K)`. Rebinding it to ⇧⌘K updated the tooltip and the Search row's shortcut immediately, and the rebound key opened Search. See `01-dark-sidebar-tooltip.jpg`, `01-light-sidebar-tooltip.jpg`, `01-dark-root.jpg`, `01-light-root.jpg`, `01-rebound-sidebar-tooltip.jpg`, `01-rebound-root-search-row.jpg`, and `01-rebound-opens-search.jpg`. |
| 2. Entry, pill popping, dismissal, and focus | Failed | ⌘K and the sidebar button opened Search. One Escape dismissed each and terminal markers entered immediately in the previous pane without clicking it again. ⇧⌘P opened Root. Empty Backspace popped Search to Root, and two Escapes stepped out of nested Search and dismissed Root. Clicking the blank trailing area of Search also popped to Root. The close glyph was invisible. See `02-keyboard-escape-focus.jpg`, `02-sidebar-escape-focus.jpg`, `02-nested-escape-root.jpg`, `02-nested-second-escape.jpg`, `02-pill-close-click.jpg`, and the close-glyph detail images below. |
| 3. Places-only Search and empty hint | Passed | `zoom` in Search displayed `No places match "zoom"` and the empty-input Backspace hint. Clearing the filter and pressing Backspace opened Root. Filtering for `zoom` there showed Zoom in, Zoom out, and Reset zoom. See `03-places-only-empty.jpg`, `03-backspace-root.jpg`, and `03-root-zoom-results.jpg`. |
| 4. Preview, reversion, persistence, and Settings jump | Passed | Arrow keys previewed Catppuccin Mocha and Runner Light in the app and terminal. Escape and empty Backspace restored the saved Dark theme and Root. Enter applied Runner Light, and `ui-settings.json` recorded Light mode and Runner Light. In a second window, Solarized Dark previewed, then native Close returned the surviving window to saved Runner Light. The Settings pill filtered to Updates and opened that page directly. See `04-dark-live-preview.jpg`, `04-light-live-preview.jpg`, `04-escape-revert-dark-root.jpg`, `04-backspace-revert-dark-root.jpg`, `04-enter-applies-runner-light.jpg`, `04-saved-light-settings.json`, `04-second-window-dark-preview.jpg`, `04-surviving-window-saved-light.jpg`, and `04-settings-updates-open.jpg`. |
| 5. Font, zoom, and scoped dispatch from an owned split | Passed | Previous chat pane was absent in a single pane and appeared under Split Tab after Split pane right. Selecting it in the right-hand terminal moved keyboard focus to the left terminal, which printed the marker without a click. Increasing terminal font size visibly resized terminal text and showed 14 px in Terminal settings. Zoom in resized the workspace and showed 110%. Both values survived a wrapper quit and relaunch. The palette's Reset commands restored 13 px and 100%, which the UI and persisted settings confirmed. See `05-single-pane-previous-hidden.jpg`, `05-split-right.jpg`, `05-split-previous-visible.jpg`, `05-previous-palette-left-focus.jpg`, `05-font-14-split.jpg`, `05-zoom-in-split.jpg`, `05-relaunch-font-14.jpg`, `05-relaunch-zoom-110.jpg`, `05-terminal-settings-font-13.jpg`, `05-reset-zoom-100.jpg`, and `05-restored-settings.json`. |
| Windows and Linux native Ctrl+Shift+P | Skipped | The authorized live matrix ran on macOS. No native Windows or Linux result was collected. |

### Finding

**The capsule close glyph is invisible.** On this candidate in Runner Dark, press ⌘K from a terminal and inspect the trailing end of the Search capsule. The design requires an 11 px `×` after the label. The trailing space is blank. On the recorded 2880×1802 capture, clicking the blank area at about (1000, 309) pops to Root. Runner Light reproduces the same blank area. The Switch theme and Settings capsules also show it. Compare `02-keyboard-search-dark-detail.png`, `02-light-search-close-glyph-detail.png`, `04-second-window-dark-preview-detail.png`, and `04-settings-pill-detail.png` with `02-pill-close-click.jpg`. A fixed candidate needs a native visibility and click retest in Dark and Light, plus the affected pill transitions and theme-preview revert through the shared close control.

### Cleanup

Restored Auto appearance, 13 px terminal font, 100% app zoom, and the default shortcut in the private namespace. The two local shells were closed through their pane controls, which is Runner's terminal cleanup path, and Recents and the candidate CLI session list returned to empty. Quit the wrapper, stopped its private daemon, unregistered the wrapper, verified no owned app, daemon, or shell remained, and released the QA lock. The existing development and installed processes remained running. The private fixture, build logs, and evidence were retained. No agent chats, missions, roles, or crews were created.

## 2026-12-02 macOS retry · `12ada812`

**Verdict — Passed.** The close glyph failure from the first run is resolved. All three affected checks passed on the reviewed retry. The earlier matrix supplies evidence for the unaffected macOS checks. Native Windows and Linux live coverage remains skipped.

### Candidate and method

- Reviewed Runner commit `12ada812f0a422966f57b7009be59a431db002b7` on `feat/559-command-palette`, base `8a5f62ca62167210e1d41050c376efd0bae5f6e4`. The tracked diff was empty (SHA-256 `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`). The only untracked file before building was the first run of this QA report (SHA-256 `83a05ad3f1f2364390eb2bd625d00f6855ff3d0592804ddb11d27e0cdbf3a88d`), outside the build inputs. The reviewed delta touches the shared close control's rendering and its test.
- Used the same macOS 26.6.2 (25G83) arm64 host, Cargo and Rust 1.98.1, Zig 0.17.1, and private development namespace. Under the shared QA lock, ran `make run` and launched the matching retry wrapper, `/private/tmp/q559.ZN8K7b/retry-12ada812/Runner 559 Retry.app`. Both app binaries matched at SHA-256 `eb3858947e1507d6ae171a0bb6f69c32f1b6ce7e42a0e0c64e7ed895d6d8d1cd`. The built CLI, bundled copy, private CLI and daemon matched at `255999c8fe1af3ac2117e60eb4d3406c15ee4fe75fe06a6684356cd77a399706`. The candidate CLI reported Runner 0.21.0 (dev) and the private `com.wycstudios.runner-dev/runnerd.sock`. Native New Tab and Escape returned to Roles, which served as the workspace for this retry.

### Retry matrix

Evidence is in `/private/tmp/q559.ZN8K7b/retry-12ada812/evidence`.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| Resting close glyph in both appearances | Passed | The trailing `×` was visible with the pointer outside the capsule in Search, Settings, and Switch theme in Runner Dark and Runner Light. See `01-dark-search-resting.jpg`, `01-dark-settings-resting.jpg`, `01-dark-theme-settled-resting.jpg`, `01-light-search-resting.jpg`, `01-light-settings-resting.jpg`, and `01-light-theme-settled-resting.jpg`. |
| Click transitions and Root input | Passed | Clicking the visible `×` in each of the three scopes returned to Root. The field accepted `zoom` or `settings` and immediately filtered Root commands without an extra input click. This worked in Dark and Light. One Escape from direct Search dismissed, and empty Backspace from direct Search returned to Root. See `02-dark-search-click-root-typing.jpg`, `02-dark-settings-retry-root-typing.jpg`, `02-dark-theme-click-root-typing.jpg`, `02-light-search-click-root-typing.jpg`, `02-light-settings-click-root-typing.jpg`, `02-light-theme-click-root-typing.jpg`, `02-direct-search-escape.jpg`, and `02-direct-search-backspace.jpg`. |
| Click to revert a live theme preview | Passed | Arrow movement previewed Runner Light over saved Runner Dark, then Runner Dark over saved Runner Light in the reverse test. Clicking `×` returned to Root and repainted the workspace in its saved appearance each time. The theme keys in `ui-settings.json` matched the saved settings during and after the previews. See `03-dark-previews-light.jpg`, `03-dark-restored-to-root.jpg`, `03-light-previews-dark.jpg`, `03-light-restored-to-root.jpg`, and the corresponding `03-settings-*.json` evidence. |

The native window lost focus during some early input attempts. Reacquiring the window and separating the actions produced the recorded results. The original missing-glyph captures and failure verdict are retained above.

### Cleanup

Restored Auto mode with the original Runner Dark and Runner Light selections and verified the saved theme fields matched the baseline. The CLI reported zero sessions before and after. The retry created no sessions, roles, or crews. Quit and unregistered the retry wrapper, stopped its private daemon, verified no owned processes remained, and released the QA lock. The existing installed and development processes remained running.
