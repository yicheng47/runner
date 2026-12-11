# GPUI as the terminal renderer uses it

Checked against `gpui` 0.3.0 (`zed-industries/gpui@v0.3.0`, `531fd5d`), which Runner pins exactly. Core source: `~/.cargo/registry/src/*/gpui-0.3.0/src/`; platform windows: `gpui_platform_macos-0.3.0/src/`, `gpui_platform_windows-0.3.0/src/` (DirectWrite text), and `gpui_platform_linux-0.3.0/src/`; Apple Metal renderer and CoreText text system: `gpui_platform_apple-0.3.0/src/`; Windows Direct3D 11 renderer: `gpui_renderer_d3d11-0.3.0/src/`; Linux WGPU renderer and text system: `gpui_renderer_wgpu-0.3.0/src/`. This note covers the slice of GPUI the terminal element touches; it is not a general GPUI tutorial.

GPUI is Zed's UI framework. The comparison that helps most from React: state lives in retained entities, and there is no virtual DOM — views normally rebuild their element tree on each frame unless wrapped in GPUI's view cache (`AnyView::cached`, which Runner uses in `terminal/viewport.rs` so an unchanged terminal can replay its cached prepaint and paint ranges). Layout is taffy, a Rust flexbox implementation. Painting produces a list of GPU primitives, and Metal draws them on macOS.

## The frame

Read `window.rs`, the `draw` function, then `draw_roots` right below. One frame is:

1. The root view's `render` builds the element tree. `draw_roots` stretches auto-sized window roots to the viewport before layout; a test measuring content height must measure a child, not that root.
2. `prepaint_as_root` runs `request_layout` on every element to register taffy nodes, computes the layout, then calls `prepaint` on every element with its final bounds. Hitboxes are inserted during this pass.
3. The window computes the mouse hit test against the new hitboxes.
4. `paint` runs on every element. Elements push primitives into the scene and register mouse listeners and input handlers.
5. The frame is finished: the text layout cache rolls over, the new frame swaps with the rendered one, focus-change listeners fire, and the window is flagged to present, which hands the scene to the platform window.

Frames are drawn on demand at display-link ticks. On macOS 14 and later, each window is paced by its view's `CADisplayLink` (`gpui_platform_apple/src/display_link.rs`, `DisplayLinkFrames`) that pauses when GPUI has nothing to draw, while macOS 12 and 13 keep the shared `CVDisplayLink` registry (`gpui_platform_macos/src/display_link.rs`). Something calls `notify` on an entity, the invalidator marks the window dirty, and the next display-link tick draws. If nothing is dirty and there is no requested refresh, nothing draws. Windows inherit `WindowOptions` pacing defaults of about 30 fps when inactive (`inactive_frame_interval = Some(33.333 ms)`) or in Low Power Mode (`low_power_frame_interval = Some(33.333 ms)`), and about 60 fps under serious or critical thermal pressure (`thermal_frame_interval = Some(16.667 ms)`). That is the whole reason Runner's terminal waker exists: the PTY thread cannot call `notify`, so it sends on a channel and a GPUI task does the notify.

Every paint-phase API asserts the phase in debug builds (`debug_assert_paint`, `debug_assert_prepaint`). Calling `paint_quad` from prepaint or `insert_hitbox` from paint panics in a dev build, which is the fastest way to learn the contract.

## The Element trait

`element.rs`. Three methods with typed state threaded forward: `request_layout` returns a `LayoutId` and some state, `prepaint` receives the bounds and returns more state, `paint` receives both. The module docs say most code should use `div` and the built-in elements, and to implement `Element` only when you need manual control, with a code editor as the example. A terminal is the same case: the grid is not flexbox. So Runner's `TerminalElement` asks taffy for one node that fills its parent, and does everything else by hand.

`request_layout` on the window takes a `Style` and child layout ids and registers a taffy 0.16 node. GPUI snaps authored absolute lengths (including padding and gaps) to device pixels before layout, then snaps absolute outer edges after layout. `relative(1.)` for both dimensions is "fill the parent". `element.rs` provides a blanket `impl<T: Element> IntoElement for T`, so custom elements do not implement `IntoElement` manually.

## The Scene

`scene.rs`. The scene is a struct of `Vec`s, one per primitive kind: `Shadow`, `Quad`, `PaintedPath`, `Underline`, `MonochromeSprite`, `SubpixelSprite`, `PolychromeSprite`, `PaintSurface`, `PaintNativeView`. A quad is a rectangle with a background, border, corner radii, and a content mask. A monochrome sprite is a glyph from the atlas tinted one colour; a subpixel sprite carries an LCD glyph for platforms that use subpixel text rendering. A polychrome sprite is an image or a colour emoji. A path is a set of curve-tiled contours. A surface is a platform video or camera layer, and a native view wraps an embedded platform view.

`insert_primitive` clips the primitive's bounds to its content mask, drops empty primitives, and uses the current layer's order or inserts the bounds into a self-balancing SIMD `BoundsTree` (`bounds_tree.rs`) to assign a draw order, so overlapping primitives keep painter's order even though they are stored by kind. `batches` then walks the order and yields maximal runs of the same kind. The Metal renderer in `gpui_platform_apple/src/metal_renderer.rs`, in `draw_primitives_to_texture` (called from `render_frame` under `draw`), first runs an opaque-quad depth prepass (`draw_opaque_quads`) and then walks `scene.batches()` with depth testing enabled: one instanced draw call per batch for shadows, quads, inline path tiles (`draw_path_tiles`), underlines, and sprite batches, while `draw_surfaces` loops over each `PaintSurface` individually.

A terminal frame therefore compiles to roughly: one background quad, a batch of merged background quads, selection quads, one large batch of glyph sprites, a path batch for box drawing, and underlines. Runner's quad merging in prepaint is about keeping those batches short.

## Animations

`elements/svg.rs`, `scene.rs`, and `window.rs`. For repeating SVG transforms such as `ui::button::spinner`, prefer `Svg::with_timed_transformation` with `TimedTransformation::rotation(...).with_max_fps(...)`. `Svg::paint` paints the icon once as an animated `MonochromeSprite` (`Scene::insert_animated_sprite`), and on display-link ticks where no view is dirty `Window` skips `Window::draw` entirely and calls `Window::advance_scene_animations` (`Scene::advance_animations`) to mutate sprite transforms in place before presenting — avoiding view re-renders, `CachedRegion` `Scene::replay`, and `BoundsTree::insert`. `with_max_fps` sets `scene_animation_interval` while nothing else demands a frame, while GPUI ignores that interval whenever `has_demand_besides_animation` is true so typing, scrolling, and terminal output keep full refresh rate; `Scene::replay` preserves animated sprites across cached views, and `Svg::paint` holds a static starting pose under `App::reduce_motion()`.

`elements/animation.rs`. By contrast, `AnimationExt::with_animation` drives element-level animation by invalidating the owning view: with `max_fps: None` it calls `window.request_animation_frame()` every display-link tick, marking the owning view dirty and forcing a full `Window::draw` (including `Scene::replay` of every cached terminal pane) at the display's full refresh rate (120 Hz on ProMotion). Repeating `.with_animation(...)` indicators that cannot be expressed as an `Svg` transform must set `.with_max_fps(...)` (such as `30.`), which switches `AnimationElement` to a timer-driven `1 / max_fps` schedule instead of per-frame callbacks; like timed SVG transformations, `AnimationElement` holds a static pose under `App::reduce_motion()`.

## Text

`text_system.rs` and `text_system/line.rs`. The steps:

- `resolve_font` turns a `Font` description into a `FontId` through the platform text system, CoreText on macOS.
- `em_advance` returns the width of the letter m at a size. Runner multiplies it by `window.scale_factor()` and rounds once to establish `DeviceGrid`'s integer device-pixel `cell_w_dp`.
- `layout_line` asks the platform to shape text and font runs into an `Arc<LineLayout>`: ascent, descent, width, and runs of `ShapedGlyph`, each with a glyph id, an x/y position, emoji flag, and its byte index in the text. Runner calls `layout_line` directly with font-only `TextRun`s for terminal grid text and block-cursor text so shaping stays cached across color, hover, and find-highlight changes while preserving `calt` ligatures.
- `paint_glyph` and `paint_emoji` in `window.rs` paint individual shaped glyphs at explicit origins, resolving through the per-window glyph cache (`window.glyph_cache`) into the sprite atlas on demand. `paint_glyph` quantizes origins to the nearest subpixel variant (`SUBPIXEL_VARIANTS_X = 4`, `SUBPIXEL_VARIANTS_Y = 1`) with midpoint ties toward zero (`round_half_toward_zero`) and pushes either a `SubpixelSprite` (when subpixel rendering is active) or a `MonochromeSprite`; because Runner places ASCII terminal glyphs on integer device-pixel `DeviceGrid` columns (`dp_to_px(col_x_dp)`), ASCII columns land consistently on `subpixel_variant.x == 0`. `paint_emoji` instead rounds the scaled origin to whole device pixels with `round_half_toward_zero`, uses the default subpixel variant, and pushes a `PolychromeSprite`.
- `paint_underline` and `paint_strikethrough` draw grid-column decoration runs at snapped device-pixel Y offsets (`underline_y_offset` and `line.rs`'s strikethrough formula) and exact integer-dp widths.
- `window.paint_layer` wraps all terminal glyph sprites (`paint_glyph` / `paint_emoji`) and grid-run decorations (`paint_underline` / `paint_strikethrough`) into one shared scene layer so underlines/strikethroughs draw under sprites and glyphs batch cleanly without per-glyph bounds-tree interleaving. Backgrounds, procedural cells, Kitty images, and the cursor stay strictly outside this text layer so painter's order is preserved.
- `shape_line` + `ShapedLine::paint(origin, line_height, TextAlign::Left, None, window, cx)` remain in use for IME marked-text preedit, anchored at `DeviceGrid::cell_origin` with `DeviceGrid::cell_height_px()`.

### The layout cache

`text_system/line_layout.rs`. `LineLayoutCache` keeps two frames of layouts keyed by text, font size, font runs, and forced width. A lookup checks the current frame, then moves a hit from the previous frame forward, and only shapes on a miss. `finish_frame` swaps the two and clears the old one; a font-generation change also invalidates the cache. Because Runner passes font-only `TextRun`s to `layout_line` (carrying cell colors in a side `Vec<Hsla>` and decorations in grid runs), color, link-hover, and find-highlight changes reuse the cached `LineLayout` without re-shaping. Non-ASCII, wide, and combining cells still shape one cell at a time so fallback font advances never skew following columns, and the cache keeps repeated cells cheap. `layout_line` has a `force_width` option that snaps glyph x only when drift exceeds a whole logical pixel, so Runner leaves it `None` and places ASCII glyphs directly on `DeviceGrid` columns during paint.

## Paths

`path_builder.rs` wraps `lyon_path` for SVG-style path commands and uses `tiny-skia-path` to expand strokes into filled outlines, then splits contours into xy-monotone quadratic curves (`PathCurve`) and tiles (`PathTiles`) rather than CPU-tessellated triangles. `paint_path` on the window attaches the device scale factor, current content mask, and opacity, and inserts a `PaintedPath` primitive. Runner's `glyphs.rs` uses this for the box-drawing shapes that are not plain rectangles. Plain rectangles go through `paint_quad`, which is cheaper and batches with everything else.

## Content masks

`with_content_mask` pushes a clip rect intersected with the current one for the duration of a closure. Every primitive carries the mask at insert time, and the shader discards pixels outside it. Runner clips each procedural glyph and the cursor glyph to its cell this way.

## Hitboxes and mouse

`insert_hitbox` runs in prepaint and hands back a fresh id every frame, pushed onto the next frame's hitbox list. After prepaint the window runs a hit test at the mouse position and stores the hovered ids; `is_hovered` is a membership check against that list. This is the contract behind the comment in Runner's prepaint that `is_hovered` is always false there: the hit test has not run yet for the ids just inserted.

`on_mouse_event` runs in paint and registers a boxed listener for this frame only. Dispatch has a `Capture` phase from root to leaf, then `Bubble` from leaf to root. Runner uses `Bubble` for mouse down so a listener nearer the leaf can claim the click first, and `Capture` for move and up so an in-progress drag keeps receiving events even when the pointer leaves the element. `on_modifiers_changed` is the same shape and lets the link underline follow the modifier key without the mouse moving.

`set_cursor_style` takes the hitbox so the style applies only while that hitbox is hovered. `set_tooltip` registers a tooltip view with a visibility check the window re-runs each frame.

## IME input

`handle_input` runs in paint and, if the focus handle is focused, registers an input handler with the platform window. On macOS that becomes the `NSTextInputClient` the system IME talks to. The trait in `input.rs` is `EntityInputHandler`: text for range, selected range, marked range, unmark, replace text in range, replace and mark text in range, bounds for range, character index for point. Upstream also provides default hooks for paste, changing the selection, UTF-16 text length, input acceptance/configuration and editable ranges; Runner does not adopt those hooks in #733. `ElementInputHandler` adapts an entity implementing that trait plus the element's bounds.

Runner's `TerminalInput` implements it. Pinyin composition works because the platform calls `replace_and_mark_text_in_range` with the in-progress candidate, Runner stores it as marked text, the element paints it at the cursor cell with an underline, and `replace_text_in_range` on commit sends the final text to the PTY. `bounds_for_range` is what positions the candidate window under the cursor cell.

## Entities

`Entity<T>` in `app/entity_map.rs` is a retained, reference-counted handle to state that outlives frames. `update` takes a closure with the state and a `Context`, and `notify` on that `Context` marks the owning view dirty. `read` borrows it. `TerminalInteraction` and `TerminalInput` are entities so drag state and IME composition survive while the element itself is rebuilt each frame. `cx.spawn` on a context starts a task that can `update` a weak handle later, which is how the autoscroll timer and the link tooltip delay are driven.

`Window::focus` and `blur` take `&mut App` and clear pending multi-stroke keystrokes when focus changes. `App::open_window` is asynchronous and returns `Task<Result<WindowHandle<V>>>`; dropping a pending task cancels the window open, so Runner detaches a driver task and tracks pending labels in `surfaces/windowing/windows.rs`. Test-support `Frame::clear` clears `debug_bounds` each frame, so selectors describe the current frame.

`Window::refresh` marks the whole window dirty without naming a view; Runner uses it from the tooltip delay task.

## Where the two libraries meet

The mirror actor's `libghostty-vt` terminal is the source of truth and publishes an immutable `ViewportSnapshot` (`ScreenView`) via `RenderState` whenever visible cells, cursor, or selection change. On every terminal repaint (when `TerminalViewport` is invalidated rather than replayed from GPUI's cached view), `TerminalElement::prepaint` establishes one `DeviceGrid` in integer device pixels, reads the published `ViewportSnapshot` directly — with no actor lock or scrollback copy — and walks every visible cell into grid-indexed quads, `CellRectDp` procedural geometry, cached font-only `LineLayout`s painted inside a single text-only `window.paint_layer` via `paint_glyph` / `paint_emoji` / `paint_underline` / `paint_strikethrough`, and 1:1 device-pixel Kitty placements. The work is bounded by columns times rows, shaping is cached across color/decoration changes, and quads merge strictly by grid interval, so a full viewport walk is cheaper than incremental diffing.

## Reading order

1. `element.rs`: the first 120 lines, module docs and the `Element` trait.
2. `window.rs`: `draw`, `draw_roots`, `paint_quad`, `paint_glyph`, `insert_hitbox`, `on_mouse_event`, `handle_input`, `with_content_mask`.
3. `scene.rs`: `Scene`, `insert_primitive`, `batches`.
4. `text_system.rs`: `shape_line`, `TextRun`, `em_advance`; then `text_system/line.rs` `paint_line` and `text_system/line_layout.rs` `layout_line` and `finish_frame`.
5. `input.rs`: `EntityInputHandler`.
6. `gpui_platform_apple/src/metal_renderer.rs`: the batch loop in `draw_primitives_to_texture`, to see the primitives become draw calls.
