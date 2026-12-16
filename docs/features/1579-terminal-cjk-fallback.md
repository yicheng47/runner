# Terminal fallback fonts

[Issue #1579](https://github.com/yicheng47/runner/issues/1579) · [Original contribution by @feifeiadmim](https://github.com/yicheng47/runner/pull/1685/commits/f85b0d251432a12bec317e612492e7a725dc5b8e)

## Motivation

People who use a coding font for terminal output may want different fonts for characters it lacks. A single fallback can cover only part of that output. Let users put their preferred families in order and let the platform handle anything still missing.

## Scope

Jason approved **A + A2** in `runner/desktop/specs/1579-terminal-cjk-fallback.pen` at design revision `b110802`. Use `XXsG3` for the behavior and English and Simplified Chinese copy. The frames show the empty state (`Z779U`), one to six fonts (`UrYAy`), collapse and expansion (`b7p90q`), picker and drag interactions (`gq2fq`), and the light theme (`r0nrL`).

Under **Settings → Terminal → Text**, put **Fallback fonts** immediately below **Font family**. Start with an empty list and **Add font**. With no entries, system defaults handle missing text. The editable list contains only user choices. System defaults always come last.

**Add font** opens a searchable popover of installed proportional and monospace families, alphabetized under **Installed**. Exclude the active primary, existing entries, dot-prefixed families, bundled JetBrainsMono Nerd Font Mono, PingFang families on macOS (#730) and bundled in-memory Inter on macOS and Windows. Selecting a family appends it. Dismissing the popover leaves the list intact. Localize the controls, descriptions and Settings search terms.

### Order and visibility

- Show priorities starting at 1 in draggable chips that wrap with 8 px gaps. Use 34 px height, a 7 px corner radius, the raised surface, a 14 px grip, a 12 px medium priority and a 13 px family name. Truncate long names around 220 px with an ellipsis and show the full name in a tooltip. Once font enumeration finishes, mark a missing family **Not installed** in 12 px text. Keep its position and allow reordering and removal.
- Show up to six chips by default, regardless of how many lines they occupy. At seven or eight, show the count beside the title and fold the remaining chips behind **+1 more** or **+2 more**. Expanded lists end with **Show less**. Expand when adding the seventh or eighth entry or starting a drag. Reset expansion when the count returns to six or fewer. At eight, disable **Add font** and show the tooltip **Up to 8 fallback fonts**.
- While dragging, dim the source to 40% opacity, show a floating chip and draw a 2 px vertical accent bar before or after the target chip. Dropping moves the entry to that position and renumbers the list. Canceling a drag preserves the order. The 24 × 24 px remove button removes only its own entry immediately. Removing the final entry restores the empty state.

### Saved settings

Keep `terminalFontFamily` as the primary family. Store `terminalFallbackFontFamilies` as an ordered array of family names in `ui-settings.json`.

```json
{
  "terminalFontFamily": "Fira Code",
  "terminalFallbackFontFamilies": ["Songti SC", "Noto Sans Mono CJK JP"]
}
```

On load and edit, trim names, ignore blanks, keep the first occurrence of each family and keep at most eight entries in order. Keep unavailable families and entries matching a newly chosen primary on disk. Skip them during rendering. An empty list uses platform defaults.

Write only the plural key for fallbacks. If the list is absent, accept this PR's previous `terminalFallbackFontFamily` string as one entry. An absent, null or blank old value gives an empty list. An explicit `[]` takes precedence over the old setting.

### Rendering

- The primary determines grid dimensions and wins for every character it covers. Keep bundled JetBrains Mono as the default primary and substitute for an unavailable primary.
- For missing ordinary text, try supported installed entries in order, then the existing platform fallbacks. Skip the resolved primary and duplicate families. Skip unavailable entries without stopping the search. Use the same order for all scripts. Changing the primary should preserve the user's saved list.
- For missing Nerd Font and Powerline icons, try the bundled face immediately after the primary. Preserve primary icons, Windows DirectWrite handling (#1154) and the focused block cursor. For monochrome one-cell symbols (#1064), exclude every fallback matching `*Color Emoji*` or `Segoe UI Emoji` regardless of position. Preserve explicit emoji presentation and wide emoji.
- Adding, removing or reordering must update open terminals, cached views and Settings across windows immediately, including when no new terminal output arrives. Leave interface fonts, the Files viewer, theme gallery and GPUI unchanged.

## Implementation phases

1. Update persistence, font resolution and the terminal style cache. Ensure the order of the list affects invalidation.
2. Reuse the existing font picker for adding entries. Update [Appearance](../guide/guides/appearance.md) and its [Simplified Chinese translation](../guide/zh-CN/guides/appearance.md) with ordering, platform limits and recovery.

## Verification

- Test round trips, absent and legacy values, explicit clearing, normalization before the eight-entry limit, unavailable fonts, primary priority and platform deduplication. Check that two lists with the same entries in a different order produce different styles. Cover glyph routing, emoji filtering at multiple positions and repaint of a cached viewport.
- In Settings, check search and copy in both languages, exclusions, picker dismissal and adding entries. Exercise six, seven and eight fonts to verify automatic expansion, collapse, counts, disabled **Add font**, its tooltip and the reset after removal. Check the light and dark themes, long names, missing entries and wrapping at a narrow width.
- Drag from a collapsed list to verify expansion and move across wrapped rows in both directions. Check the preview, insertion bar, cancellation, numbering, removal and clearing the last entry. Verify two windows stay in sync, then relaunch to check persistence. Back up and restore development settings.
- Adapt [TERM-FONT-02](../tests/regression/terminal.md) on macOS, Windows and Linux. In an open shell and chat, use a primary missing a character that two visibly different fallback fonts cover. Swap their order and verify that the character changes without new output. Check that a character absent from the first family uses the second and that a missing first family does not block a valid later one. Compare with platform defaults after clearing.
- Check primary-covered text, Han and another script, bold and italic, grid alignment, emoji, monochrome symbols and the three regression icons, including under a focused block cursor. On macOS check the PingFang exclusion and kana. On Windows check missing icons and ordinary text with Consolas or Cascadia Code. Record unavailable coverage explicitly.
