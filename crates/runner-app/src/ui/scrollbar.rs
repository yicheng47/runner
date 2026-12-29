use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    canvas, div, px, rems, App, Bounds, Context, CursorStyle, DispatchPhase, DragMoveEvent,
    EntityId, Hsla, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Rems, Render, ScrollHandle, Window,
};

use crate::theme;
use crate::ui::app_zoom;
use runner_terminal::terminal::TerminalMirror;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScrollbarKind {
    App,
    Terminal,
    Viewer,
}

const VIEWER_RIGHT_INSET: f32 = 12.;
const VIEWER_HORIZONTAL_TRACK: f32 = 16.;
const VIEWER_BOTTOM_CLEARANCE: f32 = 8.;
const VIEWER_CORNER_INSET: f32 = 10.;

impl ScrollbarKind {
    /// Track thickness in logical pixels at 100% zoom; laid out in rems so it
    /// follows the app zoom.
    fn gutter(self, horizontal: bool) -> f32 {
        match self {
            ScrollbarKind::App => 10.,
            ScrollbarKind::Terminal => 8.,
            ScrollbarKind::Viewer if horizontal => VIEWER_HORIZONTAL_TRACK,
            ScrollbarKind::Viewer => VIEWER_RIGHT_INSET,
        }
    }

    /// Thumb colors as (rest, active); active covers hover, drag, and the
    /// scroll-activity linger. App thumbs use the active color whenever shown;
    /// terminal thumbs retain their darker resting color; viewer thumbs stay
    /// quiet at rest, brighten on viewer hover/scroll, and brighten further
    /// with a rail tint on track hover/drag.
    fn thumb_colors(self) -> (Hsla, Hsla) {
        match self {
            ScrollbarKind::App => (
                theme::with_alpha(theme::muted(), 0.6),
                theme::with_alpha(theme::muted(), 0.6),
            ),
            ScrollbarKind::Terminal => (theme::border_strong(), theme::faint()),
            ScrollbarKind::Viewer => (
                theme::with_alpha(theme::muted(), 0.34),
                theme::with_alpha(theme::muted(), 0.58),
            ),
        }
    }

    fn track_active_colors(self) -> Option<(Hsla, Hsla)> {
        match self {
            ScrollbarKind::Viewer => Some((
                theme::with_alpha(theme::text(), 0.70),
                theme::with_alpha(theme::text(), 0.05),
            )),
            ScrollbarKind::App | ScrollbarKind::Terminal => None,
        }
    }
}

/// Width the terminal wrappers reserve at their right edge so the grid is
/// measured beside the scrollbar, not under it.
pub fn terminal_scrollbar_gutter() -> Rems {
    rems(ScrollbarKind::Terminal.gutter(false) / 16.)
}

/// Width an app list reserves along a scrollbar so its content sits beside
/// the bar, not under it.
pub fn app_scrollbar_gutter() -> Rems {
    rems(ScrollbarKind::App.gutter(false) / 16.)
}

/// Permanent right inset (and vertical scrollbar track width) for Code and
/// Diff viewers, scaled with app zoom.
pub fn viewer_right_inset() -> Rems {
    rems(VIEWER_RIGHT_INSET / 16.)
}

/// Horizontal scrollbar track height for Code and Diff viewers, scaled with
/// app zoom.
pub fn viewer_horizontal_scrollbar_gutter() -> Rems {
    rems(VIEWER_HORIZONTAL_TRACK / 16.)
}

/// Bottom clearance reserved by Code and Diff viewers when content does not
/// overflow horizontally, keeping square fills clear of rounded corners (#1440).
pub fn viewer_bottom_clearance() -> Rems {
    rems(VIEWER_BOTTOM_CLEARANCE / 16.)
}

/// Minimum left inset for horizontal viewer scrollbars so they stay clear of
/// the card's 10 px rounded bottom-left corner (#1440), scaled with app zoom.
pub fn viewer_corner_clearance() -> Rems {
    rems(VIEWER_CORNER_INSET / 16.)
}

/// What a code or diff view reserves at its right and bottom edges.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollbarLanes {
    pub right: Pixels,
    pub bottom: Pixels,
}

impl ScrollbarLanes {
    /// Permanent 12 px right inset and either a 16 px horizontal scrollbar lane
    /// (when `overflow_x(right)` scrolls) or 8 px bottom clearance for rounded
    /// card corners (#1440, #1801), all scaled with app zoom via `rem_size`.
    pub fn viewer(rem_size: Pixels, overflow_x: impl Fn(Pixels) -> Pixels) -> Self {
        let right = viewer_right_inset().to_pixels(rem_size);
        let bottom = if scrolls(overflow_x(right)) {
            viewer_horizontal_scrollbar_gutter().to_pixels(rem_size)
        } else {
            viewer_bottom_clearance().to_pixels(rem_size)
        };
        Self { right, bottom }
    }
}

/// Fractional rems leave containers a sub-pixel short of their padded
/// content; that is rounding, not something to scroll.
fn scrolls(overflow: Pixels) -> bool {
    overflow >= px(1.)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollbarMetrics {
    pub viewport: f32,
    pub content: f32,
    pub position: f32,
}

impl ScrollbarMetrics {
    fn thumb(self, track_height: f32, min_height: f32) -> Option<(f32, f32)> {
        if self.viewport <= 0. || !scrolls(px(self.content - self.viewport)) {
            return None;
        }
        let height = (track_height * self.viewport / self.content)
            .max(min_height)
            .min(track_height);
        let max_position = (self.content - self.viewport).max(0.);
        let ratio = if max_position == 0. {
            0.
        } else {
            (self.position / max_position).clamp(0., 1.)
        };
        Some(((track_height - height) * ratio, height))
    }
}

type MetricsReader = Rc<dyn Fn() -> ScrollbarMetrics>;
type ScrollWriter = Rc<dyn Fn(f32, &mut App)>;
type DragListener = Rc<dyn Fn(bool)>;
type TrackInsetsReader = Rc<dyn Fn() -> (Pixels, Pixels)>;

#[derive(Clone)]
struct ScrollbarDrag;

impl Render for ScrollbarDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(1.))
    }
}

/// How long the thumb stays active after scrolling or leaving an app list.
const SCROLL_ACTIVITY_LINGER: Duration = Duration::from_millis(900);

pub struct Scrollbar {
    kind: ScrollbarKind,
    horizontal: bool,
    metrics: MetricsReader,
    scroll_to: ScrollWriter,
    track_insets: Option<TrackInsetsReader>,
    track_bounds: Bounds<Pixels>,
    last_metrics: ScrollbarMetrics,
    last_track_insets: (Pixels, Pixels),
    drag_grab: Option<Pixels>,
    min_thumb: f32,
    widens: bool,
    scroll_only: bool,
    on_drag: Option<DragListener>,
    scrolling: bool,
    list_hovered: bool,
    strip_hovered: bool,
    activity_generation: u64,
}

impl Scrollbar {
    pub fn sidebar(handle: ScrollHandle, owner: EntityId) -> Self {
        let mut bar = Self::app(handle, owner);
        bar.scroll_only = true;
        bar
    }

    pub fn app(handle: ScrollHandle, owner: EntityId) -> Self {
        let read_handle = handle.clone();
        let write_handle = handle;
        Self::new(
            ScrollbarKind::App,
            Rc::new(move || {
                let viewport = f32::from(read_handle.bounds().size.height);
                let maximum = f32::from(read_handle.max_offset().y).max(0.);
                ScrollbarMetrics {
                    viewport,
                    content: viewport + maximum,
                    position: (-f32::from(read_handle.offset().y)).clamp(0., maximum),
                }
            }),
            Rc::new(move |position, cx| {
                let offset = write_handle.offset();
                let maximum = f32::from(write_handle.max_offset().y).max(0.);
                write_handle.set_offset(Point::new(offset.x, px(-position.clamp(0., maximum))));
                cx.notify(owner);
            }),
        )
    }

    /// An app scrollbar over a list that measures its rows as they are drawn.
    pub fn list(list: ListState, owner: EntityId) -> Self {
        let read_list = list.clone();
        let drag_list = list.clone();
        let mut bar = Self::new(
            ScrollbarKind::App,
            Rc::new(move || {
                let viewport = f32::from(read_list.viewport_bounds().size.height);
                let maximum = f32::from(read_list.max_offset_for_scrollbar().y);
                let position = -f32::from(read_list.scroll_px_offset_for_scrollbar().y);
                ScrollbarMetrics {
                    viewport,
                    content: viewport + maximum,
                    position: position.clamp(0., maximum),
                }
            }),
            Rc::new(move |position, cx| {
                // Rows not yet drawn have an estimated height, so the end of the
                // track is the end of the list, not an offset.
                if px(position) >= list.max_offset_for_scrollbar().y - px(1.) {
                    list.scroll_to_end();
                } else {
                    list.set_offset_from_scrollbar(Point::new(px(0.), px(-position)));
                }
                cx.notify(owner);
            }),
        );
        // Rows measured during a drag must not move the thumb from the pointer.
        bar.on_drag = Some(Rc::new(move |dragging| {
            if dragging {
                drag_list.scrollbar_drag_started();
            } else {
                drag_list.scrollbar_drag_ended();
            }
        }));
        bar
    }

    pub fn external(kind: ScrollbarKind, metrics: MetricsReader, scroll_to: ScrollWriter) -> Self {
        Self::new(kind, metrics, scroll_to)
    }

    pub fn terminal(terminal: Arc<TerminalMirror>) -> Self {
        let read_terminal = Arc::clone(&terminal);
        Self::new(
            ScrollbarKind::Terminal,
            Rc::new(move || {
                let state = read_terminal.scroll_state();
                ScrollbarMetrics {
                    viewport: state.screen_lines as f32,
                    content: (state.screen_lines + state.history_lines) as f32,
                    position: state.history_lines.saturating_sub(state.display_offset) as f32,
                }
            }),
            Rc::new(move |position, _| {
                let state = terminal.scroll_state();
                let from_top = position.round().clamp(0., state.history_lines as f32) as usize;
                terminal.scroll_to_display_offset(state.history_lines.saturating_sub(from_top));
            }),
        )
    }

    fn new(kind: ScrollbarKind, metrics: MetricsReader, scroll_to: ScrollWriter) -> Self {
        Self {
            kind,
            horizontal: false,
            metrics,
            scroll_to,
            track_insets: None,
            track_bounds: Bounds::default(),
            last_metrics: ScrollbarMetrics::default(),
            last_track_insets: (px(0.), px(0.)),
            drag_grab: None,
            min_thumb: 20.,
            widens: true,
            scroll_only: false,
            on_drag: None,
            scrolling: false,
            list_hovered: false,
            strip_hovered: false,
            activity_generation: 0,
        }
    }

    /// Lies along the bottom edge and scrolls sideways: its metrics measure
    /// the width.
    pub fn horizontal(mut self) -> Self {
        self.horizontal = true;
        self
    }

    /// Keeps its thumb's width under the pointer.
    pub fn fixed_width(mut self) -> Self {
        self.widens = false;
        self
    }

    /// Insets the track from the start and end of its axis (top/bottom when
    /// vertical, left/right when horizontal) while keeping viewer hover full-size.
    pub fn track_insets(mut self, track_insets: TrackInsetsReader) -> Self {
        self.track_insets = Some(track_insets);
        self
    }

    fn read_track_insets(&self) -> (Pixels, Pixels) {
        self.track_insets
            .as_ref()
            .map_or((px(0.), px(0.)), |read| read())
    }

    fn set_drag(&mut self, grab: Option<Pixels>) -> bool {
        let was_dragging = self.drag_grab.is_some();
        let is_dragging = grab.is_some();
        self.drag_grab = grab;
        if was_dragging != is_dragging {
            if let Some(on_drag) = &self.on_drag {
                on_drag(is_dragging);
            }
            return true;
        }
        false
    }

    fn end_drag(&mut self) -> bool {
        self.set_drag(None)
    }

    fn track_length(&self) -> f32 {
        f32::from(if self.horizontal {
            self.track_bounds.size.width
        } else {
            self.track_bounds.size.height
        })
    }

    fn along_track(&self, position: Point<Pixels>) -> f32 {
        f32::from(if self.horizontal {
            position.x - self.track_bounds.origin.x
        } else {
            position.y - self.track_bounds.origin.y
        })
    }

    fn mark_activity(&mut self, cx: &mut Context<Self>) {
        self.scrolling = true;
        self.activity_generation = self.activity_generation.wrapping_add(1);
        let generation = self.activity_generation;
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(SCROLL_ACTIVITY_LINGER).await;
            let _ = weak.update(cx, |scrollbar, cx| {
                if scrollbar.activity_generation == generation {
                    scrollbar.scrolling = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn is_visible(&self) -> bool {
        matches!(self.kind, ScrollbarKind::Terminal | ScrollbarKind::Viewer)
            || self.list_hovered
            || (self.scroll_only && self.strip_hovered)
            || self.scrolling
            || self.drag_grab.is_some()
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_visible() {
            return;
        }
        let Some((thumb_start, thumb_length)) =
            (self.metrics)().thumb(self.track_length(), self.min_thumb)
        else {
            return;
        };
        let local = self.along_track(event.position);
        self.set_drag(Some(
            if local >= thumb_start && local <= thumb_start + thumb_length {
                px(local - thumb_start)
            } else {
                px(thumb_length / 2.)
            },
        ));
        self.scroll_for_pointer(event.position, cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn on_drag_move(
        &mut self,
        event: &DragMoveEvent<ScrollbarDrag>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag_grab.is_some() {
            self.scroll_for_pointer(event.event.position, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn scroll_for_pointer(&self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        let metrics = (self.metrics)();
        let track_length = self.track_length();
        let Some((_, thumb_length)) = metrics.thumb(track_length, self.min_thumb) else {
            return;
        };
        let grab = f32::from(self.drag_grab.unwrap_or(px(thumb_length / 2.)));
        let start = self.along_track(pointer) - grab;
        let available = (track_length - thumb_length).max(1.);
        let ratio = (start / available).clamp(0., 1.);
        (self.scroll_to)(ratio * (metrics.content - metrics.viewport).max(0.), cx);
    }
}

impl Drop for Scrollbar {
    fn drop(&mut self) {
        self.end_drag();
    }
}

impl Render for Scrollbar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reset_track_hover = self.kind == ScrollbarKind::Viewer || self.scroll_only;
        if reset_track_hover {
            let mut fresh_mount = false;
            window.use_keyed_state("scrollbar-mount", cx, |_, _| {
                fresh_mount = true;
            });
            if fresh_mount {
                self.list_hovered = false;
                self.strip_hovered = false;
            }
        }
        let zoom = app_zoom(window);
        self.min_thumb = 20. * zoom;
        let metrics = (self.metrics)();
        let thumb = metrics.thumb(self.track_length(), self.min_thumb);
        let visible = self.is_visible() && thumb.is_some();
        if reset_track_hover && !visible {
            self.strip_hovered = false;
        }
        let horizontal = self.horizontal;
        let gutter = self.kind.gutter(horizontal);
        let (start_inset, end_inset) = self.read_track_insets();
        let (track_selector, thumb_selector) = if horizontal {
            ("SCROLLBAR_TRACK_X", "SCROLLBAR_THUMB_X")
        } else {
            ("SCROLLBAR_TRACK", "SCROLLBAR_THUMB")
        };
        #[cfg(test)]
        let rail_selector = if horizontal {
            "SCROLLBAR_RAIL_X"
        } else {
            "SCROLLBAR_RAIL"
        };
        let dragging = self.drag_grab.is_some();
        let track_active = self.strip_hovered || dragging;
        let (inner, outer) = match self.kind {
            ScrollbarKind::App if self.widens && track_active => (1., 3.),
            ScrollbarKind::App => (3., 3.),
            ScrollbarKind::Terminal => (1., 1.),
            ScrollbarKind::Viewer => {
                let thickness = if self.widens && track_active { 7. } else { 5. };
                let inset = (gutter - thickness) / 2.;
                (inset, inset)
            }
        };
        let entity = cx.entity();
        let (rest_color, active_color) = self.kind.thumb_colors();
        let (thumb_color, hover_color, rail_color) = match self.kind.track_active_colors() {
            Some((track_thumb, track_rail)) => {
                let color = if track_active {
                    track_thumb
                } else if self.list_hovered || self.scrolling {
                    active_color
                } else {
                    rest_color
                };
                let rail = track_active.then_some(track_rail);
                (color, track_thumb, rail)
            }
            None => {
                let color = if self.scrolling || dragging {
                    active_color
                } else {
                    rest_color
                };
                (color, active_color, None)
            }
        };
        let kind = self.kind;
        // Use a distinct ID for a non-interactive track so GPUI
        // drops its cached `on_hover` state while hidden and re-emits enter if
        // overflow returns under a stationary pointer.
        let track_id = if reset_track_hover && !visible {
            "theme-scrollbar-idle"
        } else {
            "theme-scrollbar"
        };
        let track = div()
            .id(track_id)
            .debug_selector(move || track_selector.into())
            .absolute()
            .when(horizontal, |track| {
                track
                    .bottom_0()
                    .left(start_inset)
                    .right(end_inset)
                    .h(rems(gutter / 16.))
            })
            .when(!horizontal, |track| {
                track
                    .right_0()
                    .top(start_inset)
                    .bottom(end_inset)
                    .w(rems(gutter / 16.))
            })
            .when(kind == ScrollbarKind::Terminal || visible, |track| {
                track
                    .cursor(CursorStyle::Arrow)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_drag(ScrollbarDrag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .on_drag_move::<ScrollbarDrag>(cx.listener(Self::on_drag_move))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.end_drag() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.end_drag() {
                                cx.notify();
                            }
                        }),
                    )
            })
            .when(
                matches!(kind, ScrollbarKind::App | ScrollbarKind::Viewer) && visible,
                |track| {
                    track
                        .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            if this.strip_hovered != *hovered {
                                this.strip_hovered = *hovered;
                                cx.notify();
                            }
                        }))
                },
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let mut defer_notify = false;
                        entity.update(cx, |scrollbar, cx| {
                            let metrics = (scrollbar.metrics)();
                            let insets = scrollbar.read_track_insets();
                            if scrollbar.track_bounds != bounds
                                || scrollbar.last_metrics != metrics
                                || scrollbar.last_track_insets != insets
                            {
                                // Layout changes can move the sidebar without user input.
                                if metrics.position != scrollbar.last_metrics.position
                                    && (!scrollbar.scroll_only || dragging)
                                {
                                    scrollbar.mark_activity(cx);
                                }
                                scrollbar.track_bounds = bounds;
                                scrollbar.last_metrics = metrics;
                                scrollbar.last_track_insets = insets;
                                if scrollbar.kind == ScrollbarKind::Viewer {
                                    defer_notify = true;
                                } else {
                                    cx.notify();
                                }
                            }
                        });
                        if defer_notify {
                            // `cx.notify()` during `DrawPhase::Paint` does not dirty the
                            // window or wake the platform frame loop; defer for always-visible
                            // Viewer bars so measured tracks/thumbs paint on first load without
                            // waiting for pointer input, while leaving App/Terminal untouched.
                            let weak = entity.downgrade();
                            window.defer(cx, move |_, cx| {
                                let _ = weak.update(cx, |_, cx| cx.notify());
                            });
                        }
                        if dragging {
                            let move_entity = entity.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture
                                    && event.pressed_button != Some(MouseButton::Left)
                                {
                                    move_entity.update(cx, |scrollbar, cx| {
                                        if scrollbar.end_drag() {
                                            cx.notify();
                                        }
                                    });
                                }
                            });
                            let up_entity = entity.clone();
                            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                {
                                    up_entity.update(cx, |scrollbar, cx| {
                                        if scrollbar.end_drag() {
                                            cx.notify();
                                        }
                                    });
                                }
                            });
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(rail_color.filter(|_| visible).map(|rail_color| {
                div()
                    .absolute()
                    .when(horizontal, |rail| {
                        rail.left_0()
                            .right_0()
                            .top(rems(2. / 16.))
                            .bottom(rems(2. / 16.))
                    })
                    .when(!horizontal, |rail| {
                        rail.top_0()
                            .bottom_0()
                            .left(rems(1. / 16.))
                            .right(rems(1. / 16.))
                    })
                    .rounded(rems(4. / 16.))
                    .bg(rail_color)
                    .map(|rail| {
                        #[cfg(test)]
                        let rail = crate::theme_snapshot::record_fill(rail_selector, rail);
                        rail
                    })
                    .into_any_element()
            }))
            .children(thumb.filter(|_| visible).map(|(start, length)| {
                div()
                    .absolute()
                    .when(horizontal, |thumb| {
                        thumb
                            .left(px(start))
                            .w(px(length))
                            .top(rems(inner / 16.))
                            .bottom(rems(outer / 16.))
                    })
                    .when(!horizontal, |thumb| {
                        thumb
                            .top(px(start))
                            .h(px(length))
                            .left(rems(inner / 16.))
                            .right(rems(outer / 16.))
                    })
                    .rounded_full()
                    .debug_selector(move || thumb_selector.into())
                    .bg(thumb_color)
                    .map(|thumb| {
                        #[cfg(test)]
                        let thumb = crate::theme_snapshot::record_fill(thumb_selector, thumb);
                        thumb
                    })
                    .hover(move |thumb| thumb.bg(hover_color))
                    .into_any_element()
            }));
        div()
            .id("scrollbar-list-hover")
            .absolute()
            .bottom_0()
            .right_0()
            .when(horizontal, |list| list.left_0().h(rems(gutter / 16.)))
            .when(!horizontal, |list| list.top_0().w(rems(gutter / 16.)))
            .when(
                matches!(kind, ScrollbarKind::App | ScrollbarKind::Viewer),
                |list| {
                    let list = list.top_0().left_0().size_full();
                    if self.scroll_only {
                        return list.on_scroll(cx.listener(
                            |this, event: &gpui::ScrollEvent, window, cx| {
                                let metrics = (this.metrics)();
                                if scrolls(px(metrics.content - metrics.viewport))
                                    && event.delta.pixel_delta(window.line_height())
                                        != Point::default()
                                {
                                    this.mark_activity(cx);
                                    cx.notify();
                                }
                            },
                        ));
                    }
                    list.hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                        .on_hover(cx.listener(move |this, hovered, _, cx| {
                            if this.list_hovered != *hovered {
                                this.list_hovered = *hovered;
                                if !hovered && kind == ScrollbarKind::App {
                                    this.mark_activity(cx);
                                }
                                cx.notify();
                            }
                        }))
                },
            )
            .child(track)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbar_thumb_tracks_viewport_and_position() {
        let metrics = ScrollbarMetrics {
            viewport: 100.,
            content: 400.,
            position: 150.,
        };
        assert_eq!(metrics.thumb(100., 20.), Some((37.5, 25.)));
        assert_eq!(
            ScrollbarMetrics {
                content: 100.,
                ..metrics
            }
            .thumb(100., 20.),
            None
        );
    }

    #[test]
    fn sub_pixel_overflow_from_rounding_shows_no_thumb() {
        let metrics = ScrollbarMetrics {
            viewport: 238.,
            content: 238.4,
            position: 0.,
        };
        assert_eq!(metrics.thumb(238., 20.), None);
        assert!(ScrollbarMetrics {
            content: 239.,
            ..metrics
        }
        .thumb(238., 20.)
        .is_some());
    }

    #[test]
    fn viewer_lanes_reserve_permanent_right_inset_and_bottom_clearance() {
        let lanes = |width: f32, rem: f32| {
            let lanes = ScrollbarLanes::viewer(px(rem), |right| px(width) - (px(200.) - right));
            (f32::from(lanes.right), f32::from(lanes.bottom))
        };
        // Fits horizontally: permanent 12 px right inset + 8 px bottom clearance.
        assert_eq!(lanes(188., 16.), (12., 8.));
        // Sub-pixel overflow (< 1 px) shows no horizontal bar -> 8 px bottom clearance.
        assert_eq!(lanes(188.4, 16.), (12., 8.));
        // Overflows horizontally: permanent 12 px right inset + 16 px horizontal bar lane.
        assert_eq!(lanes(189., 16.), (12., 16.));
        // Scales with app zoom (150%: 18 px right, 12 px clear / 24 px horizontal bar).
        assert_eq!(lanes(180., 24.), (18., 12.));
        assert_eq!(lanes(183., 24.), (18., 24.));
    }

    struct ScrollbarHost {
        scroll: ScrollHandle,
        bar: gpui::Entity<Scrollbar>,
        presses: Rc<std::cell::Cell<usize>>,
        zoom: f32,
        mounted: bool,
        content_height: f32,
    }

    impl Render for ScrollbarHost {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            window.set_rem_size(px(16. * self.zoom));
            let presses = self.presses.clone();
            div().size_full().p(px(20.)).when(self.mounted, |root| {
                root.child(
                    div()
                        .debug_selector(|| "SCROLLBAR_LIST".into())
                        .relative()
                        .w(rems(300. / 16.))
                        .h(rems(200. / 16.))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            presses.set(presses.get() + 1)
                        })
                        .child(
                            div()
                                .id("scroll-content")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .child(div().h(rems(self.content_height / 16.))),
                        )
                        .child(self.bar.clone()),
                )
            })
        }
    }

    fn open_host(
        kind: ScrollbarKind,
        zoom: f32,
    ) -> (
        gpui::WindowHandle<ScrollbarHost>,
        gpui::VisualTestContext,
        gpui::Entity<Scrollbar>,
        Rc<std::cell::Cell<usize>>,
    ) {
        let mut cx = gpui::TestAppContext::single();
        let presses = Rc::new(std::cell::Cell::new(0));
        let host = cx.add_window(|_, cx| {
            let scroll = ScrollHandle::new();
            let owner = cx.entity_id();
            let bar = cx.new(|_| match kind {
                ScrollbarKind::App => Scrollbar::app(scroll.clone(), owner),
                ScrollbarKind::Viewer => {
                    let read_handle = scroll.clone();
                    let write_handle = scroll.clone();
                    Scrollbar::external(
                        ScrollbarKind::Viewer,
                        Rc::new(move || {
                            let viewport = f32::from(read_handle.bounds().size.height);
                            let maximum = f32::from(read_handle.max_offset().y).max(0.);
                            ScrollbarMetrics {
                                viewport,
                                content: viewport + maximum,
                                position: (-f32::from(read_handle.offset().y)).clamp(0., maximum),
                            }
                        }),
                        Rc::new(move |position, cx| {
                            let offset = write_handle.offset();
                            let maximum = f32::from(write_handle.max_offset().y).max(0.);
                            write_handle
                                .set_offset(Point::new(offset.x, px(-position.clamp(0., maximum))));
                            cx.notify(owner);
                        }),
                    )
                }
                ScrollbarKind::Terminal => Scrollbar::external(
                    kind,
                    Rc::new(|| ScrollbarMetrics {
                        viewport: 100.,
                        content: 400.,
                        position: 0.,
                    }),
                    Rc::new(|_, _| {}),
                ),
            });
            ScrollbarHost {
                scroll,
                bar,
                presses: presses.clone(),
                zoom,
                mounted: true,
                content_height: 600.,
            }
        });
        let bar = host.read_with(&cx, |host, _| host.bar.clone()).unwrap();
        let visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        visual.run_until_parked();
        (host, visual, bar, presses)
    }

    fn open(
        kind: ScrollbarKind,
        zoom: f32,
    ) -> (
        gpui::VisualTestContext,
        gpui::Entity<Scrollbar>,
        Rc<std::cell::Cell<usize>>,
    ) {
        let (_, visual, bar, presses) = open_host(kind, zoom);
        (visual, bar, presses)
    }

    fn assert_thumb(
        visual: &mut gpui::VisualTestContext,
        width: f32,
        right: f32,
        zoom: f32,
        color: Hsla,
    ) {
        let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        assert!(
            (thumb.size.width - px(width * zoom)).abs() <= px(0.55),
            "thumb width {:?} != expected {} (zoom={zoom})",
            thumb.size.width,
            width * zoom
        );
        assert!(
            (track.right() - thumb.right() - px(right * zoom)).abs() <= px(0.55),
            "thumb right inset {:?} != expected {} (zoom={zoom})",
            track.right() - thumb.right(),
            right * zoom
        );
        crate::theme_snapshot::assert_fill_color(visual, "SCROLLBAR_THUMB", Some(color));
    }

    #[test]
    fn a_fixed_width_thumb_does_not_widen_under_the_pointer_or_while_dragged() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            let (mut visual, bar, _) = open(ScrollbarKind::App, zoom);
            bar.update(&mut visual, |bar, cx| {
                bar.widens = false;
                cx.notify();
            });
            let color = theme::with_alpha(theme::muted(), 0.6);
            let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
            visual.simulate_mouse_move(track.center(), None, Default::default());
            visual.run_until_parked();
            assert_thumb(&mut visual, 4., 3., zoom, color);
            let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
            visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Default::default());
            visual.run_until_parked();
            assert_thumb(&mut visual, 4., 3., zoom, color);
        }
    }

    #[test]
    fn app_scrollbar_hover_uses_the_list_then_the_strip_and_lingers_on_leave() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
        ] {
            theme::set_active_variant(variant);
            for zoom in [1., 1.3] {
                let (mut visual, bar, _) = open(ScrollbarKind::App, zoom);
                let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
                let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
                assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
                assert!((track.size.width - px(10. * zoom)).abs() < px(0.5));
                visual.simulate_mouse_move(list.center(), None, Default::default());
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    4.,
                    3.,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.6),
                );
                visual.simulate_mouse_move(track.center(), None, Default::default());
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    6.,
                    3.,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.6),
                );
                visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Default::default());
                visual.run_until_parked();
                visual.executor().advance_clock(Duration::from_millis(899));
                visual.run_until_parked();
                assert!(bar.read_with(&visual, |bar, _| bar.is_visible()));
                assert_thumb(
                    &mut visual,
                    4.,
                    3.,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.6),
                );
                visual.executor().advance_clock(Duration::from_millis(1));
                visual.run_until_parked();
                assert!(!bar.read_with(&visual, |bar, _| bar.is_visible()));
                assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
                assert_eq!(visual.debug_bounds("SCROLLBAR_LIST"), Some(list));
            }
        }
    }

    #[test]
    fn app_scrollbar_hidden_track_passes_clicks_and_scroll_refreshes_linger() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (mut visual, bar, presses) = open(ScrollbarKind::App, 1.);
        let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        visual.simulate_mouse_down(track.center(), MouseButton::Left, Default::default());
        assert_eq!(presses.get(), 1);
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));
        visual.simulate_mouse_up(track.center(), MouseButton::Left, Default::default());
        visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Default::default());
        visual.run_until_parked();
        visual.executor().advance_clock(SCROLL_ACTIVITY_LINGER);
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
        for position in [50., 100.] {
            bar.update(&mut visual, |bar, cx| {
                (bar.scroll_to)(position, cx);
                cx.notify();
            });
            visual.run_until_parked();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
            bar.read_with(&visual, |bar, _| {
                assert!(
                    bar.scrolling,
                    "scroll position={position}, metrics={:?}, last={:?}",
                    (bar.metrics)(),
                    bar.last_metrics
                );
            });
            assert_thumb(
                &mut visual,
                4.,
                3.,
                1.,
                theme::with_alpha(theme::muted(), 0.6),
            );
            visual.executor().advance_clock(Duration::from_millis(500));
            visual.run_until_parked();
        }
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_some());
        visual.executor().advance_clock(Duration::from_millis(399));
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_some());
        visual.executor().advance_clock(Duration::from_millis(1));
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
    }

    #[test]
    fn sidebar_scrollbar_only_accepts_hover_and_drag_after_scrolling() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (mut visual, bar, presses) = open(ScrollbarKind::App, 1.);
        bar.update(&mut visual, |bar, cx| {
            bar.scroll_only = true;
            (bar.scroll_to)(40., cx);
            cx.notify();
        });
        visual.run_until_parked();
        let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
        let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        visual.simulate_mouse_move(track.center(), None, Default::default());
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
        visual.simulate_click(track.center(), Default::default());
        assert_eq!(presses.get(), 1);
        visual.simulate_mouse_move(list.center(), None, Default::default());
        visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Default::default());
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
        visual.simulate_mouse_move(list.center(), None, Default::default());
        visual.simulate_event(gpui::ScrollEvent {
            position: list.center(),
            touch_phase: gpui::TouchPhase::Started,
            ..Default::default()
        });
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());

        visual.simulate_event(gpui::ScrollEvent {
            position: list.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-40.))),
            ..Default::default()
        });
        assert_eq!(
            bar.read_with(&visual, |bar, _| (bar.metrics)().position),
            80.
        );
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        visual.simulate_mouse_move(thumb.center(), None, Default::default());
        visual.executor().advance_clock(SCROLL_ACTIVITY_LINGER);
        visual.run_until_parked();
        let color = theme::with_alpha(theme::muted(), 0.6);
        assert_thumb(&mut visual, 6., 3., 1., color);

        visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Default::default());
        for _ in 0..2 {
            visual.simulate_mouse_move(list.center(), Some(MouseButton::Left), Default::default());
        }
        visual.executor().advance_clock(SCROLL_ACTIVITY_LINGER);
        visual.run_until_parked();
        assert_thumb(&mut visual, 6., 3., 1., color);
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").unwrap().top() > thumb.top());
        visual.simulate_mouse_up(list.center(), MouseButton::Left, Default::default());
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
    }

    #[test]
    fn app_scrollbar_drag_keeps_the_wide_thumb_visible_after_linger() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (mut visual, bar, _) = open(ScrollbarKind::App, 1.3);
        let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
        visual.simulate_mouse_move(list.center(), None, Default::default());
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Default::default());
        visual.simulate_mouse_move(
            gpui::point(px(0.), px(0.)),
            Some(MouseButton::Left),
            Default::default(),
        );
        visual.executor().advance_clock(Duration::from_secs(1));
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_some()));
        assert_thumb(
            &mut visual,
            6.,
            3.,
            1.3,
            theme::with_alpha(theme::muted(), 0.6),
        );
        visual.simulate_mouse_up(
            gpui::point(px(0.), px(0.)),
            MouseButton::Left,
            Default::default(),
        );
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));
    }

    #[test]
    fn lost_release_while_unmounted_or_without_thumb_ends_drag() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (host, mut visual, bar, _) = open_host(ScrollbarKind::App, 1.);
        let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
        visual.simulate_mouse_move(list.center(), None, Default::default());
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Default::default());
        visual.simulate_mouse_move(
            gpui::point(px(0.), px(0.)),
            Some(MouseButton::Left),
            Default::default(),
        );
        visual.executor().advance_clock(Duration::from_secs(1));
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_some()));

        // Unmount the scrollbar (as when switching tabs), release while hidden,
        // remount, and move with no button held: the drag clears and hides.
        host.update(&mut visual, |host, _, cx| {
            host.mounted = false;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_up(
            gpui::point(px(0.), px(0.)),
            MouseButton::Left,
            Default::default(),
        );
        host.update(&mut visual, |host, _, cx| {
            host.mounted = true;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());

        // Start a second drag and shrink content so no thumb renders during the
        // press: both mouse-up and a buttonless move still end the drag.
        visual.simulate_mouse_move(list.center(), None, Default::default());
        visual.run_until_parked();
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_some()));
        host.update(&mut visual, |host, _, cx| {
            host.content_height = 100.;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
        visual.simulate_mouse_up(thumb.center(), MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));

        // Same no-thumb state, but release happens outside the window so only a
        // subsequent buttonless pointer move arrives.
        host.update(&mut visual, |host, _, cx| {
            host.content_height = 600.;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        visual.simulate_mouse_move(list.center(), None, Default::default());
        visual.run_until_parked();
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_some()));
        host.update(&mut visual, |host, _, cx| {
            host.content_height = 100.;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
        visual.simulate_mouse_move(list.center(), None, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));
    }

    #[test]
    fn app_scrollbar_hover_survives_keyboard_until_the_pointer_leaves() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (mut visual, _, _) = open(ScrollbarKind::App, 1.);
        let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
        let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        for (at, width) in [(list.center(), 4.), (track.center(), 6.)] {
            visual.simulate_mouse_move(at, None, Default::default());
            visual.simulate_keystrokes("a");
            visual.executor().advance_clock(Duration::from_secs(1));
            visual.run_until_parked();
            assert_thumb(
                &mut visual,
                width,
                3.,
                1.,
                theme::with_alpha(theme::muted(), 0.6),
            );
        }
        visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Default::default());
        visual.executor().advance_clock(Duration::from_millis(900));
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
    }

    struct HorizontalHost {
        bar: gpui::Entity<Scrollbar>,
    }

    impl Render for HorizontalHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p(px(20.)).child(
                div()
                    .debug_selector(|| "SCROLLBAR_LIST".into())
                    .relative()
                    .w(px(300.))
                    .h(px(200.))
                    .child(self.bar.clone()),
            )
        }
    }

    #[test]
    fn a_horizontal_scrollbar_lies_along_the_bottom_and_drags_sideways() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut cx = gpui::TestAppContext::single();
        let position = Rc::new(std::cell::Cell::new(0.));
        let host = cx.add_window(|_, cx| {
            let read = position.clone();
            let write = position.clone();
            let bar = cx.new(|_| {
                Scrollbar::external(
                    ScrollbarKind::App,
                    Rc::new(move || ScrollbarMetrics {
                        viewport: 300.,
                        content: 1200.,
                        position: read.get(),
                    }),
                    Rc::new(move |value, _| write.set(value)),
                )
                .horizontal()
            });
            HorizontalHost { bar }
        });
        let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        visual.run_until_parked();

        let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
        let track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
        assert_eq!(track.size.width, list.size.width);
        assert_eq!(track.bottom(), list.bottom());
        assert!((track.size.height - px(10.)).abs() < px(0.5));
        assert!(visual.debug_bounds("SCROLLBAR_THUMB_X").is_none());

        visual.simulate_mouse_move(list.center(), None, Default::default());
        visual.run_until_parked();
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB_X").unwrap();
        assert!((thumb.size.width - px(75.)).abs() < px(0.5), "a quarter");
        assert_eq!(thumb.left(), track.left());

        let target = thumb.center() + gpui::point(px(112.5), px(0.));
        visual.simulate_mouse_down(thumb.center(), MouseButton::Left, Default::default());
        // The first move starts the drag; the next one moves it.
        for _ in 0..2 {
            visual.simulate_mouse_move(target, Some(MouseButton::Left), Default::default());
        }
        visual.simulate_mouse_up(target, MouseButton::Left, Default::default());
        assert!((position.get() - 450_f32).abs() < 1., "{}", position.get());
    }

    #[test]
    fn terminal_scrollbar_keeps_its_resting_thumb_and_geometry() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for zoom in [1., 1.3] {
            let (mut visual, _, _) = open(ScrollbarKind::Terminal, zoom);
            assert_thumb(&mut visual, 6., 1., zoom, theme::border_strong());
            let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
            assert!((track.size.width - px(8. * zoom)).abs() < px(0.5));
            visual.executor().advance_clock(Duration::from_secs(2));
            visual.run_until_parked();
            assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_some());
        }
    }

    #[test]
    fn viewer_scrollbar_is_always_visible_with_three_states_and_zoom_scaling() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for variant in [
            theme::ThemeVariant::Carbon,
            theme::ThemeVariant::RunnerLight,
        ] {
            theme::set_active_variant(variant);
            for zoom in [1., 1.3, 1.5] {
                let (mut visual, bar, _) = open(ScrollbarKind::Viewer, zoom);
                let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
                let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
                assert!((track.size.width - px(12. * zoom)).abs() < px(0.5));

                // 1. Unfocused / resting: 5 px centered (3.5 px each side), muted @ 0.34, no rail.
                assert_thumb(
                    &mut visual,
                    5.,
                    3.5,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.34),
                );
                assert!(visual.debug_bounds("SCROLLBAR_RAIL").is_none());

                // 2. Viewer hovered: 5 px centered, muted @ 0.58, no rail.
                visual.simulate_mouse_move(list.center(), None, Default::default());
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    5.,
                    3.5,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.58),
                );
                assert!(visual.debug_bounds("SCROLLBAR_RAIL").is_none());

                // Keyboard input while hovered preserves hover state.
                visual.simulate_keystrokes("a");
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    5.,
                    3.5,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.58),
                );

                // 3. Track hovered: widens symmetrically to 7 px (2.5 px each side), text @ 0.70 + rail tint.
                visual.simulate_mouse_move(track.center(), None, Default::default());
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    7.,
                    2.5,
                    zoom,
                    theme::with_alpha(theme::text(), 0.70),
                );
                crate::theme_snapshot::assert_fill_color(
                    &mut visual,
                    "SCROLLBAR_RAIL",
                    Some(theme::with_alpha(theme::text(), 0.05)),
                );

                // Leaving viewer returns immediately to quiet resting state (still visible).
                visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Default::default());
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    5.,
                    3.5,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.34),
                );
                assert!(visual.debug_bounds("SCROLLBAR_RAIL").is_none());

                // Scrolling brightens to 5 px muted @ 0.58 for SCROLL_ACTIVITY_LINGER, then rests.
                bar.update(&mut visual, |bar, cx| {
                    (bar.scroll_to)(60., cx);
                    cx.notify();
                });
                visual.run_until_parked();
                visual.update(|window, _| window.refresh());
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    5.,
                    3.5,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.58),
                );
                visual.executor().advance_clock(SCROLL_ACTIVITY_LINGER);
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    5.,
                    3.5,
                    zoom,
                    theme::with_alpha(theme::muted(), 0.34),
                );
            }
        }
    }

    #[test]
    fn viewer_scrollbar_drags_directly_from_unfocused_and_hides_hit_target_when_fitting() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (host, mut visual, bar, presses) = open_host(ScrollbarKind::Viewer, 1.);
        let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        assert!(bar.read_with(&visual, |bar, _| !bar.list_hovered && !bar.strip_hovered));

        // Direct click on the unfocused track starts dragging without reaching the host.
        visual.simulate_mouse_down(track.center(), MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert_eq!(presses.get(), 0);
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_some()));
        assert_thumb(
            &mut visual,
            7.,
            2.5,
            1.,
            theme::with_alpha(theme::text(), 0.70),
        );
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "SCROLLBAR_RAIL",
            Some(theme::with_alpha(theme::text(), 0.05)),
        );
        visual.simulate_mouse_up(thumb.center(), MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));

        // When content fits, no thumb or rail renders and clicks pass straight through.
        host.update(&mut visual, |host, _, cx| {
            host.content_height = 100.;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
        assert!(visual.debug_bounds("SCROLLBAR_RAIL").is_none());
        visual.simulate_mouse_down(track.center(), MouseButton::Left, Default::default());
        visual.simulate_mouse_up(track.center(), MouseButton::Left, Default::default());
        assert_eq!(presses.get(), 1);
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));
    }

    #[test]
    fn viewer_scrollbar_recovers_missed_release_while_unmounted_or_shrunk() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (host, mut visual, bar, _) = open_host(ScrollbarKind::Viewer, 1.);
        let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();

        // Start a drag directly from unfocused state, unmount, release while unmounted, remount.
        visual.simulate_mouse_down(track.center(), MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_some()));
        host.update(&mut visual, |host, _, cx| {
            host.mounted = false;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_up(
            gpui::point(px(0.), px(0.)),
            MouseButton::Left,
            Default::default(),
        );
        host.update(&mut visual, |host, _, cx| {
            host.mounted = true;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()));

        // Start a second drag while hovered on the track, shrink content so no thumb renders,
        // and verify buttonless move clears both drag and stale strip_hovered.
        visual.simulate_mouse_move(track.center(), None, Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_down(track.center(), MouseButton::Left, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_some()));
        host.update(&mut visual, |host, _, cx| {
            host.content_height = 100.;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());
        visual.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Default::default());
        visual.run_until_parked();
        assert!(bar.read_with(&visual, |bar, _| bar.drag_grab.is_none()
            && !bar.strip_hovered));
    }

    #[test]
    fn viewer_horizontal_scrollbar_uses_16px_track_with_insets_and_symmetric_widening() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let mut cx = gpui::TestAppContext::single();
        let position = Rc::new(std::cell::Cell::new(0.));
        let host = cx.add_window(|_, cx| {
            let read = position.clone();
            let write = position.clone();
            let bar = cx.new(|_| {
                Scrollbar::external(
                    ScrollbarKind::Viewer,
                    Rc::new(move || ScrollbarMetrics {
                        viewport: 300.,
                        content: 1200.,
                        position: read.get(),
                    }),
                    Rc::new(move |value, _| write.set(value)),
                )
                .track_insets(Rc::new(|| (px(10.), px(12.))))
                .horizontal()
            });
            HorizontalHost { bar }
        });
        let mut visual = gpui::VisualTestContext::from_window(host.into(), &cx);
        visual.run_until_parked();

        let list = visual.debug_bounds("SCROLLBAR_LIST").unwrap();
        let track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
        assert_eq!(track.left(), list.left() + px(10.));
        assert_eq!(track.right(), list.right() - px(12.));
        assert_eq!(track.bottom(), list.bottom());
        assert!((track.size.height - px(16.)).abs() < px(0.5));

        // Resting 5 px pill centered in 16 px track (5.5 px top & bottom).
        let thumb = visual.debug_bounds("SCROLLBAR_THUMB_X").unwrap();
        assert!((thumb.size.height - px(5.)).abs() <= px(0.55));
        assert!((thumb.top() - track.top() - px(5.5)).abs() <= px(0.55));
        assert!((track.bottom() - thumb.bottom() - px(5.5)).abs() <= px(0.55));
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "SCROLLBAR_THUMB_X",
            Some(theme::with_alpha(theme::muted(), 0.34)),
        );
        assert!(visual.debug_bounds("SCROLLBAR_RAIL_X").is_none());

        // Hovering track widens symmetrically to 7 px (4.5 px top & bottom) + rail tint.
        visual.simulate_mouse_move(track.center(), None, Default::default());
        visual.run_until_parked();
        let hovered = visual.debug_bounds("SCROLLBAR_THUMB_X").unwrap();
        assert!((hovered.size.height - px(7.)).abs() <= px(0.55));
        assert!((hovered.top() - track.top() - px(4.5)).abs() <= px(0.55));
        assert!((track.bottom() - hovered.bottom() - px(4.5)).abs() <= px(0.55));
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "SCROLLBAR_THUMB_X",
            Some(theme::with_alpha(theme::text(), 0.70)),
        );
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "SCROLLBAR_RAIL_X",
            Some(theme::with_alpha(theme::text(), 0.05)),
        );

        // Dragging right near the bottom rim (0 px dead zone) scrolls sideways.
        let grab = gpui::point(hovered.center().x, track.bottom() - px(1.));
        let target = grab + gpui::point(px(69.5), px(0.));
        visual.simulate_mouse_down(grab, MouseButton::Left, Default::default());
        for _ in 0..2 {
            visual.simulate_mouse_move(target, Some(MouseButton::Left), Default::default());
        }
        visual.simulate_mouse_up(target, MouseButton::Left, Default::default());
        assert!(position.get() > 200., "{}", position.get());
    }

    #[test]
    fn shrink_and_regrow_under_same_pointer_restores_track_hover_for_viewer_and_app() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        for kind in [ScrollbarKind::Viewer, ScrollbarKind::App] {
            let (host, mut visual, bar, _) = open_host(kind, 1.);
            let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
            visual.simulate_mouse_move(track.center(), None, Default::default());
            visual.run_until_parked();
            if kind == ScrollbarKind::Viewer {
                assert_thumb(
                    &mut visual,
                    7.,
                    2.5,
                    1.,
                    theme::with_alpha(theme::text(), 0.70),
                );
                crate::theme_snapshot::assert_fill_color(
                    &mut visual,
                    "SCROLLBAR_RAIL",
                    Some(theme::with_alpha(theme::text(), 0.05)),
                );
            } else {
                assert_thumb(
                    &mut visual,
                    6.,
                    3.,
                    1.,
                    theme::with_alpha(theme::muted(), 0.6),
                );
            }

            // Shrink so content fits (no thumb), without moving the pointer.
            host.update(&mut visual, |host, _, cx| {
                host.content_height = 100.;
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            if kind == ScrollbarKind::App {
                visual.update(|window, _| window.refresh());
                visual.run_until_parked();
            }
            assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_none());

            // Regrow under the same pointer: track hover restores cleanly.
            host.update(&mut visual, |host, _, cx| {
                host.content_height = 600.;
                cx.notify();
            })
            .unwrap();
            visual.run_until_parked();
            if kind == ScrollbarKind::App {
                visual.update(|window, _| window.refresh());
                visual.run_until_parked();
            }
            if kind == ScrollbarKind::Viewer {
                assert_thumb(
                    &mut visual,
                    7.,
                    2.5,
                    1.,
                    theme::with_alpha(theme::text(), 0.70),
                );
                crate::theme_snapshot::assert_fill_color(
                    &mut visual,
                    "SCROLLBAR_RAIL",
                    Some(theme::with_alpha(theme::text(), 0.05)),
                );
                // Moving a few pixels along the track keeps 7 px + rail tint.
                visual.simulate_mouse_move(
                    track.center() + gpui::point(px(0.), px(4.)),
                    None,
                    Default::default(),
                );
                visual.run_until_parked();
                assert_thumb(
                    &mut visual,
                    7.,
                    2.5,
                    1.,
                    theme::with_alpha(theme::text(), 0.70),
                );
                crate::theme_snapshot::assert_fill_color(
                    &mut visual,
                    "SCROLLBAR_RAIL",
                    Some(theme::with_alpha(theme::text(), 0.05)),
                );
                assert!(bar.read_with(&visual, |bar, _| bar.strip_hovered));

                // Shrink again, move pointer outside while fitting, then regrow: stays quiet 5 px.
                host.update(&mut visual, |host, _, cx| {
                    host.content_height = 100.;
                    cx.notify();
                })
                .unwrap();
                visual.run_until_parked();
                visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Default::default());
                visual.run_until_parked();
                host.update(&mut visual, |host, _, cx| {
                    host.content_height = 600.;
                    cx.notify();
                })
                .unwrap();
                visual.run_until_parked();
                assert!(bar.read_with(&visual, |bar, _| !bar.list_hovered && !bar.strip_hovered));
                assert_thumb(
                    &mut visual,
                    5.,
                    3.5,
                    1.,
                    theme::with_alpha(theme::muted(), 0.34),
                );
                assert!(visual.debug_bounds("SCROLLBAR_RAIL").is_none());
            } else {
                assert_thumb(
                    &mut visual,
                    6.,
                    3.,
                    1.,
                    theme::with_alpha(theme::muted(), 0.6),
                );
            }
        }
    }

    #[test]
    fn viewer_scrollbar_resets_hover_across_unmount_and_remount() {
        let _theme = crate::theme_snapshot::ThemeGuard::new();
        let (host, mut visual, bar, _) = open_host(ScrollbarKind::Viewer, 1.);
        let track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();

        // Hover the track -> 7 px thumb + rail tint.
        visual.simulate_mouse_move(track.center(), None, Default::default());
        visual.run_until_parked();
        assert_thumb(
            &mut visual,
            7.,
            2.5,
            1.,
            theme::with_alpha(theme::text(), 0.70),
        );
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "SCROLLBAR_RAIL",
            Some(theme::with_alpha(theme::text(), 0.05)),
        );

        // Unmount (e.g. switch tabs), move pointer outside, remount same entity, move outside again.
        host.update(&mut visual, |host, _, cx| {
            host.mounted = false;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_move(gpui::point(px(0.), px(0.)), None, Default::default());
        visual.run_until_parked();

        host.update(&mut visual, |host, _, cx| {
            host.mounted = true;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        visual.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Default::default());
        visual.executor().advance_clock(Duration::from_secs(3));
        visual.run_until_parked();

        assert!(bar.read_with(&visual, |bar, _| !bar.list_hovered && !bar.strip_hovered));
        assert_thumb(
            &mut visual,
            5.,
            3.5,
            1.,
            theme::with_alpha(theme::muted(), 0.34),
        );
        assert!(visual.debug_bounds("SCROLLBAR_RAIL").is_none());

        // Hover again, unmount, keep pointer over track, remount -> track hover restores cleanly.
        visual.simulate_mouse_move(track.center(), None, Default::default());
        visual.run_until_parked();
        host.update(&mut visual, |host, _, cx| {
            host.mounted = false;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        host.update(&mut visual, |host, _, cx| {
            host.mounted = true;
            cx.notify();
        })
        .unwrap();
        visual.run_until_parked();
        assert_thumb(
            &mut visual,
            7.,
            2.5,
            1.,
            theme::with_alpha(theme::text(), 0.70),
        );
        crate::theme_snapshot::assert_fill_color(
            &mut visual,
            "SCROLLBAR_RAIL",
            Some(theme::with_alpha(theme::text(), 0.05)),
        );
    }
}
