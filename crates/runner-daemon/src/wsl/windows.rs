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
    linux_automount_to_windows, linux_to_wsl_unc, parse_wslpath_automount_root, posix_shell_quote,
    windows_path_for_wslpath, DEFAULT_AUTOMOUNT_ROOT,
};
use runner_core::Runtime;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_DWORD, REG_SZ,
};

use super::{
    filter_wsl_linux_path, parse_passwd_entry, parse_running_distros_bytes,
    parse_sentinel_env_output, LxssDistroInfo, WslSessionEnv, DEFAULT_LINUX_PATH,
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
    let mut cmd = wsl_command();
    cmd.args(["--list", "--running", "--quiet"]);
    let Ok(output) = run_with_timeout(cmd, Duration::from_secs(2)) else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    parse_running_distros_bytes(&output.stdout)
        .iter()
        .any(|running| running.eq_ignore_ascii_case(distro))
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

pub(super) fn binfmt_interop_enabled(distro: &str) -> bool {
    let mut cmd = wsl_command();
    cmd.args([
        "-d",
        distro,
        "--exec",
        "/bin/sh",
        "-c",
        "grep -q '^enabled$' /proc/sys/fs/binfmt_misc/WSLInterop /proc/sys/fs/binfmt_misc/WSLInterop-late 2>/dev/null",
    ]);
    run_with_timeout(cmd, Duration::from_secs(5))
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub(super) fn ensure_private_staging_dir(distro: &str, user: &str, dir: &str) -> Result<()> {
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
    if !run_with_timeout(cmd, Duration::from_secs(5))?
        .status
        .success()
    {
        return Err(Error::wsl(format!(
            "Cannot secure WSL2 staging directory in `{distro}` for `{user}`."
        )));
    }
    Ok(())
}

pub(super) fn wslpath_to_linux(distro: &str, windows_path: &str) -> Result<String> {
    wslpath_with_timeout(distro, windows_path, Duration::from_secs(5))
}

fn wslpath_with_timeout(distro: &str, windows_path: &str, timeout: Duration) -> Result<String> {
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

pub(super) fn verify_interop(distro: &str, user: &str, sidecar_windows: &Path) -> Result<String> {
    if !binfmt_interop_enabled(distro) {
        return Err(Error::wsl(format!(
            "Windows interop is disabled in `{distro}`. Enable [interop] enabled=true in /etc/wsl.conf and restart WSL."
        )));
    }
    let sidecar_linux = wslpath_to_linux(distro, &sidecar_windows.to_string_lossy())?;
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
    let out = run_with_timeout(cmd, Duration::from_secs(8))?;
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

pub(super) fn probe_session_env(
    distro: &str,
    pinned_user: Option<&str>,
    deadline: Instant,
) -> Result<WslSessionEnv> {
    // Resolve effective user without forcing Lxss DefaultUid (honors /etc/wsl.conf [user] default=).
    let user = if let Some(pinned) = pinned_user {
        pinned.to_owned()
    } else {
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
        resolved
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
    let body = format!("printf '%s\\n' {START}; printenv; printf '%s\\n' {END}");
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
    if let Ok(out) = run_with_timeout(cmd, probe_remaining(deadline)?.min(Duration::from_secs(8))) {
        let vars = parse_sentinel_env_output(&String::from_utf8_lossy(&out.stdout), START, END);
        if !vars.is_empty() {
            return Ok(vars);
        }
    }

    // Retry non-interactive login shell if interactive rc stalled, timed out, or exited early.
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
    Ok(parse_sentinel_env_output(
        &String::from_utf8_lossy(&out2.stdout),
        START,
        END,
    ))
}

fn is_windows_mounted_binary(linux_path: &str, automount_root: &str) -> bool {
    if linux_automount_to_windows(linux_path, automount_root).is_some() {
        return true;
    }
    let lower = linux_path.to_ascii_lowercase();
    lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat")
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

    let detected = if command_name.starts_with('/') {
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
        let out = run_with_timeout(cmd, probe_remaining(deadline)?.min(Duration::from_secs(5)))?;
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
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
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|s| !is_windows_mounted_binary(s, &session_env.automount_root))
            .map(str::to_owned)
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

pub(super) fn signal_process_group(
    distro: &str,
    user: &str,
    pgid: u32,
    grace: Duration,
) -> Result<()> {
    let cmd = signal_command(distro, user, pgid, grace);
    let output = run_with_timeout(cmd, grace + Duration::from_secs(2))?;
    if !output.status.success() {
        return Err(Error::wsl(format!(
            "Failed to stop WSL2 process group {pgid}: {}",
            output.status
        )));
    }
    Ok(())
}

fn signal_command(distro: &str, user: &str, pgid: u32, grace: Duration) -> Command {
    // Use 200 ms ticks so fork overhead stays small and BusyBox fallback
    // (`sleep 1` advancing 5 ticks) still hits `kill -KILL` within the timeout.
    let ticks = (grace.as_millis() / 200).max(1);
    // Portable POSIX `kill -HUP -"$pgid"` (no `--` after `-SIG`, which Ubuntu/
    // Debian `dash` rejects with `Illegal number: --`). Check `kill -0` first so
    // an already-gone group exits cleanly without masking syntax failures.
    let script = format!(
        "pgid={pgid}; \
kill -0 -\"$pgid\" 2>/dev/null || exit 0; \
kill -HUP -\"$pgid\" 2>/dev/null || true; \
i=0; \
while [ \"$i\" -lt {ticks} ]; do \
  kill -0 -\"$pgid\" 2>/dev/null || exit 0; \
  if sleep 0.2 2>/dev/null; then i=$((i + 1)); else sleep 1; i=$((i + 5)); fi; \
done; \
kill -KILL -\"$pgid\" 2>/dev/null || ! kill -0 -\"$pgid\" 2>/dev/null"
    );
    let mut cmd = wsl_command();
    cmd.args(["-d", distro, "-u", user, "--exec", "/bin/sh", "-c", &script]);
    cmd
}

#[test]
fn wsl_signal_script_reaches_sh_without_a_second_shell() {
    let cmd = signal_command("Ubuntu", "alice", 12345, Duration::from_secs(1));
    let args: Vec<_> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();
    assert_eq!(&args[4..7], &["--exec", "/bin/sh", "-c"]);
    assert!(args[7].contains("pgid=12345;"));
    assert!(args[7].contains("$pgid"));
    assert!(args[7].contains("$((i + 1))"));
}
