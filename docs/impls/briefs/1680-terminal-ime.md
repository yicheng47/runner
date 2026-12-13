# Issue 1680 — Keep text visible during terminal Pinyin composition

Fix [#1680](https://github.com/yicheng47/runner/issues/1680) on `fix/1680-terminal-ime` in `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1680-terminal-ime`, based on `origin/main` at `cdb8159e`. Follow AGENTS.md in this worktree.

## Expected behavior

At an editable terminal prompt with the cursor between A and BC, unconfirmed `ni` should display as `AniBC` with the composition marked. While the user edits a phrase and the final candidate remains unselected, the following text should move with the composition's width. Choosing 你 should leave `A你BC` and cancelling should restore `ABC` with the original insertion point.

In `crates/runner-app/src/terminal/element.rs`, the marked line and its opaque background currently paint over the already positioned grid at the cursor. See also `terminal/ime.rs` for marked text, native candidate positioning and commit. Keep this a temporary display change. Preserve terminal contents, input delivery and the normal rendering path outside composition. Keep wide glyphs intact and respect pane bounds. Avoid reflowing unrelated rows or changing the PTY or daemon. If an edge case needs substantially broader work, ask through Runner with a simpler option.

## Checks and handoff

- Coder adds focused regression coverage for the rendering change, including a changing composition width, mixed-width trailing cells and the right edge. Run runner-app tests, workspace Clippy and formatting checks. Document the visible behavior briefly in both locales of `docs/guide/guides/chats-and-windows.md` and check guide parity.
- Reviewer checks the frozen candidate for missing, double-painted or misaligned cells, stale content after composition ends, and unchanged input delivery. After clean review, the coder hands the reviewed candidate to QA.
- QA uses native Pinyin in the macOS development app under the QA lock. Try the example above and a partially selected phrase. Grow and shrink the unconfirmed text before an ASCII and Chinese suffix, then separately commit and cancel to verify the suffix stays readable where space permits and returns to the correct position. Check near the right edge for spill or stale glyphs. Use TERM-IME-01 from `docs/tests/regression/terminal.md` to check that preedit stays local, committed text arrives once, and cancellation and focus changes clear the preview. Restore the original input source.
- Record the candidate, verdicts, screenshot paths and any blocked checks in `docs/tests/runs/1680-terminal-ime-mac.md`. Report results through Runner.

## Authorization

Jason authorized the three-person `neon trio` to implement, review and live-test #1680, commit the brief and fix, push this branch, open a PR against `main` with `Fixes #1680` and drive CI green. Leave the PR open for Jason. No merge.
