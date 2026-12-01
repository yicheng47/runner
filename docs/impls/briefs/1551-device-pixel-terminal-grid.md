# #1551 — Device-pixel terminal grid and grid-locked rendering (PR #1554)

## Starting point

- **Pull request / issues:** Resume existing draft PR [#1554](https://github.com/yicheng47/runner/pull/1554) (do not open a duplicate PR). Completes [#1551](https://github.com/yicheng47/runner/issues/1551) and [#1549](https://github.com/yicheng47/runner/issues/1549).
- **Authoritative spec:** `docs/features/1551-device-pixel-terminal-grid.md` (already on this branch at `67fab209`). Follow every decision and verification item in that spec; escalate only on a genuine spec contradiction.
- **Branch:** `feat/1551-device-pixel-terminal-grid` (tracking `origin/feat/1551-device-pixel-terminal-grid`, head `67fab209`, based on `origin/main` `8d101a15`).
- **Worktree:** `/Volumes/samsung/repos/yicheng47/runner/.worktrees/feat-1551-device-pixel-terminal-grid`
- **Isolation:** keep root checkout on `main`; use this worktree's own `target/` (no shared `CARGO_TARGET_DIR`). Sibling worktrees `.worktrees/fix-1404-wrapped-paste-draft-hold` (active `#1404` mission), `.worktrees/fix-1365-windows-npm-shim-unwrap`, `.worktrees/fix-818-terminal-round-trips`, and `.worktrees/preview` exist on disk; do not touch them or assume unmerged changes landed. Avoid running heavy workspace-wide test suites concurrently with `#1404`.

## Scope and non-goals

Implement PR B from `docs/features/1551-device-pixel-terminal-grid.md` entirely inside `crates/runner-app/` (zero GPUI patches, zero `runner-terminal` / `runner-daemon` / protocol changes):

1. **Authoritative `DeviceGrid` (`crates/runner-app/src/terminal/grid.rs`):** integer `cell_w_dp` / `cell_h_dp` (`.round()`), snapped `origin_x_dp` / `origin_y_dp` (`round_half_toward_zero`), origin-independent `cols` / `rows` (`None` on zero/sub-pixel bounds), `dp_to_px`, `span_bounds`, `cell_rect_dp`, `kitty_dest_rect_dp`, `viewport_cell`, `cell_and_side`, and SGR-Pixels (`1016`) mouse mapping. Share sizing across `element.rs`, `resize.rs`, `control.rs`, `surfaces/remote_client/workspace/render.rs`, `surfaces/chat/attachment.rs`, `surfaces/mission_workspace/attach.rs`, and `surfaces/agent_update.rs`.
2. **Grid-locked glyph painting preserving `calt` ligatures (Option C in `element.rs`):** shape ASCII spans via `layout_line` with font-only `TextRun`s + per-span `Vec<Hsla>`, paint via `paint_glyph`/`paint_emoji` at `col_x_dp(span.col + g.index)` (preserving multi-glyph cluster deltas and `+ g.position.y`) inside one text-only `window.paint_layer` (never backgrounds, procedural cells, Kitty images, or cursor). Snap per-layout baseline/underline/strikethrough Y once in dp; paint decorations as grid-column runs (`dp_to_px((col_end - col_start) * cell_w_dp)`), removing `painted_cell_text`'s dummy-space hack while keeping underlined procedural cells procedural and skipping `Flags::HIDDEN`. Isolate focused block cursor cells (`focused && shape == CursorShape::Block`, independent of blink) from surrounding ASCII spans and shape the cursor glyph alone. Anchor IME marked text and `TerminalInputHandler` bounds to `DeviceGrid`.
3. **Grid-indexed quads (`element.rs`):** merge backgrounds, selections, find highlights, and cursor by `(row, col_start..col_end)` via `DeviceGrid::span_bounds` (removing `last.right() == quad_bounds.left()` and `+=` drift).
4. **Integer `CellRectDp` procedural glyphs (`glyphs.rs`):** pass `CellRectDp` + `scale_factor` into `ProceduralCell::new`, delete `snapped_cell_bounds`, move `AxisBounds`/`octant_bounds`/`scale_area` to floor-anchored integer dp, keep `glyph_data.rs` strings and per-cell `with_content_mask`, and update affected octant/Powerline goldens deliberately.
5. **1:1 Kitty graphics (`graphics.rs`):** map placements 1:1 in integer dp when `session_cell == (cell_w_dp, cell_h_dp)` (proportional dp scaling when mismatched), returning `dest_bounds` verbatim when uncropped for GPUI's `visible_bounds == image_bounds` fast path.
6. **Technical docs:** update `docs/tech/terminal-rendering.md` and `docs/tech/gpui-rendering.md`.

**Non-goals:** `#1154` Windows Nerd Font fallback (separate PR A), `#840` row-level caching / `ScreenRow`, `#1248` unrelated `element.rs` split, `glyph_data.rs` rewrite or removing per-cell `with_content_mask`, `docs/guide/`, Settings UI, GPUI patches, or crates outside `runner-app`.

## Read first

- `docs/features/1551-device-pixel-terminal-grid.md`
- `crates/runner-app/src/terminal/element.rs`, `glyphs.rs`, `graphics.rs`, `resize.rs`, `control.rs`
- `crates/runner-app/src/surfaces/remote_client/workspace/render.rs`, `surfaces/chat/attachment.rs`, `surfaces/mission_workspace/attach.rs`, `surfaces/agent_update.rs`
- `docs/tech/terminal-rendering.md` and `docs/tech/gpui-rendering.md`

## Validation and handoffs

- **`@coder`:** implement all automated tests in `docs/features/1551-device-pixel-terminal-grid.md` (`DeviceGrid` scale/origin snap sweep, origin-independent sizing, 120-col single background quad, even/odd procedural-vs-background dp parity, `calt` ligatures + blink-independent block-cursor span isolation + multi-glyph clusters + grid decorations + non-ASCII/CJK/combining/emoji alignment, `#1549` 1:1 `144×100` Kitty + SGR-Pixels `1016` mouse, and shared sizing callers). Run `cargo test -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `git diff --check`, and `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` for new async/daemon tests. Do not launch the dev app. Hand off clean commit SHA(s) to `@reviewer`.
- **`@reviewer`:** review against every decision in `docs/features/1551-device-pixel-terminal-grid.md` (`DeviceGrid` snap invariants, Option C text-layer isolation, ligature + block cursor isolation, decoration widths, `CellRectDp` floor anchors, Kitty uncropped fast path, sizing caller parity, docs, and scope discipline). Name the reviewed SHA and macOS live checks in the clean review; after PR #1554 is updated, add `reviewed` and post the reviewed SHA on PR #1554.
- **`@qa`:** after clean review, acquire `script/qa-lock` (`script/qa-lock acquire --timeout 540`; sibling `#1404` may contend, wait cleanly with bounded calls). Check `runner-dev session list --json` first and preserve pre-existing user dev sessions untouched (if unrelated user sessions stay running after QA archives its own sessions and closes its QA window, release `script/qa-lock` without stopping the user's daemon). Run the spec's macOS live checks on the worktree `make run` build:
  1. `#1551` seams on macOS `2.0×` split panes & `125%` zoom (full-width ANSI bands, adjacent differently-colored statusline spans, full-block `█`/box-drawing on even & odd rows).
  2. `TERM-RENDER-06` Powerline (`U+E0B0`) joins with colored backgrounds.
  3. Ligatures (`-> => != === <= <> := ::`) + block cursor on every cell of `->` and `===` (no spacers, stubs, or hover/find/blink flicker).
  4. `#1549` native `144×100` alternating 1-px red/green stripe Kitty RGB (`f=24`) image verified crisp 1:1 at physical DPI.
  5. Origin-independent sidebar/split resize + `TERM-RENDER-01/02/05`, `TERM-RESIZE-01`, `TERM-SET-02` (`1.0->1.6->1.0`), `TERM-FIND-01`, `TERM-IME-01`.
  6. Record results & screenshots in `docs/tests/runs/1551-device-pixel-terminal-grid-mac.md`, noting pending Windows `100%`/`125%`/`175%` checks (`needs-live-test` stays on PR #1554) and Linux fractional-scaling gap. Clean up only QA-created sessions/fixtures and release `script/qa-lock`.

## Authorization

Approved crew: **neon trio** (3 agents: Antigravity coder, Codex reviewer, Codex qa). After clean review and clean macOS live QA, fold this brief into implementation commit(s) (clean history on `origin/main`), push `feat/1551-device-pixel-terminal-grid` updating PR #1554, mark it ready (`gh pr ready 1554`), update title/body (`Fixes #1551`, `Fixes #1549`, `Refs #1154, #840, #1248`, macOS QA results, pending Windows checks), update labels (remove `no-behavior-change`, `risk-low`; add `frontend-only`, `risk-high`, `needs-live-test`, and `reviewed` via `@reviewer`), and drive CI green across all required targets. Do not merge.
