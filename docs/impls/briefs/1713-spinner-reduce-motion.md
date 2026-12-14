# #1713 — Keep spinners animating under OS reduced motion

Work in `/Users/jason/repos/yicheng47/runner/.worktrees/fix-1713-spinner-reduce-motion` on branch `fix/1713-spinner-reduce-motion`, based on `origin/main` at `9e8ff2bb`. Track [#1713](https://github.com/yicheng47/runner/issues/1713). Follow `AGENTS.md` in this worktree, keeping a worktree-local Cargo `target/`.

## Problem and outcome

Commit `c26758ef` (#1437) wired `platform_ui::sync_system_reduce_motion` on startup and window activation to push the OS reduced-motion preference (Windows `SPI_GETCLIENTAREAANIMATION`, macOS `accessibilityDisplayShouldReduceMotion`, Linux xdg-desktop-portal `reduced-motion` / GTK `gtk-enable-animations`) into GPUI's global `cx.set_reduce_motion(...)`. In `gpui 0.3.0`, `Svg::paint` filters out timed scene animations whenever `cx.reduce_motion()` is true and exposes no per-SVG opt-out, so all ~20 `spinner()` indicators freeze statically at `0°` (including sidebar and pane-header Working spinners). On Windows especially, disabling client-area animations for snappiness leaves the Working indicator stuck as a static open arc.

Decouple Runner's OS reduced-motion preference from GPUI's global `cx.set_reduce_motion(...)` so spinners continue rotating via `Svg::with_timed_transformation` on the `#1536` zero-re-render path across macOS, Windows, and Linux. Preserve OS reduced-motion snapping for spatial pane split/close transitions (`WS-PANE-10`), and preserve frame-0 stillness for animated GIF/WebP previews in Files and Changes.

## Read first

- `crates/runner-app/src/platform_ui/mod.rs` (`sync_system_reduce_motion`, `reduce_motion`, `reduce_motion_tests`)
- `crates/runner-app/src/platform_ui/linux.rs` (`LinuxReduceMotionState`, `start_reduce_motion_watcher`, `sync_reduce_motion`)
- `crates/runner-app/src/platform_ui/windows.rs` and `crates/runner-app/src/platform_ui/macos.rs` (`system_reduce_motion`)
- `crates/runner-app/src/surfaces/root/init.rs` (startup and window-activation `sync_system_reduce_motion` calls)
- `crates/runner-app/src/surfaces/files/image.rs` (`ImageSource::Render` / `image-canvas-render-*` rendering)
- `crates/runner-app/src/ui/button.rs` (`spinner`), `crates/runner-app/src/terminal/redraw_tests.rs`, `crates/runner-app/src/surfaces/panes/tests.rs` (`native_os_reduce_motion_preference_settles_split_on_first_frame`)

## Deliverables and boundaries

- Remove `cx.set_reduce_motion(...)` writes from `platform_ui::sync_system_reduce_motion` and Linux's portal/GTK watcher while keeping `SPI_GETCLIENTAREAANIMATION` on Windows and `accessibilityDisplayShouldReduceMotion` on macOS as live queries in `platform_ui::reduce_motion(cx)`, OR'd with `cx.reduce_motion()` so explicit GPUI overrides survive sync.
- Keep `surfaces/root/init.rs` calling `platform_ui::sync_system_reduce_motion(cx)` on window init and activation for Linux startup and portal reconnect. Store Linux's cached reduced-motion state on `LinuxReduceMotionState` in `platform_ui/linux.rs`: seed the GTK fallback once on initial start, retain the last cached value across reconnects, prefer portal `Some(false)` over GTK fallback, keep a single active watcher, and call `cx.refresh_windows()` whenever the cached value changes (replacing the automatic refresh that `cx.set_reduce_motion` previously provided). Ensure `cfg(test)` in `platform_ui::reduce_motion(cx)` reads this per-`App` state alongside `cx.reduce_motion()` and `TEST_SYSTEM_REDUCE_MOTION` without invoking real OS or D-Bus calls.
- Preserve reduced-motion stillness for animated multi-frame GIF/WebP previews in `crates/runner-app/src/surfaces/files/image.rs` by omitting `.id(img_id)` when `platform_ui::reduce_motion(cx)` is true (GPUI's `elements/img.rs` requires an `Img` ID to advance frames and call `window.request_animation_frame()`, so omitting it renders frame 0 with zero animation frames).
- Non-goals: do not fork Windows-only behavior, do not toggle `cx.set_reduce_motion` during paint or add a manual spinner redraw loop, do not change the independent 200 ms left/right sidebar transitions (`SIDEBAR_TRANSITION_MS`, `CHAT_PANEL_TRANSITION_MS`), and do not change `background_tasks::progress()`'s explicit-`cx.reduce_motion()` fallback. No `docs/guide/` changes are needed.

## Validation and handoffs

- **Coder:** Update `platform_ui::reduce_motion_tests` and `native_os_reduce_motion_preference_settles_split_on_first_frame` in `surfaces/panes/tests.rs` to verify `platform_ui::reduce_motion(cx) == true` with `cx.reduce_motion() == false`, guard reset, explicit `cx.set_reduce_motion(true)` surviving sync, Linux portal/GTK fallback/reconnect/live-update and window refresh on change, and frame-1 split/close snap with zero animation frames. Add tests confirming `spinner()` keeps its non-static scene animation path under OS reduced motion (while keeping existing `button.rs` explicit `cx.set_reduce_motion(true)` tests, `working_sidebar_spinner_does_not_invalidate_sidebar_or_terminals`, and the three timer tests green) and that animated multi-frame image previews in `surfaces/files/image.rs` request zero animation frames when `platform_ui::reduce_motion(cx)` is true and animate when false. Run `cargo test -p runner-app`, `make clippy`, `make fmt-check`, and `cargo nextest run -p runner-app --stress-count 20` on the changed async/watcher tests.
- **Reviewer:** Review the local candidate snapshot for OS/Linux state lifecycle (`refresh_windows()` on change, no leaked test state, explicit `cx.set_reduce_motion(true)` preserved), animated GIF/WebP frame-0 guard in `surfaces/files/image.rs`, zero redraw-loop regressions, and test rigor. Name the exact live checks in the clean review.
- **QA:** Validate the reviewed candidate in the macOS development app under `script/qa-lock acquire`. Use bounded `pi` turns on DeepSeek only (never Claude/Gemini through `pi`). Confirm during a quiet Working turn that both sidebar and pane-header Working spinners rotate across multiple poses ~200 ms apart (focused and visibly inactive) and clear cleanly on Idle; verify `WS-PANE-10` normal 250 ms split/close animation works cleanly; and confirm an animated GIF preview in Files plays normally with motion enabled. Do not silently toggle host-wide macOS Accessibility Reduce Motion without confirmation — record any skipped OS-toggle check alongside the unverified native Windows 10/11 (`SPI_GETCLIENTAREAANIMATION` off/on + refocus) and Linux checks as explicit gaps in `docs/tests/runs/1713-spinner-reduce-motion-mac.md`. Keep `needs-live-test` on the PR while Windows live verification remains open.
- **PR labels:** `frontend-only`, `risk-medium`, `needs-live-test` (plus `reviewed` added by `reviewer` on the clean PR head).

## Authorization

Jason approved the three-person `neon trio` (coder, reviewer, QA) to implement, review, and live-test #1713, commit locally on `fix/1713-spinner-reduce-motion`, push the branch, open a PR against `main` with `Fixes #1713`, and drive CI green. Leave the PR open for Jason; do not merge.
