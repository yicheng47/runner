# #1796 Windows terminal selection in scrollback

Work on `fix/1796-windows-selection-scroll` in `.worktrees/fix-1796-windows-selection-scroll` on this Windows PC, based on `origin/main` at `740dac45`. Read [#1796](https://github.com/yicheng47/runner/issues/1796) and [Lycheen97's follow-up](https://github.com/yicheng47/runner/issues/1796#issuecomment-7974755347).

## Evidence

On Runner 0.22.2, Lycheen97 reports a jump to the bottom on releasing a drag over earlier chat text in agy and Codex, viewing both Windows and Mac sessions from Windows with English (US) or Pinyin. Copy on Select gets the text before the jump. No selection utility was identified. Which event follows mouse release on that PC remains unknown.

A Windows GPUI test replay on the base commit kept the viewport anchored in 20 cases across wheel and thumb scrolling, Copy on Select off/on, idle and changing output including Codex and agy fixture redraws. Two deliberately supplied follow-up events independently jumped to the bottom. Ctrl+Insert sent the bytes `1b 5b 32 3b 35 7e` to the PTY and cleared selection. An empty IME marked-text update with no active composition preserved selection and wrote no bytes. Empty committed text already did nothing. The native event sequence on the reporter's machine remains unverified.

## Scope

- In Windows terminal panes, treat Ctrl+Insert with a local selection as Copy. Copy the exact selected text without scrolling, losing the selection or writing to the PTY. Keep the existing no-selection key path, Ctrl+C copy/interrupt semantics, and other platforms intact. Cover the shared local and remote viewer paths. Start with `crates/runner-app/src/keymap.rs`, `terminal/input.rs`, the chat copy action and its remote counterpart.
- In `terminal/ime.rs`, avoid a jump for a spurious empty preedit with no active composition. Preserve genuine composition, cancellation, commit and normal scroll-to-bottom on user input. Keep the change narrow. Avoid mouse timing heuristics, suppressing ordinary keys or changing scrollbar geometry.
- Add regression tests that fail on the base behavior and exercise the actual shortcut dispatch and IME handler. Cover selection and viewport state, clipboard contents and PTY input. Update `docs/guide/reference/keyboard-shortcuts.md` and its zh-CN counterpart for the Windows shortcut. Follow AGENTS.md for checks and handoffs.

## Windows validation

After clean review, QA tests that same candidate live in Runner Dev under the shared QA lock. Use owned scratch sessions, the Windows setup and cleanup in `docs/tests/full-smoke-test.md`, and these focused checks from `docs/tests/regression/terminal.md`. Keep automated results separate.

1. TERM-SCROLL-01 and TERM-SET-05. In a numbered idle PowerShell terminal and an owned chat with enough scrollback, scroll up by wheel and by dragging the thumb. Drag-select earlier text and release away from the pane edges. Compare visible lines and selection before and after release, including with Copy on Select off/on. Check actual clipboard behavior. Distinguish Runner scrollback from an agent handling mouse input itself.
2. With an existing selection in scrollback, exercise Ctrl+Insert and confirm exact copy and stable position. Check Ctrl+C still copies and clears a selection, and ordinary input returns to the live prompt. Verify no-selection forwarding with a bounded receiver or automated byte assertions.
3. Exercise English input and the relevant part of TERM-IME-01 with existing Pinyin. Check that preedit and commit work, cancellation clears composition and the selected scrollback stays put on release. Use a deterministic test for the empty callback. Restore changed development settings and input source.

Record the Windows build, candidate identity, results, screenshot evidence and gaps in `docs/tests/runs/1796-windows-selection-scroll-win.md`. If native interaction is unavailable, report the blocked step to the operator and request the specific human check needed. Preserve the distinction between fixing the two mechanisms and confirming Lycheen97's own trigger.

## Authorization

Jason approved the local neon trio (coder, reviewer, QA), the brief commit, and committing, pushing and opening a PR after review and live QA. Use `Fixes #1796` so the issue closes on merge. Jason owns the merge.
