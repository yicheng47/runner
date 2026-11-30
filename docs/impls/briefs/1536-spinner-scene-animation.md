# #1536 — Move spinner animations to GPUI scene-level timed transformations

## Starting point

- Issue: [#1536](https://github.com/yicheng47/runner/issues/1536) (related: [#840](https://github.com/yicheng47/runner/issues/840), [#1510](https://github.com/yicheng47/runner/issues/1510), [#1535](https://github.com/yicheng47/runner/issues/1535)).
- Branch: `fix/1536-spinner-scene-animation`, based on `origin/main` at `05c59890`.
- Worktree: `.worktrees/fix-1536-spinner-scene-animation` (root checkout stays on `main`; use this worktree's own `target/`, never a shared `CARGO_TARGET_DIR`).
- Authoritative spec: [docs/features/1536-spinner-scene-animation.md](../../features/1536-spinner-scene-animation.md).

## Problem and outcome

While any sidebar session is `Working`, `Runner.app` burns **30.9–35.5% CPU** on a 120 Hz macOS display even with idle terminals. `ui::button::spinner` uses `AnimationExt::with_animation` with `max_fps: None`, which calls `window.request_animation_frame()` every display-link tick (`120 Hz`), marks the owning view dirty, forces a full `Window::draw`, rebuilds `Sidebar::render_sidebar_contents`, and forces every unchanged `CachedRegion` terminal pane to run `Scene::replay` / `BoundsTree::insert`. Three other repeating `.with_animation(...)` indicators (`session_overlay.rs`, `update_ui.rs`, `background_tasks.rs`) also omit `with_max_fps(...)`.

Outcome: `ui::button::spinner` runs on GPUI's built-in scene-level `Svg::with_timed_transformation` (`TimedTransformation::rotation(900 ms)` + `.with_max_fps(30.)`) with zero `Window::draw` / `Scene::replay` when idle, and the three remaining repeating `.with_animation(...)` indicators cap redraws at `30.` fps.

## Read first

- [docs/features/1536-spinner-scene-animation.md](../../features/1536-spinner-scene-animation.md)
- `crates/runner-app/src/ui/button.rs` (`spinner`) and `crates/runner-app/src/assets.rs` (`LOADER`)
- `crates/runner-app/src/ui/session_overlay.rs` (`SessionOverlayKind::Archiving`), `crates/runner-app/src/surfaces/update_ui.rs` (`UpdateIcon::Arc`), `crates/runner-app/src/surfaces/background_tasks.rs` (`progress`)
- `crates/runner-app/src/terminal/redraw_tests.rs`
- `docs/tech/gpui-rendering.md` and `docs/tests/regression/terminal.md` (`TERM-PERF-02`)

## Deliverables and boundaries

1. **Scene-animated `spinner()`**: Switch `crates/runner-app/src/ui/button.rs::spinner` to `Svg::with_timed_transformation(TimedTransformation::rotation(Duration::from_millis(900), Transformation::default()).with_max_fps(30.))`. Keep the `spinner(_id: impl Into<ElementId>, size: f32, color: gpui::Hsla) -> AnyElement` signature so all 18 call sites and `catalog-usage-ui.json` stay untouched; remove unused imports in `button.rs`.
2. **Cap remaining repeating animations**: Add `.with_max_fps(30.)` to the repeating `Animation::new(...).repeat()` calls in `ui/session_overlay.rs` (`Archiving` dot), `surfaces/update_ui.rs` (`UpdateIcon::Arc`, preserving its `if animate` active-window guard), and `surfaces/background_tasks.rs` (`agent-task-progress`).
3. **Rendering note**: Add a brief **Animations** subsection to `docs/tech/gpui-rendering.md` contrasting `Svg::with_timed_transformation` with `AnimationExt::with_animation` + `.with_max_fps(...)`.
4. **Automated tests (`runner-app`)**: Using public GPUI test APIs (`window.simulate_next_frame(cx)`, `cx.executor().advance_clock(...)`, `cx.set_reduce_motion(true)`, `RenderCounts`):
   - `ui/button.rs`: `spinner()` schedules `0` next-frame callbacks, causes `0` view re-renders across elapsed time, and renders cleanly under `reduce_motion`.
   - `terminal/redraw_tests.rs`: a session in `Activity::Working` (sidebar spinner visible beside terminal panes) schedules `0` next-frame callbacks and causes `0` additional renders of `"sidebar"`, sidebar rows, `"side-panel"`, panes, or terminals.
   - `session_overlay.rs`, `update_ui.rs`, `background_tasks.rs`: each capped repeating animation schedules `0` immediate next-frame callbacks, stays idle before `1 / 30 s`, advances after `1 / 30 s`, and stays static under `reduce_motion`.
5. **Non-goals**: Do not touch `gpui-pre` (`0.3.14`), `#1510`, `#1535`, finite transition animations (`sidebar_visibility`, springs, smooth scroll), or `docs/guide/` (no user-visible UI/CLI changes).

## Validation and handoffs

- **Coder**: Implement deliverables, run `cargo nextest run -p runner-app --stress-count 20 -E '<filter>'` on new async/harness tests, and run `make verify`. Fold this brief into the implementation commit and hand off to `reviewer`.
- **Reviewer**: Verify the diff against the spec (`Svg::with_timed_transformation`, `30.` fps caps, `animate`/`reduce_motion`, test stability), name the live QA checks below, and add `reviewed` when clean.
- **QA (`qa` slot, macOS)**: Take `script/qa-lock acquire --timeout 540`, test in this worktree, record results in `docs/tests/runs/1536-spinner-scene-animation-mac.md`, then release the lock:
  - **`TERM-PERF-02` + working-spinner CPU/sample**: Measure dev `Runner` and `runnerd` (`top -l 5 -s 2 -pid <pid> -stats pid,cpu,command` + `sample <pid> 3`) for idle chat, bounded shell spinner, working agent chat with quiet terminal (`sleep 60` or thinking), and shell spinner beside an idle split pane (sidebar visible). Confirm working-agent idle-terminal CPU drops well below 30–35% (target <10% of one core), shell-spinner cases stay <10%, and `sample` shows no 120 Hz `Window::draw` / `Scene::replay` / `BoundsTree::insert` loop. Note the busy-agent result against `#840`.
  - **Visual & interaction**: Confirm smooth, unclipped rotation of the sidebar working spinner (Dark/Light, normal/narrow sidebar, multiple working rows in phase, responsive terminal typing/scrolling) and a non-sidebar `spinner()`. Record Windows/Linux native live checks as platform gaps.

## Authorization

Prepared on a draft PR for handoff to another machine. Recommended crew: **neon trio** (`coder`, `reviewer`, `qa`, 3 agents); confirm the crew with Jason on the receiving machine before starting the mission. Once authorized and launched, the crew may implement, validate, commit, push `fix/1536-spinner-scene-animation`, mark the draft PR ready for review, and drive CI green.
