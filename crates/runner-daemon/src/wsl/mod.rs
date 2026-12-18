//! WSL2 discovery, cold-boot barrier, login-shell environment capture, session
//! bootstrap generation, and graceful Linux PGID teardown (#988).
//!
//! All parsers, bootstrap renderers, and the deduplicated boot barrier compile
//! and unit-test on every platform; Win32 Registry (`HKCU\…\Lxss`) and `wsl.exe`
//! invocations live in `windows.rs` behind `#[cfg(windows)]`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
use runner_core::protocol::runtime::WslDistroState;
use runner_core::protocol::runtime::{WslRuntimeProbe, WslStatusSnapshot};
#[cfg(windows)]
use runner_core::protocol::socket::WSL_BOOT_TIMEOUT;
#[cfg(windows)]
use runner_core::wsl_paths::parse_wsl_unc;
use runner_core::wsl_paths::{
    build_wslenv, linux_automount_to_windows, linux_to_wsl_unc, parse_wslpath_automount_root,
    posix_shell_quote, wsl_forwarded_env_keys, wsl_v1_supported, ExecutionPreference,
    ExecutionTarget, TargetOverride, DEFAULT_AUTOMOUNT_ROOT, RUNNER_WSL_AUTOMOUNT_ROOT_ENV,
    RUNNER_WSL_DISTRO_ENV, RUNNER_WSL_HOME_ENV, RUNNER_WSL_PWD_ENV,
};
use runner_core::Runtime;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
use crate::db;
use crate::db::DbPool;
use crate::error::{Error, Result};
use crate::events::EventChannel;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) fn usage_command(
    env: &WslSessionEnv,
    runtime: Runtime,
    program: &str,
    auth_check: bool,
) -> std::process::Command {
    let mut cmd = windows::wsl_command();
    let path = filter_wsl_linux_path(env.path(), &env.automount_root);
    let mut script = crate::runtime_status::models::wsl_model_exports(&mut cmd, &path, &env.env);
    script.push_str("unset AGY_CLI_CDE_AUTH_ACTION\n");
    if runtime == Runtime::Antigravity {
        script.push_str("export AGY_CLI_DISABLE_AUTO_UPDATE=true\n");
        if auth_check {
            script.push_str("export AGY_CLI_CDE_AUTH_ACTION=check\n");
        }
    }
    // The Windows process tree owns wsl.exe, not its Linux descendants.
    script.push_str(r#"exec /usr/bin/timeout -k 2 25 "$@""#);
    cmd.args([
        "-d",
        &env.distro,
        "-u",
        &env.user,
        "--cd",
        &env.linux_home,
        "--exec",
        "/bin/sh",
        "-c",
        &script,
        "runner-usage",
    ]);
    if runtime == Runtime::Antigravity {
        cmd.args(["/usr/bin/setsid", "--wait"]);
    }
    cmd.arg(program).stdin(std::process::Stdio::piped());
    cmd
}

/// Standard POSIX fallback `PATH` inside WSL2 when login-shell capture fails or
/// returns an empty `PATH`.
pub const DEFAULT_LINUX_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// TTL for warm in-memory `WslSessionEnv` reuse across pre-flight + spawn calls.
#[cfg(any(windows, test))]
const SESSION_ENV_CACHE_TTL: Duration = Duration::from_secs(30);

/// TTL for warm in-memory `WslStatusSnapshot` reuse across Settings/Launcher/Usage RPCs.
#[cfg(windows)]
const STATUS_SNAPSHOT_CACHE_TTL: Duration = Duration::from_secs(15);

/// Metadata carried on a live WSL2 PTY handle so graceful teardown signals
/// the Linux process group before Win32 Job termination and removes the staged
/// session directory only after `wsl.exe` exits (#988).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslStopMeta {
    pub target: ExecutionTarget,
    pub pgid_unc_path: PathBuf,
    pub session_dir_unc: PathBuf,
}

/// Resolves whether a new launch for `runtime` should run natively or in WSL2,
/// validating explicit `--target` overrides against OS and v1 runtime support.
pub fn effective_execution_preference(
    runtime: Runtime,
    override_target: Option<TargetOverride>,
    saved_preference: ExecutionPreference,
    is_windows: bool,
) -> Result<ExecutionPreference> {
    if !is_windows {
        return match override_target {
            Some(_) => Err(Error::msg("--target is only supported on Windows.")),
            None => Ok(ExecutionPreference::Native),
        };
    }
    if runtime.is_shell() {
        return match override_target {
            Some(TargetOverride::Wsl2) => {
                Err(Error::msg("Terminal shells run natively on Windows."))
            }
            _ => Ok(ExecutionPreference::Native),
        };
    }
    if !wsl_v1_supported(runtime) {
        return match override_target {
            Some(TargetOverride::Wsl2) => Err(Error::msg(format!(
                "{runtime} does not support WSL2 execution yet."
            ))),
            _ => Ok(ExecutionPreference::Native),
        };
    }
    Ok(match override_target {
        Some(TargetOverride::Native) => ExecutionPreference::Native,
        Some(TargetOverride::Wsl2) => ExecutionPreference::Wsl2,
        None => saved_preference,
    })
}

/// Bit `0x1` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss\<GUID>\Flags`.
pub const WSL_DISTRIBUTION_FLAGS_ENABLE_INTEROP: u32 = 0x1;
/// Bit `0x8` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss\<GUID>\Flags`
/// (`LXSS_DISTRO_FLAGS_VM_MODE`): set for WSL2 distributions, clear for WSL1.
/// Note that modern Windows sets `Version = 2` (WslFs) on BOTH WSL1 and WSL2.
pub const WSL_DISTRIBUTION_FLAGS_VM_MODE: u32 = 0x8;

/// Metadata read in-process from `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`.
/// Note: `DefaultUid` is intentionally NOT used to pick the Linux user because
/// `/etc/wsl.conf` `[user] default=<name>` overrides it while `DefaultUid` often
/// remains `0` (`root`). Effective user is resolved via `wsl.exe -d <distro> -- id -un`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LxssDistroInfo {
    pub guid: String,
    pub name: String,
    pub version: u32,
    pub flags: u32,
}

impl LxssDistroInfo {
    pub fn is_wsl2(&self) -> bool {
        self.version == 2 && (self.flags & WSL_DISTRIBUTION_FLAGS_VM_MODE) != 0
    }

    pub fn interop_flag_enabled(&self) -> bool {
        (self.flags & WSL_DISTRIBUTION_FLAGS_ENABLE_INTEROP) != 0
    }
}

/// Persisted LKG discovery snapshot per WSL2 distribution (`_app_state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslLkgSnapshot {
    pub distro: String,
    pub user: Option<String>,
    pub linux_home: Option<String>,
    pub shell: Option<String>,
    #[serde(default = "default_automount")]
    pub automount_root: String,
    pub captured_at: String,
    #[serde(default)]
    pub runtimes: Vec<WslRuntimeProbe>,
}

fn default_automount() -> String {
    DEFAULT_AUTOMOUNT_ROOT.to_owned()
}

/// Resolved live environment inside a ready WSL2 distribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslSessionEnv {
    pub distro: String,
    pub user: String,
    pub linux_home: String,
    pub shell: String,
    pub automount_root: String,
    pub env: BTreeMap<String, String>,
}

impl WslSessionEnv {
    pub fn path(&self) -> &str {
        self.env
            .get("PATH")
            .map(String::as_str)
            .filter(|p| !p.trim().is_empty())
            .unwrap_or(DEFAULT_LINUX_PATH)
    }
}

/// Removes Windows DrvFS automount entries (`<automount_root>/<drive>/…`) from a
/// WSL `PATH` string so CLI discovery never mistakes host Windows npm shims
/// appended via `appendWindowsPath=true` for Linux CLIs (#988).
pub fn filter_wsl_linux_path(raw_path: &str, automount_root: &str) -> String {
    let filtered: Vec<&str> = raw_path
        .split(':')
        .map(str::trim)
        .filter(|entry| {
            !entry.is_empty() && linux_automount_to_windows(entry, automount_root).is_none()
        })
        .collect();
    if filtered.is_empty() {
        DEFAULT_LINUX_PATH.to_owned()
    } else {
        filtered.join(":")
    }
}

/// Extra Linux agent & toolchain env keys captured alongside `shell_path::CAPTURED_VARS`.
const EXTRA_WSL_EXACT_ENV_KEYS: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TERM",
    "COLORTERM",
    "SSH_AUTH_SOCK",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "XDG_CONFIG_HOME",
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "PI_CODING_AGENT_DIR",
    "PI_CODING_AGENT_SESSION_DIR",
    "NVM_DIR",
    "FNM_DIR",
    "PNPM_HOME",
    "VOLTA_HOME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "GOROOT",
];

const EXTRA_WSL_ENV_PREFIXES: &[&str] = &["LC_", "ANTHROPIC_", "OPENAI_", "GEMINI_", "GOOGLE_"];

/// Returns true if `key` from WSL login-shell `printenv` should be captured into
/// `bootstrap.sh` (covers all of `shell_path::CAPTURED_VARS` plus common Linux
/// agent, proxy, TLS, locale, and provider variables).
pub fn should_capture_wsl_env_key(key: &str) -> bool {
    crate::shell_path::CAPTURED_VARS.contains(&key)
        || EXTRA_WSL_EXACT_ENV_KEYS.contains(&key)
        || EXTRA_WSL_ENV_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

/// Decodes raw bytes from `wsl.exe --list --running --quiet` (handling both
/// UTF-8 with `WSL_UTF8=1` and legacy inbox UTF-16LE output with or without BOM)
/// into clean distro names.
pub fn parse_running_distros_bytes(bytes: &[u8]) -> Vec<String> {
    let decoded = if bytes.starts_with(&[0xFF, 0xFE])
        || (bytes.len() >= 2 && bytes.len().is_multiple_of(2) && bytes.contains(&0))
    {
        let payload = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
        let units: Vec<u16> = payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    parse_running_distros_output(&decoded)
}

/// Parses `WSL_UTF8=1 wsl.exe --list --running --quiet` stdout into clean distro
/// names (handling UTF-8 BOM, `\r\n`, stray NULs, and non-ASCII names).
pub fn parse_running_distros_output(stdout: &str) -> Vec<String> {
    stdout
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| line.replace('\0', "").trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Parses one `getent passwd <user>` line into `(user, home, shell)`.
pub fn parse_passwd_entry(line: &str) -> Option<(String, String, String)> {
    let trimmed = line.trim();
    let fields: Vec<&str> = trimmed.split(':').collect();
    if fields.len() < 7 {
        return None;
    }
    let user = fields[0].trim();
    let home = fields[5].trim();
    let shell = fields[6].trim();
    if user.is_empty() || home.is_empty() {
        return None;
    }
    let shell = if shell.is_empty() { "/bin/sh" } else { shell };
    Some((user.to_owned(), home.to_owned(), shell.to_owned()))
}

/// Extracts `KEY=VALUE` entries between `start` and `end` sentinels from a
/// login-shell `printenv` capture, filtering to [`should_capture_wsl_env_key`].
pub fn parse_sentinel_env_output(
    stdout: &str,
    start_sentinel: &str,
    end_sentinel: &str,
) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    let mut inside = false;
    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line == start_sentinel {
            inside = true;
            continue;
        }
        if line == end_sentinel {
            break;
        }
        if !inside {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if should_capture_wsl_env_key(key) {
                vars.insert(key.to_owned(), value.to_owned());
            }
        }
    }
    vars
}

/// Parses the PGID field (5th space-separated field, 3rd after closing `)` of
/// comm) from Linux `/proc/<pid>/stat`, safely handling process names containing
/// spaces or parentheses.
pub fn parse_proc_stat_pgid(stat: &str) -> Option<u32> {
    let (_, rest) = stat.rsplit_once(") ")?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    let pgid: u32 = fields.next()?.parse().ok()?;
    (pgid > 1).then_some(pgid)
}

/// Returns the Runner cache directory suffix (`runner-dev` vs `runner`) matching
/// `app_data_dir`, so debug and installed Runner builds never collide inside WSL.
pub fn wsl_cache_app_dir_name(app_data_dir: &Path) -> &'static str {
    let name = app_data_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if name.ends_with("-dev") || cfg!(debug_assertions) && name.contains("runner-dev") {
        "runner-dev"
    } else {
        "runner"
    }
}

pub fn session_dir_linux(linux_home: &str, app_data_dir: &Path, session_id: &str) -> String {
    let home = linux_home.trim_end_matches('/');
    let app = wsl_cache_app_dir_name(app_data_dir);
    format!("{home}/.cache/{app}/sessions/{session_id}")
}

pub fn session_dir_unc(
    distro: &str,
    linux_home: &str,
    app_data_dir: &Path,
    session_id: &str,
) -> PathBuf {
    PathBuf::from(linux_to_wsl_unc(
        distro,
        &session_dir_linux(linux_home, app_data_dir, session_id),
    ))
}

/// Per-launch incarnation staging directory (`sessions/<session_id>/<generation>`).
/// Isolating each launch prevents `reader_thread`'s async `remove_dir_all` during
/// `session_restart` from racing with the new incarnation's staged files and
/// prevents stale `pgid` files from an earlier crash from ever being read (#988).
pub fn session_incarnation_dir_linux(
    linux_home: &str,
    app_data_dir: &Path,
    session_id: &str,
    generation: &str,
) -> String {
    format!(
        "{}/{generation}",
        session_dir_linux(linux_home, app_data_dir, session_id)
    )
}

pub fn session_incarnation_dir_unc(
    distro: &str,
    linux_home: &str,
    app_data_dir: &Path,
    session_id: &str,
    generation: &str,
) -> PathBuf {
    PathBuf::from(linux_to_wsl_unc(
        distro,
        &session_incarnation_dir_linux(linux_home, app_data_dir, session_id, generation),
    ))
}

pub fn diff_tmp_dir_linux(linux_home: &str, app_data_dir: &Path) -> String {
    let home = linux_home.trim_end_matches('/');
    let app = wsl_cache_app_dir_name(app_data_dir);
    format!("{home}/.cache/{app}/diff-tmp")
}

pub fn diff_tmp_dir_unc(distro: &str, linux_home: &str, app_data_dir: &Path) -> PathBuf {
    PathBuf::from(linux_to_wsl_unc(
        distro,
        &diff_tmp_dir_linux(linux_home, app_data_dir),
    ))
}

fn render_posix_wslenv_merge(forwarded_keys: &[&str]) -> String {
    let wslenv_tail = build_wslenv(None, forwarded_keys);
    let key_pattern = forwarded_keys.join("|");
    // Strip any pre-existing forwarded keys (including `/u` or `/p` variants)
    // from `WSLENV` before appending the canonical plain forwarded keys, matching
    // `runner_core::wsl_paths::build_wslenv` semantics.
    format!(
        "_runner_wslenv=\"\"\n\
if [ -n \"${{WSLENV:-}}\" ]; then\n\
  _runner_old_ifs=\"$IFS\"\n\
  IFS=':'\n\
  for _runner_tok in $WSLENV; do\n\
    [ -z \"$_runner_tok\" ] && continue\n\
    _runner_key=\"${{_runner_tok%%/*}}\"\n\
    case \"$_runner_key\" in\n\
      {key_pattern}) ;;\n\
      *)\n\
        if [ -z \"$_runner_wslenv\" ]; then\n\
          _runner_wslenv=\"$_runner_tok\"\n\
        else\n\
          _runner_wslenv=\"$_runner_wslenv:$_runner_tok\"\n\
        fi\n\
        ;;\n\
    esac\n\
  done\n\
  IFS=\"$_runner_old_ifs\"\n\
fi\n\
if [ -z \"$_runner_wslenv\" ]; then\n\
  export WSLENV={wslenv_tail_q}\n\
else\n\
  export WSLENV=\"$_runner_wslenv:{wslenv_tail}\"\n\
fi\n",
        key_pattern = key_pattern,
        wslenv_tail = wslenv_tail,
        wslenv_tail_q = posix_shell_quote(&wslenv_tail),
    )
}

/// Bootstrap scripts may contain provider credentials. Restrict the directory
/// as the pinned Linux user before the first private file is written via UNC.
pub(crate) fn ensure_private_staging_dir(distro: &str, user: &str, dir: &str) -> Result<()> {
    #[cfg(not(windows))]
    {
        let _ = (distro, user, dir);
        Err(Error::wsl("WSL2 staging requires a Windows host."))
    }
    #[cfg(windows)]
    {
        windows::ensure_private_staging_dir(distro, user, dir)
    }
}

/// Renders the per-session Linux `bin/runner` wrapper delegating to the exact
/// pinned Windows `runner.exe` sidecar (zero CLI flag parsing in shell).
pub fn render_runner_shim(
    sidecar_linux_path: &str,
    distro: &str,
    automount_root: &str,
    linux_home: &str,
    session_dir: &str,
    forwarded_keys: &[&str],
    baked_env: &BTreeMap<String, String>,
) -> String {
    let wslenv_merge = render_posix_wslenv_merge(forwarded_keys);
    let interop_env = format!("{session_dir}/wsl-interop.env");
    let mut baked = String::new();
    if baked_env.contains_key("RUNNER_MISSION_ID") && !baked_env.contains_key("RUNNER_CREW_ID") {
        baked.push_str("unset RUNNER_CREW_ID\n");
    }
    for (key, value) in baked_env {
        if is_valid_posix_var(key) && key != runner_core::protocol::mission::SESSION_CLI_ENV {
            baked.push_str(&format!("export {key}={}\n", posix_shell_quote(value)));
        }
    }
    format!(
        "#!/bin/sh\n\
set -eu\n\
if [ -z \"${{WSL_INTEROP:-}}\" ] && [ -r {interop_env} ]; then\n\
  . {interop_env}\n\
fi\n\
{baked}\
export {distro_env}={distro}\n\
export {pwd_env}=\"${{PWD:-$(pwd 2>/dev/null || printf '/')}}\"\n\
export {automount_env}={automount}\n\
export {home_env}={home}\n\
unset {session_cli_env}\n\
{wslenv_merge}\
exec {sidecar} \"$@\"\n",
        interop_env = posix_shell_quote(&interop_env),
        baked = baked,
        distro_env = RUNNER_WSL_DISTRO_ENV,
        distro = posix_shell_quote(distro),
        pwd_env = RUNNER_WSL_PWD_ENV,
        automount_env = RUNNER_WSL_AUTOMOUNT_ROOT_ENV,
        automount = posix_shell_quote(automount_root),
        home_env = RUNNER_WSL_HOME_ENV,
        home = posix_shell_quote(linux_home),
        session_cli_env = runner_core::protocol::mission::SESSION_CLI_ENV,
        wslenv_merge = wslenv_merge,
        sidecar = posix_shell_quote(sidecar_linux_path),
    )
}

/// Inputs used to render `<linux_session_dir>/bootstrap.sh`.
#[derive(Debug, Clone)]
pub struct BootstrapSpec {
    pub session_dir: String,
    pub distro: String,
    pub automount_root: String,
    pub linux_home: String,
    pub captured_env: BTreeMap<String, String>,
    pub extra_env: BTreeMap<String, String>,
    pub private_files: Vec<String>,
    pub program: String,
    pub args: Vec<String>,
}

/// Renders `<linux_session_dir>/bootstrap.sh` with LF line endings:
/// 1. Fixes permissions over 9P (`chmod 700` session dir, `+x` `bin/runner`, `600` staged files)
/// 2. Records dynamic `WSL_INTEROP` and `WSL_DISTRO_NAME` into `wsl-interop.env` (`0600`)
/// 3. Exports captured login-shell env (`CAPTURED_VARS` + Linux agent vars), prepended
///    `<session_dir>/bin` on `PATH`, session/role env overrides, and `WSLENV`
/// 4. Captures PGID using POSIX `/bin/sh` builtins against `/proc/$$/stat` (no `ps` needed)
/// 5. Ends with embedded POSIX-single-quoted `exec '<program>' '<args>…'` so agent argv
///    never touches Win32 `CreateProcessW`.
pub fn render_bootstrap_script(spec: &BootstrapSpec) -> String {
    let mut out = String::from("#!/bin/sh\nset -eu\n");
    let session_dir_q = posix_shell_quote(&spec.session_dir);
    let bin_dir = format!("{}/bin", spec.session_dir);
    let runner_shim = format!("{bin_dir}/runner");
    let interop_file = format!("{}/wsl-interop.env", spec.session_dir);
    let pgid_file = format!("{}/pgid", spec.session_dir);
    let pgid_tmp = format!("{}/pgid.tmp", spec.session_dir);

    out.push_str(&format!("chmod 700 {session_dir_q} 2>/dev/null || true\n"));
    out.push_str(&format!(
        "if [ -f {} ]; then chmod 700 {} 2>/dev/null || true; fi\n",
        posix_shell_quote(&runner_shim),
        posix_shell_quote(&runner_shim)
    ));
    for file in &spec.private_files {
        let fq = posix_shell_quote(file);
        out.push_str(&format!(
            "if [ -f {fq} ]; then chmod 600 {fq} 2>/dev/null || true; fi\n"
        ));
    }

    // Persist live dynamic WSL_INTEROP / WSL_DISTRO_NAME for scrubbed MCP launchers (Codex).
    let interop_q = posix_shell_quote(&interop_file);
    out.push_str(&format!(
        "(\n\
  umask 077\n\
  : > {interop_q}\n\
  if [ -n \"${{WSL_INTEROP:-}}\" ]; then\n\
    printf 'export WSL_INTEROP=%s\\n' \"$(printf \"'%s'\" \"$(printf '%s' \"$WSL_INTEROP\" | sed \"s/'/'\\\\\\\\''/g\")\")\" >> {interop_q}\n\
  fi\n\
  if [ -n \"${{WSL_DISTRO_NAME:-}}\" ]; then\n\
    printf 'export WSL_DISTRO_NAME=%s\\n' \"$(printf \"'%s'\" \"$(printf '%s' \"$WSL_DISTRO_NAME\" | sed \"s/'/'\\\\\\\\''/g\")\")\" >> {interop_q}\n\
  fi\n\
)\n"
    ));

    // Merge captured env with session/role overrides, keeping PATH prepended with session bin/.
    let mut merged = spec.captured_env.clone();
    let mut base_path = merged
        .remove("PATH")
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_LINUX_PATH.to_owned());
    for (key, value) in &spec.extra_env {
        if key == "PATH" {
            if !value.is_empty() {
                base_path = format!("{value}:{base_path}");
            }
        } else if key != runner_core::protocol::mission::SESSION_CLI_ENV && is_valid_posix_var(key)
        {
            merged.insert(key.clone(), value.clone());
        }
    }
    let full_path = format!("{bin_dir}:{base_path}");
    merged.insert("PATH".to_owned(), full_path);
    merged.insert(RUNNER_WSL_DISTRO_ENV.to_owned(), spec.distro.clone());
    merged.insert(
        RUNNER_WSL_AUTOMOUNT_ROOT_ENV.to_owned(),
        spec.automount_root.clone(),
    );
    merged.insert(RUNNER_WSL_HOME_ENV.to_owned(), spec.linux_home.clone());

    for (key, value) in &merged {
        if key == "WSLENV" || !is_valid_posix_var(key) {
            continue;
        }
        out.push_str(&format!("export {key}={}\n", posix_shell_quote(value)));
    }
    out.push_str(&format!(
        "unset {}\n",
        runner_core::protocol::mission::SESSION_CLI_ENV
    ));
    out.push_str(&render_posix_wslenv_merge(wsl_forwarded_env_keys()));

    // Record foreground process group ID via POSIX builtins on /proc/$$/stat (zero procps dep).
    out.push_str(&format!(
        "if [ -r \"/proc/$$/stat\" ]; then\n\
  IFS= read -r _runner_stat < \"/proc/$$/stat\" || _runner_stat=\"\"\n\
  _runner_rest=\"${{_runner_stat##*) }}\"\n\
  # shellcheck disable=SC2086\n\
  set -- $_runner_rest\n\
  _runner_pgid=\"${{3:-$$}}\"\n\
else\n\
  _runner_pgid=\"$$\"\n\
fi\n\
printf '%s\\n' \"$_runner_pgid\" > {} && mv -f {} {}\n",
        posix_shell_quote(&pgid_tmp),
        posix_shell_quote(&pgid_tmp),
        posix_shell_quote(&pgid_file),
    ));

    // Embedded POSIX-quoted exec bypasses Win32 CreateProcessW argv limits & quoting quirks.
    out.push_str("exec ");
    out.push_str(&posix_shell_quote(&spec.program));
    for arg in &spec.args {
        out.push(' ');
        out.push_str(&posix_shell_quote(arg));
    }
    out.push('\n');
    out
}

/// Renders a staged POSIX bootstrap for headless WSL2 `codex exec fork` so it
/// inherits login-shell `PATH`, `CAPTURED_VARS`, `role.env` (`CODEX_HOME`, proxies),
/// `--cd <linux_cwd>`, and optional Linux PGID recording without crossing Win32 argv limits.
pub fn render_codex_fork_bootstrap(
    linux_cwd: &str,
    captured_env: &BTreeMap<String, String>,
    role_env: &BTreeMap<String, String>,
    codex_program: &str,
    fork_args: &[String],
    pgid_file: Option<&str>,
) -> String {
    let mut out = String::from("#!/bin/sh\nset -eu\n");
    let mut merged = captured_env.clone();
    if merged
        .get("PATH")
        .map(|p| p.trim().is_empty())
        .unwrap_or(true)
    {
        merged.insert("PATH".to_owned(), DEFAULT_LINUX_PATH.to_owned());
    }
    for (k, v) in role_env {
        if !is_valid_posix_var(k) {
            continue;
        }
        if k == "PATH" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                let existing = merged.get("PATH").map(String::as_str).unwrap_or("");
                let combined = if existing.is_empty() {
                    trimmed.to_owned()
                } else {
                    format!("{trimmed}:{existing}")
                };
                merged.insert("PATH".to_owned(), combined);
            }
        } else {
            merged.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in &merged {
        if is_valid_posix_var(k) {
            out.push_str(&format!("export {k}={}\n", posix_shell_quote(v)));
        }
    }
    out.push_str(&format!("cd {}\n", posix_shell_quote(linux_cwd)));
    if let Some(pgid_path) = pgid_file {
        let pgid_tmp = format!("{pgid_path}.tmp");
        out.push_str(&format!(
            "if [ -r \"/proc/$$/stat\" ]; then\n\
  IFS= read -r _runner_stat < \"/proc/$$/stat\" || _runner_stat=\"\"\n\
  _runner_rest=\"${{_runner_stat##*) }}\"\n\
  set -- $_runner_rest\n\
  _runner_pgid=\"${{3:-$$}}\"\n\
else\n\
  _runner_pgid=\"$$\"\n\
fi\n\
printf '%s\\n' \"$_runner_pgid\" > {} && mv -f {} {}\n",
            posix_shell_quote(&pgid_tmp),
            posix_shell_quote(&pgid_tmp),
            posix_shell_quote(pgid_path),
        ));
    }
    out.push_str("exec ");
    out.push_str(&posix_shell_quote(codex_program));
    for arg in fork_args {
        out.push(' ');
        out.push_str(&posix_shell_quote(arg));
    }
    out.push('\n');
    out
}

fn is_valid_posix_var(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Deduplicated per-distro cold-boot barrier so concurrent session launches or
/// launch-resumes targeting the same stopped distro share a single boot attempt
/// bounded by `WSL_BOOT_TIMEOUT` (`30 s`).
#[derive(Default)]
pub struct WslBootBarrier {
    in_flight: Mutex<HashMap<String, Arc<BootSlot>>>,
    #[cfg(test)]
    joined: Option<std::sync::Barrier>,
}

struct BootSlot {
    state: Mutex<BootState>,
    ready: Condvar,
}

enum BootState {
    Booting,
    Done(std::result::Result<(), String>),
}

impl WslBootBarrier {
    pub fn ensure_booted_with<F>(&self, distro: &str, timeout: Duration, boot_fn: F) -> Result<()>
    where
        F: FnOnce(Duration) -> Result<()>,
    {
        let key = distro.to_ascii_lowercase();
        let (slot, is_leader) = {
            let mut map = self
                .in_flight
                .lock()
                .map_err(|_| Error::wsl("WSL boot barrier lock poisoned"))?;
            if let Some(existing) = map.get(&key) {
                (Arc::clone(existing), false)
            } else {
                let slot = Arc::new(BootSlot {
                    state: Mutex::new(BootState::Booting),
                    ready: Condvar::new(),
                });
                map.insert(key.clone(), Arc::clone(&slot));
                (slot, true)
            }
        };

        #[cfg(test)]
        if let Some(joined) = &self.joined {
            joined.wait();
        }
        if is_leader {
            // Ensure a panic in `boot_fn` still wakes waiting threads and clears
            // `in_flight` so future boots for `distro` are never permanently wedged.
            struct LeaderGuard<'a> {
                barrier: &'a WslBootBarrier,
                key: String,
                slot: Arc<BootSlot>,
                completed: bool,
            }
            impl Drop for LeaderGuard<'_> {
                fn drop(&mut self) {
                    if !self.completed {
                        let mut state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
                        *state = BootState::Done(Err("WSL2 boot attempt aborted".to_owned()));
                        self.slot.ready.notify_all();
                        drop(state);
                        if let Ok(mut map) = self.barrier.in_flight.lock() {
                            map.remove(&self.key);
                        }
                    }
                }
            }
            let mut guard = LeaderGuard {
                barrier: self,
                key: key.clone(),
                slot: Arc::clone(&slot),
                completed: false,
            };
            let result = boot_fn(timeout);
            let stored = result.as_ref().map(|_| ()).map_err(ToString::to_string);
            {
                let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
                *state = BootState::Done(stored);
                slot.ready.notify_all();
            }
            if let Ok(mut map) = self.in_flight.lock() {
                map.remove(&key);
            }
            guard.completed = true;
            result
        } else {
            let deadline = Instant::now() + timeout;
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match &*state {
                    BootState::Done(Ok(())) => return Ok(()),
                    BootState::Done(Err(msg)) => return Err(Error::wsl(msg.clone())),
                    BootState::Booting => {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return Err(Error::wsl(format!(
                                "Timed out waiting for WSL2 distribution `{distro}` to boot ({} s limit).",
                                timeout.as_secs()
                            )));
                        }
                        let (guard, wait_res) = slot
                            .ready
                            .wait_timeout(state, remaining)
                            .unwrap_or_else(|e| e.into_inner());
                        state = guard;
                        if wait_res.timed_out() && matches!(&*state, BootState::Booting) {
                            return Err(Error::wsl(format!(
                                "Timed out waiting for WSL2 distribution `{distro}` to boot ({} s limit).",
                                timeout.as_secs()
                            )));
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct CachedSessionEnv {
    env: WslSessionEnv,
    #[cfg(any(windows, test))]
    captured_at: Instant,
}

#[cfg(windows)]
#[derive(Default)]
struct WslStatusCache {
    snapshot: Option<(WslStatusSnapshot, Instant)>,
    refreshing: bool,
}

type SessionEnvCache = HashMap<(String, Option<String>), CachedSessionEnv>;

#[cfg(any(windows, test))]
fn warm_session_env(
    cache: &SessionEnvCache,
    distro: &str,
    pinned_user: Option<&str>,
) -> Option<WslSessionEnv> {
    let distro = distro.to_ascii_lowercase();
    let default = cache.get(&(distro.clone(), None));
    let pinned = pinned_user.and_then(|user| cache.get(&(distro, Some(user.to_owned()))));
    // A freshly resolved default user can immediately become a pinned launch.
    // Never infer the current default user from a resumed session.
    default
        .into_iter()
        .chain(pinned)
        .filter(|entry| {
            pinned_user.is_none_or(|user| user == entry.env.user)
                && entry.captured_at.elapsed() < SESSION_ENV_CACHE_TTL
        })
        .max_by_key(|entry| entry.captured_at)
        .map(|entry| entry.env.clone())
}

/// Shared daemon-wide WSL2 service held on [`crate::AppCore`].
#[derive(Default)]
pub struct WslService {
    #[cfg(any(test, feature = "test-support"))]
    skip_host_discovery: bool,
    boot_barrier: Arc<WslBootBarrier>,
    session_envs: Arc<Mutex<SessionEnvCache>>,
    #[cfg(windows)]
    status_cache: Arc<Mutex<WslStatusCache>>,
    #[cfg(test)]
    test_running: Mutex<Option<std::collections::HashSet<String>>>,
}

impl WslService {
    pub fn new() -> Self {
        Self::default()
    }

    /// GPUI fixtures supply their own runtime statuses. Host discovery would
    /// wake the deterministic scheduler from an external WSL refresh thread.
    #[cfg(any(test, feature = "test-support"))]
    pub fn without_host_discovery() -> Self {
        Self {
            skip_host_discovery: true,
            ..Self::default()
        }
    }

    #[cfg(windows)]
    pub(crate) fn usage_env(&self, distro: &str) -> Option<WslSessionEnv> {
        if !self.is_distro_running(distro) {
            return None;
        }
        if let Some(env) = self
            .session_envs
            .lock()
            .ok()
            .and_then(|cache| warm_session_env(&cache, distro, None))
        {
            return Some(env);
        }
        // Unlike launch preflight, never request a cold boot for a quota poll.
        windows::probe_session_env(distro, None, Instant::now() + Duration::from_secs(10)).ok()
    }

    pub fn boot_barrier(&self) -> &WslBootBarrier {
        &self.boot_barrier
    }

    /// Non-waking static running check usable from `PtyRuntime` without an `AppCore`.
    pub fn is_distro_running_static(distro: &str) -> bool {
        #[cfg(windows)]
        {
            windows::is_distro_running(distro)
        }
        #[cfg(not(windows))]
        {
            let _ = distro;
            false
        }
    }

    /// Reads default WSL distribution metadata from `HKCU\…\Lxss` without
    /// spawning any subprocess or waking a stopped distro.
    pub fn default_lxss(&self) -> Option<LxssDistroInfo> {
        #[cfg(windows)]
        {
            windows::read_default_lxss()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Looks up a named WSL distribution in `HKCU\…\Lxss` without waking it.
    pub fn find_lxss_by_name(&self, distro: &str) -> Option<LxssDistroInfo> {
        #[cfg(windows)]
        {
            windows::find_lxss_by_name(distro)
        }
        #[cfg(not(windows))]
        {
            let _ = distro;
            None
        }
    }

    /// Non-waking check via `WSL_UTF8=1 wsl.exe --list --running --quiet`.
    pub fn is_distro_running(&self, distro: &str) -> bool {
        #[cfg(test)]
        if let Some(running) = self.test_running.lock().ok().and_then(|g| g.clone()) {
            return running.iter().any(|name| name.eq_ignore_ascii_case(distro));
        }
        Self::is_distro_running_static(distro)
    }

    #[cfg(test)]
    pub(crate) fn set_test_running_distros(&self, distros: Option<&[&str]>) {
        if let Ok(mut guard) = self.test_running.lock() {
            *guard = distros.map(|list| list.iter().map(|s| (*s).to_owned()).collect());
        }
    }

    // Login snapshots can include provider keys and authenticated proxy URLs.
    // Only use the live cache for the user who owns the discovery snapshot.
    pub(crate) fn cached_login_env(
        &self,
        distro: &str,
        user: &str,
    ) -> Option<BTreeMap<String, String>> {
        let cache = self.session_envs.lock().ok()?;
        let entry = cache.get(&(distro.to_ascii_lowercase(), None))?;
        (entry.env.user == user).then(|| entry.env.env.clone())
    }

    /// Zero-subprocess lookup of cached Linux `$HOME` for `distro` (default user).
    pub fn cached_linux_home_if_warm(&self, distro: &str) -> Option<String> {
        let key = (distro.to_ascii_lowercase(), None);
        self.session_envs
            .lock()
            .ok()
            .and_then(|map| map.get(&key).map(|entry| entry.env.linux_home.clone()))
    }

    /// Returns cached Linux `$HOME` for `distro` without waking a stopped distro.
    pub fn cached_linux_home(&self, distro: &str) -> Option<String> {
        if let Some(home) = self.cached_linux_home_if_warm(distro) {
            return Some(home);
        }
        #[cfg(windows)]
        if self.is_distro_running(distro) {
            if let Ok(env) =
                windows::probe_session_env(distro, None, Instant::now() + WSL_BOOT_TIMEOUT)
            {
                let home = env.linux_home.clone();
                if let Ok(mut map) = self.session_envs.lock() {
                    map.insert(
                        (distro.to_ascii_lowercase(), None),
                        CachedSessionEnv {
                            env,
                            captured_at: Instant::now(),
                        },
                    );
                }
                return Some(home);
            }
        }
        None
    }

    /// Returns cached automount root for `distro` (default `"/mnt"`).
    pub fn cached_automount_root(&self, distro: &str) -> String {
        let distro_lower = distro.to_ascii_lowercase();
        self.session_envs
            .lock()
            .ok()
            .and_then(|map| {
                map.get(&(distro_lower.clone(), None))
                    .or_else(|| {
                        map.iter()
                            .find(|((d, _), _)| d == &distro_lower)
                            .map(|(_, v)| v)
                    })
                    .map(|entry| entry.env.automount_root.clone())
            })
            .unwrap_or_else(|| DEFAULT_AUTOMOUNT_ROOT.to_owned())
    }

    #[cfg(any(windows, test))]
    fn forget_distro_env(&self, distro: &str) {
        if let Ok(mut cache) = self.session_envs.lock() {
            cache.retain(|(name, _), _| !name.eq_ignore_ascii_case(distro));
        }
    }

    /// Invalidates cached WSL2 status/session-env snapshots (e.g. on manual Refresh).
    pub fn invalidate_status_cache(&self) {
        #[cfg(windows)]
        if let Ok(mut cache) = self.status_cache.lock() {
            cache.snapshot = None;
        }
        if let Ok(mut envs) = self.session_envs.lock() {
            envs.clear();
        }
    }

    /// True while a background WSL2 status probe is in flight on Windows.
    pub fn is_status_refreshing(&self) -> bool {
        #[cfg(windows)]
        {
            self.status_cache
                .lock()
                .ok()
                .is_some_and(|cache| cache.refreshing)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Returns the WSL2 status snapshot for **Settings → Agents** on Windows
    /// (`None` on macOS/Linux). When `wake == false`, never boots a stopped distro
    /// and never runs synchronous multi-subprocess probes on hot RPC paths.
    pub fn status_snapshot(&self, pool: &DbPool, wake: bool) -> Option<WslStatusSnapshot> {
        self.status_snapshot_with_events(pool, wake, None)
    }

    /// Like [`Self::status_snapshot`], emitting `"runtime/changed"` when an
    /// asynchronous background refresh finishes updating the cached snapshot.
    pub fn status_snapshot_with_events(
        &self,
        pool: &DbPool,
        wake: bool,
        events: Option<&EventChannel>,
    ) -> Option<WslStatusSnapshot> {
        #[cfg(any(test, feature = "test-support"))]
        if self.skip_host_discovery {
            return None;
        }
        #[cfg(not(windows))]
        {
            let _ = (pool, wake, events);
            None
        }
        #[cfg(windows)]
        {
            Some(self.windows_status_snapshot(pool, wake, events))
        }
    }

    /// Resolves the default WSL2 distribution, validates WSL2 + interop, boots if
    /// stopped within [`WSL_BOOT_TIMEOUT`], resolves the effective default Linux
    /// user via `id -un`, and returns the pinned `(ExecutionTarget, WslSessionEnv)`.
    pub fn resolve_default_target(
        &self,
        pool: Option<&DbPool>,
    ) -> Result<(ExecutionTarget, WslSessionEnv)> {
        let Some(lxss) = self.default_lxss() else {
            return Err(Error::wsl(
                "WSL2 is not available: no default WSL distribution was found. Install WSL2 (wsl --install) and try again.",
            ));
        };
        if !lxss.is_wsl2() {
            return Err(Error::wsl(format!(
                "Default WSL distribution `{}` uses WSL1. Upgrade with: wsl --set-version {} 2",
                lxss.name, lxss.name
            )));
        }
        if !lxss.interop_flag_enabled() {
            return Err(Error::wsl(format!(
                "Windows interop is disabled for `{}`. Enable [interop] enabled=true in /etc/wsl.conf and restart WSL.",
                lxss.name
            )));
        }
        let env = self.ensure_distro_ready(&lxss.name, None, pool)?;
        let target = ExecutionTarget::Wsl2 {
            distro: env.distro.clone(),
            user: env.user.clone(),
        };
        Ok((target, env))
    }

    /// Validates `distro`, boots it via the deduplicated [`WslBootBarrier`] if
    /// stopped, captures the effective user, `$HOME`, login-shell `CAPTURED_VARS`,
    /// and automount root, and reuses a warm short-TTL cached `WslSessionEnv`
    /// when `distro` is already running.
    pub fn ensure_distro_ready(
        &self,
        distro: &str,
        pinned_user: Option<&str>,
        pool: Option<&DbPool>,
    ) -> Result<WslSessionEnv> {
        self.ensure_distro_ready_impl(distro, pinned_user, pool, false)
    }

    fn ensure_distro_ready_impl(
        &self,
        distro: &str,
        pinned_user: Option<&str>,
        pool: Option<&DbPool>,
        force_probe: bool,
    ) -> Result<WslSessionEnv> {
        #[cfg(not(windows))]
        {
            let _ = (distro, pinned_user, pool, force_probe);
            Err(Error::wsl(
                "WSL2 execution is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            let Some(lxss) = self.find_lxss_by_name(distro) else {
                return Err(Error::wsl(format!(
                    "WSL2 distribution `{distro}` was not found. It may have been unregistered or renamed."
                )));
            };
            if !lxss.is_wsl2() {
                return Err(Error::wsl(format!(
                    "WSL distribution `{distro}` uses WSL1. Upgrade with: wsl --set-version {distro} 2"
                )));
            }
            if !lxss.interop_flag_enabled() {
                return Err(Error::wsl(format!(
                    "Windows interop is disabled for `{distro}`. Enable [interop] enabled=true in /etc/wsl.conf and restart WSL."
                )));
            }
            let canonical = lxss.name.as_str();
            let cache_key = (
                canonical.to_ascii_lowercase(),
                pinned_user.map(str::to_owned),
            );
            let deadline = Instant::now() + WSL_BOOT_TIMEOUT;
            let running = windows::is_distro_running(canonical);
            if running && !force_probe {
                if let Some(warm) = self
                    .session_envs
                    .lock()
                    .ok()
                    .and_then(|map| warm_session_env(&map, canonical, pinned_user))
                {
                    return Ok(warm);
                }
            }
            if !running {
                self.forget_distro_env(canonical);
                self.boot_barrier.ensure_booted_with(
                    canonical,
                    deadline.saturating_duration_since(Instant::now()),
                    |budget| windows::boot_distro(canonical, budget),
                )?;
            }
            let session_env = windows::probe_session_env(canonical, pinned_user, deadline)?;
            if let Ok(mut cache) = self.session_envs.lock() {
                cache.insert(
                    cache_key,
                    CachedSessionEnv {
                        env: session_env.clone(),
                        captured_at: Instant::now(),
                    },
                );
            }
            // Only update the default-user LKG snapshot when no non-default
            // `pinned_user` was requested, so resuming a custom-user session
            // never pollutes the default user's cached home/env.
            if pinned_user.is_none() {
                if let Some(pool) = pool {
                    let _ = db::set_wsl_discovery_lkg(
                        pool,
                        canonical,
                        WslLkgSnapshot {
                            distro: canonical.to_owned(),
                            user: Some(session_env.user.clone()),
                            linux_home: Some(session_env.linux_home.clone()),
                            shell: Some(session_env.shell.clone()),
                            automount_root: session_env.automount_root.clone(),
                            captured_at: chrono::Utc::now().to_rfc3339(),
                            runtimes: Vec::new(),
                        },
                    );
                }
            }
            Ok(session_env)
        }
    }

    /// Verifies that the bundled Windows `runner.exe` sidecar executes cleanly
    /// inside `distro` (catches `/etc/wsl.conf` `[interop] enabled=false`).
    pub fn verify_interop(
        &self,
        distro: &str,
        user: &str,
        sidecar_windows: &Path,
    ) -> Result<String> {
        #[cfg(not(windows))]
        {
            let _ = (distro, user, sidecar_windows);
            Err(Error::wsl(
                "WSL2 interop verification is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            windows::verify_interop(distro, user, sidecar_windows)
        }
    }

    /// Resolves `runtime`'s default CLI command on `session_env`'s Linux-only
    /// `PATH` and probes its version.
    pub fn resolve_runtime_in_wsl(
        &self,
        session_env: &WslSessionEnv,
        runtime: Runtime,
    ) -> Result<WslRuntimeProbe> {
        #[cfg(not(windows))]
        {
            let _ = (session_env, runtime);
            Err(Error::wsl(
                "WSL2 runtime resolution is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            windows::probe_runtime(
                session_env,
                runtime,
                Instant::now() + Duration::from_secs(12),
            )
        }
    }

    /// Resolves an explicit command (absolute Linux path or bare command name)
    /// inside `session_env`'s distro and probes its `--version`.
    pub fn resolve_command_in_wsl(
        &self,
        session_env: &WslSessionEnv,
        runtime: Runtime,
        command: &str,
    ) -> Result<WslRuntimeProbe> {
        #[cfg(not(windows))]
        {
            let _ = (session_env, runtime, command);
            Err(Error::wsl(
                "WSL2 command resolution is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            windows::probe_command_in_wsl(
                session_env,
                runtime,
                command,
                false,
                Instant::now() + Duration::from_secs(12),
            )
        }
    }

    /// Executes a bounded headless command inside a running WSL2 distribution
    /// (used for dynamic model discovery inside WSL2 without waking stopped distros).
    pub fn run_wsl_command(
        &self,
        session_env: &WslSessionEnv,
        program: &str,
        args: &[&str],
        timeout: Duration,
    ) -> Result<std::process::Output> {
        #[cfg(not(windows))]
        {
            let _ = (session_env, program, args, timeout);
            Err(Error::wsl(
                "WSL2 command execution is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            windows::run_wsl_command_output(session_env, program, args, timeout)
        }
    }

    /// Converts a Windows path into a Linux path inside `distro` via `wslpath -u`,
    /// falling back to the pure `host_to_linux_path` translator using the cached
    /// automount prefix.
    pub fn host_to_linux(&self, distro: &str, host_path: &str) -> Result<String> {
        let automount = self.cached_automount_root(distro);
        #[cfg(windows)]
        {
            if let Some(unc) = runner_core::wsl_paths::parse_wsl_unc(host_path) {
                if !unc.distro.eq_ignore_ascii_case(distro) {
                    return Err(Error::wsl(format!(
                        "Project folder `{host_path}` belongs to WSL distribution `{}`, not `{distro}`.",
                        unc.distro
                    )));
                }
                return Ok(unc.linux_path);
            }
            if let Ok(path) = windows::wslpath_to_linux(distro, host_path) {
                return Ok(path);
            }
        }
        runner_core::wsl_paths::host_to_linux_path(distro, host_path, &automount)
            .map_err(Error::wsl)
    }

    /// Resolves the concrete execution target for a new session launch using an
    /// optional explicit CLI `--target` override or the runtime's saved
    /// **Settings → Agents** preference. Boots the default WSL2 distro if needed.
    pub fn resolve_launch_target(
        &self,
        pool: &DbPool,
        runtime: Runtime,
        override_target: Option<TargetOverride>,
    ) -> Result<(ExecutionTarget, Option<WslSessionEnv>)> {
        let saved = if cfg!(windows) && override_target.is_none() && wsl_v1_supported(runtime) {
            crate::db::runtime_execution_preferences(pool)?
                .get(runtime.key())
                .copied()
                .unwrap_or_default()
        } else {
            ExecutionPreference::Native
        };
        let pref = effective_execution_preference(runtime, override_target, saved, cfg!(windows))?;
        match pref {
            ExecutionPreference::Native => Ok((ExecutionTarget::Native, None)),
            ExecutionPreference::Wsl2 => {
                let (target, env) = self.resolve_default_target(Some(pool))?;
                Ok((target, Some(env)))
            }
        }
    }

    /// Pre-flight WSL2 cold boot for a host `cwd` (`\\wsl.localhost\<distro>\...`).
    /// Must run before `PathLookupGate` worktree/project helpers so a stopped
    /// distro is never mistaken for an unreachable share under the 4 s deadline.
    pub fn preflight_for_cwd(&self, pool: &DbPool, cwd: Option<&str>) -> Result<()> {
        #[cfg(not(windows))]
        {
            let _ = (pool, cwd);
            Ok(())
        }
        #[cfg(windows)]
        {
            let Some(cwd) = cwd.map(str::trim).filter(|c| !c.is_empty()) else {
                return Ok(());
            };
            if let Some(unc) = parse_wsl_unc(cwd) {
                self.ensure_distro_ready(&unc.distro, None, Some(pool))?;
            }
            Ok(())
        }
    }

    /// Pre-flight WSL2 cold boot for an already-pinned [`ExecutionTarget`].
    pub fn preflight_for_target(
        &self,
        pool: &DbPool,
        target: &ExecutionTarget,
    ) -> Result<Option<WslSessionEnv>> {
        match target {
            ExecutionTarget::Native => Ok(None),
            ExecutionTarget::Wsl2 { distro, user } => {
                let env = self.ensure_distro_ready(distro, Some(user), Some(pool))?;
                Ok(Some(env))
            }
        }
    }

    /// Reconciles the managed `runner` / `runner-dev` agent skill into the
    /// distro's Linux skill roots when the global Runner skill is enabled on
    /// the host, respecting unmanaged (`Foreign`) folders.
    pub fn reconcile_agent_skill_in_wsl(
        distro: &str,
        linux_home: &str,
        app_data_dir: &Path,
        debug: bool,
    ) {
        let Some(host_home) = runner_core::app_paths::home_dir() else {
            return;
        };
        let enabled_on_host = crate::agent_skill::statuses(&host_home, app_data_dir, debug)
            .into_iter()
            .any(|s| {
                matches!(
                    s.state,
                    crate::agent_skill::SkillRootState::Current
                        | crate::agent_skill::SkillRootState::Stale
                )
            });
        if !enabled_on_host {
            return;
        }
        let wsl_home_unc = PathBuf::from(linux_to_wsl_unc(distro, linux_home));
        let content = crate::agent_skill::render_for_wsl(debug);
        for relative in crate::agent_skill::SKILL_ROOTS {
            let root = wsl_home_unc.join(relative);
            if let Err(error) = crate::agent_skill::install_root(&root, debug, &content) {
                log::warn!(
                    "failed to reconcile WSL2 runner skill in {}: {error}",
                    root.display()
                );
            }
        }
    }

    /// Gracefully signals the recorded Linux process group (`HUP` → 50 ms poll →
    /// `KILL`) in a single `wsl.exe` call before Win32 Job termination. Never
    /// boots a stopped distro.
    pub fn stop_session_pgid(
        &self,
        target: &ExecutionTarget,
        pgid_unc_path: &Path,
        grace: Duration,
    ) -> Result<()> {
        Self::stop_session_pgid_static(target, pgid_unc_path, grace)
    }

    /// Static variant callable from `PtyRuntime::stop` without an `AppCore`.
    pub fn stop_session_pgid_static(
        target: &ExecutionTarget,
        pgid_unc_path: &Path,
        grace: Duration,
    ) -> Result<()> {
        let ExecutionTarget::Wsl2 { distro, user } = target else {
            return Ok(());
        };
        #[cfg(not(windows))]
        {
            let _ = (distro, user, pgid_unc_path, grace);
            Ok(())
        }
        #[cfg(windows)]
        {
            if !windows::is_distro_running(distro) {
                return Ok(());
            }
            let Ok(raw) = std::fs::read_to_string(pgid_unc_path) else {
                return Ok(());
            };
            let Ok(pgid) = raw.trim().parse::<u32>() else {
                return Ok(());
            };
            if pgid <= 1 {
                return Ok(());
            }
            windows::signal_process_group(distro, user, pgid, grace)
        }
    }

    #[cfg(windows)]
    fn windows_status_snapshot(
        &self,
        pool: &DbPool,
        wake: bool,
        events: Option<&EventChannel>,
    ) -> WslStatusSnapshot {
        let Some(lxss) = windows::read_default_lxss() else {
            if let Ok(mut cache) = self.status_cache.lock() {
                cache.snapshot = None;
            }
            return WslStatusSnapshot {
                available: false,
                state: WslDistroState::Unavailable,
                ..Default::default()
            };
        };
        let distro = lxss.name.clone();
        if !lxss.is_wsl2() {
            if let Ok(mut cache) = self.status_cache.lock() {
                cache.snapshot = None;
            }
            return WslStatusSnapshot {
                available: false,
                distro: Some(distro.clone()),
                state: WslDistroState::UnsupportedWsl1,
                error: Some(format!(
                    "Runner requires WSL2. Upgrade `{distro}` in PowerShell: wsl --set-version {distro} 2"
                )),
                ..Default::default()
            };
        }
        if !lxss.interop_flag_enabled() {
            if let Ok(mut cache) = self.status_cache.lock() {
                cache.snapshot = None;
            }
            return WslStatusSnapshot {
                available: false,
                distro: Some(distro.clone()),
                state: WslDistroState::InteropDisabled,
                error: Some(format!(
                    "Windows interop is disabled in `{distro}`. Enable [interop] enabled=true in /etc/wsl.conf, restart WSL, then click Wake & refresh."
                )),
                ..Default::default()
            };
        }

        if !wake {
            // Serve a fresh in-memory snapshot immediately without spawning any
            // `wsl.exe` subprocesses on hot RPCs (`runtime_status_list`,
            // `runtime_catalog`, `UsageService::fetch`, etc.).
            let cached_snap = self.status_cache.lock().ok().and_then(|cache| {
                cache.snapshot.as_ref().and_then(|(snap, at)| {
                    (snap.distro.as_deref() == Some(distro.as_str())
                        && at.elapsed() < STATUS_SNAPSHOT_CACHE_TTL)
                        .then(|| snap.clone())
                })
            });
            if let Some(snap) = cached_snap {
                return snap;
            }

            let running = windows::is_distro_running(&distro);
            if !running {
                self.forget_distro_env(&distro);
                if let Ok(mut cache) = self.status_cache.lock() {
                    cache.snapshot = None;
                }
                let lkg = db::wsl_discovery_lkg(pool)
                    .ok()
                    .and_then(|map| map.get(&distro).cloned());
                return match lkg {
                    Some(cached) => WslStatusSnapshot {
                        available: true,
                        distro: Some(distro),
                        user: cached.user,
                        linux_home: cached.linux_home,
                        shell: cached.shell,
                        automount_root: cached.automount_root,
                        state: WslDistroState::Stopped,
                        cached: true,
                        captured_at: Some(cached.captured_at),
                        error: None,
                        runtimes: normalize_lkg_probes(cached.runtimes),
                    },
                    None => WslStatusSnapshot {
                        available: true,
                        distro: Some(distro),
                        state: WslDistroState::Stopped,
                        cached: false,
                        runtimes: default_empty_wsl_probes(),
                        ..Default::default()
                    },
                };
            }

            // Distro is running, cache is cold or stale: kick off a single
            // deduplicated background probe so this RPC stays well below the
            // 10 s `REQUEST_TIMEOUT`, and return the best available snapshot now.
            self.spawn_background_status_refresh(distro.clone(), pool.clone(), events.cloned());
            if let Some(stale) = self.status_cache.lock().ok().and_then(|cache| {
                cache
                    .snapshot
                    .as_ref()
                    .filter(|(snap, _)| snap.distro.as_deref() == Some(distro.as_str()))
                    .map(|(snap, _)| snap.clone())
            }) {
                return stale;
            }
            if let Some(cached) = db::wsl_discovery_lkg(pool)
                .ok()
                .and_then(|map| map.get(&distro).cloned())
            {
                return WslStatusSnapshot {
                    available: true,
                    distro: Some(distro),
                    user: cached.user,
                    linux_home: cached.linux_home,
                    shell: cached.shell,
                    automount_root: cached.automount_root,
                    state: WslDistroState::Running,
                    cached: true,
                    captured_at: Some(cached.captured_at),
                    error: None,
                    runtimes: normalize_lkg_probes(cached.runtimes),
                };
            }
            return WslStatusSnapshot {
                available: true,
                distro: Some(distro),
                state: WslDistroState::Running,
                cached: false,
                runtimes: default_empty_wsl_probes(),
                ..Default::default()
            };
        }

        self.forget_distro_env(&distro);
        // Explicit `Wake & refresh`: run synchronously under the 45 s RPC budget
        // and update both in-memory cache and persisted SQLite LKG.
        let snapshot = Self::probe_running_status_snapshot(
            &distro,
            pool,
            &self.boot_barrier,
            &self.session_envs,
            true,
            true,
        );
        if let Ok(mut cache) = self.status_cache.lock() {
            cache.snapshot = Some((snapshot.clone(), Instant::now()));
        }
        snapshot
    }

    #[cfg(windows)]
    fn spawn_background_status_refresh(
        &self,
        distro: String,
        pool: DbPool,
        events: Option<EventChannel>,
    ) {
        let should_spawn = match self.status_cache.lock() {
            Ok(mut cache) => {
                if cache.refreshing {
                    false
                } else {
                    cache.refreshing = true;
                    true
                }
            }
            Err(_) => false,
        };
        if !should_spawn {
            return;
        }
        let boot_barrier = Arc::clone(&self.boot_barrier);
        let session_envs = Arc::clone(&self.session_envs);
        let status_cache = Arc::clone(&self.status_cache);
        struct RefreshReset(Arc<Mutex<WslStatusCache>>);
        impl Drop for RefreshReset {
            fn drop(&mut self) {
                if let Ok(mut cache) = self.0.lock() {
                    cache.refreshing = false;
                }
            }
        }
        let reset = RefreshReset(Arc::clone(&status_cache));
        let _ = std::thread::Builder::new()
            .name(format!("wsl-status-refresh-{distro}"))
            .spawn(move || {
                let snapshot = Self::probe_running_status_snapshot(
                    &distro,
                    &pool,
                    &boot_barrier,
                    &session_envs,
                    false,
                    false,
                );
                if let Ok(mut cache) = status_cache.lock() {
                    if snapshot.state == WslDistroState::Stopped && snapshot.error.is_none() {
                        cache.snapshot = None;
                    } else {
                        cache.snapshot = Some((snapshot, Instant::now()));
                    }
                }
                // Listeners query models immediately and defer while refreshing.
                drop(reset);
                if let Some(events) = events {
                    events.emit("runtime/changed", &());
                }
            });
    }

    #[cfg(windows)]
    fn probe_running_status_snapshot(
        distro: &str,
        pool: &DbPool,
        boot_barrier: &WslBootBarrier,
        session_envs: &Mutex<SessionEnvCache>,
        force_probe: bool,
        allow_boot: bool,
    ) -> WslStatusSnapshot {
        let start = Instant::now();
        let deadline = start + WSL_BOOT_TIMEOUT;
        // Reserve time for persisting the snapshot and returning the RPC.
        let refresh_deadline = start + runner_core::protocol::socket::WSL_LAUNCH_REQUEST_TIMEOUT
            - Duration::from_secs(5);
        let running = windows::is_distro_running(distro);
        if !running {
            if !allow_boot {
                let lkg = db::wsl_discovery_lkg(pool)
                    .ok()
                    .and_then(|map| map.get(distro).cloned());
                return match lkg {
                    Some(cached) => WslStatusSnapshot {
                        available: true,
                        distro: Some(distro.to_owned()),
                        user: cached.user,
                        linux_home: cached.linux_home,
                        shell: cached.shell,
                        automount_root: cached.automount_root,
                        state: WslDistroState::Stopped,
                        cached: true,
                        captured_at: Some(cached.captured_at),
                        error: None,
                        runtimes: normalize_lkg_probes(cached.runtimes),
                    },
                    None => WslStatusSnapshot {
                        available: true,
                        distro: Some(distro.to_owned()),
                        state: WslDistroState::Stopped,
                        cached: false,
                        runtimes: default_empty_wsl_probes(),
                        ..Default::default()
                    },
                };
            }
            if let Err(error) = boot_barrier.ensure_booted_with(
                distro,
                deadline.saturating_duration_since(Instant::now()),
                |budget| windows::boot_distro(distro, budget),
            ) {
                return WslStatusSnapshot {
                    available: false,
                    distro: Some(distro.to_owned()),
                    state: WslDistroState::Stopped,
                    error: Some(error.to_string()),
                    runtimes: default_empty_wsl_probes(),
                    ..Default::default()
                };
            }
        }
        let cache_key = (distro.to_ascii_lowercase(), None);
        let warm = (running && !force_probe)
            .then(|| {
                session_envs
                    .lock()
                    .ok()
                    .and_then(|map| warm_session_env(&map, distro, None))
            })
            .flatten();
        let session_env = match warm {
            Some(env) => Ok(env),
            None => windows::probe_session_env(distro, None, deadline).inspect(|env| {
                if let Ok(mut map) = session_envs.lock() {
                    map.insert(
                        cache_key,
                        CachedSessionEnv {
                            env: env.clone(),
                            captured_at: Instant::now(),
                        },
                    );
                }
            }),
        };
        let session_env = match session_env {
            Ok(env) => env,
            Err(error) => {
                return WslStatusSnapshot {
                    available: false,
                    distro: Some(distro.to_owned()),
                    state: WslDistroState::Stopped,
                    error: Some(error.to_string()),
                    runtimes: default_empty_wsl_probes(),
                    ..Default::default()
                };
            }
        };

        if !windows::binfmt_interop_enabled(distro) {
            return WslStatusSnapshot {
                available: false,
                distro: Some(distro.to_owned()),
                user: Some(session_env.user),
                linux_home: Some(session_env.linux_home),
                shell: Some(session_env.shell),
                automount_root: session_env.automount_root,
                state: WslDistroState::InteropDisabled,
                error: Some(format!(
                    "Windows interop is disabled in `{distro}`. Enable [interop] enabled=true in /etc/wsl.conf, restart WSL, then click Wake & refresh."
                )),
                runtimes: default_empty_wsl_probes(),
                ..Default::default()
            };
        }

        // UNC default reads can block outside a subprocess. Never join a slow
        // worker on the RPC thread or let one CLI consume the others' budgets.
        let (tx, rx) = std::sync::mpsc::channel();
        let probes = default_empty_wsl_probes();
        for probe in &probes {
            let runtime = probe.runtime;
            let env = session_env.clone();
            let sender = tx.clone();
            if let Err(err) = std::thread::Builder::new().spawn(move || {
                let result = windows::probe_runtime(&env, runtime, refresh_deadline);
                let _ = sender.send((runtime, result));
            }) {
                let _ = tx.send((runtime, Err(Error::wsl(err.to_string()))));
            }
        }
        drop(tx);
        let runtimes = collect_runtime_probes(probes, rx, refresh_deadline);

        let captured_at = chrono::Utc::now().to_rfc3339();
        let lkg = WslLkgSnapshot {
            distro: distro.to_owned(),
            user: Some(session_env.user.clone()),
            linux_home: Some(session_env.linux_home.clone()),
            shell: Some(session_env.shell.clone()),
            automount_root: session_env.automount_root.clone(),
            captured_at: captured_at.clone(),
            runtimes: runtimes.clone(),
        };
        let _ = db::set_wsl_discovery_lkg(pool, distro, lkg);

        WslStatusSnapshot {
            available: true,
            distro: Some(distro.to_owned()),
            user: Some(session_env.user),
            linux_home: Some(session_env.linux_home),
            shell: Some(session_env.shell),
            automount_root: session_env.automount_root,
            state: WslDistroState::Running,
            cached: false,
            captured_at: Some(captured_at),
            error: None,
            runtimes,
        }
    }
}

#[cfg(windows)]
fn normalize_lkg_probes(mut probes: Vec<WslRuntimeProbe>) -> Vec<WslRuntimeProbe> {
    // Legacy LKG snapshots written before `probed` existed represent completed
    // probes whenever the snapshot actually contained runtime rows.
    if probes.is_empty() {
        return default_empty_wsl_probes();
    }
    for probe in &mut probes {
        probe.probed = true;
    }
    probes
}

#[cfg(any(windows, test))]
fn collect_runtime_probes(
    mut probes: Vec<WslRuntimeProbe>,
    rx: std::sync::mpsc::Receiver<(Runtime, Result<WslRuntimeProbe>)>,
    deadline: Instant,
) -> Vec<WslRuntimeProbe> {
    for _ in 0..probes.len() {
        let Ok((runtime, result)) =
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        else {
            break;
        };
        if let Some(slot) = probes.iter_mut().find(|p| p.runtime == runtime) {
            match result {
                Ok(probe) => *slot = probe,
                Err(err) => {
                    slot.probed = true;
                    slot.error = Some(err.to_string());
                }
            }
        }
    }
    for slot in probes.iter_mut().filter(|p| !p.probed) {
        slot.probed = true;
        slot.error = Some("WSL2 runtime probe timed out.".into());
    }
    probes
}

#[test]
fn wsl_refresh_preserves_ready_results_and_order_at_deadline() {
    let probes = default_empty_wsl_probes();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut ready = probes[2].clone();
    ready.probed = true;
    tx.send((ready.runtime, Ok(ready.clone()))).unwrap();
    tx.send((probes[1].runtime, Err(Error::wsl("failed"))))
        .unwrap();
    let results = collect_runtime_probes(probes, rx, Instant::now());
    assert!(results[0].error.as_deref().unwrap().contains("timed out"));
    assert!(results[1].error.as_deref().unwrap().contains("failed"));
    assert_eq!(results[2].runtime, ready.runtime);
    assert!(results[2].error.is_none());
}

pub fn default_empty_wsl_probes() -> Vec<WslRuntimeProbe> {
    [
        Runtime::Codex,
        Runtime::ClaudeCode,
        Runtime::Antigravity,
        Runtime::Pi,
    ]
    .into_iter()
    .filter(|rt| wsl_v1_supported(*rt))
    .map(|rt| WslRuntimeProbe {
        runtime: rt,
        probed: false,
        detected_path: None,
        installed_version: None,
        min_version: crate::runtimes::adapter(rt)
            .catalog()
            .and_then(|c| c.min_version)
            .map(str::to_owned),
        below_minimum: false,
        default_model: None,
        default_effort: None,
        error: None,
    })
    .collect()
}

/// Pure helper shared by tests and `windows.rs` to compute automount root from
/// `wslpath -u 'C:\'` output.
pub fn automount_root_from_wslpath(output: &str) -> String {
    parse_wslpath_automount_root(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn parses_running_distros_with_bom_crlf_and_non_ascii() {
        let out = "\u{feff}Ubuntu-24.04\r\n\r\n开发机\0\r\nDebian\n";
        assert_eq!(
            parse_running_distros_output(out),
            vec!["Ubuntu-24.04", "开发机", "Debian"]
        );
        assert!(parse_running_distros_output("").is_empty());
    }

    #[test]
    fn parses_passwd_and_proc_stat_pgid() {
        assert_eq!(
            parse_passwd_entry("alice:x:1000:1000:Alice,,,:/home/alice:/usr/bin/zsh\n"),
            Some(("alice".into(), "/home/alice".into(), "/usr/bin/zsh".into()))
        );
        assert_eq!(
            parse_proc_stat_pgid("1234 (my (agent) sh) S 100 1234 100 0 -1"),
            Some(1234)
        );
        assert_eq!(parse_proc_stat_pgid("1 (init) S 0 1 1 0 -1"), None);
    }

    #[test]
    fn parses_sentinel_env_capturing_captured_vars_and_agent_vars() {
        let raw = "\
banner noise\n\
__START__\n\
PATH=/home/alice/.nvm/bin:/usr/bin\n\
HTTPS_PROXY=http://127.0.0.1:7890\n\
XDG_CONFIG_HOME=/home/alice/.config\n\
ANTHROPIC_API_KEY=sk-test\n\
CODEX_HOME=/home/alice/.codex-alt\n\
UNRELATED_NOISE=ignore-me\n\
__END__\n\
trailing\n";
        let env = parse_sentinel_env_output(raw, "__START__", "__END__");
        assert_eq!(env.get("PATH").unwrap(), "/home/alice/.nvm/bin:/usr/bin");
        assert_eq!(env.get("HTTPS_PROXY").unwrap(), "http://127.0.0.1:7890");
        assert_eq!(env.get("XDG_CONFIG_HOME").unwrap(), "/home/alice/.config");
        assert_eq!(env.get("ANTHROPIC_API_KEY").unwrap(), "sk-test");
        assert_eq!(env.get("CODEX_HOME").unwrap(), "/home/alice/.codex-alt");
        assert!(!env.contains_key("UNRELATED_NOISE"));
    }

    #[test]
    fn wsl_preflight_preserves_probes_only_for_the_same_environment() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::db::open_fixture_pool(&dir.path().join("wsl.db")).unwrap();
        let mut snapshot = WslLkgSnapshot {
            distro: "Ubuntu".into(),
            user: Some("alice".into()),
            linux_home: Some("/home/alice".into()),
            shell: Some("/bin/bash".into()),
            automount_root: "/mnt".into(),
            captured_at: chrono::Utc::now().to_rfc3339(),
            runtimes: default_empty_wsl_probes(),
        };
        snapshot.runtimes[0].detected_path = Some("/home/alice/bin/codex".into());
        let save = |entry| crate::db::set_wsl_discovery_lkg(&pool, "Ubuntu", entry).unwrap();
        let read = || {
            crate::db::wsl_discovery_lkg(&pool)
                .unwrap()
                .remove("Ubuntu")
                .unwrap()
        };
        save(snapshot.clone());
        let probes = std::mem::take(&mut snapshot.runtimes);
        save(snapshot.clone());
        assert_eq!(read().runtimes, probes);
        snapshot.user = Some("Alice".into());
        save(snapshot);
        assert!(read().runtimes.is_empty());
    }

    #[test]
    fn warm_wsl_env_reuses_only_matching_user_and_expires_on_stop() {
        let service = WslService::new();
        let entry = CachedSessionEnv {
            env: WslSessionEnv {
                distro: "Ubuntu".into(),
                user: "alice".into(),
                linux_home: "/home/alice".into(),
                shell: "/bin/bash".into(),
                automount_root: "/mnt".into(),
                env: [("OPENAI_API_KEY".into(), "secret".into())].into(),
            },
            captured_at: Instant::now(),
        };
        let mut cache = service.session_envs.lock().unwrap();
        cache.insert(("ubuntu".into(), Some("alice".into())), entry.clone());
        assert!(warm_session_env(&cache, "Ubuntu", None).is_none());
        cache.clear();
        cache.insert(("ubuntu".into(), None), entry.clone());
        assert_eq!(
            warm_session_env(&cache, "UBUNTU", Some("alice")),
            Some(entry.env)
        );
        assert!(warm_session_env(&cache, "Ubuntu", Some("Alice")).is_none());
        drop(cache);
        assert!(service.cached_login_env("Ubuntu", "bob").is_none());
        assert_eq!(
            service.cached_login_env("Ubuntu", "alice").unwrap()["OPENAI_API_KEY"],
            "secret"
        );
        service.forget_distro_env("Ubuntu");
        assert!(service.cached_login_env("Ubuntu", "alice").is_none());
    }

    #[test]
    fn discovery_snapshot_discards_legacy_login_secrets() {
        let snapshot: WslLkgSnapshot = serde_json::from_value(serde_json::json!({
            "distro": "Ubuntu", "user": "alice", "captured_at": "2026-12-16",
            "env": {"OPENAI_API_KEY": "secret", "HTTPS_PROXY": "http://user:pw@proxy"}
        }))
        .unwrap();
        let saved = serde_json::to_value(snapshot).unwrap();
        assert_eq!(saved["user"], "alice");
        assert!(saved.get("env").is_none());
    }

    #[test]
    fn lxss_checks_wsl2_and_interop_flags() {
        let wsl2 = LxssDistroInfo {
            guid: "{1}".into(),
            name: "Ubuntu".into(),
            version: 2,
            flags: 0x0f,
        };
        assert!(wsl2.is_wsl2());
        assert!(wsl2.interop_flag_enabled());

        // Modern Windows sets `Version = 2` (WslFs) on WSL1 too; Flags & 0x8 distinguishes WSL2.
        let modern_wsl1 = LxssDistroInfo {
            version: 2,
            flags: 0x07,
            ..wsl2.clone()
        };
        assert!(!modern_wsl1.is_wsl2());

        let legacy_wsl1 = LxssDistroInfo {
            version: 1,
            flags: 0x07,
            ..wsl2.clone()
        };
        assert!(!legacy_wsl1.is_wsl2());

        let incompatible_version = LxssDistroInfo {
            version: 1,
            ..wsl2.clone()
        };
        assert!(!incompatible_version.is_wsl2());

        let no_interop = LxssDistroInfo {
            flags: 0x0e,
            ..wsl2
        };
        assert!(no_interop.is_wsl2());
        assert!(!no_interop.interop_flag_enabled());
    }

    #[test]
    fn filter_wsl_linux_path_drops_windows_drvfs_mounts() {
        let raw = "/home/alice/.nvm/bin:/mnt/c/Users/alice/AppData/Roaming/npm:/usr/local/bin:/mnt/d/tools:/usr/bin";
        assert_eq!(
            filter_wsl_linux_path(raw, "/mnt"),
            "/home/alice/.nvm/bin:/usr/local/bin:/usr/bin"
        );
        assert_eq!(
            filter_wsl_linux_path("/c/Windows/System32:/usr/bin", "/"),
            "/usr/bin"
        );
        assert_eq!(
            filter_wsl_linux_path("/mnt/c/only-windows", "/mnt"),
            DEFAULT_LINUX_PATH
        );
    }

    #[test]
    fn bootstrap_script_embeds_posix_quoted_exec_pgid_and_interop_env() {
        let mut captured = BTreeMap::new();
        captured.insert("PATH".into(), "/home/alice/.nvm/bin:/usr/bin".into());
        captured.insert("HTTPS_PROXY".into(), "http://proxy:8080".into());

        let mut extra = BTreeMap::new();
        extra.insert("RUNNER_SESSION_ID".into(), "sess-1".into());
        extra.insert(
            "RUNNER_HOOK_ENDPOINT".into(),
            r"\\.\pipe\com.wycstudios.runnerd-dev".into(),
        );

        let script = render_bootstrap_script(&BootstrapSpec {
            session_dir: "/home/alice/.cache/runner-dev/sessions/sess-1/gen-1".into(),
            distro: "Ubuntu".into(),
            automount_root: "/".into(),
            linux_home: "/home/alice".into(),
            captured_env: captured,
            extra_env: extra,
            private_files: vec![
                "/home/alice/.cache/runner-dev/sessions/sess-1/gen-1/prompt.md".into(),
            ],
            program: "/home/alice/.nvm/bin/claude".into(),
            args: vec![
                "--settings".into(),
                r#"{"hooks":{"SessionStart":[{"command":"'/home/alice/bin/runner' hook report"}]}}"#
                    .into(),
                "line1\nline2's".into(),
            ],
        });

        assert!(!script.contains('\r'));
        assert!(script.contains("/proc/$$/stat"));
        assert!(script.contains("wsl-interop.env"));
        assert!(script.contains("unset RUNNER_SESSION_CLI"));
        assert!(script.contains("export HTTPS_PROXY='http://proxy:8080'"));
        assert!(script.contains("export RUNNER_WSL_DISTRO='Ubuntu'"));
        assert!(script.contains("export RUNNER_WSL_AUTOMOUNT_ROOT='/'"));
        assert!(script.contains("export RUNNER_WSL_HOME='/home/alice'"));
        assert!(script.contains(
            "export PATH='/home/alice/.cache/runner-dev/sessions/sess-1/gen-1/bin:/home/alice/.nvm/bin:/usr/bin'"
        ));
        assert!(script.contains("exec '/home/alice/.nvm/bin/claude' '--settings'"));
    }

    #[test]
    fn runner_shim_restores_interop_and_forwards_without_flag_parsing() {
        let shim = render_runner_shim(
            "/mnt/c/Users/alice/AppData/Roaming/com.wycstudios.runner-dev/bin/runner.exe",
            "Ubuntu",
            "/",
            "/home/alice",
            "/home/alice/.cache/runner-dev/sessions/s1/g1",
            wsl_forwarded_env_keys(),
            &BTreeMap::from([("RUNNER_MISSION_ID".into(), "m1".into())]),
        );
        assert!(shim.contains("unset RUNNER_CREW_ID"));
        assert!(shim.contains("export RUNNER_MISSION_ID='m1'"));
        assert!(shim.contains("wsl-interop.env"));
        assert!(shim.contains("export RUNNER_WSL_DISTRO='Ubuntu'"));
        assert!(shim.contains("export RUNNER_WSL_PWD=\"${PWD:-$(pwd 2>/dev/null || printf '/')}\""));
        assert!(shim.contains("export RUNNER_WSL_AUTOMOUNT_ROOT='/'"));
        assert!(shim.contains("export RUNNER_WSL_HOME='/home/alice'"));
        assert!(shim.contains("_runner_key=\"${_runner_tok%%/*}\""));
        assert!(shim.contains("unset RUNNER_SESSION_CLI"));
        assert!(shim.contains("exec '/mnt/c/Users/alice/AppData/Roaming/com.wycstudios.runner-dev/bin/runner.exe' \"$@\""));
    }

    #[test]
    fn codex_fork_bootstrap_cds_to_linux_cwd_and_records_pgid() {
        let script = render_codex_fork_bootstrap(
            "/home/alice/my repo",
            &BTreeMap::new(),
            &BTreeMap::from([("AZURE_OPENAI_API_KEY".into(), "secret".into())]),
            "/home/alice/.nvm/bin/codex",
            &["exec".into(), "fork".into()],
            Some("/home/alice/.cache/runner/sessions/s1/fork-pgid"),
        );
        assert!(script.contains("cd '/home/alice/my repo'\n"));
        assert!(script.contains("export AZURE_OPENAI_API_KEY='secret'\n"));
        assert!(script.contains("fork-pgid"));
        assert!(script.contains("exec '/home/alice/.nvm/bin/codex' 'exec' 'fork'\n"));
    }

    #[test]
    fn boot_barrier_recovers_from_leader_panic() {
        let barrier = Arc::new(WslBootBarrier::default());
        let b = Arc::clone(&barrier);
        let panicked = std::thread::spawn(move || {
            let _ = b.ensure_booted_with("Ubuntu", Duration::from_secs(2), |_| {
                panic!("simulated boot panic");
            });
        })
        .join();
        assert!(panicked.is_err());
        // Subsequent boot must not deadlock on a leaked Booting slot.
        barrier
            .ensure_booted_with("Ubuntu", Duration::from_secs(2), |_| Ok(()))
            .unwrap();
    }

    #[test]
    fn boot_barrier_deduplicates_concurrent_cold_boots() {
        let barrier = Arc::new(WslBootBarrier {
            joined: Some(std::sync::Barrier::new(4)),
            ..Default::default()
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let b = Arc::clone(&barrier);
            let c = Arc::clone(&calls);
            handles.push(std::thread::spawn(move || {
                b.ensure_booted_with("Ubuntu", Duration::from_secs(5), |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            }));
        }
        for h in handles {
            h.join().unwrap().unwrap();
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn boot_barrier_propagates_timeout_cleanly() {
        let barrier = WslBootBarrier::default();
        let err = barrier
            .ensure_booted_with("Ubuntu", Duration::from_millis(20), |_| {
                Err(Error::msg("boot timed out"))
            })
            .unwrap_err();
        assert!(err.to_string().contains("boot timed out"));
    }

    #[test]
    fn effective_execution_preference_enforces_os_and_v1_runtime_boundaries() {
        // Windows first-class runtime respects saved preference and explicit overrides.
        assert_eq!(
            effective_execution_preference(Runtime::Codex, None, ExecutionPreference::Wsl2, true)
                .unwrap(),
            ExecutionPreference::Wsl2
        );
        assert_eq!(
            effective_execution_preference(
                Runtime::Codex,
                Some(TargetOverride::Native),
                ExecutionPreference::Wsl2,
                true,
            )
            .unwrap(),
            ExecutionPreference::Native
        );
        assert_eq!(
            effective_execution_preference(
                Runtime::Pi,
                Some(TargetOverride::Wsl2),
                ExecutionPreference::Native,
                true,
            )
            .unwrap(),
            ExecutionPreference::Wsl2
        );

        // Shell always native; explicit --target wsl fails closed.
        assert_eq!(
            effective_execution_preference(Runtime::Shell, None, ExecutionPreference::Wsl2, true)
                .unwrap(),
            ExecutionPreference::Native
        );
        assert!(effective_execution_preference(
            Runtime::Shell,
            Some(TargetOverride::Wsl2),
            ExecutionPreference::Native,
            true,
        )
        .is_err());

        // Community runtimes fall back to native by default and reject explicit --target wsl in v1.
        assert_eq!(
            effective_execution_preference(
                Runtime::OpenCode,
                None,
                ExecutionPreference::Wsl2,
                true
            )
            .unwrap(),
            ExecutionPreference::Native
        );
        assert!(effective_execution_preference(
            Runtime::OpenCode,
            Some(TargetOverride::Wsl2),
            ExecutionPreference::Native,
            true,
        )
        .is_err());

        // Both explicit --target values are Windows-only.
        assert!(effective_execution_preference(
            Runtime::Codex,
            Some(TargetOverride::Native),
            ExecutionPreference::Native,
            false,
        )
        .is_err());
        assert_eq!(
            effective_execution_preference(Runtime::Codex, None, ExecutionPreference::Wsl2, false)
                .unwrap(),
            ExecutionPreference::Native
        );
        assert!(effective_execution_preference(
            Runtime::Codex,
            Some(TargetOverride::Wsl2),
            ExecutionPreference::Native,
            false,
        )
        .is_err());
    }
}
