use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};

use crate::{Error, Event, EventDraft, EventLog, Result};

pub const MAX_ATTACHMENTS: usize = 8;
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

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

fn managed_dir(mission: &Path) -> Option<PathBuf> {
    let dir = mission.join("attachments");
    let meta = match dir.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(dir),
        Err(_) => return None,
    };
    (meta.is_dir() && dir.canonicalize().ok()? == mission.canonicalize().ok()?.join("attachments"))
        .then_some(dir)
}

impl Attachment {
    pub fn name(&self) -> &str {
        match self {
            Self::File { name, .. } | Self::Image { name, .. } => name,
        }
    }

    pub fn path(&self, mission: &Path) -> Option<PathBuf> {
        match self {
            Self::File { path, .. } => path.is_absolute().then(|| path.clone()),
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
                let target = managed_dir(mission)?.join(file);
                match target.symlink_metadata() {
                    Ok(meta) if meta.is_file() && meta.len() == *bytes => {}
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
}
