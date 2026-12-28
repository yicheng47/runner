# #1631 — Right-side panel Git refreshes on Windows

## 2026-12-25 — Native Windows live verdict — Fail

Tested #1825 on Windows 11 Pro x64 build 26300, NTFS, Git for Windows 2.55.0.windows.3, PowerShell 7.7.1, Rust/Cargo 1.100.1, and the development build of Runner 0.22.3 from clean `main` at `404618ee1926f5851448cc13989c4a23f24a9959`. See the [#1632 run](1632-windows-files-service-perf-win.md) for SHA-256 hashes, endpoint, and setup. All evidence names below are relative to `%TEMP%\runner-files-perf-qa-20261225-212538` on the Windows QA host. The Changes fixture was a feature branch two commits ahead of local `main`, with no origin, CRLF and LF edits, and an untracked file. Files, isolated startup, and idle polling used separate fixtures.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| C1 · WS-CHANGES-13 and WS-CHANGES-15 | Pass | Opening Changes ran one snapshot and no preview. One CRLF preview ran a single path-scoped diff with no additional commit or checkout-wide list. Code/Diff toggled in place. Uncommitted showed working edits, All changes showed two branch files, and the selected commit showed only its own file. Staging an open preview changed U to A on its tab and row. An open-file save refreshed its diff and the list. Saving the unrelated LF file refreshed the list and left the existing CRLF diff alone. `C1-*.jpeg`. |
| C2 · WS-FILES-01 and WS-FILES-02 | Pass | Isolated `files_watch` plus `files_watched_status` ran one checkout `rev-parse` and one watcher status. Opening Files in the app also had a separate root-resolution probe. First modified-file open ran one hunk load. Code/Diff toggled and retained the hunk. After closing the last tab, an external edit changed Files from Changed (1) to Changed (2). Reopening the edited file showed fresh text, Code/Diff, and one hunk. Both pinned tabs survived the Files/Changes handoff without extra per-tab diffs, and manual Refresh ran fresh status. `C2-*.jpeg`, `qa-probe-startup.log`. |
| C3 · WS-CHANGES-09, WS-CHANGES-10, and WS-CHANGES-04 | Fail | Same-HEAD branch switch issued one snapshot from a real metadata-only event. Selecting the local base narrowed All changes and the commit count. Committing the Viewed file refreshed once and kept Viewed. Deleting the selected local base correctly restored Auto · main and the amber notice, but produced two watcher statuses and two complete snapshots on both attempts. `C3-*.jpeg`, `metadata-proof.jsonl`, `C3-delete-events.jsonl`. |
| C4 · Native Windows timings and idle safety-net poll | Pass | The viewer remained open during a 150-second quiet window. Successive polling gaps were 10.109, 20.106, 40.097, and 60.110 s. A save produced the next watcher status 0.329 s after its marker, and the following poll started 10.094 s after that status. Files showed the M badge. `C4-post-idle-reset.jpeg`, `marks.jsonl`, and `trace-checked.json`. |

### Trace2 launch counts

Trace2 start records were grouped by repository with the matching `def_repo` event, and Git for Windows `cmd_ancestry` identified direct children of the development daemon. Timings end at the last action-related Git exit. These include daemon Git work and any elapsed time between the action marker and the last Git exit. Screenshots verify the corresponding rendered state separately. An unrelated periodic watcher status 3.279 s after the initial Files tab click is excluded from its action timing.

| Action | Watcher status, `--ignored=matching` | Checkout-wide status, `--ignored=no -- .` | Path-scoped status, `--ignored=no` | Last Git exit from marker |
| --- | ---: | ---: | ---: | ---: |
| Open Changes | 1 | 1 | 0 | 1,128 ms |
| Open CRLF diff | 0 | 0 | 1 | 767 ms |
| Stage the open untracked file | 1 | 1 | 1 | 1,686 ms |
| Save the open CRLF file | 1 | 1 | 1 | 1,273 ms |
| Save unrelated LF file | 1 | 1 | 0 | 980 ms |
| Open Files | 1 | 0 | 0 | 761 ms |
| Open first Files tab | 0 | 1 | 1 | 1,169 ms |
| Save with zero viewer tabs | 1 | 0 | 0 | 695 ms |
| Reopen the edited Files entry | 0 | 1 | 1 | 1,161 ms |
| Files → Changes with two pins | 1 | 1 | 0 | 903 ms |
| Changes → Files with two pins | 1 | 0 | 0 | 596 ms |
| Manual Files Refresh with two pins | 1 | 1 | 2 | 1,167 ms |
| Switch branch at identical HEAD | 1 | 1 | 0 | 1,127 ms |
| Select local base | 0 | 1 | 0 | 777 ms |
| Delete selected local base, then repeat | 2 each | 2 each | 0 | 1,809 ms, 1,858 ms |
| Commit Viewed file | 1 | 1 | 0 | 1,131 ms |

### Finding — Duplicate snapshot after deleting the selected base on Windows

**Medium severity, performance.** In a native Git for Windows checkout on a feature branch ahead of local main, create a local branch behind HEAD. In Changes, select that local branch in the Base picker and wait for the list to settle. Leave Changes open and run `git branch -d qa-base` in that checkout. Repeat with a fresh `qa-base-retry` branch. The expected outcome is a single refresh and immediate fallback to Auto · main with an amber notice. Both attempts produced the correct fallback and 32 Git launches, including two checkout-wide status launches and two ref probes. The retry's two `files/status` events were 306 ms apart and carried identical status, watch ID 16, `initial: false`, and `flush_seq: null`. The native watcher and Changes' status handling are in [watch.rs](../../../crates/runner-daemon/src/files/watch.rs#L988) and [root.rs](../../../crates/runner-app/src/surfaces/changes/root.rs#L559). See [live verification step 3](https://github.com/yicheng47/runner/blob/v0.23.0/docs/features/1631-side-panel-git-refreshes.md#live-verification), `C3-delete-events.jsonl`, and the `C3-base-delete` and `C3-repro-delete` windows in `trace-checked.json`. Keep #1825's `needs-live-test` label pending disposition of this finding and Windows re-verification.

### Cleanup

QA stopped seven disposable shell sessions and deleted six disposable projects after their shells were gone. Development CLI lists confirmed all 13 IDs were absent and the project inventory matched the pre-run inventory. The CLI rejects `--archived` for shell listings because it applies to chat sessions. The development app and daemon exited, and the development pipe closed. QA restored `ui-settings.json`, `window-layout.json`, and `window-state.json` byte for byte, verified the installed app and daemon PIDs were unchanged, and released the shared QA lock. The lock reported free. Evidence includes `ledger.jsonl`, `cli-commands.jsonl`, `cleanup-processes.json`, and `lock-status.log`.

### Automated checks

These checks ran after native measurement. The test commands used the same source candidate with the three eventual QA records as the only workspace changes.

| Command | Result | Exit | Evidence |
| --- | --- | ---: | --- |
| `.\make.cmd run` | Pass | 0 after app exit | `make-run.log`, `make-run-final.exit`, and `binaries.json` |
| `cargo fmt --all --check` | Pass | 0 | `fmt.log`, `fmt.exit` |
| `cargo test --locked -p runner-app --no-fail-fast --profile ci --timings` | Fail | 101 | 2,317 passed, 18 failed, 4 ignored across all targets. The library target reported 2,288 passed, 18 failed, 2 ignored. `runner-app-tests.log` and `automated.jsonl`. |
| `cargo test --locked -p runner-daemon --lib --no-fail-fast --profile ci --timings files::` | Fail | 101 | 129 passed, 7 failed, 2,427 filtered. The targeted multi-worktree normalization, CRLF launch-count, and Windows backoff transition tests passed. `runner-daemon-files-tests.log` and `automated.jsonl`. |
| `cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings` | Pass | 0 | `workspace-clippy.log` and `automated.jsonl`. |
| `git diff --check` | Pass | 0 | `git-diff-check.log` and `git-diff-check.exit`. |

The parallel app failures were primarily timed waits for Files roots or status, worktree caches, and Changes lists. The daemon failures included Git/path deadlines, an expected child PID file missing, and an unexpected metadata event during a linked-worktree index quiet-period assertion. The original logs retain all test names, panics, source references, and timing reports.

QA reran each of the 25 failed tests separately with `cargo test --locked -p <package> --lib --profile ci <exact-test-name> -- --exact --nocapture`. All 18 app cases and all seven daemon cases passed individually with exit 0. Both parallel failures remain recorded. This establishes sensitivity to the run conditions without identifying the cause of each failure or erasing the live duplicate-refresh finding. See `retries.jsonl` for all 25 commands, exits, durations, and output paths. The first rerun wrapper stalled after printing one passing test result. QA stopped that wrapper, retained its log, and captured the actual exit by rerunning that case with direct file redirection.

The two tested executables and all three merged PR commits matched the requested candidate. The final checkout contained only the three requested QA records and had no diff under `crates/`. The run did not verify an additional operating system.
