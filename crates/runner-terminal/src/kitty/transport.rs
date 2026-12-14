//! Unix graphics fixtures and process counters for the release benchmark.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Writes `pixels` into a freshly created POSIX shared-memory object with a
/// macOS-safe short name (`<= 31` bytes including leading `/`). The caller or
/// Ghostty's `t=s` reader unlinks it.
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

#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessMetrics {
    pub cpu_ms: f64,
    pub max_rss_bytes: u64,
    pub phys_footprint_bytes: Option<u64>,
    pub disk_bytes_written: Option<u64>,
}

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
