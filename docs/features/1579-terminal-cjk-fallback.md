# Chinese fallback font for the terminal

[Issue #1579](https://github.com/yicheng47/runner/issues/1579) · [Original contribution by @feifeiadmim](https://github.com/yicheng47/runner/pull/1685/commits/f85b0d251432a12bec317e612492e7a725dc5b8e)

## Motivation

A developer using a Latin coding font may want a particular typeface for Chinese output. Let them choose a second family, including a proportional one, while keeping the primary font, terminal grid and icon support.

## Scope

Under **Settings → Terminal → Text**, put **Chinese fallback font** immediately after **Font family**. Reuse the searchable font selector with **Default** first and installed families sorted by name. Show “Used only for Chinese characters the code font above does not contain.” Include the localized label, description and Settings search entry. The design is in `runner/desktop/specs/1579-terminal-cjk-fallback.pen` in the design repo. Frames `Z779U` and `UrYAy` show the default and a Menlo / Songti SC pairing.

Keep the terminal behavior of the first commit in #1685. The primary code font wins when it covers a glyph. For Han and the Chinese punctuation and fullwidth ranges in that commit, try the selected family next, then the bundled Nerd Font and existing platform list. Keep the current rendering paths for kana, Hangul, Latin letters, emoji presentation and icons. Preserve the macOS exclusions for explicit PingFang families (#730) and the Windows icon fallback (#1154). Leave platform defaults unchanged.

Save the optional family name as `terminalCjkFontFamily` in `ui-settings.json`. Absent, blank or cleared values keep the existing defaults. Preserve an unavailable saved family and show **Not installed** while using the normal fallback chain. Update open terminals across windows on selection and clearing. The setting is confined to terminal cells. Leave the interface, Files, the theme gallery and GPUI unchanged. The old Appearance terminal text preview was retired in #1319.

## Implementation phases

1. Integrate the contributor's terminal-only change on current main. Review persistence, picker synchronization, font availability and cell shaping against the constraints above.
2. Address gaps in tests and implementation, then update [Appearance](../guide/guides/appearance.md) under **Size and terminal text** with the picker, precedence, platform limits and recovery behavior.

## Verification

- Exercise settings persistence, migration from absent keys, missing families, clearing, live propagation, script classification and cascade ordering in automated tests. These cover the settings and rendering paths introduced here.
- Adapt [TERM-FONT-02](../tests/regression/terminal.md) on macOS, Windows and Linux. Compare an open shell and chat before and after searching for and selecting a distinctive installed Chinese font with a Latin primary. Check Chinese text and punctuation, plain, bold and italic, beside ASCII, kana, Hangul, emoji, fullwidth Latin letters and Nerd Font icons. Check cursor and column alignment. Repeat with a primary that already covers Han to prove primary precedence where available.
- Check the new row via Settings search, then restart, try a missing saved family and clear with **Default**. Verify the value and rendering in a second window to catch stale pickers and terminal styles. Back up and restore development settings. On macOS check that PingFang is absent from the fallback menu and kana still draw correctly. On Windows verify the bundled icon fallback with an installed primary. Record unavailable platform or font coverage explicitly.
