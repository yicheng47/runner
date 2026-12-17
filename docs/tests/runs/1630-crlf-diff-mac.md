# #1630 — CRLF Changes on macOS

## 2026-12-17 — macOS QA passed with recorded baseline counts

Tested clean-reviewed r2 on `fix/1630-crlf-diff`, base `77dfb87cbf6daa8d8ffdfa4d1c46c7eba8bbdf96`, frozen patch SHA-256 `d636b5a6b684794015e33050aa2795df009a6d298071e0788831d9ba84cf685a`. The source diff matched the frozen patch before and after `make run` and after QA. The uncommitted spec matched blob `f8ca4b44`. The mission and clean-reviewed coder handoff `01MA10WZHYJA054MD74F7CSXAS` authorized the selected checks.

Environment was macOS 26.6.2 (25G83), Apple Silicon, Apple Git 2.50.1 (Apple Git-155) and Rust/Cargo 1.100.1. Runner and the development CLI reported 0.22.1. Built using `make run` under the QA lock, then stopped the run's bare executable and drove the byte-identical app wrapper with native computer use. App SHA-256 was `19b98b0fd715e775daee43a53faef1d8ed211579075c58e445fb656f7a0ce7af`. Sidecar and running daemon SHA-256 were `80a154b8f4e04f2d2e7e8b7b5362909ff8b20a2d6fac1a7d19a90cec5698ef87`. The absolute development CLI confirmed outside-mission mode on `com.wycstudios.runner-dev/runnerd.sock`.

The owned local shell opened `/private/tmp/r1630.Z6gTPO/QA-1630-CRLF`. No model or agent account was used. The repository had 20 tracked five-line files, LF in the index and CRLF in the worktree under repository-local `core.autocrlf=true`. The two measurement states used the same fixture base `4c36d3ec5883c5a644380cea09b097ddf8b4e385` and the same third-line edit in `edit-01.txt`, with the other 19 files clean or similarly edited. Evidence is in `/private/tmp/r1630.Z6gTPO/evidence/`. The measurements exclude fixture setup, staging and commit commands.

## Native results

| Check | Status | Observations and screenshots |
| --- | --- | --- |
| WS-CHANGES-13, 1 tracked edit | Passed | Changes showed one file and +1/−1. Files Changed showed one file. Both surfaces opened the same working-tree edit and supported Code / Diff. Saving a second edited line while Files was active updated the open diff to +2/−2. Changes showed the same totals and diff. `candidate-1-changes-list.png`, `candidate-1-changes-preview.png`, `candidate-1-changes-code.png`, `candidate-1-files-changed.png`, `candidate-1-files-code.png`, `candidate-1-files-preview.png`, `candidate-1-files-save-refresh.png`, `candidate-1-changes-save-refresh.png`. |
| WS-CHANGES-13, 20 tracked edits | Passed | Changes showed 20 files and +20/−20. Files Changed showed 20. Both surfaces opened the same +1/−1 edit and supported Code / Diff. Saving a second edited line while Changes was active updated the diff and selected row to +2/−2 and the aggregate to +21/−21. Files showed the refreshed diff. `candidate-20-changes-list.png`, `candidate-20-changes-preview.png`, `candidate-20-changes-code.png`, `candidate-20-files-changed.png`, `candidate-20-files-code.png`, `candidate-20-files-preview.png`, `candidate-20-changes-save-refresh.png`, `candidate-20-files-save-refresh.png`. |
| WS-CHANGES-08, CRLF context | Passed | The selected edit showed only the third line as removed and added. All four context lines stayed free of red or green change highlights. The daemon returned five CRLF pairs in the working bytes and context operations of two lines on both sides of the edit. `candidate-1-changes-preview.png`, `candidate-20-files-preview.png`, `candidate-1-requests.json`. |
| WS-CHANGES-04, Viewed carry-over | Passed | Marked the +2/−2 saved edit Viewed. After committing it unchanged in `15654df83a197327510d0877145a638e75a60479`, Changes showed 19 remaining uncommitted files and the committed file retained its mark in the commit list and diff header. The committed blob matched the pre-commit filtered ID `28dc94ab30787ac59c3d2d6950a01e9fbaad0a01`. Working bytes still used CRLF. `candidate-viewed-before-commit.png`, `candidate-viewed-after-commit-list.png`, `candidate-viewed-after-commit.png`, `fixture-viewed-commit.txt`. |
| Native `77dfb87c` baseline run | Skipped | Jason approved using the recorded daemon baseline counts in place of rebuilding and running the baseline app (Runner message `01MA12D9QV5ZNCC032DSSKYNM5`). |

## Request measurements

Called the r2 development daemon through its socket with sequential `changes_files` and `changes_diff` requests for the owned checkout at each size. All elapsed times in this section are r2 measurements. Request timings are monotonic wall-clock round trips after connecting, with three samples per operation. Git Trace2 starts were counted for each request. Preview's `--raw --numstat`, `status` and `-U3` arguments named only `edit-01.txt`. Every candidate sample issued zero `--no-index` calls. Traces and responses are in `candidate-1-requests.json` and `candidate-20-requests.json`.

| Request | 1 edit | 20 edits |
| --- | --- | --- |
| `changes_files` | 6 launches, median 75.2 ms (75.2–80.1 ms) | 6 launches, median 89.0 ms (88.7–92.4 ms) |
| `changes_diff` | 9 launches, median 113.9 ms (112.5–114.8 ms) | 9 launches, median 129.0 ms (128.8–129.3 ms) |

Native captures include background work the app schedules around a preview. A fresh Files open generated four scoped hunk loads and one checkout-wide list refresh at each size (36 + 6 launches total). The subsequent Files Code → Diff action generated one scoped preview and no extra list (9 launches). Opening the preview directly from Changes generated three scoped previews and three checkout-wide list passes, plus one other Git status (46 launches), at each size. All of these captures had zero `--no-index` calls. Trace spans below run from the first Git start to the last Git exit inside the action capture and can include concurrent calls. The isolated list request measurements above give the additional list's round-trip cost.

| Native action | 1 edit | 20 edits | Trace evidence |
| --- | --- | --- | --- |
| Open from Files | 42 launches, 223.2 ms | 42 launches, 263.7 ms | `candidate-1-files-code-native-trace.jsonl`, `candidate-20-files-code-trace.jsonl` |
| Files Code → Diff | 9 launches, 122.6 ms | 9 launches, 121.5 ms | `candidate-1-files-preview-trace.jsonl`, `candidate-20-files-preview-trace.jsonl` |
| Open from Changes | 46 launches, 257.6 ms | 46 launches, 264.0 ms | `candidate-1-changes-preview-trace.jsonl`, `candidate-20-changes-preview-trace.jsonl` |

## Recorded baseline process counts

The coder's daemon reproduction on `77dfb87c` used an additional untracked sibling. At 1 and 20 CRLF edits it recorded 8 → 46 launches for the list (1 → 20 `--no-index`) and 11 → 49 for the preview (2 → 21 `--no-index`). Staged and unstaged variants gave the same baseline counts. [Native Windows validation remains open.](1630-crlf-diff-win.md)

## Cleanup

Stopped owned shell `01MA11XCTZW68AXXSFFRQBS4BF`. Stopping removed the ephemeral shell entry and the subsequent archive returned session not found. Verified its absence in the development CLI and the native Active view. Quit the wrapper using resume-on-next-launch for the already saved development terminal. Verified the wrapper, candidate daemon and socket exited, unregistered the wrapper and released the QA lock. Development UI settings matched the pre-run backup byte for byte. The fixture, screenshots, traces and copied binaries remain in the scratch directory. The original code patch remains uncommitted.
