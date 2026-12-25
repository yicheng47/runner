# #1631 — Right side panel Git refreshes on macOS

## 2026-12-25 — macOS live checks passed

The neon trio tested spec checks 1–3 from the clean worktree on `fix/1631-side-panel-git-refreshes` at reviewed candidate `5b335e5597315decb50409e8730e50b6bea703d0` (`crates/` tree `6836726a42c5a4d5bfdbbb9ba10ddfcbd82b5aa2`). Runner build handoff `01MAMD8YFTT0MSEPPDN55FGXVD` authorized these checks. Source was clean before the build and after live testing. Windows check 4 remains open and the PR still requires `needs-live-test`.

The host ran macOS 26.6.2 (25G83) on arm64 with Apple Git 2.54.0 (Apple Git-157) and Rust 1.100.1. Under the shared QA lock, `make run` built and launched Runner 0.22.3 (dev). Native computer use drove a temporary `Runner QA 1631.app` wrapper after the bare executable exited. The wrapper app matched `target/debug/Runner` byte for byte (SHA-256 `b4f4aaf684cdc55b57105781102f4bd7e9f233274948e55babe7144c49cc5b57`). The copied sidecar, development CLI and running daemon shared SHA-256 `460df92bb3d081ff8708a199fc65e9a37bc1820ce4eb1e087c750d758665cba6`. The absolute development CLI reported 0.22.3, outside-mission mode and the `com.wycstudios.runner-dev/runnerd.sock` endpoint.

Two owned shell sessions used separate, canonical repositories under `/private/tmp/runner-1631-qa.15lzci`. The Changes fixture used two commits above local `main`, repository-local `core.autocrlf=true`, one edited tracked CRLF file, one edited tracked LF file and one untracked file. The Files fixture had one CRLF edit and a clean second file at startup. An additional fresh repository isolated the watcher startup requests. The shells used no agent account or model. QA changed Git settings only in the fixtures. Evidence filenames below are relative to `/private/tmp/runner-1631-qa.15lzci/evidence/`.

## Native results

| Case ID | Platform / variant | Result | Observation and evidence |
| --- | --- | --- | --- |
| WS-CHANGES-13 | macOS / opening, preview, targets, staging, saves | Passed | Changes opened with one snapshot. Uncommitted initially showed three files at +4/−2. All changes showed both branch files and the latest commit showed only its own file. Code and Diff switched in place. The open untracked tab and list row changed from U to A after staging. An open-file save ran one snapshot and one preview read. Saving the unrelated file ran one snapshot and no preview read. `changes-open.jpg`, `changes-all.jpg`, `changes-one-commit.jpg`, `changes-back-uncommitted.jpg`, `changes-before-stage.jpg`, `changes-staged-open.jpg`, `changes-save-open.jpg`, `changes-save-unrelated.jpg`. |
| WS-CHANGES-15 | macOS / CRLF counts, context, Viewed | Passed | The initial preview showed +1/−1 and clean context. A second line edit changed the open diff to +2/−2. The Code view showed a hunk. The committed view retained the Viewed mark and the same diff. Git's filtered working blob matched the committed blob, and the file retained six CRLF pairs. No fixture operation issued `--no-index`. `changes-preview-crlf.jpg`, `changes-crlf-code.jpg`, `changes-save-open.jpg`, `changes-viewed-commit-diff.jpg`, `viewed-commit-bytes.txt`. |
| WS-FILES-01 | macOS / startup, first tab, manual refresh | Passed | The tree showed the correct M badge, dimmed the ignored folder and showed Changed (1). Native startup had one watcher status. Isolated `files_watch` + `files_watched_status` confirmed one checkout `rev-parse`, one watcher status and an `initial: true` baseline. First open ran one hunk read. Diff → Code kept the hunk. Manual Refresh executed a fresh watcher-style status. `files-open-fresh.jpg`, `files-first-code.jpg`, `files-first-diff.jpg`, `files-return-code.jpg`, `files-manual-refresh.jpg`, `watch-probe.jsonl`. |
| WS-FILES-02 | macOS / last-tab reopen and surface handoff | Passed | Closing the final tab removed the viewer. Editing the other file on disk updated the list from Changed (1) to Changed (2). Opening it showed the new text, Code/Diff and one changed hunk. With two pinned tabs, Files → Changes used one snapshot and one watcher status. Changes → Files used one watcher status and no checkout-wide list or per-tab diff. Both tabs survived. `files-close-last.jpg`, `files-edited-with-zero-tabs.jpg`, `files-reopen-edit.jpg`, `files-two-pins.jpg`, `handoff-files-to-changes.jpg`, `handoff-changes-to-files.jpg`. |
| WS-CHANGES-09 | macOS / local base and Git metadata | Passed | Auto resolved to local `main` and listed both branch commits. Switching to a new branch at the same HEAD immediately updated Changes. A second same-HEAD switch verified the observed event had a real watch ID, `flush_seq: null` and `initial: false`. Each switch issued one snapshot. `changes-open.jpg`, `changes-metadata-branch.jpg`, `changes-metadata-event.jpg`, `metadata-event.jsonl`. |
| WS-CHANGES-10 | macOS / select and delete a local base | Passed | Selecting `qa-base` narrowed All changes and the commit list from two commits to one. Deleting that base with Changes open immediately restored Auto · main and displayed the amber fallback notice. Each action issued one snapshot. `changes-base-picker.jpg`, `changes-base-selected.jpg`, `changes-base-fallback.jpg`. |
| WS-CHANGES-04 | macOS / commit a viewed file | Passed | Committing the viewed CRLF file from the shell refreshed Changes with one snapshot. The new commit appeared at the top and the file left Uncommitted. Selecting the new commit showed one viewed file, and its diff header retained Viewed. `changes-viewed-precommit.jpg`, `changes-metadata-commit.jpg`, `changes-viewed-commit-list.jpg`, `changes-viewed-commit-diff.jpg`. |
| Spec check 4 | Windows x86_64 / native app, timing and idle polling | Blocked | No Windows host was included in this macOS run. Native Windows checks 1–3, open/save timing and 10–60 s safety-net backoff remain required. |

## Git Trace2 measurements

`GIT_TRACE2_EVENT` was set before launching the candidate. Each action was bracketed by byte offsets and timestamps in `trace-marks.jsonl`. `fixture-trace-commands.txt` lists Trace2 start records for the QA roots and Runner's Git invocation, excluding the shell's Git mutations. Checkout-wide `--ignored=no` commands use `-- .`; per-path status uses the file path. Snapshot openings include the shared ref probe, and path-scoped diff reads were identified by their Git command sequence. This was a launch-count check, without a macOS latency threshold.

| Action | Watcher-style status, `--ignored=matching` | Checkout-wide status, `--ignored=no` | File-scoped status, `--ignored=no` | Observed request work |
| --- | ---: | ---: | ---: | --- |
| Open Changes | 1 | 1 | 0 | One snapshot, no preview. |
| Open CRLF preview | 0 | 0 | 1 | One single-path diff, zero extra checkout-wide file lists or commit lists. |
| Save open CRLF file | 1 | 1 | 1 | One snapshot and one diff for that file. |
| Save unrelated file | 1 | 1 | 0 | One snapshot and no reload of the open CRLF diff. |
| Stage open untracked preview | 1 | 1 | 1 | One snapshot and one diff for the U → A transition. |
| Open Files by choosing the fixture | 1 | 0 | 0 | One baseline status. The full picker transition also ran two checkout probes and one short-HEAD lookup with root and worktree context. |
| Isolated daemon watcher startup | 1 | 0 | 0 | One `rev-parse --show-toplevel --absolute-git-dir --show-prefix --git-common-dir`. Reading the watched baseline added no Git launches. |
| Open first Files Code tab | 0 | 1 | 1 | One uncommitted list and one hunk read. |
| Close final tab, then edit the other file | 1 | 0 | 0 | Files list updated while the viewer had zero tabs. |
| Open the newly edited file | 0 | 1 | 1 | One fresh uncommitted list and one hunk read. |
| Files → Changes with two pinned tabs | 1 | 1 | 0 | One snapshot and no per-tab diff reload. |
| Changes → Files with two pinned tabs | 1 | 0 | 0 | No checkout-wide list or per-tab diff reload. |
| Manual Files Refresh | 1 | 1 | 2 | Fresh status, one uncommitted list and one explicitly refreshed diff per pinned tab. |
| Select local base | 0 | 1 | 0 | One snapshot. |
| Delete local base | 1 | 1 | 0 | One snapshot with Auto fallback. |
| Switch branch at same HEAD | 1 | 1 | 0 | One snapshot on each of two separately measured switches. |
| Commit the Viewed file | 1 | 1 | 0 | One snapshot. |

## Cleanup

Stopped the two owned shells `01MAMDD921V549JXSCRQFKCJFX` and `01MAMDJPV86HG6ABBZ2HE252JT`. Stopping ephemeral shells removed their rows, so the archive and subsequent show commands reported session not found. The development CLI listed zero live sessions and the native Active list was empty. Quit the QA wrapper, stopped its development daemon, confirmed both PIDs and the development socket exited, and unregistered the wrapper. Restored the development UI settings and window layout from pre-run backups, then verified those files and the unchanged window-state file byte for byte. Released the QA lock. Scratch fixtures, evidence and the copied binaries remain available for review.
