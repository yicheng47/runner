# Mission brief: Fix Windows ConPTY Ctrl+C inheritance and fractional-DPI box-drawing strokes

## Starting point

- Branch: `fix/windows-ctrl-c-and-box-drawing`
- Worktree: `C:\Users\ROG\repos\yicheng47\runner\.worktrees\fix-windows-ctrl-c-and-box-drawing`
- Base: `origin/main` (`13b73ca4`)
- Trigger: Windows Preview Nightly smoke QA (mission `01M8K70RN4D0YV3AE14577287P`, evidence in `%TEMP%\qa-1508-win-smoke-d229c50d\report.md`) found two reproducible failures. Both root causes are pre-existing on `main` (zero diff between `origin/main` and `origin/preview` in the affected files), so they land on `main` first and then merge cleanly into `preview` / `#1508`.

Keep the root checkout on `main` and use this worktree's own `target/`.

## Problem and confirmed root causes

### 1. High — Windows `Ctrl+C` does not interrupt running commands in ConPTY sessions (`TERM-INPUT-01`, `TERM-INPUT-07`)

- **Observed:** Pressing native `Ctrl+C` (with no selection) in a Windows PowerShell pane delivers raw byte `0x03` to a raw-mode receiver, yet cooked-mode foreground commands (`ping.exe -n 28 127.0.0.1`, a Node `SIGINT` listener) ignore `Ctrl+C` completely and run to completion. Direct daemon writes of `0x03` show the same failure.
- **Confirmed root cause:** `crates/runner-core/src/daemon_process.rs` (`spawn_windows`, around line 372) spawns `runnerd.exe` with `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` (plus `CREATE_BREAKAWAY_FROM_JOB`). On Windows, `CREATE_NEW_PROCESS_GROUP` implicitly enables `IGNORE_CTRL_C` (`SetConsoleCtrlHandler(NULL, TRUE)`, setting bit `0x1` in `PEB->ProcessParameters->ConsoleFlags`), and **every child process inherits `IGNORE_CTRL_C`**. Verified live on this host: a shell spawned by installed `runnerd` has `PEB->ProcessParameters->ConsoleFlags = 0x1` (`IGNORE_CTRL_C = True`), and `SetConsoleCtrlHandler(NULL, FALSE)` clears it to `0x0`. When ConPTY translates incoming `0x03` into `CTRL_C_EVENT` in cooked mode (`ENABLE_PROCESSED_INPUT`), Windows silently drops it in every child that inherited `IGNORE_CTRL_C`.
- **Desired outcome:** Clear `IGNORE_CTRL_C` (`SetConsoleCtrlHandler(None, 0)`) during Windows `runnerd` startup (e.g. via `crates/runner-daemon/src/daemon/windows_shutdown.rs`, called from `crates/runner-daemon/src/daemon/server.rs` before spawning or resuming sessions) so every PTY child starts with normal `Ctrl+C` handling, while keeping `runnerd` itself protected from stray parent console signals (`CREATE_NO_WINDOW` gives `runnerd` its own hidden console; evaluate whether a non-inherited handler is also appropriate so `runnerd` never dies on stray console signals, without re-enabling `IGNORE_CTRL_C` inheritance). Audit other Windows spawn sites in `runner-core`, `runner-daemon`, and `runner-app` for unintentional `CREATE_NEW_PROCESS_GROUP` inheritance into interactive children.

### 2. Medium — Box-drawing strokes shrink to 1 physical pixel and split with 1-px cell-edge gaps at fractional Windows DPI (`1.25x`, `1.5x`, `1.75x`) (`TERM-RENDER-01`, `TERM-RENDER-02`)

- **Observed:** Printing `┌──────────┐` / `│ BOX TEST │` / `└──────────┘` in Windows ConPTY on this `3840×2160` (`1.75x` DPI, `appZoom = 1.2`) host showed visible 1-pixel gaps along horizontal/vertical joins and collapsed light strokes down to 1 physical pixel (`0.57` logical px), which also caused whole borders to drop out under non-DPI-aware `4/7` capture downscaling.
- **Confirmed root causes in `crates/runner-app/src/terminal/glyphs.rs`:**
  1. **Cell-edge gaps at fractional scales:** `PathTransform::axis` special-cases `value == 0.` but not `value == 1.`. Because `snapped_cell_bounds` snaps `left`/`right`/`top`/`bottom` in `f32`, `extent * scale_factor` frequently evaluates to `W - 1e-6` at `1.25x`/`1.5x`/`1.75x`. Then `((device_value + 0.5).round() - 0.5)` returns `W - 0.5`, which GPUI's `snap_bounds` (`round_half_toward_zero` in `gpui-pre-0.3.14`) rounds **down** to `W - 1` — leaving a real **1-device-pixel gap** at cell edges (`40/400` X and `280/400` Y cells at `1.75x`; `240/400` X at `1.25x`; `200/400` X at `1.5x`).
  2. **Stroke-width collapse on fractional scales:** `PathTransform::axis` always snaps centers to half-device-pixels (`N - 0.5`), and `paint_axis_segment` offsets `±stroke_width / 2` in logical px around that half-pixel center before GPUI applies `round_half_toward_zero` independently to both edges. For `stroke_width = 1.0` at `1.5x` and `1.75x`: `(N - 0.5) - 0.875 = N - 1.375 → N - 1` and `(N - 0.5) + 0.875 = N + 0.375 → N`, collapsing an intended `round(1.0 * 1.75) = 2` device-pixel stroke down to **1 device pixel** (whereas macOS `2.0x` produces `2` device pixels).
- **Desired outcome:** Fix `crates/runner-app/src/terminal/glyphs.rs` so axis-aligned procedural strokes (light, heavy, double/dynamic paths, corners, and miter joins) snap cleanly in device pixels across `1.0x`, `1.25x`, `1.5x`, `1.75x`, and `2.0x`:
  - `value == 0.` and `value == 1.` pin cleanly to exact snapped cell edges with **zero** 1-device-pixel gaps between adjacent horizontal or vertical cells after GPUI's `round_half_toward_zero` quad snapping.
  - Axis-aligned stroke quads and miter joins land on exact integer device pixels with thickness `round_stroke_to_device_pixel(stroke_width, scale_factor)` (e.g. `1 dp` at `1.0x`/`1.25x`, `2 dp` at `1.5x`/`1.75x`/`2.0x` for `stroke_width = 1.0`, matching GPUI's stroke rounding contract) — never shrinking `1.0` logical px to `1` dp at `1.5x`/`1.75x`, and preserving exact `1.0x` and macOS `2.0x` Retina rendering.
  - Check non-axis-aligned / `PathBuilder` strokes and `DynamicPath` (e.g. `═`, `║`, `╔`, `╭`) as well so double lines and rounded corners join cleanly with straight segments at fractional DPI.

## Read first

- `AGENTS.md`
- `crates/runner-core/src/daemon_process.rs` (`spawn_windows`)
- `crates/runner-daemon/src/daemon/server.rs` and `crates/runner-daemon/src/daemon/windows_shutdown.rs`
- `crates/runner-daemon/src/session/pty_runtime.rs`
- `crates/runner-app/src/terminal/glyphs.rs`, `crates/runner-app/src/terminal/glyph_data.rs`, and `crates/runner-app/src/terminal/element.rs`
- `docs/arch/windows.md`
- `docs/tests/regression/terminal.md` and `docs/tests/full-smoke-test.md`

## Deliverables and boundaries

- Fix both root causes cleanly with focused commits (splitting the Windows Ctrl+C fix and the fractional-DPI procedural glyph fix into two self-contained commits is clean and encouraged; fold this brief into the relevant commit rather than landing a standalone brief commit).
- **Automated tests:**
  - Windows-only daemon/ConPTY regression test verifying that a daemon/process launched with `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` clears `IGNORE_CTRL_C` and a real ConPTY child receives `CTRL_C_EVENT` and terminates early on `0x03` (stress-loop 20× with nextest if available, or install pinned nextest per `docs/arch/windows.md#validation` if needed for the 20× stress requirement in `AGENTS.md`).
  - Unit tests in `crates/runner-app/src/terminal/glyphs.rs` verifying across `scale_factor` in `[1.0, 1.25, 1.5, 1.75, 2.0]` and fractional origins/cell geometries that adjacent box-drawing quads (`┌`, `─`, `┐`, `│`, `└`, `┘`, `┏`, `━`, `═`, `║`, `╔`, etc.) after GPUI's `round_half_toward_zero` snapping have **zero cell-edge gaps**, aligned corner miters, and exact expected device-pixel thickness (`>= 2 dp` for `1.0` logical px at `1.5x`/`1.75x`/`2.0x`).
- **Scope boundary:** Do not rewrite `portable-pty`, do not touch `preview` or `#1508` branches, and do not modify unrelated terminal or UI code. Update `docs/arch/windows.md` only if a concise note on Windows `runnerd` `SetConsoleCtrlHandler(NULL, FALSE)` contract is helpful.

## Validation and handoffs

- **`coder`:** Implement both fixes and regression tests, run scoped tests (`cargo test -p runner-core`, `cargo test -p runner-daemon`, `cargo test -p runner-app`), workspace Clippy (`cargo clippy --locked --workspace --all-targets --profile ci -- -D warnings`), `cargo fmt --all --check`, and `git diff --check`, and 20× stress-loop any new async/daemon-spawning test. Hand off a stable revision to `reviewer`.
- **`reviewer`:** Review the complete diff, check Windows Ctrl+C safety (`runnerd` survival under CLI launch and child interrupts), fractional-DPI math across `1.0`–`2.0` (including macOS `2.0x` parity), and test anti-flake discipline. Name the reviewed commit and add `reviewed` once the PR is open and clean.
- **`qa` (thorough Windows live verification in the development app):**
  - Build and launch the **development app** from this worktree with `.\make.cmd run` (separate `%APPDATA%\com.wycstudios.runner-dev` data; NEVER touch the installed Runner, its active chats, or this mission). Note: Python is not installed on this PC (`python` is the Windows Store stub), so `script/qa-lock` cannot run — verify no other dev Runner/runnerd-dev process is running before launching, and stop dev app + `runner-dev daemon stop` at cleanup.
  - **CRITICAL:** Capture all Windows screenshots in a **DPI-aware (`PerMonitorV2`, `SetProcessDpiAwarenessContext(-4)`)** process at native physical resolution (`3840×2160`), never virtualized `2194×1234`, so every physical pixel is verified directly with zero DWM downscaling artifacts.
  - Run a **thorough** Windows live checklist (Jason explicitly asked for a more thorough pass after the smoke failures):
    1. **Ctrl+C interrupt suite (`TERM-INPUT-01`, `TERM-INPUT-07`, `#1178`):**
       - PowerShell `ping.exe -n 28 127.0.0.1` interrupted early by native `Ctrl+C` (no selection) on both English and Pinyin input layouts.
       - `cmd.exe` foreground command AND a Node `SIGINT` listener interrupted promptly by native `Ctrl+C`.
       - Confirm PEB `ConsoleFlags & 1 == 0` (`IGNORE_CTRL_C == False`) inside a newly spawned dev ConPTY shell.
       - Raw-mode receiver still gets exact byte `0x03` from native `Ctrl+C`.
       - Selection-copy precedence (`#1178`): with active text selected, `Ctrl+C` copies selection without sending `0x03`; pressing `Ctrl+C` again once unselected interrupts.
       - Confirm dev `runnerd.exe` remains alive across interrupts and when spawned via CLI.
    2. **Box-drawing & procedural glyph suite (`TERM-RENDER-01`, `TERM-RENDER-02` at native `PerMonitorV2` DPI):**
       - Light (`┌──────────┐ / │ BOX TEST │ / └──────────┘`), heavy (`┏━┓┃┗┛`), double (`╔═╗║╚╝`), rounded (`╭─╮│╰╯`), block/shade (`█▀▄▌▐░▒▓`), braille (`⣿`), ANSI 16/256/truecolor, CJK/accents/combining marks/emoji, and alternate-screen round-trip + tab switch return.
       - Verify at **both windowed and maximized** sizes and across **at least two app zoom levels** (e.g. `1.0` and `1.2`, restoring original dev setting afterward): zero missing borders, zero 1-px cell gaps, crisp corners, consistent stroke weight (`2` physical px at `1.75x` for light strokes).
    3. **Surrounding Windows ConPTY & terminal boundary:**
       - Native typing and mixed UTF-8 paste (`中文 café 😺`) arriving once and byte-exact.
       - Scrollback, drag-select + Copy (exact bytes, clipboard backup & verified restore), and `Ctrl+Shift+F` Find while bounded output streams (`TERM-SCROLL-01`, `TERM-FIND-04`).
       - Single query replies (`TERM-QUERY-01`: DA1, DA2, DSR, OSC 10).
       - Live resize & reflow while output streams (`TERM-RESIZE-01`).
       - Dev-app Keep/Quit/reopen (`TERM-HISTORY-02` — ONLY on the dev app, never the installed Runner!).
       - One tiny bounded real agent turn (`gpt-6-luna` low, `"Reply with OK only."`) verifying TUI borders, status transition, and reply; archive the scratch chat after.
       - Clean dev `runner.log` / `runnerd.log` (no panics or error bursts) and clean teardown of all dev scratch sessions, dev app, and dev daemon.
  - Record the Windows live QA run in `docs/tests/runs/windows-ctrl-c-and-box-drawing-win.md`. Note honestly in the PR description that macOS live visual verification of `glyphs.rs` was not run on this Windows host (covered by automated `2.0x` scale tests + macOS CI; keep `needs-live-test` if Jason wants a quick macOS visual check, or note Windows live QA passed).

## Authorization

Approved crew: `neon trio` (Antigravity `coder`, Codex `reviewer`, Codex `qa`), explicitly requested by Jason on 2026-11-29. The crew is authorized to commit on `fix/windows-ctrl-c-and-box-drawing`, push the branch, open a pull request against `main` (with `core-review`, `risk-medium`, and `reviewed` once clean; `needs-live-test` handled per live-QA completeness), and drive CI green across all platforms. Stop at an open green PR; do not merge, do not cut a nightly, and do not touch `preview` or the installed Runner app.
