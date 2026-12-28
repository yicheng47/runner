use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::SystemTime;

use runner_core::attachments::{sniff_image_media_type, MAX_UPLOAD_FILE_BYTES, UPLOAD_CHUNK_SIZE};
use runner_core::companion as c;
use runner_core::remote::{
    RemoteAttachmentDownloadProgress, RemoteAttachmentFile, RemoteAttachmentVariant,
    POST_ATTACHMENTS_UNSUPPORTED_ERROR,
};
use tokio::sync::{oneshot, watch, Semaphore};
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use super::route::{self, UploadAdmit};
use super::upload::{UPLOAD_OUTGOING_HEADROOM, UPLOAD_REQUEST_TIMEOUT};
use super::Client;

pub const DEFAULT_ATTACHMENT_CACHE_MAX_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_CONCURRENT_THUMBNAILS_PER_ROUTE: usize = 3;
const DOWNLOAD_PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct CacheKey {
    pub fingerprint: String,
    pub mission: String,
    pub event_id: String,
    pub index: u32,
    pub variant: RemoteAttachmentVariant,
}

impl CacheKey {
    fn variant_slug(&self) -> &'static str {
        match self.variant {
            RemoteAttachmentVariant::Thumbnail => "thumbnail",
            RemoteAttachmentVariant::Original => "original",
        }
    }

    fn relative_path(&self) -> PathBuf {
        PathBuf::from(&self.fingerprint)
            .join(&self.mission)
            .join(&self.event_id)
            .join(format!("{}-{}", self.index, self.variant_slug()))
    }
}

struct CacheEntry {
    bytes: u64,
    last_used: u64,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<PathBuf, CacheEntry>,
    total_bytes: u64,
    clock: u64,
    in_flight: HashSet<PathBuf>,
    wipe_epochs: HashMap<String, u64>,
    global_wipe_epoch: u64,
}

pub(super) struct AttachmentCache {
    root: PathBuf,
    max_bytes: AtomicU64,
    state: StdMutex<CacheState>,
}

impl AttachmentCache {
    pub(super) fn new(app_data_dir: &Path) -> Self {
        let cache = Self {
            root: app_data_dir.join("remote-attachment-cache"),
            max_bytes: AtomicU64::new(DEFAULT_ATTACHMENT_CACHE_MAX_BYTES),
            state: StdMutex::new(CacheState::default()),
        };
        cache.startup_sweep();
        cache
    }

    #[cfg(test)]
    pub(super) fn set_max_bytes(&self, max_bytes: u64) {
        self.max_bytes.store(max_bytes.max(1), Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .total_bytes
    }

    pub(super) fn startup_sweep(&self) {
        if !fs::symlink_metadata(&self.root).is_ok_and(|meta| meta.file_type().is_dir()) {
            return;
        }
        let mut discovered: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
        scan_cache_dir(&self.root, &self.root, &mut discovered);
        discovered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let max_bytes = self.max_bytes.load(Ordering::Acquire);
        let evicted = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.entries.clear();
            state.total_bytes = 0;
            for (_, path, bytes) in discovered {
                state.clock = state.clock.wrapping_add(1);
                let clock = state.clock;
                state.total_bytes = state.total_bytes.saturating_add(bytes);
                state.entries.insert(
                    path,
                    CacheEntry {
                        bytes,
                        last_used: clock,
                    },
                );
            }
            evict_cache_locked(&mut state, max_bytes, None)
        };
        self.remove_evicted_files(&evicted);
    }

    pub(super) fn entry_path(&self, key: &CacheKey) -> PathBuf {
        self.root.join(key.relative_path())
    }

    fn get_cached(&self, key: &CacheKey) -> Option<RemoteAttachmentFile> {
        let path = self.entry_path(key);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let bytes = meta.len();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.clock = state.clock.wrapping_add(1);
            let clock = state.clock;
            if let Some(entry) = state.entries.get_mut(&path) {
                entry.last_used = clock;
                entry.bytes = bytes;
            } else {
                state.total_bytes = state.total_bytes.saturating_add(bytes);
                state.entries.insert(
                    path.clone(),
                    CacheEntry {
                        bytes,
                        last_used: clock,
                    },
                );
            }
        }
        let media_type = sniff_image_media_type(&path);
        Some(RemoteAttachmentFile {
            path,
            media_type,
            bytes,
        })
    }

    fn mark_in_flight(&self, path: &Path) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight.insert(path.to_path_buf());
    }

    fn unmark_in_flight(&self, path: &Path) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight.remove(path);
    }

    pub(super) fn wipe_epoch(&self, fingerprint: &str) -> (u64, u64) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            state.global_wipe_epoch,
            state.wipe_epochs.get(fingerprint).copied().unwrap_or(0),
        )
    }

    pub(super) fn commit(
        &self,
        part: tempfile::NamedTempFile,
        dest: &Path,
        bytes: u64,
        media_type: Option<String>,
        fingerprint: &str,
        expected_epoch: (u64, u64),
    ) -> std::result::Result<RemoteAttachmentFile, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = part
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o600));
        }
        part.as_file()
            .sync_all()
            .map_err(|err| format!("Could not sync cached attachment: {err}"))?;

        let max_bytes = self.max_bytes.load(Ordering::Acquire);
        let evicted = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cur_epoch = (
                state.global_wipe_epoch,
                state.wipe_epochs.get(fingerprint).copied().unwrap_or(0),
            );
            if cur_epoch != expected_epoch {
                drop(part);
                return Err("Attachment cache was cleared.".into());
            }
            part.persist(dest)
                .map_err(|err| format!("Could not store cached attachment: {}", err.error))?;
            if let Some(prev) = state.entries.remove(dest) {
                state.total_bytes = state.total_bytes.saturating_sub(prev.bytes);
            }
            state.clock = state.clock.wrapping_add(1);
            let clock = state.clock;
            state.total_bytes = state.total_bytes.saturating_add(bytes);
            state.entries.insert(
                dest.to_path_buf(),
                CacheEntry {
                    bytes,
                    last_used: clock,
                },
            );
            evict_cache_locked(&mut state, max_bytes, Some(dest))
        };
        self.remove_evicted_files(&evicted);

        let detected = media_type.or_else(|| sniff_image_media_type(dest));
        Ok(RemoteAttachmentFile {
            path: dest.to_path_buf(),
            media_type: detected,
            bytes,
        })
    }

    fn remove_evicted_files(&self, evicted: &[PathBuf]) {
        for path in evicted {
            let _ = fs::remove_file(path);
            prune_empty_ancestors(path.parent(), &self.root);
        }
    }

    pub(super) fn wipe_computer(&self, fingerprint: &str) {
        if !valid_cache_component(fingerprint) {
            return;
        }
        let dir = self.root.join(fingerprint);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = state.wipe_epochs.entry(fingerprint.to_owned()).or_insert(0);
        *epoch = epoch.wrapping_add(1);
        let removed: Vec<PathBuf> = state
            .entries
            .keys()
            .filter(|path| path.starts_with(&dir))
            .cloned()
            .collect();
        for path in removed {
            if let Some(entry) = state.entries.remove(&path) {
                state.total_bytes = state.total_bytes.saturating_sub(entry.bytes);
            }
        }
        if fs::symlink_metadata(&dir).is_ok_and(|meta| meta.file_type().is_dir()) {
            let _ = fs::remove_dir_all(&dir);
        }
    }

    pub(super) fn wipe_all(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.global_wipe_epoch = state.global_wipe_epoch.wrapping_add(1);
        state.entries.clear();
        state.total_bytes = 0;
        if fs::symlink_metadata(&self.root).is_ok_and(|meta| meta.file_type().is_dir()) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

fn scan_cache_dir(root: &Path, dir: &Path, out: &mut Vec<(SystemTime, PathBuf, u64)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            scan_cache_dir(root, &path, out);
            if path != root {
                let _ = fs::remove_dir(&path);
            }
        } else if ft.is_file() {
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".part"))
            {
                let _ = fs::remove_file(&path);
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                out.push((modified, path, meta.len()));
            }
        }
    }
}

fn evict_cache_locked(state: &mut CacheState, max_bytes: u64, keep: Option<&Path>) -> Vec<PathBuf> {
    if state.total_bytes <= max_bytes {
        return Vec::new();
    }
    let mut candidates: Vec<(u64, PathBuf)> = state
        .entries
        .iter()
        .filter(|(path, _)| {
            keep.is_none_or(|k| k != path.as_path()) && !state.in_flight.contains(path.as_path())
        })
        .map(|(path, entry)| (entry.last_used, path.clone()))
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut evicted = Vec::new();
    for (_, path) in candidates {
        if state.total_bytes <= max_bytes {
            break;
        }
        if let Some(removed) = state.entries.remove(&path) {
            state.total_bytes = state.total_bytes.saturating_sub(removed.bytes);
            evicted.push(path);
        }
    }
    evicted
}

fn prune_empty_ancestors(mut current: Option<&Path>, stop_at: &Path) {
    while let Some(dir) = current {
        if dir == stop_at || !dir.starts_with(stop_at) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

fn valid_cache_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
        && !value.contains('\0')
        && !value.contains(':')
        && !value.chars().any(char::is_control)
}

fn ensure_private_dir_tree(root: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !target.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(target)?;
        }
        let mut cursor = Some(target);
        while let Some(dir) = cursor {
            if !dir.starts_with(root) {
                break;
            }
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            if dir == root {
                break;
            }
            cursor = dir.parent();
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        fs::create_dir_all(target)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttachmentCommitState {
    Open,
    Cancelled,
    Committing,
}

pub(super) struct AttachmentOp {
    cancel: CancellationToken,
    commit_gate: StdMutex<AttachmentCommitState>,
}

impl AttachmentOp {
    fn new(ipc_cancel: &CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            cancel: ipc_cancel.child_token(),
            commit_gate: StdMutex::new(AttachmentCommitState::Open),
        })
    }

    pub(super) fn cancel(&self) -> bool {
        let mut gate = self.commit_gate.lock().unwrap_or_else(|e| e.into_inner());
        match *gate {
            AttachmentCommitState::Open => {
                *gate = AttachmentCommitState::Cancelled;
                self.cancel.cancel();
                true
            }
            AttachmentCommitState::Cancelled => true,
            AttachmentCommitState::Committing => false,
        }
    }
}

struct InFlightFetch {
    done: watch::Receiver<Option<std::result::Result<RemoteAttachmentFile, String>>>,
    waiters: StdMutex<HashSet<String>>,
    fetch_cancel: CancellationToken,
}

#[derive(Default)]
pub(super) struct InFlightRegistry {
    active: StdMutex<HashMap<CacheKey, Arc<InFlightFetch>>>,
}

impl InFlightRegistry {
    pub(super) fn cancel_computer(&self, fingerprint: &str) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<CacheKey> = active
            .keys()
            .filter(|key| key.fingerprint == fingerprint)
            .cloned()
            .collect();
        for key in keys {
            if let Some(entry) = active.remove(&key) {
                entry.fetch_cancel.cancel();
            }
        }
    }

    pub(super) fn cancel_all(&self) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        for (_, entry) in active.drain() {
            entry.fetch_cancel.cancel();
        }
    }
}

struct ActiveOpGuard {
    client: Client,
    op_id: String,
}

impl Drop for ActiveOpGuard {
    fn drop(&mut self) {
        self.client
            .0
            .active_attachment_ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.op_id);
    }
}

fn register_attachment_op(
    client: &Client,
    op_id: &str,
    ipc_cancel: &CancellationToken,
) -> (Arc<AttachmentOp>, ActiveOpGuard) {
    let op = AttachmentOp::new(ipc_cancel);
    client
        .0
        .active_attachment_ops
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(op_id.to_owned(), Arc::clone(&op));
    (
        op,
        ActiveOpGuard {
            client: client.clone(),
            op_id: op_id.to_owned(),
        },
    )
}

fn require_attachment_route(
    client: &Client,
    computer: &str,
) -> std::result::Result<(route::Handle, u64), String> {
    let route = client
        .active_route(computer)
        .ok_or_else(|| "Remote computer is disconnected.".to_owned())?;
    let generation = route.generation();
    if !route.ready.load(Ordering::Acquire) {
        return Err("Remote computer is disconnected.".into());
    }
    let supported = route
        .features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|f| f == c::POST_ATTACHMENTS_FEATURE);
    if !supported {
        return Err(POST_ATTACHMENTS_UNSUPPORTED_ERROR.into());
    }
    Ok((route, generation))
}

#[allow(clippy::too_many_arguments)]
async fn fetch_chunk(
    route: &route::Handle,
    generation: u64,
    mission: &str,
    event_id: &str,
    index: u32,
    variant: c::AttachmentFetchVariant,
    offset: u64,
    cancel: &CancellationToken,
    per_request_timeout: Duration,
) -> std::result::Result<c::AttachmentFetchResult, String> {
    if cancel.is_cancelled() {
        return Err("Attachment fetch was cancelled.".into());
    }
    if route.generation() != generation || !route.ready.load(Ordering::Acquire) {
        return Err("Remote connection dropped during download.".into());
    }
    let req_deadline = Instant::now() + per_request_timeout;

    loop {
        if cancel.is_cancelled() {
            return Err("Attachment fetch was cancelled.".into());
        }
        if route.generation() != generation || !route.ready.load(Ordering::Acquire) {
            return Err("Remote connection dropped during download.".into());
        }
        let id = route.next_id();
        let request = c::AttachmentFetchRequest {
            id,
            mission: mission.to_owned(),
            event_id: event_id.to_owned(),
            index,
            variant,
            offset,
            max_bytes: Some(UPLOAD_CHUNK_SIZE as u32),
        };
        let (admit_tx, admit_rx) = oneshot::channel();
        let send_fut = route.send(route::Command::AttachmentFetch {
            generation,
            request,
            deadline: req_deadline,
            cancel: cancel.clone(),
            headroom_bytes: Some(UPLOAD_OUTGOING_HEADROOM),
            reply: admit_tx,
        });
        let send_res = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("Attachment fetch was cancelled.".into()),
            _ = tokio::time::sleep_until(req_deadline) => {
                return Err("Attachment download timed out.".into());
            }
            res = send_fut => res,
        };
        if send_res.is_err() {
            return Err("Remote connection dropped during download.".into());
        }
        let admit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("Attachment fetch was cancelled.".into()),
            _ = tokio::time::sleep_until(req_deadline) => {
                return Err("Attachment download timed out.".into());
            }
            res = admit_rx => res.map_err(|_| "Remote connection dropped during download.".to_owned())?,
        };
        match admit {
            UploadAdmit::Admitted(reply_rx) => {
                let value = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err("Attachment fetch was cancelled.".into()),
                    _ = tokio::time::sleep_until(req_deadline) => {
                        return Err("Attachment download timed out.".into());
                    }
                    res = reply_rx => match res {
                        Ok(Ok(val)) => val,
                        Ok(Err(err)) => return Err(err.message),
                        Err(_) => return Err("Remote connection dropped during download.".into()),
                    }
                };
                return serde_json::from_value(value)
                    .map_err(|_| "Invalid attachmentFetch reply from host.".to_owned());
            }
            UploadAdmit::Rejected(err) => return Err(err.message),
            UploadAdmit::RetryHeadroom => {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err("Attachment fetch was cancelled.".into()),
                    _ = tokio::time::sleep_until(req_deadline) => {
                        return Err("Attachment download timed out.".into());
                    }
                    _ = tokio::time::sleep(Duration::from_millis(15)) => {}
                }
            }
        }
    }
}

fn thumbnail_semaphore(client: &Client, fingerprint: &str) -> Arc<Semaphore> {
    let mut map = client
        .0
        .thumbnail_semaphores
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        map.entry(fingerprint.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_CONCURRENT_THUMBNAILS_PER_ROUTE))),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn fetch_attachment(
    client: &Client,
    computer: String,
    mission: String,
    event_id: String,
    index: u32,
    variant: RemoteAttachmentVariant,
    op_id: String,
    ipc_cancel: CancellationToken,
) -> std::result::Result<RemoteAttachmentFile, String> {
    if !valid_cache_component(&mission) || !valid_cache_component(&event_id) {
        return Err("Invalid mission or event identifier.".into());
    }
    let (route, generation) = require_attachment_route(client, &computer)?;
    let fingerprint = route.fingerprint.clone();
    if !valid_cache_component(&fingerprint) {
        return Err("Invalid computer identity.".into());
    }
    let key = CacheKey {
        fingerprint: fingerprint.clone(),
        mission: mission.clone(),
        event_id: event_id.clone(),
        index,
        variant,
    };

    if let Some(cached) = client.0.attachment_cache.get_cached(&key) {
        return Ok(cached);
    }

    let (op, _op_guard) = register_attachment_op(client, &op_id, &ipc_cancel);
    let op_cancel = op.cancel.clone();
    let waiter_id = format!("{op_id}-{}", ulid::Ulid::new());

    let (in_flight, should_spawn) = {
        let mut active = client
            .0
            .in_flight_attachments
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = active
            .get(&key)
            .filter(|entry| !entry.fetch_cancel.is_cancelled())
        {
            existing
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(waiter_id.clone());
            (Arc::clone(existing), false)
        } else {
            let (done_tx, done_rx) = watch::channel(None);
            let fetch_cancel = CancellationToken::new();
            let mut waiters = HashSet::new();
            waiters.insert(waiter_id.clone());
            let entry = Arc::new(InFlightFetch {
                done: done_rx,
                waiters: StdMutex::new(waiters),
                fetch_cancel: fetch_cancel.clone(),
            });
            active.insert(key.clone(), Arc::clone(&entry));

            let task_client = client.clone();
            let task_key = key.clone();
            let task_route = route.clone();
            let task_entry = Arc::clone(&entry);
            tokio::spawn(async move {
                let result = run_cached_fetch(
                    &task_client,
                    &task_route,
                    generation,
                    &task_key,
                    fetch_cancel,
                )
                .await;
                let _ = done_tx.send(Some(result));
                let mut active = task_client
                    .0
                    .in_flight_attachments
                    .active
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if active
                    .get(&task_key)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &task_entry))
                {
                    active.remove(&task_key);
                }
            });
            (entry, true)
        }
    };
    let _ = should_spawn;

    let mut done_rx = in_flight.done.clone();
    loop {
        if let Some(result) = done_rx.borrow().clone() {
            return result;
        }
        tokio::select! {
            biased;
            _ = op_cancel.cancelled() => {
                let mut active = client
                    .0
                    .in_flight_attachments
                    .active
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut waiters = in_flight.waiters.lock().unwrap_or_else(|e| e.into_inner());
                waiters.remove(&waiter_id);
                if waiters.is_empty() {
                    in_flight.fetch_cancel.cancel();
                    if active
                        .get(&key)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &in_flight))
                    {
                        active.remove(&key);
                    }
                }
                return Err("Attachment fetch was cancelled.".into());
            }
            changed = done_rx.changed() => {
                if changed.is_err() {
                    return Err("Attachment fetch ended unexpectedly.".into());
                }
            }
        }
    }
}

async fn run_cached_fetch(
    client: &Client,
    route: &route::Handle,
    generation: u64,
    key: &CacheKey,
    cancel: CancellationToken,
) -> std::result::Result<RemoteAttachmentFile, String> {
    let expected_epoch = client.0.attachment_cache.wipe_epoch(&key.fingerprint);
    let _thumb_permit = if key.variant == RemoteAttachmentVariant::Thumbnail {
        let sem = thumbnail_semaphore(client, &key.fingerprint);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("Attachment fetch was cancelled.".into()),
            permit = sem.acquire_owned() => Some(permit.map_err(|_| "Attachment fetch cancelled.".to_owned())?),
        }
    } else {
        None
    };

    if let Some(cached) = client.0.attachment_cache.get_cached(key) {
        return Ok(cached);
    }

    #[cfg(test)]
    let per_request_timeout = client
        .0
        .hooks
        .upload_request_timeout_override
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(UPLOAD_REQUEST_TIMEOUT);
    #[cfg(not(test))]
    let per_request_timeout = UPLOAD_REQUEST_TIMEOUT;

    let dest = client.0.attachment_cache.entry_path(key);
    let cache_root = client.0.attachment_cache.root.clone();
    let parent = dest
        .parent()
        .ok_or_else(|| "Invalid cache destination.".to_owned())?
        .to_path_buf();

    client.0.attachment_cache.mark_in_flight(&dest);
    struct InFlightPathGuard {
        cache: Arc<AttachmentCache>,
        dest: PathBuf,
    }
    impl Drop for InFlightPathGuard {
        fn drop(&mut self) {
            self.cache.unmark_in_flight(&self.dest);
        }
    }
    let _path_guard = InFlightPathGuard {
        cache: Arc::clone(&client.0.attachment_cache),
        dest: dest.clone(),
    };

    let part_prefix = format!(".{}-{}.", key.index, key.variant_slug());
    let mut part = tokio::task::spawn_blocking(move || {
        ensure_private_dir_tree(&cache_root, &parent)?;
        tempfile::Builder::new()
            .prefix(&part_prefix)
            .suffix(".part")
            .tempfile_in(&parent)
    })
    .await
    .map_err(|_| "Cache file worker failed.".to_owned())?
    .map_err(|err| format!("Could not prepare attachment cache: {err}"))?;

    let wire_variant: c::AttachmentFetchVariant = key.variant.into();
    let mut offset = 0u64;
    let mut expected_total: Option<u64> = None;
    let mut media_type: Option<String> = None;

    loop {
        let chunk = fetch_chunk(
            route,
            generation,
            &key.mission,
            &key.event_id,
            key.index,
            wire_variant,
            offset,
            &cancel,
            per_request_timeout,
        )
        .await?;
        if chunk.total_bytes > MAX_UPLOAD_FILE_BYTES {
            return Err("Attachment exceeds the 10 MiB remote transfer limit.".into());
        }
        if chunk.offset != offset {
            return Err("Host returned an out-of-order attachment chunk.".into());
        }
        match expected_total {
            None => expected_total = Some(chunk.total_bytes),
            Some(prev) if prev != chunk.total_bytes => {
                return Err("Attachment size changed on the host during download.".into());
            }
            Some(_) => {}
        }
        if media_type.is_none() {
            media_type = chunk.media_type;
        }
        let len = chunk.data.0.len() as u64;
        if offset.saturating_add(len) > chunk.total_bytes {
            return Err("Host returned more bytes than declared.".into());
        }
        if len > 0 {
            let bytes = chunk.data.0;
            let mut file = part;
            part =
                tokio::task::spawn_blocking(move || -> std::io::Result<tempfile::NamedTempFile> {
                    file.write_all(&bytes)?;
                    Ok(file)
                })
                .await
                .map_err(|_| "Cache write worker failed.".to_owned())?
                .map_err(|err| format!("Could not write cached attachment: {err}"))?;
            offset += len;
        } else if !chunk.eof {
            return Err("Host returned an empty attachment chunk before EOF.".into());
        }
        if chunk.eof {
            if offset != chunk.total_bytes {
                return Err("Attachment download ended before reaching expected size.".into());
            }
            break;
        }
    }

    let cache = Arc::clone(&client.0.attachment_cache);
    let fingerprint = key.fingerprint.clone();
    tokio::task::spawn_blocking(move || {
        cache.commit(
            part,
            &dest,
            offset,
            media_type,
            &fingerprint,
            expected_epoch,
        )
    })
    .await
    .map_err(|_| "Cache commit worker failed.".to_owned())?
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn save_attachment(
    client: &Client,
    computer: String,
    mission: String,
    event_id: String,
    index: u32,
    dest_path: PathBuf,
    op_id: String,
    ipc_cancel: CancellationToken,
) -> std::result::Result<u64, String> {
    if !dest_path.is_absolute() {
        return Err("Save destination must be an absolute path.".into());
    }
    let parent = dest_path
        .parent()
        .ok_or_else(|| "Save destination has no parent directory.".to_owned())?
        .to_path_buf();
    let (route, generation) = require_attachment_route(client, &computer)?;
    let (op, _op_guard) = register_attachment_op(client, &op_id, &ipc_cancel);
    let op_cancel = op.cancel.clone();

    #[cfg(test)]
    let per_request_timeout = client
        .0
        .hooks
        .upload_request_timeout_override
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(UPLOAD_REQUEST_TIMEOUT);
    #[cfg(not(test))]
    let per_request_timeout = UPLOAD_REQUEST_TIMEOUT;

    let mut part = tokio::task::spawn_blocking(move || {
        tempfile::Builder::new()
            .prefix(".runner-download-")
            .suffix(".part")
            .tempfile_in(&parent)
    })
    .await
    .map_err(|_| "Save file worker failed.".to_owned())?
    .map_err(|err| format!("Could not create save destination: {err}"))?;

    let mut offset = 0u64;
    let mut expected_total: Option<u64> = None;
    let mut last_emit: Option<Instant> = None;

    loop {
        let chunk = fetch_chunk(
            &route,
            generation,
            &mission,
            &event_id,
            index,
            c::AttachmentFetchVariant::Original,
            offset,
            &op_cancel,
            per_request_timeout,
        )
        .await?;
        if chunk.total_bytes > MAX_UPLOAD_FILE_BYTES {
            return Err("File exceeds the 10 MiB remote transfer limit.".into());
        }
        if chunk.offset != offset {
            return Err("Host returned an out-of-order attachment chunk.".into());
        }
        match expected_total {
            None => expected_total = Some(chunk.total_bytes),
            Some(prev) if prev != chunk.total_bytes => {
                return Err("File size changed on the host during download.".into());
            }
            Some(_) => {}
        }
        let len = chunk.data.0.len() as u64;
        if offset.saturating_add(len) > chunk.total_bytes {
            return Err("Host returned more bytes than declared.".into());
        }
        if len > 0 {
            let bytes = chunk.data.0;
            let mut file = part;
            part =
                tokio::task::spawn_blocking(move || -> std::io::Result<tempfile::NamedTempFile> {
                    file.write_all(&bytes)?;
                    Ok(file)
                })
                .await
                .map_err(|_| "Save write worker failed.".to_owned())?
                .map_err(|err| format!("Could not write saved file: {err}"))?;
            offset += len;
        } else if !chunk.eof {
            return Err("Host returned an empty attachment chunk before EOF.".into());
        }

        let now = Instant::now();
        let should_emit = chunk.eof
            || last_emit.is_none_or(|prev| {
                now.saturating_duration_since(prev) >= DOWNLOAD_PROGRESS_MIN_INTERVAL
            });
        if should_emit {
            last_emit = Some(now);
            client.0.events.emit(
                "remote/attachment-download-progress",
                &RemoteAttachmentDownloadProgress {
                    op_id: op_id.clone(),
                    computer: computer.clone(),
                    mission: mission.clone(),
                    event_id: event_id.clone(),
                    index,
                    received_bytes: offset,
                    total_bytes: chunk.total_bytes,
                },
            );
        }

        if chunk.eof {
            if offset != chunk.total_bytes {
                return Err("Attachment download ended before reaching expected size.".into());
            }
            break;
        }
    }

    #[cfg(test)]
    {
        let gate = client
            .0
            .hooks
            .save_before_commit_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
    }

    let op_for_commit = Arc::clone(&op);
    tokio::task::spawn_blocking(move || -> std::result::Result<(), String> {
        if op_for_commit.cancel.is_cancelled() {
            return Err("Attachment download was cancelled.".into());
        }
        part.as_file()
            .sync_all()
            .map_err(|err| format!("Could not sync saved file: {err}"))?;
        let mut gate = op_for_commit
            .commit_gate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if op_for_commit.cancel.is_cancelled() || *gate == AttachmentCommitState::Cancelled {
            drop(part);
            return Err("Attachment download was cancelled.".into());
        }
        *gate = AttachmentCommitState::Committing;
        part.persist(&dest_path)
            .map_err(|err| format!("Could not move saved file into place: {}", err.error))?;
        Ok(())
    })
    .await
    .map_err(|_| "Save finalize worker failed.".to_owned())??;

    Ok(offset)
}
