use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    img, svg, AnyElement, ClipboardItem, FocusHandle, Image, KeyDownEvent, ObjectFit, RenderImage,
};
use runner_app::ui::{Button, ButtonSize, IconButton, IconButtonSize};
use runner_core::attachments::{items, Attachment, AttachmentSource};
use runner_core::companion::{FeedAttachment, FeedAttachmentKind};
use runner_core::protocol::files::FileContent;
use runner_core::remote::{RemoteAttachmentDownloadProgress, RemoteAttachmentVariant};

use super::attachments::{file_chip, remote_file_chip, thumbnail};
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

const MAX_CONCURRENT_THUMBNAIL_FETCHES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct RemoteAttachmentKey {
    pub computer: String,
    pub mission: String,
    pub event_id: String,
    pub index: u32,
}

#[derive(Clone)]
enum RemotePreview {
    Queued,
    Loading { op_id: String },
    Ready { image: Arc<Image>, path: PathBuf },
    Failed(String),
    Missing,
}

#[derive(Clone, Debug)]
struct RemoteDownload {
    op_id: String,
    received_bytes: u64,
    total_bytes: u64,
    cancelled: bool,
}

#[derive(Default)]
pub(super) struct FeedAttachments {
    expanded: HashSet<String>,
    previews: RefCell<HashMap<PathBuf, Preview>>,
    remote_thumbnails: RefCell<HashMap<RemoteAttachmentKey, RemotePreview>>,
    visible_remote_thumbnails: RefCell<HashSet<RemoteAttachmentKey>>,
    remote_missing_files: HashSet<RemoteAttachmentKey>,
    remote_downloads: HashMap<RemoteAttachmentKey, RemoteDownload>,
    decode: Arc<futures::lock::Mutex<()>>,
    viewer: Option<Viewer>,
    viewer_seq: u64,
    #[cfg(test)]
    viewer_original_callbacks: std::sync::atomic::AtomicU64,
}

#[cfg(test)]
impl FeedAttachments {
    pub(super) fn viewer_canvas_for_test(&self) -> Option<Entity<ImageCanvas>> {
        self.viewer.as_ref().and_then(|v| v.canvas.clone())
    }

    pub(super) fn viewer_original_callbacks_for_test(&self) -> u64 {
        self.viewer_original_callbacks
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(super) fn remote_download_progress_for_test(
        &self,
        key: &RemoteAttachmentKey,
    ) -> Option<(u64, u64)> {
        self.remote_downloads
            .get(key)
            .map(|dl| (dl.received_bytes, dl.total_bytes))
    }

    pub(super) fn remote_thumbnail_present_for_test(&self, key: &RemoteAttachmentKey) -> bool {
        self.remote_thumbnails.borrow().contains_key(key)
    }

    pub(super) fn viewer_original_path_for_test(&self) -> Option<PathBuf> {
        match self.viewer.as_ref().map(|v| &v.source) {
            Some(ViewerSource::RemoteAttachments { original_path, .. }) => original_path.clone(),
            _ => None,
        }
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
    RemoteAttachments {
        computer: String,
        mission: String,
        event_id: String,
        images: Arc<Vec<FeedAttachment>>,
        index: usize,
        original_path: Option<PathBuf>,
        loading_original: bool,
        original_error: Option<String>,
        original_op_id: Option<String>,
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

fn load_gpui_image(path: &Path) -> Option<Arc<Image>> {
    let bytes = std::fs::read(path).ok()?;
    let fmt = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Png => gpui::ImageFormat::Png,
        image::ImageFormat::Jpeg => gpui::ImageFormat::Jpeg,
        image::ImageFormat::Gif => gpui::ImageFormat::Gif,
        image::ImageFormat::WebP => gpui::ImageFormat::Webp,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(fmt, bytes)))
}

fn default_save_directory() -> PathBuf {
    if let Some(home) = runner_core::app_paths::home_dir() {
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return downloads;
        }
        return home;
    }
    PathBuf::from(".")
}

fn sanitize_save_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '\0') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn copy_cached_file_atomically(src: &Path, dest: &Path) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| "Save destination has no parent directory.".to_owned())?;
    let mut reader =
        std::fs::File::open(src).map_err(|err| format!("Could not read cached image: {err}"))?;
    let mut part = tempfile::Builder::new()
        .prefix(".runner-save-")
        .suffix(".part")
        .tempfile_in(parent)
        .map_err(|err| format!("Could not create save destination: {err}"))?;
    std::io::copy(&mut reader, &mut part)
        .map_err(|err| format!("Could not write saved file: {err}"))?;
    part.as_file()
        .sync_all()
        .map_err(|err| format!("Could not sync saved file: {err}"))?;
    part.persist(dest)
        .map_err(|err| format!("Could not save file: {}", err.error))?;
    Ok(())
}

fn is_confirmed_missing_error(error: &str) -> bool {
    error == "Attachment file is missing on the host." || error == "Attachment not found."
}

pub(super) fn localize_remote_attachment_error(error: &str) -> String {
    match error {
        "File exceeds the 10 MiB remote transfer limit."
        | "Attachment exceeds the 10 MiB remote transfer limit." => {
            text("mission.attachment_too_large").to_owned()
        }
        "Attachment file is missing on the host." | "Attachment not found." => {
            text("mission.attachment_missing_host").to_owned()
        }
        "Remote computer is disconnected." | "Remote connection dropped during download." => {
            text("mission.attachment_disconnected").to_owned()
        }
        "Attachment download timed out." => text("mission.attachment_timed_out").to_owned(),
        "Could not decode thumbnail image." | "The host could not decode the image thumbnail." => {
            text("mission.attachment_decode_failed").to_owned()
        }
        _ => text("mission.attachment_transfer_failed").to_owned(),
    }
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

pub(super) async fn spawn_blocking_rpc<T: Send + 'static>(
    name: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .ok()?;
    rx.await.ok()
}

pub(super) fn spawn_detached_rpc(name: &'static str, work: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(work);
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

    pub(super) fn cancel_remote_attachment_work(&mut self, _cx: &App) {
        let mut op_ids = Vec::new();
        for (_, preview) in self.feed_attachments.remote_thumbnails.borrow_mut().drain() {
            if let RemotePreview::Loading { op_id } = preview {
                op_ids.push(op_id);
            }
        }
        self.feed_attachments
            .visible_remote_thumbnails
            .borrow_mut()
            .clear();
        self.feed_attachments.remote_missing_files.clear();
        for (_, download) in self.feed_attachments.remote_downloads.drain() {
            op_ids.push(download.op_id);
        }
        if let Some(Viewer {
            source: ViewerSource::RemoteAttachments { original_op_id, .. },
            ..
        }) = self.feed_attachments.viewer.as_mut()
        {
            if let Some(op_id) = original_op_id.take() {
                op_ids.push(op_id);
            }
        }
        if !op_ids.is_empty() {
            let client = self.client.clone();
            spawn_detached_rpc("remote-att-cancel-rpc", move || {
                for op_id in op_ids {
                    let _ = client.cancel_remote_attachment(op_id);
                }
            });
        }
    }

    pub(super) fn clear_visible_remote_thumbnails(&self) {
        self.feed_attachments
            .visible_remote_thumbnails
            .borrow_mut()
            .clear();
    }

    pub(super) fn has_pending_remote_thumbnails(&self) -> bool {
        self.feed_attachments
            .remote_thumbnails
            .borrow()
            .values()
            .any(|preview| {
                matches!(
                    preview,
                    RemotePreview::Queued | RemotePreview::Loading { .. }
                )
            })
    }

    pub(super) fn reset_pending_remote_thumbnails(&mut self) {
        let mut op_ids = Vec::new();
        self.feed_attachments
            .remote_thumbnails
            .borrow_mut()
            .retain(|_, preview| match preview {
                RemotePreview::Loading { op_id } => {
                    op_ids.push(op_id.clone());
                    false
                }
                RemotePreview::Queued => false,
                RemotePreview::Ready { .. } | RemotePreview::Failed(_) | RemotePreview::Missing => {
                    true
                }
            });
        if let Some(Viewer {
            source:
                ViewerSource::RemoteAttachments {
                    loading_original,
                    original_error,
                    original_op_id,
                    ..
                },
            ..
        }) = self.feed_attachments.viewer.as_mut()
        {
            if let Some(op_id) = original_op_id.take() {
                op_ids.push(op_id);
                *original_error = Some(text("mission.attachment_disconnected").to_owned());
            }
            *loading_original = false;
        }
        if !op_ids.is_empty() {
            let client = self.client.clone();
            spawn_detached_rpc("remote-thumb-reset-rpc", move || {
                for op_id in op_ids {
                    let _ = client.cancel_remote_attachment(op_id);
                }
            });
        }
    }

    pub(super) fn prune_missing_remote_thumbnails(&mut self, events: &[Event]) {
        let Some(computer) = self.client.target.computer_id().map(str::to_owned) else {
            return;
        };
        let Some(mission) = self.mission_id.clone() else {
            return;
        };
        let mut thumbs = self.feed_attachments.remote_thumbnails.borrow_mut();
        for event in events {
            let Some(items) = event
                .payload
                .get("remote_attachments")
                .and_then(|val| serde_json::from_value::<Vec<FeedAttachment>>(val.clone()).ok())
            else {
                continue;
            };
            for item in items {
                let key = RemoteAttachmentKey {
                    computer: computer.clone(),
                    mission: mission.clone(),
                    event_id: event.id.clone(),
                    index: item.index,
                };
                if item.missing {
                    thumbs.remove(&key);
                    self.feed_attachments.remote_missing_files.insert(key);
                } else {
                    self.feed_attachments.remote_missing_files.remove(&key);
                }
            }
        }
    }

    pub(super) fn reconcile_visible_remote_thumbnails(&mut self, cx: &mut Context<Self>) {
        let visible = self
            .feed_attachments
            .visible_remote_thumbnails
            .borrow()
            .clone();
        let mut cancel_ops = Vec::new();
        let mut to_start = Vec::new();
        {
            let mut thumbs = self.feed_attachments.remote_thumbnails.borrow_mut();
            thumbs.retain(|key, preview| {
                if visible.contains(key) {
                    return true;
                }
                match preview {
                    RemotePreview::Loading { op_id } => {
                        cancel_ops.push(op_id.clone());
                        false
                    }
                    RemotePreview::Queued => false,
                    RemotePreview::Ready { .. }
                    | RemotePreview::Failed(_)
                    | RemotePreview::Missing => true,
                }
            });
            let active = thumbs
                .values()
                .filter(|preview| matches!(preview, RemotePreview::Loading { .. }))
                .count();
            let slots = MAX_CONCURRENT_THUMBNAIL_FETCHES.saturating_sub(active);
            if slots > 0 {
                let mut queued_keys: Vec<RemoteAttachmentKey> = thumbs
                    .iter()
                    .filter(|(key, preview)| {
                        visible.contains(*key) && matches!(preview, RemotePreview::Queued)
                    })
                    .map(|(key, _)| key.clone())
                    .collect();
                queued_keys.sort_by(|a, b| {
                    a.event_id
                        .cmp(&b.event_id)
                        .then_with(|| a.index.cmp(&b.index))
                });
                for key in queued_keys.into_iter().take(slots) {
                    let op_id = ulid::Ulid::new().to_string();
                    thumbs.insert(
                        key.clone(),
                        RemotePreview::Loading {
                            op_id: op_id.clone(),
                        },
                    );
                    to_start.push((key, op_id));
                }
            }
        }
        if !cancel_ops.is_empty() {
            let client = self.client.clone();
            spawn_detached_rpc("remote-thumb-prune-rpc", move || {
                for op_id in cancel_ops {
                    let _ = client.cancel_remote_attachment(op_id);
                }
            });
        }
        for (key, op_id) in to_start {
            self.start_remote_thumbnail_fetch(key, op_id, cx);
        }
    }

    fn start_remote_thumbnail_fetch(
        &self,
        key: RemoteAttachmentKey,
        op_id: String,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let client = self.client.clone();
        let decode = self.feed_attachments.decode.clone();
        let mission = key.mission.clone();
        let event_id = key.event_id.clone();
        let index = key.index;
        let match_op_id = op_id.clone();
        cx.spawn(async move |weak, cx| {
            let fetched = spawn_blocking_rpc("remote-thumb-fetch-rpc", move || {
                client
                    .fetch_remote_attachment(
                        mission,
                        event_id,
                        index,
                        RemoteAttachmentVariant::Thumbnail,
                        op_id,
                    )
                    .map_err(|err| err.to_string())
            })
            .await
            .unwrap_or_else(|| Err("Attachment fetch worker exited.".to_owned()));
            let outcome = match fetched {
                Ok(file) => {
                    cx.background_spawn(async move {
                        let _guard = decode.lock().await;
                        let image = load_gpui_image(&file.path)
                            .ok_or_else(|| "Could not decode thumbnail image.".to_owned())?;
                        Ok::<_, String>((image, file.path))
                    })
                    .await
                }
                Err(err) => Err(err),
            };
            let _ = weak.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let mut thumbs = this.feed_attachments.remote_thumbnails.borrow_mut();
                let matches_current = matches!(
                    thumbs.get(&key),
                    Some(RemotePreview::Loading { op_id }) if op_id == &match_op_id
                );
                if !matches_current {
                    return;
                }
                let next = match outcome {
                    Ok((image, path)) => RemotePreview::Ready { image, path },
                    Err(err) if is_confirmed_missing_error(&err) => RemotePreview::Missing,
                    Err(err) => RemotePreview::Failed(localize_remote_attachment_error(&err)),
                };
                thumbs.insert(key, next);
                drop(thumbs);
                this.reconcile_visible_remote_thumbnails(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply_remote_download_progress(
        &mut self,
        progress: RemoteAttachmentDownloadProgress,
        cx: &mut Context<Self>,
    ) {
        let key = RemoteAttachmentKey {
            computer: progress.computer,
            mission: progress.mission,
            event_id: progress.event_id,
            index: progress.index,
        };
        if let Some(download) = self.feed_attachments.remote_downloads.get_mut(&key) {
            if download.op_id == progress.op_id {
                download.received_bytes = progress.received_bytes;
                download.total_bytes = progress.total_bytes;
                cx.notify();
            }
        }
    }

    fn remote_thumbnail_preview(
        &self,
        key: RemoteAttachmentKey,
        _cx: &mut Context<Self>,
    ) -> RemotePreview {
        self.feed_attachments
            .visible_remote_thumbnails
            .borrow_mut()
            .insert(key.clone());
        let mut thumbs = self.feed_attachments.remote_thumbnails.borrow_mut();
        if let Some(preview) = thumbs.get(&key) {
            return preview.clone();
        }
        thumbs.insert(key, RemotePreview::Queued);
        RemotePreview::Queued
    }

    fn cancel_remote_download(&mut self, key: RemoteAttachmentKey, cx: &mut Context<Self>) {
        if let Some(download) = self.feed_attachments.remote_downloads.get_mut(&key) {
            download.cancelled = true;
            let op_id = download.op_id.clone();
            let client = self.client.clone();
            spawn_detached_rpc("remote-dl-cancel-rpc", move || {
                let _ = client.cancel_remote_attachment(op_id);
            });
            cx.notify();
        }
    }

    fn prompt_and_save_remote_attachment(
        &mut self,
        key: RemoteAttachmentKey,
        name: String,
        known_bytes: u64,
        cached_original: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feed_attachments.remote_downloads.contains_key(&key) {
            return;
        }
        let suggested = sanitize_save_filename(&name);
        let dir = default_save_directory();
        let prompt = cx.prompt_for_new_path(&dir, Some(&suggested));
        let generation = self.generation;
        let client = self.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let dest_path = match prompt.await {
                Ok(Ok(Some(path))) => path,
                _ => return,
            };
            let display_name = dest_path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| suggested.clone());

            if let Some(cached) = cached_original.filter(|path| path.is_file()) {
                let save_dest = dest_path.clone();
                let copy_result = cx
                    .background_spawn(
                        async move { copy_cached_file_atomically(&cached, &save_dest) },
                    )
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    this.notify_remote_save_result(display_name, dest_path, copy_result, false, cx);
                });
                return;
            }

            let op_id = ulid::Ulid::new().to_string();
            let registered = weak
                .update(cx, |this, cx| {
                    if this.generation != generation || !client.valid() {
                        return false;
                    }
                    this.feed_attachments.remote_downloads.insert(
                        key.clone(),
                        RemoteDownload {
                            op_id: op_id.clone(),
                            received_bytes: 0,
                            total_bytes: known_bytes,
                            cancelled: false,
                        },
                    );
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !registered {
                return;
            }

            let save_client = client.clone();
            let mission = key.mission.clone();
            let event_id = key.event_id.clone();
            let index = key.index;
            let save_dest = dest_path.clone();
            let match_op_id = op_id.clone();
            let save_result = spawn_blocking_rpc("remote-att-save-rpc", move || {
                save_client
                    .save_remote_attachment(mission, event_id, index, save_dest, op_id)
                    .map(|_| ())
                    .map_err(|err| err.to_string())
            })
            .await
            .unwrap_or_else(|| Err("Attachment save worker exited.".to_owned()));

            let _ = weak.update(cx, |this, cx| {
                let was_cancelled = if this
                    .feed_attachments
                    .remote_downloads
                    .get(&key)
                    .is_some_and(|dl| dl.op_id == match_op_id)
                {
                    this.feed_attachments
                        .remote_downloads
                        .remove(&key)
                        .is_some_and(|dl| dl.cancelled)
                } else {
                    true
                };
                if let Err(err) = &save_result {
                    if is_confirmed_missing_error(err) {
                        this.feed_attachments
                            .remote_missing_files
                            .insert(key.clone());
                    }
                }
                this.notify_remote_save_result(
                    display_name,
                    dest_path,
                    save_result,
                    was_cancelled,
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
    }

    fn notify_remote_save_result(
        &self,
        filename: String,
        dest_path: PathBuf,
        result: Result<(), String>,
        was_cancelled: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        match result {
            Ok(()) => {
                shell.update(cx, |root, cx| {
                    root.show_saved_file_toast(
                        crate::i18n::messagef(
                            "mission.saved_attachment",
                            &[("filename", filename)],
                        ),
                        dest_path,
                        cx,
                    );
                });
            }
            Err(error) => {
                if was_cancelled || error.to_ascii_lowercase().contains("cancelled") {
                    return;
                }
                let localized = localize_remote_attachment_error(&error);
                shell.update(cx, |root, cx| {
                    root.show_toast(
                        crate::i18n::messagef(
                            "mission.save_failed",
                            &[("filename", filename), ("error", localized)],
                        ),
                        crate::toast::ToastTone::Error,
                        cx,
                    );
                });
            }
        }
    }

    fn render_remote_feed_attachments(
        &self,
        event: &Event,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let structured: Vec<FeedAttachment> = event
            .payload
            .get("remote_attachments")
            .and_then(|val| serde_json::from_value(val.clone()).ok())
            .unwrap_or_default();

        if structured.is_empty() || !self.supports_remote_feed_view_attachments() {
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

        let computer = self.client.target.computer_id()?.to_owned();
        let mission_id = self.mission_id.clone()?;
        let images = Arc::new(
            structured
                .iter()
                .filter(|item| item.kind == FeedAttachmentKind::Image)
                .cloned()
                .collect::<Vec<_>>(),
        );
        let collapsed = structured.len() > 4 && !self.feed_attachments.expanded.contains(&event.id);
        let mut strip = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap(px(8.))
            .max_w_full();
        let mut image_index = 0usize;

        for item in structured
            .iter()
            .take(if collapsed { 3 } else { structured.len() })
        {
            let index = item.index;
            let key = RemoteAttachmentKey {
                computer: computer.clone(),
                mission: mission_id.clone(),
                event_id: event.id.clone(),
                index,
            };
            let name = item.name.clone();
            let tile = div()
                .id(SharedString::from(format!(
                    "mission-remote-item-{}-{index}",
                    event.id
                )))
                .max_w_full()
                .flex_none()
                .rounded_md()
                .overflow_hidden()
                .bg(theme::raised());

            let tile = match item.kind {
                FeedAttachmentKind::File => {
                    if item.missing || self.feed_attachments.remote_missing_files.contains(&key) {
                        tile.debug_selector(move || format!("MISSION_REMOTE_FILE_MISSING {index}"))
                            .child(remote_file_chip(
                                &name,
                                text("mission.file_missing_on_host"),
                                None,
                                true,
                            ))
                            .tooltip(move |_, cx| {
                                runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                            })
                    } else if let Some(download) =
                        self.feed_attachments.remote_downloads.get(&key).cloned()
                    {
                        let subtitle = if let Some(pct) = download
                            .received_bytes
                            .saturating_mul(100)
                            .checked_div(download.total_bytes)
                        {
                            let pct = pct.min(100);
                            tf(
                                "mission.downloading_progress",
                                &[
                                    ("pct", pct.to_string()),
                                    ("received", files::format_size(download.received_bytes)),
                                ],
                            )
                        } else {
                            text("mission.downloading").to_owned()
                        };
                        let fraction = if download.total_bytes > 0 {
                            (download.received_bytes as f64 / download.total_bytes as f64)
                                .clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        };
                        let cancel_key = key.clone();
                        let root = cx.entity();
                        let cancel_btn = IconButton::new(
                            SharedString::from(format!(
                                "mission-remote-download-cancel-{}-{index}",
                                event.id
                            )),
                            "close.svg",
                        )
                        .size(IconButtonSize::Compact)
                        .icon_color(theme::muted())
                        .aria_label(t("mission.download_cancel"))
                        .tooltip(t("mission.download_cancel"))
                        .on_press(move |_, cx| {
                            root.update(cx, |this, cx| {
                                this.cancel_remote_download(cancel_key.clone(), cx);
                            });
                        });
                        tile.relative()
                            .debug_selector(move || {
                                format!("MISSION_REMOTE_FILE_DOWNLOADING {index}")
                            })
                            .child(
                                remote_file_chip(&name, subtitle, Some("download.svg"), false)
                                    .relative()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .flex_none()
                                            .debug_selector(|| "MISSION_REMOTE_FILE_CANCEL".into())
                                            .child(cancel_btn),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .bottom_0()
                                            .left_0()
                                            .right_0()
                                            .h(px(2.))
                                            .bg(theme::with_alpha(theme::accent(), 0.16))
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(gpui::relative(fraction))
                                                    .bg(theme::accent()),
                                            ),
                                    ),
                            )
                            .tooltip(move |_, cx| {
                                runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                            })
                    } else {
                        let subtitle = match item.bytes {
                            Some(bytes) => tf(
                                "mission.remote_save_chip",
                                &[("size", files::format_size(bytes))],
                            ),
                            None => text("mission.remote_save").to_owned(),
                        };
                        let save_key = key.clone();
                        let save_name = name.clone();
                        let known_bytes = item.bytes.unwrap_or(0);
                        tile.cursor_pointer()
                            .debug_selector(move || format!("MISSION_REMOTE_FILE_SAVE {index}"))
                            .child(remote_file_chip(
                                &name,
                                subtitle,
                                Some("download.svg"),
                                false,
                            ))
                            .tooltip(move |_, cx| {
                                runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.prompt_and_save_remote_attachment(
                                    save_key.clone(),
                                    save_name.clone(),
                                    known_bytes,
                                    None,
                                    window,
                                    cx,
                                );
                            }))
                    }
                }
                FeedAttachmentKind::Image => {
                    let current = image_index;
                    image_index += 1;
                    if item.missing {
                        tile.debug_selector(move || format!("MISSION_REMOTE_IMAGE_MISSING {index}"))
                            .child(remote_file_chip(
                                &name,
                                text("mission.image_missing"),
                                None,
                                true,
                            ))
                            .tooltip(move |_, cx| {
                                runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                            })
                    } else {
                        let (w, h) = bounds(
                            item.width.unwrap_or(240).max(1),
                            item.height.unwrap_or(120).max(1),
                        );
                        let preview = self.remote_thumbnail_preview(key.clone(), cx);
                        match preview {
                            RemotePreview::Missing => tile
                                .debug_selector(move || {
                                    format!("MISSION_REMOTE_IMAGE_MISSING {index}")
                                })
                                .child(remote_file_chip(
                                    &name,
                                    text("mission.image_missing"),
                                    None,
                                    true,
                                ))
                                .tooltip(move |_, cx| {
                                    runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                                }),
                            RemotePreview::Queued | RemotePreview::Loading { .. } => tile
                                .w(px(w))
                                .h(px(h))
                                .border_1()
                                .border_color(theme::border())
                                .flex()
                                .items_center()
                                .justify_center()
                                .px_2()
                                .text_size(theme::text_caption())
                                .text_color(theme::muted())
                                .debug_selector(move || {
                                    format!("MISSION_REMOTE_THUMB_LOADING {index}")
                                })
                                .tooltip(move |_, cx| {
                                    runner_app::ui::tooltip::tooltip_view(name.clone(), cx)
                                })
                                .child(text("mission.loading_thumbnail")),
                            RemotePreview::Failed(reason) => {
                                let retry_key = key.clone();
                                let tip = if reason.is_empty() {
                                    name.clone()
                                } else {
                                    format!("{name} — {reason}")
                                };
                                tile.w(px(w))
                                    .h(px(h))
                                    .border_1()
                                    .border_color(theme::border())
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px_2()
                                    .text_size(theme::text_caption())
                                    .text_color(theme::muted())
                                    .debug_selector(move || {
                                        format!("MISSION_REMOTE_THUMB_RETRY {index}")
                                    })
                                    .tooltip(move |_, cx| {
                                        runner_app::ui::tooltip::tooltip_view(tip.clone(), cx)
                                    })
                                    .child(text("mission.thumbnail_retry"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.feed_attachments
                                            .remote_thumbnails
                                            .borrow_mut()
                                            .remove(&retry_key);
                                        cx.notify();
                                    }))
                            }
                            RemotePreview::Ready { image, .. } => {
                                let images = images.clone();
                                let computer = computer.clone();
                                let mission = mission_id.clone();
                                let event_id = event.id.clone();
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
                                    .debug_selector(move || {
                                        format!("MISSION_ATTACHMENT_IMAGE {index}")
                                    })
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let focus = cx.focus_handle();
                                        let previous = window.focused(cx);
                                        this.feed_attachments.viewer_seq =
                                            this.feed_attachments.viewer_seq.wrapping_add(1);
                                        let seq = this.feed_attachments.viewer_seq;
                                        if let Some(old) = this.feed_attachments.viewer.take() {
                                            if let Some(canvas) = old.canvas {
                                                canvas.update(cx, |canvas, cx| {
                                                    canvas.drop_atlas_textures(Some(window), cx)
                                                });
                                            }
                                            if let ViewerSource::RemoteAttachments {
                                                original_op_id: Some(op_id),
                                                ..
                                            } = old.source
                                            {
                                                let client = this.client.clone();
                                                spawn_detached_rpc(
                                                    "remote-viewer-cancel-rpc",
                                                    move || {
                                                        let _ =
                                                            client.cancel_remote_attachment(op_id);
                                                    },
                                                );
                                            }
                                        }
                                        this.feed_attachments.viewer = Some(Viewer {
                                            seq,
                                            focus,
                                            previous,
                                            header: header.clone(),
                                            source: ViewerSource::RemoteAttachments {
                                                computer: computer.clone(),
                                                mission: mission.clone(),
                                                event_id: event_id.clone(),
                                                images: images.clone(),
                                                index: current,
                                                original_path: None,
                                                loading_original: false,
                                                original_error: None,
                                                original_op_id: None,
                                            },
                                            canvas: None,
                                            missing: false,
                                        });
                                        this.view_image(current, window, cx);
                                    }))
                            }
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
                    .child(format!("+{}", structured.len() - 3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.feed_attachments.expanded.insert(id.clone());
                        this.remeasure_feed_doc(&id);
                        cx.notify();
                    })),
            );
        }
        Some(strip.into_any_element())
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
            return self.render_remote_feed_attachments(event, cx);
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
        viewer.focus.focus(window, cx);
        if let Some(old_canvas) = viewer.canvas.take() {
            old_canvas.update(cx, |canvas, cx| {
                canvas.drop_atlas_textures(Some(window), cx)
            });
        }
        viewer.missing = false;
        let seq = viewer.seq;

        match &mut viewer.source {
            ViewerSource::Attachments {
                root,
                images,
                index,
            } => {
                *index = next_index;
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
                            viewer.canvas = decoded
                                .map(|image| cx.new(|cx| ImageCanvas::new_single(image, cx)));
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            ViewerSource::RemoteAttachments {
                computer,
                mission,
                event_id,
                images,
                index,
                original_path,
                loading_original,
                original_error,
                original_op_id,
            } => {
                if let Some(prev_op) = original_op_id.take() {
                    let cancel_client = self.client.clone();
                    spawn_detached_rpc("remote-viewer-cancel-rpc", move || {
                        let _ = cancel_client.cancel_remote_attachment(prev_op);
                    });
                }
                *index = next_index;
                *original_path = None;
                *original_error = None;
                let item = images[next_index].clone();
                if item.missing {
                    *loading_original = false;
                    viewer.missing = true;
                    cx.notify();
                    return;
                }
                let thumb_key = RemoteAttachmentKey {
                    computer: computer.clone(),
                    mission: mission.clone(),
                    event_id: event_id.clone(),
                    index: item.index,
                };
                let cached_thumb_path = match self
                    .feed_attachments
                    .remote_thumbnails
                    .borrow()
                    .get(&thumb_key)
                {
                    Some(RemotePreview::Ready { path, .. }) => Some(path.clone()),
                    _ => None,
                };

                let op_id = ulid::Ulid::new().to_string();
                let match_op_id = op_id.clone();
                *original_op_id = Some(op_id.clone());
                *loading_original = true;
                let current_images = images.clone();
                let mission = mission.clone();
                let event_id = event_id.clone();
                let generation = self.generation;
                cx.notify();

                if let Some(thumb_path) = cached_thumb_path {
                    let decode = self.feed_attachments.decode.clone();
                    let thumb_images = current_images.clone();
                    let thumb_op_id = match_op_id.clone();
                    let thumb_task = cx.background_spawn(async move {
                        let _guard = decode.lock().await;
                        let meta_bytes = std::fs::metadata(&thumb_path).ok()?.len();
                        let pixels = image_pixels(thumb_path)?;
                        Some(DecodedImage::from_pixels(pixels.into_rgba8(), meta_bytes))
                    });
                    cx.spawn(async move |weak, cx| {
                        let decoded = thumb_task.await;
                        let _ = weak.update(cx, |this, cx| {
                            if this.generation != generation {
                                return;
                            }
                            let Some(viewer) = this.feed_attachments.viewer.as_mut() else {
                                return;
                            };
                            if viewer.seq != seq || viewer.canvas.is_some() {
                                return;
                            }
                            if let ViewerSource::RemoteAttachments {
                                images,
                                index,
                                original_path,
                                original_op_id,
                                ..
                            } = &viewer.source
                                && *index == next_index
                                && Arc::ptr_eq(images, &thumb_images)
                                && original_path.is_none()
                                && original_op_id.as_deref() == Some(thumb_op_id.as_str())
                            {
                                if let Some(image) = decoded {
                                    viewer.canvas =
                                        Some(cx.new(|cx| ImageCanvas::new_single(image, cx)));
                                    cx.notify();
                                }
                            }
                        });
                    })
                    .detach();
                }

                let client = self.client.clone();
                let decode = self.feed_attachments.decode.clone();
                let att_index = item.index;
                let missing_key = thumb_key.clone();
                cx.spawn_in(window, async move |weak, cx| {
                    let fetched = spawn_blocking_rpc("remote-orig-fetch-rpc", move || {
                        client
                            .fetch_remote_attachment(
                                mission,
                                event_id,
                                att_index,
                                RemoteAttachmentVariant::Original,
                                op_id,
                            )
                            .map_err(|err| err.to_string())
                    })
                    .await
                    .unwrap_or_else(|| Err("Attachment fetch worker exited.".to_owned()));
                    let loaded = match fetched {
                        Ok(file) => {
                            cx.background_spawn(async move {
                                let _guard = decode.lock().await;
                                let pixels = image_pixels(file.path.clone()).ok_or_else(|| {
                                    "Could not decode thumbnail image.".to_owned()
                                })?;
                                Ok((
                                    DecodedImage::from_pixels(pixels.into_rgba8(), file.bytes),
                                    file.path,
                                ))
                            })
                            .await
                        }
                        Err(err) => Err(err),
                    };
                    let _ = weak.update_in(cx, |this, window, cx| {
                        #[cfg(test)]
                        this.feed_attachments
                            .viewer_original_callbacks
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if this.generation != generation {
                            return;
                        }
                        let Some(viewer) = this.feed_attachments.viewer.as_mut() else {
                            return;
                        };
                        if viewer.seq != seq {
                            return;
                        }
                        if let ViewerSource::RemoteAttachments {
                            images,
                            index,
                            original_path,
                            loading_original,
                            original_error,
                            original_op_id,
                            ..
                        } = &mut viewer.source
                            && *index == next_index
                            && Arc::ptr_eq(images, &current_images)
                            && original_op_id.as_deref() == Some(match_op_id.as_str())
                        {
                            *loading_original = false;
                            *original_op_id = None;
                            match loaded {
                                Ok((decoded, path)) => {
                                    if let Some(old_canvas) = viewer.canvas.take() {
                                        old_canvas.update(cx, |canvas, cx| {
                                            canvas.drop_atlas_textures(Some(window), cx)
                                        });
                                    }
                                    *original_path = Some(path);
                                    *original_error = None;
                                    viewer.missing = false;
                                    viewer.canvas =
                                        Some(cx.new(|cx| ImageCanvas::new_single(decoded, cx)));
                                }
                                Err(err) => {
                                    if is_confirmed_missing_error(&err) {
                                        this.feed_attachments
                                            .remote_thumbnails
                                            .borrow_mut()
                                            .insert(missing_key, RemotePreview::Missing);
                                        *original_error = Some(
                                            text("mission.attachment_missing_host").to_owned(),
                                        );
                                        if viewer.canvas.is_none() {
                                            viewer.missing = true;
                                        }
                                    } else {
                                        *original_error = Some(match err.as_str() {
                                            "File exceeds the 10 MiB remote transfer limit." => {
                                                text("mission.attachment_too_large").to_owned()
                                            }
                                            _ => text("mission.original_load_failed").to_owned(),
                                        });
                                        if viewer.canvas.is_none() {
                                            viewer.missing = true;
                                        }
                                    }
                                }
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            ViewerSource::WorkspaceImage { .. } => {}
        }
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(viewer) = self.feed_attachments.viewer.take() {
            if let Some(canvas) = viewer.canvas {
                canvas.update(cx, |canvas, cx| {
                    canvas.drop_atlas_textures(Some(window), cx)
                });
            }
            if let ViewerSource::RemoteAttachments {
                original_op_id: Some(op_id),
                ..
            } = viewer.source
            {
                let client = self.client.clone();
                spawn_detached_rpc("remote-viewer-close-cancel-rpc", move || {
                    let _ = client.cancel_remote_attachment(op_id);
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
                let prev = match &viewer.source {
                    ViewerSource::Attachments { index, .. }
                    | ViewerSource::RemoteAttachments { index, .. }
                        if *index > 0 =>
                    {
                        Some(*index - 1)
                    }
                    _ => None,
                };
                if let Some(prev) = prev {
                    self.view_image(prev, window, cx);
                }
            }
            "right" => {
                let next = match &viewer.source {
                    ViewerSource::Attachments { index, images, .. }
                        if *index + 1 < images.len() =>
                    {
                        Some(*index + 1)
                    }
                    ViewerSource::RemoteAttachments { index, images, .. }
                        if *index + 1 < images.len() =>
                    {
                        Some(*index + 1)
                    }
                    _ => None,
                };
                if let Some(next) = next {
                    self.view_image(next, window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_attachment_viewer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let viewer = self.feed_attachments.viewer.as_ref()?;
        type CopyCallback = Rc<dyn Fn(&mut App)>;
        enum ViewerSecondaryAction {
            Reveal(Option<PathBuf>),
            SaveRemote {
                key: RemoteAttachmentKey,
                name: String,
                known_bytes: u64,
                cached_original: Option<PathBuf>,
                disabled: bool,
            },
        }

        let (
            title_text,
            position_text,
            loading_original,
            original_error,
            secondary_action,
            copy_action,
            viewer_index,
            strip,
        ) = match &viewer.source {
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
                                        move |this, _, window, cx| this.view_image(i, window, cx),
                                    ))
                                })
                        }))
                        .into_any_element(),
                );
                (
                    title,
                    position,
                    false,
                    None,
                    ViewerSecondaryAction::Reveal(path),
                    copy_cb,
                    *index,
                    strip,
                )
            }
            ViewerSource::RemoteAttachments {
                computer,
                mission,
                event_id,
                images,
                index,
                original_path,
                loading_original,
                original_error,
                ..
            } => {
                let item = &images[*index];
                let title = match (item.width, item.height, item.bytes) {
                    (Some(w), Some(h), Some(bytes)) => format!(
                        "{} · {} · {}",
                        viewer.header,
                        item.name,
                        format_dimensions_and_size(w, h, bytes)
                    ),
                    (_, _, Some(bytes)) => {
                        format!(
                            "{} · {} · {}",
                            viewer.header,
                            item.name,
                            files::format_size(bytes)
                        )
                    }
                    _ => format!("{} · {}", viewer.header, item.name),
                };
                let position = Some(tf(
                    "mission.image_position",
                    &[
                        ("index", (*index + 1).to_string()),
                        ("total", images.len().to_string()),
                    ],
                ));
                let copy_path = original_path.clone();
                let copy_cb: Option<CopyCallback> =
                    (copy_path.is_some() && viewer.canvas.is_some()).then(|| {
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
                            let thumb_key = RemoteAttachmentKey {
                                computer: computer.clone(),
                                mission: mission.clone(),
                                event_id: event_id.clone(),
                                index: image.index,
                            };
                            let preview = (!image.missing)
                                .then(|| self.remote_thumbnail_preview(thumb_key, cx));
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
                                    Some(RemotePreview::Ready { image, .. }) => img(image)
                                        .size_full()
                                        .object_fit(ObjectFit::Contain)
                                        .into_any_element(),
                                    _ => div()
                                        .text_size(theme::text_caption())
                                        .child(image.name.clone())
                                        .into_any_element(),
                                })
                                .when(i != *index, |frame| {
                                    frame.cursor_pointer().on_click(cx.listener(
                                        move |this, _, window, cx| this.view_image(i, window, cx),
                                    ))
                                })
                        }))
                        .into_any_element(),
                );
                let save_key = RemoteAttachmentKey {
                    computer: computer.clone(),
                    mission: mission.clone(),
                    event_id: event_id.clone(),
                    index: item.index,
                };
                (
                    title,
                    position,
                    *loading_original,
                    original_error.clone(),
                    ViewerSecondaryAction::SaveRemote {
                        key: save_key,
                        name: item.name.clone(),
                        known_bytes: item.bytes.unwrap_or(0),
                        cached_original: original_path.clone(),
                        disabled: item.missing,
                    },
                    copy_cb,
                    *index,
                    strip,
                )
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
                (
                    title,
                    None,
                    false,
                    None,
                    ViewerSecondaryAction::Reveal(reveal_path.clone()),
                    copy_cb,
                    0,
                    None,
                )
            }
        };

        let copy_available = copy_action.is_some();
        let body_error = original_error.clone();
        let retry_index = viewer_index;
        let retry_entity = cx.entity();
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
            .children(loading_original.then(|| {
                div()
                    .debug_selector(|| "MISSION_VIEWER_LOADING_ORIGINAL".into())
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(theme::text_caption())
                    .text_color(theme::muted())
                    .child(runner_app::ui::button::spinner(
                        "mission-viewer-original-spinner",
                        11.,
                        theme::accent(),
                    ))
                    .child(text("mission.loading_original"))
            }))
            .children(original_error.map(|error| {
                div()
                    .debug_selector(|| "MISSION_VIEWER_ORIGINAL_ERROR".into())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(theme::text_caption())
                    .text_color(theme::danger())
                    .child(error)
                    .child(
                        div()
                            .id("mission-viewer-original-retry")
                            .debug_selector(|| "MISSION_VIEWER_ORIGINAL_RETRY".into())
                            .cursor_pointer()
                            .text_color(theme::accent())
                            .on_click(move |_, window, cx| {
                                retry_entity.update(cx, |this, cx| {
                                    this.view_image(retry_index, window, cx);
                                });
                            })
                            .child(text("ui.retry")),
                    )
            }))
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
        actions = actions.child(
            Button::new("mission-image-copy", t("mission.copy_image"))
                .size(ButtonSize::Sm)
                .disabled(!copy_available)
                .on_press(move |_, cx| {
                    if let Some(copy) = &copy_action {
                        copy(cx);
                    }
                }),
        );
        actions = match secondary_action {
            ViewerSecondaryAction::Reveal(reveal_path) => {
                let reveal_available = reveal_path.is_some() && viewer.canvas.is_some();
                actions.child(
                    Button::new("mission-image-reveal", files::reveal_label())
                        .size(ButtonSize::Sm)
                        .disabled(!reveal_available)
                        .on_press(move |_, cx| {
                            if let Some(path) = &reveal_path {
                                reveal(path.clone(), cx);
                            }
                        }),
                )
            }
            ViewerSecondaryAction::SaveRemote {
                key,
                name,
                known_bytes,
                cached_original,
                disabled,
            } => {
                let root = cx.entity();
                actions.child(
                    div().debug_selector(|| "MISSION_IMAGE_SAVE".into()).child(
                        Button::new("mission-image-save", t("mission.save_image"))
                            .size(ButtonSize::Sm)
                            .disabled(disabled)
                            .on_press(move |window, cx| {
                                root.update(cx, |this, cx| {
                                    this.prompt_and_save_remote_attachment(
                                        key.clone(),
                                        name.clone(),
                                        known_bytes,
                                        cached_original.clone(),
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    ),
                )
            }
        };
        actions = actions.child(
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
                            if viewer.missing {
                                text("mission.image_missing").to_owned()
                            } else if let Some(error) = body_error {
                                error
                            } else {
                                text("ui.loading").to_owned()
                            }
                        })),
                )
                .children(strip)
                .into_any_element(),
        )
    }
}
