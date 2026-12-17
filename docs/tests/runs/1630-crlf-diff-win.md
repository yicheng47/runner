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
