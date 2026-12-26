# Files shortcuts and pane header spacing

[Issue #1849](https://github.com/yicheng47/runner/issues/1849) · [Panes follow-ups #1846](https://github.com/yicheng47/runner/issues/1846) · Follows [#1831](https://github.com/yicheng47/runner/pull/1831) and [#1847](https://github.com/yicheng47/runner/pull/1847).

## Motivation

Live chats and terminals now open Files as a peer pane. The Split menu already shows the keyboard shortcut for Files, but a second shortcut still toggles Files under the name of the old right sidebar. This also takes Ctrl+/ away from terminal programs. Match the spacing between chat and terminal header actions to the existing Files pane.

## Approved design

Use `runner/desktop/specs/1849-pane-shortcuts-and-spacing.pen` in YeelinksCo/yeelinks_design at `c4a4ebf`, board `e5b0N3`. The header section `Rmq4b` follows approved option A (`xcso2` in the #1843 design). The shortcut section `Bo44u` shows the sidebar-only binding and the two affected groups in Keyboard shortcuts.

## Behavior

- In live chat and terminal tabs, including split panes and the Files viewer, release ⌘/ and Ctrl+/ from the sidebar binding. A custom key assigned to that same action follows the same scope. The handler must not consume the chord on these surfaces. Respect normal key handling by the focused control or terminal. Preserve unrelated shortcuts.
- Use **Split → Files** or **⇧⌘E** / **Ctrl+Shift+E** to show or focus Files. Display the effective binding in Split as today. Keep the existing command palette action **Toggle Files pane** available without a shortcut hint in live tabs, including the existing hide and restore behavior. Preserve Show Changes, Search files, Maximize / Restore, Close, terminal link previews and one-time tip behavior.
- In missions and archived chats, keep the rebindable **Toggle right sidebar** command, its key and shortcut hints, and existing focus return. Preserve existing overrides and unassigned states. Retain keyboard exclusions for Settings, open palettes and Terminal first. Keep current remote capabilities intact.
- In **Settings → Keyboard shortcuts**, replace the **Right sidebar** section with **Files** (文件). Group Show Files, Show Changes and Search files there. Move Toggle right sidebar and Show Sessions to **Missions** (任务) and make the sidebar command description explicit about missions and archived chats. Match the existing English and Simplified Chinese vocabulary, including 文件窗格 for the Files pane. Search and rebinding continue to work.
- In live chat and terminal headers, use 4 pt gaps between Split, Maximize or Restore when present, and Close. Keep the 8 pt right inset, 24 × 24 pt button targets, 34 pt header, status/Stop spacing and divider. Follow the current zoom scaling. The tip stays centered on the actual Split trigger.

## Implementation and documentation

Keep the changes in the desktop app. Scope the sidebar key at binding resolution so the chord remains available to the terminal. Verify palette dispatch and hints separately, since the same action currently serves both the live Files pane and sidebars. Match the Files header's action gap in the session header. Update [Keyboard shortcuts](../guide/reference/keyboard-shortcuts.md), [Chats, tabs and windows](../guide/guides/chats-and-windows.md), their Simplified Chinese equivalents, and affected [workspace regression cases](../tests/regression/workspace.md).

## Verification

Cover binding resolution with real key contexts, including a live terminal, live Files pane, mission, archived chat, a custom binding, an unbound action and the platform-specific Terminal first policy. Direct action dispatch alone bypasses the binding decision. Cover menu and palette hints, shortcut grouping, localized search and single/grouped header geometry. Run scoped application tests, workspace Clippy, formatting and guide checks. Apply the repository's stress-test policy to any changed tests involving real background work.

For targeted macOS live QA use only isolated development fixtures. Record the candidate, evidence, results and any gaps in `docs/tests/runs/1849-pane-shortcuts-and-spacing-mac.md`.

1. **WS-PALETTE-03 / WS-FILES-08**. In a live chat and a shell, verify ⌘/ neither opens nor hides Files. Check ⇧⌘E and Split → Files, the palette action without a key hint and restoration of a hidden document. Verify the effective toggle and focus return in a mission and an archived chat, where the sidebar remains available.
2. **Keyboard shortcuts**. In English and Simplified Chinese, check Files and Missions headings, row placement, descriptions and search. Rebind the sidebar shortcut in the private profile and check the live and sidebar contexts, then restore it.
3. **WS-PANE-01 / WS-FILES-16**. Inspect single and grouped chat and terminal headers at normal and increased zoom and a narrow width. Verify button spacing, hit targets, Split tip alignment in an eligible fresh profile, menu placement, maximize / restore and close on disposable panes.

Use automated checks and CI for Windows/Linux routing and layout. No unrelated regression sweep.
