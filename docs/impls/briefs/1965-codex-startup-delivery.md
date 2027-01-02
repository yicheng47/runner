# #1965 Prevent Codex inbox input from opening another conversation

Jason approved local astra trio in C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1965-codex-startup-delivery on fix/1965-codex-startup-delivery. Read gh issue view 1965 and AGENTS.md. Commit, push and open a non-draft PR against main with Fixes #1965 after clean review and QA. Drive CI green and stop before merge.

## Establish the cause

QA first attempts a bounded baseline reproduction on Windows before implementation. Use the isolated development environment, disposable project and only test-owned threads, including an active writer in another folder. Keep real conversations out of the picker. Do not interact with the incident sessions or change real trust settings. Record the installed Codex version, observed dialog/status, timing and first input. If full reproduction is unsafe or intermittent, exercise captured or synthetic status and input sequences deterministically, document uncertainty and proceed on verified behavior. Coder can investigate concurrently.

Incident on Codex 0.180.0 had a fresh positional prompt, no resume, in-process transport and no hooks. Runner released delivery after 60s and the matching TUI initial frame followed about 92ms later. Subsequent inbox retries produced four writer conflicts each. Leading hypothesis, not proven end to end: Runner seeds a Windows verbatim path only, while Codex uses dunce and ordinary drive paths. Codex emits scoped OSC 7501 startup/trust blocked permission which Runner can count as background. Raw [inbox] includes n, Back on folder trust, which discards the prompt and opens Command Center. Delayed Enter could open a recent thread. Check against evidence and adjust if contradicted.

## Scope and checks

- Align Windows Codex trust lookup and seeding with actual Codex behavior. Compare prefixed-only, ordinary, mixed-case and explicitly untrusted entries, including linked worktrees. Preserve explicit distrust and existing trust boundaries.
- Guard automated Codex delivery across platforms during blocking startup dialogs including trust and hooks. Keep queued messages pending past timeout and prevent a delayed Enter after a state change. Preserve ordinary background-task semantics and working fresh, resume and non-Codex delivery.
- Recognize the active writer-lock screen with distinctive controls, surface an actionable blocked state through existing mechanisms and suppress automated input and retries. Avoid false positives from transcript text. Never automatically retry, fork or select another conversation.
- Run focused regression tests. On reviewed candidate verify a fresh prompt starts its own thread exactly once with another active, blocking trust beyond timeout receives no input, a lock receives no retries over multiple intervals, and normal delivery recovers safely. Record evidence and gaps in docs/tests/runs/1965-codex-startup-delivery-win.md. Report blockers and keep needs-live-test for outstanding checks.
