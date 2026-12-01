# 1551 — Device-pixel terminal grid and grid-locked rendering

Tracking issue: [#1551](https://github.com/yicheng47/runner/issues/1551). Also resolves [#1549](https://github.com/yicheng47/runner/issues/1549) (1 px Kitty image scaling drift at fractional DPI/zoom). Related work split out by design: [#1154](https://github.com/yicheng47/runner/issues/1154) (Windows Nerd Font fallback boxes with installed fonts — independent small Windows-only PR), [#840](https://github.com/yicheng47/runner/issues/840) (busy-chat CPU — row-level caching deferred until profiled), and [#1248](https://github.com/yicheng47/runner/issues/1248) (`element.rs` decomposition — separate `no-behavior-change` PR). Builds on [#1508](https://github.com/yicheng47/runner/issues/1508) (`libghostty-vt` `RenderState`) and [#1489](https://github.com/yicheng47/runner/issues/1489) (Kitty graphics and pixel geometry). No new UI chrome and no Pencil frame.

Code references are to `main` at `8d101a15` (2026-12-01, `v0.21.0`) and pinned `gpui-pre` `0.3.14` (`gpui-pre-windows` `0.3.14`, `gpui-pre-apple` `0.3.14`, `gpui-pre-wgpu` `0.3.14`). All changes for `#1551` and `#1549` stay inside `crates/runner-app/` (`frontend-only`, outside `core-review`), with zero GPUI patches and zero `runner-terminal` / `runner-daemon` / protocol changes. Because the change alters how every terminal cell, background, procedural border, ligature, and Kitty image renders on screen, its implementation pull request carries `risk-high` and `needs-live-test`.

## Motivation and root-cause analysis

Runner's terminal renderer currently paints on top of GPUI's general-purpose UI primitives (`paint_quad`, `TextSystem::shape_line`, `PathBuilder`, `paint_image`) in **unsnapped logical `f32` pixels**. That single choice is the shared root cause behind fractional-DPI seams (`#1551`), odd-row procedural alignment divergence, and 1-px Kitty image resampling drift (`#1549`) across Windows, macOS, and Linux.

### 1. One structural bottleneck forces the entire grid off integer device pixels

Native GPU terminals (Ghostty, Alacritty, WezTerm, Kitty) establish **one authoritative integer device-pixel grid** (`origin_dp`, `cell_w_dp`, `cell_h_dp`) up front and paint every primitive — backgrounds, selections, cursors, box-drawing, images, and glyphs — in that coordinate system.

Runner does not, because `TerminalElement::prepaint` (`crates/runner-app/src/terminal/element.rs:1981-1998`) paints multi-character ASCII spans through GPUI's `ShapedLine::paint`:

- `ShapedLine::paint` advances each ASCII glyph by the font's raw floating-point `em_advance` (for JetBrains Mono, `0.6 × font_size`: `7.8` logical px at 13 px, `10.8` logical px at 15 px × 1.2 zoom). GPUI's `force_width` option (`gpui-pre-0.3.14/src/text_system/line_layout.rs:752-775`) only snaps glyphs when drift exceeds `1.0` logical px, so it cannot enforce a sub-pixel cell stride.
- To prevent long shaped ASCII runs from drifting off their background, selection, and cursor columns, `TerminalElement` is forced to keep `cell_width = text_system.em_advance(font_id, font_size)` (`element.rs:1402-1404`) as an unsnapped, non-dyadic `f32`.
- Once the grid unit is fractional in device pixels (`7.8 × 1.25 = 9.75` dp, `10.8 × 1.75 = 18.9` dp, `7.8 × 2.0 = 15.6` dp), cells cannot have uniform physical width, grid edges land on exact `.5` device-pixel boundaries, every column lands on a different subpixel phase (`SUBPIXEL_VARIANTS_X = 4` in `gpui-pre-0.3.14/src/window.rs:5306`), and each subsystem invents its own incompatible rounding workaround.

### 2. Six subsystems, four incompatible rounding rules

Every visual primitive in a terminal pane currently computes and snaps coordinates differently:

| Subsystem | Current coordinate math (`main` at `8d101a15`) | Effective device-pixel rounding | Failure mode |
| :--- | :--- | :--- | :--- |
| **Cell backgrounds** (`element.rs:1744-1764`) | Unsnapped logical `f32`; merges when `last.right() == quad_bounds.left()` and extends via `last.size.width += quad_bounds.size.width` | GPUI `Window::snap_bounds` → `round_half_toward_zero(logical * scale)` (`gpui-pre-0.3.14/src/window.rs:3692`, `util.rs:130`) | **#1551**: repeated `+=` drifts by 1+ ULP from `origin + cell_width * col`, splitting a uniform 120-col bar into 40–48 quads on **all** OSes. Whenever a split straddles a `.5` dp boundary, the left quad rounds to `N` and the right to `N + 1`, opening a 1-dp vertical seam. |
| **Selections & find matches** (`element.rs:938-951`, `:1676-1727`) | Merged by grid `(row, col)` (avoiding splits), but still unsnapped logical `f32` and still extends width via `+=` | GPUI `round_half_toward_zero` | Right edge still accumulates `f32` drift relative to `origin + cell_width * end_col` and disagrees with procedural cells at `.5` dp edges. |
| **Row height** (`element.rs:55-57`, `:1405`) | `(font_size * line_height_factor).round()` in **logical** px (default `13 × 1.4 = 18.2 → 18.0`) | Still fractional in device pixels at `1.25×` (`22.5` dp) and `1.75×` (`31.5` dp) | Rows alternate 22/23 dp (or 31/32 dp), and **every odd row edge lands on an exact `.5` dp boundary**. |
| **Procedural glyphs** (`glyphs.rs:171-194`, `:411-470`) | `snapped_cell_bounds` snaps via `(v * scale).round() / scale`, then `AxisBounds::from_logical` re-multiplies and `.round()`s, then `bounds_from_device_pixels` divides by `scale` again before GPUI re-multiplies | Rust `f32::round()` (**half-away-from-zero**) + `.floor()` internal anchors, then GPUI `round_half_toward_zero` | **Latent 1-dp vertical mismatch on every odd row** at Windows `1.25×` and `1.75×` with default 13 px (`line_height = 18`): at `origin_y = 40`, row 1 sits at `58 × 1.25 = 72.5` dp — background/selection/cursor quads round to `72` dp (`round_half_toward_zero`), while `snapped_cell_bounds` rounds procedural glyphs (`█`, box-drawing) to `73` dp (`.round()`). Same horizontally on macOS `2.0×` at 125% zoom (`9.75 × 2.0 = 19.5` dp, disagreeing on 60 of 120 columns). |
| **Kitty images & SGR-Pixels mouse** (`resize.rs:175-184`, `graphics.rs:595-648`, `element.rs:1002-1031`) | `device_cell_size` rounds `(cell_width * scale).round()` to integer `u16` (e.g. `10.8 × 1.75 = 18.9 → 19` dp) and reports it to the PTY; `prepare_paint_bands` rescales by `sx = viewer_cw / session_cell.width` (`10.8 / 19`) | Rendered cell (`18.9` dp) ≠ reported PTY cell (`19` dp) | **#1549**: native-size Kitty placements systematically shrink/stretch by `(viewer_cw * scale) / round(viewer_cw * scale)` (e.g. `144 × 18.9 / 19.0 = 143.24 → 143` dp), resampling 1-px stripes into blended color. SGR-Pixels mouse inherits the same ratio skew. |
| **Pane origin** (`bounds.origin`) | Taken directly from Taffy layout in unsnapped logical `f32` | None | Split panes or app zoom can place `bounds.left()` on `.25`/`.75`, exposing 1-dp background seams even on macOS Retina `2.0×` (e.g. 9 seams on a 120-col bar at `.25` origin) and non-Retina `1.0×` displays. |

### 3. Cross-platform impact (not Windows-only)

Exact IEEE-754 `f32` simulation of the current `backgrounds` merge loop and GPUI's `round_half_toward_zero` confirms:

- **Quad splitting happens on all platforms** — at default 13 px JetBrains Mono (`cell_width = 7.8`), a 120-column uniform background splits into 40–48 quads on macOS `2.0×`, Linux, and Windows alike.
- **Windows `1.25×` and `1.5×` (and Linux fractional scales)** expose 6–8 visible 1-dp seams even on integer pane origins with defaults.
- **macOS `2.0×` Retina** hides the seam on integer origins with 13 px defaults (`15.6` dp never hits `.5`), **but reproduces 9 seams** when a split pane lands on a `.25`/`.75` logical origin (14 px @ 100%, 13 px @ 120%, 15 px @ 110%), reproduces seams on `1.0×` external monitors with zoomed fonts, and triggers the procedural-vs-background `.round()` disagreement on 60 of 120 columns at 125% app zoom (`19.5` dp).

## Scope

This spec covers the root `DeviceGrid` fix for `#1551` and `#1549` (PR B), plus documents the converged standalone design for `#1154` (PR A) so the two independent missions stay aligned:

### In scope for this branch (`#1551` + `#1549`, PR B)

1. **One authoritative integer device-pixel grid (`DeviceGrid`)** with origin-independent size-only `cols`/`rows`, shared by resize reporting (`TerminalElement`, `terminal/control.rs`, `surfaces/remote_client/workspace/render.rs`, and initial-size estimators), backgrounds, selections, find highlights, cursor, underlines/strikethroughs, procedural glyphs, Kitty graphics, SGR-Pixels mouse, and hit-testing.
2. **Grid-locked glyph painting preserving `calt` ligatures** built directly on GPUI `0.3.14`'s public `TextSystem::layout_line`, `Window::paint_glyph`, `Window::paint_emoji`, `Window::paint_underline`, and `Window::paint_strikethrough` APIs (zero GPUI patches). ASCII spans continue shaping through GPUI's cached `layout_line` with font-only runs, and glyphs paint directly at integer device-pixel columns (`subpixel_variant.x == 0`) inside one text-only `window.paint_layer`.
3. **Integer device-pixel procedural cells (`CellRectDp`)** passed directly into `glyphs.rs`, moving `AxisBounds`, `octant_bounds`, and `scale_area` onto integer device pixels with floor anchors while keeping `glyph_data.rs`'s xterm.js-derived string definitions and per-cell `with_content_mask` intact.
4. **Exact 1:1 device-pixel Kitty graphics placements and SGR-Pixels (`1016`) mouse mapping** whenever `session_cell == (cell_w_dp, cell_h_dp)`.

### Split out or out of scope

- **Windows Nerd Font fallback ([#1154](https://github.com/yicheng47/runner/issues/1154)) — separate PR A (`risk-medium`).** `#1154` does not depend on `DeviceGrid`: `ShapedLine` already derefs to `Arc<LineLayout>`, and non-ASCII cells are already shaped one cell at a time (`element.rs:1830-1905`). Splitting it into its own small Windows-gated (`cfg(windows)`) PR keeps Windows icon QA isolated from the `DeviceGrid` diff. Converged PR A design:
  - Gate retry on a static `OnceLock` cmap built once from the embedded `JETBRAINS_MONO_FONTS[0]` bytes via `ttf-parser` (`0.25.1` is already in `Cargo.lock`), skipping variation selectors (`FE00–FE0F`, `E0100–E01EF`) and ZWJ so CJK and other uncovered codepoints never probe twice; never retry when `U+FE0F`, `is_emoji`, or a wide emoji is present.
  - Detect primary coverage with a **reference-glyph probe** `layout_line("M" + grapheme)` rather than `GlyphId(0)` (which misses EUDC / `Segoe MDL2 Assets` / `Segoe UI Symbol` fallbacks) or `FontId`/family comparisons (which fail on Windows variable fonts like `Cascadia Code` / `Cascadia Code NF` where `DrawGlyphRun` can return a named-instance `IDWriteFontFace` pointer absent from `font_info_cache` in `direct_write.rs:1326-1352`). Primary covers the cell iff the base codepoint's glyph has `run.font_id == m_run.font_id && glyph.id != 0` (judging by the base glyph, not trailing variation-selector runs).
  - On a primary miss, run the same probe with a `BUNDLED_FONT`-first `Font` (same weight, style, and fallbacks), adopt it when its base glyph matches its `"M"` face with `glyph.id != 0`, cache the chosen-font decision globally per `(requested FontId, grapheme)` (bounded, clear-on-overflow), and paint with normal per-cell shaping. Gate strictly to `cfg(windows)` so macOS CoreText registration (`fonts.rs:65-101`) is untouched and cannot trigger a `#730`-style PostScript-name collision.
  - Follow up upstream in Zed/GPUI with the 1-argument root fix: pass the custom font collection in `builder.AddMapping` (`gpui-pre-windows/src/direct_write.rs:329-336`) for bundled families.
- **Compile-time typed `glyph_data.rs` rewrite and removing per-cell `with_content_mask` (dropped).** GPUI stores `content_mask` inside every primitive (`scene.rs:549-559`) and sorts batches by `(order, texture_id)`, not by `content_mask` (`scene.rs:310-325`), so per-cell masks do not break GPU batching while protecting neighboring cells from anti-aliased path bleed. Rewriting 522 xterm.js-generated strings breaks provenance without a profile (`lyon` tessellation in `PathBuilder::build` is the likelier cost if procedural glyphs ever appear in a profile; if profiled later, cache cell-local geometry per `(glyph, cell_w_dp, cell_h_dp)` instead).
- **Row-level render caching and `ScreenRow` snapshots ([#840](https://github.com/yicheng47/runner/issues/840), deferred behind a profile).** `libghostty-vt` forces `RenderDirty::Full` whenever `viewport_pin` changes (`vendor/libghostty-vt/src/terminal/render.zig:1021-1024`), so streaming scroll is always `Full` and `ROW_DATA_DIRTY` (alongside `GHOSTTY_RENDER_STATE_ROW_DATA_ID = 7` in `vendor/libghostty-vt/include/ghostty/vt/render.h:483`) only helps in-place redraws, while restructuring `ScreenData` to `Arc<[Arc<ScreenRow>]>` touches find, links, selection text, `visible_text_state`, `has_visible_text`, hold/frozen state, and `from_terminal_full`. Profile a busy Codex turn under `#840` first: if `TerminalElement::prepaint` dominates, hash each row's cells with a strong hash (SipHash/ahash) on the mirror actor thread in `from_render_state` and key a row-relative cache in `runner-app` on `(row_hash, grid_key, palette_hash, screen_colors_hash, row_find_sig, row_hover_sig)` — which survives scrolling with zero `ScreenData` restructure. Only touch `ROW_DATA_DIRTY` / `ROW_DATA_ID` if actor-thread FFI dominates.
- **`element.rs` decomposition ([#1248](https://github.com/yicheng47/runner/issues/1248)).** Keep structural refactors in a separate `no-behavior-change` PR instead of mixing them into a `risk-high` rendering change. PR B adds `terminal/grid.rs` cleanly without reorganizing unrelated code in `element.rs`.
- **Dedicated GPU streaming texture path for 30+ fps Kitty graphics ([#1548](https://github.com/yicheng47/runner/issues/1548)), daemon/PTY round-trips ([#818](https://github.com/yicheng47/runner/issues/818)), IME composition routing (`terminal/ime.rs`), and Settings UI changes.**

## Decisions

1. **Authoritative integer device-pixel grid (`DeviceGrid`) with origin-independent sizing and zero round-trip drift.** `DeviceGrid` computes integer device-pixel cell dimensions and origin-independent grid dimensions from one shared sizing function:
   - `scale`: finite `scale_factor > 0.0`, fallback `1.0`.
   - `cell_w_dp: u16 = (em_advance * scale).round().clamp(1.0, 1024.0) as u16` — `.round()` matches existing `device_cell_size`, preserves reported PTY pixel sizes, and keeps font-drawn connecting glyphs overlapping by ≤0.5 dp rather than gapping (verified on `JetBrainsMonoNerdFontMono-Bold.ttf` @ 14 px: `em_advance = 8.40` px, bold `'W'` ink bbox `0.20..8.20` = `8.00` px, so `cell_w_dp = 8` at `1.0×` does not collide even `WW`).
   - `cell_h_dp: u16 = (font_size * line_height_factor * scale).round().clamp(1.0, 1024.0) as u16` — snapped in **device pixels**, replacing logical `row_height()` (`element.rs:55-57`), so every row has uniform physical height at `1.0×`, `1.25×`, `1.5×`, `1.75×`, and `2.0×`.
   - **Origin-independent `cols` and `rows`:** `width_dp = (bounds.size.width * scale).floor() as i32`, `height_dp = (bounds.size.height * scale).floor() as i32`; return `None` when `bounds.size.width <= 0.0 || bounds.size.height <= 0.0 || width_dp <= 0 || height_dp <= 0`. Otherwise `cols = (width_dp / i32::from(cell_w_dp)).max(2) as u16` and `rows = (height_dp / i32::from(cell_h_dp)).max(2) as u16`. Computing `cols`/`rows` from pane size rather than `pane_right_dp - origin_x_dp` guarantees that dragging a sidebar or split divider at constant pane width never flips `cols` by ±1 and triggers a SIGWINCH storm, while `cols * cell_w_dp <= floor(width * scale) <= pane_right_dp - origin_x_dp` keeps the last column strictly inside the snapped pane.
   - **Snapped paint origin:** `origin_x_dp = round_half_toward_zero(bounds.left() * scale) as i32`, `origin_y_dp = round_half_toward_zero(bounds.top() * scale) as i32`.
   - **Shared across every sizing site:** `TerminalElement::prepaint`, `crates/runner-app/src/terminal/control.rs:342-362` (non-controller `pane_size` / take-control), `crates/runner-app/src/surfaces/remote_client/workspace/render.rs:157-170` (pre-mount remote pane measurement), and the initial-size estimators in `surfaces/chat/attachment.rs:184-229`, `surfaces/mission_workspace/attach.rs:241-301`, and `surfaces/agent_update.rs:214-223` all route through the same device-pixel sizing helper.
   - **Zero round-trip drift:** Every coordinate handed to GPUI converts via `dp_to_px(dp: i32) -> Pixels { px(dp as f32 / scale) }` and `Bounds::from_corners(...)`. Exact `f32` verification confirms `round_half_toward_zero((k as f32 / scale) * scale) == k as f32` and `paint_glyph`'s `SUBPIXEL_VARIANTS_X = 4` quantization have **0 mismatches** across `k ∈ 0..=16384` (and `-1024..0`) for every integer-percent scale from `100%` to `500%` plus `4/3`, `2.4`, and `2.667`.
   - **User-visible geometry behavior (intentional):** Because `cell_w_dp` rounds in device pixels, column counts now depend on display scale (e.g. 14 px JetBrains Mono has `8.4` logical px advance → `8` dp at `1.0×` vs `17` dp at `2.0×`). Moving a window between a `1×` and `2×` display triggers one clean reflow, and `1.0×` displays (Windows 100%) have up to ±6% cell rounding at 13–14 px. Existing tests such as `row_height_and_pty_rows_follow_the_line_height_setting` (`element.rs:2897`) are updated accordingly.

2. **Grid-locked glyph painting via GPUI `layout_line` + `paint_glyph` / `paint_emoji` (Option C, preserving `calt` ligatures).** Runner already renders JetBrains Mono's `calt` ligatures (`->`, `=>`, `!=`, `===`, `<=`, `<>`, `:=`, `::`) today on macOS, Windows, and Linux because `gpui::font()` leaves `calt` enabled (`direct_write.rs:1638-1661`, CoreText and rustybuzz defaults) and `element.rs:1913,1981` shapes whole ASCII spans. Dropping ligatures would be a user-visible regression. Inspecting `JetBrainsMonoNerdFontMono-Regular.ttf` through CoreText confirms JetBrains Mono implements `calt` ligatures as `(N-1)` empty spacer glyphs (`gid=12607`, zero bbox) plus **one continuous ligature glyph** anchored at the final cell (`idx=2` for `->`, `idx=13` for `===`, negative left overhang `-6.69..6.83` / `-14.49..6.69`), so grid-locked painting keeps ligatures intact with **zero internal seam**.
   - **ASCII spans:** Keep coalescing contiguous simple-ASCII cells on a row into a span, but shape via `window.text_system().layout_line` with **font-only `TextRun`s** (merged whenever resolved `Font` — family, weight, style — matches, using a uniform placeholder color and `underline: None`, `strikethrough: None`). Store a per-span `Vec<Hsla>` of cell colors. Shaping then depends only on `(text, font, font_size)`, so link hover or find stepping never flickers ligatures or busts GPUI's `LineLayoutCache`, while bold/italic and `in_current` bold still break font runs cleanly.
   - **ASCII glyph positioning:** Paint each `ShapedGlyph` directly at `col_x_dp(span.col + g.index)` (with `x_bias = 0` — note `((cell_w_dp - em_adv_dp) * 0.5).round()` is mathematically identically `0` for both `.round()` and `.ceil()` since `|diff| < 1.0`, and a grid-locked ligature's ink extends `(n - 1) * (em_adv_dp - cell_w_dp)` past its cells, at most 1 dp for `===` under `.round()`). If a font/shaper emits multiple glyphs sharing the same `g.index` (multi-glyph cluster), record `cluster_start_x = g.position.x` on the first glyph of that index and paint subsequent glyphs of the same index at `col_x_px + (g.position.x - cluster_start_x)`. Always add `+ g.position.y` for GPOS vertical offsets. Look up color in `O(1)` via `span.colors[g.index]`. Every ASCII column lands on `subpixel_variant.x == 0`, cutting horizontal glyph atlas churn by up to 4× with uniform stem sharpness.
   - **Non-ASCII / wide / combining cells:** Continue shaping per cell via `layout_line` and paint each glyph at `point(col_x_px + g.position.x, baseline_y_px + g.position.y)` — matching `ShapedLine::paint` (`line.rs:547-548,735-742`) identically across macOS, Windows, and Linux for combining marks, wide CJK, and emoji.
   - **Baseline & decoration snapping:** Use each `LineLayout`'s own `ascent` and `descent` (avoiding `font_metrics().descent`, which is negative on both macOS and Windows, and needing no `"M"` probe). Compute `padding_top = (cell_h_px - ascent - descent) / 2.0` and `baseline_offset = padding_top + ascent`; snap once per layout:
     - `baseline_dp = round_half_toward_zero(baseline_offset.0 * scale) as i32`, painting glyphs at `dp_to_px(row_y_dp + baseline_dp) + g.position.y`.
     - `underline_y_dp = round_half_toward_zero(underline_y_offset(cell_h_px, ascent, descent).0 * scale) as i32`.
     - `strikethrough_y_dp = round_half_toward_zero((((ascent.0 * 0.5) + baseline_offset.0) * 0.5) * scale) as i32` (using unsnapped `baseline_offset` inside the formula, matching `line.rs:679`, then snapping once).
   - **Grid-column underlines and strikethroughs:** Coalesce underlines (hovered links + `Flags::ALL_UNDERLINES`, wavy for `UNDERCURL`) and strikethroughs (`Flags::STRIKEOUT`) by `(row, col_start..col_end, style)`, passing `origin = point(dp_to_px(col_x_dp(col_start)), dp_to_px(row_y_dp + deco_y_dp))` and `width = dp_to_px((col_end - col_start) * cell_w_dp)` (explicit integer dp delta, not `dp_to_px(end) - dp_to_px(start)`). This eliminates `painted_cell_text`'s dummy-space shaping hack (`element.rs:1063-1073`), preserves `Flags::HIDDEN` skipping decorations and interior-space hovered-link underlines (excluding trailing padding, tested at `element.rs:3286`), and allows underlined procedural cells to stay procedural with a grid underline overlaid instead of falling back to font shaping (`element.rs:1787`).
   - **Single text-only `window.paint_layer`:** Wrap all terminal glyph sprites (`paint_glyph` / `paint_emoji`) and grid-run underlines/strikethroughs (`paint_underline` / `paint_strikethrough`) in **one** `window.paint_layer`. Because a GPUI layer shares a single draw order and draws by `PrimitiveKind` (`scene.rs:157-175,455-482`), **never** put backgrounds, procedural quads/paths, Kitty images, or the cursor inside this layer. Inside the layer, `Underline` (both underline and strikethrough) draws under sprites, matching `ShapedLine::paint` today. (Minor acceptable tradeoff: adjacent differently-colored overhanging glyphs within the layer sort by atlas texture rather than paint order, affecting only anti-aliased fringe pixels.)
   - **Contextless block cursor cell & span isolation:** When the focused block cursor (`focused && shape == CursorShape::Block`, gated on focus/shape rather than blink visibility so ligatures never flicker on blink ticks) sits on an ASCII cell, both **isolate that cell out of the surrounding ASCII span** (breaking the span before and after the cursor cell, as `herdr-app` and Kitty's `disable_ligatures cursor` do) and shape the cursor's foreground glyph **alone with no surrounding context** (preserving `element.rs:1894`). Without isolating the cell from the underlying span, placing a block cursor on `>` of `->` leaves `-` invisible (JetBrains Mono shaped `-` as empty spacer `gid=12607` while the block cursor painted plain `>`), and placing it on `-` leaves a chopped arrow stub in `>`. Isolating the cursor cell guarantees `[-]` + plain `>` and plain `-` + `[>]`, clipped to the cursor's exact `CellRectDp` mask.

3. **Grid-indexed merging and integer device-pixel bounds for all non-text quads.** Background runs, selections, find highlights, and the cursor all merge strictly by `(row, col_start..col_end)` (dropping `last.right() == quad_bounds.left()` and `+=` width accumulation) and project through `DeviceGrid::span_bounds(row, col_start, col_end)`. Adjacent spans — same color, different colors, or meeting procedural glyphs — share exact integer boundaries `col_x_dp(c)` and `row_y_dp(r)`, making 1-dp seams and overlaps impossible.

4. **Exact 1:1 device-pixel mapping for Kitty graphics and SGR-Pixels mouse (`#1549`).** Because `DeviceGrid`'s `(cell_w_dp, cell_h_dp)` is the exact cell size reported to `runnerd` and stored in `snapshot.session_cell_size()`, the local owning window satisfies `session_cell == (cell_w_dp, cell_h_dp)` by construction:
   - When `session_cell == (cell_w_dp, cell_h_dp)` (or `session_cell == CellSize::ZERO`), placements map **1:1 in integer device pixels**: `dest_x_dp = col_x_dp(viewport_col) + cell_offset_x as i32`, `dest_y_dp = row_y_dp(viewport_row) + cell_offset_y as i32`, `dest_w_dp = pixel_width` (or `grid_cols * cell_w_dp`), and `dest_h_dp = pixel_height` (or `grid_rows * cell_h_dp`).
   - When viewing a remote session whose `session_cell != (cell_w_dp, cell_h_dp)`, coordinates scale in device pixels (`round(px * cell_w_dp / session_cell.width)`) and snap cleanly to integer device-pixel corners.
   - When uncropped (`crop == (0, 0, tex_w, tex_h)`), `image_bounds_for_crop` returns `dest_bounds` verbatim so GPUI's exact float equality fast path `visible_bounds == image_bounds` (`window.rs:5586`) always hits without 1-ULP drift.
   - `viewport_cell`, `cell_and_side`, and SGR-Pixels (`1016`) `session_pixel_position` compute from integer device-pixel pointer offsets relative to `(origin_x_dp, origin_y_dp)` so clicks, drag selections, and mouse coordinates match painted cells and Kitty placements pixel-for-pixel.

5. **Procedural glyphs on integer `CellRectDp` (`glyphs.rs`).**
   - Pass integer `CellRectDp { left, top, right, bottom }` directly from `DeviceGrid` into `ProceduralCell::new`, deleting `snapped_cell_bounds` and its half-away-from-zero `.round()` divergence from GPUI's `round_half_toward_zero`.
   - Move `AxisBounds`, `octant_bounds` (`left_dp + (w_dp * n) / 8`), and `scale_area` onto integer device pixels using **floor** anchors (matching `AxisBounds`'s existing floor convention in `glyphs.rs:419-457`). Update affected octant and `powerline_fills_join_their_cell_edges_at_every_scale` goldens deliberately rather than loosening assertions.
   - Keep `glyph_data.rs`'s xterm.js string table and `ProceduralCell::paint`'s per-cell `window.with_content_mask` unchanged.

## Design

### Module surface (`crates/runner-app/src/terminal/`)

- `grid.rs` (new): `DeviceGrid`, `CellRectDp`, `measure_terminal_grid(...)` (origin-independent size-only `TerminalGridSize`), `dp_to_px`, `span_bounds`, `cell_rect_dp`, `kitty_dest_rect_dp`, `viewport_cell`, `cell_and_side`, and device-pixel mouse mapping.
- `resize.rs`: delegate `terminal_grid_size` / `device_cell_size` to `grid.rs` (or replace callers with `measure_terminal_grid`) while preserving `resolve_size_push` and remote clamping logic.
- `glyphs.rs`: accept `CellRectDp` + `scale_factor` in `ProceduralCell::new`; operate `AxisBounds`, `octant_bounds`, and `scale_area` directly in integer dp.
- `graphics.rs`: compute Kitty placement destinations and crops from `DeviceGrid::kitty_dest_rect_dp`, returning `dest_bounds` verbatim when uncropped.
- `element.rs`: adopt `DeviceGrid`, grid-indexed quad merging, Option C font-only `layout_line` + single text `window.paint_layer` painting, grid-column decorations, contextless block-cursor glyph, and IME cursor-cell bounds from `DeviceGrid`.
- `control.rs`, `surfaces/remote_client/workspace/render.rs`, `surfaces/chat/attachment.rs`, `surfaces/mission_workspace/attach.rs`, `surfaces/agent_update.rs`: use the shared device-pixel sizing helper.

### Key data structures

```rust
// crates/runner-app/src/terminal/grid.rs
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeviceGrid {
    pub(crate) scale_factor: f32,
    pub(crate) origin_x_dp: i32,
    pub(crate) origin_y_dp: i32,
    pub(crate) cell_w_dp: u16,
    pub(crate) cell_h_dp: u16,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CellRectDp {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}
```

### Text layer paint loop (Option C)

```rust
window.paint_layer(|window| {
    for span in &prepaint.ascii_spans {
        let baseline_y_dp = grid.row_y_dp(span.row) + span.baseline_dp;
        for run in &span.layout.runs {
            let mut last_index: Option<usize> = None;
            let mut cluster_start_x = px(0.0);
            for g in &run.glyphs {
                let col_x_px = grid.dp_to_px(grid.col_x_dp(span.col + g.index));
                let x = if last_index == Some(g.index) {
                    col_x_px + (g.position.x - cluster_start_x)
                } else {
                    last_index = Some(g.index);
                    cluster_start_x = g.position.x;
                    col_x_px
                };
                let origin = point(x, grid.dp_to_px(baseline_y_dp) + g.position.y);
                let color = span.colors[g.index];
                if g.is_emoji {
                    let _ = window.paint_emoji(origin, run.font_id, g.id, font_size);
                } else {
                    let _ = window.paint_glyph(origin, run.font_id, g.id, font_size, color);
                }
            }
        }
    }
    for cell in &prepaint.non_ascii_cells {
        let col_x_px = grid.dp_to_px(grid.col_x_dp(cell.col));
        let baseline_y_px = grid.dp_to_px(grid.row_y_dp(cell.row) + cell.baseline_dp);
        for run in &cell.layout.runs {
            for g in &run.glyphs {
                let origin = point(col_x_px + g.position.x, baseline_y_px + g.position.y);
                if g.is_emoji {
                    let _ = window.paint_emoji(origin, run.font_id, g.id, font_size);
                } else {
                    let _ = window.paint_glyph(origin, run.font_id, g.id, font_size, cell.color);
                }
            }
        }
    }
    for u in &prepaint.underlines {
        window.paint_underline(u.origin, u.width, &u.style);
    }
    for s in &prepaint.strikethroughs {
        window.paint_strikethrough(s.origin, s.width, &s.style);
    }
});
```

### Block cursor and IME interaction

- **Block cursor:** Painted at `grid.cell_bounds(cursor_row, cursor_col, cursor_cols)` outside the text layer. When focused with `CursorShape::Block` (independent of blink visibility), its cell is isolated out of the underlying ASCII span so neighboring ligature characters stay plain (never empty spacers or chopped stubs), and its foreground glyph (`cursor_procedural` on `CellRectDp`, or a contextless single-cell `layout_line` painted via `paint_glyph` / `paint_emoji` in `cursor_accent`) clips to the cursor's exact integer device-pixel `Bounds<Pixels>` so the cursor quad and mask agree to the device pixel on every row and scale.
- **IME marked text:** Keeps `ShapedLine` for preedit text, anchored at `grid.cell_origin(cursor_row, cursor_col)` with `grid.cell_height_px()`. `TerminalInputHandler` receives the exact device-snapped cursor cell bounds for candidate window positioning.

## Docs affected

- No user-facing guide pages change.
- Technical docs updated alongside PR B:
  - `docs/tech/terminal-rendering.md` — document `DeviceGrid`, origin-independent sizing, Option C grid-locked `layout_line` + `paint_glyph` / `paint_emoji` painting, grid-column decorations, and `CellRectDp` procedural glyphs.
  - `docs/tech/gpui-rendering.md` — update the Text and Where-the-two-libraries-meet sections for `paint_glyph` and the single text layer.

## Verification

### Automated

- **`DeviceGrid` math & GPUI snap invariants (`runner-app`):**
  - Sweep every integer-percent scale from `100%` to `300%` plus `4/3`, font sizes `8..=32`, zoom `0.8..=1.5`, and integer + fractional pane origins (`.0`, `.25`, `.5`, `.75`): assert that every adjacent pair of background/selection/find/procedural quads snaps under GPUI's `round_half_toward_zero` with **zero 1-dp gaps and zero 1-dp overlaps** both horizontally and vertically, and that `paint_glyph` quantization keeps ASCII columns at `subpixel_variant.x == 0`.
  - Assert that shifting `bounds.origin` at constant `bounds.size` never changes `cols` or `rows`, and that `cols * cell_w_dp <= pane_right_dp - origin_x_dp`.
  - Assert that zero/sub-pixel bounds (`width_dp <= 0` or `height_dp <= 0`) return `None` (`SuppressedUnplaced`).
  - Assert that a 120-column uniform background row produces **exactly 1 quad** (down from 40–48).
  - Assert that every row's procedural cell `CellRectDp` matches its row's background quad top/bottom/left/right device pixels identically on both even and odd rows at `1.25×`, `1.5×`, and `1.75×`, and deliberately update octant / `powerline_fills_join_their_cell_edges_at_every_scale` goldens for floor-anchored integer dp.
- **Grid-locked text, ligatures, cursor, and decorations (`runner-app`):**
  - Assert font-only ASCII shaping runs preserve `calt` ligatures (`->`, `=>`, `!=`, `===`) across hover/find highlight changes without cache churn, handle multi-glyph same-index clusters without stacking, apply per-cell colors in `O(1)`, and isolate the focused block cursor cell out of the surrounding ASCII span (independent of blink phase) so a cursor on `-` or `>` of `->` paints plain `-` and `>` with neither blank spacers nor chopped stubs.
  - Assert grid-run underlines/strikethroughs pass `dp_to_px(end_dp - start_dp)` width, skip `Flags::HIDDEN`, preserve interior-space hovered-link underlines without underlining trailing padding, and keep underlined procedural cells procedural.
  - Assert wide CJK characters, combining accents (`e + U+0301`), VS16 emoji (`U+FE0F`), and text-presentation symbols align to their exact cell columns without skewing subsequent ASCII cells.
- **Kitty graphics 1:1 native scaling & mouse (`runner-app`, `#1549`):**
  - At `1.75×` DPI + `1.2×` zoom (`15 px` font, `1.4` line height) and `1.25×` DPI, assert that a native `144×100` placement on the owning viewer projects to **exact `144×100` device pixels** with `image_bounds == dest_bounds` when uncropped, and that a mismatched remote `session_cell` still scales proportionally without NaN/zero bounds.
  - Verify `viewport_cell`, `cell_and_side`, and SGR-Pixels (`1016`) mouse round-trip pointer coordinates inside native placements to exact pixel indices.
- **Shared sizing callers (`runner-app`):**
  - Verify `TerminalElement`, `control.rs`, and `remote_client/workspace/render.rs` produce identical `TerminalGridSize` across fractional DPIs and zooms; update `row_height_and_pty_rows_follow_the_line_height_setting` (`element.rs:2897`) and `resize.rs` scale-change tests.
- **PR A (`#1154`, separate PR):**
  - Verify static `BUNDLED_FONT` cmap coverage includes Nerd Font PUA icons (`U+F07C`, `U+F418`, `U+E0B0`), excludes CJK, ignores `U+FE0E`, and skips `U+FE0F` / `is_emoji`.
  - Verify the `"M" + grapheme` reference-glyph decision chooses `BUNDLED_FONT` when primary misses and preserves primary when primary covers the base glyph (including variable-font / secondary `FontId` cases).
- **Gates:** `cargo test -p runner-app`, workspace `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `git diff --check`, and `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on any new test exercising daemon/async timers.

### Live checks

Selected per `AGENTS.md` Test Scope because PR B alters how every terminal cell, background, procedural border, ligature, and Kitty image renders on screen. Linux fractional scaling is an explicit test gap (no native Linux fractional-DPI host in the QA loop; covered by automated math sweeps and listed explicitly in the run record).

| Check | Platform | Why |
| :--- | :--- | :--- |
| **#1551 fractional-DPI seams** (feature-specific) | Windows `100%`, `125%`, `175%` DPI (plus macOS `2.0×` split pane & `125%` zoom) | Print full-width ANSI background bands (`printf '\e[48;2;58;59;63m%*s\e[0m\n' "$COLUMNS" ""`), Codex CLI prompt blocks, adjacent differently-colored statusline spans, and full-block `█`/box-drawing rows on even and odd rows. At Windows `100%` also inspect 13 px and 14 px regular/bold text readability. Capture at native physical DPI and verify zero 1-dp vertical or horizontal seams. |
| **TERM-RENDER-06 (Powerline)** | Windows `125%` & macOS `2.0×` | Verify procedural `U+E0B0` Powerline separators meet colored backgrounds cleanly with zero 1-dp seams or overlaps. |
| **Ligatures + block cursor** (feature-specific) | macOS `2.0×` & Windows `100%` / `125%` | Print `-> => != === <= <> := ::`; verify ligatures render cleanly with zero gaps, hover/find doesn't flicker them, and move the block cursor onto every character of `->` and `===` to verify a plain character renders inside the cursor block. |
| **#1549 native Kitty 1:1 pixels** (feature-specific) | Windows `175%` DPI @ `120%` zoom, macOS `2.0×` | Emit a native `144×100` alternating 1-px red/green stripe Kitty RGB image (`f=24`). Capture at physical DPI and verify exact `144×100` device pixels with crisp `#FF0000`/`#00FF00` columns and zero blended resampling. |
| **Origin-independent resize & display move** (feature-specific) | macOS & Windows | Drag the sidebar or a split divider while keeping a terminal pane at constant width: verify `cols` does not flip. Move a window between a `1×` and a `2×` display (where available): verify one clean resize with no thrash. |
| **TERM-RENDER-01 / 02 / 05** | macOS & Windows | Colored agent TUI turns, alternate screen, box-drawing, mouse hit-testing, tabs, colored underlines/undercurls, combining accents, and underlined procedural cells stay crisp and grid-aligned. |
| **TERM-RESIZE-01 / TERM-SET-02 / TERM-FIND-01 / TERM-IME-01** | macOS & Windows | Window/split resize, line height `1.0 → 1.6 → 1.0`, Cmd+F / Ctrl+Shift+F highlights and current-match outline, and IME marked-text preedit / candidate window stay anchored to `DeviceGrid`. |
| **PR A (`#1154`) Windows Nerd Font fallback** (separate PR) | Windows | Switch Settings → Terminal → Font family across Consolas, Cascadia Code, and Cascadia Code NF, printing `printf '   中文 漢字 │├──┤\n'`: verify Consolas and Cascadia Code show bundled Nerd Font icons (zero boxes), Cascadia Code NF keeps its own icons, and CJK still renders cleanly. |
