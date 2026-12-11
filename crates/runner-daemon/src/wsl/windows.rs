//! Windows-only WSL2 registry inspection (`HKCU\…\Lxss`), non-waking running
//! checks, cold-boot, login-shell probe, interop validation, and PGID teardown (#988).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use runner_core::protocol::runtime::WslRuntimeProbe;
use runner_core::wsl_paths::{
    parse_wslpath_automount_root, posix_shell_quote, DEFAULT_AUTOMOUNT_ROOT,
};
use runner_core::Runtime;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_DWORD, REG_SZ,
};

use super::{
    parse_passwd_entry, parse_running_distros_output, parse_sentinel_env_output, LxssDistroInfo,
    WslSessionEnv,
};
use crate::error::{Error, Result};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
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

fn wsl_command() -> Command {
    let mut cmd = Command::new("wsl.exe");
    cmd.env("WSL_UTF8", "1")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<std::process::Output> {
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::msg(format!("failed to spawn wsl.exe: {e}")))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|e| Error::msg(format!("read wsl.exe output: {e}")));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::msg(format!(
                        "wsl.exe timed out after {} s",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(Error::msg(format!("wait for wsl.exe: {e}")));
            }
        }
    }
}

/// Non-waking check via `WSL_UTF8=1 wsl.exe --list --running --quiet`.
pub(super) fn is_distro_running(distro: &str) -> bool {
    let mut cmd = wsl_command();
    cmd.args(["--list", "--running", "--quiet"]);
    let Ok(output) = run_with_timeout(cmd, Duration::from_secs(3)) else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_running_distros_output(&stdout)
        .iter()
        .any(|running| running.eq_ignore_ascii_case(distro))
}

pub(super) fn boot_distro(distro: &str, timeout: Duration) -> Result<()> {
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "--", "/bin/true"]);
    let out = run_with_timeout(cmd, timeout).map_err(|e| {
        Error::msg(format!(
            "Failed to start WSL2 distribution `{distro}` within {} s: {e}",
            timeout.as_secs()
        ))
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::msg(format!(
            "WSL2 distribution `{distro}` failed to start: {stderr}"
        )));
    }
    Ok(())
}

pub(super) fn binfmt_interop_enabled(distro: &str) -> bool {
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        distro,
        "--",
        "/bin/sh",
        "-c",
        "grep -q '^enabled$' /proc/sys/fs/binfmt_misc/WSLInterop /proc/sys/fs/binfmt_misc/WSLInterop-late 2>/dev/null",
    ]);
    run_with_timeout(cmd, Duration::from_secs(5))
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub(super) fn wslpath_to_linux(distro: &str, windows_path: &str) -> Result<String> {
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "--", "wslpath", "-u", windows_path]);
    let out = run_with_timeout(cmd, Duration::from_secs(5))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::msg(format!(
            "wslpath failed for `{windows_path}` in `{distro}`: {stderr}"
        )));
    }
    let converted = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if converted.is_empty() {
        return Err(Error::msg(format!(
            "wslpath returned empty path for `{windows_path}`"
        )));
    }
    Ok(converted)
}

pub(super) fn verify_interop(distro: &str, user: &str, sidecar_windows: &Path) -> Result<String> {
    if !binfmt_interop_enabled(distro) {
        return Err(Error::msg(format!(
            "Windows interop is disabled in `{distro}`. Enable [interop] enabled=true in /etc/wsl.conf and restart WSL."
        )));
    }
    let sidecar_linux = wslpath_to_linux(distro, &sidecar_windows.to_string_lossy())?;
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "-u", user, "--", &sidecar_linux, "--version"]);
    let out = run_with_timeout(cmd, Duration::from_secs(8))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(Error::msg(format!(
            "WSL2 interop check failed invoking `{sidecar_linux} --version` inside `{distro}`: {stderr}"
        )));
    }
    Ok(sidecar_linux)
}

pub(super) fn probe_session_env(distro: &str, pinned_user: Option<&str>) -> Result<WslSessionEnv> {
    // Resolve effective user without forcing Lxss DefaultUid (honors /etc/wsl.conf [user] default=).
    let user = if let Some(pinned) = pinned_user {
        pinned.to_owned()
    } else {
        let mut cmd = wsl_command();
        cmd.args(["-d", distro, "--", "id", "-un"]);
        let out = run_with_timeout(cmd, Duration::from_secs(6))?;
        if !out.status.success() {
            return Err(Error::msg(format!(
                "Failed to resolve default Linux user in `{distro}`: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let resolved = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if resolved.is_empty() {
            return Err(Error::msg(format!(
                "Resolved empty default Linux user in `{distro}`"
            )));
        }
        resolved
    };

    let mut passwd_cmd = wsl_command();
    passwd_cmd.args(["-d", distro, "-u", &user, "--", "getent", "passwd", &user]);
    let passwd_out = run_with_timeout(passwd_cmd, Duration::from_secs(6))?;
    let (_, linux_home, shell) = parse_passwd_entry(&String::from_utf8_lossy(&passwd_out.stdout))
        .unwrap_or_else(|| (user.clone(), format!("/home/{user}"), "/bin/bash".into()));

    let automount_root = wslpath_to_linux(distro, r"C:\")
        .map(|out| parse_wslpath_automount_root(&out))
        .unwrap_or_else(|_| DEFAULT_AUTOMOUNT_ROOT.to_owned());

    let env = capture_login_shell_env(distro, &user, &shell).unwrap_or_else(|_| {
        let mut fallback = BTreeMap::new();
        fallback.insert("HOME".into(), linux_home.clone());
        fallback.insert("USER".into(), user.clone());
        fallback.insert("SHELL".into(), shell.clone());
        fallback
    });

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
) -> Result<BTreeMap<String, String>> {
    const START: &str = "__RUNNER_WSL_ENV_START__";
    const END: &str = "__RUNNER_WSL_ENV_END__";
    let body = format!("printf '%s\\n' {START}; printenv; printf '%s\\n' {END}");
    let is_fish = Path::new(shell)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("fish"));

    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "-u", user, "--", shell]);
    if is_fish {
        cmd.args(["-i", "-l", "-c", &body]);
    } else {
        cmd.args(["-lic", &body]);
    }
    let out = run_with_timeout(cmd, Duration::from_secs(8))?;
    let vars = parse_sentinel_env_output(&String::from_utf8_lossy(&out.stdout), START, END);
    if !vars.is_empty() {
        return Ok(vars);
    }

    // Retry non-interactive login shell if interactive rc stalled or exited early.
    let mut fallback = wsl_command();
    fallback.args(["-d", distro, "-u", user, "--", shell, "-lc", &body]);
    let out2 = run_with_timeout(fallback, Duration::from_secs(6))?;
    Ok(parse_sentinel_env_output(
        &String::from_utf8_lossy(&out2.stdout),
        START,
        END,
    ))
}

pub(super) fn probe_runtime(
    session_env: &WslSessionEnv,
    runtime: Runtime,
) -> Result<WslRuntimeProbe> {
    let command_name = crate::runtimes::adapter(runtime)
        .catalog()
        .map(|c| c.command)
        .unwrap_or_else(|| runtime.key());
    let min_version = crate::runtimes::adapter(runtime)
        .catalog()
        .and_then(|c| c.min_version)
        .map(str::to_owned);

    let script = format!(
        "export PATH={path}; command -v {cmd} 2>/dev/null || true",
        path = posix_shell_quote(session_env.path()),
        cmd = posix_shell_quote(command_name),
    );
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        &session_env.distro,
        "-u",
        &session_env.user,
        "--",
        "/bin/sh",
        "-c",
        &script,
    ]);
    let out = run_with_timeout(cmd, Duration::from_secs(5))?;
    let detected = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let Some(detected_path) = detected else {
        return Ok(WslRuntimeProbe {
            runtime,
            detected_path: None,
            installed_version: None,
            min_version,
            below_minimum: false,
            default_model: None,
            default_effort: None,
            error: None,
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
        "--",
        "/bin/sh",
        "-c",
        &ver_script,
    ]);
    let installed_version = run_with_timeout(ver_cmd, Duration::from_secs(6))
        .ok()
        .and_then(|o| crate::runtime_status::versions::parse_version(&o.stdout));

    let below_minimum = crate::runtime_status::versions::below_minimum(
        installed_version.as_deref(),
        min_version.as_deref(),
    );

    Ok(WslRuntimeProbe {
        runtime,
        detected_path: Some(detected_path),
        installed_version,
        min_version,
        below_minimum,
        default_model: None,
        default_effort: None,
        error: None,
    })
}

pub(super) fn signal_process_group(
    distro: &str,
    user: &str,
    pgid: u32,
    grace: Duration,
) -> Result<()> {
    let ticks = (grace.as_millis() / 50).max(1);
    let script = format!(
        "pgid={pgid}; \
kill -HUP -- -\"$pgid\" 2>/dev/null || exit 0; \
i=0; \
while [ \"$i\" -lt {ticks} ]; do \
  kill -0 -- -\"$pgid\" 2>/dev/null || exit 0; \
  sleep 0.05; \
  i=$((i + 1)); \
done; \
kill -KILL -- -\"$pgid\" 2>/dev/null || true"
    );
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "-u", user, "--", "/bin/sh", "-c", &script]);
    let _ = run_with_timeout(cmd, grace + Duration::from_secs(2));
    Ok(())
}
