//! Custom GPUI element painting the terminal screen view on one authoritative
//! integer device-pixel grid (`DeviceGrid`): backgrounds, selections, find
//! highlights, procedural box-drawing/blocks, grid-locked text & decorations,
//! Kitty images, cursor, and IME preedit.
//!
//! Alignment strategy: ASCII spans coalesce into font-only `TextRun`s shaped
//! via GPUI's cached `TextSystem::layout_line` (preserving `calt` ligatures
//! without color/decoration cache churn) and paint glyph-by-glyph at exact
//! integer device-pixel column origins inside one text-only `paint_layer`;
//! custom terminal graphics paint procedurally on integer `CellRectDp`;
//! non-ASCII, wide, and combining cells shape per cell and paint at their
//! column origin so fallback font advances never skew the grid.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    fill, linear_color_stop, linear_gradient, outline, point, px, relative, AnyTooltip, AnyView,
    App, Bounds, ContentMask, Context, CursorStyle, DispatchPhase, Element, Entity, EntityId,
    FocusHandle, Font, FontFallbacks, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, LineLayout, MouseButton as GpuiMouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, ScrollDelta, ScrollEvent, ShapedLine,
    SharedString, StrikethroughStyle, Style, Task, TextAlign, TextRun, UnderlineStyle, Window,
};

use runner_app::terminal_ime::{TerminalInput, TerminalInputHandler};
use runner_app::terminal_resize::{
    resolve_size_push, RemoteZeroCellState, SizePushVerdict, TerminalGridSize,
};
use runner_app::theme;
use runner_app::ui::tooltip::tooltip_view;
use runner_terminal::mappings::{
    encode_mouse_motion_at, encode_mouse_press_at, encode_mouse_release_at, MouseButton,
    MouseModifiers, MousePosition,
};
use runner_terminal::palette::{self, Color, NamedColor, Rgb, TerminalPalette};
use runner_terminal::terminal::{
    FileLinkContext, LinkLookup, LinkTarget, TerminalLink, TerminalMirror, WslLinkContext,
};
use runner_terminal::{
    point_to_viewport, viewport_to_point, CellFlags as Flags, Column, CursorShape, GridPoint,
    SelectionKind as SelectionType, Side, TerminalModeFlags as TermMode, ViewportPoint,
    ViewportSnapshot,
};

use super::glyphs::ProceduralCell;
use super::graphics::{
    paint_band, PaintOutcome, PaintedImage, PrepaintGuard, TerminalTextureCache, TextureStore,
};
use super::grid::{measure_terminal_grid, round_half_toward_zero, CellRectDp, DeviceGrid};
use crate::file_links::FileLinkRoute;

/// A row's height in logical pixels: the font size times the line-height
/// setting, rounded to whole logical pixels. Retained for test expectations on
/// non-terminal UI callers (e.g. file viewer line height); terminal panes snap
/// line height in device pixels via `DeviceGrid`.
#[cfg(test)]
pub(crate) fn row_height(font_size: f32, line_height_factor: f32) -> f32 {
    (font_size * line_height_factor).round()
}

#[derive(Clone, Copy)]
struct TerminalGeometry {
    pane_bounds: Bounds<Pixels>,
    grid: DeviceGrid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReportedPosition {
    Cell(usize, usize),
    Pixel(u32, u32),
}

fn reported_position(sgr_pixels: bool, position: MousePosition) -> ReportedPosition {
    if sgr_pixels {
        ReportedPosition::Pixel(position.pixel_x, position.pixel_y)
    } else {
        ReportedPosition::Cell(position.column, position.row)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TerminalHit {
    point: GridPoint,
    side: Side,
    viewport_column: usize,
    viewport_row: usize,
}

#[derive(Clone)]
enum DragKind {
    Link {
        initial: GridPoint,
        target: LinkTarget,
        moved: bool,
    },
    Local {
        selection_id: u64,
        initial: TerminalHit,
        alt_click: bool,
        moved: bool,
        started_at: Instant,
        column_select: bool,
    },
    Reported {
        last: (ReportedPosition, MouseModifiers),
    },
}

#[derive(Clone)]
struct DragState {
    generation: u64,
    button: MouseButton,
    kind: DragKind,
    autoscroll: i32,
    endpoint_column: usize,
    endpoint_side: Side,
    rows: usize,
}

/// How long the pointer rests on a link before its tooltip appears; matches
/// gpui's own hover tooltips.
const LINK_TOOLTIP_DELAY: Duration = Duration::from_millis(500);

/// Half a blink cycle, as in Terminal.app and xterm.
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Only a focused terminal in the active window blinks, on one timer that
/// stops when the terminal is no longer painted. `restart` is the output
/// sequence, typed input and cursor position: any change shows the cursor
/// again for a full interval.
#[derive(Default)]
struct CursorBlink {
    task: Option<Task<()>>,
    running: bool,
    hidden: bool,
    painted: bool,
    next_toggle: Option<Instant>,
    restart: Option<CursorBlinkRestart>,
}

type CursorBlinkRestart = (u64, u64, GridPoint);

#[derive(Clone)]
struct LinkTooltip {
    target: LinkTarget,
    modifier_held: bool,
    decision: crate::file_links::FileLinkDecision,
    local: bool,
    peer_pane: bool,
    #[cfg(test)]
    content: SharedString,
    view: AnyView,
    mouse_position: Point<Pixels>,
}

type HoverSignature = (
    GridPoint,
    u64,
    usize,
    (u16, u16),
    Option<PathBuf>,
    Option<WslLinkContext>,
);

static NEXT_SELECTION_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PassiveFramingSnapshot {
    pub(crate) active: bool,
    pub(crate) smaller_cols: bool,
    pub(crate) smaller_rows: bool,
    pub(crate) larger_cols: bool,
    pub(crate) larger_rows: bool,
    pub(crate) grid_bounds: Bounds<Pixels>,
    pub(crate) pane_bounds: Bounds<Pixels>,
    pub(crate) hatch_rects: Vec<Bounds<Pixels>>,
    pub(crate) inner_edges: Vec<Bounds<Pixels>>,
    pub(crate) right_fade: Option<Bounds<Pixels>>,
    pub(crate) bottom_fade: Option<Bounds<Pixels>>,
    pub(crate) fade_rgb: Rgb,
    pub(crate) margin_tag: Option<String>,
    pub(crate) cursor_painted: bool,
}

pub(crate) struct TerminalInteraction {
    session: Arc<TerminalMirror>,
    selection_id: u64,
    last_interactive: Option<bool>,
    pub(crate) pane_size: Option<TerminalGridSize>,
    remote_zero_cell: RemoteZeroCellState,
    scroll_accumulator: f32,
    drag: Option<DragState>,
    last_hover_motion: Option<(ReportedPosition, MouseModifiers)>,
    next_generation: u64,
    hovered_link: Option<TerminalLink>,
    hovered_link_signature: Option<HoverSignature>,
    hover_link_generation: u64,
    hover_signature: Option<HoverSignature>,
    hover_lookup_task: Option<Task<()>>,
    link_click_task: Option<Task<()>>,
    hover_tooltip_task: Option<Task<()>>,
    hover_tooltip_ready: bool,
    hover_modifiers: Option<(bool, bool, bool, bool)>,
    link_modifier_held: bool,
    hover_since: Option<Instant>,
    link_tooltip: Option<LinkTooltip>,
    blink: CursorBlink,
    graphics_registration: Option<(Arc<TextureStore>, u64, EntityId)>,
    #[cfg(test)]
    last_passive_framing: Option<PassiveFramingSnapshot>,
}

impl Drop for TerminalInteraction {
    fn drop(&mut self) {
        self.session.clear_selection_for(self.selection_id);
        if let Some((store, mirror_id, entity_id)) = self.graphics_registration.take() {
            store.unregister_pane(mirror_id, entity_id);
        }
    }
}

impl TerminalInteraction {
    pub(crate) fn new(session: Arc<TerminalMirror>) -> Self {
        Self {
            session,
            selection_id: NEXT_SELECTION_ID.fetch_add(1, Ordering::Relaxed),
            last_interactive: None,
            pane_size: None,
            remote_zero_cell: RemoteZeroCellState::default(),
            scroll_accumulator: 0.,
            drag: None,
            last_hover_motion: None,
            next_generation: 0,
            hovered_link: None,
            hovered_link_signature: None,
            hover_link_generation: 0,
            hover_signature: None,
            hover_lookup_task: None,
            link_click_task: None,
            hover_tooltip_task: None,
            hover_tooltip_ready: false,
            hover_modifiers: None,
            link_modifier_held: false,
            hover_since: None,
            link_tooltip: None,
            blink: CursorBlink::default(),
            graphics_registration: None,
            #[cfg(test)]
            last_passive_framing: None,
        }
    }

    pub(crate) fn active_selection_id(&self) -> u64 {
        if self.last_interactive != Some(false) && self.session.primary_selection_owner().is_none()
        {
            0
        } else {
            self.selection_id
        }
    }

    pub(crate) fn is_selecting(&self) -> bool {
        self.drag.is_some()
            || self
                .session
                .published_viewport_snapshot()
                .pane_selection(self.active_selection_id())
                .is_some()
    }

    fn sync_interactive_selection(&mut self, interactive: bool) -> u64 {
        let current_owner = self.session.primary_selection_owner();
        let needs_sync = self.last_interactive != Some(interactive)
            || (interactive && current_owner != Some(self.selection_id))
            || (!interactive && current_owner == Some(self.selection_id));
        if needs_sync {
            self.session
                .sync_pane_selection_owner(self.selection_id, interactive);
        }
        self.last_interactive = Some(interactive);
        self.selection_id
    }

    #[cfg(test)]
    pub(crate) fn passive_framing_snapshot(&self) -> Option<PassiveFramingSnapshot> {
        self.last_passive_framing.clone()
    }

    /// Whether this frame draws the cursor.
    fn cursor_visible(
        &mut self,
        blinking: bool,
        restart: CursorBlinkRestart,
        cx: &mut Context<Self>,
    ) -> bool {
        if !blinking {
            self.blink = CursorBlink::default();
            return true;
        }
        self.blink.painted = true;
        let now = cx.background_executor().now();
        if !self.blink.running || self.blink.restart != Some(restart) {
            self.blink.hidden = false;
            self.blink.restart = Some(restart);
            self.blink.next_toggle = Some(now + CURSOR_BLINK_INTERVAL);
        }
        if !self.blink.running {
            self.blink.running = true;
            self.blink.task = Some(cx.spawn(async move |weak, cx| {
                while let Some(wait) = weak
                    .update(cx, |this, cx| this.blink_wait(cx))
                    .ok()
                    .flatten()
                {
                    cx.background_executor().timer(wait).await;
                }
            }));
        }
        !self.blink.hidden
    }

    /// How long the blink timer sleeps next, toggling the cursor when its
    /// interval is up; `None` stops it.
    fn blink_wait(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        if !self.blink.running {
            return None;
        }
        let now = cx.background_executor().now();
        let next = self.blink.next_toggle?;
        if now < next {
            return Some(next - now);
        }
        if !std::mem::take(&mut self.blink.painted) {
            self.blink.running = false;
            self.blink.hidden = false;
            return None;
        }
        self.blink.hidden = !self.blink.hidden;
        self.blink.next_toggle = Some(now + CURSOR_BLINK_INTERVAL);
        cx.notify();
        Some(CURSOR_BLINK_INTERVAL)
    }

    #[cfg(test)]
    pub(crate) fn hovered_link(&self) -> Option<&TerminalLink> {
        self.hovered_link.as_ref()
    }

    fn link_tooltip_visible(&self) -> bool {
        self.hovered_link.is_some()
            && (self.hover_tooltip_ready
                || self
                    .hover_since
                    .is_some_and(|since| since.elapsed() >= LINK_TOOLTIP_DELAY))
    }

    fn set_hovered_link(
        &mut self,
        hovered_link: Option<TerminalLink>,
        window_handle: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> bool {
        if hovered_link == self.hovered_link {
            return false;
        }
        self.hover_link_generation = self.hover_link_generation.wrapping_add(1);
        let generation = self.hover_link_generation;
        let has_link = hovered_link.is_some();
        self.hover_since = has_link.then(Instant::now);
        self.hovered_link = hovered_link;
        if has_link {
            self.schedule_link_tooltip_redraw(generation, window_handle, cx);
        } else {
            self.hover_tooltip_task = None;
            self.hover_tooltip_ready = false;
        }
        true
    }

    fn schedule_link_tooltip_redraw(
        &mut self,
        generation: u64,
        window_handle: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.hover_tooltip_ready = false;
        self.hover_tooltip_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINK_TOOLTIP_DELAY).await;
            let should_refresh = this
                .update(cx, |this, cx| {
                    this.hover_tooltip_task = None;
                    if this.hover_link_generation != generation || this.hovered_link.is_none() {
                        return false;
                    }
                    this.hover_tooltip_ready = true;
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if should_refresh {
                let _ = window_handle.update(cx, |_, window, _| window.refresh());
            }
        }));
    }

    fn scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        geometry: TerminalGeometry,
        interactive: bool,
        window: &Window,
    ) -> bool {
        let lines = match event.delta {
            ScrollDelta::Lines(point) => {
                wheel_line_delta(point, event.modifiers.shift, cfg!(windows))
            }
            ScrollDelta::Pixels(point) => f32::from(point.y) / f32::from(window.line_height()),
        };
        let whole = accumulate_scroll(&mut self.scroll_accumulator, lines);
        if whole == 0 {
            return false;
        }
        if interactive {
            let (column, row) = viewport_cell(geometry, event.position);
            let position = mouse_position(&self.session, geometry, event.position, column, row);
            self.session
                .scroll_at(whole, event.modifiers.shift, position);
        } else {
            self.session.scroll_local(whole);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn link_tooltip(
        &mut self,
        target: LinkTarget,
        modifier_held: bool,
        decision: crate::file_links::FileLinkDecision,
        local: bool,
        peer_pane: bool,
        mouse_position: Point<Pixels>,
        cx: &mut App,
    ) -> Option<LinkTooltip> {
        let content = crate::file_links::link_tooltip_content(
            &target,
            modifier_held,
            decision,
            local,
            peer_pane,
            cx,
        )?;
        if let Some(cached) = self.link_tooltip.as_ref().filter(|cached| {
            cached.target == target
                && cached.modifier_held == modifier_held
                && cached.decision == decision
                && cached.local == local
                && cached.peer_pane == peer_pane
        }) {
            return Some(cached.clone());
        }
        let tooltip = LinkTooltip {
            target,
            modifier_held,
            decision,
            local,
            peer_pane,
            #[cfg(test)]
            content: content.clone(),
            view: tooltip_view(content, cx),
            mouse_position,
        };
        self.link_tooltip = Some(tooltip.clone());
        Some(tooltip)
    }

    fn clear_link_tooltip(&mut self) {
        self.link_tooltip = None;
    }

    #[cfg(test)]
    pub(crate) fn cached_link_tooltip(
        &self,
    ) -> Option<(crate::file_links::FileLinkDecision, SharedString)> {
        self.link_tooltip
            .as_ref()
            .map(|tooltip| (tooltip.decision, tooltip.content.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_hovered_link(
        &mut self,
        snapshot: &ViewportSnapshot,
        modifiers: gpui::Modifiers,
        geometry: TerminalGeometry,
        position: Point<Pixels>,
        hovered: bool,
        interactive: bool,
        link_context: &FileLinkContext,
        window_handle: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> bool {
        if !hovered {
            self.hover_signature = None;
            self.hovered_link_signature = None;
            self.hover_lookup_task = None;
            self.hover_tooltip_task = None;
            self.hover_tooltip_ready = false;
            self.hover_modifiers = None;
            self.hover_since = None;
            self.link_tooltip = None;
            if self.hovered_link.take().is_some() {
                self.hover_link_generation = self.hover_link_generation.wrapping_add(1);
                return true;
            }
            return false;
        }

        let modifier_signature = (
            modifiers.platform,
            modifiers.control,
            modifiers.alt,
            modifiers.shift,
        );
        let modifiers_changed =
            self.hover_modifiers.replace(modifier_signature) != Some(modifier_signature);
        self.link_modifier_held = link_modifier(modifiers);
        let _ = interactive;

        let point = hit_test(&self.session, geometry, position).point;
        let activity = self.session.output_activity();
        let display_offset = snapshot.display_offset();
        let signature = (
            point,
            activity.last_seq,
            display_offset,
            (snapshot.cols() as u16, snapshot.rows() as u16),
            link_context.extra_root.clone(),
            link_context.wsl.clone(),
        );
        if self.hover_signature.as_ref() == Some(&signature) {
            return modifiers_changed;
        }

        self.hover_signature = Some(signature.clone());
        match self
            .session
            .try_link_at_published(snapshot, point, link_context)
        {
            LinkLookup::Ready(hovered_link) => {
                self.hover_lookup_task = None;
                self.hovered_link_signature = hovered_link.as_ref().map(|_| signature);
                let changed = self.set_hovered_link(hovered_link, window_handle, cx);
                changed || modifiers_changed
            }
            LinkLookup::NeedsOffscreen => {
                // Never block prepaint on an actor round-trip: resolve links that may
                // extend into scrollback off the UI thread and redraw when ready.
                let mut changed = false;
                if self
                    .hovered_link
                    .as_ref()
                    .is_some_and(|link| !link.contains(point))
                {
                    self.hovered_link_signature = None;
                    changed = self.set_hovered_link(None, window_handle, cx);
                }
                let session = Arc::clone(&self.session);
                let context = link_context.clone();
                self.hover_lookup_task = Some(cx.spawn(async move |this, cx| {
                    let resolved = cx
                        .background_executor()
                        .spawn(async move { session.link_at_with(point, &context) })
                        .await;
                    let should_refresh = this
                        .update(cx, |this, cx| {
                            this.hover_lookup_task = None;
                            if this.hover_signature.as_ref() != Some(&signature) {
                                return false;
                            }
                            this.hovered_link_signature = resolved.as_ref().map(|_| signature);
                            if this.set_hovered_link(resolved, window_handle, cx) {
                                cx.notify();
                                return true;
                            }
                            false
                        })
                        .unwrap_or(false);
                    if should_refresh {
                        let _ = window_handle.update(cx, |_, window, _| window.refresh());
                    }
                }));
                changed || modifiers_changed
            }
        }
    }

    fn is_wsl_link_context(link_context: &FileLinkContext) -> bool {
        link_context.wsl.is_some()
            || link_context
                .extra_root
                .as_deref()
                .and_then(std::path::Path::to_str)
                .is_some_and(runner_core::app_paths::is_wsl_unc_lexical)
    }

    fn current_hover_link_at(
        &self,
        point: GridPoint,
        link_context: &FileLinkContext,
    ) -> Option<TerminalLink> {
        // Never treat a retained `hovered_link` as fresh while an offscreen/WSL
        // hover lookup is still in flight, and always validate against the
        // completed lookup's signature rather than the pending `hover_signature` (#988 MF-3).
        if self.hover_lookup_task.is_some() {
            return None;
        }
        let link = self
            .hovered_link
            .as_ref()
            .filter(|link| link.contains(point))?;
        let (_, seq, display_offset, size, extra_root, wsl) =
            self.hovered_link_signature.as_ref()?;
        let snapshot = self.session.viewport_snapshot();
        let activity = self.session.output_activity();
        (*seq == activity.last_seq
            && *display_offset == snapshot.display_offset()
            && *size == (snapshot.cols() as u16, snapshot.rows() as u16)
            && *extra_root == link_context.extra_root
            && *wsl == link_context.wsl)
            .then(|| link.clone())
    }

    fn open_link_target(target: LinkTarget, file_links: Option<FileLinkRoute>, cx: &mut App) {
        match target {
            LinkTarget::Url(uri) => cx.open_url(&uri),
            LinkTarget::File { path, line, column } => {
                let target = crate::file_links::FileLinkTarget { path, line, column };
                match file_links {
                    Some(route) => cx.defer(move |cx| route.open(target, cx)),
                    None => crate::file_links::open_file_in_editor(target, cx),
                }
            }
        }
    }

    fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        geometry: TerminalGeometry,
        interactive: bool,
        link_context: &FileLinkContext,
        cx: &mut Context<Self>,
    ) {
        let Some(button) = mouse_button(event.button) else {
            return;
        };
        self.last_hover_motion = None;
        self.link_click_task = None;
        let hit = hit_test(&self.session, geometry, event.position);
        let mode = self.session.mode();
        let modifiers = mouse_modifiers(event.modifiers);
        let reporting =
            interactive && mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift;
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;

        if button == MouseButton::Left && link_modifier(event.modifiers) {
            // Never run synchronous UNC `std::fs::metadata` on the GPUI foreground
            // thread: WSL links resolve asynchronously via `refresh_hovered_link` (#988 MF-3).
            let link = if Self::is_wsl_link_context(link_context) {
                self.current_hover_link_at(hit.point, link_context)
            } else {
                self.session.link_at_with(hit.point, link_context)
            };
            if let Some(link) = link {
                self.drag = Some(DragState {
                    generation,
                    button,
                    kind: DragKind::Link {
                        initial: hit.point,
                        target: link.target,
                        moved: false,
                    },
                    autoscroll: 0,
                    endpoint_column: hit.point.column.0,
                    endpoint_side: hit.side,
                    rows: usize::from(geometry.grid.rows),
                });
                return;
            }
        }

        if reporting {
            let sgr_pixels = self.session.sgr_pixels();
            let position = mouse_position(
                &self.session,
                geometry,
                event.position,
                hit.viewport_column,
                hit.viewport_row,
            );
            if let Some(bytes) =
                encode_mouse_press_at(mode, sgr_pixels, button, position, modifiers, false)
            {
                let _ = self.session.write_user_bytes(&bytes);
            }
            self.drag = Some(DragState {
                generation,
                button,
                kind: DragKind::Reported {
                    last: (reported_position(sgr_pixels, position), modifiers),
                },
                autoscroll: 0,
                endpoint_column: hit.point.column.0,
                endpoint_side: hit.side,
                rows: usize::from(geometry.grid.rows),
            });
            return;
        }

        let selection_id = self.sync_interactive_selection(interactive);
        match button {
            MouseButton::Left => {
                let column_select = if event.modifiers.shift {
                    let column_select =
                        self.session.selection_type_for(selection_id) == Some(SelectionType::Block);
                    self.session
                        .update_selection_for(selection_id, hit.point, hit.side);
                    column_select
                } else {
                    let ty = match event.click_count {
                        2 => SelectionType::Semantic,
                        count if count >= 3 => SelectionType::Lines,
                        _ if event.modifiers.alt => SelectionType::Block,
                        _ => SelectionType::Simple,
                    };
                    self.session
                        .start_selection_for(selection_id, ty, hit.point, hit.side);
                    ty == SelectionType::Block
                };
                self.drag = Some(DragState {
                    generation,
                    button,
                    kind: DragKind::Local {
                        selection_id,
                        initial: hit,
                        alt_click: event.modifiers.alt && interactive,
                        moved: false,
                        started_at: Instant::now(),
                        column_select,
                    },
                    autoscroll: 0,
                    endpoint_column: hit.point.column.0,
                    endpoint_side: hit.side,
                    rows: usize::from(geometry.grid.rows),
                });
                self.spawn_autoscroll(generation, cx);
            }
            MouseButton::Right => {
                if !self.session.selection_contains_for(selection_id, hit.point)
                    && !self.session.cell_is_whitespace(hit.point)
                {
                    self.session.start_selection_for(
                        selection_id,
                        SelectionType::Semantic,
                        hit.point,
                        hit.side,
                    );
                }
            }
            MouseButton::Middle => {}
        }
    }

    fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        geometry: TerminalGeometry,
        interactive: bool,
    ) {
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        if event.pressed_button.and_then(mouse_button) != Some(drag.button) {
            self.drag = Some(drag);
            return;
        }
        let mut hit = hit_test(&self.session, geometry, event.position);
        match &mut drag.kind {
            DragKind::Link { initial, moved, .. } => {
                *moved |= hit.point != *initial;
            }
            DragKind::Reported { last } => {
                let mode = self.session.mode();
                let sgr_pixels = self.session.sgr_pixels();
                let position = mouse_position(
                    &self.session,
                    geometry,
                    event.position,
                    hit.viewport_column,
                    hit.viewport_row,
                );
                let modifiers = mouse_modifiers(event.modifiers);
                let current = (reported_position(sgr_pixels, position), modifiers);
                if interactive && *last != current {
                    if let Some(bytes) = encode_mouse_motion_at(
                        mode,
                        sgr_pixels,
                        Some(drag.button),
                        position,
                        modifiers,
                        false,
                    ) {
                        let _ = self.session.write_user_bytes(&bytes);
                    }
                }
                *last = current;
            }
            DragKind::Local {
                selection_id,
                initial,
                moved,
                column_select,
                ..
            } => {
                drag.autoscroll = autoscroll_amount(geometry.pane_bounds, event.position);
                if drag.autoscroll > 0 {
                    hit = viewport_edge_hit(&self.session, geometry, hit, *column_select, true);
                } else if drag.autoscroll < 0 {
                    hit = viewport_edge_hit(&self.session, geometry, hit, *column_select, false);
                }
                *moved |= hit.point != initial.point || hit.side != initial.side;
                drag.endpoint_column = hit.point.column.0;
                drag.endpoint_side = hit.side;
                drag.rows = usize::from(geometry.grid.rows);
                self.session
                    .update_selection_for(*selection_id, hit.point, hit.side);
            }
        }
        self.drag = Some(drag);
    }

    fn hover_motion(
        &mut self,
        event: &MouseMoveEvent,
        geometry: TerminalGeometry,
        hovered: bool,
        interactive: bool,
    ) {
        if !hovered || !interactive || event.modifiers.shift {
            self.last_hover_motion = None;
            return;
        }
        let mode = self.session.mode();
        if !mode.contains(TermMode::MOUSE_MOTION) {
            self.last_hover_motion = None;
            return;
        }
        let sgr_pixels = self.session.sgr_pixels();
        let (column, row) = viewport_cell(geometry, event.position);
        let position = mouse_position(&self.session, geometry, event.position, column, row);
        let modifiers = mouse_modifiers(event.modifiers);
        let current = (reported_position(sgr_pixels, position), modifiers);
        if self.last_hover_motion == Some(current) {
            return;
        }
        if let Some(bytes) =
            encode_mouse_motion_at(mode, sgr_pixels, None, position, modifiers, false)
        {
            let _ = self.session.write_user_bytes(&bytes);
            self.last_hover_motion = Some(current);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mouse_up(
        &mut self,
        event: &MouseUpEvent,
        geometry: TerminalGeometry,
        interactive: bool,
        copy_on_select: bool,
        file_links: Option<&FileLinkRoute>,
        link_context: &FileLinkContext,
        cx: &mut Context<Self>,
    ) {
        let Some(button) = mouse_button(event.button) else {
            return;
        };
        let Some(drag) = self.drag.take() else {
            return;
        };
        if drag.button != button {
            self.drag = Some(drag);
            return;
        }
        let hit = hit_test(&self.session, geometry, event.position);
        match drag.kind {
            DragKind::Link {
                target,
                moved: false,
                ..
            } if link_modifier(event.modifiers) => {
                if Self::is_wsl_link_context(link_context) {
                    if self
                        .current_hover_link_at(hit.point, link_context)
                        .is_some_and(|link| link.target == target)
                    {
                        Self::open_link_target(target, file_links.cloned(), cx);
                    } else {
                        // Revalidate stale WSL links off the GPUI foreground thread so
                        // `mouse_up` never blocks on synchronous UNC `metadata` (#988 MF-3).
                        let session = Arc::clone(&self.session);
                        let context = link_context.clone();
                        let point = hit.point;
                        let file_links = file_links.cloned();
                        self.link_click_task = Some(cx.spawn(async move |this, cx| {
                            let resolved = cx
                                .background_executor()
                                .spawn(async move { session.link_at_with(point, &context) })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.link_click_task = None;
                                if resolved.is_some_and(|link| link.target == target) {
                                    Self::open_link_target(target, file_links, cx);
                                }
                            });
                        }));
                    }
                } else if self
                    .session
                    .link_at_with(hit.point, link_context)
                    .is_some_and(|link| link.target == target)
                {
                    Self::open_link_target(target, file_links.cloned(), cx);
                }
            }
            DragKind::Link { .. } => {}
            DragKind::Reported { .. } => {
                let mode = self.session.mode();
                let sgr_pixels = self.session.sgr_pixels();
                let position = mouse_position(
                    &self.session,
                    geometry,
                    event.position,
                    hit.viewport_column,
                    hit.viewport_row,
                );
                let modifiers = mouse_modifiers(event.modifiers);
                if interactive {
                    if let Some(bytes) = encode_mouse_release_at(
                        mode, sgr_pixels, button, position, modifiers, false,
                    ) {
                        let _ = self.session.write_user_bytes(&bytes);
                    }
                }
            }
            DragKind::Local {
                selection_id,
                alt_click: true,
                moved: false,
                started_at,
                ..
            } if interactive
                && started_at.elapsed() <= Duration::from_millis(500)
                && self
                    .session
                    .selection_text_for(selection_id)
                    .is_none_or(|selection| selection.chars().count() <= 1) =>
            {
                self.session.clear_selection_for(selection_id);
                self.session
                    .move_cursor_to_viewport(hit.viewport_column, hit.viewport_row);
            }
            DragKind::Local { selection_id, .. } => {
                if copy_on_select {
                    if let Some(text) = self.session.selection_text_for(selection_id) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    }
                }
            }
        }
    }

    fn spawn_autoscroll(&self, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let keep_running = weak
                .update(cx, |this, _| this.autoscroll_tick(generation))
                .unwrap_or(false);
            if !keep_running {
                break;
            }
        })
        .detach();
    }

    fn autoscroll_tick(&mut self, generation: u64) -> bool {
        let Some(drag) = self.drag.as_mut() else {
            return false;
        };
        let DragKind::Local { selection_id, .. } = drag.kind else {
            return false;
        };
        if drag.generation != generation {
            return false;
        }
        if drag.autoscroll == 0 {
            return true;
        }

        self.session.scroll_local(drag.autoscroll);
        let display_offset = self.session.scroll_state().display_offset;
        let row = if drag.autoscroll > 0 {
            0
        } else {
            drag.rows.saturating_sub(1)
        };
        let point = viewport_to_point(
            display_offset,
            ViewportPoint::new(row, Column(drag.endpoint_column)),
        );
        self.session
            .update_selection_for(selection_id, point, drag.endpoint_side);
        true
    }
}

fn mouse_button(button: GpuiMouseButton) -> Option<MouseButton> {
    match button {
        GpuiMouseButton::Left => Some(MouseButton::Left),
        GpuiMouseButton::Middle => Some(MouseButton::Middle),
        GpuiMouseButton::Right => Some(MouseButton::Right),
        GpuiMouseButton::Navigate(_) => None,
    }
}

fn mouse_modifiers(modifiers: gpui::Modifiers) -> MouseModifiers {
    MouseModifiers {
        shift: modifiers.shift,
        alt: modifiers.alt,
        control: modifiers.control,
    }
}

fn link_modifier(modifiers: gpui::Modifiers) -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        modifiers.control
    }
    #[cfg(target_os = "macos")]
    {
        modifiers.platform || modifiers.control
    }
}

fn autoscroll_amount(bounds: Bounds<Pixels>, position: Point<Pixels>) -> i32 {
    let distance = if position.y < bounds.top() {
        f32::from(bounds.top() - position.y)
    } else if position.y > bounds.bottom() {
        -f32::from(position.y - bounds.bottom())
    } else {
        return 0;
    };
    let normalized = distance.abs().min(50.) / 50.;
    let speed = 1 + (normalized * 14.).round() as i32;
    distance.signum() as i32 * speed
}

fn viewport_edge_hit(
    session: &TerminalMirror,
    geometry: TerminalGeometry,
    hit: TerminalHit,
    column_select: bool,
    top: bool,
) -> TerminalHit {
    let viewport_row = if top {
        0
    } else {
        usize::from(geometry.grid.rows).saturating_sub(1)
    };
    let viewport_column = if column_select {
        hit.viewport_column
    } else if top {
        0
    } else {
        usize::from(geometry.grid.cols).saturating_sub(1)
    };
    let side = if column_select {
        hit.side
    } else if top {
        Side::Left
    } else {
        Side::Right
    };
    let display_offset = session.scroll_state().display_offset;
    TerminalHit {
        point: point_for_viewport(display_offset, viewport_row, viewport_column),
        side,
        viewport_column,
        viewport_row,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GridSpan {
    row: usize,
    col_start: usize,
    col_end: usize,
    x_offset_dp: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BgRun {
    row: usize,
    col_start: usize,
    col_end: usize,
    x_offset_dp: i32,
    color: Hsla,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FindSpan {
    match_idx: usize,
    row: usize,
    col_start: usize,
    col_end: usize,
    x_offset_dp: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecorationMetricSource {
    /// Unshaped cells (spaces, procedural cells) use stable `base_font` metrics
    /// rather than borrowing metrics from unrelated rows.
    Base,
    /// Non-ASCII cells shape their `LineLayout` during the cell walk and lock
    /// their decoration Y to that layout immediately.
    FixedY(i32),
    /// ASCII spans shape after the cell walk; resolve from `ascii_spans[idx]`.
    AsciiSpan(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PendingDecorationRun<S> {
    row: usize,
    col_start: usize,
    col_end: usize,
    x_offset_dp: i32,
    style: S,
    source: DecorationMetricSource,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DecorationRun<S> {
    row: usize,
    col_start: usize,
    col_end: usize,
    x_offset_dp: i32,
    y_dp: i32,
    style: S,
}

fn push_bg_cell(
    runs: &mut Vec<BgRun>,
    row: usize,
    col: usize,
    cell_cols: usize,
    x_offset_dp: i32,
    color: Hsla,
) {
    match runs.last_mut() {
        Some(last)
            if last.row == row
                && last.col_end == col
                && last.x_offset_dp == x_offset_dp
                && last.color == color =>
        {
            last.col_end = col + cell_cols;
        }
        _ => runs.push(BgRun {
            row,
            col_start: col,
            col_end: col + cell_cols,
            x_offset_dp,
            color,
        }),
    }
}

fn push_selection_cell(
    spans: &mut Vec<GridSpan>,
    row: usize,
    col: usize,
    cell_cols: usize,
    x_offset_dp: i32,
) {
    match spans.last_mut() {
        Some(last) if last.row == row && last.col_end == col && last.x_offset_dp == x_offset_dp => {
            last.col_end = col + cell_cols;
        }
        _ => spans.push(GridSpan {
            row,
            col_start: col,
            col_end: col + cell_cols,
            x_offset_dp,
        }),
    }
}

/// Adds a find match's cell to its row's grid span. Merging strictly by
/// `(match_idx, row, col_end, x_offset_dp)` and projecting through
/// `DeviceGrid::span_bounds_shifted` eliminates floating-point width drift and
/// quad splitting at every scale.
fn push_match_cell(
    spans: &mut Vec<FindSpan>,
    (match_idx, row, col, cell_cols): (usize, usize, usize, usize),
    x_offset_dp: i32,
) {
    match spans.last_mut() {
        Some(last)
            if last.match_idx == match_idx
                && last.row == row
                && last.col_end == col
                && last.x_offset_dp == x_offset_dp =>
        {
            last.col_end = col + cell_cols;
        }
        _ => spans.push(FindSpan {
            match_idx,
            row,
            col_start: col,
            col_end: col + cell_cols,
            x_offset_dp,
        }),
    }
}

fn push_pending_decoration_cell<S: PartialEq>(
    runs: &mut Vec<PendingDecorationRun<S>>,
    row: usize,
    col: usize,
    cell_cols: usize,
    x_offset_dp: i32,
    style: S,
    source: DecorationMetricSource,
) {
    match runs.last_mut() {
        Some(last)
            if last.row == row
                && last.col_end == col
                && last.x_offset_dp == x_offset_dp
                && last.style == style
                && last.source == source =>
        {
            last.col_end = col + cell_cols;
        }
        _ => runs.push(PendingDecorationRun {
            row,
            col_start: col,
            col_end: col + cell_cols,
            x_offset_dp,
            style,
            source,
        }),
    }
}

fn coalesce_resolved_decorations<S: Copy + PartialEq>(
    pending: Vec<PendingDecorationRun<S>>,
    resolve_y: impl Fn(DecorationMetricSource) -> i32,
) -> Vec<DecorationRun<S>> {
    let mut merged: Vec<DecorationRun<S>> = Vec::new();
    for run in pending {
        let y_dp = resolve_y(run.source);
        match merged.last_mut() {
            Some(last)
                if last.row == run.row
                    && last.col_end == run.col_start
                    && last.x_offset_dp == run.x_offset_dp
                    && last.style == run.style
                    && last.y_dp == y_dp =>
            {
                last.col_end = run.col_end;
            }
            _ => merged.push(DecorationRun {
                row: run.row,
                col_start: run.col_start,
                col_end: run.col_end,
                x_offset_dp: run.x_offset_dp,
                y_dp,
                style: run.style,
            }),
        }
    }
    merged
}

fn point_for_viewport(display_offset: usize, row: usize, column: usize) -> GridPoint {
    viewport_to_point(display_offset, ViewportPoint::new(row, Column(column)))
}

fn hit_test(
    session: &TerminalMirror,
    geometry: TerminalGeometry,
    position: Point<Pixels>,
) -> TerminalHit {
    let (column, viewport_row, side) = geometry.grid.cell_and_side(position);
    let display_offset = session.display_offset();
    TerminalHit {
        point: point_for_viewport(display_offset, viewport_row, column),
        side,
        viewport_column: column,
        viewport_row,
    }
}

fn viewport_cell(geometry: TerminalGeometry, position: Point<Pixels>) -> (usize, usize) {
    geometry.grid.viewport_cell(position)
}

fn mouse_position(
    session: &TerminalMirror,
    geometry: TerminalGeometry,
    position: Point<Pixels>,
    column: usize,
    row: usize,
) -> MousePosition {
    let (pixel_x, pixel_y) = geometry
        .grid
        .sgr_pixel_position(position, session.cell_size());
    MousePosition {
        column,
        row,
        pixel_x,
        pixel_y,
    }
}

fn wheel_line_delta(delta: Point<f32>, shift: bool, windows: bool) -> f32 {
    // GPUI on Windows moves Shift+Wheel to X before the terminal can bypass mouse reporting.
    if windows && shift && delta.y == 0. {
        delta.x
    } else {
        delta.y
    }
}

fn accumulate_scroll(accumulator: &mut f32, lines: f32) -> i32 {
    *accumulator += lines;
    let whole = accumulator.trunc() as i32;
    *accumulator -= whole as f32;
    whole
}

/// A one-column cell cannot hold a color emoji, so a non-ASCII glyph is drawn
/// in text presentation unless U+FE0F asks for emoji (#1064).
fn wants_text_presentation(c: char, wide: bool, zerowidth: Option<&[char]>) -> bool {
    !wide && !c.is_ascii() && !zerowidth.is_some_and(|zw| zw.contains(&'\u{fe0f}'))
}

/// The text shaped for a cell, or `None` when the cell draws nothing.
/// Defensive tab normalization: even though libghostty-vt moves the cursor on
/// HT without storing `'\t'` in cells, any literal tab is shaped as a space
/// so font tab stops can never push following glyphs off the grid (#1356).
fn cell_text(c: char, zerowidth: Option<&[char]>) -> Option<String> {
    let c = if c == '\t' { ' ' } else { c };
    if c == ' ' && zerowidth.is_none() {
        return None;
    }
    let mut text = String::from(c);
    text.extend(zerowidth.into_iter().flatten());
    Some(text)
}

fn cell_font_for<'a>(
    c: char,
    wide: bool,
    zerowidth: Option<&[char]>,
    base_font: &'a Font,
    symbol_font: &'a Font,
    icon_font: Option<&'a Font>,
) -> &'a Font {
    if let Some(icon_font) = icon_font
        && super::fonts::bundled_icon_covers_cell(c, zerowidth)
    {
        return icon_font;
    }
    if wants_text_presentation(c, wide, zerowidth) {
        symbol_font
    } else {
        base_font
    }
}

fn is_color_emoji_fallback(family: &str) -> bool {
    family.eq_ignore_ascii_case("Segoe UI Emoji")
        || family.to_ascii_lowercase().contains("color emoji")
}

pub(crate) fn text_presentation_font(base: &Font) -> Font {
    let symbols = runner_app::platform_fonts::TERMINAL_SYMBOL_FALLBACKS;
    let existing = base
        .fallbacks
        .as_ref()
        .map(|fallbacks| fallbacks.fallback_list())
        .unwrap_or(&[]);
    let has_color_emoji = existing
        .iter()
        .any(|family| is_color_emoji_fallback(family));
    if symbols.is_empty() && !has_color_emoji {
        return base.clone();
    }
    let mut families = existing
        .iter()
        .filter(|family| !is_color_emoji_fallback(family))
        .cloned()
        .collect::<Vec<_>>();
    for &family in symbols {
        if !families.iter().any(|existing| existing == family) {
            families.push(family.to_owned());
        }
    }
    let mut font = base.clone();
    font.fallbacks = (!families.is_empty()).then(|| FontFallbacks::from_fonts(families));
    font
}

pub(crate) fn to_hsla(rgb: Rgb, alpha: f32) -> Hsla {
    let mut rgba = gpui::rgb(((rgb.r as u32) << 16) | ((rgb.g as u32) << 8) | rgb.b as u32);
    rgba.a = alpha;
    rgba.into()
}

#[derive(Clone)]
pub struct TerminalElement {
    pub(super) session: Arc<TerminalMirror>,
    pub(super) interaction: Entity<TerminalInteraction>,
    pub(super) input: Entity<TerminalInput>,
    pub(super) focus_handle: FocusHandle,
    pub(super) interactive: bool,
    pub(super) scrollable: bool,
    pub(super) resize_owner: bool,
    pub(super) passive_framing: bool,
    pub(super) show_margin_tag: bool,
    pub(super) style: TerminalStyle,
    pub(super) find: Option<Entity<super::TerminalFind>>,
    pub(super) file_links: Option<FileLinkRoute>,
}

#[derive(Clone, PartialEq)]
pub struct TerminalStyle {
    pub palette: TerminalPalette,
    pub font: Font,
    pub font_size: f32,
    pub app_zoom: f32,
    pub line_height_factor: f32,
    pub icon_font: Option<Font>,
    pub copy_on_select: bool,
}

impl TerminalStyle {
    pub(crate) fn raw_line_height(&self) -> f32 {
        self.font_size * self.line_height_factor
    }
}

impl TerminalElement {
    pub fn new(
        session: Arc<TerminalMirror>,
        interaction: Entity<TerminalInteraction>,
        input: Entity<TerminalInput>,
        focus_handle: FocusHandle,
        interactive: bool,
        resize_owner: bool,
        style: TerminalStyle,
    ) -> Self {
        Self {
            session,
            interaction,
            input,
            focus_handle,
            interactive,
            scrollable: false,
            resize_owner,
            passive_framing: false,
            show_margin_tag: false,
            style,
            find: None,
            file_links: None,
        }
    }

    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
        self
    }

    pub fn passive_framing(mut self, passive_framing: bool) -> Self {
        self.passive_framing = passive_framing;
        self
    }

    pub fn show_margin_tag(mut self, show_margin_tag: bool) -> Self {
        self.show_margin_tag = show_margin_tag;
        self
    }

    pub(crate) fn find(mut self, find: Entity<super::TerminalFind>) -> Self {
        self.find = Some(find);
        self
    }

    /// Opens ⌘-clicked file links through the surface's side panel.
    pub(crate) fn file_links(mut self, route: Option<FileLinkRoute>) -> Self {
        self.file_links = route;
        self
    }

    pub(crate) fn cached(self) -> super::viewport::TerminalViewportElement {
        super::viewport::TerminalViewportElement::new(self)
    }

    fn register_mouse_listeners(
        &self,
        geometry: TerminalGeometry,
        hitbox: Hitbox,
        window: &mut Window,
    ) {
        if self.scrollable {
            let interaction = self.interaction.clone();
            let interactive = self.interactive;
            let scroll_hitbox = hitbox.clone();
            let current_view = window.current_view();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !scroll_hitbox.should_handle_scroll(window) {
                    return;
                }
                let changed = interaction.update(cx, |interaction, _| {
                    interaction.scroll_wheel(event, geometry, interactive, window)
                });
                if changed {
                    cx.notify(current_view);
                }
                cx.stop_propagation();
            });
        }
        let interaction = self.interaction.clone();
        let focus_handle = self.focus_handle.clone();
        let interactive = self.interactive;
        let down_hitbox = hitbox.clone();
        let down_file_links = self.file_links.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !down_hitbox.is_hovered(window) {
                return;
            }
            focus_handle.focus(window, cx);
            let link_context = down_file_links
                .as_ref()
                .map(|route| route.link_context(cx))
                .unwrap_or_default();
            interaction.update(cx, |interaction, interaction_cx| {
                interaction.mouse_down(event, geometry, interactive, &link_context, interaction_cx);
            });
        });

        let interaction = self.interaction.clone();
        let interactive = self.interactive;
        let move_hitbox = hitbox.clone();
        let move_file_links = self.file_links.clone();
        let current_view = window.current_view();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let hovered = move_hitbox.is_hovered(window);
            let link_context = move_file_links
                .as_ref()
                .map(|route| route.link_context(cx))
                .unwrap_or_default();
            let window_handle = window.window_handle();
            let changed = interaction.update(cx, |interaction, cx| {
                let snapshot = interaction.session.viewport_snapshot();
                interaction.refresh_hovered_link(
                    &snapshot,
                    event.modifiers,
                    geometry,
                    event.position,
                    hovered,
                    interactive,
                    &link_context,
                    window_handle,
                    cx,
                )
            });
            if changed {
                cx.notify(current_view);
            }
            if event.pressed_button.is_none() {
                if interaction.read(cx).drag.is_none() {
                    interaction.update(cx, |interaction, _| {
                        interaction.hover_motion(event, geometry, hovered, interactive);
                    });
                }
                return;
            }
            if interaction.read(cx).drag.is_none() {
                interaction.update(cx, |interaction, _| {
                    interaction.last_hover_motion = None;
                });
                return;
            }
            interaction.update(cx, |interaction, _| {
                interaction.mouse_move(event, geometry, interactive);
            });
        });

        let interaction = self.interaction.clone();
        let interactive = self.interactive;
        let copy_on_select = self.style.copy_on_select;
        let file_links = self.file_links.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture || interaction.read(cx).drag.is_none() {
                return;
            }
            let link_context = file_links
                .as_ref()
                .map(|route| route.link_context(cx))
                .unwrap_or_default();
            interaction.update(cx, |interaction, interaction_cx| {
                interaction.mouse_up(
                    event,
                    geometry,
                    interactive,
                    copy_on_select,
                    file_links.as_ref(),
                    &link_context,
                    interaction_cx,
                );
            });
        });

        let interaction = self.interaction.clone();
        let modifier_hitbox = hitbox;
        let modifier_file_links = self.file_links.clone();
        let current_view = window.current_view();
        window.on_modifiers_changed(move |event, window, cx| {
            let hovered = modifier_hitbox.is_hovered(window);
            let link_context = modifier_file_links
                .as_ref()
                .map(|route| route.link_context(cx))
                .unwrap_or_default();
            let window_handle = window.window_handle();
            let changed = interaction.update(cx, |interaction, cx| {
                let snapshot = interaction.session.viewport_snapshot();
                interaction.refresh_hovered_link(
                    &snapshot,
                    event.modifiers,
                    geometry,
                    window.mouse_position(),
                    hovered,
                    interactive,
                    &link_context,
                    window_handle,
                    cx,
                )
            });
            if hovered || changed {
                cx.notify(current_view);
            }
        });
    }
}

struct AsciiSpan {
    row: usize,
    col: usize,
    x_offset_dp: i32,
    layout: Arc<LineLayout>,
    baseline_dp: i32,
    underline_y_dp: i32,
    strikethrough_y_dp: i32,
    colors: Vec<Hsla>,
    #[cfg(test)]
    text: String,
    #[cfg(test)]
    runs: Vec<TextRun>,
}

struct SingleCellText {
    row: usize,
    col: usize,
    x_offset_dp: i32,
    layout: Arc<LineLayout>,
    baseline_dp: i32,
    color: Hsla,
}

struct PaintedUnderline {
    origin: Point<Pixels>,
    width: Pixels,
    style: UnderlineStyle,
}

struct PaintedStrikethrough {
    origin: Point<Pixels>,
    width: Pixels,
    style: StrikethroughStyle,
}

struct MarkedText {
    origin: Point<Pixels>,
    quad_bounds: Bounds<Pixels>,
    #[cfg(test)]
    width_dp: i32,
    line: ShapedLine,
    background: Hsla,
}

#[derive(Clone, Copy)]
struct CompositionShift {
    row: usize,
    cursor_col: usize,
    shift_x_dp: i32,
    max_right_dp: i32,
}

fn marked_width_dp(line_width: Pixels, grid: DeviceGrid) -> i32 {
    let raw = f32::from(line_width) * grid.scale_factor;
    let width_dp = if raw.is_finite() && raw > 0.0 {
        raw.ceil().min(i32::MAX as f32) as i32
    } else {
        0
    };
    width_dp.max(i32::from(grid.cell_w_dp))
}

struct AsciiSpanBuilder {
    row: usize,
    col: usize,
    x_offset_dp: i32,
    text: String,
    runs: Vec<TextRun>,
    colors: Vec<Hsla>,
    /// True when this 1-cell span holds the focused block cursor cell so
    /// neighboring ASCII cells never merge into a ligature across the cursor.
    isolated_cursor: bool,
}

fn font_only_run(len: usize, font: Font) -> TextRun {
    TextRun {
        len,
        font,
        color: gpui::white(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn layout_baseline_dp(layout: &LineLayout, cell_h_px: Pixels, scale_factor: f32) -> i32 {
    let padding_top = (cell_h_px - layout.ascent - layout.descent) / 2.;
    let baseline_offset = padding_top + layout.ascent;
    round_half_toward_zero(f32::from(baseline_offset) * scale_factor) as i32
}

fn layout_decoration_offsets_dp(
    layout: &LineLayout,
    cell_h_px: Pixels,
    scale_factor: f32,
) -> (i32, i32) {
    let padding_top = (cell_h_px - layout.ascent - layout.descent) / 2.;
    let baseline_offset = padding_top + layout.ascent;
    let underline_offset = gpui::underline_y_offset(cell_h_px, layout.ascent, layout.descent);
    let strikethrough_offset =
        ((f32::from(layout.ascent) * 0.5) + f32::from(baseline_offset)) * 0.5;
    (
        round_half_toward_zero(f32::from(underline_offset) * scale_factor) as i32,
        round_half_toward_zero(strikethrough_offset * scale_factor) as i32,
    )
}

fn glyph_cull_bounds(
    x: Pixels,
    row_top: Pixels,
    row_bottom: Pixels,
    left_overhang: Pixels,
    right_overhang: Pixels,
    vertical_overhang: Pixels,
) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(x - left_overhang, row_top - vertical_overhang),
        point(x + right_overhang, row_bottom + vertical_overhang),
    )
}

fn ascii_run_glyph_positions<'a>(
    span: &'a AsciiSpan,
    run: &'a gpui::ShapedRun,
    grid: DeviceGrid,
) -> impl Iterator<Item = (gpui::GlyphId, bool, usize, Point<Pixels>, Hsla)> + 'a {
    let baseline_y_px = grid.dp_to_px(grid.row_y_dp(span.row) + span.baseline_dp);
    let mut last_index: Option<usize> = None;
    let mut cluster_start_x = px(0.);
    run.glyphs.iter().map(move |g| {
        let col_x_px = grid.dp_to_px(
            grid.col_x_dp(span.col + g.index)
                .saturating_add(span.x_offset_dp),
        );
        let x = if last_index == Some(g.index) {
            col_x_px + (g.position.x - cluster_start_x)
        } else {
            last_index = Some(g.index);
            cluster_start_x = g.position.x;
            col_x_px
        };
        let origin = point(x, baseline_y_px + g.position.y);
        let color = span
            .colors
            .get(g.index)
            .copied()
            .unwrap_or_else(|| span.colors.last().copied().unwrap_or_else(gpui::white));
        (g.id, g.is_emoji, g.index, origin, color)
    })
}

#[cfg(test)]
fn ascii_span_glyph_positions<'a>(
    span: &'a AsciiSpan,
    grid: DeviceGrid,
) -> impl Iterator<Item = (gpui::FontId, gpui::GlyphId, bool, Point<Pixels>, Hsla)> + 'a {
    span.layout.runs.iter().flat_map(move |run| {
        let font_id = run.font_id;
        ascii_run_glyph_positions(span, run, grid).map(
            move |(glyph_id, is_emoji, _, origin, color)| {
                (font_id, glyph_id, is_emoji, origin, color)
            },
        )
    })
}

fn paint_ascii_span(span: &AsciiSpan, grid: DeviceGrid, font_size: Pixels, window: &mut Window) {
    let mask_bounds = window.content_mask().bounds;
    let text_system = window.text_system().clone();
    let row_top = grid.dp_to_px(grid.row_y_dp(span.row));
    let row_bottom = grid.dp_to_px(grid.row_y_dp(span.row + 1));
    let cell_w = grid.cell_width_px();
    let cell_h = grid.cell_height_px();

    for run in &span.layout.runs {
        let max_glyph_size = text_system.bounding_box(run.font_id, font_size).size;
        let v_overhang = max_glyph_size.height.max(cell_h);
        if row_bottom + v_overhang <= mask_bounds.top()
            || row_top - v_overhang >= mask_bounds.bottom()
        {
            continue;
        }
        let right_overhang = max_glyph_size.width.max(cell_w * 2.);
        for (glyph_id, is_emoji, index, origin, color) in ascii_run_glyph_positions(span, run, grid)
        {
            // Allow left ink overhang across preceding cells in the span so
            // multi-cell ligatures anchored at their final column (e.g. `->`,
            // `===`, `<==>`) still paint when their tail cell sits past the
            // right edge of the active content mask.
            let left_overhang = max_glyph_size
                .width
                .max(cell_w * (index.min(8) as f32 + 1.));
            if !glyph_cull_bounds(
                origin.x,
                row_top,
                row_bottom,
                left_overhang,
                right_overhang,
                v_overhang,
            )
            .intersects(&mask_bounds)
            {
                continue;
            }
            if is_emoji {
                let _ = window.paint_emoji(origin, run.font_id, glyph_id, font_size);
            } else {
                let _ = window.paint_glyph(origin, run.font_id, glyph_id, font_size, color);
            }
        }
    }
}

fn paint_single_cell_layout(
    cell: &SingleCellText,
    grid: DeviceGrid,
    font_size: Pixels,
    window: &mut Window,
) {
    let mask_bounds = window.content_mask().bounds;
    let text_system = window.text_system().clone();
    let col_x_px = grid.dp_to_px(grid.col_x_dp(cell.col).saturating_add(cell.x_offset_dp));
    let row_top = grid.dp_to_px(grid.row_y_dp(cell.row));
    let row_bottom = grid.dp_to_px(grid.row_y_dp(cell.row + 1));
    let baseline_y_px = grid.dp_to_px(grid.row_y_dp(cell.row) + cell.baseline_dp);
    let cell_w = grid.cell_width_px();
    let cell_h = grid.cell_height_px();

    for run in &cell.layout.runs {
        let max_glyph_size = text_system.bounding_box(run.font_id, font_size).size;
        let v_overhang = max_glyph_size.height.max(cell_h);
        if row_bottom + v_overhang <= mask_bounds.top()
            || row_top - v_overhang >= mask_bounds.bottom()
        {
            continue;
        }
        let left_overhang = max_glyph_size.width.max(cell_w);
        let right_overhang = max_glyph_size.width.max(cell_w * 2.);
        for g in &run.glyphs {
            let origin = point(col_x_px + g.position.x, baseline_y_px + g.position.y);
            if !glyph_cull_bounds(
                origin.x,
                row_top,
                row_bottom,
                left_overhang,
                right_overhang,
                v_overhang,
            )
            .intersects(&mask_bounds)
            {
                continue;
            }
            if g.is_emoji {
                let _ = window.paint_emoji(origin, run.font_id, g.id, font_size);
            } else {
                let _ = window.paint_glyph(origin, run.font_id, g.id, font_size, cell.color);
            }
        }
    }
}

struct PassiveMarginTag {
    origin: Point<Pixels>,
    line_height: Pixels,
    clip_bounds: Bounds<Pixels>,
    line: ShapedLine,
}

#[derive(Default)]
struct PassiveFraming {
    clip_to_bounds: bool,
    hatch_rects: Vec<Bounds<Pixels>>,
    inner_edges: Vec<Bounds<Pixels>>,
    right_fade: Option<Bounds<Pixels>>,
    bottom_fade: Option<Bounds<Pixels>>,
    margin_tag: Option<PassiveMarginTag>,
}

pub struct GridPrepaint {
    pane_background: Rgb,
    screen_lineage: u64,
    texture_store: Arc<TextureStore>,
    prepaint_guard: Option<PrepaintGuard>,
    image_bands: [Vec<PaintedImage>; 3],
    has_image_placements: bool,
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    find_matches: Vec<Bounds<Pixels>>,
    find_current: Vec<Bounds<Pixels>>,
    selections: Vec<Bounds<Pixels>>,
    procedural: Vec<ProceduralCell>,
    ascii_spans: Vec<AsciiSpan>,
    non_ascii_cells: Vec<SingleCellText>,
    underlines: Vec<PaintedUnderline>,
    strikethroughs: Vec<PaintedStrikethrough>,
    cursor: Option<(Bounds<Pixels>, CursorShape)>,
    cursor_procedural: Option<ProceduralCell>,
    cursor_text: Option<SingleCellText>,
    cursor_cell: Option<Bounds<Pixels>>,
    marked_text: Option<MarkedText>,
    passive_framing: PassiveFraming,
    grid: DeviceGrid,
    mode: TermMode,
    hovered_link: Option<TerminalLink>,
    link_modifier_held: bool,
    hitbox: Hitbox,
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = GridPrepaint;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        #[cfg(test)]
        crate::render_counts::count_render(
            &format!("layout:terminal:{}", self.session.session_id()),
            cx,
        );
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> GridPrepaint {
        #[cfg(test)]
        crate::render_counts::count_render(&format!("terminal:{}", self.session.session_id()), cx);
        let text_system = window.text_system();
        let base_font = self.style.font.clone();
        let symbol_font = text_presentation_font(&base_font);
        let icon_font = self.style.icon_font.as_ref().map(text_presentation_font);
        let font_size = px(self.style.font_size);
        let font_id = text_system.resolve_font(&base_font);
        let cell_width = text_system
            .em_advance(font_id, font_size)
            .unwrap_or(px(self.style.font_size * 0.6));
        let raw_line_height = self.style.raw_line_height();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        if !self.interactive || !self.session.control().desktop() {
            self.input.update(cx, |input, _| {
                input.cancel_composition();
            });
        }
        let texture_store = TerminalTextureCache::attach_mirror(&self.session, cx);
        let scale_factor = window.scale_factor();
        let measured = measure_terminal_grid(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            f32::from(cell_width),
            raw_line_height,
            scale_factor,
        );
        let (last_cols, last_rows) = self.session.size();
        let last_cell = self.session.cell_size();
        let is_remote = self.session.is_remote();
        let attach_epoch = self.session.attach_epoch();
        let resize_epoch = self.session.resize_epoch();
        let desktop_control = self.session.control().desktop();
        let mirror_id = self.session.mirror_id();
        let interaction_id = self.interaction.entity_id();
        let verdict = self.interaction.update(cx, |interaction, _| {
            if interaction.graphics_registration.is_none() {
                interaction.graphics_registration =
                    Some((Arc::clone(&texture_store), mirror_id, interaction_id));
            }
            interaction.pane_size = measured;
            resolve_size_push(
                measured,
                last_cols,
                last_rows,
                (last_cell.width, last_cell.height),
                is_remote,
                self.resize_owner,
                desktop_control,
                attach_epoch,
                resize_epoch,
                &mut interaction.remote_zero_cell,
            )
        });
        match verdict {
            SizePushVerdict::Push(size) => {
                // Keep timing and formatting out of release prepaint unless
                // debug tracing is explicitly enabled.
                if tracing::enabled!(tracing::Level::DEBUG) {
                    let started = Instant::now();
                    self.session
                        .resize(size.cols, size.rows, size.cell_width, size.cell_height);
                    tracing::debug!(
                        "terminal resize prepaint: session={} size={}x{} cell={}x{} push_us={}",
                        self.session.session_id(),
                        size.cols,
                        size.rows,
                        size.cell_width,
                        size.cell_height,
                        started.elapsed().as_micros(),
                    );
                } else {
                    self.session
                        .resize(size.cols, size.rows, size.cell_width, size.cell_height);
                }
            }
            SizePushVerdict::Unchanged | SizePushVerdict::SuppressedNonOwner => {}
            SizePushVerdict::SuppressedUnplaced => {
                let grid = DeviceGrid::from_bounds(
                    bounds,
                    f32::from(cell_width),
                    raw_line_height,
                    scale_factor,
                    last_cols,
                    last_rows,
                );
                return GridPrepaint {
                    pane_background: self.style.palette.background,
                    screen_lineage: 0,
                    texture_store,
                    prepaint_guard: None,
                    image_bands: Default::default(),
                    has_image_placements: false,
                    backgrounds: Vec::new(),
                    find_matches: Vec::new(),
                    find_current: Vec::new(),
                    selections: Vec::new(),
                    procedural: Vec::new(),
                    ascii_spans: Vec::new(),
                    non_ascii_cells: Vec::new(),
                    underlines: Vec::new(),
                    strikethroughs: Vec::new(),
                    cursor: None,
                    cursor_procedural: None,
                    cursor_text: None,
                    cursor_cell: None,
                    marked_text: None,
                    passive_framing: PassiveFraming::default(),
                    grid,
                    mode: TermMode::NONE,
                    hovered_link: None,
                    link_modifier_held: false,
                    hitbox,
                };
            }
        }
        let selection_id = self.interaction.update(cx, |interaction, _| {
            interaction.sync_interactive_selection(self.interactive)
        });
        let snapshot = self.session.viewport_snapshot();
        let (cols, rows) = (snapshot.cols() as u16, snapshot.rows() as u16);
        let grid = DeviceGrid::from_bounds(
            bounds,
            f32::from(cell_width),
            raw_line_height,
            scale_factor,
            cols,
            rows,
        );
        let geometry = TerminalGeometry {
            pane_bounds: bounds,
            grid,
        };
        // Hitbox ids are fresh every frame and `mouse_hit_test` is only
        // recomputed after prepaint, so `hitbox.is_hovered` is always false
        // here; test the bounds directly, as gpui's own hover tooltips do.
        let hovered = bounds.contains(&window.mouse_position());
        let link_context = self
            .file_links
            .as_ref()
            .map(|route| route.link_context(cx))
            .unwrap_or_default();
        let window_handle = window.window_handle();
        let (hovered_link, link_modifier_held) = self.interaction.update(cx, |interaction, cx| {
            interaction.refresh_hovered_link(
                &snapshot,
                window.modifiers(),
                geometry,
                window.mouse_position(),
                hovered,
                self.interactive,
                &link_context,
                window_handle,
                cx,
            );
            (
                interaction.hovered_link.clone(),
                interaction.link_modifier_held,
            )
        });
        // Until the panel knows where the file opens, the tooltip waits rather
        // than naming the wrong destination.
        let decision = hovered_link
            .as_ref()
            .filter(|_| self.interaction.read(cx).link_tooltip_visible())
            .and_then(|link| match (&link.target, &self.file_links) {
                (LinkTarget::File { path, .. }, Some(route)) => {
                    let since = self.interaction.read(cx).hover_since?;
                    let interaction = self.interaction.downgrade();
                    let redraw = Rc::new(move |cx: &mut App| {
                        let _ = interaction.update(cx, |_, cx| cx.notify());
                    });
                    route
                        .decision(path, since, redraw, cx)
                        .map(|decision| (link, decision))
                }
                (LinkTarget::File { path, .. }, None) => {
                    let open_in = crate::app_store::global_app_store(cx)
                        .read(cx)
                        .settings
                        .file_link_open_in;
                    let decision = crate::file_links::decide_file_link(
                        path,
                        None,
                        crate::file_links::FileLinkContent::Unknown,
                        false,
                        open_in,
                        crate::file_links::FileLinkPanelState::FilesOff,
                    );
                    Some((link, decision))
                }
                (LinkTarget::Url(_), _) => {
                    Some((link, crate::file_links::FileLinkDecision::Browser))
                }
            });
        if let Some((link, decision)) = decision {
            let mouse_position = window.mouse_position();
            let target = link.target.clone();
            let local = self
                .file_links
                .as_ref()
                .is_some_and(|route| route.is_local(cx));
            let peer_pane = self
                .file_links
                .as_ref()
                .is_some_and(FileLinkRoute::is_peer_pane);
            let tooltip = self.interaction.update(cx, |interaction, cx| {
                match interaction.link_tooltip(
                    target,
                    link_modifier_held,
                    decision,
                    local,
                    peer_pane,
                    mouse_position,
                    cx,
                ) {
                    Some(tooltip) => Some(tooltip),
                    None => {
                        interaction.clear_link_tooltip();
                        None
                    }
                }
            });
            if let Some(tooltip) = tooltip {
                let interaction = self.interaction.downgrade();
                window.set_tooltip(AnyTooltip {
                    view: tooltip.view,
                    mouse_position: tooltip.mouse_position,
                    check_visible_and_update: Rc::new(move |_, _, cx| {
                        interaction
                            .upgrade()
                            .is_some_and(|interaction| interaction.read(cx).link_tooltip_visible())
                    }),
                });
            }
        }

        let terminal_palette = self.style.palette;
        let base = palette::base_palette_for(terminal_palette);
        let mut bg_runs: Vec<BgRun> = Vec::new();
        let mut selection_spans: Vec<GridSpan> = Vec::new();
        let mut find_match_spans: Vec<FindSpan> = Vec::new();
        let mut find_current_spans: Vec<FindSpan> = Vec::new();
        let find_text = theme::find_highlight().text;
        let mut procedural = Vec::new();
        let mut ascii_span_builders: Vec<AsciiSpanBuilder> = Vec::new();
        let mut non_ascii_cells: Vec<SingleCellText> = Vec::new();
        let mut pending_underlines: Vec<PendingDecorationRun<UnderlineStyle>> = Vec::new();
        let mut pending_strikethroughs: Vec<PendingDecorationRun<StrikethroughStyle>> = Vec::new();
        let mut cursor = None;
        let mut cursor_procedural = None;
        let mut cursor_text = None;
        let mut cursor_cell = None;
        let mut cursor_cols = 1;
        let mut cursor_blinks = false;
        let mut cursor_point = GridPoint::default();
        let view = snapshot.view();
        let mode = view.mode();
        let display_offset = view.display_offset();
        let renderable_cursor = view.cursor();
        let focused = self.focus_handle.is_focused(window);
        let highlights = self
            .find
            .as_ref()
            .and_then(|find| find.read(cx).highlights(&snapshot));
        let (highlighted, current_match) = highlights
            .map(|highlights| (highlights.matches, highlights.current))
            .unwrap_or((&[], None));
        let mut next_match = 0;
        let pane_key = (window.window_handle(), self.interaction.entity_id());
        let (image_bands, missing_images, prepaint_guard) = texture_store.prepare_paint_bands(
            self.session.mirror_id(),
            pane_key,
            &snapshot,
            bounds,
            grid,
        );
        let marked_foreground = view.resolve_color(
            Color::Named(NamedColor::Foreground),
            &base,
            terminal_palette,
        );
        let marked_background = view.resolve_color(
            Color::Named(NamedColor::Background),
            &base,
            terminal_palette,
        );
        let cell_h_px = grid.cell_height_px();
        let cursor_vp = point_to_viewport(display_offset, renderable_cursor.point)
            .filter(|vp| vp.line < rows as usize && vp.column.0 < cols as usize);
        let (marked_text, composition_shift) = self
            .input
            .read(cx)
            .marked_text()
            .zip(cursor_vp)
            .map(|(text, vp)| {
                let color = to_hsla(marked_foreground, 1.);
                let line = window.text_system().shape_line(
                    SharedString::from(text.to_owned()),
                    font_size,
                    &[TextRun {
                        len: text.len(),
                        font: base_font.clone(),
                        color,
                        background_color: None,
                        underline: Some(UnderlineStyle {
                            color: Some(color),
                            thickness: px(self.style.app_zoom),
                            wavy: false,
                        }),
                        strikethrough: None,
                    }],
                    None,
                );
                let width_dp = marked_width_dp(line.width, grid);
                // If the raw cursor sits on a wide glyph's spacer cell (e.g.
                // explicit CUP or a wide char at the right margin with wrap
                // pending), anchor and shift from its lead column so the whole
                // glyph moves or drops intact instead of being split in half.
                let composition_col = if vp.column.0 > 0
                    && view
                        .cell(renderable_cursor.point)
                        .is_some_and(|cell| cell.flags().contains(Flags::WIDE_CHAR_SPACER))
                    && view
                        .cell(GridPoint::new(
                            renderable_cursor.point.line,
                            Column(vp.column.0 - 1),
                        ))
                        .is_some_and(|lead| lead.flags().contains(Flags::WIDE_CHAR))
                {
                    vp.column.0 - 1
                } else {
                    vp.column.0
                };
                let left_dp = grid.col_x_dp(composition_col);
                let grid_right_dp = grid.col_x_dp(cols as usize);
                let raw_right = f32::from(bounds.right()) * grid.scale_factor;
                let pane_right_dp = if raw_right.is_finite() {
                    round_half_toward_zero(raw_right).clamp(i32::MIN as f32, i32::MAX as f32) as i32
                } else {
                    grid_right_dp
                };
                let max_right_dp = grid_right_dp.min(pane_right_dp);
                let quad_right_dp = left_dp
                    .saturating_add(width_dp)
                    .min(pane_right_dp.max(left_dp));
                let quad_bounds = grid.rect_dp_to_bounds(CellRectDp::new(
                    left_dp,
                    grid.row_y_dp(vp.line),
                    quad_right_dp,
                    grid.row_y_dp(vp.line + 1),
                ));
                let marked = MarkedText {
                    origin: quad_bounds.origin,
                    quad_bounds,
                    #[cfg(test)]
                    width_dp,
                    line,
                    background: to_hsla(marked_background, 1.),
                };
                let shift = CompositionShift {
                    row: vp.line,
                    cursor_col: composition_col,
                    shift_x_dp: width_dp,
                    max_right_dp,
                };
                (Some(marked), Some(shift))
            })
            .unwrap_or((None, None));
        let is_primary_selection_owner = snapshot.primary_selection_owner() == Some(selection_id)
            || (self.interactive && snapshot.primary_selection_owner().is_none());
        let pane_selection = (!is_primary_selection_owner)
            .then(|| snapshot.pane_selection(selection_id))
            .flatten();
        // Gate block-cursor span isolation on focus + block shape (independent
        // of blink phase) so ligatures never flicker on blink ticks. While IME
        // preedit is active, paint() draws the marked text instead of the
        // cursor, so keep trailing cells unisolated.
        let focused_block_cursor_point = (self.interactive
            && focused
            && renderable_cursor.shape == CursorShape::Block
            && marked_text.is_none())
        .then_some(renderable_cursor.point);

        for cell in view.visible_cells() {
            let (row, col) = (cell.viewport_row, cell.viewport_col);
            if row >= rows as usize || col >= cols as usize {
                continue;
            }

            let flags = cell.flags();
            let wide = flags.contains(Flags::WIDE_CHAR);
            let cell_cols = if wide { 2usize } else { 1 };
            if cell.point == renderable_cursor.point {
                cursor_cols = cell_cols;
            }
            let x_offset_dp = if let Some(shift) = composition_shift {
                if row == shift.row && col >= shift.cursor_col {
                    let right_dp = grid
                        .col_x_dp(col + cell_cols)
                        .saturating_add(shift.shift_x_dp);
                    if right_dp > shift.max_right_dp {
                        continue;
                    }
                    shift.shift_x_dp
                } else {
                    0
                }
            } else {
                0
            };
            let cell_selected = if is_primary_selection_owner {
                cell.selected
            } else {
                pane_selection.is_some_and(|range| range.contains(cell.point))
            };
            if cell_selected && !flags.contains(Flags::WIDE_CHAR_SPACER) {
                push_selection_cell(&mut selection_spans, row, col, cell_cols, x_offset_dp);
            }

            while highlighted
                .get(next_match)
                .is_some_and(|found| *found.end() < cell.point)
            {
                next_match += 1;
            }
            let in_current = current_match
                .as_ref()
                .is_some_and(|found| found.contains(&cell.point));
            let in_match = in_current
                || highlighted
                    .get(next_match)
                    .is_some_and(|found| found.contains(&cell.point));
            if in_match && !flags.contains(Flags::WIDE_CHAR_SPACER) {
                let cell_at = (next_match, row, col, cell_cols);
                if in_current {
                    push_match_cell(&mut find_current_spans, cell_at, x_offset_dp);
                } else {
                    push_match_cell(&mut find_match_spans, cell_at, x_offset_dp);
                }
            }

            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }

            let mut fg = view.resolve_color(cell.fg(), &base, terminal_palette);
            let mut bg = view.resolve_color(cell.bg(), &base, terminal_palette);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = fg.dim_toward(bg);
            }

            let explicit_bg =
                cell.bg() != Color::Named(NamedColor::Background) || flags.contains(Flags::INVERSE);
            if bg != marked_background || (!image_bands[0].is_empty() && explicit_bg) {
                push_bg_cell(
                    &mut bg_runs,
                    row,
                    col,
                    cell_cols,
                    x_offset_dp,
                    to_hsla(bg, 1.),
                );
            }

            let cell_c = cell.c();
            // Kitty Unicode placeholder cells (`U+10EEEE`) encode image and
            // placement IDs in their foreground/underline attributes while
            // Ghostty emits their visual runs in `snapshot.image_placements()`.
            // Hidden cells (`Flags::HIDDEN`) skip glyphs and text decorations.
            if cell_c == '\u{10EEEE}' || flags.contains(Flags::HIDDEN) {
                continue;
            }
            let link_underlined = hovered_link
                .as_ref()
                .is_some_and(|link| link.contains(cell.point));
            let link_armed = link_underlined && link_modifier_held;
            let text_color = if in_current {
                find_text
            } else if link_armed {
                theme::accent()
            } else {
                to_hsla(fg, 1.)
            };
            let underline = if link_underlined {
                Some(UnderlineStyle {
                    color: Some(text_color),
                    thickness: px(self.style.app_zoom),
                    wavy: false,
                })
            } else if flags.intersects(Flags::ALL_UNDERLINES) {
                Some(UnderlineStyle {
                    color: Some(to_hsla(
                        cell.underline_color()
                            .map(|color| view.resolve_color(color, &base, terminal_palette))
                            .unwrap_or(fg),
                        1.,
                    )),
                    thickness: px(self.style.app_zoom),
                    wavy: flags.contains(Flags::UNDERCURL),
                })
            } else {
                None
            };
            let strikethrough = if flags.contains(Flags::STRIKEOUT) {
                Some(StrikethroughStyle {
                    color: Some(to_hsla(fg, 1.)),
                    thickness: px(self.style.app_zoom),
                })
            } else {
                None
            };
            let cell_zerowidth = cell.zerowidth();
            let Some(text) = cell_text(cell_c, cell_zerowidth) else {
                // Unshaped spaces keep stable base-font decoration metrics so
                // hovered links stay unbroken across interior spaces without
                // shaping dummy spaces or borrowing metrics from other rows.
                if let Some(style) = underline {
                    push_pending_decoration_cell(
                        &mut pending_underlines,
                        row,
                        col,
                        cell_cols,
                        x_offset_dp,
                        style,
                        DecorationMetricSource::Base,
                    );
                }
                if let Some(style) = strikethrough {
                    push_pending_decoration_cell(
                        &mut pending_strikethroughs,
                        row,
                        col,
                        cell_cols,
                        x_offset_dp,
                        style,
                        DecorationMetricSource::Base,
                    );
                }
                continue;
            };
            let cell_rect_dp = grid.span_rect_dp_shifted(row, col, col + cell_cols, x_offset_dp);
            if let Some(procedural_cell) = ProceduralCell::new(
                cell_c,
                cell_rect_dp,
                grid.scale_factor,
                text_color,
                to_hsla(bg, 1.),
                font_size,
            ) {
                if let Some(style) = underline {
                    push_pending_decoration_cell(
                        &mut pending_underlines,
                        row,
                        col,
                        cell_cols,
                        x_offset_dp,
                        style,
                        DecorationMetricSource::Base,
                    );
                }
                if let Some(style) = strikethrough {
                    push_pending_decoration_cell(
                        &mut pending_strikethroughs,
                        row,
                        col,
                        cell_cols,
                        x_offset_dp,
                        style,
                        DecorationMetricSource::Base,
                    );
                }
                if focused_block_cursor_point == Some(cell.point) {
                    cursor_procedural = ProceduralCell::new(
                        cell_c,
                        cell_rect_dp,
                        grid.scale_factor,
                        to_hsla(terminal_palette.cursor_accent, 1.),
                        to_hsla(terminal_palette.cursor, 1.),
                        font_size,
                    );
                }
                procedural.push(procedural_cell);
                continue;
            }

            let mut cell_font = cell_font_for(
                cell_c,
                wide,
                cell_zerowidth,
                &base_font,
                &symbol_font,
                icon_font.as_ref(),
            )
            .clone();
            if flags.contains(Flags::BOLD) || in_current {
                cell_font = cell_font.bold();
            }
            if flags.contains(Flags::ITALIC) {
                cell_font = cell_font.italic();
            }
            #[cfg(windows)]
            if icon_font.is_some()
                && base_font.family.as_ref() != super::fonts::BUNDLED_FONT
                && super::fonts::bundled_icon_covers_cell(cell_c, cell_zerowidth)
            {
                cell_font = super::fonts::resolve_terminal_cell_font(
                    window.text_system(),
                    cell_font,
                    font_size,
                    &text,
                );
            }

            let isolated_cursor = focused_block_cursor_point == Some(cell.point);
            if isolated_cursor {
                let cursor_run = font_only_run(text.len(), cell_font.clone());
                let layout = window.text_system().layout_line(
                    SharedString::from(text.clone()),
                    font_size,
                    &[cursor_run],
                    None,
                );
                let baseline_dp = layout_baseline_dp(&layout, cell_h_px, grid.scale_factor);
                cursor_text = Some(SingleCellText {
                    row,
                    col,
                    x_offset_dp: 0,
                    layout,
                    baseline_dp,
                    color: to_hsla(terminal_palette.cursor_accent, 1.),
                });
            }

            // Extend the open ASCII span only when both the span so far and
            // this cell are simple narrow ASCII (neither isolated by a focused
            // block cursor): byte indices then equal column offsets and
            // font-only runs preserve `calt` ligatures while keeping GPUI's
            // `LineLayoutCache` warm across color/decoration changes.
            let simple = !wide && cell_c.is_ascii() && cell_zerowidth.is_none();
            if simple {
                let run = font_only_run(text.len(), cell_font);
                let can_extend = !isolated_cursor
                    && ascii_span_builders.last().is_some_and(|span| {
                        !span.isolated_cursor
                            && span.row == row
                            && span.x_offset_dp == x_offset_dp
                            && span.col + span.text.len() == col
                    });
                if can_extend {
                    let span = ascii_span_builders.last_mut().unwrap();
                    match span.runs.last_mut() {
                        Some(last_run) if last_run.font == run.font => {
                            last_run.len += run.len;
                        }
                        _ => span.runs.push(run),
                    }
                    span.text.push_str(&text);
                    span.colors.push(text_color);
                } else {
                    ascii_span_builders.push(AsciiSpanBuilder {
                        row,
                        col,
                        x_offset_dp,
                        text,
                        runs: vec![run],
                        colors: vec![text_color],
                        isolated_cursor,
                    });
                }
                let span_idx = ascii_span_builders.len() - 1;
                if let Some(style) = underline {
                    push_pending_decoration_cell(
                        &mut pending_underlines,
                        row,
                        col,
                        cell_cols,
                        x_offset_dp,
                        style,
                        DecorationMetricSource::AsciiSpan(span_idx),
                    );
                }
                if let Some(style) = strikethrough {
                    push_pending_decoration_cell(
                        &mut pending_strikethroughs,
                        row,
                        col,
                        cell_cols,
                        x_offset_dp,
                        style,
                        DecorationMetricSource::AsciiSpan(span_idx),
                    );
                }
            } else {
                let run = font_only_run(text.len(), cell_font);
                let layout = window.text_system().layout_line(
                    SharedString::from(text),
                    font_size,
                    &[run],
                    None,
                );
                let baseline_dp = layout_baseline_dp(&layout, cell_h_px, grid.scale_factor);
                if underline.is_some() || strikethrough.is_some() {
                    let (ul_y_dp, st_y_dp) =
                        layout_decoration_offsets_dp(&layout, cell_h_px, grid.scale_factor);
                    if let Some(style) = underline {
                        push_pending_decoration_cell(
                            &mut pending_underlines,
                            row,
                            col,
                            cell_cols,
                            x_offset_dp,
                            style,
                            DecorationMetricSource::FixedY(ul_y_dp),
                        );
                    }
                    if let Some(style) = strikethrough {
                        push_pending_decoration_cell(
                            &mut pending_strikethroughs,
                            row,
                            col,
                            cell_cols,
                            x_offset_dp,
                            style,
                            DecorationMetricSource::FixedY(st_y_dp),
                        );
                    }
                }
                non_ascii_cells.push(SingleCellText {
                    row,
                    col,
                    x_offset_dp,
                    layout,
                    baseline_dp,
                    color: text_color,
                });
            }
        }

        let backgrounds: Vec<(Bounds<Pixels>, Hsla)> = bg_runs
            .into_iter()
            .map(|run| {
                (
                    grid.span_bounds_shifted(run.row, run.col_start, run.col_end, run.x_offset_dp),
                    run.color,
                )
            })
            .collect();
        let selections: Vec<Bounds<Pixels>> = selection_spans
            .into_iter()
            .map(|span| {
                grid.span_bounds_shifted(span.row, span.col_start, span.col_end, span.x_offset_dp)
            })
            .collect();
        let find_matches: Vec<Bounds<Pixels>> = find_match_spans
            .into_iter()
            .map(|span| {
                grid.span_bounds_shifted(span.row, span.col_start, span.col_end, span.x_offset_dp)
            })
            .collect();
        let find_current: Vec<Bounds<Pixels>> = find_current_spans
            .into_iter()
            .map(|span| {
                grid.span_bounds_shifted(span.row, span.col_start, span.col_end, span.x_offset_dp)
            })
            .collect();

        if let Some(vp) = cursor_vp {
            let bounds = grid.cell_bounds(vp.line, vp.column.0, cursor_cols);
            cursor_cell = Some(bounds);
            if self.interactive && renderable_cursor.shape != CursorShape::Hidden {
                cursor = Some((bounds, renderable_cursor.shape));
                cursor_blinks = renderable_cursor.blinking;
                cursor_point = renderable_cursor.point;
            }
        }
        let blinking = self.interactive
            && cursor_blinks
            && cursor.is_some()
            && focused
            && window.is_window_active();
        let restart = (
            self.session.output_activity().last_seq,
            self.session.typed_count(),
            cursor_point,
        );
        if !self.interaction.update(cx, |interaction, cx| {
            interaction.cursor_visible(blinking, restart, cx)
        }) {
            cursor = None;
        }

        let passive_framing = if self.passive_framing {
            let pane_cols = measured.map(|size| size.cols);
            let pane_rows = measured.map(|size| size.rows);
            let smaller_cols = pane_cols.is_some_and(|pane_cols| cols < pane_cols);
            let smaller_rows = pane_rows.is_some_and(|pane_rows| rows < pane_rows);
            let larger_cols = pane_cols.is_some_and(|pane_cols| cols > pane_cols);
            let larger_rows = pane_rows.is_some_and(|pane_rows| rows > pane_rows);
            let grid_right = grid
                .dp_to_px(grid.col_x_dp(cols as usize))
                .min(bounds.right());
            let grid_bottom = grid
                .dp_to_px(grid.row_y_dp(rows as usize))
                .min(bounds.bottom());
            let border_w = px(1.);
            let mut hatch_rects = Vec::new();
            let mut inner_edges = Vec::new();
            let right_margin_rect = (smaller_cols && grid_right < bounds.right()).then(|| {
                let bottom = if smaller_rows {
                    grid_bottom
                } else {
                    bounds.bottom()
                };
                Bounds::from_corners(
                    point(grid_right, bounds.top()),
                    point(bounds.right(), bottom),
                )
            });
            let bottom_margin_rect = (smaller_rows && grid_bottom < bounds.bottom()).then(|| {
                Bounds::from_corners(
                    point(bounds.left(), grid_bottom),
                    point(bounds.right(), bounds.bottom()),
                )
            });
            if let Some(rect) = right_margin_rect {
                hatch_rects.push(rect);
                let edge_bottom = if smaller_rows {
                    (grid_bottom + border_w).min(bounds.bottom())
                } else {
                    bounds.bottom()
                };
                inner_edges.push(Bounds::from_corners(
                    point(grid_right, bounds.top()),
                    point((grid_right + border_w).min(bounds.right()), edge_bottom),
                ));
            }
            if let Some(rect) = bottom_margin_rect {
                hatch_rects.push(rect);
                let edge_right = if smaller_cols {
                    grid_right
                } else {
                    bounds.right()
                };
                inner_edges.push(Bounds::from_corners(
                    point(bounds.left(), grid_bottom),
                    point(edge_right, (grid_bottom + border_w).min(bounds.bottom())),
                ));
            }
            let right_fade = larger_cols.then(|| {
                let fade_w = px(72. * self.style.app_zoom).min(bounds.size.width);
                Bounds::from_corners(
                    point(bounds.right() - fade_w, bounds.top()),
                    point(bounds.right(), bounds.bottom()),
                )
            });
            let bottom_fade = larger_rows.then(|| {
                let fade_h = px(32. * self.style.app_zoom).min(bounds.size.height);
                Bounds::from_corners(
                    point(bounds.left(), bounds.bottom() - fade_h),
                    point(bounds.right(), bounds.bottom()),
                )
            });
            let margin_tag_text = (self.show_margin_tag && (smaller_cols || smaller_rows))
                .then(|| format!("{cols}×{rows}"));
            let margin_tag = margin_tag_text.as_ref().and_then(|label| {
                let tag_font_size = px((10.5 * self.style.app_zoom).max(8.));
                let tag_line_height = px((14. * self.style.app_zoom).max(10.));
                let pad = px(8. * self.style.app_zoom);
                let line = window.text_system().shape_line(
                    SharedString::from(label.clone()),
                    tag_font_size,
                    &[TextRun {
                        len: label.len(),
                        font: base_font.clone(),
                        color: theme::muted(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                if let Some(rect) = right_margin_rect {
                    let avail_w = rect.size.width - border_w - pad * 2.;
                    let avail_h = rect.size.height - pad * 2.;
                    if avail_w >= line.width && avail_h >= tag_line_height {
                        return Some(PassiveMarginTag {
                            origin: point(rect.left() + border_w + pad, rect.top() + pad),
                            line_height: tag_line_height,
                            clip_bounds: rect,
                            line,
                        });
                    }
                }
                if let Some(rect) = bottom_margin_rect {
                    let avail_w = rect.size.width - pad * 2.;
                    let avail_h = rect.size.height - border_w - pad * 2.;
                    if avail_w >= line.width && avail_h >= tag_line_height {
                        return Some(PassiveMarginTag {
                            origin: point(rect.left() + pad, rect.top() + border_w + pad),
                            line_height: tag_line_height,
                            clip_bounds: rect,
                            line,
                        });
                    }
                }
                None
            });
            #[cfg(test)]
            {
                let grid_bounds = Bounds::from_corners(
                    bounds.origin,
                    point(
                        grid.dp_to_px(grid.col_x_dp(cols as usize)),
                        grid.dp_to_px(grid.row_y_dp(rows as usize)),
                    ),
                );
                let snapshot = PassiveFramingSnapshot {
                    active: true,
                    smaller_cols,
                    smaller_rows,
                    larger_cols,
                    larger_rows,
                    grid_bounds,
                    pane_bounds: bounds,
                    hatch_rects: hatch_rects.clone(),
                    inner_edges: inner_edges.clone(),
                    right_fade,
                    bottom_fade,
                    fade_rgb: marked_background,
                    margin_tag: margin_tag.as_ref().and(margin_tag_text),
                    cursor_painted: cursor.is_some(),
                };
                self.interaction.update(cx, |interaction, _| {
                    interaction.last_passive_framing = Some(snapshot);
                });
            }
            PassiveFraming {
                clip_to_bounds: larger_cols || larger_rows,
                hatch_rects,
                inner_edges,
                right_fade,
                bottom_fade,
                margin_tag,
            }
        } else {
            #[cfg(test)]
            self.interaction.update(cx, |interaction, _| {
                interaction.last_passive_framing = None;
            });
            PassiveFraming::default()
        };

        let ascii_spans: Vec<AsciiSpan> = ascii_span_builders
            .into_iter()
            .map(|span| {
                #[cfg(test)]
                let text = span.text.clone();
                let layout = window.text_system().layout_line(
                    SharedString::from(span.text),
                    font_size,
                    &span.runs,
                    None,
                );
                let baseline_dp = layout_baseline_dp(&layout, cell_h_px, grid.scale_factor);
                let (underline_y_dp, strikethrough_y_dp) =
                    layout_decoration_offsets_dp(&layout, cell_h_px, grid.scale_factor);
                AsciiSpan {
                    row: span.row,
                    col: span.col,
                    x_offset_dp: span.x_offset_dp,
                    layout,
                    baseline_dp,
                    underline_y_dp,
                    strikethrough_y_dp,
                    colors: span.colors,
                    #[cfg(test)]
                    text,
                    #[cfg(test)]
                    runs: span.runs,
                }
            })
            .collect();

        let needs_base_metrics = pending_underlines
            .iter()
            .any(|run| run.source == DecorationMetricSource::Base)
            || pending_strikethroughs
                .iter()
                .any(|run| run.source == DecorationMetricSource::Base);
        let (base_underline_y_dp, base_strikethrough_y_dp) = if needs_base_metrics {
            let base_layout = window.text_system().layout_line(
                SharedString::from("x"),
                font_size,
                &[font_only_run(1, base_font)],
                None,
            );
            layout_decoration_offsets_dp(&base_layout, cell_h_px, grid.scale_factor)
        } else {
            (0, 0)
        };
        let underline_runs =
            coalesce_resolved_decorations(pending_underlines, |source| match source {
                DecorationMetricSource::Base => base_underline_y_dp,
                DecorationMetricSource::FixedY(y_dp) => y_dp,
                DecorationMetricSource::AsciiSpan(idx) => ascii_spans[idx].underline_y_dp,
            });
        let strikethrough_runs =
            coalesce_resolved_decorations(pending_strikethroughs, |source| match source {
                DecorationMetricSource::Base => base_strikethrough_y_dp,
                DecorationMetricSource::FixedY(y_dp) => y_dp,
                DecorationMetricSource::AsciiSpan(idx) => ascii_spans[idx].strikethrough_y_dp,
            });
        let underlines: Vec<PaintedUnderline> = underline_runs
            .into_iter()
            .map(|run| PaintedUnderline {
                origin: point(
                    grid.dp_to_px(grid.col_x_dp(run.col_start).saturating_add(run.x_offset_dp)),
                    grid.dp_to_px(grid.row_y_dp(run.row) + run.y_dp),
                ),
                width: grid
                    .dp_to_px(((run.col_end - run.col_start) as i32) * i32::from(grid.cell_w_dp)),
                style: run.style,
            })
            .collect();
        let strikethroughs: Vec<PaintedStrikethrough> = strikethrough_runs
            .into_iter()
            .map(|run| PaintedStrikethrough {
                origin: point(
                    grid.dp_to_px(grid.col_x_dp(run.col_start).saturating_add(run.x_offset_dp)),
                    grid.dp_to_px(grid.row_y_dp(run.row) + run.y_dp),
                ),
                width: grid
                    .dp_to_px(((run.col_end - run.col_start) as i32) * i32::from(grid.cell_w_dp)),
                style: run.style,
            })
            .collect();

        if !missing_images.is_empty() {
            texture_store.schedule_decode(&self.session, &self.interaction, missing_images, cx);
        }

        GridPrepaint {
            pane_background: marked_background,
            screen_lineage: snapshot.screen_lineage(),
            texture_store,
            prepaint_guard: Some(prepaint_guard),
            image_bands,
            has_image_placements: !snapshot.image_placements().is_empty(),
            backgrounds,
            find_matches,
            find_current,
            selections,
            procedural,
            ascii_spans,
            non_ascii_cells,
            underlines,
            strikethroughs,
            cursor,
            cursor_procedural,
            cursor_text,
            cursor_cell,
            marked_text,
            passive_framing,
            grid,
            mode,
            hovered_link,
            link_modifier_held,
            hitbox,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut (),
        prepaint: &mut GridPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        #[cfg(test)]
        crate::render_counts::count_render(
            &format!("paint:terminal:{}", self.session.session_id()),
            cx,
        );
        let grid = prepaint.grid;
        let font_size = px(self.style.font_size);
        let pane_bg = to_hsla(prepaint.pane_background, 1.);
        window.paint_quad(fill(bounds, pane_bg));
        #[cfg(any(test, feature = "test-support"))]
        super::graphics::record_paint_event(super::graphics::PaintEvent::PaneBackground, cx);
        let total_images = prepaint.image_bands[0].len()
            + prepaint.image_bands[1].len()
            + prepaint.image_bands[2].len();
        let mut paint_outcomes: Vec<PaintOutcome> = Vec::with_capacity(total_images);
        let paint_grid_content =
            |window: &mut Window,
             #[cfg(any(test, feature = "test-support"))] cx: &mut App,
             #[cfg(not(any(test, feature = "test-support")))] _cx: &mut App,
             paint_outcomes: &mut Vec<PaintOutcome>| {
                paint_band(
                    0,
                    &prepaint.image_bands[0],
                    bounds,
                    window,
                    #[cfg(test)]
                    &prepaint.texture_store,
                    #[cfg(any(test, feature = "test-support"))]
                    cx,
                    paint_outcomes,
                );
                for (quad_bounds, color) in &prepaint.backgrounds {
                    window.paint_quad(fill(*quad_bounds, *color));
                }
                #[cfg(any(test, feature = "test-support"))]
                if !prepaint.backgrounds.is_empty() {
                    super::graphics::record_paint_event(
                        super::graphics::PaintEvent::CellBackgrounds,
                        cx,
                    );
                }
                let highlight = theme::find_highlight();
                let radius = px(2. * self.style.app_zoom);
                for quad_bounds in &prepaint.find_matches {
                    window.paint_quad(fill(*quad_bounds, highlight.tint).corner_radii(radius));
                }
                for quad_bounds in &prepaint.find_current {
                    window.paint_quad(fill(*quad_bounds, highlight.current).corner_radii(radius));
                    window.paint_quad(
                        outline(
                            quad_bounds.dilate(px(self.style.app_zoom)),
                            highlight.outline,
                            Default::default(),
                        )
                        .border_widths(px(self.style.app_zoom))
                        .corner_radii(radius + px(self.style.app_zoom)),
                    );
                }
                let selection_color = to_hsla(self.style.palette.selection, 1.);
                for quad_bounds in &prepaint.selections {
                    window.paint_quad(fill(*quad_bounds, selection_color));
                }
                #[cfg(any(test, feature = "test-support"))]
                if !prepaint.selections.is_empty() {
                    super::graphics::record_paint_event(
                        super::graphics::PaintEvent::Selections,
                        cx,
                    );
                }
                paint_band(
                    1,
                    &prepaint.image_bands[1],
                    bounds,
                    window,
                    #[cfg(test)]
                    &prepaint.texture_store,
                    #[cfg(any(test, feature = "test-support"))]
                    cx,
                    paint_outcomes,
                );
                for cell in &prepaint.procedural {
                    cell.paint(window);
                }
                let has_text = !prepaint.ascii_spans.is_empty()
                    || !prepaint.non_ascii_cells.is_empty()
                    || !prepaint.underlines.is_empty()
                    || !prepaint.strikethroughs.is_empty();
                if has_text {
                    #[cfg(test)]
                    crate::render_counts::record_painted_text(
                        self.session.session_id(),
                        prepaint.ascii_spans.iter().map(|span| span.text.as_str()),
                        cx,
                    );
                    window.paint_layer(|window| {
                        for span in &prepaint.ascii_spans {
                            paint_ascii_span(span, grid, font_size, window);
                        }
                        for cell in &prepaint.non_ascii_cells {
                            paint_single_cell_layout(cell, grid, font_size, window);
                        }
                        for underline in &prepaint.underlines {
                            window.paint_underline(
                                underline.origin,
                                underline.width,
                                &underline.style,
                            );
                        }
                        for strikethrough in &prepaint.strikethroughs {
                            window.paint_strikethrough(
                                strikethrough.origin,
                                strikethrough.width,
                                &strikethrough.style,
                            );
                        }
                    });
                }
                #[cfg(any(test, feature = "test-support"))]
                if has_text || !prepaint.procedural.is_empty() {
                    super::graphics::record_paint_event(super::graphics::PaintEvent::Text, cx);
                }
                paint_band(
                    2,
                    &prepaint.image_bands[2],
                    bounds,
                    window,
                    #[cfg(test)]
                    &prepaint.texture_store,
                    #[cfg(any(test, feature = "test-support"))]
                    cx,
                    paint_outcomes,
                );
            };
        if prepaint.passive_framing.clip_to_bounds {
            let clip = window.content_mask().bounds.intersect(&bounds);
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                paint_grid_content(window, cx, &mut paint_outcomes);
            });
        } else {
            paint_grid_content(window, cx, &mut paint_outcomes);
        }
        let painted_images = paint_outcomes.iter().any(|outcome| outcome.ok);
        let pane_key = (window.window_handle(), self.interaction.entity_id());
        let prepaint_guard = prepaint.prepaint_guard.take().unwrap_or_else(|| {
            PrepaintGuard::empty(
                Arc::clone(&prepaint.texture_store),
                self.session.mirror_id(),
            )
        });
        prepaint.texture_store.record_paint_results(
            self.session.mirror_id(),
            pane_key,
            prepaint.screen_lineage,
            &paint_outcomes,
            prepaint_guard,
            cx,
        );
        TerminalTextureCache::record_paint_window(
            self.session.mirror_id(),
            window,
            painted_images || prepaint.has_image_placements,
            cx,
        );
        if let Some(marked) = &prepaint.marked_text {
            #[cfg(any(test, feature = "test-support"))]
            super::graphics::record_paint_event(super::graphics::PaintEvent::CursorOrIme, cx);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_quad(fill(marked.quad_bounds, marked.background));
                let _ = marked.line.paint(
                    marked.origin,
                    grid.cell_height_px(),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            });
        } else if let Some((cursor_bounds, shape)) = prepaint.cursor {
            #[cfg(any(test, feature = "test-support"))]
            super::graphics::record_paint_event(super::graphics::PaintEvent::CursorOrIme, cx);
            let focused = self.focus_handle.is_focused(window);
            let color = to_hsla(self.style.palette.cursor, if focused { 1. } else { 0.5 });
            match shape {
                CursorShape::Block if focused => {
                    window.paint_quad(fill(cursor_bounds, color));
                    window.with_content_mask(
                        Some(ContentMask {
                            bounds: cursor_bounds,
                        }),
                        |window| {
                            if let Some(cell) = &prepaint.cursor_procedural {
                                cell.paint(window);
                            }
                            if let Some(cell) = &prepaint.cursor_text {
                                paint_single_cell_layout(cell, grid, font_size, window);
                            }
                        },
                    );
                }
                CursorShape::Block | CursorShape::HollowBlock => {
                    window.paint_quad(outline(cursor_bounds, color, Default::default()));
                }
                CursorShape::Underline => {
                    let mut b = cursor_bounds;
                    b.origin.y = b.bottom() - px(2. * self.style.app_zoom);
                    b.size.height = px(2. * self.style.app_zoom);
                    window.paint_quad(fill(b, color));
                }
                CursorShape::Beam => {
                    let mut b = cursor_bounds;
                    b.size.width = px(2. * self.style.app_zoom);
                    window.paint_quad(fill(b, color));
                }
                CursorShape::Hidden => {}
            }
        }
        let framing = &prepaint.passive_framing;
        if !framing.hatch_rects.is_empty() {
            let bg_rgb = [
                prepaint.pane_background.r,
                prepaint.pane_background.g,
                prepaint.pane_background.b,
            ];
            let hatch_color = theme::terminal_hatch_line(bg_rgb);
            let edge_color = theme::terminal_grid_edge(bg_rgb);
            let step = (12. * self.style.app_zoom).max(4.);
            let stroke_w = px((1. * self.style.app_zoom).max(1.));
            for &rect in &framing.hatch_rects {
                let clip = window.content_mask().bounds.intersect(&rect);
                if clip.size.width <= px(0.) || clip.size.height <= px(0.) {
                    continue;
                }
                let min_d =
                    f32::from(rect.left() - bounds.left()) + f32::from(rect.top() - bounds.top());
                let max_d = f32::from(rect.right() - bounds.left())
                    + f32::from(rect.bottom() - bounds.top());
                let first = (min_d / step).floor() as i32;
                let last = (max_d / step).ceil() as i32;
                let mut builder = PathBuilder::stroke(stroke_w);
                for k in first..=last {
                    let d = px(k as f32 * step);
                    let y0 = bounds.top() + d - (rect.left() - bounds.left());
                    let y1 = bounds.top() + d - (rect.right() - bounds.left());
                    builder.move_to(point(rect.left(), y0));
                    builder.line_to(point(rect.right(), y1));
                }
                if let Ok(path) = builder.build() {
                    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                        window.paint_path(path, hatch_color);
                    });
                }
            }
            for &edge in &framing.inner_edges {
                window.paint_quad(fill(edge, edge_color));
            }
            if let Some(tag) = &framing.margin_tag {
                let clip = window.content_mask().bounds.intersect(&tag.clip_bounds);
                window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                    let _ = tag.line.paint(
                        tag.origin,
                        tag.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                });
            }
        }
        if framing.right_fade.is_some() || framing.bottom_fade.is_some() {
            let fade_clip = window.content_mask().bounds.intersect(&bounds);
            let bg0 = to_hsla(prepaint.pane_background, 0.);
            let bg80 = to_hsla(prepaint.pane_background, 0.8);
            let bg100 = to_hsla(prepaint.pane_background, 1.);
            window.with_content_mask(Some(ContentMask { bounds: fade_clip }), |window| {
                if let Some(fade) = framing.right_fade {
                    let mid_x = fade.left() + fade.size.width * 0.65;
                    let seg1 = Bounds::from_corners(fade.origin, point(mid_x, fade.bottom()));
                    let seg2 = Bounds::from_corners(
                        point(mid_x, fade.top()),
                        point(fade.right(), fade.bottom()),
                    );
                    window.paint_quad(fill(
                        seg1,
                        linear_gradient(
                            90.,
                            linear_color_stop(bg0, 0.),
                            linear_color_stop(bg80, 1.),
                        ),
                    ));
                    window.paint_quad(fill(
                        seg2,
                        linear_gradient(
                            90.,
                            linear_color_stop(bg80, 0.),
                            linear_color_stop(bg100, 1.),
                        ),
                    ));
                }
                if let Some(fade) = framing.bottom_fade {
                    let mid_y = fade.top() + fade.size.height * 0.65;
                    let seg1 = Bounds::from_corners(fade.origin, point(fade.right(), mid_y));
                    let seg2 = Bounds::from_corners(
                        point(fade.left(), mid_y),
                        point(fade.right(), fade.bottom()),
                    );
                    window.paint_quad(fill(
                        seg1,
                        linear_gradient(
                            180.,
                            linear_color_stop(bg0, 0.),
                            linear_color_stop(bg80, 1.),
                        ),
                    ));
                    window.paint_quad(fill(
                        seg2,
                        linear_gradient(
                            180.,
                            linear_color_stop(bg80, 0.),
                            linear_color_stop(bg100, 1.),
                        ),
                    ));
                }
            });
        }
        if self.interactive {
            let input_bounds = prepaint
                .cursor_cell
                .unwrap_or_else(|| grid.cell_bounds(0, 0, 1));
            window.handle_input(
                &self.focus_handle,
                TerminalInputHandler::new(input_bounds, self.input.clone()),
                cx,
            );
        }
        let cursor_style = if prepaint.hovered_link.is_some() && prepaint.link_modifier_held {
            CursorStyle::PointingHand
        } else if window.modifiers().alt
            && !(self.interactive
                && prepaint.mode.intersects(TermMode::MOUSE_MODE)
                && !window.modifiers().shift)
        {
            CursorStyle::Crosshair
        } else if self.interactive && prepaint.mode.intersects(TermMode::MOUSE_MODE) {
            CursorStyle::Arrow
        } else {
            CursorStyle::IBeam
        };
        window.set_cursor_style(cursor_style, &prepaint.hitbox);
        self.register_mouse_listeners(
            TerminalGeometry {
                pane_bounds: bounds,
                grid,
            },
            prepaint.hitbox.clone(),
            window,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Condvar, Mutex, RwLock};

    use gpui::prelude::*;
    use gpui::{
        div, point, px, Bounds, Context, Entity, FocusHandle, Render, TestAppContext,
        VisualTestContext, Window,
    };
    use runner_daemon::session::runtime::{
        OutputStream, RuntimeOutput, RuntimeResult, RuntimeSession, SessionRuntime, SessionStatus,
        SpawnSpec,
    };
    use runner_daemon::{db, session, shell_path, AppCore};
    use runner_terminal::terminal::TerminalMirror;
    use runner_terminal::{
        CellFlags as Flags, Column, GridPoint, Line, Side, TerminalModeFlags as TermMode,
    };

    use super::super::grid::{
        measure_pane_grid, measure_terminal_grid, round_half_toward_zero, DeviceGrid,
    };
    use super::{
        accumulate_scroll, ascii_span_glyph_positions, autoscroll_amount, cell_font_for, cell_text,
        coalesce_resolved_decorations, link_modifier, point_for_viewport, push_match_cell,
        push_pending_decoration_cell, text_presentation_font, viewport_cell,
        wants_text_presentation, wheel_line_delta, AsciiSpan, DecorationMetricSource,
        DecorationRun, GridPrepaint, PendingDecorationRun, TerminalElement, TerminalGeometry,
        TerminalInput, TerminalInteraction, TerminalStyle,
    };
    use runner_terminal::mappings::encode_scroll;

    type RecordedResize = (String, u16, u16, u16, u16);

    #[derive(Default)]
    struct RecordingRuntime {
        outputs: Mutex<HashMap<String, std::sync::mpsc::Sender<RuntimeOutput>>>,
        writes: Mutex<Vec<(String, Vec<u8>)>>,
        written: Condvar,
        resizes: Mutex<Vec<RecordedResize>>,
        resized: Condvar,
    }

    impl RecordingRuntime {
        fn wait_for_writes(&self, count: usize) {
            let (writes, timeout) = self
                .written
                .wait_timeout_while(
                    self.writes.lock().unwrap(),
                    std::time::Duration::from_secs(5),
                    |writes| writes.len() < count,
                )
                .unwrap();
            assert!(!timeout.timed_out(), "queued terminal input did not arrive");
            assert_eq!(writes.len(), count);
        }

        fn wait_for_resize<F>(&self, predicate: F) -> RecordedResize
        where
            F: Fn(&RecordedResize) -> bool,
        {
            let (resizes, timeout) = self
                .resized
                .wait_timeout_while(
                    self.resizes.lock().unwrap(),
                    std::time::Duration::from_secs(5),
                    |resizes| !resizes.iter().any(&predicate),
                )
                .unwrap();
            assert!(!timeout.timed_out(), "expected PTY resize did not arrive");
            resizes
                .iter()
                .rev()
                .find(|r| predicate(r))
                .cloned()
                .unwrap()
        }
    }

    impl SessionRuntime for RecordingRuntime {
        fn spawn(&self, spec: SpawnSpec) -> RuntimeResult<(RuntimeSession, OutputStream)> {
            let (tx, rx) = std::sync::mpsc::channel();
            self.outputs
                .lock()
                .unwrap()
                .insert(spec.session_id.clone(), tx);
            Ok((
                RuntimeSession {
                    runtime: "recording".into(),
                    session_id: spec.session_id,
                },
                OutputStream::new(rx, Arc::new(AtomicBool::new(false))),
            ))
        }

        fn stop(&self, session: &RuntimeSession) -> RuntimeResult<()> {
            self.outputs.lock().unwrap().remove(&session.session_id);
            Ok(())
        }

        fn send_bytes(&self, session: &RuntimeSession, bytes: &[u8]) -> RuntimeResult<()> {
            self.writes
                .lock()
                .unwrap()
                .push((session.session_id.clone(), bytes.to_vec()));
            self.written.notify_all();
            Ok(())
        }

        fn send_key(&self, session: &RuntimeSession, key: &str) -> RuntimeResult<()> {
            self.send_bytes(session, key.as_bytes())
        }

        fn resize(
            &self,
            session: &RuntimeSession,
            cols: u16,
            rows: u16,
            cell_width: u16,
            cell_height: u16,
        ) -> RuntimeResult<()> {
            self.resizes.lock().unwrap().push((
                session.session_id.clone(),
                cols,
                rows,
                cell_width,
                cell_height,
            ));
            self.resized.notify_all();
            Ok(())
        }

        fn status(&self, _: &RuntimeSession) -> RuntimeResult<Option<SessionStatus>> {
            Ok(Some(SessionStatus {
                alive: true,
                ..Default::default()
            }))
        }
    }

    struct ElementCore {
        core: AppCore,
        runtime: Arc<RecordingRuntime>,
    }

    impl std::ops::Deref for ElementCore {
        type Target = AppCore;

        fn deref(&self) -> &Self::Target {
            &self.core
        }
    }

    impl Drop for ElementCore {
        fn drop(&mut self) {
            let ids = self
                .runtime
                .outputs
                .lock()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            let _ = self.core.sessions.kill_many(&ids);
            self.core.sessions.drain_terminal_workers();
        }
    }

    fn test_core(root: &std::path::Path, runtime: Arc<RecordingRuntime>) -> ElementCore {
        let app_data_dir = root.join("app-data");
        std::fs::create_dir_all(&app_data_dir).unwrap();
        let pool = Arc::new(db::open_fixture_pool(&app_data_dir.join("runner.db")).unwrap());
        let runtime_shell_env = Arc::new(RwLock::new(shell_path::LoginShellEnv::default()));
        let runtime_discovery =
            Arc::new(RwLock::new(shell_path::DiscoveryState::startup(None, None)));
        let core = crate::test_support::core(
            pool,
            app_data_dir,
            session::SessionManager::new(
                Arc::clone(&runtime_shell_env),
                Arc::clone(&runtime_discovery),
                Arc::clone(&runtime) as Arc<dyn session::runtime::SessionRuntime>,
            ),
            runtime_shell_env,
            runtime_discovery,
        );
        ElementCore { core, runtime }
    }

    fn spawn_terminal(
        core: &AppCore,
        runtime: &RecordingRuntime,
        role: &runner_daemon::model::Role,
        root: &std::path::Path,
    ) -> Arc<TerminalMirror> {
        let spawned = core
            .sessions
            .spawn_direct(
                role,
                runner_daemon::session::DirectLaunch {
                    cwd: Some(root.to_str().unwrap().into()),
                    cols: Some(80),
                    rows: Some(24),
                    ..Default::default()
                },
                &core.app_data_dir,
                Arc::clone(&core.db),
                Arc::new(core.session_events()),
            )
            .unwrap();
        let terminal = TerminalMirror::attach(
            crate::test_support::client(core),
            spawned.id.clone(),
            Arc::new(|| {}),
        )
        .unwrap();
        emit_output(runtime, &terminal, b"\x1b[?1000h\x1b[?1006h", |terminal| {
            terminal.mode().contains(TermMode::SGR_MOUSE)
        });
        terminal
    }

    // Output goes through the host so the mirror keeps the host's frame
    // sequence and accepts its resize acknowledgments.
    fn emit_output(
        runtime: &RecordingRuntime,
        terminal: &TerminalMirror,
        bytes: &[u8],
        arrived: impl Fn(&TerminalMirror) -> bool,
    ) {
        runtime.outputs.lock().unwrap()[terminal.session_id()]
            .send(RuntimeOutput::Stream(bytes.to_vec()))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !arrived(terminal) {
            assert!(
                std::time::Instant::now() < deadline,
                "host output did not reach the mirror"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn wait_for_rows(terminal: &TerminalMirror, rows: u16) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while terminal.size().1 != rows {
            assert!(
                std::time::Instant::now() < deadline,
                "terminal resize was not acknowledged: {:?}",
                terminal.size()
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[derive(Clone)]
    struct WheelPane {
        terminal: Arc<TerminalMirror>,
        interaction: Entity<TerminalInteraction>,
        input: Entity<TerminalInput>,
        focus: FocusHandle,
    }

    struct WheelHost {
        left: WheelPane,
        right: WheelPane,
        left_interactive: bool,
        right_interactive: bool,
        right_scrollable: bool,
        font_size: f32,
        gap: f32,
        line_height_factor: f32,
        copy_on_select: bool,
    }

    impl Render for WheelHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let style = TerminalStyle {
                palette: runner_terminal::palette::RUNNER,
                font: crate::app_settings::AppSettings::default()
                    .terminal_font_family
                    .font(cx),
                font_size: self.font_size,
                app_zoom: 1.,
                line_height_factor: self.line_height_factor,
                icon_font: None,
                copy_on_select: self.copy_on_select,
            };
            div()
                .size_full()
                .flex()
                .p(px(20.))
                .gap(px(self.gap))
                .child(
                    div()
                        .debug_selector(|| "WHEEL_LEFT".into())
                        .w(px(260.))
                        .h(px(180.))
                        .p(px(10.))
                        .child(
                            TerminalElement::new(
                                Arc::clone(&self.left.terminal),
                                self.left.interaction.clone(),
                                self.left.input.clone(),
                                self.left.focus.clone(),
                                self.left_interactive,
                                true,
                                style.clone(),
                            )
                            .scrollable(true),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "WHEEL_RIGHT".into())
                        .w(px(260.))
                        .h(px(180.))
                        .p(px(10.))
                        .child(
                            TerminalElement::new(
                                Arc::clone(&self.right.terminal),
                                self.right.interaction.clone(),
                                self.right.input.clone(),
                                self.right.focus.clone(),
                                self.right_interactive,
                                true,
                                style,
                            )
                            .scrollable(self.right_scrollable),
                        ),
                )
        }
    }

    #[test]
    fn a_find_match_is_one_box_per_row_at_a_fractional_cell_width() {
        let bounds = Bounds::new(point(px(6.), px(0.)), gpui::size(px(300.), px(100.)));
        let grid = DeviceGrid::from_bounds(bounds, 10.4, 20.8, 1.25, 24, 4);
        let mut find_spans = Vec::new();
        let mut push = |found, row: usize, cols: std::ops::Range<usize>| {
            for col in cols {
                push_match_cell(&mut find_spans, (found, row, col, 1), 0);
            }
        };
        push(0, 1, 5..14);
        push(1, 1, 14..16);
        push(1, 2, 0..3);
        let spans = find_spans
            .iter()
            .map(|span| {
                let quad = grid.span_bounds(span.row, span.col_start, span.col_end);
                let col_start_dp =
                    round_half_toward_zero(f32::from(quad.left()) * grid.scale_factor) as i32
                        - grid.origin_x_dp;
                let width_dp = round_half_toward_zero(f32::from(quad.right()) * grid.scale_factor)
                    as i32
                    - round_half_toward_zero(f32::from(quad.left()) * grid.scale_factor) as i32;
                (
                    (col_start_dp / i32::from(grid.cell_w_dp)) as usize,
                    (width_dp / i32::from(grid.cell_w_dp)) as usize,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(spans, [(5, 9), (14, 2), (0, 3)]);
    }

    #[test]
    fn rendered_wheels_target_one_pane_and_follow_its_current_geometry() {
        use gpui::{size, ScrollDelta, ScrollEvent};

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = runner_daemon::ops::role::create(
            &core.db.get().unwrap(),
            runner_daemon::ops::role::CreateRoleInput {
                handle: "wheel-probe".into(),
                display_name: "Wheel probe".into(),
                runtime: runner_daemon::model::Runtime::Trae,
                command: "probe".into(),
                args: Vec::new(),
                working_dir: None,
                system_prompt: None,
                env: std::collections::HashMap::from([
                    (
                        "TRAE_HOME".into(),
                        core.app_data_dir
                            .join("trae-home")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "TRAECLI_HOME".into(),
                        core.app_data_dir
                            .join("trae-home/cli")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                ]),
                model: None,
                effort: None,
                codex_speed: None,
                permission_mode: runner_daemon::router::runtime::PermissionMode::Auto,
            },
        )
        .unwrap();
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let right_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        for terminal in [&left_terminal, &right_terminal] {
            emit_output(
                &runtime,
                terminal,
                &"scrollback line\r\n".repeat(40).into_bytes(),
                |terminal| terminal.scroll_state().history_lines > 0,
            );
        }
        let right_id = right_terminal.session_id().to_owned();
        let mut cx = TestAppContext::single();
        let left = WheelPane {
            interaction: cx.new(|_| TerminalInteraction::new(Arc::clone(&left_terminal))),
            input: cx.new(|_| TerminalInput::new(Arc::clone(&left_terminal))),
            focus: cx.update(|cx| cx.focus_handle()),
            terminal: Arc::clone(&left_terminal),
        };
        let right = WheelPane {
            interaction: cx.new(|_| TerminalInteraction::new(Arc::clone(&right_terminal))),
            input: cx.new(|_| TerminalInput::new(Arc::clone(&right_terminal))),
            focus: cx.update(|cx| cx.focus_handle()),
            terminal: Arc::clone(&right_terminal),
        };
        let window = cx.add_window(|_, _| WheelHost {
            left,
            right,
            left_interactive: true,
            right_interactive: true,
            right_scrollable: true,
            font_size: 14.,
            gap: 20.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            copy_on_select: false,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(size(px(700.), px(300.)));
        let right_bounds = visual.debug_bounds("WHEEL_RIGHT").unwrap();
        let cell_width = visual.update(|window, cx| {
            let font = crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx);
            let id = window.text_system().resolve_font(&font);
            window
                .text_system()
                .em_advance(id, px(14.))
                .unwrap_or(px(8.4))
        });
        let body = point(
            right_bounds.left() + px(10.) + cell_width * 7. + px(1.),
            right_bounds.top()
                + px(10.)
                + px(super::row_height(
                    14.,
                    crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                )) * 4.
                + px(1.),
        );
        let header = point(body.x, right_bounds.top() + px(11.));
        let wheel = |position, delta| ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., delta)),
            ..Default::default()
        };
        visual.simulate_event(wheel(body, 1.));
        runtime.wait_for_writes(1);
        assert_eq!(
            runtime.writes.lock().unwrap().as_slice(),
            &[(right_id.clone(), b"\x1b[<64;8;5M".to_vec())]
        );
        visual.simulate_event(wheel(header, 1.));
        runtime.wait_for_writes(2);
        assert_eq!(
            runtime.writes.lock().unwrap().last(),
            Some(&(right_id.clone(), b"\x1b[<64;8;1M".to_vec()))
        );
        assert_eq!(runtime.writes.lock().unwrap().len(), 2);
        visual.simulate_event(wheel(body, 0.5));
        assert_eq!(runtime.writes.lock().unwrap().len(), 2);
        let half_line = visual.update(|window, _| window.line_height() / 2.);
        visual.simulate_event(ScrollEvent {
            position: body,
            delta: ScrollDelta::Pixels(point(px(0.), half_line)),
            ..Default::default()
        });
        runtime.wait_for_writes(3);
        assert_eq!(
            runtime.writes.lock().unwrap().last(),
            Some(&(right_id.clone(), b"\x1b[<64;8;5M".to_vec()))
        );
        assert_eq!(runtime.writes.lock().unwrap().len(), 3);

        window
            .update(&mut visual, |host, _, cx| {
                host.font_size = 20.;
                host.gap = 40.;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        // A late shrink acknowledgment would add the lost rows to a nonzero display offset.
        wait_for_rows(&left_terminal, 5);
        wait_for_rows(&right_terminal, 5);
        let changed_bounds = visual.debug_bounds("WHEEL_RIGHT").unwrap();
        assert_eq!(changed_bounds.left(), right_bounds.left() + px(20.));
        let new_width = visual.update(|window, cx| {
            let font = crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx);
            let id = window.text_system().resolve_font(&font);
            window
                .text_system()
                .em_advance(id, px(20.))
                .unwrap_or(px(12.))
        });
        let changed_body = point(
            changed_bounds.left() + px(10.) + new_width * 5. + px(1.),
            changed_bounds.top()
                + px(10.)
                + px(super::row_height(
                    20.,
                    crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                )) * 3.
                + px(1.),
        );
        visual.simulate_event(wheel(changed_body, 1.));
        runtime.wait_for_writes(4);
        assert_eq!(
            runtime.writes.lock().unwrap().last(),
            Some(&(right_id.clone(), b"\x1b[<64;6;4M".to_vec()))
        );
        visual.simulate_event(ScrollEvent {
            position: changed_body,
            delta: ScrollDelta::Lines(point(0., 1.)),
            modifiers: gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(runtime.writes.lock().unwrap().len(), 4);
        assert_eq!(right_terminal.scroll_state().display_offset, 1);

        window
            .update(&mut visual, |host, _, cx| {
                host.right_scrollable = false;
                host.left_interactive = false;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        visual.simulate_event(wheel(changed_body, 1.));
        assert_eq!(runtime.writes.lock().unwrap().len(), 4);
        let left_bounds = visual.debug_bounds("WHEEL_LEFT").unwrap();
        visual.simulate_event(wheel(
            point(left_bounds.left() + px(20.), left_bounds.top() + px(20.)),
            1.,
        ));
        assert_eq!(runtime.writes.lock().unwrap().len(), 4);
        assert_eq!(left_terminal.scroll_state().display_offset, 1);
    }

    fn probe_role(core: &AppCore) -> runner_daemon::model::Role {
        runner_daemon::ops::role::create(
            &core.db.get().unwrap(),
            runner_daemon::ops::role::CreateRoleInput {
                handle: "settings-probe".into(),
                display_name: "Settings probe".into(),
                runtime: runner_daemon::model::Runtime::Trae,
                command: "probe".into(),
                args: Vec::new(),
                working_dir: None,
                system_prompt: None,
                env: std::collections::HashMap::from([
                    (
                        "TRAE_HOME".into(),
                        core.app_data_dir
                            .join("trae-home")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "TRAECLI_HOME".into(),
                        core.app_data_dir
                            .join("trae-home/cli")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                ]),
                model: None,
                effort: None,
                codex_speed: None,
                permission_mode: runner_daemon::router::runtime::PermissionMode::Auto,
            },
        )
        .unwrap()
    }

    fn wheel_pane(cx: &mut TestAppContext, terminal: &Arc<TerminalMirror>) -> WheelPane {
        WheelPane {
            interaction: cx.new(|_| TerminalInteraction::new(Arc::clone(terminal))),
            input: cx.new(|_| TerminalInput::new(Arc::clone(terminal))),
            focus: cx.update(|cx| cx.focus_handle()),
            terminal: Arc::clone(terminal),
        }
    }

    #[test]
    fn row_height_and_pty_rows_follow_the_line_height_setting() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let right_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let (left, right) = (
            wheel_pane(&mut cx, &left_terminal),
            wheel_pane(&mut cx, &right_terminal),
        );
        let window = cx.add_window(|_, _| WheelHost {
            left,
            right,
            left_interactive: true,
            right_interactive: true,
            right_scrollable: true,
            font_size: 14.,
            gap: 20.,
            line_height_factor: 1.0,
            copy_on_select: false,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(300.)));
        let (cell_width, scale_factor) = visual.update(|window, cx| {
            let font = crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx);
            let id = window.text_system().resolve_font(&font);
            (
                f32::from(window.text_system().em_advance(id, px(14.)).unwrap()),
                window.scale_factor(),
            )
        });
        let expected_rows = |factor: f32| {
            measure_terminal_grid(240., 160., cell_width, 14. * factor, scale_factor)
                .unwrap()
                .rows
        };
        assert_eq!(super::row_height(14., 1.0), 14.);
        assert_eq!(super::row_height(14., 1.6), 22.);
        let mut seen = Vec::new();
        for factor in [1.0, 1.6, crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT] {
            window
                .update(&mut visual, |host, _, cx| {
                    host.line_height_factor = factor;
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            let rows = expected_rows(factor);
            wait_for_rows(&left_terminal, rows);
            wait_for_rows(&right_terminal, rows);
            seen.push(rows);
        }
        assert!(seen[0] > seen[2] && seen[2] > seen[1], "{seen:?}");
    }

    #[test]
    fn copy_on_select_copies_a_finished_drag_only_when_on() {
        use gpui::{Modifiers, MouseButton};

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let right_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        emit_output(
            &runtime,
            &left_terminal,
            b"\x1b[?1000l\x1b[?1006lcopy me please\r\n",
            |terminal| !terminal.cell_is_whitespace(GridPoint::new(Line(0), Column(0))),
        );
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let (left, right) = (
            wheel_pane(&mut cx, &left_terminal),
            wheel_pane(&mut cx, &right_terminal),
        );
        let window = cx.add_window(|_, _| WheelHost {
            left,
            right,
            left_interactive: true,
            right_interactive: true,
            right_scrollable: true,
            font_size: 14.,
            gap: 20.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            copy_on_select: false,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(300.)));
        let bounds = visual.debug_bounds("WHEEL_LEFT").unwrap();
        // The host acknowledges the paint's size push on the frame thread, and
        // a change of rows drops any selection made before it lands.
        let rows = window
            .read_with(&visual, |host, cx| host.left.interaction.read(cx).pane_size)
            .unwrap()
            .unwrap()
            .rows;
        wait_for_rows(&left_terminal, rows);
        let row = bounds.top() + px(10. + super::row_height(14., 1.4) / 2.);
        let start = point(bounds.left() + px(11.), row);
        let end = point(bounds.left() + px(60.), row);
        let drag = |visual: &mut VisualTestContext| {
            visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            visual.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
            visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
            // Synchronize past the mirror actor's async copy-on-select dispatch.
            let _ = left_terminal.selection_contains(GridPoint::new(Line(0), Column(0)));
            visual.run_until_parked();
        };
        let clipboard = |visual: &mut VisualTestContext| {
            visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };

        visual
            .update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("kept".into())));
        drag(&mut visual);
        let selected = left_terminal.selection_text().unwrap();
        assert!(selected.starts_with("copy"), "{selected:?}");
        assert_eq!(clipboard(&mut visual).as_deref(), Some("kept"));

        window
            .update(&mut visual, |host, _, cx| {
                host.copy_on_select = true;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        drag(&mut visual);
        assert_eq!(clipboard(&mut visual), Some(selected.clone()));
        assert_eq!(left_terminal.selection_text(), Some(selected.clone()));

        // A delayed copy-on-select from held left pane must not overwrite a
        // newer Copy from the unheld right pane.
        emit_output(
            &runtime,
            &right_terminal,
            b"\x1b[?1000l\x1b[?1006lnewer pane\r\n",
            |terminal| !terminal.cell_is_whitespace(GridPoint::new(Line(0), Column(0))),
        );
        right_terminal.start_selection(
            runner_terminal::SelectionKind::Simple,
            GridPoint::new(Line(0), Column(0)),
            Side::Left,
        );
        right_terminal.update_selection(GridPoint::new(Line(0), Column(4)), Side::Right);
        emit_output(&runtime, &left_terminal, b"\x1b[?2026h", |terminal| {
            terminal.is_render_held()
        });
        drag(&mut visual);
        visual.update(|_, cx| crate::terminal::input::copy_selection(&right_terminal, cx));
        let _ = right_terminal.selection_contains(GridPoint::new(Line(0), Column(0)));
        visual.run_until_parked();
        assert_eq!(clipboard(&mut visual).as_deref(), Some("newer"));
        emit_output(&runtime, &left_terminal, b"\x1b[?2026l", |terminal| {
            !terminal.is_render_held()
        });
        let _ = left_terminal.selection_contains(GridPoint::new(Line(0), Column(0)));
        visual.run_until_parked();
        assert_eq!(
            clipboard(&mut visual).as_deref(),
            Some("newer"),
            "delayed copy-on-select from held left pane must not overwrite newer Copy from right pane"
        );
    }

    #[test]
    fn blinking_cursor_toggles_on_one_timer_and_shows_again_on_output_or_input() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let typed = terminal.typed_count();
        terminal
            .send_key("a", false, false, false, Some("a"))
            .unwrap();
        terminal.send_text("b").unwrap();
        terminal.paste("c").unwrap();
        assert_eq!(
            terminal.typed_count(),
            typed + 3,
            "keys, text and pastes count"
        );
        let mut cx = TestAppContext::single();
        let interaction = cx.new(|_| TerminalInteraction::new(terminal));
        let at = GridPoint::new(Line(0), Column(0));
        let visible = |cx: &mut TestAppContext, blinking: bool, restart: (u64, u64, GridPoint)| {
            interaction.update(cx, |interaction, cx| {
                interaction.cursor_visible(blinking, restart, cx)
            })
        };
        let wait = |cx: &mut TestAppContext, duration: std::time::Duration| {
            cx.executor().advance_clock(duration);
            cx.run_until_parked();
        };
        let interval = super::CURSOR_BLINK_INTERVAL;
        let half = interval / 2;
        let timer = |cx: &mut TestAppContext| {
            interaction.read_with(cx, |interaction, _| {
                (interaction.blink.running, interaction.blink.task.is_some())
            })
        };

        assert!(visible(&mut cx, false, (1, 0, at)));
        assert_eq!(timer(&mut cx), (false, false));

        assert!(visible(&mut cx, true, (1, 0, at)));
        wait(&mut cx, interval);
        assert!(!visible(&mut cx, true, (1, 0, at)));
        wait(&mut cx, interval);
        assert!(visible(&mut cx, true, (1, 0, at)));
        wait(&mut cx, interval);
        assert!(!visible(&mut cx, true, (1, 0, at)));

        assert!(
            visible(&mut cx, true, (2, 0, at)),
            "output shows the cursor"
        );
        wait(&mut cx, interval);
        assert!(!visible(&mut cx, true, (2, 0, at)));
        assert!(
            visible(&mut cx, true, (2, 1, at)),
            "typing shows the cursor"
        );
        wait(&mut cx, interval);
        assert!(!visible(&mut cx, true, (2, 1, at)));

        // Restarts inside one interval push the next toggle back.
        assert!(visible(&mut cx, true, (3, 1, at)));
        for seq in 4..8 {
            wait(&mut cx, half);
            assert!(visible(&mut cx, true, (seq, 1, at)), "restart {seq}");
        }
        wait(&mut cx, half);
        assert!(visible(&mut cx, true, (7, 1, at)));
        wait(&mut cx, half);
        assert!(!visible(&mut cx, true, (7, 1, at)));

        assert!(
            visible(&mut cx, false, (7, 1, at)),
            "unfocused draws it steadily"
        );
        assert_eq!(
            timer(&mut cx),
            (false, false),
            "turning blink off cancels the timer"
        );

        assert!(visible(&mut cx, true, (7, 1, at)));
        assert_eq!(timer(&mut cx), (true, true));
        wait(&mut cx, interval);
        wait(&mut cx, interval);
        assert!(
            !timer(&mut cx).0,
            "a terminal that stops painting stops its timer"
        );
        let db = Arc::downgrade(&core.db);
        drop(interaction);
        drop(cx);
        drop(core);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while db.strong_count() != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "terminal teardown still holds the SQLite pool"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn wheel_pointer_uses_displayed_pane_geometry_through_encoding() {
        let pane_bounds = Bounds::new(point(px(120.), px(80.)), gpui::size(px(200.), px(160.)));
        let geometry = TerminalGeometry {
            pane_bounds,
            grid: DeviceGrid::new(pane_bounds.origin, 10, 20, 20, 8, 1.),
        };
        let header = viewport_cell(geometry, point(px(195.), px(85.)));
        let content = viewport_cell(geometry, point(px(195.), px(165.)));
        assert_eq!(header, (7, 0));
        assert_eq!(content, (7, 4));
        let mode = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(
            encode_scroll(mode, 1, false, content.0, content.1),
            Some(b"\x1b[<64;8;5M".to_vec())
        );
        assert_eq!(
            encode_scroll(mode, 1, false, header.0, header.1),
            Some(b"\x1b[<64;8;1M".to_vec())
        );

        let changed = TerminalGeometry {
            grid: DeviceGrid::new(pane_bounds.origin, 15, 25, 13, 6, 1.),
            ..geometry
        };
        assert_eq!(viewport_cell(changed, point(px(195.), px(165.))), (5, 3));
        assert_eq!(viewport_cell(changed, point(px(119.), px(79.))), (0, 0));
        assert_eq!(viewport_cell(changed, point(px(500.), px(500.))), (12, 5));
    }

    #[test]
    fn narrow_symbols_use_text_presentation_unless_emoji_is_requested() {
        assert!(wants_text_presentation('\u{23fa}', false, None));
        assert!(wants_text_presentation(
            '\u{23f8}',
            false,
            Some(&['\u{fe0e}'])
        ));
        assert!(!wants_text_presentation(
            '\u{23fa}',
            false,
            Some(&['\u{fe0f}'])
        ));
        assert!(!wants_text_presentation('\u{1f680}', true, None));
        assert!(!wants_text_presentation('a', false, None));
    }

    #[test]
    fn ordinary_text_uses_base_or_symbol_font_and_only_bundled_icons_use_icon_font() {
        // Use distinct Font values so base vs symbol vs icon routing is
        // verified on every platform regardless of TERMINAL_SYMBOL_FALLBACKS.
        let base = gpui::font("Base Mono");
        let symbol = gpui::font("Symbol Mono");
        let icon = gpui::font("Icon Mono");
        let routed = |c: char, wide, zerowidth| {
            cell_font_for(c, wide, zerowidth, &base, &symbol, Some(&icon))
        };

        // Ordinary wide scripts, punctuation, emoji, and ASCII stay on base_font
        // so all scripts follow the same primary -> user fallback -> platform chain.
        for (ch, wide, zerowidth) in [
            ('中', true, None),
            ('漢', true, None),
            ('𠀀', true, None),
            ('\u{323b0}', true, None),
            ('，', true, None),
            ('。', true, None),
            ('！', true, None),
            ('〇', true, None),
            ('あ', true, None),
            ('ア', true, None),
            ('한', true, None),
            ('가', true, Some(&['\u{302e}'][..])),
            ('Ａ', true, None),
            ('ｚ', true, None),
            ('🚀', true, None),
            ('⚠', false, Some(&['\u{fe0f}'][..])),
            ('中', true, Some(&['\u{fe0f}'][..])),
            ('\u{f07c}', false, Some(&['\u{fe0f}'][..])),
            ('a', false, None),
        ] {
            assert_eq!(routed(ch, wide, zerowidth), &base, "{ch:?} {zerowidth:?}");
        }

        // Narrow non-icon non-ASCII characters — including ones covered by the
        // bundled JetBrains Mono font — route to symbol_font (never icon_font).
        for (ch, zerowidth) in [
            ('ｱ', None),
            ('λ', None),
            ('Ж', None),
            ('→', None),
            ('é', None),
            ('✓', None),
            ('✗', None),
            ('❯', None),
            ('⚠', Some(&['\u{fe0e}'][..])),
            ('\u{23fa}', None),
            ('\u{302a}', None),
            ('\u{f8ff}', None),
            ('\u{f07c}', Some(&['\u{0301}'][..])),
        ] {
            assert_eq!(
                routed(ch, false, zerowidth),
                &symbol,
                "{ch:?} {zerowidth:?}"
            );
        }

        // Only Nerd Font and Powerline icons mapped by the bundled face route
        // to icon_font when a custom primary font is active.
        for (ch, wide, zerowidth) in [
            ('\u{e0b0}', false, None),
            ('\u{f07c}', false, None),
            ('\u{f418}', false, None),
            ('\u{f0001}', false, None),
            ('\u{23fb}', false, None),
            ('\u{2b58}', false, None),
            ('\u{f07c}', false, Some(&['\u{fe0e}'][..])),
        ] {
            assert_eq!(routed(ch, wide, zerowidth), &icon, "{ch:?} {zerowidth:?}");
        }

        // When icon_font is None (bundled primary), even icons stay on symbol_font/base_font.
        assert_eq!(
            cell_font_for('\u{f07c}', false, None, &base, &symbol, None),
            &symbol
        );
        assert_eq!(cell_font_for('中', true, None, &base, &symbol, None), &base);
    }

    #[test]
    fn terminal_fallback_routes_text_and_icons_preserves_grid_and_invalidates_cached_viewport() {
        use std::borrow::Cow;
        use std::sync::Mutex;

        use gpui::{Bounds, Font, FontFallbacks, FontId, FontStyle, FontWeight, TestAppContext};

        struct RecordingFallbackTextSystem {
            fonts: Mutex<Vec<Font>>,
            layouts: Mutex<Vec<(String, Vec<Font>)>>,
        }

        impl RecordingFallbackTextSystem {
            fn new() -> Self {
                Self {
                    fonts: Mutex::new(Vec::new()),
                    layouts: Mutex::new(Vec::new()),
                }
            }

            fn font_for_id(&self, id: FontId) -> Font {
                self.fonts.lock().unwrap()[id.0 - 1].clone()
            }
        }

        impl gpui::PlatformTextSystem for RecordingFallbackTextSystem {
            fn add_fonts(&self, _fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
                Ok(())
            }
            fn all_font_names(&self) -> Vec<String> {
                Vec::new()
            }
            fn font_id(&self, descriptor: &Font) -> anyhow::Result<FontId> {
                let mut fonts = self.fonts.lock().unwrap();
                if let Some(index) = fonts.iter().position(|existing| existing == descriptor) {
                    return Ok(FontId(index + 1));
                }
                fonts.push(descriptor.clone());
                Ok(FontId(fonts.len()))
            }
            fn font_metrics(&self, font_id: FontId) -> gpui::FontMetrics {
                gpui::NoopTextSystem::new().font_metrics(font_id)
            }
            fn typographic_bounds(
                &self,
                font_id: FontId,
                glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<Bounds<f32>> {
                gpui::NoopTextSystem::new().typographic_bounds(font_id, glyph_id)
            }
            fn advance(
                &self,
                font_id: FontId,
                glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<gpui::Size<f32>> {
                // Give proportional fallback families a wider advance if ever
                // mistakenly used as the primary face measuring the grid;
                // changing `fallbacks` on `"Base Mono"` keeps monospace advance.
                let is_proportional_primary = self
                    .fonts
                    .lock()
                    .unwrap()
                    .get(font_id.0.saturating_sub(1))
                    .is_some_and(|font| {
                        font.family.as_ref() == "Songti SC" || font.family.as_ref() == "Kaiti SC"
                    });
                if is_proportional_primary {
                    Ok(gpui::size(1500., 0.))
                } else {
                    gpui::NoopTextSystem::new().advance(font_id, glyph_id)
                }
            }
            fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<gpui::GlyphId> {
                gpui::NoopTextSystem::new().glyph_for_char(font_id, ch)
            }
            fn glyph_raster_bounds(
                &self,
                params: &gpui::RenderGlyphParams,
            ) -> anyhow::Result<Bounds<gpui::DevicePixels>> {
                gpui::NoopTextSystem::new().glyph_raster_bounds(params)
            }
            fn rasterize_glyph(
                &self,
                params: &gpui::RenderGlyphParams,
                raster_bounds: Bounds<gpui::DevicePixels>,
            ) -> anyhow::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
                gpui::NoopTextSystem::new().rasterize_glyph(params, raster_bounds)
            }
            fn layout_line(
                &self,
                text: &str,
                font_size: gpui::Pixels,
                runs: &[gpui::FontRun],
            ) -> gpui::LineLayout {
                let fonts = self.fonts.lock().unwrap();
                let resolved = runs
                    .iter()
                    .map(|run| fonts[run.font_id.0 - 1].clone())
                    .collect();
                self.layouts
                    .lock()
                    .unwrap()
                    .push((text.to_owned(), resolved));
                let mut layout = gpui::NoopTextSystem::new().layout_line(text, font_size, runs);
                layout.runs = runs
                    .iter()
                    .map(|run| gpui::ShapedRun {
                        font_id: run.font_id,
                        glyphs: gpui::ShapedGlyphs::default(),
                    })
                    .collect();
                layout
            }
            fn recommended_rendering_mode(
                &self,
                font_id: FontId,
                font_size: gpui::Pixels,
            ) -> gpui::TextRenderingMode {
                gpui::NoopTextSystem::new().recommended_rendering_mode(font_id, font_size)
            }
        }

        let make_text_font = |fallbacks: &[&str]| {
            let mut families: Vec<String> =
                fallbacks.iter().map(|name| (*name).to_owned()).collect();
            families.push("Platform Fallback".to_owned());
            let mut font = gpui::font("Base Mono");
            font.fallbacks = Some(FontFallbacks::from_fonts(families));
            font
        };
        let make_icon_font = |fallbacks: &[&str]| {
            let mut families = vec![crate::terminal::fonts::BUNDLED_FONT.to_owned()];
            families.extend(fallbacks.iter().map(|name| (*name).to_owned()));
            families.push("Platform Fallback".to_owned());
            let mut font = gpui::font("Base Mono");
            font.fallbacks = Some(FontFallbacks::from_fonts(families));
            font
        };

        struct FallbackStyleHost {
            pane: WheelPane,
            font: Font,
            icon_font: Option<Font>,
            captured: Arc<Mutex<Option<CapturedPrepaint>>>,
        }

        impl Render for FallbackStyleHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: self.font.clone(),
                    icon_font: self.icon_font.clone(),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    copy_on_select: false,
                };
                div()
                    .size_full()
                    .child(div().w(px(480.)).h(px(160.)).child(CaptureTerminal {
                        inner: TerminalElement::new(
                            Arc::clone(&self.pane.terminal),
                            self.pane.interaction.clone(),
                            self.pane.input.clone(),
                            self.pane.focus.clone(),
                            true,
                            true,
                            style,
                        ),
                        out: Arc::clone(&self.captured),
                    }))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let text_system = Arc::new(RecordingFallbackTextSystem::new());
        let mut cx = TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            Arc::clone(&text_system) as Arc<dyn gpui::PlatformTextSystem>,
        );
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| FallbackStyleHost {
            pane: WheelPane {
                terminal: Arc::clone(&pane.terminal),
                interaction: pane.interaction.clone(),
                input: pane.input.clone(),
                focus: pane.focus.clone(),
            },
            font: make_text_font(&[]),
            icon_font: Some(make_icon_font(&[])),
            captured: Arc::clone(&captured),
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(520.), px(200.)));
        let target = window
            .read_with(&visual, |host, cx| host.pane.interaction.read(cx).pane_size)
            .unwrap()
            .expect("TerminalElement::prepaint must record measured pane_size");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let snap = terminal.viewport_snapshot();
            if terminal.size() == (target.cols, target.rows)
                && snap.cols() == target.cols as usize
                && snap.rows() == target.rows as usize
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "terminal resize to {target:?} was not published"
            );
            std::thread::yield_now();
        }
        window
            .update(&mut visual, |host, window, cx| {
                host.pane.focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();

        // Row 0: plain/bold/italic Han + punctuation + kana + Hangul + Cyrillic
        // + Greek + narrow non-icon glyphs covered by the bundled font (✓, ❯) +
        // monochrome symbol + emoji + ASCII; place focused block cursor on italic `字` (col 4).
        let payload = concat!(
            "\x1b[2J\x1b[H",
            "中\x1b[1m文\x1b[22m\x1b[3m字\x1b[23m，あ한Жλ✓❯\u{23fa}🚀a",
            "\x1b[1;5H",
        );
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            snapshot_cell_char(t, 0, 0) == Some('中') && snapshot_cell_char(t, 0, 19) == Some('a')
        });
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();
        let grid_without_fallback = captured.lock().unwrap().clone().unwrap().grid;

        // Enable ordered fallbacks [Songti SC, Kaiti SC] and capture both the layout runs and the grid.
        window
            .update(&mut visual, |host, _, cx| {
                host.font = make_text_font(&["Songti SC", "Kaiti SC"]);
                host.icon_font = Some(make_icon_font(&["Songti SC", "Kaiti SC"]));
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        let snap_with_fallback = captured.lock().unwrap().clone().unwrap();
        assert_eq!(
            snap_with_fallback.grid, grid_without_fallback,
            "selecting proportional fallbacks must not alter terminal grid metrics"
        );

        let fallback_list = |font: &Font| -> Vec<String> {
            font.fallbacks
                .as_ref()
                .map(|fb| fb.fallback_list().to_vec())
                .unwrap_or_default()
        };
        let uses_text_fallback = |font: &Font| {
            let list = fallback_list(font);
            font.family.as_ref() == "Base Mono"
                && list.len() >= 2
                && list[0] == "Songti SC"
                && list[1] == "Kaiti SC"
                && !list
                    .iter()
                    .any(|name| name == crate::terminal::fonts::BUNDLED_FONT)
        };
        let cell_font_at = |snap: &CapturedPrepaint, col: usize| -> Font {
            let cell = snap
                .non_ascii_cells
                .iter()
                .find(|cell| cell.row == 0 && cell.col == col)
                .unwrap_or_else(|| panic!("expected non-ASCII cell at col {col}"));
            text_system.font_for_id(cell.layout.runs[0].font_id)
        };

        // Focused block cursor on italic `字` (col 4) uses the exact same text
        // fallback chain and italic style as the cell underneath.
        let cursor_cell = snap_with_fallback
            .cursor_text
            .as_ref()
            .expect("focused block cursor over italic cell must isolate cursor_text");
        assert_eq!((cursor_cell.row, cursor_cell.col), (0, 4));
        let cursor_font = text_system.font_for_id(cursor_cell.layout.runs[0].font_id);
        assert!(
            uses_text_fallback(&cursor_font) && cursor_font.style == FontStyle::Italic,
            "{cursor_font:?}"
        );

        // Every ordinary script and narrow non-icon cell uses the unified text
        // fallback chain (never icon_font / BUNDLED_FONT), preserving bold/italic.
        for (col, label) in [
            (0, "中"),
            (2, "文"),
            (4, "字"),
            (6, "，"),
            (8, "あ"),
            (10, "한"),
            (12, "Ж"),
            (13, "λ"),
            (14, "✓"),
            (15, "❯"),
            (16, "\u{23fa}"),
            (17, "🚀"),
        ] {
            let font = cell_font_at(&snap_with_fallback, col);
            assert!(
                uses_text_fallback(&font),
                "{label:?} at col {col} must use unified text fallback without bundled font: {font:?}"
            );
        }
        assert_eq!(
            cell_font_at(&snap_with_fallback, 2).weight,
            FontWeight::BOLD
        );
        assert_eq!(
            cell_font_at(&snap_with_fallback, 4).style,
            FontStyle::Italic
        );
        let ascii_span = snap_with_fallback
            .ascii_spans
            .iter()
            .find(|span| span.row == 0 && span.col == 19)
            .expect("expected ASCII span at col 19");
        assert_eq!(ascii_span.text, "a");
        assert!(uses_text_fallback(&ascii_span.runs[0].font));

        // On non-Windows hosts, verify bundled Nerd Font / Powerline icons and
        // a focused block cursor over an italic icon route through `icon_font`.
        // (Windows custom-primary icon probing writes to the process-wide
        // DirectWrite decision cache and is covered against real DirectWrite in
        // `terminal::fonts::windows_fallback_tests`.)
        #[cfg(not(windows))]
        {
            let icon_payload =
                "\x1b[2J\x1b[H\u{e615}\x1b[3m\u{f07c}\x1b[23m\u{f418}\u{f0001}\x1b[1;2H";
            emit_output(&runtime, &terminal, icon_payload.as_bytes(), |t| {
                snapshot_cell_char(t, 0, 0) == Some('\u{e615}')
                    && snapshot_cell_char(t, 0, 1) == Some('\u{f07c}')
                    && snapshot_cell_char(t, 0, 2) == Some('\u{f418}')
                    && snapshot_cell_char(t, 0, 3) == Some('\u{f0001}')
            });
            window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            let snap_icons = captured.lock().unwrap().clone().unwrap();
            let uses_icon_fallback = |font: &Font| {
                let list = fallback_list(font);
                font.family.as_ref() == "Base Mono"
                    && list
                        .first()
                        .is_some_and(|f| f == crate::terminal::fonts::BUNDLED_FONT)
                    && list.get(1).is_some_and(|f| f == "Songti SC")
                    && list.get(2).is_some_and(|f| f == "Kaiti SC")
            };
            for (col, label) in [
                (0, "\u{e615}"),
                (1, "\u{f07c}"),
                (2, "\u{f418}"),
                (3, "\u{f0001}"),
            ] {
                let font = cell_font_at(&snap_icons, col);
                assert!(
                    uses_icon_fallback(&font),
                    "icon {label:?} at col {col} must route through icon_font: {font:?}"
                );
            }
            let icon_cursor = snap_icons
                .cursor_text
                .as_ref()
                .expect("focused block cursor over italic icon must isolate cursor_text");
            assert_eq!((icon_cursor.row, icon_cursor.col), (0, 1));
            let icon_cursor_font = text_system.font_for_id(icon_cursor.layout.runs[0].font_id);
            assert!(
                uses_icon_fallback(&icon_cursor_font)
                    && icon_cursor_font.style == FontStyle::Italic,
                "{icon_cursor_font:?}"
            );
        }

        // TerminalViewportElement::cached() must re-render whenever either
        // TerminalStyle.font or TerminalStyle.icon_font changes.
        struct CachedViewportHost {
            pane: WheelPane,
            font: Font,
            icon_font: Option<Font>,
        }
        impl Render for CachedViewportHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: self.font.clone(),
                    icon_font: self.icon_font.clone(),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    copy_on_select: false,
                };
                div().w(px(300.)).h(px(120.)).child(
                    TerminalElement::new(
                        Arc::clone(&self.pane.terminal),
                        self.pane.interaction.clone(),
                        self.pane.input.clone(),
                        self.pane.focus.clone(),
                        true,
                        false,
                        style,
                    )
                    .cached(),
                )
            }
        }

        // Selecting a color emoji fallback anywhere in an ordered list (such as
        // [Songti SC, Segoe UI Emoji, Kaiti SC]) must keep 1-cell U+23FA (⏺)
        // monochrome by omitting the color face from the text-presentation path,
        // while ⏺ + U+FE0F retains the color face in order on the base path,
        // and the focused block cursor stays consistent with ⏺.
        window
            .update(&mut visual, |host, _, cx| {
                host.font = make_text_font(&["Songti SC", "Segoe UI Emoji", "Kaiti SC"]);
                host.icon_font = Some(make_icon_font(&["Songti SC", "Segoe UI Emoji", "Kaiti SC"]));
                cx.notify();
            })
            .unwrap();
        emit_output(
            &runtime,
            &terminal,
            "\x1b[2J\x1b[H\u{23fa}\u{23fa}\u{fe0f}\x1b[1;1H".as_bytes(),
            |t| {
                snapshot_cell_char(t, 0, 0) == Some('\u{23fa}')
                    && snapshot_cell_char(t, 0, 1) == Some('\u{23fa}')
            },
        );
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();
        let snap_symbol_vs_emoji = captured.lock().unwrap().clone().unwrap();
        let mono_cell_font = cell_font_at(&snap_symbol_vs_emoji, 0);
        let mono_fb = fallback_list(&mono_cell_font);
        assert!(
            !mono_fb.iter().any(|name| name == "Segoe UI Emoji"),
            "1-cell U+23FA must exclude color emoji fallback: {mono_fb:?}"
        );
        assert_eq!(
            &mono_fb[..3],
            ["Songti SC", "Kaiti SC", "Platform Fallback"],
            "1-cell U+23FA must preserve surrounding user and platform fallbacks: {mono_fb:?}"
        );
        #[cfg(windows)]
        assert!(
            mono_fb.iter().any(|name| name == "Segoe UI Symbol"),
            "1-cell U+23FA must include Segoe UI Symbol on Windows: {mono_fb:?}"
        );
        let mono_cursor = snap_symbol_vs_emoji
            .cursor_text
            .as_ref()
            .expect("focused block cursor over 1-cell U+23FA must isolate cursor_text");
        assert_eq!((mono_cursor.row, mono_cursor.col), (0, 0));
        assert_eq!(
            text_system.font_for_id(mono_cursor.layout.runs[0].font_id),
            mono_cell_font
        );
        let vs16_cell_font = cell_font_at(&snap_symbol_vs_emoji, 1);
        let vs16_fb = fallback_list(&vs16_cell_font);
        assert_eq!(
            &vs16_fb[..3],
            ["Songti SC", "Segoe UI Emoji", "Kaiti SC"],
            "U+23FA + U+FE0F must retain color emoji fallback in order: {vs16_fb:?}"
        );

        // Reset terminal content to ordinary text so cached viewport repaints
        // never touch the process-wide Windows DirectWrite fallback cache.
        emit_output(&runtime, &terminal, b"\x1b[2J\x1b[Hhello", |t| {
            snapshot_cell_char(t, 0, 0) == Some('h')
        });

        let counts = crate::render_counts::RenderCounts::default();
        cx.update(|cx| cx.set_global(counts.clone()));
        let cached_window = cx.add_window(|_, _| CachedViewportHost {
            pane,
            font: make_text_font(&[]),
            icon_font: None,
        });
        let mut cached_visual = VisualTestContext::from_window(cached_window.into(), &cx);
        cached_visual.simulate_resize(gpui::size(px(320.), px(140.)));
        cached_visual.run_until_parked();
        let key = format!("terminal:{}", terminal.session_id());
        let render_count = || counts.0.borrow().get(&key).copied().unwrap_or(0);
        let initial = render_count();
        assert!(initial >= 1);

        // Unchanged notify should reuse the cached TerminalViewport.
        cached_window
            .update(&mut cached_visual, |_, _, cx| cx.notify())
            .unwrap();
        cached_visual.run_until_parked();
        assert_eq!(render_count(), initial);

        // Adding, swapping order of the same entries, changing icon_font, and clearing
        // must each invalidate TerminalViewportElement::cached() with no new PTY output.
        for (next_font, next_icon) in [
            (
                make_text_font(&["Songti SC", "Kaiti SC"]),
                Some(make_icon_font(&["Songti SC", "Kaiti SC"])),
            ),
            (
                make_text_font(&["Kaiti SC", "Songti SC"]),
                Some(make_icon_font(&["Kaiti SC", "Songti SC"])),
            ),
            (make_text_font(&["Kaiti SC", "Songti SC"]), None),
            (make_text_font(&[]), None),
        ] {
            let before = render_count();
            cached_window
                .update(&mut cached_visual, |host, _, cx| {
                    host.font = next_font;
                    host.icon_font = next_icon;
                    cx.notify();
                })
                .unwrap();
            cached_visual.run_until_parked();
            assert!(
                render_count() > before,
                "changing or reordering TerminalStyle.font or icon_font must invalidate the cached TerminalViewport"
            );
        }
    }

    #[test]
    fn a_tab_cell_left_behind_a_redraw_never_shapes_a_tab() {
        // libghostty-vt moves the cursor on HT without storing `'\t'` in
        // column 2, while preserving any existing styled space or space +
        // combining mark at column 2 when redraw fills columns 3-7.
        // Grid-column decorations now underline styled spaces without shaping
        // a dummy space glyph.
        for (bytes, expected_painted, expect_colored_underline) in [
            (&b"ab\t\rab\x1b[Ccdefg"[..], None, false),
            (
                b"ab\x1b[4;58;5;1m \x1b[0m\r\x1b[2C\t\r\x1b[3Ccdefg",
                None,
                true,
            ),
            (b"ab\t\rab\x1b[C\xcc\x81cdefg", None, false),
            (
                b"ab \r\x1b[2C\t\r\x1b[3C\xcc\x81cdefg",
                Some(" \u{301}"),
                false,
            ),
        ] {
            let term = runner_terminal::replay::replay_bytes(20, 2, bytes);
            let screen = term.screen();
            let at = |col| screen.cell(GridPoint::new(Line(0), Column(col))).unwrap();
            assert_eq!(at(2).c(), ' ');
            if expect_colored_underline {
                assert!(at(2).flags().contains(Flags::UNDERLINE));
                assert_eq!(
                    at(2).underline_color(),
                    Some(runner_terminal::palette::Color::Indexed(1))
                );
            }
            let mut pending_underlines: Vec<PendingDecorationRun<bool>> = Vec::new();
            let texts = (0..8)
                .map(|col| {
                    let cell = at(col);
                    if cell.flags().contains(Flags::HIDDEN) {
                        return None;
                    }
                    if cell.flags().intersects(Flags::ALL_UNDERLINES) {
                        push_pending_decoration_cell(
                            &mut pending_underlines,
                            0,
                            col,
                            1,
                            0,
                            true,
                            DecorationMetricSource::Base,
                        );
                    }
                    cell_text(cell.c(), cell.zerowidth())
                })
                .collect::<Vec<_>>();
            let underline_runs = coalesce_resolved_decorations(pending_underlines, |_| 14);
            assert_eq!(texts[2].as_deref(), expected_painted);
            assert_eq!(
                underline_runs
                    .iter()
                    .any(|run| run.col_start == 2 && run.col_end == 3),
                expect_colored_underline
            );
            let letters = [0, 1, 3, 4, 5, 6, 7]
                .map(|col| texts[col].as_deref().unwrap())
                .concat();
            assert_eq!(letters, "abcdefg");
            assert!(texts.iter().flatten().all(|text| !text.contains('\t')));
        }
        // Keep the defensive literal-tab sanitizer in `cell_text` covered directly.
        assert_eq!(cell_text('\t', None), None);
        assert_eq!(
            cell_text('\t', Some(&['\u{301}'])).as_deref(),
            Some(" \u{301}")
        );
    }

    #[test]
    fn hovered_link_paints_interior_spaces_without_painting_padding() {
        let term = runner_terminal::replay::replay_bytes(30, 2, b"  docs/my plan.md  ");
        let screen = term.screen();
        let link_cols = 2..17;
        let mut pending_underlines: Vec<PendingDecorationRun<bool>> = Vec::new();
        let texts = (0..19)
            .map(|col| {
                let cell = screen.cell(GridPoint::new(Line(0), Column(col))).unwrap();
                if cell.flags().contains(Flags::HIDDEN) {
                    return None;
                }
                if link_cols.contains(&col) {
                    let source = if col == 9 {
                        DecorationMetricSource::Base
                    } else {
                        DecorationMetricSource::AsciiSpan(usize::from(col > 9))
                    };
                    push_pending_decoration_cell(
                        &mut pending_underlines,
                        0,
                        col,
                        1,
                        0,
                        true,
                        source,
                    );
                }
                cell_text(cell.c(), cell.zerowidth())
            })
            .collect::<Vec<_>>();
        let underline_runs = coalesce_resolved_decorations(pending_underlines, |_| 14);
        // Padding outside the hovered link stays unshaped and un-underlined.
        assert_eq!(texts[0], None);
        assert_eq!(texts[1], None);
        assert_eq!(texts[17], None);
        assert_eq!(texts[18], None);
        // The interior space inside the hovered link is NOT shaped as a dummy
        // space glyph, while grid-column underline coalescing keeps one
        // unbroken underline run across columns 2..17 when metrics match.
        assert_eq!(texts[9], None);
        assert_eq!(
            underline_runs,
            vec![DecorationRun {
                row: 0,
                col_start: 2,
                col_end: 17,
                x_offset_dp: 0,
                y_dp: 14,
                style: true,
            }]
        );
        let linked: String = texts[2..17].iter().flatten().cloned().collect();
        assert_eq!(linked, "docs/myplan.md");
    }

    #[test]
    fn text_presentation_font_adds_the_platform_symbol_fallbacks() {
        let mut base = gpui::font("JetBrainsMono Nerd Font Mono");
        base.fallbacks = Some(gpui::FontFallbacks::from_fonts(vec![
            "Microsoft YaHei".to_owned(),
            "Segoe UI".to_owned(),
        ]));
        let font = text_presentation_font(&base);
        #[cfg(windows)]
        {
            assert_eq!(font.family, base.family);
            assert_eq!(
                font.fallbacks.unwrap().fallback_list(),
                ["Microsoft YaHei", "Segoe UI", "Segoe UI Symbol"]
            );
        }
        #[cfg(not(windows))]
        assert_eq!(font, base);
    }

    #[test]
    fn text_presentation_font_strips_color_emoji_fallbacks_for_monochrome_symbols() {
        // Strip color-emoji entries at first, middle, and last positions (including
        // multiple emoji faces mixed with ordinary fallbacks) while preserving order.
        for emoji_family in ["Segoe UI Emoji", "Apple Color Emoji", "Noto Color Emoji"] {
            for fallbacks in [
                vec![emoji_family, "Songti SC", "Microsoft YaHei", "Segoe UI"],
                vec!["Songti SC", emoji_family, "Microsoft YaHei", "Segoe UI"],
                vec!["Songti SC", "Microsoft YaHei", "Segoe UI", emoji_family],
            ] {
                let mut base = gpui::font("JetBrainsMono Nerd Font Mono");
                base.fallbacks = Some(gpui::FontFallbacks::from_fonts(
                    fallbacks.iter().map(|s| (*s).to_owned()).collect(),
                ));
                let symbol = text_presentation_font(&base);
                let symbol_fb = symbol
                    .fallbacks
                    .as_ref()
                    .map(|fb| fb.fallback_list().to_vec())
                    .unwrap_or_default();
                assert!(
                    !symbol_fb.iter().any(|name| name == emoji_family),
                    "color emoji {emoji_family} must stay out of text_presentation_font: {symbol_fb:?}"
                );
                assert_eq!(symbol_fb[0], "Songti SC");
                assert_eq!(symbol_fb[1], "Microsoft YaHei");
                assert_eq!(symbol_fb[2], "Segoe UI");
                #[cfg(windows)]
                assert_eq!(symbol_fb[3], "Segoe UI Symbol");

                // 1-cell ⏺ gets monochrome symbol_font; ⏺ + FE0F and wide 🚀 keep base_font.
                assert_eq!(
                    cell_font_for('\u{23fa}', false, None, &base, &symbol, None),
                    &symbol
                );
                assert_eq!(
                    cell_font_for('\u{23fa}', false, Some(&['\u{fe0f}']), &base, &symbol, None),
                    &base
                );
                assert_eq!(cell_font_for('🚀', true, None, &base, &symbol, None), &base);
            }
        }

        // Ordinary multi-entry fallback order stays ahead of platform and symbol fallbacks.
        let mut ordinary = gpui::font("Consolas");
        ordinary.fallbacks = Some(gpui::FontFallbacks::from_fonts(vec![
            "SimSun".to_owned(),
            "Kaiti SC".to_owned(),
            "Microsoft YaHei".to_owned(),
            "Segoe UI".to_owned(),
        ]));
        let symbol = text_presentation_font(&ordinary);
        let symbol_fb = symbol.fallbacks.unwrap();
        assert_eq!(symbol_fb.fallback_list()[0], "SimSun");
        assert_eq!(symbol_fb.fallback_list()[1], "Kaiti SC");
        assert_eq!(symbol_fb.fallback_list()[2], "Microsoft YaHei");
        #[cfg(windows)]
        assert_eq!(
            symbol_fb.fallback_list().last().map(String::as_str),
            Some("Segoe UI Symbol")
        );
    }

    #[test]
    fn only_windows_shift_wheel_uses_horizontal_lines_when_vertical_is_zero() {
        assert_eq!(wheel_line_delta(point(3., 0.), true, true), 3.);
        assert_eq!(wheel_line_delta(point(-0.5, 0.), true, true), -0.5);
        assert_eq!(wheel_line_delta(point(3., -1.), true, true), -1.);
        assert_eq!(wheel_line_delta(point(3., 0.), false, true), 0.);
        assert_eq!(wheel_line_delta(point(3., 0.), true, false), 0.);
    }

    #[test]
    fn fractional_wheel_deltas_emit_only_accumulated_whole_lines() {
        let mut accumulator = 0.;
        assert_eq!(accumulate_scroll(&mut accumulator, 0.6), 0);
        assert_eq!(accumulate_scroll(&mut accumulator, 0.6), 1);
        assert!((accumulator - 0.2).abs() < 0.001);
        assert_eq!(accumulate_scroll(&mut accumulator, -0.6), 0);
        assert_eq!(accumulate_scroll(&mut accumulator, -0.6), -1);
    }

    #[test]
    fn terminal_links_use_control_on_windows_and_preserve_macos_modifiers() {
        assert!(!link_modifier(gpui::Modifiers::default()));
        assert!(!link_modifier(gpui::Modifiers {
            alt: true,
            ..Default::default()
        }));
        assert_eq!(
            link_modifier(gpui::Modifiers {
                platform: true,
                ..Default::default()
            }),
            cfg!(target_os = "macos"),
        );
        assert!(link_modifier(gpui::Modifiers {
            control: true,
            ..Default::default()
        }));
    }

    #[test]
    fn pixel_hit_testing_uses_half_cells_and_exact_edges() {
        let grid = DeviceGrid::new(point(px(0.), px(0.)), 10, 20, 10, 4, 1.);
        let at = |x| {
            let (col, _, side) = grid.cell_and_side(point(px(x), px(5.)));
            (col, side)
        };
        assert_eq!(at(0.), (0, Side::Left));
        assert_eq!(at(4.999), (0, Side::Left));
        assert_eq!(at(5.), (0, Side::Left));
        assert_eq!(at(5.001), (0, Side::Right));
        assert_eq!(at(20.), (2, Side::Left));
    }

    #[test]
    fn wide_cell_hit_testing_keeps_primary_and_spacer_cell_boundaries() {
        let grid = DeviceGrid::new(point(px(0.), px(0.)), 10, 20, 10, 4, 1.);
        let at = |x| {
            let (col, _, side) = grid.cell_and_side(point(px(x), px(5.)));
            (col, side)
        };
        assert_eq!(at(30.), (3, Side::Left));
        assert_eq!(at(35.), (3, Side::Left));
        assert_eq!(at(35.001), (3, Side::Right));
        assert_eq!(at(40.), (4, Side::Left));
        assert_eq!(at(45.), (4, Side::Left));
        assert_eq!(at(45.001), (4, Side::Right));
    }

    #[test]
    fn viewport_rows_include_the_scrollback_offset() {
        assert_eq!(
            point_for_viewport(7, 0, 4),
            GridPoint::new(Line(-7), Column(4))
        );
        assert_eq!(
            point_for_viewport(7, 6, 4),
            GridPoint::new(Line(-1), Column(4))
        );
    }

    #[test]
    fn drag_distance_controls_autoscroll_direction_and_speed() {
        let bounds = Bounds::new(point(px(10.), px(20.)), gpui::size(px(100.), px(80.)));
        assert_eq!(autoscroll_amount(bounds, point(px(20.), px(40.))), 0);
        assert_eq!(autoscroll_amount(bounds, point(px(20.), px(19.))), 1);
        assert_eq!(autoscroll_amount(bounds, point(px(20.), px(110.))), -4);
        assert_eq!(autoscroll_amount(bounds, point(px(20.), px(220.))), -15);
        assert_eq!(autoscroll_amount(bounds, point(px(20.), px(500.))), -15);
    }

    #[test]
    fn focused_terminal_element_routes_input_through_terminal_input_handler() {
        use gpui::EntityInputHandler as _;

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let right_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let session_id = left_terminal.session_id().to_owned();
        let mut cx = TestAppContext::single();
        let left = wheel_pane(&mut cx, &left_terminal);
        let right = wheel_pane(&mut cx, &right_terminal);
        let focus = left.focus.clone();
        let input = left.input.clone();
        let window = cx.add_window(|_, _| WheelHost {
            left,
            right,
            left_interactive: true,
            right_interactive: true,
            right_scrollable: true,
            font_size: 14.,
            gap: 20.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            copy_on_select: false,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(300.)));
        visual.update(|window, cx| focus.focus(window, cx));
        visual.refresh().unwrap();

        // Typing reaches TerminalElement's registered TerminalInputHandler, while IME composition still works.
        visual.simulate_input("k");
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                assert!(!input.apple_press_and_hold_enabled());
                input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                assert_eq!(input.marked_text_range(window, cx), Some(0..2));
                input.unmark_text(window, cx);
                assert_eq!(input.marked_text_range(window, cx), None);
            });
        });

        runtime.wait_for_writes(2);
        let writes = runtime.writes.lock().unwrap();
        assert_eq!(writes[0], (session_id.clone(), b"k".to_vec()));
        assert_eq!(writes[1], (session_id, b"ni".to_vec()));
    }

    #[test]
    fn async_offscreen_link_hover_shows_tooltip_without_unrelated_redraws() {
        use super::LINK_TOOLTIP_DELAY;
        use runner_terminal::terminal::{FileLinkContext, LinkTarget};

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let right_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let mut cx = TestAppContext::single();
        let store_dir = temp.path().join("store");
        std::fs::create_dir_all(&store_dir).unwrap();
        crate::app_store::test_lifecycle_store(&mut cx, &store_dir);
        let left = wheel_pane(&mut cx, &left_terminal);
        let right = wheel_pane(&mut cx, &right_terminal);
        let left_interaction = left.interaction.clone();
        let window = cx.add_window(|_, _| WheelHost {
            left,
            right,
            left_interactive: true,
            right_interactive: true,
            right_scrollable: true,
            font_size: 14.,
            gap: 20.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            copy_on_select: false,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(300.)));
        visual.refresh().unwrap();

        let (cols, rows) = left_terminal.size();
        let long_url = format!(
            "https://example.org/{}",
            "a".repeat(usize::from(cols) * (usize::from(rows) + 6))
        );
        emit_output(
            &runtime,
            &left_terminal,
            format!("\x1b[?25l{long_url}").as_bytes(),
            |terminal| terminal.scroll_state().history_lines > 0,
        );
        visual.refresh().unwrap();

        let snap = left_terminal.viewport_snapshot();
        assert_eq!(
            left_terminal.try_link_at_published(
                &snap,
                GridPoint::new(Line(1), Column(2)),
                &FileLinkContext::default(),
            ),
            runner_terminal::terminal::LinkLookup::NeedsOffscreen,
            "wrapped URL crossing into scrollback must take the async lookup path"
        );

        let left_bounds = visual.debug_bounds("WHEEL_LEFT").unwrap();
        let cell_width = visual.update(|window, cx| {
            let font = crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx);
            let id = window.text_system().resolve_font(&font);
            window
                .text_system()
                .em_advance(id, px(14.))
                .unwrap_or(px(8.4))
        });
        let row_h = px(super::row_height(
            14.,
            crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
        ));
        let on_wrapped = point(
            left_bounds.left() + px(10.) + cell_width * 2. + px(1.),
            left_bounds.top() + px(10.) + row_h * 1. + px(1.),
        );
        let on_wrapped_adjacent = point(on_wrapped.x + cell_width, on_wrapped.y);

        // Move onto the wrapped link on an unfocused, non-blinking pane.
        visual.simulate_mouse_move(on_wrapped, None, gpui::Modifiers::default());
        visual.run_until_parked();
        let (hovered_target, blink_running, tooltip_before) =
            left_interaction.read_with(&visual, |interaction, _| {
                (
                    interaction.hovered_link().map(|link| link.target.clone()),
                    interaction.blink.running,
                    interaction.cached_link_tooltip(),
                )
            });
        assert_eq!(hovered_target, Some(LinkTarget::Url(long_url.clone())));
        assert!(!blink_running, "idle unfocused pane must not blink cursor");
        assert!(
            tooltip_before.is_none(),
            "tooltip must wait for LINK_TOOLTIP_DELAY"
        );

        // Move one cell along the same URL midway through the delay, then rest.
        let half = LINK_TOOLTIP_DELAY / 2;
        visual.executor().advance_clock(half);
        visual.simulate_mouse_move(on_wrapped_adjacent, None, gpui::Modifiers::default());
        visual.run_until_parked();
        assert_eq!(
            left_interaction.read_with(&visual, |interaction, _| {
                interaction.hovered_link().map(|link| link.target.clone())
            }),
            Some(LinkTarget::Url(long_url))
        );
        assert!(
            left_interaction
                .read_with(&visual, |interaction, _| interaction.cached_link_tooltip())
                .is_none(),
            "tooltip must not appear before the full LINK_TOOLTIP_DELAY"
        );

        // Advance only the remaining delay — no further mouse move, output, or manual refresh.
        visual.executor().advance_clock(LINK_TOOLTIP_DELAY - half);
        visual.run_until_parked();
        let tooltip_after =
            left_interaction.read_with(&visual, |interaction, _| interaction.cached_link_tooltip());
        assert!(
            matches!(
                tooltip_after,
                Some((crate::file_links::FileLinkDecision::Browser, _))
            ),
            "delayed tooltip redraw must still paint after moving along the same link: {tooltip_after:?}"
        );
    }

    #[test]
    fn option_click_and_shift_option_click_complete_during_dec_2026_hold() {
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let right_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let _left_view = left_terminal.view();
        emit_output(
            &runtime,
            &left_terminal,
            b"\x1b[?1000l\x1b[?1006lcopy me please",
            |terminal| !terminal.cell_is_whitespace(GridPoint::new(Line(0), Column(0))),
        );
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let (left, right) = (
            wheel_pane(&mut cx, &left_terminal),
            wheel_pane(&mut cx, &right_terminal),
        );
        let window = cx.add_window(|_, _| WheelHost {
            left,
            right,
            left_interactive: true,
            right_interactive: true,
            right_scrollable: true,
            font_size: 14.,
            gap: 20.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            copy_on_select: false,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(300.)));
        let bounds = visual.debug_bounds("WHEEL_LEFT").unwrap();
        let rows = window
            .read_with(&visual, |host, cx| host.left.interaction.read(cx).pane_size)
            .unwrap()
            .unwrap()
            .rows;
        wait_for_rows(&left_terminal, rows);

        let row = bounds.top() + px(10. + super::row_height(14., 1.4) / 2.);
        let start = point(bounds.left() + px(11.), row);
        let mid = point(bounds.left() + px(40.), row);
        let end = point(bounds.left() + px(85.), row);
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let shift_alt = Modifiers {
            alt: true,
            shift: true,
            ..Modifiers::default()
        };

        // 1. Plain Option-click with no selection during an acknowledged open
        //    DEC 2026 hold moves the cursor immediately while still held.
        emit_output(&runtime, &left_terminal, b"\x1b[?2026h", |terminal| {
            terminal.is_render_held()
        });
        let before_writes = runtime.writes.lock().unwrap().len();
        visual.simulate_mouse_down(start, MouseButton::Left, alt);
        visual.simulate_mouse_up(start, MouseButton::Left, alt);
        visual.run_until_parked();
        assert!(
            left_terminal.is_render_held(),
            "Option-click with no selection must complete while hold is still open"
        );
        runtime.wait_for_writes(before_writes + 1);
        assert!(
            runtime.writes.lock().unwrap()[before_writes]
                .1
                .starts_with(b"\x1b[D"),
            "Option-click must emit left-arrow cursor movement during an open hold"
        );
        emit_output(&runtime, &left_terminal, b"\x1b[?2026l", |terminal| {
            !terminal.is_render_held()
        });

        // 2. Plain Option-click when a multi-character selection already exists
        //    before the hold still moves the cursor immediately while held.
        visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(mid, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(mid, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        let prior = left_terminal.selection_text().expect("prior selection");
        assert!(prior.len() > 1, "{prior:?}");

        emit_output(&runtime, &left_terminal, b"\x1b[?2026h", |terminal| {
            terminal.is_render_held()
        });
        let before_writes = runtime.writes.lock().unwrap().len();
        visual.simulate_mouse_down(start, MouseButton::Left, alt);
        visual.simulate_mouse_up(start, MouseButton::Left, alt);
        visual.run_until_parked();
        assert!(
            left_terminal.is_render_held(),
            "Option-click over prior selection must complete while hold is still open"
        );
        runtime.wait_for_writes(before_writes + 1);
        assert!(
            runtime.writes.lock().unwrap()[before_writes]
                .1
                .starts_with(b"\x1b[D"),
            "Option-click over prior selection must still move cursor during hold"
        );
        emit_output(&runtime, &left_terminal, b"\x1b[?2026l", |terminal| {
            !terminal.is_render_held()
        });
        assert_eq!(left_terminal.selection_text(), None);

        // 3. One-character Shift+Option-click (`"x yz"`, anchor left half of `x`,
        //    open DEC 2026 hold, Shift+Option-click right half of `x`) and
        //    one-character Option-double-click (`click_count: 2` on `x`) both
        //    complete mouse-up immediately while held and resolve their <=1-char
        //    cursor move asynchronously on release without blocking GPUI.
        let cell_width = visual.update(|window, cx| {
            let font = crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx);
            let id = window.text_system().resolve_font(&font);
            f32::from(window.text_system().em_advance(id, px(14.)).unwrap())
        });
        let col0_left = point(bounds.left() + px(10. + cell_width * 0.2), row);
        let col0_right = point(bounds.left() + px(10. + cell_width * 0.8), row);
        emit_output(&runtime, &left_terminal, b"\x1b[2J\x1b[Hx yz", |terminal| {
            terminal.viewport_snapshot().view().row_to_string(Line(0)) == "x yz"
        });

        // 3a. Shift+Option-click selecting exactly `"x"` moves cursor immediately
        //     while the DEC 2026 hold stays open.
        visual.simulate_mouse_down(col0_left, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(col0_left, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        emit_output(&runtime, &left_terminal, b"\x1b[?2026h", |terminal| {
            terminal.is_render_held()
        });
        let before_writes = runtime.writes.lock().unwrap().len();
        visual.simulate_mouse_down(col0_right, MouseButton::Left, shift_alt);
        visual.simulate_mouse_up(col0_right, MouseButton::Left, shift_alt);
        visual.run_until_parked();
        assert!(
            left_terminal.is_render_held(),
            "one-char Shift+Option-click must not release the open hold"
        );
        runtime.wait_for_writes(before_writes + 1);
        assert!(
            runtime.writes.lock().unwrap()[before_writes]
                .1
                .starts_with(b"\x1b[D"),
            "one-char Shift+Option-click must move cursor immediately during hold"
        );
        assert_eq!(left_terminal.selection_text(), None);
        emit_output(&runtime, &left_terminal, b"\x1b[?2026l", |terminal| {
            !terminal.is_render_held()
        });

        // 3b. Option-double-click selecting the one-letter word `"x"` moves cursor
        //     immediately while the DEC 2026 hold stays open.
        emit_output(&runtime, &left_terminal, b"\x1b[?2026h", |terminal| {
            terminal.is_render_held()
        });
        let before_writes = runtime.writes.lock().unwrap().len();
        visual.simulate_event(MouseDownEvent {
            position: col0_left,
            button: MouseButton::Left,
            modifiers: alt,
            click_count: 2,
            first_mouse: false,
        });
        visual.simulate_event(MouseUpEvent {
            position: col0_left,
            button: MouseButton::Left,
            modifiers: alt,
            click_count: 2,
        });
        visual.run_until_parked();
        assert!(
            left_terminal.is_render_held(),
            "one-char Option-double-click must not release the open hold"
        );
        runtime.wait_for_writes(before_writes + 1);
        assert!(
            runtime.writes.lock().unwrap()[before_writes]
                .1
                .starts_with(b"\x1b[D"),
            "one-char Option-double-click must move cursor immediately during hold"
        );
        assert_eq!(left_terminal.selection_text(), None);
        emit_output(&runtime, &left_terminal, b"\x1b[?2026l", |terminal| {
            !terminal.is_render_held()
        });

        // 4. Longer Shift+Option-click extending an active selection during an
        //    open hold (with copy_on_select enabled) skips cursor movement,
        //    keeps the extended selection, copies it synchronously to the
        //    clipboard while the hold stays open, and lets an immediate Paste
        //    use the fresh selection right away.
        emit_output(
            &runtime,
            &left_terminal,
            b"\x1b[2J\x1b[Hcopy me please",
            |terminal| {
                terminal.viewport_snapshot().view().row_to_string(Line(0)) == "copy me please"
            },
        );
        window
            .update(&mut visual, |host, _, cx| {
                host.copy_on_select = true;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        visual.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()))
        });
        visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(mid, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(mid, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        let initial_sel = left_terminal.selection_text().expect("initial selection");

        emit_output(&runtime, &left_terminal, b"\x1b[?2026h", |terminal| {
            terminal.is_render_held()
        });
        let before_writes = runtime.writes.lock().unwrap().len();
        visual.simulate_mouse_down(end, MouseButton::Left, shift_alt);
        visual.simulate_mouse_up(end, MouseButton::Left, shift_alt);
        visual.run_until_parked();
        assert!(
            left_terminal.is_render_held(),
            "Shift+Option-click during hold must complete without releasing the hold"
        );
        assert_eq!(
            runtime.writes.lock().unwrap().len(),
            before_writes,
            "Shift+Option-click extending a selection must not emit cursor movement"
        );
        let extended = left_terminal.selection_text().expect("extended selection");
        assert!(
            extended.len() > initial_sel.len(),
            "expected extended selection ({extended:?}) to outgrow {initial_sel:?}"
        );
        let copied = visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some(extended.as_str()));

        let before_paste_writes = runtime.writes.lock().unwrap().len();
        visual.update(|_, cx| {
            crate::terminal::input::paste_text_from_clipboard(&right_terminal, cx).unwrap();
        });
        assert!(left_terminal.is_render_held());
        runtime.wait_for_writes(before_paste_writes + 1);
        let pasted =
            String::from_utf8_lossy(&runtime.writes.lock().unwrap()[before_paste_writes].1)
                .into_owned();
        assert!(
            pasted.contains(&extended),
            "expected Paste to use fresh copy_on_select text {extended:?}, got {pasted:?}"
        );
        emit_output(&runtime, &left_terminal, b"\x1b[?2026l", |terminal| {
            !terminal.is_render_held()
        });
    }

    fn paint_window<V: Render + 'static>(
        visual: &mut VisualTestContext,
        window: gpui::WindowHandle<V>,
    ) {
        let bounds = window
            .update(visual, |_, win, cx| {
                win.refresh();
                cx.notify();
                win.bounds().size
            })
            .unwrap();
        visual.simulate_window_resize(window.into(), bounds);
    }

    fn wait_for_texture_state(
        visual: &mut VisualTestContext,
        store: &super::super::graphics::TextureStore,
        mut condition: impl FnMut() -> bool,
        msg: &str,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let seq = store.state_seq();
            visual.run_until_parked();
            if condition() {
                return;
            }
            let now = std::time::Instant::now();
            assert!(now < deadline, "{msg}");
            let remaining = deadline.saturating_duration_since(now);
            let _ = store.wait_for_state_change(seq, remaining);
        }
    }

    #[test]
    fn kitty_graphics_three_paint_bands_and_unicode_placeholder_rendering() {
        use super::super::graphics::{
            enable_paint_trace, take_paint_trace, PaintEvent, TerminalTextureCache,
        };
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let _left_view = left_terminal.view();

        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        cx.update(|cx| {
            TerminalTextureCache::attach_mirror(&left_terminal, cx);
            enable_paint_trace(cx);
        });

        struct SinglePaneHost {
            pane: WheelPane,
            interactive: bool,
        }
        impl Render for SinglePaneHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    icon_font: None,
                    copy_on_select: false,
                };
                div().w(px(300.)).h(px(200.)).child(
                    TerminalElement::new(
                        Arc::clone(&self.pane.terminal),
                        self.pane.interaction.clone(),
                        self.pane.input.clone(),
                        self.pane.focus.clone(),
                        self.interactive,
                        true,
                        style,
                    )
                    .scrollable(true),
                )
            }
        }

        let pane = wheel_pane(&mut cx, &left_terminal);
        let single_win = cx.add_window(|_, _| SinglePaneHost {
            pane,
            interactive: true,
        });
        let mut visual = VisualTestContext::from_window(single_win.into(), &cx);
        visual.simulate_resize(gpui::size(px(320.), px(220.)));
        let expected_rows = single_win
            .read_with(&visual, |host, cx| host.pane.interaction.read(cx).pane_size)
            .unwrap()
            .unwrap()
            .rows;
        wait_for_rows(&left_terminal, expected_rows);

        // 1. Virtual placeholder ONLY: verify U+10EEEE draws image in Band 1 without emitting
        //    PaintEvent::Text or tofu glyphs/underlines.
        let cyan = STANDARD.encode([0u8, 255, 255, 255]);
        let placeholder_only = format!(
            "\x1b[2J\x1b[H\
             \x1b_Ga=t,i=5,f=32,s=1,v=1,q=2;{cyan}\x1b\\\
             \x1b_Ga=p,i=5,p=1,U=1,c=2,r=1,q=2\x1b\\\
             \x1b[4;38;5;5;58;5;1m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[0m"
        );
        emit_output(
            &runtime,
            &left_terminal,
            placeholder_only.as_bytes(),
            |terminal| {
                terminal
                    .viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 5)
            },
        );
        paint_window(&mut visual, single_win);

        let placeholder_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            !placeholder_trace.contains(&PaintEvent::Text),
            "U+10EEEE placeholder cells must not paint glyphs or underlines: {placeholder_trace:?}"
        );
        let virtual_images: Vec<_> = placeholder_trace
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    PaintEvent::Image {
                        band: 1,
                        image_id: 5,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(
            virtual_images.len(),
            1,
            "virtual placeholder must paint exactly once in Band 1 without duplicates: {placeholder_trace:?}"
        );

        // 2. Full three-band ordering + explicit theme-matching cell background over Band 0
        //    + fixed, relative, and virtual placements from the single render-state iterator.
        let bg = runner_terminal::palette::RUNNER.background;
        let red = STANDARD.encode([255u8, 0, 0, 255]);
        let green = STANDARD.encode([0u8, 255, 0, 255]);
        let blue = STANDARD.encode([0u8, 0, 255, 255]);
        let yellow = STANDARD.encode([255u8, 255, 0, 255]);
        let scene = format!(
            "\x1b[2J\x1b[H\
             \x1b_Ga=T,i=1,f=32,s=1,v=1,c=2,r=1,z=-2000000000,C=1,q=2;{red}\x1b\\\
             \x1b_Ga=T,i=2,p=1,f=32,s=1,v=1,c=2,r=1,z=-5,C=1,q=2;{green}\x1b\\\
             \x1b_Ga=T,i=3,f=32,s=1,v=1,c=2,r=1,z=1,C=1,q=2;{blue}\x1b\\\
             \x1b_Ga=t,i=4,f=32,s=1,v=1,q=2;{yellow}\x1b\\\
             \x1b_Ga=p,i=4,P=2,Q=1,H=2,V=0,c=2,r=1,z=2,q=2\x1b\\\
             \x1b_Ga=p,i=5,p=1,U=1,c=2,r=1,q=2\x1b\\\
             \x1b[48;2;{};{};{}mAB\x1b[0m\r\n\
             \x1b[38;5;5;58;5;1m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[0m",
            bg.r, bg.g, bg.b
        );
        emit_output(&runtime, &left_terminal, scene.as_bytes(), |terminal| {
            let ids: std::collections::HashSet<u32> = terminal
                .viewport_snapshot()
                .image_placements()
                .iter()
                .map(|p| p.image_id)
                .collect();
            ids.len() == 5
        });
        // Add a selection over "AB" so Selections also appear in the paint trace.
        left_terminal.start_selection(
            runner_terminal::SelectionKind::Simple,
            GridPoint::new(Line(0), Column(0)),
            Side::Left,
        );
        left_terminal.update_selection(GridPoint::new(Line(0), Column(1)), Side::Right);

        paint_window(&mut visual, single_win);
        let trace = visual.update(|_, cx| take_paint_trace(cx));
        let pos = |pred: &dyn Fn(&PaintEvent) -> bool| -> usize {
            trace
                .iter()
                .position(pred)
                .unwrap_or_else(|| panic!("missing expected paint event in {trace:?}"))
        };
        let p_pane = pos(&|e| *e == PaintEvent::PaneBackground);
        let p_img1 = pos(&|e| {
            matches!(
                e,
                PaintEvent::Image {
                    band: 0,
                    image_id: 1,
                    ..
                }
            )
        });
        let p_bg = pos(&|e| *e == PaintEvent::CellBackgrounds);
        let p_sel = pos(&|e| *e == PaintEvent::Selections);
        let p_img2 = pos(&|e| {
            matches!(
                e,
                PaintEvent::Image {
                    band: 1,
                    image_id: 2,
                    ..
                }
            )
        });
        let p_img5 = pos(&|e| {
            matches!(
                e,
                PaintEvent::Image {
                    band: 1,
                    image_id: 5,
                    ..
                }
            )
        });
        let p_text = pos(&|e| *e == PaintEvent::Text);
        let p_img3 = pos(&|e| {
            matches!(
                e,
                PaintEvent::Image {
                    band: 2,
                    image_id: 3,
                    ..
                }
            )
        });
        let p_img4 = pos(&|e| {
            matches!(
                e,
                PaintEvent::Image {
                    band: 2,
                    image_id: 4,
                    ..
                }
            )
        });
        let p_cursor = pos(&|e| *e == PaintEvent::CursorOrIme);

        assert!(
            p_pane < p_img1,
            "Band 0 must paint after PaneBackground: {trace:?}"
        );
        assert!(
            p_img1 < p_bg,
            "explicit CellBackgrounds must occlude Band 0: {trace:?}"
        );
        assert!(
            p_bg < p_sel,
            "Selections must paint after CellBackgrounds: {trace:?}"
        );
        assert!(
            p_sel < p_img2 && p_sel < p_img5,
            "Band 1 must paint after Selections: {trace:?}"
        );
        assert!(
            p_img2 < p_text && p_img5 < p_text,
            "Text must paint after Band 1: {trace:?}"
        );
        assert!(
            p_text < p_img3 && p_text < p_img4,
            "Band 2 must paint after Text: {trace:?}"
        );
        assert!(
            p_img3 < p_cursor && p_img4 < p_cursor,
            "Cursor/IME must paint on top of Band 2: {trace:?}"
        );

        let image_events: Vec<u32> = trace
            .iter()
            .filter_map(|e| match e {
                PaintEvent::Image { image_id, .. } => Some(*image_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            image_events.len(),
            5,
            "fixed, relative, and virtual placements must paint without duplicates: {image_events:?}"
        );

        // 3. Overlapping placements of different kinds (Fixed p=9, Relative p=2, Virtual p=5)
        //    sharing the same (z, image_id) must paint strictly in (z, image_id, placement_id) order.
        let magenta = STANDARD.encode([255u8, 0, 255, 255]);
        let anchor_px = STANDARD.encode([10u8, 10, 10, 255]);
        let order_scene = format!(
            "\x1b[2J\x1b[H\
             \x1b_Ga=T,i=7,p=1,f=32,s=1,v=1,c=2,r=1,z=-10,C=1,q=2;{anchor_px}\x1b\\\
             \x1b_Ga=t,i=6,f=32,s=1,v=1,q=2;{magenta}\x1b\\\
             \x1b_Ga=p,i=6,p=9,c=2,r=1,z=-1,C=1,q=2\x1b\\\
             \x1b_Ga=p,i=6,p=2,P=7,Q=1,H=0,V=0,c=2,r=1,z=-1,q=2\x1b\\\
             \x1b_Ga=p,i=6,p=5,U=1,c=2,r=1,q=2\x1b\\\
             \x1b[38;5;6;58;5;5m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[0m"
        );
        emit_output(
            &runtime,
            &left_terminal,
            order_scene.as_bytes(),
            |terminal| {
                let snap = terminal.viewport_snapshot();
                let mut seen = std::collections::HashSet::new();
                for p in snap.image_placements() {
                    if p.image_id == 6 {
                        seen.insert(p.placement_id);
                    }
                }
                seen.len() == 3
            },
        );
        // Verify all three placements of image 6 actually share the same z (band 1) with distinct kinds.
        let snap6 = left_terminal.viewport_snapshot();
        let img6_placements: Vec<_> = snap6
            .image_placements()
            .iter()
            .filter(|p| p.image_id == 6)
            .collect();
        assert_eq!(img6_placements.len(), 3);
        let shared_z = img6_placements[0].z;
        assert!(
            img6_placements.iter().all(|p| p.z == shared_z),
            "expected Fixed, Relative, and Virtual placements of image 6 to share z={shared_z}: {img6_placements:?}"
        );

        paint_window(&mut visual, single_win);
        let order_trace = visual.update(|_, cx| take_paint_trace(cx));
        let painted_img6_ids: Vec<u32> = order_trace
            .iter()
            .filter_map(|e| match e {
                PaintEvent::Image {
                    image_id: 6,
                    placement_id,
                    ..
                } => Some(*placement_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            painted_img6_ids,
            vec![2, 5, 9],
            "placements with equal (z, image_id) must sort by placement_id regardless of kind: {order_trace:?}"
        );

        // 4. Retained ViewportSnapshot must paint using its own snapshot.session_cell_size()
        //    even after the mirror's mutable cell_size() changes.
        let store = visual.update(|_, cx| TerminalTextureCache::store(cx));
        let native_scene = format!(
            "\x1b[2J\x1b[H\x1b_Ga=T,i=8,f=32,s=16,v=32,C=1,q=2;{}\x1b\\",
            STANDARD.encode(vec![0xFFu8; 16 * 32 * 4])
        );
        emit_output(
            &runtime,
            &left_terminal,
            native_scene.as_bytes(),
            |terminal| {
                terminal
                    .viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 8)
            },
        );
        let retained_snap = left_terminal.viewport_snapshot();
        let old_cell = retained_snap.session_cell_size();
        assert!(old_cell.width > 0 && old_cell.height > 0);
        let new_cell_w = old_cell.width.saturating_mul(2).min(1024);
        let new_cell_h = old_cell.height.saturating_mul(2).min(1024);
        let (cols, rows) = left_terminal.size();
        left_terminal.resize(cols, rows, new_cell_w, new_cell_h);
        emit_output(&runtime, &left_terminal, b" ", |terminal| {
            let cur = terminal.cell_size();
            cur.width == new_cell_w && cur.height == new_cell_h
        });
        assert_ne!(left_terminal.cell_size(), retained_snap.session_cell_size());
        let test_bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(300.), px(200.)));
        let pane_key = (
            single_win.into(),
            single_win
                .read_with(&visual, |host, _| host.pane.interaction.entity_id())
                .unwrap(),
        );
        let test_grid = DeviceGrid::new(test_bounds.origin, 8, 16, 37, 12, 1.0);
        let (bands_retained, _, _guard_retained) = store.prepare_paint_bands(
            left_terminal.mirror_id(),
            pane_key,
            &retained_snap,
            test_bounds,
            test_grid,
        );
        let img8 = bands_retained[2]
            .iter()
            .find(|img| img.image_id == 8)
            .expect("retained snapshot must still paint image 8");
        let expected_w = (16.0 * 8.0 / f32::from(old_cell.width)).round().max(1.0);
        let expected_h = (32.0 * 16.0 / f32::from(old_cell.height)).round().max(1.0);
        assert!(
            (f32::from(img8.dest_bounds.size.width) - expected_w).abs() < 0.01
                && (f32::from(img8.dest_bounds.size.height) - expected_h).abs() < 0.01,
            "retained snapshot must use its own session_cell_size ({old_cell:?}), not live {:?}: got {:?}",
            left_terminal.cell_size(),
            img8.dest_bounds.size
        );
    }

    #[test]
    fn kitty_graphics_texture_cache_releases_on_200_replacements_delete_eviction_lease_and_mirror_drop(
    ) {
        use super::super::graphics::{
            enable_paint_trace, take_lifecycle_trace, take_paint_trace, LifecycleEvent,
            TerminalTextureCache,
        };
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;
        use std::sync::atomic::AtomicUsize;

        struct SinglePaneHost {
            pane: WheelPane,
        }
        impl Render for SinglePaneHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    icon_font: None,
                    copy_on_select: false,
                };
                div().w(px(300.)).h(px(200.)).child(TerminalElement::new(
                    Arc::clone(&self.pane.terminal),
                    self.pane.interaction.clone(),
                    self.pane.input.clone(),
                    self.pane.focus.clone(),
                    true,
                    true,
                    style,
                ))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let mirror_id = terminal.mirror_id();
        let mut lease = Some(terminal.view());

        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let store = cx.update(|cx| {
            enable_paint_trace(cx);
            TerminalTextureCache::attach_mirror(&terminal, cx)
        });
        let pane = wheel_pane(&mut cx, &terminal);
        let window = cx.add_window(|_, _| SinglePaneHost { pane });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(320.), px(220.)));

        let send_image = |id: u32, r: u8, g: u8, b: u8| {
            let px = STANDARD.encode([r, g, b, 255u8]);
            let cmd = format!("\x1b_Ga=T,i={id},f=32,s=1,v=1,c=2,r=1,C=1,q=2;{px}\x1b\\");
            let prev_gen = terminal
                .viewport_snapshot()
                .image_placements()
                .iter()
                .find(|p| p.image_id == id)
                .map(|p| p.image_generation);
            emit_output(&runtime, &terminal, cmd.as_bytes(), |t| {
                t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == id && Some(p.image_generation) != prev_gen)
            });
        };

        // 1. Paused redraw + 200 replacements:
        //    - Unpainted intermediate generations (2..=200) discard immediately without leaking.
        //    - The last painted generation (gen 1) stays cached & NOT dropped from GPU atlas
        //      while Window A's redraw is paused or when replacement paint_image fails.
        //    - Once Window A successfully paints the replacement, gen 1 drops STRICTLY AFTER
        //      the replacement paint.
        send_image(1, 255, 0, 0);
        paint_window(&mut visual, window);
        assert_eq!(store.cached_count(mirror_id), 1);
        let initial_key = {
            let snap = terminal.viewport_snapshot();
            let p = snap
                .image_placements()
                .iter()
                .find(|p| p.image_id == 1)
                .unwrap();
            (p.image_id, p.image_generation)
        };
        assert!(store.cached_image(mirror_id, initial_key).is_some());
        let released_before = store.released_count();

        for i in 1..=200u32 {
            send_image(1, (i & 0xFF) as u8, ((i >> 1) & 0xFF) as u8, 42);
        }
        visual.run_until_parked();
        assert_eq!(
            store.cached_count(mirror_id),
            2,
            "paused redraw must discard all 199 unpainted intermediates while pinning only last-painted gen + latest live gen"
        );
        assert!(
            store.cached_image(mirror_id, initial_key).is_some(),
            "last painted generation must stay cached while redraw is paused"
        );
        assert_eq!(
            store.released_count(),
            released_before,
            "GPU atlas must not drop last painted generation before replacement paints"
        );

        let latest_key = {
            let snap = terminal.viewport_snapshot();
            let p = snap
                .image_placements()
                .iter()
                .find(|p| p.image_id == 1)
                .unwrap();
            (p.image_id, p.image_generation)
        };
        assert_ne!(latest_key, initial_key);

        // If paint_image fails for the replacement, the same paint pass must draw the
        // prior successfully painted generation (zero blank frame) and keep it pinned.
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        store.set_fail_paint_key(Some(latest_key));
        paint_window(&mut visual, window);
        visual.run_until_parked();
        let failed_replace_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            failed_replace_trace.iter().any(|ev| matches!(
                ev,
                super::super::graphics::PaintEvent::Image {
                    image_id: 1,
                    generation,
                    ..
                } if *generation == initial_key.1
            )),
            "failed replacement draw must fall back to painting prior generation {} in the same pass: {failed_replace_trace:?}",
            initial_key.1
        );
        assert!(
            store.cached_image(mirror_id, initial_key).is_some(),
            "failed replacement paint must not retire previous painted generation"
        );
        assert_eq!(store.released_count(), released_before);
        store.set_fail_paint_key(None);

        // Now paint the replacement cleanly: Painted(latest) MUST precede AtlasDropped(initial).
        let _ = visual.update(|_, cx| take_lifecycle_trace(cx));
        paint_window(&mut visual, window);
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_count(mirror_id) == 1
                    && store.atlas_drop_count(initial_key) >= 1
                    && store.released_count() > released_before
            },
            "successful replacement paint must retire previous painted generation",
        );
        assert!(store.cached_image(mirror_id, initial_key).is_none());
        let lifecycle = visual.update(|_, cx| take_lifecycle_trace(cx));
        let paint_pos = lifecycle
            .iter()
            .position(|ev| {
                *ev == LifecycleEvent::Painted {
                    window: window.into(),
                    image_id: latest_key.0,
                    generation: latest_key.1,
                }
            })
            .unwrap_or_else(|| panic!("missing replacement paint event: {lifecycle:?}"));
        let drop_pos = lifecycle
            .iter()
            .position(|ev| {
                *ev == LifecycleEvent::AtlasDropped {
                    image_id: initial_key.0,
                    generation: initial_key.1,
                }
            })
            .unwrap_or_else(|| panic!("missing atlas drop event for old gen: {lifecycle:?}"));
        assert!(
            paint_pos < drop_pos,
            "replacement paint must occur strictly before atlas drop of old generation: {lifecycle:?}"
        );

        // 2. Two windows drawing at different times:
        //    Window A painting gen B must NOT drop gen A until Window B also paints gen B.
        let pane_b = visual.update(|_, cx| wheel_pane_app(cx, &terminal));
        let window_b = cx.add_window(|_, _| SinglePaneHost { pane: pane_b });
        let mut visual_b = VisualTestContext::from_window(window_b.into(), &cx);
        visual_b.simulate_resize(gpui::size(px(320.), px(220.)));
        paint_window(&mut visual, window);
        paint_window(&mut visual_b, window_b);
        let gen_a = latest_key.1;
        let released_two_win = store.released_count();

        send_image(1, 12, 34, 56);
        let gen_b = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 1)
            .unwrap()
            .image_generation;
        assert_ne!(gen_b, gen_a);

        // Window A paints gen B first; Window B still displays gen A -> gen A must stay pinned.
        let _ = visual.update(|_, cx| take_lifecycle_trace(cx));
        paint_window(&mut visual, window);
        visual.run_until_parked();
        assert!(
            store.cached_image(mirror_id, (1, gen_a)).is_some(),
            "Window A painting replacement must not drop gen A while Window B still pins gen A"
        );
        assert_eq!(store.released_count(), released_two_win);

        // Now Window B paints gen B -> gen A retires strictly AFTER Window B's paint.
        paint_window(&mut visual_b, window_b);
        wait_for_texture_state(
            &mut visual_b,
            &store,
            || {
                store.cached_image(mirror_id, (1, gen_a)).is_none()
                    && store.atlas_drop_count((1, gen_a)) >= 1
                    && store.released_count() > released_two_win
            },
            "gen A must retire once Window B also paints gen B",
        );
        let two_win_trace = visual_b.update(|_, cx| take_lifecycle_trace(cx));
        let win_b_paint_pos = two_win_trace
            .iter()
            .position(|ev| {
                *ev == LifecycleEvent::Painted {
                    window: window_b.into(),
                    image_id: 1,
                    generation: gen_b,
                }
            })
            .unwrap_or_else(|| panic!("missing Window B paint event: {two_win_trace:?}"));
        let gen_a_drop_pos = two_win_trace
            .iter()
            .position(|ev| {
                *ev == LifecycleEvent::AtlasDropped {
                    image_id: 1,
                    generation: gen_a,
                }
            })
            .unwrap_or_else(|| panic!("missing gen A atlas drop event: {two_win_trace:?}"));
        assert!(
            win_b_paint_pos < gen_a_drop_pos,
            "Window B's replacement paint must precede gen A atlas drop: {two_win_trace:?}"
        );
        // Close Window B cleanly before continuing single-window checks.
        window_b
            .update(&mut visual_b, |_, win, _| win.remove_window())
            .unwrap();
        visual.run_until_parked();

        // 3. Delete image 1 WITHOUT another prepaint -> must release immediately.
        let released_before_del = store.released_count();
        emit_output(&runtime, &terminal, b"\x1b_Ga=d,d=I,i=1,q=2\x1b\\", |t| {
            t.viewport_snapshot().image_placements().is_empty()
        });
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0 && store.released_count() > released_before_del,
            "deleting image must release texture without another prepaint",
        );

        // 4. Actual storage-limit eviction WITHOUT another prepaint:
        //    victim i=20 is evicted & released while unrelated placement i=21 stays visible & cached.
        terminal.set_kitty_storage_limit(10_000);
        let block_px = STANDARD.encode(vec![0x7Au8; 32 * 32 * 4]); // 4,096 B each
        let send_block = |id: u32| {
            let cmd = format!("\x1b_Ga=T,i={id},f=32,s=32,v=32,c=2,r=1,C=1,q=2;{block_px}\x1b\\");
            emit_output(&runtime, &terminal, cmd.as_bytes(), |t| {
                t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == id)
            });
        };
        send_block(20);
        send_block(21);
        paint_window(&mut visual, window);
        let key_20 = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 20)
            .map(|p| (p.image_id, p.image_generation))
            .unwrap();
        let key_21 = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 21)
            .map(|p| (p.image_id, p.image_generation))
            .unwrap();
        assert_eq!(store.cached_count(mirror_id), 2);
        let released_before_evict = store.released_count();

        // Third 4,096 B image pushes total to 12,288 B > 10,000 B -> evicts victim i=20,
        // while unrelated i=21 remains visible and cached.
        send_block(22);
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_image(mirror_id, key_20).is_none()
                    && store.released_count() > released_before_evict
            },
            "storage-limit eviction must release victim texture without another prepaint",
        );
        assert!(
            store.cached_image(mirror_id, key_21).is_some(),
            "unrelated placement i=21 must remain cached after i=20 eviction"
        );
        assert!(
            terminal
                .viewport_snapshot()
                .image_placements()
                .iter()
                .any(|p| p.image_id == 21),
            "unrelated placement i=21 must stay visible after i=20 eviction"
        );
        terminal.set_kitty_storage_limit(runner_terminal::kitty::KITTY_PER_SCREEN_LIMIT);

        // Clear all images cleanly before next section.
        emit_output(&runtime, &terminal, b"\x1b_Ga=d,d=A,q=2\x1b\\", |t| {
            t.viewport_snapshot().image_placements().is_empty()
        });
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0,
            "clearing images must empty cache",
        );

        // 5. Transmit-only a=t images must cause ZERO texture conversions until placed via a=p.
        let decode_calls = Arc::new(AtomicUsize::new(0));
        let decode_calls_hook = Arc::clone(&decode_calls);
        store.set_decode_hook(Some(Arc::new(move |_| {
            decode_calls_hook.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        })));
        let tx_only_px = STANDARD.encode(vec![0x55u8; 4 * 4 * 4]);
        let tx_only_cmd = format!("\x1b_Ga=t,i=30,f=32,s=4,v=4,q=2;{tx_only_px}\x1b\\");
        emit_output(&runtime, &terminal, tx_only_cmd.as_bytes(), |t| {
            t.live_image_keys().iter().any(|&(id, _)| id == 30)
        });
        visual.run_until_parked();
        assert_eq!(
            decode_calls.load(std::sync::atomic::Ordering::Acquire),
            0,
            "transmit-only a=t image must cause zero texture conversions"
        );
        assert_eq!(
            store.cached_count(mirror_id),
            0,
            "transmit-only a=t image must not allocate a cached RenderImage"
        );
        // Placing i=30 via a=p triggers exactly one conversion.
        emit_output(
            &runtime,
            &terminal,
            b"\x1b_Ga=p,i=30,c=2,r=1,C=1,q=2\x1b\\",
            |t| {
                t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 30)
            },
        );
        assert_eq!(
            decode_calls.load(std::sync::atomic::Ordering::Acquire),
            1,
            "placing i=30 via a=p must trigger exactly one texture conversion"
        );
        store.set_decode_hook(None);

        // 6. Dropping the last TerminalView lease WITHOUT another prepaint releases all cached textures.
        paint_window(&mut visual, window);
        assert_eq!(store.cached_count(mirror_id), 1);
        let released_before_lease = store.released_count();
        lease.take();
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0 && store.released_count() > released_before_lease,
            "dropping last TerminalView lease must release textures without another prepaint",
        );

        // 7. Dropping the TerminalMirror itself WITHOUT another prepaint releases cached textures.
        let mirror2 = spawn_terminal(&core, &runtime, &role, temp.path());
        let mirror2_id = mirror2.mirror_id();
        let _lease2 = mirror2.view();
        visual.update(|_, cx| TerminalTextureCache::attach_mirror(&mirror2, cx));
        let px4 = STANDARD.encode([128u8, 64, 32, 255]);
        let cmd4 = format!("\x1b_Ga=T,i=4,f=32,s=1,v=1,c=2,r=1,C=1,q=2;{px4}\x1b\\");
        emit_output(&runtime, &mirror2, cmd4.as_bytes(), |t| {
            t.viewport_snapshot()
                .image_placements()
                .iter()
                .any(|p| p.image_id == 4)
        });
        let pane2 = visual.update(|_, cx| wheel_pane_app(cx, &mirror2));
        window
            .update(&mut visual, |host, _, cx| {
                host.pane = pane2;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        assert_eq!(store.cached_count(mirror2_id), 1);
        let released_before_drop = store.released_count();
        let pane_back = visual.update(|_, cx| wheel_pane_app(cx, &terminal));
        window
            .update(&mut visual, |host, _, cx| {
                host.pane = pane_back;
                cx.notify();
            })
            .unwrap();
        drop(mirror2);
        drop(_lease2);
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror2_id) == 0 && store.released_count() > released_before_drop,
            "dropping TerminalMirror must release textures without another prepaint",
        );
    }

    fn wheel_pane_app(cx: &mut gpui::App, terminal: &Arc<TerminalMirror>) -> WheelPane {
        let interaction = cx.new(|_| TerminalInteraction::new(Arc::clone(terminal)));
        let input = cx.new(|_| TerminalInput::new(Arc::clone(terminal)));
        let focus = cx.focus_handle();
        WheelPane {
            terminal: Arc::clone(terminal),
            interaction,
            input,
            focus,
        }
    }

    #[test]
    fn kitty_graphics_replacement_paints_zero_empty_frames_including_inside_render_hold() {
        use super::super::graphics::{
            enable_paint_trace, take_paint_trace, PaintEvent, TerminalTextureCache,
        };
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;
        use std::sync::atomic::AtomicUsize;

        struct SinglePaneHost {
            pane: WheelPane,
        }
        impl Render for SinglePaneHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    icon_font: None,
                    copy_on_select: false,
                };
                div().w(px(300.)).h(px(200.)).child(TerminalElement::new(
                    Arc::clone(&self.pane.terminal),
                    self.pane.interaction.clone(),
                    self.pane.input.clone(),
                    self.pane.focus.clone(),
                    true,
                    true,
                    style,
                ))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let mirror_id = terminal.mirror_id();
        let _view = terminal.view();

        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let store = cx.update(|cx| {
            enable_paint_trace(cx);
            TerminalTextureCache::attach_mirror(&terminal, cx)
        });
        let decode_calls = Arc::new(AtomicUsize::new(0));
        let decode_calls_hook = Arc::clone(&decode_calls);
        store.set_decode_hook(Some(Arc::new(move |_key| {
            decode_calls_hook.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        })));

        let pane = wheel_pane(&mut cx, &terminal);
        let window = cx.add_window(|_, _| SinglePaneHost { pane });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(320.), px(220.)));

        let emit_replace = |r: u8, g: u8, b: u8| {
            let px = STANDARD.encode([r, g, b, 255u8]);
            let cmd = format!("\x1b_Ga=T,i=1,f=32,s=1,v=1,c=2,r=1,C=1,q=2;{px}\x1b\\");
            let prev_gen = terminal
                .viewport_snapshot()
                .image_placements()
                .iter()
                .find(|p| p.image_id == 1)
                .map(|p| p.image_generation);
            emit_output(&runtime, &terminal, cmd.as_bytes(), |t| {
                t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 1 && Some(p.image_generation) != prev_gen)
            });
        };

        // 1. Initial paint + 10 sequential replacements: zero blank frames on every paint.
        emit_replace(255, 0, 0);
        for step in 0..10u8 {
            if step > 0 {
                emit_replace(step * 20, 100, 200);
            }
            paint_window(&mut visual, window);
            let trace = visual.update(|_, cx| take_paint_trace(cx));
            assert!(
                trace
                    .iter()
                    .any(|e| matches!(e, PaintEvent::Image { image_id: 1, .. })),
                "step {step} painted an empty frame without image 1: {trace:?}"
            );
        }
        assert!(decode_calls.load(std::sync::atomic::Ordering::Relaxed) >= 10);

        // 2. Replacement INSIDE DECSET 2026 render hold:
        //    - Every repaint during hold keeps painting frozen gen without blanking.
        //    - Old presented texture is NOT released from GPU atlas while hold is open.
        //    - Closing hold publishes new gen with zero blanking and releases old texture.
        let frozen_gen = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 1)
            .unwrap()
            .image_generation;
        paint_window(&mut visual, window);
        visual.run_until_parked();
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        let released_before_hold = store.released_count();

        let new_px = STANDARD.encode([10u8, 250, 30, 255]);
        let held_replace =
            format!("\x1b[?2026h\x1b_Ga=T,i=1,f=32,s=1,v=1,c=3,r=2,C=1,q=2;{new_px}\x1b\\");
        emit_output(&runtime, &terminal, held_replace.as_bytes(), |t| {
            t.is_render_held()
                && t.live_image_keys()
                    .iter()
                    .any(|&(id, g)| id == 1 && g != frozen_gen)
        });
        assert_eq!(
            store.deferred_release_count(mirror_id),
            0,
            "frozen presented texture stays cached (not drained) during hold"
        );
        assert!(
            store.cached_image(mirror_id, (1, frozen_gen)).is_some(),
            "frozen presented texture must stay in cache during DECSET 2026 hold"
        );

        // Repaint twice while hold is still open: must keep painting frozen placement without blanking.
        for _ in 0..2 {
            paint_window(&mut visual, window);
            let trace = visual.update(|_, cx| take_paint_trace(cx));
            assert!(
                trace
                    .iter()
                    .any(|e| matches!(e, PaintEvent::Image { image_id: 1, .. })),
                "repaint during DECSET 2026 hold painted an empty frame: {trace:?}"
            );
            assert_eq!(
                store.released_count(),
                released_before_hold,
                "GPU atlas must not release frozen texture while render hold is open"
            );
        }

        // End DECSET 2026 hold: new placement publishes immediately; old frozen gen stays
        // pinned until replacement actually paints, then retires strictly AFTER paint.
        emit_output(&runtime, &terminal, b"\x1b[?2026l", |t| {
            !t.is_render_held()
                && t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 1 && p.image_generation != frozen_gen)
        });
        visual.run_until_parked();
        assert!(
            store.cached_image(mirror_id, (1, frozen_gen)).is_some(),
            "old painted texture must stay cached until replacement actually paints after hold release"
        );
        assert_eq!(
            store.released_count(),
            released_before_hold,
            "old texture must not drop before replacement paints after hold release"
        );
        paint_window(&mut visual, window);
        let release_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            release_trace
                .iter()
                .any(|e| matches!(e, PaintEvent::Image { image_id: 1, .. })),
            "paint immediately after DECSET 2026 release must not flash blank: {release_trace:?}"
        );
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_image(mirror_id, (1, frozen_gen)).is_none()
                    && store.atlas_drop_count((1, frozen_gen)) >= 1
                    && store.released_count() > released_before_hold
            },
            "old texture must be released once replacement paints after DECSET 2026 hold closes",
        );

        // 2b. Paused-before-prepaint + replace inside DECSET 2026 hold (while an earlier painted
        //     generation is still pinned): the exact newly published frozen generation must stay
        //     cached and paint during the hold (never blanking or reverting to stale earlier pixels).
        let prev_painted_gen = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 1)
            .unwrap()
            .image_generation;
        emit_replace(11, 22, 33);
        let unpainted_frozen_gen = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 1)
            .unwrap()
            .image_generation;
        assert_ne!(unpainted_frozen_gen, prev_painted_gen);
        // Do NOT paint before opening DECSET 2026 and replacing i=1 inside the hold!
        let in_hold_px = STANDARD.encode([77u8, 88, 99, 255]);
        let held_replace_unpainted =
            format!("\x1b[?2026h\x1b_Ga=T,i=1,f=32,s=1,v=1,c=3,r=2,C=1,q=2;{in_hold_px}\x1b\\");
        emit_output(
            &runtime,
            &terminal,
            held_replace_unpainted.as_bytes(),
            |t| {
                t.is_render_held()
                    && t.live_image_keys()
                        .iter()
                        .any(|&(id, g)| id == 1 && g != unpainted_frozen_gen)
            },
        );
        let in_hold_gen = terminal
            .live_image_keys()
            .into_iter()
            .find(|&(id, _)| id == 1)
            .unwrap()
            .1;
        assert_ne!(in_hold_gen, unpainted_frozen_gen);
        visual.run_until_parked();
        assert!(
            store.cached_image(mirror_id, (1, unpainted_frozen_gen)).is_some(),
            "exact frozen published generation must not be pruned as unpainted when DECSET 2026 replaces it"
        );
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        paint_window(&mut visual, window);
        let during_hold_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            during_hold_trace.iter().any(|ev| matches!(
                ev,
                PaintEvent::Image {
                    image_id: 1,
                    generation,
                    ..
                } if *generation == unpainted_frozen_gen
            )),
            "first repaint during hold must paint exact frozen generation {unpainted_frozen_gen}, not blank or stale {prev_painted_gen}: {during_hold_trace:?}"
        );
        emit_output(&runtime, &terminal, b"\x1b[?2026l", |t| {
            !t.is_render_held()
                && t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 1 && p.image_generation == in_hold_gen)
        });
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        paint_window(&mut visual, window);
        let after_hold_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            after_hold_trace.iter().any(|ev| matches!(
                ev,
                PaintEvent::Image {
                    image_id: 1,
                    generation,
                    ..
                } if *generation == in_hold_gen
            )),
            "paint after hold release must paint replacement generation {in_hold_gen}: {after_hold_trace:?}"
        );
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store
                    .cached_image(mirror_id, (1, unpainted_frozen_gen))
                    .is_none()
                    && store.atlas_drop_count((1, unpainted_frozen_gen)) >= 1
            },
            "frozen generation painted during hold must retire after replacement paints",
        );

        // 2c. Paused-before-prepaint + DELETE inside DECSET 2026 hold:
        //     the exact unpainted frozen generation must still paint during the hold and retire
        //     once the hold closes.
        emit_replace(144, 155, 166);
        let del_frozen_gen = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 1)
            .unwrap()
            .image_generation;
        assert_ne!(del_frozen_gen, in_hold_gen);
        emit_output(
            &runtime,
            &terminal,
            b"\x1b[?2026h\x1b_Ga=d,d=I,i=1,q=2\x1b\\",
            |t| t.is_render_held() && !t.live_image_keys().iter().any(|&(id, _)| id == 1),
        );
        visual.run_until_parked();
        assert!(
            store.cached_image(mirror_id, (1, del_frozen_gen)).is_some(),
            "exact frozen published generation must stay cached when deleted inside DECSET 2026 hold"
        );
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        paint_window(&mut visual, window);
        let del_hold_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            del_hold_trace.iter().any(|ev| matches!(
                ev,
                PaintEvent::Image {
                    image_id: 1,
                    generation,
                    ..
                } if *generation == del_frozen_gen
            )),
            "repaint during delete-in-hold must paint exact frozen generation {del_frozen_gen}: {del_hold_trace:?}"
        );
        emit_output(&runtime, &terminal, b"\x1b[?2026l", |t| {
            !t.is_render_held() && t.viewport_snapshot().image_placements().is_empty()
        });
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_image(mirror_id, (1, del_frozen_gen)).is_none()
                    && store.atlas_drop_count((1, del_frozen_gen)) >= 1
            },
            "frozen generation deleted inside hold must retire once hold closes",
        );
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        paint_window(&mut visual, window);
        let post_del_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            !post_del_trace
                .iter()
                .any(|ev| matches!(ev, PaintEvent::Image { image_id: 1, .. })),
            "image 1 must not paint after delete-in-hold closes: {post_del_trace:?}"
        );

        // 3. Fallback source crop preservation (same-size AND resized replacement while uncached).
        let crop_4x4 = STANDARD.encode(vec![0xCCu8; 4 * 4 * 4]);
        let crop_cmd = format!(
            "\x1b[2J\x1b[H\x1b_Ga=T,i=40,p=1,f=32,s=4,v=4,x=1,y=1,w=2,h=2,c=2,r=1,C=1,q=2;{crop_4x4}\x1b\\"
        );
        emit_output(&runtime, &terminal, crop_cmd.as_bytes(), |t| {
            t.viewport_snapshot()
                .image_placements()
                .iter()
                .any(|p| p.image_id == 40)
        });
        paint_window(&mut visual, window);
        let snap_crop_1 = terminal.viewport_snapshot();
        let gen_crop_1 = snap_crop_1
            .image_placements()
            .iter()
            .find(|p| p.image_id == 40)
            .unwrap()
            .image_generation;
        let bounds_crop = Bounds::new(point(px(0.), px(0.)), gpui::size(px(300.), px(200.)));
        let pane_key = (
            window.into(),
            window
                .read_with(&visual, |host, _| host.pane.interaction.entity_id())
                .unwrap(),
        );
        let crop_grid = DeviceGrid::new(bounds_crop.origin, 10, 20, 30, 10, 1.0);
        let (exact_bands, _, _guard_exact) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap_crop_1, bounds_crop, crop_grid);
        let exact_img40 = exact_bands[2]
            .iter()
            .find(|img| img.image_id == 40)
            .unwrap();
        // Temporarily detach observer so the next replacements are uncached and exercise fallback.
        terminal.set_graphics_observer(None);

        // Same-size replacement (4x4 with same x=1,y=1,w=2,h=2 crop): fallback must preserve crop!
        let crop_4x4_v2 = STANDARD.encode(vec![0xDDu8; 4 * 4 * 4]);
        let crop_cmd_v2 = format!(
            "\x1b_Ga=T,i=40,p=1,f=32,s=4,v=4,x=1,y=1,w=2,h=2,c=2,r=1,C=1,q=2;{crop_4x4_v2}\x1b\\"
        );
        emit_output(&runtime, &terminal, crop_cmd_v2.as_bytes(), |t| {
            t.viewport_snapshot()
                .image_placements()
                .iter()
                .any(|p| p.image_id == 40 && p.image_generation != gen_crop_1)
        });
        let snap_crop_2 = terminal.viewport_snapshot();
        let gen_crop_2 = snap_crop_2
            .image_placements()
            .iter()
            .find(|p| p.image_id == 40)
            .unwrap()
            .image_generation;
        let (fallback_same_bands, missing_same, _guard_same) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap_crop_2, bounds_crop, crop_grid);
        assert!(missing_same
            .iter()
            .any(|m| m.image_id == 40 && m.generation == gen_crop_2));
        let fallback_same = fallback_same_bands[2]
            .iter()
            .find(|img| img.image_id == 40)
            .expect("same-size fallback must paint previous generation");
        assert_eq!(fallback_same.image_generation, gen_crop_1);
        assert_eq!(
            fallback_same.image_bounds, exact_img40.image_bounds,
            "same-size fallback must preserve placement source crop instead of drawing the whole image"
        );

        // Resized replacement (8x8 with crop x=4,y=4,w=4,h=4 exceeding 4x4 fallback):
        // fallback must reuse gen 1's last valid (1,1,2,2) crop instead of drawing the full 4x4 image!
        let crop_8x8_v3 = STANDARD.encode(vec![0xEEu8; 8 * 8 * 4]);
        let crop_cmd_v3 = format!(
            "\x1b_Ga=T,i=40,p=1,f=32,s=8,v=8,x=4,y=4,w=4,h=4,c=2,r=1,C=1,q=2;{crop_8x8_v3}\x1b\\"
        );
        emit_output(&runtime, &terminal, crop_cmd_v3.as_bytes(), |t| {
            t.viewport_snapshot()
                .image_placements()
                .iter()
                .any(|p| p.image_id == 40 && p.image_generation != gen_crop_2)
        });
        let snap_crop_3 = terminal.viewport_snapshot();
        let (fallback_resized_bands, _, _guard_resized) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap_crop_3, bounds_crop, crop_grid);
        let fallback_resized = fallback_resized_bands[2]
            .iter()
            .find(|img| img.image_id == 40)
            .expect("resized fallback must paint previous generation");
        assert_eq!(fallback_resized.image_generation, gen_crop_1);
        assert_eq!(
            fallback_resized.image_bounds, exact_img40.image_bounds,
            "resized fallback must preserve previous valid source crop instead of stretching full texture"
        );

        store.set_decode_hook(None);
    }

    #[test]
    fn kitty_graphics_protects_prepare_commit_and_prepaint_paint_races_and_crop_churn() {
        use super::super::graphics::{
            enable_paint_trace, paint_band, take_lifecycle_trace, take_paint_trace, LifecycleEvent,
            PaintEvent, PaintOutcome, PrepaintGuard, TerminalTextureCache,
        };
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;
        use std::sync::{Condvar, Mutex};

        struct SinglePaneHost {
            pane: WheelPane,
        }
        impl Render for SinglePaneHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    icon_font: None,
                    copy_on_select: false,
                };
                div().w(px(300.)).h(px(200.)).child(TerminalElement::new(
                    Arc::clone(&self.pane.terminal),
                    self.pane.interaction.clone(),
                    self.pane.input.clone(),
                    self.pane.focus.clone(),
                    true,
                    true,
                    style,
                ))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let mirror_id = terminal.mirror_id();
        let mut lease = Some(terminal.view());

        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let store = cx.update(|cx| {
            enable_paint_trace(cx);
            TerminalTextureCache::attach_mirror(&terminal, cx)
        });
        struct EmptyHost;
        impl Render for EmptyHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let pane = wheel_pane(&mut cx, &terminal);
        let interaction = pane.interaction.clone();
        let window = cx.add_window(|_, _| SinglePaneHost { pane });
        let scratch_window = cx.add_window(|_, _| EmptyHost);
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        let mut scratch_visual = VisualTestContext::from_window(scratch_window.into(), &cx);
        visual.simulate_resize(gpui::size(px(320.), px(220.)));
        let pane_key = (window.into(), interaction.entity_id());
        let draw_bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(300.), px(200.)));

        let emit_raw = |bytes: &[u8]| {
            runtime.outputs.lock().unwrap()[terminal.session_id()]
                .send(RuntimeOutput::Stream(bytes.to_vec()))
                .unwrap();
        };

        let send_image = |id: u32, r: u8, g: u8, b: u8| {
            let px = STANDARD.encode([r, g, b, 255u8]);
            let cmd = format!("\x1b_Ga=T,i={id},f=32,s=1,v=1,c=2,r=1,C=1,q=2;{px}\x1b\\");
            let prev_gen = terminal
                .viewport_snapshot()
                .image_placements()
                .iter()
                .find(|p| p.image_id == id)
                .map(|p| p.image_generation);
            emit_output(&runtime, &terminal, cmd.as_bytes(), |t| {
                t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == id && Some(p.image_generation) != prev_gen)
            });
        };

        // 1. Stop deterministically between prepare/publish and commit:
        //    foreground record_paint_results must NOT prune the prepared-but-uncommitted
        //    generation against the previous live_keys, and painting it succeeds with zero
        //    blanking and retires gen 1 exactly once.
        send_image(1, 255, 0, 0);
        paint_window(&mut visual, window);
        visual.run_until_parked();
        let gen1 = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 1)
            .unwrap()
            .image_generation;
        let lineage1 = terminal.viewport_snapshot().screen_lineage();

        struct BarrierGuard(Arc<(Mutex<(bool, bool)>, Condvar)>);
        impl Drop for BarrierGuard {
            fn drop(&mut self) {
                let (lock, cvar) = &*self.0;
                let mut state = lock.lock().unwrap();
                state.1 = true;
                cvar.notify_all();
            }
        }
        let barrier_timed_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let barrier_timed_out_hook = Arc::clone(&barrier_timed_out);
        let barrier = Arc::new((Mutex::new((false, false)), Condvar::new()));
        let _barrier_guard = BarrierGuard(Arc::clone(&barrier));
        let barrier_hook = Arc::clone(&barrier);
        store.set_after_publish_hook(Some(Arc::new(move |mid| {
            if mid != mirror_id {
                return;
            }
            let (lock, cvar) = &*barrier_hook;
            let mut state = lock.lock().unwrap();
            if !state.0 {
                state.0 = true;
                cvar.notify_all();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !state.1 {
                    let Some(rem) = deadline.checked_duration_since(std::time::Instant::now())
                    else {
                        barrier_timed_out_hook.store(true, std::sync::atomic::Ordering::Release);
                        break;
                    };
                    let (next, _) = cvar.wait_timeout(state, rem).unwrap();
                    state = next;
                }
            }
        })));

        let _ = visual.update(|_, cx| take_lifecycle_trace(cx));
        let px2 = STANDARD.encode([0u8, 255, 0, 255]);
        let cmd2 = format!("\x1b_Ga=T,i=1,f=32,s=1,v=1,c=2,r=1,C=1,q=2;{px2}\x1b\\");
        emit_raw(cmd2.as_bytes());
        {
            let (lock, cvar) = &*barrier;
            let mut state = lock.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !state.0 {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .expect("mirror actor did not pause after publish");
                let (next, _) = cvar.wait_timeout(state, remaining).unwrap();
                state = next;
            }
        }
        // Mirror actor is now paused AFTER prepare + publish and BEFORE on_graphics_commit!
        let snap2 = terminal.published_viewport_snapshot();
        let gen2 = snap2
            .image_placements()
            .iter()
            .find(|p| p.image_id == 1)
            .unwrap()
            .image_generation;
        assert_ne!(gen2, gen1);
        assert!(store.cached_image(mirror_id, (1, gen2)).is_some());

        // Foreground record_paint_results runs against old live_keys: MUST NOT prune gen2!
        let gen1_img = store.cached_image(mirror_id, (1, gen1)).unwrap();
        visual.update(|_, cx| {
            store.record_paint_results(
                mirror_id,
                pane_key,
                lineage1,
                &[PaintOutcome {
                    image_id: 1,
                    image_generation: gen1,
                    screen_lineage: lineage1,
                    image: gen1_img,
                    ok: true,
                }],
                PrepaintGuard::empty(Arc::clone(&store), mirror_id),
                cx,
            );
        });
        assert!(
            store.cached_image(mirror_id, (1, gen2)).is_some(),
            "prepared-but-uncommitted gen2 must not be pruned by foreground record_paint_results"
        );

        // Paint gen2 while commit is still paused: succeeds with zero blanking!
        paint_window(&mut visual, window);
        let mid_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            mid_trace.iter().any(|ev| matches!(
                ev,
                PaintEvent::Image {
                    image_id: 1,
                    generation,
                    ..
                } if *generation == gen2
            )),
            "painting published gen2 before commit must not blank: {mid_trace:?}"
        );

        assert!(
            !barrier_timed_out.load(std::sync::atomic::Ordering::Acquire),
            "mirror actor must still be paused before commit when foreground paint completes"
        );
        // Unblock mirror actor so on_graphics_commit finishes.
        {
            let (lock, cvar) = &*barrier;
            let mut state = lock.lock().unwrap();
            state.1 = true;
            cvar.notify_all();
        }
        store.set_after_publish_hook(None);
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_image(mirror_id, (1, gen1)).is_none()
                    && store.cached_image(mirror_id, (1, gen2)).is_some()
                    && store.atlas_drop_count((1, gen1)) >= 1
            },
            "after commit completes, gen1 must retire and gen2 must remain live",
        );
        let commit_lifecycle = visual.update(|_, cx| take_lifecycle_trace(cx));
        let gen1_drops = commit_lifecycle
            .iter()
            .filter(|ev| {
                **ev == LifecycleEvent::AtlasDropped {
                    image_id: 1,
                    generation: gen1,
                }
            })
            .count();
        assert_eq!(
            gen1_drops, 1,
            "gen1 must retire exactly once across prepare/publish/commit race: {commit_lifecycle:?}"
        );

        // Clear image 1 cleanly before prepaint/paint interval tests.
        emit_output(&runtime, &terminal, b"\x1b_Ga=d,d=A,q=2\x1b\\", |t| {
            t.viewport_snapshot().image_placements().is_empty()
        });
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0,
            "clearing images must empty cache",
        );

        // 2a. Stop between prepaint and first paint + DELETE in that interval:
        //     first paint still succeeds (zero blank) and retires the uploaded texture exactly once.
        send_image(50, 10, 20, 30);
        let snap50 = terminal.viewport_snapshot();
        let gen50 = snap50
            .image_placements()
            .iter()
            .find(|p| p.image_id == 50)
            .unwrap()
            .image_generation;
        let draw_grid = DeviceGrid::new(draw_bounds.origin, 10, 20, 30, 10, 1.0);
        let (bands50, _, guard50) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap50, draw_bounds, draw_grid);
        assert_eq!(bands50[2].len(), 1);

        // Delete image 50 BEFORE first paint runs!
        let _ = visual.update(|_, cx| take_lifecycle_trace(cx));
        emit_output(&runtime, &terminal, b"\x1b_Ga=d,d=I,i=50,q=2\x1b\\", |t| {
            t.viewport_snapshot().image_placements().is_empty()
        });
        visual.run_until_parked();
        assert!(
            store.cached_image(mirror_id, (50, gen50)).is_some(),
            "outstanding PrepaintGuard must keep gen50 owned until first paint consumes it"
        );

        // Now execute the deferred first paint (uploads to atlas) + record_paint_results
        // inside a real GPUI DrawPhase::Paint pass.
        let draw_bands = |visual: &mut VisualTestContext,
                          band: Vec<super::super::graphics::PaintedImage>,
                          lineage: u64,
                          guard: PrepaintGuard|
         -> Vec<PaintOutcome> {
            let outcomes = Arc::new(Mutex::new(Vec::new()));
            let outcomes_out = Arc::clone(&outcomes);
            let store_draw = Arc::clone(&store);
            let mut guard = Some(guard);
            visual.draw(
                point(px(0.), px(0.)),
                gpui::size(
                    gpui::AvailableSpace::Definite(draw_bounds.size.width),
                    gpui::AvailableSpace::Definite(draw_bounds.size.height),
                ),
                move |_, _| {
                    gpui::canvas(
                        |_, _, _| {},
                        move |_, _, win, cx| {
                            let mut local = Vec::new();
                            paint_band(2, &band, draw_bounds, win, &store_draw, cx, &mut local);
                            if let Some(g) = guard.take() {
                                store_draw.record_paint_results(
                                    mirror_id, pane_key, lineage, &local, g, cx,
                                );
                            }
                            *outcomes_out.lock().unwrap() = local;
                        },
                    )
                    .size_full()
                },
            );
            std::mem::take(&mut *outcomes.lock().unwrap())
        };

        let outcomes50 = draw_bands(
            &mut scratch_visual,
            bands50[2].clone(),
            snap50.screen_lineage(),
            guard50,
        );
        assert!(outcomes50.len() == 1 && outcomes50[0].ok);
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_image(mirror_id, (50, gen50)).is_none()
                    && store.atlas_drop_count((50, gen50)) >= 1
            },
            "deleted texture painted from in-flight prepaint must retire after paint",
        );
        let del_lifecycle = visual.update(|_, cx| take_lifecycle_trace(cx));
        let drops50 = del_lifecycle
            .iter()
            .filter(|ev| {
                **ev == LifecycleEvent::AtlasDropped {
                    image_id: 50,
                    generation: gen50,
                }
            })
            .count();
        assert_eq!(
            drops50, 1,
            "uploaded texture deleted between prepaint and first paint must retire exactly once (no atlas leak): {del_lifecycle:?}"
        );
        // Flush any dirty window invalidation triggered by Section 2a's deletion before Section 2b.
        paint_window(&mut visual, window);
        visual.run_until_parked();

        // 2b. Stop between prepaint and first paint + SUPERSEDE in that interval:
        //     gen1 uploads during deferred first paint, stays pinned until gen2 paints,
        //     then retires strictly once after gen2 paints.
        send_image(51, 40, 50, 60);
        let snap51_a = terminal.viewport_snapshot();
        let gen51_a = snap51_a
            .image_placements()
            .iter()
            .find(|p| p.image_id == 51)
            .unwrap()
            .image_generation;
        let (bands51_a, _, guard51_a) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap51_a, draw_bounds, draw_grid);
        let _ = visual.update(|_, cx| take_lifecycle_trace(cx));
        send_image(51, 70, 80, 90);
        let gen51_b = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 51)
            .unwrap()
            .image_generation;
        assert_ne!(gen51_b, gen51_a);
        assert!(store.cached_image(mirror_id, (51, gen51_a)).is_some());

        let outcomes51 = draw_bands(
            &mut scratch_visual,
            bands51_a[2].clone(),
            snap51_a.screen_lineage(),
            guard51_a,
        );
        assert!(outcomes51.len() == 1 && outcomes51[0].ok);
        visual.run_until_parked();
        assert!(
            store.cached_image(mirror_id, (51, gen51_a)).is_some(),
            "superseded gen51_a just painted by pane must stay pinned until gen51_b paints"
        );
        paint_window(&mut visual, window);
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_image(mirror_id, (51, gen51_a)).is_none()
                    && store.atlas_drop_count((51, gen51_a)) >= 1
            },
            "gen51_a must retire once gen51_b paints",
        );
        let sup_lifecycle = visual.update(|_, cx| take_lifecycle_trace(cx));
        let drops51_a = sup_lifecycle
            .iter()
            .filter(|ev| {
                **ev == LifecycleEvent::AtlasDropped {
                    image_id: 51,
                    generation: gen51_a,
                }
            })
            .count();
        assert_eq!(
            drops51_a, 1,
            "superseded texture painted from in-flight prepaint must retire exactly once: {sup_lifecycle:?}"
        );

        // 2c. Cancelled prepaint (dropped without paint) after delete discards with zero atlas drops.
        emit_output(&runtime, &terminal, b"\x1b_Ga=d,d=A,q=2\x1b\\", |t| {
            t.viewport_snapshot().image_placements().is_empty()
        });
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0,
            "cache empty before cancel check",
        );
        send_image(52, 99, 88, 77);
        let snap52 = terminal.viewport_snapshot();
        let gen52 = snap52
            .image_placements()
            .iter()
            .find(|p| p.image_id == 52)
            .unwrap()
            .image_generation;
        let (_, _, guard52) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap52, draw_bounds, draw_grid);
        let _ = visual.update(|_, cx| take_lifecycle_trace(cx));
        emit_output(&runtime, &terminal, b"\x1b_Ga=d,d=I,i=52,q=2\x1b\\", |t| {
            t.viewport_snapshot().image_placements().is_empty()
        });
        assert!(store.cached_image(mirror_id, (52, gen52)).is_some());
        drop(guard52);
        visual.run_until_parked();
        assert!(store.cached_image(mirror_id, (52, gen52)).is_none());
        let cancel_lifecycle = visual.update(|_, cx| take_lifecycle_trace(cx));
        assert!(
            cancel_lifecycle.is_empty(),
            "cancelled unpainted prepaint must not schedule atlas drop: {cancel_lifecycle:?}"
        );

        // 3. Stable image with placement churn & multiple distinct crops:
        //    - Deleted placement IDs must not persist in crop history.
        //    - Resized fallback reuses each placement's own crop and never steals
        //      another placement's crop for a brand-new placement ID.
        let img60_px = STANDARD.encode(vec![0xAAu8; 4 * 4 * 4]);
        emit_output(
            &runtime,
            &terminal,
            format!("\x1b[2J\x1b[H\x1b_Ga=t,i=60,f=32,s=4,v=4,q=2;{img60_px}\x1b\\").as_bytes(),
            |t| t.live_image_keys().iter().any(|&(id, _)| id == 60),
        );
        for pid in 1..=25u32 {
            let churn = format!(
                "\x1b_Ga=p,i=60,p={pid},x=1,y=1,w=2,h=2,c=2,r=1,C=1,q=2\x1b\\\
                 \x1b_Ga=d,d=i,i=60,p={pid},q=2\x1b\\"
            );
            emit_raw(churn.as_bytes());
        }
        let two_crops = "\x1b_Ga=p,i=60,p=41,x=0,y=0,w=2,h=2,c=2,r=1,C=1,q=2\x1b\\\
                         \x1b_Ga=p,i=60,p=42,x=2,y=2,w=2,h=2,c=2,r=1,C=1,q=2\x1b\\";
        emit_output(&runtime, &terminal, two_crops.as_bytes(), |t| {
            let snap = t.viewport_snapshot();
            let ids: std::collections::HashSet<u32> = snap
                .image_placements()
                .iter()
                .filter(|p| p.image_id == 60)
                .map(|p| p.placement_id)
                .collect();
            ids.len() == 2 && ids.contains(&41) && ids.contains(&42)
        });
        let snap60 = terminal.viewport_snapshot();
        let gen60 = snap60
            .image_placements()
            .iter()
            .find(|p| p.image_id == 60)
            .unwrap()
            .image_generation;
        let (bands60, _, _guard60) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap60, draw_bounds, draw_grid);
        assert_eq!(
            store.crop_history_len(mirror_id, (60, gen60)),
            2,
            "crop history must contain only active placements (deleted p=1..25 purged)"
        );
        let exact_p41 = bands60[2]
            .iter()
            .find(|img| img.image_id == 60 && img.placement_id == 41)
            .unwrap()
            .image_bounds;
        let exact_p42 = bands60[2]
            .iter()
            .find(|img| img.image_id == 60 && img.placement_id == 42)
            .unwrap()
            .image_bounds;
        assert_ne!(exact_p41, exact_p42);
        drop(_guard60);

        // Detach observer and replace image 60 with 8x8 carrying out-of-bounds crops on
        // p=41, p=42, and brand-new p=43.
        terminal.set_graphics_observer(None);
        let img60_8x8 = STANDARD.encode(vec![0xBBu8; 8 * 8 * 4]);
        let replace60 = format!(
            "\x1b_Ga=t,i=60,f=32,s=8,v=8,q=2;{img60_8x8}\x1b\\\
             \x1b_Ga=p,i=60,p=41,x=4,y=4,w=4,h=4,c=2,r=1,C=1,q=2\x1b\\\
             \x1b_Ga=p,i=60,p=42,x=4,y=4,w=4,h=4,c=2,r=1,C=1,q=2\x1b\\\
             \x1b_Ga=p,i=60,p=43,x=4,y=4,w=4,h=4,c=2,r=1,C=1,q=2\x1b\\"
        );
        emit_output(&runtime, &terminal, replace60.as_bytes(), |t| {
            let snap = t.viewport_snapshot();
            snap.image_placements()
                .iter()
                .filter(|p| p.image_id == 60 && p.image_generation != gen60)
                .count()
                == 3
        });
        let snap60_fb = terminal.viewport_snapshot();
        let (bands60_fb, _, _guard60_fb) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap60_fb, draw_bounds, draw_grid);
        let fb_p41 = bands60_fb[2]
            .iter()
            .find(|img| img.image_id == 60 && img.placement_id == 41)
            .unwrap();
        let fb_p42 = bands60_fb[2]
            .iter()
            .find(|img| img.image_id == 60 && img.placement_id == 42)
            .unwrap();
        let fb_p43 = bands60_fb[2]
            .iter()
            .find(|img| img.image_id == 60 && img.placement_id == 43)
            .unwrap();
        assert_eq!(fb_p41.image_bounds, exact_p41, "p=41 keeps its own crop");
        assert_eq!(fb_p42.image_bounds, exact_p42, "p=42 keeps its own crop");
        assert_eq!(
            fb_p43.image_bounds, fb_p43.dest_bounds,
            "brand-new p=43 must use full fallback texture, never stealing p=41/p=42's crop"
        );
        drop(_guard60_fb);

        // 3b. Many distinct image IDs simultaneously in one pane (40 IDs) + partial failure:
        //     verifies O(1)-indexed per-image pane pins preserve fallback on the failing image
        //     while all other 39 images paint cleanly, and retire the replaced generation once
        //     the replacement succeeds.
        visual.update(|_, cx| TerminalTextureCache::attach_mirror(&terminal, cx));
        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[H\x1b_Ga=d,d=A,q=2\x1b\\",
            |t| t.viewport_snapshot().image_placements().is_empty(),
        );
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0,
            "cache empty before multi-image check",
        );
        let mut multi_batch = String::new();
        for idx in 0..40u32 {
            let id = 100 + idx;
            let row = (idx / 8) + 1;
            let col = (idx % 8) * 3 + 1;
            let px = STANDARD.encode([(idx * 5) as u8, 120, 200, 255]);
            multi_batch.push_str(&format!(
                "\x1b[{row};{col}H\x1b_Ga=T,i={id},f=32,s=1,v=1,c=1,r=1,C=1,q=2;{px}\x1b\\"
            ));
        }
        emit_output(&runtime, &terminal, multi_batch.as_bytes(), |t| {
            t.viewport_snapshot().image_placements().len() == 40
        });
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        paint_window(&mut visual, window);
        let multi_trace = visual.update(|_, cx| take_paint_trace(cx));
        let painted_ids: std::collections::HashSet<u32> = multi_trace
            .iter()
            .filter_map(|ev| match ev {
                PaintEvent::Image { image_id, .. } => Some(*image_id),
                _ => None,
            })
            .collect();
        for id in 100..140u32 {
            assert!(
                painted_ids.contains(&id),
                "expected all 40 distinct image IDs to paint, missing {id}"
            );
        }
        let gen120_a = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 120)
            .unwrap()
            .image_generation;
        send_image(120, 250, 10, 10);
        let gen120_b = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 120)
            .unwrap()
            .image_generation;
        assert_ne!(gen120_b, gen120_a);
        store.set_fail_paint_key(Some((120, gen120_b)));
        let _ = visual.update(|_, cx| take_paint_trace(cx));
        paint_window(&mut visual, window);
        let partial_fail_trace = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            partial_fail_trace.iter().any(|ev| matches!(
                ev,
                PaintEvent::Image {
                    image_id: 120,
                    generation,
                    ..
                } if *generation == gen120_a
            )),
            "failed replacement on image 120 must paint fallback {gen120_a} in same pass: {partial_fail_trace:?}"
        );
        for id in (100..140u32).filter(|&id| id != 120) {
            assert!(
                partial_fail_trace
                    .iter()
                    .any(|ev| matches!(ev, PaintEvent::Image { image_id, .. } if *image_id == id)),
                "healthy sibling image {id} must still paint during partial failure"
            );
        }
        visual.run_until_parked();
        assert!(store.cached_image(mirror_id, (120, gen120_a)).is_some());
        store.set_fail_paint_key(None);
        let _ = visual.update(|_, cx| take_lifecycle_trace(cx));
        paint_window(&mut visual, window);
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_image(mirror_id, (120, gen120_a)).is_none()
                    && store.atlas_drop_count((120, gen120_a)) >= 1
            },
            "gen120_a must retire once gen120_b paints cleanly",
        );
        let multi_lifecycle = visual.update(|_, cx| take_lifecycle_trace(cx));
        let drops120 = multi_lifecycle
            .iter()
            .filter(|ev| {
                **ev == LifecycleEvent::AtlasDropped {
                    image_id: 120,
                    generation: gen120_a,
                }
            })
            .count();
        assert_eq!(drops120, 1, "gen120_a must drop once: {multi_lifecycle:?}");

        // 3c. Background `schedule_decode` pixel read succeeds, then a DECSET 2026 held
        //     replacement mutates live storage BEFORE `live_image_keys()` samples it, while
        //     two distinct TerminalViewport windows share the mirror and the initiating pane
        //     closes before decode completes:
        //     - foreground completion must still accept the exact generation needed by the
        //       frozen viewport (independently of `bg_live`);
        //     - mirror-scoped invalidation must automatically repaint the surviving window
        //       with the exact frozen generation during the hold without forcing a repaint;
        //     - held VT updates remain suppressed until the hold closes.
        struct ViewportPaneHost {
            pane: Option<WheelPane>,
        }
        impl Render for ViewportPaneHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let Some(pane) = &self.pane else {
                    return div().into_any_element();
                };
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    icon_font: None,
                    copy_on_select: false,
                };
                div()
                    .w(px(300.))
                    .h(px(200.))
                    .child(super::super::viewport::TerminalViewportElement::new(
                        TerminalElement::new(
                            Arc::clone(&pane.terminal),
                            pane.interaction.clone(),
                            pane.input.clone(),
                            pane.focus.clone(),
                            true,
                            true,
                            style,
                        ),
                    ))
                    .into_any_element()
            }
        }

        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[H\x1b_Ga=d,d=A,q=2\x1b\\",
            |t| t.viewport_snapshot().image_placements().is_empty(),
        );
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0,
            "cache empty before schedule_decode frozen-hold race",
        );

        let pane_a = visual.update(|_, cx| wheel_pane_app(cx, &terminal));
        let pane_b = visual.update(|_, cx| wheel_pane_app(cx, &terminal));
        let win_a = cx.add_window(|_, _| ViewportPaneHost { pane: Some(pane_a) });
        let win_b = cx.add_window(|_, _| ViewportPaneHost { pane: Some(pane_b) });
        let mut visual_a = VisualTestContext::from_window(win_a.into(), &cx);
        let mut visual_b = VisualTestContext::from_window(win_b.into(), &cx);
        visual_a.simulate_resize(gpui::size(px(320.), px(220.)));
        visual_b.simulate_resize(gpui::size(px(320.), px(220.)));
        paint_window(&mut visual_a, win_a);
        paint_window(&mut visual_b, win_b);

        let img80_a = STANDARD.encode([10u8, 200, 150, 255]);
        emit_output(
            &runtime,
            &terminal,
            format!("\x1b_Ga=T,i=80,f=32,s=1,v=1,c=2,r=1,C=1,q=2;{img80_a}\x1b\\").as_bytes(),
            |t| {
                t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 80)
            },
        );
        let gen80_a = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 80)
            .unwrap()
            .image_generation;
        // Release the last viewer lease to evict textures from CPU/GPU cache,
        // open DECSET 2026 while hidden (capturing frozen_viewport with gen80_a),
        // then return visibility during the hold so both windows prepaint the
        // exact same uncached frozen image while the observer stays attached.
        lease.take();
        wait_for_texture_state(
            &mut visual_b,
            &store,
            || store.cached_image(mirror_id, (80, gen80_a)).is_none(),
            "dropping last viewer lease must clear cached gen80_a",
        );
        emit_output(&runtime, &terminal, b"\x1b[?2026h", |t| t.is_render_held());
        lease = Some(terminal.view());
        // Serialize behind VisibilityChanged { visible: true } so the mirror has
        // finished committing frozen_hold_keys while leaving gen80_a uncached.
        assert!(terminal.live_image_keys().contains(&(80, gen80_a)));
        assert!(store.cached_image(mirror_id, (80, gen80_a)).is_none());

        let post_read_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let post_read_flag = Arc::clone(&post_read_ran);
        let pr_runtime = Arc::clone(&runtime);
        let pr_terminal = Arc::clone(&terminal);
        let img80_b = STANDARD.encode([220u8, 30, 40, 255]);
        store.set_post_read_hook(Some(Arc::new(move |(id, generation)| {
            if id != 80 || generation != gen80_a {
                return;
            }
            post_read_flag.store(true, std::sync::atomic::Ordering::Release);
            let cmd = format!("\x1b_Ga=T,i=80,f=32,s=1,v=1,c=2,r=1,C=1,q=2;{img80_b}\x1b\\");
            pr_runtime.outputs.lock().unwrap()[pr_terminal.session_id()]
                .send(RuntimeOutput::Stream(cmd.into_bytes()))
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !(pr_terminal.is_render_held()
                && pr_terminal
                    .live_image_keys()
                    .iter()
                    .any(|&(lid, lgen)| lid == 80 && lgen != gen80_a))
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "held replacement for i=80 did not reach mirror before live_image_keys"
                );
                std::thread::yield_now();
            }
            let live_after = pr_terminal.live_image_keys();
            assert!(!live_after.contains(&(80, gen80_a)));
        })));

        // Window A prepaints first and schedules the background decode; Window B
        // prepaints the same uncached image while it is in-flight and skips scheduling.
        paint_window(&mut visual_a, win_a);
        paint_window(&mut visual_b, win_b);

        // Close the initiating pane/window BEFORE decode completes so its
        // weak interaction notification has no live recipient.
        win_a
            .update(&mut visual_a, |host, win, _| {
                host.pane = None;
                win.remove_window();
            })
            .unwrap();
        let _ = visual_b.update(|_, cx| take_paint_trace(cx));

        // Do NOT call paint_window on win_b: let mirror-scoped invalidation drive
        // win_b's automatic repaint of exact frozen gen80_a during the open hold.
        let win_b_handle: gpui::AnyWindowHandle = win_b.into();
        let auto_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let seq = store.state_seq();
            visual_b.run_until_parked();
            let trace = visual_b.update(|_, cx| take_paint_trace(cx));
            if trace.iter().any(|ev| {
                matches!(
                    ev,
                    PaintEvent::Image {
                        window,
                        image_id: 80,
                        generation,
                        is_fallback: false,
                        ..
                    } if *window == win_b_handle && *generation == gen80_a
                )
            }) {
                break;
            }
            let now = std::time::Instant::now();
            assert!(
                now < auto_deadline,
                "surviving TerminalViewport window must automatically repaint exact frozen gen {gen80_a} during hold after initiating pane closes (post_read_ran={}, cached={})",
                post_read_ran.load(std::sync::atomic::Ordering::Acquire),
                store.cached_image(mirror_id, (80, gen80_a)).is_some(),
            );
            let _ = store.wait_for_state_change(seq, auto_deadline.saturating_duration_since(now));
        }
        assert!(post_read_ran.load(std::sync::atomic::Ordering::Acquire));
        store.set_post_read_hook(None);

        // Held VT updates remain suppressed while DECSET 2026 stays open.
        let img80_c = STANDARD.encode([90u8, 40, 210, 255]);
        emit_output(
            &runtime,
            &terminal,
            format!("\x1b_Ga=T,i=80,f=32,s=1,v=1,c=2,r=1,C=1,q=2;{img80_c}\x1b\\").as_bytes(),
            |t| {
                t.is_render_held()
                    && t.live_image_keys()
                        .iter()
                        .any(|&(lid, lgen)| lid == 80 && lgen > gen80_a + 1)
            },
        );
        visual_b.run_until_parked();
        let held_trace = visual_b.update(|_, cx| take_paint_trace(cx));
        assert!(
            !held_trace.iter().any(|ev| matches!(
                ev,
                PaintEvent::Image {
                    image_id: 80,
                    generation,
                    ..
                } if *generation != gen80_a
            )),
            "held replacement must stay suppressed while DECSET 2026 is open: {held_trace:?}"
        );

        // Close hold: replacement paints cleanly and gen80_a retires.
        emit_output(&runtime, &terminal, b"\x1b[?2026l", |t| {
            !t.is_render_held()
                && t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 80 && p.image_generation != gen80_a)
        });
        let gen80_final = terminal
            .viewport_snapshot()
            .image_placements()
            .iter()
            .find(|p| p.image_id == 80)
            .unwrap()
            .image_generation;
        let _ = visual_b.update(|_, cx| take_paint_trace(cx));
        paint_window(&mut visual_b, win_b);
        let post_hold_80_trace = visual_b.update(|_, cx| take_paint_trace(cx));
        assert!(
            post_hold_80_trace.iter().any(|ev| matches!(
                ev,
                PaintEvent::Image {
                    window,
                    image_id: 80,
                    generation,
                    is_fallback: false,
                    ..
                } if *window == win_b_handle && *generation == gen80_final
            )),
            "replacement {gen80_final} must paint cleanly after hold closes: {post_hold_80_trace:?}"
        );
        // Also repaint main host window so no extra window still pins gen80_a.
        paint_window(&mut visual, window);
        wait_for_texture_state(
            &mut visual_b,
            &store,
            || {
                store.cached_image(mirror_id, (80, gen80_a)).is_none()
                    && store.atlas_drop_count((80, gen80_a)) >= 1
            },
            "gen80_a must retire cleanly once gen80_final paints after hold close",
        );
        win_b
            .update(&mut visual_b, |host, win, _| {
                host.pane = None;
                win.remove_window();
            })
            .unwrap();
        visual.run_until_parked();

        // 4. Async schedule_decode completing AFTER the last viewer leaves (with viewport_dirty set)
        //    must not block the foreground or insert any texture.
        terminal.set_graphics_observer(None);
        let shared_lease = Arc::new(Mutex::new(lease.take()));
        let hook_lease = Arc::clone(&shared_lease);
        let hook_runtime = Arc::clone(&runtime);
        let hook_terminal = Arc::clone(&terminal);
        let hook_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_ran_flag = Arc::clone(&hook_ran);
        store.set_decode_hook(Some(Arc::new(move |(id, _)| {
            if id != 70 {
                return;
            }
            hook_ran_flag.store(true, std::sync::atomic::Ordering::Release);
            // Drop the last viewer lease while background decode is running, then emit
            // hidden output so `viewport_dirty` becomes true before foreground completion runs.
            let _ = hook_lease.lock().unwrap().take();
            assert_eq!(hook_terminal.viewer_count(), 0);
            let before_seq = hook_terminal.output_activity().last_seq;
            hook_runtime.outputs.lock().unwrap()[hook_terminal.session_id()]
                .send(RuntimeOutput::Stream(b"hidden-dirty-output\r\n".to_vec()))
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while hook_terminal.output_activity().last_seq == before_seq {
                assert!(
                    std::time::Instant::now() < deadline,
                    "hidden output did not advance mirror seq"
                );
                std::thread::yield_now();
            }
        })));
        let img70_px = STANDARD.encode([1u8, 2, 3, 255]);
        emit_output(
            &runtime,
            &terminal,
            format!("\x1b[2J\x1b[H\x1b_Ga=T,i=70,f=32,s=1,v=1,c=2,r=1,C=1,q=2;{img70_px}\x1b\\")
                .as_bytes(),
            |t| {
                t.viewport_snapshot()
                    .image_placements()
                    .iter()
                    .any(|p| p.image_id == 70)
            },
        );
        let snap70 = terminal.viewport_snapshot();
        let draw_grid = DeviceGrid::new(draw_bounds.origin, 10, 20, 30, 10, 1.0);
        let (_, missing70, _guard70) =
            store.prepare_paint_bands(mirror_id, pane_key, &snap70, draw_bounds, draw_grid);
        assert!(missing70.iter().any(|m| m.image_id == 70));
        drop(_guard70);
        let seq_before = store.state_seq();
        visual.update(|_, cx| {
            store.schedule_decode(&terminal, &interaction, missing70, cx);
        });
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                hook_ran.load(std::sync::atomic::Ordering::Acquire)
                    && store.state_seq() != seq_before
                    && store.cached_count(mirror_id) == 0
            },
            "decode completing after last viewer leaves must not insert textures or block",
        );
        assert_eq!(terminal.viewer_count(), 0);
        store.set_decode_hook(None);
    }

    #[test]
    fn sgr_pixels_mouse_and_unpressed_mode_1003_hover_and_scale_change_resize() {
        use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent};

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let left_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let right_terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let _left_view = left_terminal.view();
        let _right_view = right_terminal.view();

        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let (left, right) = (
            wheel_pane(&mut cx, &left_terminal),
            wheel_pane(&mut cx, &right_terminal),
        );
        let window = cx.add_window(|_, _| WheelHost {
            left,
            right,
            left_interactive: true,
            right_interactive: true,
            right_scrollable: true,
            font_size: 14.,
            gap: 20.,
            line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
            copy_on_select: false,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(300.)));
        let left_bounds = visual.debug_bounds("WHEEL_LEFT").unwrap();
        let right_bounds = visual.debug_bounds("WHEEL_RIGHT").unwrap();

        // 1. Verify PTY receives real non-zero device-pixel cell sizes from prepaint.
        let left_id = left_terminal.session_id().to_owned();
        let (_, _, _, cw, ch) = runtime.wait_for_resize(|r| r.0 == left_id && r.3 > 0 && r.4 > 0);
        assert!(
            cw > 0 && ch > 0,
            "expected non-zero cell size, got {cw}x{ch}"
        );
        let expected_rows = window
            .read_with(&visual, |host, cx| host.left.interaction.read(cx).pane_size)
            .unwrap()
            .unwrap()
            .rows;
        wait_for_rows(&left_terminal, expected_rows);

        // 2. Enable mode 1003 (any-event motion) + 1006 (SGR) + 1016 (SGR-Pixels).
        emit_output(
            &runtime,
            &left_terminal,
            b"\x1b[?1003h\x1b[?1006h\x1b[?1016h",
            |t| t.mode().contains(TermMode::MOUSE_MOTION) && t.sgr_pixels(),
        );

        let p0 = point(left_bounds.left() + px(15.), left_bounds.top() + px(16.));
        let p1 = point(left_bounds.left() + px(18.), left_bounds.top() + px(16.));
        let outside = point(right_bounds.left() + px(20.), right_bounds.top() + px(20.));

        // Unpressed hover inside left pane emits zero-based SGR-Pixels motion (\x1b[<35;X;YM).
        let before = runtime.writes.lock().unwrap().len();
        visual.simulate_mouse_move(p0, None, Modifiers::default());
        runtime.wait_for_writes(before + 1);
        let hover0 = String::from_utf8(runtime.writes.lock().unwrap()[before].1.clone()).unwrap();
        assert!(
            hover0.starts_with("\x1b[<35;") && hover0.ends_with('M'),
            "hover0={hover0:?}"
        );

        // Moving to exact same position does not emit a duplicate hover event.
        visual.simulate_mouse_move(p0, None, Modifiers::default());
        visual.run_until_parked();
        assert_eq!(runtime.writes.lock().unwrap().len(), before + 1);

        // Moving 3px within the same cell emits a new pixel coordinate (sub-cell tracking).
        visual.simulate_mouse_move(p1, None, Modifiers::default());
        runtime.wait_for_writes(before + 2);
        let hover1 =
            String::from_utf8(runtime.writes.lock().unwrap()[before + 1].1.clone()).unwrap();
        assert_ne!(
            hover0, hover1,
            "sub-cell hover move must change pixel report"
        );

        // Shift bypasses hover reporting.
        visual.simulate_mouse_move(p0, None, Modifiers::shift());
        visual.run_until_parked();
        assert_eq!(runtime.writes.lock().unwrap().len(), before + 2);

        // Moving onto the right pane does not emit hover motion for the left pane.
        visual.simulate_mouse_move(outside, None, Modifiers::default());
        visual.run_until_parked();
        let left_writes_after_outside = runtime
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| id == &left_id)
            .count();
        assert_eq!(left_writes_after_outside, before + 2);

        // Press, sub-cell drag, release, and wheel under 1016 report pixel coordinates.
        let before_drag = runtime.writes.lock().unwrap().len();
        visual.simulate_mouse_down(p0, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(p1, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(p1, MouseButton::Left, Modifiers::default());
        runtime.wait_for_writes(before_drag + 3);
        let press =
            String::from_utf8(runtime.writes.lock().unwrap()[before_drag].1.clone()).unwrap();
        let drag =
            String::from_utf8(runtime.writes.lock().unwrap()[before_drag + 1].1.clone()).unwrap();
        let release =
            String::from_utf8(runtime.writes.lock().unwrap()[before_drag + 2].1.clone()).unwrap();
        assert!(
            press.starts_with("\x1b[<0;") && press.ends_with('M'),
            "press={press:?}"
        );
        assert!(
            drag.starts_with("\x1b[<32;") && drag.ends_with('M'),
            "drag={drag:?}"
        );
        assert!(
            release.starts_with("\x1b[<0;") && release.ends_with('m'),
            "release={release:?}"
        );
        assert_ne!(
            press.trim_start_matches("\x1b[<0;").trim_end_matches('M'),
            drag.trim_start_matches("\x1b[<32;").trim_end_matches('M'),
            "sub-cell drag must report updated pixel coordinates"
        );

        let before_wheel = runtime.writes.lock().unwrap().len();
        visual.simulate_event(ScrollEvent {
            position: p1,
            delta: ScrollDelta::Lines(point(0., -1.)),
            ..Default::default()
        });
        runtime.wait_for_writes(before_wheel + 1);
        let wheel =
            String::from_utf8(runtime.writes.lock().unwrap()[before_wheel].1.clone()).unwrap();
        assert!(
            wheel.starts_with("\x1b[<65;") && wheel.ends_with('M'),
            "wheel={wheel:?}"
        );

        // Disabling 1003 stops unpressed hover reports while keeping press/release working.
        emit_output(&runtime, &left_terminal, b"\x1b[?1003l\x1b[?1016l", |t| {
            !t.mode().contains(TermMode::MOUSE_MOTION) && !t.sgr_pixels()
        });
        let before_no_1003 = runtime.writes.lock().unwrap().len();
        visual.simulate_mouse_move(p0, None, Modifiers::default());
        visual.run_until_parked();
        assert_eq!(runtime.writes.lock().unwrap().len(), before_no_1003);

        // 3. Scale-factor-only change (1.0 -> 2.0) keeps identical cols/rows yet pushes a resize
        //    with doubled device-pixel cell dimensions.
        let s1 = runner_app::terminal_resize::terminal_grid_size(240., 160., 8., 16., 1.0).unwrap();
        let s2 = runner_app::terminal_resize::terminal_grid_size(240., 160., 8., 16., 2.0).unwrap();
        assert_eq!((s1.cols, s1.rows), (s2.cols, s2.rows));
        assert_eq!(
            (s2.cell_width, s2.cell_height),
            (s1.cell_width * 2, s1.cell_height * 2)
        );
        let mut remote_state = runner_app::terminal_resize::RemoteZeroCellState::default();
        assert_eq!(
            runner_app::terminal_resize::resolve_size_push(
                Some(s2),
                s1.cols,
                s1.rows,
                (s1.cell_width, s1.cell_height),
                false,
                true,
                true,
                1,
                1,
                &mut remote_state,
            ),
            runner_app::terminal_resize::SizePushVerdict::Push(s2),
            "scale-only change must push resize even when cols/rows stay identical"
        );
    }

    #[derive(Clone)]
    struct CapturedAsciiSpan {
        row: usize,
        col: usize,
        x_offset_dp: i32,
        text: String,
        runs: Vec<gpui::TextRun>,
        colors: Vec<gpui::Hsla>,
        layout: Arc<gpui::LineLayout>,
        baseline_dp: i32,
    }

    #[derive(Clone)]
    struct CapturedSingleCell {
        row: usize,
        col: usize,
        x_offset_dp: i32,
        layout: Arc<gpui::LineLayout>,
        color: gpui::Hsla,
    }

    #[derive(Clone)]
    struct CapturedMarkedText {
        origin: gpui::Point<gpui::Pixels>,
        quad_bounds: Bounds<gpui::Pixels>,
        width_dp: i32,
        line_width: gpui::Pixels,
    }

    #[derive(Clone)]
    struct CapturedDecoration<S> {
        origin: gpui::Point<gpui::Pixels>,
        width: gpui::Pixels,
        style: S,
    }

    #[derive(Clone)]
    struct CapturedPrepaint {
        grid: DeviceGrid,
        pane_bounds: Bounds<gpui::Pixels>,
        backgrounds: Vec<(Bounds<gpui::Pixels>, gpui::Hsla)>,
        find_matches: Vec<Bounds<gpui::Pixels>>,
        find_current: Vec<Bounds<gpui::Pixels>>,
        selections: Vec<Bounds<gpui::Pixels>>,
        procedural_count: usize,
        procedural_bounds: Vec<Bounds<gpui::Pixels>>,
        ascii_spans: Vec<CapturedAsciiSpan>,
        non_ascii_cells: Vec<CapturedSingleCell>,
        underlines: Vec<CapturedDecoration<gpui::UnderlineStyle>>,
        strikethroughs: Vec<CapturedDecoration<gpui::StrikethroughStyle>>,
        cursor: Option<(Bounds<gpui::Pixels>, runner_terminal::CursorShape)>,
        cursor_text: Option<CapturedSingleCell>,
        cursor_cell: Option<Bounds<gpui::Pixels>>,
        marked_text: Option<CapturedMarkedText>,
    }

    struct CaptureTerminal {
        inner: TerminalElement,
        out: Arc<Mutex<Option<CapturedPrepaint>>>,
    }

    impl gpui::Element for CaptureTerminal {
        type RequestLayoutState = ();
        type PrepaintState = GridPrepaint;

        fn id(&self) -> Option<gpui::ElementId> {
            None
        }

        fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
            None
        }

        fn request_layout(
            &mut self,
            id: Option<&gpui::GlobalElementId>,
            inspector_id: Option<&gpui::InspectorElementId>,
            window: &mut Window,
            cx: &mut gpui::App,
        ) -> (gpui::LayoutId, ()) {
            self.inner.request_layout(id, inspector_id, window, cx)
        }

        fn prepaint(
            &mut self,
            id: Option<&gpui::GlobalElementId>,
            inspector_id: Option<&gpui::InspectorElementId>,
            bounds: Bounds<gpui::Pixels>,
            state: &mut (),
            window: &mut Window,
            cx: &mut gpui::App,
        ) -> GridPrepaint {
            let prepaint = self
                .inner
                .prepaint(id, inspector_id, bounds, state, window, cx);
            let captured = CapturedPrepaint {
                grid: prepaint.grid,
                pane_bounds: bounds,
                backgrounds: prepaint.backgrounds.clone(),
                find_matches: prepaint.find_matches.clone(),
                find_current: prepaint.find_current.clone(),
                selections: prepaint.selections.clone(),
                procedural_count: prepaint.procedural.len(),
                procedural_bounds: prepaint
                    .procedural
                    .iter()
                    .map(|cell| cell.bounds())
                    .collect(),
                ascii_spans: prepaint
                    .ascii_spans
                    .iter()
                    .map(|span| CapturedAsciiSpan {
                        row: span.row,
                        col: span.col,
                        x_offset_dp: span.x_offset_dp,
                        text: span.text.clone(),
                        runs: span.runs.clone(),
                        colors: span.colors.clone(),
                        layout: Arc::clone(&span.layout),
                        baseline_dp: span.baseline_dp,
                    })
                    .collect(),
                non_ascii_cells: prepaint
                    .non_ascii_cells
                    .iter()
                    .map(|cell| CapturedSingleCell {
                        row: cell.row,
                        col: cell.col,
                        x_offset_dp: cell.x_offset_dp,
                        layout: Arc::clone(&cell.layout),
                        color: cell.color,
                    })
                    .collect(),
                underlines: prepaint
                    .underlines
                    .iter()
                    .map(|u| CapturedDecoration {
                        origin: u.origin,
                        width: u.width,
                        style: u.style,
                    })
                    .collect(),
                strikethroughs: prepaint
                    .strikethroughs
                    .iter()
                    .map(|s| CapturedDecoration {
                        origin: s.origin,
                        width: s.width,
                        style: s.style,
                    })
                    .collect(),
                cursor: prepaint.cursor,
                cursor_text: prepaint
                    .cursor_text
                    .as_ref()
                    .map(|cell| CapturedSingleCell {
                        row: cell.row,
                        col: cell.col,
                        x_offset_dp: cell.x_offset_dp,
                        layout: Arc::clone(&cell.layout),
                        color: cell.color,
                    }),
                cursor_cell: prepaint.cursor_cell,
                marked_text: prepaint
                    .marked_text
                    .as_ref()
                    .map(|marked| CapturedMarkedText {
                        origin: marked.origin,
                        quad_bounds: marked.quad_bounds,
                        width_dp: marked.width_dp,
                        line_width: marked.line.width,
                    }),
            };
            *self.out.lock().unwrap() = Some(captured);
            prepaint
        }

        fn paint(
            &mut self,
            id: Option<&gpui::GlobalElementId>,
            inspector_id: Option<&gpui::InspectorElementId>,
            bounds: Bounds<gpui::Pixels>,
            state: &mut (),
            prepaint: &mut GridPrepaint,
            window: &mut Window,
            cx: &mut gpui::App,
        ) {
            self.inner
                .paint(id, inspector_id, bounds, state, prepaint, window, cx);
        }
    }

    struct CaptureHost {
        pane: WheelPane,
        captured: Arc<Mutex<Option<CapturedPrepaint>>>,
        pad_x: f32,
        pad_y: f32,
        pane_w: f32,
        pane_h: f32,
        font_size: f32,
        line_height_factor: f32,
        find: Option<Entity<super::super::TerminalFind>>,
    }

    impl Render for CaptureHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let style = TerminalStyle {
                palette: runner_terminal::palette::RUNNER,
                font: crate::app_settings::AppSettings::default()
                    .terminal_font_family
                    .font(cx),
                font_size: self.font_size,
                app_zoom: 1.,
                line_height_factor: self.line_height_factor,
                icon_font: None,
                copy_on_select: false,
            };
            let mut el = TerminalElement::new(
                Arc::clone(&self.pane.terminal),
                self.pane.interaction.clone(),
                self.pane.input.clone(),
                self.pane.focus.clone(),
                true,
                true,
                style,
            )
            .scrollable(true);
            if let Some(find) = &self.find {
                el = el.find(find.clone());
            }
            div()
                .size_full()
                .pl(px(self.pad_x))
                .pt(px(self.pad_y))
                .child(
                    div()
                        .debug_selector(|| "CAPTURE_PANE".to_owned())
                        .w(px(self.pane_w))
                        .h(px(self.pane_h))
                        .child(CaptureTerminal {
                            inner: el,
                            out: Arc::clone(&self.captured),
                        }),
                )
        }
    }

    fn snapshot_cell_char(terminal: &TerminalMirror, row: usize, col: usize) -> Option<char> {
        let snap = terminal.viewport_snapshot();
        snap.view()
            .visible_cells()
            .find(|c| c.viewport_row == row && c.viewport_col == col)
            .map(|c| c.c())
    }

    fn wait_for_pane_grid(
        visual: &mut VisualTestContext,
        window: gpui::WindowHandle<CaptureHost>,
        terminal: &TerminalMirror,
    ) -> runner_app::terminal_resize::TerminalGridSize {
        let target = window
            .read_with(visual, |host, cx| host.pane.interaction.read(cx).pane_size)
            .unwrap()
            .expect("TerminalElement::prepaint must record measured pane_size");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let snap = terminal.viewport_snapshot();
            if terminal.size() == (target.cols, target.rows)
                && snap.cols() == target.cols as usize
                && snap.rows() == target.rows as usize
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "terminal resize to {target:?} was not published: size={:?} snap={}x{}",
                terminal.size(),
                snap.cols(),
                snap.rows()
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window.update(visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();
        target
    }

    #[test]
    fn uniform_120_col_background_emits_one_grid_locked_quad() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.25,
            pad_y: 10.75,
            pane_w: 1120.,
            pane_h: 240.,
            font_size: 13.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(1200.), px(300.)));
        let target = wait_for_pane_grid(&mut visual, window, &terminal);
        assert!(
            target.cols >= 120,
            "pane must be wide enough for 120 cols, got {}",
            target.cols
        );
        let initial_snap = captured.lock().unwrap().clone().unwrap();
        assert_eq!(initial_snap.grid.cols, target.cols);
        assert_eq!(initial_snap.grid.rows, target.rows);

        let mut payload = String::from("\x1b[2J\x1b[H\x1b[48;2;58;59;63m");
        payload.push_str(&" ".repeat(120));
        payload.push_str("\x1b[0m\r\n");
        // Row 1: two adjacent differently-colored 60-col statusline spans.
        payload.push_str("\x1b[48;2;40;80;120m");
        payload.push_str(&"A".repeat(60));
        payload.push_str("\x1b[48;2;120;80;40m");
        payload.push_str(&"B".repeat(60));
        payload.push_str("\x1b[0m");
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            snapshot_cell_char(t, 1, 119) == Some('B')
        });
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();

        let snap = captured.lock().unwrap().clone().unwrap();
        let row0_top = snap.grid.dp_to_px(snap.grid.row_y_dp(0));
        let row1_top = snap.grid.dp_to_px(snap.grid.row_y_dp(1));
        let row0_bgs: Vec<_> = snap
            .backgrounds
            .iter()
            .filter(|(b, _)| b.top() == row0_top)
            .collect();
        assert_eq!(
            row0_bgs.len(),
            1,
            "120-col uniform background row must merge into exactly 1 quad, got {}",
            row0_bgs.len()
        );
        let expected_row0 = snap.grid.span_bounds(0, 0, 120);
        assert_eq!(row0_bgs[0].0, expected_row0);

        let row1_bgs: Vec<_> = snap
            .backgrounds
            .iter()
            .filter(|(b, _)| b.top() == row1_top)
            .collect();
        assert_eq!(row1_bgs.len(), 2);
        assert_eq!(row1_bgs[0].0, snap.grid.span_bounds(1, 0, 60));
        assert_eq!(row1_bgs[1].0, snap.grid.span_bounds(1, 60, 120));
        // Exact integer device-pixel boundary between adjacent differently-colored spans.
        let left_right_dp =
            round_half_toward_zero(f32::from(row1_bgs[0].0.right()) * snap.grid.scale_factor)
                as i32;
        let right_left_dp =
            round_half_toward_zero(f32::from(row1_bgs[1].0.left()) * snap.grid.scale_factor) as i32;
        assert_eq!(left_right_dp, right_left_dp);
    }

    #[test]
    fn option_c_ascii_spans_preserve_font_only_runs_cache_keys_clusters_and_colors() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let find_focus = pane.focus.clone();
        let find =
            cx.new(|cx| super::super::TerminalFind::new(Arc::clone(&terminal), find_focus, cx));
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 640.,
            pane_h: 200.,
            font_size: 14.,
            line_height_factor: 1.4,
            find: Some(find.clone()),
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(260.)));
        wait_for_pane_grid(&mut visual, window, &terminal);

        // Multi-color ASCII ligature sequence with two `->` occurrences: color
        // changes between `-` and `>` must NOT split the font-only TextRun or
        // invalidate GPUI's LineLayoutCache.
        let line = "\x1b[2J\x1b[H\x1b[31m-\x1b[32m> \x1b[33m===\x1b[0m -> != <= <> := ::\r\n";
        emit_output(&runtime, &terminal, line.as_bytes(), |t| {
            snapshot_cell_char(t, 0, 23) == Some(':')
        });
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();
        let snap_before = captured.lock().unwrap().clone().unwrap();

        let arrow_before = snap_before
            .ascii_spans
            .iter()
            .find(|s| s.row == 0 && s.col == 0)
            .expect("expected `->` ASCII span at col 0");
        assert_eq!(arrow_before.text, "->");
        assert_eq!(
            arrow_before.runs.len(),
            1,
            "color changes inside `->` must stay a single font-only TextRun so calt ligatures survive"
        );
        assert_eq!(arrow_before.runs[0].len, 2);
        assert_eq!(arrow_before.runs[0].color, gpui::white());
        assert!(arrow_before.runs[0].underline.is_none());
        assert!(arrow_before.runs[0].strikethrough.is_none());
        assert_eq!(arrow_before.colors.len(), 2);
        assert_ne!(
            arrow_before.colors[0], arrow_before.colors[1],
            "per-cell colors must remain distinct in O(1) side vector"
        );

        let eq_before = snap_before
            .ascii_spans
            .iter()
            .find(|s| s.row == 0 && s.col == 3)
            .expect("expected `===` ASCII span at col 3");
        assert_eq!(eq_before.text, "===");
        assert_eq!(eq_before.runs.len(), 1);

        // Change only foreground colors on `->` (SGR 34/35): font-only runs
        // stay identical and GPUI's LineLayoutCache hands back the exact same
        // Arc<LineLayout> without re-shaping.
        let initial_fg = terminal
            .viewport_snapshot()
            .view()
            .visible_cells()
            .find(|c| c.viewport_row == 0 && c.viewport_col == 0)
            .unwrap()
            .fg();
        emit_output(&runtime, &terminal, b"\x1b[H\x1b[34m-\x1b[35m>\r\n", |t| {
            let snap = t.viewport_snapshot();
            snap.view()
                .visible_cells()
                .find(|c| c.viewport_row == 0 && c.viewport_col == 0)
                .is_some_and(|c| c.fg() != initial_fg)
        });
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();
        let snap_after = captured.lock().unwrap().clone().unwrap();
        let arrow_after = snap_after
            .ascii_spans
            .iter()
            .find(|s| s.row == 0 && s.col == 0)
            .unwrap();
        assert_eq!(arrow_after.runs, arrow_before.runs);
        assert!(
            Arc::ptr_eq(&arrow_before.layout, &arrow_after.layout),
            "changing only cell colors must hit GPUI's LineLayoutCache with zero re-shaping"
        );
        assert_ne!(arrow_after.colors, arrow_before.colors);

        // Open Find for `->`: non-current match keeps identical font-only run
        // and hits LineLayoutCache; current match bolds its font cleanly; both
        // emit exact DeviceGrid span bounds.
        window
            .update(&mut visual, |_, window, cx| {
                super::super::find::tests::open_with_query(&find, "->", window, cx);
                cx.notify();
            })
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            visual.run_until_parked();
            window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            let snap_find = captured.lock().unwrap().clone().unwrap();
            if !snap_find.find_current.is_empty() && !snap_find.find_matches.is_empty() {
                assert_eq!(snap_find.find_current.len(), 1);
                assert_eq!(snap_find.find_matches.len(), 1);
                let match_col0 = snap_find.grid.span_bounds(0, 0, 2);
                let match_col7 = snap_find.grid.span_bounds(0, 7, 9);
                assert!(
                    (snap_find.find_current[0] == match_col0
                        && snap_find.find_matches[0] == match_col7)
                        || (snap_find.find_current[0] == match_col7
                            && snap_find.find_matches[0] == match_col0),
                    "find quads must project onto exact DeviceGrid span bounds"
                );
                let non_current_col = if snap_find.find_matches[0] == match_col0 {
                    0
                } else {
                    7
                };
                let non_current_span = snap_find
                    .ascii_spans
                    .iter()
                    .find(|s| s.row == 0 && s.col == non_current_col)
                    .unwrap();
                assert!(
                    Arc::ptr_eq(&arrow_before.layout, &non_current_span.layout),
                    "non-current find match must not bust LineLayoutCache"
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "find highlights did not appear"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // Multi-glyph same-index cluster & GPOS vertical offset preservation:
        let grid = DeviceGrid::new(point(px(10.), px(20.)), 11, 21, 80, 24, 1.25);
        let red = gpui::hsla(0., 1., 0.5, 1.);
        let green = gpui::hsla(0.33, 1., 0.5, 1.);
        let blue = gpui::hsla(0.66, 1., 0.5, 1.);
        let synthetic_layout = Arc::new(gpui::LineLayout {
            font_size: px(14.),
            width: px(30.),
            ascent: px(12.),
            descent: px(4.),
            len: 3,
            runs: vec![gpui::ShapedRun {
                font_id: gpui::FontId(1),
                glyphs: gpui::ShapedGlyphs::from_vec(vec![
                    gpui::ShapedGlyph {
                        id: gpui::GlyphId(10),
                        position: point(px(0.), px(0.)),
                        index: 0,
                        is_emoji: false,
                    },
                    gpui::ShapedGlyph {
                        id: gpui::GlyphId(20),
                        position: point(px(10.), px(0.5)),
                        index: 1,
                        is_emoji: false,
                    },
                    gpui::ShapedGlyph {
                        id: gpui::GlyphId(21),
                        position: point(px(13.5), px(-2.5)),
                        index: 1,
                        is_emoji: false,
                    },
                    gpui::ShapedGlyph {
                        id: gpui::GlyphId(30),
                        position: point(px(21.), px(1.0)),
                        index: 2,
                        is_emoji: false,
                    },
                ]),
            }],
        });
        let synthetic_span = AsciiSpan {
            row: 2,
            col: 5,
            x_offset_dp: 0,
            layout: synthetic_layout,
            baseline_dp: 15,
            underline_y_dp: 17,
            strikethrough_y_dp: 11,
            colors: vec![red, green, blue],
            text: "abc".into(),
            runs: Vec::new(),
        };
        let positions: Vec<_> = ascii_span_glyph_positions(&synthetic_span, grid).collect();
        assert_eq!(positions.len(), 4);
        let base_y = grid.dp_to_px(grid.row_y_dp(2) + 15);
        assert_eq!(
            positions[0].3,
            point(grid.dp_to_px(grid.col_x_dp(5)), base_y)
        );
        assert_eq!(positions[0].4, red);
        // Cluster index 1, glyph 0 anchors at col 6 with +0.5 y offset.
        assert_eq!(
            positions[1].3,
            point(grid.dp_to_px(grid.col_x_dp(6)), base_y + px(0.5))
        );
        assert_eq!(positions[1].4, green);
        // Cluster index 1, glyph 1 preserves delta (13.5 - 10.0 = +3.5) and y = -2.5 without stacking.
        assert_eq!(
            positions[2].3,
            point(grid.dp_to_px(grid.col_x_dp(6)) + px(3.5), base_y + px(-2.5))
        );
        assert_eq!(positions[2].4, green);
        // Next cell index 2 locks back onto col 7 with +1.0 y offset.
        assert_eq!(
            positions[3].3,
            point(grid.dp_to_px(grid.col_x_dp(7)), base_y + px(1.0))
        );
        assert_eq!(positions[3].4, blue);
    }

    #[test]
    fn focused_block_cursor_isolates_ligature_cells_independent_of_blink() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 600.,
            pane_h: 180.,
            font_size: 14.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(640.), px(220.)));
        wait_for_pane_grid(&mut visual, window, &terminal);

        // Activate the window and focus the terminal so the real window-active
        // focus gate and cursor blink timer drive visible vs. hidden phases.
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();
        window
            .update(&mut visual, |host, window, cx| {
                host.pane.focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();

        let move_and_capture = |visual: &mut VisualTestContext, col: usize| -> CapturedPrepaint {
            let seq = format!("\x1b[2J\x1b[H\x1b[1 q-> ===\x1b[1;{}H", col + 1);
            emit_output(&runtime, &terminal, seq.as_bytes(), |t| {
                let snap = t.viewport_snapshot();
                let cursor = snap.view().cursor();
                cursor.point == GridPoint::new(Line(0), Column(col))
                    && cursor.shape == runner_terminal::CursorShape::Block
                    && cursor.blinking
                    && snapshot_cell_char(t, 0, 5) == Some('=')
            });
            window.update(visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            captured.lock().unwrap().clone().unwrap()
        };

        // Cursor on `-` (col 0) and `>` (col 1) of `->`, and every cell of `===` (cols 3, 4, 5).
        for (col, expected_spans) in [
            (0usize, vec![(0, "-"), (1, ">"), (3, "===")]),
            (1usize, vec![(0, "-"), (1, ">"), (3, "===")]),
            (3usize, vec![(0, "->"), (3, "="), (4, "==")]),
            (4usize, vec![(0, "->"), (3, "="), (4, "="), (5, "=")]),
            (5usize, vec![(0, "->"), (3, "=="), (5, "=")]),
        ] {
            let snap = move_and_capture(&mut visual, col);
            let row0: Vec<(usize, &str)> = snap
                .ascii_spans
                .iter()
                .filter(|s| s.row == 0)
                .map(|s| (s.col, s.text.as_str()))
                .collect();
            assert_eq!(
                row0, expected_spans,
                "focused block cursor at col {col} must isolate its cell from surrounding ligature spans"
            );
            let cursor_text = snap
                .cursor_text
                .as_ref()
                .expect("focused block cursor must shape contextless cursor_text");
            assert_eq!((cursor_text.row, cursor_text.col), (0, col));
            assert_eq!(cursor_text.layout.len, 1);
            assert_eq!(
                cursor_text.color,
                super::to_hsla(runner_terminal::palette::RUNNER.cursor_accent, 1.)
            );
            assert_eq!(snap.cursor_cell, Some(snap.grid.cell_bounds(0, col, 1)));
        }

        // Toggle blink OFF while focused on col 1 (`>`): assert the cursor
        // actually blinked off (`cursor.is_none()`) AND span isolation did NOT change!
        let snap_on = move_and_capture(&mut visual, 1);
        assert!(snap_on.cursor.is_some());
        visual
            .executor()
            .advance_clock(super::CURSOR_BLINK_INTERVAL);
        visual.run_until_parked();
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();
        let snap_off = captured.lock().unwrap().clone().unwrap();
        assert!(
            snap_off.cursor.is_none(),
            "blink-off frame must actually hide the cursor before comparing isolated spans"
        );
        let row0_off: Vec<(usize, &str)> = snap_off
            .ascii_spans
            .iter()
            .filter(|s| s.row == 0)
            .map(|s| (s.col, s.text.as_str()))
            .collect();
        assert_eq!(
            row0_off,
            vec![(0, "-"), (1, ">"), (3, "===")],
            "blink-off phase must preserve focused block cursor span isolation to prevent ligature flicker"
        );

        // Blur the pane: unfocused block cursor draws hollow outline, so ligature spans coalesce again.
        window
            .update(&mut visual, |_, window, cx| {
                window.blur(cx);
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        let snap_blurred = captured.lock().unwrap().clone().unwrap();
        let row0_blurred: Vec<(usize, &str)> = snap_blurred
            .ascii_spans
            .iter()
            .filter(|s| s.row == 0)
            .map(|s| (s.col, s.text.as_str()))
            .collect();
        assert_eq!(
            row0_blurred,
            vec![(0, "->"), (3, "===")],
            "unfocused terminal must not split ligature spans"
        );
    }

    #[test]
    fn grid_column_decorations_skip_hidden_keep_hovered_spaces_and_preserve_procedural_cells() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 640.,
            pane_h: 220.,
            font_size: 14.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(260.)));
        wait_for_pane_grid(&mut visual, window, &terminal);

        // Row 0: underlined "ab c" (cols 0..4), hidden+underlined+strikeout 'X' (col 4),
        // strikeout "yz" (cols 5..7), undercurl "w" (col 7)
        // Row 1: underlined procedural cells `─█` (cols 0..3)
        // Row 2: padded OSC-8 link `  docs/my plan.md  ` (cols 2..17)
        let payload = concat!(
            "\x1b[2J\x1b[H",
            "\x1b[4mab c\x1b[0m\x1b[4;8;9mX\x1b[0m\x1b[9myz\x1b[0m\x1b[4:3mw\x1b[0m\r\n",
            "\x1b[4m\u{2500}\u{2588}\u{e0b0}\x1b[0m\r\n",
            "  \x1b]8;;https://example.com\x1b\\docs/my plan.md\x1b]8;;\x1b\\  ",
        );
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            snapshot_cell_char(t, 2, 16) == Some('d')
        });

        // Hover over col 5, row 2 (`s` inside `docs/my plan.md`) so the link is underlined.
        let grid = captured.lock().unwrap().clone().unwrap().grid;
        let hover_pos = point(
            grid.dp_to_px(grid.col_x_dp(5) + i32::from(grid.cell_w_dp) / 2),
            grid.dp_to_px(grid.row_y_dp(2) + i32::from(grid.cell_h_dp) / 2),
        );
        visual.simulate_mouse_move(hover_pos, None, gpui::Modifiers::default());
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();

        let snap = captured.lock().unwrap().clone().unwrap();
        let cw = i32::from(snap.grid.cell_w_dp);

        // Row 0: `Flags::HIDDEN` at col 4 produces no glyph, no underline, no strikethrough.
        let row0_text: String = snap
            .ascii_spans
            .iter()
            .filter(|s| s.row == 0)
            .map(|s| s.text.as_str())
            .collect();
        assert!(!row0_text.contains('X'), "hidden cell must not be shaped");
        assert!(
            !snap
                .ascii_spans
                .iter()
                .filter(|s| s.row == 0)
                .any(|s| s.text.contains(' ')),
            "underlined space must not shape a dummy space glyph"
        );
        // Row 0 underline covers cols 0..4 (exact dp width 4 * cell_w_dp), NOT col 4.
        let row0_ul = snap
            .underlines
            .iter()
            .find(|u| {
                u.origin.x == snap.grid.dp_to_px(snap.grid.col_x_dp(0))
                    && u.origin.y < snap.grid.dp_to_px(snap.grid.row_y_dp(1))
            })
            .expect("expected row 0 underline for `ab c`");
        assert_eq!(row0_ul.width, snap.grid.dp_to_px(4 * cw));
        assert!(!row0_ul.style.wavy);
        let row0_curl = snap
            .underlines
            .iter()
            .find(|u| {
                u.origin.x == snap.grid.dp_to_px(snap.grid.col_x_dp(7))
                    && u.origin.y < snap.grid.dp_to_px(snap.grid.row_y_dp(1))
            })
            .expect("expected undercurl on col 7");
        assert!(row0_curl.style.wavy);
        assert_eq!(row0_curl.width, snap.grid.dp_to_px(cw));
        // Row 0 strikethrough covers only cols 5..7 (exact dp width 2 * cell_w_dp), NOT hidden col 4.
        assert_eq!(snap.strikethroughs.len(), 1);
        assert_eq!(
            snap.strikethroughs[0].origin.x,
            snap.grid.dp_to_px(snap.grid.col_x_dp(5))
        );
        assert_eq!(snap.strikethroughs[0].width, snap.grid.dp_to_px(2 * cw));
        assert!(snap.strikethroughs[0].style.color.is_some());

        // Row 1: underlined procedural cells stay procedural (`procedural_count == 3`, zero non-ASCII text)
        // while receiving a grid-column underline spanning cols 0..3.
        assert_eq!(
            snap.procedural_count, 3,
            "underlined procedural cells must remain procedural rather than falling back to font shaping"
        );
        assert!(
            snap.non_ascii_cells.iter().all(|c| c.row != 1),
            "underlined procedural cells must not fall back to non_ascii_cells"
        );
        let row1_ul = snap
            .underlines
            .iter()
            .find(|u| {
                u.origin.y >= snap.grid.dp_to_px(snap.grid.row_y_dp(1))
                    && u.origin.y < snap.grid.dp_to_px(snap.grid.row_y_dp(2))
            })
            .expect("expected grid underline over procedural cells on row 1");
        assert_eq!(row1_ul.origin.x, snap.grid.dp_to_px(snap.grid.col_x_dp(0)));
        assert_eq!(row1_ul.width, snap.grid.dp_to_px(3 * cw));

        // Row 2: hovered link emits ONE unbroken underline across cols 2..17 (15 cols),
        // excluding leading/trailing padding spaces and shaping no interior dummy space.
        let row2_uls: Vec<_> = snap
            .underlines
            .iter()
            .filter(|u| u.origin.y >= snap.grid.dp_to_px(snap.grid.row_y_dp(2)))
            .collect();
        assert_eq!(
            row2_uls.len(),
            1,
            "hovered link must emit one unbroken underline"
        );
        assert_eq!(
            row2_uls[0].origin.x,
            snap.grid.dp_to_px(snap.grid.col_x_dp(2))
        );
        assert_eq!(row2_uls[0].width, snap.grid.dp_to_px(15 * cw));
        let row2_spans: Vec<(usize, &str)> = snap
            .ascii_spans
            .iter()
            .filter(|s| s.row == 2)
            .map(|s| (s.col, s.text.as_str()))
            .collect();
        assert_eq!(
            row2_spans,
            vec![(2, "docs/my"), (10, "plan.md")],
            "hovered link interior space must not be shaped as a dummy space"
        );
    }

    #[test]
    fn non_ascii_cjk_combining_and_emoji_align_without_skewing_ascii() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 640.,
            pane_h: 200.,
            font_size: 14.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(240.)));
        wait_for_pane_grid(&mut visual, window, &terminal);

        // Col 0..2: wide CJK `中` (2 cols)
        // Col 2: combining `e` + U+0301 (1 col)
        // Col 3: text-presentation narrow symbol `⏺` (U+23FA, 1 col)
        // Next: VS16 emoji `⏺\u{fe0f}` (1 or 2 cols per terminal width) followed immediately by ASCII `OK`.
        let payload = "\x1b[2J\x1b[H\u{4e2d}e\u{0301}\u{23fa}\u{23fa}\u{fe0f}OK";
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            let snap = t.viewport_snapshot();
            snap.view()
                .visible_cells()
                .any(|c| c.viewport_row == 0 && c.viewport_col < 12 && c.c() == 'K')
        });
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();

        let snap = captured.lock().unwrap().clone().unwrap();
        let vp_snap = terminal.viewport_snapshot();
        let ok_col = vp_snap
            .view()
            .visible_cells()
            .find(|c| c.viewport_row == 0 && c.viewport_col < 12 && c.c() == 'O')
            .map(|c| c.viewport_col)
            .expect("expected ASCII `O` after non-ASCII cells");
        assert!(
            ok_col >= 5,
            "expected CJK(2) + é(1) + ⏺(1) + ⏺️(1..=2) before OK, got {ok_col}"
        );

        let non_ascii_cols: Vec<usize> = snap
            .non_ascii_cells
            .iter()
            .filter(|c| c.row == 0)
            .map(|c| c.col)
            .collect();
        assert_eq!(
            non_ascii_cols,
            vec![0, 2, 3, 4],
            "wide CJK, combining accent, narrow symbol, and VS16 emoji must each shape at their exact DeviceGrid columns"
        );
        let ok_span = snap
            .ascii_spans
            .iter()
            .find(|s| s.row == 0 && s.text == "OK")
            .expect("trailing ASCII `OK` must form its own span");
        assert_eq!(ok_span.col, ok_col);
        let ok_positions: Vec<_> = ascii_span_glyph_positions(
            &AsciiSpan {
                row: ok_span.row,
                col: ok_span.col,
                x_offset_dp: ok_span.x_offset_dp,
                layout: Arc::clone(&ok_span.layout),
                baseline_dp: ok_span.baseline_dp,
                underline_y_dp: 0,
                strikethrough_y_dp: 0,
                colors: ok_span.colors.clone(),
                text: ok_span.text.clone(),
                runs: ok_span.runs.clone(),
            },
            snap.grid,
        )
        .collect();
        assert_eq!(ok_positions.len(), 2);
        assert_eq!(
            ok_positions[0].3.x,
            snap.grid.dp_to_px(snap.grid.col_x_dp(ok_col))
        );
        assert_eq!(
            ok_positions[1].3.x,
            snap.grid.dp_to_px(snap.grid.col_x_dp(ok_col + 1))
        );
    }

    #[test]
    fn kitty_144x100_native_placement_maps_1_to_1_and_sgr_pixels_round_trips() {
        use super::super::graphics::TerminalTextureCache;
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::new(Mutex::new(None)),
            pad_x: 0.,
            pad_y: 0.,
            pane_w: 800.,
            pane_h: 500.,
            font_size: 15.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(800.), px(500.)));
        let store = visual.update(|_, cx| TerminalTextureCache::attach_mirror(&terminal, cx));
        let pane_key = (
            window.into(),
            window
                .read_with(&visual, |host, _| host.pane.interaction.entity_id())
                .unwrap(),
        );

        // Build a 144x100 RGB (`f=24`) alternating red/green 1-px vertical stripe image.
        let mut rgb = Vec::with_capacity(144 * 100 * 3);
        for _y in 0..100 {
            for x in 0..144 {
                if x % 2 == 0 {
                    rgb.extend_from_slice(&[255, 0, 0]);
                } else {
                    rgb.extend_from_slice(&[0, 255, 0]);
                }
            }
        }
        let encoded = STANDARD.encode(&rgb);

        for (scale, font_size, zoom, origin) in [
            (1.75f32, 15.0f32, 1.2f32, point(px(10.25), px(12.75))),
            (1.25f32, 13.0f32, 1.0f32, point(px(8.0), px(16.0))),
        ] {
            let em_advance = font_size * zoom * 0.6;
            let raw_line_height = font_size * zoom * 1.4;
            let measured =
                measure_terminal_grid(800., 500., em_advance, raw_line_height, scale).unwrap();
            let bounds = Bounds::new(origin, gpui::size(px(800.), px(500.)));
            let grid = DeviceGrid::from_bounds(
                bounds,
                em_advance,
                raw_line_height,
                scale,
                measured.cols,
                measured.rows,
            );
            assert_eq!(grid.cell_w_dp, measured.cell_width);
            assert_eq!(grid.cell_h_dp, measured.cell_height);

            // Resize mirror to the owning DeviceGrid's exact cell size, then transmit 144x100 RGB image.
            terminal.resize(
                measured.cols,
                measured.rows,
                measured.cell_width,
                measured.cell_height,
            );
            let cmd =
                format!("\x1b[2J\x1b[H\x1b_Ga=T,i=99,f=24,s=144,v=100,C=1,q=2;{encoded}\x1b\\");
            emit_output(&runtime, &terminal, cmd.as_bytes(), |t| {
                let snap = t.viewport_snapshot();
                snap.session_cell_size().width == measured.cell_width
                    && snap.session_cell_size().height == measured.cell_height
                    && snap.image_placements().iter().any(|p| p.image_id == 99)
            });
            let snap = terminal.viewport_snapshot();
            let (bands, _, _guard) =
                store.prepare_paint_bands(terminal.mirror_id(), pane_key, &snap, bounds, grid);
            let painted = bands[2]
                .iter()
                .find(|img| img.image_id == 99)
                .expect("expected 144x100 placement in band 2");

            // Exact 144x100 device-pixel projection under GPUI's round_half_toward_zero.
            let left_dp =
                round_half_toward_zero(f32::from(painted.dest_bounds.left()) * scale) as i32;
            let top_dp =
                round_half_toward_zero(f32::from(painted.dest_bounds.top()) * scale) as i32;
            let right_dp =
                round_half_toward_zero(f32::from(painted.dest_bounds.right()) * scale) as i32;
            let bottom_dp =
                round_half_toward_zero(f32::from(painted.dest_bounds.bottom()) * scale) as i32;
            assert_eq!(
                (right_dp - left_dp, bottom_dp - top_dp),
                (144, 100),
                "native 144x100 placement at scale={scale} zoom={zoom} must map 1:1 in device pixels"
            );
            assert_eq!(
                painted.image_bounds, painted.dest_bounds,
                "uncropped placement must return dest_bounds verbatim for GPUI fast path"
            );

            // SGR-Pixels (1016) & hit-testing round-trip exact pixel indices inside the 144x100 image.
            let session_cell = snap.session_cell_size();
            for (px_x, px_y) in [(0i32, 0i32), (1, 0), (71, 49), (143, 99)] {
                let pos = point(
                    grid.dp_to_px(grid.origin_x_dp + px_x),
                    grid.dp_to_px(grid.origin_y_dp + px_y),
                );
                assert_eq!(
                    grid.sgr_pixel_position(pos, session_cell),
                    (px_x as u32, px_y as u32),
                    "SGR-Pixels 1016 must round-trip exact pixel ({px_x}, {px_y}) at scale={scale}"
                );
                assert_eq!(
                    grid.viewport_cell(pos),
                    (
                        (px_x / i32::from(grid.cell_w_dp)) as usize,
                        (px_y / i32::from(grid.cell_h_dp)) as usize,
                    )
                );
            }

            // Mismatched remote viewer scales proportionally with finite non-zero bounds.
            let remote_grid = DeviceGrid::new(origin, 10, 20, measured.cols, measured.rows, scale);
            let (remote_bands, _, _remote_guard) = store.prepare_paint_bands(
                terminal.mirror_id(),
                pane_key,
                &snap,
                bounds,
                remote_grid,
            );
            let remote = remote_bands[2]
                .iter()
                .find(|img| img.image_id == 99)
                .unwrap();
            assert!(
                f32::from(remote.dest_bounds.size.width).is_finite()
                    && f32::from(remote.dest_bounds.size.width) > 0.
                    && f32::from(remote.dest_bounds.size.height).is_finite()
                    && f32::from(remote.dest_bounds.size.height) > 0.
            );
            assert_eq!(remote.image_bounds, remote.dest_bounds);
        }
    }

    #[test]
    fn shared_sizing_callers_match_terminal_element_across_scales_and_zooms() {
        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 12.25,
            pad_y: 7.75,
            pane_w: 513.,
            pane_h: 277.,
            font_size: 13. * 1.25,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(640.), px(360.)));

        let element_measured = window
            .read_with(&visual, |host, cx| host.pane.interaction.read(cx).pane_size)
            .unwrap()
            .expect("TerminalElement::prepaint must record pane_size");
        let helper_measured = visual.update(|window, cx| {
            let style = TerminalStyle {
                palette: runner_terminal::palette::RUNNER,
                font: crate::app_settings::AppSettings::default()
                    .terminal_font_family
                    .font(cx),
                font_size: 13. * 1.25,
                app_zoom: 1.25,
                line_height_factor: 1.4,
                icon_font: None,
                copy_on_select: false,
            };
            let pane_grid = measure_pane_grid(gpui::size(px(513.), px(277.)), &style, window)
                .expect("measure_pane_grid must match TerminalElement");
            // Also verify `terminal_resize::terminal_grid_size` delegates identically across scales.
            let font_id = window.text_system().resolve_font(&style.font);
            let cell_w = f32::from(
                window
                    .text_system()
                    .em_advance(font_id, px(style.font_size))
                    .unwrap(),
            );
            for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
                let a = measure_terminal_grid(513., 277., cell_w, style.raw_line_height(), scale);
                let b = runner_app::terminal_resize::terminal_grid_size(
                    513.,
                    277.,
                    cell_w,
                    style.raw_line_height(),
                    scale,
                );
                assert_eq!(
                    a, b,
                    "resize.rs delegation must match grid.rs at scale={scale}"
                );
            }
            pane_grid
        });
        assert_eq!(element_measured, helper_measured);
    }

    #[test]
    fn decorations_use_per_layout_metrics_independent_of_unrelated_rows() {
        use std::borrow::Cow;

        struct MultiMetricTextSystem;

        impl MultiMetricTextSystem {
            fn metrics_for(
                font_id: gpui::FontId,
                text: &str,
                font_size: gpui::Pixels,
            ) -> (gpui::Pixels, gpui::Pixels) {
                if !text.is_ascii() {
                    (font_size * 1.05, font_size * 0.55)
                } else if font_id == gpui::FontId(2) {
                    (font_size * 1.15, font_size * 0.45)
                } else if font_id == gpui::FontId(3) {
                    (font_size * 0.90, font_size * 0.30)
                } else {
                    (font_size * 0.70, font_size * 0.15)
                }
            }
        }

        impl gpui::PlatformTextSystem for MultiMetricTextSystem {
            fn add_fonts(&self, _fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
                Ok(())
            }
            fn all_font_names(&self) -> Vec<String> {
                Vec::new()
            }
            fn font_id(&self, descriptor: &gpui::Font) -> anyhow::Result<gpui::FontId> {
                if descriptor.weight >= gpui::FontWeight::BOLD {
                    Ok(gpui::FontId(2))
                } else if descriptor.style == gpui::FontStyle::Italic {
                    Ok(gpui::FontId(3))
                } else {
                    Ok(gpui::FontId(1))
                }
            }
            fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
                gpui::NoopTextSystem::new().font_metrics(font_id)
            }
            fn typographic_bounds(
                &self,
                font_id: gpui::FontId,
                glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<Bounds<f32>> {
                gpui::NoopTextSystem::new().typographic_bounds(font_id, glyph_id)
            }
            fn advance(
                &self,
                font_id: gpui::FontId,
                glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<gpui::Size<f32>> {
                gpui::NoopTextSystem::new().advance(font_id, glyph_id)
            }
            fn glyph_for_char(&self, font_id: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
                gpui::NoopTextSystem::new().glyph_for_char(font_id, ch)
            }
            fn glyph_raster_bounds(
                &self,
                params: &gpui::RenderGlyphParams,
            ) -> anyhow::Result<Bounds<gpui::DevicePixels>> {
                gpui::NoopTextSystem::new().glyph_raster_bounds(params)
            }
            fn rasterize_glyph(
                &self,
                params: &gpui::RenderGlyphParams,
                raster_bounds: Bounds<gpui::DevicePixels>,
            ) -> anyhow::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
                gpui::NoopTextSystem::new().rasterize_glyph(params, raster_bounds)
            }
            fn layout_line(
                &self,
                text: &str,
                font_size: gpui::Pixels,
                runs: &[gpui::FontRun],
            ) -> gpui::LineLayout {
                let mut layout = gpui::NoopTextSystem::new().layout_line(text, font_size, runs);
                let mut max_ascent = px(0.);
                let mut max_descent = px(0.);
                for run in runs {
                    let (a, d) = Self::metrics_for(run.font_id, text, font_size);
                    max_ascent = max_ascent.max(a);
                    max_descent = max_descent.max(d);
                }
                layout.ascent = max_ascent;
                layout.descent = max_descent;
                layout
            }
            fn recommended_rendering_mode(
                &self,
                font_id: gpui::FontId,
                font_size: gpui::Pixels,
            ) -> gpui::TextRenderingMode {
                gpui::NoopTextSystem::new().recommended_rendering_mode(font_id, font_size)
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            Arc::new(MultiMetricTextSystem),
        );
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 640.,
            pane_h: 220.,
            font_size: 16.,
            line_height_factor: 1.5,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(260.)));
        wait_for_pane_grid(&mut visual, window, &terminal);

        // Row 0: unrelated BOLD text — must NOT shift row 1 or row 2 decorations.
        // Row 1 (underlined):
        //   cols 0..2: regular `ab` + col 2: space (`Base` == regular) -> merged 0..3
        //   cols 3..5: wide CJK `中` (non-ASCII metrics) -> separate 3..5
        //   cols 5..7: procedural `─█` (`Base`) + col 7: space (`Base`) -> merged 5..8
        //   cols 8..10: bold `XY` -> separate 8..10
        //   col 10: space (`Base`) -> separate 10..11
        //   cols 11..13: italic `zz` -> separate 11..13
        // Row 2 (strikethrough):
        //   cols 0..2: regular `ab` + col 2: space (`Base`) -> merged 0..3
        //   cols 3..5: wide CJK `中` -> separate 3..5
        //   cols 5..7: procedural `─` + space (`Base`) -> merged 5..7
        //   cols 7..9: bold `XY` -> separate 7..9
        let payload = concat!(
            "\x1b[2J\x1b[H",
            "\x1b[1mUNRELATED_BOLD_HEADER\x1b[0m\r\n",
            "\x1b[4mab \u{4e2d}\u{2500}\u{2588} \x1b[1mXY\x1b[22m \x1b[3mzz\x1b[0m\r\n",
            "\x1b[9mab \u{4e2d}\u{2500} \x1b[1mXY\x1b[0m",
        );
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            snapshot_cell_char(t, 2, 8) == Some('Y')
        });
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();

        let snap = captured.lock().unwrap().clone().unwrap();
        let grid = snap.grid;
        let cw = i32::from(grid.cell_w_dp);
        let cell_h_px = grid.cell_height_px();
        let font_size = px(16.);

        let expected_y = |font_id: gpui::FontId, sample: &str| -> (i32, i32) {
            let (ascent, descent) = MultiMetricTextSystem::metrics_for(font_id, sample, font_size);
            let dummy = gpui::LineLayout {
                font_size,
                width: px(10.),
                ascent,
                descent,
                runs: Vec::new(),
                len: sample.len(),
            };
            super::layout_decoration_offsets_dp(&dummy, cell_h_px, grid.scale_factor)
        };
        let (reg_ul, reg_st) = expected_y(gpui::FontId(1), "x");
        let (bold_ul, bold_st) = expected_y(gpui::FontId(2), "X");
        let (italic_ul, _) = expected_y(gpui::FontId(3), "z");
        let (cjk_ul, cjk_st) = expected_y(gpui::FontId(1), "\u{4e2d}");
        assert_ne!(reg_ul, bold_ul);
        assert_ne!(reg_ul, italic_ul);
        assert_ne!(reg_ul, cjk_ul);
        assert_ne!(reg_st, bold_st);
        assert_ne!(reg_st, cjk_st);

        let row1_uls: Vec<(gpui::Pixels, gpui::Pixels, gpui::Pixels)> = snap
            .underlines
            .iter()
            .map(|u| (u.origin.x, u.origin.y, u.width))
            .collect();
        let row1_y = |dy: i32| grid.dp_to_px(grid.row_y_dp(1) + dy);
        assert_eq!(
            row1_uls,
            vec![
                (
                    grid.dp_to_px(grid.col_x_dp(0)),
                    row1_y(reg_ul),
                    grid.dp_to_px(3 * cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(3)),
                    row1_y(cjk_ul),
                    grid.dp_to_px(2 * cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(5)),
                    row1_y(reg_ul),
                    grid.dp_to_px(3 * cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(8)),
                    row1_y(bold_ul),
                    grid.dp_to_px(2 * cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(10)),
                    row1_y(reg_ul),
                    grid.dp_to_px(cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(11)),
                    row1_y(italic_ul),
                    grid.dp_to_px(2 * cw)
                ),
            ],
            "each decorated layout must use its own metrics and include Y in the merge key"
        );

        let row2_sts: Vec<(gpui::Pixels, gpui::Pixels, gpui::Pixels)> = snap
            .strikethroughs
            .iter()
            .map(|s| (s.origin.x, s.origin.y, s.width))
            .collect();
        let row2_y = |dy: i32| grid.dp_to_px(grid.row_y_dp(2) + dy);
        assert_eq!(
            row2_sts,
            vec![
                (
                    grid.dp_to_px(grid.col_x_dp(0)),
                    row2_y(reg_st),
                    grid.dp_to_px(3 * cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(3)),
                    row2_y(cjk_st),
                    grid.dp_to_px(2 * cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(5)),
                    row2_y(reg_st),
                    grid.dp_to_px(2 * cw)
                ),
                (
                    grid.dp_to_px(grid.col_x_dp(7)),
                    row2_y(bold_st),
                    grid.dp_to_px(2 * cw)
                ),
            ],
            "strikethroughs must resolve per-layout Y and stay independent of unrelated bold row 0"
        );
    }

    #[test]
    fn direct_glyph_painters_cull_offscreen_glyphs_while_keeping_overhanging_ligatures() {
        use std::borrow::Cow;

        struct CountingTextSystem {
            rasterized: Arc<Mutex<Vec<gpui::GlyphId>>>,
        }

        impl gpui::PlatformTextSystem for CountingTextSystem {
            fn add_fonts(&self, _fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
                Ok(())
            }
            fn all_font_names(&self) -> Vec<String> {
                Vec::new()
            }
            fn font_id(&self, _descriptor: &gpui::Font) -> anyhow::Result<gpui::FontId> {
                Ok(gpui::FontId(1))
            }
            fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
                gpui::NoopTextSystem::new().font_metrics(font_id)
            }
            fn typographic_bounds(
                &self,
                font_id: gpui::FontId,
                glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<Bounds<f32>> {
                gpui::NoopTextSystem::new().typographic_bounds(font_id, glyph_id)
            }
            fn advance(
                &self,
                font_id: gpui::FontId,
                _glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<gpui::Size<f32>> {
                gpui::NoopTextSystem::new().advance(font_id, gpui::GlyphId(1))
            }
            fn glyph_for_char(&self, _font_id: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
                Some(gpui::GlyphId(ch as u32))
            }
            fn glyph_raster_bounds(
                &self,
                params: &gpui::RenderGlyphParams,
            ) -> anyhow::Result<Bounds<gpui::DevicePixels>> {
                self.rasterized.lock().unwrap().push(params.glyph_id);
                Ok(Bounds::new(
                    point(gpui::DevicePixels(0), gpui::DevicePixels(0)),
                    gpui::size(gpui::DevicePixels(8), gpui::DevicePixels(14)),
                ))
            }
            fn rasterize_glyph(
                &self,
                _params: &gpui::RenderGlyphParams,
                raster_bounds: Bounds<gpui::DevicePixels>,
            ) -> anyhow::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
                let len = (raster_bounds.size.width.0.max(0) * raster_bounds.size.height.0.max(0))
                    as usize;
                Ok((raster_bounds.size, vec![255; len]))
            }
            fn layout_line(
                &self,
                text: &str,
                font_size: gpui::Pixels,
                _runs: &[gpui::FontRun],
            ) -> gpui::LineLayout {
                let mut pos = px(0.);
                let em = font_size * 0.6;
                let mut glyphs = Vec::new();
                for (ix, c) in text.char_indices() {
                    glyphs.push(gpui::ShapedGlyph {
                        id: gpui::GlyphId(c as u32),
                        position: point(pos, px(0.)),
                        index: ix,
                        is_emoji: false,
                    });
                    pos += em;
                }
                gpui::LineLayout {
                    font_size,
                    width: pos,
                    ascent: font_size * 0.8,
                    descent: font_size * 0.2,
                    runs: vec![gpui::ShapedRun {
                        font_id: gpui::FontId(1),
                        glyphs: gpui::ShapedGlyphs::from_vec(glyphs),
                    }],
                    len: text.len(),
                }
            }
            fn recommended_rendering_mode(
                &self,
                font_id: gpui::FontId,
                font_size: gpui::Pixels,
            ) -> gpui::TextRenderingMode {
                gpui::NoopTextSystem::new().recommended_rendering_mode(font_id, font_size)
            }
        }

        struct ClippedNonOwnerHost {
            pane: WheelPane,
            clip_w: f32,
            clip_h: f32,
        }

        impl Render for ClippedNonOwnerHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 14.,
                    app_zoom: 1.,
                    line_height_factor: 1.4,
                    icon_font: None,
                    copy_on_select: false,
                };
                div().size_full().child(
                    div()
                        .w(px(self.clip_w))
                        .h(px(self.clip_h))
                        .overflow_hidden()
                        .child(TerminalElement::new(
                            Arc::clone(&self.pane.terminal),
                            self.pane.interaction.clone(),
                            self.pane.input.clone(),
                            self.pane.focus.clone(),
                            true,
                            false, // non-owner keeps the 80x24 snapshot larger than the clip box
                            style,
                        )),
                )
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();

        let rasterized = Arc::new(Mutex::new(Vec::new()));
        let mut cx = TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            Arc::new(CountingTextSystem {
                rasterized: Arc::clone(&rasterized),
            }),
        );
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);

        // Clip width = 80 px (~9 cells at 14 px -> cell_w ~= 8.5 px), clip height = 40 px (~2 rows).
        // Row 0: cols 0..4 `ABCD` (visible), cols 7..11 `===>` (anchored at col 10 just past
        //        the 80 px clip right edge; left overhang reaches into cols 7..9), col 55 `Z` (offscreen).
        // Row 18: offscreen ASCII `Q`, wide CJK `中`, and narrow symbol `⏺` (far below 40 px clip).
        let payload = concat!(
            "\x1b[2J\x1b[H",
            "ABCD   ===>",
            "\x1b[1;56HZ",
            "\x1b[19;1HQ\u{4e2d}\u{23fa}",
        );
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            snapshot_cell_char(t, 18, 0) == Some('Q')
        });

        let window = cx.add_window(|_, _| ClippedNonOwnerHost {
            pane,
            clip_w: 80.,
            clip_h: 40.,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(300.), px(200.)));
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();

        let painted = rasterized.lock().unwrap().clone();
        let has = |ch: char| painted.contains(&gpui::GlyphId(ch as u32));
        assert!(
            has('A') && has('B') && has('C') && has('D'),
            "visible row 0 ASCII must paint: {painted:?}"
        );
        assert!(
            has('>'),
            "ligature tail anchored just past clip right edge must NOT be culled so left overhang stays visible: {painted:?}"
        );
        assert!(
            !has('Z'),
            "far-right offscreen ASCII glyph must be culled before rasterization: {painted:?}"
        );
        assert!(
            !has('Q') && !has('\u{4e2d}') && !has('\u{23fa}'),
            "offscreen bottom-row ASCII/CJK/symbol glyphs must be culled before rasterization: {painted:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_jetbrains_mono_shapes_calt_ligatures_and_plain_block_cursor_glyphs() {
        use std::borrow::Cow;

        struct CoreTextJetBrainsTextSystem;

        impl CoreTextJetBrainsTextSystem {
            const CALT_DISABLED_BIT: usize = 0b100;

            fn face_for(font_id: gpui::FontId) -> font_kit::font::Font {
                // Matches `assets::JETBRAINS_MONO_FONTS` order:
                // 0 = Regular, 1 = Italic, 2 = Bold, 3 = BoldItalic.
                let idx = font_id.0 & 0b11;
                font_kit::font::Font::from_bytes(
                    Arc::new(crate::assets::JETBRAINS_MONO_FONTS[idx].to_vec()),
                    0,
                )
                .expect("bundled JetBrains Mono font must load")
            }

            fn ct_font_for(font_id: gpui::FontId, font_size: f64) -> core_text::font::CTFont {
                let base = Self::face_for(font_id)
                    .native_font()
                    .clone_with_font_size(font_size);
                if (font_id.0 & Self::CALT_DISABLED_BIT) == 0 {
                    return base;
                }
                use core_foundation::array::CFArray;
                use core_foundation::base::TCFType;
                use core_foundation::dictionary::CFDictionary;
                use core_foundation::number::CFNumber;
                use core_foundation::string::{CFString, CFStringRef};
                use core_text::font::{CTFont, CTFontRef};
                use core_text::font_descriptor::{
                    kCTFontFeatureSettingsAttribute, new_from_attributes, CTFontDescriptorRef,
                };

                #[link(name = "CoreText", kind = "framework")]
                unsafe extern "C" {
                    static kCTFontOpenTypeFeatureTag: CFStringRef;
                    static kCTFontOpenTypeFeatureValue: CFStringRef;
                    fn CTFontCreateCopyWithAttributes(
                        font: CTFontRef,
                        size: f64,
                        matrix: *const std::ffi::c_void,
                        attributes: CTFontDescriptorRef,
                    ) -> CTFontRef;
                }

                unsafe {
                    let tag_key = CFString::wrap_under_get_rule(kCTFontOpenTypeFeatureTag);
                    let val_key = CFString::wrap_under_get_rule(kCTFontOpenTypeFeatureValue);
                    let entry = CFDictionary::from_CFType_pairs(&[
                        (tag_key, CFString::new("calt").as_CFType()),
                        (val_key, CFNumber::from(0i32).as_CFType()),
                    ]);
                    let feature_array = CFArray::from_CFTypes(&[entry]);
                    let feature_key =
                        CFString::wrap_under_get_rule(kCTFontFeatureSettingsAttribute);
                    let desc = new_from_attributes(&CFDictionary::from_CFType_pairs(&[(
                        feature_key,
                        feature_array.as_CFType(),
                    )]));
                    let copied = CTFontCreateCopyWithAttributes(
                        base.as_concrete_TypeRef(),
                        font_size,
                        std::ptr::null(),
                        desc.as_concrete_TypeRef(),
                    );
                    CTFont::wrap_under_create_rule(copied)
                }
            }
        }

        impl gpui::PlatformTextSystem for CoreTextJetBrainsTextSystem {
            fn add_fonts(&self, _fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
                Ok(())
            }
            fn all_font_names(&self) -> Vec<String> {
                vec![crate::terminal::fonts::BUNDLED_FONT.to_owned()]
            }
            fn font_id(&self, descriptor: &gpui::Font) -> anyhow::Result<gpui::FontId> {
                if descriptor.family.as_ref() != crate::terminal::fonts::BUNDLED_FONT {
                    anyhow::bail!(
                        "expected bundled terminal font {}, got {}",
                        crate::terminal::fonts::BUNDLED_FONT,
                        descriptor.family
                    );
                }
                let bold = descriptor.weight >= gpui::FontWeight::BOLD;
                let italic = descriptor.style == gpui::FontStyle::Italic;
                let face_idx = match (bold, italic) {
                    (false, false) => 0,
                    (false, true) => 1,
                    (true, false) => 2,
                    (true, true) => 3,
                };
                let calt_off = if descriptor.features.is_calt_enabled() == Some(false) {
                    Self::CALT_DISABLED_BIT
                } else {
                    0
                };
                Ok(gpui::FontId(face_idx | calt_off))
            }
            fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
                let m = Self::face_for(font_id).metrics();
                gpui::FontMetrics {
                    units_per_em: m.units_per_em,
                    ascent: m.ascent,
                    descent: m.descent,
                    line_gap: m.line_gap,
                    underline_position: m.underline_position,
                    underline_thickness: m.underline_thickness,
                    cap_height: m.cap_height,
                    x_height: m.x_height,
                    bounding_box: Bounds::new(
                        point(m.bounding_box.origin_x(), m.bounding_box.origin_y()),
                        gpui::size(m.bounding_box.width(), m.bounding_box.height()),
                    ),
                }
            }
            fn typographic_bounds(
                &self,
                font_id: gpui::FontId,
                glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<Bounds<f32>> {
                gpui::NoopTextSystem::new().typographic_bounds(font_id, glyph_id)
            }
            fn advance(
                &self,
                font_id: gpui::FontId,
                glyph_id: gpui::GlyphId,
            ) -> anyhow::Result<gpui::Size<f32>> {
                let adv = Self::face_for(font_id)
                    .advance(glyph_id.0)
                    .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                Ok(gpui::size(adv.x(), adv.y()))
            }
            fn glyph_for_char(&self, font_id: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
                Self::face_for(font_id)
                    .glyph_for_char(ch)
                    .map(gpui::GlyphId)
            }
            fn glyph_raster_bounds(
                &self,
                params: &gpui::RenderGlyphParams,
            ) -> anyhow::Result<Bounds<gpui::DevicePixels>> {
                gpui::NoopTextSystem::new().glyph_raster_bounds(params)
            }
            fn rasterize_glyph(
                &self,
                params: &gpui::RenderGlyphParams,
                raster_bounds: Bounds<gpui::DevicePixels>,
            ) -> anyhow::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
                gpui::NoopTextSystem::new().rasterize_glyph(params, raster_bounds)
            }
            fn layout_line(
                &self,
                text: &str,
                font_size: gpui::Pixels,
                font_runs: &[gpui::FontRun],
            ) -> gpui::LineLayout {
                use core_foundation::attributed_string::CFMutableAttributedString;
                use core_foundation::base::{CFRange, TCFType};
                use core_foundation::string::CFString;
                use core_text::line::CTLine;
                use core_text::string_attributes::kCTFontAttributeName;

                let mut string = CFMutableAttributedString::new();
                let mut rest = text;
                let mut max_ascent = 0.0f32;
                let mut max_descent = 0.0f32;
                let mut break_ligature = false;
                for run in font_runs {
                    let (slice, tail) = rest.split_at(run.len);
                    rest = tail;
                    let utf16_start = string.char_len();
                    string.replace_str(&CFString::new(slice), CFRange::init(utf16_start, 0));
                    let utf16_end = string.char_len();
                    let len = utf16_end - utf16_start;
                    let face = Self::face_for(run.font_id);
                    let metrics = face.metrics();
                    let scale = f32::from(font_size) / metrics.units_per_em as f32;
                    max_ascent = max_ascent.max(metrics.ascent * scale);
                    max_descent = max_descent.max(-metrics.descent * scale);
                    let run_size = if break_ligature {
                        f32::from(font_size).next_up()
                    } else {
                        f32::from(font_size)
                    };
                    let ct_font = Self::ct_font_for(run.font_id, f64::from(run_size));
                    unsafe {
                        string.set_attribute(
                            CFRange::init(utf16_start, len),
                            kCTFontAttributeName,
                            &ct_font,
                        );
                    }
                    if len > 0 {
                        break_ligature = !break_ligature;
                    }
                }

                let line = CTLine::new_with_attributed_string(string.as_concrete_TypeRef());
                let mut utf16_to_utf8 = Vec::new();
                for (byte_ix, ch) in text.char_indices() {
                    for _ in 0..ch.len_utf16() {
                        utf16_to_utf8.push(byte_ix);
                    }
                }
                let mut runs = Vec::new();
                for run in line.glyph_runs().into_iter() {
                    let mut glyphs = Vec::with_capacity(run.glyph_count() as usize);
                    for ((&gid, pos), &utf16_ix) in run
                        .glyphs()
                        .iter()
                        .zip(run.positions().iter())
                        .zip(run.string_indices().iter())
                    {
                        let index = utf16_to_utf8
                            .get(utf16_ix as usize)
                            .copied()
                            .unwrap_or(text.len());
                        glyphs.push(gpui::ShapedGlyph {
                            id: gpui::GlyphId(gid as u32),
                            position: point(px(pos.x as f32), px(pos.y as f32)),
                            index,
                            is_emoji: false,
                        });
                    }
                    runs.push(gpui::ShapedRun {
                        font_id: font_runs
                            .first()
                            .map(|r| r.font_id)
                            .unwrap_or(gpui::FontId(0)),
                        glyphs: gpui::ShapedGlyphs::from_vec(glyphs),
                    });
                }
                let bounds = line.get_typographic_bounds();
                gpui::LineLayout {
                    runs,
                    font_size,
                    width: px(bounds.width as f32),
                    ascent: px(max_ascent),
                    descent: px(max_descent),
                    len: text.len(),
                }
            }
            fn recommended_rendering_mode(
                &self,
                font_id: gpui::FontId,
                font_size: gpui::Pixels,
            ) -> gpui::TextRenderingMode {
                gpui::NoopTextSystem::new().recommended_rendering_mode(font_id, font_size)
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();

        let mut cx = TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            Arc::new(CoreTextJetBrainsTextSystem),
        );
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 640.,
            pane_h: 200.,
            font_size: 14.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(240.)));
        wait_for_pane_grid(&mut visual, window, &terminal);

        let glyph_ids = |layout: &gpui::LineLayout| -> Vec<gpui::GlyphId> {
            layout
                .runs
                .iter()
                .flat_map(|run| run.glyphs.iter().map(|g| g.id))
                .collect()
        };
        let shape_with_features =
            |visual: &mut VisualTestContext, text: &str, features: gpui::FontFeatures| {
                visual.update(|window, cx| {
                    let mut font = crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx);
                    font.features = features;
                    let layout = window.text_system().layout_line(
                        gpui::SharedString::from(text.to_owned()),
                        px(14.),
                        &[super::font_only_run(text.len(), font)],
                        None,
                    );
                    glyph_ids(&layout)
                })
            };
        let plain_dash = shape_with_features(&mut visual, "-", gpui::FontFeatures::default());
        let plain_gt = shape_with_features(&mut visual, ">", gpui::FontFeatures::default());
        let plain_eq = shape_with_features(&mut visual, "=", gpui::FontFeatures::default());
        let plain_bang = shape_with_features(&mut visual, "!", gpui::FontFeatures::default());
        assert_eq!(plain_dash.len(), 1);
        assert_eq!(plain_gt.len(), 1);
        assert_eq!(plain_eq.len(), 1);
        assert_eq!(plain_bang.len(), 1);

        // Negative control: verify disabling `calt` on the same shaper breaks `->`
        // and `===` back into plain standalone glyphs so the checks below would
        // genuinely fail if terminal runs disabled ligatures.
        assert_eq!(
            shape_with_features(&mut visual, "->", gpui::FontFeatures::disable_ligatures()),
            vec![plain_dash[0], plain_gt[0]],
            "disabling calt must produce plain `-` and `>` glyphs"
        );
        assert_eq!(
            shape_with_features(&mut visual, "===", gpui::FontFeatures::disable_ligatures()),
            vec![plain_eq[0], plain_eq[0], plain_eq[0]],
            "disabling calt must produce plain `=` glyphs"
        );

        // Emit mixed-color `->`, plus `=>`, `!=`, and `===` (cursor parked on row 1, unfocused).
        let payload = "\x1b[2J\x1b[H\x1b[31m-\x1b[32m> => != ===\r\n";
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            snapshot_cell_char(t, 0, 11) == Some('=')
        });
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();
        let snap = captured.lock().unwrap().clone().unwrap();

        let span_gids = |snap: &CapturedPrepaint, col: usize, expected_text: &str| {
            let span = snap
                .ascii_spans
                .iter()
                .find(|s| s.row == 0 && s.col == col)
                .unwrap_or_else(|| panic!("expected ASCII span at col {col} ({expected_text})"));
            assert_eq!(span.text, expected_text);
            assert_eq!(
                span.runs[0].font.family.as_ref(),
                crate::terminal::fonts::BUNDLED_FONT,
                "terminal TextRun must use the bundled JetBrains Mono family"
            );
            assert_ne!(
                span.runs[0].font.features.is_calt_enabled(),
                Some(false),
                "terminal TextRun must permit calt ligatures"
            );
            glyph_ids(&span.layout)
        };
        // Real calt ligature shaping MUST differ from individually shaped characters.
        assert_ne!(
            span_gids(&snap, 0, "->"),
            [plain_dash[0], plain_gt[0]],
            "mixed-color `->` must form a real JetBrains Mono calt ligature"
        );
        assert_ne!(
            span_gids(&snap, 3, "=>"),
            [plain_eq[0], plain_gt[0]],
            "`=>` must form a real JetBrains Mono calt ligature"
        );
        assert_ne!(
            span_gids(&snap, 6, "!="),
            [plain_bang[0], plain_eq[0]],
            "`!=` must form a real JetBrains Mono calt ligature"
        );
        assert_ne!(
            span_gids(&snap, 9, "==="),
            [plain_eq[0], plain_eq[0], plain_eq[0]],
            "`===` must form a real JetBrains Mono calt ligature"
        );

        // Activate window and focus terminal through the real GPUI activation API
        // so the shipped `window.is_window_active()` gate drives blink phases.
        visual.update(|window, _| window.activate_window());
        visual.run_until_parked();
        window
            .update(&mut visual, |host, window, cx| {
                host.pane.focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();

        for (cursor_col, expected_cursor_gid) in [
            (0usize, plain_dash[0]),
            (1usize, plain_gt[0]),
            (10usize, plain_eq[0]),
        ] {
            let seq = format!("\x1b[1 q\x1b[1;{}H", cursor_col + 1);
            emit_output(&runtime, &terminal, seq.as_bytes(), |t| {
                let snap = t.viewport_snapshot();
                let cursor = snap.view().cursor();
                cursor.point == GridPoint::new(Line(0), Column(cursor_col))
                    && cursor.shape == runner_terminal::CursorShape::Block
                    && cursor.blinking
            });
            window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            let snap_on = captured.lock().unwrap().clone().unwrap();
            assert!(snap_on.cursor.is_some());
            let cursor_gids = glyph_ids(&snap_on.cursor_text.as_ref().unwrap().layout);
            assert_eq!(
                cursor_gids,
                vec![expected_cursor_gid],
                "focused block cursor at col {cursor_col} must paint plain standalone glyph"
            );
            if cursor_col <= 1 {
                assert_eq!(span_gids(&snap_on, 0, "-"), plain_dash);
                assert_eq!(span_gids(&snap_on, 1, ">"), plain_gt);
            } else {
                assert_eq!(span_gids(&snap_on, 9, "="), plain_eq);
                assert_eq!(span_gids(&snap_on, 10, "="), plain_eq);
                assert_eq!(span_gids(&snap_on, 11, "="), plain_eq);
            }

            // Advance blink timer to blink OFF and assert cursor truly disappears while
            // plain glyph IDs stay identical (no ligature flicker).
            visual
                .executor()
                .advance_clock(super::CURSOR_BLINK_INTERVAL);
            visual.run_until_parked();
            window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            let snap_off = captured.lock().unwrap().clone().unwrap();
            assert!(
                snap_off.cursor.is_none(),
                "cursor must actually be hidden during blink-off phase at col {cursor_col}"
            );
            if cursor_col <= 1 {
                assert_eq!(span_gids(&snap_off, 0, "-"), plain_dash);
                assert_eq!(span_gids(&snap_off, 1, ">"), plain_gt);
            } else {
                assert_eq!(span_gids(&snap_off, 9, "="), plain_eq);
                assert_eq!(span_gids(&snap_off, 10, "="), plain_eq);
                assert_eq!(span_gids(&snap_off, 11, "="), plain_eq);
            }
        }
    }

    #[test]
    fn dim_text_blends_toward_cell_background_on_light_dark_and_inverse_cells() {
        struct PaletteCaptureHost {
            pane: WheelPane,
            captured: Arc<Mutex<Option<CapturedPrepaint>>>,
            palette: runner_terminal::palette::TerminalPalette,
        }

        impl Render for PaletteCaptureHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let style = TerminalStyle {
                    palette: self.palette,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: 13.,
                    app_zoom: 1.,
                    line_height_factor: 1.2,
                    icon_font: None,
                    copy_on_select: false,
                };
                let el = TerminalElement::new(
                    Arc::clone(&self.pane.terminal),
                    self.pane.interaction.clone(),
                    self.pane.input.clone(),
                    self.pane.focus.clone(),
                    true,
                    true,
                    style,
                );
                div()
                    .size_full()
                    .child(div().w(px(600.)).h(px(180.)).child(CaptureTerminal {
                        inner: el,
                        out: Arc::clone(&self.captured),
                    }))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| PaletteCaptureHost {
            pane,
            captured: Arc::clone(&captured),
            palette: runner_terminal::palette::ROSE_PINE_DAWN,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(640.), px(220.)));
        visual.refresh().unwrap();
        let target = window
            .read_with(&visual, |host, cx| host.pane.interaction.read(cx).pane_size)
            .unwrap()
            .expect("TerminalElement::prepaint must record measured pane_size");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while terminal.size() != (target.cols, target.rows)
            || terminal.viewport_snapshot().cols() != target.cols as usize
            || terminal.viewport_snapshot().rows() != target.rows as usize
        {
            assert!(
                std::time::Instant::now() < deadline,
                "terminal resize to {target:?} was not published"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[Hnorm \x1b[2mdim\x1b[22m \x1b[2;4;9mdec\x1b[0m \x1b[7;2minv\x1b[0m \x1b[2m\xe8\xbf\x99\x1b[0m",
            |t| snapshot_cell_char(t, 0, 17) == Some('这'),
        );
        window.update(&mut visual, |_, _, cx| cx.notify()).unwrap();
        visual.refresh().unwrap();

        let light = runner_terminal::palette::ROSE_PINE_DAWN;
        let expected_light_normal = super::to_hsla(light.foreground, 1.);
        let expected_light_dim = super::to_hsla(light.foreground.dim_toward(light.background), 1.);
        let expected_light_inv_dim =
            super::to_hsla(light.background.dim_toward(light.foreground), 1.);

        let snap = captured.lock().unwrap().clone().unwrap();
        let cell_color = |snap: &CapturedPrepaint, col: usize| -> gpui::Hsla {
            snap.ascii_spans
                .iter()
                .find_map(|span| {
                    if span.row == 0 && col >= span.col && col < span.col + span.colors.len() {
                        Some(span.colors[col - span.col])
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| panic!("missing ASCII cell at col {col}"))
        };

        assert_eq!(cell_color(&snap, 0), expected_light_normal);
        assert_eq!(cell_color(&snap, 5), expected_light_dim);
        assert_eq!(cell_color(&snap, 9), expected_light_dim);
        assert_eq!(cell_color(&snap, 13), expected_light_inv_dim);

        let cjk = snap
            .non_ascii_cells
            .iter()
            .find(|cell| cell.row == 0 && cell.col == 17)
            .expect("missing dimmed CJK cell");
        assert_eq!(cjk.color, expected_light_dim);

        assert_eq!(snap.underlines.len(), 1);
        assert_eq!(snap.underlines[0].style.color, Some(expected_light_dim));
        assert_eq!(snap.strikethroughs.len(), 1);
        assert_eq!(snap.strikethroughs[0].style.color, Some(expected_light_dim));

        window
            .update(&mut visual, |host, _, cx| {
                host.palette = runner_terminal::palette::RUNNER;
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();

        let dark = runner_terminal::palette::RUNNER;
        let expected_dark_dim = super::to_hsla(dark.foreground.dim_toward(dark.background), 1.);
        let expected_dark_inv_dim = super::to_hsla(dark.background.dim_toward(dark.foreground), 1.);
        let dark_snap = captured.lock().unwrap().clone().unwrap();
        assert_eq!(cell_color(&dark_snap, 5), expected_dark_dim);
        assert_eq!(cell_color(&dark_snap, 13), expected_dark_inv_dim);
    }

    #[test]
    fn prepaint_and_attached_chat_stay_fast_while_resync_rpc_is_stalled_1626() {
        use runner_core::protocol::terminal::{
            FrameSink, SnapshotFormat, TerminalAttachment, TerminalFrame, TerminalMetadata,
            TerminalSnapshot, TerminalSubscription,
        };
        use runner_core::protocol::{
            ClientError, DaemonClient, EventSubscription, Request, Response, Transport,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc::{self, Receiver, Sender};
        use std::sync::Mutex;
        use std::time::{Duration, Instant};

        type SharedSink = Arc<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;
        struct PushQueue {
            sink: Mutex<Option<SharedSink>>,
        }
        struct PushFrames(Arc<PushQueue>);
        impl TerminalSubscription for PushFrames {
            fn recv(&mut self) -> Result<TerminalFrame, ClientError> {
                Err(ClientError::msg("push-only"))
            }
            fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
                Arc::new(|| {})
            }
            fn install_sink(&mut self, sink: FrameSink) -> bool {
                *self.0.sink.lock().unwrap() = Some(Arc::from(sink));
                true
            }
        }

        struct StalledResyncTransport {
            attaches: AtomicUsize,
            resync_gate: Mutex<Option<(Sender<()>, Receiver<()>)>>,
            queues: Mutex<Vec<Arc<PushQueue>>>,
        }
        impl Transport for StalledResyncTransport {
            fn call(&self, request: Request) -> Result<Response, ClientError> {
                match request {
                    Request::terminal_metadata { .. } => {
                        Ok(Response::terminal_metadata(Ok(TerminalMetadata::default())))
                    }
                    Request::terminal_configure { .. } => Ok(Response::terminal_configure(Ok(()))),
                    _ => Err(ClientError::msg("unexpected request")),
                }
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                unreachable!()
            }
            fn attach(&self, _: &str) -> Result<TerminalAttachment, ClientError> {
                let n = self.attaches.fetch_add(1, Ordering::SeqCst);
                if n >= 1 {
                    let gate = self.resync_gate.lock().unwrap().take();
                    if let Some((entered, release)) = gate {
                        let _ = entered.send(());
                        let _ = release.recv_timeout(Duration::from_secs(10));
                    }
                }
                let q = Arc::new(PushQueue {
                    sink: Mutex::new(None),
                });
                self.queues.lock().unwrap().push(Arc::clone(&q));
                Ok(TerminalAttachment {
                    subscriber_id: (n + 1) as u64,
                    snapshot: TerminalSnapshot {
                        graphics_owner: false,
                        remote_graphics: false,
                        seq: (n + 1) as u64,
                        format: SnapshotFormat::Vt,
                        unavailable: false,
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                        bytes: b"VISIBLE_BEFORE_RESYNC".to_vec(),
                        title_stack: Vec::new(),
                        stream: None,
                        unfinished_len: 0,
                        preceding_char: None,
                        activity: None,
                        controller: Default::default(),
                    },
                    frames: Box::new(PushFrames(q)),
                })
            }
        }

        struct StalledPaneHost {
            attached: crate::AttachedChat,
            style: TerminalStyle,
        }
        impl Render for StalledPaneHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(400.)).h(px(240.)).child(TerminalElement::new(
                    Arc::clone(&self.attached.terminal),
                    self.attached.terminal_interaction.clone(),
                    self.attached.terminal_input.clone(),
                    self.attached.terminal_focus.clone(),
                    true,
                    true,
                    self.style.clone(),
                ))
            }
        }

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let transport = Arc::new(StalledResyncTransport {
            attaches: AtomicUsize::new(0),
            resync_gate: Mutex::new(Some((entered_tx, release_rx))),
            queues: Mutex::new(Vec::new()),
        });
        let mirror = TerminalMirror::attach(
            DaemonClient::new(transport.clone()),
            "stalled-resync-prepaint".into(),
            Arc::new(|| {}),
        )
        .unwrap();

        // Trigger an async resync and wait until its RPC is actively blocked on the transport.
        let sink = transport.queues.lock().unwrap()[0]
            .sink
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(!sink(Some(TerminalFrame::Resync)));
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("mirror resync RPC must enter stalled transport");

        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let settings = crate::app_settings::AppSettings::default();
        let attach_elapsed = Arc::new(Mutex::new(Duration::ZERO));
        let attach_elapsed_out = Arc::clone(&attach_elapsed);
        let mirror_for_window = Arc::clone(&mirror);
        let window = cx.add_window(move |_, cx| {
            let style = TerminalStyle {
                palette: runner_terminal::palette::RUNNER,
                font: settings.terminal_font_family.font(cx),
                font_size: 14.,
                app_zoom: 1.,
                line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                icon_font: None,
                copy_on_select: false,
            };
            let started = Instant::now();
            let attached =
                crate::AttachedChat::new(mirror_for_window, &style, &settings, cx, |_, _, _| {});
            *attach_elapsed_out.lock().unwrap() = started.elapsed();
            StalledPaneHost { attached, style }
        });
        let attached_elapsed = *attach_elapsed.lock().unwrap();
        assert!(
            attached_elapsed < Duration::from_secs(2),
            "AttachedChat::new must stay under 2 s while resync RPC is stalled, took {:?}",
            attached_elapsed
        );

        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(420.), px(260.)));
        let prepaint_started = Instant::now();
        paint_window(&mut visual, window);
        let prepaint_elapsed = prepaint_started.elapsed();
        assert!(
            prepaint_elapsed < Duration::from_secs(2),
            "TerminalElement prepaint/paint must stay under 2 s while resync RPC is stalled, took {:?}",
            prepaint_elapsed
        );

        window
            .update(&mut visual, |_, window, _| window.remove_window())
            .unwrap();
        drop(mirror);
        let _ = release_tx.send(());
    }

    #[test]
    fn marked_width_dp_rounds_up_and_floors_to_one_cell() {
        let bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(320.), px(120.)));
        let grid_1x = DeviceGrid::from_bounds(bounds, 8.4, 16.8, 1.0, 38, 7);
        assert_eq!(grid_1x.cell_w_dp, 8);
        // Fractional advances round up to the next device pixel without jumping
        // to an extra full cell, while never letting preedit overlap the next cell.
        assert_eq!(super::marked_width_dp(px(8.4), grid_1x), 9);
        assert_eq!(super::marked_width_dp(px(16.8), grid_1x), 17);
        assert_eq!(super::marked_width_dp(px(0.0), grid_1x), 8);
        assert_eq!(super::marked_width_dp(px(-4.0), grid_1x), 8);
        assert_eq!(super::marked_width_dp(px(f32::NAN), grid_1x), 8);
        assert_eq!(super::marked_width_dp(px(f32::INFINITY), grid_1x), 8);

        let grid_2x = DeviceGrid::from_bounds(bounds, 8.4, 16.8, 2.0, 37, 7);
        assert_eq!(grid_2x.cell_w_dp, 17);
        assert_eq!(super::marked_width_dp(px(8.4), grid_2x), 17);
        assert_eq!(super::marked_width_dp(px(16.8), grid_2x), 34);
        assert_eq!(super::marked_width_dp(px(14.0), grid_2x), 28);
        assert_eq!(super::marked_width_dp(px(1e20), grid_2x), i32::MAX);

        let grid_15x = DeviceGrid::from_bounds(bounds, 8.4, 16.8, 1.5, 36, 7);
        assert_eq!(grid_15x.cell_w_dp, 13);
        assert_eq!(super::marked_width_dp(px(14.0), grid_15x), 21);
    }

    #[test]
    fn ime_composition_shifts_trailing_cells_tracks_width_and_restores_on_cancel_and_commit() {
        use gpui::EntityInputHandler as _;

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let session_id = terminal.session_id().to_owned();
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let focus = pane.focus.clone();
        let input = pane.input.clone();
        let captured = Arc::new(Mutex::new(None));
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 640.,
            pane_h: 200.,
            font_size: 14.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(700.), px(240.)));
        visual.update(|window, cx| focus.focus(window, cx));
        wait_for_pane_grid(&mut visual, window, &terminal);

        // Row 0: underlined blue-background `ABC` with cursor between `A` and `BC`.
        // Row 1: unrelated `ROW2` that must remain unshifted during composition.
        let payload = "\x1b[2J\x1b[H\x1b[4;44mABC\x1b[0m\r\nROW2\x1b[1;2H";
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            let snap = t.viewport_snapshot();
            let view = snap.view();
            snapshot_cell_char(t, 0, 2) == Some('C')
                && snapshot_cell_char(t, 1, 3) == Some('2')
                && view.cursor().point == GridPoint::new(Line(0), Column(1))
        });
        // Select across `A` and `BC` to verify selection quads split and shift cleanly too.
        terminal.start_selection(
            runner_terminal::SelectionKind::Simple,
            GridPoint::new(Line(0), Column(0)),
            Side::Left,
        );
        terminal.update_selection(GridPoint::new(Line(0), Column(2)), Side::Right);

        let refresh_snap = |visual: &mut VisualTestContext| {
            window.update(visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            captured.lock().unwrap().clone().unwrap()
        };

        // Baseline: outside composition, normal rendering is intact.
        let baseline = refresh_snap(&mut visual);
        assert!(baseline.marked_text.is_none());
        assert_eq!(
            baseline.cursor_cell,
            Some(baseline.grid.cell_bounds(0, 1, 1))
        );
        assert!(baseline.cursor_text.is_some());
        assert!(baseline.ascii_spans.iter().all(|s| s.x_offset_dp == 0));
        assert_eq!(baseline.backgrounds.len(), 1);
        assert_eq!(
            baseline.backgrounds[0].0,
            baseline.grid.span_bounds(0, 0, 3)
        );
        assert_eq!(
            baseline.selections,
            vec![baseline.grid.span_bounds(0, 0, 3)]
        );
        assert_eq!(baseline.underlines.len(), 1);
        assert_eq!(
            baseline.underlines[0].origin.x,
            baseline.grid.dp_to_px(baseline.grid.col_x_dp(0))
        );
        let row1_before = baseline
            .ascii_spans
            .iter()
            .find(|s| s.row == 1 && s.text == "ROW2")
            .expect("row 1 baseline span")
            .clone();
        assert_eq!((row1_before.col, row1_before.x_offset_dp), (0, 0));

        // 1. Start composition `"ni"` between `A` and `BC`.
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            });
        });
        let snap_ni = refresh_snap(&mut visual);
        assert!(
            runtime.writes.lock().unwrap().is_empty(),
            "marked composition must never send preedit bytes to PTY"
        );
        assert_eq!(snapshot_cell_char(&terminal, 0, 0), Some('A'));
        assert_eq!(snapshot_cell_char(&terminal, 0, 1), Some('B'));
        assert_eq!(snapshot_cell_char(&terminal, 0, 2), Some('C'));
        let marked_ni = snap_ni
            .marked_text
            .as_ref()
            .expect("marked text must prepaint during composition");
        assert_eq!(marked_ni.origin, snap_ni.grid.cell_origin(0, 1));
        assert_eq!(
            marked_ni.width_dp,
            super::marked_width_dp(marked_ni.line_width, snap_ni.grid)
        );
        let expected_quad_right = snap_ni
            .grid
            .dp_to_px(snap_ni.grid.col_x_dp(1) + marked_ni.width_dp);
        assert_eq!(marked_ni.quad_bounds.left(), marked_ni.origin.x);
        assert_eq!(marked_ni.quad_bounds.right(), expected_quad_right);
        assert_eq!(snap_ni.cursor_cell, Some(snap_ni.grid.cell_bounds(0, 1, 1)));
        assert!(
            snap_ni.cursor_text.is_none(),
            "focused block cursor must not isolate trailing cells while marked text replaces it"
        );

        let row0_spans: Vec<_> = snap_ni
            .ascii_spans
            .iter()
            .filter(|s| s.row == 0)
            .map(|s| (s.text.as_str(), s.col, s.x_offset_dp))
            .collect();
        assert_eq!(
            row0_spans,
            vec![("A", 0, 0), ("BC", 1, marked_ni.width_dp)],
            "prefix stays at col 0 while trailing `BC` shifts right as one span"
        );
        let bc_span = snap_ni
            .ascii_spans
            .iter()
            .find(|s| s.row == 0 && s.text == "BC")
            .unwrap();
        let bc_positions: Vec<_> = ascii_span_glyph_positions(
            &AsciiSpan {
                row: bc_span.row,
                col: bc_span.col,
                x_offset_dp: bc_span.x_offset_dp,
                layout: Arc::clone(&bc_span.layout),
                baseline_dp: bc_span.baseline_dp,
                underline_y_dp: 0,
                strikethrough_y_dp: 0,
                colors: bc_span.colors.clone(),
                text: bc_span.text.clone(),
                runs: bc_span.runs.clone(),
            },
            snap_ni.grid,
        )
        .collect();
        assert_eq!(bc_positions.len(), 2);
        assert_eq!(bc_positions[0].3.x, marked_ni.quad_bounds.right());
        assert_eq!(
            bc_positions[1].3.x,
            snap_ni
                .grid
                .dp_to_px(snap_ni.grid.col_x_dp(2) + marked_ni.width_dp)
        );
        assert_eq!(
            snap_ni
                .backgrounds
                .iter()
                .map(|(b, _)| *b)
                .collect::<Vec<_>>(),
            vec![
                snap_ni.grid.span_bounds(0, 0, 1),
                snap_ni
                    .grid
                    .span_bounds_shifted(0, 1, 3, marked_ni.width_dp),
            ],
            "backgrounds must split at cursor and shift with trailing cells"
        );
        assert_eq!(
            snap_ni.selections,
            vec![
                snap_ni.grid.span_bounds(0, 0, 1),
                snap_ni
                    .grid
                    .span_bounds_shifted(0, 1, 3, marked_ni.width_dp),
            ],
            "selections must split at cursor and shift with trailing cells"
        );
        assert_eq!(snap_ni.underlines.len(), 2);
        assert_eq!(
            snap_ni.underlines[0].origin.x,
            snap_ni.grid.dp_to_px(snap_ni.grid.col_x_dp(0))
        );
        assert_eq!(snap_ni.underlines[0].width, snap_ni.grid.cell_width_px());
        assert_eq!(
            snap_ni.underlines[1].origin.x,
            marked_ni.quad_bounds.right()
        );
        assert_eq!(
            snap_ni.underlines[1].width,
            snap_ni.grid.dp_to_px(2 * i32::from(snap_ni.grid.cell_w_dp))
        );
        let row1_during = snap_ni
            .ascii_spans
            .iter()
            .find(|s| s.row == 1 && s.text == "ROW2")
            .expect("row 1 must stay painted");
        assert_eq!((row1_during.col, row1_during.x_offset_dp), (0, 0));

        // 2. Grow composition to a longer phrase and verify trailing cells track it.
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(
                    None,
                    "ni'hao'shi'jie",
                    Some(14..14),
                    window,
                    cx,
                );
            });
        });
        let snap_long = refresh_snap(&mut visual);
        let marked_long = snap_long.marked_text.as_ref().unwrap();
        assert!(marked_long.width_dp > marked_ni.width_dp);
        assert_eq!(
            snap_long
                .ascii_spans
                .iter()
                .filter(|s| s.row == 0)
                .map(|s| (s.text.as_str(), s.col, s.x_offset_dp))
                .collect::<Vec<_>>(),
            vec![("A", 0, 0), ("BC", 1, marked_long.width_dp)]
        );
        assert_eq!(
            snap_long.backgrounds[1].0,
            snap_long
                .grid
                .span_bounds_shifted(0, 1, 3, marked_long.width_dp)
        );
        assert!(runtime.writes.lock().unwrap().is_empty());

        // 3. Shrink composition (partially selected phrase, then single letter).
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "你好shi", Some(5..5), window, cx);
            });
        });
        let snap_partial = refresh_snap(&mut visual);
        let marked_partial = snap_partial.marked_text.as_ref().unwrap();
        assert!(marked_partial.width_dp < marked_long.width_dp);
        assert_eq!(
            snap_partial
                .ascii_spans
                .iter()
                .filter(|s| s.row == 0)
                .map(|s| (s.text.as_str(), s.col, s.x_offset_dp))
                .collect::<Vec<_>>(),
            vec![("A", 0, 0), ("BC", 1, marked_partial.width_dp)]
        );

        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
            });
        });
        let snap_short = refresh_snap(&mut visual);
        let marked_short = snap_short.marked_text.as_ref().unwrap();
        assert!(marked_short.width_dp < marked_ni.width_dp);
        assert_eq!(
            snap_short
                .ascii_spans
                .iter()
                .filter(|s| s.row == 0)
                .map(|s| (s.text.as_str(), s.col, s.x_offset_dp))
                .collect::<Vec<_>>(),
            vec![("A", 0, 0), ("BC", 1, marked_short.width_dp)]
        );
        assert!(runtime.writes.lock().unwrap().is_empty());

        // 4. Cancel composition: preview clears and `ABC` returns to original positions.
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "", None, window, cx);
            });
        });
        let snap_cancelled = refresh_snap(&mut visual);
        assert!(snap_cancelled.marked_text.is_none());
        assert!(snap_cancelled.cursor_text.is_some());
        assert!(snap_cancelled
            .ascii_spans
            .iter()
            .all(|s| s.x_offset_dp == 0));
        assert_eq!(snap_cancelled.backgrounds.len(), 1);
        assert_eq!(
            snap_cancelled.backgrounds[0].0,
            snap_cancelled.grid.span_bounds(0, 0, 3)
        );
        assert_eq!(snap_cancelled.underlines.len(), 1);
        assert!(runtime.writes.lock().unwrap().is_empty());

        // 4b. Cancelling via `cancel_composition` (used on focus loss) also clears shift.
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            });
        });
        let snap_before_blur = refresh_snap(&mut visual);
        assert!(snap_before_blur.marked_text.is_some());
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                assert!(input.cancel_composition());
                window.invalidate_character_coordinates();
                cx.notify();
            });
        });
        let snap_after_blur = refresh_snap(&mut visual);
        assert!(snap_after_blur.marked_text.is_none());
        assert!(snap_after_blur
            .ascii_spans
            .iter()
            .all(|s| s.x_offset_dp == 0));
        assert!(runtime.writes.lock().unwrap().is_empty());

        // 5. Re-compose and commit `你`: exactly one commit reaches PTY and preview clears.
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                input.replace_text_in_range(None, "你", window, cx);
            });
        });
        runtime.wait_for_writes(1);
        assert_eq!(
            runtime.writes.lock().unwrap().as_slice(),
            &[(session_id, "你".as_bytes().to_vec())]
        );
        let snap_committed = refresh_snap(&mut visual);
        assert!(snap_committed.marked_text.is_none());
        assert!(snap_committed
            .ascii_spans
            .iter()
            .all(|s| s.x_offset_dp == 0));

        // PTY redraws `A你BC` with cursor after `你`: normal rendering holds with no stale state.
        emit_output(
            &runtime,
            &terminal,
            "\x1b[1;2H\u{4f60}BC\x1b[1;4H".as_bytes(),
            |t| {
                let snap = t.viewport_snapshot();
                let view = snap.view();
                snapshot_cell_char(t, 0, 1) == Some('你')
                    && snapshot_cell_char(t, 0, 3) == Some('B')
                    && view.cursor().point == GridPoint::new(Line(0), Column(3))
            },
        );
        let snap_echoed = refresh_snap(&mut visual);
        assert!(snap_echoed.marked_text.is_none());
        assert_eq!(
            snap_echoed
                .non_ascii_cells
                .iter()
                .filter(|c| c.row == 0)
                .map(|c| (c.col, c.x_offset_dp))
                .collect::<Vec<_>>(),
            vec![(1, 0)]
        );
        assert_eq!(
            snap_echoed.cursor_cell,
            Some(snap_echoed.grid.cell_bounds(0, 3, 1))
        );
        assert!(snap_echoed.ascii_spans.iter().all(|s| s.x_offset_dp == 0));
    }

    #[test]
    fn ime_composition_preserves_mixed_width_trailing_cells_and_clips_intact_at_right_edge() {
        use gpui::EntityInputHandler as _;

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let terminal = spawn_terminal(&core, &runtime, &probe_role(&core), temp.path());
        let _view_lease = terminal.view();
        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let input = pane.input.clone();
        let captured = Arc::new(Mutex::new(None));
        // Narrow pane so trailing cells sit close to the right edge.
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::clone(&captured),
            pad_x: 10.,
            pad_y: 10.,
            pane_w: 140.,
            pane_h: 120.,
            font_size: 14.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(200.), px(180.)));
        let target = wait_for_pane_grid(&mut visual, window, &terminal);
        let cols = usize::from(target.cols);
        assert!(cols >= 10, "expected at least 10 cols, got {cols}");

        // Fill row 0 up to the right edge:
        // [0 .. cols-7): ASCII prefix 'a'...
        // [cols-7 .. cols-5): wide CJK `中` (2 cols)
        // [cols-5 .. cols-4): ASCII `x` (1 col)
        // [cols-4 .. cols-2): wide CJK `文` (2 cols)
        // [cols-2 .. cols-1): procedural box-drawing `│` (1 col)
        // [cols-1 .. cols):   ASCII `y` (1 col)
        let cursor_col = cols - 7;
        let prefix = "a".repeat(cursor_col);
        let payload = format!(
            "\x1b[2J\x1b[H\x1b[44m{prefix}\u{4e2d}x\u{6587}\u{2502}y\x1b[0m\x1b[1;{}H",
            cursor_col + 1
        );
        emit_output(&runtime, &terminal, payload.as_bytes(), |t| {
            let snap = t.viewport_snapshot();
            let view = snap.view();
            snapshot_cell_char(t, 0, cursor_col) == Some('中')
                && snapshot_cell_char(t, 0, cols - 1) == Some('y')
                && view.cursor().point == GridPoint::new(Line(0), Column(cursor_col))
        });

        let refresh_snap = |visual: &mut VisualTestContext| {
            window.update(visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            captured.lock().unwrap().clone().unwrap()
        };

        let assert_all_within_bounds = |snap: &CapturedPrepaint| {
            let grid_right_px = snap.grid.dp_to_px(snap.grid.col_x_dp(cols));
            let pane_right_px = snap.pane_bounds.right();
            let max_cell_right_px = grid_right_px.min(pane_right_px);
            for (bg, _) in &snap.backgrounds {
                assert!(
                    bg.right() <= max_cell_right_px,
                    "background spilled past right edge: {:?} > {:?}",
                    bg.right(),
                    max_cell_right_px
                );
            }
            for proc_bounds in &snap.procedural_bounds {
                assert!(
                    proc_bounds.right() <= max_cell_right_px,
                    "procedural cell spilled past right edge: {:?} > {:?}",
                    proc_bounds.right(),
                    max_cell_right_px
                );
            }
            for span in &snap.ascii_spans {
                let right_px = snap.grid.dp_to_px(
                    snap.grid
                        .col_x_dp(span.col + span.text.len())
                        .saturating_add(span.x_offset_dp),
                );
                assert!(
                    right_px <= max_cell_right_px,
                    "ascii span {:?} spilled past right edge: {:?} > {:?}",
                    span.text,
                    right_px,
                    max_cell_right_px
                );
            }
            if let Some(marked) = &snap.marked_text {
                assert!(
                    marked.quad_bounds.right() <= pane_right_px,
                    "marked quad spilled past pane bounds: {:?} > {:?}",
                    marked.quad_bounds.right(),
                    pane_right_px
                );
            }
        };

        // Sweep composition lengths from 1 char up to overflowing past the right edge.
        // Verify that every mixed-width trailing cell is kept iff its FULL width fits
        // inside `max_right_dp`, wide glyphs are never half-painted, and nothing spills.
        let mut saw_partial_wide_clip = false;
        let mut saw_full_right_edge_overflow = false;
        for sample in ["n", "ni", "nih", "niha", "nihao", "nihaoshijieceshi"] {
            visual.update(|window, cx| {
                input.update(cx, |input, cx| {
                    let len_u16 = sample.encode_utf16().count();
                    input.replace_and_mark_text_in_range(
                        None,
                        sample,
                        Some(len_u16..len_u16),
                        window,
                        cx,
                    );
                });
            });
            let snap = refresh_snap(&mut visual);
            assert_all_within_bounds(&snap);

            let marked = snap.marked_text.as_ref().unwrap();
            let shift_dp = marked.width_dp;
            let grid_right_dp = snap.grid.col_x_dp(cols);
            let pane_right_dp = round_half_toward_zero(
                f32::from(snap.pane_bounds.right()) * snap.grid.scale_factor,
            ) as i32;
            let max_right_dp = grid_right_dp.min(pane_right_dp);

            let fits = |col: usize, cell_cols: usize| {
                snap.grid.col_x_dp(col + cell_cols).saturating_add(shift_dp) <= max_right_dp
            };
            let zhong_col = cursor_col;
            let x_col = cursor_col + 2;
            let wen_col = cursor_col + 3;
            let bar_col = cursor_col + 5;
            let y_col = cursor_col + 6;

            // Detect the exact case where a wide char's start is inside the grid
            // (`left_dp < max_right_dp`) while its 2nd column would cross the right edge.
            for wide_col in [zhong_col, wen_col] {
                let left_dp = snap.grid.col_x_dp(wide_col).saturating_add(shift_dp);
                let right_dp = snap.grid.col_x_dp(wide_col + 2).saturating_add(shift_dp);
                if left_dp < max_right_dp && right_dp > max_right_dp {
                    saw_partial_wide_clip = true;
                }
            }
            if snap.grid.col_x_dp(cursor_col).saturating_add(shift_dp) > max_right_dp {
                saw_full_right_edge_overflow = true;
            }

            // Prefix stays intact and unshifted at every composition length.
            let prefix_span = snap
                .ascii_spans
                .iter()
                .find(|s| s.row == 0 && s.col == 0)
                .expect("prefix span must remain visible");
            assert_eq!(prefix_span.text, prefix);
            assert_eq!(prefix_span.x_offset_dp, 0);

            // Wide CJK cells: present iff both columns fit intact.
            let mut expected_non_ascii = Vec::new();
            if fits(zhong_col, 2) {
                expected_non_ascii.push((zhong_col, shift_dp));
            }
            if fits(wen_col, 2) {
                expected_non_ascii.push((wen_col, shift_dp));
            }
            let actual_non_ascii: Vec<_> = snap
                .non_ascii_cells
                .iter()
                .filter(|c| c.row == 0)
                .map(|c| (c.col, c.x_offset_dp))
                .collect();
            assert_eq!(
                actual_non_ascii, expected_non_ascii,
                "wide trailing cells mismatch for sample={sample:?} (shift_dp={shift_dp}, cols={cols})"
            );

            // Trailing ASCII cells `x` and `y`: present iff they fit.
            let has_x = snap.ascii_spans.iter().any(|s| {
                s.row == 0 && s.col == x_col && s.text == "x" && s.x_offset_dp == shift_dp
            });
            assert_eq!(has_x, fits(x_col, 1), "sample={sample:?}");
            let has_y = snap.ascii_spans.iter().any(|s| {
                s.row == 0 && s.col == y_col && s.text == "y" && s.x_offset_dp == shift_dp
            });
            assert_eq!(has_y, fits(y_col, 1), "sample={sample:?}");

            // Procedural box-drawing cell `│`: present iff it fits, and shifted identically.
            if fits(bar_col, 1) {
                assert_eq!(
                    snap.procedural_bounds,
                    vec![snap
                        .grid
                        .span_bounds_shifted(0, bar_col, bar_col + 1, shift_dp)],
                    "sample={sample:?}"
                );
            } else {
                assert!(snap.procedural_bounds.is_empty(), "sample={sample:?}");
            }
        }
        assert!(
            saw_partial_wide_clip,
            "test sweep must exercise a wide glyph straddling the right edge"
        );
        assert!(
            saw_full_right_edge_overflow,
            "test sweep must exercise marked text extending past the right edge"
        );

        // Cancel composition: every trailing cell reappears intact at its original column.
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "", None, window, cx);
            });
        });
        let restored = refresh_snap(&mut visual);
        assert!(restored.marked_text.is_none());
        assert_all_within_bounds(&restored);
        assert_eq!(
            restored
                .non_ascii_cells
                .iter()
                .filter(|c| c.row == 0)
                .map(|c| (c.col, c.x_offset_dp))
                .collect::<Vec<_>>(),
            vec![(cursor_col, 0), (cursor_col + 3, 0)]
        );
        assert_eq!(
            restored.procedural_bounds,
            vec![restored.grid.span_bounds(0, cursor_col + 5, cursor_col + 6)]
        );
        assert!(restored
            .ascii_spans
            .iter()
            .any(|s| s.row == 0 && s.col == cols - 1 && s.text == "y" && s.x_offset_dp == 0));

        // Cursor on the wide-glyph spacer (`中` tail at `cursor_col + 1`):
        // marked origin and shift boundary must step back to the lead column so
        // the entire wide glyph shifts intact rather than being half-covered.
        let tail_col = cursor_col + 1;
        let move_to_tail = format!("\x1b[1;{}H", tail_col + 1);
        emit_output(&runtime, &terminal, move_to_tail.as_bytes(), |t| {
            let snap = t.viewport_snapshot();
            let view = snap.view();
            let point = GridPoint::new(Line(0), Column(tail_col));
            view.cursor().point == point
                && view
                    .cell(point)
                    .is_some_and(|cell| cell.flags().contains(Flags::WIDE_CHAR_SPACER))
        });
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
            });
        });
        let snap_tail = refresh_snap(&mut visual);
        assert_all_within_bounds(&snap_tail);
        let marked_tail = snap_tail.marked_text.as_ref().unwrap();
        assert_eq!(
            marked_tail.origin,
            snap_tail.grid.cell_origin(0, cursor_col),
            "marked origin must anchor at the wide glyph lead column"
        );
        assert_eq!(
            snap_tail.cursor_cell,
            Some(snap_tail.grid.cell_bounds(0, tail_col, 1)),
            "raw cursor_cell must remain unchanged"
        );
        let prefix_tail = snap_tail
            .ascii_spans
            .iter()
            .find(|s| s.row == 0 && s.col == 0)
            .expect("prefix stays visible");
        assert_eq!(
            (prefix_tail.text.as_str(), prefix_tail.x_offset_dp),
            (prefix.as_str(), 0)
        );
        assert!(
            snap_tail.non_ascii_cells.iter().any(|c| c.row == 0
                && c.col == cursor_col
                && c.x_offset_dp == marked_tail.width_dp),
            "entire wide glyph `中` must shift intact right of the marked quad"
        );
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "", None, window, cx);
            });
        });
        let snap_tail_restored = refresh_snap(&mut visual);
        assert!(snap_tail_restored.marked_text.is_none());
        assert_eq!(
            snap_tail_restored
                .non_ascii_cells
                .iter()
                .filter(|c| c.row == 0)
                .map(|c| (c.col, c.x_offset_dp))
                .collect::<Vec<_>>(),
            vec![(cursor_col, 0), (cursor_col + 3, 0)]
        );

        // Wide glyph ending at the right margin with pending wrap puts the raw
        // cursor on its trailing spacer (`cols - 1`): the whole wide glyph drops
        // cleanly during composition and restores intact on cancel.
        let margin_lead = cols - 2;
        let margin_prefix = "b".repeat(margin_lead);
        let margin_payload = format!("\x1b[2J\x1b[H{margin_prefix}\u{4e2d}");
        emit_output(&runtime, &terminal, margin_payload.as_bytes(), |t| {
            let snap = t.viewport_snapshot();
            let view = snap.view();
            let tail = GridPoint::new(Line(0), Column(cols - 1));
            snapshot_cell_char(t, 0, margin_lead) == Some('中')
                && view.cursor().point == tail
                && view
                    .cell(tail)
                    .is_some_and(|cell| cell.flags().contains(Flags::WIDE_CHAR_SPACER))
        });
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
            });
        });
        let snap_margin = refresh_snap(&mut visual);
        assert_all_within_bounds(&snap_margin);
        let marked_margin = snap_margin.marked_text.as_ref().unwrap();
        assert_eq!(
            marked_margin.origin,
            snap_margin.grid.cell_origin(0, margin_lead)
        );
        assert_eq!(
            snap_margin.cursor_cell,
            Some(snap_margin.grid.cell_bounds(0, cols - 1, 1))
        );
        assert!(
            snap_margin.non_ascii_cells.iter().all(|c| c.row != 0),
            "right-margin wide glyph must drop intact rather than stay half-painted"
        );
        let margin_prefix_span = snap_margin
            .ascii_spans
            .iter()
            .find(|s| s.row == 0 && s.col == 0)
            .expect("prefix before right-margin wide glyph stays intact");
        assert_eq!(
            (
                margin_prefix_span.text.as_str(),
                margin_prefix_span.x_offset_dp
            ),
            (margin_prefix.as_str(), 0)
        );
        visual.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(None, "", None, window, cx);
            });
        });
        let snap_margin_restored = refresh_snap(&mut visual);
        assert!(snap_margin_restored.marked_text.is_none());
        assert_eq!(
            snap_margin_restored
                .non_ascii_cells
                .iter()
                .filter(|c| c.row == 0)
                .map(|c| (c.col, c.x_offset_dp))
                .collect::<Vec<_>>(),
            vec![(margin_lead, 0)]
        );
    }

    #[test]
    fn wsl_link_click_avoids_sync_unc_fs_syscalls_and_revalidates_changed_target() {
        use crate::file_links::{FileLinkRoute, FileLinkRouteState, FileLinkWslTarget};
        use gpui::MouseButton;
        use runner_core::app_paths::test_hooks::assert_no_fs_syscalls_under;
        use runner_terminal::terminal::LinkTarget;

        struct WslLinkHost {
            pane: WheelPane,
            font_size: f32,
        }

        impl Render for WslLinkHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let route = FileLinkRoute::new(
                    cx.entity().downgrade(),
                    |_, _| None,
                    |_, _| None,
                    |_, _| {},
                    |_, _| FileLinkRouteState {
                        local: true,
                        panel_open: false,
                        wsl: Some(FileLinkWslTarget {
                            distro: "Ubuntu".into(),
                            user: "alice".into(),
                            // Keep the fixture distro stopped so draining background
                            // revalidation never performs real UNC `metadata` on a
                            // developer's Windows Ubuntu install (#988 MF-3).
                            session_running: false,
                        }),
                    },
                );
                let style = TerminalStyle {
                    palette: runner_terminal::palette::RUNNER,
                    font: crate::app_settings::AppSettings::default()
                        .terminal_font_family
                        .font(cx),
                    font_size: self.font_size,
                    app_zoom: 1.,
                    line_height_factor: crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
                    icon_font: None,
                    copy_on_select: false,
                };
                div().size_full().p(px(20.)).child(
                    div()
                        .debug_selector(|| "WSL_LINK_PANE".into())
                        .w(px(420.))
                        .h(px(180.))
                        .p(px(10.))
                        .child(
                            TerminalElement::new(
                                Arc::clone(&self.pane.terminal),
                                self.pane.interaction.clone(),
                                self.pane.input.clone(),
                                self.pane.focus.clone(),
                                true,
                                true,
                                style,
                            )
                            .file_links(Some(route)),
                        ),
                )
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let runtime = Arc::new(RecordingRuntime::default());
        let core = test_core(temp.path(), Arc::clone(&runtime));
        let role = probe_role(&core);
        let terminal = spawn_terminal(&core, &runtime, &role, temp.path());
        let mut cx = TestAppContext::single();
        let store_dir = temp.path().join("store");
        std::fs::create_dir_all(&store_dir).unwrap();
        crate::app_store::test_lifecycle_store(&mut cx, &store_dir);
        let pane = wheel_pane(&mut cx, &terminal);
        let interaction = pane.interaction.clone();
        let window = cx.add_window(|_, _| WslLinkHost {
            pane,
            font_size: 14.,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(500.), px(260.)));
        visual.refresh().unwrap();

        let bounds = visual.debug_bounds("WSL_LINK_PANE").unwrap();
        let cell_width = visual.update(|window, cx| {
            let font = crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx);
            let id = window.text_system().resolve_font(&font);
            window
                .text_system()
                .em_advance(id, px(14.))
                .unwrap_or(px(8.4))
        });
        let row_h = px(super::row_height(
            14.,
            crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT,
        ));
        let line0_cell = point(
            bounds.left() + px(10.) + cell_width * 4. + px(1.),
            bounds.top() + px(10.) + row_h * 0.5,
        );
        let link_mod = if cfg!(target_os = "macos") {
            gpui::Modifiers::command()
        } else {
            gpui::Modifiers::control()
        };
        let unc_root = std::path::Path::new(r"\\wsl.localhost\Ubuntu");

        let dispatch_move = |visual: &mut VisualTestContext, pos, mods| {
            visual.update(|window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: pos,
                        pressed_button: None,
                        modifiers: mods,
                    }),
                    cx,
                )
            });
        };
        let dispatch_down = |visual: &mut VisualTestContext, pos, mods| {
            visual.update(|window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                        button: MouseButton::Left,
                        position: pos,
                        modifiers: mods,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                )
            });
        };
        let dispatch_up = |visual: &mut VisualTestContext, pos, mods| {
            visual.update(|window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                        button: MouseButton::Left,
                        position: pos,
                        modifiers: mods,
                        click_count: 1,
                    }),
                    cx,
                )
            });
        };

        // 1. Unhovered WSL Linux path on `mouse_down`/`mouse_up`: zero UNC FS
        // syscalls on both the foreground GPUI thread and after background drain.
        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[H/home/alice/repo/src/main.rs",
            |t| snapshot_cell_char(t, 0, 0) == Some('/'),
        );
        visual.refresh().unwrap();
        assert_no_fs_syscalls_under(unc_root, || {
            dispatch_down(&mut visual, line0_cell, link_mod);
            dispatch_up(&mut visual, line0_cell, link_mod);
            visual.run_until_parked();
        });
        assert_eq!(visual.cx.opened_url(), None);

        // 2. Stale-click interleaving: hover URL A, press link-click down, replace
        // the exact same cells with URL B, trigger hover refresh so `hover_signature`
        // advances while the old `hovered_link` (A) stays cached with a pending
        // `hover_lookup_task`, and release BEFORE draining the executor.
        // `mouse_up` must NOT fast-path open stale URL A, and async revalidation
        // must drop the click without ever touching real UNC paths.
        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[Hhttps://example.org/stale",
            |t| snapshot_cell_char(t, 0, 20) == Some('s'),
        );
        visual.refresh().unwrap();
        visual.simulate_mouse_move(line0_cell, None, link_mod);
        visual.run_until_parked();
        assert_eq!(
            interaction.read_with(&visual, |i, _| i.hovered_link().map(|l| l.target.clone())),
            Some(LinkTarget::Url("https://example.org/stale".into()))
        );
        assert_no_fs_syscalls_under(unc_root, || {
            dispatch_down(&mut visual, line0_cell, link_mod);
        });
        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[Hhttps://example.org/other",
            |t| snapshot_cell_char(t, 0, 20) == Some('o'),
        );
        visual.refresh().unwrap();
        // Force hover refresh WITHOUT draining the background executor so
        // `hover_signature` is updated while `hovered_link` still holds stale A.
        assert_no_fs_syscalls_under(unc_root, || {
            dispatch_move(&mut visual, line0_cell, link_mod);
        });
        let (retained_target, lookup_pending) = interaction.read_with(&visual, |i, _| {
            (
                i.hovered_link().map(|l| l.target.clone()),
                i.hover_lookup_task.is_some(),
            )
        });
        assert_eq!(
            retained_target,
            Some(LinkTarget::Url("https://example.org/stale".into())),
            "hover refresh must retain old overlapping link while async lookup is pending"
        );
        assert!(
            lookup_pending,
            "WSL hover refresh must have a pending async lookup before mouse_up"
        );
        assert_no_fs_syscalls_under(unc_root, || {
            dispatch_up(&mut visual, line0_cell, link_mod);
        });
        assert_eq!(
            visual.cx.opened_url(),
            None,
            "pending hover lookup must prevent fast-path opening stale URL A"
        );
        assert_no_fs_syscalls_under(unc_root, || {
            visual.run_until_parked();
        });
        assert_eq!(visual.cx.opened_url(), None);

        // 3. Matching completed hover target: `mouse_down` + `mouse_up` opens
        // immediately with zero UNC FS syscalls.
        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[Hhttps://example.org/fast",
            |t| snapshot_cell_char(t, 0, 20) == Some('f'),
        );
        visual.refresh().unwrap();
        visual.simulate_mouse_move(line0_cell, None, link_mod);
        visual.run_until_parked();
        assert_no_fs_syscalls_under(unc_root, || {
            dispatch_down(&mut visual, line0_cell, link_mod);
            dispatch_up(&mut visual, line0_cell, link_mod);
        });
        assert_eq!(
            visual.cx.opened_url().as_deref(),
            Some("https://example.org/fast")
        );

        // 4. Unrelated output changes `last_seq` between `mouse_down` and `mouse_up`
        // while the hovered target stays in place: `mouse_up` does zero UNC FS
        // syscalls and opens via async background revalidation.
        emit_output(
            &runtime,
            &terminal,
            b"\x1b[2J\x1b[Hhttps://example.org/async-ok",
            |t| snapshot_cell_char(t, 0, 20) == Some('a'),
        );
        visual.refresh().unwrap();
        visual.simulate_mouse_move(line0_cell, None, link_mod);
        visual.run_until_parked();
        assert_no_fs_syscalls_under(unc_root, || {
            dispatch_down(&mut visual, line0_cell, link_mod);
        });
        emit_output(&runtime, &terminal, b"\r\n\r\nstatus line", |t| {
            snapshot_cell_char(t, 2, 0) == Some('s')
        });
        visual.refresh().unwrap();
        assert_no_fs_syscalls_under(unc_root, || {
            dispatch_up(&mut visual, line0_cell, link_mod);
        });
        assert_eq!(
            visual.cx.opened_url().as_deref(),
            Some("https://example.org/fast"),
            "stale-signature click must wait for async background revalidation"
        );
        assert_no_fs_syscalls_under(unc_root, || {
            visual.run_until_parked();
        });
        assert_eq!(
            visual.cx.opened_url().as_deref(),
            Some("https://example.org/async-ok")
        );
    }

    #[test]
    fn remote_terminal_mirror_paints_replaces_deletes_and_releases_static_graphics() {
        use super::super::graphics::{
            enable_paint_trace, take_paint_trace, PaintEvent, TerminalTextureCache,
        };
        use runner_core::companion::{
            TerminalGraphicsDelete, TerminalImagePlacement, TerminalScreen,
        };
        use runner_core::protocol::{
            terminal::{
                FrameSink, SnapshotFormat, StaticGraphicsFrame, StaticGraphicsOp,
                TerminalAttachment, TerminalFrame, TerminalSnapshot, TerminalSubscription,
            },
            ClientError, DaemonClient, EventError, EventSubscription, Request, Response, Transport,
        };
        use std::time::{Duration, Instant};

        struct ClosedEvents;
        impl EventSubscription for ClosedEvents {
            fn recv(
                &mut self,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = std::result::Result<
                                runner_core::protocol::ClientEvent,
                                EventError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Err(EventError::Closed) })
            }
        }
        type SharedSink = Arc<Mutex<Option<FrameSink>>>;
        struct PushSub(SharedSink);
        impl TerminalSubscription for PushSub {
            fn recv(&mut self) -> std::result::Result<TerminalFrame, ClientError> {
                Err(ClientError::msg("push only"))
            }
            fn cancellation(&self) -> Arc<dyn Fn() + Send + Sync> {
                Arc::new(|| {})
            }
            fn install_sink(&mut self, sink: FrameSink) -> bool {
                *self.0.lock().unwrap() = Some(sink);
                true
            }
        }
        struct RemoteTransport {
            snapshots: Mutex<std::collections::VecDeque<TerminalSnapshot>>,
            sinks: Mutex<Vec<SharedSink>>,
        }
        impl Transport for RemoteTransport {
            fn call(&self, _request: Request) -> std::result::Result<Response, ClientError> {
                Err(ClientError::msg("unused"))
            }
            fn subscribe(&self) -> Box<dyn EventSubscription> {
                Box::new(ClosedEvents)
            }
            fn attach(&self, _id: &str) -> std::result::Result<TerminalAttachment, ClientError> {
                let snapshot = self.snapshots.lock().unwrap().pop_front().unwrap();
                let slot: SharedSink = Arc::default();
                self.sinks.lock().unwrap().push(Arc::clone(&slot));
                Ok(TerminalAttachment {
                    subscriber_id: self.sinks.lock().unwrap().len() as u64,
                    snapshot,
                    frames: Box::new(PushSub(slot)),
                })
            }
        }

        let make_png = |rgba: [u8; 4]| -> runner_core::protocol::terminal::SharedBytes {
            let mut pixels = Vec::with_capacity(4 * 4 * 4);
            for _ in 0..16 {
                pixels.extend_from_slice(&rgba);
            }
            let frame = runner_terminal::kitty::validate_and_encode_static_graphics(
                runner_core::protocol::terminal::RawStaticGraphicsFrame {
                    screen: TerminalScreen::Primary,
                    op: runner_core::protocol::terminal::RawStaticGraphicsOp::Image {
                        image_id: 1,
                        image_number: 0,
                        format: runner_core::protocol::terminal::RawStaticImageFormat::Rgba,
                        width: 4,
                        height: 4,
                        compression: runner_core::protocol::terminal::RawStaticCompression::None,
                        data: pixels.into(),
                        placement: None,
                    },
                },
            )
            .unwrap();
            let StaticGraphicsOp::PutImage { png, .. } = frame.op else {
                unreachable!();
            };
            png
        };

        let transport = Arc::new(RemoteTransport {
            snapshots: Mutex::new(std::collections::VecDeque::from([
                TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: true,
                    seq: 1,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 12,
                    cell_width: 10,
                    cell_height: 20,
                    bytes: Vec::new(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
                TerminalSnapshot {
                    graphics_owner: false,
                    remote_graphics: true,
                    seq: 20,
                    format: SnapshotFormat::Vt,
                    unavailable: false,
                    cols: 40,
                    rows: 12,
                    cell_width: 10,
                    cell_height: 20,
                    bytes: b"FRESH".to_vec(),
                    title_stack: Vec::new(),
                    stream: None,
                    unfinished_len: 0,
                    preceding_char: None,
                    activity: None,
                    controller: Default::default(),
                },
            ])),
            sinks: Mutex::default(),
        });

        let terminal = TerminalMirror::attach_remote(
            DaemonClient::new(transport.clone()),
            "remote-paint".into(),
            Arc::new(|| {}),
        )
        .unwrap();
        let _view_lease = terminal.view();

        let mut cx = TestAppContext::single();
        cx.background_executor.allow_parking();
        let pane = wheel_pane(&mut cx, &terminal);
        let window = cx.add_window(|_, _| CaptureHost {
            pane,
            captured: Arc::new(Mutex::new(None)),
            pad_x: 0.,
            pad_y: 0.,
            pane_w: 600.,
            pane_h: 360.,
            font_size: 15.,
            line_height_factor: 1.4,
            find: None,
        });
        let mut visual = VisualTestContext::from_window(window.into(), &cx);
        visual.simulate_resize(gpui::size(px(600.), px(360.)));
        let store = visual.update(|_, cx| TerminalTextureCache::attach_mirror(&terminal, cx));
        let mirror_id = terminal.mirror_id();

        let send = |frame: TerminalFrame| {
            let guard = transport.sinks.lock().unwrap();
            let slot = guard.last().unwrap().lock().unwrap();
            assert!(slot.as_ref().unwrap()(Some(frame)));
        };
        let wait_seq = |expected: u64| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while terminal.output_activity().last_seq < expected {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for seq {expected}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // 1. Paint remote static image in chosen cells (`row 2, col 3`, `6x3`).
        send(TerminalFrame::Output {
            seq: 2,
            bytes: b"\x1b[3;4H".to_vec().into(),
        });
        send(TerminalFrame::Graphics {
            seq: 3,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 49408,
                    image_number: 0,
                    width: 4,
                    height: 4,
                    png: make_png([255, 0, 0, 255]),
                    placement: Some(TerminalImagePlacement {
                        columns: 6,
                        rows: 3,
                        ..Default::default()
                    }),
                },
            },
        });
        wait_seq(3);

        visual.update(|_, cx| enable_paint_trace(cx));
        paint_window(&mut visual, window);
        visual.run_until_parked();
        paint_window(&mut visual, window);
        let events = visual.update(|_, cx| take_paint_trace(cx));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, PaintEvent::Image { image_id: 49408, .. })),
            "remote static graphics must paint through TerminalElement + TextureStore; events={events:?}"
        );
        assert_eq!(store.cached_count(mirror_id), 1);

        // 2. Replace image 49408 with a new generation -> old texture is released and new one paints.
        let released_before_replace = store.released_count();
        send(TerminalFrame::Graphics {
            seq: 4,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 49408,
                    image_number: 0,
                    width: 4,
                    height: 4,
                    png: make_png([0, 0, 255, 255]),
                    placement: Some(TerminalImagePlacement {
                        columns: 6,
                        rows: 3,
                        ..Default::default()
                    }),
                },
            },
        });
        wait_seq(4);
        terminal.flush();
        paint_window(&mut visual, window);
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_count(mirror_id) == 1
                    && store.released_count() > released_before_replace
            },
            "replacing remote image must release previous texture generation",
        );

        // 3. Delete (`free_data: true`) removes painted image and releases cached texture.
        let released_before_del = store.released_count();
        send(TerminalFrame::Graphics {
            seq: 5,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::Delete {
                    selector: TerminalGraphicsDelete::ById {
                        image_id: 49408,
                        placement_id: 0,
                    },
                    free_data: true,
                },
            },
        });
        wait_seq(5);
        terminal.flush();
        wait_for_texture_state(
            &mut visual,
            &store,
            || store.cached_count(mirror_id) == 0 && store.released_count() > released_before_del,
            "deleting remote image must release its cached texture",
        );

        // 4. Put another image, then resync with fresh snapshot -> must release cached texture cleanly.
        send(TerminalFrame::Graphics {
            seq: 6,
            graphics: StaticGraphicsFrame {
                screen: TerminalScreen::Primary,
                op: StaticGraphicsOp::PutImage {
                    image_id: 49409,
                    image_number: 0,
                    width: 4,
                    height: 4,
                    png: make_png([0, 255, 0, 255]),
                    placement: Some(TerminalImagePlacement {
                        columns: 4,
                        rows: 2,
                        ..Default::default()
                    }),
                },
            },
        });
        wait_seq(6);
        terminal.flush();
        paint_window(&mut visual, window);
        visual.run_until_parked();
        assert_eq!(store.cached_count(mirror_id), 1);

        let released_before_resync = store.released_count();
        {
            let guard = transport.sinks.lock().unwrap();
            let slot = guard.last().unwrap().lock().unwrap();
            let _ = slot.as_ref().unwrap()(Some(TerminalFrame::Resync));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while terminal.visible_lines()[0] != "FRESH" {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for fresh snapshot"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        terminal.flush();
        wait_for_texture_state(
            &mut visual,
            &store,
            || {
                store.cached_count(mirror_id) == 0
                    && store.released_count() > released_before_resync
            },
            "fresh remote snapshot must release cached remote textures",
        );
    }
}
