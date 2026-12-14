//! Pixel handoff transport between `runnerd` and local `TerminalMirror`s.
//!
//! `runnerd` writes decoded image/frame pixels once to a private `0600` file
//! inside a `0700` directory it owns (`t=f`), and every local mirror reads that
//! file without base64 or per-subscriber socket copies. Superseded files are
//! removed after a grace period, on session exit, and on `runnerd` startup.
//!
//! On Unix, a shared-memory helper (`t=s`) is also provided for benchmarking
//! against the file transport.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::vt::{KittyImageFormat, KittyImagePixels};

pub const DEFAULT_GRACE_PERIOD: Duration = Duration::from_secs(2);

static NEXT_FILE_SEQ: AtomicU64 = AtomicU64::new(1);
static NEXT_EPHEMERAL_DIR: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PixelTransportMode {
    #[default]
    File,
    #[cfg(unix)]
    SharedMemory,
}

/// Converts stored Ghostty pixels into a Kitty relay format (`f=24` for RGB,
/// `f=32` for RGBA; Gray and GrayAlpha expand to RGBA).
pub(crate) fn normalize_relay_pixels(pixels: &KittyImagePixels) -> (u8, Vec<u8>) {
    match pixels.format {
        KittyImageFormat::Rgb => (24, pixels.data.clone()),
        KittyImageFormat::Rgba => (32, pixels.data.clone()),
        KittyImageFormat::Gray => {
            let mut out = Vec::with_capacity(pixels.data.len() * 4);
            for &g in &pixels.data {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            (32, out)
        }
        KittyImageFormat::GrayAlpha => {
            let mut out = Vec::with_capacity((pixels.data.len() / 2) * 4);
            for chunk in pixels.data.as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            (32, out)
        }
    }
}

/// Reference to a pixel handoff ready to be base64-encoded into a relayed
/// Kitty graphics command payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HandoffRef {
    pub medium: char,
    pub payload: String,
    pub path: Option<PathBuf>,
}

struct RetiredEntry {
    deadline: Instant,
    session_id: String,
    path: PathBuf,
}

struct ActiveEntry {
    transmission: u64,
    path: PathBuf,
}

struct StoreInner {
    active: HashMap<(String, u8, u32, u32), ActiveEntry>,
    retired: VecDeque<RetiredEntry>,
    shutdown: bool,
}

/// Manages private `0600` pixel handoff files in a `0700` directory owned by
/// `runnerd`, retiring superseded handoffs after a grace period and purging
/// per-session files on session exit and stale files on startup.
pub struct RelayStore {
    dir: PathBuf,
    remove_dir_on_drop: bool,
    grace_period: Duration,
    mode: PixelTransportMode,
    inner: Arc<(Mutex<StoreInner>, Condvar)>,
    reaper: Mutex<Option<thread::JoinHandle<()>>>,
}

impl RelayStore {
    /// Creates a `RelayStore` rooted at `dir`, enforcing `0700` permissions on
    /// Unix and purging any stale files left behind by a previous `runnerd`.
    pub fn new(dir: PathBuf) -> io::Result<Self> {
        Self::with_options(dir, DEFAULT_GRACE_PERIOD, PixelTransportMode::File, false)
    }

    pub fn with_grace_period(dir: PathBuf, grace_period: Duration) -> io::Result<Self> {
        Self::with_options(dir, grace_period, PixelTransportMode::File, false)
    }

    pub fn with_mode(
        dir: PathBuf,
        grace_period: Duration,
        mode: PixelTransportMode,
    ) -> io::Result<Self> {
        Self::with_options(dir, grace_period, mode, false)
    }

    /// Creates an isolated per-instance store inside `std::env::temp_dir()`
    /// whose directory is removed on drop (used by standalone unit tests).
    pub fn ephemeral() -> io::Result<Self> {
        let id = NEXT_EPHEMERAL_DIR.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("runner-kitty-relay-{}-{id}", std::process::id()));
        Self::with_options(dir, DEFAULT_GRACE_PERIOD, PixelTransportMode::File, true)
    }

    fn with_options(
        dir: PathBuf,
        grace_period: Duration,
        mode: PixelTransportMode,
        remove_dir_on_drop: bool,
    ) -> io::Result<Self> {
        ensure_private_dir(&dir)?;
        purge_directory_files(&dir);

        let inner = Arc::new((
            Mutex::new(StoreInner {
                active: HashMap::new(),
                retired: VecDeque::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));

        let reaper_inner = Arc::clone(&inner);
        let reaper = thread::Builder::new()
            .name("kitty-relay-reaper".into())
            .spawn(move || reaper_loop(&reaper_inner))?;

        Ok(Self {
            dir,
            remove_dir_on_drop,
            grace_period,
            mode,
            inner,
            reaper: Mutex::new(Some(reaper)),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn mode(&self) -> PixelTransportMode {
        self.mode
    }

    /// Writes decoded pixels for `(session_id, image_id, generation, frame)` on
    /// screen `0` (primary) into a handoff object and retires any previous
    /// handoff for the same key after the grace period.
    pub fn write_handoff(
        &self,
        session_id: &str,
        image_id: u32,
        generation: u64,
        frame: u32,
        pixels: &[u8],
    ) -> io::Result<HandoffRef> {
        self.write_handoff_for_screen(
            session_id, 0, image_id, generation, generation, frame, pixels,
        )
    }

    /// Writes decoded pixels for `(session_id, screen_idx, image_id, frame)`
    /// tagging the active entry with `transmission` so screen reconciliation
    /// retires stale animation frames when an image is replaced or cleared.
    #[allow(clippy::too_many_arguments)]
    pub fn write_handoff_for_screen(
        &self,
        session_id: &str,
        screen_idx: u8,
        image_id: u32,
        transmission: u64,
        generation: u64,
        frame: u32,
        pixels: &[u8],
    ) -> io::Result<HandoffRef> {
        match self.mode {
            PixelTransportMode::File => {
                let path = self.write_file(session_id, image_id, generation, frame, pixels)?;
                #[cfg(all(unix, feature = "test-support"))]
                runner_core::protocol::terminal::graphics_bench::mark("file", pixels.len() as u64);
                let payload = path.to_string_lossy().into_owned();
                let mut guard = self.inner.0.lock().unwrap();
                let key = (session_id.to_owned(), screen_idx, image_id, frame);
                if let Some(old) = guard.active.insert(
                    key,
                    ActiveEntry {
                        transmission,
                        path: path.clone(),
                    },
                ) {
                    guard.retired.push_back(RetiredEntry {
                        deadline: Instant::now() + self.grace_period,
                        session_id: session_id.to_owned(),
                        path: old.path,
                    });
                    self.inner.1.notify_one();
                }
                Ok(HandoffRef {
                    medium: 'f',
                    payload,
                    path: Some(path),
                })
            }
            #[cfg(unix)]
            PixelTransportMode::SharedMemory => {
                let name = write_shm_object(pixels)?;
                Ok(HandoffRef {
                    medium: 's',
                    payload: name,
                    path: None,
                })
            }
        }
    }

    fn write_file(
        &self,
        session_id: &str,
        image_id: u32,
        generation: u64,
        frame: u32,
        pixels: &[u8],
    ) -> io::Result<PathBuf> {
        let seq = NEXT_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_session: String = session_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(48)
            .collect();
        let tmp_path = self.dir.join(format!(".tmp-{seq}"));
        let final_path = self.dir.join(format!(
            "{safe_session}-{image_id}-{generation}-{frame}-{seq}.raw"
        ));

        let mut file = open_private_new_file(&tmp_path)?;
        if let Err(err) = file.write_all(pixels) {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        drop(file);
        if let Err(err) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(final_path)
    }

    /// Retires every active handoff for `(session_id, screen_idx, image_id)`
    /// across all frames (called when an image is deleted or evicted).
    pub fn retire_image(&self, session_id: &str, screen_idx: u8, image_id: u32) {
        let mut guard = self.inner.0.lock().unwrap();
        let deadline = Instant::now() + self.grace_period;
        let keys: Vec<_> = guard
            .active
            .keys()
            .filter(|(sid, scr, id, _)| sid == session_id && *scr == screen_idx && *id == image_id)
            .cloned()
            .collect();
        let mut pushed = false;
        for key in keys {
            if let Some(entry) = guard.active.remove(&key) {
                guard.retired.push_back(RetiredEntry {
                    deadline,
                    session_id: key.0,
                    path: entry.path,
                });
                pushed = true;
            }
        }
        if pushed {
            self.inner.1.notify_one();
        }
    }

    /// Retires active animation-frame handoffs (`frame >= 1`) for one image
    /// after frame deletion or root-frame promotion (`d=f` / `d=F`).
    pub fn retire_image_frames(&self, session_id: &str, screen_idx: u8, image_id: u32) {
        let mut guard = self.inner.0.lock().unwrap();
        let deadline = Instant::now() + self.grace_period;
        let keys: Vec<_> = guard
            .active
            .keys()
            .filter(|(sid, scr, id, frame)| {
                sid == session_id && *scr == screen_idx && *id == image_id && *frame >= 1
            })
            .cloned()
            .collect();
        let mut pushed = false;
        for key in keys {
            if let Some(entry) = guard.active.remove(&key) {
                guard.retired.push_back(RetiredEntry {
                    deadline,
                    session_id: key.0,
                    path: entry.path,
                });
                pushed = true;
            }
        }
        if pushed {
            self.inner.1.notify_one();
        }
    }

    /// Reconciles active handoffs on `(session_id, screen_idx)` against the
    /// live Ghostty image table (`image_id -> (transmission, frame_count)`).
    /// Retires handoffs for images cleared outside `process_command` (e.g.
    /// `CSI 2 J`), stale frames after replacing an animation with a static
    /// image, and frames beyond the current `frame_count`.
    pub fn reconcile_screen(
        &self,
        session_id: &str,
        screen_idx: u8,
        live_images: &HashMap<u32, (u64, u32)>,
    ) {
        let mut guard = self.inner.0.lock().unwrap();
        let deadline = Instant::now() + self.grace_period;
        let stale_keys: Vec<_> = guard
            .active
            .iter()
            .filter_map(|(key, entry)| {
                let (sid, scr, img_id, frame) = key;
                if sid != session_id || *scr != screen_idx {
                    return None;
                }
                let keep = live_images.get(img_id).is_some_and(|&(tx, frame_count)| {
                    entry.transmission == tx && *frame <= frame_count
                });
                (!keep).then(|| key.clone())
            })
            .collect();
        let mut pushed = false;
        for key in stale_keys {
            if let Some(entry) = guard.active.remove(&key) {
                guard.retired.push_back(RetiredEntry {
                    deadline,
                    session_id: key.0,
                    path: entry.path,
                });
                pushed = true;
            }
        }
        if pushed {
            self.inner.1.notify_one();
        }
    }

    /// Retires active handoffs for any image in `session_id` not in `keep_ids`.
    pub fn retire_session_except(&self, session_id: &str, keep_ids: &HashSet<u32>) {
        let mut guard = self.inner.0.lock().unwrap();
        let deadline = Instant::now() + self.grace_period;
        let keys: Vec<_> = guard
            .active
            .keys()
            .filter(|(sid, _, id, _)| sid == session_id && !keep_ids.contains(id))
            .cloned()
            .collect();
        let mut pushed = false;
        for key in keys {
            if let Some(entry) = guard.active.remove(&key) {
                guard.retired.push_back(RetiredEntry {
                    deadline,
                    session_id: key.0,
                    path: entry.path,
                });
                pushed = true;
            }
        }
        if pushed {
            self.inner.1.notify_one();
        }
    }

    /// Immediately removes all active and retired handoff files belonging to
    /// `session_id` (called when a session exits or its terminal is released).
    pub fn cleanup_session(&self, session_id: &str) {
        let mut to_remove = Vec::new();
        {
            let mut guard = self.inner.0.lock().unwrap();
            let active_keys: Vec<_> = guard
                .active
                .keys()
                .filter(|(sid, _, _, _)| sid == session_id)
                .cloned()
                .collect();
            for key in active_keys {
                if let Some(entry) = guard.active.remove(&key) {
                    to_remove.push(entry.path);
                }
            }
            let mut kept = VecDeque::with_capacity(guard.retired.len());
            while let Some(entry) = guard.retired.pop_front() {
                if entry.session_id == session_id {
                    to_remove.push(entry.path);
                } else {
                    kept.push_back(entry);
                }
            }
            guard.retired = kept;
        }
        for path in to_remove {
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for RelayStore {
    fn drop(&mut self) {
        {
            let mut guard = self.inner.0.lock().unwrap();
            guard.shutdown = true;
            self.inner.1.notify_all();
        }
        if let Some(handle) = self.reaper.lock().unwrap().take() {
            let _ = handle.join();
        }
        if self.remove_dir_on_drop {
            purge_directory_files(&self.dir);
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

fn reaper_loop(inner: &(Mutex<StoreInner>, Condvar)) {
    let mut guard = inner.0.lock().unwrap();
    loop {
        let now = Instant::now();
        let mut expired = Vec::new();
        while let Some(front) = guard.retired.front() {
            if front.deadline <= now {
                expired.push(guard.retired.pop_front().unwrap().path);
            } else {
                break;
            }
        }
        if !expired.is_empty() {
            drop(guard);
            for path in expired {
                let _ = fs::remove_file(path);
            }
            guard = inner.0.lock().unwrap();
            continue;
        }
        if guard.shutdown {
            break;
        }
        match guard.retired.front().map(|entry| entry.deadline) {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    let (next_guard, _) = inner.1.wait_timeout(guard, wait).unwrap();
                    guard = next_guard;
                }
            }
            None => {
                guard = inner.1.wait(guard).unwrap();
            }
        }
    }
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

fn open_private_new_file(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn purge_directory_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_file() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Writes `pixels` into a freshly created POSIX shared-memory object with a
/// macOS-safe short name (`<= 31` bytes including leading `/`). The caller or
/// Ghostty's `t=s` reader unlinks it.
#[cfg(unix)]
pub fn write_shm_object(pixels: &[u8]) -> io::Result<String> {
    use std::ffi::CString;
    let seq = NEXT_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() & 0xFFFF;
    let name = format!("/rkg-{pid:x}-{seq:x}");
    debug_assert!(name.len() < 31);
    let c_name = CString::new(name.as_str())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid shm name"))?;
    let fd = unsafe {
        libc::shm_open(
            c_name.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let write_res = (|| -> io::Result<()> {
        if unsafe { libc::ftruncate(fd, pixels.len() as libc::off_t) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if !pixels.is_empty() {
            let mapped = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    pixels.len(),
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd,
                    0,
                )
            };
            if mapped == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            unsafe {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), mapped.cast::<u8>(), pixels.len());
                libc::munmap(mapped, pixels.len());
            }
        }
        Ok(())
    })();
    unsafe {
        libc::close(fd);
    }
    if let Err(err) = write_res {
        unsafe {
            libc::shm_unlink(c_name.as_ptr());
        }
        return Err(err);
    }
    Ok(name)
}

#[cfg(all(unix, any(test, feature = "test-support")))]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessMetrics {
    pub cpu_ms: f64,
    pub max_rss_bytes: u64,
    pub phys_footprint_bytes: Option<u64>,
    pub disk_bytes_written: Option<u64>,
}

#[cfg(all(unix, any(test, feature = "test-support")))]
pub fn current_process_metrics() -> ProcessMetrics {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let (cpu_ms, max_rss_bytes) = if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0
    {
        let user_ms =
            usage.ru_utime.tv_sec as f64 * 1_000.0 + usage.ru_utime.tv_usec as f64 / 1_000.0;
        let sys_ms =
            usage.ru_stime.tv_sec as f64 * 1_000.0 + usage.ru_stime.tv_usec as f64 / 1_000.0;
        #[cfg(target_os = "macos")]
        let rss_bytes = usage.ru_maxrss.max(0) as u64;
        #[cfg(not(target_os = "macos"))]
        let rss_bytes = usage.ru_maxrss.max(0) as u64 * 1024;
        (user_ms + sys_ms, rss_bytes)
    } else {
        (0.0, 0)
    };

    #[cfg(target_os = "macos")]
    let (phys_footprint_bytes, disk_bytes_written) = {
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V4,
                (&mut info as *mut libc::rusage_info_v4).cast::<libc::rusage_info_t>(),
            )
        };
        if rc == 0 {
            (
                Some(info.ri_phys_footprint),
                Some(info.ri_diskio_byteswritten),
            )
        } else {
            (None, None)
        }
    };
    #[cfg(not(target_os = "macos"))]
    let (phys_footprint_bytes, disk_bytes_written) = (None, None);

    ProcessMetrics {
        cpu_ms,
        max_rss_bytes,
        phys_footprint_bytes,
        disk_bytes_written,
    }
}

#[cfg(all(unix, any(test, feature = "test-support")))]
pub fn shm_consumed(name: &str) -> bool {
    let name = std::ffi::CString::new(name).unwrap();
    let fd = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0) };
    if fd < 0 {
        return io::Error::last_os_error().kind() == io::ErrorKind::NotFound;
    }
    unsafe {
        libc::close(fd);
        libc::shm_unlink(name.as_ptr());
    }
    false
}

#[cfg(unix)]
pub fn unlink_shm_object(name: &str) {
    if let Ok(c_name) = std::ffi::CString::new(name) {
        unsafe {
            libc::shm_unlink(c_name.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_transport_sets_private_permissions_and_cleans_up_on_supersede_exit_and_startup() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("kitty-relay");

        // Stale file from a previous daemon run is purged on startup.
        fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("stale-from-previous-run.raw");
        fs::write(&stale, b"stale").unwrap();

        let store = RelayStore::with_grace_period(dir.clone(), Duration::from_millis(40)).unwrap();
        assert!(!stale.exists(), "startup must purge stale relay files");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
        }

        let first = store
            .write_handoff("sess-a", 1, 1, 0, &[1, 2, 3, 4])
            .unwrap();
        let first_path = first.path.clone().unwrap();
        assert!(first_path.exists());
        assert_eq!(fs::read(&first_path).unwrap(), &[1, 2, 3, 4]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&first_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
        }

        // Superseding image 1 retires the first file after the grace period.
        let second = store
            .write_handoff("sess-a", 1, 2, 0, &[5, 6, 7, 8])
            .unwrap();
        let second_path = second.path.clone().unwrap();
        assert!(second_path.exists());

        let deadline = Instant::now() + Duration::from_secs(2);
        while first_path.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !first_path.exists(),
            "superseded handoff must be removed after grace period"
        );
        assert!(second_path.exists());

        // Session exit removes active files immediately.
        let other = store
            .write_handoff("sess-b", 1, 1, 0, &[9, 10, 11, 12])
            .unwrap();
        let other_path = other.path.clone().unwrap();
        store.cleanup_session("sess-a");
        assert!(!second_path.exists());
        assert!(other_path.exists());
    }
}
