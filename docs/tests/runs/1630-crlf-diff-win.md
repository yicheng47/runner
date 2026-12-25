# #1630 — CRLF Changes on Windows

## 2026-12-17 — Blocked

Clean-reviewed candidate r2 on `fix/1630-crlf-diff`, base `77dfb87cbf6daa8d8ffdfa4d1c46c7eba8bbdf96`, frozen patch SHA-256 `d636b5a6b684794015e33050aa2795df009a6d298071e0788831d9ba84cf685a`. Selected checks follow the [#1630 spec](../../features/1630-crlf-diff.md#live-windows-checks).

The QA slot was assigned to macOS 26.6.2 (25G83), Darwin arm64. This session has no native Windows desktop or Git for Windows available. No Windows requests or UI actions ran, so there are no Windows timings, process counts or screenshots.

| Check | Status | Remaining evidence |
| --- | --- | --- |
| WS-CHANGES-13, Files and Changes, 1 and 20 tracked CRLF edits | Blocked | Baseline and r2 process counts and elapsed times for `changes_files`, `changes_diff` and any viewer-triggered list refresh. Native list, edit totals, preview, Code / Diff and refresh after save. |
| WS-CHANGES-08, CRLF context | Blocked | Native screenshot showing unchanged context and the selected edit highlighted. |
| WS-CHANGES-04, Viewed carry-over | Blocked | Native before/after screenshots of the mark across a commit of the same bytes. |

All Windows checks remain open.

## 2026-12-25 — Native Windows QA passed

Tested #1747 in Runner 0.22.3 (dev) on Windows 11 Pro x64 build 26300 and NTFS, Git for Windows 2.55.0.windows.3, with clean `main` candidate `404618ee1926f5851448cc13989c4a23f24a9959`. See the [#1632 run](1632-windows-files-service-perf-win.md) for binary hashes and endpoint checks. Evidence is under `%TEMP%\runner-files-perf-qa-20261225-212538`.

The disposable checkout had repository-local `core.autocrlf=true`. Git reported LF in the index and CRLF on disk for all 20 five-line fixtures. QA kept one untracked sibling in the measured requests at both sizes and temporarily moved it outside the repository for the exact tracked-only aggregate in the UI. The UI with the sibling correctly showed 2 files at +2/−1 and 21 files at +21/−20.

| Check | Result | Observation and evidence |
| --- | --- | --- |
| B1 · WS-CHANGES-13 and WS-CHANGES-15 | Pass | With only tracked edits present, Changes and Files showed 1 and 20 changed files. Changes totals started at +1/−1 and +20/−20. Code and Diff toggled in place. The second-line save refreshed both surfaces to +2/−2 and +21/−21 respectively, with a +2/−2 selected diff. `B1-*.jpeg`. |
| B2 · CRLF context | Pass | Unified Diff highlighted only edited lines. The remaining CRLF context stayed out of the red and green blocks. `B2-*.jpeg`, `fixtures.json`, `B3-viewed-bytes.json`. |
| B3 · WS-CHANGES-04 | Pass | The Viewed file left Uncommitted, reducing 20 changed tracked files to 19. The commit list and diff header retained Viewed. The disk SHA-256 was identical before and after commit, all five LF bytes were paired with CR, and the filtered working blob matched the committed blob. `B3-*.jpeg` and `B3-viewed-bytes.json`. |
| B4 · Native timings and process scope | Pass | Both preview variants used nine launches and scoped raw/numstat, status, and patch commands to `edit-01.txt`. The uncommitted list used six launches at both sizes. The CRLF fixture issued zero `--no-index` commands in the development daemon trace. `timings.jsonl`, `git-trace.jsonl`, and `trace-checked.json`. |

| Development-daemon request | 1 tracked edit + sibling | 20 tracked edits + sibling |
| --- | ---: | ---: |
| `changes_files` | 440.07 ms, 6 Git launches | 438.40 ms, 6 Git launches |
| `changes_diff` | 691.66 ms, 9 Git launches | 690.57 ms, 9 Git launches |

The timings above are pipe round trips. The native one-file preview's nine Git launches completed within 755 ms of the click marker. Reopening the twenty-file uncommitted list took six list launches ending at 486 ms, plus a later periodic watcher status. Clicking its selected tracked file took nine Git launches ending at 754 ms, with one path-scoped status and zero checkout-wide status launches. B4-twenty-native-list.jpeg and B4-twenty-native-preview.jpeg show the native repeat after a later tracked edit restored the twenty-file case. With 20 tracked files, the save affecting the open preview completed its watcher, snapshot, and single-path preview Git work within 1,180 ms of the save marker. These UI-triggered Trace2 timings end at the last applicable Git process exit.

See [the combined run record](1631-side-panel-git-refreshes-win.md) for shared cleanup and automated checks.
