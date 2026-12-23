//! The read-only code view: a file's lines with their numbers, drawn by one
//! element that shapes only the cells in view, scrolls both ways without
//! wrapping, and keeps its selection in the text so it survives scrolling.
//! Characters sit on the document's grid of monospace cells, so where a
//! character is drawn, hit and highlighted is one column times the advance.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    div, fill, point, px, relative, size, App, Bounds, ClipboardItem, ContentMask, Context,
    CursorStyle, DispatchPhase, Element, Entity, FocusHandle, Font, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, ShapedLine, SharedString, Style,
    TextAlign, TextRun, Window,
};

use super::document::{Document, FileMatch, Position};
use super::highlight::{self, Grammar, Highlights};
use super::syntax::SyntaxTheme;
use crate::theme;
use crate::{Copy, SelectAll};
use runner_app::ui::{
    viewer_corner_clearance, Scrollbar, ScrollbarKind, ScrollbarLanes, ScrollbarMetrics,
};

const GUTTER_PAD_LEFT: f32 = 12.;
const GUTTER_PAD_RIGHT: f32 = 16.;
const TEXT_PAD_RIGHT: f32 = 24.;
const TOP_PAD: f32 = 8.;

/// ⌘-click (Ctrl-click) on a line: opens the file at that line, 1-based.
pub(crate) type OpenLine = Rc<dyn Fn(u32, &mut Window, &mut App)>;
type AxisInsets = (Pixels, Pixels);
type BarInsets = Rc<Cell<(AxisInsets, AxisInsets)>>;

#[derive(Clone, Copy, Debug)]
struct Metrics {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    char_width: Pixels,
    /// From the element's left edge to the text's.
    text_left: Pixels,
    lanes: ScrollbarLanes,
}

impl Metrics {
    /// What the scrollbars' lanes leave of the view.
    fn viewport(&self) -> Bounds<Pixels> {
        Bounds::new(
            self.bounds.origin,
            size(
                (self.bounds.size.width - self.lanes.right).max(px(0.)),
                (self.bounds.size.height - self.lanes.bottom).max(px(0.)),
            ),
        )
    }

    fn text_width(&self) -> Pixels {
        (self.viewport().size.width - self.text_left).max(px(0.))
    }
}

pub(crate) struct CodeView {
    document: Arc<Document>,
    /// The language the file is highlighted as; `None` stays plain.
    grammar: Option<&'static Grammar>,
    /// The spans of `document`, or of the text before a reload until the
    /// new ones arrive.
    highlights: Option<Arc<Highlights>>,
    /// Set to stop the highlighting under way, when the text it reads is
    /// replaced or the view goes.
    cancel: Arc<AtomicUsize>,
    focus: FocusHandle,
    scroll: Point<Pixels>,
    /// The anchor and the head, which moves.
    selection: Option<(Position, Position)>,
    /// Select All: a copy takes the whole text, with the final line ending
    /// that no position reaches.
    selects_all: bool,
    dragging: bool,
    matches: Arc<Vec<FileMatch>>,
    current: Option<usize>,
    /// The file was deleted: the text is dimmed and ⌘-click opens nothing.
    deleted: bool,
    metrics: Cell<Option<Metrics>>,
    reveal: Option<Position>,
    /// Explicit 1-based line cursor for successive `[` / `]` hunk jumps so
    /// jumping across hunks that already fit in the viewport advances cleanly.
    hunk_cursor: Option<u32>,
    /// A link's cited line holds the view: find's refreshed matches do not
    /// scroll away from it until the user steps through them or changes
    /// the query.
    cited: bool,
    /// What the scrollbars read, vertical then horizontal, measured each frame.
    bar_metrics: Rc<Cell<(ScrollbarMetrics, ScrollbarMetrics)>>,
    /// Track start/end insets, vertical then horizontal, measured each frame.
    bar_insets: BarInsets,
    vertical_bar: Entity<Scrollbar>,
    horizontal_bar: Entity<Scrollbar>,
    open_line: Option<OpenLine>,
    /// The bytes shaped in the last frame.
    #[cfg(test)]
    pub(crate) shaped_bytes: Cell<usize>,
    /// The runs drawn in the last frame, by line: each run's text and colour.
    #[cfg(test)]
    pub(crate) painted: std::cell::RefCell<std::collections::BTreeMap<usize, Vec<(String, Hsla)>>>,
}

impl CodeView {
    pub(crate) fn new(
        document: Arc<Document>,
        grammar: Option<&'static Grammar>,
        cx: &mut Context<Self>,
    ) -> Self {
        let bar_metrics = Rc::new(Cell::new(Default::default()));
        let bar_insets = Rc::new(Cell::new(((px(0.), px(0.)), (px(0.), px(0.)))));
        let vertical_bar = code_scrollbar(&bar_metrics, &bar_insets, false, cx);
        let horizontal_bar = code_scrollbar(&bar_metrics, &bar_insets, true, cx);
        let mut view = Self {
            document,
            grammar,
            highlights: None,
            cancel: Arc::default(),
            focus: cx.focus_handle(),
            scroll: Point::default(),
            selection: None,
            selects_all: false,
            dragging: false,
            matches: Arc::default(),
            current: None,
            deleted: false,
            metrics: Cell::new(None),
            reveal: None,
            hunk_cursor: None,
            cited: false,
            bar_metrics,
            bar_insets,
            vertical_bar,
            horizontal_bar,
            open_line: None,
            #[cfg(test)]
            shaped_bytes: Cell::new(0),
            #[cfg(test)]
            painted: Default::default(),
        };
        view.highlight(cx);
        view
    }

    /// Highlights the text on the background executor; the spans arrive
    /// for the text they were computed from, or not at all.
    fn highlight(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(1, Ordering::Relaxed);
        let Some(grammar) = self.grammar else {
            return;
        };
        let cancel = Arc::new(AtomicUsize::new(0));
        self.cancel = cancel.clone();
        let document = self.document.clone();
        let task = cx.background_spawn(async move {
            highlight::highlight(&document, grammar, Some(&cancel)).map(|found| (document, found))
        });
        cx.spawn(async move |this, cx| {
            let Some((document, found)) = task.await else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if Arc::ptr_eq(&view.document, &document) {
                    view.highlights = Some(Arc::new(found));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The line height of the last frame, which follows the font size.
    #[cfg(test)]
    pub(crate) fn line_height(&self) -> Option<Pixels> {
        self.metrics.get().map(|metrics| metrics.line_height)
    }

    #[cfg(test)]
    pub(crate) fn highlights(&self) -> Option<&Arc<Highlights>> {
        self.highlights.as_ref()
    }

    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub(crate) fn document(&self) -> &Arc<Document> {
        &self.document
    }

    /// The file read again: the scroll position stays, the selection only
    /// while it still lands in the text, and find's matches, which name
    /// places in the old text, go until find searches the new one.
    pub(crate) fn set_document(&mut self, document: Arc<Document>, cx: &mut Context<Self>) {
        self.document = document;
        self.highlight(cx);
        self.selection = if self.selects_all {
            Some((Position::default(), self.document.end()))
        } else {
            self.selection
                .map(|(anchor, head)| (self.document.clamp(anchor), self.document.clamp(head)))
        };
        self.matches = Arc::default();
        self.current = None;
        self.reveal = None;
        self.hunk_cursor = None;
        cx.notify();
    }

    pub(crate) fn set_open_line(&mut self, open_line: OpenLine) {
        self.open_line = Some(open_line);
    }

    pub(crate) fn set_deleted(&mut self, deleted: bool, cx: &mut Context<Self>) {
        if self.deleted != deleted {
            self.deleted = deleted;
            cx.notify();
        }
    }

    pub(crate) fn set_find(
        &mut self,
        matches: Arc<Vec<FileMatch>>,
        current: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(found) = current
            .filter(|_| !self.cited)
            .and_then(|index| matches.get(index))
        {
            self.reveal = Some(Position {
                line: found.line,
                offset: found.range.start,
            });
        }
        self.matches = matches;
        self.current = current;
        cx.notify();
    }

    /// Selects `line` (1-based) and scrolls it into view, for a link that
    /// cites it.
    pub(crate) fn go_to_line(&mut self, line: u32, cx: &mut Context<Self>) {
        let line = (line.max(1) as usize - 1).min(self.document.line_count().saturating_sub(1));
        let start = Position { line, offset: 0 };
        let end = Position {
            line,
            offset: self
                .document
                .line(line)
                .trim_end_matches(['\n', '\r'])
                .len(),
        };
        self.selection = Some((start, end));
        self.selects_all = false;
        self.reveal = Some(start);
        self.hunk_cursor = None;
        self.cited = true;
        cx.notify();
    }

    /// The user took find over: its current match scrolls into view again.
    pub(crate) fn release_cited(&mut self) {
        self.cited = false;
    }

    /// Scrolls `line` (1-based) into view without changing the selection.
    pub(crate) fn scroll_to_line(&mut self, line: u32, cx: &mut Context<Self>) {
        let line = (line.max(1) as usize - 1).min(self.document.line_count().saturating_sub(1));
        self.reveal = Some(Position { line, offset: 0 });
        cx.notify();
    }

    /// Jumps to the next (or previous) 1-based hunk line, tracking the active
    /// hunk explicitly so successive `]` / `[` presses advance even when
    /// multiple hunks are already visible in the viewport.
    pub(crate) fn jump_to_hunk(
        &mut self,
        hunk_lines: &[u32],
        forward: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if hunk_lines.is_empty() {
            return false;
        }
        let target = if let Some(current) = self.hunk_cursor {
            if forward {
                hunk_lines
                    .iter()
                    .copied()
                    .find(|&line| line > current)
                    .unwrap_or(hunk_lines[0])
            } else {
                hunk_lines
                    .iter()
                    .copied()
                    .rev()
                    .find(|&line| line < current)
                    .unwrap_or(*hunk_lines.last().unwrap())
            }
        } else {
            let current = self.line_in_view();
            if forward {
                hunk_lines
                    .iter()
                    .copied()
                    .find(|&line| line >= current)
                    .unwrap_or(hunk_lines[0])
            } else {
                hunk_lines
                    .iter()
                    .copied()
                    .rev()
                    .find(|&line| line < current)
                    .unwrap_or(*hunk_lines.last().unwrap())
            }
        };
        self.hunk_cursor = Some(target);
        self.scroll_to_line(target, cx);
        true
    }

    #[cfg(test)]
    pub(crate) fn hunk_cursor(&self) -> Option<u32> {
        self.hunk_cursor
    }

    /// The first line in view, 1-based, for opening the file there.
    pub(crate) fn line_in_view(&self) -> u32 {
        let line = match self.metrics.get() {
            Some(metrics) => (f32::from(self.scroll.y) / f32::from(metrics.line_height)) as usize,
            None => 0,
        };
        line as u32 + 1
    }

    #[cfg(test)]
    pub(crate) fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let (anchor, head) = self.selection?;
        if self.selects_all {
            let text = self.document.text();
            return (!text.is_empty()).then(|| text.to_owned());
        }
        (anchor != head).then(|| self.document.text_between(anchor, head))
    }

    #[cfg(test)]
    pub(crate) fn selection(&self) -> Option<(Position, Position)> {
        self.selection
    }

    /// The advance, the text's left edge and the element's bounds.
    #[cfg(test)]
    pub(crate) fn geometry(&self) -> (Pixels, Pixels, Bounds<Pixels>) {
        let metrics = self.metrics.get().expect("drawn");
        (metrics.char_width, metrics.text_left, metrics.bounds)
    }

    /// The middle of `line`'s row on screen.
    #[cfg(test)]
    pub(crate) fn row_y(&self, line: usize) -> Pixels {
        let metrics = self.metrics.get().expect("drawn");
        metrics.bounds.top() + px(TOP_PAD) - self.scroll.y
            + metrics.line_height * (line as f32 + 0.5)
    }

    #[cfg(test)]
    pub(crate) fn find_highlights(&self) -> (usize, Option<usize>) {
        (self.matches.len(), self.current)
    }

    #[cfg(test)]
    pub(crate) fn scroll_to(&mut self, offset: Point<Pixels>, cx: &mut Context<Self>) {
        self.scroll = offset;
        self.hunk_cursor = None;
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selection = Some((Position::default(), self.document.end()));
        self.selects_all = true;
        self.dragging = false;
        cx.notify();
    }

    fn content_size(&self, metrics: &Metrics) -> (Pixels, Pixels) {
        let width = metrics.char_width * self.document.columns() as f32 + px(TEXT_PAD_RIGHT);
        let height = metrics.line_height * self.document.line_count() as f32 + px(TOP_PAD * 2.);
        (width, height)
    }

    fn measure_scrollbars(&self, metrics: &Metrics, rem_size: Pixels) {
        let (width, height) = self.content_size(metrics);
        self.bar_metrics.set((
            ScrollbarMetrics {
                viewport: f32::from(metrics.viewport().size.height),
                content: f32::from(height),
                position: f32::from(self.scroll.y),
            },
            ScrollbarMetrics {
                viewport: f32::from(metrics.text_width()),
                content: f32::from(width),
                position: f32::from(self.scroll.x),
            },
        ));
        let corner = viewer_corner_clearance().to_pixels(rem_size);
        self.bar_insets.set((
            (px(0.), metrics.lanes.bottom),
            (metrics.text_left.max(corner), metrics.lanes.right),
        ));
    }

    fn clamp_scroll(&mut self, metrics: &Metrics) {
        let (width, height) = self.content_size(metrics);
        let max_x = (width - metrics.text_width()).max(px(0.));
        let max_y = (height - metrics.viewport().size.height).max(px(0.));
        self.scroll.x = self.scroll.x.clamp(px(0.), max_x);
        self.scroll.y = self.scroll.y.clamp(px(0.), max_y);
    }

    /// Scrolls the least that brings `position` into view.
    fn apply_reveal(&mut self, metrics: &Metrics) {
        let Some(position) = self.reveal.take() else {
            return;
        };
        let top = metrics.line_height * position.line as f32 + px(TOP_PAD);
        let height = metrics.viewport().size.height;
        if top < self.scroll.y || top + metrics.line_height > self.scroll.y + height {
            self.scroll.y = top - (height - metrics.line_height) / 2.;
        }
        let column = self.document.column_at(position.line, position.offset) as f32;
        let x = metrics.char_width * column;
        let width = metrics.text_width();
        if x < self.scroll.x || x + metrics.char_width * 4. > self.scroll.x + width {
            self.scroll.x = (x - width / 3.).max(px(0.));
        }
    }

    fn scroll_by(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(metrics) = self.metrics.get() else {
            return;
        };
        let before = self.scroll;
        self.scroll.x -= delta.x;
        self.scroll.y -= delta.y;
        self.clamp_scroll(&metrics);
        if self.scroll != before {
            self.hunk_cursor = None;
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(metrics) = self.metrics.get() else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt {
            return;
        }
        let page = metrics.viewport().size.height - metrics.line_height;
        let delta = match event.keystroke.key.as_str() {
            "up" => point(px(0.), metrics.line_height),
            "down" => point(px(0.), -metrics.line_height),
            "left" => point(metrics.char_width * 4., px(0.)),
            "right" => point(-metrics.char_width * 4., px(0.)),
            "pageup" => point(px(0.), page),
            "pagedown" => point(px(0.), -page),
            "home" => point(px(0.), self.scroll.y),
            "end" => point(px(0.), self.scroll.y - px(f32::MAX / 4.)),
            _ => return,
        };
        cx.stop_propagation();
        self.scroll_by(delta, cx);
    }

    pub(crate) fn font(cx: &App) -> (Font, Pixels) {
        match super::settings(cx) {
            Some(settings) => (
                settings.files_font(cx),
                px(settings.files_font_size() as f32),
            ),
            None => (gpui::font(theme::UI_MONOSPACE_FONT), px(13.)),
        }
    }
}

fn code_scrollbar(
    bar_metrics: &Rc<Cell<(ScrollbarMetrics, ScrollbarMetrics)>>,
    bar_insets: &BarInsets,
    horizontal: bool,
    cx: &mut Context<CodeView>,
) -> Entity<Scrollbar> {
    let read = bar_metrics.clone();
    let read_insets = bar_insets.clone();
    let view = cx.weak_entity();
    cx.new(|_| {
        let bar = Scrollbar::external(
            ScrollbarKind::Viewer,
            Rc::new(move || {
                let (vertical, sideways) = read.get();
                if horizontal {
                    sideways
                } else {
                    vertical
                }
            }),
            Rc::new(move |position, cx| {
                let _ = view.update(cx, |view, cx| {
                    if horizontal {
                        view.scroll.x = px(position);
                    } else {
                        view.scroll.y = px(position);
                    }
                    cx.notify();
                });
            }),
        )
        .track_insets(Rc::new(move || {
            let (vertical, sideways) = read_insets.get();
            if horizontal {
                sideways
            } else {
                vertical
            }
        }));
        if horizontal {
            bar.horizontal()
        } else {
            bar
        }
    })
}

impl Drop for CodeView {
    fn drop(&mut self) {
        self.cancel.store(1, Ordering::Relaxed);
    }
}

impl Render for CodeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("file-code")
            .when(cfg!(test), |element| {
                element.debug_selector(|| "FILE_CODE".into())
            })
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::select_all))
            .on_key_down(cx.listener(Self::on_key))
            .child(CodeElement { view: cx.entity() })
            .child(self.vertical_bar.clone())
            .child(self.horizontal_bar.clone())
    }
}

/// One line's cells in view, as shaped runs each drawn from its column.
struct Row {
    line: usize,
    segments: Vec<(usize, ShapedLine)>,
    /// Each run's text and colour, for tests.
    #[cfg(test)]
    painted: Vec<(String, Hsla)>,
}

/// How a line is set: its font, size and colour, the monospace advance,
/// and the colours of its highlights when it is highlighted.
struct RowStyle<'a> {
    font: &'a Font,
    font_size: Pixels,
    char_width: Pixels,
    color: Hsla,
    syntax: Option<(&'a Highlights, &'a SyntaxTheme)>,
}

/// Shapes the cells of `line` from column `from` to `to`, each run held to
/// its cells so it lands on the grid.
fn shape_row(
    document: &Document,
    line: usize,
    (from, to): (usize, usize),
    style: &RowStyle,
    window: &Window,
) -> Row {
    let spans = style
        .syntax
        .map_or(&[][..], |(highlights, _)| highlights.line(line));
    #[cfg(test)]
    let mut painted = Vec::new();
    let segments = document
        .segments(line, from, to, spans)
        .into_iter()
        .map(|segment| {
            let runs = segment
                .runs
                .iter()
                .map(|&(len, capture)| TextRun {
                    len,
                    font: style.font.clone(),
                    color: capture
                        .zip(style.syntax)
                        .and_then(|(capture, (_, theme))| theme.color(capture))
                        .unwrap_or(style.color),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                })
                .collect::<Vec<_>>();
            #[cfg(test)]
            {
                let mut at = 0;
                for run in &runs {
                    painted.push((segment.text[at..at + run.len].to_owned(), run.color));
                    at += run.len;
                }
            }
            let text: SharedString = segment.text.into();
            let shaped = window.text_system().shape_line(
                text,
                style.font_size,
                &runs,
                Some(style.char_width * segment.cells as f32),
            );
            (segment.column, shaped)
        })
        .collect();
    Row {
        line,
        segments,
        #[cfg(test)]
        painted,
    }
}

struct CodeElement {
    view: Entity<CodeView>,
}

pub(crate) struct CodePrepaint {
    /// Where text is selected; the wheel also scrolls over the lanes.
    text_hitbox: Hitbox,
    scroll_hitbox: Hitbox,
    metrics: Metrics,
    scroll: Point<Pixels>,
    rows: Vec<Row>,
    numbers: Vec<(Pixels, ShapedLine)>,
    matches: Vec<Bounds<Pixels>>,
    current: Option<Bounds<Pixels>>,
    selections: Vec<Bounds<Pixels>>,
}

impl Element for CodeElement {
    type RequestLayoutState = ();
    type PrepaintState = CodePrepaint;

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
    ) -> CodePrepaint {
        let (font, font_size) = CodeView::font(cx);
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font);
        let char_width = text_system
            .em_advance(font_id, font_size)
            .unwrap_or(font_size * 0.6);
        let line_height = (font_size * crate::app_settings::TERMINAL_LINE_HEIGHT_DEFAULT).round();
        let digits = self
            .view
            .read(cx)
            .document
            .line_count()
            .max(1)
            .to_string()
            .len();
        let text_left = px(GUTTER_PAD_LEFT) + char_width * digits as f32 + px(GUTTER_PAD_RIGHT);
        let mut metrics = Metrics {
            bounds,
            line_height,
            char_width,
            text_left,
            lanes: ScrollbarLanes::default(),
        };
        let (width, _) = self.view.read(cx).content_size(&metrics);
        let rem_size = window.rem_size();
        metrics.lanes = ScrollbarLanes::viewer(rem_size, |right| {
            width - (bounds.size.width - text_left - right)
        });
        let viewport = metrics.viewport();
        let scroll_hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let text_hitbox = window.insert_hitbox(viewport, HitboxBehavior::Normal);
        let text_color = if self.view.read(cx).deleted {
            theme::faint()
        } else {
            theme::text()
        };
        let mut notify_lanes = false;
        self.view.update(cx, |view, _| {
            let previous = view.metrics.replace(Some(metrics));
            if previous.map(|metrics| metrics.lanes) != Some(metrics.lanes) {
                notify_lanes = true;
            }
            view.apply_reveal(&metrics);
            view.clamp_scroll(&metrics);
            view.measure_scrollbars(&metrics, rem_size);
        });
        if notify_lanes {
            let view = self.view.downgrade();
            window.defer(cx, move |_, cx| {
                let _ = view.update(cx, |_, cx| cx.notify());
            });
        }
        let view = self.view.read(cx);
        let document = view.document.clone();
        let scroll = view.scroll;
        let top = bounds.top() + px(TOP_PAD) - scroll.y;
        let first = (f32::from(scroll.y - px(TOP_PAD)) / f32::from(line_height))
            .floor()
            .max(0.) as usize;
        let shown_lines =
            (f32::from(viewport.size.height) / f32::from(line_height)).ceil() as usize + 1;
        let last = (first + shown_lines).min(document.line_count());
        let text_x = bounds.left() + text_left - scroll.x;
        let visible = metrics.text_width();
        let from = (f32::from(scroll.x) / f32::from(char_width)).floor() as usize;
        let to = from + (f32::from(visible) / f32::from(char_width)).ceil() as usize + 2;
        let mut rows = Vec::with_capacity(last.saturating_sub(first));
        let mut numbers = Vec::with_capacity(rows.capacity());
        let number_color = theme::faint();
        let highlights = view.highlights.clone().filter(|_| !view.deleted);
        let syntax = highlights.as_ref().map(|_| SyntaxTheme::current(cx));
        let style = RowStyle {
            font: &font,
            font_size,
            char_width,
            color: text_color,
            syntax: highlights.as_deref().zip(syntax.as_ref()),
        };
        for line in first..last {
            #[cfg(test)]
            {
                crate::render_counts::count_render("file-code-lines", cx);
                if style.syntax.is_some() {
                    crate::render_counts::count_render("file-code-styled-lines", cx);
                }
            }
            rows.push(shape_row(&document, line, (from, to), &style, window));
            let number: SharedString = (line + 1).to_string().into();
            let shaped = window.text_system().shape_line(
                number.clone(),
                font_size,
                &[TextRun {
                    len: number.len(),
                    font: font.clone(),
                    color: number_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            );
            let x = bounds.left() + text_left - px(GUTTER_PAD_RIGHT) - shaped.width;
            numbers.push((x, shaped));
        }
        #[cfg(test)]
        view.painted.replace(
            rows.iter()
                .map(|row| (row.line, row.painted.clone()))
                .collect(),
        );
        #[cfg(test)]
        view.shaped_bytes.set(
            rows.iter()
                .flat_map(|row| &row.segments)
                .map(|(_, shaped)| shaped.text.len())
                .sum(),
        );
        let row_top = |line: usize| top + line_height * line as f32;
        let span = |row: &Row, start: usize, end: usize| {
            let left = text_x + char_width * document.column_at(row.line, start) as f32;
            let right = text_x + char_width * document.column_at(row.line, end) as f32;
            Bounds::new(
                point(left, row_top(row.line)),
                size((right - left).max(px(0.)), line_height),
            )
        };
        let mut matches = Vec::new();
        let mut current = None;
        let start_match = view.matches.partition_point(|found| found.line < first);
        for (index, found) in view.matches[start_match..].iter().enumerate() {
            if found.line >= last {
                break;
            }
            let row = &rows[found.line - first];
            let bounds = span(row, found.range.start, found.range.end);
            if view.current == Some(start_match + index) {
                current = Some(bounds);
            } else {
                matches.push(bounds);
            }
        }
        let mut selections = Vec::new();
        if let Some((anchor, head)) = view.selection {
            let (start, end) = (anchor.min(head), anchor.max(head));
            for row in rows
                .iter()
                .filter(|row| row.line >= start.line && row.line <= end.line)
            {
                let line = document.line(row.line);
                let from = if row.line == start.line {
                    start.offset
                } else {
                    0
                };
                let to = if row.line == end.line {
                    end.offset
                } else {
                    line.len()
                };
                let mut bounds = span(row, from, to);
                if row.line != end.line {
                    bounds.size.width += char_width / 2.;
                }
                selections.push(bounds);
            }
        }
        CodePrepaint {
            text_hitbox,
            scroll_hitbox,
            metrics,
            scroll,
            rows,
            numbers,
            matches,
            current,
            selections,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut (),
        prepaint: &mut CodePrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let metrics = prepaint.metrics;
        let viewport = metrics.viewport();
        let text_bounds = Bounds::new(
            point(bounds.left() + metrics.text_left, bounds.top()),
            size(metrics.text_width(), viewport.size.height),
        );
        window.set_cursor_style(CursorStyle::IBeam, &prepaint.text_hitbox);
        let highlight = theme::find_highlight();
        let top = bounds.top() + px(TOP_PAD) - prepaint.scroll.y;
        window.with_content_mask(
            Some(ContentMask {
                bounds: text_bounds,
            }),
            |window| {
                for bounds in &prepaint.matches {
                    window.paint_quad(fill(*bounds, highlight.tint).corner_radii(px(2.)));
                }
                if let Some(bounds) = prepaint.current {
                    window.paint_quad(fill(bounds, highlight.current).corner_radii(px(2.)));
                }
                let selection = theme::with_alpha(theme::accent(), 0.28);
                for bounds in &prepaint.selections {
                    window.paint_quad(fill(*bounds, selection));
                }
                let text_x = bounds.left() + metrics.text_left - prepaint.scroll.x;
                for row in &prepaint.rows {
                    let y = top + metrics.line_height * row.line as f32;
                    for (column, shaped) in &row.segments {
                        let origin = point(text_x + metrics.char_width * *column as f32, y);
                        let _ = shaped.paint(
                            origin,
                            metrics.line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            },
        );
        window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
            for ((x, number), row) in prepaint.numbers.iter().zip(&prepaint.rows) {
                let origin = point(*x, top + metrics.line_height * row.line as f32);
                let _ = number.paint(
                    origin,
                    metrics.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        });
        register_mouse(
            self.view.clone(),
            prepaint.text_hitbox.clone(),
            prepaint.scroll_hitbox.clone(),
            metrics,
            window,
        );
    }
}

pub(crate) fn word_at(line: &str, offset: usize) -> (usize, usize) {
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    let start = line[..offset.min(line.len())]
        .char_indices()
        .rev()
        .take_while(|(_, character)| is_word(*character))
        .last()
        .map_or(offset, |(index, _)| index);
    let end = line[offset.min(line.len())..]
        .char_indices()
        .find(|(_, character)| !is_word(*character))
        .map_or(line.len(), |(index, _)| offset + index);
    (start, end)
}

fn register_mouse(
    view: Entity<CodeView>,
    text_hitbox: Hitbox,
    scroll_hitbox: Hitbox,
    metrics: Metrics,
    window: &mut Window,
) {
    let scroll_view = view.clone();
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || !scroll_hitbox.should_handle_scroll(window) {
            return;
        }
        let mut delta = event.delta.pixel_delta(metrics.line_height);
        if event.modifiers.shift && delta.x == px(0.) {
            delta = point(delta.y, px(0.));
        }
        scroll_view.update(cx, |view, cx| view.scroll_by(delta, cx));
        cx.stop_propagation();
    });

    let down_view = view.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !text_hitbox.is_hovered(window)
        {
            return;
        }
        down_view.update(cx, |view, cx| {
            view.focus.focus(window, cx);
            let at = position_at(view, &metrics, event.position);
            let open = if cfg!(target_os = "macos") {
                event.modifiers.platform
            } else {
                event.modifiers.control
            };
            if open {
                if let Some(open_line) = view.open_line.clone().filter(|_| !view.deleted) {
                    let line = at.line as u32 + 1;
                    cx.defer_in(window, move |_, window, cx| open_line(line, window, cx));
                }
                return;
            }
            view.selects_all = false;
            match event.click_count {
                2 => {
                    let (start, end) = word_at(view.document.line(at.line), at.offset);
                    view.selection = Some((
                        Position {
                            line: at.line,
                            offset: start,
                        },
                        Position {
                            line: at.line,
                            offset: end,
                        },
                    ));
                }
                count if count >= 3 => {
                    view.selection = Some((
                        Position {
                            line: at.line,
                            offset: 0,
                        },
                        Position {
                            line: at.line,
                            offset: view.document.line(at.line).len(),
                        },
                    ));
                }
                _ => {
                    let anchor = match view.selection {
                        Some((anchor, _)) if event.modifiers.shift => anchor,
                        _ => at,
                    };
                    view.selection = Some((anchor, at));
                    view.dragging = true;
                }
            }
            cx.notify();
        });
    });

    let move_view = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Capture
            || event.pressed_button != Some(MouseButton::Left)
            || !move_view.read(cx).dragging
        {
            return;
        }
        move_view.update(cx, |view, cx| {
            // Dragging past an edge scrolls toward it.
            let bounds = metrics.viewport();
            let mut delta = Point::default();
            if event.position.y < bounds.top() {
                delta.y = bounds.top() - event.position.y;
            } else if event.position.y > bounds.bottom() {
                delta.y = bounds.bottom() - event.position.y;
            }
            let text_left = bounds.left() + metrics.text_left;
            if event.position.x < text_left {
                delta.x = text_left - event.position.x;
            } else if event.position.x > bounds.right() {
                delta.x = bounds.right() - event.position.x;
            }
            if delta != Point::default() {
                view.scroll_by(delta, cx);
            }
            let head = position_at(view, &metrics, event.position);
            if let Some((anchor, _)) = view.selection {
                view.selection = Some((anchor, head));
            }
            cx.notify();
        });
    });

    let up_view = view;
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        up_view.update(cx, |view, _| view.dragging = false);
    });
}

/// The text position under `at`, on or off screen.
fn position_at(view: &CodeView, metrics: &Metrics, at: Point<Pixels>) -> Position {
    let document = &view.document;
    let y = at.y - metrics.bounds.top() - px(TOP_PAD) + view.scroll.y;
    let line = (f32::from(y) / f32::from(metrics.line_height)).floor();
    if line < 0. {
        return Position::default();
    }
    let line = line as usize;
    if line >= document.line_count() {
        return document.end();
    }
    let x = at.x - metrics.bounds.left() - metrics.text_left + view.scroll.x;
    let column = f32::from(x.max(px(0.))) / f32::from(metrics.char_width);
    Position {
        line,
        offset: document.offset_near(line, column),
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle};

    use super::*;

    const WIDTH: f32 = 400.;
    const HEIGHT: f32 = 300.;

    fn open(text: &str) -> (WindowHandle<CodeView>, VisualTestContext) {
        let document = Arc::new(Document::decode(text.as_bytes()));
        let cx = &mut TestAppContext::single();
        let window = cx.add_window(|_, cx| CodeView::new(document, None, cx));
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(size(px(WIDTH), px(HEIGHT)));
        // The pointer starts over the view, which shows the bars.
        visual.simulate_mouse_move(point(px(-10.), px(-10.)), None, Modifiers::default());
        visual
            .executor()
            .advance_clock(std::time::Duration::from_secs(1));
        visual.run_until_parked();
        (window, visual)
    }

    fn metrics(window: &WindowHandle<CodeView>, visual: &VisualTestContext) -> Metrics {
        window
            .read_with(visual, |view, _| view.metrics.get().unwrap())
            .unwrap()
    }

    fn text(lines: usize, columns: usize) -> String {
        format!("{}\n", "x".repeat(columns)).repeat(lines)
    }

    #[test]
    fn the_scrollbars_reserve_permanent_right_inset_and_show_when_overflowing() {
        for (lines, columns, vertical_overflow, horizontal_overflow) in [
            (3, 5, false, false),
            (200, 5, true, false),
            (3, 500, false, true),
            (200, 500, true, true),
        ] {
            let expected_bottom = if horizontal_overflow { 16. } else { 8. };
            let (window, mut visual) = open(&text(lines, columns));
            let resting = metrics(&window, &visual);
            let viewport = resting.viewport();
            assert_eq!(
                viewport.right(),
                px(WIDTH - 12.),
                "permanent 12 px right inset ({lines}x{columns})"
            );
            assert_eq!(
                viewport.bottom(),
                px(HEIGHT - expected_bottom),
                "bottom lane or corner clearance ({lines}x{columns})"
            );

            // Overflowing axes keep quiet thumbs visible even unfocused.
            let vertical = visual.debug_bounds("SCROLLBAR_THUMB");
            let horizontal = visual.debug_bounds("SCROLLBAR_THUMB_X");
            assert_eq!(vertical.is_some(), vertical_overflow, "{lines}x{columns}");
            assert_eq!(
                horizontal.is_some(),
                horizontal_overflow,
                "{lines}x{columns}"
            );
            assert!(vertical.is_none_or(|thumb| {
                thumb.left() >= viewport.right() && thumb.bottom() <= viewport.bottom()
            }));
            assert!(horizontal.is_none_or(|thumb| thumb.top() >= viewport.bottom()));

            let v_track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
            assert_eq!(v_track.right(), px(WIDTH));
            assert!((v_track.size.width - px(12.)).abs() < px(0.5));
            assert_eq!(
                v_track.bottom(),
                viewport.bottom(),
                "vertical bar stops above bottom band"
            );
            if horizontal_overflow {
                let h_track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
                assert_eq!(h_track.bottom(), px(HEIGHT));
                assert!((h_track.size.height - px(16.)).abs() <= px(0.55));
                assert!((h_track.left() - resting.text_left.max(px(10.))).abs() <= px(0.55));
                assert_eq!(h_track.right(), viewport.right(), "the bars do not meet");
            }

            visual.simulate_mouse_move(viewport.center(), None, Modifiers::default());
            visual.run_until_parked();
            assert_eq!(
                metrics(&window, &visual).lanes,
                resting.lanes,
                "hovering moves no text"
            );
        }
    }

    #[test]
    fn the_end_of_the_text_scrolls_clear_of_the_lanes() {
        let (window, mut visual) = open(&text(200, 500));
        window
            .update(&mut visual, |view, _, cx| {
                view.scroll_by(point(px(-1e6), px(-1e6)), cx)
            })
            .unwrap();
        visual.run_until_parked();
        let metrics = metrics(&window, &visual);
        let (scroll, columns, lines) = window
            .read_with(&visual, |view, _| {
                (
                    view.scroll,
                    view.document.columns(),
                    view.document.line_count(),
                )
            })
            .unwrap();
        let end = point(
            metrics.text_left + metrics.char_width * columns as f32 - scroll.x,
            px(TOP_PAD) + metrics.line_height * lines as f32 - scroll.y,
        );
        assert!(end.x <= metrics.viewport().right());
        assert!(end.y <= metrics.viewport().bottom());
    }

    #[test]
    fn fresh_overflowing_code_view_shows_scrollbars_without_pointer_movement() {
        let document = Arc::new(Document::decode(text(200, 500).as_bytes()));
        let cx = &mut TestAppContext::single();
        let window = cx.add_window(|_, cx| CodeView::new(document, None, cx));
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(size(px(WIDTH), px(HEIGHT)));
        visual.run_until_parked();

        // Both thumbs and inset tracks paint automatically without any pointer event or extra refresh.
        let m = metrics(&window, &visual);
        let v_track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        let h_track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
        assert_eq!(v_track.bottom(), m.viewport().bottom());
        assert_eq!(h_track.right(), m.viewport().right());
        assert!((h_track.left() - m.text_left.max(px(10.))).abs() <= px(0.55));
        assert!(visual.debug_bounds("SCROLLBAR_THUMB").is_some());
        assert!(visual.debug_bounds("SCROLLBAR_THUMB_X").is_some());
    }

    #[test]
    fn the_lanes_and_thumbs_follow_the_app_zoom() {
        let (window, mut visual) = open(&text(200, 500));
        visual.update(|window, _| {
            window.set_rem_size(px(24.));
            window.refresh();
        });
        visual.run_until_parked();
        let lanes = metrics(&window, &visual).lanes;
        assert_eq!((lanes.right, lanes.bottom), (px(18.), px(24.)));
        let v_track = visual.debug_bounds("SCROLLBAR_TRACK").unwrap();
        let h_track = visual.debug_bounds("SCROLLBAR_TRACK_X").unwrap();
        assert!((v_track.size.width - px(18.)).abs() <= px(0.55));
        assert!((h_track.size.height - px(24.)).abs() <= px(0.55));
        assert_eq!(h_track.right(), px(WIDTH - 18.));
        assert_eq!(v_track.bottom(), px(HEIGHT - 24.));
        let v_thumb = visual.debug_bounds("SCROLLBAR_THUMB").unwrap();
        let h_thumb = visual.debug_bounds("SCROLLBAR_THUMB_X").unwrap();
        assert!((v_thumb.size.width - px(7.5)).abs() <= px(0.55));
        assert!((h_thumb.size.height - px(7.5)).abs() <= px(0.55));

        // Non-horizontally-overflowing file scales 12 px right / 8 px bottom to 18 px / 12 px.
        let (narrow, mut narrow_visual) = open(&text(3, 5));
        narrow_visual.update(|window, _| {
            window.set_rem_size(px(24.));
            window.refresh();
        });
        narrow_visual.run_until_parked();
        let narrow_lanes = metrics(&narrow, &narrow_visual).lanes;
        assert_eq!(
            (narrow_lanes.right, narrow_lanes.bottom),
            (px(18.), px(12.))
        );
    }

    #[test]
    fn the_lanes_scroll_by_wheel_but_select_nothing_and_a_drag_into_one_scrolls() {
        let (window, mut visual) = open(&text(200, 500));
        let viewport = metrics(&window, &visual).viewport();
        let lane = point(viewport.right() + px(5.), viewport.center().y);
        visual.simulate_event(ScrollEvent {
            position: lane,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
            ..Default::default()
        });
        visual.run_until_parked();
        window
            .read_with(&visual, |view, _| assert_eq!(view.scroll.y, px(40.)))
            .unwrap();
        visual.simulate_mouse_down(lane, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(lane, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.selection, None);
                assert_eq!(view.scroll.x, px(0.));
            })
            .unwrap();

        visual.simulate_mouse_down(viewport.center(), MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_move(lane, Some(MouseButton::Left), Modifiers::default());
        visual.simulate_mouse_up(lane, MouseButton::Left, Modifiers::default());
        visual.run_until_parked();
        window
            .read_with(&visual, |view, _| assert_eq!(view.scroll.x, px(5.)))
            .unwrap();
    }

    #[test]
    fn a_double_click_selects_the_word_under_it() {
        assert_eq!(word_at("let stream = x;", 6), (4, 10));
        assert_eq!(word_at("let stream = x;", 4), (4, 10));
        assert_eq!(word_at("a b", 1), (0, 1));
        assert_eq!(word_at("a  b", 2), (2, 2));
        assert_eq!(word_at("", 0), (0, 0));
    }
}
