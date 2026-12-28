use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use runner_core::attachments::{
    self, Attachment, AttachmentError, MAX_UPLOAD_FILE_BYTES, UPLOAD_CHUNK_SIZE,
};
use runner_core::companion::{
    AttachmentFetchRequest, AttachmentFetchResult, AttachmentFetchVariant, ErrorCode, TerminalBytes,
};
use runner_core::model::EventKind;

use super::core::{failed, Failure, Result};
use crate::AppCore;

pub const MAX_THUMBNAIL_CACHE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_THUMBNAIL_CACHE_ENTRIES: usize = 128;
const MAX_LOOKUP_CACHE_ENTRIES: usize = 128;

pub const ERR_ATTACHMENT_NOT_FOUND: &str = "Attachment not found.";
pub const ERR_ATTACHMENT_MISSING: &str = "Attachment file is missing on the host.";
pub const ERR_ATTACHMENT_TOO_LARGE: &str = "File exceeds the 10 MiB remote transfer limit.";
pub const ERR_THUMBNAIL_IMAGE_ONLY: &str = "Thumbnails are only available for image attachments.";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LookupKey {
    mission: String,
    event_id: String,
    index: u32,
}

struct CachedLookup {
    attachment: Attachment,
    log_min_len: u64,
    last_used: u64,
}

#[derive(Default)]
struct LookupCache {
    entries: HashMap<LookupKey, CachedLookup>,
    clock: u64,
    #[cfg(test)]
    log_scans: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    mission: String,
    event_id: String,
    index: u32,
    len: u64,
    mtime: Option<SystemTime>,
}

struct CachedThumbnail {
    bytes: Arc<Vec<u8>>,
    media_type: String,
    last_used: u64,
}

struct CacheState {
    entries: HashMap<CacheKey, CachedThumbnail>,
    total_bytes: usize,
    clock: u64,
    max_entries: usize,
    max_bytes: usize,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
}

impl Default for CacheState {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            clock: 0,
            max_entries: MAX_THUMBNAIL_CACHE_ENTRIES,
            max_bytes: MAX_THUMBNAIL_CACHE_BYTES,
            #[cfg(test)]
            hits: 0,
            #[cfg(test)]
            misses: 0,
        }
    }
}

#[derive(Default)]
pub struct ThumbnailCache {
    state: Mutex<CacheState>,
    lookups: Mutex<LookupCache>,
}

impl ThumbnailCache {
    #[cfg(test)]
    pub(crate) fn set_limits(&self, max_entries: usize, max_bytes: usize) {
        let mut state = self.state.lock().unwrap();
        state.max_entries = max_entries.max(1);
        state.max_bytes = max_bytes.max(1);
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> (usize, usize, u64, u64) {
        let state = self.state.lock().unwrap();
        (
            state.entries.len(),
            state.total_bytes,
            state.hits,
            state.misses,
        )
    }

    #[cfg(test)]
    pub(crate) fn lookup_scans(&self) -> u64 {
        self.lookups.lock().unwrap().log_scans
    }

    fn get_lookup(&self, key: &LookupKey, current_log_len: u64) -> Option<Attachment> {
        let mut cache = self.lookups.lock().unwrap();
        cache.clock = cache.clock.wrapping_add(1);
        let clock = cache.clock;
        if let Some(entry) = cache.entries.get_mut(key) {
            if current_log_len >= entry.log_min_len {
                entry.last_used = clock;
                return Some(entry.attachment.clone());
            }
            cache.entries.remove(key);
        }
        None
    }

    fn insert_lookup(&self, key: LookupKey, attachment: Attachment, log_min_len: u64) {
        let mut cache = self.lookups.lock().unwrap();
        cache.clock = cache.clock.wrapping_add(1);
        let clock = cache.clock;
        cache.entries.insert(
            key,
            CachedLookup {
                attachment,
                log_min_len,
                last_used: clock,
            },
        );
        while cache.entries.len() > MAX_LOOKUP_CACHE_ENTRIES {
            let Some(oldest) = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            cache.entries.remove(&oldest);
        }
    }

    fn get(&self, key: &CacheKey) -> Option<(Arc<Vec<u8>>, String)> {
        let mut state = self.state.lock().unwrap();
        state.clock = state.clock.wrapping_add(1);
        let clock = state.clock;
        if let Some(entry) = state.entries.get_mut(key) {
            entry.last_used = clock;
            let bytes = Arc::clone(&entry.bytes);
            let media_type = entry.media_type.clone();
            #[cfg(test)]
            {
                state.hits += 1;
            }
            Some((bytes, media_type))
        } else {
            #[cfg(test)]
            {
                state.misses += 1;
            }
            None
        }
    }

    fn insert(&self, key: CacheKey, bytes: Arc<Vec<u8>>, media_type: String) {
        let mut state = self.state.lock().unwrap();
        let size = bytes.len();
        if size > state.max_bytes {
            return;
        }
        if let Some(prev) = state.entries.remove(&key) {
            state.total_bytes = state.total_bytes.saturating_sub(prev.bytes.len());
        }
        state.clock = state.clock.wrapping_add(1);
        let clock = state.clock;
        state.total_bytes = state.total_bytes.saturating_add(size);
        state.entries.insert(
            key,
            CachedThumbnail {
                bytes,
                media_type,
                last_used: clock,
            },
        );
        while state.entries.len() > state.max_entries || state.total_bytes > state.max_bytes {
            let Some(oldest) = state
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = state.entries.remove(&oldest) {
                state.total_bytes = state.total_bytes.saturating_sub(removed.bytes.len());
            }
        }
    }
}

pub(super) fn fetch_attachment(
    core: &AppCore,
    cache: &ThumbnailCache,
    request: AttachmentFetchRequest,
) -> Result<AttachmentFetchResult> {
    if request.max_bytes == Some(0) {
        return Err(Failure(
            ErrorCode::BadRequest,
            "maxBytes must be at least 1.",
            None,
        ));
    }
    let max_bytes = request
        .max_bytes
        .unwrap_or(UPLOAD_CHUNK_SIZE as u32)
        .min(UPLOAD_CHUNK_SIZE as u32) as usize;

    let mission = {
        let conn = core.db.get().map_err(failed)?;
        crate::ops::mission::get(&conn, &request.mission)
            .map_err(|_| Failure(ErrorCode::NotFound, "Mission not found.", None))?
    };
    let mission_dir = runner_core::event_log::mission_dir(
        &core.app_data_dir,
        mission.crew_id.as_deref(),
        &mission.id,
    );
    let log = runner_core::event_log::EventLog::open(&mission_dir)
        .map_err(|_| Failure(ErrorCode::NotFound, "Mission feed not found.", None))?;
    let log_len = fs::metadata(log.path())
        .map(|meta| meta.len())
        .map_err(|_| Failure(ErrorCode::NotFound, "Mission feed not found.", None))?;
    let lookup_key = LookupKey {
        mission: request.mission.clone(),
        event_id: request.event_id.clone(),
        index: request.index,
    };
    let attachment = if let Some(cached) = cache.get_lookup(&lookup_key, log_len) {
        cached
    } else {
        #[cfg(test)]
        {
            cache.lookups.lock().unwrap().log_scans += 1;
        }
        let (rows, _) = log.read_from_lossy(0).map_err(failed)?;
        let row = rows
            .into_iter()
            .find(|row| row.event.id == request.event_id && row.event.kind == EventKind::Message)
            .ok_or(Failure(ErrorCode::NotFound, ERR_ATTACHMENT_NOT_FOUND, None))?;
        let found = attachments::items(&row.event.payload)
            .nth(request.index as usize)
            .ok_or(Failure(ErrorCode::NotFound, ERR_ATTACHMENT_NOT_FOUND, None))?;
        cache.insert_lookup(lookup_key, found.clone(), row.next_offset);
        found
    };

    let path = attachment.path(&mission_dir).ok_or(Failure(
        ErrorCode::NotFound,
        ERR_ATTACHMENT_MISSING,
        None,
    ))?;
    let meta = fs::metadata(&path)
        .ok()
        .filter(|meta| meta.is_file())
        .ok_or(Failure(ErrorCode::NotFound, ERR_ATTACHMENT_MISSING, None))?;

    match request.variant {
        AttachmentFetchVariant::Thumbnail => {
            if !matches!(attachment, Attachment::Image { .. }) {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    ERR_THUMBNAIL_IMAGE_ONLY,
                    None,
                ));
            }
            let len = meta.len();
            if len > MAX_UPLOAD_FILE_BYTES {
                return Err(Failure(ErrorCode::Failed, ERR_ATTACHMENT_TOO_LARGE, None));
            }
            let key = CacheKey {
                mission: request.mission,
                event_id: request.event_id,
                index: request.index,
                len,
                mtime: meta.modified().ok(),
            };
            let (bytes, media_type) = if let Some(hit) = cache.get(&key) {
                hit
            } else {
                let encoded =
                    attachments::render_thumbnail_from_file(&path).map_err(|err| match err {
                        AttachmentError::Size => {
                            Failure(ErrorCode::Failed, ERR_ATTACHMENT_TOO_LARGE, None)
                        }
                        AttachmentError::NotFile => {
                            Failure(ErrorCode::NotFound, ERR_ATTACHMENT_MISSING, None)
                        }
                        AttachmentError::Invalid | AttachmentError::Dimensions => Failure(
                            ErrorCode::Failed,
                            "The host could not decode the image thumbnail.",
                            None,
                        ),
                        AttachmentError::Relative | AttachmentError::Io(_) => Failure(
                            ErrorCode::Failed,
                            "The host could not read the image.",
                            None,
                        ),
                    })?;
                let bytes = Arc::new(encoded.bytes);
                let media_type = encoded.media_type.to_owned();
                cache.insert(key, Arc::clone(&bytes), media_type.clone());
                (bytes, media_type)
            };

            let total_bytes = bytes.len() as u64;
            if request.offset > total_bytes {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Attachment fetch offset exceeds file size.",
                    None,
                ));
            }
            let start = request.offset as usize;
            let end = start.saturating_add(max_bytes).min(bytes.len());
            let eof = end as u64 >= total_bytes;
            Ok(AttachmentFetchResult {
                total_bytes,
                offset: request.offset,
                data: TerminalBytes(bytes[start..end].to_vec()),
                eof,
                media_type: Some(media_type),
            })
        }
        AttachmentFetchVariant::Original => {
            let total_bytes = meta.len();
            if total_bytes > MAX_UPLOAD_FILE_BYTES {
                return Err(Failure(ErrorCode::Failed, ERR_ATTACHMENT_TOO_LARGE, None));
            }
            if request.offset > total_bytes {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Attachment fetch offset exceeds file size.",
                    None,
                ));
            }
            let want = ((total_bytes - request.offset) as usize).min(max_bytes);
            let mut buf = vec![0u8; want];
            if want > 0 {
                let mut file = File::open(&path)
                    .map_err(|_| Failure(ErrorCode::NotFound, ERR_ATTACHMENT_MISSING, None))?;
                file.seek(SeekFrom::Start(request.offset)).map_err(|_| {
                    Failure(
                        ErrorCode::Failed,
                        "The host could not read the attachment.",
                        None,
                    )
                })?;
                let mut read = 0usize;
                while read < want {
                    match file.read(&mut buf[read..]) {
                        Ok(0) => break,
                        Ok(n) => read += n,
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            return Err(Failure(
                                ErrorCode::Failed,
                                "The host could not read the attachment.",
                                None,
                            ));
                        }
                    }
                }
                if read == 0 {
                    return Err(Failure(
                        ErrorCode::Failed,
                        "The attachment changed while reading on the host.",
                        None,
                    ));
                }
                buf.truncate(read);
            }
            let eof = request.offset + (buf.len() as u64) >= total_bytes;
            let media_type = match &attachment {
                Attachment::Image { media_type, .. } => Some(media_type.clone()),
                Attachment::File { .. } => None,
            };
            Ok(AttachmentFetchResult {
                total_bytes,
                offset: request.offset,
                data: TerminalBytes(buf),
                eof,
                media_type,
            })
        }
    }
}
