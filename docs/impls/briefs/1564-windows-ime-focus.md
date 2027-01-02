# #1564 — Cancel Windows Pinyin composition when leaving a terminal pane

Work in `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1564-windows-ime-focus` on `fix/1564-windows-ime-focus`, based on `origin/main` at `1be9ae61eb466ec751c3af27c3dda6130c818115`. The starting commit above that base adds this brief only.

## Problem and scope

[Issue #1564](https://github.com/yicheng47/runner/issues/1564) and `docs/tests/runs/1551-device-pixel-terminal-grid-win.md` show Space committing the first pane's unconfirmed Pinyin candidate into another shell. In `crates/runner-app/src/surfaces/terminal_attachment.rs`, focus loss clears Runner's marked text via `TerminalInput::cancel_composition` in `terminal/ime.rs`. The Windows composition can outlive this state. The focused pane registers its handler in `terminal/element.rs`. The relevant input-handler replacement and composition dispatch code stayed the same in gpui_platform_windows 0.3.0.

Keep the change local to Windows terminal focus handling. When leaving a composing pane for a different pane in the same window, dismiss the candidate list and cancel the native composition without sending its text to either session. Consider `ImmNotifyIME` with `NI_COMPOSITIONSTR` and `CPS_CANCEL` on the correct focused window. Check synchronous IME callbacks, context release and the risk of cancelling unrelated input. Preserve ordinary typing, same-pane composition during repaints, normal commit and Escape. Avoid GPUI forks, global keystroke filtering and daemon changes. Cover the behavior briefly in `docs/guide/guides/chats-and-windows.md` and its zh-CN counterpart.

## Handoffs and verification

1. Coder confirms the assignment and immediately hands QA a baseline reproduction on the unchanged development build before source edits. QA alone operates the Windows development app under the QA lock. Follow the isolation and cleanup rules in `AGENTS.md` and `docs/tests/full-smoke-test.md`. Use two scratch shell panes with raw receivers. Type `zai` with Microsoft Pinyin in A, click B while candidates are visible without Escape, then press Space. Capture the popup, focus and both byte streams. If the precise case cannot be reproduced, report the evidence and investigate the discrepancy before attempting a speculative fix.
2. Coder implements the focused correction and meaningful automated regression coverage, runs runner-app tests, workspace Clippy and format checks, and hands the stable diff to reviewer. Reviewer checks cancellation timing and ownership, especially whether unrelated windows or ordinary commits could be affected. After clean review, coder hands that candidate to QA.
3. QA repeats the exact two-pane sequence before and after Quit with Keep and reattachment. The popup and marked text must disappear on focus transfer, both receivers must stay empty until Space, and only B should receive the single byte `20`. Also exercise the focused `TERM-IME-01` controls in `docs/tests/regression/terminal.md`. Verify preedit sends zero bytes, a normal Chinese commit arrives exactly once and Escape cancels cleanly. Restore the input source and record candidate identity, screenshots, raw bytes and results in `docs/tests/runs/1564-windows-ime-focus-win.md`. Return any failure to coder for correction and re-review.

## Authorization

Jason authorized the three-member Neon Trio for #1564. After clean independent review and passing Windows QA, the crew may commit, push this branch and open a non-draft PR against `main` with `Fixes #1564`. Follow the repository's CI and review rules and leave the merge to Jason.
