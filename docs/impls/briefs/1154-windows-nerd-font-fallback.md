# 1154 — Windows Nerd Font fallback for installed terminal fonts

## Starting point

- **Issue & existing draft PR:** [#1154](https://github.com/yicheng47/runner/issues/1154), draft PR [#1557](https://github.com/yicheng47/runner/pull/1557)
- **Branch:** `fix/1154-windows-nerd-font-fallback` (tracking `origin/fix/1154-windows-nerd-font-fallback`)
- **Worktree:** `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-1154-windows-nerd-font-fallback`
- **Base revision:** `88194d69` (`docs(terminal): spec Windows Nerd Font fallback (#1154)` on top of `origin/main` `8d101a15`)

Work only inside this worktree with its own Cargo `target/` directory. The root checkout at `C:\Users\ROG\repos\yicheng47\runner` stays on `main`.

## Problem and outcome

On Windows, selecting an installed terminal font such as **Consolas** or **Cascadia Code** renders Nerd Font icons (`U+E0B0`, `U+F07C`, `U+F418`) as missing-glyph boxes or unintended system EUDC / `Segoe MDL2 Assets` glyphs. In `gpui-pre-windows` `0.3.14`, `DirectWriteState::generate_font_fallbacks` only resolves fallback families against `system_font_collection` and passes `None` to `AddMapping`, so bundled `JetBrainsMono Nerd Font Mono` (`BUNDLED_FONT`, loaded in `custom_font_collection`) is silently dropped from fallback chains.

Implement the converged `cfg(windows)` design in `docs/features/1154-windows-nerd-font-fallback.md`, which is authoritative on technical detail:

1. Static `BUNDLED_FONT` cmap gate via `ttf-parser = "0.25"` (already locked at `0.25.1` in `Cargo.lock`) parsed once in a `OnceLock` from `JETBRAINS_MONO_FONTS[0]`.
2. Reference-glyph coverage probe (`layout_line("M" + grapheme)`) that handles both non-zero system fallback substitution (EUDC / `Segoe MDL2 Assets` / `Segoe UI Symbol`) and Windows variable-font named-instance face pointers (`Cascadia Code` / `Cascadia Code NF`), plus a bounded global `(FontId, grapheme) -> FallbackChoice` decision cache.
3. Wire into single-cell non-ASCII shaping (and matching focused block-cursor text) in `TerminalElement` when `cfg!(windows)` and the primary terminal font family is not `BUNDLED_FONT`.

## Read first

- `AGENTS.md`
- `docs/features/1154-windows-nerd-font-fallback.md` (authoritative spec)
- `crates/runner-app/Cargo.toml`
- `crates/runner-app/src/terminal/fonts.rs`
- `crates/runner-app/src/terminal/element.rs` (`wants_text_presentation`, `text_presentation_font`, `TerminalElement::prepaint`)
- `crates/runner-app/src/app_settings.rs` (`TerminalFontFamily::resolved_font`)
- `docs/tests/regression/terminal.md` (`TERM-FONT-01`)
- `docs/tests/full-smoke-test.md` (development-app isolation, evidence, and cleanup rules)

## Deliverables and boundaries

- **In scope (`crates/runner-app/` only):**
  - Add direct `ttf-parser = "0.25"` dependency in `crates/runner-app/Cargo.toml` (keeping `Cargo.lock` locked to `0.25.1`).
  - Add platform-independent `bundled_cmap_covers(grapheme: &str) -> bool` and pure `LineLayout` run-matching decision helpers in `crates/runner-app/src/terminal/fonts.rs`.
  - Add the `cfg(windows)` `resolve_terminal_cell_font(...)` probe + bounded global `(FontId, grapheme)` cache (clear-on-overflow) and wire it into `crates/runner-app/src/terminal/element.rs` for non-ASCII single-cell spans and matching block-cursor text when `base_font.family.as_ref() != BUNDLED_FONT`.
  - Add all automated unit tests (all platforms) and the `#[cfg(windows)]` DirectWrite integration test specified in `docs/features/1154-windows-nerd-font-fallback.md#verification`.
  - No user-facing `docs/guide/` changes. Update `docs/tech/terminal-rendering.md` only if a concise note is genuinely helpful; otherwise a targeted code comment referencing `#1154` and `direct_write.rs` suffices.
- **Out of scope:**
  - Any runtime change on macOS or Linux (keep runtime retry strictly `cfg(windows)`).
  - Patching GPUI, touching `runner-terminal` / `runner-daemon` / protocol, or depending on `DeviceGrid` (#1554).

## Validation and handoffs

- **Automated gates (`coder`):**
  - Before running checks, state changed behaviors and why each check covers them.
  - Run `cargo test -p runner-app`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and `git diff --check` in this worktree.
  - Coordinate builds so slots do not run competing Cargo builds in the same worktree.
- **Code review (`reviewer`):**
  - Reviews the complete diff against the spec and `AGENTS.md` (cmap rules, variation selectors / ZWJ / emoji exclusions, base-glyph vs `'M'` `FontId` matching, variable-font safety, block cursor, cache eviction, strict `cfg(windows)` gating). Does not run the desktop app.
- **Windows live QA (`qa`):**
  - After clean review, acquire `python script\qa-lock acquire --timeout 540`, build/launch the development app from this worktree (`.\make.cmd run`), run the three Windows live checks from `docs/features/1154-windows-nerd-font-fallback.md#live-checks`:
    1. **#1154 Consolas & Cascadia Code icons** (`printf '   中文 漢字 │├──┤\n'` under Consolas and Cascadia Code — verify Nerd Font icons render with zero boxes and CJK stays `Microsoft YaHei`).
    2. **#1154 Cascadia Code NF priority** (verify an installed Nerd-Font-patched font keeps its own icons instead of `BUNDLED_FONT`). Note: at launch time, `Consolas`, `Cascadia Code`, and `Cascadia Mono` were installed on this host, with no Nerd-Font-patched system font detected. Re-check installed fonts; do not silently install system fonts. If no NF-patched system font is present, test what is available (including `Cascadia Code`'s own covered glyphs through the variable-font path) and record the missing prerequisite honestly per `AGENTS.md` Test Scope.
    3. **TERM-FONT-01** (switch JetBrains Mono / Consolas / Cascadia Code, bold/italic, block cursor over an icon cell, plus the missing-font fallback check with a backed-up and restored dev settings file).
  - Record results and evidence in `docs/tests/runs/1154-windows-nerd-font-fallback-win.md`, clean up only QA-created test chats, stop the dev app/daemon, and release `python script\qa-lock release`.
- **PR #1557 update & handoff:**
  - Once review and QA settle, fold this brief into the implementation commit (keep the existing spec commit or clean focused commits on top of `origin/main`), include `docs/tests/runs/1154-windows-nerd-font-fallback-win.md`, and push to `origin/fix/1154-windows-nerd-font-fallback`.
  - Update PR #1557: mark ready (`gh pr ready 1557`), update title (e.g. `fix(terminal): fall back to bundled Nerd Font on Windows (#1154)`) and body (`Fixes #1154`, summary, automated results, Windows live QA results), swap labels from `no-behavior-change`/`risk-low` to `frontend-only`/`risk-medium`, and keep `needs-live-test` if any required live check remained blocked/incomplete (remove it only if all required checks passed on the final head and are recorded in the PR body).
  - `reviewer` verifies the final pushed head matches the reviewed diff, adds the `reviewed` label, and posts a PR comment naming the reviewed commit SHA.
  - Drive CI green on all platforms, then report PR URL, final SHA, review verdict, QA verdict/gaps, and CI status.

## Authorization

Jason authorized the `neon trio` (`coder`, `reviewer`, `qa`) on 2026-12-01 to implement #1154 on `fix/1154-windows-nerd-font-fallback`, run Windows live QA in the isolated development app, commit (folding this brief), push, update PR #1557 from draft to ready with updated metadata/labels, and drive CI green. Stop at the open ready PR with green CI; do not merge, archive the mission, or remove the worktree.
