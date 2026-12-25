# #1838 — Windows Changes refresh after base deletion

## 2026-12-25 — Targeted native Windows QA passed

The clean-reviewed candidate was `e11f3155bb5192540c464052339e7183e5333df1` on `fix/1838-windows-base-delete-refresh`, in `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1838-windows-base-delete-refresh`. The worktree was clean before the build. QA acquired the shared lock and launched `.\make.cmd run` from that worktree using its own Cargo target. The host ran Windows 11 Pro x64 build 26300 on NTFS, PowerShell 7.7.1, Git for Windows 2.55.0.windows.3, and Rust/Cargo 1.100.1. The absolute development CLI reported 0.22.3, app version 0.22.3 (dev), and `\\.\pipe\com.wycstudios.runnerd-dev` outside the mission environment.

The `Runner.exe` SHA-256 was `a836a682f0881be0ae62b2b76ee4fe4daa0b64317e6680594d70db56bd45839e`. The built CLI, development CLI, and running development daemon shared SHA-256 `b359e8a2d26b67b753dafc4ca543d8947ebf582a13cc4cf9b335c27ef969a291`. The fixture repository had local `main`, a feature branch two commits ahead, two independent local bases and one remote-tracking base at the first commit, and two CRLF worktree edits. The remote was configured locally under `qa-remote`, and its ref was created and deleted locally. One QA-owned development project and shell supplied the native Changes workspace.

### Selected checks

| Check | Result | Observation and screenshot |
| --- | --- | --- |
| WS-CHANGES-10 · Local base selection and manual Auto | Pass | Selecting `qa-local-one` narrowed the commit list and All changes from two to one. Manually selecting Auto restored `Auto · main`, both commits, and both branch files. `03-local-base-narrowed.jpeg`, `04-auto-manual-restored.jpeg`. |
| WS-CHANGES-10 · First local deletion | Pass | With `qa-local-one` selected and Changes open, `git branch -d qa-local-one` restored `Auto · main`, both commits, and the amber missing-base notice. One metadata-only status and one snapshot. `05-local-one-fallback.jpeg`. |
| WS-CHANGES-10 · Second local deletion | Pass | Deleting the independently selected `qa-local-two` with `git branch -d qa-local-two` had the same UI result and one status and snapshot. `06-local-two-selected.jpeg`, `07-local-two-fallback.jpeg`. This clears the two-attempt reproduction from the [#1631 C3 run](1631-side-panel-git-refreshes-win.md#finding--duplicate-snapshot-after-deleting-the-selected-base-on-windows). |
| WS-CHANGES-10 · Remote-tracking deletion | Pass | Selecting `qa-remote/base` narrowed All changes. Running `git update-ref -d refs/remotes/qa-remote/base` restored Auto and the same missing-base notice with one status and snapshot. `08-remote-base-selected.jpeg`, `09-remote-base-fallback.jpeg`. |
| WS-CHANGES-09 · Same-HEAD branch switch | Pass | `git switch -c qa-same-head` updated the Changes branch with identical HEAD, one metadata-only status, and one snapshot. `10-same-head-branch.jpeg` and `fixture-verification.jsonl`. |
| WS-CHANGES-13 · Open and save | Pass | Opening Changes displayed two commits and two edited files at +2/−2. Saving the selected preview file updated its diff to +2/−2 and the list to +3/−3 with one watcher status command, one snapshot, and one single-file preview refresh. The save emitted `files/changed`, with no additional status event because the file was already modified. `01-changes-open.jpeg`, `11-preview-before-save.jpeg`, `12-preview-after-save.jpeg`. |
| WS-CHANGES-04 · Viewed carry-over | Pass | Committing the Viewed file refreshed the snapshot once and lowered Uncommitted from two files to one. The new commit's file row and diff header retained Viewed. Disk SHA-256 was unchanged and the filtered working blob matched the committed blob. `13-viewed-before-commit.jpeg` through `16-commit-viewed-diff.jpeg` and `fixture-verification.jsonl`. |

### Native trace measurements

Evidence is under `%TEMP%\runner-1838-qa-20261225-224713` on the Windows host. A second client observed the same development watcher while the native app displayed Changes. Each mutation had a three-second observation window. `events-1838.jsonl` records the actual events. `trace-1838-summary.json` joins Trace2 records by process and fixture checkout and counts direct development-daemon Git launches. A snapshot is identified by a checkout-wide `--ignored=no -- .` status and a ref probe. Times measure from the action marker to the last Git exit.

| Action | Non-initial unpaired `files/status` | Watcher `--ignored=matching` | Checkout status / ref probe | File preview status | Total Git launches | Last Git exit |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Open Changes | — | 1 | 1 / 1 | 0 | 19 | 1,376 ms |
| Open CRLF preview | — | 0 | 0 / 0 | 1 | 9 | 798 ms |
| Delete `qa-local-one` | 1 | 1 | 1 / 1 | 0 | 16 | 1,318 ms |
| Delete `qa-local-two` | 1 | 1 | 1 / 1 | 0 | 16 | 1,297 ms |
| Delete `refs/remotes/qa-remote/base` | 1 | 1 | 1 / 1 | 0 | 16 | 1,290 ms |
| Switch branch at the same HEAD | 1 | 1 | 1 / 1 | 0 | 16 | 1,272 ms |
| Save the selected file | 0 | 1 | 1 / 1 | 1 | 21 | 1,478 ms |
| Commit the Viewed file | 1 | 1 | 1 / 1 | 1 | 25 | 2,012 ms |

Each deletion event had `watch_id: 1`, `initial: false`, and `flush_seq: null`. The earlier Windows reproduction used 32 launches on each local deletion. The two local deletions on this candidate each used 16.

### Cleanup and validation

The build-and-launch command exited 0 after quitting the development app. The fixture setup and six measured mutation commands exited 0. `git diff --check` exited 0. These are targeted native results and the coder's automated validation is separate. QA stopped the owned shell, removed its disposable project, verified the development CLI inventories, quit the development app, and stopped the development daemon. The development pipe closed, UI settings and window files matched their backups byte for byte, and the installed app and daemon process identities remained the same. The shared QA lock reported free. `cleanup.json`, `lists-after.json`, `cli-commands.jsonl`, and `lock-status.log` record cleanup. The scratch fixture and evidence are retained locally.
