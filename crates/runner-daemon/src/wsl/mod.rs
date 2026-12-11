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
    build_wslenv, linux_to_wsl_unc, parse_wslpath_automount_root, posix_shell_quote,
    wsl_forwarded_env_keys, wsl_v1_supported, ExecutionPreference, ExecutionTarget, TargetOverride,
    DEFAULT_AUTOMOUNT_ROOT, RUNNER_WSL_DISTRO_ENV, RUNNER_WSL_PWD_ENV,
};
use runner_core::Runtime;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
use crate::db;
use crate::db::DbPool;
use crate::error::{Error, Result};

#[cfg(windows)]
mod windows;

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
    if runtime.is_shell() {
        return match override_target {
            Some(TargetOverride::Wsl2) => {
                Err(Error::msg("Terminal shells run natively on Windows."))
            }
            _ => Ok(ExecutionPreference::Native),
        };
    }
    if !is_windows {
        return match override_target {
            Some(TargetOverride::Wsl2) => {
                Err(Error::msg("WSL2 execution is only supported on Windows."))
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
        self.version == 2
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
    #[serde(default)]
    pub env: BTreeMap<String, String>,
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
        self.env.get("PATH").map(String::as_str).unwrap_or_default()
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

/// Renders the per-session Linux `bin/runner` wrapper delegating to the exact
/// pinned Windows `runner.exe` sidecar (zero CLI flag parsing in shell).
pub fn render_runner_shim(
    sidecar_linux_path: &str,
    distro: &str,
    session_dir: &str,
    forwarded_keys: &[&str],
    baked_env: &BTreeMap<String, String>,
) -> String {
    let wslenv_tail = build_wslenv(None, forwarded_keys);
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
export {pwd_env}=\"$PWD\"\n\
unset {session_cli_env}\n\
if [ -n \"${{WSLENV:-}}\" ]; then\n\
  export WSLENV=\"$WSLENV:{wslenv_tail}\"\n\
else\n\
  export WSLENV={wslenv_tail_q}\n\
fi\n\
exec {sidecar} \"$@\"\n",
        interop_env = posix_shell_quote(&interop_env),
        baked = baked,
        distro_env = RUNNER_WSL_DISTRO_ENV,
        distro = posix_shell_quote(distro),
        pwd_env = RUNNER_WSL_PWD_ENV,
        session_cli_env = runner_core::protocol::mission::SESSION_CLI_ENV,
        wslenv_tail = wslenv_tail,
        wslenv_tail_q = posix_shell_quote(&wslenv_tail),
        sidecar = posix_shell_quote(sidecar_linux_path),
    )
}

/// Inputs used to render `<linux_session_dir>/bootstrap.sh`.
#[derive(Debug, Clone)]
pub struct BootstrapSpec {
    pub session_dir: String,
    pub distro: String,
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
    let mut base_path = merged.remove("PATH").unwrap_or_else(|| {
        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_owned()
    });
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

    let wslenv_tail = build_wslenv(None, wsl_forwarded_env_keys());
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
    out.push_str(&format!(
        "if [ -n \"${{WSLENV:-}}\" ]; then\n\
  export WSLENV=\"$WSLENV:{wslenv_tail}\"\n\
else\n\
  export WSLENV={}\n\
fi\n",
        posix_shell_quote(&wslenv_tail)
    ));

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
/// and `--cd <linux_cwd>` without crossing Win32 argv limits.
pub fn render_codex_fork_bootstrap(
    linux_cwd: &str,
    captured_env: &BTreeMap<String, String>,
    role_env: &BTreeMap<String, String>,
    codex_program: &str,
    fork_args: &[String],
) -> String {
    let mut out = String::from("#!/bin/sh\nset -eu\n");
    let mut merged = captured_env.clone();
    for (k, v) in role_env {
        if is_valid_posix_var(k) {
            merged.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in &merged {
        if is_valid_posix_var(k) {
            out.push_str(&format!("export {k}={}\n", posix_shell_quote(v)));
        }
    }
    out.push_str(&format!("cd {}\n", posix_shell_quote(linux_cwd)));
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
                .map_err(|_| Error::msg("WSL boot barrier lock poisoned"))?;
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

        if is_leader {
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
            result
        } else {
            let deadline = Instant::now() + timeout;
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match &*state {
                    BootState::Done(Ok(())) => return Ok(()),
                    BootState::Done(Err(msg)) => return Err(Error::msg(msg.clone())),
                    BootState::Booting => {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return Err(Error::msg(format!(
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
                            return Err(Error::msg(format!(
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

/// Shared daemon-wide WSL2 service held on [`crate::AppCore`].
#[derive(Default)]
pub struct WslService {
    boot_barrier: WslBootBarrier,
    session_envs: Mutex<HashMap<String, WslSessionEnv>>,
    #[cfg(test)]
    test_running: Mutex<Option<std::collections::HashSet<String>>>,
}

impl WslService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn boot_barrier(&self) -> &WslBootBarrier {
        &self.boot_barrier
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

    #[cfg(test)]
    pub(crate) fn set_test_running_distros(&self, distros: Option<&[&str]>) {
        if let Ok(mut guard) = self.test_running.lock() {
            *guard = distros.map(|list| list.iter().map(|s| (*s).to_owned()).collect());
        }
    }

    /// Returns cached Linux `$HOME` for `distro` without waking a stopped distro.
    pub fn cached_linux_home(&self, distro: &str) -> Option<String> {
        let key = distro.to_ascii_lowercase();
        if let Some(home) = self
            .session_envs
            .lock()
            .ok()
            .and_then(|map| map.get(&key).map(|env| env.linux_home.clone()))
        {
            return Some(home);
        }
        #[cfg(windows)]
        if self.is_distro_running(distro) {
            if let Ok(env) = windows::probe_session_env(distro, None) {
                let home = env.linux_home.clone();
                if let Ok(mut map) = self.session_envs.lock() {
                    map.insert(key, env);
                }
                return Some(home);
            }
        }
        None
    }

    /// Returns cached automount root for `distro` (default `"/mnt"`).
    pub fn cached_automount_root(&self, distro: &str) -> String {
        self.session_envs
            .lock()
            .ok()
            .and_then(|map| {
                map.get(&distro.to_ascii_lowercase())
                    .map(|e| e.automount_root.clone())
            })
            .unwrap_or_else(|| DEFAULT_AUTOMOUNT_ROOT.to_owned())
    }

    /// Returns the WSL2 status snapshot for **Settings → Agents** on Windows
    /// (`None` on macOS/Linux). When `wake == false`, never boots a stopped distro;
    /// returns the persisted LKG snapshot with `cached: true` and `Stopped`.
    pub fn status_snapshot(&self, pool: &DbPool, wake: bool) -> Option<WslStatusSnapshot> {
        #[cfg(not(windows))]
        {
            let _ = (pool, wake);
            None
        }
        #[cfg(windows)]
        {
            Some(self.windows_status_snapshot(pool, wake))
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
            return Err(Error::msg(
                "WSL2 is not available: no default WSL distribution was found. Install WSL2 (wsl --install) and try again.",
            ));
        };
        if !lxss.is_wsl2() {
            return Err(Error::msg(format!(
                "Default WSL distribution `{}` uses WSL1. Upgrade with: wsl --set-version {} 2",
                lxss.name, lxss.name
            )));
        }
        if !lxss.interop_flag_enabled() {
            return Err(Error::msg(format!(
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
    /// stopped, captures the effective user / `$HOME` / login-shell `CAPTURED_VARS`
    /// + automount root, and verifies Windows interop is active.
    pub fn ensure_distro_ready(
        &self,
        distro: &str,
        pinned_user: Option<&str>,
        pool: Option<&DbPool>,
    ) -> Result<WslSessionEnv> {
        #[cfg(not(windows))]
        {
            let _ = (distro, pinned_user, pool);
            Err(Error::msg(
                "WSL2 execution is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            let Some(lxss) = self.find_lxss_by_name(distro) else {
                return Err(Error::msg(format!(
                    "WSL2 distribution `{distro}` was not found. It may have been unregistered or renamed."
                )));
            };
            if !lxss.is_wsl2() {
                return Err(Error::msg(format!(
                    "WSL distribution `{distro}` uses WSL1. Upgrade with: wsl --set-version {distro} 2"
                )));
            }
            if !lxss.interop_flag_enabled() {
                return Err(Error::msg(format!(
                    "Windows interop is disabled for `{distro}`. Enable [interop] enabled=true in /etc/wsl.conf and restart WSL."
                )));
            }
            if !windows::is_distro_running(distro) {
                self.boot_barrier
                    .ensure_booted_with(distro, WSL_BOOT_TIMEOUT, |budget| {
                        windows::boot_distro(distro, budget)
                    })?;
            }
            let session_env = windows::probe_session_env(distro, pinned_user)?;
            if let Ok(mut cache) = self.session_envs.lock() {
                cache.insert(distro.to_ascii_lowercase(), session_env.clone());
            }
            if let Some(pool) = pool {
                let mut lkg = db::wsl_discovery_lkg(pool)
                    .ok()
                    .and_then(|map| map.get(distro).cloned())
                    .unwrap_or_else(|| WslLkgSnapshot {
                        distro: distro.to_owned(),
                        user: None,
                        linux_home: None,
                        shell: None,
                        automount_root: DEFAULT_AUTOMOUNT_ROOT.to_owned(),
                        env: BTreeMap::new(),
                        captured_at: chrono::Utc::now().to_rfc3339(),
                        runtimes: Vec::new(),
                    });
                lkg.user = Some(session_env.user.clone());
                lkg.linux_home = Some(session_env.linux_home.clone());
                lkg.shell = Some(session_env.shell.clone());
                lkg.automount_root = session_env.automount_root.clone();
                lkg.env = session_env.env.clone();
                lkg.captured_at = chrono::Utc::now().to_rfc3339();
                let _ = db::set_wsl_discovery_lkg(pool, distro, &lkg);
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
            Err(Error::msg(
                "WSL2 interop verification is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            windows::verify_interop(distro, user, sidecar_windows)
        }
    }

    /// Resolves `command` (e.g. `codex`, `claude`, `agy`, `pi`) on `session_env`'s
    /// WSL login `PATH` and probes its version.
    pub fn resolve_runtime_in_wsl(
        &self,
        session_env: &WslSessionEnv,
        runtime: Runtime,
    ) -> Result<WslRuntimeProbe> {
        #[cfg(not(windows))]
        {
            let _ = (session_env, runtime);
            Err(Error::msg(
                "WSL2 runtime resolution is only supported on Windows hosts.",
            ))
        }
        #[cfg(windows)]
        {
            windows::probe_runtime(session_env, runtime)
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
                    return Err(Error::msg(format!(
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
            .map_err(Error::msg)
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
        let saved = crate::db::runtime_execution_preferences(pool)
            .ok()
            .and_then(|prefs| prefs.get(runtime.key()).copied())
            .unwrap_or_default();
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
        sidecar_linux_path: &str,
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
        let content = crate::agent_skill::render(debug, Path::new(sidecar_linux_path));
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
    fn windows_status_snapshot(&self, pool: &DbPool, wake: bool) -> WslStatusSnapshot {
        let Some(lxss) = windows::read_default_lxss() else {
            return WslStatusSnapshot {
                available: false,
                state: WslDistroState::Unavailable,
                ..Default::default()
            };
        };
        let distro = lxss.name.clone();
        if !lxss.is_wsl2() {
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

        let running = windows::is_distro_running(&distro);
        if !running && !wake {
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
                    runtimes: cached.runtimes,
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

        // Either already running or user explicitly clicked `Wake & refresh`.
        let session_env = match self.ensure_distro_ready(&distro, None, Some(pool)) {
            Ok(env) => env,
            Err(error) => {
                return WslStatusSnapshot {
                    available: false,
                    distro: Some(distro),
                    state: WslDistroState::Stopped,
                    error: Some(error.to_string()),
                    runtimes: default_empty_wsl_probes(),
                    ..Default::default()
                };
            }
        };

        if !windows::binfmt_interop_enabled(&distro) {
            return WslStatusSnapshot {
                available: false,
                distro: Some(distro.clone()),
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

        let runtimes: Vec<WslRuntimeProbe> = [
            Runtime::Codex,
            Runtime::ClaudeCode,
            Runtime::Antigravity,
            Runtime::Pi,
        ]
        .into_iter()
        .map(|rt| {
            windows::probe_runtime(&session_env, rt).unwrap_or_else(|err| WslRuntimeProbe {
                runtime: rt,
                detected_path: None,
                installed_version: None,
                min_version: crate::runtimes::adapter(rt)
                    .catalog()
                    .and_then(|c| c.min_version)
                    .map(str::to_owned),
                below_minimum: false,
                default_model: None,
                default_effort: None,
                error: Some(err.to_string()),
            })
        })
        .collect();

        let captured_at = chrono::Utc::now().to_rfc3339();
        let lkg = WslLkgSnapshot {
            distro: distro.clone(),
            user: Some(session_env.user.clone()),
            linux_home: Some(session_env.linux_home.clone()),
            shell: Some(session_env.shell.clone()),
            automount_root: session_env.automount_root.clone(),
            env: session_env.env.clone(),
            captured_at: captured_at.clone(),
            runtimes: runtimes.clone(),
        };
        let _ = db::set_wsl_discovery_lkg(pool, &distro, &lkg);

        WslStatusSnapshot {
            available: true,
            distro: Some(distro),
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
    fn lxss_checks_wsl2_and_interop_flags() {
        let wsl2 = LxssDistroInfo {
            guid: "{1}".into(),
            name: "Ubuntu".into(),
            version: 2,
            flags: 7,
        };
        assert!(wsl2.is_wsl2());
        assert!(wsl2.interop_flag_enabled());

        let wsl1 = LxssDistroInfo {
            version: 1,
            ..wsl2.clone()
        };
        assert!(!wsl1.is_wsl2());

        let no_interop = LxssDistroInfo { flags: 6, ..wsl2 };
        assert!(!no_interop.interop_flag_enabled());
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
            session_dir: "/home/alice/.cache/runner-dev/sessions/sess-1".into(),
            distro: "Ubuntu".into(),
            captured_env: captured,
            extra_env: extra,
            private_files: vec!["/home/alice/.cache/runner-dev/sessions/sess-1/prompt.md".into()],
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
        assert!(script.contains(
            "export PATH='/home/alice/.cache/runner-dev/sessions/sess-1/bin:/home/alice/.nvm/bin:/usr/bin'"
        ));
        assert!(script.contains("exec '/home/alice/.nvm/bin/claude' '--settings'"));
    }

    #[test]
    fn runner_shim_restores_interop_and_forwards_without_flag_parsing() {
        let shim = render_runner_shim(
            "/mnt/c/Users/alice/AppData/Roaming/com.wycstudios.runner-dev/bin/runner.exe",
            "Ubuntu",
            "/home/alice/.cache/runner-dev/sessions/s1",
            wsl_forwarded_env_keys(),
            &BTreeMap::from([("RUNNER_MISSION_ID".into(), "m1".into())]),
        );
        assert!(shim.contains("unset RUNNER_CREW_ID"));
        assert!(shim.contains("export RUNNER_MISSION_ID='m1'"));
        assert!(shim.contains("wsl-interop.env"));
        assert!(shim.contains("export RUNNER_WSL_DISTRO='Ubuntu'"));
        assert!(shim.contains("export RUNNER_WSL_PWD=\"$PWD\""));
        assert!(shim.contains("unset RUNNER_SESSION_CLI"));
        assert!(shim.contains("exec '/mnt/c/Users/alice/AppData/Roaming/com.wycstudios.runner-dev/bin/runner.exe' \"$@\""));
    }

    #[test]
    fn boot_barrier_deduplicates_concurrent_cold_boots() {
        let barrier = Arc::new(WslBootBarrier::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let b = Arc::clone(&barrier);
            let c = Arc::clone(&calls);
            handles.push(std::thread::spawn(move || {
                b.ensure_booted_with("Ubuntu", Duration::from_secs(5), |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(80));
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

        // Non-Windows always runs native and rejects explicit --target wsl.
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
