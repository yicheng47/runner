# #1939 Antigravity launch resume — Windows x64 live QA

## Candidate and environment

Candidate `59d704f1fa8de6df8a1803a6f1bdf73ecc0aa35e` on `fix/1939-antigravity-auto-resume`. JasonPC, the Windows x64 host, was offline in `runner node list` at dispatch, when macOS QA began, and at the 17:56 UTC final availability check on December 31, 2026. The issue's reproduction used native ConPTY, local NTFS, Antigravity CLI 1.6.6 and Nightly `921fed3`. Those are the reporter's environment details.

## Results

| Check | Result | Evidence and limit |
| --- | --- | --- |
| Restart with pinned native Antigravity chat under worktree activity and verified `agy models` refresh | Blocked | JasonPC offline. No candidate process, CLI version, model probe timing, continuation, PID count, response or exit status could be verified. |
| Repeat restart with the fresh ten-minute model cache | Blocked | Same host blocker. No native comparison between overlapping probe activity and a cache hit. |
| Preserve failed-attempt evidence, verify exit diagnostic and compare logs after manual Resume | Blocked | No native Windows launch or screenshot. |

Windows CI does not exercise these live checks. The cause of the reported Windows post-fork exit remains unresolved, including whether the model probe contributes. Keep `needs-live-test` while the Windows checks remain blocked.
