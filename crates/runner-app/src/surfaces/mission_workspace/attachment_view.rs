use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    img, svg, AnyElement, ClipboardItem, FocusHandle, Image, KeyDownEvent, ObjectFit, RenderImage,
};
use runner_app::ui::{Button, ButtonSize, IconButton};
use runner_core::attachments::{items, Attachment, AttachmentSource};
use runner_core::protocol::files::FileContent;

use super::attachments::{file_chip, thumbnail};
use super::*;
use crate::i18n::{t, text, tf, tn};
use crate::surfaces::files::{
    self,
    image::{
        decode_raster_image, decode_svg_image, detect_raster_magic, format_dimensions_and_size,
        rasterize_svg_to_png, release_render_images, DecodeOutcome, DecodedImage, ImageCanvas,
    },
};
use crate::ui::markdown::{
    decode_local_markdown_image_with_max_side, image_format, CompactImageMode, CompactLocalImages,
    ImageFailureReason, MarkdownImageEntry, MAX_FEED_INLINE_TEXTURE_SIDE,
};

const MAX_FEED_LOCAL_IMAGE_ENTRIES: usize = 64;
const MAX_FEED_LOCAL_IMAGE_PIXEL_BYTES: usize = 32 * 1024 * 1024;

struct CachedLocalEntry {
    state: MarkdownImageEntry,
    pixel_bytes: usize,
    last_used: u64,
}

/// Bounded per-mission LRU cache for lazily loaded local workspace Markdown
/// images in a local Mission Feed or Question card (#1786).
pub(super) struct FeedLocalImages {
    max_entries: usize,
    max_pixel_bytes: usize,
    lru_clock: u64,
    entries: HashMap<String, CachedLocalEntry>,
    total_pixel_bytes: usize,
    in_flight: HashMap<String, Vec<String>>,
    /// Paths drawn via `resolve()` during the current Feed render pass.
    drawn_this_pass: HashSet<String>,
    /// Paths evicted under cache pressure while competing with currently drawn
    /// entries (`path -> pixel_bytes` when evicted). Pruned on each render pass
    /// as soon as the path or its competing cached entries leave the drawn set,
    /// so idle Feeds never thrash while revisiting an evicted image recovers.
    evicted_paths: HashMap<String, usize>,
    /// Virtualized Feed docs that have rendered each live path, pruned on each
    /// render pass so retention stays bounded to active/cached paths.
    path_docs: HashMap<String, Vec<String>>,
    pending_drops: Vec<Arc<RenderImage>>,
    #[cfg(test)]
    pub(super) read_count: usize,
}

impl Default for FeedLocalImages {
    fn default() -> Self {
        Self {
            max_entries: MAX_FEED_LOCAL_IMAGE_ENTRIES,
            max_pixel_bytes: MAX_FEED_LOCAL_IMAGE_PIXEL_BYTES,
            lru_clock: 0,
            entries: HashMap::new(),
            total_pixel_bytes: 0,
            in_flight: HashMap::new(),
            drawn_this_pass: HashSet::new(),
            evicted_paths: HashMap::new(),
            path_docs: HashMap::new(),
            pending_drops: Vec::new(),
            #[cfg(test)]
            read_count: 0,
        }
    }
}

impl FeedLocalImages {
    fn next_clock(&mut self) -> u64 {
        self.lru_clock = self.lru_clock.wrapping_add(1);
        self.lru_clock
    }

    pub(super) fn begin_render_pass(&mut self) {
        let prev_drawn = std::mem::take(&mut self.drawn_this_pass);
        let mut prev_ready_count = 0usize;
        let mut prev_ready_bytes = 0usize;
        for path in &prev_drawn {
            if let Some(entry) = self.entries.get(path) {
                prev_ready_count += 1;
                prev_ready_bytes = prev_ready_bytes.saturating_add(entry.pixel_bytes);
            }
        }
        let max_entries = self.max_entries;
        let max_pixel_bytes = self.max_pixel_bytes;
        self.evicted_paths.retain(|path, needed_bytes| {
            prev_drawn.contains(path)
                && (prev_ready_count >= max_entries
                    || prev_ready_bytes.saturating_add(*needed_bytes) > max_pixel_bytes)
        });
        let entries = &self.entries;
        let in_flight = &self.in_flight;
        let evicted = &self.evicted_paths;
        self.path_docs.retain(|path, _| {
            entries.contains_key(path)
                || in_flight.contains_key(path)
                || evicted.contains_key(path)
                || prev_drawn.contains(path)
        });
    }

    pub(super) fn has_prunable_evictions(&self) -> bool {
        if self.evicted_paths.is_empty() {
            return false;
        }
        let mut ready_count = 0usize;
        let mut ready_bytes = 0usize;
        for path in &self.drawn_this_pass {
            if let Some(entry) = self.entries.get(path) {
                ready_count += 1;
                ready_bytes = ready_bytes.saturating_add(entry.pixel_bytes);
            }
        }
        self.evicted_paths.iter().any(|(path, needed_bytes)| {
            !self.drawn_this_pass.contains(path)
                || (ready_count < self.max_entries
                    && ready_bytes.saturating_add(*needed_bytes) <= self.max_pixel_bytes)
        })
    }

    fn note_doc(&mut self, path: &str, doc_id: &str) {
        let docs = self.path_docs.entry(path.to_owned()).or_default();
        if !docs.iter().any(|existing| existing == doc_id) {
            docs.push(doc_id.to_owned());
        }
    }

    fn insert_and_evict(
        &mut self,
        path: String,
        mut state: MarkdownImageEntry,
    ) -> (Vec<String>, Vec<Arc<RenderImage>>) {
        let mut evicted_paths = Vec::new();
        let mut evicted_textures = Vec::new();
        if let MarkdownImageEntry::Ready(img) = &state
            && img.pixel_bytes > self.max_pixel_bytes
        {
            let oversize = std::mem::replace(
                &mut state,
                MarkdownImageEntry::Failed(ImageFailureReason::TooLarge),
            );
            if let MarkdownImageEntry::Ready(img) = oversize {
                evicted_textures.push(img.render);
            }
        }
        let pixel_bytes = match &state {
            MarkdownImageEntry::Ready(img) => img.pixel_bytes,
            _ => 0,
        };
        self.evicted_paths.remove(&path);
        if let Some(prev) = self.entries.remove(&path) {
            self.total_pixel_bytes = self.total_pixel_bytes.saturating_sub(prev.pixel_bytes);
            if let MarkdownImageEntry::Ready(img) = prev.state {
                evicted_textures.push(img.render);
            }
        }
        let last_used = self.next_clock();
        self.total_pixel_bytes = self.total_pixel_bytes.saturating_add(pixel_bytes);
        self.entries.insert(
            path,
            CachedLocalEntry {
                state,
                pixel_bytes,
                last_used,
            },
        );
        while self.entries.len() > self.max_entries || self.total_pixel_bytes > self.max_pixel_bytes
        {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                self.total_pixel_bytes = self.total_pixel_bytes.saturating_sub(removed.pixel_bytes);
                self.evicted_paths
                    .insert(oldest_key.clone(), removed.pixel_bytes);
                evicted_paths.push(oldest_key);
                if let MarkdownImageEntry::Ready(img) = removed.state {
                    evicted_textures.push(img.render);
                }
            }
        }
        (evicted_paths, evicted_textures)
    }

    pub(super) fn clear_deferring_drops(&mut self) {
        self.in_flight.clear();
        self.drawn_this_pass.clear();
        self.evicted_paths.clear();
        self.path_docs.clear();
        self.total_pixel_bytes = 0;
        for (_, entry) in self.entries.drain() {
            if let MarkdownImageEntry::Ready(img) = entry.state {
                self.pending_drops.push(img.render);
            }
        }
    }

    pub(super) fn drain_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_drops)
    }

    pub(super) fn drain_all_textures(&mut self) -> Vec<Arc<RenderImage>> {
        self.clear_deferring_drops();
        self.drain_pending_drops()
    }

    #[cfg(test)]
    pub(super) fn set_budget(&mut self, max_entries: usize, max_pixel_bytes: usize) {
        self.max_entries = max_entries.max(1);
        self.max_pixel_bytes = max_pixel_bytes.max(1);
    }

    #[cfg(test)]
    pub(super) fn in_flight_is_empty(&self) -> bool {
        self.in_flight.is_empty()
    }

    #[cfg(test)]
    pub(super) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn total_pixel_bytes(&self) -> usize {
        self.total_pixel_bytes
    }

    #[cfg(test)]
    pub(super) fn entry_state(&self, path: &str) -> Option<&MarkdownImageEntry> {
        self.entries.get(path).map(|entry| &entry.state)
    }

    #[cfg(test)]
    pub(super) fn is_evicted(&self, path: &str) -> bool {
        self.evicted_paths.contains_key(path)
    }

    #[cfg(test)]
    pub(super) fn path_docs_len(&self) -> usize {
        self.path_docs.len()
    }
}

#[derive(Default)]
pub(super) struct FeedAttachments {
    expanded: HashSet<String>,
    previews: RefCell<HashMap<PathBuf, Preview>>,
    decode: Arc<futures::lock::Mutex<()>>,
    viewer: Option<Viewer>,
    viewer_seq: u64,
}

#[cfg(test)]
impl FeedAttachments {
    pub(super) fn viewer_canvas_for_test(&self) -> Option<Entity<ImageCanvas>> {
        self.viewer.as_ref().and_then(|v| v.canvas.clone())
    }
}

#[derive(Clone)]
enum Preview {
    Loading,
    Missing,
    Ready(Arc<Image>),
}

enum ViewerSource {
    Attachments {
        root: PathBuf,
        images: Arc<Vec<Attachment>>,
        index: usize,
    },
    WorkspaceImage {
        name: String,
        meta: Option<(u32, u32, u64)>,
        raw_bytes: Option<Arc<Vec<u8>>>,
        reveal_path: Option<PathBuf>,
    },
}

struct Viewer {
    seq: u64,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    header: String,
    source: ViewerSource,
    canvas: Option<Entity<ImageCanvas>>,
    missing: bool,
}

fn image_pixels(path: PathBuf) -> Option<image::DynamicImage> {
    Some(AttachmentSource::new(path, true).inspect().ok()??.pixels)
}

fn reveal(path: PathBuf, cx: &mut App) {
    if !path.is_file() {
        return;
    }
    #[cfg(windows)]
    files::reveal_in_explorer(&path, cx);
    #[cfg(not(windows))]
    cx.background_spawn(async move {
        let _ = files::reveal(path);
    })
    .detach();
}

fn bounds(width: u32, height: u32) -> (f32, f32) {
    let scale = (240.0 / width as f32).min(120.0 / height as f32);
    (
        (width as f32 * scale).max(1.),
        (height as f32 * scale).max(1.),
    )
}

fn decode_workspace_lightbox_image(
    extension_format: Option<gpui::ImageFormat>,
    bytes: &[u8],
    size: u64,
) -> Option<DecodedImage> {
    let outcome = if let Some(raster_fmt) = detect_raster_magic(bytes) {
        decode_raster_image(raster_fmt, bytes, size)
    } else if extension_format == Some(gpui::ImageFormat::Svg) {
        decode_svg_image(bytes, size)
    } else if let Some(ext_fmt) = extension_format {
        decode_raster_image(ext_fmt, bytes, size)
    } else {
        DecodeOutcome::Failed
    };
    match outcome {
        DecodeOutcome::Ready(decoded) => Some(decoded),
        DecodeOutcome::TooManyPixels { .. } | DecodeOutcome::Failed => None,
    }
}

fn contained_workspace_file(cwd: &Path, relative_path: &str) -> Option<PathBuf> {
    let canon_root = cwd.canonicalize().ok()?;
    let candidate = cwd.join(relative_path).canonicalize().ok()?;
    (candidate.starts_with(&canon_root) && candidate.is_file()).then_some(candidate)
}

impl MissionWorkspace {
    pub(super) fn feed_image_mode(&self) -> CompactImageMode {
        if self.presentation.is_remote() || self.client.is_remote() {
            CompactImageMode::RemoteMission
        } else if self
            .mission
            .as_ref()
            .and_then(|mission| mission.cwd.as_deref())
            .is_some_and(|cwd| !cwd.is_empty())
        {
            CompactImageMode::LocalWorkspace
        } else {
            CompactImageMode::NoRoot
        }
    }

    pub(super) fn local_mission_cwd(&self) -> Option<PathBuf> {
        if self.presentation.is_remote() || self.client.is_remote() {
            return None;
        }
        self.mission
            .as_ref()
            .and_then(|mission| mission.cwd.as_deref())
            .filter(|cwd| !cwd.is_empty())
            .map(PathBuf::from)
    }

    pub(super) fn begin_feed_image_render_pass(&self) {
        self.feed_local_images.borrow_mut().begin_render_pass();
    }

    pub(super) fn flush_feed_image_texture_drops(&self, cx: &mut App) {
        let drops = self.feed_local_images.borrow_mut().drain_pending_drops();
        if !drops.is_empty() {
            release_render_images(drops, None, cx);
        }
    }

    pub(super) fn drop_feed_image_textures(&self, cx: &mut App) {
        let drops = self.feed_local_images.borrow_mut().drain_all_textures();
        if !drops.is_empty() {
            release_render_images(drops, None, cx);
        }
    }

    pub(super) fn feed_local_images_context(
        &self,
        doc_id: &str,
        lightbox_header: String,
        cx: &Context<Self>,
    ) -> Option<CompactLocalImages> {
        let cwd = self.local_mission_cwd()?;
        let cache = Rc::clone(&self.feed_local_images);
        let client = self.core(cx).clone();
        let bg_executor = cx.background_executor().clone();
        let fg_executor = cx.foreground_executor().clone();
        let async_cx = cx.to_async();
        let weak = cx.weak_entity();
        let open_weak = weak.clone();
        let generation = self.generation;
        let doc_id = doc_id.to_owned();

        let resolve: Rc<dyn Fn(&str) -> MarkdownImageEntry> = Rc::new(move |rel_path: &str| {
            let mut state = cache.borrow_mut();
            state.drawn_this_pass.insert(rel_path.to_owned());
            state.note_doc(rel_path, &doc_id);
            if state.entries.contains_key(rel_path) {
                let clock = state.next_clock();
                if let Some(entry) = state.entries.get_mut(rel_path) {
                    entry.last_used = clock;
                    return entry.state.clone();
                }
            }
            if state.evicted_paths.contains_key(rel_path) {
                return MarkdownImageEntry::Failed(ImageFailureReason::Failed);
            }
            if let Some(waiters) = state.in_flight.get_mut(rel_path) {
                if !waiters.iter().any(|existing| existing == &doc_id) {
                    waiters.push(doc_id.clone());
                }
                return MarkdownImageEntry::Loading;
            }
            let Some(ext_fmt) = image_format(rel_path) else {
                return MarkdownImageEntry::Failed(ImageFailureReason::Failed);
            };
            state
                .in_flight
                .insert(rel_path.to_owned(), vec![doc_id.clone()]);
            #[cfg(test)]
            {
                state.read_count += 1;
            }
            drop(state);

            let client = client.clone();
            let cwd = cwd.clone();
            let path = rel_path.to_owned();
            let read_path = path.clone();
            let bg_task = bg_executor.spawn(async move {
                match client.files_read(&cwd, &read_path, true, None) {
                    Ok(content) => decode_local_markdown_image_with_max_side(
                        ext_fmt,
                        content,
                        MAX_FEED_INLINE_TEXTURE_SIDE,
                    ),
                    Err(_) => MarkdownImageEntry::Failed(ImageFailureReason::Failed),
                }
            });
            let weak = weak.clone();
            let async_cx = async_cx.clone();
            fg_executor
                .spawn(async move {
                    let result = bg_task.await;
                    async_cx.update(|cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.finish_feed_local_image(generation, path, result, cx);
                        });
                    });
                })
                .detach();
            MarkdownImageEntry::Loading
        });

        let open_lightbox: crate::ui::markdown::CompactLightboxOpener =
            Rc::new(move |rel_path, window, cx| {
                let header = lightbox_header.clone();
                let _ = open_weak.update(cx, |this, cx| {
                    this.open_workspace_markdown_image(rel_path, header, window, cx);
                });
            });

        Some(CompactLocalImages {
            resolve,
            open_lightbox,
        })
    }

    fn finish_feed_local_image(
        &mut self,
        generation: u64,
        path: String,
        result: MarkdownImageEntry,
        cx: &mut Context<Self>,
    ) {
        if self.generation != generation {
            return;
        }
        let (affected_docs, evicted_textures) = {
            let mut cache = self.feed_local_images.borrow_mut();
            let mut docs = cache.in_flight.remove(&path).unwrap_or_default();
            let (evicted_paths, evicted_textures) = cache.insert_and_evict(path, result);
            for evicted_path in evicted_paths {
                if let Some(referencing) = cache.path_docs.get(&evicted_path) {
                    for doc_id in referencing {
                        if !docs.iter().any(|existing| existing == doc_id) {
                            docs.push(doc_id.clone());
                        }
                    }
                }
            }
            (docs, evicted_textures)
        };
        if !evicted_textures.is_empty() {
            release_render_images(evicted_textures, None, cx);
        }
        for doc_id in affected_docs {
            self.remeasure_feed_doc(&doc_id);
        }
        cx.notify();
    }

    pub(super) fn open_workspace_markdown_image(
        &mut self,
        relative_path: String,
        header: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cwd) = self.local_mission_cwd() else {
            return;
        };
        let name = relative_path
            .rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or(&relative_path)
            .to_owned();
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        focus.focus(window, cx);
        self.feed_attachments.viewer_seq = self.feed_attachments.viewer_seq.wrapping_add(1);
        let seq = self.feed_attachments.viewer_seq;
        if let Some(old) = self.feed_attachments.viewer.take()
            && let Some(canvas) = old.canvas
        {
            canvas.update(cx, |canvas, cx| {
                canvas.drop_atlas_textures(Some(window), cx)
            });
        }
        self.feed_attachments.viewer = Some(Viewer {
            seq,
            focus,
            previous,
            header,
            source: ViewerSource::WorkspaceImage {
                name,
                meta: None,
                raw_bytes: None,
                reveal_path: None,
            },
            canvas: None,
            missing: false,
        });
        cx.notify();

        let generation = self.generation;
        let client = self.core(cx).clone();
        let decode = self.feed_attachments.decode.clone();
        let task = cx.background_spawn(async move {
            let _guard = decode.lock().await;
            let ext_fmt = image_format(&relative_path);
            let content = client.files_read(&cwd, &relative_path, true, None).ok()?;
            let (bytes, size) = match content {
                FileContent::Text { bytes, size, .. }
                | FileContent::Binary {
                    bytes: Some(bytes),
                    size,
                    ..
                } => (bytes.0, size),
                _ => return None,
            };
            let decoded = decode_workspace_lightbox_image(ext_fmt, &bytes, size)?;
            let reveal_path = contained_workspace_file(&cwd, &relative_path);
            Some((decoded, Arc::new(bytes), reveal_path))
        });
        cx.spawn(async move |weak, cx| {
            let loaded = task.await;
            let _ = weak.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let Some(viewer) = this.feed_attachments.viewer.as_mut() else {
                    return;
                };
                if viewer.seq != seq {
                    return;
                }
                match loaded {
                    Some((decoded, raw_bytes, reveal_path)) => {
                        let meta = (decoded.width, decoded.height, decoded.size);
                        if let ViewerSource::WorkspaceImage {
                            meta: slot_meta,
                            raw_bytes: slot_bytes,
                            reveal_path: slot_reveal,
                            ..
                        } = &mut viewer.source
                        {
                            *slot_meta = Some(meta);
                            *slot_bytes = Some(raw_bytes);
                            *slot_reveal = reveal_path;
                        }
                        viewer.missing = false;
                        viewer.canvas = Some(cx.new(|cx| ImageCanvas::new_single(decoded, cx)));
                    }
                    None => {
                        viewer.missing = true;
                        viewer.canvas = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn attachment_preview(&self, path: &Path, cx: &mut Context<Self>) -> Preview {
        let mut previews = self.feed_attachments.previews.borrow_mut();
        if let Some(preview) = previews.get(path) {
            return preview.clone();
        }
        let path = path.to_path_buf();
        previews.insert(path.clone(), Preview::Loading);
        let generation = self.generation;
        let decode = self.feed_attachments.decode.clone();
        let task = cx.background_spawn(async move {
            let _guard = decode.lock().await;
            let preview = image_pixels(path.clone())
                .and_then(|image| thumbnail(&image))
                .map_or(Preview::Missing, Preview::Ready);
            (path, preview)
        });
        cx.spawn(async move |weak, cx| {
            let (path, preview) = task.await;
            let _ = weak.update(cx, |this, cx| {
                if this.generation == generation {
                    this.feed_attachments
                        .previews
                        .borrow_mut()
                        .insert(path, preview);
                    cx.notify();
                }
            });
        })
        .detach();
        Preview::Loading
    }

    pub(super) fn render_feed_attachments(
        &self,
        event: &Event,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if event.kind != EventKind::Message {
            return None;
        }
        if self.client.is_remote() {
            let count = event.payload["attachment_count"].as_u64()?;
            return (count > 0).then(|| {
                let icon = svg()
                    .path("paperclip.svg")
                    .size(px(14.))
                    .text_color(theme::muted());
                #[cfg(test)]
                let icon = crate::theme_snapshot::record_text("MISSION_HOST_PAPERCLIP", icon);
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(theme::muted())
                    .text_size(theme::text_meta())
                    .child(icon)
                    .child(tn("mission.host_attachments", count as usize))
                    .into_any_element()
            });
        }
        let all: Vec<_> = items(&event.payload).collect();
        if all.is_empty() {
            return None;
        }
        let mission = self.mission.as_ref()?;
        let root = runner_core::event_log::mission_dir(
            &self.app_store.read(cx).app_data_dir,
            mission.crew_id.as_deref(),
            &mission.id,
        );
        let images = Arc::new(
            all.iter()
                .filter(|a| matches!(a, Attachment::Image { .. }))
                .cloned()
                .collect::<Vec<_>>(),
        );
        let collapsed = all.len() > 4 && !self.feed_attachments.expanded.contains(&event.id);
        let mut strip = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap(px(8.))
            .max_w_full();
        let mut image_index = 0;
        for (index, item) in all
            .iter()
            .enumerate()
            .take(if collapsed { 3 } else { all.len() })
        {
            let path = item.path(&root).filter(|p| p.is_file());
            let name = item.name().to_string();
            let tile = div()
                .id(SharedString::from(format!(
                    "mission-item-{}-{index}",
                    event.id
                )))
                .max_w_full()
                .flex_none()
                .rounded_md()
                .overflow_hidden()
                .bg(theme::raised());
            let tile = match item {
                Attachment::File { .. } => {
                    let label = if path.is_some() {
                        text("mission.local_file")
                    } else {
                        text("mission.file_missing")
                    };
                    let info = item
                        .path(&root)
                        .map_or_else(|| name.clone(), |p| format!("{name}\n{}", p.display()));
                    tile.child(file_chip(&name, label, path.is_none()))
                        .tooltip(move |_, cx| {
                            runner_app::ui::tooltip::tooltip_view(info.clone(), cx)
                        })
                        .when_some(path, |tile, path| {
                            tile.cursor_pointer()
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    reveal(path.clone(), cx);
                                    cx.notify();
                                }))
                        })
                }
                Attachment::Image { width, height, .. } => {
                    let current = image_index;
                    image_index += 1;
                    let preview = path
                        .as_ref()
                        .map_or(Preview::Missing, |p| self.attachment_preview(p, cx));
                    let (w, h) = bounds(*width, *height);
                    match preview {
                        Preview::Missing => tile
                            .child(file_chip(&name, text("mission.image_missing"), true))
                            .tooltip(move |_, cx| {
                                runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                            }),
                        Preview::Loading => tile.w(px(w)).h(px(h)),
                        Preview::Ready(image) => {
                            let images = images.clone();
                            let root = root.clone();
                            let author = match event.from.as_str() {
                                "human" => text("word.you").to_owned(),
                                "runner" => text("word.system").to_owned(),
                                handle => format!("@{handle}"),
                            };
                            let header = format!("{author} · {}", format_event_time(event));
                            tile.w(px(w))
                                .h(px(h))
                                .cursor_pointer()
                                .tooltip(move |_, cx| {
                                    runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                                })
                                .child(img(image).size_full().object_fit(ObjectFit::Contain))
                                .debug_selector(move || format!("MISSION_ATTACHMENT_IMAGE {index}"))
                                // Keep the Feed's mouse-down focus handler from replacing the return target.
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let focus = cx.focus_handle();
                                    let previous = window.focused(cx);
                                    this.feed_attachments.viewer_seq =
                                        this.feed_attachments.viewer_seq.wrapping_add(1);
                                    let seq = this.feed_attachments.viewer_seq;
                                    this.feed_attachments.viewer = Some(Viewer {
                                        seq,
                                        focus,
                                        previous,
                                        header: header.clone(),
                                        source: ViewerSource::Attachments {
                                            root: root.clone(),
                                            images: images.clone(),
                                            index: current,
                                        },
                                        canvas: None,
                                        missing: false,
                                    });
                                    this.view_image(current, window, cx);
                                }))
                        }
                    }
                }
            };
            strip = strip.child(tile);
        }
        if collapsed {
            let id = event.id.clone();
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("mission-expand-{id}")))
                    .debug_selector(|| "MISSION_ATTACHMENT_MORE".into())
                    .cursor_pointer()
                    .w(px(84.))
                    .h(px(64.))
                    .rounded_md()
                    .bg(theme::raised())
                    .text_color(theme::accent())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(format!("+{}", all.len() - 3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.feed_attachments.expanded.insert(id.clone());
                        this.remeasure_feed_doc(&id);
                        cx.notify();
                    })),
            );
        }
        Some(strip.into_any_element())
    }

    fn view_image(&mut self, next_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.feed_attachments.viewer.as_mut() else {
            return;
        };
        let ViewerSource::Attachments {
            root,
            images,
            index,
        } = &mut viewer.source
        else {
            return;
        };
        viewer.focus.focus(window, cx);
        *index = next_index;
        if let Some(old_canvas) = viewer.canvas.take() {
            old_canvas.update(cx, |canvas, cx| {
                canvas.drop_atlas_textures(Some(window), cx)
            });
        }
        viewer.missing = false;
        let seq = viewer.seq;
        let images = images.clone();
        let current = images.clone();
        let root = root.clone();
        cx.notify();
        let decode = self.feed_attachments.decode.clone();
        let task = cx.background_spawn(async move {
            let _guard = decode.lock().await;
            let item = &images[next_index];
            let Attachment::Image { bytes, .. } = item else {
                return None;
            };
            let pixels = image_pixels(item.path(&root)?)?;
            Some(DecodedImage::from_pixels(pixels.into_rgba8(), *bytes))
        });
        cx.spawn(async move |weak, cx| {
            let decoded = task.await;
            let _ = weak.update(cx, |this, cx| {
                let Some(viewer) = this.feed_attachments.viewer.as_mut() else {
                    return;
                };
                if viewer.seq != seq {
                    return;
                }
                if let ViewerSource::Attachments { images, index, .. } = &viewer.source
                    && *index == next_index
                    && Arc::ptr_eq(images, &current)
                {
                    viewer.missing = decoded.is_none();
                    viewer.canvas =
                        decoded.map(|image| cx.new(|cx| ImageCanvas::new_single(image, cx)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(viewer) = self.feed_attachments.viewer.take() {
            if let Some(canvas) = viewer.canvas {
                canvas.update(cx, |canvas, cx| {
                    canvas.drop_atlas_textures(Some(window), cx)
                });
            }
            viewer
                .previous
                .as_ref()
                .unwrap_or(&self.root_focus)
                .focus(window, cx);
            cx.notify();
        }
    }

    fn viewer_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = &self.feed_attachments.viewer else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.close_viewer(window, cx),
            "left" => {
                if let ViewerSource::Attachments { index, .. } = &viewer.source
                    && *index > 0
                {
                    self.view_image(*index - 1, window, cx);
                }
            }
            "right" => {
                if let ViewerSource::Attachments { index, images, .. } = &viewer.source
                    && *index + 1 < images.len()
                {
                    self.view_image(*index + 1, window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_attachment_viewer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let viewer = self.feed_attachments.viewer.as_ref()?;
        let (title_text, position_text, reveal_path, copy_action, viewer_index, strip) =
            match &viewer.source {
                ViewerSource::Attachments {
                    root,
                    images,
                    index,
                } => {
                    let item = &images[*index];
                    let Attachment::Image {
                        name,
                        width,
                        height,
                        bytes,
                        ..
                    } = item
                    else {
                        return None;
                    };
                    let path = item.path(root).filter(|p| p.is_file());
                    let title = format!(
                        "{} · {} · {}",
                        viewer.header,
                        name,
                        format_dimensions_and_size(*width, *height, *bytes)
                    );
                    let position = Some(tf(
                        "mission.image_position",
                        &[
                            ("index", (*index + 1).to_string()),
                            ("total", images.len().to_string()),
                        ],
                    ));
                    let copy_path = path.clone();
                    type CopyCallback = Rc<dyn Fn(&mut App)>;
                    let copy_cb: Option<CopyCallback> = (path.is_some() && viewer.canvas.is_some())
                        .then(|| {
                            Rc::new(move |cx: &mut App| {
                                let Some(path) = copy_path.clone() else {
                                    return;
                                };
                                let task = cx.background_spawn(async move {
                                    let mut bytes = Cursor::new(Vec::new());
                                    image_pixels(path)?
                                        .write_to(&mut bytes, image::ImageFormat::Png)
                                        .ok()?;
                                    Some(Image::from_bytes(
                                        gpui::ImageFormat::Png,
                                        bytes.into_inner(),
                                    ))
                                });
                                cx.spawn(async move |cx| {
                                    if let Some(image) = task.await {
                                        cx.update(|cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_image(&image))
                                        });
                                    }
                                })
                                .detach();
                            }) as CopyCallback
                        });
                    let strip = Some(
                        div()
                            .id("mission-image-filmstrip")
                            .flex()
                            .justify_center()
                            .gap_2()
                            .py_2()
                            .overflow_x_scroll()
                            .children(images.iter().enumerate().map(|(i, image)| {
                                let preview = image
                                    .path(root)
                                    .filter(|p| p.is_file())
                                    .map(|path| self.attachment_preview(&path, cx));
                                div()
                                    .id(("mission-image-frame", i))
                                    .debug_selector(move || format!("MISSION_IMAGE_FRAME {i}"))
                                    .flex_none()
                                    .w(px(78.))
                                    .h(px(52.))
                                    .rounded_md()
                                    .border_2()
                                    .border_color(if i == *index {
                                        theme::accent()
                                    } else {
                                        theme::border()
                                    })
                                    .overflow_hidden()
                                    .child(match preview {
                                        Some(Preview::Ready(image)) => img(image)
                                            .size_full()
                                            .object_fit(ObjectFit::Contain)
                                            .into_any_element(),
                                        _ => div()
                                            .text_size(theme::text_caption())
                                            .child(image.name().to_owned())
                                            .into_any_element(),
                                    })
                                    .when(i != *index, |frame| {
                                        frame.cursor_pointer().on_click(cx.listener(
                                            move |this, _, window, cx| {
                                                this.view_image(i, window, cx)
                                            },
                                        ))
                                    })
                            }))
                            .into_any_element(),
                    );
                    (title, position, path, copy_cb, *index, strip)
                }
                ViewerSource::WorkspaceImage {
                    name,
                    meta,
                    raw_bytes,
                    reveal_path,
                } => {
                    let title = match meta {
                        Some((w, h, bytes)) => format!(
                            "{} · {} · {}",
                            viewer.header,
                            name,
                            format_dimensions_and_size(*w, *h, *bytes)
                        ),
                        None => format!("{} · {}", viewer.header, name),
                    };
                    let copy_bytes = raw_bytes.clone();
                    type CopyCallback = Rc<dyn Fn(&mut App)>;
                    let copy_cb: Option<CopyCallback> =
                        (raw_bytes.is_some() && viewer.canvas.is_some()).then(|| {
                            Rc::new(move |cx: &mut App| {
                                let Some(raw) = copy_bytes.clone() else {
                                    return;
                                };
                                let task = cx.background_spawn(async move {
                                    let png_bytes = if detect_raster_magic(&raw).is_some() {
                                        let decoded = image::load_from_memory(&raw).ok()?;
                                        let mut buf = Cursor::new(Vec::new());
                                        decoded.write_to(&mut buf, image::ImageFormat::Png).ok()?;
                                        buf.into_inner()
                                    } else {
                                        rasterize_svg_to_png(&raw, 2.0)?
                                    };
                                    Some(Image::from_bytes(gpui::ImageFormat::Png, png_bytes))
                                });
                                cx.spawn(async move |cx| {
                                    if let Some(image) = task.await {
                                        cx.update(|cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_image(&image))
                                        });
                                    }
                                })
                                .detach();
                            }) as CopyCallback
                        });
                    (title, None, reveal_path.clone(), copy_cb, 0, None)
                }
            };

        let reveal_available = reveal_path.is_some() && viewer.canvas.is_some();
        let copy_available = copy_action.is_some();
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme::border())
            .text_size(theme::text_meta())
            .text_color(theme::muted())
            .child(div().flex_1().min_w(px(0.)).truncate().child(title_text))
            .children(position_text);
        if let Some(canvas) = viewer.canvas.clone() {
            let fit = canvas.clone();
            actions = actions
                .child(
                    Button::new("mission-image-fit", t("mission.image_fit"))
                        .size(ButtonSize::Sm)
                        .on_press(move |_, cx| fit.update(cx, |image, cx| image.reset_fit(cx))),
                )
                .child(
                    Button::new("mission-image-actual", "100%")
                        .size(ButtonSize::Sm)
                        .on_press(move |_, cx| {
                            canvas.update(cx, |image, cx| image.actual_size(cx))
                        }),
                );
        }
        actions = actions
            .child(
                Button::new("mission-image-copy", t("mission.copy_image"))
                    .size(ButtonSize::Sm)
                    .disabled(!copy_available)
                    .on_press(move |_, cx| {
                        if let Some(copy) = &copy_action {
                            copy(cx);
                        }
                    }),
            )
            .child(
                Button::new("mission-image-reveal", files::reveal_label())
                    .size(ButtonSize::Sm)
                    .disabled(!reveal_available)
                    .on_press(move |_, cx| {
                        if let Some(path) = &reveal_path {
                            reveal(path.clone(), cx);
                        }
                    }),
            )
            .child(
                IconButton::new("mission-image-close", "close.svg")
                    .aria_label(t("ui.close"))
                    .tooltip(t("ui.close"))
                    .on_press({
                        let root = cx.entity();
                        move |window, cx| root.update(cx, |this, cx| this.close_viewer(window, cx))
                    }),
            );
        Some(
            div()
                .id("mission-attachment-viewer")
                .debug_selector(move || format!("MISSION_ATTACHMENT_VIEWER {viewer_index}"))
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::panel())
                .track_focus(&viewer.focus)
                .on_key_down(cx.listener(Self::viewer_key))
                .flex()
                .flex_col()
                .child(actions)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(px(0.))
                        .items_center()
                        .justify_center()
                        .children(viewer.canvas.clone())
                        .children(viewer.canvas.is_none().then(|| {
                            text(if viewer.missing {
                                "mission.image_missing"
                            } else {
                                "ui.loading"
                            })
                        })),
                )
                .children(strip)
                .into_any_element(),
        )
    }
}
