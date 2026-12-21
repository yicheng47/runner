//! Windows-only WSL2 registry inspection (`HKCU\…\Lxss`), non-waking running
//! checks, cold-boot, login-shell probe, interop validation, and PGID teardown (#988).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use runner_core::protocol::runtime::WslRuntimeProbe;
use runner_core::wsl_paths::{
    linux_to_wsl_unc, parse_wslpath_automount_root, posix_shell_quote, windows_path_for_wslpath,
    DEFAULT_AUTOMOUNT_ROOT,
};
use runner_core::Runtime;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE, WIN32_ERROR,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_DWORD, REG_SZ,
};

use super::{
    classify_lx_readlink_result, filter_wsl_linux_path, is_windows_mounted_binary,
    parse_passwd_entry, parse_running_distros_bytes, parse_sentinel_env_nul_bytes,
    render_private_atomic_write_script, render_private_diff_dir_script,
    render_signal_pgid_file_script, validate_pinned_wsl_user, wsl_signal_helper_budget,
    LxssDistroInfo, WslSessionEnv, DEFAULT_LINUX_PATH,
};
use crate::error::{Error, Result};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub(super) const IO_REPARSE_TAG_LX_SYMLINK: u32 = 0xA000_001D;
const LXSS_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

fn open_hkcu_subkey(subkey: &str) -> Option<RegKeyGuard> {
    let wide = to_wide(subkey);
    let mut handle: HKEY = std::ptr::null_mut();
    let status: WIN32_ERROR =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, KEY_READ, &mut handle) };
    if status == ERROR_SUCCESS && !handle.is_null() {
        Some(RegKeyGuard(handle))
    } else {
        None
    }
}

fn query_reg_sz(key: HKEY, name: &str) -> Option<String> {
    let wide_name = to_wide(name);
    let mut ty: u32 = 0;
    let mut byte_len: u32 = 0;
    let status = unsafe {
        RegQueryValueExW(
            key,
            wide_name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS || ty != REG_SZ || byte_len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let status = unsafe {
        RegQueryValueExW(
            key,
            wide_name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            buf.as_mut_ptr().cast::<u8>(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let value = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn query_reg_dword(key: HKEY, name: &str) -> Option<u32> {
    let wide_name = to_wide(name);
    let mut ty: u32 = 0;
    let mut val: u32 = 0;
    let mut byte_len: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            wide_name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            (&mut val as *mut u32).cast::<u8>(),
            &mut byte_len,
        )
    };
    (status == ERROR_SUCCESS && ty == REG_DWORD).then_some(val)
}

fn read_distro_at_guid(guid: &str) -> Option<LxssDistroInfo> {
    let subkey = format!(r"{LXSS_SUBKEY}\{guid}");
    let key = open_hkcu_subkey(&subkey)?;
    if let Some(state) = query_reg_dword(key.0, "State") {
        // `State == 1` (`LXSS_DISTRO_STATE_INSTALLED`); skip uninstalling or corrupted entries.
        if state != 1 {
            return None;
        }
    }
    let name = query_reg_sz(key.0, "DistributionName")?;
    let version = query_reg_dword(key.0, "Version").unwrap_or(1);
    let flags = query_reg_dword(key.0, "Flags").unwrap_or(7);
    Some(LxssDistroInfo {
        guid: guid.to_owned(),
        name,
        version,
        flags,
    })
}

fn wsl_exe_present() -> bool {
    let sys32 = std::env::var_os("SystemRoot")
        .map(|root| Path::new(&root).join("System32").join("wsl.exe"))
        .unwrap_or_else(|| Path::new(r"C:\Windows\System32\wsl.exe").to_path_buf());
    sys32.is_file()
}

pub(super) fn read_default_lxss() -> Option<LxssDistroInfo> {
    if !wsl_exe_present() {
        return None;
    }
    let root = open_hkcu_subkey(LXSS_SUBKEY)?;
    let default_guid = query_reg_sz(root.0, "DefaultDistribution")?;
    read_distro_at_guid(&default_guid)
}

pub(super) fn find_lxss_by_name(distro: &str) -> Option<LxssDistroInfo> {
    if !wsl_exe_present() {
        return None;
    }
    let root = open_hkcu_subkey(LXSS_SUBKEY)?;
    let mut index: u32 = 0;
    loop {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                root.0,
                index,
                buf.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            break;
        }
        index += 1;
        let guid = String::from_utf16_lossy(&buf[..len as usize]);
        if let Some(info) = read_distro_at_guid(&guid) {
            if info.name.eq_ignore_ascii_case(distro) {
                return Some(info);
            }
        }
    }
    None
}

pub(super) fn wsl_command() -> Command {
    let mut cmd = Command::new("wsl.exe");
    cmd.env("WSL_UTF8", "1")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn run_with_timeout(cmd: Command, timeout: Duration) -> Result<Output> {
    // A process inheriting either pipe can outlive wsl.exe. Keep draining and
    // reaping within the same deadline as the command itself.
    let out = crate::session::process::run_command_with_timeout(cmd, timeout)
        .map_err(|error| Error::wsl(format!("wsl.exe: {error}")))?;
    Ok(Output {
        status: out.status,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

/// Non-waking check via `WSL_UTF8=1 wsl.exe --list --running --quiet`.
pub(super) fn is_distro_running(distro: &str) -> bool {
    is_distro_running_within(distro, Duration::from_secs(2))
}

pub(super) fn is_distro_running_within(distro: &str, timeout: Duration) -> bool {
    query_distro_running_within(distro, timeout).unwrap_or(false)
}

/// Returns `Some(true)` if `wsl.exe --list --running --quiet` succeeded and
/// listed `distro`, `Some(false)` if it succeeded and `distro` was absent, or
/// `None` if `wsl.exe` timed out or failed (#988 SF-8).
pub(super) fn query_distro_running_within(distro: &str, timeout: Duration) -> Option<bool> {
    if timeout.is_zero() {
        return None;
    }
    let mut cmd = wsl_command();
    cmd.args(["--list", "--running", "--quiet"]);
    let Ok(output) = run_with_timeout(cmd, timeout) else {
        return None;
    };
    if !output.status.success() {
        return None;
    }
    Some(
        parse_running_distros_bytes(&output.stdout)
            .iter()
            .any(|running| running.eq_ignore_ascii_case(distro)),
    )
}

pub(super) fn boot_distro(distro: &str, timeout: Duration) -> Result<()> {
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "--exec", "/bin/true"]);
    let out = run_with_timeout(cmd, timeout).map_err(|e| {
        Error::wsl(format!(
            "Failed to start WSL2 distribution `{distro}` within {} s: {e}",
            timeout.as_secs()
        ))
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::wsl(format!(
            "WSL2 distribution `{distro}` failed to start: {stderr}"
        )));
    }
    Ok(())
}

pub(super) fn binfmt_interop_enabled_within(distro: &str, timeout: Duration) -> bool {
    if timeout.is_zero() {
        return false;
    }
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        distro,
        "--exec",
        "/bin/sh",
        "-c",
        "grep -q '^enabled$' /proc/sys/fs/binfmt_misc/WSLInterop /proc/sys/fs/binfmt_misc/WSLInterop-late 2>/dev/null",
    ]);
    run_with_timeout(cmd, timeout)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub(super) fn ensure_private_staging_dir_within(
    distro: &str,
    user: &str,
    dir: &str,
    deadline: Instant,
) -> Result<()> {
    let budget = probe_remaining(deadline)?.min(Duration::from_secs(5));
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        distro,
        "-u",
        user,
        "--exec",
        "/bin/sh",
        "-c",
        r#"umask 077; [ ! -L "$1" ] && /bin/mkdir -p -- "$1" && /bin/chmod 700 -- "$1""#,
        "runner-stage",
        dir,
    ]);
    if !run_with_timeout(cmd, budget)?.status.success() {
        return Err(Error::wsl(format!(
            "Cannot secure WSL2 staging directory in `{distro}` for `{user}`."
        )));
    }
    Ok(())
}

pub(super) fn write_private_linux_file(
    distro: &str,
    user: &str,
    linux_path: &str,
    contents: &[u8],
) -> Result<()> {
    let mut cmd = wsl_command();
    cmd.stdin(Stdio::piped()).args([
        "-d",
        distro,
        "-u",
        user,
        "--exec",
        "/bin/sh",
        "-c",
        render_private_atomic_write_script(),
        "runner-write",
        linux_path,
    ]);
    let out = crate::session::process::run_command_with_stdin_timeout(
        cmd,
        Some(contents.to_vec()),
        Duration::from_secs(6),
    )
    .map_err(|error| Error::wsl(format!("wsl.exe private write: {error}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::wsl(format!(
            "Failed to write `{linux_path}` inside WSL2 `{distro}` as `{user}`: {stderr}"
        )));
    }
    Ok(())
}

pub(super) fn ensure_private_diff_dir(
    distro: &str,
    known_linux_base: Option<&str>,
    app_dir: &str,
) -> Result<String> {
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        distro,
        "--exec",
        "/bin/sh",
        "-c",
        render_private_diff_dir_script(),
        "runner-diff-dir",
        app_dir,
        known_linux_base.unwrap_or(""),
    ]);
    let out = run_with_timeout(cmd, Duration::from_secs(5))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::wsl(format!(
            "Cannot create private WSL2 diff staging directory in `{distro}`: {stderr}"
        )));
    }
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if dir.is_empty() || !dir.starts_with('/') {
        return Err(Error::wsl(format!(
            "WSL2 private diff helper returned invalid directory `{dir}`"
        )));
    }
    Ok(dir)
}

pub(super) fn wslpath_with_timeout(
    distro: &str,
    windows_path: &str,
    timeout: Duration,
) -> Result<String> {
    let mut cmd = wsl_command();
    let argv_path = windows_path_for_wslpath(windows_path);
    cmd.args(["-d", distro, "--exec", "wslpath", "-u", argv_path.as_str()]);
    let out = run_with_timeout(cmd, timeout)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::wsl(format!(
            "wslpath failed for `{windows_path}` in `{distro}`: {stderr}"
        )));
    }
    let converted = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if converted.is_empty() {
        return Err(Error::wsl(format!(
            "wslpath returned empty path for `{windows_path}`"
        )));
    }
    Ok(converted)
}

pub(super) fn verify_interop_within(
    distro: &str,
    user: &str,
    sidecar_windows: &Path,
    deadline: Instant,
) -> Result<String> {
    let binfmt_budget = probe_remaining(deadline)?.min(Duration::from_secs(5));
    if !binfmt_interop_enabled_within(distro, binfmt_budget) {
        return Err(Error::wsl(format!(
            "Windows interop is disabled in `{distro}`. Enable [interop] enabled=true in /etc/wsl.conf and restart WSL."
        )));
    }
    let wslpath_budget = probe_remaining(deadline)?.min(Duration::from_secs(5));
    let sidecar_linux =
        wslpath_with_timeout(distro, &sidecar_windows.to_string_lossy(), wslpath_budget)?;
    let exec_budget = probe_remaining(deadline)?.min(Duration::from_secs(8));
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        distro,
        "-u",
        user,
        "--exec",
        &sidecar_linux,
        "--version",
    ]);
    let out = run_with_timeout(cmd, exec_budget)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::wsl(format!(
            "WSL2 interop check failed invoking `{sidecar_linux} --version` inside `{distro}`: {stderr}"
        )));
    }
    Ok(sidecar_linux)
}

/// Executes a bounded headless command inside a running WSL2 distribution with
/// the captured login-shell `PATH` and `WSL_UTF8=1`.
pub(super) fn run_wsl_command_output(
    session_env: &WslSessionEnv,
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<Output> {
    let mut script = format!(
        "export PATH={}; exec {}",
        posix_shell_quote(session_env.path()),
        posix_shell_quote(program),
    );
    for arg in args {
        script.push(' ');
        script.push_str(&posix_shell_quote(arg));
    }
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        &session_env.distro,
        "-u",
        &session_env.user,
        "--exec",
        "/bin/sh",
        "-c",
        &script,
    ]);
    run_with_timeout(cmd, timeout)
}

// Boot, identity resolution and login-shell fallback share one preflight budget.
fn probe_remaining(deadline: Instant) -> Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(Error::wsl(
            "WSL2 startup timed out while resolving the Linux environment.",
        ));
    }
    Ok(remaining)
}

/// Resolves the distro's current effective default Linux user via `id -un`
/// without forcing `-u` (honors `/etc/wsl.conf` `[user] default=`).
pub(super) fn current_default_user(distro: &str, deadline: Instant) -> Result<String> {
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "--exec", "id", "-un"]);
    let out = run_with_timeout(cmd, probe_remaining(deadline)?.min(Duration::from_secs(6)))?;
    if !out.status.success() {
        return Err(Error::wsl(format!(
            "Failed to resolve default Linux user in `{distro}`: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let resolved = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if resolved.is_empty() {
        return Err(Error::wsl(format!(
            "Resolved empty default Linux user in `{distro}`"
        )));
    }
    Ok(resolved)
}

pub(super) fn probe_session_env(
    distro: &str,
    pinned_user: Option<&str>,
    deadline: Instant,
) -> Result<WslSessionEnv> {
    probe_session_env_with_default(distro, pinned_user, None, deadline)
}

pub(super) fn probe_session_env_with_default(
    distro: &str,
    pinned_user: Option<&str>,
    known_default: Option<String>,
    deadline: Instant,
) -> Result<WslSessionEnv> {
    // Resolve effective default user without forcing Lxss DefaultUid. When a
    // session is pinned, verify the distro default user still matches before
    // any UNC staging or session mutation runs (#988 SF-13).
    let current_default = match known_default {
        Some(user) => user,
        None => current_default_user(distro, deadline)?,
    };
    let user = if let Some(pinned) = pinned_user {
        validate_pinned_wsl_user(distro, pinned, &current_default)?;
        pinned.to_owned()
    } else {
        current_default
    };

    let mut passwd_cmd = wsl_command();
    passwd_cmd.args([
        "-d", distro, "-u", &user, "--exec", "getent", "passwd", &user,
    ]);
    let passwd_out = run_with_timeout(
        passwd_cmd,
        probe_remaining(deadline)?.min(Duration::from_secs(6)),
    )?;
    if !passwd_out.status.success() && pinned_user.is_some() {
        let stderr = String::from_utf8_lossy(&passwd_out.stderr)
            .trim()
            .to_owned();
        return Err(Error::wsl(format!(
            "Linux user `{user}` was not found in WSL2 distribution `{distro}`{}",
            if stderr.is_empty() {
                String::new()
            } else {
                format!(": {stderr}")
            }
        )));
    }
    let default_home = if user == "root" {
        "/root".to_owned()
    } else {
        format!("/home/{user}")
    };
    let (_, linux_home, shell) = if passwd_out.status.success() {
        parse_passwd_entry(&String::from_utf8_lossy(&passwd_out.stdout))
            .unwrap_or_else(|| (user.clone(), default_home.clone(), "/bin/bash".into()))
    } else {
        (user.clone(), default_home, "/bin/bash".into())
    };

    let automount_root = wslpath_with_timeout(
        distro,
        r"C:\",
        probe_remaining(deadline)?.min(Duration::from_secs(5)),
    )
    .map(|out| parse_wslpath_automount_root(&out))
    .unwrap_or_else(|_| DEFAULT_AUTOMOUNT_ROOT.to_owned());

    let mut env = capture_login_shell_env(distro, &user, &shell, deadline).unwrap_or_else(|_| {
        let mut fallback = BTreeMap::new();
        fallback.insert("HOME".into(), linux_home.clone());
        fallback.insert("USER".into(), user.clone());
        fallback.insert("SHELL".into(), shell.clone());
        fallback.insert("PATH".into(), DEFAULT_LINUX_PATH.to_owned());
        fallback
    });
    probe_remaining(deadline)?;
    if env.get("PATH").map(|p| p.trim().is_empty()).unwrap_or(true) {
        env.insert("PATH".into(), DEFAULT_LINUX_PATH.to_owned());
    }

    Ok(WslSessionEnv {
        distro: distro.to_owned(),
        user,
        linux_home,
        shell,
        automount_root,
        env,
    })
}

fn capture_login_shell_env(
    distro: &str,
    user: &str,
    shell: &str,
    deadline: Instant,
) -> Result<BTreeMap<String, String>> {
    const START: &str = "__RUNNER_WSL_ENV_START__";
    const END: &str = "__RUNNER_WSL_ENV_END__";
    // NUL-delimited framing preserves multi-line env values and lets us reject
    // truncated shell output missing the end sentinel (#988 SF-20).
    let body = format!("printf '\\0%s\\0' {START}; printenv -0; printf '\\0%s\\0' {END}");
    let is_fish = Path::new(shell)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("fish"));

    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "-u", user, "--exec", shell]);
    if is_fish {
        cmd.args(["-i", "-l", "-c", &body]);
    } else {
        cmd.args(["-lic", &body]);
    }
    if let Ok(out) = run_with_timeout(cmd, probe_remaining(deadline)?.min(Duration::from_secs(8)))
        && let Some(vars) = parse_sentinel_env_nul_bytes(&out.stdout, START, END)
        && !vars.is_empty()
    {
        return Ok(vars);
    }

    // Retry non-interactive login shell if interactive rc stalled, timed out, or truncated.
    let mut fallback = wsl_command();
    fallback.args(["-d", distro, "-u", user, "--exec", shell]);
    if is_fish {
        fallback.args(["-l", "-c", &body]);
    } else {
        fallback.args(["-lc", &body]);
    }
    let out2 = run_with_timeout(
        fallback,
        probe_remaining(deadline)?.min(Duration::from_secs(6)),
    )?;
    parse_sentinel_env_nul_bytes(&out2.stdout, START, END)
        .ok_or_else(|| Error::wsl("WSL2 login environment output was truncated before end marker."))
}

pub(super) fn probe_runtime(
    session_env: &WslSessionEnv,
    runtime: Runtime,
    deadline: Instant,
) -> Result<WslRuntimeProbe> {
    let command_name = crate::runtimes::adapter(runtime)
        .catalog()
        .map(|c| c.command)
        .unwrap_or_else(|| runtime.key());
    probe_command_in_wsl(session_env, runtime, command_name, true, deadline)
}

/// Resolves a specific Linux command (either a bare name on Linux `PATH` or an
/// explicit `/…` path) and probes its `--version` inside `session_env`'s distro.
pub(super) fn probe_command_in_wsl(
    session_env: &WslSessionEnv,
    runtime: Runtime,
    command_name: &str,
    read_defaults: bool,
    deadline: Instant,
) -> Result<WslRuntimeProbe> {
    let min_version = crate::runtimes::adapter(runtime)
        .catalog()
        .and_then(|c| c.min_version)
        .map(str::to_owned);

    // Strip Windows DrvFS entries (`appendWindowsPath=true`) so host Windows
    // npm shims under `/mnt/c/.../npm` are never mistaken for Linux CLIs.
    let linux_only_path = filter_wsl_linux_path(session_env.path(), &session_env.automount_root);

    let (detected, rejected_windows_binary) = if command_name.starts_with('/') {
        // Apply the Windows-exe / DrvFS filter to absolute role commands too so
        // `/mnt/c/tools/codex.exe` is rejected before executing `--version` (#988).
        if is_windows_mounted_binary(command_name, &session_env.automount_root) {
            (
                None,
                Some(format!(
                    "Command `{command_name}` points to a Windows executable or mounted Windows drive and cannot be run as a WSL2 Linux agent."
                )),
            )
        } else {
            let check = format!(
                "if [ -f {bin} ] && [ -x {bin} ]; then printf '%s\\n' {bin}; fi",
                bin = posix_shell_quote(command_name),
            );
            let mut cmd = wsl_command();
            cmd.args([
                "-d",
                &session_env.distro,
                "-u",
                &session_env.user,
                "--exec",
                "/bin/sh",
                "-c",
                &check,
            ]);
            let out =
                run_with_timeout(cmd, probe_remaining(deadline)?.min(Duration::from_secs(5)))?;
            let found = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .filter(|s| !is_windows_mounted_binary(s, &session_env.automount_root))
                .map(str::to_owned);
            (found, None)
        }
    } else {
        let script = format!(
            "export PATH={path}; command -v {cmd} 2>/dev/null || true",
            path = posix_shell_quote(&linux_only_path),
            cmd = posix_shell_quote(command_name),
        );
        let mut cmd = wsl_command();
        cmd.args([
            "-d",
            &session_env.distro,
            "-u",
            &session_env.user,
            "--exec",
            "/bin/sh",
            "-c",
            &script,
        ]);
        let out = run_with_timeout(cmd, probe_remaining(deadline)?.min(Duration::from_secs(5)))?;
        let found = String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|s| !is_windows_mounted_binary(s, &session_env.automount_root))
            .map(str::to_owned);
        (found, None)
    };

    let (default_model, default_effort) = if read_defaults {
        probe_remaining(deadline)?;
        let wsl_home_unc = PathBuf::from(linux_to_wsl_unc(
            &session_env.distro,
            &session_env.linux_home,
        ));
        let defaults = crate::runtimes::adapter(runtime).native_defaults(&wsl_home_unc);
        (defaults.model, defaults.effort)
    } else {
        (None, None)
    };

    let Some(detected_path) = detected else {
        return Ok(WslRuntimeProbe {
            runtime,
            probed: true,
            detected_path: None,
            installed_version: None,
            min_version,
            below_minimum: false,
            default_model,
            default_effort,
            error: rejected_windows_binary,
        });
    };

    let ver_script = format!(
        "export PATH={path}; {bin} --version 2>&1 || true",
        path = posix_shell_quote(session_env.path()),
        bin = posix_shell_quote(&detected_path),
    );
    let mut ver_cmd = wsl_command();
    ver_cmd.args([
        "-d",
        &session_env.distro,
        "-u",
        &session_env.user,
        "--exec",
        "/bin/sh",
        "-c",
        &ver_script,
    ]);
    let installed_version = crate::runtime_status::versions::parse_version(
        &run_with_timeout(
            ver_cmd,
            probe_remaining(deadline)?.min(Duration::from_secs(6)),
        )?
        .stdout,
    );

    let below_minimum = crate::runtime_status::versions::below_minimum(
        installed_version.as_deref(),
        min_version.as_deref(),
    );

    Ok(WslRuntimeProbe {
        runtime,
        probed: true,
        detected_path: Some(detected_path),
        installed_version,
        min_version,
        below_minimum,
        default_model,
        default_effort,
        error: None,
    })
}

pub(super) fn signal_pgid_file_within(
    distro: &str,
    user: &str,
    pgid_linux_path: &str,
    budget: Duration,
) -> Result<()> {
    let (helper_timeout, grace) = wsl_signal_helper_budget(budget);
    if helper_timeout.is_zero() {
        return Ok(());
    }
    let cmd = signal_pgid_file_command(distro, user, pgid_linux_path, grace);
    let output = run_with_timeout(cmd, helper_timeout)?;
    if !output.status.success() {
        return Err(Error::wsl(format!(
            "Failed to stop WSL2 process group from `{pgid_linux_path}`: {}",
            output.status
        )));
    }
    Ok(())
}

fn signal_pgid_file_command(
    distro: &str,
    user: &str,
    pgid_linux_path: &str,
    grace: Duration,
) -> Command {
    let script = render_signal_pgid_file_script(grace);
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        distro,
        "-u",
        user,
        "--exec",
        "/bin/sh",
        "-c",
        &script,
        "runner-stop",
        pgid_linux_path,
    ]);
    cmd
}

#[test]
fn wsl_signal_script_reads_and_validates_pgid_in_one_shell() {
    let cmd = signal_pgid_file_command(
        "Ubuntu",
        "alice",
        "/home/alice/.cache/runner/sessions/s1/pgid",
        Duration::from_secs(1),
    );
    let args: Vec<_> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();
    assert_eq!(&args[4..7], &["--exec", "/bin/sh", "-c"]);
    assert!(args[7].contains("read -r pgid < \"$1\""));
    assert!(args[7].contains("[ \"$pgid\" -gt 1 ]"));
    assert!(args[7].contains("$((i + 1))"));
    assert_eq!(args[8], "runner-stop");
    assert_eq!(args[9], "/home/alice/.cache/runner/sessions/s1/pgid");
}

/// Queries the Win32 reparse tag for `abs_path` without following symlinks.
/// Returns `Ok(Some(tag))` when `FILE_ATTRIBUTE_REPARSE_POINT` is set,
/// `Ok(None)` when the path is not a reparse point, and `Err` on indeterminate
/// handle/query failures so callers never fall back to opening a symlink target
/// as a regular file (#988).
pub(super) fn wsl_reparse_tag(abs_path: &Path) -> Result<Option<u32>> {
    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `self.0` is an open Win32 file handle owned by this guard.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    let wide: Vec<u16> = abs_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated UTF-16 and `CreateFileW` opens only
    // reparse-point attributes without following the link target.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(Error::wsl(format!(
            "cannot inspect WSL2 reparse point `{}`: {}",
            abs_path.display(),
            std::io::Error::last_os_error()
        )));
    }
    let _guard = HandleGuard(handle);
    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    // SAFETY: `info` is a properly sized `FILE_ATTRIBUTE_TAG_INFO` matching `FileAttributeTagInfo`.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(Error::wsl(format!(
            "cannot query WSL2 reparse tag for `{}`: {}",
            abs_path.display(),
            std::io::Error::last_os_error()
        )));
    }
    if (info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
        return Ok(None);
    }
    Ok(Some(info.ReparseTag))
}

fn read_wsl_symlink_target_command(distro: &str, linux_path: &str) -> Command {
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "--exec", "readlink", "--", linux_path]);
    cmd
}

/// Reads raw symlink target bytes for a confirmed `IO_REPARSE_TAG_LX_SYMLINK`
/// entry inside a running WSL2 distro via `wsl.exe -d <distro> --exec readlink -- <linux_path>`
/// within a single shared `timeout` budget and without waking a stopped distro (#988).
pub(super) fn read_wsl_symlink_target_within(
    distro: &str,
    linux_path: &str,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let running_budget = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(2));
    if running_budget.is_zero() || !is_distro_running_within(distro, running_budget) {
        return Err(Error::wsl(format!(
            "WSL2 distribution `{distro}` is not running."
        )));
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(Error::wsl(format!(
            "Timed out reading WSL2 symlink `{linux_path}` in `{distro}`."
        )));
    }
    let cmd = read_wsl_symlink_target_command(distro, linux_path);
    let output = run_with_timeout(cmd, remaining)?;
    classify_lx_readlink_result(
        distro,
        linux_path,
        output.status.code(),
        output.status.success(),
        &output.stdout,
        &output.stderr,
    )
}

#[test]
fn wsl_readlink_command_passes_path_literally_and_reparse_tag_distinguishes_regular_and_missing() {
    let cmd = read_wsl_symlink_target_command("Ubuntu", "/home/alice/-leading dash/中文");
    let args: Vec<_> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();
    assert_eq!(
        args,
        [
            "-d",
            "Ubuntu",
            "--exec",
            "readlink",
            "--",
            "/home/alice/-leading dash/中文",
        ]
    );
    let dir = tempfile::tempdir().unwrap();
    let regular = dir.path().join("fixture.txt");
    std::fs::write(&regular, b"hello\n").unwrap();
    assert_eq!(wsl_reparse_tag(&regular).unwrap(), None);
    assert_eq!(wsl_reparse_tag(dir.path()).unwrap(), None);
    // Missing/unopenable path returns an indeterminate Err rather than Ok(None).
    assert!(wsl_reparse_tag(&dir.path().join("missing")).is_err());
}
