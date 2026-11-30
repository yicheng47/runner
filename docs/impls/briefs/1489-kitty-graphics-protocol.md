# #1489 — Kitty graphics, pixel geometry and SGR-Pixels mouse, Phase 1

Tracking issue: [#1489](https://github.com/yicheng47/runner/issues/1489) ([#1508](https://github.com/yicheng47/runner/issues/1508) Phase 2). Draft PR: [#1495](https://github.com/yicheng47/runner/pull/1495). Work only in `<repo>/.worktrees/feat-1489-kitty-graphics-protocol` on `feat/1489-kitty-graphics-protocol` (own `target/`; never touch root or sibling worktrees). Base on `origin/main` (`9fbd5f23` or later, after #1509); rebase onto `origin/main` first if not yet rebased.

## Problem and outcome

After #1508 Phase 1 (`main` at `9fbd5f23`), `runner-terminal` runs `libghostty-vt` (`vt-1.0.2`) with `GHOSTTY_SYS_OPT_DECODE_PNG` (`vt/mod.rs`) and `vt::Terminal` `cell_size_px` storage (`vt/terminal.rs`) already in place, but Kitty graphics stay off (limit 0), PTY pixel sizes and `cell_size_px` stay zero, unpressed mode 1003 hover is dropped, `TerminalMirror::viewers` is local only, raw output publishes before parsing, and `socket.rs` buffers `SNAPSHOT_DATA` against `wire::MAX_FRAME` (64 MiB) with an `"RNTS"` binary footer.

Outcome: Phase 1 of [`docs/features/1489-kitty-graphics-protocol.md`](../../features/1489-kitty-graphics-protocol.md) — local Kitty graphics (including Unicode placeholders and animations), streamed snapshots across Keep/reopen, real pixel geometry and zero-based SGR-Pixels mouse/hover, hidden-pane suppression, and companion graphics stripping plus cell sizes. The #1489 spec is authoritative and wins over `docs/features/1508-libghostty-vt.md` where they differ (dropping #1508 Decision 9's mandatory macOS `window.paint_surface`). No Pencil design.

## Read first

- [`docs/features/1489-kitty-graphics-protocol.md`](../../features/1489-kitty-graphics-protocol.md) (in full).
- `vendor/libghostty-vt.patches.md` (Patches #1–#4), `vendor/libghostty-vt/include/ghostty/vt/{kitty_graphics,render,terminal,snapshot,sys}.h`, and `vendor/libghostty-vt/src/terminal/kitty/graphics_storage.zig`.
- `runner-terminal`: `vt/{mod,terminal}.rs`, `terminal.rs` (`TerminalMirror::viewers`), `terminal/model.rs`, `mappings.rs`.
- `runner-core`: `protocol/{wire,socket,api,terminal}.rs`, `remote/client.rs`, `companion/{messages.rs,fixtures/}`.
- `runner-daemon`: `session/manager/{output,terminal,attach}.rs`, `session/pty_runtime.rs`, `daemon/server.rs`, `companion/mod.rs`, `remote/client/terminal.rs`.
- `runner-app`: `terminal/{element,resize}.rs`, `surfaces/files/image.rs` (`release_render_images`).
- `backup/1489-alacritty-kitty` (`7b09eae1`): reuse only the engine-independent modules the spec lists (`kitty/scanner.rs`, cell-size paths, companion filter/fields/fixtures, `terminal/graphics.rs` texture cache, paint bands, pixel/hover paths); never port its Alacritty engine/storage/exec/media/snapshot/stream code.

## Deliverables and boundaries

Follow the spec's phases as clean commits, handing each to `@reviewer` as ready:

1. **1a (`vendor/libghostty-vt`, `runner-terminal`, `runner-core`, `runner-daemon`):**
   - Add one narrow, read-only local patch (**Patch #5**, in `vendor/libghostty-vt.patches.md`) exposing image iteration (`id`, `generation`, `number`), `I=` lookup (`imagePtrByIdOrNumber`), `total_bytes`, and per-frame `a=f` animation pixel/gap read access without changing VT or graphics semantics.
   - Enable graphics in `runnerd` (320,000,000 bytes/screen, per-screen limits only; `t=f`, `t=t`, `t=s`) and build the relay (`kitty/scanner.rs`, parse-before-publish only on `ESC _ G`, `I=` → `i=` across `a=p`/`a=d` (`d=n`/`d=N`, `d=f`/`d=F`; no `N=` key)/`a=f`/`a=a`/`a=c`, non-current `a=f` frame relay, `d=I` deletes only on eviction or failed replacement, pixel transport, `sync_session_title` scanner reset).
   - Wire device-pixel `cell_size_px` on every size path, PTY open/resize (skip Windows ConPTY resize when only cell size changes), `Resized`, `TerminalSnapshot`, and additive companion messages/fixtures (`companion::VERSION` stays 1).
   - Add the client→daemon subscriber visibility frame (`visible: bool` on `viewers` `0 ↔ >0` + attach) and per-subscriber `graphics_skipped` in `runnerd` emitting `TerminalFrame::Resync` on return.
   - Stream snapshots past 64 MiB: move `title_stack` from the `"RNTS"` binary footer into the `SNAPSHOT` header's JSON metadata with `controller`, pass `cell_size_px` via `TerminalConfig` after decode, drop `socket.rs`'s `wire::MAX_FRAME` accumulation cap, and decouple encode from socket writes so slow clients never stall `SessionState`'s mutex.
   - Strip graphics for companion subscribers once per frame (dropping empty frames); keep mode 1016.
2. **1b (`runner-app`):**
   - Push `cell_size_px` from `TerminalElement::prepaint`, send visibility transitions from `TerminalMirror::viewers`, enable mirror graphics (2× limit, relay medium only, never `t=t`), and tick animations only while visible.
   - Draw placements **solely** from `GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR` (gating on `GHOSTTY_RENDER_STATE_DATA_IMAGE_PLACEMENTS_GENERATION`) — never `kitty_graphics.h`'s `placement_iterator`. Paint all placements via `paint_image` (`Arc<RenderImage>` + post-paint `cx.drop_image`, never retiring during a render hold) in three z bands; do not implement `window.paint_surface`.
   - Wire zero-based SGR-Pixels (`1016`), sub-cell drag tracking, and unpressed mode `1003` hover gated on `move_hitbox.is_hovered(window)`.
   - Run and record Open Questions 1 & 2 measurements: `t=s` vs private `0600` `t=f` at 30 fps full-pane (weighing `t=s`'s Unix-only / macOS 31-char `shm_open` / shm-limit / disconnect-leak trade-offs), and 300 MB snapshot attach cost with off-lock streaming.
3. **Docs:** update `vendor/libghostty-vt.patches.md`, EN/`zh-CN` guides (`sessions.md`, `remote-access.md`), `docs/tech/{libghostty-vt,terminal-rendering,remote-control}.md`, and `docs/arch/arch.md` §5.5.

Out of scope: Phase 2 (companion graphics / iPhone app), #1492 (Launcher, `terminal-browser`, launch defaults), Sixel/iTerm2, tmux passthrough, bundling visual tools, or companion-client internals. Stop and report if any spec assumption breaks.

## Validation and handoffs

- **`@coder`:** pass all checks and gates in the spec's Verification → Automated section (Patch #5 Zig/`runner-terminal` tests, `cargo test -p runner-terminal -p runner-core -p runner-daemon -p runner-app`, `make clippy`, `cargo fmt --all -- --check`, `git diff --check`, `python3 script/check-guide-translations.py`, and `cargo nextest run -p <crate> --stress-count 20 -E '<filter>'` on every new daemon-thread/timer test, reporting the count).
- **`@reviewer`:** review each commit against the spec and headers (non-graphics fast path, Patch #5 read-only invariant, `I=` + `a=f` relay, off-lock snapshot streaming without `"RNTS"`, visibility-signal resync, single render-state image iterator, zero-blanking texture release, additive companion compatibility, stress loops). Clean review names live checks and candidate SHA, adds `reviewed`, and posts the SHA on PR #1495.
- **`@qa`:** run the spec's macOS Live checks in the dev app holding `script/qa-lock` (same-Mac two-host relay fixture for remote checks; bounded Python 3 scripts in `/tmp`; use `kitten icat`/`chafa`/`terminal-browser` only if installed; install nothing). Record pass/fail/blocked with screenshots in `docs/tests/runs/1489-kitty-graphics-protocol-mac.md`. Linux and Windows ConPTY stay not run on macOS.

## Authorization

Approved crew: **neon trio** (3 agents: Antigravity `gemini-4-neon` coder, Codex `gpt-6.2-astra` reviewer, Codex `gpt-6.2-sol` qa). The crew may commit and push `feat/1489-kitty-graphics-protocol`, update PR #1495 (mark ready once clean, retitle `feat(terminal): Kitty graphics, pixel geometry and SGR-Pixels mouse (#1489 phase 1)`, keep `Refs #1489`, label `core-review`, `risk-high`, `needs-live-test`), fold this brief into implementation commits (dropping earlier spec co-author trailers), remove `needs-live-test` once all selected macOS checks pass, and drive CI green. Do not merge (`core-review`).
