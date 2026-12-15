# Terminal fallback font

[Issue #1579](https://github.com/yicheng47/runner/issues/1579) · [Original contribution by @feifeiadmim](https://github.com/yicheng47/runner/pull/1685/commits/f85b0d251432a12bec317e612492e7a725dc5b8e)

## Motivation

A coding font can lack characters used in terminal output. A developer who chooses Menlo for code may want Songti SC for Chinese text. The same preference should work for other languages without classifying text by script.

## Scope

Under **Settings → Terminal → Text**, add **Fallback font** immediately after **Font family**. The description reads “Used for characters missing from the primary font.” The searchable picker starts with **System default**, then lists supported installed families, including proportional ones, in name order. Localize the label, description, default and Settings search entry. See `runner/desktop/specs/1579-terminal-cjk-fallback.pen` in the design repo, frames `Z779U` (System default) and `UrYAy` (Menlo with Songti SC).

The primary font wins for every character it covers. Keep bundled JetBrains Mono as the default primary and the substitute for an unavailable primary. The primary determines the grid.

- For ordinary text missing from the primary, try the chosen family, then the existing platform fallbacks. Use the same order for all scripts. **System default** skips the optional family. With a custom primary this also removes the automatic JetBrains Mono step for ordinary text, even when no fallback is selected.
- For missing Nerd Font and Powerline icons, keep the bundled face as the icon fallback. Preserve icons supplied by the primary. Avoid treating all narrow non-ASCII characters as icons, including in the Windows DirectWrite workaround (#1154). Keep emoji presentation, monochrome symbols (#1064), character widths and the focused block cursor consistent.
- Keep the existing platform lists and macOS exclusions for explicit PingFang families (#730). Leave the interface, Files viewer, theme gallery and GPUI unchanged. The old Appearance terminal text preview was retired in #1319.

Store the optional family as `terminalFallbackFontFamily` in `ui-settings.json`. Absent, blank or cleared values mean **System default**. Keep a missing family selected as **Not installed**, preserve its saved name and skip it when rendering. Apply changes to open terminals and pickers across windows.

## Implementation phases

1. Reuse the contributor's picker and live updates. Replace the Chinese-only setting and cell filter with general text fallback and limit automatic use of the bundled fallback to missing icons.
2. Cover the selection and rendering paths in tests. Update [Appearance](../guide/guides/appearance.md) and its [Simplified Chinese translation](../guide/zh-CN/guides/appearance.md) with the picker, precedence, platform limits and recovery behavior.

## Verification

- Test persistence, missing and cleared families, primary priority, platform order, icon selection and live invalidation. Include a narrow non-icon character covered by the bundle to catch accidental substitution on Windows, and verify the cursor uses the same font as the cell.
- Adapt [TERM-FONT-02](../tests/regression/terminal.md) on macOS, Windows and Linux. In an open shell and chat, compare System default with a distinctive fallback using a custom primary. Verify missing Han and at least one other script supported by the fallback actually use it. Check a character the primary already covers and one the fallback lacks to prove precedence and recovery. Compare plain, bold and italic text, grid alignment, emoji, monochrome symbols and the three regression icons, including under a focused block cursor.
- Check Settings search, a second window, restart, a missing saved family and clearing to System default. Restore development settings. On macOS check the PingFang exclusion and kana. On Windows check missing icons with Consolas or Cascadia Code and verify ordinary text follows the selected family. Record any unavailable coverage explicitly.
