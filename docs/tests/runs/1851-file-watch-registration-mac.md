# #1851 Phase 1B — macOS file-watch registration QA

## 2026-12-26 — Selected macOS checks passed

Tested local, reviewed candidate `1300ddc6c76561efe2c2d7b5a8727e21b4c021e9` on `fix/1851-file-watch-registration` in the mission worktree. The source tree `f8306b27d9ccab1ce3e467d23ea6ffdd2ac7bf5c` under `crates/` was clean before the build and after testing. The QA handoff is Runner message `01MAS0G4JNMJZEEZC8DATBM0A4`.

The host ran macOS 26.6.2 (25G83), arm64, Apple Git 2.54.0 and Rust 1.100.1. Under `script/qa-lock`, `make run` built Runner 0.22.3 (dev). Native computer use drove the temporary `Runner QA 1851.app` at its full path, after the bare executable exited. The copied app matched `target/debug/Runner` byte for byte (SHA-256 `4b7e4d80569e0eb3d96d9b7a75038d597f9bf59cc6b4035c995011cec6fbf675`). The copied sidecar, development CLI and running daemon matched `target/debug/runner-agent-cli` (SHA-256 `927333fbf60af377d3d2787e1bcd39db1abfae1363a5773d08dbb897dcc6bb7c`). The absolute development CLI reported 0.22.3, outside-mission mode and the private `/private/tmp/q1851.i9w702/Library/Application Support/com.wycstudios.runner-dev/runnerd.sock` endpoint.

The run used two owned shell sessions and a single disposable Git checkout. The bounded editor ran from an owned Runner shell using Claude Code CLI 2.1.353 at low effort with only Read, Edit and Write enabled and per-invocation `acceptEdits`. The configured runtime reported `deepseek-flash` in the fixture transcript after the command requested `haiku`. The first invocation hit its $0.15 budget cap before changing either path. A $0.50 capped retry edited exactly the two requested paths. No authentication or global agent settings changed. Evidence filenames below are relative to `/private/tmp/q1851.i9w702/evidence/`.

| Case | Platform and variant | Result | Observation and evidence |
| --- | --- | --- | --- |
| WS-FILES-02 | macOS, Files tree and unified viewer | Passed | With the folder expanded and scrolled to row 11, the open and selected `row-21.txt` updated to `QA1851_CODE_AGENT_EDIT`, its row gained M, and the new `row-21a-added.txt` row gained U. The selected row and scroll position held. Unlinking the owned open file left the last text dimmed under the deleted banner with a red D and **Close tab**. A subsequent edit to a different open file reached the viewer with the tree hidden. No refresh command was used. `05-files-before-agent-edit.jpg`, `08-files-agent-edit-live.jpg`–`11-files-tree-hidden-live-edit.jpg`. |
| Shared checkout watch release | macOS, two native windows | Passed | An independent standalone Files view and a peer Files pane showed `QA1851_BOTH_WINDOWS_EDIT` after the same edit. Closed the standalone Files view and its window. A second edit changed the survivor's open text to `QA1851_SURVIVOR_EDIT`, and a new `survivor-added.txt` row appeared without a refresh. `15-window-b-before-shared-edit.jpg`–`20-survivor-live-after-close.jpg`. |
| WS-CHANGES-05 | macOS, cross-window Viewed | Passed | Marking `two-window.txt` in the second window checked the row and showed one viewed in the first. Clearing the row in the first cleared the indicator and count in the second. `22-window-b-changes-unmarked.jpg`–`26-window-b-received-clear.jpg`. |
| WS-CHANGES-05 | macOS, daemon reconnect and relaunch | Passed | Left one Viewed mark and stopped the isolated daemon with the Changes pane open. The app reconnected to replacement PID 97606 after PID 94289 exited. The mark cleared and a subsequent edit updated the pinned diff and added the newly modified `restart.txt` row. Marked again, quit the app, stopped the daemon and relaunched the identical wrapper against PID 98038. All marks were clear. A fresh edit updated the open diff to `QA1851_RELAUNCHED_LIVE_EDIT` and added `relaunch-added.txt` to Changes without a refresh. `27-viewed-before-daemon-restart.jpg`–`33-relaunched-live-diff-and-list.jpg`, `daemon-pre-restart.json`, `daemon-replacement.json`, `daemon-after-full-relaunch.json`. |
| WS-FILES-02 | macOS, remembered-folder/worktree deletion and large build churn | Skipped | These variants were outside the selected watch registration checks. |
| Selected Windows variants | Windows native | Blocked | No native Windows host was included in this macOS handoff. |
| Linux platform coverage | Linux native | Skipped | No native Linux run was assigned. |

The live two-window case exercised release of a successful sibling registration. The coder's controlled regression covers the failure before registration and the last count; QA did not inject failures into the running app or rerun the automated suite.

## Cleanup

Closed shell B `01MAS0RY8JFWVHWNEPPM45F8N4` in the app and confirmed its ephemeral row disappeared. Stopped shell A `01MAS0P9V5XZRM0FEC78MFC1K3` and confirmed the private CLI listed zero sessions. No persistent Runner chat or mission was created. Closed the remaining owned view, quit the wrapper, stopped its private daemon, verified the process and socket exited, restored private UI settings byte for byte, unregistered the wrapper and released the QA lock. Scratch fixtures, the agent transcript and evidence were preserved.

**NO REMAINING MUST-FIX QA ISSUES** on the selected macOS checks. Native Windows coverage remains open. Keep `needs-live-test` while required native checks remain outstanding.
