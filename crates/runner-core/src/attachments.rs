use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};

use crate::{Error, Event, EventDraft, EventLog, Result};

pub const MAX_ATTACHMENTS: usize = 8;
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_UPLOAD_FILES: usize = MAX_ATTACHMENTS;
pub const MAX_UPLOAD_FILE_BYTES: u64 = MAX_IMAGE_BYTES;
pub const MAX_UPLOAD_BATCH_BYTES: u64 = 32 * 1024 * 1024;
pub const UPLOAD_CHUNK_SIZE: usize = 64 * 1024;
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RemoteUploadError {
    TooManyFiles { max: usize },
    FileTooLarge { name: String, max_bytes: u64 },
    BatchTooLarge { max_bytes: u64 },
    NotRegularFile { name: String },
    InvalidImage { name: String },
    ImageDimensions { name: String },
    UnreadableFile { name: String },
    HostUpdateRequired,
    HostBusy,
    ControlLost,
    TerminalNotRunning,
    TerminalNotAttached,
    Disconnected,
    TimedOut,
    Cancelled,
    PasteUnconfirmed,
    PostUnconfirmed,
    UploadInProgress,
    Failed { detail: String },
}

impl std::fmt::Display for RemoteUploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooManyFiles { max } => write!(f, "Up to {max} files can be uploaded at once."),
            Self::FileTooLarge { name, max_bytes } => write!(
                f,
                "{name} exceeds the {} MiB file size limit.",
                max_bytes / (1024 * 1024)
            ),
            Self::BatchTooLarge { max_bytes } => write!(
                f,
                "Selected files exceed the {} MiB batch limit.",
                max_bytes / (1024 * 1024)
            ),
            Self::NotRegularFile { name } => write!(f, "{name} is not a regular file."),
            Self::InvalidImage { name } => write!(f, "{name} is a corrupt or unsupported image."),
            Self::ImageDimensions { name } => write!(f, "{name} image dimensions are too large."),
            Self::UnreadableFile { name } => write!(f, "Cannot read {name}."),
            Self::HostUpdateRequired => {
                f.write_str("Update Runner on the remote computer to paste images or files.")
            }
            Self::HostBusy => {
                f.write_str("The remote computer is busy with other uploads. Try again shortly.")
            }
            Self::ControlLost => {
                f.write_str("Terminal control was lost before the paste finished.")
            }
            Self::TerminalNotRunning => f.write_str("The remote terminal is no longer running."),
            Self::TerminalNotAttached => f.write_str("The remote terminal is not attached."),
            Self::Disconnected => {
                f.write_str("The remote connection dropped before the paste completed.")
            }
            Self::TimedOut => f.write_str("The remote file upload timed out."),
            Self::Cancelled => f.write_str("The remote file upload was cancelled."),
            Self::PasteUnconfirmed => {
                f.write_str("Paste unconfirmed. Check the terminal before trying again.")
            }
            Self::PostUnconfirmed => {
                f.write_str("Post unconfirmed. Check the Feed before trying again.")
            }
            Self::UploadInProgress => f.write_str("Wait for the upload to finish."),
            Self::Failed { detail } => f.write_str(detail),
        }
    }
}

impl std::error::Error for RemoteUploadError {}

pub fn sniff_image_extension(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        ImageFormat::Png => Some("png"),
        ImageFormat::Jpeg => Some("jpg"),
        ImageFormat::Gif => Some("gif"),
        ImageFormat::WebP => Some("webp"),
        _ => None,
    }
}

pub fn supported_image_format(format: ImageFormat) -> Option<ImageFormat> {
    image_format(format)
}

pub fn is_supported_image_media_type(media_type: &str) -> bool {
    matches!(
        media_type.trim().to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
    )
}

pub const FEED_THUMBNAIL_MAX_WIDTH: u32 = 480;
pub const FEED_THUMBNAIL_MAX_HEIGHT: u32 = 240;
pub const FEED_THUMBNAIL_JPEG_QUALITY: u8 = 82;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedUploadImage {
    pub media_type: String,
    pub extension: &'static str,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedThumbnail {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
}

pub fn sniff_image_media_type(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut header = Vec::new();
    (&mut file).take(32).read_to_end(&mut header).ok()?;
    let format = image::guess_format(&header).ok().and_then(image_format)?;
    Some(format.to_mime_type().to_owned())
}

pub fn inspect_staged_upload(
    path: &Path,
    name: &str,
    media_type: Option<&str>,
    expected_size: u64,
) -> std::result::Result<(Option<DecodedUploadImage>, Vec<u8>), AttachmentError> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(AttachmentError::NotFile);
    }
    if meta.len() > MAX_UPLOAD_FILE_BYTES || expected_size > MAX_UPLOAD_FILE_BYTES {
        return Err(AttachmentError::Size);
    }
    if meta.len() != expected_size {
        return Err(AttachmentError::Invalid);
    }
    let mut file = File::open(path)?;
    let mut header = Vec::new();
    (&mut file).take(32).read_to_end(&mut header)?;
    let detected = image::guess_format(&header).ok().and_then(image_format);
    let claims_image = media_type.is_some_and(is_supported_image_media_type)
        || ImageFormat::from_path(name)
            .ok()
            .and_then(image_format)
            .is_some();

    if let Some(format) = detected {
        if expected_size == 0 || expected_size > MAX_IMAGE_BYTES {
            return Err(AttachmentError::Size);
        }
        let mut data = header.clone();
        (&mut file)
            .take(MAX_IMAGE_BYTES + 1 - data.len() as u64)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_IMAGE_BYTES {
            return Err(AttachmentError::Size);
        }
        if data.len() as u64 != expected_size {
            return Err(AttachmentError::Invalid);
        }
        let pixels = decode(&data, format)?;
        return Ok((
            Some(DecodedUploadImage {
                media_type: format.to_mime_type().to_owned(),
                extension: format.extensions_str()[0],
                width: pixels.width(),
                height: pixels.height(),
            }),
            header,
        ));
    }

    if claims_image {
        return Err(AttachmentError::Invalid);
    }

    Ok((None, header))
}

pub fn render_thumbnail_from_file(
    path: &Path,
) -> std::result::Result<EncodedThumbnail, AttachmentError> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(AttachmentError::NotFile);
    }
    if meta.len() == 0 || meta.len() > MAX_IMAGE_BYTES {
        return Err(AttachmentError::Size);
    }
    let mut file = File::open(path)?;
    let mut data = Vec::with_capacity(meta.len() as usize);
    (&mut file)
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_IMAGE_BYTES {
        return Err(AttachmentError::Size);
    }
    let format = image::guess_format(&data)
        .ok()
        .and_then(image_format)
        .ok_or(AttachmentError::Invalid)?;
    let pixels = decode(&data, format)?;
    encode_thumbnail(&pixels)
}

pub fn encode_thumbnail(
    pixels: &DynamicImage,
) -> std::result::Result<EncodedThumbnail, AttachmentError> {
    let resized = pixels.thumbnail(FEED_THUMBNAIL_MAX_WIDTH, FEED_THUMBNAIL_MAX_HEIGHT);
    let has_transparency =
        resized.color().has_alpha() && resized.to_rgba8().pixels().any(|pixel| pixel.0[3] < 255);
    if has_transparency {
        let mut buf = Cursor::new(Vec::new());
        resized
            .write_to(&mut buf, ImageFormat::Png)
            .map_err(|_| AttachmentError::Invalid)?;
        Ok(EncodedThumbnail {
            bytes: buf.into_inner(),
            media_type: "image/png",
        })
    } else {
        let rgb = resized.to_rgb8();
        let mut buf = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut buf,
            FEED_THUMBNAIL_JPEG_QUALITY,
        );
        encoder
            .encode_image(&DynamicImage::ImageRgb8(rgb))
            .map_err(|_| AttachmentError::Invalid)?;
        Ok(EncodedThumbnail {
            bytes: buf,
            media_type: "image/jpeg",
        })
    }
}

pub const MAX_SAFE_NAME_BYTES: usize = 120;

pub fn sanitize_upload_filename(raw: &str, media_type: Option<&str>, magic_bytes: &[u8]) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());

    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        if is_replaced_filename_char(ch) {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }

    let trimmed = cleaned
        .trim_start_matches('.')
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());

    let mut candidate = if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    };

    let has_extension = split_stem_ext(&candidate).is_some();
    if !has_extension {
        if let Some(ext) = image_extension(media_type, magic_bytes) {
            candidate.push('.');
            candidate.push_str(ext);
        }
    }

    candidate = neutralize_windows_reserved(candidate);
    cap_utf8_filename_bytes(candidate, MAX_SAFE_NAME_BYTES)
}

fn is_replaced_filename_char(ch: char) -> bool {
    ch.is_control()
        || ch.is_whitespace()
        || matches!(
            ch,
            '$' | '`'
                | '\''
                | '"'
                | ';'
                | '|'
                | '&'
                | '<'
                | '>'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '*'
                | '?'
                | '~'
                | '!'
                | '#'
                | '\\'
                | '/'
                | ':'
                | '^'
        )
}

fn split_stem_ext(name: &str) -> Option<(&str, &str)> {
    let dot = name.rfind('.')?;
    let stem = &name[..dot];
    let ext = &name[dot + 1..];
    if stem.is_empty()
        || ext.is_empty()
        || ext.len() > 16
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    Some((stem, ext))
}

fn image_extension(media_type: Option<&str>, magic_bytes: &[u8]) -> Option<&'static str> {
    if let Some(mime) = media_type.map(str::trim) {
        match mime.to_ascii_lowercase().as_str() {
            "image/png" => return Some("png"),
            "image/jpeg" | "image/jpg" => return Some("jpg"),
            "image/gif" => return Some("gif"),
            "image/webp" => return Some("webp"),
            _ => {}
        }
    }
    sniff_image_extension(magic_bytes)
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let first = name.split('.').next().unwrap_or(name);
    let upper = first.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn neutralize_windows_reserved(name: String) -> String {
    if is_windows_reserved_device_name(&name) {
        format!("_{name}")
    } else {
        name
    }
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn cap_utf8_filename_bytes(name: String, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name;
    }
    if let Some((stem, ext)) = split_stem_ext(&name) {
        let suffix = format!(".{ext}");
        if suffix.len() < max_bytes {
            let stem_budget = max_bytes - suffix.len();
            let mut truncated = truncate_utf8_prefix(stem, stem_budget)
                .trim_end_matches('.')
                .to_owned();
            if truncated.is_empty() {
                truncated = "file".to_owned();
            }
            if is_windows_reserved_device_name(&truncated) {
                let prefixed_budget = stem_budget.saturating_sub(1);
                let inner = truncate_utf8_prefix(&truncated, prefixed_budget).trim_end_matches('.');
                truncated = format!("_{inner}");
            }
            return format!("{truncated}{suffix}");
        }
    }
    let mut truncated = truncate_utf8_prefix(&name, max_bytes)
        .trim_end_matches('.')
        .to_owned();
    if truncated.is_empty() {
        "file".to_owned()
    } else {
        if is_windows_reserved_device_name(&truncated) {
            let inner =
                truncate_utf8_prefix(&truncated, max_bytes.saturating_sub(1)).trim_end_matches('.');
            truncated = format!("_{inner}");
        }
        truncated
    }
}

pub struct ValidatedUploadFile {
    pub file: File,
    pub name: String,
    pub size: u64,
    pub media_type: Option<String>,
    pub is_image: bool,
}

fn source_display_name(source: &AttachmentSource) -> String {
    if !source.name.is_empty() {
        return source.name.clone();
    }
    source
        .path
        .file_name()
        .unwrap_or(source.path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub fn inspect_upload_source(
    source: &AttachmentSource,
) -> std::result::Result<ValidatedUploadFile, RemoteUploadError> {
    let name = source_display_name(source);
    if !source.path.is_absolute() || source.path.to_str().is_none() {
        return Err(RemoteUploadError::UnreadableFile { name });
    }
    let meta = source
        .path
        .metadata()
        .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
    if !meta.is_file() {
        return Err(RemoteUploadError::NotRegularFile { name });
    }
    let mut file = File::open(&source.path)
        .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
    let mut header = Vec::new();
    (&mut file)
        .take(32)
        .read_to_end(&mut header)
        .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
    let detected = image::guess_format(&header).ok().and_then(image_format);
    let claims_image = source.require_image
        || ImageFormat::from_path(&source.path)
            .ok()
            .and_then(image_format)
            .is_some()
        || ImageFormat::from_path(&name)
            .ok()
            .and_then(image_format)
            .is_some();

    if meta.len() > MAX_UPLOAD_FILE_BYTES {
        return Err(RemoteUploadError::FileTooLarge {
            name,
            max_bytes: MAX_UPLOAD_FILE_BYTES,
        });
    }

    if let Some(format) = detected {
        let mut data = header;
        (&mut file)
            .take(MAX_UPLOAD_FILE_BYTES + 1 - data.len() as u64)
            .read_to_end(&mut data)
            .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
        if data.len() as u64 > MAX_UPLOAD_FILE_BYTES {
            return Err(RemoteUploadError::FileTooLarge {
                name,
                max_bytes: MAX_UPLOAD_FILE_BYTES,
            });
        }
        decode(&data, format).map_err(|error| match error {
            AttachmentError::Dimensions => {
                RemoteUploadError::ImageDimensions { name: name.clone() }
            }
            AttachmentError::Size => RemoteUploadError::FileTooLarge {
                name: name.clone(),
                max_bytes: MAX_UPLOAD_FILE_BYTES,
            },
            _ => RemoteUploadError::InvalidImage { name: name.clone() },
        })?;
        file.seek(SeekFrom::Start(0))
            .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
        return Ok(ValidatedUploadFile {
            file,
            name,
            size: data.len() as u64,
            media_type: Some(format.to_mime_type().to_owned()),
            is_image: true,
        });
    }

    if claims_image {
        return Err(RemoteUploadError::InvalidImage { name });
    }

    file.seek(SeekFrom::Start(0))
        .map_err(|_| RemoteUploadError::UnreadableFile { name: name.clone() })?;
    Ok(ValidatedUploadFile {
        file,
        name,
        size: meta.len(),
        media_type: None,
        is_image: false,
    })
}

pub fn validate_upload_batch(
    sources: &[AttachmentSource],
) -> std::result::Result<Vec<ValidatedUploadFile>, RemoteUploadError> {
    if sources.is_empty() {
        return Err(RemoteUploadError::Failed {
            detail: "No files were provided to upload.".into(),
        });
    }
    if sources.len() > MAX_UPLOAD_FILES {
        return Err(RemoteUploadError::TooManyFiles {
            max: MAX_UPLOAD_FILES,
        });
    }
    let mut validated = Vec::with_capacity(sources.len());
    let mut total_bytes: u64 = 0;
    for source in sources {
        let item = inspect_upload_source(source)?;
        total_bytes = total_bytes.saturating_add(item.size);
        if total_bytes > MAX_UPLOAD_BATCH_BYTES {
            return Err(RemoteUploadError::BatchTooLarge {
                max_bytes: MAX_UPLOAD_BATCH_BYTES,
            });
        }
        validated.push(item);
    }
    Ok(validated)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct AttachmentSource {
    pub path: PathBuf,
    pub name: String,
    #[serde(default)]
    pub require_image: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Attachment {
    File {
        name: String,
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bytes: Option<u64>,
    },
    Image {
        name: String,
        path: String,
        media_type: String,
        bytes: u64,
        width: u32,
        height: u32,
    },
}

pub fn items(payload: &serde_json::Value) -> impl Iterator<Item = Attachment> + '_ {
    payload["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_ATTACHMENTS)
        .filter_map(|item| serde_json::from_value(item.clone()).ok())
}

fn valid_size(width: u32, height: u32) -> bool {
    (1..=MAX_SIDE).contains(&width)
        && (1..=MAX_SIDE).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

pub fn managed_dir(mission: &Path) -> Option<PathBuf> {
    let dir = mission.join("attachments");
    let meta = match dir.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(dir),
        Err(_) => return None,
    };
    (meta.is_dir() && dir.canonicalize().ok()? == mission.canonicalize().ok()?.join("attachments"))
        .then_some(dir)
}

fn valid_managed_filename(file: &str) -> bool {
    if file.is_empty()
        || file == "."
        || file == ".."
        || file.starts_with('.')
        || file.ends_with('.')
        || file.contains(['/', '\\', '\0', ':'])
        || file.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return false;
    }
    let Some((ulid_part, safe_part)) = file.split_once('-') else {
        return false;
    };
    if ulid::Ulid::from_string(ulid_part).is_err()
        || safe_part.is_empty()
        || safe_part == "."
        || safe_part == ".."
        || safe_part.starts_with('.')
        || is_windows_reserved_device_name(safe_part)
    {
        return false;
    }
    let mut components = Path::new(file).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

impl Attachment {
    pub fn name(&self) -> &str {
        match self {
            Self::File { name, .. } | Self::Image { name, .. } => name,
        }
    }

    pub fn path(&self, mission: &Path) -> Option<PathBuf> {
        match self {
            Self::File { path, bytes, .. } => {
                if path.is_absolute() {
                    return Some(path.clone());
                }
                let raw = path.to_str()?;
                let file = raw.strip_prefix("attachments/")?;
                if !valid_managed_filename(file)
                    || bytes.is_some_and(|len| len > MAX_UPLOAD_FILE_BYTES)
                {
                    return None;
                }
                let dir = managed_dir(mission)?;
                let target = dir.join(file);
                match target.symlink_metadata() {
                    Ok(meta)
                        if meta.file_type().is_file()
                            && bytes.is_none_or(|expected| meta.len() == expected) =>
                    {
                        if target.canonicalize().ok()? != dir.canonicalize().ok()?.join(file) {
                            return None;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    _ => return None,
                }
                Some(target)
            }
            Self::Image {
                path,
                bytes,
                width,
                height,
                media_type,
                ..
            } => {
                let file = path.strip_prefix("attachments/")?;
                let (stem, ext) = file.split_once('.')?;
                let format = image_format(ImageFormat::from_extension(ext)?)?;
                if stem.is_empty()
                    || !stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    || format.to_mime_type() != media_type
                    || !valid_size(*width, *height)
                    || !(1..=MAX_IMAGE_BYTES).contains(bytes)
                {
                    return None;
                }
                let dir = managed_dir(mission)?;
                let target = dir.join(file);
                match target.symlink_metadata() {
                    Ok(meta) if meta.file_type().is_file() && meta.len() == *bytes => {
                        if target.canonicalize().ok()? != dir.canonicalize().ok()?.join(file) {
                            return None;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    _ => return None,
                }
                Some(target)
            }
        }
    }
}

fn image_format(format: ImageFormat) -> Option<ImageFormat> {
    matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    )
    .then_some(format)
}

#[derive(Debug, thiserror::Error)]
pub enum AttachmentError {
    #[error("expected an absolute path")]
    Relative,
    #[error("not a regular file")]
    NotFile,
    #[error("corrupt or unsupported image")]
    Invalid,
    #[error("image dimensions too large")]
    Dimensions,
    #[error("image exceeds 10 MiB")]
    Size,
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

pub fn decode(bytes: &[u8], format: ImageFormat) -> Result<DynamicImage, AttachmentError> {
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    let mut probe = reader();
    let mut header_limits = Limits::default();
    header_limits.max_alloc = Some(16 * 1024 * 1024);
    probe.limits(header_limits);
    let (width, height) = probe
        .into_dimensions()
        .map_err(|_| AttachmentError::Invalid)?;
    if !valid_size(width, height) {
        return Err(AttachmentError::Dimensions);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut decoder = reader();
    decoder.limits(limits);
    decoder.decode().map_err(|_| AttachmentError::Invalid)
}

pub struct InspectedImage {
    pub pixels: DynamicImage,
    format: ImageFormat,
    data: Vec<u8>,
}

impl AttachmentSource {
    pub fn new(path: PathBuf, require_image: bool) -> Self {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        Self {
            path,
            name,
            require_image,
        }
    }

    pub fn inspect(&self) -> Result<Option<InspectedImage>, AttachmentError> {
        if !self.path.is_absolute() || self.path.to_str().is_none() {
            return Err(AttachmentError::Relative);
        }
        let meta = self.path.metadata()?;
        if !meta.is_file() {
            return Err(AttachmentError::NotFile);
        }
        let mut file = File::open(&self.path)?;
        let mut data = vec![];
        (&mut file).take(32).read_to_end(&mut data)?;
        let Some(format) = image::guess_format(&data).ok().and_then(image_format) else {
            if self.require_image
                || ImageFormat::from_path(&self.path)
                    .ok()
                    .and_then(image_format)
                    .is_some()
            {
                return Err(AttachmentError::Invalid);
            }
            return Ok(None);
        };
        if meta.len() <= MAX_IMAGE_BYTES {
            file.take(MAX_IMAGE_BYTES + 1 - data.len() as u64)
                .read_to_end(&mut data)?;
        }
        if meta.len() > MAX_IMAGE_BYTES || data.len() as u64 > MAX_IMAGE_BYTES {
            return Err(AttachmentError::Size);
        }
        let pixels = decode(&data, format)?;
        Ok(Some(InspectedImage {
            pixels,
            format,
            data,
        }))
    }
}

#[derive(Default)]
struct Copies(Vec<PathBuf>);

impl Drop for Copies {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

impl Copies {
    fn prepare(&mut self, mission: &Path, source: &AttachmentSource) -> Result<Attachment> {
        let name = source.name.clone();
        let Some(image) = source
            .inspect()
            .map_err(|error| Error::msg(error.to_string()))?
        else {
            return Ok(Attachment::File {
                name,
                path: source.path.clone(),
                bytes: None,
            });
        };
        fs::create_dir_all(mission.join("attachments"))?;
        let dir =
            managed_dir(mission).ok_or_else(|| Error::msg("invalid attachments directory"))?;
        let file = format!("{}.{}", ulid::Ulid::new(), image.format.extensions_str()[0]);
        let target = dir.join(&file);
        let mut out = File::create_new(&target)?;
        self.0.push(target);
        out.write_all(&image.data)?;
        out.sync_all()?;
        Ok(Attachment::Image {
            name,
            path: format!("attachments/{file}"),
            media_type: image.format.to_mime_type().into(),
            bytes: image.data.len() as u64,
            width: image.pixels.width(),
            height: image.pixels.height(),
        })
    }
}

pub fn append(
    log: &EventLog,
    mut draft: EventDraft,
    sources: &[AttachmentSource],
) -> Result<Event> {
    if sources.is_empty() {
        if draft.payload["text"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .is_empty()
        {
            return Err(Error::msg("mission message text must not be empty"));
        }
        return log.append(draft);
    }
    if let Some(extra) = sources.get(MAX_ATTACHMENTS) {
        return Err(Error::msg(format!(
            "{}: limit is eight attachments",
            extra.name
        )));
    }
    let mission = log.path().parent().unwrap();
    let mut copies = Copies::default();
    let attachments = sources
        .iter()
        .map(|source| {
            copies
                .prepare(mission, source)
                .map_err(|e| Error::msg(format!("{}: {e}", source.name)))
        })
        .collect::<Result<Vec<_>>>()?;
    draft.payload["attachments"] = serde_json::to_value(attachments)?;
    log.append_with_retention(draft, || copies.0.clear())
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_png() -> Vec<u8> {
    let mut data = Cursor::new(Vec::new());
    DynamicImage::new_rgba8(3, 2)
        .write_to(&mut data, ImageFormat::Png)
        .unwrap();
    data.into_inner()
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_png_rgba(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba(pixel));
    let mut data = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img)
        .write_to(&mut data, ImageFormat::Png)
        .unwrap();
    data.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> EventDraft {
        EventDraft::message(None, "m", "coder", None, text)
    }

    #[test]
    fn empty_and_legacy_messages_and_eight_item_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path()).unwrap();
        assert!(append(&log, message(" "), &[]).is_err());
        let legacy = append(&log, message("ok"), &[]).unwrap();
        assert_eq!(legacy.payload, serde_json::json!({"text":"ok"}));
        assert_eq!(items(&legacy.payload).count(), 0);
        let path = dir.path().join("日志 1.md");
        fs::write(&path, "first").unwrap();
        let sources = vec![AttachmentSource::new(path.clone(), false); 9];
        let post = append(&log, message(""), &sources[..8]).unwrap();
        assert_eq!(items(&post.payload).count(), 8);
        assert_eq!(
            post.payload["attachments"][0]["path"],
            path.to_str().unwrap()
        );
        assert!(append(&log, message("no"), &sources).is_err());
        assert_eq!(log.read_from(0).unwrap().len(), 2);
    }

    #[test]
    fn bounded_validation_checks_image_contents_and_size() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("user.log");
        fs::write(&log, "log data").unwrap();
        assert!(AttachmentSource::new(log, true).inspect().is_err());
        let path = tmp.path().join("test.PNG");
        let source = AttachmentSource::new(path.clone(), false);
        fs::write(&path, b"bad").unwrap();
        assert!(source.inspect().is_err());
        fs::write(&path, b"GIF89a\xff\xff\xff\xff\x00\x00\x00").unwrap();
        assert!(source.inspect().is_err());
        assert!(!valid_size(8192, 8192));
        let mut bytes = test_png();
        bytes.resize(MAX_IMAGE_BYTES as usize, 0);
        fs::write(&path, &bytes).unwrap();
        assert!(source.inspect().unwrap().is_some());
        bytes.push(0);
        fs::write(&path, bytes).unwrap();
        assert!(source.inspect().is_err());
        assert!(AttachmentSource::new(tmp.path().to_owned(), false)
            .inspect()
            .is_err());
    }

    #[test]
    fn failures_remove_only_this_attempt_and_managed_names_are_untrusted() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let log = EventLog::open(root).unwrap();
        let mut image = AttachmentSource::new(root.join("截图 1.png"), false);
        fs::write(&image.path, test_png()).unwrap();
        image.name = "../not-storage.png".into();
        let ok = append(&log, message(""), &[image.clone()]).unwrap();
        let saved = items(&ok.payload).next().unwrap().path(root).unwrap();
        assert_eq!(saved.parent().unwrap(), root.join("attachments"));
        assert_eq!(fs::read(&saved).unwrap(), test_png());
        let missing = AttachmentSource::new(root.join("gone.txt"), false);
        assert!(append(&log, message(""), &[image.clone(), missing]).is_err());
        assert_eq!(log.read_from(0).unwrap().len(), 1);
        fs::rename(log.path(), root.join("old")).unwrap();
        fs::create_dir(log.path()).unwrap();
        assert!(append(&log, message(""), &[image]).is_err());
        assert_eq!(root.join("attachments").read_dir().unwrap().count(), 1);
        assert!(saved.is_file());
        for path in [
            "../x.png",
            "attachments/../x.png",
            "attachments/a/b.png",
            "attachments/..\\x.png",
            "attachments/C:x.png",
            "C:\\a.png",
            "/tmp/a.png",
        ] {
            let mut payload = ok.payload.clone();
            payload["attachments"][0]["path"] = path.into();
            assert!(
                items(&payload).next().unwrap().path(root).is_none(),
                "{path}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&saved, root.join("attachments/other.png")).unwrap();
            let mut payload = ok.payload.clone();
            payload["attachments"][0]["path"] = "attachments/other.png".into();
            assert!(items(&payload).next().unwrap().path(root).is_none());
        }
    }

    #[test]
    fn upload_batch_validation_enforces_count_file_batch_and_type_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        let small_txt = root.join("small.txt");
        fs::write(&small_txt, b"hello").unwrap();
        let small_png = root.join("ok.png");
        fs::write(&small_png, test_png()).unwrap();

        // 8 items accepted; 9 items rejected.
        let eight = vec![AttachmentSource::new(small_txt.clone(), false); MAX_UPLOAD_FILES];
        assert_eq!(validate_upload_batch(&eight).unwrap().len(), 8);
        let nine = vec![AttachmentSource::new(small_txt.clone(), false); MAX_UPLOAD_FILES + 1];
        assert_eq!(
            validate_upload_batch(&nine).err(),
            Some(RemoteUploadError::TooManyFiles {
                max: MAX_UPLOAD_FILES
            })
        );

        // Exact 10 MiB regular file accepted; 10 MiB + 1 B rejected.
        let ten_mib = root.join("ten.bin");
        File::create(&ten_mib)
            .unwrap()
            .set_len(MAX_UPLOAD_FILE_BYTES)
            .unwrap();
        let validated_ten =
            validate_upload_batch(&[AttachmentSource::new(ten_mib.clone(), false)]).unwrap();
        assert_eq!(validated_ten[0].size, MAX_UPLOAD_FILE_BYTES);
        assert!(!validated_ten[0].is_image);

        let ten_plus_one = root.join("ten_plus_one.bin");
        File::create(&ten_plus_one)
            .unwrap()
            .set_len(MAX_UPLOAD_FILE_BYTES + 1)
            .unwrap();
        assert!(matches!(
            validate_upload_batch(&[AttachmentSource::new(ten_plus_one, false)]),
            Err(RemoteUploadError::FileTooLarge { .. })
        ));

        // Exact 32 MiB mixed batch (3x 10 MiB + 1x 2 MiB PNG-padded or regular) accepted;
        // 32 MiB + 1 B and 4x 10 MiB rejected.
        let two_mib = root.join("two.bin");
        let two_mib_bytes = MAX_UPLOAD_BATCH_BYTES - 3 * MAX_UPLOAD_FILE_BYTES;
        File::create(&two_mib)
            .unwrap()
            .set_len(two_mib_bytes)
            .unwrap();
        let two_mib_plus_one = root.join("two_plus_one.bin");
        File::create(&two_mib_plus_one)
            .unwrap()
            .set_len(two_mib_bytes + 1)
            .unwrap();
        let mixed_exact_png = root.join("padded.png");
        let mut png_bytes = test_png();
        png_bytes.resize(two_mib_bytes as usize, 0);
        fs::write(&mixed_exact_png, &png_bytes).unwrap();
        let exact_batch = vec![
            AttachmentSource::new(ten_mib.clone(), false),
            AttachmentSource::new(ten_mib.clone(), false),
            AttachmentSource::new(ten_mib.clone(), false),
            AttachmentSource::new(mixed_exact_png, false),
        ];
        let validated_exact = validate_upload_batch(&exact_batch).unwrap();
        assert_eq!(
            validated_exact.iter().map(|item| item.size).sum::<u64>(),
            MAX_UPLOAD_BATCH_BYTES
        );
        assert!(validated_exact[3].is_image);
        assert_eq!(validated_exact[3].media_type.as_deref(), Some("image/png"));

        let over_by_one = vec![
            AttachmentSource::new(ten_mib.clone(), false),
            AttachmentSource::new(ten_mib.clone(), false),
            AttachmentSource::new(ten_mib.clone(), false),
            AttachmentSource::new(two_mib_plus_one, false),
        ];
        assert_eq!(
            validate_upload_batch(&over_by_one).err(),
            Some(RemoteUploadError::BatchTooLarge {
                max_bytes: MAX_UPLOAD_BATCH_BYTES
            })
        );

        let four_tens = vec![AttachmentSource::new(ten_mib, false); 4];
        assert_eq!(
            validate_upload_batch(&four_tens).err(),
            Some(RemoteUploadError::BatchTooLarge {
                max_bytes: MAX_UPLOAD_BATCH_BYTES
            })
        );

        // Directory, missing/unreadable file, and corrupt image rejected.
        assert!(matches!(
            validate_upload_batch(&[AttachmentSource::new(root.to_owned(), false)]),
            Err(RemoteUploadError::NotRegularFile { .. })
        ));
        assert!(matches!(
            validate_upload_batch(&[AttachmentSource::new(root.join("missing.txt"), false)]),
            Err(RemoteUploadError::UnreadableFile { .. })
        ));
        let bad_png = root.join("bad.png");
        fs::write(&bad_png, b"not a valid png").unwrap();
        assert!(matches!(
            validate_upload_batch(&[AttachmentSource::new(bad_png, false)]),
            Err(RemoteUploadError::InvalidImage { .. })
        ));
        let ok_batch = validate_upload_batch(&[AttachmentSource::new(small_png, false)]).unwrap();
        assert!(ok_batch[0].is_image);
    }

    #[test]
    fn managed_file_attachment_validates_safe_relative_paths_bytes_and_rejects_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("attachments");
        fs::create_dir_all(&dir).unwrap();

        let id = ulid::Ulid::new();
        let rel = format!("attachments/{id}-report.log");
        let file_path = dir.join(format!("{id}-report.log"));
        fs::write(&file_path, b"hello log").unwrap();

        let managed = Attachment::File {
            name: "report.log".into(),
            path: PathBuf::from(&rel),
            bytes: Some(9),
        };
        assert_eq!(managed.path(root), Some(file_path.clone()));
        let json = serde_json::to_value(&managed).unwrap();
        assert_eq!(json["bytes"], 9);

        // Legacy linked file omits `bytes` when None and keeps absolute path resolution.
        let linked = Attachment::File {
            name: "linked.txt".into(),
            path: root.join("linked.txt"),
            bytes: None,
        };
        let linked_json = serde_json::to_value(&linked).unwrap();
        assert!(linked_json.get("bytes").is_none());
        assert_eq!(linked.path(root), Some(root.join("linked.txt")));

        // Wrong recorded byte size fails verification.
        let mismatched = Attachment::File {
            name: "report.log".into(),
            path: PathBuf::from(&rel),
            bytes: Some(10),
        };
        assert_eq!(mismatched.path(root), None);

        // Traversal, non-ULID prefix, hidden names, and Windows device names are rejected.
        for bad in [
            "../secret.txt",
            "attachments/../secret.txt",
            "attachments/a/b.txt",
            "attachments/not-a-ulid-file.txt",
            &format!("attachments/{id}-.hidden"),
            &format!("attachments/{id}-CON.txt"),
            &format!("attachments/{id}-a:b.txt"),
            "relative.txt",
        ] {
            let item = Attachment::File {
                name: "x".into(),
                path: PathBuf::from(bad),
                bytes: None,
            };
            assert!(item.path(root).is_none(), "expected rejection for {bad}");
        }

        // Symlink inside managed attachments dir is rejected.
        #[cfg(unix)]
        {
            let link_id = ulid::Ulid::new();
            let link_path = dir.join(format!("{link_id}-link.log"));
            std::os::unix::fs::symlink(&file_path, &link_path).unwrap();
            let sym = Attachment::File {
                name: "link.log".into(),
                path: PathBuf::from(format!("attachments/{link_id}-link.log")),
                bytes: Some(9),
            };
            assert!(sym.path(root).is_none());
        }
    }

    #[test]
    fn inspect_staged_upload_and_thumbnail_encoding_handle_images_alpha_and_corrupt_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // 1. Opaque RGBA PNG (like macOS screenshot) -> JPEG thumbnail within 480x240 preserving ratio.
        let mut opaque_img =
            image::RgbaImage::from_pixel(1200, 600, image::Rgba([20, 120, 220, 255]));
        opaque_img.put_pixel(10, 10, image::Rgba([255, 0, 0, 255]));
        let opaque_path = root.join("screen.png");
        DynamicImage::ImageRgba8(opaque_img)
            .save_with_format(&opaque_path, ImageFormat::Png)
            .unwrap();
        let opaque_len = fs::metadata(&opaque_path).unwrap().len();
        let (decoded, _) =
            inspect_staged_upload(&opaque_path, "screen.png", Some("image/png"), opaque_len)
                .unwrap();
        let decoded = decoded.expect("valid PNG must classify as image");
        assert_eq!((decoded.width, decoded.height), (1200, 600));
        assert_eq!(decoded.media_type, "image/png");
        let opaque_thumb = render_thumbnail_from_file(&opaque_path).unwrap();
        assert_eq!(opaque_thumb.media_type, "image/jpeg");
        let opaque_thumb_img = image::load_from_memory(&opaque_thumb.bytes).unwrap();
        assert_eq!(
            (opaque_thumb_img.width(), opaque_thumb_img.height()),
            (480, 240)
        );

        // 2. Transparent RGBA PNG -> PNG thumbnail within 480x240 preserving alpha.
        let mut alpha_img = image::RgbaImage::from_pixel(400, 400, image::Rgba([0, 0, 0, 0]));
        alpha_img.put_pixel(200, 200, image::Rgba([10, 200, 30, 128]));
        let alpha_path = root.join("alpha.png");
        DynamicImage::ImageRgba8(alpha_img)
            .save_with_format(&alpha_path, ImageFormat::Png)
            .unwrap();
        let alpha_thumb = render_thumbnail_from_file(&alpha_path).unwrap();
        assert_eq!(alpha_thumb.media_type, "image/png");
        let alpha_thumb_img = image::load_from_memory(&alpha_thumb.bytes).unwrap();
        assert_eq!(
            (alpha_thumb_img.width(), alpha_thumb_img.height()),
            (240, 240)
        );
        assert!(alpha_thumb_img.color().has_alpha());

        // 3. Corrupt PNG claiming .png or image/png is rejected without downgrading to a regular file.
        let corrupt = root.join("corrupt.png");
        fs::write(&corrupt, b"not really a png").unwrap();
        assert!(matches!(
            inspect_staged_upload(&corrupt, "corrupt.png", None, 16),
            Err(AttachmentError::Invalid)
        ));
        assert!(matches!(
            inspect_staged_upload(&corrupt, "blob.bin", Some("image/png"), 16),
            Err(AttachmentError::Invalid)
        ));

        // 4. Non-image regular file is accepted as non-image without decoding.
        let log_file = root.join("trace.log");
        fs::write(&log_file, b"line 1\nline 2\n").unwrap();
        let (log_img, magic) =
            inspect_staged_upload(&log_file, "trace.log", Some("text/plain"), 14).unwrap();
        assert!(log_img.is_none());
        assert_eq!(&magic[..6], b"line 1");

        // 5. PNG bytes with a generic .bin filename still sniff as an image.
        let disguised = root.join("disguised.bin");
        fs::write(&disguised, test_png()).unwrap();
        let disguised_len = fs::metadata(&disguised).unwrap().len();
        let (disguised_img, _) =
            inspect_staged_upload(&disguised, "disguised.bin", None, disguised_len).unwrap();
        assert!(disguised_img.is_some());
    }
}
