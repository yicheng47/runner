use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

const APP_IDENTIFIER: &str = "com.wycstudios.runner";

/// Windows debug-only environment variable that isolates a development profile's
/// data directory, named pipes, and single-instance lock without changing
/// `%APPDATA%` or `%USERPROFILE%`.
pub const DEV_DATA_DIR_ENV: &str = "RUNNER_DEV_DATA_DIR";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcEndpoint(pub PathBuf);

impl fmt::Display for IpcEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

pub fn app_identifier(debug: bool) -> String {
    if debug {
        format!("{APP_IDENTIFIER}-dev")
    } else {
        APP_IDENTIFIER.to_string()
    }
}

/// Returns the validated private development data directory configured via
/// `RUNNER_DEV_DATA_DIR` on Windows debug builds, `Ok(None)` when unset (or on
/// release, macOS, and Linux builds), and `Err` if set to an empty or invalid
/// path.
pub fn dev_data_dir_override() -> io::Result<Option<PathBuf>> {
    #[cfg(all(windows, debug_assertions))]
    {
        let Some(raw) = std::env::var_os(DEV_DATA_DIR_ENV) else {
            return Ok(None);
        };
        parse_windows_dev_data_dir(&raw).map(Some)
    }
    #[cfg(not(all(windows, debug_assertions)))]
    {
        Ok(None)
    }
}

/// Returns the verbatim `RUNNER_DEV_DATA_DIR` environment string when a valid
/// private development profile is active on Windows debug builds, `Ok(None)`
/// when unset (or on release, macOS, and Linux builds), and `Err` if invalid.
pub fn dev_data_dir_env_value() -> io::Result<Option<String>> {
    #[cfg(all(windows, debug_assertions))]
    {
        let Some(raw) = std::env::var_os(DEV_DATA_DIR_ENV) else {
            return Ok(None);
        };
        let _ = parse_windows_dev_data_dir(&raw)?;
        Ok(Some(raw.to_string_lossy().into_owned()))
    }
    #[cfg(not(all(windows, debug_assertions)))]
    {
        Ok(None)
    }
}

/// Returns `true` when a valid private Windows debug `RUNNER_DEV_DATA_DIR`
/// profile is active. Always `false` on release, macOS, and Linux builds.
pub fn is_private_dev_profile() -> bool {
    dev_data_dir_override().ok().flatten().is_some()
}

#[cfg_attr(not(any(all(windows, debug_assertions), test)), allow(dead_code))]
pub(crate) fn parse_windows_dev_data_dir(raw: &OsStr) -> io::Result<PathBuf> {
    let Some(raw_str) = raw.to_str() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{DEV_DATA_DIR_ENV} must be valid UTF-8"),
        ));
    };
    if raw_str.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{DEV_DATA_DIR_ENV} must be a non-empty absolute local path"),
        ));
    }
    if raw_str != raw_str.trim() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{DEV_DATA_DIR_ENV} must not have leading or trailing whitespace: {raw_str:?}"),
        ));
    }
    if raw_str.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{DEV_DATA_DIR_ENV} must not contain NUL bytes"),
        ));
    }
    let (rest, verbatim) = match raw_str.strip_prefix(r"\\?\") {
        Some(after) => (after, true),
        None => (raw_str, false),
    };
    let bytes = rest.as_bytes();
    let valid_root = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || (!verbatim && bytes[2] == b'/'));
    if !valid_root {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{DEV_DATA_DIR_ENV} must be an absolute local Windows drive path (for example `C:\\Temp\\runner-dev`), got `{raw_str}`"
            ),
        ));
    }
    Ok(PathBuf::from(normalize_windows_lexical(raw_str)))
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn windows_dev_profile_suffix(path: &Path) -> String {
    let normalized = normalize_windows_lexical(&path.to_string_lossy()).to_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5]
    )
}

#[cfg(windows)]
fn active_windows_dev_data_dir(debug: bool) -> Option<PathBuf> {
    if !debug {
        return None;
    }
    dev_data_dir_override().ok().flatten()
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn windows_mcp_endpoint_for(
    debug: bool,
    private_dev_dir: Option<&Path>,
    test_override: Option<OsString>,
) -> IpcEndpoint {
    if let Some(endpoint) = test_override {
        return IpcEndpoint(endpoint.into());
    }
    IpcEndpoint(PathBuf::from(match (debug, private_dev_dir) {
        (true, Some(dir)) => format!(
            r"\\.\pipe\{}-{}",
            app_identifier(true),
            windows_dev_profile_suffix(dir)
        ),
        _ => format!(r"\\.\pipe\{}", app_identifier(debug)),
    }))
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn windows_daemon_endpoint_for(
    debug: bool,
    private_dev_dir: Option<&Path>,
    test_override: Option<OsString>,
) -> IpcEndpoint {
    if let Some(endpoint) = test_override {
        return IpcEndpoint(endpoint.into());
    }
    IpcEndpoint(PathBuf::from(match (debug, private_dev_dir) {
        (true, Some(dir)) => format!(
            r"\\.\pipe\com.wycstudios.runnerd-dev-{}",
            windows_dev_profile_suffix(dir)
        ),
        (true, None) => r"\\.\pipe\com.wycstudios.runnerd-dev".to_owned(),
        (false, _) => r"\\.\pipe\com.wycstudios.runnerd".to_owned(),
    }))
}

/// Returns the Windows single-instance identifier passed to `single_instance::claim`.
/// Scopes to `com.wycstudios.runner-dev-<hash>` only when a private development
/// data directory is active on Windows debug builds.
pub fn windows_instance_identifier(debug: bool, private_dev_dir: Option<&Path>) -> String {
    #[cfg(any(test, all(windows, debug_assertions)))]
    if debug && let Some(dir) = private_dev_dir {
        return format!(
            "{}-{}",
            app_identifier(true),
            windows_dev_profile_suffix(dir)
        );
    }
    #[cfg(not(any(test, all(windows, debug_assertions))))]
    let _ = private_dev_dir;
    app_identifier(debug)
}

pub fn resolve_app_data_dir(debug: bool) -> io::Result<PathBuf> {
    if debug && let Some(dir) = dev_data_dir_override()? {
        return Ok(dir);
    }
    let home = home_dir().ok_or_else(|| io::Error::other("home directory unavailable"))?;
    Ok(app_data_dir_for_home(&home, debug))
}

pub fn app_data_dir(debug: bool) -> Option<PathBuf> {
    resolve_app_data_dir(debug).ok()
}

/// On Windows and Linux, `home` is the fallback when APPDATA or XDG_DATA_HOME is unset.
pub fn app_data_dir_for_home(home: &Path, debug: bool) -> PathBuf {
    #[cfg(target_os = "macos")]
    let base = home.join("Library").join("Application Support");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local").join("share"));
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Roaming"));
    base.join(app_identifier(debug))
}

pub fn resolve_log_dir(debug: bool) -> io::Result<PathBuf> {
    if debug && let Some(dir) = dev_data_dir_override()? {
        return Ok(dir.join("logs"));
    }
    let home = home_dir().ok_or_else(|| io::Error::other("home directory unavailable"))?;
    Ok(log_dir_for_home(&home, debug))
}

pub fn log_dir(debug: bool) -> Option<PathBuf> {
    resolve_log_dir(debug).ok()
}

pub fn log_dir_for_home(home: &Path, debug: bool) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Logs")
            .join(app_identifier(debug))
    }
    #[cfg(not(target_os = "macos"))]
    {
        app_data_dir_for_home(home, debug).join("logs")
    }
}

pub fn resolve_mcp_endpoint(app_data_dir: &Path, debug: bool) -> io::Result<IpcEndpoint> {
    if debug {
        let _ = dev_data_dir_override()?;
    }
    Ok(mcp_endpoint(app_data_dir, debug))
}

pub fn mcp_endpoint(app_data_dir: &Path, debug: bool) -> IpcEndpoint {
    #[cfg(unix)]
    {
        let _ = debug;
        IpcEndpoint(app_data_dir.join("mcp.sock"))
    }
    #[cfg(windows)]
    {
        let _ = app_data_dir;
        #[cfg(debug_assertions)]
        let test_override = std::env::var_os("RUNNER_TEST_MCP_ENDPOINT");
        #[cfg(not(debug_assertions))]
        let test_override = None;
        let private_dir = active_windows_dev_data_dir(debug);
        windows_mcp_endpoint_for(debug, private_dir.as_deref(), test_override)
    }
}

pub fn resolve_daemon_endpoint(app_data_dir: &Path, debug: bool) -> io::Result<IpcEndpoint> {
    if debug {
        let _ = dev_data_dir_override()?;
    }
    Ok(daemon_endpoint(app_data_dir, debug))
}

pub fn daemon_endpoint(app_data_dir: &Path, debug: bool) -> IpcEndpoint {
    #[cfg(unix)]
    {
        let _ = debug;
        IpcEndpoint(app_data_dir.join("runnerd.sock"))
    }
    #[cfg(windows)]
    {
        let _ = app_data_dir;
        #[cfg(debug_assertions)]
        let test_override = std::env::var_os("RUNNER_TEST_DAEMON_ENDPOINT");
        #[cfg(not(debug_assertions))]
        let test_override = None;
        let private_dir = active_windows_dev_data_dir(debug);
        windows_daemon_endpoint_for(debug, private_dir.as_deref(), test_override)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_hooks {
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};

    use super::{normalize_checkout_path_lexical, normalized_checkout_starts_with};

    thread_local! {
        static FORBID_FS_SYSCALLS: Cell<bool> = const { Cell::new(false) };
        static FS_SYSCALL_COUNT: Cell<usize> = const { Cell::new(0) };
        static FORBIDDEN_PREFIXES: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
        static FS_SYSCALL_LOG: RefCell<Option<Vec<(String, PathBuf)>>> =
            const { RefCell::new(None) };
    }

    pub fn record_fs_syscall(op: &str, path: &Path) {
        FS_SYSCALL_COUNT.with(|count| count.set(count.get() + 1));
        FS_SYSCALL_LOG.with(|log| {
            if let Some(entries) = log.borrow_mut().as_mut() {
                entries.push((op.to_owned(), path.to_path_buf()));
            }
        });
        FORBID_FS_SYSCALLS.with(|forbid| {
            assert!(
                !forbid.get(),
                "forbidden synchronous filesystem call `{op}` on current thread for {}",
                path.display()
            );
        });
        FORBIDDEN_PREFIXES.with(|prefixes| {
            let prefixes = prefixes.borrow();
            if prefixes.is_empty() {
                return;
            }
            let lexical = normalize_checkout_path_lexical(path);
            for prefix in prefixes.iter() {
                assert!(
                    !normalized_checkout_starts_with(&lexical, prefix),
                    "forbidden synchronous filesystem call `{op}` under {} for {}",
                    prefix.display(),
                    path.display()
                );
            }
        });
    }

    /// Runs `f` while recording every `runner_core::app_paths` filesystem
    /// syscall made on the current thread as `(op, path)`.
    pub fn record_fs_syscalls<R>(f: impl FnOnce() -> R) -> (R, Vec<(String, PathBuf)>) {
        struct Guard(Option<Vec<(String, PathBuf)>>);
        impl Drop for Guard {
            fn drop(&mut self) {
                FS_SYSCALL_LOG.with(|log| {
                    *log.borrow_mut() = self.0.take();
                });
            }
        }
        let previous = FS_SYSCALL_LOG.with(|log| log.borrow_mut().replace(Vec::new()));
        let mut guard = Guard(previous);
        let result = f();
        let recorded = FS_SYSCALL_LOG
            .with(|log| std::mem::replace(&mut *log.borrow_mut(), guard.0.take()))
            .unwrap_or_default();
        std::mem::forget(guard);
        (result, recorded)
    }

    /// Runs `f` while asserting that the current thread performs zero blocking
    /// filesystem calls through `runner_core::app_paths` helpers.
    pub fn assert_no_fs_syscalls<R>(f: impl FnOnce() -> R) -> R {
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                FORBID_FS_SYSCALLS.with(|flag| flag.set(self.0));
            }
        }
        let prev = FORBID_FS_SYSCALLS.with(|flag| flag.replace(true));
        let before = FS_SYSCALL_COUNT.with(Cell::get);
        let _guard = Guard(prev);
        let result = f();
        let after = FS_SYSCALL_COUNT.with(Cell::get);
        assert_eq!(
            after, before,
            "unexpected synchronous filesystem call(s) on current thread"
        );
        result
    }

    /// Runs `f` while asserting that the current thread performs zero blocking
    /// filesystem calls under `forbidden_prefix`.
    pub fn assert_no_fs_syscalls_under<R>(forbidden_prefix: &Path, f: impl FnOnce() -> R) -> R {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                FORBIDDEN_PREFIXES.with(|prefixes| {
                    prefixes.borrow_mut().pop();
                });
            }
        }
        let normalized_prefix = normalize_checkout_path_lexical(forbidden_prefix);
        FORBIDDEN_PREFIXES.with(|prefixes| prefixes.borrow_mut().push(normalized_prefix));
        let _guard = Guard;
        f()
    }

    pub fn forbidden_prefixes_snapshot() -> Vec<PathBuf> {
        FORBIDDEN_PREFIXES.with(|prefixes| prefixes.borrow().clone())
    }

    pub fn with_forbidden_prefixes<R>(prefixes: Vec<PathBuf>, f: impl FnOnce() -> R) -> R {
        struct Guard(Vec<PathBuf>);
        impl Drop for Guard {
            fn drop(&mut self) {
                FORBIDDEN_PREFIXES.with(|cell| cell.replace(std::mem::take(&mut self.0)));
            }
        }
        let prev = FORBIDDEN_PREFIXES.with(|cell| cell.replace(prefixes));
        let _guard = Guard(prev);
        f()
    }
}

/// Normalizes `path` lexically without touching the filesystem: resolves `.`
/// and `..`, removes redundant separators, and on Windows strips `\\?\`
/// verbatim prefixes, unifies separators to `\`, and uppercases drive letters.
pub fn normalize_checkout_path_lexical(path: &Path) -> PathBuf {
    clean_lexical_path(path)
}

/// Normalizes `path` lexically without collapsing `..` components, so paths
/// that traverse a symlink (`a/link/../wt`) never conflate with `a/wt` prior
/// to off-thread filesystem canonicalization.
pub fn normalize_checkout_path_preserve_parents(path: &Path) -> PathBuf {
    clean_lexical_path_inner(path, false)
}

/// Returns `true` if `path` contains any `..` (`Component::ParentDir`) segment.
pub fn path_contains_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

/// Parses a WSL UNC path (`\\wsl.localhost\<distro>\…`, `\\wsl$\<distro>\…`,
/// `\\?\UNC\wsl.localhost\<distro>\…`, or `//wsl.localhost/<distro>/…`) into
/// `(lowercase_distro, linux_segments)` without touching the filesystem.
///
/// Folded ASCII case applies strictly to the UNC server and distro name so
/// case-sensitive Linux ext4 suffixes (such as `.worktrees/Foo` vs
/// `.worktrees/foo`) never collide on Windows (#988).
pub(crate) fn split_wsl_unc_lexical(
    raw: &str,
    collapse_parent: bool,
) -> Option<(String, Vec<&str>)> {
    let after_slashes = if let Some(after) = raw.strip_prefix(r"\\?\") {
        if after
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
        {
            &after[4..]
        } else {
            return None;
        }
    } else {
        raw.strip_prefix(r"\\").or_else(|| raw.strip_prefix("//"))?
    };
    let mut parts = after_slashes.split(['/', '\\']).filter(|p| !p.is_empty());
    let server = parts.next()?;
    if !(server.eq_ignore_ascii_case("wsl.localhost") || server.eq_ignore_ascii_case("wsl$")) {
        return None;
    }
    let distro = parts.next()?.to_ascii_lowercase();
    let mut segs: Vec<&str> = Vec::new();
    for part in parts {
        match part {
            "." => {}
            ".." => {
                if collapse_parent {
                    segs.pop();
                } else {
                    segs.push("..");
                }
            }
            other => segs.push(other),
        }
    }
    Some((distro, segs))
}

/// Returns true when `path` is a WSL UNC path (`\\wsl.localhost\...`,
/// `\\wsl$\...`, `\\?\UNC\wsl.localhost\...`, or forward-slash variants),
/// determined purely lexically without touching the filesystem.
pub fn is_wsl_unc_lexical(path: &str) -> bool {
    split_wsl_unc_lexical(path, true).is_some()
}

fn format_wsl_unc_key(distro_lower: &str, segs: &[&str]) -> String {
    if segs.is_empty() {
        format!(r"\\wsl.localhost\{distro_lower}")
    } else {
        format!(r"\\wsl.localhost\{distro_lower}\{}", segs.join(r"\"))
    }
}

/// Returns a pure lexical lookup key matching [`same_normalized_checkout_path`]
/// comparison semantics (ASCII case-folded on Windows, except WSL UNC Linux
/// suffixes which stay case-sensitive), without filesystem syscalls.
pub fn checkout_path_lookup_key(path: &Path) -> PathBuf {
    if let Some(raw) = path.to_str()
        && let Some((distro, segs)) = split_wsl_unc_lexical(raw, true)
    {
        return PathBuf::from(format_wsl_unc_key(&distro, &segs));
    }
    let lexical = normalize_checkout_path_lexical(path);
    #[cfg(windows)]
    {
        match lexical.to_str() {
            Some(raw) => PathBuf::from(raw.to_ascii_lowercase()),
            None => lexical,
        }
    }
    #[cfg(not(windows))]
    {
        lexical
    }
}

/// Returns a lookup key for uncanonicalized alias paths that preserves `..`
/// components (ASCII case-folded on Windows, except WSL UNC Linux suffixes
/// which stay case-sensitive), preventing distinct symlink-parent paths such
/// as `a/link/../wt` and `a/wt` from colliding in canonical caches.
pub fn checkout_alias_lookup_key(path: &Path) -> PathBuf {
    if let Some(raw) = path.to_str()
        && let Some((distro, segs)) = split_wsl_unc_lexical(raw, false)
    {
        return PathBuf::from(format_wsl_unc_key(&distro, &segs));
    }
    let lexical = normalize_checkout_path_preserve_parents(path);
    #[cfg(windows)]
    {
        match lexical.to_str() {
            Some(raw) => PathBuf::from(raw.to_ascii_lowercase()),
            None => lexical,
        }
    }
    #[cfg(not(windows))]
    {
        lexical
    }
}

/// Compares two checkout paths using only pure lexical normalization (zero FS syscalls).
pub fn same_lexical_checkout_path(a: &Path, b: &Path) -> bool {
    same_normalized_checkout_path(
        &normalize_checkout_path_lexical(a),
        &normalize_checkout_path_lexical(b),
    )
}

/// Canonicalizes an existing checkout (or its nearest existing ancestor when a
/// checkout folder has been removed) and strips Windows's `\\?\` verbatim
/// prefix, resolving 8.3 short names and unifying separators so paths from
/// `git`, `std::fs::canonicalize`, and session/settings strings share one
/// identity on every platform.
pub fn normalize_checkout_path(path: &Path) -> PathBuf {
    if crate::wsl_paths::parse_wsl_unc(&path.to_string_lossy()).is_some() {
        return normalize_checkout_path_lexical(path);
    }
    #[cfg(any(test, feature = "test-support"))]
    test_hooks::record_fs_syscall("normalize_checkout_path", path);
    if let Ok(canon) = path.canonicalize() {
        return clean_canonical_path(canon);
    }
    let mut missing_tail: Vec<OsString> = Vec::new();
    let mut cursor = path;
    while let Some(parent) = cursor.parent() {
        if parent.as_os_str().is_empty() || parent.parent().is_none() {
            break;
        }
        let Some(name) = cursor.file_name() else {
            break;
        };
        missing_tail.push(name.to_os_string());
        if let Ok(canon_parent) = parent.canonicalize() {
            let mut out = clean_canonical_path(canon_parent);
            for part in missing_tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        cursor = parent;
    }
    clean_lexical_path(path)
}

pub fn same_checkout_path(a: &Path, b: &Path) -> bool {
    if crate::wsl_paths::parse_wsl_unc(&a.to_string_lossy()).is_some()
        || crate::wsl_paths::parse_wsl_unc(&b.to_string_lossy()).is_some()
    {
        return same_lexical_checkout_path(a, b);
    }
    #[cfg(any(test, feature = "test-support"))]
    test_hooks::record_fs_syscall("same_checkout_path", a);
    if a == b {
        return true;
    }
    same_normalized_checkout_path(&normalize_checkout_path(a), &normalize_checkout_path(b))
}

pub fn same_normalized_checkout_path(a: &Path, b: &Path) -> bool {
    if let (Some(sa), Some(sb)) = (a.to_str(), b.to_str()) {
        match (
            split_wsl_unc_lexical(sa, true),
            split_wsl_unc_lexical(sb, true),
        ) {
            (Some(wa), Some(wb)) => return wa == wb,
            (Some(_), None) | (None, Some(_)) => return false,
            (None, None) => {}
        }
    }
    #[cfg(windows)]
    {
        match (a.to_str(), b.to_str()) {
            (Some(sa), Some(sb)) => sa.eq_ignore_ascii_case(sb),
            _ => a == b,
        }
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

pub fn normalized_checkout_starts_with(path: &Path, base: &Path) -> bool {
    if let (Some(sp), Some(sb)) = (path.to_str(), base.to_str()) {
        match (
            split_wsl_unc_lexical(sp, true),
            split_wsl_unc_lexical(sb, true),
        ) {
            (Some((p_distro, p_segs)), Some((b_distro, b_segs))) => {
                return p_distro == b_distro && p_segs.starts_with(&b_segs);
            }
            (Some(_), None) | (None, Some(_)) => return false,
            (None, None) => {}
        }
    }
    #[cfg(windows)]
    {
        let mut path_components = path.components();
        for base_component in base.components() {
            let Some(path_component) = path_components.next() else {
                return false;
            };
            let p = path_component.as_os_str().to_string_lossy();
            let b = base_component.as_os_str().to_string_lossy();
            if !p.eq_ignore_ascii_case(&b) {
                return false;
            }
        }
        true
    }
    #[cfg(not(windows))]
    {
        path.starts_with(base)
    }
}

#[cfg(windows)]
fn clean_canonical_path(path: PathBuf) -> PathBuf {
    match path.to_str() {
        Some(raw) => PathBuf::from(normalize_windows_lexical(raw)),
        None => path,
    }
}

#[cfg(not(windows))]
fn clean_canonical_path(path: PathBuf) -> PathBuf {
    path
}

#[cfg(windows)]
fn clean_lexical_path(path: &Path) -> PathBuf {
    clean_lexical_path_inner(path, true)
}

#[cfg(windows)]
fn clean_lexical_path_inner(path: &Path, collapse_parent: bool) -> PathBuf {
    match path.to_str() {
        Some(raw) => PathBuf::from(normalize_windows_lexical_inner(raw, collapse_parent)),
        None => path.components().collect(),
    }
}

#[cfg(not(windows))]
fn clean_lexical_path(path: &Path) -> PathBuf {
    clean_lexical_path_inner(path, true)
}

#[cfg(not(windows))]
fn clean_lexical_path_inner(path: &Path, collapse_parent: bool) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if collapse_parent
                    && matches!(out.components().next_back(), Some(Component::Normal(_)))
                {
                    out.pop();
                } else if !collapse_parent || !out.has_root() {
                    out.push(Component::ParentDir);
                }
            }
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() && !path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Checks whether `path` currently resolves to an openable directory.
///
/// On Windows, `std::fs::metadata` (`Path::is_dir`) falls back to directory
/// enumeration on `ERROR_ACCESS_DENIED` and still reports `true` while a removed
/// directory remains `STATUS_DELETE_PENDING` behind an open handle. Checking
/// an open handle and distinguishing `STATUS_DELETE_PENDING` keeps deleted dirs
/// as `Ok(false)` while preserving real permission/access failures as `Err`.
pub fn check_existing_dir(path: &Path) -> std::io::Result<bool> {
    #[cfg(any(test, feature = "test-support"))]
    test_hooks::record_fs_syscall("check_existing_dir", path);
    #[cfg(not(windows))]
    {
        match std::fs::metadata(path) {
            Ok(metadata) => Ok(metadata.is_dir()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING};
        use windows_sys::Win32::Storage::FileSystem::{
            FileStandardInfo, GetFileInformationByHandleEx, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
        };

        let file = match std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
        {
            Ok(file) => file,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(false);
            }
            Err(error) if error.raw_os_error() == Some(ERROR_DELETE_PENDING as i32) => {
                return Ok(false);
            }
            // NT maps STATUS_DELETE_PENDING to Win32 ERROR_ACCESS_DENIED; only
            // treat that error as missing when NTSTATUS proves DeletePending.
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                if is_windows_delete_pending(path) {
                    return Ok(false);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let mut info = FILE_STANDARD_INFO::default();
        // `file` is an open handle from `OpenOptions::open` above, and `info`
        // points to valid stack storage sized for `FILE_STANDARD_INFO`.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStandardInfo,
                (&mut info as *mut FILE_STANDARD_INFO).cast(),
                std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
            )
        };
        if ok == 0 {
            return file.metadata().map(|metadata| metadata.is_dir());
        }
        Ok(info.Directory && !info.DeletePending)
    }
}

#[cfg(windows)]
fn windows_probe_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let wide: Vec<u16> = abs
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    if wide.len() <= 248 {
        return wide;
    }
    if let Some(raw) = abs.to_str()
        && !raw.starts_with(r"\\")
        && raw.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && raw.get(1..3) == Some(r":\")
    {
        return std::ffi::OsStr::new(&format!(r"\\?\{raw}"))
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
    }
    wide
}

#[cfg(windows)]
fn is_windows_delete_pending(path: &Path) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING, INVALID_HANDLE_VALUE, NTSTATUS,
        STATUS_DELETE_PENDING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileStandardInfo, GetFileInformationByHandleEx, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, OPEN_EXISTING,
    };

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetLastNtStatus() -> NTSTATUS;
    }

    let wide = windows_probe_wide(path);
    // `wide` is NUL-terminated for the lifetime of the call and `null()` security
    // attributes / template handle are documented defaults for `CreateFileW`.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        // Read `RtlGetLastNtStatus` and `GetLastError` immediately before any
        // allocation or cleanup can alter TEB status slots.
        let nt_status = unsafe { RtlGetLastNtStatus() };
        let win_err = unsafe { GetLastError() };
        return (win_err == ERROR_ACCESS_DENIED && nt_status == STATUS_DELETE_PENDING)
            || win_err == ERROR_DELETE_PENDING;
    }
    // `handle` is valid and non-`INVALID_HANDLE_VALUE`.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info = FILE_STANDARD_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            owned.as_raw_handle(),
            FileStandardInfo,
            (&mut info as *mut FILE_STANDARD_INFO).cast(),
            std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    ok != 0 && info.DeletePending
}

/// Returns `true` if `path` exists as a live, openable directory.
pub fn is_existing_dir(path: &Path) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    test_hooks::record_fs_syscall("is_existing_dir", path);
    match check_existing_dir(path) {
        Ok(exists) => exists,
        // Keep ACL-protected folders out of the missing-directory branch while
        // still rejecting Windows `STATUS_DELETE_PENDING` via `Ok(false)` above.
        Err(_) => cfg!(windows) && path.is_dir(),
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn normalize_windows_lexical(raw: &str) -> String {
    normalize_windows_lexical_inner(raw, true)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn normalize_windows_lexical_inner(raw: &str, collapse_parent: bool) -> String {
    let stripped;
    let s = if let Some(after) = raw.strip_prefix(r"\\?\") {
        if after
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
        {
            stripped = format!(r"\\{}", &after[4..]);
            stripped.as_str()
        } else if after
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && after.as_bytes().get(1) == Some(&b':')
            && matches!(after.as_bytes().get(2), None | Some(b'\\') | Some(b'/'))
        {
            after
        } else {
            return raw.to_owned();
        }
    } else {
        raw
    };

    if let Some(after_slashes) = s.strip_prefix(r"\\").or_else(|| s.strip_prefix("//")) {
        if after_slashes.starts_with(".\\")
            || after_slashes.starts_with("./")
            || after_slashes == "."
        {
            return raw.to_owned();
        }
        let mut parts = after_slashes.split(['/', '\\']).filter(|p| !p.is_empty());
        let Some(server) = parts.next() else {
            return r"\\".to_owned();
        };
        // Canonicalize legacy `\\wsl$\<distro>\…` and mixed-case `\\WSL.LOCALHOST\…`
        // to `\\wsl.localhost\…` so lexical prefix/equality checks match WSL git
        // outputs and worktree listings (#988).
        let server = if server.eq_ignore_ascii_case("wsl$")
            || server.eq_ignore_ascii_case("wsl.localhost")
        {
            "wsl.localhost"
        } else {
            server
        };
        let Some(share) = parts.next() else {
            return format!(r"\\{server}");
        };
        let mut segs: Vec<&str> = Vec::new();
        for part in parts {
            match part {
                "." => {}
                ".." => {
                    if collapse_parent {
                        segs.pop();
                    } else {
                        segs.push("..");
                    }
                }
                other => segs.push(other),
            }
        }
        return if segs.is_empty() {
            format!(r"\\{server}\{share}")
        } else {
            format!(r"\\{server}\{share}\{}", segs.join(r"\"))
        };
    }

    if s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.as_bytes().get(1) == Some(&b':')
    {
        let drive = char::from(s.as_bytes()[0].to_ascii_uppercase());
        let rest = &s[2..];
        let rooted = rest.starts_with(['/', '\\']);
        let mut segs: Vec<&str> = Vec::new();
        for part in rest.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => {
                    if collapse_parent && segs.last().is_some_and(|last| *last != "..") {
                        segs.pop();
                    } else if !collapse_parent || !rooted {
                        segs.push("..");
                    }
                }
                other => segs.push(other),
            }
        }
        return if rooted {
            if segs.is_empty() {
                format!(r"{drive}:\")
            } else {
                format!(r"{drive}:\{}", segs.join(r"\"))
            }
        } else if segs.is_empty() {
            format!("{drive}:")
        } else {
            format!(r"{drive}:{}", segs.join(r"\"))
        };
    }

    let rooted = s.starts_with(['/', '\\']);
    let mut segs: Vec<&str> = Vec::new();
    for part in s.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                if collapse_parent && segs.last().is_some_and(|last| *last != "..") {
                    segs.pop();
                } else if !collapse_parent || !rooted {
                    segs.push("..");
                }
            }
            other => segs.push(other),
        }
    }
    if rooted {
        if segs.is_empty() {
            r"\".to_owned()
        } else {
            format!(r"\{}", segs.join(r"\"))
        }
    } else if segs.is_empty() {
        if raw.is_empty() {
            String::new()
        } else {
            ".".to_owned()
        }
    } else {
        segs.join(r"\")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_endpoint_separates_development_and_production() {
        let home = Path::new("/home/tester");
        #[cfg(unix)]
        {
            let release = mcp_endpoint(&app_data_dir_for_home(home, false), false);
            let debug = mcp_endpoint(&app_data_dir_for_home(home, true), true);
            assert_ne!(release, debug);
            assert!(release.0.ends_with("com.wycstudios.runner/mcp.sock"));
        }
        #[cfg(windows)]
        {
            let _ = home;
            let release = windows_mcp_endpoint_for(false, None, None);
            let debug = windows_mcp_endpoint_for(true, None, None);
            assert_ne!(release, debug);
            assert_eq!(release.to_string(), r"\\.\pipe\com.wycstudios.runner");
            assert_eq!(debug.to_string(), r"\\.\pipe\com.wycstudios.runner-dev");
        }
    }

    #[test]
    fn windows_lexical_normalization_strips_verbatim_and_unifies_separators() {
        assert_eq!(
            normalize_windows_lexical(r"\\?\C:\Users\runneradmin\AppData\Local\Temp\.tmpzV6IBL"),
            r"C:\Users\runneradmin\AppData\Local\Temp\.tmpzV6IBL"
        );
        assert_eq!(
            normalize_windows_lexical(
                "C:/Users/runneradmin/AppData/Local/Temp/.tmpzV6IBL/.worktrees/feat-x/"
            ),
            r"C:\Users\runneradmin\AppData\Local\Temp\.tmpzV6IBL\.worktrees\feat-x"
        );
        assert_eq!(
            normalize_windows_lexical(r"c:\Users\runneradmin\repo\.\sub\..\.worktrees/feat-x"),
            r"C:\Users\runneradmin\repo\.worktrees\feat-x"
        );
        assert_eq!(
            normalize_windows_lexical(r"\\?\UNC\server\share\repo/.worktrees/wt/"),
            r"\\server\share\repo\.worktrees\wt"
        );
        assert_eq!(normalize_windows_lexical(r"\\?\c:\"), r"C:\");
        assert_eq!(normalize_windows_lexical("C:/"), r"C:\");
        assert_eq!(
            normalize_windows_lexical(r"\\.\pipe\com.wycstudios.runner"),
            r"\\.\pipe\com.wycstudios.runner"
        );
        // Non-ASCII first directory segments (CJK, accented Latin, emoji) must not slice inside UTF-8 characters.
        assert_eq!(
            normalize_windows_lexical(r"\\?\C:\项目\repo/.worktrees/feat-x/"),
            r"C:\项目\repo\.worktrees\feat-x"
        );
        assert_eq!(
            normalize_windows_lexical(r"\\?\d:\Équipe\🚀-app\sub\..\repo"),
            r"D:\Équipe\🚀-app\repo"
        );
        assert_eq!(
            normalize_windows_lexical(r"\\?\unc\服务器\共享\项目/repo/"),
            r"\\服务器\共享\项目\repo"
        );
    }

    #[test]
    fn normalize_checkout_path_unifies_existing_and_missing_leaf_paths() {
        let temp = tempfile::tempdir().unwrap();
        let wt_parent = temp.path().join("runner").join(".worktrees");
        let live_wt = wt_parent.join("feat-live");
        std::fs::create_dir_all(&live_wt).unwrap();

        let norm_live = normalize_checkout_path(&live_wt);
        assert!(
            !norm_live.to_string_lossy().starts_with(r"\\?\"),
            "verbatim prefix must be stripped: {norm_live:?}"
        );
        let dotted = wt_parent.join(".").join("feat-live");
        assert_eq!(normalize_checkout_path(&dotted), norm_live);
        assert!(same_checkout_path(&live_wt, &dotted));

        let gone_wt = wt_parent.join("feat-gone");
        let gone_alt = temp
            .path()
            .join("runner")
            .join(".")
            .join(".worktrees")
            .join("feat-gone");
        assert_eq!(
            normalize_checkout_path(&gone_wt),
            normalize_checkout_path(&gone_alt)
        );
        assert!(same_checkout_path(&gone_wt, &gone_alt));
        assert!(normalized_checkout_starts_with(
            &normalize_checkout_path(&gone_wt),
            &normalize_checkout_path(&wt_parent),
        ));
    }

    #[test]
    fn lexical_checkout_helpers_normalize_without_fs_syscalls() {
        test_hooks::assert_no_fs_syscalls(|| {
            #[cfg(not(windows))]
            {
                assert_eq!(
                    normalize_checkout_path_lexical(Path::new("/repo/./sub/../.worktrees/wt/")),
                    PathBuf::from("/repo/.worktrees/wt")
                );
                assert_eq!(
                    checkout_path_lookup_key(Path::new("/repo/.worktrees/wt/")),
                    PathBuf::from("/repo/.worktrees/wt")
                );
                assert!(same_lexical_checkout_path(
                    Path::new("/repo/.worktrees/wt"),
                    Path::new("/repo/./.worktrees/wt/")
                ));
                assert_eq!(
                    checkout_alias_lookup_key(Path::new("/a/link/../wt/")),
                    PathBuf::from("/a/link/../wt")
                );
                assert_ne!(
                    checkout_alias_lookup_key(Path::new("/a/link/../wt")),
                    checkout_alias_lookup_key(Path::new("/a/wt"))
                );
                assert!(path_contains_parent_dir(Path::new("/a/link/../wt")));
                assert!(!path_contains_parent_dir(Path::new("/a/./wt")));
            }
            #[cfg(windows)]
            {
                assert_eq!(
                    normalize_checkout_path_lexical(Path::new(
                        r"\\?\c:\Users\Dev\repo/./sub/../.worktrees/wt/"
                    )),
                    PathBuf::from(r"C:\Users\Dev\repo\.worktrees\wt")
                );
                assert_eq!(
                    checkout_path_lookup_key(Path::new(r"C:\Users\Dev\Repo\")),
                    checkout_path_lookup_key(Path::new(r"c:/users/dev/repo"))
                );
                assert!(same_lexical_checkout_path(
                    Path::new(r"\\?\C:\Users\Dev\Repo"),
                    Path::new(r"c:/users/dev/repo/")
                ));
                assert_ne!(
                    checkout_alias_lookup_key(Path::new(r"C:\a\link\..\wt")),
                    checkout_alias_lookup_key(Path::new(r"C:\a\wt"))
                );
                assert!(path_contains_parent_dir(Path::new(r"C:\a\link\..\wt")));
            }
            assert_eq!(
                normalize_windows_lexical_inner(r"\\?\c:\a\link\..\wt/", false),
                r"C:\a\link\..\wt"
            );
            assert_eq!(
                normalize_windows_lexical_inner(r"\\server\share\link\..\wt\", false),
                r"\\server\share\link\..\wt"
            );
            // #988 SF-6: fold server + distro ASCII case only; keep Linux suffixes case-sensitive.
            let upper_wt = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\Foo");
            let lower_wt = Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\foo");
            let alias_upper = Path::new(r"\\wsl$\UBUNTU\home\alice\repo\.worktrees\Foo\");
            let verbatim_upper =
                Path::new(r"\\?\UNC\WSL.LOCALHOST\ubuntu\home\alice\repo\sub\..\.worktrees\Foo");
            assert_eq!(
                checkout_path_lookup_key(upper_wt),
                checkout_path_lookup_key(alias_upper)
            );
            assert_eq!(
                checkout_path_lookup_key(upper_wt),
                checkout_path_lookup_key(verbatim_upper)
            );
            assert_ne!(
                checkout_path_lookup_key(upper_wt),
                checkout_path_lookup_key(lower_wt)
            );
            assert!(same_normalized_checkout_path(upper_wt, alias_upper));
            assert!(!same_normalized_checkout_path(upper_wt, lower_wt));
            assert!(same_lexical_checkout_path(upper_wt, verbatim_upper));
            assert!(!same_lexical_checkout_path(upper_wt, lower_wt));
            assert!(normalized_checkout_starts_with(
                Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\Foo\src"),
                alias_upper,
            ));
            assert!(!normalized_checkout_starts_with(
                Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\Foo\src"),
                lower_wt,
            ));
            assert!(!normalized_checkout_starts_with(
                Path::new(r"\\wsl.localhost\Ubuntu\home\alice\repo\.worktrees\FooBar"),
                upper_wt,
            ));
            assert_ne!(
                checkout_alias_lookup_key(Path::new(
                    r"\\wsl.localhost\Ubuntu\home\alice\link\..\Foo"
                )),
                checkout_alias_lookup_key(Path::new(r"\\wsl.localhost\Ubuntu\home\alice\Foo"))
            );
            assert_ne!(
                checkout_alias_lookup_key(Path::new(
                    r"\\wsl.localhost\Ubuntu\home\alice\link\..\Foo"
                )),
                checkout_alias_lookup_key(Path::new(
                    r"\\wsl.localhost\Ubuntu\home\alice\link\..\foo"
                ))
            );
            assert_eq!(
                checkout_alias_lookup_key(Path::new(r"\\wsl$\UBUNTU\home\alice\link\..\Foo")),
                checkout_alias_lookup_key(Path::new(
                    r"\\wsl.localhost\ubuntu\home\alice\link\..\Foo"
                ))
            );
        });
    }

    #[test]
    fn existing_dir_rejects_files_and_missing_paths() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        assert!(is_existing_dir(&folder));
        assert!(check_existing_dir(&folder).unwrap());

        let file = temp.path().join("file.txt");
        std::fs::write(&file, "hi").unwrap();
        assert!(!is_existing_dir(&file));
        assert!(!check_existing_dir(&file).unwrap());
        assert!(!is_existing_dir(&file.join("below")));
        assert!(!check_existing_dir(&file.join("below")).unwrap());

        let missing = temp.path().join("missing");
        assert!(!is_existing_dir(&missing));
        assert!(!check_existing_dir(&missing).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn existing_dir_rejects_legacy_delete_pending_directory_while_handle_is_open() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("watched");
        std::fs::create_dir(&target).unwrap();

        let held = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&target)
            .unwrap();

        // Windows Server 2025 / 24H2 `RemoveDirectoryW` uses POSIX unlink semantics,
        // so set legacy `FileDispositionInfo` directly to keep `target` visible in
        // parent enumeration (`target.is_dir() == true`) while `held` stays open.
        let deleter = std::fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&target)
            .unwrap();
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // `deleter` is an open handle from `OpenOptions::open` above, and `info`
        // points to valid stack storage sized for `FILE_DISPOSITION_INFO`.
        let ok = unsafe {
            SetFileInformationByHandle(
                deleter.as_raw_handle(),
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        assert_ne!(
            ok,
            0,
            "SetFileInformationByHandle failed: {}",
            std::io::Error::last_os_error()
        );
        drop(deleter);

        assert!(
            target.is_dir(),
            "FileDispositionInfo unexpectedly hid delete-pending dir while handle was open"
        );
        assert!(!is_existing_dir(&target));
        assert!(matches!(check_existing_dir(&target), Ok(false)));

        drop(held);
        assert!(!target.is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn existing_dir_rejects_remove_dir_all_while_handle_is_open() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("watched-tree");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("file.txt"), "data").unwrap();

        let held = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&target)
            .unwrap();

        // `remove_dir_all` attempts POSIX delete first on Windows 10+/Server
        // NTFS, so `target.is_dir()` may already be false or remain true on
        // non-POSIX filesystems; either way `is_existing_dir` reports missing.
        std::fs::remove_dir_all(&target).unwrap();
        assert!(!is_existing_dir(&target));
        assert!(matches!(check_existing_dir(&target), Ok(false)));

        drop(held);
        assert!(!is_existing_dir(&target));
    }

    #[cfg(windows)]
    #[test]
    fn existing_dir_preserves_permission_denied_as_error() {
        struct RestoreAcl(Vec<PathBuf>);
        impl Drop for RestoreAcl {
            fn drop(&mut self) {
                for path in &self.0 {
                    let _ = std::process::Command::new("icacls")
                        .arg(path)
                        .args(["/remove:d", "*S-1-1-0"])
                        .status();
                }
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let locked = temp.path().join("locked");
        let saved = locked.join("saved");
        std::fs::create_dir_all(&saved).unwrap();
        let _guard = RestoreAcl(vec![locked.clone(), saved.clone()]);
        // Deny `saved` explicitly as well as `locked`: volumes with a CREATOR OWNER
        // ACE (such as GitHub Actions' D:\) give newly created directories an
        // explicit allow ACE that takes precedence over an inherited deny.
        for path in [&saved, &locked] {
            let status = std::process::Command::new("icacls")
                .arg(path)
                .args(["/deny", "*S-1-1-0:(OI)(CI)(RX)"])
                .status()
                .unwrap();
            assert!(status.success(), "icacls deny failed: {status}");
        }

        let err = check_existing_dir(&saved).expect_err("permission denied must stay Err");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{err}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_minimal_service_environment_respects_xdg_and_development_roots() {
        if let Some(expected) = std::env::var_os("RUNNER_TEST_XDG_ROOT") {
            let expected = PathBuf::from(expected);
            let release = app_data_dir(false).unwrap();
            let development = app_data_dir(true).unwrap();
            assert_eq!(release, expected.join(app_identifier(false)));
            assert_eq!(development, expected.join(app_identifier(true)));
            assert_ne!(release, development);
            assert_eq!(
                daemon_endpoint(&release, false).0,
                release.join("runnerd.sock")
            );
            return;
        }
        let root = tempfile::tempdir().unwrap();
        for custom_xdg in [false, true] {
            let home = root.path().join("home");
            let expected = if custom_xdg {
                root.path().join("xdg")
            } else {
                home.join(".local/share")
            };
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "app_paths::tests::linux_minimal_service_environment_respects_xdg_and_development_roots"])
                    .env_clear().env("HOME", home).env("RUNNER_TEST_XDG_ROOT", &expected);
            if custom_xdg {
                command.env("XDG_DATA_HOME", &expected);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "custom_xdg={custom_xdg}: {}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
    }

    #[test]
    fn windows_dev_data_dir_validation_accepts_absolute_local_paths_and_rejects_invalid() {
        assert_eq!(
            parse_windows_dev_data_dir(OsStr::new(r"C:\Temp\host-a")).unwrap(),
            PathBuf::from(r"C:\Temp\host-a")
        );
        assert_eq!(
            parse_windows_dev_data_dir(OsStr::new("c:/temp/host-a/")).unwrap(),
            PathBuf::from(r"C:\temp\host-a")
        );
        assert_eq!(
            parse_windows_dev_data_dir(OsStr::new(r"\\?\c:\Temp\.\sub\..\Host-A\")).unwrap(),
            PathBuf::from(r"C:\Temp\Host-A")
        );
        assert_eq!(
            parse_windows_dev_data_dir(OsStr::new(r"D:\my profile\主机A\")).unwrap(),
            PathBuf::from(r"D:\my profile\主机A")
        );

        for invalid in [
            "",
            "   ",
            "\t\n",
            r" C:\Temp\host-a",
            r"C:\Temp\host-a ",
            "relative",
            r".\relative",
            "./relative",
            "C:",
            r"C:relative\dir",
            r"\Temp\host-a",
            "/tmp/host-a",
            r"\\server\share\host-a",
            "//server/share/host-a",
            r"\\?\UNC\server\share\host-a",
            r"\\.\pipe\com.wycstudios.runnerd-dev",
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\host-a",
            r"\\?\C:",
            r"\\?\C:relative",
            r"\\?\C:/host-a",
            "C:\\Temp\\host\0a",
        ] {
            let err = parse_windows_dev_data_dir(OsStr::new(invalid))
                .expect_err(&format!("expected invalid path to fail: {invalid:?}"));
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidInput,
                "{invalid:?}: {err}"
            );
        }
    }

    #[test]
    fn windows_dev_profile_suffix_and_endpoints_are_case_and_separator_invariant() {
        let variants = [
            PathBuf::from(r"C:\Temp\Runner-Host-A"),
            PathBuf::from("c:/temp/runner-host-a/"),
            PathBuf::from(r"\\?\C:\Temp\.\nested\..\RUNNER-HOST-A\\"),
        ];
        let suffix = windows_dev_profile_suffix(&variants[0]);
        assert_eq!(suffix.len(), 12);
        assert!(suffix
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        for variant in &variants[1..] {
            assert_eq!(windows_dev_profile_suffix(variant), suffix);
            assert_eq!(
                windows_daemon_endpoint_for(true, Some(variant), None),
                windows_daemon_endpoint_for(true, Some(&variants[0]), None)
            );
            assert_eq!(
                windows_mcp_endpoint_for(true, Some(variant), None),
                windows_mcp_endpoint_for(true, Some(&variants[0]), None)
            );
            assert_eq!(
                windows_instance_identifier(true, Some(variant)),
                windows_instance_identifier(true, Some(&variants[0]))
            );
        }

        let other = PathBuf::from(r"C:\Temp\Runner-Host-B");
        assert_ne!(windows_dev_profile_suffix(&other), suffix);
        assert_eq!(
            windows_daemon_endpoint_for(true, Some(&variants[0]), None).to_string(),
            format!(r"\\.\pipe\com.wycstudios.runnerd-dev-{suffix}")
        );
        assert_eq!(
            windows_mcp_endpoint_for(true, Some(&variants[0]), None).to_string(),
            format!(r"\\.\pipe\com.wycstudios.runner-dev-{suffix}")
        );
        assert_eq!(
            windows_instance_identifier(true, Some(&variants[0])),
            format!("com.wycstudios.runner-dev-{suffix}")
        );

        // Unset keeps exact default names.
        assert_eq!(
            windows_daemon_endpoint_for(true, None, None).to_string(),
            r"\\.\pipe\com.wycstudios.runnerd-dev"
        );
        assert_eq!(
            windows_mcp_endpoint_for(true, None, None).to_string(),
            r"\\.\pipe\com.wycstudios.runner-dev"
        );
        assert_eq!(
            windows_instance_identifier(true, None),
            "com.wycstudios.runner-dev"
        );

        // Release (`debug == false`) never scopes even if a path is supplied.
        assert_eq!(
            windows_daemon_endpoint_for(false, Some(&variants[0]), None).to_string(),
            r"\\.\pipe\com.wycstudios.runnerd"
        );
        assert_eq!(
            windows_mcp_endpoint_for(false, Some(&variants[0]), None).to_string(),
            r"\\.\pipe\com.wycstudios.runner"
        );
        assert_eq!(
            windows_instance_identifier(false, Some(&variants[0])),
            "com.wycstudios.runner"
        );

        // Explicit `RUNNER_TEST_*_ENDPOINT` overrides take precedence over derived pipes.
        assert_eq!(
            windows_daemon_endpoint_for(
                true,
                Some(&variants[0]),
                Some(OsString::from(r"\\.\pipe\custom-test-daemon"))
            )
            .to_string(),
            r"\\.\pipe\custom-test-daemon"
        );
        assert_eq!(
            windows_mcp_endpoint_for(
                true,
                Some(&variants[0]),
                Some(OsString::from(r"\\.\pipe\custom-test-mcp"))
            )
            .to_string(),
            r"\\.\pipe\custom-test-mcp"
        );
    }

    #[cfg(all(windows, debug_assertions))]
    #[test]
    fn windows_dev_data_dir_env_controls_paths_endpoints_and_rejects_invalid() {
        const MODE: &str = "RUNNER_TEST_DEV_DATA_DIR_MODE";
        if let Some(mode) = std::env::var_os(MODE) {
            match mode.to_str().unwrap() {
                "unset" => {
                    assert_eq!(dev_data_dir_override().unwrap(), None);
                    assert_eq!(dev_data_dir_env_value().unwrap(), None);
                    assert!(!is_private_dev_profile());
                    let expected_appdata = PathBuf::from(std::env::var_os("APPDATA").unwrap())
                        .join("com.wycstudios.runner-dev");
                    assert_eq!(resolve_app_data_dir(true).unwrap(), expected_appdata);
                    assert_eq!(
                        resolve_log_dir(true).unwrap(),
                        expected_appdata.join("logs")
                    );
                    assert_eq!(
                        daemon_endpoint(&expected_appdata, true).to_string(),
                        r"\\.\pipe\com.wycstudios.runnerd-dev"
                    );
                    assert_eq!(
                        mcp_endpoint(&expected_appdata, true).to_string(),
                        r"\\.\pipe\com.wycstudios.runner-dev"
                    );
                }
                "private" => {
                    let expected = PathBuf::from(r"C:\Temp\Runner-Private-A");
                    let suffix = windows_dev_profile_suffix(&expected);
                    assert_eq!(dev_data_dir_override().unwrap(), Some(expected.clone()));
                    assert_eq!(
                        dev_data_dir_env_value().unwrap().as_deref(),
                        Some("c:/Temp/Runner-Private-A/")
                    );
                    assert!(is_private_dev_profile());
                    assert_eq!(resolve_app_data_dir(true).unwrap(), expected);
                    assert_eq!(resolve_log_dir(true).unwrap(), expected.join("logs"));
                    // Release path still points at `%APPDATA%\com.wycstudios.runner`.
                    let release_expected = PathBuf::from(std::env::var_os("APPDATA").unwrap())
                        .join("com.wycstudios.runner");
                    assert_eq!(resolve_app_data_dir(false).unwrap(), release_expected);
                    assert_eq!(
                        resolve_daemon_endpoint(&expected, true)
                            .unwrap()
                            .to_string(),
                        format!(r"\\.\pipe\com.wycstudios.runnerd-dev-{suffix}")
                    );
                    assert_eq!(
                        resolve_mcp_endpoint(&expected, true).unwrap().to_string(),
                        format!(r"\\.\pipe\com.wycstudios.runner-dev-{suffix}")
                    );
                    assert_eq!(
                        daemon_endpoint(&release_expected, false).to_string(),
                        r"\\.\pipe\com.wycstudios.runnerd"
                    );
                }
                "test-precedence" => {
                    let dir = resolve_app_data_dir(true).unwrap();
                    assert_eq!(
                        resolve_daemon_endpoint(&dir, true).unwrap().to_string(),
                        r"\\.\pipe\runner-test-daemon-precedence"
                    );
                    assert_eq!(
                        resolve_mcp_endpoint(&dir, true).unwrap().to_string(),
                        r"\\.\pipe\runner-test-mcp-precedence"
                    );
                }
                "invalid" => {
                    assert_eq!(
                        dev_data_dir_override().unwrap_err().kind(),
                        io::ErrorKind::InvalidInput
                    );
                    assert_eq!(
                        dev_data_dir_env_value().unwrap_err().kind(),
                        io::ErrorKind::InvalidInput
                    );
                    assert!(!is_private_dev_profile());
                    assert_eq!(
                        resolve_app_data_dir(true).unwrap_err().kind(),
                        io::ErrorKind::InvalidInput
                    );
                    assert_eq!(
                        resolve_log_dir(true).unwrap_err().kind(),
                        io::ErrorKind::InvalidInput
                    );
                    assert_eq!(
                        resolve_daemon_endpoint(Path::new(r"C:\Temp"), true)
                            .unwrap_err()
                            .kind(),
                        io::ErrorKind::InvalidInput
                    );
                    assert_eq!(
                        resolve_mcp_endpoint(Path::new(r"C:\Temp"), true)
                            .unwrap_err()
                            .kind(),
                        io::ErrorKind::InvalidInput
                    );
                    assert!(app_data_dir(true).is_none());
                    assert!(log_dir(true).is_none());
                    // Release lookup stays unaffected even when invalid dev var is present.
                    assert!(resolve_app_data_dir(false).is_ok());
                }
                other => panic!("unexpected mode {other}"),
            }
            return;
        }

        let run_case = |mode: &str, envs: &[(&str, &str)]| {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "app_paths::tests::windows_dev_data_dir_env_controls_paths_endpoints_and_rejects_invalid",
                "--nocapture",
            ])
            .env_remove(DEV_DATA_DIR_ENV)
            .env_remove("RUNNER_TEST_DAEMON_ENDPOINT")
            .env_remove("RUNNER_TEST_MCP_ENDPOINT")
            .env(MODE, mode);
            for (k, v) in envs {
                cmd.env(k, v);
            }
            let output = cmd.output().unwrap();
            assert!(
                output.status.success(),
                "mode={mode} envs={envs:?}\nstdout={}\nstderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        };

        run_case("unset", &[]);
        run_case(
            "private",
            &[(DEV_DATA_DIR_ENV, "c:/Temp/Runner-Private-A/")],
        );
        run_case(
            "test-precedence",
            &[
                (DEV_DATA_DIR_ENV, r"C:\Temp\Runner-Private-A"),
                (
                    "RUNNER_TEST_DAEMON_ENDPOINT",
                    r"\\.\pipe\runner-test-daemon-precedence",
                ),
                (
                    "RUNNER_TEST_MCP_ENDPOINT",
                    r"\\.\pipe\runner-test-mcp-precedence",
                ),
            ],
        );
        for bad in ["", "   ", r"relative\profile", r"\\server\share\profile"] {
            run_case("invalid", &[(DEV_DATA_DIR_ENV, bad)]);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_dev_data_dir_override_is_always_none() {
        assert_eq!(dev_data_dir_override().unwrap(), None);
        assert_eq!(dev_data_dir_env_value().unwrap(), None);
        assert!(!is_private_dev_profile());
    }
}
