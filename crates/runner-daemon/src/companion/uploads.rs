use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use runner_core::attachments::{sanitize_upload_filename, MAX_SAFE_NAME_BYTES};
use runner_core::attachments::{
    MAX_UPLOAD_BATCH_BYTES, MAX_UPLOAD_FILES, MAX_UPLOAD_FILE_BYTES, UPLOAD_CHUNK_SIZE,
};
use runner_core::companion::{
    ErrorCode, UploadCancelRequest, UploadChunkRequest, UploadStartRequest, UploadStartResult,
};
use runner_core::wsl_paths::{host_to_linux_path, ExecutionTarget};
use tokio_util::sync::CancellationToken;

use super::core::{Failure, Result};

pub const MAX_HOST_STAGING_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_TERMINAL_STORAGE_BYTES: u64 = 256 * 1024 * 1024;
pub const STAGING_IDLE_TTL: Duration = Duration::from_secs(5 * 60);
pub const TERMINAL_COMMIT_EXPIRY: Duration = Duration::from_secs(30);
pub const TERMINAL_RETENTION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
pub const STAGING_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
pub const TERMINAL_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

const MAX_WIRE_NAME_BYTES: usize = 4096;
const MAX_MEDIA_TYPE_BYTES: usize = 256;

pub const ERR_HOST_BUSY: &str = "Host upload capacity is busy.";
pub const ERR_CONTROL_LOST: &str = "Terminal control was lost.";
pub const ERR_NOT_ATTACHED: &str = "Attach the terminal before uploading.";
pub const ERR_TERMINAL_NOT_RUNNING: &str = "The session has no live terminal.";
pub const ERR_UPLOAD_TIMED_OUT: &str = "Upload paste timed out.";
pub const ERR_UPLOAD_CANCELLED: &str = "Upload was cancelled.";
pub const ERR_INPUT_QUEUE_FULL: &str = "The terminal input queue is full.";
pub const ERR_WSL_PATH_FAILED: &str = "Could not translate staged file path for WSL2.";
pub const ERR_WRONG_CHANNEL: &str = "Upload does not belong to this channel.";

#[derive(Clone, Copy, Debug)]
pub struct ClockNow {
    pub mono: Duration,
    pub wall: SystemTime,
}

#[derive(Clone)]
pub struct UploadClock(Arc<dyn Fn() -> ClockNow + Send + Sync>);

impl Default for UploadClock {
    fn default() -> Self {
        let origin = Instant::now();
        Self(Arc::new(move || ClockNow {
            mono: origin.elapsed(),
            wall: SystemTime::now(),
        }))
    }
}

impl UploadClock {
    #[cfg(test)]
    pub fn custom(f: impl Fn() -> ClockNow + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn now(&self) -> ClockNow {
        (self.0)()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalBinding {
    pub session_id: String,
    pub terminal_instance_id: u64,
    pub controller_revision: u64,
}

#[derive(Clone, Debug)]
enum EntryState {
    Opening { cancel_requested: bool },
    Receiving,
    WritingChunk { cancel_requested: bool },
    Claimed { batch_id: u64 },
}

#[derive(Clone, Debug)]
struct StagedEntry {
    channel: u64,
    name: String,
    size: u64,
    received: u64,
    media_type: Option<String>,
    terminal_binding: Option<TerminalBinding>,
    part_path: PathBuf,
    last_activity: Duration,
    state: EntryState,
}

#[derive(Default, Debug)]
struct ChannelQuota {
    slots: usize,
    bytes: u64,
}

#[derive(Debug)]
struct PendingBatch {
    channel: u64,
    session_id: Option<String>,
    upload_ids: Vec<String>,
    cancelled: bool,
    committing: bool,
}

#[derive(Clone, Debug)]
struct CommittedEntry {
    session_id: String,
    dir_path: PathBuf,
    bytes: u64,
    committed_at: SystemTime,
    seq: u64,
}

#[derive(Default)]
struct StoreState {
    entries: HashMap<String, StagedEntry>,
    channels: HashMap<u64, ChannelQuota>,
    host_staging_bytes: u64,
    pending_batches: HashMap<u64, PendingBatch>,
    next_batch_id: u64,
    committed: HashMap<String, CommittedEntry>,
    terminal_total_bytes: u64,
    next_commit_seq: u64,
}

#[cfg(test)]
pub type AfterRenameHook = Arc<dyn Fn(usize, &Path) -> io::Result<()> + Send + Sync>;

#[cfg(test)]
#[derive(Default)]
pub struct UploadTestHooks {
    pub after_rename: Option<AfterRenameHook>,
    pub mission_after_prepare: Option<AfterRenameHook>,
    pub before_admit: Option<Arc<dyn Fn() + Send + Sync>>,
    pub force_open_error: bool,
    pub force_copy_error: bool,
    pub force_wsl_translation_error: bool,
    pub terminal_storage_cap: Option<u64>,
}

pub struct ClaimedUploadItem {
    pub upload_id: String,
    pub name: String,
    pub size: u64,
    pub media_type: Option<String>,
    pub part_path: PathBuf,
}

pub struct ClaimedPasteBatch {
    pub batch_id: u64,
    pub binding: TerminalBinding,
    pub items: Vec<ClaimedUploadItem>,
}

pub struct ClaimedMissionBatch {
    pub batch_id: u64,
    pub items: Vec<ClaimedUploadItem>,
}

pub struct PreparedPasteFiles {
    pub destinations: Vec<PathBuf>,
    pub committed_records: Vec<(String, PathBuf, u64)>,
    pub formatted_paths: String,
}

/// Filesystem work returned by `finish_admit` so commit metadata writes and
/// 256 MiB eviction run after `terminal_control` has been released.
pub struct AdmitPostWork {
    pub committed_at: SystemTime,
    pub committed_ulids: Vec<String>,
    pub evicted_dirs: Vec<(String, PathBuf)>,
}

pub struct UploadStore {
    root: PathBuf,
    clock: Mutex<UploadClock>,
    state: Mutex<StoreState>,
    #[cfg(test)]
    hooks: Mutex<UploadTestHooks>,
}

impl UploadStore {
    pub fn new(app_data_dir: &Path) -> Self {
        Self::with_clock(app_data_dir, UploadClock::default())
    }

    pub fn with_clock(app_data_dir: &Path, clock: UploadClock) -> Self {
        let store = Self {
            root: app_data_dir.join("remote-uploads"),
            clock: Mutex::new(clock),
            state: Mutex::new(StoreState::default()),
            #[cfg(test)]
            hooks: Mutex::new(UploadTestHooks::default()),
        };
        store.startup_cleanup();
        store
    }

    #[cfg(test)]
    pub fn set_clock(&self, clock: UploadClock) {
        *self.clock.lock().unwrap() = clock;
    }

    #[cfg(test)]
    pub fn with_hooks(&self, f: impl FnOnce(&mut UploadTestHooks)) {
        f(&mut self.hooks.lock().unwrap());
    }

    #[cfg(test)]
    pub fn staging_usage(&self) -> (usize, u64) {
        let state = self.state.lock().unwrap();
        (state.entries.len(), state.host_staging_bytes)
    }

    #[cfg(test)]
    pub fn channel_staging_usage(&self, channel: u64) -> (usize, u64) {
        let state = self.state.lock().unwrap();
        state
            .channels
            .get(&channel)
            .map(|q| (q.slots, q.bytes))
            .unwrap_or((0, 0))
    }

    #[cfg(test)]
    pub fn terminal_storage_bytes(&self) -> u64 {
        self.state.lock().unwrap().terminal_total_bytes
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.root.join("staging")
    }

    pub fn terminal_dir(&self) -> PathBuf {
        self.root.join("terminal")
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.root.join("meta")
    }

    pub fn now(&self) -> ClockNow {
        self.clock.lock().unwrap().now()
    }

    pub fn startup_cleanup(&self) {
        let staging = self.staging_dir();
        if fs::symlink_metadata(&staging).is_ok_and(|meta| meta.file_type().is_dir()) {
            if let Err(error) = fs::remove_dir_all(&staging) {
                log::warn!("wipe remote upload staging on startup: {error}");
            }
        }
        self.scan_existing_terminal_uploads();
        self.sweep_terminal();
    }

    pub fn start_sweepers(self: &Arc<Self>, cancel: CancellationToken) {
        let store = Arc::clone(self);
        tokio::spawn(async move {
            let mut staging_tick = tokio::time::interval(STAGING_SWEEP_INTERVAL);
            staging_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            staging_tick.tick().await;
            let mut terminal_tick = tokio::time::interval(TERMINAL_SWEEP_INTERVAL);
            terminal_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            terminal_tick.tick().await;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = staging_tick.tick() => {
                        let store = Arc::clone(&store);
                        let _ = tokio::task::spawn_blocking(move || store.sweep_staging()).await;
                    }
                    _ = terminal_tick.tick() => {
                        let store = Arc::clone(&store);
                        let _ = tokio::task::spawn_blocking(move || store.sweep_terminal()).await;
                    }
                }
            }
        });
    }

    fn max_terminal_storage_bytes(&self) -> u64 {
        #[cfg(test)]
        if let Some(cap) = self.hooks.lock().unwrap().terminal_storage_cap {
            return cap;
        }
        MAX_TERMINAL_STORAGE_BYTES
    }

    fn scan_existing_terminal_uploads(&self) {
        let terminal_dir = self.terminal_dir();
        let Ok(sessions) = fs::read_dir(&terminal_dir) else {
            return;
        };
        let mut discovered = Vec::new();
        for session_entry in sessions.flatten() {
            if !session_entry
                .file_type()
                .is_ok_and(|ft| ft.is_dir() && !ft.is_symlink())
            {
                continue;
            }
            let session_path = session_entry.path();
            let Some(session_id) = session_entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !valid_session_path_component(&session_id) {
                continue;
            }
            let Ok(ulids) = fs::read_dir(&session_path) else {
                continue;
            };
            for ulid_entry in ulids.flatten() {
                if !ulid_entry
                    .file_type()
                    .is_ok_and(|ft| ft.is_dir() && !ft.is_symlink())
                {
                    continue;
                }
                let Some(ulid) = ulid_entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Ok(parsed_ulid) = ulid::Ulid::from_str(&ulid) else {
                    continue;
                };
                let ulid_path = ulid_entry.path();
                let bytes = measure_ulid_dir_bytes(&ulid_path);
                let committed_at = self
                    .read_commit_timestamp(&session_id, &ulid)
                    .unwrap_or_else(|| {
                        UNIX_EPOCH + Duration::from_millis(parsed_ulid.timestamp_ms())
                    });
                discovered.push((session_id.clone(), ulid, ulid_path, bytes, committed_at));
            }
        }
        discovered.sort_by(|a, b| a.4.cmp(&b.4).then_with(|| a.1.cmp(&b.1)));
        let mut state = self.state.lock().unwrap();
        state.committed.clear();
        state.terminal_total_bytes = 0;
        for (session_id, ulid, dir_path, bytes, committed_at) in discovered {
            state.next_commit_seq = state.next_commit_seq.wrapping_add(1);
            let seq = state.next_commit_seq;
            let key = committed_key(&session_id, &ulid);
            state.terminal_total_bytes = state.terminal_total_bytes.saturating_add(bytes);
            state.committed.insert(
                key,
                CommittedEntry {
                    session_id,
                    dir_path,
                    bytes,
                    committed_at,
                    seq,
                },
            );
        }
    }

    pub fn start(
        &self,
        channel: u64,
        request: UploadStartRequest,
        terminal_binding: Option<TerminalBinding>,
    ) -> Result<UploadStartResult> {
        if request.size > MAX_UPLOAD_FILE_BYTES {
            return Err(Failure(
                ErrorCode::BadRequest,
                "Upload exceeds the 10 MiB file limit.",
                None,
            ));
        }
        if request.name.len() > MAX_WIRE_NAME_BYTES {
            return Err(Failure(
                ErrorCode::BadRequest,
                "Upload filename is too long.",
                None,
            ));
        }
        if request
            .media_type
            .as_ref()
            .is_some_and(|m| m.len() > MAX_MEDIA_TYPE_BYTES)
        {
            return Err(Failure(
                ErrorCode::BadRequest,
                "Upload mediaType is too long.",
                None,
            ));
        }

        let upload_id = ulid::Ulid::new().to_string();
        let part_path = self.staging_dir().join(format!("{upload_id}.part"));
        let now = self.now().mono;

        {
            let mut state = self.state.lock().unwrap();
            let channel_quota = state.channels.get(&channel);
            let cur_slots = channel_quota.map_or(0, |q| q.slots);
            let cur_bytes = channel_quota.map_or(0, |q| q.bytes);
            if cur_slots >= MAX_UPLOAD_FILES
                || cur_bytes.saturating_add(request.size) > MAX_UPLOAD_BATCH_BYTES
                || state.host_staging_bytes.saturating_add(request.size) > MAX_HOST_STAGING_BYTES
            {
                return Err(Failure(ErrorCode::Failed, ERR_HOST_BUSY, None));
            }
            let entry_quota = state.channels.entry(channel).or_default();
            entry_quota.slots += 1;
            entry_quota.bytes += request.size;
            state.host_staging_bytes += request.size;
            state.entries.insert(
                upload_id.clone(),
                StagedEntry {
                    channel,
                    name: request.name,
                    size: request.size,
                    received: 0,
                    media_type: request.media_type,
                    terminal_binding,
                    part_path: part_path.clone(),
                    last_activity: now,
                    state: EntryState::Opening {
                        cancel_requested: false,
                    },
                },
            );
        }

        let open_result: io::Result<()> = (|| {
            #[cfg(test)]
            if self.hooks.lock().unwrap().force_open_error {
                return Err(io::Error::other("injected staging open failure"));
            }
            ensure_private_dir(&self.root)?;
            ensure_private_dir(&self.staging_dir())?;
            let _file = create_private_file(&part_path)?;
            Ok(())
        })();

        match open_result {
            Ok(()) => {
                let mut remove_path = None;
                {
                    let mut state = self.state.lock().unwrap();
                    if let Some(entry) = state.entries.get_mut(&upload_id) {
                        if matches!(
                            entry.state,
                            EntryState::Opening {
                                cancel_requested: true
                            }
                        ) {
                            remove_path = Some(entry.part_path.clone());
                            remove_entry_and_release_quota(&mut state, &upload_id);
                        } else {
                            entry.state = EntryState::Receiving;
                            entry.last_activity = self.now().mono;
                        }
                    } else {
                        remove_path = Some(part_path);
                    }
                }
                if let Some(path) = remove_path {
                    let _ = fs::remove_file(path);
                    return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
                }
                Ok(UploadStartResult {
                    upload_id,
                    chunk_size: UPLOAD_CHUNK_SIZE as u32,
                })
            }
            Err(error) => {
                log::warn!(
                    "create remote upload staging file {}: {error}",
                    part_path.display()
                );
                let _ = fs::remove_file(&part_path);
                let mut state = self.state.lock().unwrap();
                remove_entry_and_release_quota(&mut state, &upload_id);
                Err(Failure(
                    ErrorCode::Failed,
                    "The host could not create a staging file for the upload.",
                    None,
                ))
            }
        }
    }

    pub fn chunk(&self, channel: u64, request: UploadChunkRequest) -> Result<()> {
        let len = request.data.0.len();
        if len == 0 || len > UPLOAD_CHUNK_SIZE {
            return Err(Failure(
                ErrorCode::BadRequest,
                "Upload chunk size must be between 1 and 65536 bytes.",
                None,
            ));
        }

        let part_path = {
            let mut state = self.state.lock().unwrap();
            let Some(entry) = state.entries.get_mut(&request.upload_id) else {
                return Err(Failure(ErrorCode::NotFound, "Upload not found.", None));
            };
            if entry.channel != channel {
                return Err(Failure(ErrorCode::Failed, ERR_WRONG_CHANNEL, None));
            }
            match entry.state {
                EntryState::Receiving => {}
                EntryState::Opening { .. } | EntryState::WritingChunk { .. } => {
                    return Err(Failure(
                        ErrorCode::BadRequest,
                        "Upload chunks must be sent sequentially.",
                        None,
                    ));
                }
                EntryState::Claimed { .. } => {
                    return Err(Failure(
                        ErrorCode::BadRequest,
                        "Upload is already being committed.",
                        None,
                    ));
                }
            }
            if request.offset != entry.received {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload chunk offset is out of order.",
                    None,
                ));
            }
            let Some(next_received) = entry.received.checked_add(len as u64) else {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload chunk exceeds declared size.",
                    None,
                ));
            };
            if next_received > entry.size {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload chunk exceeds declared size.",
                    None,
                ));
            }
            entry.state = EntryState::WritingChunk {
                cancel_requested: false,
            };
            entry.part_path.clone()
        };

        let write_result: io::Result<()> = (|| {
            let mut file = OpenOptions::new().write(true).open(&part_path)?;
            file.seek(SeekFrom::Start(request.offset))?;
            file.write_all(&request.data.0)?;
            Ok(())
        })();

        let now = self.now().mono;
        let mut remove_path = None;
        let outcome = {
            let mut state = self.state.lock().unwrap();
            match state.entries.get_mut(&request.upload_id) {
                Some(entry) => {
                    let cancelled = matches!(
                        entry.state,
                        EntryState::WritingChunk {
                            cancel_requested: true
                        }
                    );
                    if cancelled {
                        remove_path = Some(entry.part_path.clone());
                        remove_entry_and_release_quota(&mut state, &request.upload_id);
                        Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None))
                    } else if let Err(error) = write_result {
                        log::warn!(
                            "write remote upload chunk {}: {error}",
                            entry.part_path.display()
                        );
                        entry.state = EntryState::Receiving;
                        Err(Failure(
                            ErrorCode::Failed,
                            "The host could not write the upload chunk.",
                            None,
                        ))
                    } else {
                        entry.received += len as u64;
                        entry.last_activity = now;
                        entry.state = EntryState::Receiving;
                        Ok(())
                    }
                }
                None => Err(Failure(ErrorCode::NotFound, "Upload not found.", None)),
            }
        };
        if let Some(path) = remove_path {
            let _ = fs::remove_file(path);
        }
        outcome
    }

    pub fn cancel(&self, channel: u64, request: UploadCancelRequest) -> Result<()> {
        let mut remove_path = None;
        {
            let mut state = self.state.lock().unwrap();
            let Some(entry) = state.entries.get_mut(&request.upload_id) else {
                return Ok(());
            };
            if entry.channel != channel {
                return Err(Failure(ErrorCode::Failed, ERR_WRONG_CHANNEL, None));
            }
            match entry.state {
                EntryState::Receiving => {
                    remove_path = Some(entry.part_path.clone());
                    remove_entry_and_release_quota(&mut state, &request.upload_id);
                }
                EntryState::Opening {
                    ref mut cancel_requested,
                }
                | EntryState::WritingChunk {
                    ref mut cancel_requested,
                } => {
                    *cancel_requested = true;
                }
                EntryState::Claimed { batch_id } => {
                    if let Some(batch) = state.pending_batches.get_mut(&batch_id) {
                        if !batch.committing {
                            batch.cancelled = true;
                        }
                    }
                }
            }
        }
        if let Some(path) = remove_path {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }

    pub fn cancel_channel_detach(&self, channel: u64) -> Vec<PathBuf> {
        let mut remove_paths = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            let mut to_remove = Vec::new();
            for (id, entry) in state.entries.iter_mut() {
                if entry.channel != channel {
                    continue;
                }
                match entry.state {
                    EntryState::Receiving => {
                        remove_paths.push(entry.part_path.clone());
                        to_remove.push(id.clone());
                    }
                    EntryState::Opening {
                        ref mut cancel_requested,
                    }
                    | EntryState::WritingChunk {
                        ref mut cancel_requested,
                    } => {
                        *cancel_requested = true;
                    }
                    EntryState::Claimed { .. } => {}
                }
            }
            for id in to_remove {
                remove_entry_and_release_quota(&mut state, &id);
            }
            for batch in state.pending_batches.values_mut() {
                if batch.channel == channel && !batch.committing {
                    batch.cancelled = true;
                }
            }
        }
        remove_paths
    }

    pub fn cancel_channel(&self, channel: u64) {
        for path in self.cancel_channel_detach(channel) {
            let _ = fs::remove_file(path);
        }
    }

    pub fn cancel_all_staging(&self) {
        let mut remove_paths = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            let mut to_remove = Vec::new();
            for (id, entry) in state.entries.iter_mut() {
                match entry.state {
                    EntryState::Receiving => {
                        remove_paths.push(entry.part_path.clone());
                        to_remove.push(id.clone());
                    }
                    EntryState::Opening {
                        ref mut cancel_requested,
                    }
                    | EntryState::WritingChunk {
                        ref mut cancel_requested,
                    } => {
                        *cancel_requested = true;
                    }
                    EntryState::Claimed { .. } => {}
                }
            }
            for id in to_remove {
                remove_entry_and_release_quota(&mut state, &id);
            }
            for batch in state.pending_batches.values_mut() {
                if !batch.committing {
                    batch.cancelled = true;
                }
            }
        }
        for path in remove_paths {
            let _ = fs::remove_file(path);
        }
    }

    pub fn claim_paste_batch(
        &self,
        channel: u64,
        session: &str,
        upload_ids: &[String],
    ) -> Result<ClaimedPasteBatch> {
        if upload_ids.is_empty() || upload_ids.len() > MAX_UPLOAD_FILES {
            return Err(Failure(
                ErrorCode::BadRequest,
                "Terminal paste requires between 1 and 8 uploads.",
                None,
            ));
        }
        if !valid_session_path_component(session) {
            return Err(Failure(ErrorCode::BadRequest, "Invalid session id.", None));
        }
        let mut seen = HashSet::with_capacity(upload_ids.len());
        for id in upload_ids {
            if !seen.insert(id.as_str()) {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload list contains duplicate ids.",
                    None,
                ));
            }
        }

        let mut state = self.state.lock().unwrap();
        let mut total_bytes: u64 = 0;
        let mut expected_binding: Option<TerminalBinding> = None;

        for id in upload_ids {
            let Some(entry) = state.entries.get(id) else {
                return Err(Failure(ErrorCode::NotFound, "Upload not found.", None));
            };
            if entry.channel != channel {
                return Err(Failure(ErrorCode::Failed, ERR_WRONG_CHANNEL, None));
            }
            if !matches!(entry.state, EntryState::Receiving) {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload is not ready to commit.",
                    None,
                ));
            }
            if entry.received != entry.size {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload is incomplete.",
                    None,
                ));
            }
            let Some(binding) = &entry.terminal_binding else {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload is not bound to a terminal session.",
                    None,
                ));
            };
            if binding.session_id != session {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload is bound to a different terminal session.",
                    None,
                ));
            }
            match &expected_binding {
                None => expected_binding = Some(binding.clone()),
                Some(first) if first != binding => {
                    return Err(Failure(ErrorCode::Failed, ERR_CONTROL_LOST, None));
                }
                Some(_) => {}
            }
            total_bytes = total_bytes.saturating_add(entry.size);
            if total_bytes > MAX_UPLOAD_BATCH_BYTES {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload batch exceeds the 32 MiB limit.",
                    None,
                ));
            }
        }

        let binding = expected_binding.expect("non-empty upload_ids validated above");
        state.next_batch_id = state.next_batch_id.wrapping_add(1);
        let batch_id = state.next_batch_id;
        let mut items = Vec::with_capacity(upload_ids.len());
        for id in upload_ids {
            let entry = state.entries.get_mut(id).unwrap();
            entry.state = EntryState::Claimed { batch_id };
            items.push(ClaimedUploadItem {
                upload_id: id.clone(),
                name: entry.name.clone(),
                size: entry.size,
                media_type: entry.media_type.clone(),
                part_path: entry.part_path.clone(),
            });
        }
        state.pending_batches.insert(
            batch_id,
            PendingBatch {
                channel,
                session_id: Some(session.to_owned()),
                upload_ids: upload_ids.to_vec(),
                cancelled: false,
                committing: false,
            },
        );
        Ok(ClaimedPasteBatch {
            batch_id,
            binding,
            items,
        })
    }

    pub fn claim_mission_batch(
        &self,
        channel: u64,
        upload_ids: &[String],
    ) -> Result<ClaimedMissionBatch> {
        if upload_ids.is_empty() || upload_ids.len() > MAX_UPLOAD_FILES {
            return Err(Failure(
                ErrorCode::BadRequest,
                "Mission post requires between 1 and 8 uploads.",
                None,
            ));
        }
        let mut seen = HashSet::with_capacity(upload_ids.len());
        for id in upload_ids {
            if !seen.insert(id.as_str()) {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload list contains duplicate ids.",
                    None,
                ));
            }
        }

        let mut state = self.state.lock().unwrap();
        let mut total_bytes: u64 = 0;

        for id in upload_ids {
            let Some(entry) = state.entries.get(id) else {
                return Err(Failure(ErrorCode::NotFound, "Upload not found.", None));
            };
            if entry.channel != channel {
                return Err(Failure(ErrorCode::Failed, ERR_WRONG_CHANNEL, None));
            }
            if !matches!(entry.state, EntryState::Receiving) {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload is not ready to commit.",
                    None,
                ));
            }
            if entry.received != entry.size {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload is incomplete.",
                    None,
                ));
            }
            if entry.terminal_binding.is_some() {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload is bound to a terminal session.",
                    None,
                ));
            }
            total_bytes = total_bytes.saturating_add(entry.size);
            if total_bytes > MAX_UPLOAD_BATCH_BYTES {
                return Err(Failure(
                    ErrorCode::BadRequest,
                    "Upload batch exceeds the 32 MiB limit.",
                    None,
                ));
            }
        }

        state.next_batch_id = state.next_batch_id.wrapping_add(1);
        let batch_id = state.next_batch_id;
        let mut items = Vec::with_capacity(upload_ids.len());
        for id in upload_ids {
            let entry = state.entries.get_mut(id).unwrap();
            entry.state = EntryState::Claimed { batch_id };
            items.push(ClaimedUploadItem {
                upload_id: id.clone(),
                name: entry.name.clone(),
                size: entry.size,
                media_type: entry.media_type.clone(),
                part_path: entry.part_path.clone(),
            });
        }
        state.pending_batches.insert(
            batch_id,
            PendingBatch {
                channel,
                session_id: None,
                upload_ids: upload_ids.to_vec(),
                cancelled: false,
                committing: false,
            },
        );
        Ok(ClaimedMissionBatch { batch_id, items })
    }

    pub fn is_mission_batch_cancelled(&self, batch_id: u64) -> Result<()> {
        let state = self.state.lock().unwrap();
        let Some(batch) = state.pending_batches.get(&batch_id) else {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        };
        if batch.cancelled {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        }
        Ok(())
    }

    pub fn begin_mission_commit(&self, batch_id: u64) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let Some(batch) = state.pending_batches.get_mut(&batch_id) else {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        };
        if batch.cancelled {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        }
        batch.committing = true;
        Ok(())
    }

    pub fn finish_mission_commit(&self, batch_id: u64) {
        let mut remaining_parts = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            if let Some(batch) = state.pending_batches.remove(&batch_id) {
                for id in &batch.upload_ids {
                    if let Some(entry) = state.entries.get(id) {
                        remaining_parts.push(entry.part_path.clone());
                    }
                    remove_entry_and_release_quota(&mut state, id);
                }
            }
        }
        for part in remaining_parts {
            let _ = fs::remove_file(part);
        }
    }

    pub fn rollback_mission_batch(&self, batch_id: u64, created_files: &[PathBuf]) {
        let mut remaining_parts = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            if let Some(batch) = state.pending_batches.remove(&batch_id) {
                for id in &batch.upload_ids {
                    if let Some(entry) = state.entries.get(id) {
                        remaining_parts.push(entry.part_path.clone());
                    }
                    remove_entry_and_release_quota(&mut state, id);
                }
            }
        }
        for part in remaining_parts {
            let _ = fs::remove_file(part);
        }
        for file in created_files {
            let _ = fs::remove_file(file);
        }
    }

    #[cfg(test)]
    pub(crate) fn run_mission_after_prepare_hook(
        &self,
        index: usize,
        dest: &Path,
    ) -> io::Result<()> {
        let hook = self.hooks.lock().unwrap().mission_after_prepare.clone();
        if let Some(hook) = hook {
            hook(index, dest)
        } else {
            Ok(())
        }
    }

    pub fn is_batch_cancelled_or_expired(
        &self,
        batch_id: u64,
        received_at: Duration,
    ) -> Result<()> {
        let now = self.now().mono;
        let state = self.state.lock().unwrap();
        let Some(batch) = state.pending_batches.get(&batch_id) else {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        };
        if batch.cancelled {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        }
        if now.saturating_sub(received_at) >= TERMINAL_COMMIT_EXPIRY {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_TIMED_OUT, None));
        }
        Ok(())
    }

    /// Step 2 (outside `terminal_control`): sync and rename each `.part` file into
    /// `<app_data_dir>/remote-uploads/terminal/<session_id>/<ulid>/<safe_name>`,
    /// translate for WSL2 when needed, and format all paths in gesture order.
    pub fn prepare_paste_files(
        &self,
        batch: &ClaimedPasteBatch,
        received_at: Duration,
        execution_target: &ExecutionTarget,
        automount_root: &str,
        created_destinations: &mut Vec<PathBuf>,
    ) -> Result<PreparedPasteFiles> {
        self.is_batch_cancelled_or_expired(batch.batch_id, received_at)?;

        let terminal_dir = self.terminal_dir();
        let session_dir = terminal_dir.join(&batch.binding.session_id);
        ensure_private_dir(&self.root)
            .and_then(|()| ensure_private_dir(&terminal_dir))
            .and_then(|()| ensure_private_dir(&session_dir))
            .map_err(|error| {
                log::warn!(
                    "create terminal upload directory {}: {error}",
                    session_dir.display()
                );
                Failure(
                    ErrorCode::Failed,
                    "The host could not prepare storage for the uploaded files.",
                    None,
                )
            })?;

        let mut pasted_paths = Vec::with_capacity(batch.items.len());
        let mut committed_records = Vec::with_capacity(batch.items.len());

        for (index, item) in batch.items.iter().enumerate() {
            self.is_batch_cancelled_or_expired(batch.batch_id, received_at)?;

            let magic = sync_and_read_magic(&item.part_path).map_err(|error| {
                log::warn!("sync staged upload {}: {error}", item.part_path.display());
                Failure(
                    ErrorCode::Failed,
                    "The host could not finalize the uploaded file.",
                    None,
                )
            })?;
            let safe_name =
                sanitize_upload_filename(&item.name, item.media_type.as_deref(), &magic);
            let ulid_dir = session_dir.join(&item.upload_id);
            ensure_private_dir(&ulid_dir).map_err(|error| {
                log::warn!("create upload dir {}: {error}", ulid_dir.display());
                Failure(
                    ErrorCode::Failed,
                    "The host could not finalize the uploaded file.",
                    None,
                )
            })?;
            created_destinations.push(ulid_dir.clone());

            let dest_path = ulid_dir.join(&safe_name);
            set_private_file_permissions(&item.part_path).map_err(|error| {
                log::warn!("chmod staged upload {}: {error}", item.part_path.display());
                Failure(
                    ErrorCode::Failed,
                    "The host could not finalize the uploaded file.",
                    None,
                )
            })?;
            fs::rename(&item.part_path, &dest_path).map_err(|error| {
                log::warn!(
                    "rename staged upload {} -> {}: {error}",
                    item.part_path.display(),
                    dest_path.display()
                );
                Failure(
                    ErrorCode::Failed,
                    "The host could not finalize the uploaded file.",
                    None,
                )
            })?;

            #[cfg(test)]
            {
                let hook = self.hooks.lock().unwrap().after_rename.clone();
                if let Some(hook) = hook {
                    if let Err(error) = hook(index, &dest_path) {
                        log::warn!("test after_rename hook failed at index {index}: {error}");
                        return Err(Failure(
                            ErrorCode::Failed,
                            "The host could not finalize the uploaded file.",
                            None,
                        ));
                    }
                }
            }
            #[cfg(not(test))]
            let _ = index;

            let host_path = dest_path.to_str().ok_or(Failure(
                ErrorCode::Failed,
                "The host staged file path is not valid UTF-8.",
                None,
            ))?;
            let translated = match execution_target {
                ExecutionTarget::Native => host_path.to_owned(),
                ExecutionTarget::Wsl2 { distro, .. } => {
                    #[cfg(test)]
                    if self.hooks.lock().unwrap().force_wsl_translation_error {
                        return Err(Failure(ErrorCode::Failed, ERR_WSL_PATH_FAILED, None));
                    }
                    host_to_linux_path(distro, host_path, automount_root).map_err(|error| {
                        log::warn!("translate remote upload path for WSL2 ({distro}): {error}");
                        Failure(ErrorCode::Failed, ERR_WSL_PATH_FAILED, None)
                    })?
                }
            };
            pasted_paths.push(translated);
            committed_records.push((item.upload_id.clone(), ulid_dir, item.size));
        }

        #[cfg(test)]
        {
            let hook = self.hooks.lock().unwrap().before_admit.clone();
            if let Some(hook) = hook {
                hook();
            }
        }

        let formatted_paths = runner_core::protocol::terminal::format_pasted_paths(&pasted_paths);
        Ok(PreparedPasteFiles {
            destinations: created_destinations.clone(),
            committed_records,
            formatted_paths,
        })
    }

    /// Checks cancellation and the 30 s commit deadline atomically with marking the
    /// batch as `committing`, preventing any late `uploadCancel` from cancelling it
    /// once final admission begins.
    pub fn begin_admit(&self, batch_id: u64, received_at: Duration) -> Result<()> {
        let now = self.now().mono;
        let mut state = self.state.lock().unwrap();
        let Some(batch) = state.pending_batches.get_mut(&batch_id) else {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        };
        if batch.cancelled {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_CANCELLED, None));
        }
        if now.saturating_sub(received_at) >= TERMINAL_COMMIT_EXPIRY {
            return Err(Failure(ErrorCode::Failed, ERR_UPLOAD_TIMED_OUT, None));
        }
        batch.committing = true;
        Ok(())
    }

    pub fn abort_admit(&self, batch_id: u64) {
        let mut state = self.state.lock().unwrap();
        if let Some(batch) = state.pending_batches.get_mut(&batch_id) {
            batch.committing = false;
        }
    }

    /// Consumes staged IDs, releases staging quota once, registers committed files,
    /// and selects oldest committed directories beyond 256 MiB (excluding the incoming batch).
    /// Performs pure in-memory accounting so it can safely run while `terminal_control` is held;
    /// callers must run `complete_admit_io` after releasing `terminal_control`.
    pub fn finish_admit(
        &self,
        batch_id: u64,
        session_id: &str,
        committed_records: Vec<(String, PathBuf, u64)>,
    ) -> AdmitPostWork {
        let now_wall = self.now().wall;
        let max_bytes = self.max_terminal_storage_bytes();
        let mut committed_ulids = Vec::with_capacity(committed_records.len());
        let evicted_dirs = {
            let mut state = self.state.lock().unwrap();
            if let Some(batch) = state.pending_batches.remove(&batch_id) {
                for id in &batch.upload_ids {
                    remove_entry_and_release_quota(&mut state, id);
                }
            }
            let mut incoming_keys = HashSet::with_capacity(committed_records.len());
            for (ulid, dir_path, bytes) in committed_records {
                state.next_commit_seq = state.next_commit_seq.wrapping_add(1);
                let seq = state.next_commit_seq;
                let key = committed_key(session_id, &ulid);
                incoming_keys.insert(key.clone());
                committed_ulids.push(ulid);
                state.terminal_total_bytes = state.terminal_total_bytes.saturating_add(bytes);
                state.committed.insert(
                    key,
                    CommittedEntry {
                        session_id: session_id.to_owned(),
                        dir_path,
                        bytes,
                        committed_at: now_wall,
                        seq,
                    },
                );
            }
            evict_committed_locked(&mut state, max_bytes, &incoming_keys)
        };
        AdmitPostWork {
            committed_at: now_wall,
            committed_ulids,
            evicted_dirs,
        }
    }

    pub fn complete_admit_io(&self, session_id: &str, post: AdmitPostWork) {
        self.write_commit_timestamps(session_id, post.committed_at, &post.committed_ulids);
        self.remove_evicted_dirs(&post.evicted_dirs);
    }

    fn commit_meta_path(&self, session_id: &str, ulid: &str) -> PathBuf {
        self.meta_dir().join(session_id).join(ulid)
    }

    fn write_commit_timestamps(
        &self,
        session_id: &str,
        committed_at: SystemTime,
        ulids: &[String],
    ) {
        if ulids.is_empty() || !valid_session_path_component(session_id) {
            return;
        }
        let millis = committed_at
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let meta_root = self.meta_dir();
        let session_meta = meta_root.join(session_id);
        if ensure_private_dir(&self.root).is_err()
            || ensure_private_dir(&meta_root).is_err()
            || ensure_private_dir(&session_meta).is_err()
        {
            return;
        }
        let payload = millis.to_string();
        for ulid in ulids {
            if ulid::Ulid::from_str(ulid).is_err() {
                continue;
            }
            let path = session_meta.join(ulid);
            if let Ok(mut file) = create_private_file(&path) {
                let _ = file.write_all(payload.as_bytes());
                let _ = file.sync_all();
            }
        }
    }

    fn read_commit_timestamp(&self, session_id: &str, ulid: &str) -> Option<SystemTime> {
        if !valid_session_path_component(session_id) || ulid::Ulid::from_str(ulid).is_err() {
            return None;
        }
        let path = self.commit_meta_path(session_id, ulid);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let raw = fs::read_to_string(&path).ok()?;
        let millis: u64 = raw.trim().parse().ok()?;
        Some(UNIX_EPOCH + Duration::from_millis(millis))
    }

    fn remove_evicted_dirs(&self, evicted: &[(String, PathBuf)]) {
        let terminal_dir = self.terminal_dir();
        let meta_dir = self.meta_dir();
        let mut sessions_to_prune = HashSet::new();
        let mut meta_sessions_to_prune = HashSet::new();
        for (session_id, dir) in evicted {
            let Some(ulid_name) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !valid_session_path_component(session_id) || ulid::Ulid::from_str(ulid_name).is_err()
            {
                continue;
            }
            let expected = terminal_dir.join(session_id).join(ulid_name);
            if *dir != expected {
                continue;
            }
            if fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_dir()) {
                let _ = fs::remove_dir_all(dir);
            }
            if let Some(parent) = dir.parent() {
                sessions_to_prune.insert(parent.to_path_buf());
            }
            let meta_path = meta_dir.join(session_id).join(ulid_name);
            if fs::symlink_metadata(&meta_path).is_ok_and(|meta| meta.file_type().is_file()) {
                let _ = fs::remove_file(&meta_path);
            }
            meta_sessions_to_prune.insert(meta_dir.join(session_id));
        }
        for session_dir in sessions_to_prune {
            if fs::symlink_metadata(&session_dir).is_ok_and(|meta| meta.file_type().is_dir()) {
                let _ = fs::remove_dir(&session_dir);
            }
        }
        for meta_session in meta_sessions_to_prune {
            if fs::symlink_metadata(&meta_session).is_ok_and(|meta| meta.file_type().is_dir()) {
                let _ = fs::remove_dir(&meta_session);
            }
        }
    }

    /// Rolls back a claimed batch before admission: deletes remaining `.part` files and
    /// all destination directories created by this attempt, prunes an empty session dir,
    /// and releases its staging quota once.
    pub fn rollback_paste_batch(
        &self,
        batch_id: u64,
        session_id: &str,
        created_destinations: &[PathBuf],
    ) {
        let mut remaining_parts = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            if let Some(batch) = state.pending_batches.remove(&batch_id) {
                for id in &batch.upload_ids {
                    if let Some(entry) = state.entries.get(id) {
                        remaining_parts.push(entry.part_path.clone());
                    }
                    remove_entry_and_release_quota(&mut state, id);
                }
            }
        }
        for part in remaining_parts {
            let _ = fs::remove_file(part);
        }
        for dir in created_destinations {
            let _ = fs::remove_dir_all(dir);
        }
        let session_dir = self.terminal_dir().join(session_id);
        let _ = fs::remove_dir(session_dir);
    }

    pub fn sweep_staging(&self) {
        let now = self.now().mono;
        let mut expired_paths = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            let expired_ids: Vec<String> = state
                .entries
                .iter()
                .filter(|(_, entry)| {
                    matches!(entry.state, EntryState::Receiving)
                        && now.saturating_sub(entry.last_activity) >= STAGING_IDLE_TTL
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in expired_ids {
                if let Some(entry) = state.entries.get(&id) {
                    expired_paths.push(entry.part_path.clone());
                }
                remove_entry_and_release_quota(&mut state, &id);
            }
        }
        for path in expired_paths {
            let _ = fs::remove_file(path);
        }
    }

    pub fn sweep_terminal(&self) {
        let now_wall = self.now().wall;
        let max_bytes = self.max_terminal_storage_bytes();
        let mut to_remove = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            let expired_keys: Vec<String> = state
                .committed
                .iter()
                .filter(|(_, entry)| {
                    now_wall
                        .duration_since(entry.committed_at)
                        .unwrap_or_default()
                        >= TERMINAL_RETENTION_TTL
                })
                .map(|(key, _)| key.clone())
                .collect();
            for key in expired_keys {
                if let Some(entry) = state.committed.remove(&key) {
                    state.terminal_total_bytes =
                        state.terminal_total_bytes.saturating_sub(entry.bytes);
                    to_remove.push((entry.session_id, entry.dir_path));
                }
            }
            let empty_exclude = HashSet::new();
            to_remove.extend(evict_committed_locked(
                &mut state,
                max_bytes,
                &empty_exclude,
            ));
        }
        self.remove_evicted_dirs(&to_remove);
        prune_empty_session_dirs(&self.terminal_dir());
        prune_empty_session_dirs(&self.meta_dir());
    }

    pub fn remove_session_uploads(&self, session_id: &str) {
        if !valid_session_path_component(session_id) {
            return;
        }
        {
            let mut state = self.state.lock().unwrap();
            for batch in state.pending_batches.values_mut() {
                if batch.session_id.as_deref() == Some(session_id) && !batch.committing {
                    batch.cancelled = true;
                }
            }
            let keys: Vec<String> = state
                .committed
                .iter()
                .filter(|(_, entry)| entry.session_id == session_id)
                .map(|(key, _)| key.clone())
                .collect();
            for key in keys {
                if let Some(entry) = state.committed.remove(&key) {
                    state.terminal_total_bytes =
                        state.terminal_total_bytes.saturating_sub(entry.bytes);
                }
            }
        }
        let session_dir = self.terminal_dir().join(session_id);
        if fs::symlink_metadata(&session_dir).is_ok_and(|meta| meta.file_type().is_dir()) {
            if let Err(error) = fs::remove_dir_all(&session_dir) {
                if error.kind() != io::ErrorKind::NotFound {
                    log::warn!(
                        "remove remote uploads for session {session_id} ({}): {error}",
                        session_dir.display()
                    );
                }
            }
        }
        let meta_session_dir = self.meta_dir().join(session_id);
        if fs::symlink_metadata(&meta_session_dir).is_ok_and(|meta| meta.file_type().is_dir()) {
            let _ = fs::remove_dir_all(&meta_session_dir);
        }
    }
}

fn committed_key(session_id: &str, ulid: &str) -> String {
    format!("{session_id}/{ulid}")
}

fn remove_entry_and_release_quota(state: &mut StoreState, upload_id: &str) {
    let Some(entry) = state.entries.remove(upload_id) else {
        return;
    };
    state.host_staging_bytes = state.host_staging_bytes.saturating_sub(entry.size);
    if let Some(quota) = state.channels.get_mut(&entry.channel) {
        quota.slots = quota.slots.saturating_sub(1);
        quota.bytes = quota.bytes.saturating_sub(entry.size);
        if quota.slots == 0 {
            state.channels.remove(&entry.channel);
        }
    }
}

fn evict_committed_locked(
    state: &mut StoreState,
    max_bytes: u64,
    exclude: &HashSet<String>,
) -> Vec<(String, PathBuf)> {
    if state.terminal_total_bytes <= max_bytes {
        return Vec::new();
    }
    let mut candidates: Vec<(SystemTime, u64, String)> = state
        .committed
        .iter()
        .filter(|(key, _)| !exclude.contains(*key))
        .map(|(key, entry)| (entry.committed_at, entry.seq, key.clone()))
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut evicted = Vec::new();
    for (_, _, key) in candidates {
        if state.terminal_total_bytes <= max_bytes {
            break;
        }
        if let Some(entry) = state.committed.remove(&key) {
            state.terminal_total_bytes = state.terminal_total_bytes.saturating_sub(entry.bytes);
            evicted.push((entry.session_id, entry.dir_path));
        }
    }
    evicted
}

fn prune_empty_session_dirs(terminal_dir: &Path) {
    let Ok(entries) = fs::read_dir(terminal_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_type()
            .is_ok_and(|ft| ft.is_dir() && !ft.is_symlink())
        {
            let _ = fs::remove_dir(entry.path());
        }
    }
}

fn measure_ulid_dir_bytes(dir: &Path) -> u64 {
    let mut bytes = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Ok(meta) = fs::symlink_metadata(entry.path()) {
                if meta.file_type().is_file() {
                    bytes = bytes.saturating_add(meta.len());
                }
            }
        }
    }
    bytes
}

fn sync_and_read_magic(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    file.sync_all()?;
    file.seek(SeekFrom::Start(0))?;
    let mut magic = Vec::new();
    (&mut file).take(32).read_to_end(&mut magic)?;
    Ok(magic)
}

fn valid_session_path_component(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id != "."
        && session_id != ".."
        && !session_id.contains('/')
        && !session_id.contains('\\')
        && !session_id.contains('\0')
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !path.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(path)?;
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
    }
}

fn create_private_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
}

fn set_private_file_permissions(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

#[cfg(not(test))]
pub(crate) fn move_or_copy_private_file(src: &Path, dst: &Path) -> io::Result<()> {
    move_or_copy_private_file_inner(src, dst, false)
}

#[cfg(test)]
pub(crate) fn move_or_copy_private_file_with_hooks(
    uploads: &UploadStore,
    src: &Path,
    dst: &Path,
) -> io::Result<()> {
    let force_copy_error = uploads.hooks.lock().unwrap().force_copy_error;
    move_or_copy_private_file_inner(src, dst, force_copy_error)
}

fn move_or_copy_private_file_inner(
    src: &Path,
    dst: &Path,
    force_copy_error: bool,
) -> io::Result<()> {
    set_private_file_permissions(src)?;
    if !force_copy_error {
        if fs::rename(src, dst).is_ok() {
            return Ok(());
        }
    }
    let mut reader = File::open(src)?;
    let mut writer = create_private_file(dst)?;
    let copy_result = (|| -> io::Result<()> {
        io::copy(&mut reader, &mut writer)?;
        if force_copy_error {
            return Err(io::Error::other("injected fallback copy failure"));
        }
        writer.sync_all()?;
        Ok(())
    })();
    drop(writer);
    drop(reader);
    if let Err(err) = copy_result {
        let _ = fs::remove_file(dst);
        return Err(err);
    }
    let _ = fs::remove_file(src);
    Ok(())
}

pub(crate) fn sync_staged_file(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestClock {
        offset_secs: Arc<AtomicU64>,
        base_wall: SystemTime,
    }

    impl TestClock {
        fn new() -> (Self, UploadClock) {
            let offset_secs = Arc::new(AtomicU64::new(0));
            let base_wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            let offset_for_closure = Arc::clone(&offset_secs);
            let clock = UploadClock::custom(move || {
                let delta = Duration::from_secs(offset_for_closure.load(Ordering::Acquire));
                ClockNow {
                    mono: delta,
                    wall: base_wall + delta,
                }
            });
            (
                Self {
                    offset_secs,
                    base_wall,
                },
                clock,
            )
        }

        fn advance_secs(&self, secs: u64) {
            self.offset_secs.fetch_add(secs, Ordering::AcqRel);
        }
    }

    #[test]
    fn filename_sanitization_handles_traversal_shell_unicode_windows_and_extensions() {
        assert_eq!(
            sanitize_upload_filename("../../etc/passwd", None, b""),
            "passwd"
        );
        assert_eq!(
            sanitize_upload_filename(r"C:\Users\alice\my file.log", None, b""),
            "my_file.log"
        );
        assert_eq!(
            sanitize_upload_filename("a$b`c'd\"e;f|g&h<i>(j)[k]{l}*?~!#.txt", None, b""),
            "a_b_c_d_e_f_g_h_i__j__k__l______.txt"
        );
        assert_eq!(
            sanitize_upload_filename("截图 1.png", Some("image/png"), b""),
            "截图_1.png"
        );
        assert_eq!(
            sanitize_upload_filename("...hidden...", None, b""),
            "hidden"
        );
        assert_eq!(sanitize_upload_filename("...", None, b""), "file");
        assert_eq!(sanitize_upload_filename("CON.txt", None, b""), "_CON.txt");
        assert_eq!(sanitize_upload_filename("con.a.b", None, b""), "_con.a.b");
        assert_eq!(sanitize_upload_filename("lpt9", None, b""), "_lpt9");
        assert_eq!(
            sanitize_upload_filename("NUL", Some("image/png"), b""),
            "_NUL.png"
        );
        assert_eq!(
            sanitize_upload_filename("photo", Some("image/jpeg"), b""),
            "photo.jpg"
        );
        assert_eq!(
            sanitize_upload_filename("clipboard", None, &runner_core::attachments::test_png()),
            "clipboard.png"
        );
        let long_cjk = format!("{}.png", "测".repeat(60));
        let capped = sanitize_upload_filename(&long_cjk, Some("image/png"), b"");
        assert!(capped.len() <= MAX_SAFE_NAME_BYTES, "len={}", capped.len());
        assert!(capped.ends_with(".png"), "{capped}");
    }

    #[test]
    fn staging_store_enforces_quotas_order_permissions_and_idle_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let (clock_ctl, clock) = TestClock::new();
        let store = UploadStore::with_clock(dir.path(), clock);

        // Open failure releases reservation cleanly.
        store.with_hooks(|h| h.force_open_error = true);
        let err = store
            .start(
                1,
                UploadStartRequest {
                    id: 1,
                    name: "a.bin".into(),
                    size: 1024,
                    media_type: None,
                    terminal_session: None,
                },
                None,
            )
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::Failed);
        assert_eq!(store.staging_usage(), (0, 0));
        assert_eq!(store.channel_staging_usage(1), (0, 0));
        store.with_hooks(|h| h.force_open_error = false);

        // Channel 8-slot cap & 32 MiB cap & 128 MiB host cap.
        let mut ch1_ids = Vec::new();
        for i in 0..8 {
            let res = store
                .start(
                    1,
                    UploadStartRequest {
                        id: i,
                        name: format!("f{i}.bin"),
                        size: 4 * 1024 * 1024,
                        media_type: None,
                        terminal_session: None,
                    },
                    None,
                )
                .unwrap();
            ch1_ids.push(res.upload_id);
        }
        assert_eq!(store.channel_staging_usage(1), (8, 32 * 1024 * 1024));
        // 9th slot on channel 1 refused.
        assert_eq!(
            store
                .start(
                    1,
                    UploadStartRequest {
                        id: 99,
                        name: "extra.bin".into(),
                        size: 1,
                        media_type: None,
                        terminal_session: None,
                    },
                    None,
                )
                .unwrap_err()
                .1,
            ERR_HOST_BUSY
        );

        // Fill remaining 96 MiB across channels 2, 3, 4 (32 MiB each -> 128 MiB host cap).
        for ch in 2..=4 {
            for i in 0..3 {
                store
                    .start(
                        ch,
                        UploadStartRequest {
                            id: i,
                            name: "ten.bin".into(),
                            size: MAX_UPLOAD_FILE_BYTES,
                            media_type: None,
                            terminal_session: None,
                        },
                        None,
                    )
                    .unwrap();
            }
            store
                .start(
                    ch,
                    UploadStartRequest {
                        id: 10,
                        name: "two.bin".into(),
                        size: 2 * 1024 * 1024,
                        media_type: None,
                        terminal_session: None,
                    },
                    None,
                )
                .unwrap();
        }
        assert_eq!(store.staging_usage().1, MAX_HOST_STAGING_BYTES);
        // Channel 5 rejected by 128 MiB host cap.
        assert_eq!(
            store
                .start(
                    5,
                    UploadStartRequest {
                        id: 1,
                        name: "over.bin".into(),
                        size: 1,
                        media_type: None,
                        terminal_session: None,
                    },
                    None,
                )
                .unwrap_err()
                .1,
            ERR_HOST_BUSY
        );

        // Wrong channel chunk & cancel rejected; out-of-order chunk rejected.
        assert_eq!(
            store
                .chunk(
                    2,
                    UploadChunkRequest {
                        id: 1,
                        upload_id: ch1_ids[0].clone(),
                        offset: 0,
                        data: runner_core::companion::TerminalBytes(vec![1]),
                    },
                )
                .unwrap_err()
                .1,
            ERR_WRONG_CHANNEL
        );
        assert_eq!(
            store
                .cancel(
                    2,
                    UploadCancelRequest {
                        id: 2,
                        upload_id: ch1_ids[0].clone(),
                    },
                )
                .unwrap_err()
                .1,
            ERR_WRONG_CHANNEL
        );
        assert_eq!(
            store
                .chunk(
                    1,
                    UploadChunkRequest {
                        id: 3,
                        upload_id: ch1_ids[0].clone(),
                        offset: 5,
                        data: runner_core::companion::TerminalBytes(vec![1]),
                    },
                )
                .unwrap_err()
                .0,
            ErrorCode::BadRequest
        );

        // Check private Unix permissions on dirs & staging file.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let root_mode = fs::metadata(store.root()).unwrap().permissions().mode() & 0o777;
            let staging_mode = fs::metadata(store.staging_dir())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let part_mode = fs::metadata(store.staging_dir().join(format!("{}.part", ch1_ids[0])))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(root_mode, 0o700);
            assert_eq!(staging_mode, 0o700);
            assert_eq!(part_mode, 0o600);
        }

        // Advance 4m59s -> untouched; advance 1s -> 5m idle expiry sweeps all Receiving entries.
        clock_ctl.advance_secs(299);
        store.sweep_staging();
        assert_eq!(store.staging_usage().1, MAX_HOST_STAGING_BYTES);
        clock_ctl.advance_secs(1);
        store.sweep_staging();
        assert_eq!(store.staging_usage(), (0, 0));
        assert_eq!(fs::read_dir(store.staging_dir()).unwrap().count(), 0);
        let _ = clock_ctl.base_wall;
    }

    #[test]
    fn startup_wipe_24h_expiry_and_256mib_eviction_preserve_incoming_batch() {
        let dir = tempfile::tempdir().unwrap();
        let (clock_ctl, clock) = TestClock::new();
        let store = UploadStore::with_clock(dir.path(), clock.clone());
        store.with_hooks(|h| h.terminal_storage_cap = Some(100));

        let binding = TerminalBinding {
            session_id: "sess-a".into(),
            terminal_instance_id: 1,
            controller_revision: 1,
        };
        let commit_one = |name: &str, payload: &[u8]| -> PathBuf {
            let start = store
                .start(
                    1,
                    UploadStartRequest {
                        id: 1,
                        name: name.into(),
                        size: payload.len() as u64,
                        media_type: None,
                        terminal_session: Some("sess-a".into()),
                    },
                    Some(binding.clone()),
                )
                .unwrap();
            store
                .chunk(
                    1,
                    UploadChunkRequest {
                        id: 2,
                        upload_id: start.upload_id.clone(),
                        offset: 0,
                        data: runner_core::companion::TerminalBytes(payload.to_vec()),
                    },
                )
                .unwrap();
            let now = store.now().mono;
            let claimed = store
                .claim_paste_batch(1, "sess-a", std::slice::from_ref(&start.upload_id))
                .unwrap();
            let mut dests = Vec::new();
            let prepared = store
                .prepare_paste_files(&claimed, now, &ExecutionTarget::Native, "/mnt", &mut dests)
                .unwrap();
            store.begin_admit(claimed.batch_id, now).unwrap();
            let post = store.finish_admit(claimed.batch_id, "sess-a", prepared.committed_records);
            store.complete_admit_io("sess-a", post);
            dests[0].clone()
        };

        let d1 = commit_one("first.txt", &[b'1'; 60]);
        clock_ctl.advance_secs(10);
        let d2 = commit_one("second.txt", &[b'2'; 60]);
        // Cap is 100 bytes: d1 (60) evicted on d2 commit; d2 (60) kept!
        assert!(!d1.exists());
        assert!(d2.exists());
        assert_eq!(store.terminal_storage_bytes(), 60);

        // Incoming batch larger than cap (120 > 100) is excluded from eviction; d2 is evicted.
        clock_ctl.advance_secs(10);
        let d3 = commit_one("big.txt", &[b'3'; 120]);
        assert!(!d2.exists());
        assert!(d3.exists());
        assert_eq!(store.terminal_storage_bytes(), 120);

        // 24h expiry removes d3 even though session is still active (raise cap above d3 size
        // so sweep tests age expiry rather than size eviction).
        store.with_hooks(|h| h.terminal_storage_cap = Some(1024));
        clock_ctl.advance_secs(24 * 60 * 60 - 1);
        store.sweep_terminal();
        assert!(d3.exists());
        clock_ctl.advance_secs(1);
        store.sweep_terminal();
        assert!(!d3.exists());
        assert_eq!(store.terminal_storage_bytes(), 0);

        // Startup wipes leftover staging files.
        let orphan = store.staging_dir().join("orphan.part");
        ensure_private_dir(&store.staging_dir()).unwrap();
        fs::write(&orphan, b"stale").unwrap();
        let restarted = UploadStore::with_clock(dir.path(), clock);
        assert!(!orphan.exists());
        assert_eq!(restarted.staging_usage(), (0, 0));
    }

    #[test]
    fn commit_timestamp_survives_file_mtime_edits_across_restart_and_eviction_skips_symlinks_and_non_ulid_dirs(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (clock_ctl, clock) = TestClock::new();
        let store = UploadStore::with_clock(dir.path(), clock.clone());
        let binding = TerminalBinding {
            session_id: "sess-a".into(),
            terminal_instance_id: 1,
            controller_revision: 1,
        };

        // Commit a file at t = 0.
        let start = store
            .start(
                1,
                UploadStartRequest {
                    id: 1,
                    name: "editable.txt".into(),
                    size: 50,
                    media_type: None,
                    terminal_session: Some("sess-a".into()),
                },
                Some(binding.clone()),
            )
            .unwrap();
        store
            .chunk(
                1,
                UploadChunkRequest {
                    id: 2,
                    upload_id: start.upload_id.clone(),
                    offset: 0,
                    data: runner_core::companion::TerminalBytes(vec![b'x'; 50]),
                },
            )
            .unwrap();
        let now = store.now().mono;
        let claimed = store
            .claim_paste_batch(1, "sess-a", std::slice::from_ref(&start.upload_id))
            .unwrap();
        let mut dests = Vec::new();
        let prepared = store
            .prepare_paste_files(&claimed, now, &ExecutionTarget::Native, "/mnt", &mut dests)
            .unwrap();
        store.begin_admit(claimed.batch_id, now).unwrap();
        let post = store.finish_admit(claimed.batch_id, "sess-a", prepared.committed_records);
        store.complete_admit_io("sess-a", post);
        let committed_dir = dests[0].clone();
        let committed_file = committed_dir.join("editable.txt");
        assert!(committed_file.exists());

        // Advance clock by 20h and edit the committed file in place (updating its OS mtime!).
        clock_ctl.advance_secs(20 * 60 * 60);
        fs::write(&committed_file, vec![b'y'; 50]).unwrap();

        // Plant an arbitrary non-ULID subdirectory under terminal/sess-a AND a session symlink
        // pointing outside remote-uploads. Neither may be indexed or recursively evicted!
        let non_ulid_dir = store.terminal_dir().join("sess-a").join("not-a-ulid-dir");
        fs::create_dir_all(&non_ulid_dir).unwrap();
        let non_ulid_file = non_ulid_dir.join("keep.txt");
        fs::write(&non_ulid_file, vec![b'z'; 200]).unwrap();

        let outside_target = dir.path().join("outside-secret");
        let outside_ulid = outside_target.join(ulid::Ulid::new().to_string());
        fs::create_dir_all(&outside_ulid).unwrap();
        let outside_file = outside_ulid.join("secret.txt");
        fs::write(&outside_file, vec![b's'; 200]).unwrap();
        #[cfg(unix)]
        {
            let link_path = store.terminal_dir().join("sess-symlink");
            std::os::unix::fs::symlink(&outside_target, &link_path).unwrap();
        }

        // Restart UploadStore (re-scanning disk with the same controlled clock):
        // only the real ULID upload (50 bytes) is indexed; symlink & non-ULID dir are ignored!
        let restarted = UploadStore::with_clock(dir.path(), clock.clone());
        assert_eq!(restarted.terminal_storage_bytes(), 50);
        assert!(committed_file.exists());

        // Trigger eviction via tiny cap: non-ULID dir and symlink target must survive!
        restarted.with_hooks(|h| h.terminal_storage_cap = Some(80));
        let start2 = restarted
            .start(
                1,
                UploadStartRequest {
                    id: 3,
                    name: "fresh.txt".into(),
                    size: 60,
                    media_type: None,
                    terminal_session: Some("sess-a".into()),
                },
                Some(binding.clone()),
            )
            .unwrap();
        restarted
            .chunk(
                1,
                UploadChunkRequest {
                    id: 4,
                    upload_id: start2.upload_id.clone(),
                    offset: 0,
                    data: runner_core::companion::TerminalBytes(vec![b'n'; 60]),
                },
            )
            .unwrap();
        let now2 = restarted.now().mono;
        let claimed2 = restarted
            .claim_paste_batch(1, "sess-a", std::slice::from_ref(&start2.upload_id))
            .unwrap();
        let mut dests2 = Vec::new();
        let prepared2 = restarted
            .prepare_paste_files(
                &claimed2,
                now2,
                &ExecutionTarget::Native,
                "/mnt",
                &mut dests2,
            )
            .unwrap();
        restarted.begin_admit(claimed2.batch_id, now2).unwrap();
        let post2 =
            restarted.finish_admit(claimed2.batch_id, "sess-a", prepared2.committed_records);
        restarted.complete_admit_io("sess-a", post2);
        // Original committed dir evicted (50 + 60 > 80); fresh kept; non-ULID & symlink untouched!
        assert!(!committed_dir.exists());
        assert!(dests2[0].exists());
        assert!(non_ulid_file.exists());
        assert!(outside_file.exists());

        // Now verify immutable commit timestamp across restart: edit fresh.txt after 12h, restart,
        // advance another 12h (total 24h from fresh's commit) -> sweep expires fresh.txt!
        let fresh_file = dests2[0].join("fresh.txt");
        clock_ctl.advance_secs(12 * 60 * 60);
        fs::write(&fresh_file, vec![b'm'; 60]).unwrap();
        let restarted2 = UploadStore::with_clock(dir.path(), clock);
        restarted2.with_hooks(|h| h.terminal_storage_cap = Some(1024));
        assert!(fresh_file.exists());
        clock_ctl.advance_secs(12 * 60 * 60);
        restarted2.sweep_terminal();
        assert!(
            !dests2[0].exists(),
            "editing file mtime and restarting must not renew 24h retention"
        );
        assert!(non_ulid_file.exists());
        assert!(outside_file.exists());
    }
}
