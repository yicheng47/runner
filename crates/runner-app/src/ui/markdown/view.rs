use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    canvas, div, px, App, Bounds, ClipboardItem, Context, DispatchPhase, Entity, FocusHandle,
    ListAlignment, ListOffset, ListState, MouseButton, MouseExitEvent, MouseMoveEvent, Pixels,
    SharedString, Window,
};

use super::code::{CodeBlockId, CodeBlockStates, COPIED_DURATION};
use super::draw::{ClickGuard, Draw, Look, Surface, MARGIN};
use super::layout::{selected_range, RowKind};
use super::links::LinkTarget;
use super::remote_images::{MarkdownImageEntry, RemoteImageCache};
use super::{CodeBlock, Page};
use crate::surfaces::files::image::release_render_images;
use crate::ui::Scrollbar;

/// Opens a link's target: a URL in the browser, a file in a new tab.
pub(crate) type OpenLink = Rc<dyn Fn(LinkTarget, &mut Window, &mut App)>;

/// A place in the page's text: a row and a byte offset in its text.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Position {
    pub(crate) row: usize,
    pub(crate) offset: usize,
}

#[cfg(test)]
thread_local! {
    /// The bytes of code the rows drawn on this thread have shaped.
    pub(crate) static DRAWN_CODE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) struct MarkdownView {
    page: Arc<Page>,
    /// The Markdown file's path from the root, for its links.
    path: String,
    /// Decoded local images, by their path from the root.
    images: HashMap<String, MarkdownImageEntry>,
    list: ListState,
    scrollbar: Entity<Scrollbar>,
    /// The width and line height the rows not yet drawn were last given a height for.
    hinted_layout: Option<(Pixels, Pixels)>,
    focus: FocusHandle,
    open_link: Option<OpenLink>,
    /// The anchor and the head, which moves.
    selection: Option<(Position, Position)>,
    dragging: bool,
    click_guard: ClickGuard,
    code_states: CodeBlockStates,
    /// The file was deleted: the page is dimmed and its links do nothing.
    deleted: bool,
    /// Incremented whenever `self.page` changes; remote HTTPS fetches are gated
    /// on first `render()` for each generation so Source-only and inactive tabs
    /// never trigger network requests.
    page_generation: u64,
    synced_generation: Option<u64>,
}

impl MarkdownView {
    pub(crate) fn new(
        page: Arc<Page>,
        path: String,
        images: HashMap<String, MarkdownImageEntry>,
        cx: &mut Context<Self>,
    ) -> Self {
        let owner = cx.entity_id();
        cx.on_release(move |this: &mut Self, cx| {
            this.drop_atlas_textures(None, cx);
            RemoteImageCache::unregister_view(owner, cx);
        })
        .detach();
        let list = ListState::new(page.rows.len(), ListAlignment::Top, px(400.));
        let scrollbar = cx.new(|_| Scrollbar::list(list.clone(), owner).fixed_width());
        Self {
            page,
            path,
            images,
            list,
            scrollbar,
            hinted_layout: None,
            focus: cx.focus_handle(),
            open_link: None,
            selection: None,
            dragging: false,
            click_guard: ClickGuard::default(),
            code_states: CodeBlockStates::default(),
            deleted: false,
            page_generation: 0,
            synced_generation: None,
        }
    }

    pub(crate) fn drop_atlas_textures(&mut self, window: Option<&mut Window>, cx: &mut App) {
        let textures: Vec<_> = self
            .images
            .drain()
            .filter_map(|(_, entry)| match entry {
                MarkdownImageEntry::Ready(img) => Some(img.render),
                _ => None,
            })
            .collect();
        if !textures.is_empty() {
            release_render_images(textures, window, cx);
        }
    }

    fn request_remote_images(&mut self, cx: &mut Context<Self>) {
        let urls = self.page.remote_images();
        if urls.is_empty() && !cx.has_global::<RemoteImageCache>() {
            return;
        }
        RemoteImageCache::sync_view_urls(cx.weak_entity(), &urls, cx);
    }

    /// Marks this view to resync its remote URLs on its next `render()`, so an
    /// inactive tab whose cached image was evicted reloads on activation while
    /// cache hits remain free and Source-only views never fetch.
    pub(crate) fn request_remote_resync(&mut self) {
        self.synced_generation = None;
    }

    pub(super) fn on_remote_image_resolved(&mut self, url: &str, cx: &mut Context<Self>) {
        let rows = self.page.rows_with_remote_image(url);
        if rows.is_empty() {
            return;
        }
        for row in rows {
            self.list.remeasure_items(row..row + 1);
        }
        cx.notify();
    }

    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub(crate) fn set_open_link(&mut self, open_link: OpenLink) {
        self.open_link = Some(open_link);
    }

    #[cfg(test)]
    pub(crate) fn images(&self) -> &HashMap<String, MarkdownImageEntry> {
        &self.images
    }

    /// The file read again: if the full rendered page and decoded images are
    /// identical nothing changes; otherwise the new page renders, scroll stays
    /// at the row it was on, and selection clears only when row text changes.
    pub(crate) fn set_page(
        &mut self,
        page: Arc<Page>,
        mut images: HashMap<String, MarkdownImageEntry>,
        cx: &mut Context<Self>,
    ) {
        let same_text = self.page.matches_text(&page);
        if same_text && self.page.same_rendered(&page) && same_images(&self.images, &images) {
            return;
        }
        let old = self.page.rows.len();
        let top = self.list.logical_scroll_top();
        let mut stale_textures = Vec::new();
        for (key, old_entry) in self.images.drain() {
            if let MarkdownImageEntry::Ready(old_img) = old_entry {
                let keep = images.get(&key).is_some_and(|next| {
                    matches!(next, MarkdownImageEntry::Ready(next_img) if next_img.same_content(&old_img))
                });
                if keep {
                    images.insert(key, MarkdownImageEntry::Ready(old_img));
                } else {
                    stale_textures.push(old_img.render);
                }
            }
        }
        if !stale_textures.is_empty() {
            release_render_images(stale_textures, None, cx);
        }
        self.page = page;
        self.images = images;
        self.page_generation = self.page_generation.wrapping_add(1);
        self.synced_generation = None;
        RemoteImageCache::unregister_view(cx.entity_id(), cx);
        self.code_states.prune();
        if !same_text {
            self.selection = None;
        }
        let count = self.page.rows.len();
        self.list.splice(0..old, count);
        self.hinted_layout = None;
        if count > 0 {
            self.list.scroll_to(ListOffset {
                item_ix: top.item_ix.min(count - 1),
                offset_in_item: top.offset_in_item,
            });
        }
        cx.notify();
    }

    /// Gives the rows not yet drawn a height, so the scrollbar covers the whole
    /// page. The list drops it when its width changes and for new rows, but
    /// keeps old hints across a font-size change at the same width unless the
    /// items are spliced first.
    fn hint_row_heights(&mut self, height: Pixels, cx: &mut Context<Self>) {
        let width = self.list.viewport_bounds().size.width;
        let next = (width, height);
        if self.hinted_layout == Some(next) {
            return;
        }
        let height_changed = self
            .hinted_layout
            .is_some_and(|(_, previous)| previous != height);
        self.hinted_layout = Some(next);
        if height_changed {
            let count = self.page.rows.len();
            let top = self.list.logical_scroll_top();
            self.list.splice(0..count, count);
            self.list.clone().with_uniform_item_height(height);
            if count > 0 {
                self.list.scroll_to(top);
            }
        } else {
            self.list.clone().with_uniform_item_height(height);
        }
        cx.notify();
    }

    pub(crate) fn set_deleted(&mut self, deleted: bool, cx: &mut Context<Self>) {
        if self.deleted != deleted {
            self.deleted = deleted;
            cx.notify();
        }
    }

    /// The selected text, rows joined by line breaks; a table row is taken
    /// whole, its cells joined by tabs.
    pub(crate) fn selected_text(&self) -> Option<String> {
        let (anchor, head) = self.selection?;
        self.page.selected_text(anchor, head)
    }

    pub(crate) fn select(&mut self, anchor: Position, head: Position, cx: &mut Context<Self>) {
        self.selection = Some((anchor, head));
        cx.notify();
    }

    fn copy(&mut self, _: &crate::Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    fn select_all(&mut self, _: &crate::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.page.rows.len().checked_sub(1) else {
            return;
        };
        let end = Position {
            row: last,
            offset: self.page.rows[last].text().len(),
        };
        self.select(Position::default(), end, cx);
    }

    pub(super) fn begin_selection(
        &mut self,
        at: Position,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        let anchor = match self.selection {
            Some((anchor, _)) if extend => anchor,
            _ => at,
        };
        self.selection = Some((anchor, at));
        self.dragging = true;
        cx.notify();
    }

    pub(super) fn drag_to(&mut self, at: Position, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if let Some((anchor, head)) = self.selection {
            if head != at {
                self.selection = Some((anchor, at));
                cx.notify();
            }
        }
    }

    fn code_block_row_range(&self, code: &Arc<CodeBlock>) -> Option<Range<usize>> {
        let mut start = None;
        let mut end = 0;
        for (index, row) in self.page.rows.iter().enumerate() {
            let matches = match &row.kind {
                RowKind::CodeHeader { code: candidate }
                | RowKind::Code {
                    code: candidate, ..
                } => Arc::ptr_eq(candidate, code),
                _ => false,
            };
            if matches {
                start.get_or_insert(index);
                end = index + 1;
            } else if start.is_some() {
                break;
            }
        }
        start.map(|start| start..end)
    }

    pub(super) fn set_code_row_hovered(
        &mut self,
        code: &Arc<CodeBlock>,
        row: usize,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if self.code_states.set_row_hovered(code, row, hovered) {
            cx.notify();
        }
    }

    pub(super) fn toggle_code_wrap(&mut self, code: &Arc<CodeBlock>, cx: &mut Context<Self>) {
        self.code_states.toggle_wrap(code);
        if let Some(range) = self.code_block_row_range(code) {
            self.list.remeasure_items(range);
        }
        cx.notify();
    }

    pub(super) fn copy_code_block(&mut self, code: &Arc<CodeBlock>, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(code.copy_text().to_owned()));
        let code_id = CodeBlockId::of(code);
        let generation = self.code_states.begin_copied(code);
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(COPIED_DURATION).await;
            let _ = weak.update(cx, |view, cx| {
                if view.code_states.finish_copied(code_id, generation) {
                    cx.notify();
                }
            });
        });
        self.code_states.set_copied_timer(code_id, generation, task);
        cx.notify();
    }

    pub(super) fn update_code_metrics(
        &mut self,
        code: &Arc<CodeBlock>,
        viewport_width: f32,
        content_width: f32,
        cx: &mut Context<Self>,
    ) {
        let change = self
            .code_states
            .update_metrics(code, viewport_width, content_width);
        if change.overflow_toggled
            && let Some(range) = self.code_block_row_range(code)
        {
            self.list.remeasure_items(range);
        }
        if change.changed {
            cx.notify();
        }
    }

    pub(super) fn scroll_code_x(
        &mut self,
        code: &Arc<CodeBlock>,
        delta_x: f32,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.code_states.scroll_by(code, delta_x) {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(super) fn max_code_scroll_x(&self, code: &Arc<CodeBlock>) -> f32 {
        self.code_states.max_scroll_x(code)
    }

    pub(super) fn begin_code_scrollbar_drag(
        &mut self,
        code: &Arc<CodeBlock>,
        pointer_x: f32,
        track_left: f32,
        track_width: f32,
        min_thumb: f32,
        cx: &mut Context<Self>,
    ) {
        if self.code_states.begin_scrollbar_drag(
            code,
            pointer_x,
            track_left,
            track_width,
            min_thumb,
        ) {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn code_scroll_x(&self, code: &Arc<CodeBlock>) -> f32 {
        self.code_states.scroll_x(code)
    }

    #[cfg(test)]
    pub(crate) fn is_code_unwrapped(&self, code: &Arc<CodeBlock>) -> bool {
        self.code_states.is_unwrapped(code)
    }

    #[cfg(test)]
    pub(crate) fn is_code_copied(&self, code: &Arc<CodeBlock>) -> bool {
        self.code_states.is_copied(code)
    }

    #[cfg(test)]
    pub(crate) fn scroll_top(&self) -> ListOffset {
        self.list.logical_scroll_top()
    }

    #[cfg(test)]
    pub(crate) fn scrollbar_max_offset(&self) -> Pixels {
        self.list.max_offset_for_scrollbar().y
    }

    #[cfg(test)]
    pub(crate) fn is_scrollbar_dragging(&self) -> bool {
        self.list.is_scrollbar_dragging()
    }

    #[cfg(test)]
    pub(crate) fn scroll_to_row(&mut self, row: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        });
    }

    #[cfg(test)]
    pub(crate) fn page(&self) -> &Arc<Page> {
        &self.page
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

fn same_images(
    left: &HashMap<String, MarkdownImageEntry>,
    right: &HashMap<String, MarkdownImageEntry>,
) -> bool {
    left.len() == right.len()
        && left.iter().all(|(key, left_img)| {
            right
                .get(key)
                .is_some_and(|right_img| left_img.same_content(right_img))
        })
}

/// Whether the press ending now was a genuine primary click without drag or
/// displacement, so a link under it may open.
pub(super) fn document_allows_click(view: &gpui::WeakEntity<MarkdownView>, cx: &App) -> bool {
    view.upgrade()
        .is_some_and(|view| view.read(cx).click_guard.allows_click())
}

impl Render for MarkdownView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.synced_generation != Some(self.page_generation) {
            self.synced_generation = Some(self.page_generation);
            self.request_remote_images(cx);
        }
        let look = Rc::new(Look::current(window, cx));
        let page = self.page.clone();
        let path: SharedString = self.path.clone().into();
        let open_link = self.open_link.clone().filter(|_| !self.deleted);
        let selection = self.selection;
        let entity = cx.entity();
        let view = cx.weak_entity();
        let count = page.rows.len();
        let bounds_cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let down_bounds = Rc::clone(&bounds_cell);
        let paint_bounds = Rc::clone(&bounds_cell);
        let move_view = view.clone();
        let exit_view = view.clone();
        let hint_view = view.clone();
        let row_height = look.line_height();
        let tracker = canvas(
            move |bounds, _, _| paint_bounds.set(bounds),
            move |_, _, window, _| {
                let move_view = move_view.clone();
                let exit_view = exit_view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = move_view.update(cx, |view, cx| {
                            view.click_guard
                                .on_mouse_move(event.position, event.pressed_button);
                            if event.pressed_button == Some(MouseButton::Left) {
                                if view
                                    .code_states
                                    .update_scrollbar_drag(f32::from(event.position.x))
                                {
                                    cx.notify();
                                }
                            } else if view.code_states.end_scrollbar_drag() {
                                cx.notify();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = exit_view.update(cx, |view, cx| {
                            view.click_guard.on_mouse_exit();
                            if view.code_states.clear_hover() {
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        div()
            .id("file-markdown")
            .relative()
            .when(cfg!(test), |element| {
                element.debug_selector(|| "FILE_MARKDOWN".into())
            })
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::select_all))
            .capture_any_mouse_down(
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, _| {
                    view.click_guard
                        .on_mouse_down(event.button, event.position, down_bounds.get());
                }),
            )
            .capture_any_mouse_up(cx.listener(|view, event: &gpui::MouseUpEvent, _, cx| {
                view.click_guard.on_mouse_up(event.button, event.position);
                if event.button == MouseButton::Left && view.code_states.end_scrollbar_drag() {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.dragging = false;
                    if view.code_states.end_scrollbar_drag() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.dragging = false;
                    view.click_guard.reset();
                    if view.code_states.end_scrollbar_drag() {
                        cx.notify();
                    }
                }),
            )
            .when(self.deleted, |element| element.opacity(0.5))
            .child(
                gpui::list(self.list.clone(), move |index, _window, cx| {
                    #[cfg(test)]
                    crate::render_counts::count_render("file-markdown-rows", cx);
                    let row = &page.rows[index];
                    let selected = match selection {
                        Some((anchor, head)) => {
                            let (start, end) = (anchor.min(head), anchor.max(head));
                            if (start.row..=end.row).contains(&index) {
                                let text = row.text();
                                selected_range(row, index, start, end, &text)
                            } else {
                                0..0
                            }
                        }
                        None => 0..0,
                    };
                    let top = if index == 0 { 0. } else { row.top };
                    let state = entity.read(cx);
                    let remote_cache = cx.try_global::<RemoteImageCache>();
                    let reduce_motion = crate::platform_ui::reduce_motion(cx);
                    let draw = Draw {
                        surface: Surface::Document {
                            look: &look,
                            images: &state.images,
                            remote_cache,
                            reduce_motion,
                            from: &path,
                            open_link: open_link.clone(),
                            view: view.clone(),
                            code_states: &state.code_states,
                            top,
                        },
                        index,
                        selected,
                    };
                    div()
                        .when(cfg!(test), move |element| {
                            element.debug_selector(move || format!("FILE_MD_ROW {index}"))
                        })
                        .px(px(MARGIN))
                        .when(index == 0, |element| element.pt(px(MARGIN - 4.)))
                        .when(index + 1 == count, |element| element.pb(px(MARGIN * 2.)))
                        .child(draw.row(row))
                        .into_any_element()
                })
                .size_full(),
            )
            .child(tracker)
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        let view = hint_view.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.hint_row_heights(row_height, cx);
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(self.scrollbar.clone())
    }
}
