# Move spinner animations to GPUI scene-level timed transformations

Tracking issue: [#1536](https://github.com/yicheng47/runner/issues/1536).

Related issues: [#840](https://github.com/yicheng47/runner/issues/840) (remaining working-agent CPU after `#814`), [#1510](https://github.com/yicheng47/runner/issues/1510) (synchronous filesystem calls on UI thread), [#1535](https://github.com/yicheng47/runner/issues/1535) (remote terminal wake and latency-ping churn).

## Motivation

Live profiling of `Runner.app` (`vNightly 9fbd5f2`, including `#1508` libghostty-vt Phase 1) on a 120 Hz macOS ProMotion display showed sustained **30.9–35.5% CPU** whenever any sidebar session showed its `Working` spinner, even while visible terminal panes were idle.

A macOS `sample` of the main thread (2,083 samples over ~3 s) isolated the burn to a 120 Hz full-window redraw loop:

- `331 / 2083` main-thread samples ran inside `MetalDisplayLinkDelegate::needs_update`, of which `301` entered `Window::draw`.
- `131 / 301` `Window::draw` samples (`~44%`) ran inside `CachedRegion<NativeRoot>` `Scene::replay` (`119` leaf samples in `BoundsTree::insert`), re-inserting thousands of unchanged terminal glyphs and quads into the scene's spatial index every frame.
- `88 / 301` `Window::draw` samples (`~29%`) ran in `prepaint` rebuilding the sidebar (`Sidebar::render_sidebar_contents`), including `9` samples in `Sidebar::tab_location` → `normalize_checkout_path` → `fs::canonicalize()`.
- Another `~50` samples spent time in Metal submission / FramePacing queues and `65` samples in `NSDisplayCycleFlush`.

This continuous redraw loop also accounts for a large portion of the unexplained ~24% busy-agent CPU left open in [#840](https://github.com/yicheng47/runner/issues/840) after `#814`.

## Root Cause

`ui::button::spinner` in `crates/runner-app/src/ui/button.rs` currently animates `loader.svg` through GPUI's element-level `AnimationExt::with_animation`:

```rust
svg()
    .flex_none()
    .path("loader.svg")
    .size(rems(size / 16.))
    .text_color(color)
    .with_animation(
        id,
        Animation::new(Duration::from_millis(900)).repeat(),
        |icon, delta| icon.with_transformation(Transformation::rotate(percentage(delta))),
    )
```

In Runner's pinned `gpui-pre 0.3.14` (`elements/animation.rs`, `window.rs`, `scene.rs`):

1. `AnimationElement::request_layout` sees `max_fps: None` and calls `window.request_animation_frame()` on every frame.
2. `Window::request_animation_frame` schedules `on_next_frame(|_, cx| cx.notify(self.current_view()))`, marking the owning view (`Sidebar`, or whichever view mounts a spinner) dirty before the next display-link tick.
3. Every display-link tick (120 Hz on ProMotion) sees `invalidator.is_dirty() == true` and runs a full `window.draw(cx)`: the dirty view misses its `CachedRegion` cache and re-renders, and every unchanged `CachedRegion` in the window still executes `Scene::replay`, walking all cached primitives and re-inserting each one into `BoundsTree`.

Three other repeating `.with_animation(...)` elements in `crates/runner-app/src/` also omit `with_max_fps(...)`, causing uncapped 120 Hz view invalidation while they are visible: the `SessionOverlayKind::Archiving` pulsing dot (`ui/session_overlay.rs`), the rotating update arc (`surfaces/update_ui.rs`), and the indeterminate agent-update progress bar (`surfaces/background_tasks.rs`).

## Design

Pinned `gpui-pre 0.3.14` already provides two built-in mechanisms that fix this cleanly without modifying GPUI: scene-level `Svg::with_timed_transformation` for SVGs, and `Animation::with_max_fps` for non-SVG element animations.

### 1. Scene-level timed transformation for `ui::button::spinner`

Replace `.with_animation(...)` in `crates/runner-app/src/ui/button.rs::spinner` with `Svg::with_timed_transformation`:

```rust
const SPINNER_PERIOD: Duration = Duration::from_millis(900);
const SPINNER_MAX_FPS: f32 = 30.;

pub fn spinner(_id: impl Into<ElementId>, size: f32, color: gpui::Hsla) -> AnyElement {
    svg()
        .flex_none()
        .path("loader.svg")
        .size(rems(size / 16.))
        .text_color(color)
        .with_timed_transformation(
            TimedTransformation::rotation(SPINNER_PERIOD, Transformation::default())
                .with_max_fps(SPINNER_MAX_FPS),
        )
        .into_any_element()
}
```

Why this works in `gpui-pre 0.3.14`:

- **Zero `window.draw` when idle**: `Svg::paint` paints the icon once as a `MonochromeSprite` carrying a `SpriteAnimation`. On subsequent ticks when no view is dirty (`should_draw == false`), `Window` takes the `else if needs_present` fast path (`window.advance_scene_animations(cx); window.present();`), mutating only each animated sprite's transformation matrix in-place in `scene.monochrome_sprites` with zero layout, zero view re-render, zero `Scene::replay`, and zero `BoundsTree::insert`.
- **Paced presentation without capping interaction**: `.with_max_fps(30.)` sets `scene_animation_interval` to `33.333 ms` (~27 steps per 900 ms revolution, smooth on a 12–24 px spinner and matching GPUI's inactive/low-power frame interval), so deferred display-link ticks skip Metal/DirectX/WGPU command encoding and presentation. In `gpui-pre 0.3.14`'s `window.rs`, GPUI ignores `scene_animation_interval` whenever `has_demand_besides_animation` is true, so typing, scrolling, hovering, and terminal streaming still run at the display's full refresh rate.
- **No clipping**: `loader.svg` in `crates/runner-app/src/assets.rs` is a circular arc centered at `(12, 12)` with radius `9` and stroke width `2` inside a `24×24` `viewBox`, leaving 2 units of margin on every edge when rotated around `bounds.center()`.
- **Phase-locked and `CachedRegion`-safe**: `TimedTransformation` derives phase from GPUI's shared `synced_animation_epoch`, so multiple working rows in the sidebar spin in unison without needing per-element `AnimationState` or a `Stateful<Svg>` wrapper. `Scene::replay` explicitly re-registers animated `MonochromeSprite`s via `insert_animated_sprite`, preserving animation across `CachedRegion` / `AnyView::cached` replays.
- **Reduce Motion and cross-platform**: `Svg::paint` checks `!cx.reduce_motion()` and renders the spinner static at its starting pose when Reduce Motion is enabled. `Scene::advance_animations` mutates renderer-agnostic `MonochromeSprite` transforms before `platform_window.draw(&scene)`, so macOS (Metal), Windows (DirectX), and Linux (WGPU) all get the same fix.
- **Drop-in signature**: keeping `spinner(_id: impl Into<ElementId>, size: f32, color: gpui::Hsla) -> AnyElement` avoids churning 18 call sites across `runner-app` and preserves `usage.rs`'s `catalog-usage-ui.json` golden intact. Remove now-unused `Animation` / `AnimationExt` / `percentage` imports in `button.rs` if nothing else in the file uses them.

This single change covers every spinner in the app, including `sidebar/elements.rs` (`sidebar-working-indicator`), `ui/button.rs` (loading buttons), `ui/session_control.rs`, `ui/session_overlay.rs` (`Starting`/`Resuming`), `ui/agent_status.rs`, `surfaces/app_shell/usage.rs`, `surfaces/agent_update.rs`, `surfaces/background_tasks.rs`, `surfaces/start_chat/{setup,launcher}.rs`, `surfaces/settings/{remote,remote/account,agents/render,agents/presentation}.rs`, and `surfaces/remote_client/workspace/render.rs`.

### 2. Cap the remaining repeating `.with_animation(...)` call sites

Add `.with_max_fps(30.)` to the other three indefinite repeating `.with_animation(...)` sites in `crates/runner-app/src/` (sharing a small constant or matching `30.` fps):

1. `crates/runner-app/src/ui/session_overlay.rs` — `SessionOverlayKind::Archiving` pulsing dot (`Animation::new(Duration::from_millis(800)).repeat().with_max_fps(30.)`).
2. `crates/runner-app/src/surfaces/update_ui.rs` — `UpdateIcon::Arc` rotating canvas arc (`Animation::new(Duration::from_millis(1100)).repeat().with_max_fps(30.)`), preserving its existing `if animate` active-window guard.
3. `crates/runner-app/src/surfaces/background_tasks.rs` — `progress()` indeterminate bar (`Animation::new(Duration::from_millis(1100)).repeat().with_max_fps(30.)`).

With `with_max_fps(30.)`, GPUI's `AnimationElement` switches from per-frame `window.request_animation_frame()` to a `1 / 30 s` timer, eliminating uncapped 120 Hz view redraws during transient archiving, app-update, and agent-update states while keeping their visuals and `reduce_motion` handling unchanged.

### 3. Update GPUI rendering architecture notes

Add a short **Animations** subsection to `docs/tech/gpui-rendering.md` explaining the difference between `Svg::with_timed_transformation` (scene-level sprite transforms with zero `Window::draw` / `Scene::replay` when idle) and `AnimationExt::with_animation` (element-level view invalidation, which must set `.with_max_fps(...)` for repeating animations so it does not drive 120 Hz redraws).

## Scope

### In scope

- Migrate `crates/runner-app/src/ui/button.rs::spinner` to `Svg::with_timed_transformation` with `900 ms` period and `30.` fps cap.
- Add `.with_max_fps(30.)` to the repeating animations in `crates/runner-app/src/ui/session_overlay.rs`, `crates/runner-app/src/surfaces/update_ui.rs`, and `crates/runner-app/src/surfaces/background_tasks.rs`.
- Add automated regression tests in `runner-app` covering zero view invalidation for `spinner()`, sidebar working-spinner redraw isolation in `terminal/redraw_tests.rs`, and timer-driven `max_fps` pacing for the three capped repeating animations.
- Document the pattern briefly in `docs/tech/gpui-rendering.md`.

### Out of scope

- Modifying or upgrading `gpui-pre` (stays pinned at `0.3.14`).
- Fixing synchronous `fs::canonicalize()` / `normalize_checkout_path` calls during sidebar layout ([#1510](https://github.com/yicheng47/runner/issues/1510)).
- Fixing remote terminal wake and 5 s latency-ping `NativeRoot` re-renders ([#1535](https://github.com/yicheng47/runner/issues/1535)).
- Changing finite short transition animations that call `window.request_animation_frame()` (`sidebar_visibility`, drawer/panel springs, smooth scroll) or the already-static `loader.svg` in `surfaces/files/panel_view/roots.rs`.
- Changing user-visible screens, settings, shortcuts, or CLI help. **Affected `docs/guide/` pages: none.**

## Verification

### Automated

In `gpui-pre 0.3.14`, `Window::rendered_frame`, `Window::advance_scene_animations`, and `Scene::animation_frame_interval()` are `pub(crate)` and already covered by GPUI's own tests in `elements/svg.rs`. External `runner-app` tests verify the public contract directly:

1. **Spinner unit tests (`crates/runner-app/src/ui/button.rs`)**:
   - Rendering `spinner(...)` inside a test view schedules `0` per-frame callbacks (`window.simulate_next_frame(cx) == 0`).
   - Advancing the test clock across multiple revolutions (`cx.executor().advance_clock(...)` + `cx.run_until_parked()`) produces `0` additional renders of the enclosing view.
   - Rendering `spinner(...)` with `cx.set_reduce_motion(true)` succeeds with `0` next-frame callbacks and `0` re-renders.
2. **Working-spinner redraw isolation (`crates/runner-app/src/terminal/redraw_tests.rs`)**:
   - With at least one session in `Activity::Working` so the sidebar renders its working spinner beside visible terminal panes, assert `window.simulate_next_frame(cx) == 0` and assert that advancing the clock produces `0` additional `RenderCounts` increments for `"sidebar"`, sidebar rows, `"side-panel"`, `"pane:..."`, and `"terminal:..."` (locking down both zero invalidation and `CachedRegion` stability; note the existing test forced all sessions to `Activity::Idle`, which is why this bug slipped past it).
3. **Throttled repeating animations (`session_overlay.rs`, `update_ui.rs`, `background_tasks.rs`)**:
   - Verify each capped repeating animation schedules `0` immediate `on_next_frame` callbacks (`window.simulate_next_frame(cx) == 0`), does not re-render before its `1 / 30 s` interval elapses, advances once the clock crosses the interval, and stays static under `cx.set_reduce_motion(true)` (mirroring `gpui`'s `test_max_fps_schedules_timer_driven_frames`).
4. **Stability & workspace gates**:
   - Loop any new async/harness tests with `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'`.
   - Run `make verify` (`check` + `test` + `clippy` + `fmt-check`).

### Live QA (macOS)

Live QA is required under `AGENTS.md` Test Scope because this changes live UI rendering and animation behavior across the desktop app. Run in the `qa` slot (default crew: `neon trio`) and record evidence in `docs/tests/runs/1536-spinner-scene-animation-mac.md`:

1. **`TERM-PERF-02` + working-spinner idle-terminal CPU and `sample`**:
   - On a quiet macOS host with the sidebar visible, record `uptime` and measure the development app (`Runner`) and `runnerd` with `top -l 5 -s 2 -pid <pid> -stats pid,cpu,command` plus `sample <pid> 3` across: (a) one visible idle chat, (b) a bounded shell spinner, (c) an active working agent chat with the sidebar spinner animating while its terminal is mostly quiet (for example, an agent running `sleep 60` or thinking), and (d) the shell spinner beside an idle split pane.
   - Pass criteria: working-agent idle-terminal app CPU drops decisively from the ~30–35% baseline (target under 10% of one core when terminal output is quiet, matching `TERM-PERF-02`'s shell-spinner threshold), shell-spinner cases stay under 10% of one core, and `sample` shows no continuous 120 Hz `Window::draw` → `Sidebar::render_sidebar_contents` / `Scene::replay` / `BoundsTree::insert` loop.
   - Record the busy-agent measurement against [#840](https://github.com/yicheng47/runner/issues/840) so Jason can decide whether `#840` closes or narrows.
2. **Visual & interaction check (Dark and Light themes)**:
   - Confirm the sidebar working spinner rotates smoothly with no clipping, offset, or jitter in normal and narrow sidebars (and with multiple working sessions spinning in phase), while typing and scrolling in a terminal pane remain responsive.
   - Spot-check at least one non-sidebar `spinner()` (such as Usage refresh or a loading button) and confirm it renders and spins cleanly.
   - If macOS Reduce Motion can be safely toggled and restored during QA, confirm the spinner renders static under Reduce Motion and resumes spinning after restoring; otherwise note the OS-toggle limitation explicitly alongside the automated `reduce_motion` test.
3. **Platform gap note**:
   - Windows (DirectX) and Linux (WGPU) share `Scene::advance_animations` and are covered by CI builds/tests; native Windows and Linux live visual/CPU checks remain unverified platform gaps unless run on those hosts.
