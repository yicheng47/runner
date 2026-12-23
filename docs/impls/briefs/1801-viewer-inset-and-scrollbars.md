# Brief: #1801 — File viewer permanent right inset & always-visible ergonomic scrollbars

## Starting point

- **Issue:** [#1801](https://github.com/yicheng47/runner/issues/1801)
- **Branch:** `feat/1801-viewer-inset-and-scrollbars`
- **Worktree:** `/Users/jason/repos/yicheng47/runner/.worktrees/feat-1801-viewer-inset-and-scrollbars` (root checkout stays on `main`; use this worktree's own `target/`, never a shared `CARGO_TARGET_DIR`)
- **Base commit:** `f1fea0085897c5c0e10452b3fad86c1a89b22170` (`origin/main`)
- **Sibling worktrees on this machine (do not touch):** `feat-1545-devin-cli-runtime`, `feat-1741-ci-time`, `feat-wsl`, `fix-1705-island-rim-density`, `fix-1736-workspace-scans`, `fix-818-non-blocking-terminal`, `preview`

## Problem & outcome

Two UI polish issues affect `CodeView` and `UnifiedDiffView` in the right side panel:

1. Short files without vertical scrolling reserve `lanes.right == 0`, clipping long lines flush against the card's 1 px hairline rim (8 px past the header/subbar controls above).
2. `UnifiedViewer::render` wraps the body in `pb(rems(8. / 16.))` (`#1440`), putting an 8 px dead band directly below the 10 px horizontal scrollbar track (4 px fixed-width thumb, zero hover color/size change). In addition, viewer scrollbars auto-hide when unfocused even though their lane is already reserved permanently (`#1475`), removing the overflow cue and making the bottom bar hard to target from another pane.

**Authoritative spec:** `docs/features/1801-viewer-inset-and-scrollbars.md` (this spec wins on implementation details). Design reference: `runner/desktop/specs/viewer-cutoff-and-scrollbar.pen` in `yeelinks_design` (**Option A** only: `Option A Inset Only` `wet1w`, `Scroller Anatomy Panel` `ZInun`, `Diff Option A` `XN9ov`).

## Read first

- `docs/features/1801-viewer-inset-and-scrollbars.md` — full spec, sizes, states, and verification checklist
- `crates/runner-app/src/ui/scrollbar.rs` — `ScrollbarKind`, `ScrollbarLanes`, `Scrollbar::render`, hover/drag/missed-release handling, and existing `App`/`Terminal` tests
- `crates/runner-app/src/surfaces/files/code.rs` — `CodeView`, `Metrics`, `code_scrollbar`, `CodeElement::prepaint`/`paint`, and lane tests
- `crates/runner-app/src/surfaces/changes/diff.rs`, `diff/element.rs`, `diff/view.rs`, `diff/tests.rs` — Unified & Split Diff metrics, row backgrounds, **Mark viewed** footer, and scrollbars
- `crates/runner-app/src/surfaces/files/open_file/render.rs` — `UnifiedViewer::render` (`pb(rems(8. / 16.))`) and non-code body wrappers (`render_rendered`, `render_svg_rendered`, Image, placeholders)
- `docs/guide/guides/chats-and-windows.md` and `docs/guide/zh-CN/guides/chats-and-windows.md` — viewer scrollbar user docs

## Deliverables & boundaries

1. **Permanent `12 px` right inset (`rems(12. / 16.)`, app-zoom-scaled)** in `CodeView`, Unified Diff, and Split Diff's right pane (plus `8 px` right inset before Split Diff's centered divider on the left pane), whether or not the file scrolls vertically. Diff `+`/`-`/hunk/cursor row backgrounds continue running to the right card rim (`#1475`).
2. **`ScrollbarKind::Viewer` for Code & Diff (both horizontal and vertical):**
   - Always visible whenever that axis overflows, even unfocused; hidden with no hit target when content fits.
   - Track geometry: `12 px` wide vertical lane, `16 px` tall horizontal lane (app-zoom-scaled).
   - 3 states via semantic theme colors (dark & light safe): unfocused/rest `5 px` (`muted` @ `0.34`), viewer-hovered/scrolling `5 px` (`muted` @ `0.58`), track-hovered/dragging `7 px` (`text` @ `0.70`) + subtle track rail tint (`text` @ `0.05`) kept clear of rounded card corners.
   - Click/drag starts directly even from unfocused state; keep wheel-over-lane scrolling and missed-release drag recovery intact.
3. **Zero bottom dead zone + `#1440` corner clearance:**
   - Remove `.pb(rems(8. / 16.))` around `CodeView` / `UnifiedDiffView` in `UnifiedViewer::render` while keeping `.pb(rems(8. / 16.))` on Rendered Markdown, Image, SVG, and placeholder bodies.
   - In `CodeView` / `UnifiedDiffView`: when horizontally overflowing, place the `16 px` horizontal scrollbar flush to the bottom rim (horizontally inset `>= 10 px` from bottom-left and `>= 12 px` from bottom-right corners so thumb/rail clear the `10 px` card corner arcs), with text/selection/diff tints/**Mark viewed** stopping above it. When not horizontally overflowing, reserve `8 px` bottom clearance inside Code/Diff so square fills clear the rounded corners (`#1440`) and render no horizontal scrollbar. Keep the vertical scrollbar bottom above the `16 px` / `8 px` bottom band.
4. **Docs & regression alignment:** Update `docs/guide/guides/chats-and-windows.md`, `docs/guide/zh-CN/guides/chats-and-windows.md`, and `docs/tests/regression/workspace.md` (`WS-FILES-11`).
5. **Explicit non-goals:** Do NOT add a right-edge gradient fade (Option B was rejected), do NOT add word wrap (`#1237`), and do NOT change `ScrollbarKind::App` (sidebar, Settings, selects, trees, mission feed, rendered Markdown) or `ScrollbarKind::Terminal`.

## Validation & handoffs

- **Automated (`coder`):** Update and add tests in `scrollbar.rs`, `code.rs`, `diff/tests.rs`, and `files/tests.rs` covering every item under Verification in the spec, then run `cargo test --locked -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, and `git diff --check`.
- **Code review (`reviewer`):** Inspect the unpushed commit(s) before PR creation; confirm `ScrollbarKind::App` and `ScrollbarKind::Terminal` are unaffected, `#1440` rounded corners stay protected across all viewer body types, and no Option B fade crept in.
- **Live QA (`qa`):** After clean review, acquire `script/qa-lock acquire --timeout 540`, run the 4 live checks from `docs/features/1801-viewer-inset-and-scrollbars.md` in dark & light modes (plus 150% zoom and `WS-SCROLL-01` / rendered-Markdown sanity) on the development app, record results with screenshot evidence in `docs/tests/runs/1801-viewer-inset-and-scrollbars-mac.md`, clean up only QA-created temp folders/sessions, and release `script/qa-lock release`.
- **PR handoff:** Fold this brief into the implementation commits before pushing, open a non-draft PR against `main` (`Fixes #1801`, labels `frontend-only`, `risk-medium`, `reviewed` from reviewer, and `needs-live-test` removed once macOS live checks pass — or kept if any required check fails/is blocked), and drive CI green on both macOS and Windows.

## Authorization

Approved crew: `neon trio` (`coder`, `reviewer`, `qa`). The crew is authorized to commit on `feat/1801-viewer-inset-and-scrollbars`, push, open the pull request against `main`, and drive CI green. Do not merge; Jason reviews and merges.
