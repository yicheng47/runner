use std::collections::VecDeque;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use serde::{Deserialize, Serialize};

use super::ClientError;

/// Process-local samples from the two-process graphics benchmark. CLOCK_MONOTONIC
/// has the same origin in both children, unlike independently started timers.
#[cfg(all(unix, feature = "test-support"))]
pub mod graphics_bench {
    use std::sync::{Mutex, OnceLock};

    pub type Sample = (String, u64, u64);
    static SAMPLES: OnceLock<Mutex<Vec<Sample>>> = OnceLock::new();

    pub fn start() {
        SAMPLES.get_or_init(Default::default);
    }

    pub fn mark(stage: &'static str, value: u64) {
        if let Some(samples) = SAMPLES.get() {
            let mut now = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            assert_eq!(
                unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) },
                0
            );
            let ns = now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64;
            samples.lock().unwrap().push((stage.into(), value, ns));
        }
    }

    pub fn marker(seq: u64, bytes: &[u8]) {
        if let Some(samples) = SAMPLES.get() {
            if let Some(pos) = bytes.windows(4).rposition(|s| s == b"\x1b[HK") {
                let frame = std::str::from_utf8(&bytes[pos + 4..pos + 9])
                    .unwrap()
                    .parse()
                    .unwrap();
                samples.lock().unwrap().push(("marker".into(), seq, frame));
            }
        }
    }

    pub fn finish(path: &std::path::Path) {
        let samples = SAMPLES.get().unwrap().lock().unwrap();
        std::fs::write(path, serde_json::to_vec(&*samples).unwrap()).unwrap();
    }
}

/// Reference-counted output payload shared across `TerminalFrame::Output` clones
/// so `push_frame` fans large frames out to multiple local subscribers without
/// copying their bytes.
#[derive(Clone)]
pub struct SharedBytes(SharedBytesRepr);

impl Eq for SharedBytes {}

#[derive(Clone)]
enum SharedBytesRepr {
    Slice(Arc<[u8]>),
    Owned(Arc<Vec<u8>>),
}

impl SharedBytes {
    pub fn as_slice(&self) -> &[u8] {
        match &self.0 {
            SharedBytesRepr::Slice(bytes) => bytes,
            SharedBytesRepr::Owned(bytes) => bytes,
        }
    }

    pub fn into_vec(self) -> Vec<u8> {
        match self.0 {
            SharedBytesRepr::Slice(bytes) => bytes.to_vec(),
            SharedBytesRepr::Owned(bytes) => {
                Arc::try_unwrap(bytes).unwrap_or_else(|shared| (*shared).clone())
            }
        }
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (SharedBytesRepr::Slice(a), SharedBytesRepr::Slice(b)) => Arc::ptr_eq(a, b),
            (SharedBytesRepr::Owned(a), SharedBytesRepr::Owned(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Default for SharedBytes {
    fn default() -> Self {
        Self(SharedBytesRepr::Slice(Arc::from([] as [u8; 0])))
    }
}

impl Deref for SharedBytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl From<Vec<u8>> for SharedBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(SharedBytesRepr::Owned(Arc::new(bytes)))
    }
}

impl From<&[u8]> for SharedBytes {
    fn from(bytes: &[u8]) -> Self {
        Self(SharedBytesRepr::Slice(Arc::from(bytes)))
    }
}

impl<const N: usize> From<&[u8; N]> for SharedBytes {
    fn from(bytes: &[u8; N]) -> Self {
        Self::from(bytes.as_slice())
    }
}

impl From<Arc<[u8]>> for SharedBytes {
    fn from(bytes: Arc<[u8]>) -> Self {
        Self(SharedBytesRepr::Slice(bytes))
    }
}

impl std::fmt::Debug for SharedBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_slice().fmt(f)
    }
}

impl PartialEq for SharedBytes {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl PartialEq<[u8]> for SharedBytes {
    fn eq(&self, other: &[u8]) -> bool {
        self.as_slice() == other
    }
}

impl PartialEq<&[u8]> for SharedBytes {
    fn eq(&self, other: &&[u8]) -> bool {
        self.as_slice() == *other
    }
}

impl PartialEq<Vec<u8>> for SharedBytes {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<const N: usize> PartialEq<[u8; N]> for SharedBytes {
    fn eq(&self, other: &[u8; N]) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<const N: usize> PartialEq<&[u8; N]> for SharedBytes {
    fn eq(&self, other: &&[u8; N]) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Serialize for SharedBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SharedBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<u8>::deserialize(deserializer).map(Self::from)
    }
}

/// Maximum unread snapshot bytes kept in RAM per attachment before spilling to
/// an unlinked private temporary file.
pub const SNAPSHOT_STREAM_RAM_LIMIT: usize = 4 * 1024 * 1024;

/// Maximum unread snapshot bytes staged (RAM + spill file) per attachment.
/// Covers two full 320 MB screens plus scrollback while bounding a stalled decoder.
pub const SNAPSHOT_STREAM_MAX_STAGED_BYTES: usize = 768 * 1024 * 1024;

enum SnapshotStreamRepr {
    Reader(Box<dyn Read + Send>),
    Staged {
        shared: Arc<(Mutex<StagingState>, Condvar)>,
        reader: Option<StagedStreamReader>,
    },
}

/// Streaming body for large binary terminal snapshots (> 64 MiB).
///
/// Wraps a single-consumer `Read + Send` source (either a bounded client-side
/// staging buffer or an off-lock daemon-side spill reader).
#[derive(Clone)]
pub struct SnapshotStream(Arc<Mutex<Option<SnapshotStreamRepr>>>);

impl SnapshotStream {
    pub fn from_reader(reader: impl Read + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Some(SnapshotStreamRepr::Reader(
            Box::new(reader),
        )))))
    }

    pub fn new_staged() -> (SnapshotStreamSink, Self) {
        Self::staged(SNAPSHOT_STREAM_RAM_LIMIT, SNAPSHOT_STREAM_MAX_STAGED_BYTES)
    }

    pub fn staged(ram_limit: usize, max_staged_bytes: usize) -> (SnapshotStreamSink, Self) {
        let shared = Arc::new((
            Mutex::new(StagingState {
                mem: VecDeque::new(),
                mem_pos: 0,
                mem_bytes: 0,
                spill_file: None,
                spill_write_offset: 0,
                spill_read_offset: 0,
                ram_limit: ram_limit.max(1),
                max_staged_bytes: max_staged_bytes.max(1),
                finished: false,
                error: None,
                receiver_dropped: false,
            }),
            Condvar::new(),
        ));
        let sink = SnapshotStreamSink {
            shared: Arc::clone(&shared),
        };
        let reader = StagedStreamReader {
            shared: Arc::clone(&shared),
            eof: false,
        };
        (
            sink,
            Self(Arc::new(Mutex::new(Some(SnapshotStreamRepr::Staged {
                shared,
                reader: Some(reader),
            })))),
        )
    }

    /// Drains any live staged snapshot stream to EOF off-actor into a completed
    /// local source (in-memory up to `ram_limit`, spilling to an unlinked
    /// private tempfile beyond that).
    ///
    /// Draining incrementally as chunks arrive keeps `max_staged_bytes`
    /// bounding unread socket backlog rather than capping total snapshot size,
    /// while keeping RAM bounded to `ram_limit`.
    pub fn finish_staging(&self) -> io::Result<()> {
        let (mut reader, ram_limit) = {
            let mut guard = self.0.lock().unwrap();
            match guard.as_mut() {
                Some(SnapshotStreamRepr::Staged { shared, reader }) => {
                    let ram_limit = shared.0.lock().unwrap().ram_limit;
                    let Some(reader) = reader.take() else {
                        return Ok(());
                    };
                    *guard = None;
                    (reader, ram_limit)
                }
                _ => return Ok(()),
            }
        };

        let mut mem: Vec<u8> = Vec::new();
        let mut spill: Option<std::fs::File> = None;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            if let Some(file) = spill.as_mut() {
                file.write_all(chunk)?;
            } else if mem.len().saturating_add(n) <= ram_limit {
                mem.extend_from_slice(chunk);
            } else {
                // Anonymous OS-backed tempfile: unlinked (`0600`) on Unix and
                // `FILE_FLAG_DELETE_ON_CLOSE` on Windows from creation.
                let mut file = tempfile::tempfile()?;
                if !mem.is_empty() {
                    file.write_all(&mem)?;
                    mem.clear();
                    mem.shrink_to_fit();
                }
                file.write_all(chunk)?;
                spill = Some(file);
            }
        }
        drop(reader);

        let completed: Box<dyn Read + Send> = match spill {
            Some(mut file) => {
                file.seek(SeekFrom::Start(0))?;
                Box::new(io::BufReader::with_capacity(64 * 1024, file))
            }
            None => Box::new(Cursor::new(mem)),
        };
        *self.0.lock().unwrap() = Some(SnapshotStreamRepr::Reader(completed));
        Ok(())
    }

    pub fn take(&self) -> Option<Box<dyn Read + Send>> {
        match self.0.lock().unwrap().take() {
            Some(SnapshotStreamRepr::Reader(reader)) => Some(reader),
            Some(SnapshotStreamRepr::Staged { mut reader, .. }) => {
                reader.take().map(|r| Box::new(r) as Box<dyn Read + Send>)
            }
            None => None,
        }
    }
}

struct StagingState {
    mem: VecDeque<Vec<u8>>,
    mem_pos: usize,
    mem_bytes: usize,
    spill_file: Option<std::fs::File>,
    spill_write_offset: u64,
    spill_read_offset: u64,
    ram_limit: usize,
    max_staged_bytes: usize,
    finished: bool,
    error: Option<String>,
    receiver_dropped: bool,
}

impl StagingState {
    fn clear_buffers(&mut self) {
        self.mem.clear();
        self.mem_pos = 0;
        self.mem_bytes = 0;
        self.spill_file = None;
        self.spill_write_offset = 0;
        self.spill_read_offset = 0;
    }

    fn unread_spill_bytes(&self) -> usize {
        self.spill_write_offset
            .saturating_sub(self.spill_read_offset) as usize
    }

    fn spill_chunk(&mut self, chunk: &[u8]) -> io::Result<()> {
        if self.spill_file.is_none() {
            // Anonymous OS-backed tempfile: unlinked (`0600`) on Unix and
            // `FILE_FLAG_DELETE_ON_CLOSE` on Windows from creation so I/O
            // errors or abrupt exit cannot leak terminal snapshots on disk.
            let mut file = tempfile::tempfile()?;
            while let Some(front) = self.mem.pop_front() {
                let start = std::mem::take(&mut self.mem_pos);
                let slice = &front[start..];
                if !slice.is_empty() {
                    file.write_all(slice)?;
                    self.spill_write_offset =
                        self.spill_write_offset.saturating_add(slice.len() as u64);
                }
            }
            self.mem_bytes = 0;
            self.spill_file = Some(file);
        }
        let file = self.spill_file.as_mut().unwrap();
        file.seek(SeekFrom::Start(self.spill_write_offset))?;
        file.write_all(chunk)?;
        self.spill_write_offset = self.spill_write_offset.saturating_add(chunk.len() as u64);
        Ok(())
    }
}

impl Drop for StagingState {
    fn drop(&mut self) {
        self.clear_buffers();
    }
}

/// Producer half of a staged [`SnapshotStream`]. Non-blocking for the socket
/// reader: buffers up to `ram_limit` bytes in memory, spills overflow to a
/// private `0600` temp file up to `max_staged_bytes`, and fails only this
/// attachment if staging overflows or errors.
pub struct SnapshotStreamSink {
    shared: Arc<(Mutex<StagingState>, Condvar)>,
}

impl SnapshotStreamSink {
    /// Pushes one chunk without blocking on the consumer. Returns `false` if
    /// the stream has already ended, its consumer dropped, or staging failed
    /// (in which case the caller should dispose of this sink).
    pub fn push(&self, chunk: Vec<u8>) -> bool {
        let mut state = self.shared.0.lock().unwrap();
        if state.receiver_dropped || state.finished || state.error.is_some() {
            return false;
        }
        if chunk.is_empty() {
            return true;
        }
        let next_staged = state
            .mem_bytes
            .saturating_add(state.unread_spill_bytes())
            .saturating_add(chunk.len());
        if next_staged > state.max_staged_bytes {
            state.clear_buffers();
            state.error = Some("snapshot stream staging limit exceeded".into());
            self.shared.1.notify_all();
            return false;
        }
        if state.spill_file.is_none()
            && state.mem_bytes.saturating_add(chunk.len()) <= state.ram_limit
        {
            state.mem_bytes += chunk.len();
            state.mem.push_back(chunk);
        } else if let Err(err) = state.spill_chunk(&chunk) {
            state.clear_buffers();
            state.error = Some(format!("snapshot stream staging failed: {err}"));
            self.shared.1.notify_all();
            return false;
        }
        self.shared.1.notify_one();
        true
    }

    pub fn finish(&self) {
        let mut state = self.shared.0.lock().unwrap();
        state.finished = true;
        self.shared.1.notify_all();
    }

    pub fn fail(&self, message: impl Into<String>) {
        let mut state = self.shared.0.lock().unwrap();
        if !state.finished && state.error.is_none() {
            state.clear_buffers();
            state.error = Some(message.into());
        }
        self.shared.1.notify_all();
    }

    pub fn staged_bytes(&self) -> usize {
        let state = self.shared.0.lock().unwrap();
        state.mem_bytes.saturating_add(state.unread_spill_bytes())
    }

    pub fn wait_until_staged_at_most(
        &self,
        max_bytes: usize,
        timeout: std::time::Duration,
    ) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut state = self.shared.0.lock().unwrap();
        loop {
            let staged = state.mem_bytes.saturating_add(state.unread_spill_bytes());
            if staged <= max_bytes {
                return true;
            }
            if state.receiver_dropped || state.finished || state.error.is_some() {
                return false;
            }
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return false;
            };
            let (next, _) = self.shared.1.wait_timeout(state, remaining).unwrap();
            state = next;
        }
    }

    #[cfg(test)]
    pub fn mem_bytes(&self) -> usize {
        self.shared.0.lock().unwrap().mem_bytes
    }

    #[cfg(test)]
    pub fn spilled_bytes(&self) -> usize {
        self.shared.0.lock().unwrap().unread_spill_bytes()
    }
}

impl Drop for SnapshotStreamSink {
    fn drop(&mut self) {
        let mut state = self.shared.0.lock().unwrap();
        if !state.finished && state.error.is_none() {
            state.clear_buffers();
            state.error = Some("snapshot stream interrupted".into());
            self.shared.1.notify_all();
        }
    }
}

struct StagedStreamReader {
    shared: Arc<(Mutex<StagingState>, Condvar)>,
    eof: bool,
}

impl Read for StagedStreamReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.eof {
            return Ok(0);
        }
        let mut state = self.shared.0.lock().unwrap();
        loop {
            if let Some(error) = state.error.clone() {
                self.eof = true;
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, error));
            }
            if let Some(front) = state.mem.front() {
                let avail = &front[state.mem_pos..];
                let n = avail.len().min(buf.len());
                buf[..n].copy_from_slice(&avail[..n]);
                let front_len = front.len();
                state.mem_pos += n;
                state.mem_bytes = state.mem_bytes.saturating_sub(n);
                if state.mem_pos == front_len {
                    state.mem.pop_front();
                    state.mem_pos = 0;
                }
                self.shared.1.notify_all();
                return Ok(n);
            }
            if state.spill_read_offset < state.spill_write_offset {
                let avail = (state.spill_write_offset - state.spill_read_offset)
                    .min(buf.len() as u64) as usize;
                let read_offset = state.spill_read_offset;
                let n = {
                    let file = state.spill_file.as_mut().unwrap();
                    file.seek(SeekFrom::Start(read_offset))?;
                    file.read(&mut buf[..avail])?
                };
                state.spill_read_offset = state.spill_read_offset.saturating_add(n as u64);
                if state.spill_read_offset == state.spill_write_offset {
                    if let Some(file) = state.spill_file.as_mut() {
                        let _ = file.set_len(0);
                    }
                    state.spill_read_offset = 0;
                    state.spill_write_offset = 0;
                }
                if n > 0 {
                    self.shared.1.notify_all();
                    return Ok(n);
                }
                self.eof = true;
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "staged snapshot spill file ended early",
                ));
            }
            if state.finished {
                self.eof = true;
                return Ok(0);
            }
            state = self.shared.1.wait(state).unwrap();
        }
    }
}

impl Drop for StagedStreamReader {
    fn drop(&mut self) {
        let mut state = self.shared.0.lock().unwrap();
        state.receiver_dropped = true;
        state.clear_buffers();
        self.shared.1.notify_all();
    }
}

pub const TERMINAL_QUEUE_CAPACITY: usize = 256;
pub const REMOTE_TERMINAL_QUEUE_CAPACITY: usize = 64;
pub const TERMINAL_QUEUE_MAX_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_CELL_PIXEL_SIZE: u16 = 1024;

/// Normalizes a client-reported cell size in device pixels.
/// Zero on either axis means unknown (keep the session's current cell size);
/// non-zero values clamp to `1..=1024` pixels per side.
pub fn normalize_cell_size(width: u16, height: u16) -> Option<(u16, u16)> {
    if width == 0 || height == 0 {
        None
    } else {
        Some((
            width.clamp(1, MAX_CELL_PIXEL_SIZE),
            height.clamp(1, MAX_CELL_PIXEL_SIZE),
        ))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputKind {
    Content { text: String },
    Edit,
    Submit,
    Cancel,
    Navigate,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Key { kind: InputKind },
    Paste { text: String },
    Composing { composing: bool },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TerminalController {
    #[default]
    Desktop,
    HostDesktop,
    Browser {
        channel: u64,
        name: String,
    },
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryHold {
    pub count: usize,
    pub reason: DeliveryReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryReason {
    InferredDraft { action: String },
    NativeDraft,
    NeedsYou,
    Unsubmitted,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TerminalMetadata {
    #[serde(default)]
    pub delivery: Option<DeliveryHold>,
    pub title: String,
    pub live_cwd: Option<PathBuf>,
    pub link_cwd: Option<PathBuf>,
    pub cols: u16,
    pub rows: u16,
    pub controller: TerminalController,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct GraphicsAck {
    pub subscriber_id: u64,
    pub fence_id: u64,
    pub reply_bytes: Vec<u8>,
    pub cursor_advance: Option<(u32, u16)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RawStaticImageFormat {
    Png,
    Rgb,
    Rgba,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RawStaticCompression {
    None,
    Zlib,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RawStaticGraphicsOp {
    Image {
        image_id: u32,
        image_number: u32,
        format: RawStaticImageFormat,
        width: u32,
        height: u32,
        compression: RawStaticCompression,
        data: SharedBytes,
        placement: Option<crate::companion::TerminalImagePlacement>,
    },
    Place {
        image_id: u32,
        image_number: u32,
        placement: crate::companion::TerminalImagePlacement,
    },
    Delete {
        selector: crate::companion::TerminalGraphicsDelete,
        free_data: bool,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawStaticGraphicsFrame {
    pub screen: crate::companion::TerminalScreen,
    pub op: RawStaticGraphicsOp,
}

impl std::fmt::Debug for RawStaticGraphicsOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Image {
                image_id,
                image_number,
                format,
                width,
                height,
                compression,
                data,
                placement,
            } => f
                .debug_struct("Image")
                .field("image_id", image_id)
                .field("image_number", image_number)
                .field("format", format)
                .field("width", width)
                .field("height", height)
                .field("compression", compression)
                .field("bytes", &data.len())
                .field("placement", placement)
                .finish(),
            Self::Place {
                image_id,
                image_number,
                placement,
            } => f
                .debug_struct("Place")
                .field("image_id", image_id)
                .field("image_number", image_number)
                .field("placement", placement)
                .finish(),
            Self::Delete {
                selector,
                free_data,
            } => f
                .debug_struct("Delete")
                .field("selector", selector)
                .field("free_data", free_data)
                .finish(),
        }
    }
}

impl std::fmt::Debug for RawStaticGraphicsFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawStaticGraphicsFrame")
            .field("screen", &self.screen)
            .field("op", &self.op)
            .finish()
    }
}

impl RawStaticGraphicsFrame {
    pub fn byte_len(&self) -> usize {
        match &self.op {
            RawStaticGraphicsOp::Image { data, .. } => data.len(),
            RawStaticGraphicsOp::Place { .. } | RawStaticGraphicsOp::Delete { .. } => 0,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaticGraphicsOp {
    PutImage {
        image_id: u32,
        image_number: u32,
        width: u32,
        height: u32,
        png: SharedBytes,
        placement: Option<crate::companion::TerminalImagePlacement>,
    },
    Place {
        image_id: u32,
        image_number: u32,
        placement: crate::companion::TerminalImagePlacement,
    },
    Delete {
        selector: crate::companion::TerminalGraphicsDelete,
        free_data: bool,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticGraphicsFrame {
    pub screen: crate::companion::TerminalScreen,
    pub op: StaticGraphicsOp,
}

impl std::fmt::Debug for StaticGraphicsOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PutImage {
                image_id,
                image_number,
                width,
                height,
                png,
                placement,
            } => f
                .debug_struct("PutImage")
                .field("image_id", image_id)
                .field("image_number", image_number)
                .field("width", width)
                .field("height", height)
                .field("png_bytes", &png.len())
                .field("placement", placement)
                .finish(),
            Self::Place {
                image_id,
                image_number,
                placement,
            } => f
                .debug_struct("Place")
                .field("image_id", image_id)
                .field("image_number", image_number)
                .field("placement", placement)
                .finish(),
            Self::Delete {
                selector,
                free_data,
            } => f
                .debug_struct("Delete")
                .field("selector", selector)
                .field("free_data", free_data)
                .finish(),
        }
    }
}

impl std::fmt::Debug for StaticGraphicsFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticGraphicsFrame")
            .field("screen", &self.screen)
            .field("op", &self.op)
            .finish()
    }
}

impl StaticGraphicsFrame {
    pub fn byte_len(&self) -> usize {
        match &self.op {
            StaticGraphicsOp::PutImage { png, .. } => png.len(),
            StaticGraphicsOp::Place { .. } | StaticGraphicsOp::Delete { .. } => 0,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub enum TerminalFrame {
    GraphicsSync {
        fence_id: u64,
        report_cursor: bool,
    },
    Output {
        seq: u64,
        bytes: SharedBytes,
    },
    Graphics {
        seq: u64,
        graphics: StaticGraphicsFrame,
    },
    RawStaticGraphics {
        seq: u64,
        raw: RawStaticGraphicsFrame,
    },
    Resized {
        seq: u64,
        cols: u16,
        rows: u16,
        #[serde(default)]
        cell_width: u16,
        #[serde(default)]
        cell_height: u16,
        controller: TerminalController,
    },
    Resync,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalSnapshotActivity {
    pub output_seq: u64,
    pub tui_ready_seq: u64,
    pub first_paint_seq: u64,
    pub paint_seq: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SnapshotFormat {
    #[default]
    Vt,
    GhosttyBinary,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TerminalSnapshot {
    #[serde(default)]
    pub graphics_owner: bool,
    #[serde(default)]
    pub remote_graphics: bool,
    pub seq: u64,
    #[serde(default)]
    pub activity: Option<TerminalSnapshotActivity>,
    #[serde(default)]
    pub format: SnapshotFormat,
    /// True when the daemon could not serialize the terminal state at `seq`
    /// (for example while an unfinished VT sequence exceeds the continuation
    /// retention cap). Mirrors must keep any prior synced view and wait for
    /// the subsequent `TerminalFrame::Resync` once the parser returns to ground.
    #[serde(default)]
    pub unavailable: bool,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub cell_width: u16,
    #[serde(default)]
    pub cell_height: u16,
    pub controller: TerminalController,
    #[serde(default)]
    pub title_stack: Vec<Option<String>>,
    pub bytes: Vec<u8>,
    #[serde(skip, default)]
    pub stream: Option<SnapshotStream>,
    pub unfinished_len: usize,
    pub preceding_char: Option<char>,
}

impl TerminalSnapshot {
    /// Finishes receiving any live staged snapshot stream off-actor so the
    /// subsequent decode reads only already-staged RAM or spill-file bytes.
    pub fn finish_staging(&self) -> io::Result<()> {
        if let Some(stream) = self.stream.as_ref() {
            stream.finish_staging()?;
        }
        Ok(())
    }

    /// Takes the snapshot body as a `Read + Send` stream, consuming `stream`
    /// when present and otherwise reading from `bytes`.
    pub fn take_reader(&mut self) -> Box<dyn Read + Send> {
        if let Some(reader) = self.stream.as_ref().and_then(SnapshotStream::take) {
            self.stream = None;
            reader
        } else {
            Box::new(Cursor::new(std::mem::take(&mut self.bytes)))
        }
    }

    /// Consumes the snapshot body into a `Read + Send` stream.
    pub fn into_reader(mut self) -> Box<dyn Read + Send> {
        self.take_reader()
    }

    /// Drains any streaming body into `self.bytes` and returns a slice of the
    /// complete snapshot payload.
    pub fn collect_bytes(&mut self) -> io::Result<&[u8]> {
        if let Some(mut reader) = self.stream.as_ref().and_then(SnapshotStream::take) {
            self.stream = None;
            self.bytes.clear();
            reader.read_to_end(&mut self.bytes)?;
        }
        Ok(&self.bytes)
    }
}

pub type FrameSink = Box<dyn Fn(Option<TerminalFrame>) -> bool + Send + Sync>;

pub trait TerminalSubscription: Send {
    fn recv(&mut self) -> Result<TerminalFrame, ClientError>;
    fn cancellation(&self) -> std::sync::Arc<dyn Fn() + Send + Sync>;
    /// Optional push-delivery hook: drains any buffered frames into `sink`
    /// (`Some(frame)` per frame, `None` on stream close), forwards future
    /// frames directly to `sink`, and returns `true` so callers do not need a
    /// dedicated blocking reader thread.
    fn install_sink(&mut self, _sink: FrameSink) -> bool {
        false
    }
}

pub struct TerminalAttachment {
    pub subscriber_id: u64,
    pub snapshot: TerminalSnapshot,
    pub frames: Box<dyn TerminalSubscription>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TerminalPalette {
    pub background: [u8; 3],
    pub foreground: [u8; 3],
    pub cursor: [u8; 3],
    pub cursor_accent: [u8; 3],
    pub selection: [u8; 3],
    pub ansi: [[u8; 3]; 16],
}

pub fn shell_quote_path(path: &str) -> String {
    if !path.chars().any(needs_quoting) {
        return path.to_owned();
    }
    format!("'{}'", path.replace('\'', "'\\''"))
}

pub fn format_pasted_paths(paths: &[String]) -> String {
    paths
        .iter()
        .map(|path| shell_quote_path(path))
        .collect::<Vec<_>>()
        .join(" ")
}

fn needs_quoting(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '!' | '"'
                | '#'
                | '$'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | ';'
                | '<'
                | '>'
                | '?'
                | '['
                | '\\'
                | ']'
                | '^'
                | '`'
                | '{'
                | '|'
                | '}'
                | '~'
        )
}

pub trait TerminalLifecycle: Send + Sync {
    fn event(&self, event: super::ClientEvent);
}

impl std::fmt::Debug for TerminalFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TerminalFrame([redacted])")
    }
}
impl std::fmt::Debug for TerminalSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TerminalSnapshot([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_bytes_shares_allocation_and_matches_vec_serde() {
        let raw = vec![1u8, 2, 3, 4, 5, 6];
        let orig_ptr = raw.as_ptr();
        let shared = SharedBytes::from(raw.clone());
        assert_eq!(shared, raw);
        assert_eq!(shared, b"\x01\x02\x03\x04\x05\x06");

        let owned = SharedBytes::from(raw);
        assert_eq!(owned.as_ptr(), orig_ptr);
        let frame = TerminalFrame::Output {
            seq: 7,
            bytes: owned,
        };
        let cloned = frame.clone();
        match (frame, cloned) {
            (
                TerminalFrame::Output { seq: s1, bytes: b1 },
                TerminalFrame::Output { seq: s2, bytes: b2 },
            ) => {
                assert_eq!((s1, s2), (7, 7));
                assert!(b1.ptr_eq(&b2));
                assert_eq!(b1.as_ptr(), orig_ptr);
                drop(b2);
                let recovered = b1.into_vec();
                assert_eq!(recovered.as_ptr(), orig_ptr);
            }
            _ => unreachable!(),
        }

        let from_slice = SharedBytes::from(&b"hello"[..]);
        let from_slice_clone = from_slice.clone();
        assert!(from_slice.ptr_eq(&from_slice_clone));

        let vec_json = serde_json::to_string(&vec![10u8, 20, 30]).unwrap();
        let shared_json = serde_json::to_string(&SharedBytes::from(vec![10u8, 20, 30])).unwrap();
        assert_eq!(shared_json, vec_json);
        let decoded: SharedBytes = serde_json::from_str(&shared_json).unwrap();
        assert_eq!(decoded, b"\x0a\x14\x1e");
    }

    #[test]
    fn normalize_cell_size_clamps_and_rejects_zero() {
        assert_eq!(normalize_cell_size(0, 0), None);
        assert_eq!(normalize_cell_size(0, 32), None);
        assert_eq!(normalize_cell_size(16, 0), None);
        assert_eq!(normalize_cell_size(16, 32), Some((16, 32)));
        assert_eq!(normalize_cell_size(5000, 12), Some((1024, 12)));
    }
}
