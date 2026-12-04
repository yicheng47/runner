# #1590 lightweight projects and #1417 project picker macOS QA

## Attempt 1, 2026-12-04

**Verdict: Blocked.** The Mac was screen-locked. Native Computer Use could see the QA wrapper process but returned `cgWindowNotFound` for its window and keyboard input. The build and private development endpoint were verified. No functional check ran, and no product failure was observed.

Candidate `5611af142a0e010c3a9350c4da837b51d8bcfaf4` on `feat/1590-lightweight-projects`, clean at build start. Worktree `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1590-lightweight-projects`. macOS 26.6.2 (25G83), Apple Silicon, Runner and CLI 0.21.1 dev. Evidence root `/private/tmp/1590-projects-zMQMYC/evidence/`.

Acquired `script/qa-lock acquire --timeout 540` before `make run` with Zig 0.17.0, the worktree target, and a private HOME. The first build attempt was stopped while it was downloading toolchain dependencies. The second pointed Cargo and Rustup at their existing caches, built successfully and launched the candidate. The bare app was then stopped to launch the byte-identical QA wrapper. `candidate.txt`, `make-run-cached.log`, `local-hashes.txt` and `local-status.json` record identity, build, app/CLI hashes and the private daemon socket. No automated suite was rerun.

LaunchServices activation and the documented real-cursor move did not recover control. The bundle-ID and exact-path attempts failed before any UI input was delivered. `native-control.txt` records the errors and `CGSSessionScreenIsLocked=Yes`. `local-window-direct.png` is a macOS capture of the candidate's welcome window and establishes launch only. No check-specific screenshot could be taken.

| Check | macOS | Windows | Evidence and work remaining |
| --- | --- | --- | --- |
| WS-SIDEBAR-01 | Blocked | Skipped on this host | Reorder, pin and collapse with mixed bound and unbound projects. |
| #1590 Inline Create & Edit | Blocked | Skipped on this host | Both entry points, keyboard and IME, native Browse and path clearing, context menu, Dark and Runner Light at 220–240 px. |
| #1590 Delete Popup & Empty Delete | Blocked | | Immediate empty delete, keyboard handling, both non-empty actions, running tabs, #748 links and intact folders. |
| #1590 / #1417 Searchable Project Picker & Unbound Launcher | Blocked | Skipped on this host | Name and path filtering, focus return, retained cwd and the locked launcher fallback sequence. |
| #1590 Remote Host Parity | Blocked | | Signed-in Chrome connected to the hosted relay and its empty host-list baseline was saved as `relay-baseline.png`. The two byte-identical wrappers were prepared but neither was launched, enrolled or paired. Remote Create, Browse, Edit, path refresh and Keep in Recents remain untested. |

Stopped the owned wrapper and private daemon, confirmed `stopped: true`, and verified no private fixture process survived. Unregistered the three QA wrappers, closed the Chrome QA tab, and released the lock. The installed Runner and ordinary development daemon were preserved. There are no test projects, chats, missions, pairings, or enrollments to clean up. The candidate and its fixture files remain available for the rerun.

The Mac needs to be unlocked before live QA can proceed. PR #1591 retains `needs-live-test`.

## Attempt 2, 2026-12-04, after screen unlock

**Verdict: Failed on `5611af142a0e010c3a9350c4da837b51d8bcfaf4`.** The inline editor's Clear directory target responds to mouse and keyboard but has no visible × in either theme. The Pinyin composition check remains Blocked. The other four selected macOS rows passed. Windows remained outside this run.

### Must-fix

**QA-1590-01 — Bound path has an invisible Clear directory target.** At 225 px sidebar width in Runner Light or Dark, open a bound project's ⋯ → Edit project. The right edge of the path well is empty. Hovering the empty area shows **Clear directory**, and clicking it restores the dashed optional slot. The design and spec show a visible trailing ×. See `a2-clear-control-crop.png`, `a2-edit-clear-visible.png`, `a2-edit-cleared-click.png` and `a2-edit-bound.png`. The reviewer confirmed that `crates/runner-app/src/assets.rs:268` registers `close.svg`. GPUI skipped painting the icon because its color was set on the parent button and the SVG needed its own color.

### Candidate and checks

Reacquired the QA lock after the unlock. HEAD remained `5611af142a0e010c3a9350c4da837b51d8bcfaf4`. The only untracked file at launch was this run record. Reused the byte-identical wrappers built by `make run` during Attempt 1. `a2-status.json`, `a2-host-status.json` and `a2-client-status.json` identify the separate private development endpoints. Native Computer Use drove the wrapper windows, with the documented real-cursor helper for desktop drags and hovers. Screenshots and JSON below are relative to `/private/tmp/1590-projects-zMQMYC/evidence/`. No automated suite was rerun.

| Check | macOS | Windows | Observations and evidence |
| --- | --- | --- | --- |
| WS-SIDEBAR-01 | Passed | Skipped on this host | Dragged a bound project above unbound projects and verified collapse, pin and unpin. The reordered bound project, collapsed unbound project and pinned shell persisted through native Quit and reopen. Active showed the unbound project name for its chat and shell. `a2-reorder-after.png`, `a2-before-reopen-native.png`, `a2-after-reopen-sidebar.png`, `a2-unpin-recents.png`, `a2-projects-disabled-active.png`. |
| #1590 Inline Create & Edit | Failed | Skipped on this host | Both entry points focused the inline name. Palette New project re-enabled Projects and scrolled to the draft below 24 fixture rows. Enter saved, Tab and Space opened native folder Browse, choosing Documents populated the basename, clearing restored the optional slot, and Escape discarded a draft. In-place Edit retained expanded children. Dark and Runner Light fit at 225 px, with a missing clear icon in both. `a2-inline-dark.png`, `a2-native-browse.png`, `a2-autofill-dark.png`, `a2-inline-light.png`, `a2-unbound-edit-light.png`, `a2-palette-disabled-overflow.png` and QA-1590-01 evidence. |
| #1590 native IME composition | Blocked | | Pinyin was already enabled, but native Ctrl+Space followed by physical-key events entered plain `ni` without preedit or a candidate list. Native system input-source menus were unavailable. This left the Enter composition guard unexercised. Escape discarded the test draft. `a2-ime-preedit-attempt.png`, `a2-input-source-after.txt`. |
| #1590 Delete Popup & Empty Delete | Passed | | Empty project disappeared immediately. Escape left the project and the terminal's unsubmitted command intact. Enter invoked Keep in Recents and did not send the terminal command. A pinned shell and linked chat–mission group moved out of the project while retaining the pin, link and running state. The shell accepted a further command. Archive tabs stopped and archived a second linked group. Scratch directories and sentinel files survived. `a2-empty-menu.png`, `a2-empty-deleted.png`, `a2-keep-popup.png`, `a2-keep-escape.png`, `a2-keep-enter-result.png`, `a2-keep-shell-alive.png`, `a2-after-keep-*.json`, `a2-archive-popup.png`, `a2-archive-result.png`, `a2-after-archive-*.json`, `a2-retained-disk-files.txt`. |
| #1590 / #1417 Searchable Project Picker & Unbound Launcher | Passed | Skipped on this host | Filter field focused on open, matched case-insensitively by name and bound path, rendered No default directory, hid No project until explicitly matched, and showed zero-match feedback. Up/Down/Enter selected the expected project and Enter/Escape returned typing to the main search. Selecting an unbound project preserved the previous bound cwd. Locked plus launched shells in the private HOME and then the configured Settings directory. After Settings changed again, the role launched in its project's last tab directory despite a conflicting role cwd. The Codex fixture reached the sign-in screen and accepted no account task. `a2-picker-*.png`, `a2-home-and-pin-menu.png`, `a2-settings-terminal.png`, `a2-locked-recent-role.png`, `a2-recent-role-launched.png`, `a2-role-chat.json`, `a2-role.json`, `a2-settings-before-cleanup.json`. |
| #1590 Remote Host Parity | Passed | | Paired two isolated candidate wrappers on the same Mac through the hosted relay. The client created an unbound project inline, edited its name and bound the host scratch directory with FolderPicker. Host CLI path-only changes appeared in the at-rest menu header and hover tooltip without opening Edit. Remote Keep in Recents refiled a running shell, which confirmed its host cwd afterwards. Remote unbound plus displayed its locked project. `a2-remote-create.png`, `a2-remote-unbound-menu.png`, `a2-remote-folder-selected.png`, `a2-remote-edit-saved.png`, `a2-remote-menu-before.png`, `a2-remote-menu-after.png`, `a2-tooltip-native-bound-first.png`, `a2-tooltip-native-bound-updated.png`, `a2-remote-delete-popup.png`, `a2-remote-keep-verified.png`, `a2-remote-sessions-after-keep.json`. |

### Cleanup

Closed owned shells, archived owned chats and missions, and removed the disposable projects. The private local CLI reported zero active chats, missions and projects. The private host CLI reported zero active sessions and paired devices. Revoked the single disposable pairing, forgot the host from the client, logged out both enrollments, and verified the Chrome host and phone lists returned to baseline before closing the QA tab. Both ends used the same build on one Mac through the real relay. There was no physical two-machine or cross-platform coverage.

Quit and unregistered all three wrappers, stopped all three private daemons, restored the local fixture UI settings byte for byte from its backup, and confirmed no fixture process remained. Retained scratch evidence, the disposable role, and archive history. Installed Runner and the pre-existing ordinary development daemon remained running. Released the shared QA lock. `a2-local-*-after-cleanup.json`, `a2-host-devices-after.json`, `a2-relay-baseline-restored.png`, `a2-daemons-stopped.jsonl` and `a2-process-cleanup.txt` retain proof.

The next reviewed candidate needs a Dark and Runner Light clear-control rerun, plus native marked-text coverage if the input source can be selected. Keep `needs-live-test` for these unresolved checks and the pending Windows checks.

## Attempt 3, 2026-12-04, reviewed clear-icon fix

**Verdict: QA-1590-01 passed on `6a40652eef82f85d3eabe8fa6713b97abc43ecdb`.** The prior native IME block and pending Windows coverage still apply. The four other macOS rows retain their Attempt 2 results.

Acquired the QA lock, rebuilt from the exact commit with `ZIG=/Users/jason/.local/share/zig/0.17.0/zig make run`, and launched a fresh byte-identical wrapper against the existing disposable local development home. There was no tracked diff before the build. `a3-candidate.txt`, `a3-make-run.log`, `a3-wrapper-hashes.txt` and `a3-dev-status.json` record the candidate and separate endpoint. Used native computer control to open the same scratch project's bound inline editor in Dark and Runner Light at a persisted 225 px sidebar width.

| Scoped rerun | Result | Evidence |
| --- | --- | --- |
| Dark | Passed | The trailing × was visible before hover. Its contrast increased on hover and the Clear directory tooltip appeared. Clicking returned the path row to the dashed **Directory (optional)** and **Browse** slot. `a3-dark-native-rest.png`, `a3-dark-native-hover.png`, `a3-dark-cleared.png`. |
| Runner Light | Passed | The trailing × was visible before hover. It darkened for higher contrast on hover and showed the same tooltip. Clicking restored the dashed slot. Saving from the name field left the project name intact and persisted `cwd: null`. `a3-light-native-rest.png`, `a3-light-native-hover.png`, `a3-light-cleared.png`, `a3-cleared-project.json`. |

`a3-icon-pixel-comparison.txt` records the native screenshot comparison. It shows higher contrast in both themes. Removed the owned project and verified zero active projects and sessions. Quit and unregistered the wrapper, stopped the private daemon, restored the private settings from its backup, verified no fixture process remained, and released the QA lock. See `a3-tested-settings.json`, `a3-projects-after-cleanup.json`, `a3-sessions-after-cleanup.json`, `a3-daemon-stop.json` and `a3-process-cleanup.txt`.

There are no remaining observed macOS product defects in the selected checks. Native IME composition is still Blocked. Windows sidebar, inline editor and picker checks remain pending. PR #1591 retains `needs-live-test`.
