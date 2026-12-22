# 1801 — File viewer right inset and always-visible scrollbars

Tracking issue: [#1801](https://github.com/yicheng47/runner/issues/1801). Builds on the viewer scrollbar lanes from [#1475](https://github.com/yicheng47/runner/issues/1475) and the rounded side-panel card clearance from [#1440](https://github.com/yicheng47/runner/issues/1440).

Design: `runner/desktop/specs/viewer-cutoff-and-scrollbar.pen` in `yeelinks_design` — signed-off **Option A** (`Board 1` `jAzlO` → `Option A Inset Only` `wet1w`; `Board 2` `lSSBn` → `Scroller Anatomy Panel` `ZInun` and `Diff Option A` `XN9ov`). **Option B** (right-edge gradient fade) and **Option C** (soft word wrap, tracked separately in [#1237](https://github.com/yicheng47/runner/issues/1237)) were explicitly not chosen for this issue.

## Motivation

Two related issues make the Files and Changes code/diff viewer (`CodeView` and `UnifiedDiffView`) feel awkward on wide files:

1. **Flush-to-border right cutoff on short files.** Because `#1475` reserves a right lane only when the file overflows vertically, shorter files (`lanes.right == 0`) clip overflowing lines directly against the card's 1 px hairline rim — 8 px past the right edge of the tab strip and subbar controls above — slicing characters cleanly against the border.
2. **Hard-to-grab bottom horizontal scrollbar.** `UnifiedViewer::render` wraps its entire body in `pb(rems(8. / 16.))` (`#1440`) to keep square content off the card's 10 px rounded bottom corners. That floats the 10 px horizontal scrollbar track (4 px fixed-width thumb, identical rest and hover color) 8 px above the bottom rim, creating an 8 px dead band where aiming slightly below the thumb misses clicks and drops hover into the 900 ms fade-out timer. Moreover, unlike Zed and Runner's own terminal scrollbar, the viewer's scrollbars disappear completely when unfocused — saving 0 px since `#1475` already reserves the lane permanently, while hiding the overflow cue and leaving a blind grab target.

## Scope

### Right inset (`CodeView` and `UnifiedDiffView`)

- **Permanent 12 px right inset.** Always reserve `12 px` (`rems(12. / 16.)`, scaled with app zoom) at the right edge of `CodeView`, Unified Diff, and Split Diff's right pane, whether or not the file scrolls vertically. Text, selection highlights, find highlights, and the **Mark viewed** footer stop at this inset, so long lines align visually with the subbar controls above, never collide with the card hairline rim, and never shift horizontally when a file gains or loses vertical scrolling.
- **No right-edge gradient fade.** Clip cleanly at the right inset (Option A).
- **Diff row backgrounds and Split Diff.** Added, removed, filler, hunk, and cursor-row backgrounds continue extending full width to the right rim (`#1475`). In Split Diff, keep the center divider centered (`bounds.size.width / 2.`), reserve a clean `8 px` right inset before the center divider on the left pane so left-pane lines do not collide with the divider, and reserve the `12 px` right inset on the right pane.

### Always-visible ergonomic viewer scrollbars (`ScrollbarKind::Viewer`)

Code and Diff use a dedicated `ScrollbarKind::Viewer` (leaving `ScrollbarKind::App` for sidebar, Settings lists, select/model menus, Files/Changes trees, mission feed, and rendered Markdown untouched, and leaving `ScrollbarKind::Terminal` untouched).

- **Always visible on overflowing axes.** Whenever an axis overflows (`thumb.is_some()`), its scrollbar stays visible even when the viewer is unfocused or the pointer is in another pane. When an axis fits, render no thumb and no interactive hit target.
- **Track sizes (`app_zoom`-scaled via `rems`).**
  - Vertical scrollbar track width: `12 px` (`rems(12. / 16.)`), sitting directly inside the permanent `12 px` right inset.
  - Horizontal scrollbar track height: `16 px` (`rems(16. / 16.)`), flush with the bottom of `CodeView` / `UnifiedDiffView`.
- **Three-state visual feedback (dark and light theme safe via semantic tokens).**
  - **Unfocused / resting:** `5 px` rounded pill, `theme::with_alpha(theme::muted(), 0.34)`, transparent track.
  - **Viewer hovered or scrolling:** `5 px` rounded pill, `theme::with_alpha(theme::muted(), 0.58)`, transparent track.
  - **Track hovered or dragging:** widens symmetrically to `7 px` inside the track, brightens to `theme::with_alpha(theme::text(), 0.70)`, and shows a subtle rail tint (`theme::with_alpha(theme::text(), 0.05)`) inset cleanly from the card's rounded corners so lock-on is unmistakable without ever encroaching on the text viewport.
- **Drag and wheel behavior.** Retain `Scrollbar`'s click-to-jump, drag-to-scroll, wheel-over-lane scrolling, and missed-release recovery when unmounted or when content shrinks (`#1475`). Clicking the always-visible track starts a drag immediately even if the viewer was unfocused.

### Full-bottom hit zone and `#1440` corner clearance

- Remove the unconditional `.pb(rems(8. / 16.))` wrapper from `UnifiedViewer::render` for `CodeView` and `UnifiedDiffView`, keeping `.pb(rems(8. / 16.))` on Rendered Markdown, Image, SVG, and placeholder bodies so their bottom corners remain protected.
- Inside `CodeView` and `UnifiedDiffView`:
  - **Horizontally overflowing:** reserve `16 px` (`rems(16. / 16.)`) at the bottom for the horizontal scrollbar track, flush to the card bottom rim (`0 px` dead zone below the bar). Text, selection, diff row backgrounds, and the **Mark viewed** footer end above this `16 px` lane. Keep the horizontal scrollbar track's horizontal span clear of the card's `10 px` bottom rounded corners (`left >= max(text_left, 10 px)` in Code/Unified and `>= 10 px` in Split; `right >= 12 px` so it clears both the bottom-right corner arc and the vertical scrollbar lane).
  - **Not horizontally overflowing:** reserve `8 px` (`rems(8. / 16.)`) bottom clearance for text, selection, diff row backgrounds, and the **Mark viewed** footer so square fills stay clear of the card's rounded bottom corners (`#1440`), with no horizontal scrollbar shown.
  - **Vertical scrollbar bottom clearance:** end the vertical scrollbar track above the bottom lane/clearance (`16 px` when horizontally overflowing, `8 px` when not) so vertical and horizontal bars never collide and the vertical bar stays clear of the bottom-right corner arc.
- Because the right inset is always `12 px`, lane measurement has no circular horizontal/vertical dependency: check horizontal overflow against `width - text_left - 12 px` first to choose `bottom = 16 px` vs `8 px`, then check vertical overflow against `height - bottom`.

### Non-goals

- No right-edge gradient fade (Option B was rejected).
- No soft word wrap (tracked separately in `#1237`).
- No changes to `ScrollbarKind::App` lists, menus, sidebar, mission feed, rendered Markdown, or `ScrollbarKind::Terminal`.

## Guide pages

- `docs/guide/guides/chats-and-windows.md`
- `docs/guide/zh-CN/guides/chats-and-windows.md`

Update the Code/Files viewer description to reflect that overflowing axes keep a quiet scrollbar visible beside the code and brighten/widen under the pointer, while rendered Markdown keeps its hover-revealed scrollbar.

## Verification

### Automated

- `ScrollbarKind::Viewer` unit/visual tests in `crates/runner-app/src/ui/scrollbar.rs`: always visible when overflowing even unfocused (`5 px`, quiet resting alpha), viewer-hover brightening (`5 px`), track-hover/drag widening (`7 px`, bright alpha + rail tint), click/drag works directly from unfocused state, hidden when content fits, zoom scaling at 130%/150%, and missed-release recovery; existing `ScrollbarKind::App` and `ScrollbarKind::Terminal` tests stay green unchanged.
- `CodeView` and `UnifiedDiffView` (Unified and Split) layout tests in `crates/runner-app/src/surfaces/files/code.rs`, `crates/runner-app/src/surfaces/files/tests.rs`, and `crates/runner-app/src/surfaces/changes/diff/tests.rs`:
  - Permanent `12 px` right inset even when a file does not scroll vertically (and `8 px` before Split's centered divider on the left pane).
  - Horizontal scrollbar track is `16 px` tall and flush to the bottom of `CodeView`/`UnifiedDiffView` (no `8 px` dead strip below it), horizontally clear of the `10 px` corner arcs, and visible immediately at rest when overflowing sideways.
  - When not horizontally overflowing, `8 px` bottom clearance keeps content/diff row tints off rounded bottom corners and no horizontal scrollbar renders.
  - Scrolling to both ends reaches the final line, final column, and **Mark viewed** footer cleanly inside the text viewport.
  - Zoom scaling at 150% scales the `12 px` right inset, `16 px` / `8 px` bottom clearance, and thumb dimensions with app zoom (not viewer font size).
- Gates: `cargo test --locked -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `git diff --check`.

### Live checks

On the macOS development app, in dark and light themes, recorded in `docs/tests/runs/1801-viewer-inset-and-scrollbars-mac.md`:

1. **Code right inset & overflow states:** Open a short wide file (~20–25 lines, horizontal overflow only), a tall narrow file (vertical only), a tall wide file (both axes), and a small fitting file (neither axis). Verify the short wide file keeps a clean `12 px` right inset aligned with the subbar controls (never touching the card hairline rim), text does not shift when vertical scrolling appears, and a fitting file shows no scrollbars. Reason: permanent right inset and lane geometry changed.
2. **Always-visible states & zero bottom dead zone:** With a horizontally overflowing file open, move the pointer into the chat pane (unfocused): verify the quiet `5 px` horizontal scrollbar stays visible. Hover the file body (brightens slightly), then move down to the bottom edge of the card (widens to `7 px`, brightens, shows subtle rail tint). Click and drag starting right near the bottom rim of the card to confirm there is no dead zone and grabbing does not trigger text selection or hide the bar. Repeat for the vertical scrollbar on a tall file. Reason: `ScrollbarKind::Viewer` visibility, hover feedback, and full-bottom hit zone are new.
3. **Diff (Unified and Split) & rounded corners:** Open a changed file with long lines in Unified and Split Diff, scroll to **Mark viewed**, and also inspect a Diff that does not scroll horizontally. Verify `+`/`-` row tints reach the right rim while text stops at the `12 px` inset, Split's divider stays centered with clean left-pane clearance, **Mark viewed** clears the horizontal scrollbar, and rounded bottom corners stay clean in both overflowing and non-overflowing states. Reason: `UnifiedViewer` bottom padding moved and Diff geometry changed.
4. **Zoom & regression sanity:** Repeat checks 1–2 at 150% app zoom and with viewer font size changed (`⌘+`/`⌘−`), and run `WS-SCROLL-01` (sidebar + open select + terminal scrollbar) plus Rendered Markdown / Image tab bottom-corner check (`#1440`) to confirm unrelated scrollbars and non-code viewer bodies are unchanged. Reason: shared `Scrollbar` and `UnifiedViewer::render` changed.
