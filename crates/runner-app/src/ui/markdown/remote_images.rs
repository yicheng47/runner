//! Safe bounded decoding and in-memory-only HTTPS session cache for inline
//! Markdown images (#1786).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui::{App, EntityId, Global, RenderImage, WeakEntity};
use runner_core::protocol::files::{FileContent, MAX_READ_BYTES};

use super::links::{parse_https_image_url, BlockedImageReason};
use super::view::MarkdownView;
use crate::surfaces::files::image::{
    bytes_hash, decode_raster_image, decode_svg_image_at_scale, detect_raster_magic,
    release_render_images, DecodeOutcome, DecodedImage,
};

pub(crate) const MAX_REMOTE_IMAGE_BYTES: u64 = MAX_READ_BYTES;
pub(crate) const MAX_REDIRECTS: usize = 5;
pub(crate) const REMOTE_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_CONCURRENT_FETCHES: usize = 4;
pub(crate) const MAX_REMOTE_CACHE_ENTRIES: usize = 128;
pub(crate) const MAX_REMOTE_CACHE_PIXEL_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_DOCUMENT_INLINE_TEXTURE_SIDE: u32 = 2048;
pub(crate) const MAX_FEED_INLINE_TEXTURE_SIDE: u32 = 1280;
pub(crate) const IMAGE_ACCEPT_HEADER: &str =
    "image/svg+xml,image/webp,image/png,image/jpeg,image/gif,image/bmp";
pub(crate) const IMAGE_USER_AGENT: &str = concat!("Runner/", env!("CARGO_PKG_VERSION"));

const STREAM_CHUNK_BYTES: usize = 16 * 1024;

/// A decoded Markdown image ready to paint, paired with its logical layout
/// dimensions and approximate decoded pixel memory cost.
#[derive(Clone)]
pub(crate) struct MarkdownDecodedImage {
    pub(crate) render: Arc<RenderImage>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixel_bytes: usize,
    pub(crate) hash: u64,
}

impl MarkdownDecodedImage {
    pub(crate) fn from_decoded(decoded: DecodedImage, hash: u64, max_texture_side: u32) -> Self {
        let (render, width, height) = decoded.into_inline_render_image(max_texture_side);
        let size = render.size(0);
        let pixel_bytes = (size.width.0.max(0) as usize)
            .saturating_mul(size.height.0.max(0) as usize)
            .saturating_mul(4)
            .saturating_mul(render.frame_count().max(1));
        Self {
            render,
            width,
            height,
            pixel_bytes,
            hash,
        }
    }

    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height && self.hash == other.hash
    }
}

/// Why a Markdown image failed to load or was blocked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageFailureReason {
    Missing,
    HttpsOnly,
    UnsupportedScheme,
    EscapesRoot,
    TimedOut,
    TooLarge,
    Failed,
}

impl ImageFailureReason {
    pub(crate) fn i18n_key(self) -> &'static str {
        match self {
            Self::Missing => "markdown.image_missing",
            Self::HttpsOnly => "markdown.image_https_only",
            Self::UnsupportedScheme => "markdown.image_unsupported_scheme",
            Self::EscapesRoot => "markdown.image_escapes_root",
            Self::TimedOut => "markdown.image_timed_out",
            Self::TooLarge => "markdown.image_too_large",
            Self::Failed => "markdown.image_unavailable",
        }
    }
}

/// Renderable state for a local or remote Markdown image.
#[derive(Clone)]
pub(crate) enum MarkdownImageEntry {
    Loading,
    Ready(MarkdownDecodedImage),
    Failed(ImageFailureReason),
}

impl MarkdownImageEntry {
    pub(crate) fn same_content(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Loading, Self::Loading) => true,
            (Self::Ready(a), Self::Ready(b)) => a.same_content(b),
            (Self::Failed(a), Self::Failed(b)) => a == b,
            _ => false,
        }
    }
}

/// Decodes a local workspace image read through `files_read`, routing through
/// the bounded raster/SVG decoders (with 2× HiDPI SVG rasterization) for
/// Document views.
pub(crate) fn decode_local_markdown_image(
    extension_format: gpui::ImageFormat,
    content: FileContent,
) -> MarkdownImageEntry {
    decode_local_markdown_image_with_max_side(
        extension_format,
        content,
        MAX_DOCUMENT_INLINE_TEXTURE_SIDE,
    )
}

/// Decodes a local workspace image read through `files_read` with an explicit
/// inline texture side cap (preserving logical `(width, height)` for layout).
pub(crate) fn decode_local_markdown_image_with_max_side(
    extension_format: gpui::ImageFormat,
    content: FileContent,
    max_texture_side: u32,
) -> MarkdownImageEntry {
    match content {
        FileContent::Text { bytes, size, .. }
        | FileContent::Binary {
            bytes: Some(bytes),
            size,
            ..
        } => match decode_markdown_bytes_with_max_side(
            &bytes.0,
            size,
            Some(extension_format),
            None,
            max_texture_side,
        ) {
            Ok(decoded) => MarkdownImageEntry::Ready(decoded),
            Err(reason) => MarkdownImageEntry::Failed(reason),
        },
        FileContent::TooLarge { .. } => MarkdownImageEntry::Failed(ImageFailureReason::TooLarge),
        FileContent::Missing => MarkdownImageEntry::Failed(ImageFailureReason::Missing),
        FileContent::Binary { bytes: None, .. } | FileContent::Unchanged => {
            MarkdownImageEntry::Failed(ImageFailureReason::Failed)
        }
    }
}

/// Sniffs and decodes raw image bytes safely for Document inline display.
///
/// For remote payloads (`extension_format == None`), never relies on URL
/// extensions: inspects raster magic bytes first, then strict SVG root-element
/// sniffing so HTML/JSON/plain-text error pages are rejected even on HTTP 200.
pub(crate) fn decode_markdown_bytes(
    bytes: &[u8],
    file_size: u64,
    extension_format: Option<gpui::ImageFormat>,
    content_type: Option<&str>,
) -> Result<MarkdownDecodedImage, ImageFailureReason> {
    decode_markdown_bytes_with_max_side(
        bytes,
        file_size,
        extension_format,
        content_type,
        MAX_DOCUMENT_INLINE_TEXTURE_SIDE,
    )
}

pub(crate) fn decode_markdown_bytes_with_max_side(
    bytes: &[u8],
    file_size: u64,
    extension_format: Option<gpui::ImageFormat>,
    content_type: Option<&str>,
    max_texture_side: u32,
) -> Result<MarkdownDecodedImage, ImageFailureReason> {
    if bytes.is_empty() {
        return Err(ImageFailureReason::Failed);
    }
    if bytes.len() as u64 > MAX_REMOTE_IMAGE_BYTES || file_size > MAX_REMOTE_IMAGE_BYTES {
        return Err(ImageFailureReason::TooLarge);
    }
    let hash = bytes_hash(bytes);
    let outcome = if let Some(raster_fmt) = detect_raster_magic(bytes) {
        decode_raster_image(raster_fmt, bytes, file_size)
    } else if extension_format == Some(gpui::ImageFormat::Svg) {
        decode_svg_image_at_scale(bytes, file_size, 2.0, max_texture_side)
    } else if let Some(ext_fmt) = extension_format {
        decode_raster_image(ext_fmt, bytes, file_size)
    } else if looks_like_svg(bytes, content_type) {
        decode_svg_image_at_scale(bytes, file_size, 2.0, max_texture_side)
    } else {
        return Err(ImageFailureReason::Failed);
    };
    match outcome {
        DecodeOutcome::Ready(decoded) => Ok(MarkdownDecodedImage::from_decoded(
            decoded,
            hash,
            max_texture_side,
        )),
        DecodeOutcome::TooManyPixels { .. } => Err(ImageFailureReason::TooLarge),
        DecodeOutcome::Failed => Err(ImageFailureReason::Failed),
    }
}

/// Returns true only when `bytes` is a UTF-8 SVG document (root `<svg>` element
/// after optional XML declaration, comments, and `<!DOCTYPE svg ...>`), never
/// matching HTML, JSON, or plain-text pages that merely embed an inline `<svg>`.
pub(crate) fn looks_like_svg(bytes: &[u8], content_type: Option<&str>) -> bool {
    if let Some(ct) = content_type {
        let media = ct.split(';').next().unwrap_or_default().trim();
        if media.eq_ignore_ascii_case("text/html")
            || media.eq_ignore_ascii_case("application/xhtml+xml")
            || media.eq_ignore_ascii_case("application/json")
            || media.eq_ignore_ascii_case("application/javascript")
            || media.eq_ignore_ascii_case("text/javascript")
            || media.eq_ignore_ascii_case("text/css")
        {
            return false;
        }
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text.trim_start_matches('\u{feff}');
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                return false;
            };
            rest = &after[end + 2..];
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return false;
            };
            rest = &after[end + 3..];
        } else if rest
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<!doctype"))
        {
            let after_kw = rest[9..].trim_start();
            let is_svg_doctype = after_kw
                .get(..3)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("svg"))
                && after_kw
                    .as_bytes()
                    .get(3)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
            if !is_svg_doctype {
                return false;
            }
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    let Some(after_tag) = rest.strip_prefix("<svg") else {
        return false;
    };
    after_tag
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/' | b':'))
}

// ── Single-hop transport seam ──────────────────────────────────────────────

/// One single-hop HTTP GET request (redirect following is enforced by
/// [`fetch_remote_image_with`] so every hop is checked identically in
/// production and tests).
#[derive(Debug)]
pub(crate) struct FetchRequest {
    pub(crate) url: url::Url,
    pub(crate) accept: &'static str,
    pub(crate) user_agent: &'static str,
    pub(crate) timeout: Duration,
}

pub(crate) enum TransportStep {
    Redirect {
        location: Option<String>,
    },
    Ok {
        content_type: Option<String>,
        content_length: Option<u64>,
        body: Box<dyn Read + Send>,
    },
    HttpError,
    TimedOut,
    NetworkError,
}

pub(crate) trait RemoteImageTransport: Send + Sync + 'static {
    fn get(&self, req: &FetchRequest) -> TransportStep;
}

/// Production transport using `reqwest::blocking::Client` with redirects
/// disabled (handled hop-by-hop above), no cookies, no auth headers, neutral
/// `User-Agent`, explicit image `Accept`, and system proxy support.
pub(crate) struct ReqwestTransport {
    client: OnceLock<Result<reqwest::blocking::Client, String>>,
}

impl ReqwestTransport {
    pub(crate) fn new() -> Self {
        Self {
            client: OnceLock::new(),
        }
    }

    pub(crate) fn build_client() -> Result<reqwest::blocking::Client, reqwest::Error> {
        let builder = reqwest::blocking::Client::builder();
        #[cfg(test)]
        let builder = builder.no_proxy();
        builder
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(REMOTE_FETCH_TIMEOUT)
            .timeout(REMOTE_FETCH_TIMEOUT)
            .user_agent(IMAGE_USER_AGENT)
            .build()
    }

    fn client(&self) -> Option<&reqwest::blocking::Client> {
        self.client
            .get_or_init(|| Self::build_client().map_err(|e| e.to_string()))
            .as_ref()
            .ok()
    }
}

impl RemoteImageTransport for ReqwestTransport {
    fn get(&self, req: &FetchRequest) -> TransportStep {
        let Some(client) = self.client() else {
            return TransportStep::NetworkError;
        };
        let response = match client
            .get(req.url.clone())
            .timeout(req.timeout)
            .header(reqwest::header::ACCEPT, req.accept)
            .header(reqwest::header::USER_AGENT, req.user_agent)
            .send()
        {
            Ok(resp) => resp,
            Err(err) if err.is_timeout() => return TransportStep::TimedOut,
            Err(_) => return TransportStep::NetworkError,
        };
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            return TransportStep::Redirect { location };
        }
        if status != reqwest::StatusCode::OK {
            return TransportStep::HttpError;
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_length = response.content_length();
        TransportStep::Ok {
            content_type,
            content_length,
            body: Box::new(response),
        }
    }
}

#[cfg(test)]
struct DisallowedTestTransport;

#[cfg(test)]
impl RemoteImageTransport for DisallowedTestTransport {
    fn get(&self, _req: &FetchRequest) -> TransportStep {
        TransportStep::NetworkError
    }
}

fn blocked_to_failure(reason: BlockedImageReason) -> ImageFailureReason {
    match reason {
        BlockedImageReason::HttpsOnly => ImageFailureReason::HttpsOnly,
        BlockedImageReason::UnsupportedScheme => ImageFailureReason::UnsupportedScheme,
        BlockedImageReason::EscapesRoot => ImageFailureReason::EscapesRoot,
        BlockedImageReason::RemoteHostLocal => ImageFailureReason::Failed,
    }
}

/// Fetches, bounds, sniffs, and decodes a single remote HTTPS image using
/// `transport` off the UI thread.
pub(crate) fn fetch_remote_image_with(
    transport: &dyn RemoteImageTransport,
    raw_url: &str,
) -> Result<MarkdownDecodedImage, ImageFailureReason> {
    fetch_remote_image_with_timeout(transport, raw_url, REMOTE_FETCH_TIMEOUT)
}

pub(crate) fn fetch_remote_image_with_timeout(
    transport: &dyn RemoteImageTransport,
    raw_url: &str,
    timeout: Duration,
) -> Result<MarkdownDecodedImage, ImageFailureReason> {
    let mut current = parse_https_image_url(raw_url).map_err(blocked_to_failure)?;
    let started = Instant::now();

    for hop in 0..=MAX_REDIRECTS {
        let Some(remaining) = timeout
            .checked_sub(started.elapsed())
            .filter(|d| !d.is_zero())
        else {
            return Err(ImageFailureReason::TimedOut);
        };
        let req = FetchRequest {
            url: current.clone(),
            accept: IMAGE_ACCEPT_HEADER,
            user_agent: IMAGE_USER_AGENT,
            timeout: remaining,
        };
        match transport.get(&req) {
            TransportStep::Redirect { location } => {
                if hop >= MAX_REDIRECTS {
                    return Err(ImageFailureReason::Failed);
                }
                let Some(location) = location else {
                    return Err(ImageFailureReason::Failed);
                };
                let next = current
                    .join(location.trim())
                    .map_err(|_| ImageFailureReason::Failed)?;
                current = parse_https_image_url(next.as_str()).map_err(blocked_to_failure)?;
            }
            TransportStep::Ok {
                content_type,
                content_length,
                mut body,
            } => {
                if content_length.is_some_and(|len| len > MAX_REMOTE_IMAGE_BYTES) {
                    return Err(ImageFailureReason::TooLarge);
                }
                let initial_cap = content_length
                    .map(|len| (len as usize).min(256 * 1024))
                    .unwrap_or(0);
                let mut bytes = Vec::with_capacity(initial_cap);
                let mut chunk = [0u8; STREAM_CHUNK_BYTES];
                loop {
                    if started.elapsed() >= timeout {
                        return Err(ImageFailureReason::TimedOut);
                    }
                    match body.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            if (bytes.len() as u64).saturating_add(n as u64)
                                > MAX_REMOTE_IMAGE_BYTES
                            {
                                return Err(ImageFailureReason::TooLarge);
                            }
                            bytes.extend_from_slice(&chunk[..n]);
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err)
                            if err.kind() == io::ErrorKind::TimedOut
                                || started.elapsed() >= timeout =>
                        {
                            return Err(ImageFailureReason::TimedOut);
                        }
                        Err(_) => return Err(ImageFailureReason::Failed),
                    }
                }
                return decode_markdown_bytes(
                    &bytes,
                    bytes.len() as u64,
                    None,
                    content_type.as_deref(),
                );
            }
            TransportStep::TimedOut => return Err(ImageFailureReason::TimedOut),
            TransportStep::HttpError | TransportStep::NetworkError => {
                return Err(ImageFailureReason::Failed);
            }
        }
    }
    Err(ImageFailureReason::Failed)
}

// ── In-memory-only bounded LRU session cache ───────────────────────────────

struct CachedRemoteEntry {
    state: MarkdownImageEntry,
    pixel_bytes: usize,
    last_used: u64,
}

/// App-wide in-memory session cache and bounded concurrent fetcher for remote
/// HTTPS Markdown images in Files → Rendered. Zero disk persistence.
pub(crate) struct RemoteImageCache {
    transport: Arc<dyn RemoteImageTransport>,
    max_entries: usize,
    max_pixel_bytes: usize,
    max_concurrent: usize,
    generation: u64,
    lru_clock: u64,
    entries: HashMap<String, CachedRemoteEntry>,
    total_pixel_bytes: usize,
    views: HashMap<EntityId, (WeakEntity<MarkdownView>, HashSet<String>)>,
    in_flight: HashMap<String, Vec<WeakEntity<MarkdownView>>>,
    queued: VecDeque<String>,
    active_fetches: usize,
    #[cfg(test)]
    fetch_attempts: usize,
    #[cfg(test)]
    max_concurrent_observed: usize,
    #[cfg(test)]
    dropped_textures: usize,
    #[cfg(test)]
    hold_fetches: bool,
    #[cfg(test)]
    held_fetches: Vec<futures::channel::oneshot::Sender<()>>,
}

impl Global for RemoteImageCache {}

impl Default for RemoteImageCache {
    fn default() -> Self {
        #[cfg(not(test))]
        let transport: Arc<dyn RemoteImageTransport> = Arc::new(ReqwestTransport::new());
        #[cfg(test)]
        let transport: Arc<dyn RemoteImageTransport> = Arc::new(DisallowedTestTransport);
        Self::with_transport_and_budget(
            transport,
            MAX_REMOTE_CACHE_ENTRIES,
            MAX_REMOTE_CACHE_PIXEL_BYTES,
            MAX_CONCURRENT_FETCHES,
        )
    }
}

impl RemoteImageCache {
    pub(crate) fn with_transport_and_budget(
        transport: Arc<dyn RemoteImageTransport>,
        max_entries: usize,
        max_pixel_bytes: usize,
        max_concurrent: usize,
    ) -> Self {
        Self {
            transport,
            max_entries: max_entries.max(1),
            max_pixel_bytes: max_pixel_bytes.max(1),
            max_concurrent: max_concurrent.max(1),
            generation: 0,
            lru_clock: 0,
            entries: HashMap::new(),
            total_pixel_bytes: 0,
            views: HashMap::new(),
            in_flight: HashMap::new(),
            queued: VecDeque::new(),
            active_fetches: 0,
            #[cfg(test)]
            fetch_attempts: 0,
            #[cfg(test)]
            max_concurrent_observed: 0,
            #[cfg(test)]
            dropped_textures: 0,
            #[cfg(test)]
            hold_fetches: false,
            #[cfg(test)]
            held_fetches: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_transport(transport: Arc<dyn RemoteImageTransport>) -> Self {
        Self::with_transport_and_budget(
            transport,
            MAX_REMOTE_CACHE_ENTRIES,
            MAX_REMOTE_CACHE_PIXEL_BYTES,
            MAX_CONCURRENT_FETCHES,
        )
    }

    /// Reads the current render state for `url` without mutating or starting a fetch.
    pub(crate) fn peek(&self, url: &str) -> Option<MarkdownImageEntry> {
        if let Some(entry) = self.entries.get(url) {
            return Some(entry.state.clone());
        }
        self.in_flight
            .contains_key(url)
            .then_some(MarkdownImageEntry::Loading)
    }

    fn next_clock(&mut self) -> u64 {
        self.lru_clock = self.lru_clock.wrapping_add(1);
        self.lru_clock
    }

    fn insert_and_evict(
        &mut self,
        url: String,
        mut state: MarkdownImageEntry,
    ) -> (Vec<String>, Vec<Arc<RenderImage>>) {
        let mut evicted_urls = Vec::new();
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
        if let Some(prev) = self.entries.remove(&url) {
            self.total_pixel_bytes = self.total_pixel_bytes.saturating_sub(prev.pixel_bytes);
            if let MarkdownImageEntry::Ready(img) = prev.state {
                evicted_textures.push(img.render);
            }
        }
        let last_used = self.next_clock();
        self.total_pixel_bytes = self.total_pixel_bytes.saturating_add(pixel_bytes);
        self.entries.insert(
            url,
            CachedRemoteEntry {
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
                evicted_urls.push(oldest_key);
                if let MarkdownImageEntry::Ready(img) = removed.state {
                    evicted_textures.push(img.render);
                }
            }
        }
        #[cfg(test)]
        {
            self.dropped_textures += evicted_textures.len();
        }
        (evicted_urls, evicted_textures)
    }

    /// Updates the set of remote `https://` URLs currently displayed by `view`
    /// (Document surface only), touches cached hits, deduplicates in-flight
    /// requests, and queues any missing URLs without re-entering `view.read(cx)`.
    pub(crate) fn sync_view_urls(view: WeakEntity<MarkdownView>, urls: &[String], cx: &mut App) {
        let should_pump = {
            let cache = cx.default_global::<Self>();
            let id = view.entity_id();
            if urls.is_empty() {
                cache.views.remove(&id);
                return;
            }
            let url_set: HashSet<String> = urls.iter().cloned().collect();
            cache.views.insert(id, (view.clone(), url_set));

            let mut queued_any = false;
            for url in urls {
                if cache.entries.contains_key(url) {
                    let clock = cache.next_clock();
                    if let Some(entry) = cache.entries.get_mut(url) {
                        entry.last_used = clock;
                    }
                    continue;
                }
                if let Some(waiters) = cache.in_flight.get_mut(url) {
                    if !waiters.iter().any(|existing| existing.entity_id() == id) {
                        waiters.push(view.clone());
                    }
                    continue;
                }
                cache.in_flight.insert(url.clone(), vec![view.clone()]);
                cache.queued.push_back(url.clone());
                queued_any = true;
            }
            queued_any
        };
        if should_pump {
            Self::pump_queue(cx);
        }
    }

    pub(crate) fn unregister_view(id: EntityId, cx: &mut App) {
        if cx.has_global::<Self>() {
            cx.global_mut::<Self>().views.remove(&id);
        }
    }

    fn pump_queue(cx: &mut App) {
        #[cfg(test)]
        type SpawnItem = (
            u64,
            String,
            Arc<dyn RemoteImageTransport>,
            Option<futures::channel::oneshot::Receiver<()>>,
        );
        #[cfg(not(test))]
        type SpawnItem = (u64, String, Arc<dyn RemoteImageTransport>);

        let mut to_spawn: Vec<SpawnItem> = Vec::new();
        {
            let cache = cx.default_global::<Self>();
            while cache.active_fetches < cache.max_concurrent {
                let Some(url) = cache.queued.pop_front() else {
                    break;
                };
                // Cancel queued fetches whose requesting views closed or navigated away.
                let still_wanted = cache.in_flight.get(&url).is_some_and(|waiters| {
                    waiters.iter().any(|weak| {
                        weak.upgrade().is_some()
                            && cache
                                .views
                                .get(&weak.entity_id())
                                .is_some_and(|(_, wanted)| wanted.contains(&url))
                    })
                });
                if !still_wanted {
                    cache.in_flight.remove(&url);
                    continue;
                }
                cache.active_fetches += 1;
                #[cfg(test)]
                let gate_rx = {
                    cache.fetch_attempts += 1;
                    cache.max_concurrent_observed =
                        cache.max_concurrent_observed.max(cache.active_fetches);
                    if cache.hold_fetches {
                        let (tx, rx) = futures::channel::oneshot::channel();
                        cache.held_fetches.push(tx);
                        Some(rx)
                    } else {
                        None
                    }
                };
                #[cfg(test)]
                to_spawn.push((cache.generation, url, Arc::clone(&cache.transport), gate_rx));
                #[cfg(not(test))]
                to_spawn.push((cache.generation, url, Arc::clone(&cache.transport)));
            }
        }

        for item in to_spawn {
            #[cfg(test)]
            let (generation, url, transport, gate_rx) = item;
            #[cfg(not(test))]
            let (generation, url, transport) = item;

            let bg_executor = cx.background_executor().clone();
            let fetch_url = url.clone();
            let bg_task = bg_executor.spawn(async move {
                #[cfg(test)]
                if let Some(rx) = gate_rx {
                    let _ = rx.await;
                }
                match fetch_remote_image_with(transport.as_ref(), &fetch_url) {
                    Ok(decoded) => MarkdownImageEntry::Ready(decoded),
                    Err(reason) => MarkdownImageEntry::Failed(reason),
                }
            });
            let async_cx = cx.to_async();
            cx.foreground_executor()
                .spawn(async move {
                    let result = bg_task.await;
                    async_cx.update(|cx| {
                        Self::finish_fetch(generation, url, result, cx);
                    });
                })
                .detach();
        }
    }

    fn finish_fetch(generation: u64, url: String, result: MarkdownImageEntry, cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        let (waiters, evicted_notifies, evicted_textures) = {
            let cache = cx.global_mut::<Self>();
            if cache.generation != generation {
                return;
            }
            cache.active_fetches = cache.active_fetches.saturating_sub(1);
            let waiters = cache.in_flight.remove(&url).unwrap_or_default();
            let (evicted_urls, evicted_textures) = cache.insert_and_evict(url.clone(), result);
            let mut evicted_notifies = Vec::new();
            if !evicted_urls.is_empty() {
                for evicted_url in &evicted_urls {
                    for (weak, wanted) in cache.views.values() {
                        if wanted.contains(evicted_url) {
                            evicted_notifies.push((weak.clone(), evicted_url.clone()));
                        }
                    }
                }
            }
            (waiters, evicted_notifies, evicted_textures)
        };
        if !evicted_textures.is_empty() {
            release_render_images(evicted_textures, None, cx);
        }
        Self::pump_queue(cx);
        for weak in waiters {
            let _ = weak.update(cx, |view, cx| view.on_remote_image_resolved(&url, cx));
        }
        for (weak, evicted_url) in evicted_notifies {
            let _ = weak.update(cx, |view, cx| {
                view.on_remote_image_resolved(&evicted_url, cx)
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn clear(cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        let evicted = {
            let cache = cx.global_mut::<Self>();
            cache.generation = cache.generation.wrapping_add(1);
            cache.views.clear();
            cache.in_flight.clear();
            cache.queued.clear();
            cache.held_fetches.clear();
            cache.active_fetches = 0;
            cache.total_pixel_bytes = 0;
            let mut textures = Vec::new();
            for (_, entry) in cache.entries.drain() {
                if let MarkdownImageEntry::Ready(img) = entry.state {
                    textures.push(img.render);
                }
            }
            cache.dropped_textures += textures.len();
            textures
        };
        if !evicted.is_empty() {
            release_render_images(evicted, None, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn fetch_attempts(&self) -> usize {
        self.fetch_attempts
    }

    #[cfg(test)]
    pub(crate) fn max_concurrent_observed(&self) -> usize {
        self.max_concurrent_observed
    }

    #[cfg(test)]
    pub(crate) fn dropped_textures(&self) -> usize {
        self.dropped_textures
    }

    #[cfg(test)]
    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn total_pixel_bytes(&self) -> usize {
        self.total_pixel_bytes
    }

    #[cfg(test)]
    pub(crate) fn set_hold_fetches(&mut self, hold: bool) {
        self.hold_fetches = hold;
    }

    #[cfg(test)]
    pub(crate) fn held_fetches_len(&self) -> usize {
        self.held_fetches.len()
    }

    #[cfg(test)]
    pub(crate) fn release_held_fetches(&mut self) -> usize {
        let held = std::mem::take(&mut self.held_fetches);
        let count = held.len();
        for tx in held {
            let _ = tx.send(());
        }
        count
    }

    #[cfg(test)]
    pub(crate) fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }
}
