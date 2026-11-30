//! Custom GPUI element painting the terminal screen view: cell
//! backgrounds as quads, glyphs as shaped lines, cursor on top.
//!
//! Alignment strategy: same-style ASCII spans are shaped as one run
//! (monospace advance == cell width, so columns stay true); custom
//! terminal graphics are painted procedurally; remaining non-ASCII is
//! shaped per cell and painted at its own column origin, so a fallback
//! font's advance can never skew the grid. gpui caches shaped lines,
//! so per-cell shaping of repetitive glyphs stays cheap.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    fill, outline, point, px, relative, size, AnyTooltip, AnyView, App, Bounds, ContentMask,
    Context, CursorStyle, DispatchPhase, Element, Entity, FocusHandle, Font, FontFallbacks,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId,
    MouseButton as GpuiMouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollDelta, ScrollEvent, ShapedLine, SharedString, Style, Task, TextAlign, TextRun,
    UnderlineStyle, Window,
};

use runner_app::terminal_ime::{TerminalInput, TerminalInputHandler};
use runner_app::terminal_resize::{
    size_push_verdict, terminal_grid_size, SizePushVerdict, TerminalGridSize,
};
use runner_app::theme;
use runner_app::ui::tooltip::tooltip_view;
use runner_terminal::mappings::{
    encode_mouse_motion, encode_mouse_press, encode_mouse_release, MouseButton, MouseModifiers,
};
use runner_terminal::palette::{self, Color, NamedColor, Rgb, TerminalPalette};
use runner_terminal::terminal::{
    FileLinkContext, LinkLookup, LinkTarget, TerminalLink, TerminalMirror,
};
use runner_terminal::{
    point_to_viewport, viewport_to_point, CellFlags as Flags, Column, CursorShape, GridPoint,
    SelectionKind as SelectionType, Side, TerminalModeFlags as TermMode, ViewportPoint,
    ViewportSnapshot,
};

use super::glyphs::{snapped_cell_bounds, ProceduralCell};
use crate::file_links::FileLinkRoute;

/// A terminal row's height in pixels: the font size times the line-height
/// setting, rounded so rows land on whole pixels.
pub fn row_height(font_size: f32, line_height_factor: f32) -> f32 {
    (font_size * line_height_factor).round()
}

#[derive(Clone, Copy)]
struct TerminalGeometry {
    bounds: Bounds<Pixels>,
    cell_width: Pixels,
    line_height: Pixels,
    cols: usize,
    rows: usize,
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
        initial: TerminalHit,
        alt_click: bool,
        moved: bool,
        started_at: Instant,
        column_select: bool,
    },
    Reported {
        last: (usize, usize, MouseModifiers),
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
    #[cfg(test)]
    content: SharedString,
    view: AnyView,
    mouse_position: Point<Pixels>,
}

type HoverSignature = (GridPoint, u64, usize, (u16, u16), Option<PathBuf>);

pub(crate) struct TerminalInteraction {
    session: Arc<TerminalMirror>,
    pub(crate) pane_size: Option<TerminalGridSize>,
    scroll_accumulator: f32,
    drag: Option<DragState>,
    next_generation: u64,
    hovered_link: Option<TerminalLink>,
    hover_link_generation: u64,
    hover_signature: Option<HoverSignature>,
    hover_lookup_task: Option<Task<()>>,
    hover_tooltip_task: Option<Task<()>>,
    hover_tooltip_ready: bool,
    hover_modifiers: Option<(bool, bool, bool, bool)>,
    link_modifier_held: bool,
    hover_since: Option<Instant>,
    link_tooltip: Option<LinkTooltip>,
    blink: CursorBlink,
}

impl TerminalInteraction {
    pub(crate) fn new(session: Arc<TerminalMirror>) -> Self {
        Self {
            session,
            pane_size: None,
            scroll_accumulator: 0.,
            drag: None,
            next_generation: 0,
            hovered_link: None,
            hover_link_generation: 0,
            hover_signature: None,
            hover_lookup_task: None,
            hover_tooltip_task: None,
            hover_tooltip_ready: false,
            hover_modifiers: None,
            link_modifier_held: false,
            hover_since: None,
            link_tooltip: None,
            blink: CursorBlink::default(),
        }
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
            ScrollDelta::Lines(point) => point.y,
            ScrollDelta::Pixels(point) => f32::from(point.y) / f32::from(window.line_height()),
        };
        let whole = accumulate_scroll(&mut self.scroll_accumulator, lines);
        if whole == 0 {
            return false;
        }
        if interactive {
            let (column, row) = viewport_cell(geometry, event.position);
            self.session
                .scroll(whole, event.modifiers.shift, column, row);
        } else {
            self.session.scroll_local(whole);
        }
        true
    }

    fn link_tooltip(
        &mut self,
        target: LinkTarget,
        modifier_held: bool,
        decision: crate::file_links::FileLinkDecision,
        local: bool,
        mouse_position: Point<Pixels>,
        cx: &mut App,
    ) -> Option<LinkTooltip> {
        let content =
            crate::file_links::link_tooltip_content(&target, modifier_held, decision, local, cx)?;
        if let Some(cached) = self.link_tooltip.as_ref().filter(|cached| {
            cached.target == target
                && cached.modifier_held == modifier_held
                && cached.decision == decision
                && cached.local == local
        }) {
            return Some(cached.clone());
        }
        let tooltip = LinkTooltip {
            target,
            modifier_held,
            decision,
            local,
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
        if !interactive {
            self.hover_signature = None;
            self.hover_lookup_task = None;
            self.hover_tooltip_task = None;
            self.hover_tooltip_ready = false;
            self.hover_since = None;
            let had_link = self.hovered_link.take().is_some();
            if had_link {
                self.hover_link_generation = self.hover_link_generation.wrapping_add(1);
            }
            return had_link || modifiers_changed;
        }

        let point = hit_test(&self.session, geometry, position).point;
        let activity = self.session.output_activity();
        let display_offset = snapshot.display_offset();
        let signature = (
            point,
            activity.last_seq,
            display_offset,
            (snapshot.cols() as u16, snapshot.rows() as u16),
            link_context.extra_root.clone(),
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
        let hit = hit_test(&self.session, geometry, event.position);
        let mode = self.session.mode();
        let modifiers = mouse_modifiers(event.modifiers);
        let reporting =
            interactive && mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift;
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;

        if interactive && button == MouseButton::Left && link_modifier(event.modifiers) {
            if let Some(link) = self.session.link_at_with(hit.point, link_context) {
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
                    rows: geometry.rows,
                });
                return;
            }
        }

        if reporting {
            if let Some(bytes) = encode_mouse_press(
                mode,
                button,
                hit.viewport_column,
                hit.viewport_row,
                modifiers,
                false,
            ) {
                let _ = self.session.write_user_bytes(&bytes);
            }
            self.drag = Some(DragState {
                generation,
                button,
                kind: DragKind::Reported {
                    last: (hit.viewport_column, hit.viewport_row, modifiers),
                },
                autoscroll: 0,
                endpoint_column: hit.point.column.0,
                endpoint_side: hit.side,
                rows: geometry.rows,
            });
            return;
        }

        match button {
            MouseButton::Left => {
                let column_select = if event.modifiers.shift {
                    let column_select = self.session.selection_type() == Some(SelectionType::Block);
                    self.session.update_selection(hit.point, hit.side);
                    column_select
                } else {
                    let ty = match event.click_count {
                        2 => SelectionType::Semantic,
                        count if count >= 3 => SelectionType::Lines,
                        _ if event.modifiers.alt => SelectionType::Block,
                        _ => SelectionType::Simple,
                    };
                    self.session.start_selection(ty, hit.point, hit.side);
                    ty == SelectionType::Block
                };
                self.drag = Some(DragState {
                    generation,
                    button,
                    kind: DragKind::Local {
                        initial: hit,
                        alt_click: event.modifiers.alt && interactive,
                        moved: false,
                        started_at: Instant::now(),
                        column_select,
                    },
                    autoscroll: 0,
                    endpoint_column: hit.point.column.0,
                    endpoint_side: hit.side,
                    rows: geometry.rows,
                });
                self.spawn_autoscroll(generation, cx);
            }
            MouseButton::Right => {
                if !self.session.selection_contains(hit.point)
                    && !self.session.cell_is_whitespace(hit.point)
                {
                    self.session
                        .start_selection(SelectionType::Semantic, hit.point, hit.side);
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
                let modifiers = mouse_modifiers(event.modifiers);
                let current = (hit.viewport_column, hit.viewport_row, modifiers);
                if interactive && *last != current {
                    if let Some(bytes) = encode_mouse_motion(
                        self.session.mode(),
                        drag.button,
                        hit.viewport_column,
                        hit.viewport_row,
                        modifiers,
                        false,
                    ) {
                        let _ = self.session.write_user_bytes(&bytes);
                    }
                }
                *last = current;
            }
            DragKind::Local {
                initial,
                moved,
                column_select,
                ..
            } => {
                drag.autoscroll = autoscroll_amount(geometry.bounds, event.position);
                if drag.autoscroll > 0 {
                    hit = viewport_edge_hit(&self.session, geometry, hit, *column_select, true);
                } else if drag.autoscroll < 0 {
                    hit = viewport_edge_hit(&self.session, geometry, hit, *column_select, false);
                }
                *moved |= hit.point != initial.point || hit.side != initial.side;
                drag.endpoint_column = hit.point.column.0;
                drag.endpoint_side = hit.side;
                drag.rows = geometry.rows;
                self.session.update_selection(hit.point, hit.side);
            }
        }
        self.drag = Some(drag);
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
            } if interactive
                && link_modifier(event.modifiers)
                && self
                    .session
                    .link_at_with(hit.point, link_context)
                    .is_some_and(|link| link.target == target) =>
            {
                match target {
                    LinkTarget::Url(uri) => cx.open_url(&uri),
                    LinkTarget::File { path, line, column } => {
                        let target = crate::file_links::FileLinkTarget { path, line, column };
                        match file_links.cloned() {
                            Some(route) => cx.defer(move |cx| route.open(target, cx)),
                            None => crate::file_links::open_file_in_editor(target, cx),
                        }
                    }
                }
            }
            DragKind::Link { .. } => {}
            DragKind::Reported { .. } => {
                let modifiers = mouse_modifiers(event.modifiers);
                if interactive {
                    if let Some(bytes) = encode_mouse_release(
                        self.session.mode(),
                        button,
                        hit.viewport_column,
                        hit.viewport_row,
                        modifiers,
                        false,
                    ) {
                        let _ = self.session.write_user_bytes(&bytes);
                    }
                }
            }
            DragKind::Local {
                alt_click: true,
                moved: false,
                started_at,
                ..
            } if interactive
                && started_at.elapsed() <= Duration::from_millis(500)
                && self
                    .session
                    .selection_text()
                    .is_none_or(|selection| selection.chars().count() <= 1) =>
            {
                self.session.clear_selection();
                self.session
                    .move_cursor_to_viewport(hit.viewport_column, hit.viewport_row);
            }
            DragKind::Local { .. } => {
                if copy_on_select {
                    if let Some(text) = self.session.selection_text() {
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
        if drag.generation != generation || !matches!(drag.kind, DragKind::Local { .. }) {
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
        self.session.update_selection(point, drag.endpoint_side);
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
        geometry.rows.saturating_sub(1)
    };
    let viewport_column = if column_select {
        hit.viewport_column
    } else if top {
        0
    } else {
        geometry.cols.saturating_sub(1)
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

/// Adds a find match's cell to its row's quad. Cells join by grid column
/// and match: summed widths drift from `cell_width * col` at fractional
/// cell widths, so comparing pixel edges would split one match into boxes.
fn push_match_cell(
    quads: &mut Vec<Bounds<Pixels>>,
    end: &mut Option<(usize, usize, usize)>,
    (found, row, col, cell_cols): (usize, usize, usize, usize),
    cell: Bounds<Pixels>,
) {
    match (*end, quads.last_mut()) {
        (Some(last_end), Some(last)) if last_end == (found, row, col) => {
            last.size.width += cell.size.width;
        }
        _ => quads.push(cell),
    }
    *end = Some((found, row, col + cell_cols));
}

fn point_for_viewport(display_offset: usize, row: usize, column: usize) -> GridPoint {
    viewport_to_point(display_offset, ViewportPoint::new(row, Column(column)))
}

fn cell_and_side(local_x: f32, cell_width: f32, raw_column: usize) -> (usize, Side) {
    let offset = local_x - raw_column as f32 * cell_width;
    (
        raw_column,
        if offset <= cell_width / 2. {
            Side::Left
        } else {
            Side::Right
        },
    )
}

fn hit_test(
    session: &TerminalMirror,
    geometry: TerminalGeometry,
    position: Point<Pixels>,
) -> TerminalHit {
    let (raw_column, viewport_row) = viewport_cell(geometry, position);
    let local_x = f32::from(position.x - geometry.bounds.left()).clamp(
        0.,
        (f32::from(geometry.cell_width) * geometry.cols as f32).max(1.) - 0.001,
    );
    let display_offset = session.display_offset();
    let (column, side) = cell_and_side(local_x, f32::from(geometry.cell_width), raw_column);
    TerminalHit {
        point: point_for_viewport(display_offset, viewport_row, column),
        side,
        viewport_column: raw_column,
        viewport_row,
    }
}

fn viewport_cell(geometry: TerminalGeometry, position: Point<Pixels>) -> (usize, usize) {
    let grid_width = f32::from(geometry.cell_width) * geometry.cols as f32;
    let grid_height = f32::from(geometry.line_height) * geometry.rows as f32;
    let local_x =
        f32::from(position.x - geometry.bounds.left()).clamp(0., grid_width.max(1.) - 0.001);
    let local_y =
        f32::from(position.y - geometry.bounds.top()).clamp(0., grid_height.max(1.) - 0.001);
    let raw_column = (local_x / f32::from(geometry.cell_width)) as usize;
    let viewport_row = (local_y / f32::from(geometry.line_height)) as usize;

    (raw_column, viewport_row)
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

/// Text shaped for painting a cell. Plain spaces stay unshaped outside
/// decorated runs, while spaces inside a hovered link or carrying underline or
/// strikethrough decorations are kept so the decoration runs continuously.
fn painted_cell_text(
    c: char,
    zerowidth: Option<&[char]>,
    hidden: bool,
    decorated: bool,
) -> Option<String> {
    if hidden {
        return None;
    }
    cell_text(c, zerowidth).or_else(|| decorated.then(|| String::from(' ')))
}

fn text_presentation_font(base: &Font) -> Font {
    let symbols = runner_app::platform_fonts::TERMINAL_SYMBOL_FALLBACKS;
    if symbols.is_empty() {
        return base.clone();
    }
    let mut families = base
        .fallbacks
        .as_ref()
        .map(|fallbacks| fallbacks.fallback_list().to_vec())
        .unwrap_or_default();
    families.extend(symbols.iter().map(|family| (*family).to_owned()));
    let mut font = base.clone();
    font.fallbacks = Some(FontFallbacks::from_fonts(families));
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
    pub copy_on_select: bool,
}

impl TerminalStyle {
    pub fn row_height(&self) -> f32 {
        row_height(self.font_size, self.line_height_factor)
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
            style,
            find: None,
            file_links: None,
        }
    }

    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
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
                    move_hitbox.is_hovered(window),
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
                return;
            }
            if interaction.read(cx).drag.is_none() {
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

pub struct GridPrepaint {
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    find_matches: Vec<Bounds<Pixels>>,
    find_current: Vec<Bounds<Pixels>>,
    selections: Vec<Bounds<Pixels>>,
    procedural: Vec<ProceduralCell>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<(Bounds<Pixels>, CursorShape)>,
    cursor_procedural: Option<ProceduralCell>,
    cursor_text: Option<(Point<Pixels>, ShapedLine)>,
    cursor_cell: Option<Bounds<Pixels>>,
    marked_text: Option<(Bounds<Pixels>, ShapedLine, Hsla)>,
    cell_width: Pixels,
    line_height: Pixels,
    cols: usize,
    rows: usize,
    mode: TermMode,
    hovered_link: Option<TerminalLink>,
    link_modifier_held: bool,
    hitbox: Hitbox,
}

struct StyledSpan {
    col: usize,
    text: String,
    runs: Vec<TextRun>,
    /// True only while every cell in the span is narrow ASCII; only
    /// such spans may be extended (their byte len == column count and
    /// the monospace advance is exact).
    ascii_only: bool,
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
        let font_size = px(self.style.font_size);
        let font_id = text_system.resolve_font(&base_font);
        let cell_width = text_system
            .em_advance(font_id, font_size)
            .unwrap_or(px(self.style.font_size * 0.6));
        let line_height = px(self.style.row_height());
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        if !self.session.control().desktop() {
            self.input.update(cx, |input, _| {
                input.cancel_composition();
            });
        }
        let measured = terminal_grid_size(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            f32::from(cell_width),
            f32::from(line_height),
        );
        self.interaction
            .update(cx, |interaction, _| interaction.pane_size = measured);
        let (last_cols, last_rows) = self.session.size();
        match size_push_verdict(
            measured,
            TerminalGridSize {
                cols: last_cols,
                rows: last_rows,
            },
            self.resize_owner,
        ) {
            SizePushVerdict::Push(size) => {
                // Keep timing and formatting out of release prepaint unless
                // debug tracing is explicitly enabled.
                if tracing::enabled!(tracing::Level::DEBUG) {
                    let started = Instant::now();
                    self.session.resize(size.cols, size.rows, 0, 0);
                    tracing::debug!(
                        "terminal resize prepaint: session={} size={}x{} push_us={}",
                        self.session.session_id(),
                        size.cols,
                        size.rows,
                        started.elapsed().as_micros(),
                    );
                } else {
                    self.session.resize(size.cols, size.rows, 0, 0);
                }
            }
            SizePushVerdict::Unchanged | SizePushVerdict::SuppressedNonOwner => {}
            SizePushVerdict::SuppressedUnplaced => {
                return GridPrepaint {
                    backgrounds: Vec::new(),
                    find_matches: Vec::new(),
                    find_current: Vec::new(),
                    selections: Vec::new(),
                    procedural: Vec::new(),
                    lines: Vec::new(),
                    cursor: None,
                    cursor_procedural: None,
                    cursor_text: None,
                    cursor_cell: None,
                    marked_text: None,
                    cell_width,
                    line_height,
                    cols: last_cols as usize,
                    rows: last_rows as usize,
                    mode: TermMode::NONE,
                    hovered_link: None,
                    link_modifier_held: false,
                    hitbox,
                };
            }
        }
        let snapshot = self.session.viewport_snapshot();
        let (cols, rows) = (snapshot.cols() as u16, snapshot.rows() as u16);
        let geometry = TerminalGeometry {
            bounds,
            cell_width,
            line_height,
            cols: cols as usize,
            rows: rows as usize,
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
                        crate::file_links::FileLinkPanelState::PanelOff,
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
            let tooltip = self.interaction.update(cx, |interaction, cx| {
                match interaction.link_tooltip(
                    target,
                    link_modifier_held,
                    decision,
                    local,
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
        let mut backgrounds: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
        let mut selections: Vec<Bounds<Pixels>> = Vec::new();
        let mut selection_end = None;
        let mut find_matches: Vec<Bounds<Pixels>> = Vec::new();
        let mut find_current: Vec<Bounds<Pixels>> = Vec::new();
        let mut find_match_end = None;
        let mut find_current_end = None;
        let find_text = theme::find_highlight().text;
        let mut procedural = Vec::new();
        let mut spans: Vec<(usize, StyledSpan)> = Vec::new();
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
        let highlights = self
            .find
            .as_ref()
            .and_then(|find| find.read(cx).highlights(&snapshot));
        let (highlighted, current_match) = highlights
            .map(|highlights| (highlights.matches, highlights.current))
            .unwrap_or((&[], None));
        let mut next_match = 0;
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
            if cell.selected && !flags.contains(Flags::WIDE_CHAR_SPACER) {
                let quad_bounds = Bounds::new(
                    point(
                        bounds.left() + cell_width * col as f32,
                        bounds.top() + line_height * row as f32,
                    ),
                    size(cell_width * cell_cols as f32, line_height),
                );
                match (selection_end, selections.last_mut()) {
                    (Some((last_row, last_column)), Some(last))
                        if last_row == row && last_column == col =>
                    {
                        last.size.width += quad_bounds.size.width;
                    }
                    _ => selections.push(quad_bounds),
                }
                selection_end = Some((row, col + cell_cols));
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
                let quad_bounds = Bounds::new(
                    point(
                        bounds.left() + cell_width * col as f32,
                        bounds.top() + line_height * row as f32,
                    ),
                    size(cell_width * cell_cols as f32, line_height),
                );
                let cell_at = (next_match, row, col, cell_cols);
                if in_current {
                    push_match_cell(
                        &mut find_current,
                        &mut find_current_end,
                        cell_at,
                        quad_bounds,
                    );
                } else {
                    push_match_cell(&mut find_matches, &mut find_match_end, cell_at, quad_bounds);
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
                fg = fg * 0.66;
            }

            if bg != terminal_palette.background {
                let quad_bounds = Bounds::new(
                    point(
                        bounds.left() + cell_width * col as f32,
                        bounds.top() + line_height * row as f32,
                    ),
                    size(cell_width * cell_cols as f32, line_height),
                );
                // Merge with the previous quad when contiguous and
                // same color, to keep quad count sane.
                match backgrounds.last_mut() {
                    Some((last, color))
                        if *color == to_hsla(bg, 1.)
                            && last.top() == quad_bounds.top()
                            && last.right() == quad_bounds.left() =>
                    {
                        last.size.width += quad_bounds.size.width;
                    }
                    _ => backgrounds.push((quad_bounds, to_hsla(bg, 1.))),
                }
            }

            let link_underlined = hovered_link
                .as_ref()
                .is_some_and(|link| link.contains(cell.point));
            let uses_text_decorations =
                link_underlined || flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            let cell_c = cell.c();
            let cell_zerowidth = cell.zerowidth();
            let Some(text) = painted_cell_text(
                cell_c,
                cell_zerowidth,
                flags.contains(Flags::HIDDEN),
                uses_text_decorations,
            ) else {
                continue;
            };
            if !uses_text_decorations {
                if let Some(procedural_cell) = ProceduralCell::new(
                    cell_c,
                    snapped_cell_bounds(
                        bounds,
                        cell_width,
                        line_height,
                        row,
                        col,
                        window.scale_factor(),
                    ),
                    cell_width,
                    if in_current {
                        find_text
                    } else {
                        to_hsla(fg, 1.)
                    },
                    to_hsla(bg, 1.),
                    font_size,
                ) {
                    if cell.point == renderable_cursor.point
                        && renderable_cursor.shape == CursorShape::Block
                    {
                        cursor_procedural = ProceduralCell::new(
                            cell_c,
                            snapped_cell_bounds(
                                bounds,
                                cell_width,
                                line_height,
                                row,
                                col,
                                window.scale_factor(),
                            ),
                            cell_width,
                            to_hsla(terminal_palette.cursor_accent, 1.),
                            to_hsla(terminal_palette.cursor, 1.),
                            font_size,
                        );
                    }
                    procedural.push(procedural_cell);
                    continue;
                }
            }

            let mut cell_font: Font = if wants_text_presentation(cell_c, wide, cell_zerowidth) {
                symbol_font.clone()
            } else {
                base_font.clone()
            };
            if flags.contains(Flags::BOLD) || in_current {
                cell_font = cell_font.bold();
            }
            if flags.contains(Flags::ITALIC) {
                cell_font = cell_font.italic();
            }
            let link_armed = link_underlined && link_modifier_held;
            let text_color = if in_current {
                find_text
            } else if link_armed {
                theme::accent()
            } else {
                to_hsla(fg, 1.)
            };
            let underline = if link_underlined {
                Some(gpui::UnderlineStyle {
                    color: Some(text_color),
                    thickness: px(self.style.app_zoom),
                    wavy: false,
                })
            } else if flags.intersects(Flags::ALL_UNDERLINES) {
                Some(gpui::UnderlineStyle {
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
                Some(gpui::StrikethroughStyle {
                    color: Some(to_hsla(fg, 1.)),
                    thickness: px(self.style.app_zoom),
                })
            } else {
                None
            };

            let run = TextRun {
                len: text.len(),
                font: cell_font,
                color: text_color,
                background_color: None,
                underline,
                strikethrough,
            };
            if cell.point == renderable_cursor.point
                && renderable_cursor.shape == CursorShape::Block
            {
                let mut cursor_run = run.clone();
                cursor_run.color = to_hsla(terminal_palette.cursor_accent, 1.);
                cursor_run.underline = None;
                cursor_run.strikethrough = None;
                cursor_text = Some((
                    point(
                        bounds.left() + cell_width * col as f32,
                        bounds.top() + line_height * row as f32,
                    ),
                    window.text_system().shape_line(
                        SharedString::from(text.clone()),
                        font_size,
                        &[cursor_run],
                        None,
                    ),
                ));
            }

            // Extend the open span only when BOTH the span so far
            // and this cell are simple ASCII — an ASCII cell after
            // a non-ASCII narrow glyph (box drawing, braille)
            // must start its own span, or it inherits the
            // fallback font's advance and skews off the grid.
            let simple = !wide && cell_c.is_ascii() && cell_zerowidth.is_none();
            let extended = simple
                && match spans.last_mut() {
                    Some((last_row, span))
                        if *last_row == row
                            && span.ascii_only
                            && span.col + span.text.len() == col =>
                    {
                        match span.runs.last_mut() {
                            Some(last_run)
                                if last_run.font == run.font
                                    && last_run.color == run.color
                                    && last_run.underline == run.underline
                                    && last_run.strikethrough == run.strikethrough =>
                            {
                                last_run.len += run.len;
                            }
                            _ => span.runs.push(run.clone()),
                        }
                        span.text.push_str(&text);
                        true
                    }
                    _ => false,
                };
            if !extended {
                spans.push((
                    row,
                    StyledSpan {
                        col,
                        text,
                        runs: vec![run],
                        ascii_only: simple,
                    },
                ));
            }
        }

        if let Some(vp) = point_to_viewport(display_offset, renderable_cursor.point) {
            if vp.line < rows as usize && vp.column.0 < cols as usize {
                let origin = point(
                    bounds.left() + cell_width * vp.column.0 as f32,
                    bounds.top() + line_height * vp.line as f32,
                );
                let bounds =
                    Bounds::new(origin, size(cell_width * cursor_cols as f32, line_height));
                cursor_cell = Some(bounds);
                if renderable_cursor.shape != CursorShape::Hidden {
                    cursor = Some((bounds, renderable_cursor.shape));
                    cursor_blinks = renderable_cursor.blinking;
                    cursor_point = renderable_cursor.point;
                }
            }
        }
        let blinking = cursor_blinks
            && cursor.is_some()
            && self.focus_handle.is_focused(window)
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

        let lines = spans
            .into_iter()
            .map(|(row, span)| {
                let shaped = window.text_system().shape_line(
                    SharedString::from(span.text),
                    font_size,
                    &span.runs,
                    None,
                );
                (
                    point(
                        bounds.left() + cell_width * span.col as f32,
                        bounds.top() + line_height * row as f32,
                    ),
                    shaped,
                )
            })
            .collect();

        let marked_text =
            self.input
                .read(cx)
                .marked_text()
                .zip(cursor_cell)
                .map(|(text, cursor_bounds)| {
                    let color = to_hsla(marked_foreground, 1.);
                    let line = window.text_system().shape_line(
                        SharedString::from(text.to_owned()),
                        font_size,
                        &[TextRun {
                            len: text.len(),
                            font: base_font,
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
                    (cursor_bounds, line, to_hsla(marked_background, 1.))
                });

        GridPrepaint {
            backgrounds,
            find_matches,
            find_current,
            selections,
            procedural,
            lines,
            cursor,
            cursor_procedural,
            cursor_text,
            cursor_cell,
            marked_text,
            cell_width,
            line_height,
            cols: cols as usize,
            rows: rows as usize,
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
        window.paint_quad(fill(bounds, to_hsla(self.style.palette.background, 1.)));
        for (quad_bounds, color) in &prepaint.backgrounds {
            window.paint_quad(fill(*quad_bounds, *color));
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
        for cell in &prepaint.procedural {
            cell.paint(window);
        }
        for (origin, line) in &prepaint.lines {
            let _ = line.paint(
                *origin,
                prepaint.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        if let Some((cursor_bounds, line, background)) = &prepaint.marked_text {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_quad(fill(
                    Bounds::new(
                        cursor_bounds.origin,
                        size(line.width.max(prepaint.cell_width), prepaint.line_height),
                    ),
                    *background,
                ));
                let _ = line.paint(
                    cursor_bounds.origin,
                    prepaint.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            });
        } else if let Some((cursor_bounds, shape)) = prepaint.cursor {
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
                            if let Some((origin, line)) = &prepaint.cursor_text {
                                let _ = line.paint(
                                    *origin,
                                    prepaint.line_height,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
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
        let input_bounds = prepaint.cursor_cell.unwrap_or_else(|| {
            Bounds::new(
                bounds.origin,
                size(prepaint.cell_width, prepaint.line_height),
            )
        });
        window.handle_input(
            &self.focus_handle,
            TerminalInputHandler::new(input_bounds, self.input.clone()),
            cx,
        );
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
                bounds,
                cell_width: prepaint.cell_width,
                line_height: prepaint.line_height,
                cols: prepaint.cols,
                rows: prepaint.rows,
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

    use super::{
        accumulate_scroll, autoscroll_amount, cell_and_side, cell_text, link_modifier,
        painted_cell_text, point_for_viewport, push_match_cell, text_presentation_font,
        viewport_cell, wants_text_presentation, TerminalElement, TerminalGeometry, TerminalInput,
        TerminalInteraction, TerminalStyle,
    };
    use runner_terminal::mappings::encode_scroll;

    #[derive(Default)]
    struct RecordingRuntime {
        outputs: Mutex<HashMap<String, std::sync::mpsc::Sender<RuntimeOutput>>>,
        writes: Mutex<Vec<(String, Vec<u8>)>>,
        written: Condvar,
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

        fn resize(&self, _: &RuntimeSession, _: u16, _: u16, _: u16, _: u16) -> RuntimeResult<()> {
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
        use gpui::size;
        let (left, cell_width, line_height) = (px(6.), px(10.4), px(20.8));
        let mut quads = Vec::new();
        let mut end = None;
        let mut push = |found, row: usize, cols: std::ops::Range<usize>| {
            for col in cols {
                let cell = Bounds::new(
                    point(left + cell_width * col as f32, line_height * row as f32),
                    size(cell_width, line_height),
                );
                push_match_cell(&mut quads, &mut end, (found, row, col, 1), cell);
            }
        };
        push(0, 1, 5..14);
        push(1, 1, 14..16);
        push(1, 2, 0..3);
        let spans = quads
            .iter()
            .map(|quad| {
                (
                    ((quad.left() - left) / cell_width).round() as usize,
                    (quad.size.width / cell_width).round() as usize,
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
        let cell_width = visual.update(|window, cx| {
            let font = crate::app_settings::AppSettings::default()
                .terminal_font_family
                .font(cx);
            let id = window.text_system().resolve_font(&font);
            f32::from(window.text_system().em_advance(id, px(14.)).unwrap())
        });
        let expected_rows = |factor: f32| {
            runner_app::terminal_resize::terminal_grid_size(
                240.,
                160.,
                cell_width,
                super::row_height(14., factor),
            )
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
        let geometry = TerminalGeometry {
            bounds: Bounds::new(point(px(120.), px(80.)), gpui::size(px(200.), px(160.))),
            cell_width: px(10.),
            line_height: px(20.),
            cols: 20,
            rows: 8,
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
            cell_width: px(15.),
            line_height: px(25.),
            cols: 13,
            rows: 6,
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
    fn a_tab_cell_left_behind_a_redraw_never_shapes_a_tab() {
        // libghostty-vt moves the cursor on HT without storing `'\t'` in
        // column 2, while preserving any existing styled space or space +
        // combining mark at column 2 when redraw fills columns 3-7.
        for (bytes, expected_painted, expect_colored_underline) in [
            (&b"ab\t\rab\x1b[Ccdefg"[..], None, false),
            (
                b"ab\x1b[4;58;5;1m \x1b[0m\r\x1b[2C\t\r\x1b[3Ccdefg",
                Some(" "),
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
            let texts = (0..8)
                .map(|col| {
                    let cell = at(col);
                    painted_cell_text(
                        cell.c(),
                        cell.zerowidth(),
                        cell.flags().contains(Flags::HIDDEN),
                        cell.flags()
                            .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(texts[2].as_deref(), expected_painted);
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
        let texts = (0..19)
            .map(|col| {
                let cell = screen.cell(GridPoint::new(Line(0), Column(col))).unwrap();
                painted_cell_text(
                    cell.c(),
                    cell.zerowidth(),
                    cell.flags().contains(Flags::HIDDEN),
                    link_cols.contains(&col),
                )
            })
            .collect::<Vec<_>>();
        // Padding outside the hovered link stays unshaped.
        assert_eq!(texts[0], None);
        assert_eq!(texts[1], None);
        assert_eq!(texts[17], None);
        assert_eq!(texts[18], None);
        // The interior space inside the hovered link is kept so its underline is unbroken.
        assert_eq!(texts[9].as_deref(), Some(" "));
        let linked: String = texts[2..17].iter().flatten().cloned().collect();
        assert_eq!(linked, "docs/my plan.md");
        // Hidden cells stay unshaped even inside a link, and tabs still normalize to spaces.
        assert_eq!(painted_cell_text(' ', None, true, true), None);
        assert_eq!(
            painted_cell_text('\t', None, false, true).as_deref(),
            Some(" ")
        );
        assert_eq!(painted_cell_text('\t', None, false, false), None);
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
        assert_eq!(cell_and_side(0., 10., 0), (0, Side::Left));
        assert_eq!(cell_and_side(4.999, 10., 0), (0, Side::Left));
        assert_eq!(cell_and_side(5., 10., 0), (0, Side::Left));
        assert_eq!(cell_and_side(5.001, 10., 0), (0, Side::Right));
        assert_eq!(cell_and_side(20., 10., 2), (2, Side::Left));
    }

    #[test]
    fn wide_cell_hit_testing_keeps_primary_and_spacer_cell_boundaries() {
        assert_eq!(cell_and_side(30., 10., 3), (3, Side::Left));
        assert_eq!(cell_and_side(35., 10., 3), (3, Side::Left));
        assert_eq!(cell_and_side(35.001, 10., 3), (3, Side::Right));
        assert_eq!(cell_and_side(40., 10., 4), (4, Side::Left));
        assert_eq!(cell_and_side(45., 10., 4), (4, Side::Left));
        assert_eq!(cell_and_side(45.001, 10., 4), (4, Side::Right));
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
}
