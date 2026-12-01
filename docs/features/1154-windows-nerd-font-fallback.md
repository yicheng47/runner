# 1154 — Windows Nerd Font fallback for installed terminal fonts

Tracking issue: [#1154](https://github.com/yicheng47/runner/issues/1154). Companion to [#1551](https://github.com/yicheng47/runner/issues/1551) (device-pixel terminal grid, PR [#1554](https://github.com/yicheng47/runner/pull/1554)), intentionally split into its own small, independent pull request because it does not depend on `DeviceGrid` and needs isolated Windows live QA across installed fonts. No new UI chrome and no Pencil frame.

Code references are to `main` at `8d101a15` (2026-12-01, `v0.21.0`) and pinned `gpui-pre` `0.3.14` (`gpui-pre-windows` `0.3.14`). All runtime changes stay inside `crates/runner-app/` behind `cfg(windows)` (`frontend-only`, outside `core-review`), with zero GPUI patches and zero `runner-terminal` / `runner-daemon` / protocol changes. The implementation pull request carries `frontend-only`, `risk-medium`, and `needs-live-test` (Windows).

## Problem and root cause

When a Windows user chooses an installed terminal font such as **Consolas** or **Cascadia Code** in **Settings → Terminal → Font family**, Nerd Font icons (`U+E0B0`, `U+F07C`, `U+F418`, etc.) render as missing-glyph boxes (or unrelated Windows EUDC / `Segoe MDL2 Assets` glyphs on localized systems), even though `#1143` already places bundled `JetBrainsMono Nerd Font Mono` (`BUNDLED_FONT`) first in `TerminalFontFamily::resolved_font` (`crates/runner-app/src/app_settings.rs:112-124`).

In `gpui-pre-windows` `0.3.14`:

- `DirectWriteState::add_fonts` (`src/direct_write.rs:248-284`) loads bundled fonts into `self.custom_font_collection`.
- `DirectWriteState::select_and_cache_font` (`src/direct_write.rs:202-246`) resolves primary fonts across `[&self.custom_font_collection, &self.system_font_collection]`, so `BUNDLED_FONT` works whenever it is the **primary** font.
- `DirectWriteState::generate_font_fallbacks` (`src/direct_write.rs:286-342`, called at `:392`) resolves every fallback family name strictly against `system_font_collection.GetFontSet()` and passes `None` for the font collection in `builder.AddMapping(..., None, ...)` (`:329-336`). Because `JetBrainsMono Nerd Font Mono` lives only in `custom_font_collection`, DirectWrite skips it completely and falls through to `Microsoft YaHei`, `Segoe UI`, `Segoe UI Symbol`, and `GetSystemFontFallback()`.

macOS had an analogous CoreText cascade gap that `#1143` solved by registering the bundled faces with CoreText at launch (`register_bundled_font_for_fallback` in `crates/runner-app/src/terminal/fonts.rs:65-101`). Windows has no equivalent yet.

### Why naive detection triggers fail on Windows

Two tempting fallback triggers both break on real Windows setups:

- **Checking only `GlyphId(0)` (`.notdef`) fails:** Primary and symbol fonts carry `TERMINAL_FONT_FALLBACKS` (`Microsoft YaHei`, `Segoe UI`, `Segoe UI Symbol`) plus DirectWrite's `GetSystemFontFallback()`. On Windows (especially Chinese/CJK locales with EUDC font linking, or with `Segoe MDL2 Assets` / `Segoe Fluent Icons` covering `U+E700..=U+F8FF`), DirectWrite frequently substitutes a non-zero glyph from a system font rather than `GlyphId(0)`, bypassing `BUNDLED_FONT` and breaking `#1143`'s intended `primary → BUNDLED_FONT → platform fallbacks` order.
- **Comparing `run.font_id == primary_font_id` or `TextSystem::get_font_for_id(run.font_id)` fails on variable fonts:** In `gpui-pre-windows` `direct_write.rs:1326-1352`, when `DrawGlyphRun` receives an `IDWriteFontFace` pointer absent from `font_info_cache` (such as a named instance of variable **Cascadia Code** / **Cascadia Code NF**, where GPUI created its cached face via `FontSet::GetMatchingFonts(...).GetFontFaceReference(0)` while `IDWriteTextLayout` matched through the collection), GPUI builds a fresh `FontId` via `font_face_to_font` with `fallbacks: None` that `TextSystem::font_ids_by_font` never sees (`get_font_for_id` returns `None`). Both checks would falsely report a primary miss and overwrite **Cascadia Code NF**'s own icons with `BUNDLED_FONT`.

## Scope

### In scope

1. Windows-only (`cfg(windows)`) `BUNDLED_FONT` fallback decision and per-cell retry inside `crates/runner-app/src/terminal/`, wired directly into today's single-cell non-ASCII shaping path (`element.rs:1830-1905`) without requiring `DeviceGrid`.
2. Static `BUNDLED_FONT` cmap coverage table built once from the embedded `JETBRAINS_MONO_FONTS[0]` bytes via `ttf-parser` (`0.25.1`, already locked in `Cargo.lock`).
3. Reference-glyph coverage probe (`layout_line("M" + grapheme)`) with a bounded global `(FontId, grapheme)` decision cache so hot frames pay zero extra shaping.

### Out of scope

- **macOS and Linux fallback paths.** macOS already gets `BUNDLED_FONT` via CoreText registration (`fonts.rs:65-101`, tested at `:143`); reshaping on macOS risks a `#730`-style PostScript-name collision where a probe registers a different face under a shared PostScript name. Linux resolves bundled faces through `fontdb` in `cosmic-text`. Keep the runtime retry strictly `cfg(windows)` (pure coverage/decision helpers remain platform-independent so unit tests run on every OS).
- **Patching GPUI in this PR.** The upstream root fix is a one-argument change in `gpui-pre-windows` (`direct_write.rs:329-336`: pass `custom_font_collection` in `builder.AddMapping` for bundled families). File/send that upstream to Zed separately; Runner keeps this self-contained fallback until a `gpui-pre` bump carries it.
- **`DeviceGrid` / fractional-DPI rendering (`#1551`, `#1549`).** Handled independently in PR [#1554](https://github.com/yicheng47/runner/pull/1554).

## Decisions

1. **Gate retries with a static `BUNDLED_FONT` cmap (`ttf-parser`).** Add `ttf-parser = "0.25"` to `crates/runner-app/Cargo.toml` (already locked at `0.25.1` in `Cargo.lock`) and parse `crate::assets::JETBRAINS_MONO_FONTS[0]` once in a `OnceLock` (all four bundled JetBrains Mono Nerd Font Mono faces share identical Unicode/Nerd Font cmap coverage). A non-ASCII cell grapheme is eligible for bundled fallback only when:
   - The primary terminal font family is not already `BUNDLED_FONT`.
   - The grapheme does not contain `U+FE0F` (emoji presentation selector), is not a wide emoji cell, and none of its shaped glyphs have `is_emoji == true`.
   - Ignoring variation selectors (`U+FE00..=U+FE0F`, `U+E0100..=U+E01EF`) and ZWJ (`U+200D`), the grapheme has at least one remaining codepoint and **every** remaining codepoint (base + combining marks) exists in `BUNDLED_FONT`'s cmap (`face.glyph_index(ch).is_some()`). This ensures CJK (`中文`, `漢字`) and any character `BUNDLED_FONT` cannot draw never trigger a second shape call.

2. **Detect primary and bundled coverage using a reference-glyph probe (`layout_line("M" + grapheme)`).** For an eligible cell on `cfg(windows)`:
   - Probe `text_system.layout_line(format!("M{grapheme}"), font_size, &[run_for(requested_font)], None)`.
   - Locate the `FontId` of the `'M'` glyph (`index == 0`) and the glyph(s) at the base codepoint's byte offset (`index == 1`, immediately after `'M'`).
   - Primary covers the cell iff the base glyph(s) are non-empty, non-emoji, have `glyph.id != GlyphId(0)`, and share `run.font_id == m_run.font_id`. Because `'M'` and `grapheme` are shaped inside the same `IDWriteTextLayout` with the same font face, even a variable-font named-instance face (`Cascadia Code NF`) inserts its face pointer into `font_info_cache` on `'M'` and hits the exact same `FontId` on `grapheme` — regardless of whether DirectWrite splits them into separate runs by script. Judging by the **base** glyph avoids rejecting a valid result when DirectWrite splits a trailing variation selector (`U+FE0E`) into another run.
   - If primary does not cover the cell, run the same `"M" + grapheme` probe using a `BUNDLED_FONT`-first `Font` (same `weight`, `style`, and `fallbacks`, with `family = BUNDLED_FONT`). Choose `BUNDLED_FONT` iff its base glyph matches its `'M'` run's `font_id` with `glyph.id != GlyphId(0)`; otherwise keep the original `requested_font`.

3. **Paint normally with the chosen `Font` and cache decisions globally.**
   - Store a bounded global decision cache (e.g. `4,096` entries, clear-on-overflow) keyed by `(requested_font_id: FontId, grapheme: SmallString/String) -> FallbackChoice { Primary, Bundled }`.
   - `TextSystem::add_fonts` clears font resolution (`text_system.rs:301-306`), so old `FontId` keys simply become orphaned without needing a private `font_generation` counter. Bold, italic, and `wants_text_presentation` (`symbol_font` vs `base_font`) already produce distinct `requested_font_id`s.
   - When `FallbackChoice::Bundled` is selected, shape the cell (and its focused block-cursor glyph if under a block cursor) using the `BUNDLED_FONT`-first `Font` via the existing `shape_line` / `layout_line` path. Because `ShapedLine` derefs to `Arc<LineLayout>`, this works cleanly both before and after PR `#1554` lands.

## Design

### Touch points (`crates/runner-app/`)

- `Cargo.toml`: add direct `ttf-parser = "0.25"` dependency (already present at `0.25.1` in `Cargo.lock`).
- `src/terminal/fonts.rs`: add `bundled_cmap_covers(grapheme: &str) -> bool` (platform-independent, backed by `OnceLock` over `JETBRAINS_MONO_FONTS[0]`) and the `cfg(windows)` `resolve_terminal_cell_font(...)` helper with the `"M" + grapheme` reference-glyph probe and bounded global `(FontId, grapheme)` decision cache.
- `src/terminal/element.rs`: for non-ASCII single-cell spans (and matching block-cursor text) when `cfg!(windows)` and `base_font.family.as_ref() != BUNDLED_FONT`, select between `cell_font` and `bundled_variant_of(&cell_font)` via `resolve_terminal_cell_font` before shaping.

## Docs affected

- No user-facing guide pages change.
- Update `docs/tech/terminal-rendering.md` only if a brief note on the Windows bundled-font fallback helper is helpful; otherwise the code comment pointing to `#1154` and GPUI's `direct_write.rs` suffices.

## Verification

### Automated

- **Static cmap coverage (`runner-app`, all platforms):**
  - Assert `bundled_cmap_covers` returns `true` for Nerd Font PUA icons (`"\u{e0b0}"`, `"\u{f07c}"`, `"\u{f418}"`) and text-presentation selector sequences (`"⚠\u{fe0e}"` if in cmap, or `"\u{f07c}\u{fe0e}"`).
  - Assert `bundled_cmap_covers` returns `false` for CJK (`"中"`, `"漢"`), `U+FE0F` emoji sequences (`"⚠\u{fe0f}"`, `"🚀"`), empty/selector-only strings (`"\u{fe0e}"`), and unmapped PUA codepoints.
- **Reference-glyph decision logic (`runner-app`, all platforms via pure run-inspection helper + Windows integration test):**
  - Pure unit tests on the `LineLayout` run matcher: primary matches `'M'` `FontId` → `Primary`; primary returns `GlyphId(0)` → probe bundled → `Bundled`; primary falls back to a different `FontId` (simulating EUDC / `Segoe MDL2 Assets` / `Segoe UI Symbol`) → probe bundled → `Bundled`; primary returns an unknown/runtime `FontId` matching `'M'` (simulating Windows variable `Cascadia Code NF`) → `Primary`; base glyph matches while trailing `U+FE0E` is in a separate run → `Primary`; any `is_emoji` glyph → `Primary` (no bundled override); bounded cache eviction clears cleanly past capacity.
  - On Windows (`#[cfg(windows)]` test against real DirectWrite): assert that under `Consolas`, `U+F07C` and `U+F418` resolve to `FallbackChoice::Bundled` with non-zero `GlyphId`, while ASCII and `中文` stay `Primary`.
- **Gates:** `cargo test -p runner-app`, workspace `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `git diff --check`.

### Live checks

Selected per `AGENTS.md` Test Scope because the fix only executes on Windows and directly affects glyph rendering under installed Windows fonts.

| Check | Platform | Why |
| :--- | :--- | :--- |
| **#1154 Consolas & Cascadia Code icons** (feature-specific) | Windows | In Settings → Terminal → Font family, select **Consolas** and then **Cascadia Code** (non-NF), and run `printf '   中文 漢字 │├──┤\n'`. Verify `U+E0B0`, `U+F07C`, and `U+F418` render from bundled JetBrains Mono Nerd Font Mono with zero missing-glyph boxes, and CJK (`中文`, `漢字`) still falls back to `Microsoft YaHei`. |
| **#1154 Cascadia Code NF priority** (feature-specific) | Windows | Select a Nerd-Font-patched installed font (e.g. **Cascadia Code NF** / **CaskaydiaCove NF**) and print the same line: verify the primary font's own Nerd Font icons win over `BUNDLED_FONT` (regression guard against variable-font face-pointer false misses). |
| **TERM-FONT-01** | Windows | Switch between JetBrains Mono (bundled), Consolas, and Cascadia Code, including bold/italic and block cursor over an icon cell: verify icons, CJK, and ASCII stay column-aligned with no crash or stale cache after font switches. |
